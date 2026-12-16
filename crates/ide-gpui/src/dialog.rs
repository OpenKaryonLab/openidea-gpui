//! The frame of a modal dialog with content of its own (Trusted Locations, Data Source, Connect over SSH):
//! the scrim, the card, the title and the button row, drawn the way the questions of [`crate::prompt`] are.

use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// Lays `body` and `buttons` out as a dialog of `width` on a scrim. Escape and a click on the scrim call `close`.
#[allow(clippy::too_many_arguments)]
pub fn modal(
    id: &'static str,
    title: impl Into<SharedString>,
    width: Pixels,
    focus: &FocusHandle,
    body: impl IntoElement,
    buttons: Vec<AnyElement>,
    close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> Stateful<Div> {
    let p = *theme::palette(cx);
    let close = std::rc::Rc::new(close);
    let on_key = close.clone();
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(p.scrim)
        .occlude()
        .track_focus(focus)
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                on_key(window, cx);
            }
        })
        .child(
            div()
                .id(SharedString::from(format!("{id}-card")))
                .debug_selector(move || format!("{id}-card"))
                .w(width)
                .max_w(relative(0.9))
                .max_h(relative(0.9))
                .p_4()
                .gap_3()
                .flex()
                .flex_col()
                .rounded(metrics::DIALOG_RADIUS)
                .border_1()
                .border_color(p.border_popup)
                .bg(p.dialog)
                .text_color(p.fg)
                .shadow_lg()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg_strong)
                        .child(crate::locale::text(&title.into())),
                )
                .child(div().flex_1().min_h_0().flex().flex_col().child(body))
                .when(!buttons.is_empty(), |d| {
                    d.child(div().flex().flex_row().justify_end().gap_2().children(buttons))
                }),
        )
}

/// A row of a list inside a dialog: the text, shortened in the middle when long, and its buttons at the right.
pub fn list_row(
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    end: Vec<AnyElement>,
    cx: &App,
) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(id)
        .min_h(px(28.))
        .px_2()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded(metrics::control_radius())
        .hover(|d| d.bg(p.hover))
        .child(div().flex_1().min_w_0().overflow_hidden().text_ellipsis().whitespace_nowrap().child(text.into()))
        .children(end)
}

/// A muted line of text under a heading of a dialog.
pub fn hint(text: impl Into<SharedString>, cx: &App) -> Div {
    let p = *theme::palette(cx);
    div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(crate::locale::text(&text.into()))
}

pub fn heading(text: impl Into<SharedString>, cx: &App) -> Div {
    let p = *theme::palette(cx);
    div().pt_2().font_weight(FontWeight::MEDIUM).text_color(p.fg_strong).child(crate::locale::text(&text.into()))
}
