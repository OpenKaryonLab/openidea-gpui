//! Reformat Code (cmd-alt-l) for a selection or the file, and Optimize Imports (ctrl-alt-o), against the fake language server.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::TestAppContext;
use std::time::Duration;

const TEXT: &[u8] = b"let value = 1;\nlet other = 2;\n";

fn setup(
    cx: &mut TestAppContext,
    selection: Option<std::ops::Range<usize>>,
) -> (Rig, gpui_kit::Entity<gpui_kit::component::input::EditorState>) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", TEXT)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    rig.until("the text", |cx| s.read_with(cx, |s, _| s.text().len() == TEXT.len()));
    state.update_in(&mut rig.cx, |s, window, cx| {
        let range = selection.unwrap_or(0..0);
        s.set_selected_range(range, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    (rig, state)
}

fn text(rig: &Rig, state: &gpui_kit::Entity<gpui_kit::component::input::EditorState>) -> String {
    state.read_with(&rig.cx, |s, _| s.text().to_string())
}

fn notice(rig: &Rig) -> Option<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).notice().map(|n| n.1.clone()))
}

fn wait_for(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(30);
    // As fast as the wall clock: an action gives the host two seconds of this clock to take the text.
    let mut last = std::time::Instant::now();
    while !done(rig) {
        let now = std::time::Instant::now();
        assert!(
            now < end,
            "timed out waiting for {what}: {:?}",
            rig.ws.read_with(&rig.cx, |w, cx| (
                w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect::<Vec<_>>(),
                w.active_editor(cx).map(|v| v.read(cx).state.read(cx).text().to_string())
            ))
        );
        rig.cx.executor().advance_clock((now - last).min(Duration::from_millis(50)));
        last = now;
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn reformat_formats_only_the_selection(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, Some(15..29));
    rig.cx.simulate_keystrokes("cmd-alt-l");
    let s = state.clone();
    wait_for(&mut rig, "the formatted text", |r| text(r, &s).starts_with("let value = 1;\nLET other"));
    assert_eq!(rig.asked("textDocument/rangeFormatting"), 1);
    assert_eq!(rig.asked("textDocument/formatting"), 0);
    wait_for(&mut rig, "the notice", |r| notice(r).is_some());
    assert_eq!(notice(&rig).as_deref(), Some("Formatted 1 line"));
}

#[gpui_kit::test]
fn reformat_without_a_selection_formats_the_file_and_reports_a_clean_one(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, None);
    rig.cx.simulate_keystrokes("cmd-alt-l");
    let s = state.clone();
    wait_for(&mut rig, "the formatted text", |r| text(r, &s).starts_with("LET value"));
    assert_eq!(rig.asked("textDocument/formatting"), 1);
    rig.cx.simulate_keystrokes("cmd-alt-l");
    wait_for(&mut rig, "the notice", |r| notice(r).is_some_and(|n| n.starts_with("No lines changed")));
}

#[gpui_kit::test]
fn ctrl_alt_o_applies_the_organize_imports_action(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, None);
    rig.cx.simulate_keystrokes("ctrl-alt-o");
    let s = state.clone();
    wait_for(&mut rig, "the organized text", |r| text(r, &s).starts_with("// organized\nlet value"));
}

#[gpui_kit::test]
fn the_tree_menu_reformats_a_file_that_is_not_open(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", TEXT)]);
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.fk");
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(file, cx);
            t.run_command(33, window, cx)
        })
    });
    wait_for(&mut rig, "the formatting request", |r| r.asked("textDocument/formatting") == 1);
}

/// Reformat Code on `name` (holding `text`) in a project whose settings are `settings`.
fn reformat_with_settings(cx: &mut TestAppContext, name: &str, bytes: &[u8], settings: &'static str) -> (Rig, String) {
    let (mut rig, _) = common::rig_fake_with(cx, &[(name, bytes)], |root| {
        std::fs::create_dir_all(root.join(".openidea")).unwrap();
        std::fs::write(root.join(".openidea/settings.toml"), settings).unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    // As the host spells the project: `std` gives a `\\?\` path on Windows, outside the code style's globs.
    let file = dunce::canonicalize(rig.project()).unwrap().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    rig.until("the text", |cx| s.read_with(cx, |s, _| s.text().len() == bytes.len()));
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-alt-l");
    wait_for(&mut rig, "the notice", |r| notice(r).is_some());
    let after = text(&rig, &state);
    (rig, after)
}

#[gpui_kit::test]
fn reformat_skips_a_file_the_code_style_excludes(cx: &mut TestAppContext) {
    let settings = "[editor.codeStyle]\ndoNotFormat = [\"generated/**\"]\n";
    let (rig, after) = reformat_with_settings(cx, "generated/a.fk", TEXT, settings);
    assert_eq!(after.as_bytes(), TEXT);
    assert_eq!(rig.asked("textDocument/formatting"), 0);
}

#[gpui_kit::test]
fn reformat_leaves_a_formatter_off_region_as_written(cx: &mut TestAppContext) {
    let settings = "[editor.codeStyle]\nformatterTagsEnabled = true\n";
    let text = b"// @formatter:off\nlet value = 1;\n// @formatter:on\n";
    let (rig, after) = reformat_with_settings(cx, "a.fk", text, settings);
    assert_eq!(rig.asked("textDocument/formatting"), 1);
    assert_eq!(after.as_bytes(), text);
}

#[gpui_kit::test]
fn changed_text_formats_only_changed_hunks_in_one_undo(cx: &mut TestAppContext) {
    let original = b"let a = 1;\nlet  untouched=2;\nlet b = 3;\n";
    let changed = "let a = 4;\nlet  untouched=2;\nlet b = 5;\n";
    let (mut rig, _) = common::rig_fake_with(cx, &[("a.fk", original)], |root| {
        for args in [
            vec!["init", "-q"],
            vec!["add", "a.fk"],
            vec!["-c", "user.name=Test", "-c", "user.email=test@example.org", "commit", "-qm", "baseline"],
        ] {
            assert!(std::process::Command::new("git").current_dir(root).args(args).status().unwrap().success());
        }
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editor", move |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    wait_for(&mut rig, "loaded text", |r| text(r, &state).as_bytes() == original);
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::actions::ReformatChangedText), cx));
    wait_for(&mut rig, "unchanged document", |r| notice(r).is_some_and(|n| n.starts_with("No lines changed")));
    assert_eq!(text(&rig, &state).as_bytes(), original);
    assert_eq!(rig.asked("textDocument/rangeFormatting"), 0);
    state.update(&mut rig.cx, |s, cx| s.set_selected_range(0..original.len(), cx));
    rig.cx.simulate_input(changed);
    assert_eq!(text(&rig, &state), changed);
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::actions::ReformatChangedText), cx));
    wait_for(&mut rig, "both hunks", |r| text(r, &state) == "LET a = 4;\nlet  untouched=2;\nLET b = 5;\n");
    assert_eq!(rig.asked("textDocument/rangeFormatting"), 2);
    assert_eq!(rig.asked("textDocument/formatting"), 0);
    rig.cx.simulate_keystrokes(common::UNDO);
    wait_for(&mut rig, "one undo", |r| text(r, &state) == changed);
}

#[gpui_kit::test]
fn reformat_file_asks_for_the_scope_and_optimizes_imports_first(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, Some(15..29));
    let shown =
        |r: &Rig| r.ws.read_with(&r.cx, |w, _| w.deploy_dialog::<ide_gpui::reformat::ReformatDialog>().is_some());
    rig.cx.simulate_keystrokes("cmd-alt-shift-l");
    wait_for(&mut rig, "the dialog", |r| shown(r));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let imports = rig.cx.debug_bounds("reformat-imports").expect("Optimize imports");
    let at = gpui_kit::point(imports.left() + gpui_kit::px(8.), imports.center().y);
    rig.cx.simulate_click(at, gpui_kit::Modifiers::default());
    rig.cx.simulate_keystrokes("enter");
    let s = state.clone();
    // Selected text was the scope offered first: the line moved down by the import is the one formatted.
    wait_for(&mut rig, "the text", |r| text(r, &s) == "// organized\nlet value = 1;\nLET other = 2;\n");
    assert_eq!(rig.asked("textDocument/rangeFormatting"), 1);

    // Up and Down choose the scope; the whole file is the last one.
    rig.cx.simulate_keystrokes("cmd-alt-shift-l");
    wait_for(&mut rig, "the dialog again", |r| shown(r));
    rig.cx.simulate_keystrokes("escape");
    assert!(!shown(&rig), "Escape closes it");
    assert_eq!(rig.asked("textDocument/formatting"), 0);
    rig.cx.simulate_keystrokes("cmd-alt-shift-l");
    wait_for(&mut rig, "the dialog", |r| shown(r));
    rig.cx.simulate_keystrokes("down enter");
    wait_for(&mut rig, "the whole file", |r| r.asked("textDocument/formatting") == 1);
}

#[gpui_kit::test]
fn reformat_code_keeps_to_the_changed_text_once_the_dialog_was_told_so(cx: &mut TestAppContext) {
    let original = b"let a = 1;\nlet b = 3;\n";
    let (mut rig, _) = common::rig_fake_with(cx, &[("a.fk", original)], |root| {
        for args in [
            vec!["init", "-q"],
            vec!["add", "a.fk"],
            vec!["-c", "user.name=Test", "-c", "user.email=test@example.org", "commit", "-qm", "baseline"],
        ] {
            assert!(std::process::Command::new("git").current_dir(root).args(args).status().unwrap().success());
        }
        std::fs::write(root.join("a.fk"), "let a = 1;\nlet b = 5;\n").unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = dunce::canonicalize(rig.project()).unwrap().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editor", move |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let state =
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.state.clone());
    wait_for(&mut rig, "loaded text", |r| text(r, &state).ends_with("b = 5;\n"));
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-alt-shift-l");
    wait_for(&mut rig, "the dialog", |r| {
        r.ws.read_with(&r.cx, |w, _| w.deploy_dialog::<ide_gpui::reformat::ReformatDialog>().is_some())
    });
    rig.cx.simulate_keystrokes("up enter");
    wait_for(&mut rig, "the changed line", |r| text(r, &state) == "let a = 1;\nLET b = 5;\n");
    rig.cx.simulate_keystrokes(common::UNDO);
    wait_for(&mut rig, "the undo", |r| text(r, &state) == "let a = 1;\nlet b = 5;\n");
    rig.cx.simulate_keystrokes("cmd-alt-l");
    wait_for(&mut rig, "the changed line again", |r| text(r, &state) == "let a = 1;\nLET b = 5;\n");
    assert_eq!(rig.asked("textDocument/formatting"), 0);
}

#[gpui_kit::test]
fn reformat_formats_the_result_of_a_merge_as_the_file_it_goes_to(cx: &mut TestAppContext) {
    let (mut rig, state) = setup(cx, None);
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git").args(args).current_dir(&dir).output().unwrap().status.success()
    };
    let commit = |line: &str| {
        std::fs::write(dir.join("a.fk"), format!("let value = 1;\nlet other = {line};\n")).unwrap();
        assert!(git(&["add", "a.fk"]));
        assert!(git(&["commit", "-qm", line]));
    };
    assert!(git(&["init", "-q", "-b", "main"]));
    // `git merge` wants a committer even when it stops at a conflict.
    assert!(git(&["config", "user.name", "T"]) && git(&["config", "user.email", "t@example.com"]));
    commit("2");
    assert!(git(&["checkout", "-q", "-b", "side"]));
    commit("3");
    assert!(git(&["checkout", "-q", "main"]));
    commit("4");
    assert!(!git(&["-c", "user.name=T", "-c", "user.email=t@example.com", "merge", "side"]));
    wait_for(&mut rig, "the editor to follow the merge", |r| text(r, &state).contains("<<<<<<<"));
    let model = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    rig.cx.update(|_, cx| model.update(cx, |g, cx| g.refresh(cx)));
    rig.until("the conflict", |cx| {
        model.read_with(cx, |g, _| !ide_gpui::git::ConflictsDialog::conflicted(g).is_empty())
    });
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.conflicts().clone());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.show(window, cx)));
    rig.until("the panes", |cx| dialog.read_with(cx, |d, _| d.result().is_some()));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-alt-l");
    rig.cx.run_until_parked();
    let notice = |rig: &Rig| dialog.read_with(&rig.cx, |d, _| d.notice().map(str::to_owned));
    assert_eq!(notice(&rig).as_deref(), Some("Resolve the conflicts to reformat the result."));

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.resolve(None, ide_gpui::git::How::Theirs, window, cx)));
    let result = dialog.read_with(&rig.cx, |d, _| d.result().unwrap().clone());
    result.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("cmd-alt-l");
    wait_for(&mut rig, "the formatted result", |r| text(r, &result).starts_with("LET value"));
    assert!(text(&rig, &result).contains("other = 3"));
    let disk = std::fs::read_to_string(dir.join("a.fk")).unwrap();
    assert!(disk.contains("<<<<<<<"), "the file itself waits for Apply");
}
