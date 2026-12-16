//! Completion, hover and go to definition in the code cells of a notebook: each cell is a document of the
//! notebook-syncing language servers, so the requests go to the cell's document, after the host holds the cell's text.

use super::{
    Extras, Listed, Slot, insertion, lsp_hover, lsp_item, offset_of, pos_at, rank, uri_of, without_duplicates,
    word_start,
};
use crate::backend::Backend;
use crate::lsp::Intel;
use crate::notebook::NotebookView;
use futures::future::Future;
use gpui_kit::component::input::{
    CompletionProvider, DefinitionProvider, EditorState, HoverProvider, InputEditsEvent, Rope, RopeExt as _,
};
use gpui_kit::*;
use ide_core::{DocId, Location, Pos, RequestId};
use ide_host::Host;
use ide_lsp::types::{CompletionItem, GotoKind};
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::str::FromStr as _;
use std::sync::Arc;
use std::time::Duration;

pub struct CellProvider {
    view: WeakEntity<NotebookView>,
    cell: String,
    backend: Backend,
    intel: Entity<Intel>,
    extras: Rc<Extras>,
    listed: Rc<RefCell<Listed>>,
    definitions: Rc<RefCell<Vec<Location>>>,
    completion: Slot,
    hover: Slot,
    definition: Slot,
    resolving: Slot,
}

impl CellProvider {
    pub fn new(view: WeakEntity<NotebookView>, cell: String, backend: Backend, intel: Entity<Intel>) -> Rc<Self> {
        Rc::new(Self {
            view,
            cell,
            backend,
            intel,
            extras: Rc::default(),
            listed: Rc::default(),
            definitions: Rc::default(),
            completion: Slot::default(),
            hover: Slot::default(),
            definition: Slot::default(),
            resolving: Slot::default(),
        })
    }

    /// Hands the providers to the cell's editor. A definition in a cell or a file opens through the workspace.
    pub fn install(self: &Rc<Self>, state: &mut EditorState) {
        let lsp = state.lsp_mut();
        lsp.completion_provider = Some(self.clone());
        lsp.hover_provider = Some(self.clone());
        lsp.definition_provider = Some(self.clone());
        let me = self.clone();
        lsp.show_document = Some(Rc::new(move |_, _, cx| {
            let places: Vec<(String, PathBuf, Pos)> = me
                .definitions
                .borrow()
                .iter()
                .map(|l| {
                    let shown = crate::notebook::cell_target(&l.path).map_or_else(|| l.path.to_path_buf(), |(p, _)| p);
                    (format!("{}:{}", shown.display(), l.range.start.line + 1), l.path.to_path_buf(), l.range.start)
                })
                .collect();
            me.intel.update(cx, |intel, cx| match places.as_slice() {
                [(_, path, at)] => intel.open(path.clone(), Some(*at), cx),
                _ => intel.pick("Definitions", places, cx),
            });
            true
        }));
    }

    /// What an accepted completion brings along: its imports, added above the inserted text of the same cell, and the
    /// caret at the first stop of its snippet. An item accepted before its resolve answered gets them when it does.
    pub fn accepted(&self, state: &Entity<EditorState>, event: &InputEditsEvent, window: &mut Window, cx: &mut App) {
        let (by_char, index) = state.update(cx, |s, _| {
            (s.take_committed_by_char(), s.take_accepted_data().and_then(|d| d.as_u64()).map(|n| n as usize))
        });
        let Some(index) = index else { return };
        for (edit, after) in event.edits() {
            let inserted = after.slice(edit.start_byte..edit.new_end_byte).to_string();
            let Some(taken) = self.extras.take(edit.start_byte, &inserted, Some(index)) else { continue };
            let stop = taken
                .snippet
                .stops
                .first()
                .map(|s| s[0].start + edit.start_byte..s[0].end + edit.start_byte)
                .filter(|_| !by_char);
            let edits = above(&taken.edits, after, edit.start_byte);
            if let (true, Some(index)) = (taken.edits.is_empty(), taken.unresolved) {
                self.late_edits(state, index, edit.start_byte, edit.new_end_byte, window, cx);
            }
            if stop.is_some() || !edits.is_empty() {
                add(state, edits, stop, window, cx);
            }
        }
    }

    /// The imports of listed item `index`, accepted before its resolve answered: asked for now and added above the
    /// inserted text (`before..end`) when they come, unless the text up to its end changed since.
    fn late_edits(
        &self,
        state: &Entity<EditorState>,
        index: usize,
        before: usize,
        end: usize,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(item) = self.listed.borrow().items.get(index).filter(|i| i.data.is_some()).cloned() else { return };
        let ask = self.ask(&self.resolving, None, cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_resolve_completion(&host, &w, doc, item).await
        });
        let (state, asked) = (state.clone(), state.read(cx).text().clone());
        window
            .spawn(cx, async move |cx| {
                let Ok(Some(resolved)) = ask.await else { return };
                cx.update(|window, cx| {
                    let text = state.read(cx).text().clone();
                    let same = |t: &Rope| (t.len() >= end).then(|| t.slice(0..end).to_string());
                    if resolved.additional_edits.is_empty() || same(&text) != same(&asked) {
                        return;
                    }
                    let edits = above(&resolved.additional_edits, &text, before);
                    add(&state, edits, None, window, cx);
                })
                .ok();
            })
            .detach();
    }

    /// Code Completion > Insert parentheses automatically.
    fn parens(&self) -> bool {
        let host = &self.backend.host;
        let read = |s: &ide_core::settings::Settings| s.editor.completion.insert_parentheses;
        match host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(read),
            Err(_) => host.global_settings.read_effective(read),
        }
    }

    /// Runs a host call on the cell's document once the host has the text of `len` bytes (any, for `None`). `None`
    /// when there is nothing to ask: no server syncs the notebook (the debounce keeps the sending then), a run holds
    /// the edits back, or the request failed.
    fn ask<T, F>(
        &self,
        slot: &Slot,
        len: Option<usize>,
        cx: &mut App,
        call: impl FnOnce(Arc<Host>, Arc<str>, RequestId, DocId) -> F + Send + 'static,
    ) -> Task<Result<Option<T>>>
    where
        T: Send + 'static,
        F: Future<Output = ide_core::IdeResult<T>> + Send + 'static,
    {
        let (view, backend, cell) = (self.view.clone(), self.backend.clone(), self.cell.clone());
        let guard = slot.begin(&backend.host);
        cx.spawn(async move |cx| {
            let Some(id) = view.update(cx, |v, _| v.id()).ok().flatten() else { return Ok(None) };
            let docs = cx.update(|cx| {
                let id = id.clone();
                backend.call_trusted(cx, move |host, w| async move {
                    ide_host::ops::notebook::notebook_cell_docs(&host, &w, id)
                })
            });
            let doc = docs.await.ok().and_then(|docs| docs.into_iter().find(|d| d.cell == cell)).map(|d| d.doc);
            let Some(doc) = doc else { return Ok(None) };
            let Some(held) = view.update(cx, |v, cx| v.hold(&cell, len, cx)).ok() else { return Ok(None) };
            if held.await.is_none() {
                return Ok(None);
            }
            let request = guard.id;
            let task = cx
                .update(|cx| backend.call_trusted(cx, move |host, w| async move { call(host, w, request, doc).await }));
            let result = task.await;
            guard.finish();
            Ok(result.inspect_err(|e| tracing::debug!("notebook cell request: {e}")).ok())
        })
    }
}

/// The edits that end before `start` (the imports above an inserted text), as byte ranges of `text`.
fn above(edits: &[ide_core::TextEdit], text: &Rope, start: usize) -> Vec<(std::ops::Range<usize>, String)> {
    edits
        .iter()
        .map(|e| (offset_of(text, e.range.start)..offset_of(text, e.range.end), e.new_text.clone()))
        .filter(|(r, _)| r.end <= start)
        .collect()
}

/// Applies `edits` and puts the selection on `stop` (the caret stays where it was when `None`), both as of the text
/// before the edits.
fn add(
    state: &Entity<EditorState>,
    mut edits: Vec<(std::ops::Range<usize>, String)>,
    stop: Option<std::ops::Range<usize>>,
    window: &mut Window,
    cx: &mut App,
) {
    edits.sort_by_key(|(r, _)| r.start);
    state.update(cx, |s, cx| {
        let caret = stop.unwrap_or_else(|| s.selected_range());
        let moved: isize =
            edits.iter().filter(|(r, _)| r.end <= caret.start).map(|(r, t)| t.len() as isize - r.len() as isize).sum();
        if !edits.is_empty() {
            s.replace_text_in_ranges(&edits, window, cx);
        }
        let shift = |p: usize| p.saturating_add_signed(moved);
        s.set_selected_range(shift(caret.start)..shift(caret.end), cx);
    });
}

/// Tab with the completion list open accepts the selected item and replaces the rest of the word behind the caret.
pub fn accept_on_tab(state: &Entity<EditorState>, window: &mut Window, cx: &mut App) -> bool {
    let editor = state.read(cx);
    let menu = editor.completion_menu_state();
    let Some(mut item) = menu.items.get(menu.selected).filter(|_| menu.open).cloned() else { return false };
    let (text, caret) = (editor.text().clone(), editor.selected_range().end);
    let mut range = menu.trigger_start_offset.unwrap_or(caret).min(caret)..caret;
    if let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &item.text_edit {
        range = text.position_to_offset(&edit.range.start)..text.position_to_offset(&edit.range.end);
    }
    range.end = super::identifier_end(&text, range.end.max(caret));
    if let Some(lsp_types::CompletionTextEdit::Edit(edit)) = &mut item.text_edit {
        edit.range = lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
    }
    state.update(cx, |s, cx| {
        s.insert_completion(&item, range, window, cx);
        s.route_overlay_action(Box::new(gpui_kit::component::input::Escape), window, cx);
    });
    true
}

impl CompletionProvider for CellProvider {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: lsp_types::CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<lsp_types::CompletionResponse>> {
        let (text, pos) = (text.clone(), pos_at(text, offset));
        let character = trigger
            .trigger_character
            .filter(|_| trigger.trigger_kind == lsp_types::CompletionTriggerKind::TRIGGER_CHARACTER)
            .and_then(|t| t.chars().last().map(String::from))
            .filter(|t| !t.chars().all(|c| c.is_alphanumeric() || c == '_'));
        let ask = self.ask(&self.completion, Some(text.len()), cx, move |host, w, id, doc| async move {
            ide_host::ops::lsp::lsp_completion(&host, &w, id, doc, pos, character).await
        });
        let parens = self.parens();
        let docs_on = ide_host::ops::project::settings_get(&self.backend.host, &self.backend.window)
            .editor
            .completion
            .show_documentation;
        let (extras_cell, listed) = (self.extras.clone(), self.listed.clone());
        cx.spawn(async move |_| {
            let mut items = ask.await?.map(|list| list.items).unwrap_or_default();
            without_duplicates(&mut items);
            let word = word_start(&text, offset);
            let typed_for = |i: &CompletionItem| match i.replace_range.as_ref().map(|r| offset_of(&text, r.start)) {
                Some(start) if start < word => text.slice(start..offset).to_string(),
                _ => text.slice(word..offset).to_string(),
            };
            let items = rank(items.into_iter().map(|i| (0, typed_for(&i), i)).collect());
            let extras: Vec<_> = items
                .iter()
                .enumerate()
                .map(|(index, i)| {
                    let (range, snippet) = insertion(i, &text, offset, parens);
                    super::Extra {
                        index,
                        start: range.start,
                        snippet,
                        edits: i.additional_edits.clone(),
                        resolved: false,
                    }
                })
                .collect();
            let rows = items
                .iter()
                .enumerate()
                .map(|(n, i)| {
                    let item = lsp_item(i, &text, offset, n, parens);
                    if docs_on && i.data.is_none() {
                        item
                    } else {
                        lsp_types::CompletionItem { documentation: None, ..item }
                    }
                })
                .collect();
            *extras_cell.0.borrow_mut() = extras;
            *listed.borrow_mut() = Listed { text: Some(text), offset, items };
            Ok(lsp_types::CompletionResponse::Array(rows))
        })
    }

    fn resolve_item(&self, item: &lsp_types::CompletionItem, cx: &mut App) -> Task<Result<lsp_types::CompletionItem>> {
        let index = item.data.as_ref().and_then(|d| d.as_u64()).map(|n| n as usize);
        let found = {
            let listed = self.listed.borrow();
            index
                .and_then(|n| listed.items.get(n))
                .filter(|i| i.data.is_some())
                .cloned()
                .zip(listed.text.clone())
                .map(|(i, t)| (i, t, listed.offset))
        };
        let (Some(index), Some((host_item, text, offset))) = (index, found) else {
            return Task::ready(Ok(item.clone()));
        };
        let asked = host_item.clone();
        let ask = self.ask(&self.resolving, Some(text.len()), cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_resolve_completion(&host, &w, doc, asked).await
        });
        let parens = self.parens();
        let completion =
            ide_host::ops::project::settings_get(&self.backend.host, &self.backend.window).editor.completion;
        let extras = self.extras.clone();
        cx.spawn(async move |cx| {
            let Some(mut resolved) = ask.await? else { return Ok(lsp_item(&host_item, &text, offset, index, parens)) };
            if resolved.documentation.is_none() {
                resolved.documentation = host_item.documentation.clone();
            }
            if let Some(e) = extras.0.borrow_mut().iter_mut().find(|e| e.index == index) {
                e.edits = resolved.additional_edits.clone();
                e.resolved = true;
            }
            let mut item = lsp_item(&resolved, &text, offset, index, parens);
            if completion.show_documentation {
                cx.background_executor().timer(Duration::from_millis(completion.documentation_delay.into())).await;
            } else {
                item.documentation = None;
            }
            Ok(item)
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        let mut chars = new_text.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if c.is_alphanumeric() || matches!(c, '_' | '.' | ':'))
    }
}

impl HoverProvider for CellProvider {
    fn hover(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Option<lsp_types::Hover>>> {
        let (text, pos) = (text.clone(), pos_at(text, offset));
        let ask = self.ask(&self.hover, Some(text.len()), cx, move |host, w, id, doc| async move {
            ide_host::ops::lsp::lsp_hover(&host, &w, id, doc, pos).await
        });
        cx.spawn(async move |_| Ok(ask.await?.flatten().map(|h| lsp_hover(h, &text))))
    }
}

impl DefinitionProvider for CellProvider {
    fn definitions(
        &self,
        text: &Rope,
        offset: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::LocationLink>>> {
        let (text, pos) = (text.clone(), pos_at(text, offset));
        let ask = self.ask(&self.definition, Some(text.len()), cx, move |host, w, _, doc| async move {
            ide_host::ops::lsp::lsp_goto(&host, &w, doc, pos, GotoKind::Definition).await
        });
        let cell = self.definitions.clone();
        cx.spawn(async move |_| {
            let found = ask.await?.unwrap_or_default();
            let word = text
                .word_range(offset)
                .map(|r| lsp_types::Range::new(text.offset_to_position(r.start), text.offset_to_position(r.end)));
            let links = found
                .iter()
                .filter_map(|l| {
                    let to_lsp = |p: Pos| lsp_types::Position::new(p.line, p.col);
                    let range = lsp_types::Range::new(to_lsp(l.range.start), to_lsp(l.range.end));
                    let target_uri = match &l.uri {
                        Some(uri) => lsp_types::Uri::from_str(uri).ok()?,
                        None => uri_of(&l.path)?,
                    };
                    Some(lsp_types::LocationLink {
                        origin_selection_range: word,
                        target_uri,
                        target_range: range,
                        target_selection_range: range,
                    })
                })
                .collect();
            *cell.borrow_mut() = found;
            Ok(links)
        })
    }
}
