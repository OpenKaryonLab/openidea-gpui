//! The list Generate opens over the editor to choose fields, properties or methods from: the C / C++ and PHP generators.

use crate::editor::DocView;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

type Done = Box<dyn FnOnce(&mut DocView, Vec<usize>, &mut Window, &mut Context<DocView>)>;

pub struct FieldChooser {
    title: SharedString,
    /// Name and detail of each row.
    rows: Vec<(String, String)>,
    checked: Vec<bool>,
    row: usize,
    /// Whether OK needs a checked row.
    needs_one: bool,
    focus: FocusHandle,
    done: Done,
}

impl FieldChooser {
    fn ready(&self) -> bool {
        !self.needs_one || self.checked.iter().any(|c| *c)
    }
}

/// Opens the chooser; `done` gets the indices of the checked rows.
pub fn open(
    view: &mut DocView,
    title: SharedString,
    rows: Vec<(String, String)>,
    (checked, needs_one): (bool, bool),
    done: impl FnOnce(&mut DocView, Vec<usize>, &mut Window, &mut Context<DocView>) + 'static,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    let focus = cx.focus_handle();
    window.focus(&focus, cx);
    let checked = vec![checked; rows.len()];
    view.fields = Some(FieldChooser { title, rows, checked, row: 0, needs_one, focus, done: Box::new(done) });
    cx.notify();
}

fn close(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    view.fields = None;
    view.state.update(cx, |s, cx| s.focus(window, cx));
    cx.notify();
}

fn accept(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let Some(c) = view.fields.take_if(|c| c.ready()) else { return };
    let chosen = c.checked.iter().enumerate().filter(|(_, on)| **on).map(|(i, _)| i).collect();
    view.state.update(cx, |s, cx| s.focus(window, cx));
    (c.done)(view, chosen, window, cx);
    cx.notify();
}

fn key(view: &mut DocView, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<DocView>) {
    let Some(c) = view.fields.as_mut() else { return };
    let n = c.rows.len();
    match event.keystroke.key.as_str() {
        "escape" => close(view, window, cx),
        "enter" => accept(view, window, cx),
        "up" => c.row = c.row.checked_sub(1).unwrap_or(n - 1),
        "down" => c.row = (c.row + 1) % n,
        "space" => c.checked[c.row] = !c.checked[c.row],
        "a" if event.keystroke.modifiers.secondary(cx) => {
            let all = c.checked.iter().all(|on| *on);
            c.checked.iter_mut().for_each(|on| *on = !all);
        }
        _ => return,
    }
    cx.stop_propagation();
    cx.notify();
}

pub fn render(view: &DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let c = view.fields.as_ref()?;
    let p = *theme::palette(cx);
    let rows = c.rows.iter().enumerate().map(|(i, (name, detail))| {
        div()
            .id(("field-chooser-row", i))
            .debug_selector(move || format!("field-chooser-row-{i}"))
            .h(metrics::row())
            .flex_none()
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .rounded(metrics::control_radius())
            .when(i == c.row, |r| r.bg(p.selected))
            .child(Checkbox::new(("field-chooser-box", i)).checked(c.checked[i]))
            .child(div().child(name.clone()))
            .child(div().min_w_0().truncate().text_color(p.fg_secondary).child(detail.clone()))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    if let Some(c) = this.fields.as_mut() {
                        c.row = i;
                        c.checked[i] = !c.checked[i];
                    }
                    cx.notify();
                }),
            )
    });
    let ready = c.ready();
    Some(
        div()
            .id("field-chooser")
            .debug_selector(|| "field-chooser".to_owned())
            .key_context("FieldChooser")
            .track_focus(&c.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| key(this, e, window, cx)))
            .occlude()
            .absolute()
            .top(metrics::titlebar())
            .left_0()
            .right_0()
            .mx_auto()
            .w(px(480.))
            .max_w(relative(0.9))
            .max_h(px(420.))
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .shadow_md()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(c.title.clone()))
            .child(div().id("field-chooser-rows").flex().flex_col().overflow_y_scroll().children(rows))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(
                        div().debug_selector(|| "field-chooser-ok".to_owned()).child(
                            Button::new("field-chooser-ok")
                                .small()
                                .primary()
                                .label("OK")
                                .disabled(!ready)
                                .on_click(cx.listener(|this, _, window, cx| accept(this, window, cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "field-chooser-cancel".to_owned()).child(
                            Button::new("field-chooser-cancel")
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| close(this, window, cx))),
                        ),
                    ),
            )
            .into_any_element(),
    )
}

impl DocView {
    /// The rows the chooser offers and whether each is checked; `None` when it is closed.
    pub fn offered_fields(&self) -> Option<Vec<(String, bool)>> {
        let c = self.fields.as_ref()?;
        Some(c.rows.iter().zip(&c.checked).map(|((name, _), on)| (name.clone(), *on)).collect())
    }
}
