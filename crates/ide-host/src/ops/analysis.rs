//! Code analysis over a scope of files: Inspect Code (batch LSP diagnostics),
//! Locate Duplicates and Search / Replace Structurally (`ide-analysis`).
//!
//! Scopes are Find in Files scopes; excluded roots are never analysed. Every
//! command takes a UI-allocated `RequestId` and is cancelled via `cancel_request`.
use crate::Host;
use crate::Project;
use crate::ops::Channel;
use ide_command::command;

use super::blocking;
use ide_analysis::{
    DuplicateOptions, DuplicatesReport, SourceFile, StructuralFile, StructuralQuery, StructuralSummary,
};
use ide_core::{CancellationToken, Diagnostic, DocId, IdeResult, IpcPath, LanguageId, RequestId};
use ide_language::LanguageRegistry;
use ide_lsp::{FileInspection, InspectHost, InspectOptions};
use ide_search::{FileMask, SearchScope};
use ide_workspace::Documents;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

mod govet;
pub use govet::{GoVetFinding, GoVetModule, GoVetReport};

/// Files of `scope`, minus excluded roots and ignored names.
fn files_in_scope(project: &Project, scope: &SearchScope, cancel: &CancellationToken) -> IdeResult<Vec<SourceFile>> {
    let mask = FileMask::new(&[], &project.search_excludes())?;
    Ok(ide_search::scope_files(&project.root, scope, &mask, None, cancel)?
        .into_iter()
        .map(|f| SourceFile { path: f.path, rel_path: f.rel_path })
        .collect())
}

/// Current text of a file (the unsaved buffer when open) and its language.
fn load(project: &Project, languages: &LanguageRegistry, path: &Path) -> Option<(LanguageId, String)> {
    if let Some(doc) = project.documents.by_path(path) {
        let snap = project.documents.text_snapshot(doc).ok()?;
        return (!snap.large).then_some((snap.language, snap.text));
    }
    let loaded = project.documents.load_file(path).ok()?;
    if loaded.binary || loaded.large || loaded.too_large {
        return None;
    }
    let text = ide_text::normalize_line_endings(&loaded.text).into_owned();
    let language = languages.detect(path, text.lines().next());
    Some((language, text))
}

// ---- Inspect Code ----

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InspectedFile {
    pub path: IpcPath,
    pub rel_path: String,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Clone, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InspectSummary {
    /// Files inspected by a language server or reporting structural findings.
    pub files: u32,
    pub problems: u32,
    /// Files in scope no language server serves.
    pub skipped: u32,
    /// Files whose server failed or never became ready.
    pub failed: u32,
    pub cancelled: bool,
    pub elapsed_ms: u32,
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum InspectEvent {
    /// Files about to be inspected.
    Started {
        total: u32,
    },
    /// A file finished (with or without problems).
    File {
        file: InspectedFile,
        done: u32,
    },
    Done {
        summary: InspectSummary,
    },
}

struct DocumentsHost(Arc<Documents>);

impl InspectHost for DocumentsHost {
    fn open(&self, path: &Path) -> IdeResult<(DocId, bool)> {
        let was_open = self.0.by_path(path).is_some();
        Ok((self.0.open(path)?.id, was_open))
    }

    fn close(&self, doc: DocId) {
        self.0.close(doc);
    }
}

/// Run only source analysis, with the same exclusions, unsaved buffers and request lifetime as search.
pub async fn java_analysis(
    host: &Host,
    window: &str,
    request: RequestId,
    scope: SearchScope,
    exclude_tests: bool,
    kind: ide_analysis::java::Analysis,
) -> IdeResult<ide_analysis::java::Report> {
    let project = host.project(window)?;
    let cancel = host.begin_project_read_request(window, request);
    let syntax = host.syntax();
    let result = blocking(move || {
        let mut files = files_in_scope(&project, &scope, &cancel)?;
        if exclude_tests {
            let roots = project.roots();
            files.retain(|file| !roots.is_test(&file.rel_path));
        }
        ide_analysis::java::analyse(&syntax, &files, &|p| load(&project, &project.languages, p), kind, &cancel)
    })
    .await;
    host.end_request(request);
    result
}

/// Check Project with go vet: `go vet -json ./...` in each Go module of the project, one after another.
/// The modules are those of its `go.work`, else the module of `active` or of the project. Cancelling
/// `request` ends the run after the module that is running and keeps the reports of the finished ones.
#[command(trust = trusted)]
pub async fn go_vet_project(
    host: &Host,
    window: &str,
    request: RequestId,
    active: Option<IpcPath>,
) -> IdeResult<GoVetReport> {
    let project = host.project(window)?;
    project.require_trust()?;
    let cancel = host.begin_project_read_request(window, request);
    let result = blocking(move || {
        let (dirs, work) = govet::module_dirs(&project.root, active.as_deref());
        if dirs.is_empty() {
            return Err(ide_core::IdeError::invalid("No Go module found: the project has no go.mod or go.work"));
        }
        let settings = project.settings.effective();
        let (mut report, mut seen) = (GoVetReport::default(), govet::Seen::new());
        for dir in dirs {
            if cancel.is_cancelled() {
                report.cancelled = true;
                break;
            }
            match govet::vet(&project.root, &dir, work.as_deref(), &settings, &cancel, &mut seen) {
                Ok(module) => report.modules.push(module),
                Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {
                    report.cancelled = true;
                    break;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(report)
    })
    .await;
    host.end_request(request);
    result
}

pub fn inspection_query(rule: &ide_core::inspection_settings::StructuralInspection) -> StructuralQuery {
    StructuralQuery {
        pattern: rule.pattern.clone(),
        language: LanguageId::new(&rule.language),
        replacement: rule.replacement.clone(),
        max_matches: 0,
        condition: rule.expression_type.as_ref().map(|ty| ide_analysis::structural::TypeCondition {
            capture: rule.capture.clone().unwrap_or_default(),
            expression_type: ty.clone(),
        }),
    }
}

/// The file a structural edit changes: inside the project and not a link. Another spelling of
/// the same file, such as different letter case on a case-insensitive disk, is that file.
fn edit_target(root: &Path, file: &Path, rel_path: &str) -> IdeResult<PathBuf> {
    let path = dunce::canonicalize(file)?;
    if !path.starts_with(root) || std::fs::symlink_metadata(file)?.file_type().is_symlink() {
        return Err(ide_core::IdeError::invalid(format!(
            "{rel_path} no longer resolves to a file inside the project. Run the search again."
        )));
    }
    Ok(path)
}

/// Prepare the same grouped workspace edit used by refactorings. Check the normalized text
/// after capturing disk/buffer fingerprints, to cover changes during the search too.
pub async fn structural_preview(
    host: &Host,
    window: &str,
    files: Vec<StructuralFile>,
) -> IdeResult<ide_core::WorkspaceEdit> {
    let project = host.project(window)?;
    blocking(move || {
        let mut edit = ide_core::WorkspaceEdit::default();
        let root = dunce::canonicalize(&project.root)?;
        let mut targets = std::collections::BTreeSet::new();
        for file in &files {
            let path = edit_target(&root, &file.path, &file.rel_path)?;
            if !targets.insert(path.clone()) {
                continue;
            }
            let edits = file
                .matches
                .iter()
                .filter_map(|m| Some(ide_core::TextEdit { range: m.range, new_text: m.replacement.clone()? }))
                .collect();
            edit.files.push(ide_core::FileEdit::Edit { path: path.into(), edits, version: None });
        }
        project.documents.prepare_workspace_edit(&mut edit)?;
        for f in files {
            if !load(&project, &project.languages, &f.path)
                .is_some_and(|(_, src)| blake3::hash(src.as_bytes()).to_hex().as_str() == f.source_hash)
            {
                return Err(ide_core::IdeError::invalid(format!(
                    "{} changed during search. Run the search again.",
                    f.rel_path
                )));
            }
        }
        Ok(edit)
    })
    .await
}

// ---- Structural Search ----

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum StructuralEvent {
    File { file: StructuralFile },
    Done { summary: StructuralSummary },
}

#[derive(Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StructuralLanguage {
    pub id: LanguageId,
    pub name: String,
}

/// Inspect Code: diagnostics of every file in `scope` that a language server
/// serves. Files stream through `on_event` as they finish; ends with `Done`.
#[command(trust = trusted)]
pub async fn inspect_code(
    host: &Host,
    window: &str,
    request: RequestId,
    scope: SearchScope,
    on_event: Channel<InspectEvent>,
) -> IdeResult<()> {
    let started = Instant::now();
    let project = host.project(window)?;
    let cancel = host.begin_project_read_request(window, request);
    let syntax = host.syntax();
    let listed = {
        let (project, cancel) = (project.clone(), cancel.clone());
        blocking(move || {
            let files = files_in_scope(&project, &scope, &cancel)?;
            let total = files.len() as u32;
            let findings = Mutex::new(BTreeMap::<PathBuf, (String, Vec<Diagnostic>)>::new());
            for (id, rule) in project.settings.effective().inspections.active() {
                let Some(name) = id.strip_prefix("structural:") else { continue };
                let Some(spec) = &rule.structural else { continue };
                if rule.enabled == Some(false) || cancel.is_cancelled() {
                    continue;
                }
                use ide_core::{Severity, settings::InspectionLevel};
                let severity = match rule.severity.unwrap_or(InspectionLevel::Warning) {
                    InspectionLevel::Error => Severity::Error,
                    InspectionLevel::Warning | InspectionLevel::ServerProblem => Severity::Warning,
                    InspectionLevel::None => Severity::Hint,
                    _ => Severity::Info,
                };
                let mut query = inspection_query(spec);
                query.replacement = None;
                let loader = |p: &Path| load(&project, &project.languages, p);
                let result = ide_analysis::search_structurally(&syntax, &files, &loader, &query, &cancel, &|file| {
                    let mut findings = findings.lock();
                    let (_, items) =
                        findings.entry(file.path.into_path_buf()).or_insert_with(|| (file.rel_path, vec![]));
                    for hit in file.matches {
                        items.push(Diagnostic {
                            range: hit.range,
                            severity,
                            message: name.into(),
                            source: Some("Structural".into()),
                            code: Some(name.into()),
                            server: Some("structural".into()),
                            unnecessary: false,
                            deprecated: false,
                        });
                    }
                });
                if let Err(err) = result {
                    // A manually edited or imported profile may contain a broken rule.
                    // Do not lose the other inspections or send it to a language server.
                    tracing::warn!("Skipping invalid structural inspection {name}: {}", err.message);
                }
            }
            let findings = findings.into_inner();
            let rel: std::collections::HashMap<_, _> =
                files.into_iter().filter(|f| project.lsp.serves_path(&f.path)).map(|f| (f.path, f.rel_path)).collect();
            Ok((total, rel, findings))
        })
        .await
    };
    let (total_in_scope, rel, mut findings) = match listed {
        Ok(files) => files,
        Err(e) => {
            host.end_request(request);
            return Err(e);
        }
    };
    let mut summary = InspectSummary::default();
    let only_structural: Vec<_> = findings.keys().filter(|p| !rel.contains_key(*p)).cloned().collect();
    let total = (rel.len() + only_structural.len()) as u32;
    summary.skipped = total_in_scope - total;
    let _ = on_event.send(InspectEvent::Started { total });
    // Files without an LSP can still have syntax inspections.
    for path in only_structural {
        if cancel.is_cancelled() {
            break;
        }
        let Some((rel_path, diagnostics)) = findings.remove(&path) else { continue };
        summary.problems += diagnostics.len() as u32;
        summary.files += 1;
        let file = InspectedFile { path: path.into(), rel_path, diagnostics };
        let _ = on_event.send(InspectEvent::File { file, done: summary.files });
    }

    let mut paths: Vec<_> = rel.keys().cloned().collect();
    paths.sort();
    let tally = Mutex::new(summary.clone());
    let done = std::sync::atomic::AtomicU32::new(summary.files);
    let docs = Arc::new(DocumentsHost(project.documents.clone()));
    project
        .lsp
        .inspect_files(docs, paths, InspectOptions::default(), cancel.clone(), &|path, outcome| {
            let done = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let mut diagnostics = {
                let mut t = tally.lock();
                match outcome {
                    FileInspection::Inspected(items) => {
                        t.files += 1;
                        t.problems += items.len() as u32;
                        items
                    }
                    FileInspection::NoServer => {
                        if findings.contains_key(&path) {
                            t.files += 1
                        } else {
                            t.skipped += 1
                        }
                        Vec::new()
                    }
                    FileInspection::Failed(message) => {
                        tracing::debug!("inspect {}: {message}", path.display());
                        t.failed += 1;
                        Vec::new()
                    }
                }
            };
            if let Some((_, items)) = findings.get(&path) {
                tally.lock().problems += items.len() as u32;
                diagnostics.extend(items.iter().cloned());
            }
            let rel_path = rel.get(&path).cloned().unwrap_or_default();
            let file = InspectedFile { path: IpcPath(path), rel_path, diagnostics };
            let _ = on_event.send(InspectEvent::File { file, done });
        })
        .await;
    host.end_request(request);
    summary = tally.into_inner();
    summary.cancelled = cancel.is_cancelled();
    summary.elapsed_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    let _ = on_event.send(InspectEvent::Done { summary });
    Ok(())
}

/// Locate Duplicates over the files of `scope`.
#[command(trust = always)]
pub async fn analysis_locate_duplicates(
    host: &Host,
    window: &str,
    request: RequestId,
    scope: SearchScope,
    options: DuplicateOptions,
) -> IdeResult<DuplicatesReport> {
    let project = host.project(window)?;
    let cancel = host.begin_project_read_request(window, request);
    let languages = project.languages.clone();
    let syntax = host.syntax();
    let result = blocking(move || {
        let files = files_in_scope(&project, &scope, &cancel)?;
        let loader = |p: &Path| load(&project, &languages, p);
        Ok(ide_analysis::find_duplicates(&syntax, &files, &loader, &options, &cancel))
    })
    .await;
    host.end_request(request);
    result
}

/// Languages Search Structurally supports (those with a bundled grammar).
#[command(trust = always)]
pub async fn structural_languages(host: &Host) -> IdeResult<Vec<StructuralLanguage>> {
    let syntax = host.syntax();
    let mut out: Vec<StructuralLanguage> = host
        .languages
        .all()
        .into_iter()
        .filter(|c| syntax.supports(&c.id))
        .map(|c| StructuralLanguage { id: c.id, name: c.name })
        .collect();
    out.sort_by_key(|l| l.name.to_lowercase());
    Ok(out)
}

/// Checks a structural search template (and language) while the user types.
#[command(trust = always)]
pub async fn structural_validate(host: &Host, query: StructuralQuery) -> IdeResult<()> {
    let syntax = host.syntax();
    blocking(move || ide_analysis::validate_structural(&syntax, &query)).await
}

/// Search Structurally over `scope`; files with matches stream through
/// `on_event`, ending with `Done`. With a replacement, matches carry their
/// replacement text (applied by the UI as a workspace edit).
#[command(trust = always)]
pub async fn structural_search(
    host: &Host,
    window: &str,
    request: RequestId,
    scope: SearchScope,
    query: StructuralQuery,
    on_event: Channel<StructuralEvent>,
) -> IdeResult<()> {
    let project = host.project(window)?;
    let cancel = host.begin_project_read_request(window, request);
    let languages = project.languages.clone();
    let syntax = host.syntax();
    let events = on_event.clone();
    let result = blocking(move || {
        let files = files_in_scope(&project, &scope, &cancel)?;
        let loader = |p: &Path| load(&project, &languages, p);
        ide_analysis::search_structurally(&syntax, &files, &loader, &query, &cancel, &|file| {
            let _ = events.send(StructuralEvent::File { file });
        })
    })
    .await;
    host.end_request(request);
    let _ = on_event.send(StructuralEvent::Done { summary: result? });
    Ok(())
}

ide_command::domain!(
    analysis:
    analysis_locate_duplicates,
    go_vet_project,
    inspect_code,
    structural_languages,
    structural_search,
    structural_validate,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structural_edits_accept_another_spelling_of_a_project_file_but_not_links() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap().join("project");
        let outside = root.with_file_name("outside");
        for folder in [root.join("src"), outside.clone()] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let file = root.join("src/A.java");
        std::fs::write(&file, "class A {}").unwrap();
        std::fs::write(outside.join("B.java"), "class B {}").unwrap();
        let target = |path: &Path| edit_target(&root, path, "file");
        assert_eq!(target(&file).unwrap(), file);
        assert_eq!(target(&root.join("src/../src/A.java")).unwrap(), file);
        #[cfg(any(target_os = "macos", windows))]
        assert_eq!(target(&root.join("SRC/a.JAVA")).unwrap(), file);
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(root.join("src"), root.join("alias")).unwrap();
            symlink(&file, root.join("link.java")).unwrap();
            symlink(&outside, root.join("out")).unwrap();
            assert_eq!(target(&root.join("alias/A.java")).unwrap(), file);
            assert!(target(&root.join("link.java")).is_err());
            assert!(target(&root.join("out/B.java")).is_err());
        }
    }
}
