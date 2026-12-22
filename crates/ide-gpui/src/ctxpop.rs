//! A right-click menu drawn inside the window (the kit's native menu cannot be driven by a test or follow the theme):
//! rows with a stable id, separators and submenus that open to the side when the pointer comes over their row and stay until it comes over another one.

use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

#[derive(Clone)]
pub enum Row {
    Item { id: usize, label: String, hint: Option<String>, enabled: bool, active: bool, raw: bool },
    Sub { label: String, rows: Vec<Row> },
    Sep,
}

impl Row {
    pub fn item(id: usize, label: impl Into<String>) -> Self {
        Row::Item { id, label: label.into(), hint: None, enabled: true, active: false, raw: false }
    }

    /// A row that is data (a branch, a file, a device): shown as it is, never translated.
    pub fn data(id: usize, label: impl Into<String>) -> Self {
        Row::Item { id, label: label.into(), hint: None, enabled: true, active: false, raw: true }
    }

    pub fn hint(mut self, text: &str) -> Self {
        if let Row::Item { hint, .. } = &mut self {
            *hint = Some(text.to_owned());
        }
        self
    }

    pub fn active(mut self, on: bool) -> Self {
        if let Row::Item { active, .. } = &mut self {
            *active = on;
        }
        self
    }

    pub fn when(mut self, on: bool) -> Self {
        if let Row::Item { enabled, .. } = &mut self {
            *enabled = on;
        }
        self
    }
}

/// The submenu that is open, as the path of its row; empty for none. One menu is on screen at a time.
#[derive(Default)]
struct OpenSub(String);

impl Global for OpenSub {}

/// The keyboard's place in the menu on screen: the rows from the top level inward, the last one being the highlighted row and
/// the ones before it the submenus that are open.
#[derive(Default)]
struct Keys {
    root: String,
    trail: Vec<usize>,
    active: Option<Active>,
    watch: Option<Subscription>,
}

impl Global for Keys {}

/// What the keyboard needs of the menu that painted last.
struct Active {
    window: gpui::AnyWindowHandle,
    root: String,
    rows: Vec<Row>,
    picks: std::rc::Rc<Vec<(usize, Pick)>>,
    close: CloseMenu,
}

impl Keys {
    fn here(&self, root: &str, pos: &[usize]) -> Option<usize> {
        (self.root == root && self.trail.len() == pos.len() + 1 && self.trail.starts_with(pos))
            .then(|| self.trail[pos.len()])
    }

    fn inside(&self, root: &str, pos: &[usize], n: usize) -> bool {
        self.root == root
            && self.trail.len() > pos.len() + 1
            && self.trail.starts_with(pos)
            && self.trail[pos.len()] == n
    }
}

/// The right button that opened the menu is still held and has left the place of the press: its release runs the row under it.
struct RightDrag;

impl Global for RightDrag {}

/// How far the held right button moves before it counts as a drag.
const RIGHT_DRAG: f32 = 4.;

fn end_right_drag(cx: &mut App) -> bool {
    let on = cx.has_global::<RightDrag>();
    if on {
        cx.remove_global::<RightDrag>();
    }
    on
}

/// The menu is gone (a pick, a close, or its owner stopped painting it): no row is highlighted, no submenu is open.
fn release(cx: &mut App) {
    end_right_drag(cx);
    cx.set_global(OpenSub::default());
    if cx.has_global::<Keys>() {
        let keys = cx.global_mut::<Keys>();
        keys.trail.clear();
        keys.active = None;
    }
}

fn selectable(row: &Row) -> bool {
    matches!(row, Row::Item { enabled: true, .. } | Row::Sub { .. })
}

fn label(row: &Row) -> SharedString {
    match row {
        Row::Item { label, raw: true, .. } => label.clone().into(),
        Row::Item { label, .. } | Row::Sub { label, .. } => crate::locale::text(label),
        Row::Sep => "".into(),
    }
}

/// The rows of the level the trail's last row belongs to.
fn level<'a>(list: &'a [Row], trail: &[usize]) -> &'a [Row] {
    let mut rows = list;
    for &n in &trail[..trail.len().saturating_sub(1)] {
        match rows.get(n) {
            Some(Row::Sub { rows: inner, .. }) => rows = inner,
            _ => break,
        }
    }
    rows
}

/// The next selectable row from `from` in `step` direction, wrapping; `None` when there is none.
fn walk(rows: &[Row], from: Option<usize>, step: isize) -> Option<usize> {
    let n = rows.len() as isize;
    let mut i = from.map_or(if step > 0 { -1 } else { 0 }, |i| i as isize);
    for _ in 0..n {
        i = (i + step).rem_euclid(n);
        if selectable(&rows[i as usize]) {
            return Some(i as usize);
        }
    }
    None
}

enum Move {
    Stay,
    Close,
    Run(usize),
}

/// One key of the menu, as the web's `Menu.tsx`: arrows and Home/End move (wrapping), Right opens a submenu, Left closes one,
/// Enter or Space runs the row, a letter jumps to the next row that starts with it, Escape closes the menu.
fn step(list: &[Row], trail: &mut Vec<usize>, key: &str, typed: Option<&str>) -> Option<Move> {
    let rows = level(list, trail);
    let at = trail.last().copied();
    let to = |i: Option<usize>, trail: &mut Vec<usize>| {
        if let Some(i) = i {
            match trail.last_mut() {
                Some(last) => *last = i,
                None => trail.push(i),
            }
        }
        Some(Move::Stay)
    };
    let enter = |trail: &mut Vec<usize>, rows: &[Row]| match at.and_then(|i| rows.get(i)) {
        Some(Row::Sub { rows: inner, .. }) => {
            if let Some(first) = walk(inner, None, 1) {
                trail.push(first);
            }
            Some(Move::Stay)
        }
        Some(Row::Item { id, enabled: true, .. }) => Some(Move::Run(*id)),
        _ => Some(Move::Stay),
    };
    match key {
        "down" => to(walk(rows, at, 1), trail),
        "up" => to(walk(rows, at, -1), trail),
        "home" => to(walk(rows, None, 1), trail),
        "end" => to(walk(rows, Some(0), -1), trail),
        "right" => match at.and_then(|i| rows.get(i)) {
            Some(Row::Sub { .. }) => enter(trail, rows),
            _ => Some(Move::Stay),
        },
        "left" => {
            if trail.len() > 1 {
                trail.pop();
            }
            Some(Move::Stay)
        }
        "enter" | "space" => enter(trail, rows),
        "escape" => Some(Move::Close),
        "tab" => Some(Move::Stay),
        _ => {
            let c = typed?.to_lowercase();
            let n = rows.len();
            let from = at.unwrap_or(n.saturating_sub(1));
            let found = (1..=n)
                .map(|s| (from + s) % n)
                .find(|&i| selectable(&rows[i]) && label(&rows[i]).to_lowercase().starts_with(&c));
            to(found, trail)
        }
    }
}

/// The pointer came over a row: what is open now is `path`, so a sibling's submenu closes.
fn over(path: String) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    move |entered, window, cx| {
        if *entered && cx.try_global::<OpenSub>().is_none_or(|o| o.0 != path) {
            cx.set_global(OpenSub(path.clone()));
            window.refresh();
        }
    }
}

pub type Pick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type CloseMenu = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

fn rows(
    root: &str,
    prefix: &str,
    level: &str,
    pos: &[usize],
    list: &[Row],
    pick: &dyn Fn(usize) -> Pick,
    cx: &App,
) -> Vec<AnyElement> {
    let p = theme::palette(cx);
    let opened = cx.try_global::<OpenSub>().map_or("", |o| o.0.as_str());
    let keys = cx.try_global::<Keys>();
    let steered = keys.is_some_and(|k| k.root == root && !k.trail.is_empty());
    let marked = keys.and_then(|k| k.here(root, pos));
    list.iter()
        .enumerate()
        .map(|(n, row)| match row {
            Row::Sep => div().h(px(1.)).mx(px(4.)).my(px(4.)).bg(p.border).into_any_element(),
            Row::Item { id, hint, enabled, active, .. } => {
                let key = format!("{prefix}-{id}");
                let check = format!("{key}-check");
                let base = div()
                    .id(SharedString::from(key.clone()))
                    .debug_selector(move || key.clone())
                    .on_hover(over(level.to_owned()))
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(16.))
                    .rounded(metrics::control_radius())
                    .child(div().flex_1().truncate().child(label(row)))
                    .when(*active, |d| d.child(div().debug_selector(move || check.clone()).child("\u{2713}")))
                    .children(
                        hint.clone().map(|h| div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(h)),
                    );
                let lit = if steered { marked == Some(n) } else { *active };
                let base = if lit { base.bg(p.hover) } else { base };
                if *enabled {
                    let run = pick(*id);
                    base.cursor_pointer()
                        .hover(|d| d.bg(p.hover))
                        .on_click(pick(*id))
                        .on_mouse_up(MouseButton::Right, move |_, window, cx| {
                            if end_right_drag(cx) {
                                run(&ClickEvent::default(), window, cx)
                            }
                        })
                        .into_any_element()
                } else {
                    base.text_color(p.fg_muted).into_any_element()
                }
            }
            Row::Sub { label, rows: inner } => {
                let group = SharedString::from(format!("{prefix}-sub-{n}"));
                let path = format!("{level}{prefix}-sub-{n}/");
                let open = opened.starts_with(&path) || keys.is_some_and(|k| k.inside(root, pos, n));
                let lit = marked == Some(n) && steered;
                let mut deeper = pos.to_vec();
                deeper.push(n);
                div()
                    .id(group.clone())
                    .on_hover(over(path.clone()))
                    .on_mouse_up(MouseButton::Left, {
                        let path = path.clone();
                        move |_, window, cx| {
                            cx.set_global(Hold);
                            cx.set_global(OpenSub(path.clone()));
                            window.refresh();
                        }
                    })
                    .debug_selector({
                        let key = group.to_string();
                        move || key
                    })
                    .relative()
                    .h(px(28.))
                    .px(px(8.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .rounded(metrics::control_radius())
                    .when(open || lit, |d| d.bg(p.hover))
                    .hover(|d| d.bg(p.hover))
                    .child(div().flex_1().child(crate::locale::text(label)))
                    .child(icons_chevron(cx))
                    .when(open, |d| {
                        d.child(
                            div().absolute().left_full().top(px(-4.)).child(
                                deferred(
                                    anchored().snap_to_window_with_margin(px(8.)).child(
                                        frame(
                                            rows(root, &format!("{prefix}-{n}"), &path, &deeper, inner, pick, cx),
                                            cx,
                                        )
                                        .on_mouse_up(
                                            MouseButton::Right,
                                            |_, _, cx| {
                                                end_right_drag(cx);
                                            },
                                        ),
                                    ),
                                )
                                .with_priority(3),
                            ),
                        )
                    })
                    .into_any_element()
            }
        })
        .collect()
}

fn icons_chevron(cx: &App) -> impl IntoElement {
    div().text_color(theme::palette(cx).fg_muted).child("\u{203A}")
}

pub fn frame(children: Vec<AnyElement>, cx: &App) -> Div {
    let p = theme::palette(cx);
    div()
        .min_w(px(200.))
        .occlude()
        .flex()
        .flex_col()
        .p(px(4.))
        .rounded(metrics::POPUP_RADIUS)
        .border_1()
        .border_color(p.border_popup)
        .bg(p.popup)
        .shadow(theme::popup_shadow(theme::is_dark(cx)))
        .text_color(p.fg)
        .text_size(metrics::fs_ui())
        .children(children)
}

/// The menu at `at` (window coordinates); `pick(id)` makes the click handler of an item, `close` runs on a click outside.
/// While it is shown it answers the keyboard (see [`step`]) before anything else sees a key, so typed text does not reach
/// the editor behind it.
pub fn menu(
    prefix: &str,
    at: Point<Pixels>,
    list: &[Row],
    pick: impl Fn(usize) -> Pick,
    close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    // A submenu hangs outside the bounds of the menu. Closing on the press would take its item away before the click,
    // so the left button closes on release, in the same event that runs the item.
    let close = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
        release(cx);
        close(window, cx)
    });
    let mut ids = Vec::new();
    collect(list, &mut ids);
    let picks: std::rc::Rc<Vec<(usize, Pick)>> = std::rc::Rc::new(ids.into_iter().map(|id| (id, pick(id))).collect());
    let pick = |id| -> Pick {
        let run = pick(id);
        Box::new(move |event, window, cx| {
            release(cx);
            run(event, window, cx)
        })
    };
    let (on_press, on_drop) = (close.clone(), close.clone());
    let (root, rows_now, key_close) = (prefix.to_owned(), list.to_vec(), close.clone());
    let first_lit = list.iter().position(|r| matches!(r, Row::Item { active: true, .. }));
    let scroll = SCROLLS.with(|s| s.borrow_mut().entry(prefix.to_owned()).or_default().clone());
    let opening = scroll.clone();
    let body = frame(rows(prefix, prefix, "", &[], list, &pick, cx), cx)
        .id(SharedString::from(format!("{prefix}-scroll")))
        .track_scroll(&scroll)
        .when(list.iter().filter(|r| !matches!(r, Row::Sep)).count() > LONG_MENU, |d| {
            d.max_h(px(LONG_MENU as f32 * 28. + 8.)).overflow_y_scroll()
        })
        .on_mouse_down_out(move |event, window, cx| {
            if event.button != MouseButton::Left {
                on_press(window, cx)
            }
        })
        .on_mouse_up(MouseButton::Right, |_, _, cx| {
            end_right_drag(cx);
        })
        .on_mouse_up_out(MouseButton::Right, move |_, window, cx| {
            // A submenu lies outside these bounds: its own handlers, which run after this one, end the drag.
            let close = on_drop.clone();
            window.defer(cx, move |window, cx| {
                if end_right_drag(cx) {
                    close(window, cx)
                }
            })
        })
        .on_mouse_up_out(MouseButton::Left, move |_, window, cx| {
            // A click on a submenu row keeps the menu: its own handler, which runs after this one, says so.
            let close = close.clone();
            window.defer(cx, move |window, cx| {
                if cx.has_global::<Hold>() {
                    cx.remove_global::<Hold>();
                } else {
                    close(window, cx)
                }
            })
        })
        .child(
            canvas(
                |_, _, _| (),
                move |_, _, window, cx| {
                    window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                        if phase != DispatchPhase::Capture {
                        } else if event.pressed_button != Some(MouseButton::Right) {
                            end_right_drag(cx);
                        } else if (event.position - at).magnitude() > RIGHT_DRAG.into() {
                            cx.set_global(RightDrag);
                        }
                    });
                    let name = root.clone();
                    let away = key_close.clone();
                    let guard =
                        window.use_keyed_state(SharedString::from(format!("{root}-keys")), cx, move |window, cx| {
                            if let Some(row) = first_lit {
                                opening.scroll_to_item(row);
                                window.defer(cx, |window, _| window.refresh());
                            }
                            let leave = away.clone();
                            cx.observe_window_activation(window, move |_, window, cx| {
                                if !window.is_window_active() {
                                    leave(window, cx);
                                }
                            })
                            .detach();
                            let gone = name.clone();
                            cx.on_release(move |_: &mut Guard, cx| {
                                SCROLLS.with(|s| s.borrow_mut().remove(&gone));
                                if cx
                                    .try_global::<Keys>()
                                    .and_then(|k| k.active.as_ref())
                                    .is_some_and(|a| a.root == name)
                                {
                                    release(cx);
                                }
                            })
                            .detach();
                            Guard
                        });
                    let _ = guard;
                    let active = Active {
                        window: window.window_handle(),
                        root: root.clone(),
                        rows: rows_now.clone(),
                        picks: picks.clone(),
                        close: key_close.clone(),
                    };
                    listen(active, cx);
                },
            )
            .absolute()
            .size_0(),
        );
    deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(body)).with_priority(2)
}

struct Guard;

/// A menu with more rows than this scrolls, as the web's does, and the row the keyboard reaches is kept in view.
const LONG_MENU: usize = 16;

thread_local! {
    static SCROLLS: std::cell::RefCell<std::collections::HashMap<String, ScrollHandle>> = Default::default();
}

struct Hold;

impl Global for Hold {}

fn collect(list: &[Row], ids: &mut Vec<usize>) {
    for row in list {
        match row {
            Row::Item { id, enabled: true, .. } => ids.push(*id),
            Row::Sub { rows, .. } => collect(rows, ids),
            _ => {}
        }
    }
}

/// Called while the menu paints: remembers the menu for the keyboard and installs the one key interceptor of the app.
fn listen(active: Active, cx: &mut App) {
    if !cx.has_global::<Keys>() {
        cx.set_global(Keys::default());
    }
    let first = cx.global::<Keys>().watch.is_none();
    cx.global_mut::<Keys>().active = Some(active);
    if first {
        let watch = cx.intercept_keystrokes(on_key);
        cx.global_mut::<Keys>().watch = Some(watch);
    }
}

fn on_key(event: &KeystrokeEvent, window: &mut Window, cx: &mut App) {
    let Some(keys) = cx.try_global::<Keys>() else { return };
    let Some(active) = keys.active.as_ref() else { return };
    if active.window != window.window_handle() {
        return;
    }
    let key = &event.keystroke;
    if key.modifiers.platform || key.modifiers.control || key.modifiers.alt {
        // The web's menu holds the focus: shortcuts of the app still run (the menu closes), edits of the text do not.
        let close = active.close.clone();
        if matches!(key.key.as_str(), "x" | "v" | "z" | "y" | "backspace" | "delete") {
            cx.stop_propagation();
        }
        return close(window, cx);
    }
    let typed = key.key_char.as_deref().or(Some(key.key.as_str())).filter(|c| c.chars().count() == 1);
    let mut trail = if keys.root == active.root { keys.trail.clone() } else { Vec::new() };
    if trail.is_empty() {
        let lit = active.rows.iter().position(|r| matches!(r, Row::Item { active: true, .. }));
        trail.extend(lit);
    }
    let (root, rows, picks, close) =
        (active.root.clone(), active.rows.clone(), active.picks.clone(), active.close.clone());
    cx.stop_propagation();
    let Some(next) = step(&rows, &mut trail, &key.key, typed) else { return };
    match next {
        Move::Close => return close(window, cx),
        Move::Run(id) => {
            if let Some((_, run)) = picks.iter().find(|(i, _)| *i == id) {
                run(&ClickEvent::default(), window, cx);
            }
            return;
        }
        Move::Stay => {}
    }
    let mut level = String::new();
    let mut sub = root.clone();
    for &n in &trail[..trail.len().saturating_sub(1)] {
        level = format!("{level}{sub}-sub-{n}/");
        sub = format!("{sub}-{n}");
    }
    cx.set_global(OpenSub(level));
    if let ([row], Some(handle)) = (&trail[..], SCROLLS.with(|s| s.borrow().get(&root).cloned())) {
        handle.scroll_to_item(*row);
    }
    let keys = cx.global_mut::<Keys>();
    keys.root = root;
    keys.trail = trail;
    window.refresh();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn a_data_row_named_like_a_catalog_key_keeps_its_name_in_russian() {
        crate::locale::set("ru");
        let rows = [Row::item(1, "Update"), Row::data(2, "Update"), Row::data(3, "Delete")];
        let shown: Vec<_> = rows.iter().map(|r| label(r).to_string()).collect();
        let mut trail = Vec::new();
        let by_letter = step(&rows, &mut trail, "", Some("u"));
        crate::locale::set("en");
        assert_eq!(shown, ["Обновить", "Update", "Delete"]);
        assert!(matches!(by_letter, Some(Move::Stay)) && trail == [1]);
    }
}
