//! Vim mode through real keys: Tools › Vim, `dw`, `ciw`, `/`, `dd` `p` `u`, the status bar mode and the rc file.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;

const TEXT: &str = "fn main() {\n    let alpha = beta;\n    gamma(alpha);\n}\n";

fn open(cx: &mut TestAppContext) -> Rig {
    let mut rig = rig_with(cx, &[("main.rs", TEXT.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig
}

fn view(rig: &Rig) -> Entity<DocView> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

fn text(rig: &Rig) -> String {
    view(rig).read_with(&rig.cx, |v, cx| v.text(cx))
}

fn caret(rig: &Rig) -> usize {
    view(rig).read_with(&rig.cx, |v, cx| v.state.read(cx).selected_range().start)
}

fn put_caret(rig: &mut Rig, at: usize) {
    let state = view(rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(at..at, cx)));
}

fn press(rig: &mut Rig, keys: &str) {
    rig.cx.simulate_keystrokes(keys);
    rig.cx.run_until_parked();
}

fn vim_on(rig: &mut Rig) {
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_vim(cx)));
    rig.cx.run_until_parked();
}

fn status(rig: &mut Rig) -> Option<String> {
    rig.cx.update(|_, cx| ide_gpui::vim::status(cx))
}

#[gpui_kit::test]
fn off_by_default_and_typing_inserts_text(cx: &mut TestAppContext) {
    let mut rig = open(cx);
    assert_eq!(status(&mut rig), None);
    put_caret(&mut rig, 0);
    rig.cx.simulate_input("x");
    rig.cx.run_until_parked();
    assert!(text(&rig).starts_with("xfn main"));
}

#[gpui_kit::test]
fn dw_ciw_and_search_work_and_the_mode_shows_in_the_status_bar(cx: &mut TestAppContext) {
    let mut rig = open(cx);
    vim_on(&mut rig);
    assert_eq!(status(&mut rig).as_deref(), Some("NORMAL"));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("status-vim").is_some(), "the mode widget is in the status bar");

    let alpha = TEXT.find("alpha").unwrap();
    put_caret(&mut rig, alpha);
    press(&mut rig, "d w");
    assert!(text(&rig).contains("let = beta;"), "{}", text(&rig));

    put_caret(&mut rig, TEXT.find("beta").unwrap() - "alpha ".len());
    press(&mut rig, "c i w");
    assert_eq!(status(&mut rig).as_deref(), Some("INSERT"));
    rig.cx.simulate_input("delta");
    press(&mut rig, "escape");
    assert_eq!(status(&mut rig).as_deref(), Some("NORMAL"));
    assert!(text(&rig).contains("let = delta;"), "{}", text(&rig));

    put_caret(&mut rig, 0);
    press(&mut rig, "/ g a m");
    assert_eq!(status(&mut rig).as_deref(), Some("/gam"));
    press(&mut rig, "enter");
    assert_eq!(caret(&rig), text(&rig).find("gamma").unwrap());
    assert_eq!(status(&mut rig).as_deref(), Some("NORMAL"));
}

#[gpui_kit::test]
fn dd_p_and_u_delete_paste_and_undo_a_line(cx: &mut TestAppContext) {
    let mut rig = open(cx);
    vim_on(&mut rig);
    put_caret(&mut rig, 0);
    press(&mut rig, "d d");
    assert!(text(&rig).starts_with("    let alpha"), "{}", text(&rig));
    press(&mut rig, "p");
    assert!(text(&rig).starts_with("    let alpha = beta;\nfn main() {\n"), "{}", text(&rig));
    press(&mut rig, "u");
    assert!(text(&rig).starts_with("    let alpha"), "{}", text(&rig));
    press(&mut rig, "u");
    assert_eq!(text(&rig), TEXT);
}

#[gpui_kit::test]
fn an_rc_mapping_applies_and_the_choice_is_remembered(cx: &mut TestAppContext) {
    let mut rig = open(cx);
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".ideavimrc"), "\" mine\nnnoremap X dd\nset hlsearch\n").unwrap();
    vim_on(&mut rig);
    let ignored = rig.cx.update(|_, cx| ide_gpui::vim::load_rc(home.path(), cx));
    assert_eq!(ignored, 1, "`set hlsearch` is reported, not run");
    put_caret(&mut rig, 0);
    press(&mut rig, "shift-x");
    assert!(text(&rig).starts_with("    let alpha"), "{}", text(&rig));

    let saved = rig.cx.update(|_, cx| ide_gpui::backend::Backend::data_dir(cx).join("vim.json"));
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), r#"{"enabled":true}"#);
    vim_on(&mut rig);
    assert_eq!(status(&mut rig), None);
    assert_eq!(std::fs::read_to_string(&saved).unwrap(), r#"{"enabled":false}"#);
}

#[gpui_kit::test]
fn a_pending_command_does_not_follow_the_focus_to_another_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one two three"), ("b.txt", b"one two three")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    vim_on(&mut rig);
    for (n, name) in ["a.txt", "b.txt"].into_iter().enumerate() {
        let file = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == n + 1));
        rig.cx.run_until_parked();
        let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
        rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
        put_caret(&mut rig, 0);
        if n == 0 {
            press(&mut rig, "d");
        }
    }
    press(&mut rig, "w");
    assert_eq!(text(&rig), "one two three");
    assert_eq!(caret(&rig), 4);
}

#[gpui_kit::test]
fn a_held_insert_prefix_is_typed_before_a_shortcut(cx: &mut TestAppContext) {
    let mut rig = open(cx);
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join(".ideavimrc"), "inoremap jk <Esc>\n").unwrap();
    vim_on(&mut rig);
    rig.cx.update(|_, cx| ide_gpui::vim::load_rc(home.path(), cx));
    put_caret(&mut rig, 0);
    press(&mut rig, "i j cmd-s");
    assert!(text(&rig).starts_with("jfn main"), "{}", text(&rig));
}

#[gpui_kit::test]
fn insert_mode_stays_when_focus_moves_to_another_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one"), ("b.txt", b"two")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    vim_on(&mut rig);
    for (n, name) in ["a.txt", "b.txt"].into_iter().enumerate() {
        let file = rig.project().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == n + 1));
        rig.cx.run_until_parked();
        let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
        rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
        put_caret(&mut rig, 0);
        if n == 0 {
            press(&mut rig, "i");
        }
    }
    press(&mut rig, "d d");
    assert_eq!(text(&rig), "ddtwo");
}

#[gpui_kit::test]
fn ctrl_w_splits_and_moves_between_the_splits(cx: &mut TestAppContext) {
    let mut rig = open(cx);
    vim_on(&mut rig);
    let at = |rig: &Rig| {
        rig.ws.read_with(&rig.cx, |w, cx| {
            let a = w.editors().read(cx);
            (a.group_count(), a.focused_group())
        })
    };
    press(&mut rig, "ctrl-w v");
    assert_eq!(at(&rig), (2, 1));
    // The new split's own editor takes the keyboard once it is there.
    let ready = |rig: &mut Rig| {
        rig.until("the keyboard in the split", {
            let ws = rig.ws.clone();
            move |cx| {
                ws.update(cx, |_, cx| cx.notify());
                ws.read_with(cx, |w, cx| w.active_editor(cx).is_some())
            }
        });
        rig.cx.update(|window, cx| {
            let state = rig.ws.read(cx).active_editor(cx).unwrap().read(cx).state.clone();
            state.update(cx, |s, cx| s.focus(window, cx));
        });
    };
    ready(&mut rig);
    press(&mut rig, "ctrl-w h");
    assert_eq!(at(&rig), (2, 0));
    ready(&mut rig);
    press(&mut rig, "ctrl-w ctrl-w");
    assert_eq!(at(&rig), (2, 1));
    ready(&mut rig);
    press(&mut rig, "ctrl-w p");
    assert_eq!(at(&rig), (2, 0));
    ready(&mut rig);
    press(&mut rig, ": o n l y enter");
    assert_eq!(at(&rig).0, 1);
}

#[gpui_kit::test]
fn a_mapping_runs_an_action_by_intellijs_id_and_the_list_copies_one(cx: &mut TestAppContext) {
    let mut rig = open(cx);
    let home = rig.project().join("home");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".ideavimrc"), "nmap gz <Action>(EditorTextEnd)\nnmap <A-u> <Action>(EditorDeleteLine)\n")
        .unwrap();
    rig.cx.update(|_, cx| ide_gpui::vim::set_rc_home(home, cx));
    vim_on(&mut rig);
    put_caret(&mut rig, 0);
    press(&mut rig, "alt-u");
    assert!(text(&rig).starts_with("    let alpha"), "{}", text(&rig));
    press(&mut rig, "g z");
    assert_eq!(caret(&rig), text(&rig).len());

    press(&mut rig, ": a c t i o n l i s t space E d i t o r T e x t S t a r t enter");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    assert!(chooser.read_with(&rig.cx, |c, _| c.is_open()));
    press(&mut rig, "enter");
    let copied = rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    assert_eq!(copied.as_deref(), Some("EditorTextStart"));
}
