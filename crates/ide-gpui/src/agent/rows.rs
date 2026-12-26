//! Rows of the conversation with a shape of their own (`toolEntries.tsx`): an agent's plan, folded to its headline, a
//! compaction of the conversation, and the context menu of a file a row names.

use super::{AgentPanel, AgentPanelEvent, timeline};
use crate::theme::{self, metrics};
use crate::{ctxpop, locale};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{AgentCompaction, AgentPlanItem, AgentToolStatus};
use std::path::PathBuf;

/// `Plan 1/3`, and what the plan works toward, or else the step it is at.
pub fn plan_headline(items: &[AgentPlanItem], explanation: Option<&str>) -> (String, Option<String>) {
    let done = items.iter().filter(|i| i.status == "completed").count();
    let label =
        locale::messages("Plan {done}/{total}", &[("done", &done.to_string()), ("total", &items.len().to_string())]);
    let current = items
        .iter()
        .find(|i| i.status == "in_progress")
        .or_else(|| items.iter().find(|i| i.status != "completed"))
        .map(|i| i.content.as_str());
    (label, explanation.or(current).map(str::to_owned))
}

/// How a compaction reads: its title, and the tokens before and after once it completed.
pub fn compaction_text(status: AgentToolStatus, compaction: &AgentCompaction) -> (&'static str, Option<String>) {
    let title = match status {
        AgentToolStatus::Pending | AgentToolStatus::Running => "Compacting conversation\u{2026}",
        AgentToolStatus::Completed => "Conversation compacted",
        AgentToolStatus::Failed if compaction.stopped => "Compaction stopped",
        AgentToolStatus::Failed => "Compaction failed",
    };
    let tokens = match (compaction.pre_tokens, compaction.post_tokens) {
        (Some(before), Some(after)) if status == AgentToolStatus::Completed => Some(locale::messages(
            "{before} \u{2192} {after} tokens",
            &[("before", &super::status::tokens(before)), ("after", &super::status::tokens(after))],
        )),
        _ => None,
    };
    (title, tokens)
}

const OPEN: usize = 0;
const REVEAL: usize = 1;
const COPY_PATH: usize = 2;

impl AgentPanel {
    /// A plan: one line with its progress, opened to show the goal and every step.
    pub(super) fn plan_row(
        &self,
        index: usize,
        items: &[AgentPlanItem],
        explanation: Option<&str>,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let (label, headline) = plan_headline(items, explanation);
        let toggle = format!("agent-plan-{index}");
        let tip = headline.as_ref().map_or_else(|| label.clone(), |h| format!("{label} \u{b7} {h}"));
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .text_size(metrics::fs_small())
            .child(
                div()
                    .id(SharedString::from(toggle.clone()))
                    .debug_selector(move || toggle)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.hover))
                    .text_color(p.fg_muted)
                    .child(crate::icons::icon(if expanded { "chevron-down" } else { "chevron-right" }, px(12.), cx))
                    .child(div().flex_none().text_color(p.fg_secondary).child(label))
                    .children(headline.map(|h| div().flex_1().min_w_0().truncate().child(format!("\u{b7} {h}"))))
                    .tooltip(theme::tooltip(tip))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(index, cx))),
            )
            .when(expanded, |d| {
                d.children(explanation.map(|goal| {
                    let selector = format!("agent-plan-goal-{index}");
                    div()
                        .debug_selector(move || selector)
                        .pl_4()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.fg)
                        .child(goal.to_owned())
                }))
                .children(items.iter().map(|i| {
                    let (mark, color) = match i.status.as_str() {
                        "completed" => ("\u{2611}", p.fg_muted),
                        "in_progress" => ("\u{25b8}", p.fg_strong),
                        _ => ("\u{2610}", p.fg_secondary),
                    };
                    div().pl_4().text_color(color).child(format!("{mark} {}", i.content))
                }))
            })
            .into_any_element()
    }

    /// A compaction of the conversation: how it stands, what it freed and how long it took; why it failed when opened.
    pub(super) fn compaction_row(
        &self,
        index: usize,
        (status, compaction): (AgentToolStatus, &AgentCompaction),
        (started_ms, ended_ms): (Option<f64>, Option<f64>),
        output: Option<&str>,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let (title, tokens) = compaction_text(status, compaction);
        let took = started_ms.map(|s| ended_ms.unwrap_or_else(super::now_ms) - s);
        let times = super::timing::step_times(started_ms, ended_ms);
        let icon = match status {
            AgentToolStatus::Pending | AgentToolStatus::Running => "layers",
            AgentToolStatus::Completed => "check",
            AgentToolStatus::Failed if compaction.stopped => "minus",
            AgentToolStatus::Failed => "error",
        };
        let selector = format!("agent-compaction-{index}");
        let details = output.filter(|o| !o.trim().is_empty()).map(str::to_owned);
        div()
            .flex()
            .flex_col()
            .gap_0p5()
            .text_size(metrics::fs_small())
            .child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .text_color(p.fg_secondary)
                    .child(crate::icons::icon(icon, px(12.), cx))
                    .child(div().min_w_0().truncate().child(locale::text(title)))
                    .children(tokens.map(|t| div().flex_none().text_color(p.fg_muted).child(t)))
                    .children(took.filter(|ms| *ms >= 1000.).map(|ms| {
                        div()
                            .id(("agent-compaction-time", index))
                            .flex_none()
                            .text_color(p.fg_muted)
                            .child(timeline::elapsed(ms))
                            .when_some(times, |d, times| d.tooltip(theme::tooltip(times)))
                    }))
                    .when(details.is_some(), |d| {
                        d.cursor_pointer()
                            .hover(|d| d.bg(p.hover))
                            .child(crate::icons::icon(
                                if expanded { "chevron-down" } else { "chevron-right" },
                                px(12.),
                                cx,
                            ))
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(index, cx)))
                    }),
            )
            .children(details.filter(|_| expanded).map(|text| div().pl_4().text_color(p.fg_muted).child(text)))
            .into_any_element()
    }

    /// Something the agent wants known: its severity as the icon, what it says beside it.
    pub(super) fn notice_row(
        &self,
        index: usize,
        title: &str,
        description: &str,
        severity: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let icon = match severity {
            "error" => "error",
            "warning" => "warning",
            _ => "info",
        };
        let selector = format!("agent-notice-{index}");
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_row()
            .items_start()
            .gap_1()
            .text_size(metrics::fs_small())
            .child(div().flex_none().pt_0p5().child(crate::icons::icon(icon, px(12.), cx)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().text_color(p.fg_secondary).child(title.to_owned()))
                    .when(!description.is_empty(), |d| {
                        d.child(div().text_color(p.fg_muted).child(description.to_owned()))
                    }),
            )
            .into_any_element()
    }

    /// Opens the context menu of the file `path` a row names.
    pub fn open_file_menu(&mut self, path: PathBuf, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.message_menu = None;
        self.file_menu = Some((path, at));
        cx.notify();
    }

    /// Runs `item` of the file menu.
    fn file_command(&mut self, item: usize, cx: &mut Context<Self>) {
        let Some((path, _)) = self.file_menu.take() else { return };
        match item {
            OPEN => cx.emit(AgentPanelEvent::OpenFile { path, line: None, column: None }),
            REVEAL => cx.reveal_path(&path),
            COPY_PATH => cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string())),
            _ => {}
        }
        cx.notify();
    }

    pub(super) fn file_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (path, at) = self.file_menu.as_ref()?;
        let there = path.exists();
        let rows = [
            ctxpop::Row::item(OPEN, "Open").when(there),
            ctxpop::Row::item(REVEAL, "Reveal in Finder").when(there),
            ctxpop::Row::item(COPY_PATH, "Copy Path"),
        ];
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                "agent-file-menu",
                *at,
                &rows,
                move |item| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| panel.update(cx, |this, cx| this.file_command(item, cx)))
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.file_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_plan_reads_by_its_goal_or_its_current_step() {
        let item = |content: &str, status: &str| AgentPlanItem { content: content.into(), status: status.into() };
        let items = [item("Read", "completed"), item("Write", "in_progress"), item("Test", "pending")];
        assert_eq!(plan_headline(&items, None), ("Plan 1/3".into(), Some("Write".into())));
        assert_eq!(plan_headline(&items, Some("Ship it")), ("Plan 1/3".into(), Some("Ship it".into())));
        assert_eq!(plan_headline(&items[..1], None), ("Plan 1/1".into(), None));
    }

    #[test]
    fn a_compaction_says_how_it_ended() {
        let c = |pre, post, stopped| AgentCompaction { pre_tokens: pre, post_tokens: post, stopped };
        let full = c(Some(120_000), Some(32_000), false);
        assert_eq!(compaction_text(AgentToolStatus::Running, &full), ("Compacting conversation\u{2026}", None));
        let (title, tokens) = compaction_text(AgentToolStatus::Completed, &full);
        assert_eq!((title, tokens.as_deref()), ("Conversation compacted", Some("120k \u{2192} 32k tokens")));
        assert_eq!(compaction_text(AgentToolStatus::Completed, &c(Some(9), None, false)).1, None);
        assert_eq!(compaction_text(AgentToolStatus::Failed, &c(None, None, true)).0, "Compaction stopped");
        assert_eq!(compaction_text(AgentToolStatus::Failed, &c(None, None, false)).0, "Compaction failed");
    }

    #[test]
    fn icons_are_bundled() {
        for icon in ["layers", "check", "minus", "error", "warning", "info", "revert"] {
            assert!(crate::icons::known(icon), "{icon}");
        }
    }
}
