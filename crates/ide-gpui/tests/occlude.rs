//! A floating layer takes the click: the press on one of its rows must not reach what lies under it.

use gpui_kit::{
    AnyElement, AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, Modifiers, MouseButton,
    ParentElement as _, Render, StatefulInteractiveElement as _, Styled as _, TestAppContext, VisualTestContext,
    Window, WindowOptions, div, point, px,
};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::ctxpop::{self, Pick, Row};
use ide_gpui::prompt::{Level, Overlay};
use ide_gpui::titlebar::{popup_frame, popup_row};
use std::cell::Cell;
use std::rc::Rc;

type Layer = Box<dyn Fn(&mut Context<Stage>) -> AnyElement>;

/// An interactive surface over the whole window with a layer floating on top of it.
struct Stage {
    under: Rc<Cell<u32>>,
    layer: Layer,
}

impl Render for Stage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (down, up) = (self.under.clone(), self.under.clone());
        div()
            .id("surface")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .on_mouse_down(MouseButton::Left, move |_, _, _| down.set(down.get() + 1))
            .on_mouse_up(MouseButton::Left, move |_, _, _| up.set(up.get() + 1))
            .child((self.layer)(cx))
    }
}

/// Hovers `hover` (when given), clicks `row` and returns how often the surface under the layer saw a button event.
fn click_on_layer(cx: &mut TestAppContext, layer: Layer, hover: Option<&'static str>, row: &'static str) -> u32 {
    // The host's plugin thread reports to the window from its own thread, as in every other rig.
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().to_path_buf();
    let under = Rc::new(Cell::new(0));
    let seen = under.clone();
    let (handle, _stage) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        ide_gpui::theme::init(cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| Stage { under: seen, layer })).unwrap()
    });
    let mut vcx = VisualTestContext::from_window(handle, cx);
    vcx.run_until_parked();
    vcx.update(|window, _| window.refresh());
    vcx.run_until_parked();
    if let Some(hover) = hover {
        let at = vcx.debug_bounds(hover).unwrap_or_else(|| panic!("no {hover}")).center();
        vcx.simulate_mouse_move(at, None, Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, _| window.refresh());
        vcx.run_until_parked();
    }
    let at = vcx.debug_bounds(row).unwrap_or_else(|| panic!("no {row}")).center();
    vcx.simulate_click(at, Modifiers::none());
    vcx.run_until_parked();
    let corner = point(px(2.), px(2.));
    let before = under.get();
    vcx.simulate_click(corner, Modifiers::none());
    assert!(under.get() > before, "the surface under the layer does not see a click, the test proves nothing");
    under.set(before);
    under.get()
}

fn menu(prefix: &'static str, rows: Vec<Row>, hit: Rc<Cell<bool>>) -> Layer {
    Box::new(move |cx| {
        let hit = hit.clone();
        ctxpop::menu(
            prefix,
            point(px(100.), px(100.)),
            &rows,
            move |_| -> Pick {
                let hit = hit.clone();
                Box::new(move |_, _, _| hit.set(true))
            },
            |_, _| (),
            cx,
        )
        .into_any_element()
    })
}

#[gpui_kit::test]
fn a_menu_row_takes_the_click_alone(cx: &mut TestAppContext) {
    let hit = Rc::new(Cell::new(false));
    let layer = menu("occ-menu", vec![Row::item(0, "One")], hit.clone());
    assert_eq!(click_on_layer(cx, layer, None, "occ-menu-0"), 0, "the click went through the menu");
    assert!(hit.get(), "the row did not react");
}

#[gpui_kit::test]
fn a_submenu_row_takes_the_click_alone(cx: &mut TestAppContext) {
    let hit = Rc::new(Cell::new(false));
    let rows = vec![Row::Sub { label: "More".into(), rows: vec![Row::item(0, "Deep")] }];
    let layer = menu("occ-sub", rows, hit.clone());
    assert_eq!(
        click_on_layer(cx, layer, Some("occ-sub-sub-0"), "occ-sub-0-0"),
        0,
        "the click went through the submenu"
    );
    assert!(hit.get(), "the submenu row did not react");
}

#[gpui_kit::test]
fn a_popup_row_takes_the_click_alone(cx: &mut TestAppContext) {
    let hit = Rc::new(Cell::new(false));
    let seen = hit.clone();
    let layer: Layer = Box::new(move |cx| {
        let seen = seen.clone();
        div()
            .relative()
            .child(
                popup_frame("occ-popup", false, px(260.), cx).child(
                    popup_row("occ-popup-row", None, "Row".into(), None, cx)
                        .debug_selector(|| "occ-popup-row".into())
                        .on_click(move |_, _, _| seen.set(true)),
                ),
            )
            .into_any_element()
    });
    assert_eq!(click_on_layer(cx, layer, None, "occ-popup-row"), 0, "the click went through the popup");
    assert!(hit.get(), "the row did not react");
}

fn overlay(open_log: bool) -> (Layer, Rc<Cell<Option<Entity<Overlay>>>>) {
    let slot: Rc<Cell<Option<Entity<Overlay>>>> = Rc::new(Cell::new(None));
    let keep = slot.clone();
    let layer: Layer = Box::new(move |cx| {
        let o = slot.take().unwrap_or_else(|| {
            cx.new(|cx| {
                let mut o = Overlay::new(cx);
                o.notify(Level::Info, "saved", cx);
                if open_log {
                    o.toggle_log(cx);
                }
                o
            })
        });
        slot.set(Some(o.clone()));
        div().size_full().flex().flex_col().child(div().flex_1()).child(o).into_any_element()
    });
    (layer, keep)
}

#[gpui_kit::test]
fn a_balloon_takes_the_click_alone(cx: &mut TestAppContext) {
    let (layer, _) = overlay(false);
    assert_eq!(click_on_layer(cx, layer, None, "balloon-1"), 0, "the click went through the balloon");
}

#[gpui_kit::test]
fn a_notification_log_row_takes_the_click_alone(cx: &mut TestAppContext) {
    let (layer, shown) = overlay(true);
    assert_eq!(click_on_layer(cx, layer, None, "log-close-1"), 0, "the click went through the log");
    let o = shown.take().unwrap();
    assert!(cx.read_entity(&o, |o, _| o.log().is_empty()), "the entry did not react");
}
