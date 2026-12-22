//! Copy String Concatenation Text and Copy String Literal Text to the Clipboard in Show Context Actions (Alt+Enter) of
//! a Java file. They read the syntax tree, so they are offered before the language server is ready.

use crate::backend::Backend;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::LanguageId;
use std::ops::Range;
use std::path::Path;

pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "java")
}

pub struct CopyString {
    pub backend: Backend,
}

impl CodeActionProvider for CopyString {
    fn id(&self) -> SharedString {
        "java-copy-string".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        if !range.is_empty() {
            return Task::ready(Ok(Vec::new()));
        }
        let text = state.read(cx).text().to_string();
        let task = self.backend.call(cx, move |host, _| async move {
            let found = host.syntax().java_string_at(&LanguageId::new("java"), &text, range.start);
            Ok(found.map(|string| {
                let title = if string.concatenation {
                    "Copy string concatenation text to the clipboard"
                } else {
                    "Copy string literal text to the clipboard"
                };
                lsp_types::CodeAction {
                    title: crate::locale::text(title).to_string(),
                    kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
                    data: Some(string.text.into()),
                    ..Default::default()
                }
            }))
        });
        cx.spawn(async move |_| Ok(task.await.ok().flatten().into_iter().collect()))
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(serde_json::Value::String(text)) = action.data {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        Task::ready(Ok(()))
    }
}
