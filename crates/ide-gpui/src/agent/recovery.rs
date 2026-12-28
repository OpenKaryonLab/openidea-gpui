//! Interrupted tasks (`SessionComposer.tsx` InterruptedBanner, `store.ts` reconcileInterruptedOnConnect): the banner of
//! a task whose turn was cut off, with Resume, Dismiss and its recovery window; Resume All; and the reconciliation that
//! runs when the panel attaches to a project, whose outcome the workspace reports in a balloon.

use super::{AgentPanel, AgentPanelEvent, icon_button, now_ms};
use crate::ctxpop;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentStatus, AgentTask, InterruptionReason};
use ide_host::ops;

/// The recovery windows a task can pick (`None` = the global default, `Some(0)` = Off).
pub const WINDOWS: &[(Option<u32>, &str)] = &[
    (None, "Default window"),
    (Some(0), "Off (ask)"),
    (Some(15), "15m window"),
    (Some(60), "1h window"),
    (Some(240), "4h window"),
    (Some(1440), "24h window"),
];

/// What the banner says about why the turn stopped.
pub fn banner_text(reason: InterruptionReason, waiting_for_input: bool) -> &'static str {
    if waiting_for_input {
        return "Interrupted while waiting for your approval.";
    }
    match reason {
        InterruptionReason::WindowClose => "Interrupted when the project window closed.",
        InterruptionReason::Quit => "Interrupted when KaryoForge quit.",
        InterruptionReason::Restart => "Interrupted when KaryoForge restarted.",
        InterruptionReason::BackendUpgrade => "Interrupted when the KaryoForge backend upgraded.",
        InterruptionReason::BackendStop => "Interrupted when the KaryoForge backend stopped.",
        InterruptionReason::UnexpectedExit => "Interrupted when KaryoForge exited unexpectedly.",
        InterruptionReason::CursorCapacity => "Cursor is still at capacity. Automatic retries have stopped.",
        InterruptionReason::NetworkTimeout => "Paused after the network retry window expired.",
    }
}

/// The divider shown in place of the continuation message a resume sends.
pub fn divider_label(reason: InterruptionReason) -> &'static str {
    match reason {
        InterruptionReason::WindowClose => "Resumed after window close",
        InterruptionReason::Quit => "Resumed after KaryoForge quit",
        InterruptionReason::Restart => "Resumed after KaryoForge restart",
        InterruptionReason::BackendUpgrade => "Resumed after backend upgrade",
        InterruptionReason::BackendStop => "Resumed after backend stop",
        InterruptionReason::UnexpectedExit => "Resumed after unexpected exit",
        InterruptionReason::CursorCapacity => "Retry after Cursor capacity limit",
        InterruptionReason::NetworkTimeout => "Resumed after network drop",
    }
}

/// The picker's label for a task's window: a listed one by name, any other as minutes.
pub fn window_label(minutes: Option<u32>) -> String {
    WINDOWS
        .iter()
        .find(|(m, _)| *m == minutes)
        .map_or_else(|| format!("{}m window", minutes.unwrap_or_default()), |(_, label)| (*label).to_owned())
}

/// The balloon text for tasks found interrupted, or auto-resumed, when the project opened.
pub fn report_text(interrupted: usize, resumed: usize) -> (Option<String>, Option<String>) {
    let interrupted = match interrupted {
        0 => None,
        1 => Some("1 agent task was interrupted".to_owned()),
        n => Some(format!("{n} agent tasks were interrupted")),
    };
    let resumed = match resumed {
        0 => None,
        1 => Some("Resuming 1 interrupted agent task".to_owned()),
        n => Some(format!("Resuming {n} interrupted agent tasks")),
    };
    (interrupted, resumed)
}

/// A ready task whose last turn was cut off.
pub fn is_interrupted(task: &AgentTask) -> bool {
    task.status == AgentStatus::Ready && task.interrupted.is_some()
}

impl AgentPanel {
    /// Sends `task` a continuation turn.
    pub fn resume(&mut self, task: &str, cx: &mut Context<Self>) {
        self.marked_unread.remove(task);
        self.resuming = Some(task.to_owned());
        let id = task.to_owned();
        let call = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::agent::agent_resume_task(&host, &w, id).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.resuming = None;
                if let Err(e) = result {
                    this.error = Some(format!("Couldn't resume the task: {}", e.message));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Resumes every interrupted task of the project.
    pub fn resume_all(&mut self, cx: &mut Context<Self>) {
        let call = self
            .backend
            .call_trusted(cx, |host, w| async move { ops::agent::agent_resume_all_interrupted(&host, &w).await });
        self.after(call, |_, _, _| {}, cx);
    }

    /// Clears the interruption of `task`, keeping its conversation.
    pub fn dismiss_interrupted(&mut self, task: &str, cx: &mut Context<Self>) {
        self.marked_unread.remove(task);
        let id = task.to_owned();
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_dismiss_interrupted(&host, &w, id).await });
        self.after(call, |_, _, _| {}, cx);
    }

    /// Sets the recovery window of `task` (`None` = the global default, `Some(0)` = Off).
    pub fn set_recovery_window(&mut self, task: &str, minutes: Option<u32>, cx: &mut Context<Self>) {
        self.recovery_menu = None;
        let id = task.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_set_recovery_window(&host, &w, id, minutes).await
        });
        self.after(call, |_, _, _| {}, cx);
    }

    /// Settles the tasks interrupted before the project opened, by the user's recovery policy, and reports them the
    /// first time this backend incarnation is seen (or again after it restarted).
    pub(super) fn reconcile(&mut self, cx: &mut Context<Self>) {
        let call = self
            .backend
            .call_trusted(cx, |host, w| async move { ops::agent::agent_reconcile_interrupted(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let Ok(report) = call.await else { return };
            this.update(cx, |this, cx| {
                let restarted = this.recovery_instance.as_ref().is_some_and(|i| *i != report.instance_id);
                this.recovery_instance = Some(report.instance_id.clone());
                if (report.first_reconcile || restarted)
                    && !(report.interrupted.is_empty() && report.auto_resumed.is_empty())
                {
                    cx.emit(AgentPanelEvent::Recovered {
                        interrupted: report.interrupted,
                        resumed: report.auto_resumed,
                    });
                }
            })
            .ok();
        })
        .detach();
    }

    /// The banner of the shown task while its last turn is interrupted.
    pub(super) fn interrupted_banner(&self, task: &AgentTask, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !is_interrupted(task) {
            return None;
        }
        let intr = task.interrupted.as_deref()?;
        let p = *theme::palette(cx);
        let capacity = intr.reason == InterruptionReason::CursorCapacity;
        let age = crate::nav::ago(((now_ms() - intr.at_ms).max(0.) / 1000.) as u64);
        let (resume, dismiss, picker) = (task.id.clone(), task.id.clone(), task.id.clone());
        let resuming = self.resuming.as_deref() == Some(task.id.as_str());
        Some(
            div()
                .id("agent-interrupted")
                .debug_selector(|| "agent-interrupted".into())
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .mx_2()
                .mb_1()
                .px_2()
                .py_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .bg(p.feedback_warning)
                .child(crate::icons::icon("pause", px(14.), cx))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(120.))
                        .text_color(p.fg_strong)
                        .child(banner_text(intr.reason, intr.was_waiting_for_input))
                        .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(age)),
                )
                .when(!capacity, |d| {
                    let label = format!("{} \u{25be}", window_label(task.recovery_window_mins));
                    d.child(
                        Button::new("agent-recovery-window")
                            .debug_selector(|| "agent-recovery-window".into())
                            .small()
                            .ghost()
                            .label(label)
                            .tooltip("Session recovery window: how long a cut-off turn resumes on its own")
                            .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                                this.recovery_menu = Some((picker.clone(), e.position()));
                                cx.notify();
                            })),
                    )
                })
                .child(
                    Button::new("agent-resume")
                        .debug_selector(|| "agent-resume".into())
                        .small()
                        .primary()
                        .disabled(resuming)
                        .label(if capacity { "Retry" } else { "Resume" })
                        .on_click(cx.listener(move |this, _, _, cx| this.resume(&resume, cx))),
                )
                .child(
                    icon_button("agent-dismiss", "close", "Dismiss", cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.dismiss_interrupted(&dismiss, cx))),
                )
                .into_any_element(),
        )
    }

    /// The recovery window menu, while open.
    pub(super) fn recovery_window_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (task, at) = self.recovery_menu.clone()?;
        let current = self.task(&task)?.recovery_window_mins;
        let rows: Vec<ctxpop::Row> = WINDOWS
            .iter()
            .enumerate()
            .map(|(i, (m, label))| ctxpop::Row::item(i, *label).active(*m == current))
            .collect();
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "agent-recovery-window-menu",
                at,
                &rows,
                move |item| {
                    let (panel, task) = (pick.clone(), task.clone());
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |this, cx| this.set_recovery_window(&task, WINDOWS[item].0, cx))
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.recovery_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    /// The divider a resumed turn's continuation message shows as.
    pub(super) fn recovery_divider(&self, reason: InterruptionReason, cx: &App) -> Div {
        let p = *theme::palette(cx);
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .child(div().flex_1().h(px(1.)).bg(p.border))
            .child(
                div()
                    .px_2()
                    .rounded_full()
                    .border_1()
                    .border_color(p.border)
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(divider_label(reason)),
            )
            .child(div().flex_1().h(px(1.)).bg(p.border))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn windows_and_reports_read_like_upstream() {
        assert_eq!(window_label(None), "Default window");
        assert_eq!(window_label(Some(0)), "Off (ask)");
        assert_eq!(window_label(Some(60)), "1h window");
        assert_eq!(window_label(Some(5)), "5m window");
        assert_eq!(banner_text(InterruptionReason::WindowClose, false), "Interrupted when the project window closed.");
        assert_eq!(banner_text(InterruptionReason::Quit, true), "Interrupted while waiting for your approval.");
        assert_eq!(report_text(1, 0), (Some("1 agent task was interrupted".into()), None));
        assert_eq!(report_text(0, 3).1.as_deref(), Some("Resuming 3 interrupted agent tasks"));
    }
}
