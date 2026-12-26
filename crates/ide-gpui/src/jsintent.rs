//! WebStorm's JavaScript and TypeScript intentions in Show Context Actions (Alt+Enter), next to the servers'
//! actions. The analysis is `ide_language`'s; this applies it to the editor.

use crate::backend::Backend;
use crate::editor::DocView;
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::LanguageId;
use ide_language::JavaScriptIntention;

pub fn applies(language: &str) -> bool {
    matches!(language, "javascript" | "javascriptreact" | "typescript" | "typescriptreact" | "vue" | "svelte" | "html")
}

pub struct Intentions {
    pub backend: Backend,
    pub view: WeakEntity<DocView>,
}

fn action(intention: JavaScriptIntention, stamp: u64) -> lsp_types::CodeAction {
    let carried = Carried {
        stamp,
        edits: intention.edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect(),
        select: (intention.caret, intention.caret),
        also: None,
    };
    lsp_types::CodeAction {
        title: crate::locale::messages(intention.title, &intention.names),
        kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
        data: serde_json::to_value(carried).ok(),
        ..Default::default()
    }
}

impl CodeActionProvider for Intentions {
    fn id(&self) -> SharedString {
        "javascript-intentions".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        if !range.is_empty() {
            return Task::ready(Ok(Vec::new()));
        }
        let text = state.read(cx).text().to_string();
        let (view, backend) = (self.view.clone(), self.backend.clone());
        cx.spawn(async move |cx| {
            // Show Context Actions asks from inside the view's own update: it is read once that is over.
            let found = cx.update(|cx| {
                let view = view.upgrade()?;
                let view = view.read(cx);
                (!view.read_only).then(|| (LanguageId::new(&*view.language), view.indent.unit()))
            });
            let Some((language, unit)) = found else { return Ok(Vec::new()) };
            let stamp = stamp(&text);
            let task = cx.update(|cx| {
                backend.call(cx, move |host, _| async move {
                    Ok(host.syntax().javascript_intentions(&language, &text, range.start, &unit))
                })
            });
            // Titles are translated on the UI thread.
            Ok(task.await.unwrap_or_default().into_iter().map(|i| action(i, stamp)).collect())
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
        crate::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}
