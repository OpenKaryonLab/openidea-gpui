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
             "rope.base.evaluate", "rope.base.libutils", "rope.base.pyobjects", "rope.refactor.occurrences"]:
    sys.modules[name] = types.ModuleType(name)
for mod, attr in [("rope.base.change", "ChangeContents"), ("rope.base.exceptions", "RopeError"),
                  ("rope.base.project", "Project"), ("rope.base.resources", "File"),
                  ("rope.refactor.change_signature", "ChangeSignature"), ("rope.refactor.rename", "Rename")]:
    setattr(sys.modules[mod], attr, type(attr, (Exception,), {}))
for mod in ["evaluate", "libutils", "pyobjects"]:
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
