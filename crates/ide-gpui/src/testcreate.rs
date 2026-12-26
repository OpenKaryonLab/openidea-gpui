//! Create Test for Python and Ruby (`pythonCreateTest.ts`, `pythonTests.ts` `pytestStubEdit`, `testNaming.ts`): where
//! the test of a module goes (`tests/` for Python, `spec/` or `test/` mirroring `lib/` and `app/` for Ruby), the
//! pytest or unittest stubs of the functions and methods chosen in a small dialog, written to a new test file or added
//! to the existing one, and the Minitest or RSpec skeleton of a Ruby class.

use crate::dialog;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::path::{Path, PathBuf};

/// The test runner Python stubs are written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PyRunner {
    Pytest,
    Unittest,
}

impl PyRunner {
    /// Settings › Python › Testing › Default test runner; `auto` looks at the project.
    pub fn of(setting: &str, project: &Path) -> Self {
        match setting {
            "unittest" => Self::Unittest,
            "pytest" => Self::Pytest,
            _ if ide_run::uses_pytest(project) => Self::Pytest,
            _ if has_unittest_tests(project) => Self::Unittest,
            _ => Self::Pytest,
        }
    }
}

fn has_unittest_tests(project: &Path) -> bool {
    [project.to_path_buf(), project.join("tests"), project.join("test")].iter().any(|dir| {
        std::fs::read_dir(dir).into_iter().flatten().flatten().take(50).any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with("test")
                && name.ends_with(".py")
                && std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains("unittest.TestCase"))
        })
    })
}

/// A function or method a test can be created for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// The class of a method.
    pub class: Option<String>,
    pub name: String,
}

impl Member {
    pub fn label(&self) -> String {
        match &self.class {
            Some(c) => format!("{c}.{}", self.name),
            None => self.name.clone(),
        }
    }
}

fn indent_of(line: &str) -> usize {
    line.len() - line.trim_start().len()
}

/// The name a `def` / `async def` / `class` line declares.
fn declared<'a>(line: &'a str, keyword: &str) -> Option<&'a str> {
    let t = line.trim_start();
    let t = if keyword == "def" { t.strip_prefix("async ").unwrap_or(t) } else { t };
    let rest = t.strip_prefix(keyword)?.strip_prefix(' ')?.trim_start();
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

/// The public top-level functions and the public methods of top-level classes of a Python module, in file order.
pub fn python_members(text: &str) -> Vec<Member> {
    let mut out = Vec::new();
    let mut class: Option<(String, Option<usize>)> = None;
    for line in text.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        if indent == 0 {
            class = None;
            if let Some(name) = declared(line, "class") {
                class = Some((name.to_owned(), None));
            } else if let Some(name) = declared(line, "def").filter(|n| !n.starts_with('_')) {
                out.push(Member { class: None, name: name.to_owned() });
            }
            continue;
        }
        let Some((name, body)) = class.as_mut() else { continue };
        let body = *body.get_or_insert(indent);
        if indent == body
            && let Some(method) = declared(line, "def").filter(|n| !n.starts_with('_'))
            && !name.starts_with('_')
        {
            out.push(Member { class: Some(name.clone()), name: method.to_owned() });
        }
    }
    out
}

/// The dotted module of a Python file: its name below the packages (`__init__.py` folders) that hold it.
pub fn python_module(path: &Path) -> String {
    let mut parts = vec![path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()];
    let mut dir = path.parent();
    while let Some(d) = dir.filter(|d| d.join("__init__.py").is_file()) {
        match d.file_name() {
            Some(n) => parts.push(n.to_string_lossy().into_owned()),
            None => break,
        }
        dir = d.parent();
    }
    parts.reverse();
    parts.join(".")
}

/// The folder of the project a file belongs to: the closest one up to `root` with one of `markers`, else `root`.
pub fn project_of(root: &Path, path: &Path, markers: &[&str]) -> PathBuf {
    path.ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(root))
        .find(|d| markers.iter().any(|m| d.join(m).exists()))
        .unwrap_or(root)
        .to_path_buf()
}

pub const PYTHON_MARKERS: &[&str] = &["pyproject.toml", "setup.py", "setup.cfg"];
pub const RUBY_MARKERS: &[&str] = &["Gemfile", "Rakefile", ".rspec", "config.ru"];

/// Where the tests of the Python file `path` go: the project's `tests` (or `test`) folder, the module's subpackages
/// below its top-level package mirrored (`src/shop/db/conn.py` → `tests/db`).
pub fn python_test_dir(project: &Path, path: &Path) -> PathBuf {
    let tests = ["tests", "test"].iter().map(|t| project.join(t)).find(|t| t.is_dir()).unwrap_or(project.join("tests"));
    let rel = path.parent().and_then(|d| d.strip_prefix(project).ok()).unwrap_or(Path::new(""));
    let mut parts: Vec<_> = rel.components().collect();
    if parts.first().is_some_and(|c| c.as_os_str() == "src") {
        parts.remove(0);
    }
    // The top-level package itself has no folder of its own among the tests.
    if !parts.is_empty() {
        parts.remove(0);
    }
    parts.iter().fold(tests, |d, c| d.join(c))
}

/// The Ruby test framework of a project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RubyFramework {
    Minitest,
    Rspec,
}

impl RubyFramework {
    /// RSpec when the project uses it (a `spec` folder, `.rspec` or the Gemfile), else Minitest.
    pub fn of(project: &Path) -> Self {
        if ide_run::uses_rspec(project) { Self::Rspec } else { Self::Minitest }
    }

    fn dir(self) -> &'static str {
        match self {
            Self::Rspec => "spec",
            Self::Minitest => "test",
        }
    }

    /// The test file name of `stem.rb`.
    pub fn test_name(self, stem: &str) -> String {
        match self {
            Self::Rspec => format!("{stem}_spec.rb"),
            Self::Minitest => format!("{stem}_test.rb"),
        }
    }
}

/// Where the test of the Ruby file `path` goes: `lib/` and `app/` mirrored under `spec/` or `test/`
/// (`lib/shelf/book.rb` → `spec/shelf`, Rails' `app/models/user.rb` → `spec/models`).
pub fn ruby_test_dir(project: &Path, path: &Path, framework: RubyFramework) -> PathBuf {
    let rel = path.parent().and_then(|d| d.strip_prefix(project).ok()).unwrap_or(Path::new(""));
    let mut parts: Vec<_> = rel.components().collect();
    if parts.first().is_some_and(|c| c.as_os_str() == "lib" || c.as_os_str() == "app") {
        parts.remove(0);
    }
    parts.iter().fold(project.join(framework.dir()), |d, c| d.join(c))
}

fn camel(stem: &str) -> String {
    stem.split('_')
        .map(|w| {
            let mut ch = w.chars();
            ch.next().map(|f| f.to_uppercase().collect::<String>() + ch.as_str()).unwrap_or_default()
        })
        .collect()
}

/// The first class a Ruby file declares with the modules around it (`Shelf::Book`), else the camel-cased file name.
pub fn ruby_class(text: &str, stem: &str) -> String {
    let mut scope: Vec<(usize, String)> = Vec::new();
    for line in text.lines() {
        let t = line.trim_start();
        let indent = indent_of(line);
        if t.starts_with("end") && t[3..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_') {
            scope.retain(|(i, _)| *i < indent);
            continue;
        }
        let word = |kw: &str| {
            t.strip_prefix(kw).and_then(|r| r.strip_prefix(' ')).map(|r| {
                let end = r.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':')).unwrap_or(r.len());
                r[..end].to_owned()
            })
        };
        if let Some(name) = word("class").filter(|n| !n.is_empty() && n != "<<") {
            return scope.iter().map(|(_, n)| n.as_str()).chain([name.as_str()]).collect::<Vec<_>>().join("::");
        }
        if let Some(name) = word("module").filter(|n| !n.is_empty()) {
            scope.push((indent, name));
        }
    }
    camel(stem)
}

fn relative(from_dir: &Path, to: &Path) -> String {
    let (a, b): (Vec<_>, Vec<_>) = (from_dir.components().collect(), to.components().collect());
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let ups = std::iter::repeat_n("..".to_owned(), a.len() - common);
    let downs = b[common..].iter().map(|c| c.as_os_str().to_string_lossy().into_owned());
    ups.chain(downs).collect::<Vec<_>>().join("/")
}

/// The Minitest or RSpec skeleton of the test `test` of the Ruby file `subject` (declaring `class`).
pub fn ruby_test_text(framework: RubyFramework, project: &Path, subject: &Path, test: &Path, class: &str) -> String {
    let test_dir = test.parent().unwrap_or(project);
    let subject_require = || {
        let rel = relative(test_dir, subject);
        format!("require_relative \"{}\"\n", rel.strip_suffix(".rb").unwrap_or(&rel))
    };
    let mut out = String::from("# frozen_string_literal: true\n\n");
    match framework {
        RubyFramework::Rspec => {
            if project.join("spec/spec_helper.rb").is_file() {
                out.push_str("require \"spec_helper\"\n");
            } else {
                out.push_str(&subject_require());
            }
            out.push_str(&format!(
                "\nRSpec.describe {class} do\n  it \"works\" do\n    pending \"Not implemented\"\n  end\nend\n"
            ));
        }
        RubyFramework::Minitest => {
            if project.join("test/test_helper.rb").is_file() {
                out.push_str("require \"test_helper\"\n");
            } else {
                out.push_str("require \"minitest/autorun\"\n");
                out.push_str(&subject_require());
            }
            let short = class.rsplit("::").next().unwrap_or(class);
            out.push_str(&format!(
                "\nclass {short}Test < Minitest::Test\n  def test_something\n    skip \"Not implemented\"\n  end\nend\n"
            ));
        }
    }
    out
}

fn test_class_name(class: &str) -> String {
    format!("Test{class}")
}

/// The unittest class for the tests of `module`: `TestTaskList` for `tasks.task_list`.
pub fn module_class(module: &str) -> String {
    test_class_name(&camel(module.rsplit('.').next().unwrap_or(module)))
}

/// What the stubs need imported from the module: the classes of chosen methods and the chosen functions, in order.
fn imported(members: &[Member]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in members {
        let name = m.class.clone().unwrap_or_else(|| m.name.clone());
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// The lines of one test function (`indent` is its own indentation).
fn stub(runner: PyRunner, name: &str, method: bool, indent: &str) -> String {
    let (args, body) = match (runner, method) {
        (PyRunner::Unittest, _) => ("self", "self.fail()"),
        (PyRunner::Pytest, true) => ("self", "assert False"),
        (PyRunner::Pytest, false) => ("", "assert False"),
    };
    let inner = if indent.is_empty() { "    " } else { indent };
    format!("{indent}def {name}({args}):\n{indent}{inner}{body}\n")
}

/// A test class (none for functions of the file) and the tests it gets: the member's function and its test's name.
type Group = (Option<String>, Vec<String>);

/// The test classes and functions the chosen members get, without the tests `lines` has: pytest groups them by class in
/// member order, unittest puts them all into `class`.
fn groups(runner: PyRunner, class: &str, members: &[Member], lines: &[CodeLine]) -> Vec<Group> {
    if runner == PyRunner::Unittest {
        let there = test_class(lines, class).map(|c| c.tests).unwrap_or_default();
        let mut taken = there.clone();
        let mut names = Vec::new();
        for m in members {
            let plain = format!("test_{}", m.name);
            let scoped = m.class.as_ref().map_or_else(|| plain.clone(), |c| format!("test_{c}_{}", m.name));
            // One class holds the tests of several: a name two members share says which it is for.
            let shared = members.iter().filter(|o| o.name == m.name).count() > 1;
            if there.contains(&scoped) || (!shared && there.contains(&plain)) {
                continue;
            }
            let first = if shared { &scoped } else { &plain };
            let numbered = (2..).map(|n| format!("{scoped}_{n}"));
            let name = [first.clone(), scoped.clone()].into_iter().chain(numbered).find(|n| !taken.contains(n));
            let name = name.unwrap_or(plain);
            taken.push(name.clone());
            names.push(name);
        }
        return if names.is_empty() { Vec::new() } else { vec![(Some(class.to_owned()), names)] };
    }
    let mut out: Vec<Group> = Vec::new();
    for m in members {
        let class = m.class.as_deref().map(test_class_name);
        let test = format!("test_{}", m.name);
        match out.iter_mut().find(|(c, _)| *c == class && c.is_some()) {
            Some((_, names)) => names.push(test),
            None => out.push((class, vec![test])),
        }
    }
    out.retain_mut(|(class, names)| {
        let there = match class {
            Some(class) => test_class(lines, class).map(|c| c.tests).unwrap_or_default(),
            None => {
                let top = lines.iter().filter(|l| !l.continued && indent_of(&l.code) == 0);
                top.filter_map(|l| declared(&l.code, "def")).map(str::to_owned).collect()
            }
        };
        names.retain(|n| !there.contains(n));
        !names.is_empty()
    });
    out
}

/// Whether `text` has a top-level class `name` that is no `unittest.TestCase`: tests added to it would never run.
pub fn python_class_conflict(text: &str, name: &str) -> bool {
    let lines = code_lines(text);
    let mut cases = vec!["TestCase".to_owned()];
    let mut conflict = false;
    for (at, line) in lines.iter().enumerate().filter(|(_, l)| !l.continued) {
        let statement: String = lines[at..=statement_end(&lines, at)].iter().map(|l| l.code.as_str()).collect();
        if statement.starts_with("from unittest") {
            // `from unittest import TestCase as Case`
            let words: Vec<&str> = statement.split([' ', ',', '(', ')', '\t']).filter(|w| !w.is_empty()).collect();
            cases.extend(words.windows(3).filter(|w| w[..2] == ["TestCase", "as"]).map(|w| w[2].to_owned()));
        }
        let Some(class) = declared(&line.code, "class").filter(|_| indent_of(&line.code) == 0) else { continue };
        let bases = statement.split_once('(').map_or("", |(_, rest)| rest.rsplit_once(')').map_or("", |b| b.0));
        let case = bases
            .split(',')
            .map(|b| b.split('[').next().unwrap_or_default().trim())
            .any(|b| !b.contains('=') && (b.ends_with(".TestCase") || cases.iter().any(|c| c == b)));
        cases.retain(|c| c != class);
        if case {
            cases.push(class.to_owned());
        }
        if class == name {
            conflict = !case;
        }
    }
    conflict
}

/// A line of Python as the test file is read: without its comment, every character of a string (quotes too) a `"`,
/// so that offsets stay.
struct CodeLine {
    code: String,
    /// Where the line starts in the text, and where the next one does.
    start: usize,
    next: usize,
    /// Whether it goes on with a string, a bracket or a `\` from the line above.
    continued: bool,
}

/// Whether `line` starts a statement: a bracket still open above it is never closed.
fn new_statement(line: &str) -> bool {
    declared(line, "def").is_some() || declared(line, "class").is_some() || is_import(line) || line.starts_with('@')
}

fn is_import(line: &str) -> bool {
    ["import", "from"].iter().any(|k| line.strip_prefix(k).is_some_and(|r| r.starts_with([' ', '\t'])))
}

fn code_lines(text: &str) -> Vec<CodeLine> {
    let mut lines: Vec<CodeLine> = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        lines.push(CodeLine {
            code: line.trim_end_matches('\n').into(),
            start,
            next: start + line.len(),
            continued: false,
        });
        start += line.len();
    }
    let mut masked = text.as_bytes().to_vec();
    // The lines below the open bracket: they continue it only once it closes.
    let mut in_bracket: Vec<usize> = Vec::new();
    let (mut i, mut line, mut depth) = (0, 0, 0usize);
    let b = text.as_bytes();
    while i < b.len() {
        match b[i] {
            b'\n' => {
                line += 1;
                if lines.get(line).is_some_and(|l| new_statement(&l.code)) {
                    depth = 0;
                    in_bracket.clear();
                }
                if depth > 0 {
                    in_bracket.push(line);
                }
                i += 1;
            }
            b'\\' if b.get(i + 1) == Some(&b'\n') => {
                line += 1;
                masked[i] = b' ';
                if let Some(l) = lines.get_mut(line) {
                    l.continued = true;
                }
                i += 2;
            }
            b'#' => {
                let end = text[i..].find('\n').map_or(b.len(), |n| i + n);
                masked[i..end].fill(b' ');
                i = end;
            }
            q @ (b'"' | b'\'') => {
                let triple = b[i..].starts_with(&[q, q, q]);
                let from = i;
                i += if triple { 3 } else { 1 };
                loop {
                    match b.get(i) {
                        None => break,
                        Some(b'\\') => i = (i + 2).min(b.len()),
                        Some(b'\n') if !triple => break,
                        Some(_) if triple && b[i..].starts_with(&[q, q, q]) => {
                            i += 3;
                            break;
                        }
                        Some(&c) => {
                            i += 1;
                            if !triple && c == q {
                                break;
                            }
                        }
                    }
                }
                for c in &mut masked[from..i] {
                    if *c == b'\n' {
                        line += 1;
                        if let Some(l) = lines.get_mut(line) {
                            l.continued = true;
                        }
                    } else {
                        *c = b'"';
                    }
                }
            }
            c @ (b'(' | b'[' | b'{' | b')' | b']' | b'}') => {
                depth = if b"([{".contains(&c) { depth + 1 } else { depth.saturating_sub(1) };
                if depth == 0 {
                    for n in in_bracket.drain(..) {
                        if let Some(l) = lines.get_mut(n) {
                            l.continued = true;
                        }
                    }
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    for l in &mut lines {
        // Strings and comments were replaced as a whole: what is left is valid UTF-8.
        l.code = String::from_utf8_lossy(&masked[l.start..l.next]).trim_end_matches('\n').to_owned();
    }
    lines
}

/// The last line of the statement that starts at `line`.
fn statement_end(lines: &[CodeLine], line: usize) -> usize {
    line + lines[line + 1..].iter().take_while(|l| l.continued).count()
}

struct ImportStatement {
    from: usize,
    to: usize,
    module: Option<String>,
    /// The names it binds.
    names: Vec<String>,
    /// `from m import a, b` alone on one line, which can be extended in place.
    simple: bool,
    /// Whether it is or has `import unittest`.
    unittest: bool,
}

/// The file's top-level `import` / `from … import …` statements.
fn import_statements(lines: &[CodeLine]) -> Vec<ImportStatement> {
    let mut out = Vec::new();
    for (from, line) in lines.iter().enumerate() {
        if line.continued || !is_import(&line.code) {
            continue;
        }
        let mut to = statement_end(lines, from);
        // `from m import (` that isn't closed yet: the names below it are still its own.
        if lines[to].code.rfind('(').is_some_and(|at| !lines[to].code[at..].contains(')')) {
            while lines.get(to + 1).is_some_and(|l| !l.code.trim().is_empty() && !new_statement(&l.code)) {
                to += 1;
            }
        }
        let body = lines[from..=to].iter().map(|l| l.code.as_str()).collect::<Vec<_>>().join(" ");
        let (mut names, mut module, mut unittest) = (Vec::new(), None, false);
        for (i, part) in body.split(';').enumerate() {
            let words: Vec<&str> = part.split_whitespace().collect();
            let bound = |list: &str| -> Vec<String> {
                list.replace(['(', ')'], " ")
                    .split(',')
                    .filter_map(|n| n.split_whitespace().last().map(str::to_owned))
                    .collect()
            };
            match words.first() {
                Some(&"from") if words.len() > 2 => {
                    if i == 0 {
                        module = Some(words[1].to_owned());
                    }
                    if let Some((_, list)) = part.split_once("import") {
                        names.extend(bound(list));
                    }
                }
                Some(&"import") => unittest |= bound(&words[1..].join(" ")).iter().any(|n| n == "unittest"),
                _ => {}
            }
        }
        let simple = to == from && module.is_some() && !body.contains(['(', '*', ';']);
        out.push(ImportStatement { from, to, module, names, simple, unittest });
    }
    out
}

/// The line after the file's leading comments (shebang, coding line) and module docstring.
fn header_end(lines: &[CodeLine]) -> usize {
    let Some(first) = lines.iter().position(|l| !l.code.trim().is_empty()) else { return lines.len() };
    let end = statement_end(lines, first) + 1;
    let statement: String = lines[first..end].iter().map(|l| l.code.as_str()).collect();
    let statement: String = statement
        .split(';')
        .next()
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_whitespace() && !"()".contains(*c))
        .collect();
    let quoted = statement.trim_start_matches(['r', 'R', 'u', 'U', 'b', 'B']);
    let docstring = quoted.starts_with('"') && quoted.chars().all(|c| "rRuUbB\"".contains(c));
    if docstring { end } else { first }
}

/// The top-level class `name`: the offset after its last line, the indentation of its body, and its functions.
struct TestClass {
    end: usize,
    indent: Option<String>,
    tests: Vec<String>,
}

fn test_class(lines: &[CodeLine], name: &str) -> Option<TestClass> {
    let mut found: Option<TestClass> = None;
    let mut inside = false;
    for l in lines.iter().filter(|l| !l.code.trim().is_empty()) {
        let indent = indent_of(&l.code);
        if l.continued {
        } else if indent == 0 {
            inside = declared(&l.code, "class") == Some(name);
            if inside {
                found = Some(TestClass { end: l.next, indent: None, tests: Vec::new() });
            }
        }
        if let Some(class) = found.as_mut().filter(|_| inside) {
            class.end = l.next;
            if !l.continued && indent > 0 {
                class.indent.get_or_insert_with(|| l.code[..indent].to_owned());
                class.tests.extend(declared(&l.code, "def").map(str::to_owned));
            }
        }
    }
    found
}

/// Inserts whole lines at `at`, keeping a file without a final newline intact.
fn insert_lines(text: &mut String, at: usize, lines: &str) {
    if at == text.len() && !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
        text.push_str(lines);
    } else {
        text.insert_str(at, lines);
    }
}

/// The text of the test file after Create Test for `members` of `module`: `existing` (when the file is there) with
/// the import, test classes and functions it lacks added, else a new file. `class` holds the tests of unittest.
pub fn python_test_text(
    (runner, class): (PyRunner, &str),
    module: &str,
    members: &[Member],
    existing: Option<&str>,
) -> String {
    let mut text = existing.unwrap_or("").to_owned();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    let lines = code_lines(&text);
    let statements = import_statements(&lines);
    // Imports: `import unittest`, then `from module import A, f` (an existing one-line import of the module grows).
    let mut imports = String::new();
    if runner == PyRunner::Unittest && !statements.iter().any(|s| s.unittest) {
        imports.push_str("import unittest\n");
    }
    let names: Vec<String> =
        imported(members).into_iter().filter(|n| !statements.iter().any(|s| s.names.contains(n))).collect();
    let own = statements.iter().find(|s| s.simple && s.module.as_deref() == Some(module));
    let grown = own.filter(|_| !names.is_empty()).map(|s| {
        let line = &lines[s.from];
        (line.start + line.code.trim_end().len(), format!(", {}", names.join(", ")))
    });
    if grown.is_none() && !names.is_empty() {
        if !imports.is_empty() {
            imports.push('\n');
        }
        imports.push_str(&format!("from {module} import {}\n", names.join(", ")));
    }
    if !imports.is_empty() {
        // After the file's own imports, else below its leading comments and docstring.
        let (at, before, after) = match statements.last() {
            Some(last) => (lines[last.to].next, "", ""),
            None => {
                let line = header_end(&lines);
                let at = lines.get(line).map_or(text.len(), |l| l.start);
                let header = !text[..at].trim().is_empty();
                let spaced = text[..at].ends_with("\n\n");
                let code = !text[at..].trim().is_empty();
                (at, if header && !spaced { "\n" } else { "" }, if code { "\n\n" } else { "" })
            }
        };
        insert_lines(&mut text, at, &format!("{before}{imports}{after}"));
    }
    // The import that grows is above the ones added.
    if let Some((at, more)) = grown {
        text.insert_str(at, &more);
    }
    for (class, fresh) in groups(runner, class, members, &code_lines(&text)) {
        let own = class.as_deref().and_then(|c| test_class(&code_lines(&text), c));
        match class {
            Some(class) => {
                // The class's own indentation (tabs, two spaces).
                let indent = own.as_ref().and_then(|c| c.indent.clone()).unwrap_or_else(|| "    ".into());
                let body: String = fresh.iter().map(|f| stub(runner, f, true, &indent)).collect::<Vec<_>>().join("\n");
                match own {
                    Some(own) => insert_lines(&mut text, own.end, &format!("\n{body}")),
                    None => {
                        let base = if runner == PyRunner::Unittest { "(unittest.TestCase)" } else { "" };
                        push_block(&mut text, &format!("class {class}{base}:\n{body}"));
                    }
                }
            }
            None => {
                for f in fresh {
                    push_block(&mut text, &stub(runner, &f, false, ""));
                }
            }
        }
    }
    text
}

/// Adds a top-level block two blank lines after what is there.
fn push_block(text: &mut String, block: &str) {
    let trimmed = text.trim_end_matches('\n').len();
    text.truncate(trimmed);
    if !text.is_empty() {
        text.push_str("\n\n\n");
    }
    text.push_str(block);
}

// --- the dialog --------------------------------------------------------------------------------------------------

/// What the dialog collects.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewTest {
    pub file: PathBuf,
    pub runner: PyRunner,
    /// The class of unittest's tests.
    pub class: String,
    pub members: Vec<Member>,
}

pub enum CreateTestEvent {
    Close,
    Create(NewTest),
}

impl EventEmitter<CreateTestEvent> for CreateTestDialog {}

/// Create Test for a Python module: the test file it goes to, the framework, and the functions and methods to write
/// tests for.
pub struct CreateTestDialog {
    pub directory: Entity<InputState>,
    pub file: Entity<InputState>,
    pub class: Entity<InputState>,
    pub runner: PyRunner,
    pub members: Vec<Member>,
    pub checked: Vec<bool>,
    pub selected: usize,
    focus: FocusHandle,
}

const RUNNERS: [(PyRunner, &str); 2] = [(PyRunner::Pytest, "pytest"), (PyRunner::Unittest, "unittest")];

fn is_identifier(name: &str) -> bool {
    const KEYWORDS: &str = " False None True and as assert async await break class continue def del elif else except \
        finally for from global if import in is lambda nonlocal not or pass raise return try while with yield ";
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c == '_' || c.is_alphanumeric())
        && !KEYWORDS.split_whitespace().any(|k| k == name)
}

impl CreateTestDialog {
    pub fn new(
        test: &Path,
        class: String,
        runner: PyRunner,
        members: Vec<Member>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = |value: String| {
            let state = cx.new(|cx| InputState::new(window, cx).default_value(value));
            cx.subscribe(&state, |this: &mut Self, _, event: &InputEvent, cx| match event {
                InputEvent::PressEnter { .. } => this.submit(cx),
                _ => cx.notify(),
            })
            .detach();
            state
        };
        let name = |part: Option<&std::ffi::OsStr>| part.unwrap_or_default().to_string_lossy().into_owned();
        Self {
            directory: input(name(test.parent().map(Path::as_os_str))),
            file: input(name(test.file_name())),
            class: input(class),
            runner,
            checked: vec![false; members.len()],
            members,
            selected: 0,
            focus: cx.focus_handle(),
        }
    }

    fn value(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().trim().to_owned()
    }

    /// Why the test can't be created with these values.
    pub fn problem(&self, cx: &App) -> Option<&'static str> {
        let (directory, file) = (Self::value(&self.directory, cx), Self::value(&self.file, cx));
        if directory.is_empty() {
            Some("Enter a target directory")
        } else if !ide_core::host_path::is_absolute_anywhere(&directory) {
            Some("Enter an absolute target directory")
        } else if file.is_empty() {
            Some("Enter a test file name")
        } else if file.contains(['/', '\\']) {
            Some("The test file name must not contain a path")
        } else if !file.ends_with(".py") {
            Some("The test file name must end with .py")
        } else if self.runner == PyRunner::Unittest && !is_identifier(&Self::value(&self.class, cx)) {
            Some("Test class name is not a valid identifier")
        } else {
            None
        }
    }

    pub fn set_runner(&mut self, runner: PyRunner, cx: &mut Context<Self>) {
        self.runner = runner;
        cx.notify();
    }

    fn ready(&self, cx: &App) -> bool {
        self.problem(cx).is_none() && (self.members.is_empty() || self.checked.iter().any(|c| *c))
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub fn chosen(&self) -> Vec<Member> {
        self.members.iter().zip(&self.checked).filter(|(_, c)| **c).map(|(m, _)| m.clone()).collect()
    }

    pub fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(c) = self.checked.get_mut(i) {
            *c = !*c;
            self.selected = i;
            cx.notify();
        }
    }

    pub fn set_all(&mut self, on: bool, cx: &mut Context<Self>) {
        self.checked.iter_mut().for_each(|c| *c = on);
        cx.notify();
    }

    /// OK: the chosen members, or an empty test module when the module has none.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if self.ready(cx) {
            cx.emit(CreateTestEvent::Create(NewTest {
                file: Path::new(&Self::value(&self.directory, cx)).join(Self::value(&self.file, cx)),
                runner: self.runner,
                class: Self::value(&self.class, cx),
                members: self.chosen(),
            }));
        }
    }

    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The fields keep their own keys.
        if !self.focus.is_focused(window) {
            return;
        }
        let n = self.members.len();
        match e.keystroke.key.as_str() {
            "down" if n > 0 => self.selected = (self.selected + 1).min(n - 1),
            "up" => self.selected = self.selected.saturating_sub(1),
            "space" => return self.toggle(self.selected, cx),
            "enter" => return self.submit(cx),
            "a" if e.keystroke.modifiers.secondary(cx) => {
                let all = self.checked.iter().all(|c| *c);
                return self.set_all(!all, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }
}

impl Render for CreateTestDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let text = |source: &'static str| crate::locale::text(source);
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(130.)).flex_none().text_color(p.fg_muted).child(text(label)))
                .child(div().flex_1().min_w_0().child(control))
        };
        let input = |state: &Entity<InputState>| Input::new(state).small();
        let (view, current) = (cx.weak_entity(), self.runner);
        let runner = Button::new("create-test-framework")
            .debug_selector(|| "create-test-framework".into())
            .label(RUNNERS.iter().find(|r| r.0 == current).map_or("", |r| r.1))
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (runner, label) in RUNNERS {
                    let view = view.clone();
                    menu = menu.item(PopupMenuItem::new(label).checked(runner == current).on_click(move |_, _, cx| {
                        view.update(cx, |this, cx| this.set_runner(runner, cx)).ok();
                    }));
                }
                menu
            });
        let all = !self.checked.is_empty() && self.checked.iter().all(|c| *c);
        let rows: Vec<AnyElement> = self
            .members
            .iter()
            .enumerate()
            .map(|(i, m)| {
                div()
                    .id(("create-test-member", i))
                    .debug_selector(move || format!("create-test-member-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(metrics::control_radius())
                    .when(i == self.selected, |r| r.bg(p.selected))
                    .cursor_pointer()
                    .child(Checkbox::new(("create-test-box", i)).checked(self.checked[i]))
                    .child(div().min_w_0().truncate().child(m.label()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(i, cx)))
                    .into_any_element()
            })
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(row("Target directory", input(&self.directory).into_any_element()))
            .child(row("Test file name", input(&self.file).into_any_element()))
            .child(row("Test framework", runner.into_any_element()))
            .when(current == PyRunner::Unittest, |d| {
                d.child(row("Test class name", input(&self.class).into_any_element()))
            })
            .when_some(self.problem(cx), |d, problem| {
                d.child(
                    div()
                        .debug_selector(|| "create-test-problem".into())
                        .text_size(metrics::fs_small())
                        .text_color(p.danger)
                        .child(text(problem)),
                )
            })
            .when(self.members.is_empty(), |d| d.child(dialog::hint("The module has no functions or methods.", cx)))
            .when(!self.members.is_empty(), |d| {
                d.child(
                    div()
                        .id("create-test-all")
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .cursor_pointer()
                        .child(Checkbox::new("create-test-all-box").checked(all))
                        .child("Select all")
                        .on_click(cx.listener(move |this, _, _, cx| this.set_all(!all, cx))),
                )
                .child(
                    div()
                        .id("create-test-members")
                        .max_h(px(320.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(p.border)
                        .rounded(metrics::control_radius())
                        .p_1()
                        .children(rows),
                )
            });
        let ready = self.ready(cx);
        let buttons = vec![
            Button::new("create-test-cancel")
                .small()
                .label("Cancel")
                .on_click(cx.listener(|_, _, _, cx| cx.emit(CreateTestEvent::Close)))
                .into_any_element(),
            Button::new("create-test-ok")
                .small()
                .primary()
                .label("OK")
                .disabled(!ready)
                .on_click(cx.listener(|this, _, _, cx| this.submit(cx)))
                .into_any_element(),
        ];
        let weak = cx.entity().downgrade();
        dialog::modal(
            "create-test",
            "Create Test",
            px(480.),
            &self.focus,
            div().on_key_down(cx.listener(Self::on_key)).child(body),
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(CreateTestEvent::Close)).ok();
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const MODELS: &str = "from dataclasses import dataclass\n\n\nclass Priority:\n    LOW = 1\n\n\n@dataclass\nclass Task:\n    title: str\n\n    def is_overdue(self, today) -> bool:\n        return False\n\n\nclass TaskList:\n    def __init__(self) -> None:\n        self._tasks = []\n\n    def add(self, title: str) -> Task:\n        def inner():\n            pass\n        return Task(title)\n\n    async def pending(self):\n        return []\n\n    def _hidden(self):\n        pass\n\n\ndef parse(text):\n    return text\n\n\ndef _private():\n    pass\n";

    fn member(class: Option<&str>, name: &str) -> Member {
        Member { class: class.map(str::to_owned), name: name.to_owned() }
    }

    #[test]
    fn python_members_are_public_functions_and_methods() {
        let labels: Vec<String> = python_members(MODELS).iter().map(Member::label).collect();
        assert_eq!(labels, ["Task.is_overdue", "TaskList.add", "TaskList.pending", "parse"]);
    }

    #[test]
    fn a_pytest_test_for_a_method_imports_its_class() {
        let text = python_test_text((PyRunner::Pytest, ""), "tasks.models", &[member(Some("TaskList"), "add")], None);
        assert_eq!(
            text,
            "from tasks.models import TaskList\n\n\nclass TestTaskList:\n    def test_add(self):\n        assert False\n"
        );
        let more = python_test_text(
            (PyRunner::Pytest, ""),
            "tasks.models",
            &[member(Some("TaskList"), "add"), member(Some("TaskList"), "pending"), member(None, "parse")],
            Some(&text),
        );
        assert_eq!(
            more,
            "from tasks.models import TaskList, parse\n\n\nclass TestTaskList:\n    def test_add(self):\n        assert False\n\n    def test_pending(self):\n        assert False\n\n\ndef test_parse():\n    assert False\n"
        );
    }

    #[test]
    fn an_existing_test_file_keeps_its_imports_and_tests() {
        let existing =
            "import os\n\nimport pytest\n\nfrom tasks import TaskList\n\n\ndef test_old():\n    assert TaskList()\n";
        let text = python_test_text((PyRunner::Pytest, ""), "tasks.models", &[member(None, "parse")], Some(existing));
        assert_eq!(
            text,
            "import os\n\nimport pytest\n\nfrom tasks import TaskList\nfrom tasks.models import parse\n\n\ndef test_old():\n    assert TaskList()\n\n\ndef test_parse():\n    assert False\n"
        );
    }

    #[test]
    fn strings_comments_and_imports_of_every_shape_keep_the_test_file_valid() {
        let add = |existing: &str| python_test_text((PyRunner::Pytest, ""), "m", &[member(None, "g")], Some(existing));
        let end = "\n\n\ndef test_g():\n    assert False\n";
        for (existing, imports) in [
            ("from m import *\n", "from m import *\nfrom m import g\n"),
            ("from m import f; import os\n", "from m import f; import os\nfrom m import g\n"),
            ("from m import f  # noqa\n", "from m import f, g  # noqa\n"),
            ("from m import (\n    f,\n)\n", "from m import (\n    f,\n)\nfrom m import g\n"),
            ("from m import f, \\\n    h\n", "from m import f, \\\n    h\nfrom m import g\n"),
            ("from m import f as g\n", "from m import f as g\n"),
            (
                "#!/usr/bin/env python\n\"\"\"Tests.\n\nimport nothing\n\"\"\"\n",
                "#!/usr/bin/env python\n\"\"\"Tests.\n\nimport nothing\n\"\"\"\n\nfrom m import g\n",
            ),
        ] {
            assert_eq!(add(existing), format!("{}{end}", imports.trim_end_matches('\n')), "{existing}");
        }
        // A `def` in a string is no test, and a string at the margin does not end the class.
        let doc = "from m import g\n\nTEXT = \"\"\"\ndef test_g(): pass\n\"\"\"\n";
        assert_eq!(add(doc), format!("{}{end}", doc.trim_end()));
        let class = "from m import A\n\n\nclass TestA:\n  X = \"\"\"\nmargin\n\"\"\"\n\n  def test_old(self):\n    pass\n\n\nY = 1\n";
        let text = python_test_text((PyRunner::Pytest, ""), "m", &[member(Some("A"), "f")], Some(class));
        assert_eq!(text, class.replace("    pass\n", "    pass\n\n  def test_f(self):\n    assert False\n"));
    }

    #[test]
    fn a_test_of_another_class_does_not_count_as_existing() {
        let existing = "class TestTaskList:\n    def test_add(self):\n        pass\n";
        let members = [member(Some("TaskList"), "add"), member(Some("Other"), "add")];
        let text = python_test_text((PyRunner::Pytest, ""), "tasks.models", &members, Some(existing));
        assert_eq!(text.matches("def test_add(").count(), 2, "{text}");
        assert!(text.contains("class TestOther"), "{text}");
    }

    #[test]
    fn unittest_stubs_are_test_cases() {
        let text = python_test_text(
            (PyRunner::Unittest, "TestModels"),
            "tasks.models",
            &[member(Some("TaskList"), "add"), member(None, "parse")],
            None,
        );
        assert_eq!(
            text,
            "import unittest\n\nfrom tasks.models import TaskList, parse\n\n\nclass TestModels(unittest.TestCase):\n    def test_add(self):\n        self.fail()\n\n    def test_parse(self):\n        self.fail()\n"
        );
    }

    #[test]
    fn one_unittest_class_tells_methods_of_the_same_name_apart() {
        let members = [member(Some("A"), "run"), member(Some("B"), "run"), member(None, "run"), member(None, "go")];
        let add = |old: Option<&str>| python_test_text((PyRunner::Unittest, "T"), "m", &members, old);
        let new = add(None);
        for name in ["test_A_run", "test_B_run", "test_run", "test_go"] {
            assert_eq!(new.matches(&format!("def {name}(self)")).count(), 1, "{name}: {new}");
        }
        assert_eq!(add(Some(&new)), new, "nothing is written twice");
    }

    #[test]
    fn only_a_class_that_is_no_test_case_is_in_the_way() {
        let conflict = |text: &str| python_class_conflict(text, "T");
        for text in [
            "",
            "class Other:\n    pass\n",
            "import unittest\nclass T(unittest.TestCase):\n    pass\n",
            "from unittest import TestCase as Case\nclass T(\n    Case,\n):\n    pass\n",
            "class Base(TestCase):\n    pass\nclass T(Mixin, Base):\n    pass\n",
        ] {
            assert!(!conflict(text), "{text}");
        }
        for text in ["class T:\n    pass\n", "class T(Mixin):\n    pass\n", "class T(metaclass=TestCase):\n    pass\n"]
        {
            assert!(conflict(text), "{text}");
        }
    }

    #[test]
    fn python_tests_go_to_the_tests_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("src/tasks/db")).unwrap();
        std::fs::write(root.join("src/tasks/__init__.py"), "").unwrap();
        std::fs::write(root.join("src/tasks/db/__init__.py"), "").unwrap();
        assert_eq!(python_module(&root.join("src/tasks/models.py")), "tasks.models");
        assert_eq!(python_module(&root.join("src/tasks/db/conn.py")), "tasks.db.conn");
        assert_eq!(python_module(&root.join("script.py")), "script");
        assert_eq!(python_test_dir(root, &root.join("src/tasks/models.py")), root.join("tests"));
        assert_eq!(python_test_dir(root, &root.join("src/tasks/db/conn.py")), root.join("tests/db"));
        std::fs::create_dir(root.join("test")).unwrap();
        assert_eq!(python_test_dir(root, &root.join("app.py")), root.join("test"));
    }

    #[test]
    fn ruby_tests_mirror_lib_and_app() {
        let root = Path::new("/p");
        let book = root.join("lib/shelf/book.rb");
        assert_eq!(ruby_test_dir(root, &book, RubyFramework::Rspec), root.join("spec/shelf"));
        assert_eq!(ruby_test_dir(root, &book, RubyFramework::Minitest), root.join("test/shelf"));
        assert_eq!(
            ruby_test_dir(root, &root.join("app/models/user.rb"), RubyFramework::Rspec),
            root.join("spec/models")
        );
        assert_eq!(RubyFramework::Minitest.test_name("book"), "book_test.rb");
        assert_eq!(ruby_class("module Shelf\n  class Book < Base\n  end\nend\n", "book"), "Shelf::Book");
        assert_eq!(ruby_class("module A\nend\nclass B\nend\n", "b"), "B");
        assert_eq!(ruby_class("puts 1\n", "order_item"), "OrderItem");
    }

    #[test]
    fn ruby_skeletons_load_the_helper_or_the_subject() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let subject = root.join("lib/shelf/book.rb");
        let spec = root.join("spec/shelf/book_spec.rb");
        let text = ruby_test_text(RubyFramework::Rspec, root, &subject, &spec, "Shelf::Book");
        assert_eq!(
            text,
            "# frozen_string_literal: true\n\nrequire_relative \"../../lib/shelf/book\"\n\nRSpec.describe Shelf::Book do\n  it \"works\" do\n    pending \"Not implemented\"\n  end\nend\n"
        );
        std::fs::create_dir_all(root.join("test")).unwrap();
        std::fs::write(root.join("test/test_helper.rb"), "").unwrap();
        let test = ruby_test_text(
            RubyFramework::Minitest,
            root,
            &subject,
            &root.join("test/shelf/book_test.rb"),
            "Shelf::Book",
        );
        assert!(test.contains("require \"test_helper\"\n\nclass BookTest < Minitest::Test\n"), "{test}");
    }
}
