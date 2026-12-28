//! "CamelHumps" words: `parseHTMLDocument` stops at parse|HTML|Document, `snake_case_name` at snake_|case_|name; digits
//! are humps of their own. Positions are byte offsets into the text.

use crate::actions::{Out, Sel};
use crate::identcase::is_mark;
use std::ops::Range;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Upper,
    Lower,
    Digit,
    Under,
    Space,
    Punct,
}

/// The kind of the character before `at`; a combining mark has the kind of its letter, on a space it is punctuation.
fn before(line: &str, at: usize) -> Option<Kind> {
    let mut chars = line[..at].chars().rev();
    let first = chars.next()?;
    let base = if is_mark(first) { chars.find(|c| !is_mark(*c)).unwrap_or(first) } else { first };
    Some(match base {
        '_' | '$' => Kind::Under,
        c if c.is_whitespace() && is_mark(first) => Kind::Punct,
        c if c.is_whitespace() => Kind::Space,
        c if c.is_uppercase() => Kind::Upper,
        c if is_mark(c) => Kind::Punct,
        c if c.is_alphabetic() => Kind::Lower,
        c if c.is_numeric() => Kind::Digit,
        _ => Kind::Punct,
    })
}

fn after(line: &str, at: usize) -> Option<Kind> {
    let c = line[at..].chars().next()?;
    before(line, at + c.len_utf8())
}

fn is_boundary(line: &str, at: usize) -> bool {
    let (Some(a), Some(b)) = (before(line, at), after(line, at)) else { return true };
    let wordy = |k| matches!(k, Kind::Upper | Kind::Lower | Kind::Digit);
    if a != b {
        // `Name` is one hump, and `snake_` keeps its underscore.
        return !(a == Kind::Upper && b == Kind::Lower || wordy(a) && b == Kind::Under);
    }
    // `HTMLParser`: the last capital starts the next hump.
    let mut rest = line[at..].char_indices();
    if a != Kind::Upper || rest.next().is_none_or(|(_, c)| is_mark(c)) {
        return false;
    }
    rest.find(|(_, c)| !is_mark(*c)).is_some_and(|(i, _)| after(line, at + i) == Some(Kind::Lower))
}

fn line_of(text: &str, at: usize) -> Range<usize> {
    text[..at].rfind('\n').map_or(0, |i| i + 1)..text[at..].find('\n').map_or(text.len(), |i| at + i)
}

/// Where a move by hump from `at` stops, at the starts and at the ends of humps; it also stops at line breaks.
pub fn stop(text: &str, at: usize, forward: bool, (starts, ends): (bool, bool)) -> usize {
    let line = line_of(text, at);
    let (from, line_text) = (at - line.start, &text[line.clone()]);
    if forward && at == line.end {
        return (at + 1).min(text.len());
    }
    if !forward && at == line.start {
        return at.saturating_sub(1);
    }
    let stops = |i: usize| {
        is_boundary(line_text, i)
            && (starts && after(line_text, i) != Some(Kind::Space) || ends && before(line_text, i) != Some(Kind::Space))
    };
    let mut places = line_text.char_indices().map(|(i, _)| i);
    line.start
        + if forward {
            places.find(|i| *i > from && stops(*i)).unwrap_or(line_text.len())
        } else {
            places.rev().find(|i| *i < from && stops(*i)).unwrap_or(0)
        }
}

/// The length of the characters at one end of a text that are `f`.
fn run(chars: impl Iterator<Item = (usize, Option<Kind>)>, f: impl Fn(Option<Kind>) -> bool) -> usize {
    chars.take_while(|(_, k)| f(*k)).map(|(len, _)| len).sum()
}

/// The start of the word before `at`: the whitespace, then a run of word characters or of punctuation.
fn word_start(text: &str, at: usize) -> usize {
    let line = line_of(text, at);
    if at == line.start {
        return at.saturating_sub(1);
    }
    let line_text = &text[line.clone()];
    let kinds = |to: usize| {
        line_text[..to].char_indices().rev().map(|(i, c)| (c.len_utf8(), before(line_text, i + c.len_utf8())))
    };
    let to = at - line.start;
    let to = to - run(kinds(to), |k| k == Some(Kind::Space));
    let punct = before(line_text, to) == Some(Kind::Punct);
    line.start + to - run(kinds(to), |k| k != Some(Kind::Space) && (k == Some(Kind::Punct)) == punct)
}

/// The end of the word after `at`. Outside macOS the whitespace before it is a stop of its own, as for Ctrl+Delete.
fn word_end(text: &str, at: usize) -> usize {
    let line = line_of(text, at);
    if at == line.end {
        return (at + 1).min(text.len());
    }
    let line_text = &text[line.clone()];
    let kinds =
        |from: usize| line_text[from..].char_indices().map(move |(i, c)| (c.len_utf8(), after(line_text, from + i)));
    let from = at - line.start;
    let blank = run(kinds(from), |k| k == Some(Kind::Space));
    if blank > 0 && !cfg!(target_os = "macos") {
        return at + blank;
    }
    let from = from + blank;
    let punct = after(line_text, from) == Some(Kind::Punct);
    line.start + from + run(kinds(from), |k| k != Some(Kind::Space) && (k == Some(Kind::Punct)) == punct)
}

/// Deletes the selections, and from each caret to the next (`forward`) or previous hump, or word without `camel`.
pub fn delete(text: &str, sels: &[Sel], forward: bool, camel: bool) -> Option<Out> {
    let target = |at: usize| match (forward, camel) {
        (true, true) => stop(text, at, true, (false, true)),
        (false, true) => stop(text, at, false, (true, false)),
        (true, false) => word_end(text, at),
        (false, false) => word_start(text, at),
    };
    let range = |s: &Sel| {
        let to = if s.empty() { target(s.head) } else { s.anchor };
        s.head.min(to)..s.head.max(to)
    };
    let mut ranges: Vec<Range<usize>> = sels.iter().map(range).collect();
    ranges.sort_by_key(|r| r.start);
    ranges.dedup_by(|b, a| {
        let same = b.start <= a.end;
        if same {
            a.end = a.end.max(b.end);
        }
        same
    });
    let mut removed = 0;
    let mut out = Vec::new();
    for r in &ranges {
        out.push(Sel::caret(r.start - removed));
        removed += r.len();
    }
    (removed > 0).then(|| Out { edits: ranges.into_iter().map(|r| (r, String::new())).collect(), sels: out })
}

#[cfg(test)]
mod tests {
    use super::{Sel, delete, stop, word_end, word_start};

    /// `text` with a `^` at every stop.
    fn stops(text: &str, forward: bool, setting: (bool, bool)) -> String {
        let mut at = if forward { 0 } else { text.len() };
        let mut seen = Vec::new();
        loop {
            let next = stop(text, at, forward, setting);
            if next == at {
                break;
            }
            seen.push(next);
            at = next;
        }
        seen.sort_unstable();
        let mut out = text.to_owned();
        seen.iter().rev().for_each(|i| out.insert(*i, '^'));
        out
    }

    #[test]
    fn moves_stop_at_humps() {
        let right = |t: &str| stops(t, true, (false, true));
        let left = |t: &str| stops(t, false, (true, false));
        for text in [
            "parse^HTML^Document^",
            "snake_^case_^name^",
            "foo^.^bar^Baz^(^x^)^",
            "  value^2^Go^",
            "foo^ 𠮷野^",
            "𝐀^𝐀𝐚^",
            "a^𝟙^b^",
            "cafe\u{301}^Name^",
            "my^E\u{301}cole^",
            "HTTP^E\u{301}cole^",
            "HTTE\u{301}^Page^",
            "\u{939}\u{93f}\u{928}\u{94d}\u{926}\u{940}^ a^",
            "a^\u{2764}\u{fe0f}^b^",
            "foo^ \u{301}^bar^",
        ] {
            assert_eq!(right(&text.replace('^', "")), text);
        }
        for text in ["^parse^HTML^Document", "^foo ^𠮷野", "^𝐀^𝐀𝐚", "^cafe\u{301}^Name", "^my^E\u{301}cole"]
        {
            assert_eq!(left(&text.replace('^', "")), text);
        }
    }

    #[test]
    fn the_word_stops_of_the_settings_apply_to_humps() {
        for (setting, forward, text) in [
            ((false, true), true, "get^HTML^Name^ snake_^case^"),
            ((true, false), true, "get^HTML^Name ^snake_^case^"),
            ((true, true), true, "get^HTML^Name^ ^snake_^case^"),
            ((true, false), false, "^get^HTML^Name ^snake_^case"),
            ((false, true), false, "^get^HTML^Name^ snake_^case"),
            ((true, true), false, "^get^HTML^Name^ ^snake_^case"),
            ((true, false), true, "a ^b ^\n^\n^  ^c ^d^"),
        ] {
            assert_eq!(stops(&text.replace('^', ""), forward, setting), text);
        }
    }

    #[test]
    fn a_word_is_deleted_whole_or_by_hump() {
        assert_eq!(word_start("foo 吉野", 10), 4);
        assert_eq!(word_start("a.😀", 6), 1);
        assert_eq!(word_start("un cafe\u{301}s", 10), 3);
        assert_eq!(word_end("cafe\u{301}s un", 0), 7);
        let gone = |text: &str, at: usize, forward: bool, camel: bool| {
            let mut text = text.to_owned();
            let out = delete(&text, &[Sel::caret(at)], forward, camel).unwrap();
            out.edits.iter().rev().for_each(|(r, _)| text.replace_range(r.clone(), ""));
            (text, out.sels[0].head)
        };
        assert_eq!(gone("fooBar baz", 0, true, true), ("Bar baz".into(), 0));
        assert_eq!(gone("fooBar baz", 6, false, true), ("foo baz".into(), 3));
        assert_eq!(gone("fooBar baz", 0, true, false), (" baz".into(), 0));
        assert_eq!(gone("fooBar baz", 10, false, false), ("fooBar ".into(), 7));
        assert_eq!(gone("a\nb", 1, true, true), ("ab".into(), 1));
        assert_eq!(gone("a\nb", 2, false, false), ("ab".into(), 1));
        assert!(delete("ab", &[Sel::caret(2)], true, true).is_none());
        let two = delete("fooBar", &[Sel::caret(3), Sel::caret(6)], false, true).unwrap();
        assert_eq!(two.edits, [(0..6, String::new())]);
        assert_eq!(two.sels, [Sel::caret(0)]);
    }
}
