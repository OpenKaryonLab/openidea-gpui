//! What the shown task changed, in the session itself: a strip above the composer that lists its files with Review,
//! Rollback All and Accept All (`SessionComposer.tsx`), and the summary under each message of what its turn changed.

use super::changes::rollback_paths;
use super::{AgentPanel, busy, icon_button};
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use crate::{icons, locale};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentChange, AgentChangesView, AgentEntry, AgentTurnSummary, Isolation};
use ide_host::ops;
use std::collections::BTreeSet;

/// Tallest the strip's file list is before it scrolls.
const LIST_HEIGHT: f32 = 140.;

/// `3 files changed`.
pub fn files_changed(count: usize) -> String {
    match count {
        1 => locale::text("1 file changed").to_string(),
        n => locale::message("{count} files changed", "count", &n.to_string()),
    }
}

fn counts(added: u32, removed: u32, cx: &App) -> Div {
    let p = theme::palette(cx);
    div()
        .flex_none()
        .flex()
        .flex_row()
        .gap_1()
        .child(div().text_color(p.vcs_added).child(format!("+{added}")))
        .child(div().text_color(p.vcs_deleted).child(format!("\u{2212}{removed}")))
}

impl AgentPanel {
    /// Reads again what the shown task changed. A failure leaves the strip as it is: the Changes view says why.
    pub fn load_strip(&mut self, cx: &mut Context<Self>) {
        self.strip_asked += 1;
        let asked = self.strip_asked;
        let Some(task) = self.selected.clone() else {
            self.strip.clear();
            return;
        };
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_changes(&host, &w, task, Some(AgentChangesView::SinceStart)).await
        });
        cx.spawn(async move |this, cx| {
            let Ok(files) = call.await else { return };
            this.update(cx, |this, cx| {
                if this.strip_asked == asked {
                    this.strip = files;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The files the strip lists, by relative path.
    fn strip_paths(&self) -> Vec<String> {
        rollback_paths(&self.strip, &BTreeSet::new())
    }

    /// Asks, then copies every file a worktree task changed into the project's checkout.
    fn accept_strip(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone().filter(|_| !self.strip.is_empty()) else { return };
        let paths = self.strip_paths();
        let panel = cx.entity();
        let body = match paths.len() {
            1 => locale::text("Copy the changes to 1 file into the project's checkout, uncommitted?").to_string(),
            n => locale::message(
                "Copy the changes to {count} files into the project's checkout, uncommitted?",
                "count",
                &n.to_string(),
            ),
        };
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| this.accept_files(task, paths, cx))
        };
        let prompt = Prompt {
            title: "Accept into Project".into(),
            body,
            input: None,
            choices: vec![Choice::new("Accept", run).primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn strip_row(&self, index: usize, file: &AgentChange, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let (path, menu) = (file.path.0.clone(), file.path.0.clone());
        let selector = format!("agent-strip-file-{index}");
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .child(icons::icon(icons::file_icon_name(&name), px(14.), cx))
            .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(file.rel_path.clone()))
            .child(counts(file.added, file.removed, cx))
            .tooltip(theme::tooltip(locale::text("Open Diff").to_string()))
            .on_click(cx.listener({
                let file = file.clone();
                move |this, _, _, cx| this.open_file_diff(&file, AgentChangesView::SinceStart, cx)
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_file_menu(menu.clone(), e.position, cx)
                }),
            )
            .into_any_element()
    }

    /// The strip above the composer; nothing while the task changed no file or its Changes view is open.
    pub(super) fn changes_strip(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let task = self.selected.as_deref().and_then(|id| self.task(id))?;
        if self.strip.is_empty() || self.changes.is_some() {
            return None;
        }
        let p = *theme::palette(cx);
        let open = self.strip_open;
        let (added, removed) = self.strip.iter().fold((0, 0), |(a, r), c| (a + c.added, r + c.removed));
        let worktree = task.isolation == Isolation::Worktree;
        let rows: Vec<AnyElement> = if open {
            self.strip.iter().enumerate().map(|(i, f)| self.strip_row(i, f, cx)).collect()
        } else {
            Vec::new()
        };
        Some(
            div()
                .debug_selector(|| "agent-strip".into())
                .flex()
                .flex_col()
                .gap_0p5()
                .text_size(metrics::fs_small())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .id("agent-strip-toggle")
                                .debug_selector(|| "agent-strip-toggle".into())
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .rounded(metrics::control_radius())
                                .cursor_pointer()
                                .hover(|d| d.bg(p.hover))
                                .child(icons::icon(if open { "chevron-down" } else { "chevron-right" }, px(12.), cx))
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(p.fg_secondary)
                                        .child(files_changed(self.strip.len())),
                                )
                                .child(counts(added, removed, cx))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.strip_open = !this.strip_open;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("agent-strip-review")
                                .debug_selector(|| "agent-strip-review".into())
                                .small()
                                .ghost()
                                .label(locale::text("Review"))
                                .tooltip(locale::text("Show the files the task changed"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.review_changes(AgentChangesView::SinceStart, window, cx)
                                })),
                        )
                        .when(worktree, |d| {
                            d.child(
                                icon_button("agent-strip-accept", "check", "Accept All Changes\u{2026}", cx)
                                    .on_click(cx.listener(|this, _, window, cx| this.accept_strip(window, cx))),
                            )
                        })
                        .when(!busy(task), |d| {
                            d.child(
                                icon_button("agent-strip-rollback", "revert", "Rollback All Changes\u{2026}", cx)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let Some(task) = this.selected.clone() else { return };
                                        let paths = this.strip_paths();
                                        this.ask_roll_back(task, AgentChangesView::SinceStart, paths, window, cx)
                                    })),
                            )
                        }),
                )
                .when(open, |d| {
                    d.child(
                        div()
                            .id("agent-strip-files")
                            .max_h(px(LIST_HEIGHT))
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .children(rows),
                    )
                })
                .into_any_element(),
        )
    }

    /// What the turn of the message at `index` changed. The last turn's opens in the Changes view; an earlier one's
    /// files are no longer known apart, so its counts only stay to be read.
    pub(super) fn turn_summary(&self, index: usize, summary: AgentTurnSummary, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let entries = self.selected.as_ref().and_then(|id| self.entries.get(id));
        let last = entries
            .and_then(|e| e.iter().rposition(|e| matches!(e, AgentEntry::User { steered: false, .. })))
            .is_some_and(|i| i == index);
        let selector = format!("agent-turn-summary-{index}");
        div()
            .flex()
            .flex_row()
            .child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_1()
                    .rounded(metrics::control_radius())
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(files_changed(summary.files as usize))
                    .child(counts(summary.added, summary.removed, cx))
                    .when(last, |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(p.hover))
                            .tooltip(theme::tooltip(locale::text("Open the changes of the last turn").to_string()))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.review_changes(AgentChangesView::LastTurn, window, cx)
                            }))
                    }),
            )
            .into_any_element()
    }
}
