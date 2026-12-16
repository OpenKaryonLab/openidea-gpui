//! Completion, hover and go to definition in the code cells of a notebook: each cell is a document of the
//! notebook-syncing language servers, so the requests go to the cell's document, after the host holds the cell's text.

use super::{
    Extras, Listed, Slot, insertion, lsp_hover, lsp_item, offset_of, pos_at, rank, uri_of, without_duplicates,
    word_start,
};
use crate::backend::Backend;
use crate::lsp::Intel;
use crate::notebook::{Held, NotebookView};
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

    /// The imports an accepted completion brings along, added above the inserted text of the same cell.
    pub fn accepted(&self, state: &Entity<EditorState>, event: &InputEditsEvent, window: &mut Window, cx: &mut App) {
        for (edit, after) in event.edits() {
            let inserted = after.slice(edit.start_byte..edit.new_end_byte).to_string();
            let Some(taken) = self.extras.take(edit.start_byte, &inserted, None) else { continue };
            let mut edits: Vec<(std::ops::Range<usize>, String)> = taken
                .edits
                .into_iter()
                .map(|e| (offset_of(after, e.range.start)..offset_of(after, e.range.end), e.new_text))
                .filter(|(r, _)| r.end <= edit.start_byte)
                .collect();
            if edits.is_empty() {
                continue;
            }
            edits.sort_by_key(|(r, _)| r.start);
            state.update(cx, |s, cx| {
                let caret = s.selected_range();
                let moved: isize = edits
                    .iter()
                    .filter(|(r, _)| r.end <= caret.start)
                    .map(|(r, t)| t.len() as isize - r.len() as isize)
                    .sum();
                s.replace_text_in_ranges(&edits, window, cx);
                let shift = |p: usize| p.saturating_add_signed(moved);
                s.set_selected_range(shift(caret.start)..shift(caret.end), cx);
            });
        }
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

    /// Waits until the host holds the cell's text of `len` bytes; the notebook's id, or `None` when it cannot.
    async fn held(view: &WeakEntity<NotebookView>, cell: &str, len: usize, cx: &mut AsyncApp) -> Option<String> {
        for _ in 0..200 {
            match view.update(cx, |v, cx| v.hold(cell, len, cx)).ok()? {
                Held::Yes(id) => return Some(id),
                Held::Wait => cx.background_executor().timer(Duration::from_millis(10)).await,
                Held::No => return None,
            }
        }
        None
    }

    /// Runs a host call on the cell's document once the host has the text of `len` bytes. `None` when there is
    /// nothing to ask: no server syncs the notebook, a run holds the edits back, or the request failed.
    fn ask<T, F>(
        &self,
        slot: &Slot,
        len: usize,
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
            let Some(id) = Self::held(&view, &cell, len, cx).await else { return Ok(None) };
            let request = guard.id;
            let task = cx.update(|cx| {
                backend.call_trusted(cx, move |host, w| async move {
                    let docs = ide_host::ops::notebook::notebook_cell_docs(&host, &w, id)?;
                    let Some(doc) = docs.into_iter().find(|d| d.cell == cell).map(|d| d.doc) else { return Ok(None) };
                    call(host, w, request, doc).await.map(Some)
                })
            });
            let result = task.await;
            guard.finish();
            Ok(result.inspect_err(|e| tracing::debug!("notebook cell request: {e}")).ok().flatten())
        })
    }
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
        let ask = self.ask(&self.completion, text.len(), cx, move |host, w, id, doc| async move {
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
        let ask = self.ask(&self.resolving, text.len(), cx, move |host, w, _, doc| async move {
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
        let ask = self.ask(&self.hover, text.len(), cx, move |host, w, id, doc| async move {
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
        let ask = self.ask(&self.definition, text.len(), cx, move |host, w, _, doc| async move {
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
