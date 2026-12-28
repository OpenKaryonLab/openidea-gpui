//! Caret moves with options in Settings › Editor: "When moving by words" and "End on blank line moves caret to indent
//! position".

use crate::actions::{Out, Sel, apply, selections, set_selections, smart};
use crate::editor::DocView;
use gpui_kit::{Context, Window};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// Whether a move in a direction stops at the starts and at the ends of words, for the setting `wordMoveStops`.
fn stops(setting: &str, forward: bool) -> (bool, bool) {
    match setting {
        "both" => (true, true),
        "start" => (true, false),
        "end" => (false, true),
        // The next word's start forward, the previous word's end back.
        "neighbor" => (forward, !forward),
        _ => (!forward, forward),
    }
}

/// The nearest stop after (`forward`) or before `at`, else the end or the start of the text.
fn word_stop(text: &str, at: usize, forward: bool, (starts, ends): (bool, bool)) -> usize {
    let pick = |(from, word): (usize, &str)| {
        let to = from + word.len();
        let near = if forward { [(starts, from), (ends, to)] } else { [(ends, to), (starts, from)] };
        near.into_iter().find(|(on, p)| *on && if forward { *p > at } else { *p < at }).map(|(_, p)| p)
    };
    let mut words = text.split_word_bound_indices().filter(|(_, w)| !w.trim().is_empty());
    if forward {
        let skipped = words.by_ref().skip_while(|(i, w)| i + w.len() <= at);
        return { skipped }.find_map(pick).unwrap_or(text.len());
    }
    // `split_word_bound_indices` is as slow from the end.
    let before: Vec<_> = words.take_while(|(i, _)| *i < at).collect();
    before.into_iter().rev().find_map(pick).unwrap_or(0)
}

/// Move Caret to Next / Previous Word, extending the selection with `select`; false when the editor's own moves do.
/// `different` goes by "CamelHumps" words while the setting is off, and by whole words while it is on.
pub(crate) fn by_word(
    view: &mut DocView,
    forward: bool,
    select: bool,
    different: bool,
    cx: &mut Context<DocView>,
) -> bool {
    let (setting, camel) = smart(view, |s| (s.editor.general.word_move_stops.clone(), s.editor.smart_keys.camel_humps));
    let camel = camel != different;
    if !camel && !different && !matches!(setting.as_str(), "neighbor" | "start" | "end" | "both") {
        return false;
    }
    let stops = stops(&setting, forward);
    view.state.update(cx, |s, cx| {
        let text = s.text().to_string();
        let moved = |sel: &Sel| {
            let head = match (camel, sel.range()) {
                (true, r) if !select && !r.is_empty() => {
                    if forward {
                        r.end
                    } else {
                        r.start
                    }
                }
                (true, _) => crate::humps::stop(&text, sel.head, forward, stops),
                (false, _) => word_stop(&text, sel.head, forward, stops),
            };
            Sel { anchor: if select { sel.anchor } else { head }, head }
        };
        let list: Vec<Sel> = selections(s).iter().map(moved).collect();
        set_selections(s, &list, cx);
    });
    true
}

/// Delete to Word Start / End; false when the editor's own delete does. `different` as in [`by_word`].
pub(crate) fn delete_word(
    view: &mut DocView,
    forward: bool,
    different: bool,
    window: &mut Window,
    cx: &mut Context<DocView>,
) -> bool {
    let camel = smart(view, |s| s.editor.smart_keys.camel_humps) != different;
    if view.read_only || !camel && !different {
        return false;
    }
    view.state.clone().update(cx, |s, cx| {
        let out = crate::humps::delete(&s.text().to_string(), &selections(s), forward, camel);
        if let Some(out) = out {
            apply(s, out, window, cx);
        }
    });
    true
}

/// End on a blank line indents it as Enter would have; false when it only moves the caret.
pub(crate) fn end(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> bool {
    let vim_moves = matches!(crate::vim::mode(cx), Some(mode) if mode != crate::vim::engine::Mode::Insert);
    if view.read_only || vim_moves || !smart(view, |s| s.editor.smart_keys.end_on_blank_line) {
        return false;
    }
    view.state.clone().update(cx, |s, cx| {
        let text = s.text().to_string();
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for sel in selections(s) {
            let start = text[..sel.head].rfind('\n').map_or(0, |i| i + 1);
            let end = text[start..].find('\n').map_or(text.len(), |i| start + i);
            let line = &text[start..end];
            let above = text[..start].trim_end().len();
            if sel.anchor != sel.head || above == 0 || !line.trim().is_empty() || !crate::lsp::in_code(s, start) {
                return false;
            }
            let indent = s.indent_of_next_line_at(above);
            if indent.len() <= line.len() {
                return false;
            }
            edits.push((start..end, indent));
        }
        let mut added = 0;
        let mut sels = Vec::new();
        for (range, indent) in &edits {
            sels.push(Sel::caret(range.start + added + indent.len()));
            added += indent.len() - range.len();
        }
        apply(s, Out { edits, sels }, window, cx);
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_move_stops_where_the_setting_says() {
        let walk = |setting: &str, forward: bool| {
            let text = "one  (two)\n  six";
            let mut at = if forward { 0 } else { text.len() };
            let mut out = Vec::new();
            while at != if forward { text.len() } else { 0 } {
                at = word_stop(text, at, forward, stops(setting, forward));
                out.push(at);
            }
            out
        };
        assert_eq!(walk("current", true), [3, 6, 9, 10, 16]);
        assert_eq!(walk("neighbor", true), [5, 6, 9, 13, 16]);
        assert_eq!(walk("both", true), [3, 5, 6, 9, 10, 13, 16]);
        assert_eq!(walk("neighbor", false), [10, 9, 6, 3, 0]);
        assert_eq!(walk("start", false), [13, 9, 6, 5, 0]);
        assert_eq!(walk("end", false), [10, 9, 6, 3, 0]);
    }
}
