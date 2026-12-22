//! The words that differ between the two versions of a change.

use super::Hunk;
use similar::{Algorithm, DiffOp, capture_diff_slices_deadline};
use std::ops::Range;
use std::time::{Duration, Instant};

/// A change with a longer side is shown without word marks.
const MAX_LENGTH: usize = 100_000;
const DEADLINE: Duration = Duration::from_millis(200);

/// Runs of letters, digits and `_`, runs of blanks, and every other character on its own.
fn tokens(text: &str) -> Vec<Range<usize>> {
    let class = |c: char| match c {
        c if c.is_alphanumeric() || c == '_' => 0,
        ' ' | '\t' => 1,
        _ => 2,
    };
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut last = 2;
    for (at, c) in text.char_indices() {
        let (kind, end) = (class(c), at + c.len_utf8());
        match out.last_mut() {
            Some(token) if kind != 2 && kind == last => token.end = end,
            _ => out.push(at..end),
        }
        last = kind;
    }
    out
}

/// The byte ranges of the old and of the new text that were replaced, removed or added. Nothing when the two have no
/// word in common: marking all of it would say no more than the colour of the lines does.
pub fn changed_words(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let mut out = (Vec::new(), Vec::new());
    if old.len() > MAX_LENGTH || new.len() > MAX_LENGTH {
        return out;
    }
    let (a, b) = (tokens(old), tokens(new));
    let words =
        |text: &str, tokens: &[Range<usize>]| tokens.iter().map(|t| text[t.clone()].to_owned()).collect::<Vec<_>>();
    let until = Some(Instant::now() + DEADLINE);
    let ops = capture_diff_slices_deadline(Algorithm::Myers, &words(old, &a), &words(new, &b), until);
    let common = ops.iter().any(|op| {
        matches!(op, DiffOp::Equal { .. })
            && a[op.old_range()].iter().any(|t| old[t.clone()].contains(|c: char| c.is_alphanumeric()))
    });
    if !common {
        return out;
    }
    for op in ops.iter().filter(|op| !matches!(op, DiffOp::Equal { .. })) {
        let span = |tokens: &[Range<usize>], r: Range<usize>| {
            (!r.is_empty()).then(|| tokens[r.start].start..tokens[r.end - 1].end)
        };
        out.0.extend(span(&a, op.old_range()));
        out.1.extend(span(&b, op.new_range()));
    }
    out
}

/// [`changed_words`] of every change that has lines on both sides, as ranges of the whole texts; with
/// `ignore_whitespace` a range of blanks alone is no difference.
pub(super) fn of_hunks(
    old: &str,
    new: &str,
    hunks: &[Hunk],
    ignore_whitespace: bool,
) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (os, ns) = (super::panes::starts(old), super::panes::starts(new));
    let mut out = (Vec::new(), Vec::new());
    for h in hunks.iter().filter(|h| !h.old.is_empty() && !h.new.is_empty()) {
        let (a, b) = (super::panes::span(&os, &h.old), super::panes::span(&ns, &h.new));
        let (left, right) = changed_words(&old[a.clone()], &new[b.clone()]);
        let shift = |text: &str, base: usize, found: Vec<Range<usize>>, out: &mut Vec<Range<usize>>| {
            let moved = found.into_iter().map(|r| base + r.start..base + r.end);
            out.extend(moved.filter(|r| !ignore_whitespace || !text[r.clone()].trim().is_empty()));
        };
        shift(old, a.start, left, &mut out.0);
        shift(new, b.start, right, &mut out.1);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::hunk_ranges;
    use super::*;

    #[test]
    fn only_the_words_that_differ_are_marked_on_each_side() {
        let (old, new) = ("let total = price * 2;\n", "let sum = price * 20 + 1;\n");
        let (a, b) = changed_words(old, new);
        let text = |s: &str, r: Vec<Range<usize>>| r.into_iter().map(|r| s[r].to_owned()).collect::<Vec<_>>();
        assert_eq!(text(old, a), ["total", "2"]);
        assert_eq!(text(new, b), ["sum", "20 + 1"]);
        assert_eq!(changed_words("alpha\n", "beta\n"), (vec![], vec![]), "nothing in common");
    }

    #[test]
    fn ranges_count_from_the_start_of_the_file_and_blanks_can_be_ignored() {
        let (old, new) = ("top\nключ = one\nend\n", "top\nключ  = two\nend\n");
        let hunks = hunk_ranges(old, new, false);
        let text = |s: &str, r: &[Range<usize>]| r.iter().map(|r| s[r.clone()].to_owned()).collect::<Vec<_>>();
        let (a, b) = of_hunks(old, new, &hunks, false);
        assert_eq!((text(old, &a), text(new, &b)), (vec![" ".into(), "one".into()], vec!["  ".into(), "two".into()]));
        let (a, b) = of_hunks(old, new, &hunks, true);
        assert_eq!((text(old, &a), text(new, &b)), (vec!["one".to_owned()], vec!["two".to_owned()]));
    }
}
