//! The Problems window: File and Project tabs, severity filters, collapse and the preview.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{AppContext as _, TestAppContext};
use ide_core::{Diagnostic, IdeEvent, Pos, Range, Severity};
use ide_gpui::backend::BackendEvent;
use ide_gpui::problems::{Opt, ProblemsPanel, Tab};
use std::path::Path;

fn send(rig: &mut Rig, path: &Path, severity: Severity, line: u32) {
    let items = vec![Diagnostic {
        range: Range::new(Pos::new(line, 0), Pos::new(line, 2)),
        severity,
        message: "bad".into(),
        source: None,
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }];
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: path.to_path_buf().into(), source: "test".into(), items };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
}

#[gpui_kit::test]
fn tabs_filters_collapse_and_preview(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"l0\nl1\nl2\nl3\n"), ("b.txt", b"x\ny\n")]);
    let (a, b) = (rig.project().join("a.txt"), rig.project().join("b.txt"));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    send(&mut rig, &a, Severity::Error, 2);
    send(&mut rig, &b, Severity::Warning, 1);
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| cx.new(|cx| ProblemsPanel::new(backend, intel, editors, cx)));
    let shown =
        |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.arranged(cx).into_iter().map(|(f, _)| f).collect::<Vec<_>>());
    assert_eq!(shown(&rig), vec![a.clone()]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_tab(Tab::Project, cx)));
    assert_eq!(shown(&rig), vec![a.clone(), b.clone()]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(Opt::Warnings, cx)));
    assert_eq!(shown(&rig), vec![a.clone()]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.collapse_all(true, cx)));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.collapsed_count()), 1);
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.toggle(Opt::Preview, cx);
            p.select(a.clone(), Pos::new(2, 0), cx)
        })
    });
    let p = panel.clone();
    rig.until("the preview", move |cx| p.read_with(cx, |p, _| !p.preview_lines().is_empty()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.preview_lines()), vec!["l0", "l1", "l2", "l3"]);
}

#[gpui_kit::test]
fn a_warning_from_the_build_and_the_server_is_counted_once(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"l0\nl1\n")]);
    let path = rig.project().join("a.txt");
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    for source in ["build", "rust-analyzer"] {
        let items = vec![Diagnostic {
            range: Range::new(Pos::new(0, 0), Pos::new(0, 2)),
            severity: Severity::Warning,
            message: "unused variable".into(),
            source: None,
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        }];
        let event = IdeEvent::Diagnostics { path: path.clone().into(), source: source.into(), items };
        rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    }
    rig.cx.run_until_parked();
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    assert_eq!(rig.cx.read(|cx| ide_gpui::problems::counts(intel.read(cx))), (0, 1));
}

#[gpui_kit::test]
fn the_counts_with_thousands_of_problems_are_read_not_recomputed(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"l0\n")]);
    let path = rig.project().join("a.txt");
    let items: Vec<Diagnostic> = (0..5000)
        .map(|i| Diagnostic {
            range: Range::new(Pos::new(i, 0), Pos::new(i, 2)),
            severity: if i % 2 == 0 { Severity::Warning } else { Severity::Error },
            message: format!("problem number {i} with a message of some length"),
            source: None,
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        })
        .collect();
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: path.into(), source: "test".into(), items };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let start = std::time::Instant::now();
    let mut seen = (0, 0);
    for _ in 0..2000 {
        seen = intel.read_with(&rig.cx, |i, _| ide_gpui::problems::counts(i));
    }
    assert_eq!(seen, (2500, 2500));
    assert!(start.elapsed() < std::time::Duration::from_millis(250), "2000 reads took {:?}", start.elapsed());
}

#[gpui_kit::test]
fn the_options_menu_of_the_window_sorts_and_shows_the_preview(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"l0\n")]);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Problems, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.problems());
    type Check = fn(ide_gpui::problems::Options) -> bool;
    let checks: [(&str, Check); 2] = [("problems-menu-1", |o| o.by_severity), ("problems-menu-3", |o| o.preview)];
    for (item, on) in checks {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        let gear = rig.cx.debug_bounds("problems-options").expect("the options button").center();
        rig.cx.simulate_click(gear, gpui_kit::Modifiers::none());
        rig.cx.run_until_parked();
        let row = rig.cx.debug_bounds(item).unwrap_or_else(|| panic!("no {item}")).center();
        rig.cx.simulate_click(row, gpui_kit::Modifiers::none());
        rig.cx.run_until_parked();
        assert!(on(panel.read_with(&rig.cx, |p, _| p.options())), "{item}");
    }
}

#[gpui_kit::test]
fn a_project_errors_setting_that_cannot_be_saved_says_why(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n"), (".openidea/settings.toml", b"[editor\n")]);
    rig.trust();
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| cx.new(|cx| ProblemsPanel::new(backend, intel, editors, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_tsc_watch(true, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the error", move |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.contains("is not valid TOML")))
    });
    assert!(!panel.read_with(&rig.cx, |p, _| p.tsc_watch()));
}

#[gpui_kit::test]
fn gradle_kotlin_scripts_have_no_project_errors(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n"), ("java-conventions.gradle.kts", b"plugins {}\n")]);
    let (a, script) = (rig.project().join("a.txt"), rig.project().join("java-conventions.gradle.kts"));
    send(&mut rig, &a, Severity::Error, 0);
    send(&mut rig, &script, Severity::Error, 0);
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let files = intel.read_with(&rig.cx, |i, _| i.files().into_iter().map(|(f, _)| f).collect::<Vec<_>>());
    assert_eq!(files, vec![a]);
}

#[gpui_kit::test]
fn show_quick_fixes_on_a_problem_lists_the_fixes_of_its_place_and_applies_one(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    send(&mut rig, &file, Severity::Warning, 0);
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| cx.new(|cx| ProblemsPanel::new(backend, intel, editors, cx)));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.show_quick_fixes(file.clone(), Pos::new(0, 4), cx)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until_clocked("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    rig.cx.simulate_keystrokes("enter");
    rig.until("the fix", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "_let value = 1;\n");
}

fn quick_fixes_of(cx: &mut TestAppContext, open: &[&str]) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let other = 2;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    send(&mut rig, &file, Severity::Warning, 0);
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| cx.new(|cx| ProblemsPanel::new(backend, intel, editors, cx)));
    for (i, name) in open.iter().enumerate() {
        let path = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == i + 1));
    }
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.show_quick_fixes(file.clone(), Pos::new(0, 4), cx)));
    let ws = rig.ws.clone();
    rig.until_clocked("a.fk active", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until_clocked("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
    rig.cx.simulate_keystrokes("enter");
    rig.until("the fix", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "_let value = 1;\n");
}

#[gpui_kit::test]
fn show_quick_fixes_on_a_problem_in_a_background_tab_lists_and_applies_a_fix(cx: &mut TestAppContext) {
    quick_fixes_of(cx, &["a.fk", "b.fk"]);
}

#[gpui_kit::test]
fn show_quick_fixes_on_a_problem_in_a_file_not_open_yet_lists_and_applies_a_fix(cx: &mut TestAppContext) {
    quick_fixes_of(cx, &["b.fk"]);
}

#[gpui_kit::test]
fn the_selected_problem_follows_its_diagnostic_and_goes_when_it_is_gone(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"l0\nl1\nl2\nl3\n")]);
    let a = rig.project().join("a.txt");
    send(&mut rig, &a, Severity::Error, 1);
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| cx.new(|cx| ProblemsPanel::new(backend, intel, editors, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(a.clone(), Pos::new(1, 0), cx)));
    send(&mut rig, &a, Severity::Error, 3);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected()), Some((a.clone(), Pos::new(3, 0))));
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let none = IdeEvent::Diagnostics { path: a.clone().into(), source: "test".into(), items: Vec::new() };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(none))));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected()), None);
}

fn stale_server(project: &Path) {
    let languages = project.parent().unwrap().join("config/languages");
    let script = common::toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py"));
    let log = common::toml_str(project.parent().unwrap().join("fake_ls.log").display().to_string());
    std::fs::write(
        languages.join("stale.toml"),
        format!(
            "id = \"stale\"\nname = \"Stale\"\nextensions = [\"stl\"]\n\n[[language-servers]]\nname = \"stale-ls\"\ncommand = \"python3\"\nargs = [{script}]\nenv = {{ FAKE_LS_LOG = {log}, FAKE_LS_STALE = \"1\" }}\n"
        ),
    )
    .unwrap();
}

#[gpui_kit::test]
fn closing_an_edited_and_undone_file_leaves_no_diagnostics_of_the_closed_text(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake_with(cx, &[("a.stl", b"fn main() {}\n")], stale_server);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.stl");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("Unresolved ".to_owned(), window, cx)));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let shown = |rig: &Rig| intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&file).len());
    rig.until("the diagnostic of the edited text", |cx| {
        intel.read_with(cx, |i, _| !i.diagnostics_for(&file).is_empty())
    });
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.until("the undo", |cx| view.read_with(cx, |v, cx| v.text(cx)) == "fn main() {}\n");
    let end = std::time::Instant::now() + std::time::Duration::from_millis(500);
    rig.until("the time to pass", |_| std::time::Instant::now() >= end);
    assert_eq!(shown(&rig), 1, "the server does not report the undo, as rust-analyzer does not");
    rig.cx.simulate_keystrokes("cmd-w");
    rig.until("the tab closed", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().is_empty()));
    rig.until("no diagnostics of the closed text", |cx| {
        intel.read_with(cx, |i, _| i.diagnostics_for(&file).is_empty())
    });
}

#[gpui_kit::test]
fn a_problem_row_of_an_older_text_does_not_list_fixes_at_its_old_place(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    send(&mut rig, &file, Severity::Warning, 0);
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| cx.new(|cx| ProblemsPanel::new(backend, intel, editors, cx)));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("// moved\n".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.show_quick_fixes(file.clone(), Pos::new(0, 4), cx)));
    let ws = rig.ws.clone();
    rig.until_clocked("the notice", |cx| out_of_date_said(cx, &ws));
    assert!(!state.read_with(&rig.cx, |s, _| s.code_action_menu_state().open));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "// moved\nlet value = 1;\n");
    let notice = rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).notice().map(|n| n.1.clone()));
    assert_eq!(notice.as_deref(), Some("The problem is out of date: the file changed since it was reported"));
}

fn out_of_date_said(
    cx: &mut gpui_kit::VisualTestContext,
    ws: &gpui_kit::Entity<ide_gpui::workspace::Workspace>,
) -> bool {
    ws.read_with(cx, |w, cx| {
        w.overlay().read(cx).notice().is_some_and(|n| n.1.starts_with("The problem is out of date"))
    })
}

/// Edits `a.fk` (row 0 holds the problem, row 1 is another line) with `edit`, then asks for the fixes of the row at row 0.
/// The server stays silent about the edit unless it types `Unresolved`.
fn fixes_after(
    cx: &mut TestAppContext,
    edit: impl FnOnce(
        &mut ide_gpui::editor::DocView,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<ide_gpui::editor::DocView>,
    ),
    row: u32,
) -> bool {
    fixes_after_reported(cx, edit, row, 0)
}

fn fixes_after_reported(
    cx: &mut TestAppContext,
    edit: impl FnOnce(
        &mut ide_gpui::editor::DocView,
        &mut gpui_kit::Window,
        &mut gpui_kit::Context<ide_gpui::editor::DocView>,
    ),
    row: u32,
    reported: u32,
) -> bool {
    let (mut rig, _) =
        common::rig_fake(cx, &[("a.fk", b"let value = 1;\nlet other = 2;\n"), ("b.fk", b"let b = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (file, other) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    send(&mut rig, &file, Severity::Warning, reported);
    send(&mut rig, &other, Severity::Warning, 0);
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| cx.new(|cx| ProblemsPanel::new(backend, intel, editors, cx)));
    for (i, path) in [&other, &file].into_iter().enumerate() {
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == i + 1));
    }
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| view.update(cx, |v, cx| edit(v, window, cx)));
    rig.cx.run_until_parked();
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    if view.read_with(&rig.cx, |v, cx| v.text(cx)).contains("Unresolved") {
        rig.until("the server's answer", |cx| intel.read_with(cx, |i, _| i.diagnostics_for(&file).len() == 2));
    }
    let target = if row == 9 { other.clone() } else { file.clone() };
    let at = Pos::new(if row == 9 { 0 } else { row }, 4);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.show_quick_fixes(target.clone(), at, cx)));
    let ws = rig.ws.clone();
    let mut opened = false;
    rig.until_clocked("the list or the notice", |cx| {
        let active = ws.read_with(cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).state.clone()));
        opened = active.is_some_and(|s| s.read_with(cx, |s, _| s.code_action_menu_state().open));
        opened || out_of_date_said(cx, &ws)
    });
    opened
}

fn type_at(
    row: usize,
    text: &'static str,
) -> impl FnOnce(&mut ide_gpui::editor::DocView, &mut gpui_kit::Window, &mut gpui_kit::Context<ide_gpui::editor::DocView>)
{
    move |v, window, cx| {
        v.state.update(cx, |s, cx| {
            s.set_cursor_position(Position::new(row as u32, 0), window, cx);
            s.insert(text.to_owned(), window, cx);
        })
    }
}

#[gpui_kit::test]
fn show_quick_fixes_still_lists_fixes_after_a_keystroke_on_a_line_below_the_problem(cx: &mut TestAppContext) {
    assert!(fixes_after(cx, type_at(1, "x"), 0));
}

#[gpui_kit::test]
fn show_quick_fixes_lists_fixes_of_a_problem_the_server_reported_after_the_keystroke(cx: &mut TestAppContext) {
    assert!(fixes_after(cx, type_at(1, "Unresolved "), 1));
}

#[gpui_kit::test]
fn show_quick_fixes_lists_fixes_of_another_file_while_this_one_is_edited(cx: &mut TestAppContext) {
    assert!(fixes_after(cx, type_at(0, "// edited\n"), 9));
}

#[gpui_kit::test]
fn show_quick_fixes_still_lists_fixes_after_typing_within_a_line_above_with_the_same_line_count(
    cx: &mut TestAppContext,
) {
    assert!(fixes_after_reported(cx, type_at(0, "x"), 1, 1));
}

#[gpui_kit::test]
fn show_quick_fixes_refuses_a_problem_below_a_newline_inserted_above(cx: &mut TestAppContext) {
    assert!(!fixes_after_reported(cx, type_at(0, "\n"), 1, 1));
}

#[gpui_kit::test]
fn a_newline_above_a_problem_marks_its_row_out_of_date_until_the_next_report(cx: &mut TestAppContext) {
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", b"let value = 1;\nlet other = 2;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    send(&mut rig, &file, Severity::Warning, 1);
    rig.cx.run_until_parked();
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let old =
        |rig: &Rig, line: u32| editors.read_with(&rig.cx, |e, cx| ide_gpui::problems::out_of_date(e, &file, line, cx));
    assert!(!old(&rig, 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_cursor_position(Position::new(0, 0), window, cx);
            s.insert("\n".to_owned(), window, cx)
        })
    });
    rig.cx.run_until_parked();
    assert!(old(&rig, 1), "the problem reported at line 2 now sits on line 3");
    let other = rig.project().join("b.fk");
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| ide_gpui::problems::out_of_date(w.editors().read(cx), &other, 1, cx)));
    send(&mut rig, &file, Severity::Warning, 2);
    rig.until("the next report", |cx| !editors.read_with(cx, |e, cx| ide_gpui::problems::out_of_date(e, &file, 2, cx)));
}

#[gpui_kit::test]
fn a_problem_between_two_edits_stays_current(cx: &mut TestAppContext) {
    let text = (0..30).map(|i| format!("let v{i} = {i};\n")).collect::<String>();
    let (mut rig, _) = common::rig_fake(cx, &[("a.fk", text.as_bytes())]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    send(&mut rig, &file, Severity::Warning, 10);
    rig.cx.run_until_parked();
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let old =
        |rig: &Rig, line: u32| editors.read_with(&rig.cx, |e, cx| ide_gpui::problems::out_of_date(e, &file, line, cx));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    for row in [2, 20] {
        rig.cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.set_cursor_position(Position::new(row, 0), window, cx);
                s.insert("x".to_owned(), window, cx)
            })
        });
    }
    rig.cx.run_until_parked();
    assert!(old(&rig, 2) && old(&rig, 20), "the edited lines are out of date");
    assert!(!old(&rig, 10), "the line between the edits did not change");
}

#[gpui_kit::test]
fn only_the_producer_that_reported_again_clears_its_stale_rows(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n")]);
    let file = rig.project().join("a.txt");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let (view, panel, intel) =
        ws.read_with(&rig.cx, |w, cx| (w.active_editor(cx).unwrap(), w.problems(), w.intel().clone()));
    let report = |rig: &mut Rig, source: &str, messages: &[&str]| {
        let items = messages
            .iter()
            .map(|message| Diagnostic {
                range: Range::new(Pos::new(1, 0), Pos::new(1, 2)),
                severity: Severity::Warning,
                message: message.to_string(),
                source: None,
                code: None,
                unnecessary: false,
                deprecated: false,
                server: None,
            })
            .collect();
        rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.publish(file.clone(), source, items, cx)));
        rig.cx.run_until_parked();
    };
    let stale = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.stale_messages(&file, cx));
    report(&mut rig, "build", &["compiler", "shared"]);
    report(&mut rig, "linter", &["lint", "shared"]);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| type_at(0, "\n")(v, window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(stale(&rig).len(), 3);
    report(&mut rig, "linter", &["lint", "shared"]);
    assert_eq!(stale(&rig), ["compiler"]);
    report(&mut rig, "linter", &[]);
    assert_eq!(stale(&rig).len(), 2);
    report(&mut rig, "build", &["compiler"]);
    assert!(stale(&rig).is_empty());
}

#[gpui_kit::test]
fn group_by_inspection_lists_the_problems_under_what_reported_them(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"l0\nl1\nl2\n")]);
    let a = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let problem = |line, code: &str| Diagnostic {
        range: Range::new(Pos::new(line, 0), Pos::new(line, 2)),
        severity: Severity::Error,
        message: format!("bad {line}"),
        source: Some("eslint".into()),
        code: Some(code.into()),
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let items = vec![problem(0, "semi"), problem(1, "no-undef"), problem(2, "semi")];
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: a.into(), source: "eslint".into(), items };
    rig.cx.update(|_, cx| {
        events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event)));
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Problems, cx));
    });
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.problems());
    let click = |rig: &mut Rig, name: &'static str| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        let at = rig.cx.debug_bounds(name).unwrap_or_else(|| panic!("no {name}")).center();
        rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    };
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("problem-inspection-0-0").is_none(), "off by default");
    click(&mut rig, "problems-options");
    click(&mut rig, "problems-menu-6");
    assert!(panel.read_with(&rig.cx, |p, _| p.options().by_inspection));
    assert!(rig.cx.debug_bounds("problem-inspection-0-1").is_some(), "two inspections");
    let gap = |rig: &mut Rig| {
        let top = |rig: &mut Rig, name| rig.cx.debug_bounds(name).expect("an inspection").top();
        top(rig, "problem-inspection-0-1") - top(rig, "problem-inspection-0-0")
    };
    let open = gap(&mut rig);
    click(&mut rig, "problem-inspection-0-0");
    assert!(gap(&mut rig) < open, "a click folds the inspection's problems");
}
