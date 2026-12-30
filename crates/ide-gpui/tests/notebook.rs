//! The notebook editor against a real IPython kernel: cells run and show their output, an error shows its traceback,
//! and Jupyter Variables lists the kernel's values. Skipped when no Python with ipykernel is found
//! (`OPENIDEA_TEST_PYTHON`, else `python3`).

#![allow(clippy::single_range_in_vec_init)]

mod common;

use common::{Rig, rig_fake_with, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{Entity, Focusable as _, Modifiers, TestAppContext};
use ide_core::Pos;
use ide_gpui::notebook::{NotebookView, Output, VariablesPanel, mime_text, outputs};
use ide_gpui::workspace::ToolId;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const NOTEBOOK: &str = r##"{
 "cells": [
  {"cell_type": "markdown", "id": "intro", "metadata": {}, "source": ["# Sums"]},
  {"cell_type": "code", "execution_count": null, "id": "sum", "metadata": {}, "outputs": [],
   "source": ["x = 41\n", "print(x + 1)"]},
  {"cell_type": "code", "execution_count": null, "id": "boom", "metadata": {}, "outputs": [], "source": ["1 / 0"]}
 ],
 "metadata": {"kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"}},
 "nbformat": 4,
 "nbformat_minor": 5
}
"##;

fn python() -> Option<String> {
    let python = std::env::var("OPENIDEA_TEST_PYTHON").unwrap_or_else(|_| "python3".into());
    // Notebook targets interpret relative paths against the project, even when
    // the test runner found Python on PATH. Keep virtual environment symlinks.
    let out = Command::new(&python).args(["-c", "import ipykernel, sys; print(sys.executable)"]).output().ok()?;
    let path = String::from_utf8(out.stdout).ok()?.trim().to_owned();
    (out.status.success() && Path::new(&path).is_absolute()).then_some(path)
}

fn cell_outputs(view: &Entity<NotebookView>, cell: &str, cx: &gpui_kit::VisualTestContext) -> Vec<Output> {
    view.read_with(cx, |v, _| {
        v.snapshot.as_ref().and_then(|s| s.cells.iter().find(|c| c.id == cell)).map(|c| outputs(&c.outputs))
    })
    .unwrap_or_default()
}

fn on_screen(rig: &mut common::Rig, selector: &'static str) -> bool {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).is_some()
}

fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn cells_run_on_a_real_kernel_and_show_output_errors_and_variables(cx: &mut TestAppContext) {
    let Some(python) = python() else {
        eprintln!("skipped: no Python with ipykernel");
        return;
    };
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let ws = rig.ws.clone();
    let path = rig.project().join("sums.ipynb");

    // Opening the file shows its cells, not its JSON.
    let p = path.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(p, None, window, cx)));
    let p = path.clone();
    rig.until("the notebook", |cx| {
        ws.read_with(cx, |w, cx| w.notebook(&p, cx).is_some_and(|n| n.read(cx).snapshot.is_some()))
    });
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).is_none()), "no text editor for the notebook");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.notebook(&path, cx)).unwrap();
    assert_eq!(view.read_with(&rig.cx, |v, _| v.selected.clone()).as_deref(), Some("sum"));
    assert!(on_screen(&mut rig, "nb-cell-2"));
    view.update(&mut rig.cx, |v, _| v.python = Some(python));

    // Run Cell: the first code cell prints, and the next code cell is selected.
    click(&mut rig, "nb-run");
    let v = view.clone();
    rig.until("the output", |cx| {
        cell_outputs(&v, "sum", cx).contains(&Output::Text { text: "42\n".into(), error: false })
            && !v.read_with(cx, |v, _| v.running)
    });
    assert_eq!(view.read_with(&rig.cx, |v, _| v.selected.clone()).as_deref(), Some("boom"));
    assert!(on_screen(&mut rig, "nb-out-sum-0"));

    // Jupyter Variables lists the kernel's values.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::JupyterVariables, window, cx)));
    let panel: Entity<VariablesPanel> = rig.ws.read_with(&rig.cx, |w, _| w.variables_panel());
    let pn = panel.clone();
    rig.until("the variables", |cx| {
        pn.read_with(cx, |p, _| p.rows.as_ref().is_some_and(|r| r.iter().any(|v| v.name == "x" && v.value == "41")))
    });
    assert!(on_screen(&mut rig, "var-x"));

    // A failing cell shows its traceback.
    click(&mut rig, "nb-run");
    let v = view.clone();
    rig.until("the traceback", |cx| {
        cell_outputs(&v, "boom", cx)
            .iter()
            .any(|o| matches!(o, Output::Error { name, .. } if name == "ZeroDivisionError"))
            && !v.read_with(cx, |v, _| v.running)
    });
    let Some(Output::Error { traceback, .. }) = cell_outputs(&view, "boom", &rig.cx).into_iter().next() else {
        panic!("an error output")
    };
    assert!(traceback.contains("ZeroDivisionError: division by zero"), "{traceback}");
    assert!(!traceback.contains('\u{1b}'), "no terminal colours: {traceback:?}");
    assert!(on_screen(&mut rig, "nb-out-boom-0"));

    // An edited cell runs its new source, and Save writes it.
    let editor = view.read_with(&rig.cx, |v, _| v.editor("sum").cloned()).unwrap();
    rig.cx.update(|window, cx| editor.update(cx, |e, cx| e.set_value("x = 6 * 7\nprint(x)", window, cx)));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.run(vec!["sum".into()], window, cx)));
    let v = view.clone();
    rig.until("the new output", |cx| {
        cell_outputs(&v, "sum", cx) == [Output::Text { text: "42\n".into(), error: false }]
            && v.read_with(cx, |v, _| {
                !v.running && v.snapshot.as_ref().unwrap().cells[1].source == "x = 6 * 7\nprint(x)"
            })
    });
    rig.until("the variables to follow", |cx| {
        panel.read_with(cx, |p, _| p.rows.as_ref().is_some_and(|r| r.iter().any(|v| v.name == "x" && v.value == "42")))
    });
    assert!(view.read_with(&rig.cx, |v, cx| v.title(cx)).ends_with(" *"));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save(window, cx)));
    let v = view.clone();
    rig.until("the save", |cx| v.read_with(cx, |v, cx| !v.is_dirty(cx)));
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["cells"][1]["source"], serde_json::json!(["x = 6 * 7\n", "print(x)"]));
    assert_eq!(mime_text(&saved["cells"][1]["outputs"][0]["text"]), "42\n");

    // Restart Kernel: its values are gone.
    click(&mut rig, "nb-restart");
    rig.until("the variables to go", |cx| panel.read_with(cx, |p, _| p.rows.is_none()));
}

#[gpui_kit::test]
fn shift_enter_runs_the_cell_shows_its_time_and_adds_a_cell_after_the_last(cx: &mut TestAppContext) {
    let Some(python) = python() else {
        eprintln!("skipped: no Python with ipykernel");
        return;
    };
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (path, view) = open_dirty_notebook(&mut rig);
    view.update(&mut rig.cx, |v, _| v.python = Some(python));
    let focus = |rig: &mut Rig, cell: &str| {
        let editor = view.read_with(&rig.cx, |v, _| v.editor(cell).cloned()).unwrap();
        rig.cx.update(|window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
        rig.cx.run_until_parked();
    };
    let idle = |rig: &mut Rig, ran: &'static str| {
        let v = view.clone();
        rig.until("the run", |cx| {
            v.read_with(cx, |v, _| {
                let cells = &v.snapshot.as_ref().unwrap().cells;
                !v.running && cells.iter().any(|c| c.id == ran && ide_gpui::notebook::last_run(&c.metadata).is_some())
            })
        });
    };
    assert!(!on_screen(&mut rig, "nb-time-sum"), "a cell that never ran has no time");
    focus(&mut rig, "sum");
    rig.cx.simulate_keystrokes("shift-enter");
    idle(&mut rig, "sum");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.selected.clone()).as_deref(), Some("boom"));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.editor("sum").unwrap().read(cx).text().to_string()), "x = 7");
    assert!(on_screen(&mut rig, "nb-time-sum"));

    focus(&mut rig, "boom");
    rig.cx.simulate_keystrokes("shift-enter");
    idle(&mut rig, "boom");
    let (count, selected) =
        view.read_with(&rig.cx, |v, _| (v.snapshot.as_ref().unwrap().cells.len(), v.selected.clone().unwrap()));
    assert_eq!(count, 4);
    assert!(!["intro", "sum", "boom"].contains(&selected.as_str()), "the new cell is selected");

    // Saved in nbformat's own fields.
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save(window, cx)));
    let v = view.clone();
    rig.until("the save", |cx| v.read_with(cx, |v, cx| !v.is_dirty(cx)));
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(ide_gpui::notebook::last_run(&saved["cells"][1]["metadata"]).is_some());
}

fn open_dirty_notebook(rig: &mut common::Rig) -> (std::path::PathBuf, Entity<NotebookView>) {
    let ws = rig.ws.clone();
    let path = rig.project().join("sums.ipynb");
    let p = path.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(p, None, window, cx)));
    let p = path.clone();
    rig.until("the notebook", |cx| {
        ws.read_with(cx, |w, cx| w.notebook(&p, cx).is_some_and(|n| n.read(cx).snapshot.is_some()))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.notebook(&path, cx)).unwrap();
    let editor = view.read_with(&rig.cx, |v, _| v.editor("sum").cloned()).unwrap();
    rig.cx.update(|window, cx| editor.update(cx, |e, cx| e.set_value("x = 7", window, cx)));
    assert!(view.read_with(&rig.cx, |v, cx| v.is_dirty(cx)));
    (path, view)
}

#[gpui_kit::test]
fn selecting_a_local_kernel_keeps_unsaved_cells_and_does_not_run_them(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let (path, view) = open_dirty_notebook(&mut rig);
    click(&mut rig, "nb-kernel");
    click(&mut rig, "nb-local");
    rig.cx.simulate_keystrokes("v e n v");
    click(&mut rig, "nb-use-local");
    rig.until("the selected interpreter", |cx| view.read_with(cx, |v, _| v.python.as_deref() == Some("venv")));
    assert!(view.read_with(&rig.cx, |v, cx| v.is_dirty(cx) && !v.running));
    click(&mut rig, "nb-kernel");
    click(&mut rig, "nb-default");
    rig.until("the project interpreter", |cx| view.read_with(cx, |v, _| v.python.is_none()));
    assert!(view.read_with(&rig.cx, |v, cx| v.editor("sum").unwrap().read(cx).value().to_string() == "x = 7"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), NOTEBOOK);
}

fn prompt(rig: &common::Rig) -> Option<String> {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned))
}

fn answer(rig: &mut common::Rig, label: &'static str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn closing_a_dirty_notebook_tab_asks_and_save_writes_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let (path, _) = open_dirty_notebook(&mut rig);
    let close: &'static str =
        Box::leak(format!("extra-tab-close-{}", ide_gpui::notebook::tab_key(&path)).into_boxed_str());

    click(&mut rig, close);
    assert_eq!(prompt(&rig).as_deref(), Some("Save changes to sums.ipynb?"));
    answer(&mut rig, "Cancel");
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.notebook(&path, cx)).is_some(), "Cancel keeps the tab");

    click(&mut rig, close);
    answer(&mut rig, "Save");
    let ws = rig.ws.clone();
    let p = path.clone();
    rig.until("the tab to close", |cx| ws.read_with(cx, |w, cx| w.notebook(&p, cx).is_none()));
    assert!(std::fs::read_to_string(&path).unwrap().contains("x = 7"), "Save wrote the notebook");
}

#[gpui_kit::test]
fn dont_save_closes_a_dirty_notebook_and_window_close_asks(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let (path, _) = open_dirty_notebook(&mut rig);
    let ws = rig.ws.clone();

    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.guard_unsaved(|_, _| {}, window, cx)));
    assert_eq!(prompt(&rig).as_deref(), Some("1 file with unsaved changes"));
    answer(&mut rig, "Cancel");

    let close: &'static str =
        Box::leak(format!("extra-tab-close-{}", ide_gpui::notebook::tab_key(&path)).into_boxed_str());
    click(&mut rig, close);
    answer(&mut rig, "Don't Save");
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.notebook(&path, cx)).is_none());
    assert!(!std::fs::read_to_string(&path).unwrap().contains("x = 7"));
}

#[gpui_kit::test]
fn save_all_before_quitting_writes_a_dirty_notebook(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let (path, _) = open_dirty_notebook(&mut rig);
    let (ws, ran) = (rig.ws.clone(), std::rc::Rc::new(std::cell::Cell::new(false)));
    let flag = ran.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.guard_unsaved(move |_, _| flag.set(true), window, cx)));
    answer(&mut rig, "Save All");
    rig.until("the continuation", |_| ran.get());
    assert!(std::fs::read_to_string(&path).unwrap().contains("x = 7"));
}

#[gpui_kit::test]
fn the_save_all_action_writes_a_dirty_notebook(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let (path, view) = open_dirty_notebook(&mut rig);
    rig.cx.dispatch_action(ide_gpui::workspace::SaveAll);
    rig.until("the notebook to be written and clean", |cx| {
        std::fs::read_to_string(&path).is_ok_and(|t| t.contains("x = 7")) && !view.read_with(cx, |v, cx| v.is_dirty(cx))
    });
}

#[gpui_kit::test]
fn cancel_in_the_unsaved_prompt_does_not_run_the_continuation(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let (path, view) = open_dirty_notebook(&mut rig);
    let (ws, ran) = (rig.ws.clone(), std::rc::Rc::new(std::cell::Cell::new(false)));
    let flag = ran.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.guard_unsaved(move |_, _| flag.set(true), window, cx)));
    answer(&mut rig, "Cancel");
    rig.cx.run_until_parked();
    assert!(!ran.get());
    assert!(view.read_with(&rig.cx, |v, cx| v.is_dirty(cx)));
    assert!(!std::fs::read_to_string(&path).unwrap().contains("x = 7"));
}

#[gpui_kit::test]
fn a_rejected_run_keeps_the_text_typed_before_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    let (_, view) = open_dirty_notebook(&mut rig);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.run(vec!["sum".into()], window, cx)));
    let v = view.clone();
    rig.until("the rejection", |cx| v.read_with(cx, |v, _| !v.running && v.error.is_some()));
    rig.cx.run_until_parked();
    let editor = view.read_with(&rig.cx, |v, _| v.editor("sum").cloned()).unwrap();
    assert_eq!(editor.read_with(&rig.cx, |e, _| e.value().to_string()), "x = 7");
    assert!(view.read_with(&rig.cx, |v, cx| v.is_dirty(cx)));
}

#[gpui_kit::test]
fn close_tab_closes_the_notebook_in_front_not_the_file_behind_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes()), ("a.txt", b"hello\n")]);
    let ws = rig.ws.clone();
    let (a, nb) = (rig.project().join("a.txt"), rig.project().join("sums.ipynb"));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(a, None, window, cx)));
    rig.until("the file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let p = nb.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(p.clone(), None, window, cx)));
    rig.until("the notebook", |cx| ws.read_with(cx, |w, cx| w.notebook(&p, cx).is_some()));
    rig.cx.dispatch_action(ide_gpui::workspace::CloseTab);
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.notebook(&nb, cx)).is_none());
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len()), 1);
}

const TYPED: &str = r##"{
 "cells": [
  {"cell_type": "markdown", "id": "intro", "metadata": {}, "source": ["# Calc"]},
  {"cell_type": "code", "execution_count": null, "id": "one", "metadata": {}, "outputs": [],
   "source": ["def add_one(n: int) -> int:\n", "    return n + 1"]},
  {"cell_type": "code", "execution_count": null, "id": "two", "metadata": {}, "outputs": [], "source": ["add_one(\"x\")"]},
  {"cell_type": "code", "execution_count": null, "id": "three", "metadata": {}, "outputs": [], "source": ["add_one(\"y\")"]}
 ],
 "metadata": {"kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"}},
 "nbformat": 4,
 "nbformat_minor": 5
}
"##;

fn open_notebook(rig: &mut Rig, name: &str) -> (PathBuf, Entity<NotebookView>) {
    let ws = rig.ws.clone();
    let path = rig.project().join(name);
    let p = path.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(p, None, window, cx)));
    let p = path.clone();
    rig.until("the notebook", |cx| {
        ws.read_with(cx, |w, cx| w.notebook(&p, cx).is_some_and(|n| n.read(cx).snapshot.is_some()))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.notebook(&path, cx)).unwrap();
    // The host spells paths canonically (`/private/var` for `/var` on macOS).
    (std::fs::canonicalize(&path).unwrap(), view)
}

/// A notebook of four cells whose Python server is `fake_nb_ls.py`, which syncs notebooks.
fn typed_rig(cx: &mut TestAppContext) -> (Rig, PathBuf, Entity<NotebookView>) {
    let (mut rig, _) = rig_fake_with(cx, &[("calc.ipynb", TYPED.as_bytes())], |project| {
        let base = project.parent().unwrap();
        let script = common::toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_nb_ls.py"));
        let log = common::toml_str(base.join("fake_ls.log").display().to_string());
        let config = format!(
            "id = \"python\"\nname = \"Python\"\nextensions = [\"py\"]\n\n[[language-servers]]\nname = \"fake-nb\"\ncommand = \"python3\"\nargs = [{script}]\nenv = {{ FAKE_LS_LOG = {log} }}\n"
        );
        std::fs::write(base.join("config/languages/python.toml"), config).unwrap();
    });
    let (path, view) = open_notebook(&mut rig, "calc.ipynb");
    (rig, path, view)
}

fn advance(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(120);
    loop {
        rig.cx.executor().advance_clock(Duration::from_millis(30));
        if done(&mut rig.cx) {
            return;
        }
        if std::time::Instant::now() > end {
            let log = std::fs::read_to_string(rig.dir.path().join("fake_ls.log")).unwrap_or_default();
            panic!("timed out waiting for {what}; the server's log:\n{log}");
        }
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The byte ranges of the squiggles the editor of `cell` shows.
fn squiggles(view: &Entity<NotebookView>, cell: &str, cx: &gpui_kit::VisualTestContext) -> Vec<std::ops::Range<usize>> {
    view.read_with(cx, |v, cx| {
        let state = v.editor(cell).expect("the cell's editor").read(cx);
        state.diagnostics().map(|d| d.iter().map(|d| d.range.clone()).collect()).unwrap_or_default()
    })
}

fn reported(rig: &Rig, path: &Path, cell: &str) -> Vec<ide_core::Diagnostic> {
    reported_in(&rig.ws, &rig.cx, path, cell)
}

fn reported_in(
    ws: &Entity<ide_gpui::workspace::Workspace>,
    cx: &gpui_kit::VisualTestContext,
    path: &Path,
    cell: &str,
) -> Vec<ide_core::Diagnostic> {
    let uri = ide_lsp::cell_uri(path, cell);
    ws.read_with(cx, |w, cx| w.intel().read(cx).diagnostics_for(Path::new(&uri)))
}

fn order(view: &Entity<NotebookView>, cx: &gpui_kit::VisualTestContext) -> Vec<String> {
    view.read_with(cx, |v, _| v.snapshot.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect())
}

#[gpui_kit::test]
fn a_string_for_an_int_parameter_is_flagged_without_running_and_follows_the_cells(cx: &mut TestAppContext) {
    let (mut rig, path, view) = typed_rig(cx);

    // The int parameter is defined in cell one, the string passed in cell two: flagged at the argument.
    advance(&mut rig, "the diagnostic in cell two", |cx| !squiggles(&view, "two", cx).is_empty());
    assert_eq!(squiggles(&view, "two", &rig.cx), [8..11]);
    assert!(squiggles(&view, "one", &rig.cx).is_empty() && squiggles(&view, "intro", &rig.cx).is_empty());
    let found = reported(&rig, &path, "two");
    assert_eq!(found[0].range.start, Pos::new(0, 8));
    assert!(found[0].message.contains("parameter \"n\" of type \"int\""), "{}", found[0].message);
    assert!(!view.read_with(&rig.cx, |v, _| v.running), "nothing ran");
    let intro = view.read_with(&rig.cx, |v, _| v.editor("intro").cloned()).unwrap();
    assert!(intro.read_with(&rig.cx, |e, _| e.lsp().completion_provider.is_none()), "Markdown has no provider");

    // Moving cell one below cell two: the definition is no longer above the call, so cell two's report goes.
    click(&mut rig, "nb-move-down");
    advance(&mut rig, "the move", |cx| order(&view, cx) == ["intro", "two", "one", "three"]);
    advance(&mut rig, "cell two to be cleared", |cx| squiggles(&view, "two", cx).is_empty());
    assert!(reported(&rig, &path, "two").is_empty(), "the Problems window drops it too");
    assert_eq!(squiggles(&view, "three", &rig.cx), [8..11], "cell three still follows the definition");

    // And back above it.
    click(&mut rig, "nb-move-up");
    advance(&mut rig, "the move back", |cx| order(&view, cx) == ["intro", "one", "two", "three"]);
    advance(&mut rig, "cell two to be flagged again", |cx| squiggles(&view, "two", cx) == [8..11]);

    // A removed cell's report leaves the editor and the Problems window.
    view.update(&mut rig.cx, |v, cx| v.select("three".into(), cx));
    click(&mut rig, "nb-delete");
    advance(&mut rig, "the removal", |cx| order(&view, cx) == ["intro", "one", "two"]);
    let ws = rig.ws.clone();
    advance(&mut rig, "cell three's report to go", |cx| reported_in(&ws, cx, &path, "three").is_empty());
    assert_eq!(squiggles(&view, "two", &rig.cx), [8..11]);
}

#[gpui_kit::test]
fn completion_hover_and_go_to_definition_work_in_a_code_cell(cx: &mut TestAppContext) {
    let (mut rig, path, view) = typed_rig(cx);
    advance(&mut rig, "the server", |cx| !squiggles(&view, "two", cx).is_empty());

    // Hover answers for the cell's own document.
    let two = view.read_with(&rig.cx, |v, _| v.editor("two").cloned()).unwrap();
    let provider = two.read_with(&rig.cx, |e, _| e.lsp().hover_provider.clone()).unwrap();
    let text = two.read_with(&rig.cx, |e, _| e.text().clone());
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    let mut hover = None;
    for _ in 0..5 {
        rig.cx.update(|window, cx| {
            let task = provider.hover(&text, 3, window, cx);
            let answer = answer.clone();
            cx.spawn(async move |_| *answer.borrow_mut() = Some(task.await)).detach();
        });
        advance(&mut rig, "the hover", |_| answer.borrow().is_some());
        hover = answer.borrow_mut().take().unwrap().unwrap();
        if hover.is_some() {
            break;
        }
    }
    let hover = hover.expect("a hover");
    assert!(format!("{hover:?}").contains("hover of add_one"), "{hover:?}");

    // Go to definition from the call in cell two lands in cell one, at the name.
    rig.cx.update(|window, cx| {
        two.update(cx, |e, cx| {
            e.set_cursor_position(Position::new(0, 3), window, cx);
            e.focus(window, cx);
        })
    });
    view.update(&mut rig.cx, |v, cx| v.select("three".into(), cx));
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    advance(&mut rig, "cell one", |cx| view.read_with(cx, |v, _| v.selected.as_deref() == Some("one")));
    let one = view.read_with(&rig.cx, |v, _| v.editor("one").cloned()).unwrap();
    advance(&mut rig, "the caret", |cx| one.read_with(cx, |e, _| e.cursor() == 4));
    let focused = rig.cx.update(|window, cx| one.read(cx).focus_handle(cx).is_focused(window));
    assert!(focused, "the cell is focused");

    // A click in Problems opens the notebook the same way.
    let uri = ide_lsp::cell_uri(&path, "three");
    let target = PathBuf::from(uri);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, Some(Pos::new(0, 8)), window, cx)));
    let three = view.read_with(&rig.cx, |v, _| v.editor("three").cloned()).unwrap();
    advance(&mut rig, "cell three", |cx| three.read_with(cx, |e, _| e.cursor() == 8));
    assert_eq!(view.read_with(&rig.cx, |v, _| v.selected.clone()).as_deref(), Some("three"));

    // Completion lists the server's items; the accepted one brings its import above it, in the same cell.
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    for (key, value) in [("editor.completion.showDocumentation", "true"), ("editor.completion.documentationDelay", "0")]
    {
        ide_host::ops::project::settings_set(
            &backend.host,
            &backend.window,
            ide_workspace::settings::SettingsScope::Global,
            key.into(),
            value.into(),
        )
        .unwrap();
    }
    rig.cx.update(|window, cx| {
        three.update(cx, |e, cx| {
            e.set_value("ad", window, cx);
            e.set_cursor_position(Position::new(0, 2), window, cx);
            e.focus(window, cx);
        })
    });
    rig.cx.simulate_keystrokes("d");
    menu_of_one(&mut rig, &three);
    assert_eq!(three.read_with(&rig.cx, |e, _| e.completion_menu_state().items[0].label.clone()), "add_one");
    advance(&mut rig, "the resolve", |cx| {
        three
            .read_with(cx, |e, _| format!("{:?}", e.completion_menu_state().items[0].documentation).contains("docs of"))
    });
    rig.cx.simulate_keystrokes("enter");
    advance(&mut rig, "the import", |cx| {
        three.read_with(cx, |e, _| e.value() == "from helpers import add_one\nadd_one()")
    });
}

#[gpui_kit::test]
fn without_a_server_a_notebook_edits_moves_and_saves_as_before(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("calc.ipynb", TYPED.as_bytes())]);
    rig.trust();
    let (path, view) = open_notebook(&mut rig, "calc.ipynb");
    let two = view.read_with(&rig.cx, |v, _| v.editor("two").cloned()).unwrap();
    rig.cx.update(|window, cx| {
        two.update(cx, |e, cx| {
            e.set_value("add_one(2)", window, cx);
            e.set_cursor_position(Position::new(0, 10), window, cx);
            e.focus(window, cx);
        })
    });
    rig.cx.simulate_keystrokes("a");
    rig.cx.run_until_parked();
    assert_eq!(two.read_with(&rig.cx, |e, _| e.value()), "add_one(2)a", "typing is not answered or altered");
    view.update(&mut rig.cx, |v, cx| v.select("two".into(), cx));
    assert!(reported(&rig, &path, "two").is_empty());

    click(&mut rig, "nb-move-up");
    advance(&mut rig, "the move", |cx| order(&view, cx) == ["intro", "two", "one", "three"]);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save(window, cx)));
    advance(&mut rig, "the save", |cx| view.read_with(cx, |v, cx| !v.is_dirty(cx)));
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["cells"][1]["id"], "two");
    assert_eq!(saved["cells"][1]["source"], serde_json::json!(["add_one(2)a"]));
    assert!(view.read_with(&rig.cx, |v, _| v.error.is_none()));
}

type Cell = Entity<gpui_kit::component::input::EditorState>;

/// Replaces the text of `cell` and puts the caret at its end.
fn set_text(view: &Entity<NotebookView>, cell: &str, text: &str, rig: &mut Rig) -> Cell {
    let editor = view.read_with(&rig.cx, |v, _| v.editor(cell).cloned()).unwrap();
    rig.cx.update(|window, cx| {
        editor.update(cx, |e, cx| {
            e.set_value(text.to_owned(), window, cx);
            let end = e.text().len();
            e.set_selected_range(end..end, cx);
            e.focus(window, cx);
        })
    });
    editor
}

fn show_docs(rig: &Rig) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    for (key, value) in [("editor.completion.showDocumentation", "true"), ("editor.completion.documentationDelay", "0")]
    {
        let scope = ide_workspace::settings::SettingsScope::Global;
        ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), value.into()).unwrap();
    }
}

/// Waits for a menu of one item. While the plugins load the host cancels the requests in flight once (the same
/// for any document), so a menu that stays away is asked for again.
fn menu_of_one(rig: &mut Rig, editor: &Cell) {
    let mut polls = 0;
    advance(rig, "the menu", |cx| {
        polls += 1;
        if editor.read_with(cx, |e, _| e.completion_menu_state().items.len() == 1) {
            return true;
        }
        if polls % 100 == 0 {
            cx.simulate_keystrokes("backspace d");
        }
        false
    });
}

#[gpui_kit::test]
fn typing_during_a_send_keeps_completion_working_afterwards(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the server", |cx| !squiggles(&view, "two", cx).is_empty());
    let three = set_text(&view, "three", "a", &mut rig);
    rig.cx.simulate_keystrokes("d");
    // The send of the first keystroke is in flight when the next one comes.
    rig.cx.executor().advance_clock(Duration::from_millis(450));
    rig.cx.simulate_keystrokes("d");
    menu_of_one(&mut rig, &three);
    assert_eq!(three.read_with(&rig.cx, |e, _| e.value()), "add");
    advance(&mut rig, "the host to hold it", |cx| {
        view.read_with(cx, |v, _| v.snapshot.as_ref().unwrap().cells[3].source == "add")
    });
}

#[gpui_kit::test]
fn text_typed_right_before_save_reaches_the_host_and_the_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    let (path, view) = open_notebook(&mut rig, "sums.ipynb");
    set_text(&view, "sum", "x = 1", &mut rig);
    rig.cx.executor().advance_clock(Duration::from_millis(450));
    set_text(&view, "sum", "x = 2", &mut rig);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save(window, cx)));
    advance(&mut rig, "the save", |cx| view.read_with(cx, |v, cx| !v.is_dirty(cx)));
    let saved: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(saved["cells"][1]["source"], serde_json::json!(["x = 2"]));
    assert!(view.read_with(&rig.cx, |v, _| v.error.is_none()), "no version conflict");
}

#[gpui_kit::test]
fn a_run_sends_the_text_typed_before_it_even_when_the_kernel_is_refused(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    let (_, view) = open_notebook(&mut rig, "sums.ipynb");
    set_text(&view, "sum", "x = 3", &mut rig);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.run(vec!["sum".into()], window, cx)));
    advance(&mut rig, "the rejection", |cx| view.read_with(cx, |v, _| !v.running && v.error.is_some()));
    let held = view.read_with(&rig.cx, |v, _| v.snapshot.as_ref().unwrap().cells[1].source.clone());
    assert_eq!(held, "x = 3", "the host got the text before the run was asked for");
}

#[gpui_kit::test]
fn a_failed_send_answers_no_once(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the server", |cx| !squiggles(&view, "two", cx).is_empty());
    // The host loses the cell behind the view's back: sending its text fails.
    let (id, version) = view.read_with(&rig.cx, |v, _| (v.id().unwrap(), v.snapshot.as_ref().unwrap().version));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let edit = ide_notebook::NotebookEdit::DeleteCell { cell: "three".into() };
    let deleted = std::rc::Rc::new(std::cell::Cell::new(false));
    rig.cx.update(|_, cx| {
        let task = backend.call(cx, move |host, w| async move {
            ide_host::ops::notebook::notebook_edit(&host, &w, id, version, edit).await.map(|_| ())
        });
        let deleted = deleted.clone();
        cx.spawn(async move |_| {
            task.await.unwrap();
            deleted.set(true);
        })
        .detach();
    });
    advance(&mut rig, "the deletion", |_| deleted.get());
    let three = set_text(&view, "three", "zz", &mut rig);
    let len = three.read_with(&rig.cx, |e, _| e.text().len());
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    rig.cx.update(|_, cx| {
        let task = view.update(cx, |v, cx| v.hold("three", Some(len), cx));
        let answer = answer.clone();
        cx.spawn(async move |_| *answer.borrow_mut() = Some(task.await)).detach();
    });
    advance(&mut rig, "the answer", |_| answer.borrow().is_some());
    assert_eq!(answer.borrow().clone().unwrap(), None);
    assert!(view.read_with(&rig.cx, |v, _| v.send_error.is_some()));
    let asked = rig.asked("notebookDocument/didChange");
    rig.cx.executor().advance_clock(Duration::from_secs(2));
    rig.cx.run_until_parked();
    assert_eq!(rig.asked("notebookDocument/didChange"), asked, "nothing is retried on its own");
}

#[gpui_kit::test]
fn an_accepted_call_puts_the_caret_inside_the_parentheses(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the server", |cx| !squiggles(&view, "two", cx).is_empty());
    show_docs(&rig);
    let three = set_text(&view, "three", "ad", &mut rig);
    rig.cx.simulate_keystrokes("d");
    advance(&mut rig, "the resolve", |cx| {
        three.read_with(cx, |e, _| {
            e.completion_menu_state()
                .items
                .first()
                .is_some_and(|i| format!("{:?}", i.documentation).contains("docs of"))
        })
    });
    rig.cx.simulate_keystrokes("enter");
    advance(&mut rig, "the import", |cx| {
        three.read_with(cx, |e, _| e.value() == "from helpers import add_one\nadd_one()")
    });
    let caret = three.read_with(&rig.cx, |e, _| (e.selected_range(), e.value().len()));
    assert_eq!(caret.0, caret.1 - 1..caret.1 - 1, "between the parentheses");
}

#[gpui_kit::test]
fn the_import_of_the_item_accepted_is_applied_when_two_have_one_label(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the server", |cx| !squiggles(&view, "two", cx).is_empty());
    show_docs(&rig);
    let three = set_text(&view, "three", "twin\nad", &mut rig);
    rig.cx.simulate_keystrokes("d");
    advance(&mut rig, "both items", |cx| three.read_with(cx, |e, _| e.completion_menu_state().items.len() == 2));
    rig.cx.simulate_keystrokes("down");
    advance(&mut rig, "the resolve of the second", |cx| {
        three
            .read_with(cx, |e, _| format!("{:?}", e.completion_menu_state().items[1].documentation).contains("docs of"))
    });
    rig.cx.simulate_keystrokes("enter");
    advance(&mut rig, "the import", |cx| {
        three.read_with(cx, |e, _| e.value() == "from other import add_one\ntwin\nadd_one()")
    });
}

#[gpui_kit::test]
fn enter_before_the_resolve_answers_still_adds_the_import(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the server", |cx| !squiggles(&view, "two", cx).is_empty());
    let three = set_text(&view, "three", "slow\na", &mut rig);
    rig.cx.simulate_keystrokes("d");
    menu_of_one(&mut rig, &three);
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(three.read_with(&rig.cx, |e, _| e.value()), "slow\nadd_one()", "accepted before the resolve");
    advance(&mut rig, "the late import", |cx| {
        three.read_with(cx, |e, _| e.value() == "from helpers import add_one\nslow\nadd_one()")
    });
}

#[gpui_kit::test]
fn a_new_line_after_a_colon_indents_by_four_and_squiggles_follow_typing(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the diagnostic in cell two", |cx| !squiggles(&view, "two", cx).is_empty());
    let one = set_text(&view, "one", "def f():", &mut rig);
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(one.read_with(&rig.cx, |e, _| e.value()), "def f():\n    ");

    let two = view.read_with(&rig.cx, |v, _| v.editor("two").cloned()).unwrap();
    rig.cx.update(|window, cx| {
        two.update(cx, |e, cx| {
            e.set_selected_range(0..0, cx);
            e.focus(window, cx);
        })
    });
    rig.cx.simulate_keystrokes("#");
    assert_eq!(squiggles(&view, "two", &rig.cx), [9..12], "the squiggle moved with the text");
}

const ASTRAL: &str = r##"{
 "cells": [
  {"cell_type": "code", "execution_count": null, "id": "u", "metadata": {}, "outputs": [], "source": ["s = \"😀😀\" + y"]}
 ],
 "metadata": {"kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"}},
 "nbformat": 4,
 "nbformat_minor": 5
}
"##;

#[gpui_kit::test]
fn a_problem_in_a_cell_opens_at_its_utf16_column(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("astral.ipynb", ASTRAL.as_bytes())]);
    let (path, view) = open_notebook(&mut rig, "astral.ipynb");
    let source = "s = \"😀😀\" + y";
    let col = source[..source.find('y').unwrap()].encode_utf16().count() as u32;
    let target = PathBuf::from(ide_lsp::cell_uri(&path, "u"));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, Some(Pos::new(0, col)), window, cx)));
    let editor = view.read_with(&rig.cx, |v, _| v.editor("u").cloned()).unwrap();
    advance(&mut rig, "the caret", |cx| editor.read_with(cx, |e, _| e.cursor() == source.find('y').unwrap()));
}

#[gpui_kit::test]
fn tab_with_the_completion_list_open_accepts_the_item(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the server", |cx| !squiggles(&view, "two", cx).is_empty());
    let three = set_text(&view, "three", "ad", &mut rig);
    rig.cx.simulate_keystrokes("d");
    menu_of_one(&mut rig, &three);
    rig.cx.simulate_keystrokes("tab");
    advance(&mut rig, "the item", |cx| three.read_with(cx, |e, _| e.value().ends_with("add_one()")));
    assert!(!three.read_with(&rig.cx, |e, _| e.value().contains('\t')), "Tab did not indent");
}

#[gpui_kit::test]
fn tab_without_a_list_indents(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    let (_, view) = open_notebook(&mut rig, "sums.ipynb");
    let sum = set_text(&view, "sum", "", &mut rig);
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(sum.read_with(&rig.cx, |e, _| e.value().to_string()), "    ");
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let scope = ide_workspace::settings::SettingsScope::Global;
    let key = "editor.codeStyle.languages.python.tabSize".to_owned();
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key, "2".into()).unwrap();
    rig.cx.run_until_parked();
    set_text(&view, "sum", "", &mut rig);
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(sum.read_with(&rig.cx, |e, _| e.value().to_string()), "  ");
}

#[gpui_kit::test]
fn text_typed_during_a_run_is_sent_when_it_ends(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let (_, view) = open_notebook(&mut rig, "sums.ipynb");
    let script = rig.dir.path().join("hang");
    std::fs::write(&script, "#!/usr/bin/env python3\nimport time\ntime.sleep(60)\n").unwrap();
    common::make_executable(&script);
    let script = common::python_program(&script, rig.dir.path(), "hang");
    view.update(&mut rig.cx, |v, _| v.python = Some(script.display().to_string()));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.run(vec!["sum".into()], window, cx)));
    rig.cx.run_until_parked();
    assert!(
        view.read_with(&rig.cx, |v, _| v.running),
        "the run is under way; it said {:?}",
        view.read_with(&rig.cx, |v, _| v.error.clone())
    );
    set_text(&view, "sum", "x = 9", &mut rig);
    // The clock stands still: only the send at the end of the run can deliver the text.
    let v = view.clone();
    rig.until("the run to end", |cx| {
        v.update(cx, |v, cx| v.interrupt(cx));
        v.read_with(cx, |v, _| !v.running)
    });
    rig.until("the text to reach the host", |cx| {
        v.read_with(cx, |v, _| v.snapshot.as_ref().unwrap().cells[1].source == "x = 9")
    });
}

#[gpui_kit::test]
fn a_saved_notebook_keeps_the_squiggles_where_the_text_moved_them(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the diagnostic in cell two", |cx| squiggles(&view, "two", cx) == [8..11]);
    let two = view.read_with(&rig.cx, |v, _| v.editor("two").cloned()).unwrap();
    rig.cx.update(|window, cx| {
        two.update(cx, |e, cx| {
            e.set_selected_range(0..0, cx);
            e.focus(window, cx);
        })
    });
    // The server publishes nothing while a cell says `quiet`: only the text's own moves are left.
    rig.cx.simulate_keystrokes("q u i e t escape enter");
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save(window, cx)));
    let v = view.clone();
    rig.until("the save", |cx| v.read_with(cx, |v, cx| !v.is_dirty(cx)));
    assert_eq!(squiggles(&view, "two", &rig.cx), [14..17]);
}

#[gpui_kit::test]
fn a_late_import_is_dropped_when_the_text_above_it_changed(cx: &mut TestAppContext) {
    let (mut rig, _, view) = typed_rig(cx);
    advance(&mut rig, "the server", |cx| !squiggles(&view, "two", cx).is_empty());
    let three = set_text(&view, "three", "slow\na", &mut rig);
    rig.cx.simulate_keystrokes("d");
    menu_of_one(&mut rig, &three);
    rig.cx.simulate_keystrokes("enter");
    rig.cx.update(|window, cx| {
        three.update(cx, |e, cx| {
            e.set_selected_range(0..0, cx);
            e.focus(window, cx);
        })
    });
    rig.cx.simulate_keystrokes("#");
    for _ in 0..100 {
        rig.cx.executor().advance_clock(Duration::from_millis(30));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(three.read_with(&rig.cx, |e, _| e.value().to_string()), "#slow\nadd_one()");
    assert!(rig.asked("completionItem/resolve") >= 1, "the server was asked and answered");
}

#[gpui_kit::test]
fn a_failed_save_keeps_its_message_until_a_save_works(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    let (path, view) = open_notebook(&mut rig, "sums.ipynb");
    std::fs::write(&path, format!("{NOTEBOOK}\n")).unwrap();
    set_text(&view, "sum", "x = 1", &mut rig);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save(window, cx)));
    advance(&mut rig, "the message", |cx| view.read_with(cx, |v, _| v.error.is_some()));
    set_text(&view, "sum", "x = ", &mut rig);
    rig.cx.simulate_keystrokes("2");
    advance(&mut rig, "the text to be sent", |cx| {
        view.read_with(cx, |v, _| v.snapshot.as_ref().unwrap().cells[1].source == "x = 2")
    });
    assert!(view.read_with(&rig.cx, |v, _| v.error.is_some()), "a good send keeps the save's message");
    std::fs::write(&path, NOTEBOOK).unwrap();
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save(window, cx)));
    advance(&mut rig, "the save", |cx| view.read_with(cx, |v, cx| !v.is_dirty(cx)));
    assert!(view.read_with(&rig.cx, |v, _| v.error.is_none()), "a good save clears it");
}

#[gpui_kit::test]
fn restart_sends_the_text_and_a_refused_restart_does_not_stop_later_edits(cx: &mut TestAppContext) {
    for trusted in [true, false] {
        let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
        if trusted {
            rig.trust();
        }
        let (_, view) = open_notebook(&mut rig, "sums.ipynb");
        let held = |view: &Entity<NotebookView>, cx: &gpui_kit::VisualTestContext| {
            view.read_with(cx, |v, _| v.snapshot.as_ref().unwrap().cells[1].source.clone())
        };
        set_text(&view, "sum", "x = 5", &mut rig);
        rig.cx.update(|window, cx| view.update(cx, |v, cx| v.restart(window, cx)));
        rig.until("the host to hold the text", |cx| held(&view, cx) == "x = 5");
        if !trusted {
            rig.until("the refusal", |cx| view.read_with(cx, |v, _| v.error.is_some()));
        }
        set_text(&view, "sum", "x = ", &mut rig);
        rig.cx.simulate_keystrokes("6");
        advance(&mut rig, "the later edit", |cx| held(&view, cx) == "x = 6");
    }
}

#[gpui_kit::test]
fn a_notebook_another_program_changed_is_reloaded_unless_it_has_unsaved_edits(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("sums.ipynb", NOTEBOOK.as_bytes())]);
    rig.trust();
    let (path, view) = open_notebook(&mut rig, "sums.ipynb");
    let text = |view: &Entity<NotebookView>, cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, cx| v.editor("sum").unwrap().read(cx).value().to_string())
    };
    std::fs::write(&path, NOTEBOOK.replace("x = 41", "x = 77")).unwrap();
    let v = view.clone();
    rig.until("the new source", |cx| text(&v, cx).starts_with("x = 77"));
    assert!(!view.read_with(&rig.cx, |v, cx| v.is_dirty(cx)));

    // With unsaved edits the file is left alone.
    set_text(&view, "sum", "mine = 1", &mut rig);
    assert!(view.read_with(&rig.cx, |v, cx| v.is_dirty(cx)));
    std::fs::write(&path, NOTEBOOK.replace("# Sums", "# Theirs")).unwrap();
    rig.settle(Duration::from_millis(1500));
    assert_eq!(text(&view, &rig.cx), "mine = 1");
    let intro = view.read_with(&rig.cx, |v, cx| v.editor("intro").unwrap().read(cx).value().to_string());
    assert_eq!(intro, "# Sums");
}

#[gpui_kit::test]
fn output_past_the_limit_is_cut_with_a_notice_and_the_kernel_keeps_its_variables(cx: &mut TestAppContext) {
    let Some(python) = python() else {
        eprintln!("skipped: no Python with ipykernel");
        return;
    };
    let noisy = "import sys\\nkept = 5\\nfor i in range(12000):\\n    print(i, flush=True); sys.stderr.write('e'); sys.stderr.flush()";
    let text = NOTEBOOK.replace("x = 41\\n\", \"print(x + 1)", noisy).replace("1 / 0", "print(kept)");
    let mut rig = rig_with(cx, &[("noisy.ipynb", text.as_bytes())]);
    rig.trust();
    let (_, view) = open_notebook(&mut rig, "noisy.ipynb");
    view.update(&mut rig.cx, |v, _| v.python = Some(python));
    click(&mut rig, "nb-run");
    let v = view.clone();
    rig.until("the end of the run", |cx| !v.read_with(cx, |v, _| v.running));
    assert!(view.read_with(&rig.cx, |v, _| v.truncated.contains("sum")));
    assert!(on_screen(&mut rig, "nb-truncated-1"));
    click(&mut rig, "nb-run");
    rig.until("the kept variable", |cx| {
        cell_outputs(&v, "boom", cx).contains(&Output::Text { text: "5\n".into(), error: false })
    });
}

fn right_click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_cell_is_split_at_the_caret_and_merged_with_its_neighbour(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("calc.ipynb", TYPED.as_bytes())]);
    rig.trust();
    let (_, view) = open_notebook(&mut rig, "calc.ipynb");
    let texts = |rig: &Rig| {
        view.read_with(&rig.cx, |v, cx| {
            let cells = &v.snapshot.as_ref().unwrap().cells;
            cells.iter().map(|c| v.editor(&c.id).unwrap().read(cx).value().to_string()).collect::<Vec<_>>()
        })
    };
    let before = texts(&rig);
    let two = set_text(&view, "two", "first()\nzw\u{00f6}lf()\n", &mut rig);
    rig.cx.update(|window, cx| two.update(cx, |e, cx| e.set_cursor_position(Position::new(1, 0), window, cx)));
    view.update(&mut rig.cx, |v, cx| v.select("two".into(), cx));
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.split_cell(window, cx)));
    advance(&mut rig, "the split", |cx| order(&view, cx).len() == 5);
    assert_eq!(texts(&rig)[2..4], ["first()", "zw\u{00f6}lf()\n"]);
    assert_eq!(order(&view, &rig.cx)[3], "two", "the rest keeps the cell");

    // The menu of the prompt column merges them again; the cell above the first code cell is Markdown.
    right_click(&mut rig, "nb-prompt-3");
    click(&mut rig, "nb-menu-1");
    advance(&mut rig, "the merge", |cx| order(&view, cx).len() == 4);
    assert_eq!(texts(&rig)[2], "first()\n\nzw\u{00f6}lf()\n");
    let caret = view.read_with(&rig.cx, |v, cx| v.editor("two").unwrap().read(cx).cursor());
    assert_eq!(caret, "first()\n\n".len());
    assert_eq!(texts(&rig)[..2], before[..2]);
    right_click(&mut rig, "nb-prompt-1");
    click(&mut rig, "nb-menu-1");
    rig.cx.run_until_parked();
    assert_eq!(order(&view, &rig.cx).len(), 4, "code is not merged into Markdown");
}

#[gpui_kit::test]
fn cell_history_survives_focus_changes_and_saves(cx: &mut TestAppContext) {
    let mut source: serde_json::Value = serde_json::from_str(NOTEBOOK).unwrap();
    let cell = &mut source["cells"][1];
    cell["metadata"] = serde_json::json!({"tags": ["keep"]});
    cell["execution_count"] = 2.into();
    cell["outputs"] = serde_json::json!([{"output_type":"stream","name":"stdout","text":["42\n"]}]);
    let mut rig = rig_with(cx, &[("history.ipynb", source.to_string().as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (path, view) = open_notebook(&mut rig, "history.ipynb");
    view.update(&mut rig.cx, |v, cx| v.select("sum".into(), cx));
    click(&mut rig, "nb-delete");
    advance(&mut rig, "deletion", |cx| order(&view, cx) == ["intro", "boom"]);
    let (undo, redo) = ("cmd-z", "cmd-shift-z");
    rig.cx.simulate_keystrokes(undo);
    rig.until("toolbar undo", |cx| order(&view, cx) == ["intro", "sum", "boom"]);
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.editor("boom").unwrap().update(cx, |e, cx| e.focus(window, cx));
        })
    });
    rig.cx.simulate_keystrokes(redo);
    rig.until("redo in a cell", |cx| order(&view, cx) == ["intro", "boom"]);
    rig.cx.simulate_keystrokes(undo);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.save(window, cx)));
    rig.until("restored file", |cx| order(&view, cx).len() == 3 && view.read_with(cx, |v, cx| !v.is_dirty(cx)));
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["cells"][1], source["cells"][1]);
    let editor = view.read_with(&rig.cx, |v, _| v.editor("boom").unwrap().clone());
    rig.cx.update(|window, cx| editor.update(cx, |e, cx| e.focus(window, cx)));
    rig.cx.simulate_keystrokes("a");
    assert_ne!(editor.read_with(&rig.cx, |e, _| e.value()), "1 / 0");
    rig.cx.simulate_keystrokes(undo);
    rig.until("undo text", |cx| editor.read_with(cx, |e, _| e.value() == "1 / 0"));
    assert_eq!(order(&view, &rig.cx), ["intro", "sum", "boom"]);
}

#[gpui_kit::test]
fn debug_cell_stops_steps_and_leaves_the_kernel_available(cx: &mut TestAppContext) {
    let Some(python) = python() else { return };
    if !Command::new(&python).args(["-c", "import debugpy; from ipykernel.kernelapp import IPKernelApp; from ipykernel.ipkernel import IPythonKernel; k=IPythonKernel(); info=k.kernel_info; assert info.get('debugger') or 'debugger' in info.get('supported_features',[])"]).output().is_ok_and(|s| s.status.success()) {
        eprintln!("skipped: the selected Python kernel does not advertise a debugger");
        return;
    }
    let book = NOTEBOOK.replace("print(x + 1)", r#"x += 1\nprint(x)"#);
    let mut rig = rig_with(cx, &[("debug cell.ipynb", book.as_bytes())]);
    rig.trust();
    let (path, view) = open_notebook(&mut rig, "debug cell.ipynb");
    let debug = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.python = Some(python);
            v.reveal("sum", Some(Pos::new(1, 0)), window, cx);
        })
    });
    click(&mut rig, "nb-breakpoint");
    let uri = PathBuf::from(ide_lsp::cell_uri(&path, "sum"));
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.breakpoints().read(cx).in_file(&uri).iter().any(|b| b.line == 1)));
    click(&mut rig, "nb-debug");
    let started = std::time::Instant::now();
    rig.until_clocked("cell breakpoint", |cx| {
        let (running, error) = view.read_with(cx, |v, _| (v.running, v.error.clone()));
        let (live, message, frames) =
            debug.read_with(cx, |d, _| (d.is_live(), d.message().map(str::to_owned), d.frames()));
        assert!(
            running && started.elapsed() < Duration::from_secs(30),
            "running={running} error={error:?}, debugger live={live} {message:?} frames={frames:?} expected={uri:?}"
        );
        debug.read_with(cx, |d, _| d.location() == Some((uri.clone(), 1)))
    });
    rig.until_clocked("cell local", |cx| {
        debug.read_with(cx, |d, _| d.variable_rows().iter().any(|(_, name, value)| name == "x" && value.contains("41")))
    });
    debug.update(&mut rig.cx, |d, cx| d.step(ide_dap::StepKind::Over, cx));
    rig.until_clocked("cell step", |cx| debug.read_with(cx, |d, _| d.location() == Some((uri.clone(), 2))));
    debug.update(&mut rig.cx, |d, cx| d.resume(cx));
    rig.until_clocked("debug cell finished", |cx| {
        !view.read_with(cx, |v, _| v.running) && !debug.read_with(cx, |d, _| d.is_live())
    });
    assert!(cell_outputs(&view, "sum", &rig.cx).contains(&Output::Text { text: "42\n".into(), error: false }));
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.reveal("sum", None, window, cx);
        })
    });
    click(&mut rig, "nb-debug");
    rig.until_clocked("second breakpoint", |cx| debug.read_with(cx, |d, _| d.is_stopped()));
    click(&mut rig, "nb-interrupt");
    rig.until_clocked("interrupted", |cx| {
        !view.read_with(cx, |v, _| v.running) && !debug.read_with(cx, |d, _| d.is_live())
    });
    set_text(&view, "boom", "print(x)", &mut rig);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.run(vec!["boom".into()], window, cx)));
    rig.until_clocked("same kernel", |cx| {
        cell_outputs(&view, "boom", cx)
            .iter()
            .any(|o| matches!(o,Output::Text{text,error:false} if text.trim()=="41"||text.trim()=="42"))
    });
}
