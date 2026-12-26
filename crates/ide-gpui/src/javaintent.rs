//! The string actions in Show Context Actions (Alt+Enter) of a Java file: Break string on '\n', Replace with regular
//! string literal, Copy String Concatenation Text and Copy String Literal Text to the Clipboard. They read the syntax
//! tree, so they are offered before the language server is ready.

use crate::backend::Backend;
use crate::editor::DocView;
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::LanguageId;
use std::ops::Range;
use std::path::Path;

pub fn applies(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "java")
}

pub struct Strings {
    pub backend: Backend,
    pub view: WeakEntity<DocView>,
}

fn action(title: &str, data: Option<serde_json::Value>) -> lsp_types::CodeAction {
    lsp_types::CodeAction {
        title: crate::locale::text(title).to_string(),
        kind: Some(lsp_types::CodeActionKind::REFACTOR_REWRITE),
        data,
        ..Default::default()
    }
}

/// An action that makes `edits` in `text` with the caret staying at its place.
fn rewrite(title: &str, text: &str, caret: usize, edits: Vec<(Range<usize>, String)>) -> lsp_types::CodeAction {
    let edits: Vec<_> = edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect();
    let at = crate::phpintent::moved(caret, &edits);
    action(title, serde_json::to_value(Carried { stamp: stamp(text), edits, select: (at, at), also: None }).ok())
}

impl CodeActionProvider for Strings {
    fn id(&self) -> SharedString {
        "java-strings".into()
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
        let (text, caret) = (state.read(cx).text().to_string(), range.start);
        let (view, backend) = (self.view.clone(), self.backend.clone());
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let unit =
                cx.update(|cx| view.upgrade().map(|v| (!v.read(cx).read_only).then(|| v.read(cx).indent.unit())));
            let Some(unit) = unit else { return Ok(Vec::new()) };
            let task = cx.update(|cx| {
                backend.call(cx, move |host, _| async move {
                    let syntax = host.syntax();
                    let mut found = Vec::new();
                    if let Some(unit) = unit {
                        if let Some(edits) = syntax.java_break_string(&text, caret, &unit) {
                            found.push(rewrite("Break string on '\\n'", &text, caret, edits));
                        }
                        if let Some(edits) = syntax.java_text_block_to_string(&text, caret, &unit) {
                            found.push(rewrite("Replace with regular string literal", &text, caret, edits));
                        }
                    }
                    if let Some(string) = syntax.java_string_at(&LanguageId::new("java"), &text, caret) {
                        let title = if string.concatenation {
                            "Copy string concatenation text to the clipboard"
                        } else {
                            "Copy string literal text to the clipboard"
                        };
                        found.push(action(title, Some(string.text.into())));
                    }
                    Ok(found)
                })
            });
            Ok(task.await.unwrap_or_default())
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
        match action.data {
            Some(serde_json::Value::String(text)) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            _ => crate::pyintent::perform(state, action, window, cx),
        }
        Task::ready(Ok(()))
    }
}
