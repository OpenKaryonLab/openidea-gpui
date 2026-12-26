//! Change Signature for Go: gopls rewrites a function's declaration and every call when the `func` keyword is renamed to
//! the new function type (`func(path string) (T, error)`). It reorders and removes parameters; it refuses new ones and
//! changed types or results.
use crate::{Host, Project};
use ide_core::{CancellationToken, DocId, IdeError, IdeResult, Pos};
use ide_language::GoFunction;
use ide_lsp::types::{GotoKind, MethodSignature, ServerRefactored, SignatureParameter};
use std::path::PathBuf;
use std::sync::Arc;

pub const LANGUAGE: &str = "go";
const OLD_SERVER: &str = "Change Signature for Go requires gopls 0.17 or later";

/// The document the function is declared in, open while this lives.
struct Declaration {
    project: Arc<Project>,
    doc: DocId,
    function: GoFunction,
}

impl Drop for Declaration {
    fn drop(&mut self) {
        self.project.documents.close(self.doc);
    }
}

/// The function declared at `pos`, or the one the name there means.
async fn declaration(host: &Host, window: &str, doc: DocId, pos: Pos) -> IdeResult<Declaration> {
    let project = host.project(window)?;
    let open = |path: PathBuf, pos: Pos| {
        let (project, syntax) = (project.clone(), host.syntax());
        crate::ops::blocking(move || {
            let doc = project.documents.open(&path)?.id;
            let function =
                project.documents.snapshot(doc).map(|snap| syntax.go_function(&snap.text, pos)).unwrap_or_default();
            if function.is_none() {
                project.documents.close(doc);
            }
            Ok(function.map(|function| Declaration { project, doc, function }))
        })
    };
    let here = project.documents.identity(doc)?.0;
    if let Some(found) = open(here, pos).await? {
        return Ok(found);
    }
    let targets = project.lsp.goto(doc, pos, GotoKind::Definition).await?;
    let target = targets.into_iter().find(|l| l.uri.is_none() && l.path.0.extension().is_some_and(|e| e == "go"));
    let found = match target {
        Some(l) => open(l.path.0, l.range.start).await?,
        None => None,
    };
    found.ok_or_else(|| {
        IdeError::invalid("Caret should be positioned at the name of the function or method to be refactored")
    })
}

pub async fn signature_info(host: &Host, window: &str, doc: DocId, pos: Pos) -> IdeResult<MethodSignature> {
    let found = declaration(host, window, doc, pos).await?;
    // An older gopls has nothing to rename at `func`.
    let keyword = found.project.lsp.prepare_rename(found.doc, found.function.keyword).await;
    let offered = keyword.is_ok_and(|r| {
        r.is_some_and(|r| {
            r.start == found.function.keyword && r.end.line == r.start.line && r.end.col == r.start.col + 4
        })
    });
    if !offered {
        return Err(IdeError::unavailable(OLD_SERVER));
    }
    let function = &found.function;
    Ok(MethodSignature {
        method_identifier: LANGUAGE.into(),
        modifier: String::new(),
        return_type: function.results.clone(),
        method_name: function.name.clone(),
        parameters: (0..)
            .zip(&function.parameters)
            .map(|(original_index, (name, type_name))| SignatureParameter {
                type_name: type_name.clone(),
                name: name.clone(),
                default_value: String::new(),
                original_index,
            })
            .collect(),
        exceptions: Vec::new(),
    })
}

pub async fn change_signature(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    signature: MethodSignature,
    cancel: CancellationToken,
) -> IdeResult<ServerRefactored> {
    let found = declaration(host, window, doc, pos).await?;
    let function = &found.function;
    // The declaration may have changed since the dialog read it.
    let known = |p: &SignatureParameter| {
        let original = usize::try_from(p.original_index).ok().and_then(|i| function.parameters.get(i));
        original.is_some_and(|(name, ty)| *name == p.name && *ty == p.type_name)
    };
    if function.name != signature.method_name
        || function.results != signature.return_type
        || !signature.parameters.iter().all(known)
    {
        return Err(IdeError::invalid("Go supports reordering and removing parameters only"));
    }
    let same = signature.parameters.len() == function.parameters.len()
        && signature.parameters.iter().zip(0..).all(|(p, i)| p.original_index == i);
    if same {
        return Ok(ServerRefactored { problems: Vec::new(), edit: None, confirmation: None });
    }
    let parameters: Vec<String> = signature.parameters.iter().map(|p| format!("{} {}", p.name, p.type_name)).collect();
    let new = format!("func({}) {}", parameters.join(", "), function.results);
    let renamed = found.project.lsp.rename(found.doc, function.keyword, new.trim_end().to_owned(), cancel).await?;
    if renamed.incomplete.is_some() {
        return Err(IdeError::unavailable("The language server has not finished loading the project; try again"));
    }
    Ok(ServerRefactored { problems: Vec::new(), edit: Some(renamed.edit), confirmation: None })
}
