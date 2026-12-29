//! Rust: Run external linter on the fly. A Rust file is saved a second after typing stops, as an automatic save
//! without the actions on save, so the language server sees `didSave` and runs its external check. The Rust
//! language is served by the fake server, which logs what it is asked; time is the test clock.

mod common;

use common::{Rig, rig_prepared, toml_str};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;
use std::path::Path;
use std::time::Duration;

const MAIN: &str = "let a = 1;\nlet b = 2;\n";

fn rig_rust(cx: &mut TestAppContext, settings: &str, trusted: bool, files: &[(&str, &[u8])]) -> Rig {
    rig_rust_with(cx, settings, trusted, files, |_| {})
}

fn rig_rust_with(
    cx: &mut TestAppContext,
    settings: &str,
    trusted: bool,
    files: &[(&str, &[u8])],
    extra: impl FnOnce(&Path) + 'static,
) -> Rig {
    let settings = settings.to_owned();
    let mut rig = rig_prepared(cx, files, false, move |project| {
        extra(project);
        let base = project.parent().unwrap();
        let languages = base.join("config/languages");
        std::fs::create_dir_all(&languages).unwrap();
        std::fs::write(base.join("config/settings.toml"), settings).unwrap();
        let script = toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py"));
        let log = toml_str(base.join("fake_ls.log").display().to_string());
        std::fs::write(
            languages.join("rust.toml"),
            format!(
                "id = \"rust\"\nname = \"Rust\"\nextensions = [\"rs\"]\n\n[[language-servers]]\nname = \"fake-ls\"\ncommand = \"python3\"\nargs = [{script}]\nenv = {{ FAKE_LS_LOG = {log}, FAKE_LS_SAVE = \"1\" }}\n"
            ),
        )
        .unwrap();
    });
    if trusted {
        rig.trust();
    }
    rig
}

fn open(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    let before = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().len());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == before + 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    view
}

fn asked(log: &Path, method: &str) -> usize {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    text.lines().filter(|l| l.split(' ').next() == Some(method)).count()
}

fn open_served(rig: &mut Rig, name: &str) -> Entity<DocView> {
    let log = rig.dir.path().join("fake_ls.log");
    let view = open(rig, name);
    rig.until("the server has the file", |_| asked(&log, "textDocument/didOpen") >= 1);
    view
}

fn type_at_start(rig: &mut Rig, view: &Entity<DocView>, text: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(0..0, cx);
    });
    rig.cx.simulate_input(text);
}

fn disk(rig: &Rig, name: &str) -> String {
    std::fs::read_to_string(rig.project().join(name)).unwrap()
}

/// Lets the host and the file watcher answer what was asked, with the test clock standing still.
fn quiesce(rig: &mut Rig) {
    for _ in 0..40 {
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn advance(rig: &mut Rig, ms: u64) {
    rig.cx.executor().advance_clock(Duration::from_millis(ms));
    quiesce(rig);
}

const ON: &str = "[languages.rust]\ncheckOnTheFly = true\n";

#[gpui_kit::test]
fn with_the_option_off_typing_never_saves(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, "", true, &[("a.rs", MAIN.as_bytes())]);
    let view = open_served(&mut rig, "a.rs");
    let log = rig.dir.path().join("fake_ls.log");
    type_at_start(&mut rig, &view, "x");
    for _ in 0..5 {
        advance(&mut rig, 1000);
    }
    assert!(view.read_with(&rig.cx, |v, _| v.is_dirty()));
    assert_eq!(disk(&rig, "a.rs"), MAIN);
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
}

#[gpui_kit::test]
fn with_on_save_off_the_option_does_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_rust(
        cx,
        "[languages.rust]\ncheckOnTheFly = true\ncheckOnSave = false\n",
        true,
        &[("a.rs", MAIN.as_bytes())],
    );
    let view = open_served(&mut rig, "a.rs");
    let log = rig.dir.path().join("fake_ls.log");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), MAIN);
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
}

#[gpui_kit::test]
fn a_burst_of_edits_saves_once_a_second_after_the_last_and_an_edit_resets_the_wait(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let view = open_served(&mut rig, "a.rs");
    let log = rig.dir.path().join("fake_ls.log");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 900);
    type_at_start(&mut rig, &view, "y");
    advance(&mut rig, 900);
    type_at_start(&mut rig, &view, "z");
    advance(&mut rig, 999);
    assert_eq!(asked(&log, "textDocument/didSave"), 0, "the wait restarted at each edit");
    assert_eq!(disk(&rig, "a.rs"), MAIN);

    rig.cx.executor().advance_clock(Duration::from_millis(1));
    rig.until("the idle save", |cx| {
        cx.run_until_parked();
        asked(&log, "textDocument/didSave") == 1
    });
    assert_eq!(disk(&rig, "a.rs"), format!("zyx{MAIN}"));
    advance(&mut rig, 5000);
    assert_eq!(asked(&log, "textDocument/didSave"), 1, "one check for the burst");
    assert!(!view.read_with(&rig.cx, |v, _| v.is_dirty()));
}

#[gpui_kit::test]
fn an_explicit_save_before_the_pause_leaves_one_save_in_all(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let view = open_served(&mut rig, "a.rs");
    let log = rig.dir.path().join("fake_ls.log");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 500);
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    rig.until("the save", |cx| {
        cx.run_until_parked();
        asked(&log, "textDocument/didSave") == 1
    });
    advance(&mut rig, 5000);
    assert_eq!(asked(&log, "textDocument/didSave"), 1);
    assert_eq!(disk(&rig, "a.rs"), format!("x{MAIN}"));
}

#[gpui_kit::test]
fn only_the_edited_file_is_written(cx: &mut TestAppContext) {
    let mut rig = rig_rust(
        cx,
        "[files]\nautoSave = false\n\n[languages.rust]\ncheckOnTheFly = true\n",
        true,
        &[("a.rs", MAIN.as_bytes()), ("notes.txt", b"notes\n")],
    );
    let notes = open(&mut rig, "notes.txt");
    let log = rig.dir.path().join("fake_ls.log");
    type_at_start(&mut rig, &notes, "n");
    let view = open_served(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 1000);
    rig.until("the idle save", |cx| {
        cx.run_until_parked();
        asked(&log, "textDocument/didSave") == 1
    });
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), format!("x{MAIN}"));
    assert_eq!(disk(&rig, "notes.txt"), "notes\n");
    assert!(notes.read_with(&rig.cx, |v, _| v.is_dirty()), "the other unsaved file stays unsaved");
}

#[gpui_kit::test]
fn a_read_only_file_is_not_written(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let view = open_served(&mut rig, "a.rs");
    let log = rig.dir.path().join("fake_ls.log");
    type_at_start(&mut rig, &view, "x");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.set_read_only(true, cx)));
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), MAIN);
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
}

#[gpui_kit::test]
fn an_untrusted_project_is_not_written(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, false, &[("a.rs", MAIN.as_bytes())]);
    let view = open(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 5000);
    assert!(view.read_with(&rig.cx, |v, _| v.is_dirty()));
    assert_eq!(disk(&rig, "a.rs"), MAIN);
}

#[gpui_kit::test]
fn a_file_changed_on_disk_is_not_overwritten(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let view = open_served(&mut rig, "a.rs");
    let log = rig.dir.path().join("fake_ls.log");
    type_at_start(&mut rig, &view, "x");
    quiesce(&mut rig);
    std::fs::write(rig.project().join("a.rs"), "// changed elsewhere\n").unwrap();
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), "// changed elsewhere\n");
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
    assert!(view.read_with(&rig.cx, |v, cx| v.text(cx).starts_with('x')), "the typed text stays");
}

#[gpui_kit::test]
fn the_idle_save_does_not_format_but_a_later_explicit_save_does(cx: &mut TestAppContext) {
    let mut rig = rig_rust(
        cx,
        "[editor]\nformatOnSave = true\n\n[languages.rust]\ncheckOnTheFly = true\n",
        true,
        &[("a.rs", MAIN.as_bytes())],
    );
    let log = rig.dir.path().join("fake_ls.log");
    let view = open_served(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 1000);
    rig.until("the idle save", |cx| {
        cx.run_until_parked();
        asked(&log, "textDocument/didSave") == 1
    });
    let typed = format!("x{MAIN}");
    assert_eq!(disk(&rig, "a.rs"), typed);
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), typed);
    assert_eq!(asked(&log, "textDocument/formatting"), 0, "no reformat under the typist");

    type_at_start(&mut rig, &view, "y");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    let file = rig.project().join("a.rs");
    rig.until("the explicit save with its steps", |cx| {
        cx.run_until_parked();
        asked(&log, "textDocument/didSave") == 2 && std::fs::read_to_string(&file).unwrap().starts_with("LET")
    });
    assert_eq!(asked(&log, "textDocument/formatting"), 1);
}

fn answer(rig: &mut Rig, label: &'static str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn nothing_is_written_under_the_close_prompt_and_dont_save_leaves_the_file_alone(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let log = rig.dir.path().join("fake_ls.log");
    let view = open_served(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 500);
    rig.cx.dispatch_action(ide_gpui::workspace::CloseTab);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.title().is_some()));
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), MAIN);
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
    answer(&mut rig, "Don't Save");
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), MAIN);
}

#[gpui_kit::test]
fn nothing_is_written_under_the_quit_prompt(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let log = rig.dir.path().join("fake_ls.log");
    let view = open_served(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 500);
    rig.cx.dispatch_action(ide_gpui::workspace::Quit);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.title().is_some()));
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), MAIN);
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
    answer(&mut rig, "Cancel");
}

#[gpui_kit::test]
fn restored_text_is_not_written_until_the_user_saves(cx: &mut TestAppContext) {
    let mut rig = rig_rust_with(cx, ON, true, &[("a.rs", MAIN.as_bytes())], |project| {
        let base = project.parent().unwrap();
        let recovery = base.join("data/recovery");
        std::fs::create_dir_all(&recovery).unwrap();
        std::fs::write(recovery.join("old.lock"), "").unwrap();
        // The root as the rig opens it, the file as the host spells it.
        let root = project.canonicalize().unwrap();
        let entry = ide_gpui::recovery::Entry {
            path: dunce::canonicalize(project).unwrap().join("a.rs"),
            root,
            base: None,
            text: format!("x{MAIN}"),
            lock: "old.lock".into(),
            mode: None,
        };
        std::fs::write(recovery.join("1.json"), serde_json::to_vec(&entry).unwrap()).unwrap();
    });
    let log = rig.dir.path().join("fake_ls.log");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.title().is_some()));
    answer(&mut rig, "Restore");
    let ws = rig.ws.clone();
    rig.until("the restored text", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).text(cx).starts_with('x')))
    });
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), MAIN);
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
}

#[gpui_kit::test]
fn typing_in_two_views_of_one_file_keeps_one_pause_and_one_save(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let log = rig.dir.path().join("fake_ls.log");
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open_served(&mut rig, "a.rs");
    rig.cx.simulate_keystrokes("cmd-\\");
    let ws = rig.ws.clone();
    rig.until("two views", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).shown().len() == 2));
    let views = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).shown());
    type_at_start(&mut rig, &views[0], "x");
    advance(&mut rig, 900);
    type_at_start(&mut rig, &views[1], "y");
    advance(&mut rig, 999);
    assert_eq!(asked(&log, "textDocument/didSave"), 0, "the second view's edit restarted the one pause");
    rig.cx.executor().advance_clock(Duration::from_millis(1));
    rig.until("the save", |cx| {
        cx.run_until_parked();
        asked(&log, "textDocument/didSave") == 1
    });
    advance(&mut rig, 5000);
    assert_eq!(asked(&log, "textDocument/didSave"), 1);
}

#[gpui_kit::test]
fn switching_the_option_off_while_the_pause_runs_cancels_the_save(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let log = rig.dir.path().join("fake_ls.log");
    let view = open_served(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    advance(&mut rig, 500);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Global,
        "languages.rust.checkOnTheFly".into(),
        "false".into(),
    )
    .unwrap();
    advance(&mut rig, 5000);
    assert_eq!(disk(&rig, "a.rs"), MAIN);
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
}

#[gpui_kit::test]
fn an_explicit_save_arriving_with_the_pause_still_runs_the_save_steps(cx: &mut TestAppContext) {
    let mut rig = rig_rust(
        cx,
        "[editor]\nformatOnSave = true\n\n[languages.rust]\ncheckOnTheFly = true\n",
        true,
        &[("a.rs", MAIN.as_bytes())],
    );
    let log = rig.dir.path().join("fake_ls.log");
    let view = open_served(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    rig.cx.executor().advance_clock(Duration::from_millis(1000));
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    let file = rig.project().join("a.rs");
    rig.until("the explicit save with its steps", |cx| {
        cx.run_until_parked();
        std::fs::read_to_string(&file).unwrap().starts_with("LET")
    });
    advance(&mut rig, 5000);
    assert_eq!(asked(&log, "textDocument/formatting"), 1);
    assert!(disk(&rig, "a.rs").starts_with("LET"), "the explicit save formatted the text");
}

#[gpui_kit::test]
fn after_a_refused_idle_save_and_keep_my_version_the_pause_writes_nothing_more(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let log = rig.dir.path().join("fake_ls.log");
    let view = open_served(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    quiesce(&mut rig);
    std::fs::write(rig.project().join("a.rs"), "// changed elsewhere\n").unwrap();
    advance(&mut rig, 1000);
    rig.until("the refusal", |cx| view.read_with(cx, |v, _| v.conflict.is_some()));
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.keep_mine(cx)));
    type_at_start(&mut rig, &view, "y");
    advance(&mut rig, 1000);
    type_at_start(&mut rig, &view, "z");
    advance(&mut rig, 5000);
    assert!(view.read_with(&rig.cx, |v, _| v.conflict.is_none()), "no second attempt was refused");
    assert_eq!(disk(&rig, "a.rs"), "// changed elsewhere\n");
    assert_eq!(asked(&log, "textDocument/didSave"), 0);
}

/// The watcher can report the change before the pause ends: the save is then not even tried.
#[gpui_kit::test]
fn after_keep_my_version_of_a_change_the_watcher_saw_the_pause_writes_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_rust(cx, ON, true, &[("a.rs", MAIN.as_bytes())]);
    let log = rig.dir.path().join("fake_ls.log");
    let view = open_served(&mut rig, "a.rs");
    type_at_start(&mut rig, &view, "x");
    quiesce(&mut rig);
    std::fs::write(rig.project().join("a.rs"), "// changed elsewhere\n").unwrap();
    rig.until("the watcher", |cx| view.read_with(cx, |v, _| v.conflict.is_some()));
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.keep_mine(cx)));
    type_at_start(&mut rig, &view, "y");
    advance(&mut rig, 5000);
    assert!(view.read_with(&rig.cx, |v, _| v.conflict.is_none()), "no save was refused");
    assert_eq!(disk(&rig, "a.rs"), "// changed elsewhere\n");
    assert_eq!(asked(&log, "textDocument/didSave"), 0);

    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    rig.until("the explicit save", |cx| {
        cx.run_until_parked();
        asked(&log, "textDocument/didSave") == 1
    });
    assert!(disk(&rig, "a.rs").starts_with("yxlet"));
}
