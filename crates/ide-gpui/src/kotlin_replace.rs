//! Code › Replace Deprecated Usages… (Refactor in the context menu): the usages of the Kotlin declaration under the caret that is deprecated with a
//! `ReplaceWith`, listed in the edit preview with the lines before and after. What cannot be migrated safely stays
//! unchecked with its reason. Applying is one undo step: the first affected file is opened so its editor owns the undo.

use crate::backend::Backend;
use crate::editpreview::{self, Handlers, Row, Spec};
use crate::locale;
use crate::prompt::Level;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_core::IpcPath;
use ide_host::ops;
use ide_lsp::{ReplaceScan, ReplaceUsage};
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

actions!(refactor, [ReplaceDeprecatedUsages]);

const SHOWN: usize = 80;

thread_local! {
    /// The review row the next "Open Next Review" opens, by declaration: the preview closes when it opens a place.
    static NEXT: RefCell<HashMap<String, usize>> = RefCell::new(HashMap::new());
}

fn one_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default().trim();
    let cut: String = line.chars().take(SHOWN).collect();
    if cut.len() < line.len() || text.trim().lines().count() > 1 { format!("{cut}…") } else { cut }
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

fn row(root: &Path, u: &ReplaceUsage) -> Row {
    let shown = if u.review.is_some() && !u.before.is_empty() { &u.before } else { &u.old };
    Row {
        label: format!("{}:{}  {}", rel(root, &u.path), u.range.start.line + 1, one_line(shown)),
        detail: String::new(),
        before: u.before.clone(),
        after: u.after.clone(),
        checked: u.review.is_none(),
        blocked: u.review.clone(),
        fixed: false,
    }
}

/// Starts from the caret of the active Kotlin editor: the language server finds the usages, then the preview opens.
pub fn run(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(view) = ws.active_editor(cx) else { return };
    if view.read(cx).language != "kotlin" {
        return ws.notify(Level::Info, "Replace Deprecated Usages works in Kotlin files", cx);
    }
    let me = cx.weak_entity();
    view.update(cx, |v, cx| {
        v.ask(
            |host, w, id, doc, pos| async move { ops::lsp::lsp_kotlin_replace_scan(&host, &w, id, doc, pos).await },
            move |_, scan, window, cx| {
                me.update(cx, |ws, cx| preview(ws, scan, window, cx)).ok();
            },
            window,
            cx,
        )
    });
}

/// The preview of a scan: one row per usage, the ones that need review unchecked with the reason.
pub fn preview(ws: &mut Workspace, scan: ReplaceScan, window: &mut Window, cx: &mut Context<Workspace>) {
    if scan.usages.is_empty() {
        let text = if scan.incomplete {
            locale::text("The language server did not report every usage").to_string()
        } else {
            locale::message("No usages of {name} found", "name", &scan.name)
        };
        return ws.notify(Level::Info, text, cx);
    }
    let root = ws.project().map(|p| p.root.clone()).unwrap_or_default();
    let review: Vec<usize> = (0..scan.usages.len()).filter(|i| scan.usages[*i].review.is_some()).collect();
    let mut note = Vec::new();
    if !review.is_empty() {
        note.push(locale::message(
            "{n} usages need a review: they are not checked and stay as they are",
            "n",
            &review.len().to_string(),
        ));
    }
    if scan.in_libraries > 0 {
        note.push(locale::message(
            "{n} usages are in library sources and cannot be changed",
            "n",
            &scan.in_libraries.to_string(),
        ));
    }
    if scan.incomplete {
        note.push(locale::text("The language server did not report every usage").to_string());
    }
    let title = locale::message(
        &locale::message("Replace {old} with {new}", "old", &scan.name),
        "new",
        &one_line(&scan.expression),
    );
    let spec = Spec {
        title,
        note: (!note.is_empty()).then(|| note.join(". ")),
        action: locale::text("Replace").to_string(),
        extra: (!review.is_empty()).then(|| locale::text("Open Next Review").to_string()),
        rows: scan.usages.iter().map(|u| row(&root, u)).collect(),
    };
    let (me, backend) = (cx.weak_entity(), ws.backend().clone());
    let scan = Rc::new(scan);
    let key = format!("{}\u{0}{}", scan.name, scan.expression);
    let handlers = Handlers {
        toggled: None,
        apply: Box::new({
            let (me, scan, backend) = (me.clone(), scan.clone(), backend);
            move |checked, window, cx| {
                let usages: Vec<ReplaceUsage> = checked.iter().map(|i| scan.usages[*i].clone()).collect();
                let unmigrated = (0..scan.usages.len())
                    .filter(|i| !checked.contains(i))
                    .map(|i| scan.usages[i].path.clone())
                    .collect();
                apply(&me, &backend, &scan, usages, unmigrated, window, cx)
            }
        }),
        extra: Some(Box::new({
            let (me, scan) = (me, scan);
            move |window, cx| {
                let at = NEXT.with_borrow_mut(|m| {
                    let n = m.entry(key.clone()).or_default();
                    let at = *n % review.len().max(1);
                    *n = at + 1;
                    at
                });
                let Some(u) = review.get(at).map(|i| &scan.usages[*i]) else { return };
                let (path, pos) = (u.path.0.clone(), u.range.start);
                // The editor would take the keys from the dialog, so the preview closes first.
                me.update(cx, |ws, cx| {
                    ws.close_dialog(window, cx);
                    ws.open_file(path, Some(pos), window, cx)
                })
                .ok();
            }
        })),
    };
    editpreview::open(spec, handlers, window, cx);
}

/// Applies the checked usages in one workspace edit. The editor that is active takes part with an empty edit, so that it
/// owns the Undo of every file; with no editor open, the first file is opened once the edit is applied.
fn apply(
    me: &WeakEntity<Workspace>,
    backend: &Backend,
    scan: &ReplaceScan,
    usages: Vec<ReplaceUsage>,
    unmigrated: Vec<IpcPath>,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<(), String>> {
    let Some(first) = usages.first().map(|u| u.path.0.clone()) else {
        return Task::ready(Err("Check at least one usage".into()));
    };
    // Only a writable file of the disk can take part in the edit.
    let anchor = me
        .update(cx, |ws, cx| {
            ws.active_editor(cx).and_then(|v| {
                let v = v.read(cx);
                (!v.read_only && v.path.is_file()).then(|| v.path.clone())
            })
        })
        .ok()
        .flatten();
    let anchored = anchor.is_some();
    let (name, imports) = (scan.name.clone(), scan.imports.clone());
    let task = backend.call(cx, move |host, w| async move {
        let edit =
            ops::lsp::lsp_kotlin_replace_edit(&host, &w, name, imports, usages, unmigrated, anchor.map(Into::into))
                .await?;
        ops::lsp::apply_workspace_edit(&host, &w, edit).await
    });
    let me = me.clone();
    window.spawn(cx, async move |cx| {
        task.await.map_err(|e| e.message)?;
        if !anchored {
            cx.update(|window, cx| me.update(cx, |ws, cx| ws.open_file(first, None, window, cx))).ok();
        }
        Ok(())
    })
}
