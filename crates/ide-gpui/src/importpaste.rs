//! Imports on paste (`editor/lsp/importsOnPaste.ts`): after a paste, the unresolved names inside the pasted text get the
//! import fix the language server offers. The fixes are applied at once or offered in a list, by `editor.autoImport.importsOnPaste`.

use crate::actions::smart;
use crate::editor::DocView;
use crate::lsp::{self, Slot};
use crate::prompt::Level;
use gpui_kit::*;
use ide_core::editor_settings::ImportsOnPaste;
use ide_core::{DocId, FileEdit, IdeResult, Pos, Range as PosRange, RequestId, TextEdit, WorkspaceEdit};
use ide_lsp::types::CodeAction;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(8);
const SETTLE: Duration = Duration::from_millis(200);

#[derive(Clone, Debug)]
pub struct Fix {
    pub title: String,
    pub action: CodeAction,
}

/// A paste that waits for its diagnostics: where the text went (byte ranges and what they hold, so an edit cancels it).
pub struct Pasted {
    id: u64,
    ranges: Vec<(Range<usize>, String)>,
    settle: u64,
    running: bool,
    /// Diagnostics came while the host was still taking the pasted text: they may be about it.
    early: bool,
    slot: Slot,
    pub found: Vec<Fix>,
}

const NAME: &str = r"cannot find (?:name|namespace|type|value|function|macro|trait|module)|cannot be resolved|failed to resolve|unresolved (?:reference|name|type|symbol|import)|use of undeclared|undeclared (?:name|identifier)|undefined(?::| (?:name|variable))|not defined|unknown (?:identifier|symbol|type|name)|does not exist in (?:the )?current context|type or namespace name .+ could not be found";
const CODE: &str = r"^(?:2304|2552|2503|reportUndefinedVariable|UNRESOLVED_REFERENCE|undeclared_var_use|E0405|E0412|E0422|E0425|E0432|E0433|CS0103|CS0246)$";
const FIX: &str = r"^(?:(?:add|insert|update) (?:an? )?import\b|import\b|add .+ to (?:an? )?existing import\b)";
const USING: &str = r"^using (?:static )?[\w.]+;$";

fn re(src: &'static str, cell: &'static std::sync::OnceLock<regex::Regex>, case: bool) -> &'static regex::Regex {
    cell.get_or_init(|| regex::RegexBuilder::new(src).case_insensitive(case).build().unwrap())
}

/// The unresolved-name problems that lie inside the pasted ranges.
pub fn pasted_diagnostics(ranges: &[PosRange], items: &[ide_core::Diagnostic]) -> Vec<ide_core::Diagnostic> {
    static A: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static B: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    items
        .iter()
        .filter(|d| {
            let name = re(NAME, &A, true).is_match(&d.message);
            let code = d.code.as_deref().is_some_and(|c| re(CODE, &B, false).is_match(c));
            !d.unnecessary
                && !d.deprecated
                && (name || code)
                && d.range.start < d.range.end
                && ranges.iter().any(|r| r.start <= d.range.start && d.range.end <= r.end)
        })
        .cloned()
        .collect()
}

/// The single import fix among `actions`, if exactly one exists.
pub fn pasted_import(actions: &[CodeAction]) -> Option<&CodeAction> {
    static A: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static B: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let mut imports = actions.iter().filter(|a| {
        a.disabled_reason.is_none()
            && a.kind.as_deref().is_none_or(|k| k == "quickfix" || k.starts_with("quickfix."))
            && (re(FIX, &A, true).is_match(&a.title) || re(USING, &B, false).is_match(&a.title))
            && !a.title.to_lowercase().starts_with("import all")
            && !a.title.to_lowercase().starts_with("import missing")
    });
    let one = imports.next()?;
    imports.next().is_none().then_some(one)
}

/// The actions that fix `problem`: all of them when the server names no problem, else those that name this one.
pub fn actions_for<'a>(actions: &'a [CodeAction], problem: &ide_core::Diagnostic) -> Vec<&'a CodeAction> {
    if actions.iter().all(|a| a.diagnostics.is_empty()) {
        return actions.iter().collect();
    }
    actions
        .iter()
        .filter(|a| {
            a.diagnostics.iter().any(|d| {
                d.message == problem.message
                    && d.range == problem.range
                    && (d.code.is_none() || problem.code.is_none() || d.code == problem.code)
                    && (d.source.is_none() || problem.source.is_none() || d.source == problem.source)
            })
        })
        .collect()
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

/// One edit of `path` from the edits of several fixes made against one snapshot; `None` when they clash.
pub fn merge(path: &Path, fixes: &[&CodeAction]) -> Option<WorkspaceEdit> {
    let mut edits: Vec<TextEdit> = Vec::new();
    let mut checks: Vec<(PathBuf, String)> = Vec::new();
    let mut version: Option<i32> = None;
    for fix in fixes {
        let edit = fix.edit.as_ref().filter(|e| !e.files.is_empty())?;
        for p in &edit.preconditions {
            match checks.iter().find(|(c, _)| *c == p.path.0) {
                Some((_, hash)) if *hash != p.hash => return None,
                Some(_) => {}
                None => checks.push((p.path.0.clone(), p.hash.clone())),
            }
        }
        for file in &edit.files {
            let FileEdit::Edit { path: p, edits: list, version: v } = file else { return None };
            if !same_file(&p.0, path) || list.is_empty() {
                return None;
            }
            if let (Some(a), Some(b)) = (version, v)
                && a != *b
            {
                return None;
            }
            version = version.or(*v);
            for e in list {
                if e.new_text.trim().is_empty() || e.range.start > e.range.end {
                    return None;
                }
                if !edits.contains(e) {
                    edits.push(e.clone());
                }
            }
        }
    }
    edits.sort_by_key(|e| (e.range.start, e.range.end));
    let mut merged: Vec<TextEdit> = Vec::new();
    for e in edits {
        if let Some(prev) = merged.last_mut() {
            let both_insert = prev.range.start == prev.range.end && e.range.start == e.range.end;
            if prev.range.start == e.range.start && both_insert {
                if !prev.new_text.ends_with('\n') || !e.new_text.ends_with('\n') {
                    return None;
                }
                prev.new_text.push_str(&e.new_text);
                continue;
            }
            if prev.range.start == e.range.start || e.range.start < prev.range.end {
                return None;
            }
        }
        merged.push(e);
    }
    (!merged.is_empty()).then(|| WorkspaceEdit {
        files: vec![FileEdit::Edit { path: path.to_path_buf().into(), edits: merged, version }],
        preconditions: checks
            .into_iter()
            .map(|(p, hash)| ide_core::WorkspaceEditPrecondition { path: p.into(), hash })
            .collect(),
    })
}

/// Some servers (typescript-language-server) carry an import fix as a command whose arguments hold an LSP WorkspaceEdit;
/// lifted into the action's edit when it only edits `path`.
pub fn with_command_edit(mut action: CodeAction, path: &Path) -> CodeAction {
    let Some(command) = action.command.as_ref().filter(|_| action.edit.is_none()) else { return action };
    let mut files = Vec::new();
    for raw in &command.arguments {
        let arg = match raw {
            serde_json::Value::String(s) => match serde_json::from_str(s) {
                Ok(v) => v,
                Err(_) => continue,
            },
            v => v.clone(),
        };
        let mut docs: Vec<(String, Option<i32>, Vec<serde_json::Value>)> = Vec::new();
        if let Some(changes) = arg.get("documentChanges").and_then(|c| c.as_array()) {
            for c in changes {
                let (Some(uri), Some(edits)) = (
                    c.pointer("/textDocument/uri").and_then(|u| u.as_str()),
                    c.get("edits").and_then(|e| e.as_array()),
                ) else {
                    return action;
                };
                let version = c.pointer("/textDocument/version").and_then(|v| v.as_i64()).map(|v| v as i32);
                docs.push((uri.to_owned(), version, edits.clone()));
            }
        } else if let Some(changes) = arg.get("changes").and_then(|c| c.as_object()) {
            for (uri, edits) in changes {
                docs.push((uri.clone(), None, edits.as_array().cloned().unwrap_or_default()));
            }
        }
        for (uri, version, edits) in docs {
            let Some(file) =
                uri.parse::<lsp_types::Uri>().ok().map(|u| lsp::path_of(&u)).filter(|f| same_file(f, path))
            else {
                return action;
            };
            let pos = |v: &serde_json::Value| {
                Some(Pos::new(v.get("line")?.as_u64()? as u32, v.get("character")?.as_u64()? as u32))
            };
            let mut list = Vec::new();
            for e in &edits {
                let (Some(start), Some(end), Some(text)) = (
                    e.pointer("/range/start").and_then(pos),
                    e.pointer("/range/end").and_then(pos),
                    e.get("newText").and_then(|t| t.as_str()),
                ) else {
                    return action;
                };
                list.push(TextEdit { range: PosRange::new(start, end), new_text: text.to_owned() });
            }
            files.push(FileEdit::Edit { path: file.into(), edits: list, version });
        }
    }
    if !files.is_empty() {
        action.edit = Some(WorkspaceEdit { files, preconditions: Vec::new() });
    }
    action
}

/// Where the edits (ascending, disjoint, against the old text) put what they insert.
pub fn inserted(edits: &[(Range<usize>, String)]) -> Vec<(Range<usize>, String)> {
    let mut shift = 0isize;
    let mut out = Vec::new();
    for (r, x) in edits {
        let start = (r.start as isize + shift) as usize;
        if !x.is_empty() {
            out.push((start..start + x.len(), x.clone()));
        }
        shift += x.len() as isize - r.len() as isize;
    }
    out
}

/// Remembers a paste and waits for the diagnostics of the new text.
pub fn note(view: &mut DocView, ranges: Vec<(Range<usize>, String)>, cx: &mut Context<DocView>) {
    view.pasted = None;
    if view.read_only || ranges.is_empty() || !view.has_provider() {
        return;
    }
    if smart(view, |s| s.editor.auto_import.imports_on_paste.clone()) == ImportsOnPaste::Never {
        return;
    }
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    view.pasted =
        Some(Pasted { id, ranges, settle: 0, running: false, early: false, slot: Slot::default(), found: Vec::new() });
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(WAIT).await;
        this.update(cx, |this, _| {
            if this.pasted.as_ref().is_some_and(|p| p.id == id && p.found.is_empty()) {
                this.pasted = None;
            }
        })
        .ok();
    })
    .detach();
}

fn current(view: &DocView, cx: &App) -> bool {
    let (Some(p), true) = (&view.pasted, !view.read_only) else { return false };
    let text = view.state.read(cx).text().to_string();
    p.ranges.iter().all(|(r, s)| text.get(r.clone()) == Some(s.as_str()))
}

/// The host reported diagnostics for the file: once they stop coming, look for imports.
pub fn published(view: &mut DocView, cx: &mut Context<DocView>) {
    let len = view.state.read(cx).text().len();
    // Only what the host reports after it holds the pasted text counts. A server can report on it before the
    // host has answered the edit: then [`synced`] looks once the answer is in.
    if view.sync_state(len) != Some(true) {
        if let Some(p) = view.pasted.as_mut() {
            p.early = true;
        }
        return;
    }
    let Some(p) = view.pasted.as_mut().filter(|p| !p.running && p.found.is_empty()) else { return };
    p.early = false;
    p.settle += 1;
    let (id, settle) = (p.id, p.settle);
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(SETTLE).await;
        this.update(cx, |this, cx| collect(this, id, settle, cx)).ok();
    })
    .detach();
}

/// The host has answered an edit: diagnostics that came before it are looked at now.
pub fn synced(view: &mut DocView, cx: &mut Context<DocView>) {
    if view.pasted.as_ref().is_some_and(|p| p.early) {
        published(view, cx);
    }
}

fn collect(view: &mut DocView, id: u64, settle: u64, cx: &mut Context<DocView>) {
    if !current(view, cx) {
        view.pasted = None;
        return;
    }
    let synced = view.sync_state(view.state.read(cx).text().len()) == Some(true);
    let Some(p) = view.pasted.as_mut().filter(|p| synced && p.id == id && p.settle == settle && !p.running) else {
        return;
    };
    let text = view.state.read(cx).text().clone();
    let ranges: Vec<PosRange> =
        p.ranges.iter().map(|(r, _)| PosRange::new(lsp::pos_at(&text, r.start), lsp::pos_at(&text, r.end))).collect();
    let items = view.intel.read(cx).diagnostics_for(&view.path);
    let problems = pasted_diagnostics(&ranges, &items);
    if problems.is_empty() {
        return;
    }
    p.running = true;
    let (slot, path, len) = (p.slot.clone(), view.path.clone(), text.len());
    let Some(provider) = view.provider.clone() else { return };
    let task = provider.ask(&slot, len, cx, move |host, w, request, doc| async move {
        find(&host, &w, request, doc, &path, problems).await
    });
    cx.spawn(async move |this, cx| {
        let found = task.await.unwrap_or_default();
        this.update(cx, |this, cx| finish(this, id, found, cx)).ok();
    })
    .detach();
}

/// One import fix per problem (the language server's single "import" quick fix), as long as they all merge into one edit.
async fn find(
    host: &ide_host::Host,
    window: &str,
    request: RequestId,
    doc: DocId,
    path: &Path,
    problems: Vec<ide_core::Diagnostic>,
) -> IdeResult<Vec<Fix>> {
    let mut found: Vec<Fix> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for d in problems {
        if !seen.insert(format!("{:?}", (d.range, &d.message, &d.code, &d.source))) {
            continue;
        }
        let query =
            ide_host::ops::lsp::lsp_code_action_query(host, window, request, doc, d.range, vec!["quickfix".into()])
                .await;
        let Ok(query) = query else { return Ok(Vec::new()) };
        let scoped: Vec<CodeAction> = actions_for(&query.actions, &d).into_iter().cloned().collect();
        let Some(mut fix) = pasted_import(&scoped).cloned().map(|f| with_command_edit(f, path)) else { continue };
        if fix.edit.is_none() {
            match ide_host::ops::lsp::lsp_resolve_code_action(host, window, doc, fix.clone()).await {
                Ok(resolved) => fix = resolved,
                Err(_) => continue,
            }
        }
        fix = with_command_edit(fix, path);
        if pasted_import(std::slice::from_ref(&fix)).is_none() || merge(path, &[&fix]).is_none() {
            continue;
        }
        if found.iter().any(|f| f.action.edit == fix.edit) {
            continue;
        }
        let mut all: Vec<&CodeAction> = found.iter().map(|f| &f.action).collect();
        all.push(&fix);
        if merge(path, &all).is_some() {
            found.push(Fix { title: fix.title.clone(), action: fix });
        }
    }
    Ok(found)
}

/// A later edit of the pasted text drops the pending import.
pub fn edited(view: &mut DocView, cx: &mut Context<DocView>) {
    if view.pasted.is_some() && !current(view, cx) {
        view.pasted = None;
        if listed(view) {
            view.menu = None;
        }
    }
}

fn finish(view: &mut DocView, id: u64, found: Vec<Fix>, cx: &mut Context<DocView>) {
    if view.pasted.as_ref().is_none_or(|p| p.id != id) || !current(view, cx) || found.is_empty() || view.menu.is_some()
    {
        view.pasted = None;
        return;
    }
    if smart(view, |s| s.editor.auto_import.imports_on_paste.clone()) == ImportsOnPaste::Always {
        let all: Vec<usize> = (0..found.len()).collect();
        view.pasted.as_mut().unwrap().found = found;
        return apply(view, &all, cx);
    }
    let s = view.state.read(cx);
    let at = s.cursor();
    let b = s.range_to_bounds(&(at..at)).unwrap_or_default();
    view.pasted.as_mut().unwrap().found = found;
    view.menu = Some(crate::ctxmenu::Menu::Imports(point(b.origin.x, b.origin.y + b.size.height)));
    cx.notify();
}

/// Whether the list of imports is open.
pub fn listed(view: &DocView) -> bool {
    matches!(view.menu, Some(crate::ctxmenu::Menu::Imports(_)))
}

/// The titles the list shows: each import, and all of them when there are several.
pub fn titles(view: &DocView) -> Vec<String> {
    let Some(p) = &view.pasted else { return Vec::new() };
    let mut rows: Vec<String> = p.found.iter().map(|f| f.title.clone()).collect();
    if rows.len() > 1 {
        rows.push("Add All Imports".into());
    }
    rows
}

/// Applies the fixes at `chosen` (indices into `found`) as one edit.
pub fn apply(view: &mut DocView, chosen: &[usize], cx: &mut Context<DocView>) {
    let Some(p) = view.pasted.take() else { return };
    if !current_after(view, &p, cx) {
        return;
    }
    let fixes: Vec<&CodeAction> = chosen.iter().filter_map(|i| p.found.get(*i)).map(|f| &f.action).collect();
    let Some(edit) = merge(&view.path, &fixes) else { return };
    let (host, w) = (view.backend.host.clone(), view.backend.window.clone());
    let task = view
        .backend
        .call_trusted(cx, move |_, _| async move { ide_host::ops::lsp::apply_workspace_edit(&host, &w, edit).await });
    cx.spawn(async move |this, cx| {
        if let Err(e) = task.await {
            this.update(cx, |this, cx| this.say(Level::Info, format!("Imports were not added: {e}"), cx)).ok();
        }
    })
    .detach();
}

fn current_after(view: &DocView, p: &Pasted, cx: &App) -> bool {
    let text = view.state.read(cx).text().to_string();
    !view.read_only && p.ranges.iter().all(|(r, s)| text.get(r.clone()) == Some(s.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::Severity;

    fn diag(msg: &str, code: Option<&str>, r: (u32, u32, u32, u32)) -> ide_core::Diagnostic {
        ide_core::Diagnostic {
            range: PosRange::new(Pos::new(r.0, r.1), Pos::new(r.2, r.3)),
            severity: Severity::Error,
            message: msg.into(),
            source: None,
            code: code.map(Into::into),
            unnecessary: false,
            deprecated: false,
            server: None,
        }
    }

    fn action(title: &str, at: (u32, u32), text: &str) -> CodeAction {
        CodeAction {
            title: title.into(),
            diagnostics: Vec::new(),
            original_diagnostics: None,
            kind: Some("quickfix".into()),
            is_preferred: false,
            disabled_reason: None,
            edit: Some(WorkspaceEdit {
                files: vec![FileEdit::Edit {
                    path: PathBuf::from("/p/a.rs").into(),
                    edits: vec![TextEdit {
                        range: PosRange::new(Pos::new(at.0, at.1), Pos::new(at.0, at.1)),
                        new_text: text.into(),
                    }],
                    version: None,
                }],
                preconditions: Vec::new(),
            }),
            command: None,
            data: None,
            server: ide_core::ServerId(0),
        }
    }

    #[test]
    fn only_unresolved_names_inside_the_pasted_text_count() {
        let pasted = [PosRange::new(Pos::new(2, 0), Pos::new(4, 0))];
        let items = [
            diag("cannot find value `x` in this scope", Some("E0425"), (2, 4, 2, 5)),
            diag("cannot find value `y` in this scope", Some("E0425"), (6, 0, 6, 1)),
            diag("mismatched types", None, (3, 0, 3, 2)),
            diag("whatever", Some("E0433"), (3, 0, 3, 2)),
            diag("cannot be resolved to a type", None, (3, 0, 3, 0)),
        ];
        let kept = pasted_diagnostics(&pasted, &items);
        assert_eq!(kept.iter().map(|d| d.range.start.line).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(kept[1].message, "whatever");
    }

    #[test]
    fn exactly_one_import_fix_is_taken() {
        let one = [action("Import `std::fmt`", (0, 0), "use std::fmt;\n"), action("Make it pub", (0, 0), "pub ")];
        assert_eq!(pasted_import(&one).unwrap().title, "Import `std::fmt`");
        let two = [action("Import `a::X`", (0, 0), "use a::X;\n"), action("Import `b::X`", (0, 0), "use b::X;\n")];
        assert!(pasted_import(&two).is_none());
        assert!(pasted_import(&[action("Import all missing", (0, 0), "x\n")]).is_none());
        assert!(pasted_import(&[action("using System.IO;", (0, 0), "using System.IO;\n")]).is_some());
    }

    #[test]
    fn fixes_at_one_insertion_point_join_into_one_edit() {
        let (a, b) = (action("Import a", (0, 0), "use a::A;\n"), action("Import b", (0, 0), "use b::B;\n"));
        let edit = merge(Path::new("/p/a.rs"), &[&a, &b]).unwrap();
        let FileEdit::Edit { edits, .. } = &edit.files[0] else { panic!() };
        assert_eq!(edits.len(), 1);
        assert_eq!(edits[0].new_text, "use a::A;\nuse b::B;\n");
        let c = action("Import c", (0, 0), "use c::C;");
        assert!(merge(Path::new("/p/a.rs"), &[&a, &c]).is_none());
        assert!(merge(Path::new("/other.rs"), &[&a]).is_none());
    }

    #[test]
    fn inserted_text_is_located_in_the_new_document() {
        let edits = vec![(2..4, "xyz".to_owned()), (8..8, "!".to_owned())];
        assert_eq!(inserted(&edits), vec![(2..5, "xyz".to_owned()), (9..10, "!".to_owned())]);
    }

    #[test]
    fn a_command_with_an_lsp_edit_becomes_the_actions_edit() {
        let mut a = action("Add import from \"./x\"", (0, 0), "");
        a.edit = None;
        a.command = Some(ide_lsp::types::Command {
            title: "t".into(),
            command: "c".into(),
            arguments: vec![serde_json::json!(
                r#"{"changes":{"file:///p/a.rs":[{"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":0}},"newText":"import x;\n"}]}}"#
            )],
        });
        let lifted = with_command_edit(a.clone(), Path::new("/p/a.rs"));
        assert_eq!(merge(Path::new("/p/a.rs"), &[&lifted]).unwrap().files.len(), 1);
        assert!(with_command_edit(a, Path::new("/p/b.rs")).edit.is_none());
    }
}
