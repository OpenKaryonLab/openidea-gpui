//! When the steps of a long run happened: the time between two steps far apart, how long a running turn has been
//! quiet, and the clock times of a message.

use super::AgentPanel;
use crate::locale;
use crate::theme::{self, metrics};
use gpui_kit::*;
use ide_agent::AgentEntry;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};

/// Steps at least this far apart get the time between them, and a turn at least this long its start and end.
const GAP: f64 = 15. * 60_000.;

/// A running turn this long without news says when the last came.
const QUIET: f64 = 60_000.;

const CLOCK: &str = "%H:%M";
const DATE_CLOCK: &str = "%Y-%m-%d %H:%M";

fn local(ms: f64, zone: &TimeZone) -> Zoned {
    Timestamp::from_millisecond(ms as i64).unwrap_or_default().to_zoned(zone.clone())
}

/// When the day of `at` ends, in ms since the epoch.
fn day_end(at: &Zoned) -> f64 {
    at.start_of_day()
        .and_then(|day| day.checked_add(1.day()))
        .map_or(f64::INFINITY, |next| next.timestamp().as_millisecond() as f64)
}

/// When `entry` began, when that is known.
fn started(entry: &AgentEntry) -> Option<f64> {
    match entry {
        AgentEntry::User { sent_ms, .. } => *sent_ms,
        AgentEntry::Agent { text, sent_ms } => sent_ms.filter(|_| !text.trim().is_empty()),
        AgentEntry::Thought { started_ms, .. } => *started_ms,
        AgentEntry::Tool { started_ms, ended_ms, .. } => started_ms.or(*ended_ms),
        AgentEntry::Subagent { started_ms, .. } => Some(*started_ms),
        _ => None,
    }
}

/// The time to show above step `index`: it began long after the step before it, or on another day.
pub fn divider(entries: &[AgentEntry], index: usize, zone: &TimeZone) -> Option<String> {
    let at = entries.get(index).filter(|e| !matches!(e, AgentEntry::User { .. })).and_then(started)?;
    let sent = |e: &AgentEntry| matches!(e, AgentEntry::User { sent_ms: Some(_), .. });
    let from = entries[..index].iter().rposition(sent).unwrap_or(0);
    // The time last told: the message's, then that of each divider.
    let mut told = None;
    let mut day = f64::INFINITY;
    for ms in entries[from..index].iter().filter_map(started) {
        if told.is_none_or(|t| ms > t && (ms - t >= GAP || ms >= day)) {
            (told, day) = (Some(ms), day_end(&local(ms, zone)));
        }
    }
    let told = told?;
    (at > told && (at - told >= GAP || at >= day))
        .then(|| local(at, zone).strftime(if at >= day { DATE_CLOCK } else { CLOCK }).to_string())
}

/// When a turn's last news came: the times of its entries, and `streamed`, that of the last update seen.
fn last_activity(entries: &[AgentEntry], streamed: Option<f64>) -> Option<f64> {
    let turn = entries.iter().rposition(|e| matches!(e, AgentEntry::User { steered: false, .. })).map_or(0, |i| i + 1);
    let ended = |e: &AgentEntry| match e {
        AgentEntry::Tool { ended_ms, .. } | AgentEntry::Subagent { ended_ms, .. } => *ended_ms,
        _ => None,
    };
    entries[turn..].iter().flat_map(|e| [started(e), ended(e)]).flatten().chain(streamed).reduce(f64::max)
}

/// `1m`, `14m`, `2h`, `2h 05m`.
fn age(ms: f64) -> String {
    let minutes = (ms / 60_000.).max(1.) as u64;
    match (minutes / 60, minutes % 60) {
        (0, m) => format!("{m}m"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m:02}m"),
    }
}

/// How long ago the running turn last had news, once it has been quiet for a minute.
pub fn quiet(entries: &[AgentEntry], streamed: Option<f64>, now: f64) -> Option<String> {
    let idle = now - last_activity(entries, streamed)?;
    (idle >= QUIET).then(|| locale::message("Updated {age} ago", "age", &age(idle)))
}

/// From `start` to `end`: the date once unless they are on different days, and only the start without an end.
fn range(start: f64, end: Option<f64>, zone: &TimeZone) -> String {
    let from = local(start, zone);
    match end.filter(|end| *end > start) {
        Some(end) => {
            let format = if end >= day_end(&from) { DATE_CLOCK } else { CLOCK };
            format!("{} \u{2013} {}", from.strftime(DATE_CLOCK), local(end, zone).strftime(format))
        }
        None => from.strftime(DATE_CLOCK).to_string(),
    }
}

/// When message `index` was sent; the start and end of its turn when that took long.
pub fn message_time(entries: &[AgentEntry], index: usize, now: f64, zone: &TimeZone) -> Option<String> {
    let (start, end) = match entries.get(index)? {
        AgentEntry::User { sent_ms, done_ms, .. } => ((*sent_ms)?, *done_ms),
        entry @ AgentEntry::Agent { .. } => (started(entry)?, None),
        _ => return None,
    };
    let from = local(start, zone);
    let day = day_end(&from);
    if let Some(end) = end.filter(|end| end - start >= GAP || *end >= day) {
        let text = range(start, Some(end), zone);
        // Today's date says nothing.
        let today = now < day && end < day;
        return Some(if today { text.split_once(' ').map_or(text.clone(), |(_, t)| t.to_owned()) } else { text });
    }
    Some(from.strftime(if now < day { CLOCK } else { DATE_CLOCK }).to_string())
}

/// The clock times of a step, for its tooltip.
pub(super) fn step_times(started_ms: Option<f64>, ended_ms: Option<f64>) -> Option<String> {
    Some(range(started_ms?, ended_ms, &TimeZone::system()))
}

impl AgentPanel {
    /// The time between step `index` of the shown conversation and the ones before it, when it is long.
    pub(super) fn time_divider(&self, task: &str, index: usize, cx: &App) -> Option<AnyElement> {
        let text = divider(self.entries.get(task)?, index, &TimeZone::system())?;
        let p = *theme::palette(cx);
        let line = || div().flex_1().h_px().bg(p.border);
        let selector = format!("agent-time-{index}");
        Some(
            div()
                .debug_selector(move || selector)
                .px_3()
                .py_1()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child(line())
                .child(text)
                .child(line())
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::{Value, json};

    const MIN: f64 = 60_000.;
    /// 2026-03-05 22:00 UTC.
    const T0: f64 = 1_772_748_000_000.;

    fn entries(list: Value) -> Vec<AgentEntry> {
        serde_json::from_value(list).unwrap()
    }

    fn user(at: f64, done: Option<f64>) -> Value {
        json!({"type": "user", "text": "go", "attachments": [], "sentMs": at, "doneMs": done})
    }

    fn agent(at: Option<f64>) -> Value {
        json!({"type": "agent", "text": "step", "sentMs": at})
    }

    fn tool(start: f64, end: Option<f64>) -> Value {
        json!({"type": "tool", "id": "t", "title": "Run", "kind": "execute", "status": "running", "locations": [],
            "output": null, "diffs": [], "startedMs": start, "endedMs": end})
    }

    #[test]
    fn steps_far_apart_have_the_time_between_them() {
        let list = entries(json!([
            user(T0, None),
            agent(Some(T0 + 10. * MIN)),
            tool(T0 + 16. * MIN, None),
            agent(None),
            agent(Some(T0 + 20. * MIN)),
            agent(Some(T0 + 119. * MIN)),
            agent(Some(T0 + 121. * MIN)),
            user(T0 + 400. * MIN, None),
            agent(Some(T0 + 401. * MIN)),
        ]));
        let shown: Vec<_> = (0..list.len()).filter_map(|i| Some((i, divider(&list, i, &TimeZone::UTC)?))).collect();
        let expected = [(2, "22:16"), (5, "23:59"), (6, "2026-03-06 00:01")];
        assert_eq!(shown, expected.map(|(i, t)| (i, t.to_owned())));
        // A conversation saved without times has none.
        assert_eq!(divider(&entries(json!([agent(None), agent(Some(T0))])), 1, &TimeZone::UTC), None);
    }

    #[test]
    fn a_quiet_turn_says_when_its_last_news_came() {
        let list = entries(json!([user(T0, None), tool(T0 + MIN, Some(T0 + 2. * MIN))]));
        assert_eq!(quiet(&list, None, T0 + 2.9 * MIN), None);
        assert_eq!(quiet(&list, None, T0 + 3. * MIN).unwrap(), "Updated 1m ago");
        assert_eq!(quiet(&list, None, T0 + 127. * MIN).unwrap(), "Updated 2h 05m ago");
        // Text that streams in keeps its entry's first time; the update itself counts.
        assert_eq!(quiet(&list, Some(T0 + 126.5 * MIN), T0 + 127. * MIN), None);
        // The news of an earlier turn is not this one's.
        assert_eq!(quiet(&entries(json!([agent(Some(T0)), user(T0 + MIN, None)])), None, T0 + 9. * MIN), None);
    }

    #[test]
    fn a_long_turn_has_its_start_and_end() {
        let time = |list: Value, now: f64| message_time(&entries(json!([list])), 0, now, &TimeZone::UTC).unwrap();
        assert_eq!(time(user(T0, Some(T0 + MIN)), T0 + MIN), "22:00");
        assert_eq!(time(user(T0, Some(T0 + 15. * MIN)), T0 + 15. * MIN), "22:00 \u{2013} 22:15");
        assert_eq!(time(user(T0, Some(T0 + 15. * MIN)), T0 + 200. * MIN), "2026-03-05 22:00 \u{2013} 22:15");
        let midnight = "2026-03-05 22:00 \u{2013} 2026-03-06 00:01";
        assert_eq!(time(user(T0, Some(T0 + 121. * MIN)), T0 + 121. * MIN), midnight);
        assert_eq!(time(agent(Some(T0)), T0 + 200. * MIN), "2026-03-05 22:00");
    }
}
