//! Cycle Identifier Case: snake_case → SCREAMING_SNAKE_CASE → kebab-case → camelCase → PascalCase.

use crate::actions::{Out, Sel};
use ide_core::editor_settings::CycleCaseSettings;
use regex::Regex;
use std::ops::Range;
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Snake,
    Screaming,
    Kebab,
    Camel,
    Pascal,
}

/// Whether `c` is a combining mark: a decomposed accent or a vowel sign, which belongs to the letter before it.
pub(crate) fn is_mark(c: char) -> bool {
    static MARK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\p{M}$").unwrap());
    !c.is_ascii() && MARK.is_match(c.encode_utf8(&mut [0; 4]))
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() && !is_mark(c)
}

fn is_separator(c: char) -> bool {
    !c.is_alphanumeric() && !is_mark(c)
}

/// The characters of `text` with their marks; a mark after `_` or `-` starts the next word.
fn clusters(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let mut end = start + c.len_utf8();
        while let Some((i, m)) = chars.next_if(|(_, m)| !matches!(c, '_' | '-') && is_mark(*m)) {
            end = i + m.len_utf8();
        }
        out.push(&text[start..end]);
    }
    out
}

/// The words of a name or a phrase: split at separators, before a capital that follows a small letter or a digit, and
/// where an acronym ends (`HTTPServer`).
fn words(text: &str) -> Vec<String> {
    let chars = clusters(text);
    let (lower, upper) = (|c: &str| c.contains(char::is_lowercase), |c: &str| c.contains(char::is_uppercase));
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    let mut prev = "";
    for (i, c) in chars.iter().enumerate() {
        if c.contains(is_separator) {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            prev = "";
            continue;
        }
        let acronym_ends = upper(prev) && chars.get(i + 1).is_some_and(|n| lower(n));
        if upper(c) && (lower(prev) || prev.contains(char::is_numeric) || acronym_ends) {
            out.push(std::mem::take(&mut word));
        }
        word.push_str(c);
        prev = c;
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// `text` between its first and last word character.
fn word_span(text: &str) -> Option<Range<usize>> {
    let from = text.find(is_word)?;
    let (last, c) = text.char_indices().rev().find(|(_, c)| is_word(*c))?;
    let end = last + c.len_utf8();
    let marks: usize = text[end..].chars().take_while(|c| is_mark(*c)).map(char::len_utf8).sum();
    Some(from..end + marks)
}

/// The style `text` is written in; `None` when it has no letter with a case.
fn case_of(text: &str) -> Option<Case> {
    if text == text.to_lowercase() && text == text.to_uppercase() {
        return None;
    }
    let inner = &text[word_span(text)?];
    Some(if inner.contains('_') {
        if inner == inner.to_uppercase() { Case::Screaming } else { Case::Snake }
    } else if inner.contains(is_separator) {
        Case::Kebab
    } else if inner.starts_with(char::is_uppercase) {
        Case::Pascal
    } else {
        Case::Camel
    })
}

fn written(text: &str, case: Case) -> String {
    let words = words(text);
    let lower = |w: &String| w.chars().flat_map(char::to_lowercase).collect::<String>();
    // A name without a small letter (`MAX_VALUE`) has no acronyms to keep.
    let spelled = |w: &String| if text.contains(char::is_lowercase) { w.clone() } else { w.to_lowercase() };
    let capital = |w: String| {
        let mut chars = w.chars();
        chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
    };
    match case {
        Case::Snake => words.iter().map(lower).collect::<Vec<_>>().join("_"),
        Case::Kebab => words.iter().map(lower).collect::<Vec<_>>().join("-"),
        Case::Screaming => words.iter().map(|w| w.to_uppercase()).collect::<Vec<_>>().join("_"),
        Case::Camel => {
            words.iter().enumerate().map(|(i, w)| if i == 0 { w.to_lowercase() } else { capital(spelled(w)) }).collect()
        }
        Case::Pascal => words.iter().map(|w| capital(spelled(w))).collect(),
    }
}

/// `text` in the next style that is on and writes it differently.
pub fn next(text: &str, on: &CycleCaseSettings) -> Option<String> {
    let current = case_of(text)?;
    // One word has three spellings, not five: name → Name → NAME.
    let single = words(text).len() == 1 && !text.contains(is_separator);
    let all: &[Case] = if single {
        &[Case::Camel, Case::Pascal, Case::Screaming, Case::Snake]
    } else {
        &[Case::Snake, Case::Screaming, Case::Kebab, Case::Camel, Case::Pascal]
    };
    let enabled = |case: Case| match case {
        Case::Snake => on.snake,
        Case::Screaming => on.screaming,
        Case::Kebab => on.kebab,
        Case::Camel => on.camel,
        Case::Pascal => on.pascal,
    };
    // The style the name is written in stays the starting point even when it is off.
    let order: Vec<Case> = all.iter().copied().filter(|c| *c == current || enabled(*c)).collect();
    let start = order.iter().position(|c| *c == current).unwrap_or(0);
    (1..=order.len()).map(|step| written(text, order[(start + step) % order.len()])).find(|new| new != text)
}

/// Cycles the name at each caret, which stays selected, and each selection.
pub fn cycle(t: &str, sels: &[Sel], on: &CycleCaseSettings) -> Option<Out> {
    let name = |c: char| c.is_alphanumeric() || is_mark(c) || matches!(c, '_' | '$' | '-');
    let edit = |r: Range<usize>| {
        let span = word_span(&t[r.clone()])?;
        let span = r.start + span.start..r.start + span.end;
        Some((span.clone(), next(&t[span], on)?))
    };
    let at_caret = |at: usize| {
        let from = at - t[..at].chars().rev().take_while(|c| name(*c)).map(char::len_utf8).sum::<usize>();
        let to = at + t[at..].chars().take_while(|c| name(*c)).map(char::len_utf8).sum::<usize>();
        edit(from..to).map_or(Sel::caret(at), |(r, _)| Sel { anchor: r.start, head: r.end })
    };
    let mut targets: Vec<Sel> = sels.iter().map(|s| if s.empty() { at_caret(s.head) } else { *s }).collect();
    targets.sort_by_key(|s| s.range().start);
    // Two carets in one name, or a selection inside a caret's name, are one target.
    targets.dedup_by(|b, a| {
        let (ra, rb) = (a.range(), b.range());
        let same = rb.start < ra.end || ra == rb;
        if same {
            *a = Sel { anchor: ra.start, head: ra.end.max(rb.end) };
        }
        same
    });
    let (mut edits, mut out, mut shift) = (Vec::new(), Vec::new(), 0isize);
    for s in targets {
        let start = s.range().start as isize + shift;
        if let Some((r, new)) = edit(s.range()).filter(|_| !s.empty()) {
            shift += new.len() as isize - r.len() as isize;
            edits.push((r, new));
        }
        let end = s.range().end as isize + shift;
        let (a, b) = (start as usize, end as usize);
        out.push(if s.head < s.anchor { Sel { anchor: b, head: a } } else { Sel { anchor: a, head: b } });
    }
    (!edits.is_empty()).then_some(Out { edits, sels: out })
}

#[cfg(test)]
mod tests {
    use super::{Case, Sel, case_of, cycle, next, word_span, words};
    use ide_core::editor_settings::CycleCaseSettings;

    const ALL: CycleCaseSettings =
        CycleCaseSettings { snake: true, screaming: true, kebab: true, camel: true, pascal: true };

    fn go(text: &str) -> String {
        next(text, &ALL).unwrap_or_default()
    }

    #[test]
    fn a_name_is_read_in_its_style_and_words() {
        for (text, case) in [
            ("my_var_name", Case::Snake),
            ("MY_VAR_NAME", Case::Screaming),
            ("my-var-name", Case::Kebab),
            ("myVarName", Case::Camel),
            ("MyVarName", Case::Pascal),
            ("user name", Case::Kebab),
            ("FOO_1", Case::Screaming),
        ] {
            assert_eq!(case_of(text), Some(case), "{text}");
        }
        for text in ["2024", "", "变量"] {
            assert_eq!(case_of(text), None);
            assert_eq!(next(text, &ALL), None);
        }
        assert_eq!(words("myHTTPServer2_v2"), ["my", "HTTP", "Server2", "v2"]);
        assert_eq!(words("user  name.is_mine-here"), ["user", "name", "is", "mine", "here"]);
        assert!(words("--").is_empty());
        assert_eq!(word_span("  user name \n"), Some(2..11));
        assert_eq!(word_span(" -- "), None);
        assert_eq!(word_span(" le cafe\u{301}."), Some(1..10));
    }

    #[test]
    fn a_name_goes_through_the_styles() {
        for walk in [
            &["my_var_name", "MY_VAR_NAME", "my-var-name", "myVarName", "MyVarName", "my_var_name"][..],
            // One word has three spellings.
            &["name", "Name", "NAME", "name"],
            // A word that starts with a digit is the same in camelCase and PascalCase.
            &["2nd place", "2ndPlace", "2nd_place"],
            &["user.name", "userName"],
            &["User  Name", "userName"],
            &["parseHTTPResponse", "ParseHTTPResponse", "parse_http_response"],
            &["XMLHttpRequest", "xml_http_request"],
            &["v2Api", "V2Api"],
            &["grüße", "Grüße", "GRÜSSE"],
            &["cafe\u{301}AuLait", "Cafe\u{301}AuLait", "cafe\u{301}_au_lait", "CAFE\u{301}_AU_LAIT"],
            &["foo_\u{301}bar", "FOO_\u{301}BAR"],
        ] {
            for pair in walk.windows(2) {
                assert_eq!(go(pair[0]), pair[1]);
            }
        }
    }

    #[test]
    fn only_the_styles_that_are_on_are_used() {
        let camel_snake = CycleCaseSettings { screaming: false, kebab: false, pascal: false, ..ALL };
        for (from, to) in [
            ("myVarName", "my_var_name"),
            ("my_var_name", "myVarName"),
            ("my-var-name", "myVarName"),
            ("MyVarName", "my_var_name"),
        ] {
            assert_eq!(next(from, &camel_snake).as_deref(), Some(to));
        }
        assert_eq!(next("name", &CycleCaseSettings { pascal: false, screaming: false, ..ALL }), None);
        let no_kebab = CycleCaseSettings { kebab: false, ..ALL };
        assert_eq!(next("MY_VAR_NAME", &no_kebab).as_deref(), Some("myVarName"));
        assert_eq!(next("ΟΔΟΣ_ΚΑΛΟΣ", &no_kebab).as_deref(), Some("οδοςΚαλος"));
        let humps = CycleCaseSettings { snake: false, screaming: false, kebab: false, ..ALL };
        assert_eq!(next("parseHTTP", &humps).as_deref(), Some("ParseHTTP"));
        assert_eq!(next("XMLHttpRequest", &humps).as_deref(), Some("xmlHttpRequest"));
    }

    /// `|` is a caret, `[…]` a selection.
    fn cycled(marked: &str) -> Option<String> {
        let (mut text, mut sels, mut open) = (String::new(), Vec::new(), 0);
        for c in marked.chars() {
            match c {
                '|' => sels.push(Sel::caret(text.len())),
                '[' => open = text.len(),
                ']' => sels.push(Sel { anchor: open, head: text.len() }),
                _ => text.push(c),
            }
        }
        let out = cycle(&text, &sels, &ALL)?;
        for (r, new) in out.edits.iter().rev() {
            text.replace_range(r.clone(), new);
        }
        for s in out.sels.iter().rev() {
            if s.empty() {
                text.insert(s.head, '|');
            } else {
                text.insert(s.range().end, ']');
                text.insert(s.range().start, '[');
            }
        }
        Some(text)
    }

    #[test]
    fn the_names_at_the_carets_and_the_selections_change() {
        for (from, to) in [
            ("int myVar|Name = 1;", "int [MyVarName] = 1;"),
            ("let my_var| = 1;", "let [MY_VAR] = 1;"),
            ("const [SOME_VALUE] = 1;", "const [some-value] = 1;"),
            ("<div data-some-|attribute>", "<div [dataSomeAttribute]>"),
            ("let n = a - b|;", "let n = a - [B];"),
            ("f|oo|_bar a|-name", "[FOO_BAR] [aName]"),
            ("[fo]o_b|ar", "[FOO_BAR]"),
            ("[fooBar] [foo_bar]", "[FooBar] [FOO_BAR]"),
            ("x = [ user name ] + 1;", "x = [ userName ] + 1;"),
        ] {
            assert_eq!(cycled(from).as_deref(), Some(to), "{from}");
        }
        assert_eq!(cycled("let a = 2|0;"), None);
    }
}
