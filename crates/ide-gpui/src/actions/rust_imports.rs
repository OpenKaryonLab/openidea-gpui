//! rust-analyzer can return a rustc quick fix for an explicit organize-imports request.
//! Only accept a single, already resolved deletion corroborated by the matching diagnostic.
use ide_core::{Diagnostic, FileEdit, Pos, Range};
use ide_lsp::types::CodeAction;
use std::path::Path;

pub(super) fn unused_import(actions: &[CodeAction], diagnostics: &[Diagnostic], path: &Path, text: &str) -> bool {
    let [action] = actions else { return false };
    if action.kind.as_deref() != Some("quickfix")
        || !action.is_preferred
        || action.disabled_reason.is_some()
        || action.command.is_some()
        || action.data.is_some()
        || action.title != "remove the whole `use` item"
    {
        return false;
    }
    let Some(workspace) = &action.edit else { return false };
    let [FileEdit::Edit { path: target, edits, .. }] = workspace.files.as_slice() else { return false };
    let [edit] = edits.as_slice() else { return false };
    let line = edit.range.start.line;
    if target.0 != path
        || !edit.new_text.is_empty()
        || edit.range.start.col != 0
        || line.checked_add(1).map(|n| Pos::new(n, 0)) != Some(edit.range.end)
    {
        return false;
    }
    // A whole, simple use item only. In particular do not remove a public re-export,
    // an attribute's target, a comment, a grouped import, or another declaration.
    let mut lines = text.lines();
    for _ in 0..line {
        let Some(prior) = lines.next() else { return false };
        if !prior.trim().is_empty() && simple_import(prior).is_none() {
            return false;
        }
    }
    let Some(item) = lines.next().and_then(simple_import) else { return false };
    let range = Range { start: Pos::new(line, 4), end: Pos::new(line, 4 + item.len() as u32) };
    diagnostics.iter().any(|d| {
        d.range == range
            && d.source.as_deref() == Some("rustc")
            && d.server.as_deref() == Some("rust-analyzer")
            && d.code.as_deref() == Some("unused_imports")
            && d.message.lines().next() == Some(format!("unused import: `{item}`").as_str())
    })
}

fn simple_import(line: &str) -> Option<&str> {
    let item = line.strip_prefix("use ")?.strip_suffix(';')?;
    item.split("::")
        .all(|name| {
            name.as_bytes().first().is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .then_some(item)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_core::{ServerId, Severity, TextEdit, WorkspaceEdit};

    const SOURCE: &str = "use std::fmt::Write;\nfn main() {}\n";

    fn fixture() -> (CodeAction, Diagnostic) {
        let diagnostic = Diagnostic {
            range: Range { start: Pos::new(0, 4), end: Pos::new(0, 19) },
            source: Some("rustc".into()),
            server: Some("rust-analyzer".into()),
            code: Some("unused_imports".into()),
            message: "unused import: `std::fmt::Write`\nwarning".into(),
            severity: Severity::Warning,
            unnecessary: true,
            deprecated: false,
        };
        let edit = FileEdit::Edit {
            path: Path::new("main.rs").to_path_buf().into(),
            edits: vec![TextEdit {
                range: Range { start: Pos::new(0, 0), end: Pos::new(1, 0) },
                new_text: String::new(),
            }],
            version: None,
        };
        let action = CodeAction {
            title: "remove the whole `use` item".into(),
            kind: Some("quickfix".into()),
            is_preferred: true,
            disabled_reason: None,
            diagnostics: vec![],
            original_diagnostics: None,
            command: None,
            data: None,
            edit: Some(WorkspaceEdit { files: vec![edit], ..Default::default() }),
            server: ServerId(1),
        };
        (action, diagnostic)
    }

    #[test]
    fn rust_import_needs_a_matching_current_diagnostic_and_a_single_preferred_fix() {
        let (fix, diagnostic) = fixture();
        let path = Path::new("main.rs");
        let valid = |fix: &CodeAction| {
            unused_import(std::slice::from_ref(fix), std::slice::from_ref(&diagnostic), path, SOURCE)
        };
        assert!(valid(&fix));
        assert!(!unused_import(std::slice::from_ref(&fix), &[], path, SOURCE));
        assert!(!unused_import(&[fix.clone(), fix.clone()], std::slice::from_ref(&diagnostic), path, SOURCE));
        assert!(!unused_import(
            std::slice::from_ref(&fix),
            std::slice::from_ref(&diagnostic),
            Path::new("other.rs"),
            SOURCE
        ));
        for text in [
            "use std::fmt::Debug;\n",
            "use std::fmt::Write; fn extra() {}\n",
            "pub use std::fmt::Write;\n",
            "use std::fmt::{Write};\n",
        ] {
            assert!(!unused_import(std::slice::from_ref(&fix), std::slice::from_ref(&diagnostic), path, text));
        }
        for mutate in [
            |f: &mut CodeAction| f.is_preferred = false,
            |f: &mut CodeAction| f.disabled_reason = Some("disabled".into()),
            |f: &mut CodeAction| f.kind = Some("refactor".into()),
            |f: &mut CodeAction| f.data = Some(serde_json::json!({})),
            |f: &mut CodeAction| {
                f.command = Some(ide_lsp::types::Command { title: "".into(), command: "run".into(), arguments: vec![] })
            },
        ] {
            let mut other = fix.clone();
            mutate(&mut other);
            assert!(!valid(&other));
        }
    }

    #[test]
    fn rust_import_rejects_extra_files_edits_and_broader_or_nonempty_replacements() {
        let (fix, diagnostic) = fixture();
        for case in 0..5 {
            let mut other = fix.clone();
            let files = &mut other.edit.as_mut().unwrap().files;
            let FileEdit::Edit { edits, .. } = &mut files[0] else { unreachable!() };
            match case {
                0 => edits.push(edits[0].clone()),
                1 => edits[0].range.end.line += 1,
                2 => edits[0].new_text = "fn other() {}".into(),
                3 => files.push(files[0].clone()),
                _ => files[0] = FileEdit::Delete { path: Path::new("main.rs").to_path_buf().into(), recursive: false },
            }
            assert!(!unused_import(&[other], std::slice::from_ref(&diagnostic), Path::new("main.rs"), SOURCE));
        }
    }
}
