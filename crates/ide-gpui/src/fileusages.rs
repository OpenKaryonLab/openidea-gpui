//! Find Usages in File (Ctrl+F7): selects the first usage of the symbol at the caret in the open file; Find Next and
//! Find Previous then step through the usages. Text that is no symbol is searched for as it is.

use crate::editor::DocView;
use crate::lsp;
use crate::prompt::Level;
use gpui_kit::*;
use std::ops::Range;

actions!(find, [FindUsagesInFile]);

/// The usages found, for the text they were found in.
pub(crate) struct Usages {
    ranges: Vec<Range<usize>>,
    edits: u64,
}

/// Java identifier characters, near enough: `$` is one in the languages that allow it in names.
fn in_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

/// The identifier around `at`.
fn word_at(text: &str, at: usize) -> Range<usize> {
    let back = |t: &str| t.chars().rev().take_while(|c| in_word(*c)).map(char::len_utf8).sum::<usize>();
    let ahead = |t: &str| t.chars().take_while(|c| in_word(*c)).map(char::len_utf8).sum::<usize>();
    at - back(&text[..at])..at + ahead(&text[at..])
}

/// Every occurrence of `term`: whole words when it is a word, else wherever it stands.
fn occurrences(text: &str, term: &str) -> Vec<Range<usize>> {
    let word = term.chars().all(in_word);
    let whole = |r: &Range<usize>| !word || !text[..r.start].ends_with(in_word) && !text[r.end..].starts_with(in_word);
    text.match_indices(term).map(|(i, m)| i..i + m.len()).filter(whole).collect()
}

fn show(view: &mut DocView, ranges: Vec<Range<usize>>, first: usize, cx: &mut Context<DocView>) {
    let text = match ranges.len() {
        1 => crate::locale::text("1 usage in file").to_string(),
        n => crate::locale::message("{count} usages in file", "count", &n.to_string()),
    };
    let range = ranges[first].clone();
    view.state.update(cx, |s, cx| s.set_selected_range(range, cx));
    view.usages = Some(Usages { ranges, edits: view.edits });
    view.say(Level::Info, text, cx);
}

pub(crate) fn find(view: &mut DocView, cx: &mut Context<DocView>) {
    view.usages = None;
    let (rope, sel) = {
        let s = view.state.read(cx);
        (s.text().clone(), s.selected_range())
    };
    let text = rope.to_string();
    let range = if sel.is_empty() { word_at(&text, sel.start) } else { sel.clone() };
    let term = text[range.clone()].to_owned();
    let none = |view: &mut DocView, cx: &mut Context<DocView>| {
        view.say(Level::Info, crate::locale::text("No usages found in file").to_string(), cx);
    };
    if term.trim().is_empty() {
        return none(view, cx);
    }
    // A selection such as `a + b` is text to find, not a symbol.
    let symbol = term.chars().all(in_word);
    let Some(provider) = view.provider.clone().filter(|_| symbol) else {
        return search(view, &text, &term, range.start, cx);
    };
    let pos = lsp::pos_at(&rope, if sel.is_empty() { sel.start } else { range.start });
    let edits = view.edits;
    let task = provider.ask(&provider.action, rope.len(), cx, move |host, w, _, doc| async move {
        ide_host::ops::lsp::lsp_document_highlights(&host, &w, doc, pos).await
    });
    cx.spawn(async move |this, cx| {
        let found = task.await.unwrap_or_default();
        this.update(cx, |view, cx| {
            if view.edits != edits || view.state.read(cx).selected_range() != sel {
                return;
            }
            let mut ranges: Vec<Range<usize>> = found
                .into_iter()
                .map(|h| lsp::offset_of(&rope, h.range.start)..lsp::offset_of(&rope, h.range.end))
                .filter(|r| !r.is_empty())
                .collect();
            ranges.sort_by_key(|r| (r.start, r.end));
            ranges.dedup();
            // Without a server, or where it knows no symbol.
            if ranges.is_empty() {
                return search(view, &text, &term, range.start, cx);
            }
            show(view, ranges, 0, cx);
        })
        .ok();
    })
    .detach();
}

fn search(view: &mut DocView, text: &str, term: &str, at: usize, cx: &mut Context<DocView>) {
    let ranges = occurrences(text, term);
    let Some(first) = ranges.iter().position(|r| r.end > at) else {
        return view.say(Level::Info, crate::locale::text("No usages found in file").to_string(), cx);
    };
    show(view, ranges, first, cx);
}

/// Find Next / Find Previous among the usages, around the ends of the file; false once the text or the selection
/// is another one.
pub(crate) fn step(view: &mut DocView, forward: bool, cx: &mut Context<DocView>) -> bool {
    let sel = view.state.read(cx).selected_range();
    let edits = view.edits;
    let Some(usages) = view.usages.as_ref().filter(|u| u.edits == edits && !view.find.open) else { return false };
    let Some(at) = usages.ranges.iter().position(|r| *r == sel) else { return false };
    let len = usages.ranges.len();
    let range = usages.ranges[(at + if forward { 1 } else { len - 1 }) % len].clone();
    view.state.update(cx, |s, cx| s.set_selected_range(range, cx));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_word_is_found_whole_and_other_text_anywhere() {
        let text = "a ab a_b a.a $a a+b za+b";
        assert_eq!(occurrences(text, "a"), [0..1, 9..10, 11..12, 16..17]);
        assert_eq!(occurrences(text, "a+b"), [16..19, 21..24]);
        assert_eq!(&text[word_at(text, 3)], "ab");
        assert!(word_at("a  b", 2).is_empty());
    }
}
