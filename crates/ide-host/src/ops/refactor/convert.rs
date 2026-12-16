//! Convert a Python module to a package (`foo.py` → `foo/__init__.py`) and back. The dotted name stays the same,
//! so importers need no edit; only the relative imports of the moved file change.

use super::rel_path;
use ide_core::{FileEdit, FileMove, IdeError, IdeResult, TextEdit, WorkspaceEdit};
use ide_language::Syntax;
use ide_workspace::file_moves::read_text;
use ide_workspace::{Documents, FolderCleanup};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::Path;

/// A line of the converted file, 0-based, as it reads before the conversion.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ImportLine {
    pub line: u32,
    pub text: String,
}

/// What converting one Python file or package would do.
#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PythonConversion {
    /// The module becomes a package (otherwise the package becomes a module).
    pub to_package: bool,
    pub moves: Vec<FileMove>,
    /// The relative-import rewrites of the moved file, in terms of its path before the move.
    pub edit: WorkspaceEdit,
    /// The relative imports `edit` rewrites.
    pub rewritten: Vec<ImportLine>,
    /// Imports of a package's `__init__.py` that name the package itself: they cannot be rewritten and are left
    /// as they are, which may break them.
    pub unsafe_imports: Vec<ImportLine>,
    /// Why the conversion is not offered; nothing else is filled in then.
    pub refusal: Option<String>,
}

impl PythonConversion {
    fn refuse(to_package: bool, why: impl Into<String>) -> Self {
        Self { to_package, refusal: Some(why.into()), ..Default::default() }
    }

    /// The folder the moves create (undo removes it) or empty (removed after).
    pub fn cleanup(&self) -> FolderCleanup {
        let mut cleanup = FolderCleanup::default();
        if let Some(m) = self.moves.first() {
            let (from, to) = (m.from.parent(), m.to.parent());
            if self.to_package {
                cleanup.remove_on_undo.extend(to.map(Path::to_path_buf));
            } else {
                cleanup.remove_after.extend(from.map(Path::to_path_buf));
            }
        }
        cleanup
    }
}

fn is_identifier(name: &str) -> bool {
    name.chars().next().is_some_and(|c| !c.is_ascii_digit()) && name.chars().all(|c| c == '_' || c.is_alphanumeric())
}

/// The conversion of `path`: a `.py` file (to a package) or a folder with `__init__.py` (to a module).
pub fn plan(root: &Path, documents: &Documents, syntax: &Syntax, path: &Path) -> IdeResult<PythonConversion> {
    let meta = std::fs::symlink_metadata(path)?;
    let to_package = meta.is_file();
    let refuse = |why: String| Ok(PythonConversion::refuse(to_package, why));
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().map(|n| n.to_string_lossy().into_owned())) else {
        return refuse("This item cannot be converted".into());
    };
    if rel_path(root, path).is_none() {
        return refuse(format!("{name} is outside the project"));
    }
    if !meta.is_file() && !meta.is_dir() {
        return refuse(format!("{name} is not a file or folder"));
    }
    let (from, to) = if to_package {
        let Some(stem) = name.strip_suffix(".py") else {
            return refuse(format!("{name} is not a Python file"));
        };
        if matches!(stem, "__init__" | "__main__" | "conftest") {
            return refuse(format!("{name} cannot become a package"));
        }
        if !is_identifier(stem) {
            return refuse(format!("{stem} is not a valid module name"));
        }
        let dir = parent.join(stem);
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if !m.is_dir() => return refuse(format!("{stem} already exists beside {name}")),
            Ok(_) if std::fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) => {
                return refuse(format!("The folder {stem} already exists and is not empty"));
            }
            _ => {}
        }
        if parent.join(format!("{stem}.pyi")).exists() {
            return refuse(format!("{stem}.pyi describes the module; move the stub to {stem}/__init__.pyi first"));
        }
        (path.to_path_buf(), dir.join("__init__.py"))
    } else {
        let init = path.join("__init__.py");
        if !std::fs::symlink_metadata(&init).is_ok_and(|m| m.is_file()) {
            return refuse(format!("{name} is not a package: it has no __init__.py"));
        }
        if !is_identifier(&name) {
            return refuse(format!("{name} is not a valid module name"));
        }
        let mut others: Vec<String> = std::fs::read_dir(path)?
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n != "__init__.py" && n != "__pycache__")
            .collect();
        if !others.is_empty() {
            others.sort();
            let more = others.len().saturating_sub(3);
            others.truncate(3);
            let more = if more > 0 { format!(" and {more} more") } else { String::new() };
            return refuse(format!("The package also holds {}{more}", others.join(", ")));
        }
        let module = parent.join(format!("{name}.py"));
        if std::fs::symlink_metadata(&module).is_ok() {
            return refuse(format!("{name}.py already exists beside the package"));
        }
        (init, module)
    };

    let text = read_text(documents, &from)?;
    let lines: Vec<&str> = text.lines().collect();
    let (mut unsafe_imports, mut rewritten) = (Vec::new(), Vec::new());
    let mut kept: Vec<TextEdit> = Vec::new();
    for (line, dots, count) in syntax.python_relative_imports(&text) {
        let at = ImportLine { line, text: lines.get(line as usize).map(|l| l.trim().to_owned()).unwrap_or_default() };
        // `from . import x` in an `__init__.py` names the package itself, which the module no longer is.
        if !to_package && count == 1 {
            unsafe_imports.push(at);
            continue;
        }
        let range = if to_package {
            ide_core::Range { start: dots.start, end: dots.start }
        } else {
            ide_core::Range { start: dots.start, end: ide_core::Pos { line: dots.start.line, col: dots.start.col + 1 } }
        };
        kept.push(TextEdit { range, new_text: if to_package { ".".into() } else { String::new() } });
        rewritten.push(at);
    }
    let files = if kept.is_empty() {
        Vec::new()
    } else {
        vec![FileEdit::Edit { path: from.clone().into(), edits: kept, version: None }]
    };
    Ok(PythonConversion {
        to_package,
        moves: vec![FileMove { from: from.into(), to: to.into() }],
        edit: WorkspaceEdit { files, ..Default::default() },
        rewritten,
        unsafe_imports,
        refusal: None,
    })
}

/// [`plan`] that fails for a refused conversion, for the op that writes.
pub fn plan_or_error(root: &Path, documents: &Documents, syntax: &Syntax, path: &Path) -> IdeResult<PythonConversion> {
    let plan = plan(root, documents, syntax, path)?;
    match &plan.refusal {
        Some(why) => Err(IdeError::invalid(why.clone())),
        None => Ok(plan),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_workspace::FileMoves;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    struct Fixture {
        _dir: tempfile::TempDir,
        root: PathBuf,
        documents: Documents,
        moves: FileMoves,
    }

    fn fixture(files: &[(&str, &str)]) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        for (name, text) in files {
            let path = root.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let documents =
            Documents::new(Arc::new(|_| {}), Box::new(|_: &Path, _: Option<&str>| ide_core::LanguageId::new("python")));
        Fixture { _dir: dir, root, documents, moves: FileMoves::new() }
    }

    impl Fixture {
        fn plan(&self, path: &str) -> PythonConversion {
            plan(&self.root, &self.documents, &Syntax::new(), &self.root.join(path)).unwrap()
        }

        fn convert(&self, path: &str) -> u32 {
            let plan = self.plan(path);
            assert_eq!(plan.refusal, None);
            let mut edit = plan.edit.clone();
            self.documents.prepare_workspace_edit(&mut edit).unwrap();
            let apply = |e: &WorkspaceEdit| self.documents.apply_file_move_edits(e);
            self.moves
                .perform_with(&self.documents, None, &plan.moves, &edit, "Convert", &apply, &plan.cleanup())
                .unwrap()
        }

        fn read(&self, path: &str) -> String {
            fs::read_to_string(self.root.join(path)).unwrap()
        }

        fn exists(&self, path: &str) -> bool {
            self.root.join(path).exists()
        }
    }

    fn refusal(f: &Fixture, path: &str) -> String {
        f.plan(path).refusal.unwrap_or_else(|| panic!("{path} was not refused"))
    }

    #[test]
    fn a_module_becomes_a_package_with_its_relative_imports_deepened_and_undo_restores_the_tree() {
        let f = fixture(&[
            ("pkg/__init__.py", ""),
            ("pkg/models.py", "class Task: ...\n"),
            ("pkg/foo.py", "from .models import Task\nfrom . import models\nimport os\nfrom os import path\n"),
            ("main.py", "import pkg.foo\nfrom pkg.foo import x\nfrom pkg import foo\n"),
        ]);
        let plan = f.plan("pkg/foo.py");
        assert!(plan.to_package && plan.unsafe_imports.is_empty());
        assert_eq!(
            plan.rewritten.iter().map(|l| (l.line, l.text.as_str())).collect::<Vec<_>>(),
            [(0, "from .models import Task"), (1, "from . import models")]
        );
        let importers: Vec<_> = plan
            .edit
            .files
            .iter()
            .map(|e| match e {
                FileEdit::Edit { path, .. } => path.to_path_buf(),
                _ => PathBuf::new(),
            })
            .collect();
        assert_eq!(importers, [f.root.join("pkg/foo.py")], "importers keep their dotted name");

        let id = f.convert("pkg/foo.py");
        assert!(!f.exists("pkg/foo.py"));
        assert_eq!(
            f.read("pkg/foo/__init__.py"),
            "from ..models import Task\nfrom .. import models\nimport os\nfrom os import path\n"
        );
        assert_eq!(f.read("main.py"), "import pkg.foo\nfrom pkg.foo import x\nfrom pkg import foo\n");

        f.moves.undo(&f.documents, id).unwrap();
        assert_eq!(
            f.read("pkg/foo.py"),
            "from .models import Task\nfrom . import models\nimport os\nfrom os import path\n"
        );
        assert!(!f.exists("pkg/foo"), "the folder the conversion made is gone");
    }

    #[test]
    fn a_package_becomes_a_module_and_its_own_package_imports_are_listed_not_rewritten() {
        let f = fixture(&[
            ("pkg/__init__.py", ""),
            ("pkg/models.py", ""),
            (
                "pkg/foo/__init__.py",
                "from ..models import Task\nfrom . import x\nfrom .y import z\nfrom .. import models\n",
            ),
            ("pkg/foo/__pycache__/__init__.cpython-311.pyc", ""),
        ]);
        let plan = f.plan("pkg/foo");
        assert!(!plan.to_package);
        assert_eq!(
            plan.rewritten.iter().map(|l| l.line).collect::<Vec<_>>(),
            [0, 3],
            "only imports of other packages are rewritten"
        );
        assert_eq!(
            plan.unsafe_imports.iter().map(|l| (l.line, l.text.as_str())).collect::<Vec<_>>(),
            [(1, "from . import x"), (2, "from .y import z")]
        );
        let id = f.convert("pkg/foo");
        assert_eq!(
            f.read("pkg/foo.py"),
            "from .models import Task\nfrom . import x\nfrom .y import z\nfrom . import models\n"
        );
        assert!(!f.exists("pkg/foo"), "the emptied folder and its cache are gone");

        f.moves.undo(&f.documents, id).unwrap();
        assert_eq!(
            f.read("pkg/foo/__init__.py"),
            "from ..models import Task\nfrom . import x\nfrom .y import z\nfrom .. import models\n"
        );
        assert!(!f.exists("pkg/foo.py"));
    }

    #[test]
    fn a_module_is_refused_where_a_package_could_not_take_its_place() {
        let f = fixture(&[
            ("a.py", ""),
            ("a/keep.txt", ""),
            ("b.py", ""),
            ("b", ""),
            ("c.py", ""),
            ("c.pyi", ""),
            ("conftest.py", ""),
            ("__main__.py", ""),
            ("my-mod.py", ""),
            ("notes.txt", ""),
            ("d.py", ""),
        ]);
        fs::create_dir(f.root.join("d")).unwrap();
        assert!(refusal(&f, "a.py").contains("not empty"));
        assert!(refusal(&f, "b.py").contains("already exists"));
        assert!(refusal(&f, "c.py").contains("c.pyi"));
        assert!(refusal(&f, "conftest.py").contains("cannot become a package"));
        assert!(refusal(&f, "__main__.py").contains("cannot become a package"));
        assert!(refusal(&f, "my-mod.py").contains("not a valid module name"));
        assert!(refusal(&f, "notes.txt").contains("not a Python file"));
        assert!(f.plan("d.py").refusal.is_none(), "an empty folder of that name is no obstacle");
    }

    #[test]
    fn a_package_is_refused_with_other_content_a_module_beside_it_or_no_init() {
        let f = fixture(&[
            ("p/__init__.py", ""),
            ("p/a.py", ""),
            ("p/b.py", ""),
            ("p/data.json", ""),
            ("p/py.typed", ""),
            ("q/__init__.py", ""),
            ("q.py", ""),
            ("r/a.py", ""),
            ("s/__init__.py", ""),
            ("s/sub/__init__.py", ""),
            ("ok/__init__.py", ""),
            ("ok/__pycache__/x.pyc", ""),
        ]);
        let why = refusal(&f, "p");
        assert!(why.contains("a.py, b.py, data.json and 1 more"), "{why}");
        assert!(refusal(&f, "q").contains("q.py already exists"));
        assert!(refusal(&f, "r").contains("no __init__.py"));
        assert!(refusal(&f, "s").contains("sub"));
        assert!(f.plan("ok").refusal.is_none());
        assert!(f.exists("p/a.py") && f.exists("s/sub"), "a refusal writes nothing");
    }

    #[test]
    fn the_module_still_imports_after_the_conversion_in_both_directions() {
        let python = std::process::Command::new("python3").args(["-I", "--version"]).output();
        if !python.is_ok_and(|o| o.status.success()) {
            return;
        }
        let f = fixture(&[("foo.py", "name = 42\n")]);
        let imports = |f: &Fixture| {
            let code =
                "import sys; sys.path.insert(0, sys.argv[1])\nimport foo\nfrom foo import name\nassert name == 42";
            std::process::Command::new("python3")
                .args(["-I", "-B", "-c", code])
                .arg(&f.root)
                .output()
                .unwrap()
                .status
                .success()
        };
        assert!(imports(&f));
        f.convert("foo.py");
        assert!(f.exists("foo/__init__.py") && imports(&f));
        f.convert("foo");
        assert!(f.exists("foo.py") && !f.exists("foo") && imports(&f));
    }

    #[test]
    fn unsaved_text_is_what_the_rewrite_reads() {
        let f = fixture(&[("pkg/__init__.py", ""), ("pkg/foo.py", "from . import a\n")]);
        let info = f.documents.open(&f.root.join("pkg/foo.py")).unwrap();
        f.documents.replace_all(info.id, "from .a import b\nx = 1\n").unwrap();
        let plan = f.plan("pkg/foo.py");
        assert_eq!(plan.rewritten.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(), ["from .a import b"]);
    }

    #[test]
    fn relative_imports_change_by_syntax_wherever_the_module_sits() {
        let body = "import os\nif TYPE_CHECKING:\n    from .x import y\nimport os; from . import y\nfrom .a import b; from ..c import d\nfrom .q import \\\n    r\nfrom .z import (\n    a,\n    b,\n)\n";
        let deeper = "import os\nif TYPE_CHECKING:\n    from ..x import y\nimport os; from .. import y\nfrom ..a import b; from ...c import d\nfrom ..q import \\\n    r\nfrom ..z import (\n    a,\n    b,\n)\n";
        let f = fixture(&[("src/foo.py", "from .models import T\n"), ("my-lib/a/foo.py", body)]);
        let id = f.convert("src/foo.py");
        assert_eq!(f.read("src/foo/__init__.py"), "from ..models import T\n");
        f.moves.undo(&f.documents, id).unwrap();
        f.convert("my-lib/a/foo.py");
        assert_eq!(f.read("my-lib/a/foo/__init__.py"), deeper);
        f.convert("my-lib/a/foo");
        assert_eq!(f.read("my-lib/a/foo.py"), body);
    }

    #[test]
    fn one_dot_imports_of_an_init_are_unsafe_and_untouched() {
        let f = fixture(&[("p/foo/__init__.py", "from .a import b; from ..c import d\nif T:\n    from . import e\n")]);
        let plan = f.plan("p/foo");
        assert_eq!(plan.unsafe_imports.iter().map(|l| l.line).collect::<Vec<_>>(), [0, 2]);
        assert_eq!(plan.rewritten.iter().map(|l| l.line).collect::<Vec<_>>(), [0]);
        f.convert("p/foo");
        assert_eq!(f.read("p/foo.py"), "from .a import b; from .c import d\nif T:\n    from . import e\n");
    }

    #[cfg(unix)]
    #[test]
    fn an_init_that_is_a_link_is_refused() {
        let f = fixture(&[("real.py", ""), ("p/other.txt", "")]);
        fs::remove_file(f.root.join("p/other.txt")).unwrap();
        std::os::unix::fs::symlink(f.root.join("real.py"), f.root.join("p/__init__.py")).unwrap();
        assert!(refusal(&f, "p").contains("no __init__.py"));
    }
}
