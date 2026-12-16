//! Show Publish Order: the local crates that precede a Cargo workspace member when it is published, with what blocks
//! each step, from the manifests alone. A read-only preview: nothing is published and no registry is asked.

use crate::dialog;
use crate::icons;
use crate::locale::{message, text};
use crate::theme::{self, metrics};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_sdk::cargo::{FindingLevel, PublishPlan};
use std::path::PathBuf;

pub enum PublishEvent {
    Close,
    /// A step's `Cargo.toml` to open in the editor.
    Open(PathBuf),
}

impl EventEmitter<PublishEvent> for PublishOrder {}

pub struct PublishOrder {
    package: String,
    plan: PublishPlan,
    selected: usize,
    focus: FocusHandle,
    /// The list of steps: Up, Down and Enter act while it has the focus.
    list_focus: FocusHandle,
    scroll: ScrollHandle,
}

impl PublishOrder {
    pub fn new(package: String, plan: PublishPlan, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (focus, list_focus) = (cx.focus_handle(), cx.focus_handle().tab_stop(true));
        window.focus(&list_focus, cx);
        Self { package, plan, selected: 0, focus, list_focus, scroll: ScrollHandle::new() }
    }

    fn open(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(step) = self.plan.steps.get(at) {
            cx.emit(PublishEvent::Open(step.manifest.clone()));
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let by: isize = match event.keystroke.key.as_str() {
            "down" => 1,
            "up" => -1,
            "enter" => {
                cx.stop_propagation();
                return self.open(self.selected, cx);
            }
            _ => return,
        };
        cx.stop_propagation();
        let count = self.plan.steps.len() as isize;
        if count > 0 {
            self.selected = (self.selected as isize + by).rem_euclid(count) as usize;
            self.scroll.scroll_to_item(self.selected);
            cx.notify();
        }
    }
}

impl Focusable for PublishOrder {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PublishOrder {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let small = metrics::fs_small();
        let line = |level: FindingLevel, content: String, cx: &App| {
            let (icon, label, color) = match level {
                FindingLevel::Blocker => ("error", Some("Blocker"), p.danger),
                FindingLevel::Unknown => ("warning", Some("Unknown"), p.warning),
                FindingLevel::Info => ("info", None, p.fg_muted),
            };
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap_1()
                .child(div().flex_none().mt(px(2.)).child(icons::icon_tinted(icon, px(14.), Some(color), cx)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(small)
                        .text_color(if level == FindingLevel::Info { p.fg_secondary } else { p.fg_strong })
                        .child(match label {
                            Some(l) => format!("{}: {content}", text(l)),
                            None => content,
                        }),
                )
        };
        let steps: Vec<AnyElement> = self
            .plan
            .steps
            .iter()
            .enumerate()
            .map(|(i, step)| {
                let reason = if i + 1 == self.plan.steps.len() {
                    text("Selected crate").to_string()
                } else {
                    format!("{} {}", text("Needed by"), step.needed_by.join(", "))
                };
                let manifest = step.manifest.clone();
                div()
                    .id(("publish-step", i))
                    .debug_selector(move || format!("publish-step-{i}"))
                    .p_2()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_none()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .when(self.selected == i, |d| d.bg(p.selected))
                    .when(self.selected != i, |d| d.hover(|d| d.bg(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected = i;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(div().flex_none().text_color(p.fg_muted).child(format!("{}.", i + 1)))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.fg_strong)
                                    .child(step.name.clone()),
                            )
                            .child(div().flex_none().text_color(p.fg_muted).child(step.version.clone()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(small)
                                    .text_color(p.fg_secondary)
                                    .child(reason),
                            ),
                    )
                    .children(step.findings.iter().map(|f| line(f.level, f.text.clone(), cx)))
                    .child(
                        div()
                            .id(("publish-manifest", i))
                            .debug_selector(move || format!("publish-manifest-{i}"))
                            .pl(px(20.))
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(small)
                            .text_color(p.link)
                            .cursor_pointer()
                            .child(manifest.display().to_string())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open(i, cx);
                                cx.stop_propagation();
                            })),
                    )
                    .into_any_element()
            })
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .min_h_0()
            .children(self.plan.notes.iter().map(|n| line(n.level, text(&n.text).to_string(), cx)))
            .child(
                div()
                    .id("publish-list")
                    .track_focus(&self.list_focus)
                    .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| this.on_key(e, cx)))
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .max_h(px(420.))
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(steps),
            )
            .child(
                div()
                    .text_size(small)
                    .text_color(p.fg_muted)
                    .child(text("Preview only: nothing is published and the registry was not contacted.")),
            );
        let close = cx.entity().downgrade();
        dialog::modal(
            "publish-order",
            message("Publish Order for '{package}'", "package", &self.package),
            px(640.),
            &self.focus,
            body,
            vec![
                Button::new("publish-close")
                    .debug_selector(|| "publish-close".into())
                    .small()
                    .primary()
                    .label(text("Close"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PublishEvent::Close)))
                    .into_any_element(),
            ],
            move |_, cx| {
                close.update(cx, |_, cx| cx.emit(PublishEvent::Close)).ok();
            },
            cx,
        )
    }
}
