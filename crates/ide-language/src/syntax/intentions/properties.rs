//! Copy property key / value in `.properties` files: the text the application reads, with escapes resolved and
//! continued lines joined.

use super::{Ask, Intention};

pub(super) fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some((key, value)) = ask.caret().and_then(|caret| entry(ask.text, caret)) else { return };
    let found = [("Copy property key to the clipboard", Some(key)), ("Copy property value to the clipboard", value)];
    let copied = found.into_iter().filter_map(|(title, text)| Some((title, text.filter(|t| !t.is_empty())?)));
    out.extend(copied.map(|(title, text)| Intention { copy: Some(text), ..ask.offer(title, Vec::new()) }));
}

/// `text` up to an unescaped character `ends` accepts, escapes resolved, and its length in `text`; `None` with a
/// malformed `\uXXXX`, which `java.util.Properties` rejects.
fn unescape(text: &str, ends: impl Fn(char) -> bool) -> Option<(String, usize)> {
    let mut units: Vec<u16> = Vec::new();
    let mut chars = text.char_indices();
    let mut end = text.len();
    while let Some((i, c)) = chars.next() {
        let c = if c == '\\' {
            match chars.next() {
                None => break,
                Some((at, 'u')) => {
                    let hex = text.get(at + 1..at + 5).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))?;
                    units.push(u16::from_str_radix(hex, 16).ok()?);
                    chars.nth(3);
                    continue;
                }
                Some((_, 't')) => '\t',
                Some((_, 'n')) => '\n',
                Some((_, 'r')) => '\r',
                Some((_, 'f')) => '\u{c}',
                Some((_, c)) => c,
            }
        } else if ends(c) {
            end = i;
            break;
        } else {
            c
        };
        units.extend(c.encode_utf16(&mut [0; 2]).iter());
    }
    Some((String::from_utf16_lossy(&units), end))
}

fn is_blank(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{c}')
}

/// Whether the next line goes on with this one: it ends in an odd number of backslashes.
fn continues(line: &str) -> bool {
    let line = line.trim_end_matches('\r');
    (line.len() - line.trim_end_matches('\\').len()) % 2 == 1
}

/// The key and value of the entry on the line of `at`, which may start on an earlier line; the value is `None` with
/// a malformed escape in it.
fn entry(text: &str, at: usize) -> Option<(String, Option<String>)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let at = text[..at].matches('\n').count();
    // Whether a line is a comment depends on whether it continues an entry, so read from a line that can't.
    let mut first = at;
    while first > 0 && continues(lines[first - 1]) {
        first -= 1;
    }
    let mut logical = String::new();
    let mut open = false;
    for (n, line) in lines.iter().enumerate().skip(first) {
        let line = line.trim_end_matches('\r').trim_start_matches(is_blank);
        // A comment never goes on; the line below it starts anew.
        let goes_on = continues(line) && (open || !line.starts_with(['#', '!']));
        logical.push_str(if goes_on { &line[..line.len() - 1] } else { line });
        open = goes_on;
        if goes_on && n + 1 < lines.len() {
            continue;
        }
        if n >= at {
            break;
        }
        logical.clear();
    }
    if logical.is_empty() || logical.starts_with(['#', '!']) && first == at {
        return None;
    }
    let (key, end) = unescape(&logical, |c| is_blank(c) || matches!(c, '=' | ':'))?;
    let value = logical[end..].trim_start_matches(is_blank);
    let value = value.strip_prefix(['=', ':']).unwrap_or(value).trim_start_matches(is_blank);
    Some((key, unescape(value, |_| false).map(|v| v.0)))
}

#[cfg(test)]
mod tests {
    use super::entry;

    fn at(marked: &str) -> Option<(String, Option<String>)> {
        entry(&marked.replacen('|', "", 1), marked.find('|').unwrap())
    }

    fn pair(key: &str, value: &str) -> Option<(String, Option<String>)> {
        Some((key.into(), Some(value.into())))
    }

    #[test]
    fn reads_the_entry_at_the_caret() {
        assert_eq!(at("task.pool = 8|\nb=1"), pair("task.pool", "8"));
        assert_eq!(at("a|:b\\=c"), pair("a", "b=c"));
        assert_eq!(at("a\\ b  c d|"), pair("a b", "c d"));
        assert_eq!(at("x=1\nlist = one,\\\n    two,\\\n  thr|ee\ny=2"), pair("list", "one,two,three"));
        assert_eq!(at("li|st = one,\\\n    two"), pair("list", "one,two"));
        assert_eq!(at("a=\\u0416\\ud83d\\ude00\\n|"), pair("a", "Ж😀\n"));
        assert_eq!(at("a|="), pair("a", ""));
        assert_eq!(at("a=\\u12|"), Some(("a".into(), None)));
        assert_eq!(at("\\u12=a|"), None);
        assert_eq!(at("# a=1|"), None);
        assert_eq!(at("|\na=1"), None);
        assert_eq!(at("# note\\\na=|1"), pair("a", "1"));
    }

    #[test]
    fn an_empty_value_is_not_offered() {
        let copied = |text| super::super::testing::found("properties", text).1.into_iter().filter_map(|i| i.copy);
        assert_eq!(copied("a\\:b = |c").collect::<Vec<_>>(), ["a:b", "c"]);
        assert_eq!(copied("a|=").collect::<Vec<_>>(), ["a"]);
    }
}
