//! Completion popup: resolve of the selected item and commit characters, against the fake server.

mod common;

use common::rig_fake;
use gpui_kit::TestAppContext;
use std::time::Duration;

fn docs(s: &gpui_kit::component::input::EditorState, ix: usize) -> bool {
    format!("{:?}", s.completion_menu_state().items[ix].documentation).contains("docs of")
}

#[gpui_kit::test]
fn selected_item_is_resolved_and_a_commit_character_accepts_it(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    assert_eq!(state.read_with(&rig.cx, |s, _| s.lsp().completion_menu.row_height), gpui_kit::px(24.));

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| {
        backend
            .call(cx, |host, w| async move {
                use ide_workspace::SettingsScope::Global;
                let set = |key: &str, value: &str| {
                    ide_host::ops::project::settings_set(&host, &w, Global, key.into(), value.into()).map(drop)
                };
                set("editor.completion.showDocumentation", "true")?;
                set("editor.completion.documentationDelay", "0")
            })
            .detach()
    });
    rig.cx.run_until_parked();

    rig.cx.simulate_keystrokes(".");
    let s = state.clone();
    rig.until("the menu", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| s.completion_menu_state().items.len() == 2)
    });
    rig.cx.simulate_keystrokes("down");
    let s = state.clone();
    rig.until("the resolve of beta", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| docs(s, 1))
    });
    rig.cx.simulate_keystrokes("up");
    let s = state.clone();
    rig.until("the resolve of alpha", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| docs(s, 0))
    });
    assert!(rig.asked("completionItem/resolve") >= 2);

    // The user moved the selection, so `.` (an item commit character) accepts alpha and is typed after it.
    rig.cx.simulate_keystrokes(".");
    rig.cx.run_until_parked();
    assert_eq!(state.read_with(&rig.cx, |s, _| s.text().to_string()), "use late::alpha;\n.alpha.");
}

#[gpui_kit::test]
fn the_list_shows_whole_rows_without_a_strip_below(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"x\n")]);
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |v, cx| v.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    let items = |n: usize| {
        (0..n)
            .map(|i| lsp_types::CompletionItem { label: format!("item{i:02}"), ..Default::default() })
            .collect::<Vec<_>>()
    };
    let height = |rig: &mut common::Rig| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.debug_bounds("completion-menu").expect("the menu").size.height
    };
    state.update(&mut rig.cx, |s, cx| s.present_completion_items(0, "", items(12), cx));
    height(&mut rig);
    state.update(&mut rig.cx, |s, cx| s.present_completion_items(0, "", items(3), cx));
    let three = height(&mut rig);
    state.update(&mut rig.cx, |s, cx| s.present_completion_items(0, "", items(12), cx));
    height(&mut rig);
    let full = height(&mut rig);
    let row = |rig: &mut common::Rig, i: usize| {
        let name: &'static str = Box::leak(format!("completion-row-{i}").into_boxed_str());
        rig.cx.debug_bounds(name).unwrap_or_else(|| panic!("no row {i}"))
    };
    rig.cx.simulate_keystrokes("up");
    height(&mut rig);
    let pitch = row(&mut rig, 6).origin.y - row(&mut rig, 5).origin.y;
    let padding = three - pitch * 3.;
    assert_eq!(full - padding, pitch * 11., "the list is 11 whole rows high");
    let (menu, last) = (rig.cx.debug_bounds("completion-menu").unwrap(), row(&mut rig, 11));
    assert!(last.bottom() <= menu.bottom() - padding / 2., "the last row is cut");
}

#[gpui_kit::test]
fn an_item_its_server_inserts_runs_its_command_and_the_edit_arrives(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));

    rig.cx.simulate_keystrokes("k");
    let s = state.clone();
    rig.until("the menu", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| s.completion_menu_state().items.len() == 1)
    });
    rig.cx.simulate_keystrokes("enter");
    let s = state.clone();
    rig.until("the server's edit", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| s.text() == "kot()")
    });
    assert_eq!(rig.asked("workspace/executeCommand"), 1);
    assert_eq!(
        state.read_with(&rig.cx, |s, _| s.cursor()),
        4,
        "the caret is inside the parentheses of a call with arguments"
    );
}

fn typing_rig(cx: &mut TestAppContext) -> (common::Rig, gpui_kit::Entity<gpui_kit::component::input::EditorState>) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    (rig, state)
}

fn menu_for(
    rig: &mut common::Rig,
    state: &gpui_kit::Entity<gpui_kit::component::input::EditorState>,
    query: &'static str,
) {
    let s = state.clone();
    rig.until(query, move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| s.completion_menu_state().open && s.completion_menu_state().query == query)
    });
}

fn stays_closed(rig: &mut common::Rig, state: &gpui_kit::Entity<gpui_kit::component::input::EditorState>) {
    for _ in 0..5 {
        rig.cx.executor().advance_clock(Duration::from_millis(30));
        rig.cx.run_until_parked();
    }
    assert!(!state.read_with(&rig.cx, |s, _| s.completion_menu_state().open));
}

#[gpui_kit::test]
fn backspace_inside_the_typed_word_keeps_the_menu_open_and_leaving_it_closes_it(cx: &mut TestAppContext) {
    let (mut rig, state) = typing_rig(cx);
    rig.cx.simulate_keystrokes(".");
    menu_for(&mut rig, &state, ".");
    rig.cx.simulate_keystrokes("a l");
    menu_for(&mut rig, &state, ".al");
    rig.cx.simulate_keystrokes("backspace");
    menu_for(&mut rig, &state, ".a");
    rig.cx.simulate_keystrokes("backspace");
    menu_for(&mut rig, &state, ".");
    rig.cx.simulate_keystrokes("backspace");
    stays_closed(&mut rig, &state);
}

#[gpui_kit::test]
fn two_backspaces_before_the_reply_keep_the_session(cx: &mut TestAppContext) {
    let (mut rig, state) = typing_rig(cx);
    rig.cx.simulate_keystrokes(". a l p");
    menu_for(&mut rig, &state, ".alp");
    rig.cx.simulate_keystrokes("backspace backspace");
    menu_for(&mut rig, &state, ".a");
}

#[gpui_kit::test]
fn backspace_after_an_empty_reply_asks_again(cx: &mut TestAppContext) {
    let (mut rig, state) = typing_rig(cx);
    rig.cx.simulate_keystrokes(". a");
    menu_for(&mut rig, &state, ".a");
    rig.cx.simulate_keystrokes("q");
    stays_closed(&mut rig, &state);
    rig.cx.simulate_keystrokes("backspace");
    menu_for(&mut rig, &state, ".a");
}

#[gpui_kit::test]
fn backspace_after_escape_or_a_caret_move_stays_closed(cx: &mut TestAppContext) {
    let (mut rig, state) = typing_rig(cx);
    rig.cx.simulate_keystrokes(". a l p");
    menu_for(&mut rig, &state, ".alp");
    rig.cx.simulate_keystrokes("escape backspace");
    stays_closed(&mut rig, &state);
    rig.cx.simulate_keystrokes("p");
    menu_for(&mut rig, &state, ".alp");
    rig.cx.simulate_keystrokes("left backspace");
    stays_closed(&mut rig, &state);
}

#[gpui_kit::test]
fn documentation_stays_hidden_while_the_setting_is_off(cx: &mut TestAppContext) {
    let (mut rig, log) = rig_fake(cx, &[("a.fk", b"")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes(".");
    let s = state.clone();
    rig.until("the menu", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| s.completion_menu_state().items.len() == 2)
    });
    rig.cx.simulate_keystrokes("down");
    // The server is another process: wait in real time for it to be asked, as the other tests wait for the docs.
    let resolved = move || {
        std::fs::read_to_string(&log).unwrap_or_default().lines().any(|l| l.starts_with("completionItem/resolve "))
    };
    rig.until("the resolve", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        resolved()
    });
    for _ in 0..20 {
        rig.cx.executor().advance_clock(Duration::from_millis(30));
        rig.cx.run_until_parked();
    }
    assert!(!state.read_with(&rig.cx, |s, _| docs(s, 1)));
}

#[gpui_kit::test]
fn docs_a_server_sends_inline_show_when_the_setting_is_on(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| {
        backend
            .call(cx, |host, w| async move {
                use ide_workspace::SettingsScope::Global;
                ide_host::ops::project::settings_set(
                    &host,
                    &w,
                    Global,
                    "editor.completion.showDocumentation".into(),
                    "true".into(),
                )
                .map(drop)
            })
            .detach()
    });
    rig.until("the setting", |_| {
        ide_host::ops::project::settings_get(&backend.host, &backend.window).editor.completion.show_documentation
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.simulate_keystrokes("q");
    let s = state.clone();
    rig.until("the inline docs", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(30));
        s.read_with(cx, |s, _| {
            let items = &s.completion_menu_state().items;
            items.len() == 1 && format!("{:?}", items[0].documentation).contains("inline docs")
        })
    });
}
