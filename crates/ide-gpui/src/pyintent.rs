//! PyCharm's Python intentions that no Python server offers, in Show Context Actions (Alt+Enter) next to
//! the servers' actions: Insert a documentation string stub (in `editor.docstringFormat`), Create function
//! / class from usage on a name a server reports as undefined, and type hints for a function's parameters
//! from their literal defaults. The analysis is `ide_language`'s; this applies it to the editor.

use crate::backend::Backend;
use crate::editor::DocView;
use crate::lsp::Intel;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::LanguageId;
use ide_language::{PythonIntention, UNDEFINED_NAME_CODES};
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};

pub fn applies(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "pyi"))
}

pub struct Intentions {
    pub backend: Backend,
    pub intel: Entity<Intel>,
    pub path: PathBuf,
    pub view: WeakEntity<DocView>,
}

pub(crate) fn stamp(text: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// What an action carries to `perform_code_action`: its edits, for the text it was computed on.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct Carried {
    pub stamp: u64,
    pub edits: Vec<(usize, usize, String)>,
    pub select: (usize, usize),
    /// A second selection, typed over together with the first.
    #[serde(default)]
    pub also: Option<(usize, usize)>,
}

fn action(intention: PythonIntention, stamp: u64) -> lsp_types::CodeAction {
    let kind = if intention.title.starts_with("Create ") {
        lsp_types::CodeActionKind::QUICKFIX
    } else {
        lsp_types::CodeActionKind::REFACTOR_REWRITE
    };
    let carried = Carried {
        stamp,
        edits: intention.edits.into_iter().map(|(r, t)| (r.start, r.end, t)).collect(),
        select: (intention.select.start, intention.select.end),
        also: intention.also.map(|r| (r.start, r.end)),
    };
    lsp_types::CodeAction {
        title: intention.title,
        kind: Some(kind),
        data: serde_json::to_value(carried).ok(),
        ..Default::default()
    }
}

/// Makes the edits `action` carries, unless the text has changed since.
pub(crate) fn perform(state: Entity<EditorState>, action: lsp_types::CodeAction, window: &mut Window, cx: &mut App) {
    let Some(carried) = action.data.and_then(|d| serde_json::from_value::<Carried>(d).ok()) else { return };
    // The kit calls this inside the editor state's update: the edit is made once it returns.
    window.defer(cx, move |window, cx| {
        state.update(cx, |s, cx| {
            if stamp(&s.text().to_string()) != carried.stamp {
                return;
            }
            let edits: Vec<_> = carried.edits.into_iter().map(|(from, to, text)| (from..to, text)).collect();
            let after: Vec<_> =
                carried.also.into_iter().chain([carried.select]).map(|(from, to)| (from..to, false)).collect();
            s.edit_atomic(&edits, &after, window, cx);
        });
    });
}

impl CodeActionProvider for Intentions {
    fn id(&self) -> SharedString {
        "python-intentions".into()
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
        let caret = range.start;
        let (text, rope) = {
            let s = state.read(cx);
            (s.text().to_string(), s.text().clone())
        };
        let unresolved: Vec<usize> = self
            .intel
            .read(cx)
            .diagnostics_for(&self.path)
            .into_iter()
            .filter(|d| d.code.as_deref().is_some_and(|c| UNDEFINED_NAME_CODES.contains(&c)))
            .map(|d| (crate::lsp::offset_of(&rope, d.range.start), crate::lsp::offset_of(&rope, d.range.end)))
            .filter(|(from, to)| *from <= caret && caret <= *to)
            .map(|(from, _)| from)
            .collect();
        let (view, backend) = (self.view.clone(), self.backend.clone());
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: its indent is read once that is over.
            let unit = cx.update(|cx| view.upgrade().map(|v| v.read(cx).indent.unit()));
            let Some(unit) = unit else { return Ok(Vec::new()) };
            let task = cx.update(|cx| {
                backend.call(cx, move |host, w| async move {
                    let format = host.project(&w)?.settings.effective().editor.docstring_format;
                    let stamp = stamp(&text);
                    let language = LanguageId::new("python");
                    let found = host.syntax().python_intentions(&language, &text, caret, &unresolved, &format, &unit);
                    Ok(found.into_iter().map(|i| action(i, stamp)).collect())
                })
            });
            let mut found: Vec<lsp_types::CodeAction> = task.await.unwrap_or_default();
            cx.update(|_| found.iter_mut().for_each(|a| a.title = crate::langactions::title(&a.title)));
            Ok(found)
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
        perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}
