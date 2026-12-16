//! A preview of changes that are about to be made, with a checkbox per change: the rows, the selected row's
//! Before and After text and its destination, Cancel and a confirming button. It knows nothing of what the rows
//! stand for; the caller gets the indexes of the checked ones and may adjust the rows after a toggle.

use crate::dialog;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// One change the preview lists.
#[derive(Clone, Debug, Default)]
pub struct Row {
    /// "src/App.kt:12  old(1)"
    pub label: String,
    /// The destination path or other secondary text, may be empty.
    pub detail: String,
    /// Empty: only the After pane is shown.
    pub before: String,
    pub after: String,
    pub checked: bool,
    /// Why it cannot be applied: the checkbox is disabled and the reason is shown.
    pub blocked: Option<String>,
    /// An informational row: no checkbox.
    pub fixed: bool,
}

pub struct Spec {
    pub title: String,
    pub note: Option<String>,
    /// The label of the confirming button.
    pub action: String,
    /// The label of a second button, e.g. "Copy"; it runs `Handlers::extra` and leaves the dialog open.
    pub extra: Option<String>,
    pub rows: Vec<Row>,
}

pub type Toggled = Box<dyn Fn(&mut Vec<Row>, usize)>;
pub type Apply = Box<dyn Fn(Vec<usize>, &mut Window, &mut App) -> Task<Result<(), String>>>;
pub type Extra = Box<dyn Fn(&mut Window, &mut App)>;

pub struct Handlers {
    /// After a checkbox changed: the caller may adjust the rows (conflicts).
    pub toggled: Option<Toggled>,
    /// The confirming button, with the indexes of the checked rows. Ok closes the dialog, Err shows the message in it.
    pub apply: Apply,
    pub extra: Option<Extra>,
}

/// Opens the modal over the workspace window; Esc or Cancel closes it and gives focus back to what had it.
pub fn open(spec: Spec, handlers: Handlers, window: &mut Window, cx: &mut App) {
    let Some(ws) = Workspace::of_window(window, cx) else { return };
    let view = cx.new(|cx| EditPreview::new(spec, handlers, cx));
    // The caller may be inside an update of the workspace.
    window.defer(cx, move |window, cx| {
        let focus = view.read(cx).focus.clone();
        ws.update(cx, |ws, cx| ws.show_dialog(view.into(), Some(focus), window, cx));
    });
}

struct EditPreview {
    spec: Spec,
    handlers: Handlers,
    selected: usize,
    busy: bool,
    error: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl EditPreview {
    fn new(spec: Spec, handlers: Handlers, cx: &mut Context<Self>) -> Self {
        Self {
            spec,
            handlers,
            selected: 0,
            busy: false,
            error: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        }
    }

    fn select(&mut self, i: usize, cx: &mut Context<Self>) {
        self.selected = i;
        self.scroll.scroll_to_item(i);
        cx.notify();
    }

    fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.selected = i;
        self.scroll.scroll_to_item(i);
        if let Some(row) = self.spec.rows.get_mut(i).filter(|r| !r.fixed && r.blocked.is_none()) {
            row.checked = !row.checked;
            if let Some(toggled) = &self.handlers.toggled {
                toggled(&mut self.spec.rows, i);
            }
        }
        cx.notify();
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        if let Some(ws) = Workspace::of_window(window, cx) {
            ws.update(cx, |ws, cx| ws.close_dialog(window, cx));
        }
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let checked: Vec<usize> = (0..self.spec.rows.len())
            .filter(|&i| {
                let r = &self.spec.rows[i];
                r.checked && !r.fixed && r.blocked.is_none()
            })
            .collect();
        if checked.is_empty() {
            return;
        }
        let task = (self.handlers.apply)(checked, window, cx);
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(()) => this.close(window, cx),
                    Err(message) => this.error = Some(message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let n = self.spec.rows.len();
        // Enter and Space belong to a focused button or checkbox.
        let own = self.focus.is_focused(window);
        match e.keystroke.key.as_str() {
            "down" if n > 0 => self.select((self.selected + 1).min(n - 1), cx),
            "up" => self.select(self.selected.saturating_sub(1), cx),
            "space" if own => self.toggle(self.selected, cx),
            "enter" if own => self.apply(window, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

fn pane(id: &'static str, title: &'static str, text: &str, cx: &App) -> Div {
    let p = *theme::palette(cx);
    div().flex_1().min_w_0().flex().flex_col().gap_1().child(dialog::hint(title, cx)).child(
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .max_h(px(220.))
            .overflow_scroll()
            .p_2()
            .border_1()
            .border_color(p.border)
            .rounded(metrics::control_radius())
            .bg(p.island)
            .font_family(theme::code_font().0)
            .text_size(metrics::fs_small())
            .text_color(p.editor_fg)
            .whitespace_nowrap()
            .child(text.to_owned()),
    )
}

impl Render for EditPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let rows: Vec<AnyElement> = self
            .spec
            .rows
            .iter()
            .enumerate()
            .map(|(i, row)| {
                let off = row.blocked.is_some();
                div()
                    .id(("edit-preview-row", i))
                    .debug_selector(move || format!("edit-preview-row-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(metrics::control_radius())
                    .when(i == self.selected, |r| r.bg(p.selected))
                    .cursor_pointer()
                    .when(!row.fixed, |r| {
                        r.child(
                            div().debug_selector(move || format!("edit-preview-check-{i}")).child(
                                Checkbox::new(("edit-preview-box", i))
                                    .checked(row.checked)
                                    .disabled(off)
                                    .tab_stop(false)
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(i, cx))),
                            ),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().when(off, |d| d.text_color(p.fg_muted)).child(row.label.clone()))
                            .when(!row.detail.is_empty(), |d| {
                                let detail = row.detail.clone();
                                d.child(
                                    dialog::hint(detail.clone(), cx)
                                        .id(("edit-preview-detail", i))
                                        .truncate()
                                        .tooltip(theme::tooltip(detail)),
                                )
                            })
                            .when_some(row.blocked.clone(), |d, why| {
                                d.child(
                                    dialog::hint(why.clone(), cx)
                                        .id(("edit-preview-why", i))
                                        .truncate()
                                        .tooltip(theme::tooltip(why)),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.select(i, cx)))
                    .into_any_element()
            })
            .collect();
        let shown = self.spec.rows.get(self.selected);
        let body = div()
            .id("edit-preview-body")
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_2()
            .when_some(self.spec.note.clone(), |d, note| d.child(dialog::hint(note, cx)))
            .child(
                div()
                    .id("edit-preview-rows")
                    .flex_none()
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .border_1()
                    .border_color(p.border)
                    .rounded(metrics::control_radius())
                    .p_1()
                    .children(rows),
            )
            .when_some(shown, |d, row| {
                d.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .when(!row.before.is_empty(), |d| {
                            d.child(pane("edit-preview-before", "Before", &row.before, cx))
                        })
                        .child(pane("edit-preview-after", "After", &row.after, cx)),
                )
            })
            .when_some(self.error.clone(), |d, message| {
                d.child(
                    div()
                        .id("edit-preview-error")
                        .debug_selector(|| "edit-preview-error".to_string())
                        .text_color(p.danger)
                        .child(message),
                )
            });
        let ready = !self.busy && self.spec.rows.iter().any(|r| r.checked && !r.fixed && r.blocked.is_none());
        let mut buttons = vec![
            Button::new("edit-preview-cancel")
                .debug_selector(|| "edit-preview-cancel".to_owned())
                .small()
                .label("Cancel")
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, window, cx| this.close(window, cx)))
                .into_any_element(),
        ];
        if let Some(extra) = self.spec.extra.clone() {
            buttons.insert(
                0,
                Button::new("edit-preview-extra")
                    .debug_selector(|| "edit-preview-extra".to_owned())
                    .small()
                    .label(extra)
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(run) = &this.handlers.extra {
                            run(window, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        buttons.push(
            Button::new("edit-preview-apply")
                .debug_selector(|| "edit-preview-apply".to_owned())
                .small()
                .primary()
                .label(if self.busy { "Working\u{2026}".to_owned() } else { self.spec.action.clone() })
                .disabled(!ready)
                .on_click(cx.listener(|this, _, window, cx| this.apply(window, cx)))
                .into_any_element(),
        );
        let weak = cx.entity().downgrade();
        dialog::modal(
            "edit-preview",
            self.spec.title.clone(),
            px(720.),
            &self.focus,
            body,
            buttons,
            move |window, cx| {
                weak.update(cx, |this, cx| this.close(window, cx)).ok();
            },
            cx,
        )
        .on_key_down(cx.listener(Self::on_key))
    }
}
