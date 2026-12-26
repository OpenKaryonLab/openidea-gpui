//! The text of a commit message: re-wrapping its body, and what completes at its cursor (the authors after a trailer
//! such as `Co-authored-by:`, else the names of the files the commit takes).

use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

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

/// The line `git cherry-pick -x` adds, which git reads as a trailer.
static CHERRY_PICK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\(cherry picked from commit [0-9a-f]+\)$").unwrap());
/// A link in a reference list, alone on its line: `[1] https://…`, `[docs]: https://… "title"`.
static LINK_REFERENCE: LazyLock<Regex> = LazyLock::new(|| {
    let link = r#"(?i)^\[(?:\^?\d+\]|[^\]]+\]:)\s+<?[a-z][a-z0-9+.-]*://\S+(?:\s+(?:"[^"]*"|'[^']*'|\([^)]*\)))?\s*$"#;
    Regex::new(link).unwrap()
});
/// A numbered note: `[1] text`, `[^1]: text`.
static NOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\[\^?\d+\]:?(?:\s|$)").unwrap());

/// The marker of a Markdown code fence and what follows it; backticks take no info string with a backtick.
fn fence_of(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let mark = line.chars().next().filter(|c| matches!(c, '`' | '~'))?;
    let (marker, info) = line.split_at(line.len() - line.trim_start_matches(mark).len());
    (marker.len() >= 3 && (mark == '~' || !info.contains('`'))).then_some((marker, info))
}

fn is_table_row(line: &str) -> bool {
    let line = line.trim_end();
    line.len() > 1 && line.starts_with('|') && line.ends_with('|')
}

/// Blank lines, indented blocks, list items, quotes, comments and trailers keep their lines.
fn keeps_its_line(line: &str) -> bool {
    line.trim().is_empty()
        || line.starts_with(char::is_whitespace)
        || line.starts_with(['>', '#'])
        || is_list_item(line)
        || is_trailer(line)
        || CHERRY_PICK.is_match(line)
}

fn wrap(paragraph: &mut Vec<&str>, limit: usize, out: &mut Vec<String>) {
    let len = |s: &str| s.encode_utf16().count();
    let mut words: Vec<String> = Vec::new();
    for word in paragraph.drain(..).flat_map(str::split_whitespace) {
        // A `[1]` in a sentence stays with the word before it: at the start of a line it would read as a note.
        match words.last_mut() {
            Some(last) if NOTE.is_match(word) && len(last) + 1 + len(word) <= limit => {
                last.push(' ');
                last.push_str(word);
            }
            _ => words.push(word.to_owned()),
        }
    }
    let mut line = String::new();
    for word in words {
        if !line.is_empty() && len(&line) + 1 + len(&word) > limit {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(&word);
    }
    if !line.is_empty() {
        out.push(line);
    }
}

/// `message` with the prose of its body wrapped at `limit` columns between words. The subject, code fences, tables, lists
/// of links and whatever `keeps_its_line` stay as they are; a numbered note (`[1] text`) is a paragraph of its own.
pub fn reformat(message: &str, limit: usize) -> String {
    if limit == 0 {
        return message.to_owned();
    }
    let lines: Vec<&str> = message.split('\n').collect();
    let line_at = |i: usize| lines.get(i).copied().unwrap_or_default();
    let in_table =
        |i: usize| is_table_row(line_at(i)) && (is_table_row(line_at(i - 1)) || is_table_row(line_at(i + 1)));
    // A link with more prose below it is part of a sentence.
    let in_links = |i: usize| {
        let next = line_at(i + 1);
        LINK_REFERENCE.is_match(line_at(i))
            && (LINK_REFERENCE.is_match(next)
                || NOTE.is_match(next)
                || fence_of(next).is_some()
                || keeps_its_line(next)
                || in_table(i + 1))
    };
    let mut out = vec![lines[0].to_owned()];
    let mut paragraph = Vec::new();
    let mut in_note = false;
    let mut open: Option<&str> = None;
    for (i, &line) in lines.iter().enumerate().skip(1) {
        let fence = fence_of(line);
        let in_fence = open.is_some();
        match (open, fence) {
            (None, Some((marker, _))) => open = Some(marker),
            (Some(from), Some((marker, info))) if marker.starts_with(from) && info.trim().is_empty() => open = None,
            _ => {}
        }
        if in_fence || fence.is_some() || keeps_its_line(line) || in_table(i) || in_links(i) {
            wrap(&mut paragraph, limit, &mut out);
            in_note = false;
            out.push(line.to_owned());
        } else {
            if NOTE.is_match(line) && (paragraph.is_empty() || in_note) {
                wrap(&mut paragraph, limit, &mut out);
                in_note = true;
            }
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
    fn reformat_keeps_fences_tables_links_and_cherry_pick_lines() {
        let blocks = [
            "```sh\npnpm install\npnpm vitest run src/features/vcs --reporter verbose\n\necho done\n```",
            "~~~~\n~~~\n```\na\nb\n~~~~ x\nc\n~~~~~",
            "```\nnever closed\nstays as it is to the very end of it",
            "[1] https://example.com/issues/1\n[2] https://example.com/issues/2",
            "[1]: https://example.com/a \"The first page\"\n[design doc]: <https://example.com/b>",
            "[^1]: The first footnote\n[^2]: The second footnote",
            "| Case | Before | After |\n| --- | ---: | ---: |\n| cold start | 1.2 s | 0.4 s |",
            "(cherry picked from commit 0123456789abcdef0123456789abcdef01234567)",
        ];
        for block in blocks {
            let message = |prose: &str| format!("Subject\n\n{prose}\n\n{block}");
            let expected = message("A paragraph that needs\nwrapping above the block");
            assert_eq!(reformat(&message("A paragraph that needs wrapping above the block"), 30), expected);
            let alone = format!("Subject\n\n{block}");
            assert_eq!(reformat(&alone, 200), alone);
        }
        let below = "\n[1] https://example.com/1\n| a | b |\n| 1 | 2 |\n(cherry picked from commit 0123456789abcdef)";
        assert_eq!(reformat(&format!("S\n\nSee the\nlinks:{below}"), 30), format!("S\n\nSee the links:{below}"));
        let around = "S\n\n~~~\na\n~~~\none\ntwo\n```inline``` three\nfour";
        assert_eq!(reformat(around, 72), "S\n\n~~~\na\n~~~\none two ```inline``` three four");
    }

    #[test]
    fn reformat_wraps_each_note_by_itself_and_joins_citations_again() {
        let notes = "S\n\n[1] The first note is wrapped\nonto a second line\n[2] Second\n[3] Third";
        let narrow = "S\n\n[1] The first note\nis wrapped onto a\nsecond line\n[2] Second\n[3] Third";
        assert_eq!(reformat(notes, 20), narrow);
        for body in [
            "The design is explained in [1] https://example.com/x and was approved by the team",
            "[1] https://example.com/abc is the doc that explains it",
            "[1] This note supersedes [2] and the older design",
            "[1]: https://example.com/x describes the whole design in many words",
        ] {
            let message = format!("S\n\n{body}");
            let narrow = reformat(&message, 28);
            assert!(narrow.lines().count() > 3, "{narrow}");
            assert_eq!(reformat(&narrow, 200), message);
        }
        let prose = "S\n\nDescribed in\n[1] and [2], and\n[RFC] drafts\n|a| or |b|\n\n(cherry picked from commit list)\nby hand";
        let joined =
            "S\n\nDescribed in [1] and [2], and [RFC] drafts |a| or |b|\n\n(cherry picked from commit list) by hand";
        assert_eq!(reformat(prose, 200), joined);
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
