//! The find and replace bar of the editor through real keys.

mod common;

use common::{Rig, rig_with};
use gpui_kit::component::input::BufferPoint;
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::{Entity, Focusable as _, TestAppContext};
use ide_gpui::editor::DocView;

fn open(rig: &mut Rig, name: &str) {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
}

fn view(rig: &Rig) -> Entity<DocView> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).expect("an open tab")
}

fn text(rig: &Rig) -> String {
    view(rig).read_with(&rig.cx, |v, cx| v.text(cx))
}

fn selected(rig: &Rig) -> std::ops::Range<usize> {
    view(rig).read_with(&rig.cx, |v, cx| v.state.read(cx).selected_range())
}

fn press(rig: &mut Rig, keys: &str) {
    rig.cx.simulate_keystrokes(keys);
    rig.cx.run_until_parked();
}

fn matches(rig: &Rig) -> Vec<std::ops::Range<usize>> {
    view(rig).read_with(&rig.cx, |v, _| v.find.matches.clone())
}

fn focus_replace(rig: &mut Rig) {
    let replace = view(rig).read_with(&rig.cx, |v, _| v.find.replace_input().clone());
    rig.cx.update(|window, cx| replace.update(cx, |r, cx| r.focus(window, cx)));
}

#[gpui_kit::test]
fn cmd_f_opens_the_bar_and_typing_finds_matches(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"Foo bar foo\nfoo\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-f");
    assert!(view(&rig).read_with(&rig.cx, |v, _| v.find.open));
    rig.cx.simulate_input("foo");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(matches(&rig), vec![0..3, 8..11, 12..15]);
    let (painted, ticks) = view(&rig).read_with(&rig.cx, |v, cx| (v.find.painted_ranges(cx), v.find.ruler_ranges(cx)));
    assert_eq!(painted.len(), 3);
    assert_eq!(view(&rig).read_with(&rig.cx, |v, cx| v.find.framed_ranges(cx)).len(), 3, "each match has an outline");
    assert_eq!(ticks.len(), 3, "one mark per match in the overview ruler");
    press(&mut rig, "enter");
    assert_eq!(selected(&rig), 0..3);
    press(&mut rig, "enter");
    assert_eq!(selected(&rig), 8..11);
    press(&mut rig, "shift-enter");
    assert_eq!(selected(&rig), 0..3);
    press(&mut rig, "alt-c");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(matches(&rig), vec![8..11, 12..15]);
    press(&mut rig, "escape");
    assert!(!view(&rig).read_with(&rig.cx, |v, _| v.find.open));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(view(&rig).read_with(&rig.cx, |v, cx| v.find.painted_ranges(cx).is_empty()));
}

#[gpui_kit::test]
fn cmd_g_steps_without_the_bar(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab x ab x ab\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-f");
    rig.cx.simulate_input("ab");
    press(&mut rig, "escape");
    press(&mut rig, "cmd-g");
    assert_eq!(selected(&rig), 0..2);
    press(&mut rig, "cmd-g cmd-g");
    assert_eq!(selected(&rig), 10..12);
    press(&mut rig, "cmd-shift-g");
    assert_eq!(selected(&rig), 5..7);
}

#[gpui_kit::test]
fn replace_all_is_one_undo_step_and_exclude_skips_a_match(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"foo foo foo\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-r");
    rig.cx.simulate_input("foo");
    rig.cx.run_until_parked();
    press(&mut rig, "enter");
    press(&mut rig, "alt-l");
    assert_eq!(selected(&rig), 4..7);
    focus_replace(&mut rig);
    rig.cx.simulate_input("bar");
    press(&mut rig, "alt-a");
    assert_eq!(text(&rig), "foo bar bar\n");
    press(&mut rig, "escape");
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "foo foo foo\n");
}

#[gpui_kit::test]
fn an_excluded_match_stays_excluded_after_a_replace_of_another_length(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"foo foo foo\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-r");
    rig.cx.simulate_input("foo");
    rig.cx.run_until_parked();
    press(&mut rig, "enter enter enter");
    assert_eq!(selected(&rig), 8..11);
    press(&mut rig, "alt-l");
    focus_replace(&mut rig);
    rig.cx.simulate_input("barbaz");
    press(&mut rig, "alt-p");
    press(&mut rig, "alt-a");
    assert_eq!(text(&rig), "barbaz barbaz foo\n");
}

#[gpui_kit::test]
fn replace_puts_the_next_match_under_the_selection(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a-1 a-2 a-3\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-r");
    rig.cx.simulate_input("a-");
    rig.cx.run_until_parked();
    press(&mut rig, "enter");
    focus_replace(&mut rig);
    rig.cx.simulate_input("b+");
    press(&mut rig, "alt-p");
    assert_eq!(text(&rig), "b+1 a-2 a-3\n");
    assert_eq!(selected(&rig), 4..6);
}

#[gpui_kit::test]
fn typing_and_undo_in_the_find_bar_leave_the_document_alone(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"foo bar\n")]);
    open(&mut rig, "a.txt");
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(0..3, cx)));
    press(&mut rig, "cmd-f");
    rig.cx.simulate_input("(");
    rig.cx.run_until_parked();
    assert_eq!(text(&rig), "foo bar\n");
    press(&mut rig, common::UNDO);
    assert_eq!(text(&rig), "foo bar\n");
}

#[gpui_kit::test]
fn stepping_fills_the_history_and_recall_brings_it_back(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one two\nthree two\nfour\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-f");
    rig.cx.simulate_input("two");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    press(&mut rig, "enter");
    assert_eq!(selected(&rig), 4..7);
    press(&mut rig, "enter");
    assert_eq!(selected(&rig), 14..17);

    let v = view(&rig);
    rig.cx.update(|window, cx| v.update(cx, |v, cx| ide_gpui::find::recall(v, true, window, cx)));
    rig.cx.update(|window, cx| {
        v.update(cx, |v, cx| {
            ide_gpui::find::set_search(v, "four".into(), cx);
            ide_gpui::find::recall(v, true, window, cx)
        })
    });
    assert_eq!(v.read_with(&rig.cx, |v, _| v.find.opts.search.clone()), "two", "recalled from the history");
}

#[gpui_kit::test]
fn in_selection_limits_the_matches_and_a_multiline_query_matches(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\nab\nab\n")]);
    open(&mut rig, "a.txt");
    let v = view(&rig);
    rig.cx.update(|window, cx| {
        v.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(3..6, cx)));
        v.update(cx, |v, cx| ide_gpui::find::open(v, false, window, cx));
        v.update(cx, |v, cx| {
            ide_gpui::find::set_search(v, "ab".into(), cx);
            ide_gpui::find::toggle_selection(v, cx);
        });
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(matches(&rig), vec![3..5], "only the match inside the selection");
    let (found, bad, _) = ide_gpui::find::find_matches(
        "ab\nab\n",
        &ide_gpui::find::Options { search: "b\na".into(), ..Default::default() },
    );
    assert_eq!(found.as_slice(), std::slice::from_ref(&(1..4)));
    assert!(!bad);
}

fn scoped(rig: &mut Rig, selection: std::ops::Range<usize>) {
    press(rig, "cmd-r");
    rig.cx.simulate_input("ab");
    rig.cx.run_until_parked();
    view(rig).update(&mut rig.cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(selection, cx)));
    press(rig, "alt-e");
    focus_replace(rig);
    rig.cx.simulate_input("X");
}

#[gpui_kit::test]
fn replace_all_in_selection_leaves_the_rest_alone(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\nab\nab\n")]);
    open(&mut rig, "a.txt");
    scoped(&mut rig, 3..6);
    assert_eq!(matches(&rig), vec![3..5]);
    press(&mut rig, "alt-a");
    assert_eq!(text(&rig), "ab\nX\nab\n");
}

#[gpui_kit::test]
fn the_selection_scope_follows_edits_and_stays_in_its_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab\nab\nab\n"), ("b.txt", b"ab\nab\nab\n")]);
    open(&mut rig, "a.txt");
    scoped(&mut rig, 3..6);
    let v = view(&rig);
    rig.cx.update(|window, cx| {
        v.update(cx, |v, cx| {
            v.state.update(cx, |s, cx| {
                s.set_selected_range(0..0, cx);
                s.insert("zz".to_owned(), window, cx)
            })
        })
    });
    rig.cx.run_until_parked();
    press(&mut rig, "alt-a");
    assert_eq!(text(&rig), "zzab\nX\nab\n", "the scope moved with the inserted text");

    let file = rig.project().join("b.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the second tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    rig.cx.run_until_parked();
    press(&mut rig, "cmd-f");
    assert_eq!(view(&rig).read_with(&rig.cx, |v, _| v.find.opts.scope.clone()), None);
}

#[gpui_kit::test]
fn the_edit_menu_opens_this_bar_and_not_the_one_of_the_editor_kit(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"foo\n")]);
    open(&mut rig, "a.txt");
    let action = |wanted: &str| {
        let edit = ide_gpui::menus::menus().into_iter().find(|m| m.name == "Edit").expect("the Edit menu");
        edit.items
            .into_iter()
            .find_map(|i| match i {
                gpui_kit::MenuItem::Action { name, action, .. } if name == wanted => Some(action),
                _ => None,
            })
            .expect("the menu item")
    };
    for item in ["Find\u{2026}", "Replace\u{2026}"] {
        rig.cx.update(|window, cx| window.dispatch_action(action(item), cx));
        rig.cx.run_until_parked();
        assert!(view(&rig).read_with(&rig.cx, |v, _| v.find.open), "{item}");
        press(&mut rig, "escape");
    }
    rig.cx.simulate_input("x");
    assert_eq!(text(&rig), "xfoo\n", "the focus is back in the text");
}

#[gpui_kit::test]
fn a_tab_opened_under_a_prompt_does_not_take_its_keys(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"foo\n"), ("b.txt", b"bar\n")]);
    open(&mut rig, "a.txt");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| {
        let prompt = ide_gpui::prompt::Prompt {
            title: "Recovered".into(),
            body: String::new(),
            input: None,
            choices: vec![ide_gpui::prompt::Choice::cancel()],
        };
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx))
    });
    let file = rig.project().join("b.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 2));
    rig.cx.run_until_parked();
    press(&mut rig, "tab");
    press(&mut rig, "escape");
    assert!(!overlay.read_with(&rig.cx, |o, _| o.is_open()));
    assert_eq!(text(&rig), "bar\n");
    rig.cx.simulate_input("x");
    assert_eq!(text(&rig), "xbar\n", "after the prompt the editor has the focus");
}

#[gpui_kit::test]
fn a_pasted_multiline_query_matches_and_typing_scrolls_to_the_first_result(cx: &mut TestAppContext) {
    let mut body = String::from("ab\nab\n");
    for i in 0..200 {
        body.push_str(&format!("line {i}\n"));
    }
    body.push_str("needle\n");
    let mut rig = rig_with(cx, &[("a.txt", body.as_bytes())]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-f");
    rig.cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("b\na".into()));
    press(&mut rig, if cfg!(target_os = "macos") { "cmd-v" } else { "ctrl-v" });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert_eq!(matches(&rig), vec![1..4]);
    let v = view(&rig);
    rig.cx.update(|window, cx| {
        v.update(cx, |v, cx| ide_gpui::find::set_search(v, "needle".into(), cx));
        window.refresh();
    });
    rig.cx.run_until_parked();
    let top = v.read_with(&rig.cx, |v, cx| v.state.read(cx).scroll_y_f64());
    assert!(top < -1000., "the first result is scrolled into view, got {top}");
}

#[gpui_kit::test]
fn tab_and_the_arrows_in_the_find_field_do_not_edit_the_query(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"one two\nthree two\nfour\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-r");
    rig.cx.simulate_input("two");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    press(&mut rig, "down");
    assert_eq!(selected(&rig), 4..7, "Down steps to the next match");
    press(&mut rig, "down");
    assert_eq!(selected(&rig), 14..17);
    press(&mut rig, "up");
    assert_eq!(selected(&rig), 4..7, "Up steps back");
    press(&mut rig, "tab");
    let v = view(&rig);
    let (query, replace_focused) = rig.cx.update(|window, cx| {
        v.read_with(cx, |v, cx| {
            (v.find.opts.search.clone(), v.find.replace_input().read(cx).focus_handle(cx).is_focused(window))
        })
    });
    assert_eq!(query, "two", "Tab does not insert spaces into the query");
    assert!(replace_focused, "Tab moves to the Replace field");
}

#[gpui_kit::test]
fn the_first_result_scrolls_into_view_with_folded_blocks(cx: &mut TestAppContext) {
    let mut body = String::new();
    for i in 0..8 {
        body.push_str(&format!("function f{i}() {{\n"));
        for j in 0..40 {
            body.push_str(&format!("  let v{j} = {j};\n"));
        }
        body.push_str("}\n");
    }
    for i in 0..8 {
        body.push_str(&format!("let w{i} = {i};\n"));
    }
    body.push_str("let needle = 1;\n");
    for i in 0..400 {
        body.push_str(&format!("let z{i} = {i};\n"));
    }
    let mut rig = rig_with(cx, &[("a.ts", body.as_bytes())]);
    rig.cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(400.)));
    open(&mut rig, "a.ts");
    rig.cx.run_until_parked();
    let state = view(&rig).read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.fold_all(cx);
        });
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let v = view(&rig);
    rig.cx.update(|window, cx| {
        v.update(cx, |v, cx| ide_gpui::find::open(v, false, window, cx));
        v.update(cx, |v, cx| ide_gpui::find::set_search(v, "needle".into(), cx));
        window.refresh();
    });
    rig.cx.run_until_parked();
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let (rows, display_row) = v.read_with(&rig.cx, |v, cx| {
        let s = v.state.read(cx);
        let at = s.text().offset_to_position(v.find.matches[0].start);
        let point = BufferPoint::new(at.line as usize, at.character as usize);
        (s.visible_row_range().expect("laid out"), s.display_map().buffer_pos_to_display_pos(point).row)
    });
    assert!(rows.contains(&display_row), "the match shows: visible {rows:?}, match row {display_row}");
}

#[gpui_kit::test]
fn cmd_g_steps_from_inside_the_find_field(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"ab x ab x ab\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-f");
    rig.cx.simulate_input("ab");
    rig.cx.run_until_parked();
    press(&mut rig, "cmd-g");
    assert_eq!(selected(&rig), 0..2);
    press(&mut rig, "cmd-g");
    assert_eq!(selected(&rig), 5..7);
    press(&mut rig, "cmd-shift-g");
    assert_eq!(selected(&rig), 0..2);
    assert!(view(&rig).read_with(&rig.cx, |v, _| v.find.open));
}

#[gpui_kit::test]
fn a_replacement_template_reads_groups_and_an_unknown_one_changes_nothing(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"foo.old\n")]);
    open(&mut rig, "a.txt");
    press(&mut rig, "cmd-r");
    press(&mut rig, "alt-x");
    rig.cx.simulate_input("(\\w+)\\.old");
    rig.cx.run_until_parked();
    focus_replace(&mut rig);
    rig.cx.simulate_input("$2");
    press(&mut rig, "alt-a");
    assert_eq!(text(&rig), "foo.old\n");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("find-replace-error").is_some(), "the bar says why");

    press(&mut rig, "backspace backspace");
    rig.cx.simulate_input("$1_new");
    press(&mut rig, "alt-a");
    assert_eq!(text(&rig), "foo_new\n");
    assert!(rig.cx.debug_bounds("find-replace-error").is_none());
}
