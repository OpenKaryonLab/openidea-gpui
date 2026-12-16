//! Change Signature, Extract Interface, Introduce Parameter and Introduce Property for Kotlin.
//! The text is read and rewritten with tree-sitter (`ide_language::kotlin_*`). The calls come
//! from the Kotlin language server's references. Without one, they come from the project's Kotlin
//! files by name, and the user confirms the change first.

use crate::jdtls::configuration::syntax;
use crate::text::DocText;
use crate::types::{
    ExtractInterfaceInfo, GotoKind, InterfaceMember, KotlinFill, KotlinIntroduceInfo, MethodSignature, ProblemSeverity,
    RefactoringProblem, ServerRefactored, SignatureParameter,
};
use crate::{DocSnap, LspManager};
use ide_core::{CancellationToken, DocId, FileEdit, IdeError, IdeResult, Pos, Range, TextEdit, WorkspaceEdit};
use ide_language::{KotlinDecl, KotlinFunction, NewParam};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What `method_identifier` holds for a Kotlin function: there is no server handle.
const KOTLIN_HANDLE: &str = "kotlin";
/// The confirmation of a change whose calls were found by name.
const BY_NAME: &str = "kotlin-calls-by-name";
/// Kotlin files a search by name reads at most.
const NAME_SCAN_LIMIT: usize = 2000;

pub(crate) fn pos_of(text: &str, byte: usize) -> Pos {
    let byte = byte.min(text.len());
    let line_start = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    let line = text[..line_start].matches('\n').count() as u32;
    Pos::new(line, text[line_start..byte].encode_utf16().count() as u32)
}

pub(crate) fn range_of(text: &str, r: &std::ops::Range<usize>) -> Range {
    Range { start: pos_of(text, r.start), end: pos_of(text, r.end) }
}

pub(crate) fn text_edits(text: &str, edits: Vec<(std::ops::Range<usize>, String)>) -> Vec<TextEdit> {
    edits.into_iter().map(|(r, new_text)| TextEdit { range: range_of(text, &r), new_text }).collect()
}

fn problem(severity: ProblemSeverity, message: impl Into<String>) -> RefactoringProblem {
    RefactoringProblem { severity, message: message.into() }
}

fn fatal(message: impl Into<String>) -> ServerRefactored {
    ServerRefactored { problems: vec![problem(ProblemSeverity::Fatal, message)], edit: None, confirmation: None }
}

pub(crate) fn overlaps(edits: &[(std::ops::Range<usize>, String)]) -> bool {
    let mut sorted: Vec<_> = edits.iter().map(|(r, _)| r.clone()).collect();
    sorted.sort_by_key(|r| (r.start, r.end));
    sorted.windows(2).any(|w| w[0].end > w[1].start || (w[0] == w[1] && w[0].is_empty()))
}

/// The folder a Kotlin file's project lives in: the nearest one with a Gradle build or `.git`.
fn project_root(file: &Path) -> Option<PathBuf> {
    let markers = ["settings.gradle.kts", "settings.gradle", ".git"];
    let found = file.ancestors().skip(1).find(|d| markers.iter().any(|m| d.join(m).exists()));
    found.or_else(|| file.parent()).map(Path::to_path_buf)
}

/// Kotlin files under `root` whose text has `name` as a word.
fn files_naming(root: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut read = 0;
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let file = entry.file_name();
            let file = file.to_string_lossy();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                if !(file.starts_with('.') || matches!(&*file, "build" | "target" | "node_modules" | "out")) {
                    stack.push(path);
                }
            } else if file.ends_with(".kt") && read < NAME_SCAN_LIMIT {
                read += 1;
                if std::fs::read_to_string(&path).is_ok_and(|t| t.contains(name)) {
                    out.push(path);
                }
            }
        }
    }
    out
}

/// A name for what an expression computes: `item.price * qty` → `price`.
fn suggested_name(expression: &str) -> String {
    let words: Vec<&str> = expression
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|w| {
            w.starts_with(|c: char| c.is_alphabetic()) && !matches!(*w, "it" | "this" | "true" | "false" | "null")
        })
        .collect();
    let base = words.iter().rev().find(|w| w.starts_with(|c: char| c.is_lowercase())).or(words.last());
    match base {
        Some(w) => {
            let mut c = w.chars();
            c.next().map(|f| f.to_lowercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
        None => "value".into(),
    }
}

/// Whether a Kotlin text may declare `name`: the cheap check before parsing it.
fn mentions(text: &str, name: &str) -> bool {
    text.contains(name) && ["fun ", "class ", "constructor"].iter().any(|k| text.contains(k))
}

/// A Kotlin file the refactoring reads: its text and the version an open editor has.
pub(crate) struct Source {
    pub(crate) text: Arc<DocText>,
    pub(crate) version: Option<i32>,
}

impl LspManager {
    pub(crate) fn kotlin_snapshot(&self, doc: DocId) -> Option<DocSnap> {
        self.snapshot(doc).ok().filter(|s| s.language.as_str() == "kotlin")
    }

    pub(crate) fn kotlin_source(&self, path: &Path) -> Option<Source> {
        let open = self.open_kotlin();
        if let Some((text, version)) = open.get(path) {
            return Some(Source { text: text.clone(), version: Some(*version) });
        }
        let text = std::fs::read_to_string(path).ok()?;
        Some(Source { text: Arc::new(DocText::new(&text)), version: None })
    }

    fn kotlin_function(snap: &DocSnap, pos: Pos) -> IdeResult<KotlinFunction> {
        let at = snap.text.byte_offset(pos);
        syntax()
            .kotlin_function_at(&snap.language, snap.text.as_str(), at)
            .ok_or_else(|| IdeError::invalid("Caret should be on a function declaration"))
    }

    /// The signature of the Kotlin function at `pos`.
    pub(crate) fn kotlin_signature_info(&self, snap: &DocSnap, pos: Pos) -> IdeResult<MethodSignature> {
        let f = Self::kotlin_function(snap, pos)?;
        if f.inherited {
            return Err(IdeError::invalid(format!(
                "{} overrides or is declared in an interface: change the signature where it is first declared",
                f.name
            )));
        }
        Ok(MethodSignature {
            method_identifier: KOTLIN_HANDLE.into(),
            modifier: String::new(),
            return_type: f.return_type.clone().unwrap_or_else(|| "Unit".into()),
            method_name: f.name.clone(),
            parameters: f
                .params
                .iter()
                .enumerate()
                .map(|(i, p)| SignatureParameter {
                    type_name: p.type_name.clone(),
                    name: p.name.clone(),
                    default_value: p.default.clone().unwrap_or_default(),
                    original_index: i as i32,
                })
                .collect(),
            exceptions: Vec::new(),
        })
    }

    /// The uses of the function named at `name_pos` of `snap`, by Kotlin file; whether they were found by name
    /// (without the language server), and a warning for the user to confirm.
    async fn kotlin_uses(
        &self,
        doc: DocId,
        snap: &DocSnap,
        name_pos: Pos,
        name: &str,
        cancel: &CancellationToken,
    ) -> (BTreeMap<PathBuf, Vec<Pos>>, bool, Option<String>) {
        let mut by_file = BTreeMap::<PathBuf, Vec<Pos>>::new();
        if !snap.servers.is_empty()
            && let Ok(found) = self.references_streaming(doc, name_pos, false, true, false, cancel.clone(), None).await
            && found.incomplete.is_none()
        {
            let mut other = 0;
            for l in found.locations.into_iter().filter(|l| l.uri.is_none()) {
                let path = l.path.to_path_buf();
                if path.extension().is_some_and(|e| e == "kt" || e == "kts") {
                    by_file.entry(path).or_default().push(l.range.start);
                } else {
                    other += 1;
                }
            }
            let warning = (other > 0).then(|| {
                format!(
                    "{other} uses of {name} outside Kotlin files (Java callers) are not changed: update them by hand"
                )
            });
            return (by_file, false, warning);
        }
        let Some(root) = project_root(&snap.path) else { return (by_file, true, None) };
        let word = name.to_owned();
        let files = tokio::task::spawn_blocking(move || files_naming(&root, &word)).await.unwrap_or_default();
        let mut open: Vec<PathBuf> = self.open_kotlin().into_keys().collect();
        open.retain(|p| !files.contains(p));
        for path in files.into_iter().chain(open) {
            let Some(source) = self.kotlin_source(&path) else { continue };
            let text = source.text.as_str();
            for (at, _) in text.match_indices(name) {
                let word = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
                if word(text[..at].chars().next_back()) && word(text[at + name.len()..].chars().next()) {
                    by_file.entry(path.clone()).or_default().push(pos_of(text, at));
                }
            }
        }
        let warning = format!(
            "The Kotlin language server is not running, so the calls of {name} were found by their name. \
             A call of another function named {name} would change too: check the changes before continuing."
        );
        (by_file, true, Some(warning))
    }

    pub(crate) async fn kotlin_change_signature(
        &self,
        doc: DocId,
        snap: &DocSnap,
        pos: Pos,
        signature: MethodSignature,
        confirmation: Option<String>,
        cancel: &CancellationToken,
    ) -> IdeResult<ServerRefactored> {
        let f = Self::kotlin_function(snap, pos)?;
        let params: Vec<NewParam> = signature
            .parameters
            .iter()
            .map(|p| NewParam {
                name: p.name.trim().to_owned(),
                type_name: p.type_name.trim().to_owned(),
                original: usize::try_from(p.original_index).ok().filter(|i| *i < f.params.len()),
                default: Some(p.default_value.trim().to_owned()).filter(|d| !d.is_empty()),
            })
            .collect();
        let new_name = signature.method_name.trim();
        let declaration = match syntax().kotlin_change_declaration(
            &snap.language,
            snap.text.as_str(),
            f.name_range.start,
            new_name,
            &signature.return_type,
            &params,
        ) {
            Ok(edits) => edits,
            Err(e) => return Ok(fatal(e)),
        };
        let name_pos = pos_of(snap.text.as_str(), f.name_range.start);
        let (uses, by_name, warning) = self.kotlin_uses(doc, snap, name_pos, &f.name, cancel).await;
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        let renamed = (new_name != f.name).then_some(new_name);
        let mut files = BTreeMap::<PathBuf, (Source, Vec<(std::ops::Range<usize>, String)>)>::new();
        files.insert(snap.path.clone(), (Source { text: snap.text.clone(), version: Some(snap.version) }, declaration));
        let mut problems = Vec::new();
        let mut not_calls = 0;
        // Found by name, a call that does not fit the function's parameters calls another function of that name.
        let mut others = 0;
        for (path, starts) in uses {
            let entry = match files.entry(path.clone()) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    let Some(source) = self.kotlin_source(&path) else { continue };
                    e.insert((source, Vec::new()))
                }
            };
            let (source, edits) = entry;
            let text = source.text.as_str();
            for start in starts {
                let at = source.text.byte_offset(start);
                if (f.name_range.start..f.name_range.end).contains(&at) && path == snap.path {
                    continue;
                }
                let Some(call) = syntax().kotlin_call_at(&snap.language, text, at) else {
                    let line = source.text.line(start.line as usize).trim_start();
                    if !(line.starts_with("import ") || by_name) {
                        not_calls += 1;
                    } else if line.starts_with("import ") && renamed.is_some() {
                        edits.push((at..at + f.name.len(), new_name.to_owned()));
                    }
                    continue;
                };
                match ide_language::kotlin_call_edits(text, &call, renamed, &f.params, &params) {
                    Ok(call_edits) => edits.extend(call_edits),
                    Err(_) if by_name => others += 1,
                    Err(e) => {
                        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        problems.push(problem(ProblemSeverity::Fatal, format!("{file}:{}: {e}", start.line + 1)));
                    }
                }
            }
        }
        if problems.iter().any(|p| p.severity == ProblemSeverity::Fatal) {
            return Ok(ServerRefactored { problems, edit: None, confirmation: None });
        }
        if files.values().any(|(_, edits)| overlaps(edits)) {
            return Ok(fatal(format!(
                "{} calls itself with a parameter that changes: change that call by hand first",
                f.name
            )));
        }
        if not_calls > 0 {
            problems.push(problem(
                ProblemSeverity::Warning,
                format!("{not_calls} uses of {} are not calls (a function reference): they stay as they are", f.name),
            ));
        }
        if others > 0 {
            problems.push(problem(
                ProblemSeverity::Warning,
                format!(
                    "{others} calls named {} do not fit its parameters, so they call another function: they stay as \
                     they are",
                    f.name
                ),
            ));
        }
        if let Some(warning) = warning {
            problems.push(problem(ProblemSeverity::Warning, warning));
        }
        if !problems.is_empty() && confirmation.is_none() {
            return Ok(ServerRefactored { problems, edit: None, confirmation: Some(BY_NAME.into()) });
        }
        let edit = WorkspaceEdit {
            files: files
                .into_iter()
                .filter(|(_, (_, edits))| !edits.is_empty())
                .map(|(path, (source, edits))| FileEdit::Edit {
                    path: path.into(),
                    edits: text_edits(source.text.as_str(), edits),
                    version: source.version,
                })
                .collect(),
            ..Default::default()
        };
        Ok(ServerRefactored { problems: Vec::new(), edit: Some(edit), confirmation: None })
    }

    pub(crate) fn kotlin_interface_info(snap: &DocSnap, pos: Pos) -> IdeResult<ExtractInterfaceInfo> {
        Self::kotlin_members_info(snap, pos, false)
    }

    /// The class at `pos` and the members Extract Superclass can move: its private ones too.
    pub fn extract_superclass_info(&self, doc: DocId, pos: Pos) -> IdeResult<ExtractInterfaceInfo> {
        let snap =
            self.kotlin_snapshot(doc).ok_or_else(|| IdeError::invalid("Extract Superclass works on Kotlin classes"))?;
        Self::kotlin_members_info(&snap, pos, true)
    }

    fn kotlin_members_info(snap: &DocSnap, pos: Pos, private: bool) -> IdeResult<ExtractInterfaceInfo> {
        let class = syntax()
            .kotlin_class_at(&snap.language, snap.text.as_str(), snap.text.byte_offset(pos))
            .ok_or_else(|| IdeError::invalid("The caret should be in a class"))?;
        let package = class.package.clone().unwrap_or_else(|| "(default package)".into());
        Ok(ExtractInterfaceInfo {
            class_name: class.name.clone(),
            members: class
                .members
                .iter()
                .enumerate()
                .filter(|(_, m)| private || !m.private)
                .map(|(i, m)| InterfaceMember {
                    name: m.declaration.trim_end().trim_end_matches(':').to_owned(),
                    type_name: String::new(),
                    parameters: None,
                    handle_identifier: i.to_string(),
                })
                .collect(),
            packages: vec![serde_json::json!({ "name": package, "kotlin": true }).to_string()],
        })
    }

    pub(crate) fn kotlin_extract_interface(
        snap: &DocSnap,
        pos: Pos,
        members: &[String],
        name: &str,
    ) -> IdeResult<ServerRefactored> {
        let class = syntax()
            .kotlin_class_at(&snap.language, snap.text.as_str(), snap.text.byte_offset(pos))
            .ok_or_else(|| IdeError::invalid("The caret should be in a class"))?;
        let chosen: Vec<usize> = members.iter().filter_map(|m| m.parse().ok()).collect();
        match ide_language::kotlin_extract_interface(snap.text.as_str(), &class, name, &chosen) {
            Ok((edits, file)) => Ok(Self::kotlin_new_type(snap, name, edits, file)),
            Err(e) => Ok(fatal(e)),
        }
    }

    /// Extract Superclass for the Kotlin class at `pos`: the `members` (indexes of [`Self::kotlin_interface_info`])
    /// move to the class `name` next to it, which the class extends.
    pub fn extract_superclass(
        &self,
        doc: DocId,
        pos: Pos,
        members: &[String],
        name: &str,
    ) -> IdeResult<ServerRefactored> {
        let snap =
            self.kotlin_snapshot(doc).ok_or_else(|| IdeError::invalid("Extract Superclass works on Kotlin classes"))?;
        let class = syntax()
            .kotlin_class_at(&snap.language, snap.text.as_str(), snap.text.byte_offset(pos))
            .ok_or_else(|| IdeError::invalid("The caret should be in a class"))?;
        let chosen: Vec<usize> = members.iter().filter_map(|m| m.parse().ok()).collect();
        match ide_language::kotlin_extract_superclass(snap.text.as_str(), &class, name, &chosen) {
            Ok((edits, file)) => Ok(Self::kotlin_new_type(&snap, name, edits, file)),
            Err(e) => Ok(fatal(e)),
        }
    }

    /// The edit writing `file` as `name.kt` next to the class and applying `edits` to the class's file.
    fn kotlin_new_type(snap: &DocSnap, name: &str, edits: ide_language::KotlinEdits, file: String) -> ServerRefactored {
        let target = snap.path.with_file_name(format!("{name}.kt"));
        if target.exists() {
            return fatal(format!("{name}.kt already exists"));
        }
        let edit = WorkspaceEdit {
            files: vec![
                FileEdit::Create { path: target.clone().into(), overwrite: false },
                FileEdit::Edit {
                    path: target.into(),
                    edits: vec![TextEdit {
                        range: Range { start: Pos::new(0, 0), end: Pos::new(0, 0) },
                        new_text: file,
                    }],
                    version: None,
                },
                FileEdit::Edit {
                    path: snap.path.clone().into(),
                    edits: text_edits(snap.text.as_str(), edits),
                    version: Some(snap.version),
                },
            ],
            ..Default::default()
        };
        ServerRefactored { problems: Vec::new(), edit: Some(edit), confirmation: None }
    }

    /// The ways to fill the missing arguments of the Kotlin call around `pos`, one per overload it fits that lacks some.
    /// The callee is resolved by the language server; the overloads are the declarations of the same name, package,
    /// container and receiver in the project.
    pub async fn kotlin_fill_arguments(
        &self,
        doc: DocId,
        pos: Pos,
        include_defaults: bool,
    ) -> IdeResult<Vec<KotlinFill>> {
        let snap = self.kotlin_snapshot(doc).ok_or_else(|| IdeError::invalid("Not a Kotlin file"))?;
        let text = snap.text.as_str();
        let call = syntax()
            .kotlin_call_around(&snap.language, text, snap.text.byte_offset(pos))
            .ok_or_else(|| IdeError::invalid("Put the caret in a call of a Kotlin function or constructor"))?;
        let name = text[call.callee.clone()].to_owned();
        let unresolved = || IdeError::invalid(format!("The Kotlin language server did not resolve '{name}'."));
        let places =
            self.goto(doc, pos_of(text, call.callee.start), GotoKind::Definition).await.map_err(|_| unresolved())?;
        let target = |l: &ide_core::Location| {
            l.uri.as_deref().map_or_else(|| l.path.to_string_lossy().into_owned(), str::to_owned)
        };
        if places.iter().any(|l| target(l).ends_with(".java")) {
            return Err(IdeError::invalid("Java parameters cannot be passed by name."));
        }
        if places.iter().any(|l| target(l).ends_with(".class")) {
            return Err(IdeError::invalid("The callee is in a compiled library: its parameters cannot be read."));
        }
        let open = self.open_kotlin();
        let (path, language, file) = (snap.path.clone(), snap.language.clone(), snap.text.clone());
        tokio::task::spawn_blocking(move || {
            let unresolved = || IdeError::invalid(format!("The Kotlin language server did not resolve '{name}'."));
            let read = |p: &Path| -> Option<Arc<DocText>> {
                if p == path {
                    return Some(file.clone());
                }
                if let Some((text, _)) = open.get(p) {
                    return Some(text.clone());
                }
                Some(Arc::new(DocText::new(&std::fs::read_to_string(p).ok()?)))
            };
            let text = file.as_str();
            let mut resolved = Vec::<(PathBuf, KotlinDecl)>::new();
            for place in places.iter().filter(|l| l.uri.is_none()) {
                let at_path = place.path.to_path_buf();
                let Some(source) = read(&at_path) else { continue };
                let at = source.byte_offset(place.range.start);
                let found = syntax().kotlin_declarations(&language, source.as_str(), &name);
                resolved.extend(
                    found
                        .into_iter()
                        .find(|d| d.name_at.iter().any(|r| r.start <= at && at <= r.end))
                        .map(|d| (at_path, d)),
                );
            }
            if resolved.is_empty() {
                return Err(unresolved());
            }
            let mut files: BTreeSet<PathBuf> = resolved.iter().map(|(p, _)| p.clone()).collect();
            files.insert(path.clone());
            files.extend(open.keys().cloned());
            if let Some(root) = project_root(&path) {
                files.extend(files_naming(&root, &name));
            }
            let mut overloads = Vec::<(PathBuf, KotlinDecl)>::new();
            for at_path in files {
                let Some(source) = read(&at_path).filter(|s| mentions(s.as_str(), &name)) else { continue };
                for d in syntax().kotlin_declarations(&language, source.as_str(), &name) {
                    let same = |r: &KotlinDecl| {
                        (&r.package, &r.container, &r.receiver, r.constructor)
                            == (&d.package, &d.container, &d.receiver, d.constructor)
                    };
                    let used = call.callee.start;
                    let in_reach = |r: &std::ops::Range<usize>| r.start <= used && used <= r.end;
                    let seen = !d.private || (at_path == path && d.visible_in.as_ref().is_none_or(in_reach));
                    if seen && resolved.iter().any(|(_, r)| same(r)) {
                        overloads.push((at_path.clone(), d));
                    }
                }
            }
            overloads.sort_by_key(|o| !resolved.contains(o));
            let variables = syntax().kotlin_variables_at(&language, text, call.callee.start);
            let types = syntax().kotlin_types(&language, text);
            let (mut fills, mut reasons, mut complete, mut elsewhere) =
                (Vec::<KotlinFill>::new(), Vec::new(), false, false);
            for o in &overloads {
                let d = &o.1;
                match ide_language::kotlin_fill_arguments(text, &call, d, include_defaults, &variables, &types) {
                    Ok(Some((range, snippet))) => {
                        let params: Vec<String> =
                            d.params.iter().map(|p| format!("{}: {}", p.name, p.type_name)).collect();
                        let label = format!("{name}({})", params.join(", "));
                        if !fills.iter().any(|f| f.label == label) {
                            fills.push(KotlinFill { label, range: range_of(text, &range), snippet });
                        }
                    }
                    Ok(None) if resolved.contains(o) => complete = true,
                    Ok(None) => elsewhere = true,
                    Err(e) => reasons.push(e),
                }
            }
            if complete || (fills.is_empty() && elsewhere) {
                return Err(IdeError::invalid("Nothing to fill: the call passes every required argument."));
            }
            match (fills.is_empty(), reasons.as_slice()) {
                (false, _) => Ok(fills),
                (true, [only]) => Err(IdeError::invalid(format!("The arguments do not fit '{name}': {only}."))),
                _ => Err(IdeError::invalid(format!("The arguments fit no signature of '{name}'."))),
            }
        })
        .await
        .map_err(|e| IdeError::invalid(e.to_string()))?
    }

    /// The expression `range` selects in the Kotlin file `doc`, for Introduce Parameter or Property.
    pub fn kotlin_introduce_info(&self, doc: DocId, range: Range) -> IdeResult<KotlinIntroduceInfo> {
        let snap = self.kotlin_snapshot(doc).ok_or_else(|| IdeError::invalid("Not a Kotlin file"))?;
        let r = snap.text.byte_offset(range.start)..snap.text.byte_offset(range.end);
        let found = syntax()
            .kotlin_introduce_at(&snap.language, snap.text.as_str(), r)
            .ok_or_else(|| IdeError::invalid("Select an expression inside a function"))?;
        let parameter_error = match (found.locals.first(), found.function.inherited) {
            (Some(local), _) => {
                Some(format!("The expression reads the local `{local}`, which a default value can't see"))
            }
            (None, true) => Some(format!("{} overrides or declares an inherited function", found.function.name)),
            _ => None,
        };
        let property_error = if found.class_body.is_none() {
            Some("The function is not a member of a class".to_owned())
        } else {
            found
                .locals
                .first()
                .or(found.params.first())
                .map(|n| format!("The expression reads `{n}`, which a property can't see"))
        };
        Ok(KotlinIntroduceInfo {
            suggested_name: suggested_name(&found.expression),
            expression: found.expression,
            type_name: found.type_name,
            function_name: found.function.name,
            parameter_error,
            property_error,
        })
    }

    /// The edit introducing the expression `range` selects as a parameter (`property` false) or
    /// a property named `name`.
    pub fn kotlin_introduce(
        &self,
        doc: DocId,
        range: Range,
        property: bool,
        name: &str,
        type_name: &str,
    ) -> IdeResult<WorkspaceEdit> {
        let snap = self.kotlin_snapshot(doc).ok_or_else(|| IdeError::invalid("Not a Kotlin file"))?;
        let r = snap.text.byte_offset(range.start)..snap.text.byte_offset(range.end);
        let found = syntax()
            .kotlin_introduce_at(&snap.language, snap.text.as_str(), r)
            .ok_or_else(|| IdeError::invalid("Select an expression inside a function"))?;
        let valid = {
            let mut c = name.chars();
            c.next().is_some_and(|f| f.is_alphabetic() || f == '_') && c.all(|c| c.is_alphanumeric() || c == '_')
        };
        if !valid {
            return Err(IdeError::invalid(format!("`{name}` is not a valid name")));
        }
        let text = snap.text.as_str();
        let edits = if property {
            ide_language::kotlin_introduce_property(text, &found, name, type_name)
        } else {
            ide_language::kotlin_introduce_parameter(text, &found, name, type_name)
        }
        .map_err(IdeError::invalid)?;
        Ok(WorkspaceEdit {
            files: vec![FileEdit::Edit {
                path: snap.path.clone().into(),
                edits: text_edits(text, edits),
                version: Some(snap.version),
            }],
            ..Default::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_columns() {
        let text = "val a = \"é😀\"\nfun f() {}";
        assert_eq!(pos_of(text, text.find("fun").unwrap()), Pos::new(1, 0));
        assert_eq!(pos_of(text, text.find('"').unwrap() + 1 + "é😀".len()), Pos::new(0, 12));
    }

    #[test]
    fn names_come_from_the_expression() {
        assert_eq!(suggested_name("item.price * qty"), "qty");
        assert_eq!(suggested_name("basket.items.size"), "size");
        assert_eq!(suggested_name("25"), "value");
        assert_eq!(suggested_name("Fee(3)"), "fee");
    }

    #[test]
    fn edits_that_overlap_are_found() {
        assert!(overlaps(&[(0..5, String::new()), (3..4, String::new())]));
        assert!(!overlaps(&[(0..3, String::new()), (3..4, String::new())]));
    }

    #[test]
    fn calls_are_searched_in_the_gradle_project() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.gradle.kts"), "").unwrap();
        let src = dir.path().join("app/src/main/kotlin");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(dir.path().join("app/build")).unwrap();
        std::fs::write(src.join("A.kt"), "fun price() = 1").unwrap();
        std::fs::write(src.join("B.kt"), "val x = price()").unwrap();
        std::fs::write(src.join("C.kt"), "val y = 2").unwrap();
        std::fs::write(dir.path().join("app/build/D.kt"), "val z = price()").unwrap();
        let root = project_root(&src.join("A.kt")).unwrap();
        assert_eq!(root, dir.path());
        let mut found = files_naming(&root, "price");
        found.sort();
        assert_eq!(found, [src.join("A.kt"), src.join("B.kt")]);
    }

    struct Missing;
    impl crate::Launcher for Missing {
        fn launch(
            &self,
            _: &ide_language::LanguageServerConfig,
            _: &Path,
            _: Arc<dyn ide_jsonrpc::Handler>,
            _: Box<dyn Fn(String) + Send + Sync>,
        ) -> Result<ide_jsonrpc::Peer, crate::LaunchError> {
            Err(crate::LaunchError::Missing)
        }
    }

    const BASKET: &str = "package shop\n\nclass Basket {\n    fun total(price: Int, qty: Int = 1): Int {\n        return price * qty\n    }\n\n    val size: Int get() = 0\n}\n";
    const CHECKOUT: &str = "package shop\n\nfun checkOut(b: Basket) = b.total(3, 2) + b.total(4)\n";

    fn project() -> (Arc<LspManager>, tempfile::TempDir, DocId, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("settings.gradle.kts"), "").unwrap();
        let src = dir.path().join("src/main/kotlin/shop");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("Basket.kt"), BASKET).unwrap();
        std::fs::write(src.join("CheckOut.kt"), CHECKOUT).unwrap();
        let mgr = LspManager::with_launcher(
            dir.path().to_path_buf(),
            Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            Arc::new(|_| {}),
            Arc::new(Missing),
        );
        let doc = DocId::next();
        let path = src.join("Basket.kt");
        mgr.did_open(doc, &path, &ide_core::LanguageId::new("kotlin"), 3, BASKET);
        (mgr, dir, doc, path)
    }

    fn apply(text: &str, edits: &[TextEdit]) -> String {
        let mut doc = DocText::new(text);
        let mut edits = edits.to_vec();
        edits.sort_by_key(|e| std::cmp::Reverse((e.range.start.line, e.range.start.col)));
        for e in edits {
            doc.apply(e.range, &e.new_text).unwrap();
        }
        doc.as_str().to_owned()
    }

    fn edits_of(edit: &WorkspaceEdit, file: &str) -> Vec<TextEdit> {
        edit.files
            .iter()
            .find_map(|f| match f {
                FileEdit::Edit { path, edits, .. } if path.0.ends_with(file) => Some(edits.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn a_signature_change_without_the_server_finds_the_calls_by_name_after_a_confirmation() {
        let (mgr, _dir, doc, _) = project();
        let at = Pos::new(3, 9);
        let mut signature = mgr.change_signature_info(doc, at, CancellationToken::new()).await.unwrap();
        assert_eq!(signature.method_name, "total");
        assert_eq!(signature.return_type, "Int");
        assert_eq!(signature.parameters[1].default_value, "1");
        signature.parameters.swap(0, 1);
        signature.parameters[1].name = "unitPrice".into();
        signature.parameters.push(SignatureParameter {
            type_name: "Int".into(),
            name: "discount".into(),
            default_value: "0".into(),
            original_index: -1,
        });
        let cancel = CancellationToken::new();
        let first = mgr.change_signature(doc, at, signature.clone(), false, None, cancel.clone()).await.unwrap();
        assert!(first.edit.is_none());
        assert_eq!(first.problems[0].severity, ProblemSeverity::Warning, "{:?}", first.problems);
        let token = first.confirmation.expect("a confirmation");
        let done = mgr.change_signature(doc, at, signature, false, Some(token), cancel).await.unwrap();
        let edit = done.edit.expect("an edit");
        let basket = apply(BASKET, &edits_of(&edit, "Basket.kt"));
        assert!(
            basket.contains(
                "fun total(qty: Int = 1, unitPrice: Int, discount: Int = 0): Int {\n        return unitPrice * qty"
            ),
            "{basket}"
        );
        let checkout = apply(CHECKOUT, &edits_of(&edit, "CheckOut.kt"));
        assert_eq!(checkout, "package shop\n\nfun checkOut(b: Basket) = b.total(2, 3) + b.total(unitPrice = 4)\n");
    }

    #[tokio::test]
    async fn extract_interface_writes_the_interface_next_to_the_class() {
        let (mgr, _dir, doc, path) = project();
        let at = Pos::new(2, 7);
        let info = mgr.extract_interface_info(doc, at, CancellationToken::new()).await.unwrap();
        assert_eq!(info.class_name, "Basket");
        let total = info.members.iter().find(|m| m.name.contains("total")).unwrap().handle_identifier.clone();
        let package = serde_json::from_str(&info.packages[0]).unwrap();
        let done = mgr
            .extract_interface(doc, at, vec![total], "Priced".into(), package, None, CancellationToken::new())
            .await
            .unwrap();
        let edit = done.edit.expect("an edit");
        let target = path.with_file_name("Priced.kt");
        assert!(edit.files.iter().any(|f| matches!(f, FileEdit::Create { path, .. } if path.0 == target)));
        let created = apply("", &edits_of(&edit, "Priced.kt"));
        assert!(created.starts_with("package shop\n") && created.contains("interface Priced"), "{created}");
        let basket = apply(BASKET, &edits_of(&edit, "Basket.kt"));
        assert!(basket.contains("class Basket : Priced {"), "{basket}");
        assert!(basket.contains("override fun total(price: Int, qty: Int): Int"), "{basket}");
    }

    #[tokio::test]
    async fn an_expression_becomes_a_parameter_or_a_property() {
        let (mgr, _dir, doc, _) = project();
        let range = Range { start: Pos::new(4, 15), end: Pos::new(4, 26) };
        let info = mgr.kotlin_introduce_info(doc, range).unwrap();
        assert_eq!(info.expression, "price * qty");
        assert_eq!(info.function_name, "total");
        assert!(info.parameter_error.is_none(), "{info:?}");
        assert!(info.property_error.is_some(), "{info:?}");
        let edit = mgr.kotlin_introduce(doc, range, false, "amount", "Int").unwrap();
        let basket = apply(BASKET, &edits_of(&edit, "Basket.kt"));
        assert!(
            basket.contains("qty: Int = 1, amount: Int = price * qty): Int {\n        return amount\n"),
            "{basket}"
        );
        assert!(mgr.kotlin_introduce(doc, range, false, "1x", "Int").is_err());
    }
}
