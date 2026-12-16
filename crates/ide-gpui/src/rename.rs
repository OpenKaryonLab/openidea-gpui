//! Rename in place (`editor/lsp/inplaceRename.ts`, `rename.ts`): the name is edited in the editor, its other occurrences
//! in the file follow as you type. Enter or Tab (or leaving the name) renames through the language server, Escape puts
//! the old name back, shift-F6 again opens the dialog. The live edits stay out of the undo history and the old text is
//! put back before the server renames, so the project-wide rename is one undoable edit computed against the original text.

use crate::editor::DocView;
use crate::prompt::Level;
use crate::theme;
use gpui_kit::component::input::{RangeDecoration, RangeDecorationCollection, RangeDecorationStyle};
use gpui_kit::*;
use std::ops::Range;

pub struct Session {
    pub primary: Range<usize>,
    pub others: Vec<Range<usize>>,
    pub old: String,
    leave: bool,
    painted: Option<(Range<usize>, Vec<Range<usize>>)>,
}

pub fn new_marks(state: &Entity<gpui_kit::component::input::EditorState>, cx: &mut App) -> RangeDecorationCollection {
    state.update(cx, |s, cx| s.create_range_decorations_collection(Vec::new(), cx))
}

/// CodeMirror's `mapPos` for a replacement of `start..old_end` by `new_len` bytes; `after` keeps a position at an
/// insertion point behind the inserted text.
pub fn map_pos(pos: usize, start: usize, old_end: usize, new_end: usize, after: bool) -> usize {
    if pos < start || (pos == start && (start != old_end || !after)) {
        pos
    } else if pos >= old_end {
        pos - old_end + new_end
    } else if after {
        new_end
    } else {
        start
    }
}

/// A span through an edit; the edges grow when text is typed at them.
pub fn map_span(r: &Range<usize>, start: usize, old_end: usize, new_end: usize) -> Range<usize> {
    map_pos(r.start, start, old_end, new_end, false)..map_pos(r.end, start, old_end, new_end, true)
}

/// Occurrence spans other than `primary`, sorted, without overlaps, that spell `name`.
pub fn linked_spans(mut spans: Vec<Range<usize>>, primary: &Range<usize>, text: &str, name: &str) -> Vec<Range<usize>> {
    spans.sort_by_key(|s| s.start);
    let mut out: Vec<Range<usize>> = Vec::new();
    for s in spans {
        if s.end > primary.start && s.start < primary.end || s.start >= s.end || text.get(s.clone()) != Some(name) {
            continue;
        }
        if out.last().is_some_and(|l| s.start < l.end) {
            continue;
        }
        out.push(s);
    }
    out
}

enum Found {
    Dialog,
    Cannot,
    /// A pytest fixture that is not renamed, and why.
    Refused(String),
    Session(ide_core::Range, Vec<ide_core::Range>),
}

pub fn start(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    if view.rename.is_some() {
        let typed = end(view, window, cx);
        view.rename_dialog(typed.unwrap_or_default(), window, cx);
        return;
    }
    if view.read_only {
        view.say(Level::Info, "The file is read-only".into(), cx);
        return;
    }
    let rev = view.decor.rev;
    let python = view.language == "python";
    view.ask(
        move |host, w, _, doc, pos| async move {
            let fixture = match python {
                true => crate::python::fixture_rename_target(&host, &w, doc, pos).await,
                false => None,
            };
            let range = match fixture {
                Some(Ok(range)) => range,
                Some(Err(why)) => return Ok(Found::Refused(why)),
                None => match ide_host::ops::lsp::lsp_prepare_rename(&host, &w, doc, pos).await {
                    Ok(Some(range)) => range,
                    Ok(None) => return Ok(Found::Cannot),
                    Err(_) => return Ok(Found::Dialog),
                },
            };
            let found =
                ide_host::ops::lsp::lsp_document_highlights(&host, &w, doc, range.start).await.unwrap_or_default();
            Ok(Found::Session(range, found.into_iter().map(|h| h.range).collect()))
        },
        move |this, found, window, cx| {
            if this.decor.rev != rev {
                return;
            }
            match found {
                Found::Cannot => this.say(Level::Info, "This element can't be renamed".into(), cx),
                Found::Refused(why) => this.say(Level::Info, why, cx),
                Found::Dialog => {
                    let old = this.word(cx);
                    this.rename_dialog(old, window, cx)
                }
                Found::Session(range, spans) => begin(this, range, spans, window, cx),
            }
        },
        window,
        cx,
    );
}

fn begin(
    view: &mut DocView,
    primary: ide_core::Range,
    spans: Vec<ide_core::Range>,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    let text = view.state.read(cx).text().clone();
    let offsets = |r: &ide_core::Range| crate::lsp::offset_of(&text, r.start)..crate::lsp::offset_of(&text, r.end);
    let primary = offsets(&primary);
    if primary.is_empty() {
        let old = view.word(cx);
        view.rename_dialog(old, window, cx);
        return;
    }
    let spans = spans.iter().map(offsets).collect();
    begin_spans(view, primary, spans, cx);
}

/// Starts renaming the name at `primary` in place; `spans` are its other occurrences in the file.
pub fn begin_spans(view: &mut DocView, primary: Range<usize>, spans: Vec<Range<usize>>, cx: &mut Context<DocView>) {
    let all = view.state.read(cx).text().to_string();
    let Some(old) = all.get(primary.clone()).map(str::to_owned) else { return };
    let others = linked_spans(spans, &primary, &all, &old);
    view.state.update(cx, |s, cx| {
        s.set_selected_range(primary.clone(), cx);
        s.set_history_paused(true);
    });
    view.rename = Some(Session { primary, others, old, leave: false, painted: None });
    cx.notify();
}

/// An edit of the text: the spans follow it; an edit outside every span ends the session.
pub fn edited(view: &mut DocView, start: usize, old_end: usize, new_end: usize) {
    let Some(s) = view.rename.as_mut() else { return };
    let inside = |r: &Range<usize>| start >= r.start && old_end <= r.end;
    if !inside(&s.primary) && !s.others.iter().any(inside) {
        s.leave = true;
    }
    s.primary = map_span(&s.primary, start, old_end, new_end);
    for o in &mut s.others {
        *o = map_span(o, start, old_end, new_end);
    }
}

/// Each frame: mirrors the typed name onto the other occurrences, finishes when the caret leaves the name.
pub fn tick(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let Some(s) = view.rename.as_ref() else { return };
    let (sel, many, text) = {
        let st = view.state.read(cx);
        (st.selected_range(), st.selections().len() > 1, st.text().clone())
    };
    let outside = sel.start < s.primary.start || sel.end > s.primary.end;
    if s.leave {
        cancel(view, window, cx);
        view.state.update(cx, |st, _| st.clear_history());
        return;
    }
    if many || outside {
        end_and_rename(view, window, cx);
        return;
    }
    let part = |r: &Range<usize>| (r.end <= text.len()).then(|| text.slice(r.clone()).to_string());
    let typed = part(&s.primary).unwrap_or_default();
    let stale: Vec<Range<usize>> =
        s.others.iter().filter(|o| part(o).as_deref() != Some(typed.as_str())).cloned().collect();
    if !stale.is_empty() {
        let edits: Vec<(Range<usize>, String)> = stale.iter().map(|r| (r.clone(), typed.clone())).collect();
        let caret = view.state.read(cx).cursor();
        let grown: isize =
            stale.iter().filter(|r| r.end <= caret).map(|r| typed.len() as isize - r.len() as isize).sum();
        let caret = (caret as isize + grown) as usize;
        view.state.update(cx, |st, cx| st.edit_atomic(&edits, &[(caret..caret, false)], window, cx));
        return;
    }
    paint(view, cx);
}

fn paint(view: &mut DocView, cx: &mut Context<DocView>) {
    let Some(s) = view.rename.as_mut() else { return };
    let now = (s.primary.clone(), s.others.clone());
    if s.painted.as_ref() == Some(&now) {
        return;
    }
    s.painted = Some(now.clone());
    let p = *theme::palette(cx);
    let mark = |r: Range<usize>, c: Hsla| RangeDecoration::new(r).with_style(RangeDecorationStyle::Fill).with_color(c);
    let mut marks: Vec<_> = now.1.into_iter().map(|r| mark(r, p.accent.opacity(0.2))).collect();
    marks.push(mark(now.0, p.accent.opacity(0.4)));
    view.rename_marks.set(marks, cx);
}

/// Puts the old name back everywhere and returns what was typed; `None` without a session.
pub fn end(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) -> Option<String> {
    let s = view.rename.take()?;
    let text = view.state.read(cx).text().to_string();
    let typed = text.get(s.primary.clone()).unwrap_or_default().to_owned();
    let caret = view.state.read(cx).cursor();
    let mut spans: Vec<Range<usize>> = std::iter::once(s.primary.clone()).chain(s.others.iter().cloned()).collect();
    spans.sort_by_key(|r| r.start);
    let edits: Vec<(Range<usize>, String)> = spans
        .iter()
        .filter(|r| text.get((*r).clone()) != Some(s.old.as_str()))
        .map(|r| (r.clone(), s.old.clone()))
        .collect();
    let shift = |p: usize| -> isize {
        spans.iter().filter(|r| r.end <= p).map(|r| s.old.len() as isize - r.len() as isize).sum()
    };
    let start = (s.primary.start as isize + shift(s.primary.start)) as usize;
    let inside = caret >= s.primary.start && caret <= s.primary.end;
    let keep = if inside {
        start + (caret - s.primary.start).min(s.old.len())
    } else {
        (caret as isize + shift(caret)) as usize
    };
    view.state.update(cx, |st, cx| {
        if !edits.is_empty() {
            st.edit_atomic(&edits, &[(keep..keep, false)], window, cx);
        }
        st.set_history_paused(false);
    });
    view.rename_marks.set(Vec::new(), cx);
    view.rename_old = Some((s.old, start));
    cx.notify();
    Some(typed)
}

fn end_and_rename(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    let typed = end(view, window, cx);
    let (old, at) = view.rename_old.take().unwrap_or_default();
    if let Some(name) = typed.filter(|n| !n.trim().is_empty() && *n != old) {
        view.apply_rename(name, Some(at), window, cx);
    }
}

pub fn commit(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    end_and_rename(view, window, cx);
}

pub fn cancel(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    end(view, window, cx);
    view.rename_old = None;
}

/// The strip under the name: how to finish.
pub fn hint(view: &DocView, cx: &App) -> Option<AnyElement> {
    view.rename.as_ref()?;
    let p = *theme::palette(cx);
    Some(
        div()
            .px_3()
            .py_1()
            .flex_none()
            .bg(p.elev)
            .text_size(theme::metrics::fs_small())
            .text_color(p.fg_subtle)
            .child(crate::locale::text(
                "Rename in place: \u{21a9} to finish, \u{238b} to cancel, \u{21e7}F6 for more options",
            ))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn spans_grow_at_their_edges_and_follow_edits_before_them() {
        assert_eq!(map_span(&(4..7), 7, 7, 8), 4..8);
        assert_eq!(map_span(&(4..7), 4, 4, 5), 4..8);
        assert_eq!(map_span(&(4..7), 0, 0, 2), 6..9);
        assert_eq!(map_span(&(4..7), 4, 7, 9), 4..9);
        assert_eq!(map_span(&(4..7), 10, 10, 12), 4..7);
        assert_eq!(map_span(&(4..7), 5, 6, 5), 4..6);
    }

    #[test]
    fn linked_spans_drop_the_primary_overlaps_and_other_words() {
        let t = "foo bar foo foobar foo";
        let spans = vec![0..3, 8..11, 12..18, 19..22, 8..11];
        assert_eq!(linked_spans(spans, &(0..3), t, "foo"), vec![8..11, 19..22]);
    }
}
