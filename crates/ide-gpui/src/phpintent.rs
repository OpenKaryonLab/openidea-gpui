//! PhpStorm's Replace quotes in Show Context Actions (Alt+Enter), next to the servers' actions. The analysis is
//! `ide_language`'s; this applies it to the editor.

use crate::backend::Backend;
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;

pub struct Intentions {
    pub backend: Backend,
}

/// Where `caret` is once `edits` (in order, not overlapping) are made.
pub(crate) fn moved(caret: usize, edits: &[(usize, usize, String)]) -> usize {
    let mut at = caret;
    for (from, to, insert) in edits.iter().take_while(|e| e.0 < caret) {
        // Inside a replaced escape: before it.
        at = if *to <= caret { at + insert.len() - (to - from) } else { at - (caret - from) };
    }
    at
}

impl CodeActionProvider for Intentions {
    fn id(&self) -> SharedString {
        "php-intentions".into()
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
        let title = crate::locale::text("Replace quotes").to_string();
        let task = self.backend.call(cx, move |host, _| async move {
            let Some(edits) = host.syntax().php_replace_quotes(&text, range.start) else { return Ok(Vec::new()) };
            let edits: Vec<_> = edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect();
            let caret = moved(range.start, &edits);
            let carried = Carried { stamp: stamp(&text), edits, select: (caret, caret), also: None };
            Ok(vec![lsp_types::CodeAction {
                title,
                kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
                data: serde_json::to_value(carried).ok(),
                ..Default::default()
            }])
        });
        cx.spawn(async move |_| Ok(task.await.unwrap_or_default()))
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
