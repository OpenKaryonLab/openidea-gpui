//! Tree-sitter structure queries (`ide-syntax`): the fallback editor features
//! use when the language server is unavailable, not ready or failing.
//!
//! All positions are 0-based lines / UTF-16 columns. Document queries run on
//! the blocking pool against the document's cached, incrementally re-parsed
//! tree; an optional `request` id makes them cancellable via `cancel_request`.
//! Languages without a grammar (and documents too large to parse) reject with
//! `unavailable`.
use crate::Host;
use crate::Project;
use ide_command::command;

use super::blocking;
use ide_core::{
    CancellationToken, DocId, FileEdit, IdeError, IdeResult, IpcPath, LanguageId, Pos, Range, RequestId, TextEdit,
    WorkspaceEdit,
};
use ide_language::JavaToKotlin;
use ide_syntax::{
    ExpressionAt, FileIdentifiers, IdentifierOccurrence, Locals, NodeAt, Snapshot, StructuralRanges, StructureResult,
    StructureService, StructureSupport, SyntaxErrors,
};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::PathBuf;
use std::sync::Arc;

/// Runs `f` on the current snapshot of `doc` off the command thread.
async fn on_doc<T: Send + 'static>(
    host: &Host,
    window: &str,
    doc: DocId,
    request: Option<RequestId>,
    f: impl FnOnce(&StructureService, &Snapshot, &CancellationToken) -> StructureResult<T> + Send + 'static,
) -> IdeResult<T> {
    let project: Arc<Project> = host.project(window)?;
    let cancel = request.map_or_else(CancellationToken::new, |id| host.begin_request(id));
    let result = blocking(move || {
        let snap = project.documents.text_snapshot(doc)?;
        if snap.large {
            return Err(IdeError::unavailable("file is too large for syntax analysis"));
        }
        let s = Snapshot::doc(doc, snap.version, &snap.language, &snap.text);
        Ok(f(&project.structure, &s, &cancel)?)
    })
    .await;
    if let Some(id) = request {
        host.end_request(id);
    }
    result
}

/// What the structure service supports for a language (`tree`: every query,
/// `locals`: scope analysis).
#[command(trust = always)]
pub fn syntax_support(host: &Host, window: &str, language: LanguageId) -> IdeResult<StructureSupport> {
    Ok(host.project(window)?.structure.support(&language))
}

/// The smallest named node covering `range`, with its ancestors (parent first).
#[command(trust = always)]
pub async fn syntax_node_at(
    host: &Host,
    window: &str,
    doc: DocId,
    range: Range,
    request: Option<RequestId>,
) -> IdeResult<Option<NodeAt>> {
    on_doc(host, window, doc, request, move |s, snap, c| s.node_at(snap, range, c)).await
}

/// The expression a selection denotes (exact or minimally enclosing), with its
/// statement, block and caret candidates.
#[command(trust = always)]
pub async fn syntax_expression_at(
    host: &Host,
    window: &str,
    doc: DocId,
    range: Range,
    request: Option<RequestId>,
) -> IdeResult<ExpressionAt> {
    on_doc(host, window, doc, request, move |s, snap, c| s.expression_at(snap, range, c)).await
}

/// `ERROR` / `MISSING` nodes (e.g. a missing `;`) in document order.
#[command(trust = always)]
pub async fn syntax_errors(
    host: &Host,
    window: &str,
    doc: DocId,
    request: Option<RequestId>,
) -> IdeResult<SyntaxErrors> {
    on_doc(host, window, doc, request, |s, snap, c| s.syntax_errors(snap, c)).await
}

/// Scope analysis of the identifier at `pos`: its local definition and
/// references, or why it is not a local.
#[command(trust = always)]
pub async fn syntax_locals(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    request: Option<RequestId>,
) -> IdeResult<Locals> {
    on_doc(host, window, doc, request, move |s, snap, c| s.locals(snap, pos, c)).await
}

/// Identifier tokens spelled `name` in a document, excluding comments and strings.
#[command(trust = always)]
pub async fn syntax_identifiers(
    host: &Host,
    window: &str,
    doc: DocId,
    name: String,
    request: Option<RequestId>,
) -> IdeResult<Vec<IdentifierOccurrence>> {
    on_doc(host, window, doc, request, move |s, snap, c| s.identifiers_named(snap, &name, c)).await
}

/// [`syntax_identifiers`] over files (open buffers win over disk); files
/// without occurrences or without a grammar are left out. Cancellable.
#[command(trust = always)]
pub async fn syntax_identifiers_in_files(
    host: &Host,
    window: &str,
    paths: Vec<PathBuf>,
    name: String,
    request: RequestId,
) -> IdeResult<Vec<FileIdentifiers>> {
    let project = host.project(window)?;
    let languages = project.languages.clone();
    let cancel = host.begin_request(request);
    let result = blocking(move || {
        let load = |path: &std::path::Path| {
            if let Some(doc) = project.documents.by_path(path) {
                let snap = project.documents.text_snapshot(doc).ok()?;
                return (!snap.large).then_some((snap.language, Some((doc, snap.version)), snap.text));
            }
            let text = project.text_of(path).ok()?;
            let first_line = text.lines().next();
            Some((languages.detect(path, first_line), None, text))
        };
        Ok(project.structure.identifiers_in_files(&paths, &name, load, &cancel)?)
    })
    .await;
    host.end_request(request);
    result
}

/// Extend Selection chain plus statement / declaration ranges at `pos`
/// (Move Statement, Complete Statement for languages without a Lezer grammar).
#[command(trust = always)]
pub async fn syntax_structural_ranges(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    request: Option<RequestId>,
) -> IdeResult<StructuralRanges> {
    on_doc(host, window, doc, request, move |s, snap, c| s.structural_ranges(snap, pos, c)).await
}

/// Code › Convert Java File to Kotlin File: the edit that rewrites `path` as Kotlin and renames it
/// to `.kt` (not applied), with what was left as commented Java.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct JavaFileToKotlin {
    pub edit: WorkspaceEdit,
    pub target: IpcPath,
    pub problems: Vec<String>,
}

#[command(trust = trusted)]
pub async fn syntax_java_file_to_kotlin(host: &Host, window: &str, path: PathBuf) -> IdeResult<JavaFileToKotlin> {
    let project = host.project(window)?;
    let syntax = host.syntax();
    blocking(move || {
        if path.extension().is_none_or(|e| e != "java") {
            return Err(IdeError::invalid("only a .java file can be converted to Kotlin"));
        }
        let target = path.with_extension("kt");
        if target.exists() {
            let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return Err(IdeError::invalid(format!("{name} already exists")));
        }
        let text = project.text_of(&path)?;
        let out = syntax.java_to_kotlin(&text).ok_or_else(|| IdeError::unavailable("no Java grammar is loaded"))?;
        let mut edit = WorkspaceEdit {
            files: vec![
                FileEdit::Edit {
                    path: path.clone().into(),
                    edits: vec![TextEdit { range: Range::new(Pos::new(0, 0), end_of(&text)), new_text: out.text }],
                    version: None,
                },
                FileEdit::Rename { from: path.into(), to: target.clone().into() },
            ],
            ..Default::default()
        };
        project.documents.prepare_workspace_edit(&mut edit)?;
        Ok(JavaFileToKotlin { edit, target: target.into(), problems: out.problems })
    })
    .await
}

/// Java code pasted into a Kotlin file, as Kotlin; `None` when the text is not Java.
#[command(trust = always)]
pub async fn syntax_java_fragment_to_kotlin(host: &Host, text: String) -> IdeResult<Option<JavaToKotlin>> {
    let syntax = host.syntax();
    blocking(move || Ok(syntax.java_fragment_to_kotlin(&text))).await
}

/// The position after the last character of `text`.
fn end_of(text: &str) -> Pos {
    let line = text.matches('\n').count() as u32;
    let last = text.rsplit('\n').next().unwrap_or("");
    Pos::new(line, last.encode_utf16().count() as u32)
}

ide_command::domain!(
    syntax:
    syntax_errors,
    syntax_expression_at,
    syntax_java_file_to_kotlin,
    syntax_java_fragment_to_kotlin,
    syntax_identifiers,
    syntax_identifiers_in_files,
    syntax_locals,
    syntax_node_at,
    syntax_structural_ranges,
    syntax_support,
);
