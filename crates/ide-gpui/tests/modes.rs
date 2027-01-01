//! View › Appearance: Distraction Free, Presentation and Zen modes and the Presentation Assistant.

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use ide_gpui::modes::{self, Mode};
use ide_gpui::workspace::ToolId;

fn setup(cx: &mut TestAppContext) -> Rig {
    let mut rig = rig_with(cx, &[("main.rs", b"fn main() {}\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig
}

fn toggle(rig: &mut Rig, mode: Mode) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.toggle_view_mode(mode, window, cx)));
    rig.cx.run_until_parked();
}

fn shown(rig: &mut Rig, selector: &'static str) -> bool {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).is_some()
}

#[gpui_kit::test]
fn distraction_free_mode_hides_the_chrome_centres_the_editor_and_leaving_restores_the_layout(cx: &mut TestAppContext) {
    let mut rig = setup(cx);
    assert!(shown(&mut rig, "status-bar"));
    assert!(shown(&mut rig, "title-gear"));
    let open_before = rig.ws.read_with(&rig.cx, |w, _| w.open_tools().0 == Some(ToolId::Project));
    assert!(open_before, "the Project tool window is open at the start");

    toggle(&mut rig, Mode::DistractionFree);
    assert!(!shown(&mut rig, "status-bar"), "the status bar is hidden");
    assert!(!shown(&mut rig, "title-gear"), "the toolbar is hidden");
    assert!(!shown(&mut rig, "stripe-more"), "the stripes are hidden");
    let column = rig.cx.debug_bounds("distraction-free-column").expect("the centred column");
    let area = rig.cx.debug_bounds("distraction-free").expect("the editor area");
    let left = column.left() - area.left();
    let right = area.right() - column.right();
    assert!((left - right).abs() < gpui_kit::px(2.), "the column is centred: {left:?} / {right:?}");
    assert!(column.size.width < area.size.width, "narrower than the window");
    assert_eq!(rig.cx.update(|_, _| modes::mode()), Mode::DistractionFree);

    toggle(&mut rig, Mode::DistractionFree);
    assert!(shown(&mut rig, "status-bar"));
    assert!(shown(&mut rig, "title-gear"));
    assert!(!shown(&mut rig, "distraction-free"));
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.open_tools().0 == Some(ToolId::Project)), "the tool window is back");
}

#[gpui_kit::test]
fn presentation_mode_enlarges_the_font_and_shows_the_shortcut_of_each_action(cx: &mut TestAppContext) {
    let mut rig = setup(cx);
    let before = ide_gpui::viewopts::code_size();
    rig.cx.simulate_keystrokes("cmd-shift-o");
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.presented().is_none()), "no assistant outside presentation mode");
    rig.cx.simulate_keystrokes("escape");

    toggle(&mut rig, Mode::Presentation);
    assert!(ide_gpui::viewopts::code_size() > before, "a larger editor font");
    assert!(!shown(&mut rig, "status-bar"));
    rig.cx.simulate_keystrokes("cmd-shift-o");
    rig.cx.run_until_parked();
    let presented = rig.ws.read_with(&rig.cx, |w, _| w.presented().cloned()).expect("the assistant shows the action");
    assert_eq!(presented.title, "Go to File");
    assert!(presented.shortcut.is_some_and(|s| !s.is_empty()));
    assert!(shown(&mut rig, "presentation-assistant"));
    rig.cx.simulate_keystrokes("escape");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(30));
    rig.cx.run_until_parked();
    assert!(!shown(&mut rig, "presentation-assistant"), "the popup goes after a few seconds");

    toggle(&mut rig, Mode::Presentation);
    assert_eq!(ide_gpui::viewopts::code_size(), before, "the font size from before");
    assert!(shown(&mut rig, "status-bar"));
}

#[gpui_kit::test]
fn zen_mode_hides_the_chrome_and_switching_modes_keeps_one_on(cx: &mut TestAppContext) {
    let mut rig = setup(cx);
    toggle(&mut rig, Mode::Zen);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.view_mode()), Mode::Zen);
    assert!(!shown(&mut rig, "status-bar"));
    toggle(&mut rig, Mode::DistractionFree);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.view_mode()), Mode::DistractionFree);
    toggle(&mut rig, Mode::DistractionFree);
    assert_eq!(rig.ws.read_with(&rig.cx, |w, _| w.view_mode()), Mode::Normal);
    assert!(shown(&mut rig, "status-bar"));
}

#[gpui_kit::test]
fn search_reopens_from_its_own_notification_in_both_layouts(cx: &mut TestAppContext) {
    let mut rig = setup(cx);
    let search = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    for narrow in [false, true] {
        if narrow {
            toggle(&mut rig, Mode::DistractionFree);
        }
        // Open the entity directly, without refreshing the workspace or the window.
        for _ in 0..2 {
            assert!(rig.cx.debug_bounds("se-preview").is_none());
            rig.cx.update(|window, cx| {
                search.update(cx, |s, cx| s.show(ide_gpui::everywhere::Tab::Files, None, window, cx))
            });
            rig.cx.run_until_parked();
            assert!(rig.cx.debug_bounds("se-preview").is_some());
            rig.cx.update(|window, cx| search.update(cx, |s, cx| s.close(window, cx)));
            rig.cx.run_until_parked();
            assert!(rig.cx.debug_bounds("se-preview").is_none());
        }
    }
    toggle(&mut rig, Mode::DistractionFree);
}
