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
    CancellationToken, DocId, FileEdit, IdeError, IdeResult, IpcPath, LanguageId, OutlineItem, Pos, Range, RequestId,
    SymbolKind, TextEdit, WorkspaceEdit,
};
use ide_language::{JavaToKotlin, Syntax, TsClient, TsDeclared, TsPlanItem, insertion_text, plan_insertion};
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

/// A function or method of a file and its whole extent.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, specta::Type)]
pub struct FunctionExtent {
    pub name: String,
    pub range: Range,
}

/// The functions, methods and constructors `path` declares, an enclosing one before those nested in
/// it, from the syntax tree: which function a search result is in. An open buffer wins over disk;
/// a file without a grammar, or too large to parse, has none.
#[command(trust = always)]
pub async fn syntax_functions(host: &Host, window: &str, path: PathBuf) -> IdeResult<Vec<FunctionExtent>> {
    let project = host.project(window)?;
    let syntax = host.syntax();
    blocking(move || {
        let mut found = Vec::new();
        if let Some(doc) = project.documents.by_path(&path) {
            let snap = project.documents.text_snapshot(doc)?;
            if !snap.large {
                push_functions(&project.syntax.outline(doc, &snap.language, snap.version, &snap.text), &mut found);
            }
        } else if std::fs::metadata(&path)?.len() <= project.documents.max_code_insight_bytes() {
            let text = project.text_of(&path)?;
            let language = project.languages.detect(&path, text.lines().next());
            push_functions(&syntax.outline(&language, &text), &mut found);
        }
        Ok(found)
    })
    .await
}

fn push_functions(items: &[OutlineItem], found: &mut Vec<FunctionExtent>) {
    for item in items {
        if matches!(item.kind, SymbolKind::Function | SymbolKind::Method | SymbolKind::Constructor) {
            found.push(FunctionExtent { name: item.name.clone(), range: item.range });
        }
        push_functions(&item.children, found);
    }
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

/// Preview of a TypeScript client for the Spring handler at the caret: the client, and what the destination file
/// makes of each piece. Nothing runs and nothing is written.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct KotlinTsPreview {
    pub client: TsClient,
    /// `Transport`, the interfaces and the function, in the order they are written.
    pub items: Vec<TsPlanItem>,
    pub destination: Option<IpcPath>,
}

const KOTLIN_FILE_LIMIT: usize = 20_000;
const KOTLIN_BYTES_LIMIT: usize = 128 * 1024 * 1024;

/// The texts of the project's Kotlin files (the editor's text for an open one), by the project's ignore rules and
/// excludes, and whether the limits left some out.
fn kotlin_texts(project: &Project) -> (Vec<String>, bool) {
    let paths = std::sync::Mutex::new(Vec::new());
    let truncated = std::sync::atomic::AtomicBool::new(false);
    ide_vfs::walk_files(&project.root, &project.search_excludes_in(&project.root), |path| {
        if path.extension().is_some_and(|e| e == "kt") {
            match paths.lock() {
                Ok(mut paths) if paths.len() < KOTLIN_FILE_LIMIT => paths.push(path.to_path_buf()),
                _ => truncated.store(true, std::sync::atomic::Ordering::Relaxed),
            }
        }
    });
    let mut paths = paths.into_inner().unwrap_or_default();
    paths.sort();
    let (mut out, mut bytes) = (Vec::new(), 0);
    let mut truncated = truncated.into_inner();
    for path in paths {
        if bytes >= KOTLIN_BYTES_LIMIT {
            truncated = true;
            break;
        }
        if let Ok(text) = project.text_of(&path) {
            bytes += text.len();
            out.push(text);
        }
    }
    (out, truncated)
}

fn byte_at(text: &str, pos: Pos) -> usize {
    let mut start = 0;
    for _ in 0..pos.line {
        match text[start..].find('\n') {
            Some(i) => start += i + 1,
            None => return text.len(),
        }
    }
    let line = text[start..].split('\n').next().unwrap_or("");
    let mut units = 0;
    for (i, c) in line.char_indices() {
        if units >= pos.col as usize {
            return start + i;
        }
        units += c.len_utf16();
    }
    start + line.len()
}

/// The TypeScript file a client goes into: inside the project, `.ts`-like, not a folder.
fn ts_destination(root: &std::path::Path, destination: &std::path::Path) -> IdeResult<PathBuf> {
    let joined = if destination.is_absolute() { destination.to_path_buf() } else { root.join(destination) };
    let mut path = PathBuf::new();
    for part in joined.components() {
        match part {
            std::path::Component::ParentDir => {
                path.pop();
            }
            std::path::Component::CurDir => {}
            part => path.push(part),
        }
    }
    if !path.starts_with(root) {
        return Err(IdeError::invalid("the destination must be a file of the project"));
    }
    if !path.extension().is_some_and(|e| matches!(e.to_str(), Some("ts" | "tsx" | "mts" | "cts"))) {
        return Err(IdeError::invalid("the destination must be a TypeScript file (.ts)"));
    }
    if path.is_dir() {
        return Err(IdeError::invalid("the destination is a folder"));
    }
    Ok(path)
}

fn declared_in(project: &Project, syntax: &Syntax, path: &std::path::Path) -> IdeResult<Vec<TsDeclared>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = project.text_of(path)?;
    let tsx = path.extension().is_some_and(|e| e == "tsx");
    syntax.typescript_declared(&text, tsx).map_err(|why| IdeError::invalid(format!("the destination {why}")))
}

/// The route (`POST /api/orders`) of the Spring handler at `pos` of the Kotlin file `path`, or why there is none.
/// Reads the file only, so the action can answer at once before it asks where the client goes.
#[command(trust = always)]
pub async fn syntax_kotlin_ts_handler(host: &Host, window: &str, path: PathBuf, pos: Pos) -> IdeResult<String> {
    let project = host.project(window)?;
    let syntax = host.syntax();
    blocking(move || {
        let text = project.text_of(&path)?;
        let handler = syntax
            .kotlin_handler_at(&LanguageId::new("kotlin"), &text, byte_at(&text, pos))
            .map_err(IdeError::invalid)?;
        Ok(format!("{} {}", handler.method, handler.path))
    })
    .await
}

/// Code › Generate TypeScript Client: reads the Spring handler at `pos` of the Kotlin file `path` and its DTOs from
/// the project's Kotlin files, and checks `destination` (a project `.ts` file, new or existing) for names the client
/// would collide with. Refuses with the reason when the caret is not in a handler that can be typed.
#[command(trust = always)]
pub async fn syntax_kotlin_ts_client(
    host: &Host,
    window: &str,
    path: PathBuf,
    pos: Pos,
    destination: Option<PathBuf>,
) -> IdeResult<KotlinTsPreview> {
    let project = host.project(window)?;
    let syntax = host.syntax();
    blocking(move || {
        let text = project.text_of(&path)?;
        let lang = LanguageId::new("kotlin");
        let handler = syntax.kotlin_handler_at(&lang, &text, byte_at(&text, pos)).map_err(IdeError::invalid)?;
        let unit =
            syntax.kotlin_unit(&lang, &text).ok_or_else(|| IdeError::unavailable("no Kotlin grammar is loaded"))?;
        let (files, truncated) = kotlin_texts(&project);
        let mut client = ide_language::kotlin_ts_client(&handler, &unit, &mut |name| {
            files.iter().filter(|t| t.contains(name)).filter_map(|t| syntax.kotlin_unit(&lang, t)).collect()
        });
        if truncated {
            client.notes.push(format!(
                "only the first {KOTLIN_FILE_LIMIT} Kotlin files or {} MB were searched for DTOs",
                KOTLIN_BYTES_LIMIT >> 20
            ));
        }
        let destination = destination.map(|d| ts_destination(&project.root, &d)).transpose()?;
        let existing = match &destination {
            Some(d) => declared_in(&project, &syntax, d)?,
            None => Vec::new(),
        };
        let items = plan_insertion(&client, &existing);
        Ok(KotlinTsPreview { client, items, destination: destination.map(Into::into) })
    })
    .await
}

/// The edit that appends the `include`d new pieces of `client` to `destination` (created when it is missing), checked
/// against the file as it is now. Never replaces existing text. Not applied.
#[command(trust = always)]
pub async fn syntax_kotlin_ts_insert(
    host: &Host,
    window: &str,
    client: TsClient,
    destination: PathBuf,
    include: Vec<String>,
) -> IdeResult<WorkspaceEdit> {
    let project = host.project(window)?;
    let syntax = host.syntax();
    blocking(move || {
        if !client.problems.is_empty() {
            return Err(IdeError::invalid("the client has problems: fix them first"));
        }
        let path = ts_destination(&project.root, &destination)?;
        let existing = declared_in(&project, &syntax, &path)?;
        let body = insertion_text(&plan_insertion(&client, &existing), &include).map_err(IdeError::invalid)?;
        let mut files = Vec::new();
        let text = if path.exists() {
            project.text_of(&path)?
        } else {
            files.push(FileEdit::Create { path: path.clone().into(), overwrite: false });
            String::new()
        };
        let separator = if text.is_empty() {
            ""
        } else if text.ends_with('\n') {
            "\n"
        } else {
            "\n\n"
        };
        let end = end_of(&text);
        files.push(FileEdit::Edit {
            path: path.into(),
            edits: vec![TextEdit { range: Range::new(end, end), new_text: format!("{separator}{body}") }],
            version: None,
        });
        let mut edit = WorkspaceEdit { files, ..Default::default() };
        project.documents.prepare_workspace_edit(&mut edit)?;
        Ok(edit)
    })
    .await
}

ide_command::domain!(
    syntax:
    syntax_errors,
    syntax_expression_at,
    syntax_functions,
    syntax_identifiers,
    syntax_identifiers_in_files,
    syntax_java_file_to_kotlin,
    syntax_java_fragment_to_kotlin,
    syntax_kotlin_ts_client,
    syntax_kotlin_ts_handler,
    syntax_kotlin_ts_insert,
    syntax_locals,
    syntax_node_at,
    syntax_structural_ranges,
    syntax_support,
);
