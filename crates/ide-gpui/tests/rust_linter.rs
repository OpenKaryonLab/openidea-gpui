//! The Rust external linter against a real rust-analyzer and cargo: choosing Clippy with extra arguments in
//! Code › Rust External Linter, its warning after a save, the background task while it runs, and its fix
//! applied with Alt+Enter.

mod common;

use gpui_kit::component::input::Position;
use gpui_kit::{TestAppContext, VisualTestContext};
use ide_core::Severity;
use std::collections::BTreeSet;
use std::time::Duration;

const MANIFEST: &[u8] = b"[package]\nname = \"lint\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n";
const MAIN: &[u8] =
    b"fn main() {\n    let v: Vec<i32> = Vec::new();\n    if v.len() == 0 {\n        println!(\"empty\");\n    }\n}\n";
/// Runs in every check and takes a while: the status bar shows only tasks that last.
const BUILD: &[u8] = b"fn main() {\n    println!(\"cargo:rerun-if-changed=missing\");\n    std::thread::sleep(std::time::Duration::from_secs(2));\n}\n";

fn on_path(tool: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join(tool).is_file()))
}

/// The project under its real path, as the language server sees it: the temporary folder is reached through a
/// link on macOS (/var -> /private/var).
fn real(project: &std::path::Path) -> std::path::PathBuf {
    let real = std::fs::canonicalize(project).unwrap();
    real.to_str().and_then(|p| p.strip_prefix(r"\\?\")).map(std::path::PathBuf::from).unwrap_or(real)
}

/// The editor's and the status bar's timers run on the test clock.
fn settle(cx: &mut VisualTestContext) {
    cx.executor().advance_clock(Duration::from_millis(100));
    cx.update(|window, _| window.refresh());
}

#[gpui_kit::test]
fn clippy_chosen_with_extra_arguments_reports_its_lint_on_save_and_alt_enter_applies_its_fix(cx: &mut TestAppContext) {
    let clippy = std::process::Command::new("cargo").args(["clippy", "--version"]).output();
    if !on_path("rust-analyzer") || !clippy.is_ok_and(|o| o.status.success()) {
        println!("skipped: rust-analyzer or cargo clippy is not installed");
        return;
    }
    let mut rig = common::rig_with(cx, &[("Cargo.toml", MANIFEST), ("build.rs", BUILD), ("src/main.rs", MAIN)]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));

    // Code › Rust External Linter: Clippy, with the lint denied so its severity shows the arguments arrived.
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.choose_rust_linter(window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let labels = overlay.read_with(&rig.cx, |o, _| o.labels());
    assert_eq!(labels, ["Cargo Check", "Clippy", "Don't Run on Save", "Cancel"]);
    assert!(overlay.read_with(&rig.cx, |o, _| {
        o.body().unwrap().contains("cargo check in this project each time a file is saved")
    }));
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned()).expect("the arguments field");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("-- -D clippy::len_zero", window, cx)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Clippy", window, cx)));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.until("the setting", |_| {
        let rust = ide_host::ops::project::settings_get(&backend.host, &backend.window).languages.rust;
        rust.check_command == "clippy" && rust.check_args == "-- -D clippy::len_zero"
    });

    let path = real(&rig.project()).join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let status = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    let lint = |cx: &mut VisualTestContext| {
        intel
            .read_with(cx, |i, _| i.diagnostics_for(&path))
            .into_iter()
            .find(|d| d.message.contains("length comparison"))
    };
    let mut tasks = BTreeSet::new();
    let mut saved = std::time::Instant::now() - Duration::from_secs(60);
    rig.until("the clippy lint", |cx| {
        settle(cx);
        tasks.extend(status.read_with(cx, |s, _| s.tasks()).into_iter().map(|(title, _)| title));
        // Saving runs the check; until the server is up a save may come too early.
        if saved.elapsed() > Duration::from_secs(10) {
            view.update(cx, |v, cx| v.save(cx));
            saved = std::time::Instant::now();
        }
        lint(cx).is_some()
    });
    let found = lint(&mut rig.cx).unwrap();
    assert_eq!(found.severity, Severity::Error, "-D clippy::len_zero reached clippy: {found:?}");
    assert_eq!(found.range.start.line, 2);
    // The check stays in the status bar a moment after it ends.
    for _ in 0..20 {
        settle(&mut rig.cx);
        tasks.extend(status.read_with(&rig.cx, |s, _| s.tasks()).into_iter().map(|(title, _)| title));
    }
    println!("background tasks: {tasks:?}");
    assert!(tasks.iter().any(|t| t.contains("clippy")), "the status bar showed clippy running: {tasks:?}");

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(found.range.start.line, found.range.start.col + 1), window, cx);
    });
    rig.cx.simulate_keystrokes("alt-enter");
    let fix = |cx: &mut VisualTestContext| {
        state.read_with(cx, |s, _| {
            let menu = s.code_action_menu_state();
            menu.open.then(|| menu.items.iter().position(|i| i.action.title.contains("is_empty()"))).flatten()
        })
    };
    rig.until("the fix", |cx| fix(cx).is_some());
    let titles = state.read_with(&rig.cx, |s, _| {
        s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect::<Vec<_>>()
    });
    println!("actions: {titles:?}");
    for _ in 0..fix(&mut rig.cx).unwrap() {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.until("the fixed text", |cx| view.read_with(cx, |v, cx| v.text(cx)).contains("if v.is_empty() {"));
}

/// Run external linter on the fly: the edit is never saved by the test, only the idle save (a second of the test
/// clock after the last edit) makes the external tool report on the typed text.
fn on_the_fly(cx: &mut TestAppContext, command: &str, typed: &str, message: &str) {
    let clippy = std::process::Command::new("cargo").args(["clippy", "--version"]).output();
    if !on_path("rust-analyzer") || !clippy.is_ok_and(|o| o.status.success()) {
        println!("skipped: rust-analyzer or cargo clippy is not installed");
        return;
    }
    let settings = format!("[languages.rust]\ncheckOnTheFly = true\ncheckCommand = \"{command}\"\n");
    let mut rig = common::rig_prepared(cx, &[("Cargo.toml", MANIFEST), ("src/main.rs", MAIN)], false, move |project| {
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("settings.toml"), settings).unwrap();
    });
    rig.trust();
    let path = real(&rig.project()).join("src/main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let edit = |cx: &mut VisualTestContext, text: &str| {
        state.update_in(cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_selected_range(0..0, cx);
        });
        cx.simulate_input(text);
    };
    edit(&mut rig.cx, typed);
    let mut edited = std::time::Instant::now();
    rig.until("the external diagnostic", |cx| {
        settle(cx);
        // Until the server is up a save comes too early: a later edit starts the pause again.
        if edited.elapsed() > Duration::from_secs(15) {
            edit(cx, "\n");
            edited = std::time::Instant::now();
        }
        intel.read_with(cx, |i, _| i.diagnostics_for(&path)).iter().any(|d| d.message.contains(message))
    });
    assert!(std::fs::read_to_string(&path).unwrap().contains(typed.trim()), "the idle save wrote the typed text");
}

#[gpui_kit::test]
fn cargo_check_reports_on_the_typed_text_after_a_pause_without_a_save(cx: &mut TestAppContext) {
    on_the_fly(cx, "check", "const BIG: u8 = 256;\n", "out of range");
}

#[gpui_kit::test]
fn clippy_reports_on_the_typed_text_after_a_pause_without_a_save(cx: &mut TestAppContext) {
    on_the_fly(cx, "clippy", "fn unused() { let v: Vec<i32> = Vec::new(); if v.len() == 0 {} }\n", "length comparison");
}
