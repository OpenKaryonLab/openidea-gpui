//! Accepting a completion: snippet tab stops and mirrors, call parentheses, against the fake server.

mod common;

use common::{Rig, rig_fake};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};
use std::time::Duration;

fn open(rig: &mut Rig) -> Entity<EditorState> {
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    state
}

fn accept(rig: &mut Rig, state: &Entity<EditorState>, typed: &str, items: usize) {
    rig.cx.simulate_keystrokes(typed);
    let s = state.clone();
    rig.until("the menu", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| s.completion_menu_state().open && s.completion_menu_state().items.len() == items)
    });
}

fn text(rig: &Rig, state: &Entity<EditorState>) -> (String, std::ops::Range<usize>) {
    state.read_with(&rig.cx, |s, _| (s.text().to_string().trim_end_matches('\n').to_string(), s.selected_range()))
}

#[gpui_kit::test]
fn snippet_stops_are_walked_and_mirrored(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "s", 1);
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(text(&rig, &state), ("a+a=b ".into(), 0..1));

    // Typing over the first placeholder writes the same text into its mirror.
    rig.cx.simulate_keystrokes("q r");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), ("qr+qr=b ".into(), 2..2));

    rig.cx.simulate_keystrokes("tab");
    assert_eq!(text(&rig, &state), ("qr+qr=b ".into(), 6..7));
    rig.cx.simulate_keystrokes("shift-tab");
    assert_eq!(text(&rig, &state).1, 0..2);
    rig.cx.simulate_keystrokes("tab tab");
    assert_eq!(text(&rig, &state).1, 8..8, "the last stop ends the session");

    // Once it is over, tab indents as usual.
    rig.cx.simulate_keystrokes("tab");
    assert!(text(&rig, &state).0.len() > 8);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn escape_ends_the_snippet_session(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "s", 1);
    rig.cx.simulate_keystrokes("enter escape tab");
    assert!(text(&rig, &state).0.len() > 6, "{:?} tab after escape indents instead of moving on", text(&rig, &state));
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn calls_get_parentheses(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "c", 2);
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(text(&rig, &state), ("call()".into(), 5..5));
    rig.cx.simulate_keystrokes("x tab");
    assert_eq!(text(&rig, &state), ("call(x)".into(), 7..7));

    rig.cx.simulate_keystrokes("space c");
    let s = state.clone();
    rig.until("the menu", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| s.completion_menu_state().open && s.completion_menu_state().items.len() == 2)
    });
    rig.cx.simulate_keystrokes("down enter");
    assert_eq!(text(&rig, &state), ("call(x) calm()".into(), 14..14), "no parameters: the caret stays after");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn enter_accepts_a_completion_without_a_newline(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "c", 2);
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), "call()");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_completion_with_an_import_and_a_stop_selects_the_stop(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "i", 1);
    for _ in 0..20 {
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        if rig.asked("completionItem/resolve") >= 1 {
            std::thread::sleep(Duration::from_millis(300));
            rig.cx.run_until_parked();
            break;
        }
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let (t, sel) = text(&rig, &state);
    assert_eq!(t, "use late::imp;\nimp(arg)");
    assert_eq!(&t[sel], "arg");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn undo_walks_back_through_a_mirrored_snippet(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "s", 1);
    rig.cx.simulate_keystrokes("enter");
    assert_eq!(text(&rig, &state), ("a+a=b ".into(), 0..1));
    rig.cx.simulate_keystrokes("q r");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "qr+qr=b ");
    let mut seen = Vec::new();
    for _ in 0..6 {
        rig.cx.simulate_keystrokes(common::UNDO);
        rig.cx.run_until_parked();
        seen.push(text(&rig, &state).0);
    }
    assert_eq!(seen.last().unwrap(), "", "undo reaches the start: {seen:?}");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_commit_character_after_a_multibyte_item_does_not_panic(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "m", 2);
    rig.cx.simulate_keystrokes("down");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("up");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes(".");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "имя1.");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn a_commit_character_leaves_the_caret_after_the_call(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "c", 2);
    rig.cx.simulate_keystrokes("down");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("up");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes(".");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("f o o");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "call().foo");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn the_import_of_the_accepted_item_is_added_not_of_its_namesake(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "b", 2);
    rig.cx.simulate_keystrokes("down");
    for _ in 0..100 {
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        if rig.asked("completionItem/resolved") >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(rig.asked("completionItem/resolved") >= 2, "the resolve answers did not come");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    // The server logs a reply before the editor receives it. Enter may take the late-import path.
    rig.until("the accepted item's import", |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        state.read_with(cx, |s, _| s.text().to_string().starts_with("use "))
    });
    assert_eq!(text(&rig, &state).0, "use mod_two::Button;\nButton");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn tab_accepts_the_selected_item_as_one_undo_step(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "m", 2);
    rig.cx.simulate_keystrokes("down");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("tab");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), ("имя2".into(), 7..7), "no indent, the second item");
    assert!(!state.read_with(&rig.cx, |s, _| s.completion_menu_state().open));
    rig.cx.simulate_keystrokes(common::UNDO);
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "m", "one step takes the item back");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn tab_replaces_the_rest_of_the_word_behind_the_caret(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"rest_of_word + 1")]);
    let state = open(&mut rig);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx)
    });
    accept(&mut rig, &state, "m", 2);
    rig.cx.simulate_keystrokes("tab");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), ("имя1 + 1".into(), 7..7));
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn the_list_comes_before_the_tab_stop_and_escape_keeps_the_stops(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "s", 1);
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("tab");
    assert_eq!(text(&rig, &state), ("a+a=b ".into(), 4..5));
    accept(&mut rig, &state, "c", 2);
    rig.cx.simulate_keystrokes("tab");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state).0, "a+a=call() ", "tab took the item, not the next stop");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn escape_closes_the_list_and_keeps_the_stops(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open(&mut rig);
    accept(&mut rig, &state, "s", 1);
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("tab");
    accept(&mut rig, &state, "c", 2);
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(!state.read_with(&rig.cx, |s, _| s.completion_menu_state().open), "closed");
    rig.cx.simulate_keystrokes("tab");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig, &state), ("a+a=c ".into(), 6..6), "tab walked on to the last stop");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

/// The text once the server answered the resolve of the selected item and the one asked after the accept (each after
/// half a second), or after about three seconds.
fn after_late_resolve(rig: &mut Rig, state: &Entity<EditorState>) -> String {
    for _ in 0..60 {
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        if rig.asked("completionItem/resolved") >= 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(20));
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
    }
    text(rig, state).0
}

#[gpui_kit::test]
fn the_import_of_an_item_accepted_before_its_resolve_comes_while_typing_goes_on(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", b"")]);
    std::fs::write(log.with_extension("log.slow_resolve"), "").unwrap();
    let state = open(&mut rig);
    accept(&mut rig, &state, "b", 2);
    rig.cx.simulate_keystrokes("enter");
    // Typed on before the host has the accepted text.
    rig.cx.update(|window, cx| window.dispatch_keystroke(gpui_kit::Keystroke::parse("x").unwrap(), cx));
    assert_eq!(after_late_resolve(&mut rig, &state), "use mod_one::Button;\nButtonx");
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}

#[gpui_kit::test]
fn the_import_of_an_accepted_item_is_dropped_when_the_accept_is_undone(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", b"")]);
    std::fs::write(log.with_extension("log.slow_resolve"), "").unwrap();
    let state = open(&mut rig);
    accept(&mut rig, &state, "b", 2);
    rig.cx.simulate_keystrokes("enter");
    let asked = || std::fs::read_to_string(&log).unwrap_or_default().matches("completionItem/resolve ").count();
    rig.until("the resolve of the accepted item", |cx| {
        cx.executor().advance_clock(Duration::from_millis(10));
        asked() >= 2
    });
    rig.cx.simulate_keystrokes("secondary-z");
    let undone = text(&rig, &state).0;
    assert_eq!(undone, "b");
    assert_eq!(after_late_resolve(&mut rig, &state), undone);
    rig.cx.executor().advance_clock(Duration::from_secs(1));
}
