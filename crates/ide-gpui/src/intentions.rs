//! The context actions that need no language server, in Show Context Actions (Alt+Enter) next to the servers'
//! actions. What there is per language is `ide_language`'s `syntax/intentions`, `cssactions.rs` for style sheets, and
//! `langactions.rs` for those that do more than edit the text; this shows and applies it.

use crate::backend::Backend;
use crate::editor::DocView;
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::LanguageId;
use std::ops::Range;

const CHECK_REGEXP: &str = "checkRegExp";

pub struct Intentions {
    pub backend: Backend,
    pub language: String,
    pub provider: std::rc::Rc<crate::lsp::Provider>,
    pub view: WeakEntity<DocView>,
}

fn action(found: ide_language::Intention, stamp: u64) -> lsp_types::CodeAction {
    let values: Vec<(&str, &str)> = found.values.iter().map(|(n, v)| (*n, v.as_str())).collect();
    let carried = Carried {
        stamp,
        edits: found.edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect(),
        select: (found.select.start, found.select.end),
        also: found.also.map(|r| (r.start, r.end)),
    };
    let title = if values.is_empty() {
        crate::langactions::title(&found.title)
    } else {
        crate::locale::messages(&found.title, &values)
    };
    lsp_types::CodeAction {
        title,
        kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
        data: found.copy.map(serde_json::Value::String).or_else(|| serde_json::to_value(carried).ok()),
        ..Default::default()
    }
}

fn table_of_contents(host: &ide_host::Host, text: &str, caret: usize) -> Vec<ide_language::Intention> {
    let Some((edits, update)) = host.syntax().markdown_toc(text, caret) else { return Vec::new() };
    if edits.is_empty() {
        return Vec::new();
    }
    let title = if update { "Update Table of Contents" } else { "Table of Contents" };
    let caret = ide_language::moved(caret, &edits);
    let title = title.into();
    vec![ide_language::Intention { title, values: Vec::new(), edits, select: caret..caret, also: None, copy: None }]
}

/// Whether there is any action in `language`.
pub fn supported(backend: &Backend, language: &str) -> bool {
    backend.host.syntax().has_intentions(&LanguageId::new(language))
        || crate::cssactions::supported(language)
        || crate::langactions::supported(language)
}

impl CodeActionProvider for Intentions {
    fn id(&self) -> SharedString {
        "syntax-intentions".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        // Generate lists what it can generate; the refactoring menus have actions of their own.
        let generate = match self.provider.limited.get() {
            None => false,
            Some(crate::hints::Only::Generate) if self.language == "markdown" => true,
            Some(_) => return Task::ready(Ok(Vec::new())),
        };
        let (view, backend, language) = (self.view.clone(), self.backend.clone(), LanguageId::new(&self.language));
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: its indent is read once that is over.
            let shown = cx.update(|cx| view.upgrade().map(|v| (v.read(cx).indent.unit(), v.read(cx).read_only)));
            let Some((unit, read_only)) = shown else { return Ok(Vec::new()) };
            let at = range.start;
            let task = cx.update(|cx| {
                backend.call(cx, move |host, w| async move {
                    if generate {
                        let found = if read_only { Vec::new() } else { table_of_contents(&host, &text, range.start) };
                        return Ok((found, stamp(&text), None, Vec::new()));
                    }
                    let level = host.project(&w)?.settings.effective().languages.php.language_level;
                    let style = ide_language::IntentionStyle { unit, php_level: Some(level).filter(|l| !l.is_empty()) };
                    let special = crate::langactions::find(&host, &language, &text, range.clone());
                    let mut found = host.syntax().intentions(&language, &text, range.clone(), &style);
                    if language.0 == crate::langactions::CARGO && range.is_empty() {
                        found.extend(ide_language::cargo_specification(&text, at).map(Into::into));
                    }
                    if range.is_empty() {
                        let removed = host.syntax().uninject_language(&language, &text, at);
                        found.extend(removed.map(|change| ("Uninject language", change).into()));
                    }
                    if crate::cssactions::supported(language.as_str()) {
                        found.extend(crate::cssactions::find(language.as_str(), &text, range));
                    }
                    // A read-only file has nothing to edit; what copies still works.
                    found.retain(|i| !read_only || i.copy.is_some());
                    let regexp =
                        crate::checkregexp::literal_at(language.as_str(), &text, at).filter(|_| !read_only).map(|_| at);
                    Ok((found, stamp(&text), regexp, special))
                })
            });
            let Ok((found, stamp, regexp, special)) = task.await else { return Ok(Vec::new()) };
            let mut actions: Vec<_> = cx.update(|_| {
                let special = special.into_iter().map(crate::langactions::action);
                found.into_iter().map(|i| action(i, stamp)).chain(special).collect()
            });
            actions.extend(regexp.map(|at| lsp_types::CodeAction {
                title: crate::locale::text("Check RegExp").to_string(),
                kind: Some(lsp_types::CodeActionKind::EMPTY),
                data: Some(serde_json::json!({ CHECK_REGEXP: at })),
                ..Default::default()
            }));
            Ok(actions)
        })
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(at) = action.data.as_ref().and_then(|d| d.get(CHECK_REGEXP)?.as_u64()) {
            // The menu gives the focus back to the editor first; the dialog takes it after that.
            let language = self.language.clone();
            window.defer(cx, move |window, cx| {
                crate::checkregexp::open(&state, &language, at as usize, window, cx);
            });
            return Task::ready(Ok(()));
        }
        if crate::langactions::perform(&self.view, &action, window, cx) {
            return Task::ready(Ok(()));
        }
        if let Some(serde_json::Value::String(text)) = action.data {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            return Task::ready(Ok(()));
        }
        crate::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}
