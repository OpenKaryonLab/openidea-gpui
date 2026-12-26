//! New › Rust File › Module: the new file is declared in the module or crate root it belongs to, in the same undo step.

use ide_core::{FileEdit, IdeError, IdeResult, OutlineItem, Pos, Range, SymbolKind, TextEdit, WorkspaceEdit};
use std::path::{Path, PathBuf};

/// A module to be made: `dir/name.rs`, or `dir/name/mod.rs`.
#[derive(Clone, Debug)]
pub struct Module {
    /// The folder of the module around it.
    pub dir: PathBuf,
    pub name: String,
    pub path: PathBuf,
}

const KEYWORDS: &str = "as async await break const continue dyn else enum extern false fn for if impl in let loop \
     match mod move mut pub ref return static struct trait true type unsafe use where while abstract become box do \
     final gen macro override priv try typeof unsized virtual yield";

impl Module {
    pub fn new(dir: PathBuf, name: String, own_folder: bool) -> Self {
        let path = if own_folder { dir.join(&name).join("mod.rs") } else { dir.join(format!("{name}.rs")) };
        Self { dir, name, path }
    }

    /// The files that can declare the module: the crate roots, or the file of the module around it. None for a
    /// file that is a crate root or that no module is around.
    pub fn parents(&self, project: &Path) -> Result<Vec<PathBuf>, String> {
        let dir = &self.dir;
        let is_crate = dir.file_name().is_some_and(|n| n == "src") || dir == project;
        let files = if is_crate {
            [dir.join("lib.rs"), dir.join("main.rs")]
        } else {
            [dir.join("mod.rs"), dir.with_file_name(format!("{}.rs", file_name(dir)))]
        };
        if files.contains(&self.path) || self.path == dir.join("mod.rs") {
            return Ok(Vec::new());
        }
        let flat = dir.join(format!("{}.rs", self.name));
        let other = if self.path == flat { dir.join(&self.name).join("mod.rs") } else { flat };
        if other.is_file() {
            let other = other.display().to_string();
            return Err(crate::locale::message("Rust module already exists at {path}", "path", &other));
        }
        let found: Vec<_> = files.into_iter().filter(|f| f.is_file()).collect();
        let mut chars = self.name.chars();
        let valid = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
            && chars.all(|c| c.is_alphanumeric() || c == '_')
            && !matches!(self.name.as_str(), "_" | "crate" | "self" | "super");
        if !found.is_empty() && !valid {
            return Err(crate::locale::text("Not a valid file name").to_string());
        }
        Ok(found)
    }

    /// The edit that makes the file with `body` and declares it at the end of `parent`, unless it is declared.
    pub fn edit(&self, body: &str, parent: &Path, text: &str, outline: &[OutlineItem]) -> WorkspaceEdit {
        let start = Pos::new(0, 0);
        let mut files = vec![
            FileEdit::Create { path: self.path.as_path().into(), overwrite: false },
            FileEdit::Edit {
                path: self.path.as_path().into(),
                edits: vec![TextEdit { range: Range::new(start, start), new_text: body.to_owned() }],
                version: None,
            },
        ];
        let declared = |item: &OutlineItem| {
            item.kind == SymbolKind::Module && item.name.strip_prefix("r#").unwrap_or(&item.name) == self.name
        };
        if !outline.iter().any(declared) {
            let raw = if KEYWORDS.split_whitespace().any(|k| k == self.name) { "r#" } else { "" };
            let newline = if text.is_empty() || text.ends_with('\n') { "" } else { "\n" };
            let last = text.rsplit('\n').next().unwrap_or("").trim_start_matches('\u{feff}');
            let end = Pos::new(text.matches('\n').count() as u32, last.encode_utf16().count() as u32);
            let new_text = format!("{newline}mod {raw}{};\n", self.name);
            files.push(FileEdit::Edit {
                path: parent.into(),
                edits: vec![TextEdit { range: Range::new(end, end), new_text }],
                version: None,
            });
        }
        WorkspaceEdit { files, ..Default::default() }
    }

    /// Makes the file with `body` and declares it in `parent`, whose unsaved text counts.
    pub async fn create(self, host: &ide_host::Host, window: &str, body: String, parent: PathBuf) -> IdeResult<()> {
        let project = host.project(window)?;
        let syntax = host.syntax();
        let edit = ide_host::ops::blocking(move || {
            let text = ide_workspace::file_moves::read_text(&project.documents, &parent)?;
            // The outline of a longer file is empty.
            if text.len() > ide_language::MAX_PARSE_BYTES {
                return Err(IdeError::invalid("File too large"));
            }
            let outline = syntax.outline(&ide_core::LanguageId::new("rust"), &text);
            Ok(self.edit(&body, &parent, &text, &outline))
        })
        .await?;
        let edit = ide_host::ops::lsp::prepare_workspace_edit(host, window, edit).await?;
        ide_host::ops::lsp::apply_workspace_edit(host, window, edit).await
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (file, text) in files {
            let path = dir.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn the_module_around_it_or_the_crate_roots_declare_a_module() {
        let parents = |files: &[(&str, &str)], folder: &str, name: &str, own: bool| {
            let dir = project(files);
            let module = Module::new(dir.path().join(folder), name.into(), own);
            module.parents(dir.path()).map(|found| {
                let rel = |p: PathBuf| p.strip_prefix(dir.path()).unwrap().to_string_lossy().replace('\\', "/");
                found.into_iter().map(rel).collect::<Vec<_>>()
            })
        };
        let roots = [("a/src/lib.rs", ""), ("a/src/main.rs", "")];
        assert_eq!(parents(&roots, "a/src", "test", false).unwrap(), ["a/src/lib.rs", "a/src/main.rs"]);
        assert_eq!(parents(&roots, "a/src", "test", true).unwrap(), ["a/src/lib.rs", "a/src/main.rs"]);
        assert_eq!(parents(&[("src/net.rs", "")], "src/net", "http", false).unwrap(), ["src/net.rs"]);
        assert_eq!(parents(&[("src/net/mod.rs", "")], "src/net", "http", false).unwrap(), ["src/net/mod.rs"]);
        // A crate root of its own, and a folder no module is around.
        assert!(parents(&[("src/lib.rs", "")], "src", "main", false).unwrap().is_empty());
        assert!(parents(&[("src/lib.rs", "")], "tests", "a", false).unwrap().is_empty());
        // The other layout of the same module, and names that can't be declared.
        assert!(parents(&[("src/lib.rs", ""), ("src/a.rs", "")], "src", "a", true).unwrap_err().contains("a.rs"));
        assert!(parents(&[("src/lib.rs", ""), ("src/a/mod.rs", "")], "src", "a", false).is_err());
        assert!(parents(&[("src/lib.rs", "")], "src", "a-b", false).is_err());
        assert!(parents(&[("src/lib.rs", "")], "src", "self", false).is_err());
    }

    #[test]
    fn the_declaration_goes_to_the_end_once() {
        let declaration = |name: &str, text: &str| {
            let module = Module::new("src".into(), name.into(), false);
            let outline = ide_language::Syntax::new().outline(&ide_core::LanguageId::new("rust"), text);
            let edit = module.edit("\n", Path::new("src/lib.rs"), text, &outline);
            edit.files.into_iter().nth(2).map(|file| match file {
                FileEdit::Edit { mut edits, .. } => {
                    let edit = edits.remove(0);
                    (edit.range.start.line, edit.range.start.col, edit.new_text)
                }
                other => panic!("{other:?}"),
            })
        };
        assert_eq!(declaration("test", ""), Some((0, 0, "mod test;\n".into())));
        assert_eq!(declaration("test", "fn main() {}"), Some((0, 12, "\nmod test;\n".into())));
        assert_eq!(declaration("http", "fn http() {}\n"), Some((1, 0, "mod http;\n".into())));
        assert_eq!(declaration("type", "// é\u{1f600}"), Some((0, 6, "\nmod r#type;\n".into())));
        assert_eq!(declaration("test", "pub mod test;"), None);
        assert_eq!(declaration("type", "mod r#type;"), None);
        assert_eq!(declaration("тест", "mod тест {}"), None);
    }
}
