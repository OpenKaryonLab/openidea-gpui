//! `language=` comments (`ide_language`'s `langcomment.rs`) in the editor: the list Inject Language picks from, and the
//! completion of the id in the comment.

use crate::actions::{Out, Sel};
use crate::chooser::{Item, Picked};
use crate::editor::DocView;
use gpui_kit::component::input::Rope;
use gpui_kit::*;
use ide_core::LanguageId;
use ide_language::INJECTED_LANGUAGES;
use std::ops::Range;

/// The ids for the `language=` comment `offset` is in, and what they replace.
pub(crate) fn complete(
    host: &ide_host::Host,
    language: &str,
    text: &Rope,
    offset: usize,
) -> Option<(Range<usize>, Vec<crate::compose::Item>)> {
    if !ide_language::takes_language_comments(language) || !crate::lsp::line_before(text, offset).contains("language") {
        return None;
    }
    let from = host.syntax().language_id_at(&LanguageId::new(language), &text.to_string(), offset)?;
    let item = |id: &&str| crate::compose::Item { label: (*id).to_owned(), insert: (*id).to_owned(), detail: "" };
    Some((from..offset, INJECTED_LANGUAGES.iter().map(item).collect()))
}

/// Asks for the language of the string at the caret and writes the comment that names it.
pub(crate) fn choose(window: &mut Window, cx: &mut Context<DocView>) {
    let view = cx.entity();
    window.defer(cx, move |window, cx| {
        let Some(ws) = crate::workspace::Workspace::of_window(window, cx) else { return };
        let chooser = ws.read(cx).chooser().clone();
        let items = INJECTED_LANGUAGES.iter().map(|id| Item::new(*id).any_case()).collect();
        let pick = move |picked: Picked, window: &mut Window, cx: &mut App| {
            let Picked::Item(i) = picked else { return };
            view.update(cx, |view, cx| inject(view, INJECTED_LANGUAGES[i], window, cx));
        };
        chooser.update(cx, |c, cx| c.show("Inject Language", "Language", items, false, pick, window, cx));
    });
}

/// The text may have changed while the list was open: the string at the caret is looked for again.
fn inject(view: &mut DocView, id: &str, window: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return;
    }
    let (text, caret) = (view.text(cx), view.state.read(cx).cursor());
    let language = LanguageId::new(&view.language);
    let Some(change) = view.backend.host.syntax().inject_language(&language, &text, caret, id) else { return };
    let out = Out { edits: change.edits, sels: vec![Sel::caret(change.caret)] };
    view.state.update(cx, |s, cx| crate::actions::apply(s, out, window, cx));
}
