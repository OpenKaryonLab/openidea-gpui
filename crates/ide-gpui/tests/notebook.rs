//! The notebook editor against a real IPython kernel: cells run and show their output, an error shows its traceback,
//! and Jupyter Variables lists the kernel's values. Skipped when no Python with ipykernel is found
//! (`OPENIDEA_TEST_PYTHON`, else `python3`).

mod common;

use common::rig_with;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::notebook::{NotebookView, Output, VariablesPanel, mime_text, outputs};
use ide_gpui::workspace::ToolId;
use std::process::Command;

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
    let ok = Command::new(&python).args(["-c", "import ipykernel"]).output().is_ok_and(|o| o.status.success());
    ok.then_some(python)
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
    rig.until("the notebook to be written", |_| std::fs::read_to_string(&path).is_ok_and(|t| t.contains("x = 7")));
    assert!(!view.read_with(&rig.cx, |v, cx| v.is_dirty(cx)));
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
