//! Spring's and Quarkus' `@Scheduled(cron = "…")` in words, as an inlay hint after the expression:
//! `0 0 9 * * MON-FRI` is "At 09:00, Monday–Friday".

use crate::locale::{messages, text as tr};
use regex::Regex;
use std::sync::LazyLock;

/// Quartz, the default of Quarkus, wants `?` for exactly one of the two day fields and may name years.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Spring,
    Quartz,
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];

struct Field {
    min: u32,
    max: u32,
    /// What `*` starts from.
    first: u32,
    /// Names of the values from 1; their first three letters stand for them.
    names: &'static [&'static str],
}

const SECOND_OR_MINUTE: Field = Field { min: 0, max: 59, first: 0, names: &[] };
const HOUR: Field = Field { min: 0, max: 23, first: 0, names: &[] };
const DAY: Field = Field { min: 1, max: 31, first: 1, names: &[] };
const MONTH: Field = Field { min: 1, max: 12, first: 1, names: &MONTHS };
const YEAR: Field = Field { min: 1970, max: 2099, first: 1970, names: &[] };
/// Sunday is 0 or 7.
const WEEKDAY: Field = Field { min: 0, max: 7, first: 1, names: &DAYS };

impl Field {
    fn value(&self, text: &str) -> Option<u32> {
        let named = self.names.iter().position(|n| text.len() == 3 && n[..3].eq_ignore_ascii_case(text));
        let value = match named {
            Some(i) => i as u32 + 1,
            None if text.bytes().all(|b| b.is_ascii_digit()) => text.parse().ok()?,
            None => return None,
        };
        (self.min..=self.max).contains(&value).then_some(value)
    }

    /// The values a field matches, in order; `None` when it isn't a plain list of values, ranges and steps.
    fn values(&self, text: &str) -> Option<Vec<u32>> {
        let mut out = std::collections::BTreeSet::new();
        for item in text.split(',') {
            let (range, step) = match item.split_once('/') {
                Some((range, step)) => (range, Some(step.parse::<u32>().ok().filter(|s| *s > 0)?)),
                None => (item, None),
            };
            let (first, last) = match range.split_once('-') {
                _ if range == "*" => (self.first, self.max),
                Some((from, to)) => {
                    let (from, to) = (self.value(from)?, self.value(to)?);
                    // Spring reads a range that starts on Sunday as 0.
                    (if self.max == 7 && from == 7 && to != 7 { 0 } else { from }, to)
                }
                None => {
                    let from = self.value(range)?;
                    (from, if step.is_some() { self.max } else { from })
                }
            };
            if first > last {
                return None;
            }
            out.extend((first..=last).step_by(step.unwrap_or(1) as usize));
        }
        Some(out.into_iter().collect())
    }
}

/// `values` with runs of three or more as `a–b`.
fn listed(values: &[u32], name: impl Fn(u32) -> String) -> String {
    let mut out = Vec::new();
    let mut i = 0;
    while i < values.len() {
        let mut end = i;
        while end + 1 < values.len() && values[end + 1] == values[end] + 1 {
            end += 1;
        }
        if end - i >= 2 {
            out.push(format!("{}–{}", name(values[i]), name(values[end])));
            i = end;
        } else {
            out.push(name(values[i]));
        }
        i += 1;
    }
    out.join(", ")
}

fn numbers(values: &[u32]) -> String {
    listed(values, |v| v.to_string())
}

/// The common distance of three or more values.
fn step_of(values: &[u32]) -> Option<u32> {
    let step = values.get(1)? - values[0];
    (values.len() > 2 && values.windows(2).all(|w| w[1] - w[0] == step)).then_some(step)
}

/// The step of values that repeat evenly past the end of their unit too (`0,30` of 60).
fn cycle_of(values: &[u32], size: u32) -> Option<u32> {
    let step = size / values.len() as u32;
    let even =
        size.is_multiple_of(values.len() as u32) && values.iter().enumerate().all(|(i, v)| *v == i as u32 * step);
    (values.len() > 1 && even).then_some(step)
}

fn say(source: &str, name: &str, value: impl ToString) -> String {
    messages(source, &[(name, &value.to_string())])
}

fn fixed(source: &str) -> String {
    tr(source).to_string()
}

/// The time of day, as the parts of the sentence.
fn time_parts(seconds: &[u32], minutes: &[u32], hours: &[u32]) -> Vec<String> {
    let (second, minute, hour) = (seconds[0], minutes[0], hours[0]);
    let last = hours[hours.len() - 1];
    if seconds.len() == 1 && minutes.len() == 1 {
        let time = |h: u32| {
            let seconds = if second > 0 { format!(":{second:02}") } else { String::new() };
            format!("{h:02}:{minute:02}{seconds}")
        };
        if hours.len() == 24 {
            let mut parts = vec![fixed("Every hour")];
            if second > 0 {
                let at = [("minute", &*minute.to_string()), ("second", &*second.to_string())];
                parts.push(messages("at minute {minute}, second {second}", &at));
            } else if minute > 0 {
                parts.push(say("at minute {minute}", "minute", minute));
            }
            return parts;
        }
        let Some(step) = step_of(hours) else {
            let times: Vec<_> = hours.iter().map(|h| time(*h)).collect();
            return vec![say("At {time}", "time", times.join(", "))];
        };
        let mut parts = vec![if step == 1 { fixed("Every hour") } else { say("Every {step} hours", "step", step) }];
        // On the hour all day long, the first and last time say nothing new.
        if second > 0 || minute > 0 || cycle_of(hours, 24).is_none() {
            parts.push(format!("{}–{}", time(hour), time(last)));
        }
        return parts;
    }
    let mut parts = Vec::new();
    if seconds.len() > 1 {
        parts.push(match cycle_of(seconds, 60) {
            Some(1) => fixed("Every second"),
            Some(step) => say("Every {step} seconds", "step", step),
            None => say("At second {second}", "second", numbers(seconds)),
        });
        if minutes.len() < 60 {
            parts.push(say("at minute {minute}", "minute", numbers(minutes)));
        }
    } else {
        parts.push(match cycle_of(minutes, 60) {
            Some(1) => fixed("Every minute"),
            Some(step) => say("Every {step} minutes", "step", step),
            None => say("At minute {minute}", "minute", numbers(minutes)),
        });
        if second > 0 {
            parts.push(say("at second {second}", "second", second));
        }
    }
    if hours.len() < 24 {
        let together = (last - hour) as usize == hours.len() - 1;
        parts.push(match together {
            true => format!("{hour:02}:00–{last:02}:59"),
            false => say("in hour {hour}", "hour", numbers(hours)),
        });
    }
    parts
}

/// The day-of-month field; empty for every day, `None` when unreadable.
fn days_part(text: &str) -> Option<String> {
    match text {
        "?" => return Some(String::new()),
        "L" => return Some(fixed("on the last day of the month")),
        "LW" => return Some(fixed("on the last weekday of the month")),
        _ => {}
    }
    if let Some(before) = text.strip_prefix("L-") {
        let days: u32 = before.parse().ok().filter(|d| (1..=30).contains(d) && !before.starts_with('0'))?;
        return Some(match days {
            1 => fixed("1 day before the last day of the month"),
            _ => say("{days} days before the last day of the month", "days", days),
        });
    }
    if let Some(day) = text.strip_suffix('W') {
        return Some(say("on the weekday nearest to day {day} of the month", "day", DAY.value(day)?));
    }
    let days = DAY.values(text)?;
    if days.len() == 31 {
        return Some(String::new());
    }
    if let Some(step) = step_of(&days).filter(|s| *s > 1) {
        let (step, first, last) = (step.to_string(), days[0].to_string(), days[days.len() - 1].to_string());
        let values = [("step", &*step), ("first", &*first), ("last", &*last)];
        return Some(messages("every {step} days from day {first} to {last} of the month", &values));
    }
    Some(say("on day {day} of the month", "day", numbers(&days)))
}

fn day_name(day: u32) -> String {
    fixed(DAYS[(day as usize + 6) % 7])
}

/// The day-of-week field, which narrows the days of the month down when `filter`.
fn weekdays_part(text: &str, dialect: Dialect, filter: bool) -> Option<String> {
    if text == "?" {
        return Some(String::new());
    }
    // The number of a weekday depends on `quarkus.scheduler.cron-type`: only names are certain.
    let numbered = text.split([',', '-']).any(|part| part.starts_with(|c: char| c.is_ascii_digit()));
    if dialect == Dialect::Quartz && (numbered || text.contains('/')) {
        return None;
    }
    let special = match text.split_once('#') {
        Some((day, nth)) => Some((day, Some(nth))),
        None => text.strip_suffix('L').map(|day| (day, None)),
    };
    if let Some((day, nth)) = special {
        let day = day_name(WEEKDAY.value(day)?);
        let sentence = match nth {
            None => "on the last {day} of the month",
            Some("1") => "on the first {day} of the month",
            Some("2") => "on the second {day} of the month",
            Some("3") => "on the third {day} of the month",
            Some("4") => "on the fourth {day} of the month",
            Some("5") => "on the fifth {day} of the month",
            _ => return None,
        };
        return (!filter).then(|| say(sentence, "day", day));
    }
    let mut days: Vec<u32> = WEEKDAY.values(text)?.into_iter().map(|d| if d == 0 { 7 } else { d }).collect();
    days.sort_unstable();
    days.dedup();
    if days.len() == 7 {
        return Some(String::new());
    }
    let names = listed(&days, day_name);
    Some(if filter { say("only if it is {day}", "day", names) } else { names })
}

/// `expression` in words; `None` when it isn't a valid cron expression of that dialect, or is a placeholder.
pub fn describe(expression: &str, dialect: Dialect) -> Option<String> {
    let whole = expression.trim().to_ascii_uppercase();
    let expanded = match whole.as_str() {
        _ if dialect == Dialect::Quartz => &whole,
        "@YEARLY" | "@ANNUALLY" => "0 0 0 1 1 *",
        "@MONTHLY" => "0 0 0 1 * *",
        "@WEEKLY" => "0 0 0 * * 0",
        "@DAILY" | "@MIDNIGHT" => "0 0 0 * * *",
        "@HOURLY" => "0 0 * * * *",
        _ => &whole,
    };
    let fields: Vec<&str> = expanded.split_whitespace().collect();
    let (&[second, minute, hour, day, month, weekday], year) = fields.split_first_chunk::<6>()?;
    let year = match (year, dialect) {
        ([], _) => "*",
        ([year], Dialect::Quartz) => year,
        _ => return None,
    };
    if dialect == Dialect::Quartz && (day == "?") == (weekday == "?") {
        return None;
    }
    let seconds = SECOND_OR_MINUTE.values(second)?;
    let minutes = SECOND_OR_MINUTE.values(minute)?;
    let hours = HOUR.values(hour)?;
    let months = MONTH.values(month)?;
    let years = YEAR.values(year)?;
    let days = days_part(day)?;
    let weekdays = weekdays_part(weekday, dialect, !days.is_empty())?;
    let mut parts = time_parts(&seconds, &minutes, &hours);
    parts.extend([days, weekdays]);
    if months.len() < 12 {
        let names = listed(&months, |m| fixed(MONTHS[m as usize - 1]));
        parts.push(say("only in {time}", "time", names));
    }
    if year != "*" {
        parts.push(say("only in {time}", "time", numbers(&years)));
    }
    parts.retain(|p| !p.is_empty());
    Some(parts.join(", "))
}

pub struct Literal<'a> {
    pub expression: &'a str,
    /// The offset after the closing quote.
    pub end: usize,
    pub dialect: Dialect,
}

/// The cron expressions of the `@Scheduled` annotations in a Java or Kotlin source.
pub fn scheduled(text: &str) -> Vec<Literal<'_>> {
    static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?m)^[ \t]*import\s+(org\.springframework\.scheduling\.annotation|io\.quarkus\.scheduler)\.(?:Scheduled\b|\*)",
        )
        .unwrap()
    });
    // Comments, text blocks, strings and characters are matched whole, so nothing inside them counts.
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?s)/\*.*?\*/|//[^\n]*|""".*?"""|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|@Scheduled\s*\(|\bcron\s*=|[()]|[^\s\w]|\w+"#,
        )
        .unwrap()
    });
    if !text.contains("@Scheduled") {
        return Vec::new();
    }
    let Some(import) = IMPORT.captures(text) else { return Vec::new() };
    let dialect = if import[1].starts_with("io.quarkus") { Dialect::Quartz } else { Dialect::Spring };
    let mut found = Vec::new();
    // Open parentheses since `@Scheduled(`, 0 outside the annotation.
    let mut depth = 0usize;
    let mut after_cron = false;
    // The string after `cron =`, taken once the next token shows that it is the whole value.
    let mut value = None;
    for token in TOKEN.find_iter(text) {
        let (at, code) = (token.start(), token.as_str());
        if code.starts_with("/*") || code.starts_with("//") {
            continue;
        }
        if let Some(value) = value.take()
            && matches!(code, "," | ")")
        {
            found.push(value);
        }
        match code {
            _ if code.starts_with("@Scheduled") => depth = 1,
            "(" if depth > 0 => depth += 1,
            ")" => depth = depth.saturating_sub(1),
            _ if depth == 1 && after_cron && code.starts_with('"') && !code.starts_with("\"\"\"") => {
                value = Some(Literal { expression: &code[1..code.len() - 1], end: at + code.len(), dialect });
            }
            _ => {}
        }
        after_cron = code.starts_with("cron") && code.ends_with('=');
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_expressions_in_words() {
        for (expression, words) in [
            ("0 0 9 * * MON-FRI", "At 09:00, Monday–Friday"),
            ("0 0 9 * * mon-fri", "At 09:00, Monday–Friday"),
            ("0 0 9,17 * * 1-5", "At 09:00, 17:00, Monday–Friday"),
            ("30 5 0 * * ?", "At 00:05:30"),
            ("0 0 * * * *", "Every hour"),
            ("0 30 * * * *", "Every hour, at minute 30"),
            ("15 30 * * * *", "Every hour, at minute 30, second 15"),
            ("0 0 */2 * * *", "Every 2 hours"),
            ("0 30 */2 * * *", "Every 2 hours, 00:30–22:30"),
            ("0 0 */5 * * *", "Every 5 hours, 00:00–20:00"),
            ("0 0 9-17 * * *", "Every hour, 09:00–17:00"),
            ("* * * * * *", "Every second"),
            ("*/10 * * * * *", "Every 10 seconds"),
            ("*/10 5 * * * *", "Every 10 seconds, at minute 5"),
            ("0 * * * * *", "Every minute"),
            ("0 0/15 9-17 * * *", "Every 15 minutes, 09:00–17:59"),
            ("0 0,30 9 * * *", "Every 30 minutes, 09:00–09:59"),
            ("0 5/10 * * * *", "At minute 5, 15, 25, 35, 45, 55"),
            ("0 */7 * * * *", "At minute 0, 7, 14, 21, 28, 35, 42, 49, 56"),
            ("30 */5 * * * *", "Every 5 minutes, at second 30"),
            ("0 * 8,20 * * *", "Every minute, in hour 8, 20"),
            ("0 0 0 1 * *", "At 00:00, on day 1 of the month"),
            ("0 0 0 1-7,15 * *", "At 00:00, on day 1–7, 15 of the month"),
            ("0 0 0 */2 * *", "At 00:00, every 2 days from day 1 to 31 of the month"),
            ("0 0 0 13 * FRI", "At 00:00, on day 13 of the month, only if it is Friday"),
            ("0 0 0 1 1,2,3 *", "At 00:00, on day 1 of the month, only in January–March"),
            ("0 0 0 L * *", "At 00:00, on the last day of the month"),
            ("0 0 0 L-1 * *", "At 00:00, 1 day before the last day of the month"),
            ("0 0 0 L-3 * *", "At 00:00, 3 days before the last day of the month"),
            ("0 0 0 LW * *", "At 00:00, on the last weekday of the month"),
            ("0 0 0 15W * *", "At 00:00, on the weekday nearest to day 15 of the month"),
            ("0 0 0 ? * 5L", "At 00:00, on the last Friday of the month"),
            ("0 0 0 ? * MON#2", "At 00:00, on the second Monday of the month"),
            ("0 0 0 * * 0", "At 00:00, Sunday"),
            ("0 0 0 * * 7", "At 00:00, Sunday"),
            ("0 0 0 * * SAT,SUN", "At 00:00, Saturday, Sunday"),
            ("0 0 0 * * SUN-TUE", "At 00:00, Monday, Tuesday, Sunday"),
            ("0 0 0 * * 0-7", "At 00:00"),
            ("0 0 0 * * */2", "At 00:00, Monday, Wednesday, Friday, Sunday"),
            ("  0  0 9 * * *  ", "At 09:00"),
            ("@daily", "At 00:00"),
            ("@Hourly", "Every hour"),
            ("@weekly", "At 00:00, Sunday"),
            ("@yearly", "At 00:00, on day 1 of the month, only in January"),
        ] {
            assert_eq!(describe(expression, Dialect::Spring).as_deref(), Some(words), "{expression}");
        }
        for expression in [
            "",
            "-",
            "${jobs.cleanup.cron}",
            "0 9 * * *",
            "0 0 9 * * * 2027",
            "60 0 9 * * *",
            "0 0 24 * * *",
            "0 0 9 0 * *",
            "0 0 9 * 13 *",
            "0 0 9 * * 8",
            "0 0 9 * * FRI-MON",
            "0 0 17-9 * * *",
            "0 */0 * * * *",
            "0 0 9 * * MONDAY",
            "0 0 9, * * *",
            "0 0 ? * * *",
            "0 0 9 L-0 * *",
            "0 0 9 32W * *",
            "0 0 9 * * L",
            "0 0 9 13 * FRI#2",
            "@reboot",
        ] {
            assert_eq!(describe(expression, Dialect::Spring), None, "{expression}");
        }
    }

    #[test]
    fn quartz_expressions_in_words() {
        for (expression, words) in [
            ("0 15 10 * * ?", "At 10:15"),
            ("0 15 10 ? * MON-FRI", "At 10:15, Monday–Friday"),
            ("0 15 10 ? * SUN", "At 10:15, Sunday"),
            ("0 15 10 ? * FRIL", "At 10:15, on the last Friday of the month"),
            ("0 15 10 ? * FRI#3", "At 10:15, on the third Friday of the month"),
            ("0 15 10 * * ? 2027", "At 10:15, only in 2027"),
            ("0 15 10 * * ? *", "At 10:15"),
        ] {
            assert_eq!(describe(expression, Dialect::Quartz).as_deref(), Some(words), "{expression}");
        }
        for expression in [
            "0 15 10 * * *",
            "0 15 10 ? * ?",
            "0 15 10 ? * 2-6",
            "0 15 10 ? * MON,3",
            "0 15 10 ? * 6L",
            "0 15 10 ? * MON/2",
            "@daily",
            "{cleanup.cron}",
        ] {
            assert_eq!(describe(expression, Dialect::Quartz), None, "{expression}");
        }
    }

    #[test]
    fn only_the_cron_of_a_scheduled_annotation_counts() {
        let found = |text: &str| -> Vec<(String, Dialect)> {
            scheduled(text).into_iter().map(|c| (c.expression.to_owned(), c.dialect)).collect()
        };
        let java = "import org.springframework.scheduling.annotation.Scheduled;\nclass A {\n  // @Scheduled(cron = \"no\")\n  @Scheduled(zone = zone(\"cron = \"), cron = \"0 0 9 * * *\")\n  void a() {}\n  @Scheduled(cron = \"0 0 \" + X)\n  void b() {}\n  @Other(cron = \"1\")\n  void c() {}\n}\n";
        assert_eq!(found(java), [("0 0 9 * * *".to_owned(), Dialect::Spring)]);
        let end = scheduled(java)[0].end;
        assert!(java[..end].ends_with("* *\""));
        let kotlin = "import io.quarkus.scheduler.*\n@Scheduled(cron = \"0 15 10 * * ?\")\nfun a() {}\n";
        assert_eq!(found(kotlin), [("0 15 10 * * ?".to_owned(), Dialect::Quartz)]);
        assert!(found("@Scheduled(cron = \"0 0 9 * * *\") void a() {}").is_empty());
    }
}
