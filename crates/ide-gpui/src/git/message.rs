//! The text of a commit message: re-wrapping its body, and what completes at its cursor (the authors after a trailer
//! such as `Co-authored-by:`, else the names of the files the commit takes).

use std::ops::Range;

const TRAILERS: [&str; 5] = ["co-authored-by:", "signed-off-by:", "reviewed-by:", "acked-by:", "tested-by:"];
/// A file name is offered by itself once this much of it is typed.
const TYPED: usize = 5;
/// A longer fragment is prose, not a path.
const LONGEST: usize = 200;

/// `Token: value` or `Token #value`, or the `BREAKING CHANGE:` footer of Conventional Commits.
fn is_trailer(line: &str) -> bool {
    let token = line.strip_prefix("BREAKING CHANGE").or_else(|| {
        let end = line.find(|c: char| !c.is_ascii_alphanumeric() && c != '-').unwrap_or(line.len());
        line.starts_with(|c: char| c.is_ascii_alphabetic()).then(|| &line[end..])
    });
    token.is_some_and(|rest| {
        let mut chars = rest.chars();
        match (chars.next(), chars.next()) {
            (Some(':'), Some(c)) => c.is_whitespace(),
            (Some(c), Some('#')) => c.is_whitespace(),
            _ => false,
        }
    })
}

fn is_list_item(line: &str) -> bool {
    let rest = match line.strip_prefix(['-', '*', '+']) {
        Some(rest) => rest,
        None => {
            let digits = line.trim_start_matches(|c: char| c.is_ascii_digit());
            match digits.strip_prefix(['.', ')']) {
                Some(rest) if digits.len() < line.len() => rest,
                _ => return false,
            }
        }
    };
    rest.starts_with(char::is_whitespace)
}

/// Blank lines, indented blocks, list items, quotes, comments and trailers keep their lines.
fn keeps_its_line(line: &str) -> bool {
    line.trim().is_empty()
        || line.starts_with(char::is_whitespace)
        || line.starts_with(['>', '#'])
        || is_list_item(line)
        || is_trailer(line)
}

fn wrap(paragraph: &mut Vec<&str>, limit: usize, out: &mut Vec<String>) {
    let len = |s: &str| s.encode_utf16().count();
    let mut line = String::new();
    for word in paragraph.drain(..).flat_map(str::split_whitespace) {
        if !line.is_empty() && len(&line) + 1 + len(word) > limit {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() {
        out.push(line);
    }
}

/// `message` with the prose of its body wrapped at `limit` columns between words; the subject stays as it is.
pub fn reformat(message: &str, limit: usize) -> String {
    let mut lines = message.split('\n');
    let mut out = vec![lines.next().unwrap_or_default().to_owned()];
    if limit == 0 {
        return message.to_owned();
    }
    let mut paragraph = Vec::new();
    for line in lines {
        if keeps_its_line(line) {
            wrap(&mut paragraph, limit, &mut out);
            out.push(line.to_owned());
        } else {
            paragraph.push(line);
        }
    }
    wrap(&mut paragraph, limit, &mut out);
    out.join("\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Author,
    File,
}

/// What stands before the cursor, and the byte range an accepted name replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Query {
    pub kind: Kind,
    pub range: Range<usize>,
    pub typed: String,
}

/// The completion at byte `caret` of `text`; `None` in the middle of prose.
pub fn query(text: &str, caret: usize) -> Option<Query> {
    let start = text[..caret].rfind('\n').map_or(0, |i| i + 1);
    let end = text[caret..].find('\n').map_or(text.len(), |i| caret + i);
    let before = &text[start..caret];
    for key in TRAILERS {
        if before.get(..key.len()).is_some_and(|b| b.eq_ignore_ascii_case(key)) {
            let typed = before[key.len()..].trim().to_owned();
            return Some(Query { kind: Kind::Author, range: start + key.len()..end, typed });
        }
    }
    let path = |c: char| c.is_alphanumeric() || matches!(c, '.' | '_' | '/' | '-');
    let from = before.rfind(|c| !path(c)).map_or(0, |i| i + before[i..].chars().next().map_or(0, char::len_utf8));
    let typed = before[from..].to_owned();
    (typed.len() <= LONGEST).then_some(Query { kind: Kind::File, range: start + from..caret, typed })
}

/// The text an accepted `name` puts in place of the query's range.
pub fn accepted(query: &Query, name: &str) -> String {
    if query.kind == Kind::Author { format!(" {name}") } else { name.to_owned() }
}

/// Names that match what was typed, the best first. Without `asked` (Ctrl+Space) files are offered by their name alone
/// and only once enough of it is typed.
pub fn matches(query: &Query, names: &[String], asked: bool) -> Vec<String> {
    let typed = query.typed.to_lowercase();
    let base = |n: &str| n.rsplit('/').next().unwrap_or(n).to_owned();
    let by_itself = query.kind == Kind::File && !asked;
    if by_itself && (typed.chars().count() < TYPED || !typed.ends_with(|c: char| c.is_alphanumeric() || c == '_')) {
        return Vec::new();
    }
    let mut found: Vec<(u8, String, String)> = names
        .iter()
        .filter_map(|name| {
            let (name, short) = if by_itself { (base(name), base(name)) } else { (name.trim().to_owned(), base(name)) };
            let key = if query.kind == Kind::File { short.to_lowercase() } else { name.to_lowercase() };
            let rank = match () {
                () if key.starts_with(&typed) => 0,
                () if by_itself => return None,
                () if key.contains(&typed) => 1,
                () if name.to_lowercase().contains(&typed) => 2,
                () => return None,
            };
            (!name.is_empty()).then_some((rank, key, name))
        })
        .collect();
    found.sort();
    found.dedup();
    let found: Vec<String> = found.into_iter().map(|(_, _, n)| n).collect();
    // Nothing is left to complete once the one match is typed in full.
    if found.len() == 1 && found[0] == query.typed { Vec::new() } else { found }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reformat_wraps_prose_and_keeps_the_subject_lists_quotes_and_trailers() {
        let message = "A subject that is much longer than the limit\n\none two three four five six\nseven\n\n- a list item that is long\n    indented code that is long\n> quoted text that is long\nFixes: #12 and some more text\nCloses #8325 with more text\nBREAKING CHANGE: a long explanation\nCo-authored-by: Ann <ann@example.com>";
        let expected = "A subject that is much longer than the limit\n\none two three\nfour five six\nseven\n\n- a list item that is long\n    indented code that is long\n> quoted text that is long\nFixes: #12 and some more text\nCloses #8325 with more text\nBREAKING CHANGE: a long explanation\nCo-authored-by: Ann <ann@example.com>";
        assert_eq!(reformat(message, 13), expected);
        assert_eq!(reformat(expected, 13), expected, "a second time changes nothing");
        assert_eq!(reformat("only a subject", 4), "only a subject");
    }

    #[test]
    fn a_trailer_completes_authors_and_replaces_the_rest_of_its_line() {
        let text = "Fix\n\nCo-authored-by: an\nmore";
        let q = query(text, text.find("\nmore").unwrap()).unwrap();
        assert_eq!((q.kind, q.typed.as_str()), (Kind::Author, "an"));
        let authors = ["Bob Hank <bob@x>".to_owned(), "Ann <ann@x>".to_owned(), "Cid <cid@x>".to_owned()];
        assert_eq!(matches(&q, &authors, false), ["Ann <ann@x>", "Bob Hank <bob@x>"]);
        let mut done = text.to_owned();
        done.replace_range(q.range.clone(), &accepted(&q, "Ann <ann@x>"));
        assert_eq!(done, "Fix\n\nCo-authored-by: Ann <ann@x>\nmore");
        let full = query("Acked-by: Ann <ann@x>", 21).unwrap();
        assert!(matches(&full, &authors, false).is_empty(), "nothing is left to complete");
    }

    #[test]
    fn a_file_is_offered_after_five_characters_of_its_name_or_when_asked() {
        let files = ["src/app/parser.rs".to_owned(), "src/parser/mod.rs".to_owned(), "README.md".to_owned()];
        let at = |text: &str, asked| matches(&query(text, text.len()).unwrap(), &files, asked);
        assert!(at("Fix pars", false).is_empty());
        assert_eq!(at("Fix parse", false), ["parser.rs"]);
        assert_eq!(at("Fix parse", true), ["src/app/parser.rs", "src/parser/mod.rs"]);
        assert_eq!(at("Fix ", true).len(), 3);
        assert_eq!(query("é parser", 9).unwrap().range, 3..9);
    }
}
