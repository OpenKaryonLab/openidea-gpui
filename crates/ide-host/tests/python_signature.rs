//! Python Change Signature against real rope: the matrix of `python_signature.py`. `#[ignore]`d
//! because it needs rope: `cargo test -p ide-host --test python_signature -- --ignored`.
//! The interpreter is `$ROPE_PYTHON`,
//! else `python3` / `python`.

use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Relative to the crate directory, where `cargo test` and the smoke job run the binary.
const HELPER: &str = "src/python_signature.py";

fn python() -> String {
    if let Ok(python) = std::env::var("ROPE_PYTHON") {
        return python;
    }
    ["python3", "python"]
        .into_iter()
        .find(|p| Command::new(p).args(["-c", "import rope"]).output().is_ok_and(|o| o.status.success()))
        .expect("python with rope (pip install rope) on PATH, or ROPE_PYTHON")
        .to_owned()
}

/// A parameter row: name, default, index in the current parameter list (-1: new).
type Row = (&'static str, &'static str, i32);

struct Project {
    dir: tempfile::TempDir,
}

impl Project {
    fn new(files: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Self { dir }
    }

    fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    fn run(&self, request: Value) -> Value {
        let mut child = Command::new(python())
            .arg(HELPER)
            // what a Windows console would decode stdin with
            .env("PYTHONIOENCODING", "cp1252")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(request.to_string().as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// `word` on the first line of `file` containing `line`, as an LSP position.
    fn at(&self, file: &str, line: &str, word: &str) -> (usize, usize) {
        let text = std::fs::read_to_string(self.root().join(file)).unwrap();
        let (i, l) = text.lines().enumerate().find(|(_, l)| l.contains(line)).expect("line");
        (i, l[..l.find(line).unwrap() + line.find(word).unwrap()].encode_utf16().count())
    }

    fn request(&self, op: &str, file: &str, at: (usize, usize), overlay: &BTreeMap<String, String>) -> Value {
        let overlay: BTreeMap<String, &String> =
            overlay.iter().map(|(k, v)| (self.root().join(k).to_string_lossy().into_owned(), v)).collect();
        json!({
            "op": op, "root": self.root(), "file": self.root().join(file), "line": at.0, "col": at.1,
            "overlay": overlay,
        })
    }

    /// The parameter rows rope reads at `at`.
    fn info(&self, file: &str, line: &str, word: &str) -> Result<Vec<String>, String> {
        let at = self.at(file, line, word);
        let answer = self.run(self.request("info", file, at, &BTreeMap::new()));
        if answer["ok"] != true {
            return Err(answer["error"].as_str().unwrap().to_owned());
        }
        Ok(answer["result"]["params"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["name"].as_str().unwrap().to_owned())
            .collect())
    }

    fn change(&self, c: &Change) -> Result<(BTreeMap<String, String>, Vec<String>), String> {
        self.change_all(c).map(|done| (done.files, done.warnings))
    }

    fn change_all(&self, c: &Change) -> Result<Done, String> {
        let at = self.at(c.file, c.line, c.word);
        let mut request = self.request("change", c.file, at, &c.overlay());
        let rows: Vec<Value> = c
            .rows
            .iter()
            .map(|(n, d, i)| json!({ "name": n, "defaultValue": d, "originalIndex": i, "type": "" }))
            .collect();
        request["change"] = json!({ "name": c.name, "params": rows, "hierarchy": true });
        request["sites"] = c
            .sites
            .iter()
            .map(|(file, line, word)| {
                let (l, col) = self.at(file, line, word);
                json!({ "path": self.root().join(file), "line": l, "col": col, "len": word.trim_end_matches('(').len() })
            })
            .collect();
        let answer = self.run(request);
        if answer["ok"] != true {
            return Err(answer["error"].as_str().unwrap().to_owned());
        }
        let root = self.root();
        let files = answer["result"]["files"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| {
                (
                    Path::new(k).strip_prefix(&root).unwrap().to_string_lossy().into_owned(),
                    v.as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let strings = |key: &str| -> Vec<String> {
            answer["result"][key].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_owned()).collect()
        };
        Ok(Done { files, warnings: strings("warnings"), unresolved: strings("unresolved") })
    }
}

/// What the helper answered for a change.
struct Done {
    files: BTreeMap<String, String>,
    warnings: Vec<String>,
    unresolved: Vec<String>,
}

struct Change {
    file: &'static str,
    line: &'static str,
    word: &'static str,
    name: &'static str,
    rows: Vec<Row>,
    unsaved: Vec<(&'static str, &'static str)>,
    /// Calls a type-aware server reports: file, a line, and the word on it that names the function.
    sites: Vec<(&'static str, &'static str, &'static str)>,
}

impl Change {
    fn overlay(&self) -> BTreeMap<String, String> {
        self.unsaved.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }
}

fn change(file: &'static str, line: &'static str, word: &'static str, name: &'static str, rows: Vec<Row>) -> Change {
    Change { file, line, word, name, rows, unsaved: Vec::new(), sites: Vec::new() }
}

/// Runs `c` on `files` and compares every changed file; `expect` lists exactly the files that change.
#[track_caller]
fn check(files: &[(&str, &str)], c: Change, expect: &[(&str, &str)]) -> Vec<String> {
    let project = Project::new(files);
    let (changed, warnings) = project.change(&c).unwrap_or_else(|e| panic!("refused: {e}"));
    let want: BTreeMap<String, String> = expect.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
    assert_eq!(changed, want);
    warnings
}

#[track_caller]
fn refused(files: &[(&str, &str)], c: Change) -> String {
    Project::new(files).change(&c).expect_err("should be refused")
}

const LIB: &str = "def f(a, b=2, *args, key=1, **kw):\n    return a\n";

#[test]
#[ignore = "needs rope"]
fn reads_the_parameter_list_from_a_call_a_header_or_the_class() {
    let files = [(
        "lib.py",
        "class C:\n    def __init__(self, a, /, b=1, *, c):\n        pass\n\n    def m(self, x):\n        pass\n\n\ndef f(a, b=2, *args, key=1, **kw):\n    return a\n\n\nf(1)\nC(1, c=2).m(3)\n",
    )];
    let p = Project::new(&files);
    let rows = |r: Result<Vec<String>, String>| r.unwrap().join(" ");
    assert_eq!(rows(p.info("lib.py", "def f(", "f(")), "a b *args key **kw");
    assert_eq!(rows(p.info("lib.py", "def f(a, b=2", "b=2")), "a b *args key **kw", "caret inside the header");
    assert_eq!(rows(p.info("lib.py", "f(1)", "f(")), "a b *args key **kw", "caret on a call");
    assert_eq!(rows(p.info("lib.py", "def __init__", "__init__")), "self a / b * c");
    assert_eq!(rows(p.info("lib.py", "class C", "C")), "self a / b * c", "the class stands for __init__");
    assert_eq!(rows(p.info("lib.py", "C(1, c=2).m(3)", "m(")), "self x", "caret on a method call");
    assert!(p.info("lib.py", "    return a", "return").is_err(), "caret in a body is not a function");
}

#[test]
#[ignore = "needs rope"]
fn reorders_positional_arguments_in_every_file_through_re_exports_and_relative_imports() {
    // A call through an alias (`import f as g`) is a reference the language server reports.
    let mut c = change("pkg/core.py", "def f(", "f(", "f", vec![("b", "", 1), ("a", "", 0)]);
    c.sites = vec![("top.py", "g(5, 6)", "g")];
    check(
        &[
            ("pkg/__init__.py", "from .core import f\n"),
            ("pkg/core.py", "def f(a, b):\n    return a - b\n"),
            ("pkg/sub/use.py", "from .. import f\n\nf(1, 2)\nf(b=2, a=1)\n"),
            ("top.py", "import pkg\nfrom pkg.core import f as g\n\npkg.f(3, 4)\ng(5, 6)\n"),
        ],
        c,
        &[
            ("pkg/core.py", "def f(b, a):\n    return a - b\n"),
            ("pkg/sub/use.py", "from .. import f\n\nf(2, 1)\nf(b=2, a=1)\n"),
            ("top.py", "import pkg\nfrom pkg.core import f as g\n\npkg.f(4, 3)\ng(6, 5)\n"),
        ],
    );
}

#[test]
#[ignore = "needs rope"]
fn keeps_annotations_defaults_decorators_and_the_return_type() {
    check(
        &[(
            "m.py",
            "import functools\n\n\n@functools.cache\ndef f(a: int, b: str = \"x\", *, flag: bool = False, n: int = 0) -> dict[str, int]:  # note\n    return {}\n\n\nf(1, \"y\", flag=True)\n",
        )],
        change(
            "m.py",
            "def f(",
            "f(",
            "f",
            vec![("a", "", 0), ("b", "\"x\"", 1), ("*", "", 2), ("n", "0", 4), ("flag", "False", 3)],
        ),
        &[(
            "m.py",
            "import functools\n\n\n@functools.cache\ndef f(a: int, b: str = \"x\", *, n: int = 0, flag: bool = False) -> dict[str, int]:  # note\n    return {}\n\n\nf(1, \"y\", flag=True)\n",
        )],
    );
}

#[test]
#[ignore = "needs rope"]
fn refuses_a_default_before_a_parameter_without_one() {
    let e = refused(&[("m.py", LIB)], change("m.py", "def f(", "f(", "f", vec![("b", "2", 1), ("a", "", 0)]));
    assert!(e.contains("follows a parameter with a default"), "{e}");
}

#[test]
#[ignore = "needs rope"]
fn moves_a_defaulted_parameter_to_keyword_style_calls_when_it_is_skipped() {
    // `f(1, 2)` binds a=1, b=2; with `b` moved after `c=0` the call keeps meaning by naming it.
    check(
        &[("m.py", "def f(a, b=2, c=0):\n    pass\n\n\nf(1, 5)\nf(1, c=3)\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0), ("c", "0", 2), ("b", "2", 1)]),
        &[("m.py", "def f(a, c=0, b=2):\n    pass\n\n\nf(1, b=5)\nf(1, c=3)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn adds_a_parameter_with_a_default_and_calls_stay_valid() {
    check(
        &[("m.py", "def f(a, b):\n    pass\n\n\nf(1, 2)\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0), ("b", "", 1), ("c", "None", -1)]),
        &[("m.py", "def f(a, b, c=None):\n    pass\n\n\nf(1, 2)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn an_added_default_stands_in_while_a_later_argument_stays_positional() {
    check(
        &[("m.py", "def f(a, b=2):\n    pass\n\n\nf(1, 5)\nf(1)\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0), ("c", "0", -1), ("b", "2", 1)]),
        &[("m.py", "def f(a, c=0, b=2):\n    pass\n\n\nf(1, 0, 5)\nf(1)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn refuses_a_new_parameter_without_a_default() {
    let e = refused(&[("m.py", LIB)], change("m.py", "def f(", "f(", "f", vec![("a", "", 0), ("z", "", -1)]));
    assert!(e.contains("Default value"), "{e}");
}

#[test]
#[ignore = "needs rope"]
fn removes_a_parameter_from_positional_and_keyword_calls() {
    let warnings = check(
        &[("m.py", "def f(a, b, c=3):\n    return a + c\n\n\nf(1, 2)\nf(1, 2, 4)\nf(1, c=4, b=2)\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0), ("c", "3", 2)]),
        &[("m.py", "def f(a, c=3):\n    return a + c\n\n\nf(1)\nf(1, 4)\nf(1, c=4)\n")],
    );
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[test]
#[ignore = "needs rope"]
fn warns_when_a_removed_parameter_is_still_used() {
    let warnings = check(
        &[("m.py", "def f(a, b):\n    return a + b\n\n\nf(1, 2)\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0)]),
        &[("m.py", "def f(a):\n    return a + b\n\n\nf(1)\n")],
    );
    assert!(warnings[0].contains("'b' is removed but still used"), "{warnings:?}");
}

#[test]
#[ignore = "needs rope"]
fn renames_parameters_in_the_body_and_in_keyword_arguments_but_not_in_other_scopes() {
    check(
        &[
            (
                "m.py",
                "def f(a, b=2):\n    xs = [a for a in range(3)]\n\n    def g(a):\n        return a\n\n    return a + b\n",
            ),
            ("u.py", "from m import f\n\nf(a=1)\nf(1, b=3)\n"),
        ],
        change("m.py", "def f(", "f(", "f", vec![("first", "", 0), ("b", "2", 1)]),
        &[
            (
                "m.py",
                "def f(first, b=2):\n    xs = [a for a in range(3)]\n\n    def g(a):\n        return a\n\n    return first + b\n",
            ),
            ("u.py", "from m import f\n\nf(first=1)\nf(1, b=3)\n"),
        ],
    );
}

#[test]
#[ignore = "needs rope"]
fn renames_the_function_everywhere() {
    check(
        &[("m.py", "def f(a):\n    pass\n"), ("u.py", "from m import f\n\nf(1)\n")],
        change("m.py", "def f(", "f(", "run", vec![("a", "", 0)]),
        &[("m.py", "def run(a):\n    pass\n"), ("u.py", "from m import run\n\nrun(1)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn variadic_parameters_move_with_their_arguments() {
    check(
        &[("m.py", "def f(a, *args, **kw):\n    pass\n\n\nf(1, 2, 3, x=4)\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0), ("sep", "None", -1), ("*args", "", 1), ("**kw", "", 2)]),
        &[("m.py", "def f(a, sep=None, *args, **kw):\n    pass\n\n\nf(1, None, 2, 3, x=4)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn dropping_args_drops_the_extra_positional_arguments() {
    let warnings = check(
        &[("m.py", "def f(a, *args):\n    pass\n\n\nf(1, 2, 3)\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0)]),
        &[("m.py", "def f(a):\n    pass\n\n\nf(1)\n")],
    );
    assert!(warnings[0].contains("removed '*' parameter"), "{warnings:?}");
}

#[test]
#[ignore = "needs rope"]
fn keyword_only_and_positional_only_markers_follow_their_parameters() {
    check(
        &[("m.py", "def f(a, b, /, c, *, d):\n    pass\n\n\nf(1, 2, 3, d=4)\nf(1, 2, c=3, d=4)\n")],
        change(
            "m.py",
            "def f(",
            "f(",
            "f",
            vec![("a", "", 0), ("b", "", 1), ("/", "", 2), ("*", "", 4), ("c", "", 3), ("d", "", 5)],
        ),
        &[("m.py", "def f(a, b, /, *, c, d):\n    pass\n\n\nf(1, 2, c=3, d=4)\nf(1, 2, c=3, d=4)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn refuses_what_python_rejects() {
    let at =
        |rows: Vec<Row>| refused(&[("m.py", "def f(a, b, c):\n    pass\n")], change("m.py", "def f(", "f(", "f", rows));
    assert!(at(vec![("a", "", 0), ("a", "", 1)]).contains("Duplicate parameter name"));
    assert!(at(vec![("a", "", 0), ("class", "1", -1)]).contains("not a valid parameter name"));
    assert!(at(vec![("a", "", 0), ("*", "", -1)]).contains("keyword-only"));
    assert!(at(vec![("**kw", "", -1), ("a", "", 0)]).contains("must be last"));
    assert!(at(vec![("a", "", 0), ("*x", "", -1), ("*y", "", -1)]).contains("Only one"));
    assert!(at(vec![("a", "", 0), ("b", "1+", -1)]).contains("not a valid expression"));
    let e = refused(
        &[("m.py", "def f(a, b):\n    pass\n")],
        change("m.py", "def f(", "f(", "class", vec![("a", "", 0), ("b", "", 1)]),
    );
    assert!(e.contains("Cannot rename"), "{e}");
}

#[test]
#[ignore = "needs rope"]
fn refuses_renaming_a_parameter_to_the_name_of_another() {
    let e = refused(
        &[("m.py", "def f(a, b):\n    pass\n")],
        change("m.py", "def f(", "f(", "f", vec![("b", "", 0), ("a", "", 1)]),
    );
    assert!(e.contains("another parameter has that name"), "{e}");
}

#[test]
#[ignore = "needs rope"]
fn methods_change_with_their_overrides_and_every_kind_of_call() {
    let files = [
        (
            "m.py",
            "class Base:\n    def run(self, x, y):\n        return x\n\n\nclass Child(Base):\n    def run(self, x, y):\n        return super().run(x, y)\n\n\ndef use(o: Base):\n    o.run(1, 2)\n    Base.run(o, 1, 2)\n    Child().run(y=2, x=1)\n",
        ),
        ("n.py", "from m import Base\n\nBase().run(\n    1,\n    2,\n)\n"),
    ];
    let mut c = change("m.py", "def run(self, x, y)", "run(", "run", vec![("self", "", 0), ("y", "", 2), ("x", "", 1)]);
    // rope resolves neither an annotated parameter nor `super()`; the language server does.
    c.sites = vec![("m.py", "o.run(1, 2)", "run("), ("m.py", "super().run(", "run(")];
    check(
        &files,
        c,
        &[
            (
                "m.py",
                "class Base:\n    def run(self, y, x):\n        return x\n\n\nclass Child(Base):\n    def run(self, y, x):\n        return super().run(y, x)\n\n\ndef use(o: Base):\n    o.run(2, 1)\n    Base.run(o, 2, 1)\n    Child().run(y=2, x=1)\n",
            ),
            ("n.py", "from m import Base\n\nBase().run(\n    2,\n    1,\n)\n"),
        ],
    );
}

#[test]
#[ignore = "needs rope"]
fn refuses_to_change_the_self_parameter_of_a_method() {
    let e = refused(
        &[("m.py", "class C:\n    def m(self, x):\n        pass\n")],
        change("m.py", "def m(", "m(", "m", vec![("x", "", 1), ("self", "", 0)]),
    );
    assert!(e.contains("cannot be changed"), "{e}");
}

#[test]
#[ignore = "needs rope"]
fn static_and_class_methods_bind_like_their_decorators() {
    check(
        &[(
            "m.py",
            "class C:\n    @staticmethod\n    def s(p, q):\n        pass\n\n    @classmethod\n    def c(cls, p, q):\n        pass\n\n\nC.s(1, 2)\nC().s(1, 2)\nC.c(1, 2)\nC().c(1, 2)\n",
        )],
        change("m.py", "def s(", "s(", "s", vec![("q", "", 1), ("p", "", 0)]),
        &[(
            "m.py",
            "class C:\n    @staticmethod\n    def s(q, p):\n        pass\n\n    @classmethod\n    def c(cls, p, q):\n        pass\n\n\nC.s(2, 1)\nC().s(2, 1)\nC.c(1, 2)\nC().c(1, 2)\n",
        )],
    );
    check(
        &[("m.py", "class C:\n    @classmethod\n    def c(cls, p, q):\n        pass\n\n\nC.c(1, 2)\nC().c(1, 2)\n")],
        change("m.py", "def c(", "c(", "c", vec![("cls", "", 0), ("q", "", 2), ("p", "", 1)]),
        &[("m.py", "class C:\n    @classmethod\n    def c(cls, q, p):\n        pass\n\n\nC.c(2, 1)\nC().c(2, 1)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn constructors_are_changed_from_the_class_or_the_init_and_subclasses_through_super() {
    let files = [
        (
            "m.py",
            "class Base:\n    def __init__(self, a, b=1):\n        self.a = a\n\n\nclass Child(Base):\n    def __init__(self, a, b=1):\n        super().__init__(a, b)\n\n\nBase(1, b=2)\nBase(3)\nChild(7, 8)\n",
        ),
        ("__init__.py", "from m import Base\n"),
        ("u.py", "from . import Base\n\nBase(5, 6)\n"),
    ];
    let expect: &[(&str, &str)] = &[
        (
            "m.py",
            "class Base:\n    def __init__(self, b=1, a=0):\n        self.a = a\n\n\nclass Child(Base):\n    def __init__(self, a, b=1):\n        super().__init__(b, a)\n\n\nBase(b=2, a=1)\nBase(a=3)\nChild(7, 8)\n",
        ),
        ("u.py", "from . import Base\n\nBase(6, 5)\n"),
    ];
    let rows = vec![("self", "", 0), ("b", "1", 2), ("a", "0", 1)];
    let mut c = change("m.py", "def __init__(self, a, b=1):", "__init__", "__init__", rows);
    c.sites = vec![("m.py", "super().__init__(a, b)", "__init__(")]; // rope doesn't resolve `super()`
    check(&files, c, expect);
}

#[test]
#[ignore = "needs rope"]
fn refuses_renaming_init() {
    let e = refused(
        &[("m.py", "class C:\n    def __init__(self, a):\n        pass\n")],
        change("m.py", "def __init__", "__init__", "make", vec![("self", "", 0), ("a", "", 1)]),
    );
    assert!(e.contains("Cannot rename"), "{e}");
}

#[test]
#[ignore = "needs rope"]
fn an_override_with_another_parameter_list_is_left_with_a_warning() {
    let warnings = check(
        &[(
            "m.py",
            "class A:\n    def m(self, x, y):\n        pass\n\n\nclass B(A):\n    def m(self, x, y, z=0):\n        pass\n",
        )],
        change("m.py", "def m(self, x, y):", "m(", "m", vec![("self", "", 0), ("y", "", 2), ("x", "", 1)]),
        &[(
            "m.py",
            "class A:\n    def m(self, y, x):\n        pass\n\n\nclass B(A):\n    def m(self, x, y, z=0):\n        pass\n",
        )],
    );
    assert!(warnings[0].contains("m.py:7") && warnings[0].contains("override"), "{warnings:?}");
}

#[test]
#[ignore = "needs rope"]
fn calls_with_unpacking_or_comments_are_listed_and_left_alone() {
    let warnings = check(
        &[(
            "m.py",
            "def f(a, b):\n    pass\n\n\nargs = (1, 2)\nf(*args)\nf(1,  # first\n  2)\nf(**{'a': 1, 'b': 2})\nf(1, 2)\n",
        )],
        change("m.py", "def f(", "f(", "f", vec![("b", "", 1), ("a", "", 0)]),
        &[(
            "m.py",
            "def f(b, a):\n    pass\n\n\nargs = (1, 2)\nf(*args)\nf(1,  # first\n  2)\nf(**{'a': 1, 'b': 2})\nf(2, 1)\n",
        )],
    );
    assert_eq!(warnings.len(), 3, "{warnings:?}");
    assert!(warnings.iter().any(|w| w.contains("unpacking")));
    assert!(warnings.iter().any(|w| w.contains("comments")));
}

#[test]
#[ignore = "needs rope"]
fn an_unrecognised_decorator_warns() {
    let warnings = check(
        &[("m.py", "import deco\n\n\n@deco.wrap\ndef f(a, b):\n    pass\n\n\nf(1, 2)\n")],
        change("m.py", "def f(", "f(", "f", vec![("b", "", 1), ("a", "", 0)]),
        &[("m.py", "import deco\n\n\n@deco.wrap\ndef f(b, a):\n    pass\n\n\nf(2, 1)\n")],
    );
    assert!(warnings[0].contains("@deco.wrap"), "{warnings:?}");
}

#[test]
#[ignore = "needs rope"]
fn properties_are_refused() {
    let p = Project::new(&[("m.py", "class C:\n    @property\n    def p(self):\n        return 1\n")]);
    assert!(p.info("m.py", "def p(", "p(").unwrap_err().contains("property"));
}

#[test]
#[ignore = "needs rope"]
fn multi_line_parameter_lists_and_calls_keep_one_item_per_line() {
    check(
        &[("m.py", "def f(\n    a,\n    b=2,\n    c=3,\n):\n    pass\n\n\nf(\n    1,\n    2,\n    3,\n)\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0), ("c", "3", 2), ("b", "2", 1)]),
        &[("m.py", "def f(\n    a,\n    c=3,\n    b=2,\n):\n    pass\n\n\nf(\n    1,\n    3,\n    2,\n)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn unsaved_buffers_are_what_rope_reads() {
    let project = Project::new(&[("m.py", "def f(a, b):\n    pass\n"), ("u.py", "from m import f\n\nf(1, 2)\n")]);
    let mut c = change("m.py", "def f(", "f(", "f", vec![("b", "", 1), ("a", "", 0)]);
    c.unsaved = vec![("u.py", "from m import f\n\nf(1, 2)\nf(3, 4)\n")];
    let (changed, _) = project.change(&c).unwrap();
    assert_eq!(changed["u.py"], "from m import f\n\nf(2, 1)\nf(4, 3)\n");
    assert_eq!(
        std::fs::read_to_string(project.root().join("u.py")).unwrap(),
        "from m import f\n\nf(1, 2)\n",
        "disk untouched"
    );
}

#[test]
#[ignore = "needs rope"]
fn call_sites_from_a_type_aware_server_are_updated_too() {
    let project = Project::new(&[(
        "m.py",
        "class A:\n    def m(self, x, y):\n        pass\n\n\ndef make():\n    return get().m(1, 2)\n",
    )]);
    let at = project.at("m.py", "def m(", "m(");
    let mut request = project.request("change", "m.py", at, &BTreeMap::new());
    let (line, col) = project.at("m.py", "get().m(", "m(");
    request["sites"] = json!([{ "path": project.root().join("m.py"), "line": line, "col": col, "len": 1 }]);
    request["change"] = json!({ "name": "m", "hierarchy": true, "params": [
        { "name": "self", "defaultValue": "", "originalIndex": 0, "type": "" },
        { "name": "y", "defaultValue": "", "originalIndex": 2, "type": "" },
        { "name": "x", "defaultValue": "", "originalIndex": 1, "type": "" },
    ]});
    let answer = project.run(request);
    let text = answer["result"]["files"].as_object().unwrap().values().next().unwrap().as_str().unwrap().to_owned();
    assert!(text.contains("get().m(2, 1)"), "{text}");
}

#[test]
#[ignore = "needs rope"]
fn unicode_text_and_crlf_files() {
    check(
        &[("m.py", "def f(a, b):\n    return 'é😀'\n\n\nf('é', '😀')\n")],
        change("m.py", "def f(", "f(", "f", vec![("b", "", 1), ("a", "", 0)]),
        &[("m.py", "def f(b, a):\n    return 'é😀'\n\n\nf('😀', 'é')\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn syntax_errors_in_other_files_do_not_stop_the_change() {
    check(
        &[
            ("m.py", "def f(a, b):\n    pass\n"),
            ("broken.py", "def (:\nf(1, 2)\n"),
            ("u.py", "from m import f\nf(1, 2)\n"),
        ],
        change("m.py", "def f(", "f(", "f", vec![("b", "", 1), ("a", "", 0)]),
        &[("m.py", "def f(b, a):\n    pass\n"), ("u.py", "from m import f\nf(2, 1)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn refuses_a_function_name_that_the_scope_already_has() {
    let module = "def f(a):\n    pass\n\n\ndef run():\n    pass\n";
    let e = refused(&[("m.py", module)], change("m.py", "def f(", "f(", "run", vec![("a", "", 0)]));
    assert!(e.contains("already defined"), "{e}");
    let class = "class C:\n    def f(self):\n        pass\n\n    run = 1\n";
    let e = refused(&[("m.py", class)], change("m.py", "def f(", "f(", "run", vec![("self", "", 0)]));
    assert!(e.contains("already defined"), "{e}");
}

#[test]
#[ignore = "needs rope"]
fn warns_when_a_new_parameter_name_is_used_in_the_body() {
    let warnings = check(
        &[("m.py", "def f(a):\n    total = a\n    return total\n")],
        change("m.py", "def f(", "f(", "f", vec![("total", "", 0)]),
        &[("m.py", "def f(total):\n    total = total\n    return total\n")],
    );
    assert!(warnings[0].contains("'total' is already used"), "{warnings:?}");
}

#[test]
#[ignore = "needs rope"]
fn async_functions_lambdas_and_nested_functions() {
    check(
        &[(
            "m.py",
            "async def f(a, b):\n    def inner(x, y):\n        return x\n\n    return inner(a, b)\n\n\nasync def main():\n    await f(1, 2)\n    g = lambda p, q: p\n    return g(1, 2)\n",
        )],
        change("m.py", "def f(", "f(", "f", vec![("b", "", 1), ("a", "", 0)]),
        &[(
            "m.py",
            "async def f(b, a):\n    def inner(x, y):\n        return x\n\n    return inner(a, b)\n\n\nasync def main():\n    await f(2, 1)\n    g = lambda p, q: p\n    return g(1, 2)\n",
        )],
    );
    check(
        &[("m.py", "def outer():\n    def inner(x, y):\n        return x\n\n    return inner(1, 2)\n")],
        change("m.py", "def inner(", "inner(", "inner", vec![("y", "", 1), ("x", "", 0)]),
        &[("m.py", "def outer():\n    def inner(y, x):\n        return x\n\n    return inner(2, 1)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn unchanged_signatures_change_nothing() {
    check(
        &[("m.py", "def f(a, b=2, *args, k=1, **kw):\n    pass\n\n\nf(1, 2, 3, k=4, z=5)\n")],
        change(
            "m.py",
            "def f(",
            "f(",
            "f",
            vec![("a", "", 0), ("b", "2", 1), ("*args", "", 2), ("k", "1", 3), ("**kw", "", 4)],
        ),
        &[],
    );
}

#[test]
#[ignore = "needs rope"]
fn a_function_defined_in_a_file_with_a_syntax_error_is_refused_with_the_reason() {
    let e = refused(&[("m.py", "def f(a:\n    pass\n")], change("m.py", "def f(", "f(", "f", vec![("a", "", 0)]));
    assert!(!e.is_empty());
}

const AB: &str = "def f(a, b):\n    return a\n\n\n";

fn swap() -> Vec<Row> {
    vec![("b", "", 1), ("a", "", 0)]
}

/// `AB` plus `calls` becomes the new header plus `after`.
#[track_caller]
fn check_calls(calls: &str, rows: Vec<Row>, header: &str, after: &str) -> Vec<String> {
    let before = format!("{AB}{calls}\n");
    let want = format!("def f({header}):\n    return a\n\n\n{after}\n");
    check(&[("m.py", &before)], change("m.py", "def f(", "f(", "f", rows), &[("m.py", &want)])
}

#[test]
#[ignore = "needs rope"]
fn nested_calls_are_rewritten_inside_out() {
    check_calls("f(f(1, 2), 3)", swap(), "b, a", "f(3, f(2, 1))");
    check_calls("f(f(1, 22), 3)", vec![("a", "", 0)], "a", "f(f(1))");
}

#[test]
#[ignore = "needs rope"]
fn parentheses_around_arguments_and_defaults_stay_with_them() {
    check_calls("f((x), (y))", swap(), "b, a", "f((y), (x))");
    check_calls("f((p + q), c)", swap(), "b, a", "f(c, (p + q))");
    check(
        &[("m.py", "def f(a, b=(1+2)):\n    pass\n")],
        change("m.py", "def f(", "f(", "f", vec![("a", "", 0), ("b", "(1+2)", 1), ("c", "3", -1)]),
        &[("m.py", "def f(a, b=(1+2), c=3):\n    pass\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn removing_every_argument_removes_the_trailing_comma() {
    check_calls("f(1, 2,)", vec![], "", "f()");
}

#[test]
#[ignore = "needs rope"]
fn references_of_something_else_are_not_rewritten() {
    // the caret on `fn`: a server reports the references of the parameter, not of `apply`
    let mut c = change("m.py", "def apply(fn", "fn", "apply", vec![("x", "", 1), ("fn", "", 0)]);
    c.sites = vec![("m.py", "return fn(x)", "fn")];
    check(
        &[("m.py", "def apply(fn, x):\n    return fn(x)\n\n\napply(print, 1)\n")],
        c,
        &[("m.py", "def apply(x, fn):\n    return fn(x)\n\n\napply(1, print)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn renaming_the_function_renames_the_calls_only_a_server_finds() {
    let text = "class B:\n    def run(self):\n        pass\n\n\nclass C(B):\n    def go(self):\n        super().run()\n\n\ndef g(o: B):\n    o.run()\n";
    let mut c = change("m.py", "def run", "run", "walk", vec![("self", "", 0)]);
    c.sites = vec![("m.py", "super().run()", "run"), ("m.py", "    o.run()", "run")];
    check(&[("m.py", text)], c, &[("m.py", &text.replace("run", "walk"))]);
}

#[test]
#[ignore = "needs rope"]
fn overrides_keep_their_defaults_and_follow_parameter_renames() {
    let text = "class B:\n    def m(self, a, b=1):\n        return a\n\n\nclass C(B):\n    def m(self, a, b=2):\n        return a\n\n\nC().m(a=0)\n";
    check(
        &[("m.py", text)],
        change("m.py", "def m(self, a, b=1", "m", "m", vec![("self", "", 0), ("y", "", 1), ("b", "1", 2)]),
        &[("m.py", &text.replace("a, b=", "y, b=").replace("return a", "return y").replace("a=0", "y=0"))],
    );
}

#[test]
#[ignore = "needs rope"]
fn star_parameters_are_renamed_by_their_names() {
    check(
        &[("m.py", "def f(*args, **kw):\n    return args, kw\n")],
        change("m.py", "def f(", "f(", "f", vec![("*xs", "", 0), ("**opts", "", 1)]),
        &[("m.py", "def f(*xs, **opts):\n    return xs, opts\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn a_changed_parameter_kind_never_loses_arguments_silently() {
    let warnings = check(
        &[("m.py", "def f(*args):\n    pass\n\n\nf(1, 2)\n")],
        change("m.py", "def f(", "f(", "f", vec![("args", "", 0)]),
        &[("m.py", "def f(args):\n    pass\n\n\nf(1, 2)\n")],
    );
    assert!(warnings[0].contains("after its kind changes"), "{warnings:?}");
    let warnings = check_calls("f(1, 2)", vec![("a", "", 0), ("*b", "", 1)], "a, *b", "f(1, 2)");
    assert!(warnings[0].contains("after its kind changes"), "{warnings:?}");
}

#[test]
#[ignore = "needs rope"]
fn rows_that_would_not_parse_are_refused_or_cleaned() {
    let files = [("m.py", "def f(a, b=1):\n    pass\n")];
    let at = |rows| change("m.py", "def f(", "f(", "f", rows);
    for default in ["1, 3", "1 # x", "x=1", "*y"] {
        let why = refused(&files, at(vec![("a", "", 0), ("b", default, 1)]));
        assert!(why.contains("not a valid expression"), "{default}: {why}");
    }
    let why = refused(&files, at(vec![("a", "", 0), ("*", "", -1), ("/", "", -1), ("b", "1", 1)]));
    assert!(why.contains("'/' must come before '*'"), "{why}");
    // the dialog hides the default of a star row, so the old one is dropped
    check(&files, at(vec![("a", "", 0), ("*b", "1", 1)]), &[("m.py", "def f(a, *b):\n    pass\n")]);
}

#[test]
#[ignore = "needs rope"]
fn keyword_only_parameters_without_positional_ones_can_change() {
    check(
        &[("m.py", "def f(*, a, b):\n    pass\n\n\nf(a=1, b=2)\n")],
        change("m.py", "def f(", "f(", "f", vec![("*", "", 0), ("b", "", 2), ("a", "", 1)]),
        &[("m.py", "def f(*, b, a):\n    pass\n\n\nf(b=2, a=1)\n")],
    );
}

#[test]
#[ignore = "needs rope"]
fn calls_through_type_self_and_stored_methods_are_not_misaligned() {
    let text = "class C:\n    def run(self, a, b):\n        pass\n\n    def go(self):\n        type(self).run(self, 1, 2)\n\n\nm = C().run\nm(1, 2)\n";
    let mut c = change("m.py", "def run", "run", "run", vec![("self", "", 0), ("b", "", 2), ("a", "", 1)]);
    c.sites = vec![("m.py", "type(self).run(", "run("), ("m.py", "m(1, 2)", "m(")];
    let warnings = check(
        &[("m.py", text)],
        c,
        &[("m.py", &text.replace("self, a, b", "self, b, a").replace("self, 1, 2", "self, 2, 1"))],
    );
    assert!(warnings.iter().any(|w| w.contains("used as a value")), "{warnings:?}");
}

#[test]
#[ignore = "needs rope"]
fn renames_a_keyword_only_parameter_with_a_default_and_an_annotation_and_keeps_the_markers() {
    let text = "class B:\n    def m(self, a, /, b, *, key: int = 3):\n        return key\n\n\nclass C(B):\n    def m(self, a, /, b, *, key: int = 3):\n        return key\n\n\nB().m(1, 2, key=4)\nB().m(1, 2)\n";
    check(
        &[("m.py", text)],
        change(
            "m.py",
            "def m(self, a, /",
            "m(",
            "m",
            vec![("self", "", 0), ("a", "", 1), ("/", "", 2), ("b", "", 3), ("*", "", 4), ("limit", "3", 5)],
        ),
        &[(
            "m.py",
            &text.replace("key: int", "limit: int").replace("return key", "return limit").replace("key=4", "limit=4"),
        )],
    );
}

#[test]
#[ignore = "needs rope"]
fn lists_calls_nobody_resolved_and_leaves_calls_of_other_functions_alone() {
    let files = [
        (
            "lib.py",
            "class Job:\n    def run(self, a, b):\n        return a\n\n\nclass Other:\n    def run(self, x):\n        return x\n",
        ),
        (
            "use.py",
            "from lib import Job, Other\n\nJob().run(1, 2)\nOther().run(5)\n\n\ndef go(thing):\n    thing.run(3, 4)\n",
        ),
    ];
    let c = change("lib.py", "def run(self, a", "run", "run", vec![("self", "", 0), ("b", "", 2), ("a", "", 1)]);
    let done = Project::new(&files).change_all(&c).unwrap();
    let (changed, unresolved) = (done.files, done.unresolved);
    assert_eq!(
        changed["use.py"],
        "from lib import Job, Other\n\nJob().run(2, 1)\nOther().run(5)\n\n\ndef go(thing):\n    thing.run(3, 4)\n"
    );
    assert_eq!(unresolved, ["use.py:8: thing.run(3, 4)"]);
}

/// The ast half of the unresolved-call search, run with python3 alone: rope is replaced by empty modules.
#[test]
fn candidate_calls_of_the_unresolved_search_need_no_rope() {
    let Ok(out) = Command::new("python3").arg("-c").arg(AST_CHECK).arg(HELPER).output() else { return };
    if out.status.code() == Some(77) {
        return;
    }
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

const AST_CHECK: &str = r#"
import ast, sys, types
if sys.version_info < (3, 9):
    sys.exit(77)
for name in ["rope", "rope.base", "rope.base.change", "rope.base.exceptions", "rope.base.project",
             "rope.base.resources", "rope.refactor", "rope.refactor.change_signature", "rope.refactor.rename",
             "rope.base.builtins", "rope.base.evaluate", "rope.base.libutils", "rope.base.pyobjects", "rope.refactor.occurrences"]:
    sys.modules[name] = types.ModuleType(name)
for mod, attr in [("rope.base.change", "ChangeContents"), ("rope.base.exceptions", "RopeError"),
                  ("rope.base.project", "Project"), ("rope.base.resources", "File"),
                  ("rope.refactor.change_signature", "ChangeSignature"), ("rope.refactor.rename", "Rename")]:
    setattr(sys.modules[mod], attr, type(attr, (Exception,), {}))
for mod in ["builtins", "evaluate", "libutils", "pyobjects"]:
    setattr(sys.modules["rope.base"], mod, sys.modules["rope.base." + mod])
sys.modules["rope.refactor"].occurrences = sys.modules["rope.refactor.occurrences"]
ns = {"__name__": "helper"}
exec(compile(open(sys.argv[1]).read(), "helper", "exec"), ns)
src = """
class B:
    def __init__(self, a): pass
    def run(self, a): pass
class C(B):
    def __init__(self, a):
        super().__init__(a)
    def go(self, o: B, p):
        super().run(1)
        o.run(1)
        p.run(2)
        B.__init__(self, 1)
        self.run(3)
        B(1)
        print(B)
"""
def family(*trees, root=None):
    ns["ALIASES"].clear()
    ns["ALIASES"].update(ns["alias_table"](trees))
    return ns["Family"](ns["class_table"](trees), root)
def found(tree, name, root=None, *more):
    fam = family(tree, *more, root=root)
    return [n for n in ns["candidate_calls"](tree, {name}, name == "__init__", fam)]
def lines(tree, name, root=None, *more):
    return [n.func.end_lineno for n in found(tree, name, root, *more)]

tree = ast.parse(src)
assert lines(tree, "run") == [9, 10, 11, 13], lines(tree, "run")
assert lines(tree, "__init__", "B") == [7, 12, 14], lines(tree, "__init__", "B")
parents = ns["parent_map"](tree)
calls = {n.func.end_lineno: n for n in found(tree, "run")}
assert ns["is_super_call"](calls[9].func.value) and not ns["is_super_call"](calls[10].func.value)
assert ns["enclosing"](calls[9], parents, ast.ClassDef).name == "C"
assert ast.unparse(ns["receiver_annotation"]("o", calls[10], parents)) == "B"
assert ns["receiver_annotation"]("p", calls[11], parents) is None

src2 = """
from lib import Job as J, run as r
class Base:
    def __init__(self, a): pass
    @classmethod
    def make(cls): return cls(1)
class Sub(Base): pass
class Own(Base):
    def __init__(self): super().__init__(1)
class SubSub(Sub): pass
Sub(1); SubSub(2); Own(); J(3); Base(4)
r(1)
def f(o: Base, p: Base, q: Base, w: Base):
    o.run(1)
    p = other()
    p.run(2)
    [q.run(3) for q in items]
    w.run(4)
    def inner(w): w.run(5)
"""
tree2 = ast.parse(src2)
assert lines(tree2, "__init__", "Base") == [6, 9, 11, 11, 11], lines(tree2, "__init__", "Base")
assert lines(tree2, "Job") == [11], "an import alias"
assert lines(tree2, "run") == [12, 14, 16, 17, 18, 19], lines(tree2, "run")
parents2 = ns["parent_map"](tree2)
by_line = {n.func.end_lineno: n for n in found(tree2, "run")}
assert ast.unparse(ns["receiver_annotation"]("o", by_line[14], parents2)) == "Base"
for line, name in [(16, "p"), (17, "q"), (18, "w"), (19, "w")]:
    assert ns["receiver_annotation"](name, by_line[line], parents2) is None, (line, name)

# one family over two files: subscripted bases, import aliases, constructors that are not virtual
lib = ast.parse("""
class Repo(Generic[T]):
    def __init__(self, x): pass
class UserRepo(Repo[User]): pass
class Own(Repo[int]):
    def __init__(self, x): super().__init__(x)
class E1(Exception):
    def __init__(self, x): super().__init__(x)
class Plain(object):
    def __init__(self, x): self.x = type(self)(x)
Plain(1); E1(2); UserRepo(3); Own(4); Repo(5)
""")
use = ast.parse("""
from lib import UserRepo as UR
class Deep(UR):
    def clone(self): return self.__class__(1)
    def __init__(self): super().__init__(0)
class Stranger:
    def __init__(self): super().__init__(0)
UR(6); Deep(7)
""")
fam = family(lib, use, root="Repo")
assert fam.all == {"Repo", "UserRepo", "Own", "Deep"} and fam.ctor == {"Repo", "UserRepo"}, (fam.all, fam.ctor)
assert lines(lib, "__init__", "Repo", use) == [6, 11, 11], lines(lib, "__init__", "Repo", use)
assert lines(use, "__init__", "Repo", lib) == [4, 5, 8], lines(use, "__init__", "Repo", lib)

# receivers: only a fully resolved class that cannot be the family proves another function
class Fake:
    def __init__(self, source=None, bases=()):
        self.node = ast.parse(source).body[0] if source else None
        self.bases = list(bases)
    def get_ast(self):
        return self.node
    def get_superclasses(self):
        return self.bases
class Builtin:
    def get_superclasses(self):
        return []
obj = Fake("class Plain(object): pass", [Builtin()])
assert ns["unrelated"](obj, {"Repo"})
assert ns["unrelated"](Fake("class E(Exception): pass", [Builtin()]), {"Repo"})
assert not ns["unrelated"](Fake("class Plain(Repo): pass", [Fake("class Repo: pass")]), {"Repo"}), "a subclass"
assert not ns["unrelated"](Fake("class Runner(Protocol): pass", [Builtin()]), {"Repo"}), "a Protocol"
assert not ns["unrelated"](Fake("class Meta(metaclass=ABCMeta): pass"), {"Repo"}), "an ABC"
assert not ns["unrelated"](Fake("class P(Plain[int]): pass", []), {"Repo"}), "a base rope cannot follow"
"#;

#[test]
#[ignore = "needs rope"]
fn calls_through_a_subclass_a_receiver_of_the_hierarchy_or_a_protocol_stay_listed() {
    let files = [
        (
            "lib.py",
            "class Base:\n    def run(self, a, b):\n        return a\n\n\nclass Sub(Base):\n    def run(self, a, b):\n        return b\n",
        ),
        (
            "use.py",
            "from typing import Protocol\nfrom lib import Base, Sub\n\n\nclass Runner(Protocol):\n    def run(self, a, b): ...\n\n\ndef go(o: Sub, p: Runner, q: Base):\n    o.run(1, 2)\n    p.run(3, 4)\n    q.run(5, 6)\n",
        ),
    ];
    let c = change("lib.py", "def run(self, a", "run", "run", vec![("self", "", 0), ("b", "", 2), ("a", "", 1)]);
    let done = Project::new(&files).change_all(&c).unwrap();
    for line in ["use.py:10: o.run(1, 2)", "use.py:11: p.run(3, 4)", "use.py:12: q.run(5, 6)"] {
        assert!(done.unresolved.iter().any(|u| u == line), "{line}: {:?}", done.unresolved);
    }
}

#[test]
#[ignore = "needs rope"]
fn constructors_are_not_virtual_and_unrelated_classes_with_the_same_shape_stay() {
    let files = [(
        "m.py",
        "class Base:\n    def __init__(self, a, b=1):\n        pass\n\n\nclass Own(Base):\n    def __init__(self, a, b=1):\n        super().__init__(a, b)\n\n\nclass A(object):\n    def __init__(self, a, b=1):\n        pass\n\n\nclass E1(Exception):\n    def __init__(self, a, b=1):\n        pass\n\n\nBase(1, 2)\nOwn(1, 2)\nA(1, 2)\nE1(1, 2)\n",
    )];
    let mut c = change(
        "m.py",
        "def __init__(self, a, b=1):",
        "__init__",
        "__init__",
        vec![("self", "", 0), ("b", "", 2), ("a", "", 1)],
    );
    c.sites = vec![("m.py", "super().__init__(a, b)", "__init__(")];
    let (changed, _) = Project::new(&files).change(&c).unwrap();
    let text = &changed["m.py"];
    assert!(text.contains("Base(2, 1)") || text.contains("Base(b=2, a=1)"), "{text}");
    for stays in [
        "class Own(Base):\n    def __init__(self, a, b=1):",
        "class A(object):\n    def __init__(self, a, b=1):",
        "class E1(Exception):\n    def __init__(self, a, b=1):",
        "Own(1, 2)",
        "A(1, 2)",
        "E1(1, 2)",
    ] {
        assert!(text.contains(stays), "{stays}\n{text}");
    }
}

#[test]
#[ignore = "needs rope"]
fn a_subclass_with_a_subscripted_base_called_through_an_alias_in_another_file_is_listed() {
    let files = [
        ("a.py", "class Base:\n    def __init__(self, a, b):\n        pass\n\n\nclass Sub(Base[int]):\n    pass\n"),
        ("b.py", "from a import Sub as S\n\nS(1, 2)\n"),
        ("c.py", "class Other:\n    def __init__(self, a, b):\n        pass\n\n\nOther(1, 2)\n"),
    ];
    let c = change(
        "a.py",
        "def __init__(self, a, b)",
        "__init__",
        "__init__",
        vec![("self", "", 0), ("b", "", 2), ("a", "", 1)],
    );
    let done = Project::new(&files).change_all(&c).unwrap();
    assert!(done.unresolved.iter().any(|u| u == "b.py:3: S(1, 2)"), "{:?}", done.unresolved);
    assert!(
        !done.files.contains_key("c.py") && done.unresolved.iter().all(|u| !u.starts_with("c.py")),
        "{:?}",
        done.unresolved
    );
}

#[test]
#[ignore = "needs rope"]
fn a_receiver_typed_as_a_protocol_is_listed_and_one_typed_as_an_unrelated_class_is_not() {
    let files = [
        ("lib.py", "class Job:\n    def run(self, a, b):\n        return a\n"),
        (
            "use.py",
            "from typing import Protocol\nfrom lib import Job\n\n\nclass Runner(Protocol):\n    def run(self, a, b): ...\n\n\nclass Plain(dict):\n    def run(self, a, b):\n        return b\n\n\ndef go(make, other):\n    o: Runner = make()\n    o.run(3, 4)\n    p: Plain = other()\n    p.run(5, 6)\n",
        ),
    ];
    let c = change("lib.py", "def run(self, a", "run", "run", vec![("self", "", 0), ("b", "", 2), ("a", "", 1)]);
    let done = Project::new(&files).change_all(&c).unwrap();
    assert!(done.unresolved.iter().any(|u| u == "use.py:16: o.run(3, 4)"), "{:?}", done.unresolved);
    assert!(done.unresolved.iter().all(|u| !u.contains("p.run")), "{:?}", done.unresolved);
}

#[test]
#[ignore = "needs rope"]
fn a_rename_with_a_parameter_change_still_finds_the_calls_through_an_import_alias() {
    let files = [
        ("lib.py", "def f(a, b):\n    return a\n"),
        ("use.py", "from lib import f as g\n\ng(1, 2)\n"),
        ("other.py", "def g(x):\n    return x\n\n\ng(5)\n"),
    ];
    let c = change("lib.py", "def f(a, b)", "f(", "h", vec![("b", "", 1), ("a", "", 0)]);
    let done = Project::new(&files).change_all(&c).unwrap();
    let handled = done.files.get("use.py").is_some_and(|t| t.contains("g(2, 1)"))
        || done.unresolved.iter().any(|u| u == "use.py:3: g(1, 2)");
    assert!(handled, "{:?} {:?}", done.files, done.unresolved);
    assert!(!done.files.contains_key("other.py") && done.unresolved.iter().all(|u| !u.starts_with("other.py")));
}

#[test]
#[ignore = "needs rope"]
fn an_async_definition_is_rewritten_or_the_change_is_refused() {
    let files = [("m.py", "async def f(a, b):\n    return a\n\n\nasync def go():\n    await f(1, 2)\n")];
    let c = change("m.py", "async def f(", "f(", "f", vec![("b", "", 1), ("a", "", 0)]);
    match Project::new(&files).change(&c) {
        Ok((changed, _)) => assert!(changed["m.py"].starts_with("async def f(b, a)"), "{changed:?}"),
        Err(e) => assert!(e.contains("1.16"), "{e}"),
    }
}

#[test]
#[ignore = "needs rope"]
fn renames_keyword_only_and_positional_only_parameters_in_nested_scopes_and_keyword_calls() {
    let text = "def f(p, /, *, key=1):\n    g = lambda: key + p\n    def inner():\n        return key\n    def own(key):\n        return key\n    return [key for _ in range(2)], [p for key in range(3)], g, inner, own\n\n\nf(1, key=2)\n";
    let rows = vec![("p", "", 0), ("/", "", 1), ("*", "", 2), ("limit", "1", 3)];
    let c = change("m.py", "def f(", "f(", "f", rows);
    let (changed, _) = Project::new(&[("m.py", text)]).change(&c).unwrap();
    let want = "def f(p, /, *, limit=1):\n    g = lambda: limit + p\n    def inner():\n        return limit\n    def own(key):\n        return key\n    return [limit for _ in range(2)], [p for key in range(3)], g, inner, own\n\n\nf(1, limit=2)\n";
    assert_eq!(changed["m.py"], want);
    let rows = vec![("q", "", 0), ("/", "", 1), ("*", "", 2), ("key", "1", 3)];
    let c = change("m.py", "def f(", "f(", "f", rows);
    let (changed, _) = Project::new(&[("m.py", text)]).change(&c).unwrap();
    assert!(
        changed["m.py"].contains("def f(q, /, *, key=1):") && changed["m.py"].contains("lambda: key + q"),
        "{changed:?}"
    );
}

#[test]
#[ignore = "needs rope"]
fn a_keyword_only_parameter_bound_by_except_in_the_body_is_refused_with_the_reason() {
    let rename = vec![("*", "", 0), ("limit", "1", 1)];
    for body in ["    try:\n        pass\n    except Exception as key:\n        pass\n", "    import key\n"] {
        let text = format!("def f(*, key=1):\n{body}");
        let e = refused(&[("m.py", &text)], change("m.py", "def f(", "f(", "f", rename.clone()));
        assert!(e.contains("by hand"), "{e}");
    }
}

#[test]
#[ignore = "needs rope"]
fn async_definitions_are_rewritten_at_module_level_and_nested_and_methods_are_rewritten_or_refused() {
    check(
        &[("m.py", "def outer():\n    async def inner(x, y):\n        return x\n\n    return inner(1, 2)\n")],
        change("m.py", "async def inner(", "inner(", "inner", vec![("y", "", 1), ("x", "", 0)]),
        &[("m.py", "def outer():\n    async def inner(y, x):\n        return x\n\n    return inner(2, 1)\n")],
    );
    let text = "class K:\n    async def m(self, a, b):\n        return a\n\n    async def go(self):\n        await self.m(1, 2)\n";
    let c = change("m.py", "async def m(", "m(", "m", vec![("self", "", 0), ("b", "", 2), ("a", "", 1)]);
    match Project::new(&[("m.py", text)]).change(&c) {
        Ok((changed, _)) => assert!(changed["m.py"].contains("await self.m(2, 1)"), "{changed:?}"),
        Err(e) => assert!(e.contains("1.16"), "{e}"),
    }
}

#[test]
#[ignore = "needs rope"]
fn calls_through_an_import_alias_are_rewritten_with_a_rename_and_a_reorder_in_one_request() {
    let files = [
        ("lib.py", "def f(a, b, *, k=3):\n    return a\n"),
        ("use.py", "from lib import f as g\n\ng(1, 2, k=4)\ng(1, b=2)\n"),
    ];
    let c = change("lib.py", "def f(", "f(", "h", vec![("bb", "", 1), ("a", "", 0), ("*", "", 2), ("k", "3", 3)]);
    let done = Project::new(&files).change_all(&c).unwrap();
    assert_eq!(done.files["lib.py"], "def h(bb, a, *, k=3):\n    return a\n");
    assert_eq!(done.files["use.py"], "from lib import h as g\n\ng(2, 1, k=4)\ng(bb=2, a=1)\n");
    assert!(done.unresolved.is_empty(), "{:?}", done.unresolved);
}

// The oracle: small programs print `name = value` for probes (`probe(...)  #P name`). A program runs
// before the change and after the edit is written; every probe whose output differs must sit on a
// line the answer lists ("Not updated" warnings or unresolved calls), or the change was refused.

const PROBE: &str = r##"import os
import sys


def probe(name, fn):
    sites = set()

    def watch(frame, event, arg):
        if event == "call" and frame.f_back is not None and not frame.f_back.f_code.co_filename.endswith("_probe.py"):
            sites.add((os.path.relpath(frame.f_back.f_code.co_filename), frame.f_back.f_lineno))

    sys.setprofile(watch)
    try:
        result = "= " + repr(fn())
    except BaseException as e:
        result = "= ERR " + type(e).__name__
    sys.setprofile(None)
    print(name, result)
    for file, line in sorted(sites):
        print("@", name, file.replace(os.sep, "/"), line, file=sys.stderr)
"##;

struct Program {
    name: &'static str,
    files: Vec<(&'static str, &'static str)>,
    change: Change,
    /// The change is within what the helper does: a refusal fails the program.
    edits: bool,
}

fn program(name: &'static str, files: &[(&'static str, &'static str)], change: Change, edits: bool) -> Program {
    Program { name, files: files.to_vec(), change, edits }
}

/// What each probe printed, and the lines that called a function while it ran.
fn outputs(root: &Path) -> (BTreeMap<String, String>, BTreeMap<String, Vec<String>>) {
    let out = Command::new(python()).args(["-B", "main.py"]).current_dir(root).output().unwrap();
    let results = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once(" = "))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
    let mut calls: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stderr).lines() {
        if let Some(rest) = line.strip_prefix("@ ") {
            let mut words = rest.rsplitn(3, ' ');
            let (n, file) = (words.next().unwrap(), words.next().unwrap());
            let name = words.next().unwrap();
            calls.entry(name.to_owned()).or_default().push(format!("{file}:{n}:"));
        }
    }
    (results, calls)
}

#[track_caller]
fn oracle(p: Program) {
    let mut files = p.files.clone();
    files.push(("_probe.py", PROBE));
    let project = Project::new(&files);
    let root = project.root();
    let (before, calls) = outputs(&root);
    assert!(!before.is_empty() && before.values().all(|v| !v.starts_with("ERR")), "{}: {before:?}", p.name);
    let done = match project.change_all(&p.change) {
        Ok(done) => done,
        Err(e) => {
            assert!(!p.edits, "{}: refused: {e}", p.name);
            return;
        }
    };
    for (file, text) in &done.files {
        std::fs::write(root.join(file), text).unwrap();
    }
    let (after, _) = outputs(&root);
    for (probe, was) in &before {
        if after.get(probe) == Some(was) {
            continue;
        }
        let listed = |site: &String| done.warnings.iter().chain(&done.unresolved).any(|m| m.starts_with(site));
        assert!(
            calls[probe].iter().any(listed),
            "{}: `{probe}` changed from {was} to {:?} and none of its calls is listed: {:?}\nwarnings {:?}\nunresolved {:?}\n{:#?}",
            p.name,
            after.get(probe),
            calls[probe],
            done.warnings,
            done.unresolved,
            done.files
        );
    }
}

const SWAP_AB: [Row; 2] = [("b", "", 1), ("a", "", 0)];

#[test]
#[ignore = "needs rope"]
fn oracle_f_strings_with_equal_expressions() {
    let f = [
        ("m.py", "def f(*, key=None):\n    return f\"{key!r} {key}\"\n"),
        ("main.py", "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(key=3))  #P a\n"),
    ];
    let rows = || vec![("*", "", 0), ("limit", "None", 1)];
    oracle(program("kwonly in an f-string", &f, change("m.py", "def f(", "f(", "f", rows()), false));
    let f = [
        ("m.py", "def f(key, b=1):\n    return f\"{key} {key}\" + str(b)\n"),
        ("main.py", "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(3, 2))  #P a\n"),
    ];
    let rows = vec![("limit", "", 0), ("b", "1", 1)];
    oracle(program("normal parameter in an f-string", &f, change("m.py", "def f(", "f(", "f", rows), false));
    let f = [
        ("m.py", "def f(a, b):\n    return a - b\n"),
        (
            "main.py",
            "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f\"{f(1, 2)} {f(1, 2)}\")  #P a\nprobe('b', lambda: f\"{f(3, 4)} {f(5, 6)} {f(1, 2)}\")  #P b\n",
        ),
    ];
    oracle(program("equal calls in an f-string", &f, change("m.py", "def f(", "f(", "f", SWAP_AB.to_vec()), true));
    let f = [
        ("m.py", "def f(a, b):\n    return a - b\n"),
        (
            "main.py",
            "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f\"{f(1, 2)} {f(1, 2)}\")  #P a\n",
        ),
    ];
    let c = change("m.py", "def f(", "f(", "g", SWAP_AB.to_vec());
    oracle(program("rename with equal calls in an f-string", &f, c, false));
}

#[test]
#[ignore = "needs rope"]
fn oracle_nested_scopes_keep_their_own_names() {
    let m = r##"def f(rows, *, key="id", scale=1):
    def ordered(group):
        return sorted(group, key=lambda r: r[key])

    def index(items):
        return {key: 1 for key in range(2)}, key

    def wrap(fn):
        def inner(key):
            return fn(key), key

        return inner

    class K:
        key = "class"

        def get(self):
            return key

    both = [key for key in rows], key, [i for i in range(len(key))]
    return ordered(rows), index(rows), wrap(len)("zz"), K().get(), both
"##;
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f([{'id': 2}, {'id': 1}], key='id'))  #P a\nprobe('b', lambda: f([{'id': 2}, {'id': 1}]))  #P b\nprobe('c', lambda: f([{'x': 2}], key='x', scale=2))  #P c\n";
    let rows = vec![("rows", "", 0), ("*", "", 1), ("column", "\"id\"", 2), ("scale", "1", 3)];
    oracle(program(
        "nested scopes",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(", "f(", "f", rows),
        true,
    ));

    let m = "def f(xs, *, n=2):\n    ys = [(n := n + i) for i in xs]\n    return ys, n, [n for n in xs], (lambda n=n: n)()\n";
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f([1, 2], n=5))  #P a\nprobe('b', lambda: f([3]))  #P b\n";
    let rows = vec![("xs", "", 0), ("*", "", 1), ("start", "2", 2)];
    oracle(program(
        "walrus and a default",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(", "f(", "f", rows),
        true,
    ));

    let m = "def f(*, key=1):\n    def bump():\n        nonlocal key\n        key += 1\n\n    bump()\n    return key\n";
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(key=5))  #P a\n";
    let rows = vec![("*", "", 0), ("limit", "1", 1)];
    oracle(program("nonlocal", &[("m.py", m), ("main.py", main)], change("m.py", "def f(", "f(", "f", rows), false));

    let m = "def f(name, /):\n    def wrap(fn):\n        def inner(name):\n            return fn(name)\n\n        inner.tag = name\n        return inner\n\n    return wrap\n";
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f('t')(str.upper)('x'))  #P a\nprobe('b', lambda: f('t')(len).tag)  #P b\n";
    let rows = vec![("label", "", 0), ("/", "", 1)];
    oracle(program(
        "decorator factory",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(", "f(", "f", rows),
        true,
    ));
}

#[test]
#[ignore = "needs rope"]
fn oracle_a_function_used_as_a_value() {
    let m = "from functools import partial\n\n\ndef f(a, *, key=None):\n    return (a, key)\n\n\nclass A:\n    def f(self, *, key=None):\n        return ('A', key)\n";
    let main = "from functools import partial\nfrom _probe import probe\nfrom m import A, f\n\na = A()\nprobe('partial', lambda: partial(f, 1, key=1)())  #P partial\nprobe('map', lambda: list(map(lambda k: k(0, key=2), [f])))  #P map\nprobe('dict', lambda: {'x': f}['x'](1, key=3))  #P dict\ng = a.f\nprobe('bound', lambda: g(key=4))  #P bound\nprobe('bound partial', lambda: partial(a.f, key=5)())  #P bound partial\nprobe('direct', lambda: f(1, key=6))  #P direct\n";
    let files = [("m.py", m), ("main.py", main)];
    let rows = vec![("a", "", 0), ("*", "", 1), ("limit", "None", 2)];
    oracle(program("function", &files, change("m.py", "def f(a", "f(", "f", rows), true));
    let rows = vec![("self", "", 0), ("*", "", 1), ("limit", "None", 2)];
    oracle(program("method", &files, change("m.py", "def f(self", "f(", "f", rows), true));
    let rows = vec![("a", "", 0), ("*", "", 1), ("key", "None", 2), ("z", "0", -1)];
    oracle(program("a new parameter", &files, change("m.py", "def f(a", "f(", "f", rows), true));
}

#[test]
#[ignore = "needs rope"]
fn oracle_calls_through_re_exports_and_aliases() {
    let files = [
        (
            "m.py",
            "def f(a, b):\n    return (a, b)\n\n\nclass FileStore:\n    def __init__(self, root, *, timeout=None):\n        self.t = (root, timeout)\n",
        ),
        ("api.py", "from m import FileStore as DiskStore\nfrom m import f as fetch\n"),
        ("use.py", "from api import fetch\n\n\ndef run():\n    return fetch(1, 2)\n"),
        (
            "main.py",
            "from _probe import probe\nimport api\nfrom api import DiskStore, fetch\nfrom api import fetch as ff\nfrom use import run\n\nprobe('imported', lambda: fetch(1, 2))  #P imported\nprobe('attribute', lambda: api.fetch(3, 4))  #P attribute\nprobe('alias', lambda: ff(5, 6))  #P alias\nprobe('other file', lambda: run())  #P other file\nprobe('class', lambda: DiskStore('r', timeout=1).t)  #P class\nprobe('class attribute', lambda: api.DiskStore('r', timeout=2).t)  #P class attribute\n",
        ),
    ];
    oracle(program("swap", &files, change("m.py", "def f(", "f(", "f", SWAP_AB.to_vec()), true));
    oracle(program("rename and swap", &files, change("m.py", "def f(", "f(", "g", SWAP_AB.to_vec()), true));
    let rows = vec![("self", "", 0), ("root", "", 1), ("*", "", 2), ("wait", "None", 3)];
    oracle(program("constructor", &files, change("m.py", "def __init__(", "__init__", "__init__", rows), true));
    let files = [
        ("m.py", "def f(a, b):\n    return ('f', a, b)\n"),
        ("o.py", "def other(a, b):\n    return ('other', a, b)\n"),
        ("api.py", "try:\n    from m import f as g\nexcept ImportError:\n    from o import other as g\n"),
        ("main.py", "from _probe import probe\nfrom api import g\n\nprobe('a', lambda: g(1, 2))  #P a\n"),
    ];
    oracle(program("two sources", &files, change("m.py", "def f(", "f(", "f", SWAP_AB.to_vec()), true));
    let files = [
        ("m.py", "def f(a, b):\n    return (a, b)\n\n\ng = f\n"),
        (
            "main.py",
            "from _probe import probe\nimport m\nfrom m import f, g\n\nprobe('assigned', lambda: g(1, 2))  #P assigned\nprobe('module', lambda: m.g(3, 4))  #P module\nprobe('plain', lambda: m.f(5, 6))  #P plain\n",
        ),
    ];
    oracle(program("assigned alias", &files, change("m.py", "def f(", "f(", "f", SWAP_AB.to_vec()), true));
}

#[test]
#[ignore = "needs rope"]
fn oracle_other_definitions_of_the_same_name() {
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(1))  #P a\nprobe('b', lambda: f(1, key=5))  #P b\n";
    let m = "import sys\n\nif len(sys.argv) > 5:\n    def f(x, *, key=1):\n        return ('win', x, key)\nelse:\n    def f(x, *, key=2):\n        return ('posix', x, key)\n";
    let rows = vec![("x", "", 0), ("*", "", 1), ("limit", "2", 2)];
    oracle(program(
        "if and else",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(x, *, key=2)", "f(", "f", rows.clone()),
        true,
    ));
    let rows = vec![("x", "", 0), ("*", "", 1), ("limit", "1", 2)];
    oracle(program(
        "first of them",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(x, *, key=1)", "f(", "f", rows),
        true,
    ));
    let m = "import sys\n\nif len(sys.argv) > 5:\n    def f(x, y, *, key=1):\n        return ('win', x, key)\nelse:\n    def f(x, *, key=2):\n        return ('posix', x, key)\n";
    let rows = vec![("x", "", 0), ("*", "", 1), ("limit", "2", 2)];
    oracle(program(
        "another parameter list",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(x, *, key=2)", "f(", "f", rows),
        true,
    ));

    let m = "from typing import overload\n\n\n@overload\ndef f(a: int) -> int: ...\n@overload\ndef f(a: str, b: int) -> str: ...\ndef f(a, b=None):\n    return (a, b)\n";
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(1))  #P a\nprobe('b', lambda: f('x', 2))  #P b\nprobe('c', lambda: f(a=3))  #P c\n";
    let rows = vec![("first", "", 0), ("b", "None", 1)];
    oracle(program(
        "overloads",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(a, b=None)", "f(", "f", rows),
        true,
    ));
    let rows = vec![("a", "", 0), ("b", "None", 1), ("c", "7", -1)];
    oracle(program(
        "overloads and a new parameter",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(a, b=None)", "f(", "f", rows),
        true,
    ));
    let m = "from typing import overload\n\n\n@overload\ndef f(*, key: int) -> int: ...\n@overload\ndef f(*, key: str) -> str: ...\ndef f(*, key=None):\n    return key\n";
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(key=1))  #P a\nprobe('b', lambda: f())  #P b\n";
    let rows = vec![("*", "", 0), ("limit", "None", 1)];
    oracle(program(
        "overloads of one shape",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(*, key=None)", "f(", "f", rows),
        true,
    ));

    let m = "try:\n    import _missing_module\n\n    def f(a, b):\n        return ('fast', a, b)\nexcept ImportError:\n    def f(a, b):\n        return ('slow', a, b)\n\n\nz = lambda: 1\nw = 1 if f(1, 2) else 2\n";
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(1, 2))  #P a\n";
    let c = change("m.py", "def f(a, b)", "f(", "run", SWAP_AB.to_vec());
    oracle(program("renamed with a lambda and a conditional", &[("m.py", m), ("main.py", main)], c, true));
}

#[test]
#[ignore = "needs rope"]
fn oracle_constructors_used_as_values_and_extra_keywords() {
    let m = "class FileStore:\n    def __init__(self, root, *, timeout=None):\n        self.t = (root, timeout)\n\n\nAlias = FileStore\n";
    let main = "from functools import partial\nfrom _probe import probe\nfrom m import Alias, FileStore\n\nprobe('call', lambda: FileStore('r', timeout=1).t)  #P call\nprobe('partial', lambda: partial(FileStore, 'r', timeout=2)().t)  #P partial\nprobe('alias', lambda: Alias('r', timeout=3).t)  #P alias\nprobe('registry', lambda: {'a': FileStore}['a']('r', timeout=4).t)  #P registry\n";
    let rows = vec![("self", "", 0), ("root", "", 1), ("*", "", 2), ("wait", "None", 3)];
    let files = [("m.py", m), ("main.py", main)];
    oracle(program("renamed", &files, change("m.py", "def __init__(", "__init__", "__init__", rows), true));

    let m = "def f(*, key=None, **kw):\n    return (key, sorted(kw.items()))\n";
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(key=1, limit=2))  #P a\nprobe('b', lambda: f(limit=3))  #P b\nprobe('c', lambda: f(other=4))  #P c\n";
    let rows = vec![("*", "", 0), ("limit", "None", 1), ("**kw", "", 2)];
    oracle(program(
        "renamed to a keyword that was extra",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(", "f(", "f", rows),
        true,
    ));
    let rows = vec![("*", "", 0), ("key", "None", 1), ("other", "0", -1), ("**kw", "", 2)];
    oracle(program(
        "new parameter named like an extra keyword",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(", "f(", "f", rows),
        true,
    ));
}

#[test]
#[ignore = "needs rope"]
fn oracle_methods_overridden_in_two_files_called_in_every_way() {
    let files = [
        (
            "base.py",
            "class Base:\n    def m(self, a, b):\n        return ('base', a, b)\n\n    def go(self):\n        return self.m(1, 2)\n\n    @classmethod\n    def make(cls):\n        return cls()\n\n    @staticmethod\n    def s(a, b):\n        return (a, b)\n",
        ),
        (
            "one.py",
            "from base import Base\n\n\nclass One(Base):\n    def m(self, a, b):\n        return ('one', a, b)\n\n    def t(self):\n        return self.m(3, 4), super().m(5, 6)\n",
        ),
        (
            "two.py",
            "from base import Base\n\n\nclass Two(Base):\n    def m(self, a, b):\n        return ('two', a, b)\n",
        ),
        (
            "main.py",
            "from _probe import probe\nfrom base import Base\nfrom one import One\nfrom two import Two\n\n\ndef run(x: Base, y):\n    return x.m(7, 8), y.m(9, 10), Base.m(x, 11, 12)\n\n\nprobe('base', lambda: Base().go())  #P base\nprobe('one', lambda: One().t())  #P one\nprobe('typed', lambda: run(Two(), One()))  #P typed\nprobe('class call', lambda: One.m(One(), 13, 14))  #P class call\nprobe('make', lambda: Two.make().m(15, 16))  #P make\nprobe('static', lambda: (Base.s(1, 2), One.s(3, 4), Base().s(5, 6)))  #P static\n",
        ),
    ];
    let rows = vec![("self", "", 0), ("b", "", 2), ("a", "", 1)];
    oracle(program("swap in the base", &files, change("base.py", "def m(self", "m(", "m", rows.clone()), true));
    oracle(program("swap in an override", &files, change("one.py", "def m(self", "m(", "m", rows), true));
    let rows = vec![("self", "", 0), ("left", "", 1), ("right", "", 2)];
    oracle(program("rename both", &files, change("base.py", "def m(self", "m(", "m", rows), true));
    let rows = vec![("b", "", 1), ("a", "", 0)];
    oracle(program("static method", &files, change("base.py", "def s(a, b)", "s(", "s", rows), true));
}

#[test]
#[ignore = "needs rope"]
fn oracle_constructors_of_unrelated_classes_with_the_same_shape() {
    let files = [
        (
            "m.py",
            "class Base:\n    def __init__(self, a, b=1):\n        self.v = ('base', a, b)\n\n\nclass Own(Base):\n    def __init__(self, a, b=1):\n        super().__init__(a, b)\n\n\nclass Sub(Base):\n    pass\n\n\nclass A(object):\n    def __init__(self, a, b=1):\n        self.v = ('a', a, b)\n\n\nclass E(Exception):\n    def __init__(self, a, b=1):\n        self.v = ('e', a, b)\n",
        ),
        (
            "main.py",
            "from _probe import probe\nfrom m import A, Base, E, Own, Sub\n\nprobe('base', lambda: Base(1, 2).v)  #P base\nprobe('own', lambda: Own(3, 4).v)  #P own\nprobe('sub', lambda: Sub(5, 6).v)  #P sub\nprobe('a', lambda: A(7, 8).v)  #P a\nprobe('e', lambda: E(9, 10).v)  #P e\n",
        ),
    ];
    let rows = vec![("self", "", 0), ("b", "", 2), ("a", "", 1)];
    let mut c = change("m.py", "def __init__(self, a, b=1):", "__init__", "__init__", rows);
    c.sites = vec![("m.py", "super().__init__(a, b)", "__init__(")];
    oracle(program("swap", &files, c, true));
    let rows = vec![("self", "", 0), ("a", "", 1), ("b", "1", 2), ("c", "0", -1)];
    oracle(program("add", &files, change("m.py", "def __init__(self, a, b=1):", "__init__", "__init__", rows), true));
}

#[test]
#[ignore = "needs rope"]
fn oracle_async_static_and_class_methods_and_recursion() {
    let m = "async def f(a, b):\n    return (a, b)\n\n\nasync def g(x):\n    return await f(x, 2)\n";
    let main = "import asyncio\nfrom _probe import probe\nfrom m import f, g\n\nprobe('f', lambda: asyncio.run(f(1, 2)))  #P f\nprobe('g', lambda: asyncio.run(g(3)))  #P g\n";
    oracle(program(
        "async",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "async def f(", "f(", "f", SWAP_AB.to_vec()),
        true,
    ));

    let m = "class K:\n    @staticmethod\n    def s(a, *, key=1):\n        return (a, key)\n\n    @classmethod\n    def c(cls, a, *, key=2):\n        return (cls.__name__, a, key)\n\n    def i(self, a, *, key=3):\n        return (a, key, self.s(a, key=key), self.c(a, key=key))\n";
    let main = "from _probe import probe\nfrom m import K\n\nprobe('static', lambda: (K.s(1, key=2), K().s(3)))  #P static\nprobe('class', lambda: (K.c(1, key=2), K().c(3)))  #P class\nprobe('instance', lambda: K().i(5, key=6))  #P instance\n";
    for (line, word) in [("def s(a", "s("), ("def c(cls", "c("), ("def i(self", "i(")] {
        let rows = match word {
            "c(" => vec![("cls", "", 0), ("a", "", 1), ("*", "", 2), ("limit", "2", 3)],
            "i(" => vec![("self", "", 0), ("a", "", 1), ("*", "", 2), ("limit", "3", 3)],
            _ => vec![("a", "", 0), ("*", "", 1), ("limit", "1", 2)],
        };
        oracle(program(
            word,
            &[("m.py", m), ("main.py", main)],
            change("m.py", line, word, word.trim_end_matches('('), rows),
            true,
        ));
    }

    let m = "def fact(n, acc=1, *, trace=None):\n    if trace is not None:\n        trace.append(n)\n    return acc if n <= 1 else fact(n - 1, acc * n, trace=trace)\n\n\ndef outer(n):\n    def inner(k):\n        return fact(k, trace=[])\n\n    return inner(n), (lambda: fact(n, 2))()\n";
    let main = "from _probe import probe\nfrom m import fact, outer\n\nprobe('a', lambda: fact(5))  #P a\nprobe('b', lambda: outer(4))  #P b\nprobe('c', lambda: fact(3, 2, trace=[]))  #P c\n";
    oracle(program(
        "recursion",
        &[("m.py", m), ("main.py", main)],
        change(
            "m.py",
            "def fact(",
            "fact(",
            "fact",
            vec![("count", "", 0), ("acc", "1", 1), ("*", "", 2), ("log", "None", 3)],
        ),
        true,
    ));
}

#[test]
#[ignore = "needs rope"]
fn oracle_non_ascii_crlf_text_and_names_in_the_body() {
    let m = "def f(a, b=\"é\", *, key=\"😀\"):  # é\r\n    s = \"é😀\"\r\n    return (a, b, key, s)\r\n";
    let main = "from _probe import probe\r\nfrom m import f\r\n\r\nprobe('a', lambda: f('😀', key='é'))  #P a\r\nprobe('b', lambda: f(1, 'x', key=2))  #P b\r\nprobe('c', lambda: f(3))  #P c\r\n";
    let rows = vec![("first", "", 0), ("b", "\"é\"", 1), ("*", "", 2), ("limit", "\"😀\"", 3)];
    oracle(program("crlf", &[("m.py", m), ("main.py", main)], change("m.py", "def f(", "f(", "f", rows), true));

    let m = "def f(a, b):\n    return dict(a=a, b=b), g(a=b)\n\n\ndef g(a):\n    return a\n\n\nclass P:\n    def __init__(self, key):\n        self.key = key\n\n    def f(self, key, other=1):\n        self.key = key\n        return (self.key, other, {'key': key})\n";
    let main = "from _probe import probe\nfrom m import P, f\n\nprobe('a', lambda: f(1, 2))  #P a\nprobe('b', lambda: P(1).f(key=2))  #P b\nprobe('c', lambda: P(1).f(3, 4))  #P c\n";
    let rows = vec![("x", "", 0), ("y", "", 1)];
    oracle(program(
        "keyword names in the body",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(a, b)", "f(", "f", rows),
        true,
    ));
    let rows = vec![("self", "", 0), ("limit", "", 1), ("other", "1", 2)];
    oracle(program(
        "an attribute of the same name",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(self, key", "f(", "f", rows),
        true,
    ));
}

const SHOP: [(&str, &str); 6] = [
    (
        "shop/__init__.py",
        "from .base import Store, save_all\nfrom .impl import FileStore as DiskStore, MemStore\nfrom . import util as u\n__all__ = ['Store', 'DiskStore', 'MemStore', 'save_all', 'u']\n",
    ),
    (
        "shop/base.py",
        r##"from __future__ import annotations
from abc import ABC, abstractmethod
from typing import Any, Optional


class Store(ABC):
    """A store."""

    def __init__(self, root: str, *, timeout: float = 1.5):
        self.root = root
        self.timeout = timeout

    @abstractmethod
    def put(self, key: str, value: Any, /, *, ttl: Optional[int] = None, tag="é") -> str:
        """Put with ttl."""

    def put_many(self, items, *, ttl=None):
        return [self.put(k, v, ttl=ttl) for k, v in items]

    @classmethod
    def open(cls, root, *, timeout=2.0):
        return cls(root, timeout=timeout)


def save_all(store: Store, items, /, *, ttl=None):
    out = []
    for k, v in items:
        out.append(store.put(k, v, ttl=ttl))
    return out
"##,
    ),
    (
        "shop/impl.py",
        r##"from .base import Store
from . import util


class FileStore(Store):
    def __init__(self, root, *, timeout=3.0, mode="w"):
        super().__init__(root, timeout=timeout)
        self.mode = mode

    def put(self, key, value, /, *, ttl=10, tag="é"):
        ttl = ttl or 0
        ttl += 1
        label = f"{key}={value} ttl={ttl}"
        return util.fmt(label, tag=tag, width=(ttl))


class MemStore(Store):
    data = {}

    def put(self, key, value, /, *, ttl=None, tag="é"):
        self.data[key] = (value, ttl)
        return util.fmt(key, tag=tag)


class LoudStore(MemStore):
    def put(self, key, value, /, *, ttl=None, tag="é"):
        return super().put(key, value, ttl=ttl, tag=tag).upper()


class Cache:
    def put(self, key, *, ttl):
        return (key, ttl)
"##,
    ),
    (
        "shop/util.py",
        r##"def fmt(text, /, *args, tag="é", width: int = 0, **extra):  # formats
    pad = " " * width
    return f"[{tag}] {text}{pad}" + "".join(str(a) for a in args) + "".join(extra)
"##,
    ),
    ("shop/broken.py", "from .util import fmt\ndef x(:\n  fmt('a', width=1)\n"),
    (
        "main.py",
        r##"from _probe import probe
from shop import DiskStore, MemStore, save_all, u
from shop.impl import Cache, LoudStore
from shop.util import fmt as format_text


def disk():
    return DiskStore("r", timeout=1, mode="a")


probe("ctor", lambda: (disk().timeout, disk().mode, DiskStore.open("z").timeout))  #P ctor
probe("put", lambda: disk().put("a", 1))  #P put
probe("put ttl", lambda: disk().put("a", 1, ttl=3))  #P put ttl
probe("put tag", lambda: disk().put("b", 2, ttl=3, tag="x"))  #P put tag
probe("mem", lambda: (MemStore.open("x", timeout=3).timeout, MemStore("q", timeout=9).timeout))  #P mem
probe("loud", lambda: LoudStore("q").put("ab", 2, ttl=1))  #P loud
probe("cache", lambda: Cache().put("a", ttl=1))  #P cache
probe("save", lambda: save_all(disk(), [("k", 1)], ttl=4))  #P save
probe("many", lambda: disk().put_many([("k", 1)], ttl=4))  #P many
probe("fmt", lambda: (format_text("a", 1, 2, width=2, z=3), u.fmt("b", width=1)))  #P fmt
"##,
    ),
];

#[test]
#[ignore = "needs rope"]
fn oracle_a_package_with_a_base_class_overrides_and_re_exports() {
    let put = |name: &'static str, default: &'static str| {
        vec![
            ("self", "", 0),
            ("key", "", 1),
            ("value", "", 2),
            ("/", "", 3),
            ("*", "", 4),
            (name, default, 5),
            ("tag", "\"é\"", 6),
        ]
    };
    oracle(program(
        "ttl to expiry from the base",
        &SHOP,
        change("shop/base.py", "def put(self, key", "put", "put", put("expiry", "None")),
        true,
    ));
    let c = change("shop/impl.py", "def put(self, key, value, /, *, ttl=10", "put", "put", put("expiry", "10"));
    oracle(program("ttl to expiry from an override", &SHOP, c, true));
    let rows = vec![
        ("self", "", 0),
        ("val", "", 2),
        ("name", "", 1),
        ("/", "", 3),
        ("*", "", 4),
        ("ttl", "None", 5),
        ("tag", "\"é\"", 6),
    ];
    oracle(program("rename and swap", &SHOP, change("shop/base.py", "def put(self, key", "put", "store", rows), false));
    let rows = vec![("self", "", 0), ("root", "", 1), ("*", "", 2), ("wait", "1.5", 3)];
    oracle(program(
        "constructor",
        &SHOP,
        change("shop/base.py", "def __init__(self", "__init__", "__init__", rows),
        true,
    ));
    let rows = vec![("store", "", 0), ("items", "", 1), ("/", "", 2), ("*", "", 3), ("expiry", "None", 4)];
    oracle(program("function", &SHOP, change("shop/base.py", "def save_all(", "save_all", "save_all", rows), true));
    let rows = vec![("cls", "", 0), ("root", "", 1), ("*", "", 2), ("wait", "2.0", 3)];
    oracle(program("class method", &SHOP, change("shop/base.py", "def open(", "open", "open", rows), true));
    let rows =
        vec![("text", "", 0), ("/", "", 1), ("*args", "", 2), ("label", "\"é\"", 3), ("w", "0", 4), ("**extra", "", 5)];
    oracle(program(
        "function with star parameters",
        &SHOP,
        change("shop/util.py", "def fmt(", "fmt", "fmt", rows),
        true,
    ));
}

#[test]
#[ignore = "needs rope"]
fn oracle_shadowed_names_forwarding_and_decorators() {
    let m = "def f(a, b):\n    return ('top', a, b)\n\n\ndef g():\n    def f(x, y):\n        return ('local', x, y)\n\n    return f(1, 2)\n\n\ndef h(f):\n    return f(3, 4)\n";
    let main = "from _probe import probe\nfrom m import f, g, h\n\nprobe('top', lambda: f(5, 6))  #P top\nprobe('local', lambda: g())  #P local\nprobe('argument', lambda: h(lambda p, q: (p, q)))  #P argument\n";
    oracle(program(
        "local function of the same name",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(a, b)", "f(", "f", SWAP_AB.to_vec()),
        true,
    ));

    let m = "def f(f, b=2):\n    return (f, b)\n";
    let main = "from _probe import probe\nfrom m import f\n\nprobe('a', lambda: f(1))  #P a\nprobe('b', lambda: f(f=3, b=4))  #P b\n";
    let rows = vec![("x", "", 0), ("b", "2", 1)];
    oracle(program(
        "parameter named like the function",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(", "f(", "f", rows),
        true,
    ));

    let m = "def f(*, key=1, **kw):\n    return (key, kw)\n\n\ndef wrap(**kw):\n    return f(**kw)\n\n\ndef spread(*args):\n    return f(*args)\n";
    let main = "from _probe import probe\nfrom m import f, spread, wrap\n\nprobe('a', lambda: wrap(key=2))  #P a\nprobe('b', lambda: wrap(other=3))  #P b\nprobe('c', lambda: f(key=4, z=5))  #P c\nprobe('d', lambda: spread())  #P d\n";
    let rows = vec![("*", "", 0), ("limit", "1", 1), ("**kw", "", 2)];
    oracle(program(
        "forwarded keywords",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(", "f(", "f", rows),
        true,
    ));

    let m = "import functools\n\n\ndef logged(fn):\n    @functools.wraps(fn)\n    def inner(*args, **kwargs):\n        return ('logged',) + tuple(fn(*args, **kwargs))\n\n    return inner\n\n\ndef unknown(fn):\n    return lambda *a, **k: fn(*a, **k)\n\n\n@logged\ndef f(a, *, key=1):\n    return (a, key)\n\n\n@unknown\ndef g(a, *, key=1):\n    return (a, key)\n";
    let main = "from _probe import probe\nfrom m import f, g\n\nprobe('a', lambda: f(1, key=2))  #P a\nprobe('b', lambda: g(3, key=4))  #P b\nprobe('c', lambda: f(5))  #P c\n";
    for word in ["def f(", "def g("] {
        let rows = vec![("a", "", 0), ("*", "", 1), ("limit", "1", 2)];
        oracle(program(
            word,
            &[("m.py", m), ("main.py", main)],
            change("m.py", word, &word[4..], &word[4..5], rows),
            true,
        ));
    }

    let m = "def f(a, b):\n    return (a, b)\n\n\nclass C:\n    def run(self):\n        return f(1, 2), f\"{f(3, 4)}\", [f(i, i) for i in range(2)], {f(5, 6): f(7, 8)}\n";
    let main = "from _probe import probe\nfrom m import C\n\nprobe('a', lambda: C().run())  #P a\n";
    oracle(program(
        "calls of every kind",
        &[("m.py", m), ("main.py", main)],
        change("m.py", "def f(", "f(", "f", SWAP_AB.to_vec()),
        true,
    ));
}

#[test]
#[ignore = "needs rope"]
fn oracle_overrides_are_chosen_by_class_not_by_name() {
    let m = "class Base:\n    def run(self, a, b):\n        return ('base', a, b)\n";
    let a = "from m import Base\n\n\nclass A(Base):\n    def run(self, a, b):\n        return ('a', a, b)\n";
    let b = "from a import A\n\n\nclass B(A):\n    def run(self, a, b):\n        return ('b', a, b)\n";
    let other = "class Base:\n    def run(self, a, b):\n        return ('other', a, b)\n\n    def twice(self):\n        return self.run(1, 2)\n\n\nclass Task(Base):\n    def run(self, a, b):\n        return ('task', a, b)\n";
    let main = "from _probe import probe\nfrom a import A\nfrom b import B\nfrom m import Base\nimport other\n\nprobe('base', lambda: Base().run(1, 2))  #P base\nprobe('a', lambda: A().run(3, 4))  #P a\nprobe('b', lambda: B().run(5, 6))  #P b\nprobe('twice', lambda: other.Base().twice())  #P twice\nprobe('task', lambda: other.Task().twice())  #P task\nprobe('task run', lambda: other.Task().run(7, 8))  #P task run\n";
    let files = [("m.py", m), ("a.py", a), ("b.py", b), ("other.py", other), ("main.py", main)];
    let rows = vec![("self", "", 0), ("b", "", 2), ("a", "", 1)];
    oracle(program("swap", &files, change("m.py", "def run(", "run(", "run", rows.clone()), true));
    let done = Project::new(&files).change_all(&change("m.py", "def run(", "run(", "run", rows)).unwrap();
    assert!(
        done.files["a.py"].contains("def run(self, b, a)") && !done.files.contains_key("other.py"),
        "{:?}",
        done.files
    );
    oracle(program(
        "rename",
        &files,
        change("m.py", "def run(", "run(", "go", vec![("self", "", 0), ("a", "", 1), ("b", "", 2)]),
        true,
    ));
    let done = Project::new(&files)
        .change_all(&change("m.py", "def run(", "run(", "go", vec![("self", "", 0), ("a", "", 1), ("b", "", 2)]))
        .unwrap();
    assert!(done.files["a.py"].contains("def go(") && done.files["b.py"].contains("def go("), "{:?}", done.files);
    assert!(!done.files.contains_key("other.py"), "{:?}", done.files);
}

#[test]
#[ignore = "needs rope"]
fn oracle_an_alias_of_the_class_does_not_pull_in_a_same_named_class() {
    let m = "class Store:\n    def put(self, a, b):\n        return ('store', a, b)\n";
    let third =
        "from m import Store as Base\n\n\nclass Disk(Base):\n    def put(self, a, b):\n        return ('disk', a, b)\n";
    let other = "class Base:\n    def put(self, a, b):\n        return ('base', a, b)\n\n\nclass Mem(Base):\n    def put(self, a, b):\n        return ('mem', a, b)\n";
    let main = "from _probe import probe\nfrom m import Store\nfrom third import Disk\nimport other\n\nprobe('store', lambda: Store().put(1, 2))  #P store\nprobe('disk', lambda: Disk().put(3, 4))  #P disk\nprobe('mem', lambda: other.Mem().put(5, 6))  #P mem\nprobe('base', lambda: other.Base().put(7, 8))  #P base\n";
    let files = [("m.py", m), ("third.py", third), ("other.py", other), ("main.py", main)];
    let rows = vec![("self", "", 0), ("b", "", 2), ("a", "", 1)];
    oracle(program("swap", &files, change("m.py", "def put(", "put(", "put", rows.clone()), true));
    let done = Project::new(&files).change_all(&change("m.py", "def put(", "put(", "put", rows)).unwrap();
    assert!(
        done.files["third.py"].contains("def put(self, b, a)") && !done.files.contains_key("other.py"),
        "{:?}",
        done.files
    );
    let rows = vec![("self", "", 0), ("a", "", 1), ("b", "", 2)];
    oracle(program("rename", &files, change("m.py", "def put(", "put(", "save", rows.clone()), true));
    let files = [
        ("m.py", m),
        (
            "third.py",
            "from m import Store\n\nmodel = Store\n\n\nclass Disk(model):\n    def put(self, a, b):\n        return ('disk', a, b)\n",
        ),
        ("other.py", other),
        ("main.py", main),
    ];
    let done = Project::new(&files).change_all(&change("m.py", "def put(", "put(", "save", rows)).unwrap();
    assert!(done.files["third.py"].contains("def save("), "{:?}", done.files);
    assert!(!done.files.contains_key("other.py"), "{:?}", done.files);
}

#[test]
#[ignore = "needs rope"]
fn oracle_a_subscripted_base_through_an_alias_is_still_an_override() {
    let base = "from typing import Generic, TypeVar\n\nT = TypeVar('T')\n\n\nclass Repo(Generic[T]):\n    def get(self, a, b):\n        return ('repo', a, b)\n";
    let user =
        "from base import Repo as R\n\n\nclass U(R[int]):\n    def get(self, a, b):\n        return ('u', a, b)\n";
    let main = "from _probe import probe\nfrom base import Repo\nfrom user import U\n\nprobe('repo', lambda: Repo().get(1, 2))  #P repo\nprobe('u', lambda: U().get(3, 4))  #P u\n";
    let files = [("base.py", base), ("user.py", user), ("main.py", main)];
    let rows = vec![("self", "", 0), ("b", "", 2), ("a", "", 1)];
    oracle(program("swap", &files, change("base.py", "def get(", "get(", "get", rows), true));
    let rows = vec![("self", "", 0), ("a", "", 1), ("b", "", 2)];
    let done = Project::new(&files).change_all(&change("base.py", "def get(", "get(", "fetch", rows)).unwrap();
    assert!(done.files["user.py"].contains("def fetch("), "{:?}", done.files);
}

#[test]
#[ignore = "needs rope"]
fn a_class_with_an_unresolvable_base_is_warned_about_and_not_edited() {
    let files = [
        ("m.py", "class Base:\n    def run(self, a, b):\n        return a\n"),
        ("other.py", "from nowhere import Base\n\n\nclass Weird(Base):\n    def run(self, a, b):\n        return b\n"),
    ];
    let rows = vec![("self", "", 0), ("b", "", 2), ("a", "", 1)];
    let done = Project::new(&files).change_all(&change("m.py", "def run(", "run(", "run", rows)).unwrap();
    assert_eq!(done.files.keys().map(String::as_str).collect::<Vec<_>>(), ["m.py"], "{:?}", done.files);
    assert!(done.warnings.iter().any(|w| w.starts_with("other.py:4:")), "{:?}", done.warnings);
}

#[test]
#[ignore = "needs rope"]
fn oracle_a_global_declaration_in_a_nested_function_is_not_the_parameter() {
    let m = "level = 0\n\n\ndef f(level, b=1):\n    def apply():\n        global level\n        level = 9\n\n    apply()\n    return (level, b, globals()['level'])\n\n\ndef g(level, b=1):\n    def bump():\n        global level\n        level += 1\n\n    bump()\n    return (level, b, globals()['level'])\n";
    let main = "from _probe import probe\nfrom m import f, g\n\nprobe('assign', lambda: f(5))  #P assign\nprobe('augmented', lambda: g(6))  #P augmented\n";
    let files = [("m.py", m), ("main.py", main)];
    let rows = vec![("lv", "", 0), ("b", "1", 1)];
    oracle(program("assign", &files, change("m.py", "def f(", "f(", "f", rows.clone()), true));
    oracle(program("augmented", &files, change("m.py", "def g(", "g(", "g", rows), true));
}

const BASE_RUN: &str = "class Base:\n    def run(self, a, b=0):\n        return ('base', a, b)\n";

#[track_caller]
fn rename_b_in_base(extra: &[(&str, &str)]) -> Done {
    let mut files = vec![("pkg/__init__.py", ""), ("pkg/base.py", BASE_RUN)];
    files.extend_from_slice(extra);
    let rows = vec![("self", "", 0), ("a", "", 1), ("z", "0", 2)];
    Project::new(&files).change_all(&change("pkg/base.py", "def run(", "run(", "run", rows)).unwrap()
}

#[test]
#[ignore = "needs rope"]
fn a_conditional_base_is_warned_about_and_not_edited() {
    let loud = "    def run(self, a, b=0):\n        return b\n";
    for (what, head) in [
        (
            "TYPE_CHECKING",
            "from typing import TYPE_CHECKING\nfrom pkg.base import Base\n\nif TYPE_CHECKING:\n    _Base = Base\nelse:\n    _Base = object\n\n\nclass Loud(_Base):\n",
        ),
        (
            "try",
            "try:\n    from pkg.base import Base\nexcept ImportError:\n    class Base:\n        pass\n\n\nclass Loud(Base):\n",
        ),
    ] {
        let text = format!("{head}{loud}");
        let done = rename_b_in_base(&[("m.py", &text)]);
        assert!(!done.files.contains_key("m.py"), "{what}: {:?}", done.files);
        assert!(done.warnings.iter().any(|w| w.starts_with("m.py:")), "{what}: {:?}", done.warnings);
    }
}

#[test]
#[ignore = "needs rope"]
fn an_unresolved_base_next_to_a_resolved_one_does_not_hide_the_override() {
    let m = "from nowhere import Mixin\nfrom pkg.base import Base\n\n\nclass A(Mixin, Base):\n    def run(self, a, b=0):\n        return b\n";
    let done = rename_b_in_base(&[("m.py", m)]);
    assert!(done.files["m.py"].contains("def run(self, a, z=0)"), "{:?}", done.files);
}

#[test]
#[ignore = "needs rope"]
fn an_unrelated_base_bound_once_is_left_alone_without_a_warning() {
    let other = "class Base:\n    pass\n\n\nclass Task(Base):\n    def run(self, a, b=0):\n        return b\n";
    let done = rename_b_in_base(&[("other.py", other)]);
    assert!(!done.files.contains_key("other.py") && done.warnings.is_empty(), "{:?} {:?}", done.files, done.warnings);
}
