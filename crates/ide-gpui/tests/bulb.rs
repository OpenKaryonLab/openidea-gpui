//! The quick-fix lightbulb sits where the web puts it and a click on it opens the list of fixes.

mod common;

use common::rig_fake;
use gpui_kit::{Modifiers, MouseButton, TestAppContext};
use std::time::Duration;

#[gpui_kit::test]
fn the_bulb_floats_left_of_the_text_and_a_click_opens_the_fixes(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let executor = rig.cx.executor();
    let v = view.clone();
    rig.until("the bulb", |cx| {
        executor.advance_clock(Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        v.read_with(cx, |v, _| v.bulb() == Some(0))
    });
    rig.cx.run_until_parked();

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = view.read_with(&rig.cx, |v, _| v.bulb_bounds()).expect("the bulb is painted").center();
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    rig.until("the list", |cx| state.read_with(cx, |s, _| s.code_action_menu_state().open));
}

#[gpui_kit::test]
fn cmd_click_in_the_text_puts_the_caret_there_and_goes_to_the_definition(cx: &mut TestAppContext) {
    use gpui_kit::component::input::DefinitionProvider;
    use std::{cell::RefCell, rc::Rc};
    struct Asked(Rc<RefCell<Vec<usize>>>);
    impl DefinitionProvider for Asked {
        fn definitions(
            &self,
            _: &gpui_kit::component::input::Rope,
            offset: usize,
            _: &mut gpui_kit::Window,
            _: &mut gpui_kit::App,
        ) -> gpui_kit::Task<gpui_kit::Result<Vec<lsp_types::LocationLink>>> {
            self.0.borrow_mut().push(offset);
            gpui_kit::Task::ready(Ok(vec![]))
        }
    }
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let asked = Rc::new(RefCell::new(vec![]));
    state.update(&mut rig.cx, |s, _| s.lsp_mut().definition_provider = Some(Rc::new(Asked(asked.clone()))));
    rig.cx.run_until_parked();
    let at = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(4..9)).unwrap().center());
    rig.cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    rig.cx.simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert!(asked.borrow().is_empty(), "a plain click does not ask");
    let shortcut = if cfg!(target_os = "macos") { Modifiers::command() } else { Modifiers::control() };
    rig.cx.simulate_mouse_down(at, MouseButton::Left, shortcut);
    rig.cx.simulate_mouse_up(at, MouseButton::Left, shortcut);
    rig.cx.run_until_parked();
    assert_eq!(asked.borrow().len(), 1, "cmd-click asks for the definition once");
    assert!((5..=7).contains(&asked.borrow()[0]), "at the clicked symbol: {:?}", asked.borrow());

    let bounds = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(14..14)).unwrap());
    let blank = gpui_kit::point(bounds.origin.x + gpui_kit::px(200.), bounds.center().y);
    rig.cx.simulate_mouse_down(blank, MouseButton::Left, shortcut);
    rig.cx.simulate_mouse_up(blank, MouseButton::Left, shortcut);
    rig.cx.run_until_parked();
    assert_eq!(asked.borrow().len(), 1, "blank space right of the line asks nothing");
    assert_eq!(state.read_with(&rig.cx, |s, _| s.selected_range()), 14..14, "but the caret goes to the line end");
}
