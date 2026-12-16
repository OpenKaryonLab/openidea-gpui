//! Replace Deprecated Usages for Kotlin: the usages of a `@Deprecated(…, ReplaceWith(…))` declaration come from the
//! language server's references of the resolved declaration, never from a scan by name. Each is rewritten with
//! `ide_language::kotlin_replace_*`; what cannot be rewritten safely is returned with the reason, for review.

use crate::jdtls::configuration::syntax;
use crate::kotlin_refactor::{overlaps, range_of, text_edits};
use crate::text::DocText;
use crate::types::GotoKind;
use crate::{DocSnap, LspManager};
use ide_core::error::ErrorKind;
use ide_core::{
    CancellationToken, DocId, FileEdit, IdeError, IdeResult, IpcPath, LanguageId, Pos, Range, WorkspaceEdit,
};
use ide_language::{KotlinDeprecated, ReplaceOutcome};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// One usage of the deprecated declaration, as the preview lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceUsage {
    pub path: IpcPath,
    /// What is replaced: the call or the property read.
    pub range: Range,
    pub old: String,
    pub new: String,
    /// The line or lines of the usage, before and after.
    pub before: String,
    pub after: String,
    /// Why it is not migrated by itself.
    pub review: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ReplaceScan {
    pub name: String,
    pub expression: String,
    pub imports: Vec<String>,
    pub usages: Vec<ReplaceUsage>,
    /// The server did not report every usage (it was still indexing, or gave up).
    pub incomplete: bool,
    /// Usages in library sources, which cannot be edited.
    pub in_libraries: usize,
}

fn kotlin() -> LanguageId {
    LanguageId::new("kotlin")
}

/// The lines of `text` that `range` touches, and the same with `new` instead of the range.
fn lines_around(text: &str, range: &std::ops::Range<usize>, new: &str) -> (String, String) {
    let start = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let end = text[range.end..].find('\n').map_or(text.len(), |i| range.end + i);
    let before = text[start..end].trim_end_matches('\r');
    let after = format!("{}{new}{}", &text[start..range.start], &text[range.end..end]);
    (before.to_owned(), after.trim_end_matches('\r').to_owned())
}

/// The rows of the usages named at `names` in the file at `path`, whose text is `text` when it is a Kotlin file.
fn rows_of(dep: &KotlinDeprecated, path: &Path, text: Option<&DocText>, names: &[Range]) -> Vec<ReplaceUsage> {
    let row = |range: Range, old: String, new: String, before: String, after: String, review: Option<String>| {
        ReplaceUsage { path: path.into(), range, old, new, before, after, review }
    };
    let Some(doc) = text else {
        let why = if path.extension().is_some_and(|e| e == "java") {
            "A Java file: update it by hand"
        } else {
            "Not a Kotlin file"
        };
        return names
            .iter()
            .map(|n| row(*n, String::new(), String::new(), String::new(), String::new(), Some(why.into())))
            .collect();
    };
    let text = doc.as_str();
    names
        .iter()
        .filter_map(|&name| {
            let at = doc.byte_offset(name.start);
            let end = at + dep.name.len();
            if text.get(at..end) != Some(dep.name.as_str()) {
                let line = doc.line(name.start.line as usize).trim().to_owned();
                let why = "Not resolved: the text there is not the old name";
                return Some(row(name, String::new(), String::new(), line, String::new(), Some(why.into())));
            }
            match syntax().kotlin_replace_usage(&kotlin(), text, at, dep) {
                ReplaceOutcome::Replace(r) => {
                    let (before, after) = lines_around(text, &r.range, &r.text);
                    Some(row(range_of(text, &r.range), text[r.range.clone()].to_owned(), r.text, before, after, None))
                }
                ReplaceOutcome::Review(why) => {
                    let (before, _) = lines_around(text, &(at..end), "");
                    Some(row(name, text[at..end].to_owned(), String::new(), before, String::new(), Some(why)))
                }
                ReplaceOutcome::Skip => None,
            }
        })
        .collect()
}

impl LspManager {
    /// The deprecated declaration the caret is on or calls, and where it is declared.
    async fn kotlin_deprecated(&self, doc: DocId, snap: &DocSnap, pos: Pos) -> IdeResult<KotlinDeprecated> {
        let at = snap.text.byte_offset(pos);
        if let Ok(dep) = syntax().kotlin_deprecated_at(&snap.language, snap.text.as_str(), at)
            && (dep.name_range.start..=dep.name_range.end).contains(&at)
        {
            return Ok(dep);
        }
        let found = self.goto(doc, pos, GotoKind::Definition).await?;
        let target = found
            .into_iter()
            .find(|l| l.uri.is_none())
            .ok_or_else(|| IdeError::invalid("The language server found no declaration here"))?;
        let source = self
            .kotlin_source(&target.path)
            .ok_or_else(|| IdeError::invalid("The declaration is not in a Kotlin file the IDE can read"))?;
        let text = source.text.as_str();
        syntax()
            .kotlin_deprecated_at(&kotlin(), text, source.text.byte_offset(target.range.start))
            .map_err(IdeError::invalid)
    }

    /// Every usage of the deprecated declaration at `pos`, each with its replacement or the reason it needs review.
    pub async fn kotlin_replace_scan(
        &self,
        doc: DocId,
        pos: Pos,
        cancel: &CancellationToken,
    ) -> IdeResult<ReplaceScan> {
        let snap = self.kotlin_snapshot(doc).ok_or_else(|| IdeError::invalid("Open a Kotlin file first"))?;
        if snap.servers.is_empty() {
            return Err(IdeError::invalid(
                "The Kotlin language server is not running, so the usages cannot be found. Start it and try again",
            ));
        }
        let dep = self.kotlin_deprecated(doc, &snap, pos).await?;
        let found = self.references_streaming(doc, pos, false, true, false, cancel.clone(), None).await?;
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let mut by_file: BTreeMap<PathBuf, Vec<Range>> = BTreeMap::new();
        for l in found.locations.iter().filter(|l| l.uri.is_none()) {
            by_file.entry(l.path.0.clone()).or_default().push(l.range);
        }
        let in_libraries = found.locations.iter().filter(|l| l.uri.is_some()).count();
        let mut usages: Vec<ReplaceUsage> = Vec::new();
        for (path, names) in by_file {
            if cancel.is_cancelled() {
                return Err(IdeError::cancelled());
            }
            let text = path
                .extension()
                .is_some_and(|e| e == "kt" || e == "kts")
                .then(|| self.kotlin_source(&path))
                .flatten()
                .map(|s| s.text);
            let dep = dep.clone();
            usages.extend(
                tokio::task::spawn_blocking(move || rows_of(&dep, &path, text.as_deref(), &names))
                    .await
                    .map_err(|e| IdeError::invalid(e.to_string()))?,
            );
        }
        usages.sort_by(|a, b| {
            (&a.path, a.range.start.line, a.range.start.col).cmp(&(&b.path, b.range.start.line, b.range.start.col))
        });
        usages.dedup_by(|a, b| a.path == b.path && a.range == b.range);
        let nested: Vec<bool> = usages
            .iter()
            .map(|u| {
                usages
                    .iter()
                    .any(|o| o.path == u.path && o != u && o.range.start <= u.range.start && u.range.end <= o.range.end)
            })
            .collect();
        for (u, inside) in usages.iter_mut().zip(nested) {
            if inside && u.review.is_none() {
                u.review = Some("Inside another usage: migrate it after that one".into());
                u.new.clear();
            }
        }
        Ok(ReplaceScan {
            name: dep.name,
            expression: dep.expression,
            imports: dep.imports,
            usages,
            incomplete: found.incomplete.is_some(),
            in_libraries,
        })
    }

    /// The edit that migrates `usages` (the checked ones of a scan): their replacements and the imports of each file.
    /// Open editors' text wins; a file whose replaced text changed since the scan is refused. The old import stays in
    /// the files of `unmigrated`, which keep usages that are not migrated.
    pub fn kotlin_replace_edit(
        &self,
        name: &str,
        imports: &[String],
        usages: &[ReplaceUsage],
        unmigrated: &[PathBuf],
    ) -> IdeResult<WorkspaceEdit> {
        let mut by_file: BTreeMap<PathBuf, Vec<&ReplaceUsage>> = BTreeMap::new();
        for u in usages.iter().filter(|u| u.review.is_none()) {
            by_file.entry(u.path.0.clone()).or_default().push(u);
        }
        let stale = |path: &Path| {
            IdeError::new(
                ErrorKind::OutOfSync,
                format!("{} changed since the preview; preview the replacement again", path.display()),
            )
        };
        let mut files = Vec::new();
        for (path, list) in by_file {
            let source = self.kotlin_source(&path).ok_or_else(|| stale(&path))?;
            let text = source.text.as_str();
            let mut edits = Vec::new();
            for u in list {
                let range = source.text.byte_offset(u.range.start)..source.text.byte_offset(u.range.end);
                if text.get(range.clone()) != Some(u.old.as_str()) {
                    return Err(stale(&path));
                }
                edits.push((range, u.new.clone()));
            }
            if unmigrated.contains(&path) && imports.iter().any(|i| i.rsplit('.').next() == Some(name)) {
                return Err(IdeError::invalid(format!(
                    "{} keeps usages of {name} that are not migrated, but the replacement imports another {name}: \
                     migrate every usage of that file, or none",
                    path.display()
                )));
            }
            if overlaps(&edits) {
                return Err(IdeError::invalid(format!(
                    "Two usages in {} overlap: migrate the inner one after the outer",
                    path.display()
                )));
            }
            let mut replaced = text.to_owned();
            let mut sorted = edits.clone();
            sorted.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
            for (r, t) in sorted {
                replaced.replace_range(r, &t);
            }
            edits.extend(syntax().kotlin_replace_imports(
                &kotlin(),
                text,
                &replaced,
                imports,
                if unmigrated.contains(&path) { "" } else { name },
            ));
            files.push(FileEdit::Edit { path: path.into(), edits: text_edits(text, edits), version: source.version });
        }
        Ok(WorkspaceEdit { files, ..Default::default() })
    }
}
