//! TypeScript: typing `;` or `}` formats the statement or block with the language service (`textDocument/onTypeFormatting`),
//! against the fake language server standing in for vtsls. It answers a typed character with the character and a `!`.

mod common;

use common::{Rig, rig_fake_with, toml_str};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};
use std::time::Duration;

const SAVE: &str = if cfg!(target_os = "macos") { "cmd-s" } else { "ctrl-s" };

/// `trigger_chars`: what the fake server advertises (`semicolon`: only `;`, else `;` and `}`).
fn setup(
    cx: &mut TestAppContext,
    name: &str,
    text: &str,
    settings: &'static str,
    trigger_chars: &'static str,
) -> (Rig, Entity<EditorState>) {
    let (mut rig, _) = rig_fake_with(cx, &[(name, text.as_bytes())], |root| {
        let base = root.parent().unwrap();
        let script = toml_str(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py"));
        let log = toml_str(base.join("fake_ls.log").display().to_string());
        for (id, ext) in [("typescript", "ts"), ("typescriptreact", "tsx")] {
            std::fs::write(
                base.join(format!("config/languages/{id}.toml")),
                format!(
                    "id = \"{id}\"\nname = \"{id}\"\nextensions = [\"{ext}\"]\nformatter = {{ tool = \"prettier\", parser = \"typescript\", range = true }}\n\n[[language-servers]]\nname = \"fake-{id}\"\ncommand = \"python3\"\nargs = [{script}]\nenv = {{ FAKE_LS_LOG = {log}, FAKE_LS_ONTYPE = \"{trigger_chars}\" }}\n"
                ),
            )
            .unwrap();
        }
        std::fs::create_dir_all(root.join(".openidea")).unwrap();
        std::fs::write(root.join(".openidea/settings.toml"), settings).unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    rig.until("the text", |cx| s.read_with(cx, |s, _| s.text().len() == text.len()));
    let end = text.len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(end..end, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    // The server has the document before the first keystroke: the typing is then one change after it.
    wait_for(&mut rig, "the document on the server", |r| r.asked("textDocument/didOpen") == 1);
    (rig, state)
}

const ON: &str = "[languages.typescript]\nformatOnType = true\n";

fn text(rig: &Rig, state: &Entity<EditorState>) -> String {
    state.read_with(&rig.cx, |s, _| s.text().to_string())
}

fn caret(rig: &Rig, state: &Entity<EditorState>) -> std::ops::Range<usize> {
    state.read_with(&rig.cx, |s, _| s.selected_range())
}

fn wait_for(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    let mut last = std::time::Instant::now();
    while !done(rig) {
        let now = std::time::Instant::now();
        assert!(now < end, "timed out waiting for {what}");
        // No faster than the wall clock: a request gives up once the host has not had the text for two seconds.
        rig.cx.executor().advance_clock((now - last).min(Duration::from_millis(50)));
        last = now;
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Lets everything in flight arrive.
fn settle(rig: &mut Rig) {
    rig.settle(Duration::from_millis(500));
}

fn requests(rig: &Rig, method: &str) -> Vec<serde_json::Value> {
    let log = std::fs::read_to_string(rig.dir.path().join("fake_ls.log")).unwrap_or_default();
    log.lines()
        .filter_map(|l| l.strip_prefix(method)?.strip_prefix(' '))
        .filter_map(|json| serde_json::from_str(json).ok())
        .collect()
}

#[gpui_kit::test]
fn a_semicolon_formats_the_statement_and_a_brace_the_block(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "let a = 1", ON, "all");
    rig.cx.simulate_keystrokes(";");
    let s = state.clone();
    wait_for(&mut rig, "the formatted statement", |r| text(r, &s) == "let a = 1;!");
    let asked = requests(&rig, "textDocument/onTypeFormatting");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["ch"], ";");
    assert_eq!(asked[0]["position"], serde_json::json!({ "line": 0, "character": 10 }));
    assert_eq!(asked[0]["options"]["insertSpaces"], true);

    rig.cx.simulate_keystrokes("enter }");
    wait_for(&mut rig, "the formatted block", |r| text(r, &s).ends_with("\n}!"));
    let asked = requests(&rig, "textDocument/onTypeFormatting");
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[1]["ch"], "}");
    assert_eq!(rig.asked("textDocument/formatting") + rig.asked("textDocument/rangeFormatting"), 0);
}

#[gpui_kit::test]
fn a_tsx_file_formats_too(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.tsx", "let a = 1", ON, "all");
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the formatted statement", |r| text(r, &state) == "let a = 1;!");
}

#[gpui_kit::test]
fn nothing_is_asked_with_the_setting_off(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "let a = 1", "", "all");
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the change on the server", |r| r.asked("textDocument/didChange") > 0);
    settle(&mut rig);
    assert_eq!(text(&rig, &state), "let a = 1;");
    assert_eq!(rig.asked("textDocument/onTypeFormatting"), 0);
}

#[gpui_kit::test]
fn a_trigger_the_server_does_not_list_asks_nothing(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "if (a) {\n", ON, "semicolon");
    rig.cx.simulate_keystrokes("}");
    wait_for(&mut rig, "the change on the server", |r| r.asked("textDocument/didChange") > 0);
    settle(&mut rig);
    assert_eq!(text(&rig, &state), "if (a) {\n}");
    assert_eq!(rig.asked("textDocument/onTypeFormatting"), 0);
}

/// The ids of the on-type requests the server saw, and whether the client cancelled that very one.
fn ontype_ids(rig: &Rig) -> Vec<serde_json::Value> {
    requests(rig, "ontype-id")
}

fn cancelled(rig: &Rig, id: &serde_json::Value) -> bool {
    requests(rig, "$/cancelRequest").iter().any(|p| p["id"] == *id)
}

fn slow(rig: &Rig) {
    std::fs::write(rig.dir.path().join("fake_ls.log.slow_ontype"), "").unwrap();
}

#[gpui_kit::test]
fn an_answer_after_more_typing_is_dropped_and_the_request_cancelled(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "let a = 1", ON, "all");
    slow(&rig);
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the request", |r| ontype_ids(r).len() == 1);
    let id = ontype_ids(&rig)[0].clone();
    rig.cx.simulate_keystrokes("x");
    wait_for(&mut rig, "the cancellation", |r| cancelled(r, &id));
    settle(&mut rig);
    assert_eq!(text(&rig, &state), "let a = 1;x");
}

#[gpui_kit::test]
fn an_answer_after_the_caret_moved_is_dropped_and_the_request_cancelled(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "let a = 1", ON, "all");
    slow(&rig);
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the request", |r| ontype_ids(r).len() == 1);
    let id = ontype_ids(&rig)[0].clone();
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(2..2, cx));
    wait_for(&mut rig, "the cancellation", |r| cancelled(r, &id));
    settle(&mut rig);
    assert_eq!(text(&rig, &state), "let a = 1;");
    assert_eq!(caret(&rig, &state), 2..2);
}

#[gpui_kit::test]
fn the_caret_stays_and_formatting_is_its_own_undo_step(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "let a = 1\nlet b = 2", ON, "all");
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(9..9, cx));
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the formatted statement", |r| text(r, &state) == "let a = 1;!\nlet b = 2");
    assert_eq!(caret(&rig, &state), 11..11, "behind what the server wrote, as with any formatting");
    rig.cx.simulate_keystrokes(common::UNDO);
    assert_eq!(text(&rig, &state), "let a = 1;\nlet b = 2");
    rig.cx.simulate_keystrokes(common::UNDO);
    assert_eq!(text(&rig, &state), "let a = 1\nlet b = 2");
}

#[gpui_kit::test]
fn text_after_an_emoji_on_the_line_is_formatted_where_the_server_means(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "const s = \"😀\"; let a = 1", ON, "all");
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the formatted statement", |r| text(r, &state) == "const s = \"😀\"; let a = 1;!");
    let asked = requests(&rig, "textDocument/onTypeFormatting");
    assert_eq!(asked[0]["position"], serde_json::json!({ "line": 0, "character": 26 }));
}

#[gpui_kit::test]
fn saving_right_after_the_trigger_leaves_one_clean_result(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(
        cx,
        "a.ts",
        "let a = 1",
        "[languages.typescript]\nformatOnType = true\n\n[editor]\nformatOnSave = true\n",
        "all",
    );
    slow(&rig);
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the request", |r| ontype_ids(r).len() == 1);
    let id = ontype_ids(&rig)[0].clone();
    rig.cx.simulate_keystrokes(SAVE);
    let file = rig.project().join("a.ts");
    wait_for(&mut rig, "the saved file", |_| std::fs::read_to_string(&file).is_ok_and(|t| t.starts_with("LET")));
    settle(&mut rig);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "LET a = 1;");
    assert_eq!(text(&rig, &state), "LET a = 1;");
    assert_eq!(rig.asked("textDocument/formatting"), 1);
    assert_eq!(rig.asked("textDocument/onTypeFormatting"), 1);
    assert!(cancelled(&rig, &id));
}

#[gpui_kit::test]
fn typing_a_brace_over_an_auto_inserted_one_formats_the_block(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "if (a) ", ON, "all");
    rig.cx.simulate_keystrokes("{");
    assert_eq!(text(&rig, &state), "if (a) {}");
    rig.cx.simulate_keystrokes("}");
    wait_for(&mut rig, "the formatted block", |r| text(r, &state) == "if (a) {}!");
    assert_eq!(rig.asked("textDocument/onTypeFormatting"), 1);
}

#[gpui_kit::test]
fn undo_and_redo_that_bring_back_the_semicolon_ask_nothing(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "let a = 1", ON, "all");
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the formatted statement", |r| text(r, &state) == "let a = 1;!");
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.simulate_keystrokes(common::UNDO);
    assert_eq!(text(&rig, &state), "let a = 1");
    rig.cx.dispatch_action(gpui_kit::component::input::Redo);
    assert_eq!(text(&rig, &state), "let a = 1;");
    settle(&mut rig);
    assert_eq!(rig.asked("textDocument/onTypeFormatting"), 1);
    assert_eq!(text(&rig, &state), "let a = 1;");
}

/// A second view of the file, focused, its caret at the end; returns it.
fn split(rig: &mut Rig) -> gpui_kit::Entity<ide_gpui::editor::DocView> {
    rig.cx.simulate_keystrokes("cmd-\\");
    let ws = rig.ws.clone();
    rig.until("two live views", move |cx| {
        let v = ws.read_with(cx, |w, cx| w.editors().read(cx).shown());
        v.len() == 2 && v[0] != v[1]
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        let end = s.text().len();
        s.set_selected_range(end..end, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    view
}

fn texts(rig: &Rig) -> Vec<String> {
    let views = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).shown());
    views.iter().map(|v| v.read_with(&rig.cx, |v, cx| v.text(cx))).collect()
}

#[gpui_kit::test]
fn two_views_of_one_file_make_one_request_and_one_set_of_edits(cx: &mut TestAppContext) {
    let (mut rig, _) = setup(cx, "a.ts", "let a = 1", ON, "all");
    split(&mut rig);
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the formatted statement in both views", |r| texts(r) == ["let a = 1;!", "let a = 1;!"]);
    settle(&mut rig);
    assert_eq!(rig.asked("textDocument/onTypeFormatting"), 1);
    assert_eq!(texts(&rig), ["let a = 1;!", "let a = 1;!"]);
}

#[gpui_kit::test]
fn a_save_from_the_second_view_drops_a_pending_request(cx: &mut TestAppContext) {
    let (mut rig, _) = setup(cx, "a.ts", "let a = 1", ON, "all");
    let second = split(&mut rig);
    slow(&rig);
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the request", |r| ontype_ids(r).len() == 1);
    let id = ontype_ids(&rig)[0].clone();
    rig.cx.update(|_, cx| second.update(cx, |v, cx| v.save(cx)));
    wait_for(&mut rig, "the cancellation", |r| cancelled(r, &id));
    let file = rig.project().join("a.ts");
    wait_for(&mut rig, "the saved file", |_| std::fs::read_to_string(&file).is_ok_and(|t| t == "let a = 1;"));
    settle(&mut rig);
    assert_eq!(texts(&rig), ["let a = 1;", "let a = 1;"]);
    assert!(!second.read_with(&rig.cx, |v, _| v.is_dirty()), "the late answer did not touch the saved file");
}

#[gpui_kit::test]
fn closing_the_tab_with_a_request_pending_cancels_it(cx: &mut TestAppContext) {
    let (mut rig, _) = setup(cx, "a.ts", "let a = 1", ON, "all");
    slow(&rig);
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the request", |r| ontype_ids(r).len() == 1);
    let id = ontype_ids(&rig)[0].clone();
    let area = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|window, cx| area.update(cx, |a, cx| a.close_active(window, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Don't Save", window, cx)));
    wait_for(&mut rig, "the cancellation", |r| cancelled(r, &id));
}

#[cfg(unix)]
#[gpui_kit::test]
fn the_trigger_never_runs_an_external_formatter_but_saving_does(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt as _;
    let stub = std::env::temp_dir().join(format!("ontype-prettier-{}.sh", std::process::id()));
    let runs = stub.with_extension("log");
    std::fs::write(&stub, format!("#!/bin/sh\necho run >> {}\ncat\n", runs.display())).unwrap();
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
    let _ = std::fs::remove_file(&runs);
    let settings = Box::leak(
        format!(
            "[languages.typescript]\nformatOnType = true\n\n[editor]\nformatOnSave = true\n\n[languages.prettier]\npath = {}\nlanguages = [\"typescript\"]\nprefer = true\nrunOnSave = true\n",
            toml_str(stub.display().to_string())
        )
        .into_boxed_str(),
    );
    let (mut rig, state) = setup(cx, "a.ts", "let a = 1", settings, "all");
    rig.cx.simulate_keystrokes(";");
    wait_for(&mut rig, "the formatted statement", |r| text(r, &state) == "let a = 1;!");
    assert!(!runs.exists(), "the trigger ran the external formatter");
    rig.cx.simulate_keystrokes(SAVE);
    wait_for(&mut rig, "the formatter run by the save", |_| runs.exists());
    let _ = std::fs::remove_file(&stub);
    let _ = std::fs::remove_file(&runs);
}

#[gpui_kit::test]
fn a_brace_on_an_over_indented_line_is_formatted_where_the_dedent_left_it(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, "a.ts", "function f() {\n    y();\n    ", ON, "all");
    rig.cx.simulate_keystrokes("}");
    wait_for(&mut rig, "the formatted block", |r| text(r, &state) == "function f() {\n    y();\n}!");
    let end = text(&rig, &state).len();
    assert_eq!(caret(&rig, &state), end..end);
    let asked = requests(&rig, "textDocument/onTypeFormatting");
    assert_eq!(asked[0]["position"], serde_json::json!({ "line": 2, "character": 1 }));
}
