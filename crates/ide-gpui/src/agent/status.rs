//! What a task is doing and what it uses (`WorkingRow.tsx`, `ContextMeter.tsx`, `SessionStatus.tsx`): the working row
//! with the turn's elapsed time or the agent's API retry, the context window meter with its breakdown, the session's
//! cost, the account's usage limits, and the agent's background tasks with Stop.

use super::{AgentPanel, busy, now_ms};
use crate::theme::{self, metrics};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    AgentContextCategory, AgentContextUsage, AgentCost, AgentEntry, AgentLimit, AgentRetry, AgentStatus, AgentTask,
    AgentUsage,
};
use ide_host::ops;
use std::time::Duration;

/// `950`, `1.2k`, `167k`, `1M`.
pub fn tokens(n: u32) -> String {
    let n = n as f64;
    let trim = |s: String| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_owned() } else { s };
    if n >= 1_000_000. {
        format!("{}M", trim(format!("{:.1}", n / 1_000_000.)))
    } else if n >= 100_000. {
        format!("{:.0}k", n / 1000.)
    } else if n >= 1000. {
        format!("{}k", trim(format!("{:.1}", n / 1000.)))
    } else {
        format!("{n:.0}")
    }
}

/// `150k/200k (75%)` and the share of the context window used.
pub fn usage_label(u: &AgentUsage) -> (String, u32) {
    let percent = if u.size == 0 { 100 } else { ((u.used as f64 / u.size as f64) * 100.).round().min(100.) as u32 };
    (format!("{}/{} ({percent}%)", tokens(u.used), tokens(u.size)), percent)
}

/// Quiet until a meter nears its cap: warning from 80%, danger from 95%.
pub fn tone(percent: u32, p: &theme::Palette) -> Hsla {
    match percent {
        95.. => p.danger,
        80.. => p.warning,
        _ => p.fg_muted,
    }
}

/// `45m`, `2h 05m`, `3d 4h` until a reset.
pub fn until_reset(ms: f64) -> String {
    let m = (ms.max(0.) / 60_000.).round() as u64;
    match m {
        0..60 => format!("{m}m"),
        60..1440 => format!("{}h {:02}m", m / 60, m % 60),
        _ => format!("{}d {}h", m / 1440, m / 60 % 24),
    }
}

/// The short name and full name of a usage-limit window, by the name the agent gives it.
fn limit_window(window: &str) -> (String, String) {
    let (short, name) = match window {
        "five_hour" => ("5h", "5-hour limit"),
        "seven_day" => ("7d", "Weekly limit"),
        "seven_day_opus" => ("7d Opus", "Weekly Opus limit"),
        "seven_day_sonnet" => ("7d Sonnet", "Weekly Sonnet limit"),
        "chat" => ("Chat", "Chat"),
        "completions" => ("Completions", "Completions"),
        "premium_interactions" => ("Premium", "Premium requests"),
        other => (other, other),
    };
    (short.to_owned(), name.to_owned())
}

/// `5h 85%`, its share, and `5-hour limit: 85% used, resets in 2h 00m`.
pub fn limit_label(l: &AgentLimit, now: f64) -> (String, u32, String) {
    let (short, name) = limit_window(&l.window);
    let percent = l.used_percent.round().clamp(0., 100.) as u32;
    let used = format!("{name}: {percent}% used");
    let detail = match l.resets_ms {
        Some(at) => format!("{used}, resets in {}", until_reset(at - now)),
        None => used,
    };
    (format!("{short} {percent}%"), percent, detail)
}

/// `API request failed, retrying in 12s (attempt 2/5)`.
pub fn retry_text(r: &AgentRetry, now: f64) -> String {
    let attempt = match r.max_retries {
        Some(max) => format!("{}/{max}", r.attempt),
        None => r.attempt.to_string(),
    };
    let wait = ((r.retry_at_ms - now) / 1000.).ceil().max(0.) as u64;
    if wait > 0 {
        format!("API request failed, retrying in {wait}s (attempt {attempt})")
    } else {
        format!("API request failed, retrying (attempt {attempt})")
    }
}

/// `$0.42`, `€1.50`, or `4,211.4 credits`.
pub fn cost_label(c: &AgentCost) -> String {
    if c.currency == "credits" {
        let mut amount = format!("{:.1}", c.amount);
        if (c.amount >= 10. || c.amount == 0.) && amount.ends_with(".0") {
            amount.truncate(amount.len() - 2);
        }
        return format!("{} credits", group_thousands(&amount));
    }
    let amount = group_thousands(&format!("{:.2}", c.amount));
    match c.currency.as_str() {
        "USD" => format!("${amount}"),
        "EUR" => format!("\u{20ac}{amount}"),
        "GBP" => format!("\u{a3}{amount}"),
        other => format!("{amount} {other}"),
    }
}

fn group_thousands(number: &str) -> String {
    let (int, frac) = number.split_once('.').map_or((number, None), |(i, f)| (i, Some(f)));
    let mut out = String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    frac.map_or(out.clone(), |f| format!("{out}.{f}"))
}

/// The context categories worth showing, as `System` and `User Context`, without free space and deferred tools.
pub fn context_groups(categories: &[AgentContextCategory]) -> Vec<(&'static str, Vec<&AgentContextCategory>)> {
    const SYSTEM: &[&str] = &[
        "System prompt",
        "Custom instructions",
        "Tool Definitions",
        "System tools",
        "MCP tools",
        "MCP server instructions",
        "Custom agents",
    ];
    let (mut system, mut user) = (Vec::new(), Vec::new());
    for c in categories {
        let hidden = c.tokens == 0
            || matches!(c.kind.as_deref(), Some("free" | "deferred"))
            || c.name == "Free space"
            || c.name == "Autocompact buffer"
            || c.name.ends_with(" (deferred)");
        if hidden {
            continue;
        }
        let in_system = c.group.as_deref().map_or_else(|| SYSTEM.contains(&c.name.as_str()), |g| g == "System");
        if in_system { system.push(c) } else { user.push(c) }
    }
    [("System", system), ("User Context", user)].into_iter().filter(|(_, c)| !c.is_empty()).collect()
}

/// Whether an answer about `task`'s context window is the one the popover waits for.
pub fn awaits_context(details: Option<&ContextDetails>, task: &str) -> bool {
    matches!(details, Some(ContextDetails::Loading(t)) if t == task)
}

/// The usage limits still in force: one whose window has reset says nothing until the agent reports it again.
pub fn current_limits(limits: &[AgentLimit], now: f64) -> impl Iterator<Item = &AgentLimit> {
    limits.iter().filter(move |l| l.resets_ms.is_none_or(|at| at > now))
}

/// The context window breakdown, once asked for.
pub enum ContextDetails {
    /// Asked for this task's breakdown; an answer for another task is not this one's.
    Loading(String),
    Loaded(AgentContextUsage),
    Unavailable(String),
}

impl AgentPanel {
    /// What the working row says about the shown task, with the turn's elapsed time; `None` when it isn't working.
    pub fn working_text(&self) -> Option<String> {
        let task = self.selected.as_deref().and_then(|id| self.task(id))?;
        if !matches!(task.status, AgentStatus::Running | AgentStatus::Starting) {
            return None;
        }
        let entries = self.entries.get(&task.id).map(Vec::as_slice).unwrap_or_default();
        let asking = entries.iter().any(|e| {
            matches!(e, AgentEntry::Permission { chosen: None, questions, form, .. } if questions.is_empty() && form.is_none())
        });
        if asking {
            return None;
        }
        let now = now_ms();
        let doing = match (&task.retry, task.status) {
            (Some(r), _) if r.deadline_ms.is_some() => "Waiting for network connection\u{2026}".to_owned(),
            (Some(r), _) => retry_text(r, now),
            (None, AgentStatus::Starting) => "Starting the agent\u{2026}".to_owned(),
            (None, _) => "Working\u{2026}".to_owned(),
        };
        let since = entries.iter().rev().find_map(|e| match e {
            AgentEntry::User { sent_ms, done_ms: None, steered: false, .. } => *sent_ms,
            _ => None,
        });
        let text = match since {
            Some(since) => format!("{doing} {}", super::timeline::elapsed(now - since)),
            None => doing,
        };
        // A retry says itself what it waits for.
        let quiet = super::timing::quiet(entries, self.news.get(&task.id).copied(), now);
        Some(match quiet.filter(|_| task.retry.is_none()) {
            Some(quiet) => format!("{text} \u{b7} {quiet}"),
            None => text,
        })
    }

    /// Redraws every second while the shown task's times change.
    pub(super) fn tick(&mut self, cx: &mut Context<Self>) {
        let changing = |this: &Self| {
            this.selected.as_deref().and_then(|id| this.task(id)).is_some_and(|t| {
                busy(t) || t.retry.is_some() || !t.background.is_empty() || t.status == AgentStatus::Limited
            })
        };
        if self._ticker.is_some() || !changing(self) {
            return;
        }
        self._ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let going = this
                    .update(cx, |this, cx| {
                        let going = changing(this);
                        if going {
                            cx.notify();
                        } else {
                            this._ticker = None;
                        }
                        going
                    })
                    .unwrap_or(false);
                if !going {
                    break;
                }
            }
        }));
    }

    /// Opens (or closes) the context window breakdown, asking the agent for it.
    pub fn toggle_context(&mut self, cx: &mut Context<Self>) {
        if self.context.take().is_some() {
            cx.notify();
            return;
        }
        let Some(task) = self.selected.clone() else { return };
        self.context = Some(ContextDetails::Loading(task.clone()));
        let asked = task.clone();
        let call = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::agent::agent_context_usage(&host, &w, task).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if awaits_context(this.context.as_ref(), &asked) {
                    this.context = Some(match result {
                        Ok(usage) => ContextDetails::Loaded(usage),
                        Err(e) => ContextDetails::Unavailable(e.message),
                    });
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Stops background task `background` of the shown task.
    pub fn stop_background(&mut self, background: &str, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let background = background.to_owned();
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_stop_background(&host, &w, task, background).await
        });
        self.after(call, |_, _, _| {}, cx);
    }

    /// The row at the end of the conversation while the agent works.
    pub(super) fn working_row(&self, cx: &App) -> Option<AnyElement> {
        let text = self.working_text()?;
        let p = theme::palette(cx);
        let error = self.selected.as_deref().and_then(|id| self.task(id)).and_then(|t| t.retry.clone()?.error);
        Some(
            div()
                .id("agent-working")
                .debug_selector(|| "agent-working".into())
                .px_3()
                .py_1()
                .text_size(metrics::fs_small())
                .text_color(if error.is_some() { p.warning } else { p.fg_muted })
                .child(text)
                .when_some(error, |d, e| d.tooltip(theme::tooltip(e)))
                .into_any_element(),
        )
    }

    /// The agent's background tasks, each with Stop.
    pub(super) fn background_rows(&self, task: &AgentTask, cx: &mut Context<Self>) -> Option<AnyElement> {
        if task.background.is_empty() {
            return None;
        }
        let p = *theme::palette(cx);
        let now = now_ms();
        let several = task.background.len() > 1;
        let open = !several || self.background_open;
        let rows = task.background.iter().filter(|_| open).map(|b| {
            let id = b.id.clone();
            let stop = format!("agent-background-stop-{}", b.id);
            let kind = match b.kind.as_str() {
                "local_bash" => "Shell",
                "local_agent" => "Subagent",
                "monitor" => "Monitor",
                other => other,
            };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().flex_none().text_color(p.fg_muted).child(kind.to_owned()))
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(b.description.clone()))
                .child(div().flex_none().text_color(p.fg_muted).child(super::timeline::elapsed(now - b.started_ms)))
                .child(
                    div()
                        .id(SharedString::from(stop.clone()))
                        .debug_selector(move || stop)
                        .flex_none()
                        .px_1()
                        .rounded(metrics::control_radius())
                        .cursor_pointer()
                        .text_color(p.link)
                        .hover(|d| d.bg(p.hover))
                        .child("Stop")
                        .on_click(cx.listener(move |this, _, _, cx| this.stop_background(&id, cx))),
                )
        });
        Some(
            div()
                .debug_selector(|| "agent-background".into())
                .flex()
                .flex_col()
                .gap_0p5()
                .px_3()
                .py_1()
                .border_t_1()
                .border_color(p.border)
                .text_size(metrics::fs_small())
                .child(
                    div()
                        .id("agent-background-toggle")
                        .debug_selector(|| "agent-background-toggle".into())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .text_color(p.fg_secondary)
                        .when(several, |d| {
                            d.cursor_pointer()
                                .rounded(metrics::control_radius())
                                .hover(|d| d.bg(p.hover))
                                .child(crate::icons::icon(
                                    if open { "chevron-down" } else { "chevron-right" },
                                    px(12.),
                                    cx,
                                ))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.background_open = !this.background_open;
                                    cx.notify();
                                }))
                        })
                        .child(crate::locale::message(
                            "Background tasks \u{b7} {count} running",
                            "count",
                            &task.background.len().to_string(),
                        )),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    /// The task's context window meter, cost, usage limits and, when it hit a limit, when it resets.
    pub(super) fn status_line(&self, task: &AgentTask, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let now = now_ms();
        let mut items: Vec<AnyElement> = Vec::new();
        if let Some(usage) = &task.usage {
            let (label, percent) = usage_label(usage);
            let meter = self.display.show_context_usage.then(|| {
                div()
                    .id("agent-context")
                    .debug_selector(|| "agent-context".into())
                    .px_1()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .text_color(tone(percent, &p))
                    .child(label)
                    .tooltip(theme::tooltip(format!("Context window: {} / {} tokens", usage.used, usage.size)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_context(cx)))
                    .into_any_element()
            });
            items.extend(meter);
            if let Some(cost) = &usage.cost {
                items.push(
                    div()
                        .debug_selector(|| "agent-cost".into())
                        .text_color(p.fg_muted)
                        .child(cost_label(cost))
                        .into_any_element(),
                );
            }
        }
        items.extend(self.work_time_item(task, cx));
        let limits = self.limits.get(&task.provider).filter(|_| self.display.show_usage_limits);
        for limit in limits.into_iter().flat_map(|l| current_limits(l, now)) {
            let (short, percent, detail) = limit_label(limit, now);
            let selector = format!("agent-limit-{}", limit.window);
            items.push(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .text_color(tone(percent, &p))
                    .child(short)
                    .tooltip(theme::tooltip(detail))
                    .into_any_element(),
            );
        }
        if task.status == AgentStatus::Limited && task.resets_ms.is_none_or(|at| at > now) {
            let text = match task.resets_ms {
                Some(at) => format!("Usage limit resets in {}", until_reset(at - now)),
                None => "Usage limit reached".to_owned(),
            };
            items.push(
                div().debug_selector(|| "agent-resets".into()).text_color(p.warning).child(text).into_any_element(),
            );
        }
        if items.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .px_3()
                .py_0p5()
                .text_size(metrics::fs_small())
                .children(items)
                .into_any_element(),
        )
    }

    /// The breakdown of the context window, while open.
    pub(super) fn context_popover(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let details = self.context.as_ref()?;
        let p = *theme::palette(cx);
        let small = |text: String, color: Hsla| div().text_size(metrics::fs_small()).text_color(color).child(text);
        let body: Vec<AnyElement> = match details {
            ContextDetails::Loading(_) => vec![small("Loading\u{2026}".into(), p.fg_muted).into_any_element()],
            ContextDetails::Unavailable(why) => vec![small(why.clone(), p.fg_muted).into_any_element()],
            ContextDetails::Loaded(usage) => {
                let share = |t: u32| {
                    if usage.max_tokens == 0 || t == 0 {
                        "0.0%".to_owned()
                    } else {
                        let pct = t as f64 / usage.max_tokens as f64 * 100.;
                        if pct < 0.05 { "<0.1%".to_owned() } else { format!("{pct:.1}%") }
                    }
                };
                let mut out = vec![
                    div()
                        .flex()
                        .flex_row()
                        .justify_between()
                        .gap_4()
                        .child(div().text_color(p.fg_strong).child(usage.model.clone()))
                        .child(small(
                            format!("{} / {} tokens", tokens(usage.total_tokens), tokens(usage.max_tokens)),
                            p.fg_secondary,
                        ))
                        .into_any_element(),
                ];
                for (group, categories) in context_groups(&usage.categories) {
                    out.push(small(group.to_owned(), p.fg_muted).into_any_element());
                    for c in categories {
                        let selector = format!("agent-context-{}", c.name);
                        out.push(
                            div()
                                .debug_selector(move || selector)
                                .flex()
                                .flex_row()
                                .justify_between()
                                .gap_4()
                                .child(div().text_color(p.fg).child(c.name.clone()))
                                .child(small(
                                    format!("{} \u{b7} {}", tokens(c.tokens), share(c.tokens)),
                                    p.fg_secondary,
                                ))
                                .into_any_element(),
                        );
                    }
                }
                out
            }
        };
        Some(
            div()
                .id("agent-context-details")
                .debug_selector(|| "agent-context-details".into())
                .occlude()
                .flex()
                .flex_col()
                .gap_1()
                .mx_3()
                .p_2()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border_popup)
                .bg(p.island)
                .children(body)
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn meters_read_like_upstream() {
        assert_eq!(tokens(950), "950");
        assert_eq!(tokens(1200), "1.2k");
        assert_eq!(tokens(1000), "1k");
        assert_eq!(tokens(167_400), "167k");
        assert_eq!(tokens(1_000_000), "1M");
        let usage = AgentUsage { used: 150_000, size: 200_000, cost: None };
        assert_eq!(usage_label(&usage), ("150k/200k (75%)".into(), 75));
        assert_eq!(until_reset(45. * 60_000.), "45m");
        assert_eq!(until_reset(125. * 60_000.), "2h 05m");
        assert_eq!(until_reset(28. * 3_600_000.), "1d 4h");
        let expired = AgentLimit { window: "five_hour".into(), used_percent: 97., resets_ms: Some(1_000.) };
        let open = AgentLimit { window: "seven_day".into(), used_percent: 40., resets_ms: None };
        let limits = [expired, open];
        let shown: Vec<&str> = current_limits(&limits, 2_000.).map(|l| l.window.as_str()).collect();
        assert_eq!(shown, ["seven_day"], "a limit whose window reset is not shown at its old share");
        assert!(awaits_context(Some(&ContextDetails::Loading("b".into())), "b"));
        assert!(!awaits_context(Some(&ContextDetails::Loading("b".into())), "a"), "a's late answer is not b's");
        assert!(!awaits_context(None, "a"));
        let limit = AgentLimit { window: "five_hour".into(), used_percent: 85.2, resets_ms: Some(7_200_000.) };
        assert_eq!(limit_label(&limit, 0.), ("5h 85%".into(), 85, "5-hour limit: 85% used, resets in 2h 00m".into()));
        let retry =
            AgentRetry { attempt: 2, max_retries: Some(5), retry_at_ms: 12_000., error: None, deadline_ms: None };
        assert_eq!(retry_text(&retry, 500.), "API request failed, retrying in 12s (attempt 2/5)");
        assert_eq!(cost_label(&AgentCost { amount: 1234.5, currency: "USD".into() }), "$1,234.50");
        assert_eq!(cost_label(&AgentCost { amount: 4211.42, currency: "credits".into() }), "4,211.4 credits");
        assert_eq!(cost_label(&AgentCost { amount: 40.0, currency: "credits".into() }), "40 credits");
        assert_eq!(cost_label(&AgentCost { amount: 2.0, currency: "credits".into() }), "2.0 credits");
    }

    #[test]
    fn context_groups_drop_free_space() {
        let c = |name: &str, tokens: u32, kind: Option<&str>, group: Option<&str>| AgentContextCategory {
            name: name.into(),
            tokens,
            kind: kind.map(Into::into),
            group: group.map(Into::into),
        };
        let categories = [
            c("System prompt", 10, None, None),
            c("Messages", 20, None, None),
            c("Free space", 99, Some("free"), None),
            c("MCP tools (deferred)", 5, None, None),
            c("Odd", 1, None, Some("System")),
        ];
        let groups = context_groups(&categories);
        let names: Vec<(&str, Vec<&str>)> =
            groups.iter().map(|(g, cs)| (*g, cs.iter().map(|c| c.name.as_str()).collect())).collect();
        assert_eq!(names, [("System", vec!["System prompt", "Odd"]), ("User Context", vec!["Messages"])]);
    }
}
