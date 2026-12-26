//! Smart keys in JSON: the comma Enter adds after a property, and the quotes `:` puts around its name.

use super::Change;
use std::ops::Range;

/// What is open at a place in the text.
struct Context {
    /// The property whose value ends right there: where its name starts and the bracket it is in.
    property: Option<(usize, usize)>,
    /// The innermost bracket still open.
    container: Option<char>,
    /// The first character of the token before, comments aside.
    previous: Option<char>,
    in_string_or_comment: bool,
}

struct Frame {
    open: char,
    at: usize,
    /// Where the name of the current property is, whether its colon was read, whether its value was.
    name: Option<usize>,
    colon: bool,
}

/// The end of the token at `at`: a string, a comment, a word or one mark. `false` when it isn't closed.
fn token(text: &str, at: usize) -> (usize, bool) {
    let rest = &text[at..];
    if rest.starts_with('"') {
        let mut escaped = false;
        for (i, c) in rest.char_indices().skip(1) {
            match c {
                '\n' => return (at + i, false),
                _ if escaped => escaped = false,
                '\\' => escaped = true,
                '"' => return (at + i + 1, true),
                _ => {}
            }
        }
        (text.len(), false)
    } else if rest.starts_with("//") {
        (at + rest.find('\n').unwrap_or(rest.len()), false)
    } else if let Some(comment) = rest.strip_prefix("/*") {
        comment.find("*/").map_or((text.len(), false), |i| (at + i + 4, true))
    } else if rest.starts_with(['{', '}', '[', ']', ',', ':']) {
        (at + 1, true)
    } else {
        let stop = |c: char| c.is_whitespace() || matches!(c, '{' | '}' | '[' | ']' | ',' | ':' | '"' | '/');
        let end = rest.find(stop).unwrap_or(rest.len());
        (at + end.max(rest.chars().next().map_or(1, char::len_utf8)), true)
    }
}

fn context(text: &str, pos: usize) -> Context {
    let mut frames: Vec<Frame> = Vec::new();
    let (mut previous, mut ended) = (None, None);
    let mut at = 0;
    loop {
        at += text[at..].len() - text[at..].trim_start().len();
        if at >= pos {
            break;
        }
        let (end, closed) = token(text, at);
        let comment = text[at..].starts_with('/');
        if end > pos || end == pos && !closed && (comment || text[at..].starts_with('"')) {
            let quiet = comment || text[at..].starts_with('"');
            let container = frames.last().map(|f| f.open);
            return Context { property: None, container, previous, in_string_or_comment: quiet };
        }
        if comment {
            at = end;
            continue;
        }
        let first = text[at..].chars().next();
        ended = None;
        let mut value = false;
        match first {
            Some(open @ ('{' | '[')) => frames.push(Frame { open, at, name: None, colon: false }),
            Some('}' | ']') => {
                frames.pop();
                value = true;
            }
            Some(',') => {
                if let Some(f) = frames.last_mut() {
                    (f.name, f.colon) = (None, false);
                }
            }
            Some(':') => {
                if let Some(f) = frames.last_mut() {
                    f.colon = f.name.is_some();
                }
            }
            _ => value = true,
        }
        if value && let Some(f) = frames.last_mut().filter(|f| f.open == '{') {
            match f.name {
                Some(name) if f.colon => {
                    ended = Some((end, (name, f.at)));
                    (f.name, f.colon) = (None, false);
                }
                _ => f.name = Some(at),
            }
        }
        previous = first;
        at = end;
    }
    Context {
        property: ended.filter(|e| e.0 == pos).map(|e| e.1),
        container: frames.last().map(|f| f.open),
        previous,
        in_string_or_comment: false,
    }
}

fn line_start(text: &str, at: usize) -> usize {
    text[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn indent_of(text: &str, at: usize) -> &str {
    let line = &text[line_start(text, at)..];
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

/// The first character after `at` that is no blank or comment.
fn next_code(text: &str, mut at: usize) -> usize {
    loop {
        at += text[at..].len() - text[at..].trim_start().len();
        if !text[at..].starts_with("//") && !text[at..].starts_with("/*") {
            return at;
        }
        at = token(text, at).0;
    }
}

/// Enter after a property's value: the new line starts after the comma, which is added when missing.
pub fn enter(text: &str, caret: usize, unit: &str) -> Option<Change> {
    let end = text[..caret].trim_end_matches([' ', '\t']).len();
    if end == 0 || end == line_start(text, caret) || text.len() > 1 << 22 {
        return None;
    }
    let (name, open) = context(text, end).property?;
    let next = next_code(text, caret);
    let char = text[next..].chars().next()?;
    let same_line = !text[caret..next].contains('\n');
    let (from, comma) = match char {
        ',' if same_line => (next + 1, ""),
        '"' | '_' | '$' => (end, ","),
        c if c.is_alphabetic() => (end, ","),
        '}' if !same_line => (end, ","),
        _ => return None,
    };
    // The next property goes under this one, or a level in when this one is beside its brace.
    let first = text[line_start(text, name)..name].trim().is_empty();
    let indent = if first { indent_of(text, name).to_owned() } else { format!("{}{unit}", indent_of(text, open)) };
    let to = from.max(if comma.is_empty() { from } else { caret });
    let to = to + text[to..].len() - text[to..].trim_start_matches([' ', '\t']).len();
    let insert = format!("{comma}\n{indent}");
    Some(Change { caret: from + insert.len(), edits: vec![(from..to, insert)] })
}

fn is_name(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '-')
}

/// The property name without quotes that the `:` typed before `at` ends: the quotes around it.
pub fn quote_name(text: &str, at: usize) -> Option<Vec<(Range<usize>, String)>> {
    let before = text[..at].strip_suffix(':')?.trim_end_matches([' ', '\t']);
    let name = before.len() - before.trim_end_matches(is_name).len();
    let from = before.len() - name;
    if name == 0 || before[from..].starts_with(|c: char| c.is_ascii_digit() || c == '-') || text.len() > 1 << 22 {
        return None;
    }
    if !(from == 0 || before[..from].ends_with(|c: char| c.is_whitespace() || matches!(c, '{' | ','))) {
        return None;
    }
    let Context { container, previous, in_string_or_comment, .. } = context(text, from);
    if container != Some('{') || previous == Some(':') || in_string_or_comment {
        return None;
    }
    let starts_line = before[line_start(text, from)..from].trim().is_empty();
    let quote = || "\"".to_owned();
    (starts_line || matches!(previous, Some('{' | ',')))
        .then(|| vec![(from..from, quote()), (before.len()..before.len(), quote())])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(marked: &str) -> Option<String> {
        let (at, text) = (marked.find('|').unwrap(), marked.replacen('|', "", 1));
        enter(&text, at, "  ").map(|c| c.marked(&text))
    }

    #[test]
    fn enter_adds_the_missing_comma() {
        let check = |before: &str, after: &str| assert_eq!(pressed(before).as_deref(), Some(after), "{before}");
        check("{\n  \"a\": 1|\n  \"b\": 2\n}", "{\n  \"a\": 1,\n  |\n  \"b\": 2\n}");
        check("{\"a\": 1| \"b\": 2}", "{\"a\": 1,\n  |\"b\": 2}");
        for v in ["1", "-1.5e3", "true", "\"x\"", "\"a \\\" b\"", "[1, 2]", "{}", "{ \"c\": 1 }"] {
            check(&format!("{{\n  \"a\": {v}|\n}}"), &format!("{{\n  \"a\": {v},\n  |\n}}"));
        }
        check("{\n  \"a\": {\n    \"b\": 1\n  }|\n}", "{\n  \"a\": {\n    \"b\": 1\n  },\n  |\n}");
        check("{\n  \"a\": 1  |\n}", "{\n  \"a\": 1,\n  |\n}");
        check("{\n  \"a\": 1|,\n  \"b\": 2\n}", "{\n  \"a\": 1,\n  |\n  \"b\": 2\n}");
        check("{\n  \"a\": 1| // one\n  /* two */ \"b\": 2\n}", "{\n  \"a\": 1,\n  |// one\n  /* two */ \"b\": 2\n}");
        check("{\n  \"g\": \"src/**/*\"|\n  \"b\": 2\n}", "{\n  \"g\": \"src/**/*\",\n  |\n  \"b\": 2\n}");
    }

    #[test]
    fn enter_adds_none_where_no_property_can_follow() {
        for text in [
            "{\"a\": 1|}",
            "{\n  \"a\": 1\n}|",
            "{\n  \"a\": 1|",
            "{\n  \"a\": 1|\n  , \"b\": 2\n}",
            "{\n  \"a\"|\n}",
            "{\n  \"a\":|\n}",
            "{|\n  \"a\": 1\n}",
            "{\n  \"a\": [\n    1|\n  ]\n}",
            "{\n  \"a\": \"x|y\"\n}",
            "{\n  \"a\": 1|2\n}",
            "{\n  // \"a\": 1|\n  \"b\": 2\n}",
            "{\n  /*\n  \"a\": 1|\n  */\n  \"b\": 2\n}",
            "{\n  \"a\": 1,|\n  \"b\": 2\n}",
        ] {
            assert_eq!(pressed(text), None, "{text}");
        }
    }

    fn colon(before: &str) -> String {
        let at = before.find('|').unwrap() + 1;
        let text = before.replacen('|', ":", 1);
        let edits = quote_name(&text, at).unwrap_or_default();
        Change { edits, caret: 0 }.around(at).marked(&text)
    }

    #[test]
    fn colon_puts_the_name_in_quotes() {
        assert_eq!(colon("{foo|}"), "{\"foo\":|}");
        assert_eq!(colon("{\n  foo|\n}"), "{\n  \"foo\":|\n}");
        assert_eq!(colon("{\"a\": 1, $my-name_2|}"), "{\"a\": 1, \"$my-name_2\":|}");
        assert_eq!(colon("{имя|}"), "{\"имя\":|}");
        assert_eq!(colon("{foo |}"), "{\"foo\" :|}");
        assert_eq!(colon("{\"a\": [{foo|}]}"), "{\"a\": [{\"foo\":|}]}");
        assert_eq!(colon("{\n  \"a\": true\n  foo|\n}"), "{\n  \"a\": true\n  \"foo\":|\n}");
        for text in ["{\"a\": bar|}", "[foo|]", "foo|", "{\"a b|\"}", "{ // foo|\n}", "{\"a\": 1 foo|}", "{\"foo\"|}"] {
            assert_eq!(colon(text), text.replace('|', ":|"), "{text}");
        }
    }
}
