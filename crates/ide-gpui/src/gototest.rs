//! Navigate › Test / Test Subject (⇧⌘T) and Create Test, as the web's `gotoTest.ts` and `testNaming.ts`: from a file to its
//! tests and back by the naming conventions of each language (`FooTest.kt`, `foo_test.go`, Rust `tests/foo.rs` and the
//! file's own `#[cfg(test)]` module) and the project's source and test roots. One match opens; several, or none, show a
//! chooser whose last row creates a test from a template.

use crate::headersource::{HEADERS, SOURCES};
use crate::prompt::Level;
use crate::quick::{Item, ItemRun};
use crate::testcreate;
use crate::workspace::Workspace;
use gpui_kit::*;
use ide_core::Pos;
use ide_host::ops;
use ide_workspace::roots::{RootKind, SourceFolder};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

actions!(navigate, [GotoTest, CreateTest]);

const JVM: &[&str] = &["java", "kt", "kts", "scala", "groovy", "cs", "fs", "vb", "swift", "php"];
const JS: &[&str] = &["js", "jsx", "ts", "tsx", "cjs", "cts", "mjs", "mts"];
const JS_OTHER: [&str; 6] = ["ts", "tsx", "js", "jsx", "mts", "mjs"];

fn is_c(ext: &str) -> bool {
    HEADERS.contains(&ext) || SOURCES.contains(&ext)
}

/// `stem` and the extension with its dot (`.kt`), split at the last dot.
pub fn split_name(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
        _ => (name, ""),
    }
}

fn ext_of(name: &str) -> &str {
    split_name(name).1.trim_start_matches('.')
}

fn upper_after_test(stem: &str) -> bool {
    stem.strip_prefix("Test")
        .and_then(|r| r.chars().next())
        .is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Whether `name` looks like a test by name alone.
pub fn is_test_name(name: &str) -> bool {
    let (stem, ext) = split_name(name);
    let inner = split_name(stem).1;
    let e = ext.trim_start_matches('.');
    if matches!(inner, ".test" | ".spec") && JS.contains(&e) {
        return true;
    }
    match e {
        "go" | "dart" | "exs" => stem.ends_with("_test"),
        "py" => stem.starts_with("test_") || stem.ends_with("_test") || stem == "conftest",
        "rb" => {
            stem.ends_with("_spec") || stem.ends_with("_test") || (stem.starts_with("test_") && stem != "test_helper")
        }
        _ if JVM.contains(&e) => {
            upper_after_test(stem)
                || ((stem.ends_with("Test") || stem.ends_with("Tests")) && stem != "Test" && stem != "Tests")
        }
        _ if is_c(e) => stem.starts_with("test_") || stem.ends_with("_test") || stem.ends_with("_unittest"),
        _ => false,
    }
}

fn c_test_names(stem: &str, ext: &str) -> Vec<String> {
    vec![format!("{stem}_test{ext}"), format!("test_{stem}{ext}"), format!("{stem}_unittest{ext}")]
}

/// `names` with each of `exts` other than their own extension.
fn with_exts(names: &[String], exts: &[&str]) -> Vec<String> {
    let all = exts.iter().flat_map(|ext| names.iter().map(move |n| format!("{}.{ext}", split_name(n).0)));
    all.filter(|n| !names.contains(n)).collect()
}

/// Names to try, group by group, when no file has one of [`test_names_for`]: tests with another extension.
pub fn fallback_test_names(name: &str) -> Vec<Vec<String>> {
    let (stem, ext) = split_name(name);
    match ext.trim_start_matches('.') {
        e if JS.contains(&e) => vec![with_exts(&test_names_for(name), &JS_OTHER)],
        e if HEADERS.contains(&e) => vec![c_test_names(stem, ext)],
        e if SOURCES.contains(&e) => vec![with_exts(&test_names_for(name), SOURCES)],
        _ => Vec::new(),
    }
}

/// Names to try, group by group, when no file has one of [`subject_names_for`]: subjects with another extension.
pub fn fallback_subject_names(name: &str) -> Vec<Vec<String>> {
    let names = subject_names_for(name);
    match ext_of(name) {
        _ if names.is_empty() => Vec::new(),
        e if JS.contains(&e) => vec![with_exts(&names[..1], &["cts", "cjs"])],
        // The source file rather than its header, which is the subject of header-only code.
        e if is_c(e) => vec![with_exts(&names, SOURCES), with_exts(&names, HEADERS)],
        _ => Vec::new(),
    }
}

/// File names a test of `name` may have, most conventional first.
pub fn test_names_for(name: &str) -> Vec<String> {
    let (stem, ext) = split_name(name);
    let e = ext.trim_start_matches('.');
    match e {
        _ if JS.contains(&e) => vec![format!("{stem}.test{ext}"), format!("{stem}.spec{ext}")],
        "go" | "dart" => vec![format!("{stem}_test{ext}")],
        // ExUnit runs `.exs` scripts, whatever the module's own extension.
        "ex" | "exs" => vec![format!("{stem}_test.exs")],
        "py" => vec![format!("test_{stem}.py"), format!("{stem}_test.py")],
        "rb" => vec![format!("{stem}_spec.rb"), format!("{stem}_test.rb"), format!("test_{stem}.rb")],
        "rs" => vec![format!("{stem}.rs"), format!("{stem}_test.rs"), format!("{stem}_tests.rs")],
        _ if JVM.contains(&e) => vec![
            format!("{stem}Test{ext}"),
            format!("{stem}Tests{ext}"),
            format!("Test{stem}{ext}"),
            format!("{stem}IT{ext}"),
            format!("{stem}Spec{ext}"),
        ],
        // A header's tests are source files; `.cpp` first, for a new one.
        _ if HEADERS.contains(&e) => {
            let mut names = with_exts(&c_test_names(stem, ext), &["cpp"]);
            names.extend(with_exts(&c_test_names(stem, ".cpp"), SOURCES));
            names
        }
        _ if is_c(e) => c_test_names(stem, ext),
        _ => vec![format!("{stem}_test{ext}"), format!("test_{stem}{ext}")],
    }
}

/// File names the subject of the test `name` may have.
pub fn subject_names_for(name: &str) -> Vec<String> {
    let (stem, ext) = split_name(name);
    let (base, inner) = split_name(stem);
    let e = ext.trim_start_matches('.');
    let mut out: Vec<String> = Vec::new();
    let mut push = |s: String| {
        if !out.contains(&s) {
            out.push(s);
        }
    };
    if JS.contains(&e) && matches!(inner, ".test" | ".spec") {
        push(format!("{base}{ext}"));
        for x in JS_OTHER {
            push(format!("{base}.{x}"));
        }
        return out;
    }
    if matches!(e, "dart" | "ex" | "exs") {
        let base = stem.strip_suffix("_test").filter(|s| !s.is_empty());
        return match (base, e) {
            (None, _) => Vec::new(),
            (Some(base), "dart") => vec![format!("{base}.dart")],
            (Some(base), _) => vec![format!("{base}.ex"), format!("{base}.exs")],
        };
    }
    if matches!(e, "go" | "py" | "rb" | "rs") || is_c(e) {
        for suffix in ["_test", "_tests", "_spec", "_unittest"] {
            if let Some(s) = stem.strip_suffix(suffix).filter(|s| !s.is_empty()) {
                push(format!("{s}{ext}"));
            }
        }
        if let Some(s) = stem.strip_prefix("test_").filter(|s| !s.is_empty()) {
            push(format!("{s}{ext}"));
        }
        if e == "rs" {
            push(format!("{stem}{ext}"));
        }
        if !is_c(e) {
            return out;
        }
    }
    for suffix in ["Tests", "Test", "IT", "Spec"] {
        if let Some(s) = stem.strip_suffix(suffix).filter(|s| !s.is_empty()) {
            push(format!("{s}{ext}"));
        }
    }
    if upper_after_test(stem) {
        push(format!("{}{ext}", &stem[4..]));
    }
    out
}

/// The name a new test of `name` gets.
pub fn new_test_name(name: &str) -> String {
    test_names_for(name).remove(0)
}

fn rel(root: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(root).ok().map(|p| p.to_string_lossy().replace('\\', "/"))
}

fn inside(dir: &str, rel: &str) -> bool {
    dir.is_empty() || rel == dir || rel.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// The innermost source or test root holding `rel`.
fn root_of<'a>(rel: &str, roots: &'a [SourceFolder]) -> Option<&'a SourceFolder> {
    roots
        .iter()
        .filter(|r| matches!(r.kind, RootKind::Source | RootKind::Test) && inside(&r.path, rel))
        .max_by_key(|r| r.path.len())
}

fn is_rust_integration_test(rel: &str) -> bool {
    let (dir, file) = rel.rsplit_once('/').unwrap_or(("", rel));
    file.ends_with(".rs") && (dir == "tests" || dir.ends_with("/tests"))
}

/// Whether `path` is on the test side: under a test root (or `src/test/` of the Gradle and Maven layout), named like a
/// test, or a Rust integration test.
pub fn is_test_side(root: &Path, path: &Path, roots: &[SourceFolder]) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(rel) = rel(root, path) else { return is_test_name(&name) };
    let by_root = match root_of(&rel, roots) {
        Some(r) => r.kind == RootKind::Test,
        None => rel.starts_with("src/test/") || rel.contains("/src/test/"),
    };
    by_root || is_test_name(&name) || is_rust_integration_test(&rel)
}

fn below_root(root: &Path, roots: &[SourceFolder], path: &Path) -> Option<String> {
    let rel = rel(root, path)?;
    match root_of(&rel, roots) {
        Some(r) if !r.path.is_empty() => Some(rel[r.path.len() + 1..].to_owned()),
        _ => Some(rel),
    }
}

fn shared_prefix(a: &Path, b: &Path) -> usize {
    a.components().zip(b.components()).take_while(|(x, y)| x == y).count()
}

/// Candidates for `from`, best first: the mirrored package (same folder below its root), then the closest in the tree.
pub fn rank(root: &Path, roots: &[SourceFolder], from: &Path, mut candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let dir_below =
        |p: &Path| below_root(root, roots, p).map(|r| r.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_owned()));
    let own = dir_below(from);
    let score = |p: &Path| (usize::from(own.is_some() && dir_below(p) == own) * 1000) + shared_prefix(from, p);
    candidates.sort_by(|a, b| score(b).cmp(&score(a)).then_with(|| a.cmp(b)));
    candidates.dedup();
    candidates
}

/// Where Create Test puts the test of `path`: the mirrored package under the closest test root, else next to the file.
pub fn test_directory_for(root: &Path, path: &Path, roots: &[SourceFolder]) -> PathBuf {
    match path.extension().and_then(|e| e.to_str()) {
        Some("py") => {
            let project = testcreate::project_of(root, path, testcreate::PYTHON_MARKERS);
            return testcreate::python_test_dir(&project, path);
        }
        Some("rb") => {
            let project = testcreate::project_of(root, path, testcreate::RUBY_MARKERS);
            return testcreate::ruby_test_dir(&project, path, testcreate::RubyFramework::of(&project));
        }
        _ => {}
    }
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let Some(rel) = rel(root, path) else { return dir };
    let own = root_of(&rel, roots);
    let tests: Vec<&SourceFolder> = roots.iter().filter(|r| r.kind == RootKind::Test).collect();
    let mirrored = |own_root: &str, test_root: &str| {
        let rel_dir = rel.rsplit_once('/').map_or("", |(d, _)| d);
        let below = if own_root.is_empty() {
            rel_dir
        } else {
            rel_dir.strip_prefix(own_root).unwrap_or("").trim_start_matches('/')
        };
        let base = if test_root.is_empty() { root.to_path_buf() } else { root.join(test_root) };
        if below.is_empty() { base } else { base.join(below) }
    };
    // Only a test root of the same module (a shared path prefix), the same language first.
    let best = own.filter(|o| o.kind == RootKind::Source).and_then(|own| {
        let common = |t: &SourceFolder| own.path.split('/').zip(t.path.split('/')).take_while(|(a, b)| a == b).count();
        let lang = |p: &str| p.rsplit('/').next().map(str::to_owned);
        tests
            .iter()
            .filter(|t| common(t) > 0)
            .max_by_key(|t| (common(t), lang(&t.path) == lang(&own.path)))
            .map(|t| (own, *t))
    });
    match best {
        Some((own, best)) => mirrored(&own.path, &best.path),
        // Without detected roots the Gradle and Maven layout stands in: `src/main/<lang>` → `src/test/<lang>`.
        _ if rel.contains("/src/main/") || rel.starts_with("src/main/") => {
            let swapped = rel.replacen("src/main/", "src/test/", 1);
            root.join(swapped).parent().map(Path::to_path_buf).unwrap_or(dir)
        }
        _ => dir,
    }
}

/// The line of the `#[cfg(test)]` module of a Rust file.
pub fn rust_test_module_line(text: &str) -> Option<u32> {
    let lines: Vec<&str> = text.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        if l.trim() == "#[cfg(test)]" {
            let next = lines[i + 1..].iter().find(|l| !l.trim().is_empty() && !l.trim().starts_with("#["))?;
            let t = next.trim().trim_start_matches("pub(crate) ").trim_start_matches("pub ");
            if t.starts_with("mod ") {
                return Some(i as u32);
            }
        }
    }
    None
}

/// The text of a new test `name` (`FooTest.kt`) of `subject` (`Foo.kt`) in package `package` (JVM languages).
pub fn template(name: &str, subject: &str, package: &str) -> String {
    let (stem, ext) = split_name(name);
    let (subject_stem, _) = split_name(subject);
    let pkg = |semi: bool| {
        if package.is_empty() { String::new() } else { format!("package {package}{}\n\n", if semi { ";" } else { "" }) }
    };
    match ext {
        ".kt" => format!(
            "{}import org.junit.jupiter.api.Test\n\nclass {stem} {{\n\n    @Test\n    fun test{subject_stem}() {{\n    }}\n}}\n",
            pkg(false)
        ),
        ".java" => format!(
            "{}import org.junit.jupiter.api.Test;\n\nclass {stem} {{\n\n    @Test\n    void test{subject_stem}() {{\n    }}\n}}\n",
            pkg(true)
        ),
        ".go" => {
            let func: String = subject_stem
                .split('_')
                .map(|w| {
                    let mut ch = w.chars();
                    ch.next().map(|f| f.to_uppercase().collect::<String>() + ch.as_str()).unwrap_or_default()
                })
                .collect();
            format!("package {package}\n\nimport \"testing\"\n\nfunc Test{func}(t *testing.T) {{\n}}\n")
        }
        ".rs" => format!("use super::*;\n\n#[test]\nfn {subject_stem}_works() {{\n}}\n"),
        _ => String::new(),
    }
}

/// Whether `dir` is in a Kotlin Multiplatform test source set that does not run on the JVM (`src/commonTest`,
/// `src/iosTest`, …): its tests use `kotlin.test`, JUnit is not there.
fn multiplatform_test(dir: &Path) -> bool {
    let parts: Vec<String> = dir.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let Some(at) = parts.iter().rposition(|p| p == "src") else { return false };
    parts.get(at + 1).is_some_and(|set| {
        set.len() > 4 && set.ends_with("Test") && !["jvm", "android", "desktop"].iter().any(|j| set.starts_with(j))
    })
}

/// The package a Go file declares (`package foo`), for its test.
pub fn go_package(text: &str) -> Option<String> {
    text.lines()
        .find_map(|l| l.trim().strip_prefix("package ").map(|p| p.split_whitespace().next().unwrap_or("").to_owned()))
}

/// The Rust test module added at the end of a file: `#[cfg(test)] mod tests { use super::*; ... }`.
pub fn rust_test_module() -> &'static str {
    "\n#[cfg(test)]\nmod tests {\n    use super::*;\n\n    #[test]\n    fn it_works() {\n    }\n}\n"
}

/// What Go to Test offers for `path`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Open(PathBuf, Option<Pos>),
    /// Create New Test: the file to write and its text.
    Create(PathBuf, String),
    /// Add a `#[cfg(test)]` module to the Rust file itself.
    CreateRustModule(PathBuf),
    /// Tests for chosen functions and methods of the Python module `subject`, in `test` (created or extended).
    CreatePython {
        subject: PathBuf,
        test: PathBuf,
    },
}

/// The test side of `path` (its tests, or its subjects when it is a test) among `found`, the project files with the
/// candidate names; and the Create choice where one applies.
pub fn choices(
    root: &Path,
    roots: &[SourceFolder],
    path: &Path,
    text: &str,
    found: Vec<PathBuf>,
) -> (bool, Vec<Choice>) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let found: Vec<PathBuf> = found.into_iter().filter(|p| p != path).collect();
    if is_test_side(root, path, roots) && !(name.ends_with(".rs") && rust_test_module_line(text).is_some()) {
        let subjects: Vec<PathBuf> = found.into_iter().filter(|p| !is_test_side(root, p, roots)).collect();
        return (true, rank(root, roots, path, subjects).into_iter().map(|p| Choice::Open(p, None)).collect());
    }
    let tests: Vec<PathBuf> = found.into_iter().filter(|p| is_test_side(root, p, roots)).collect();
    let mut out: Vec<Choice> = Vec::new();
    if name.ends_with(".rs")
        && let Some(line) = rust_test_module_line(text)
    {
        out.push(Choice::Open(path.to_path_buf(), Some(Pos::new(line, 0))));
    }
    out.extend(rank(root, roots, path, tests).into_iter().map(|p| Choice::Open(p, None)));
    let create = if name.ends_with(".rs") {
        (rust_test_module_line(text).is_none()).then(|| Choice::CreateRustModule(path.to_path_buf()))
    } else if name.ends_with(".py") {
        let project = testcreate::project_of(root, path, testcreate::PYTHON_MARKERS);
        let test = testcreate::python_test_dir(&project, path).join(new_test_name(&name));
        Some(Choice::CreatePython { subject: path.to_path_buf(), test })
    } else if name.ends_with(".rb") {
        let project = testcreate::project_of(root, path, testcreate::RUBY_MARKERS);
        let framework = testcreate::RubyFramework::of(&project);
        let (stem, _) = split_name(&name);
        let file = testcreate::ruby_test_dir(&project, path, framework).join(framework.test_name(stem));
        let class = testcreate::ruby_class(text, stem);
        (!file.exists())
            .then(|| Choice::Create(file.clone(), testcreate::ruby_test_text(framework, &project, path, &file, &class)))
    } else {
        let test_name = new_test_name(&name);
        let dir = test_directory_for(root, path, roots);
        let file = dir.join(&test_name);
        let package = match ext_of(&name) {
            "go" => go_package(text).unwrap_or_default(),
            _ => {
                let rel_dir = rel(root, &dir).unwrap_or_default();
                crate::newfile::jvm_package(&rel_dir, roots)
            }
        };
        let mut text = template(&test_name, &name, &package);
        if ext_of(&name) == "kt" && multiplatform_test(&dir) {
            text = text.replace("import org.junit.jupiter.api.Test", "import kotlin.test.Test");
        }
        (!file.exists()).then_some(Choice::Create(file, text))
    };
    out.extend(create);
    (false, out)
}

/// The names to look for in the project for `path`: its tests' names, or its subjects' names when it is a test; the
/// further groups are for when no file has a name of the first ([`nearest_group`]).
pub fn names_to_find(root: &Path, roots: &[SourceFolder], path: &Path) -> Vec<Vec<String>> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if is_test_side(root, path, roots) {
        let mut names = subject_names_for(&name);
        if names.is_empty() {
            names.push(name.clone());
        }
        std::iter::once(names).chain(fallback_subject_names(&name)).collect()
    } else {
        std::iter::once(test_names_for(&name)).chain(fallback_test_names(&name)).collect()
    }
}

/// The files on the other side of the first group with one in the folder of `path` or its mirrored package, else of
/// the first group that has any.
pub fn nearest_group(
    root: &Path,
    roots: &[SourceFolder],
    path: &Path,
    mut groups: Vec<Vec<PathBuf>>,
) -> Option<Vec<PathBuf>> {
    let test = is_test_side(root, path, roots);
    for group in &mut groups {
        group.retain(|p| p != path && is_test_side(root, p, roots) != test);
    }
    let package = |p: &Path| below_root(root, roots, p).map(|r| Path::new(&r).parent().map(Path::to_path_buf));
    let own = package(path);
    let near = |p: &PathBuf| p.parent() == path.parent() || own.is_some() && package(p) == own;
    let at = groups.iter().position(|g| g.iter().any(near)).or_else(|| groups.iter().position(|g| !g.is_empty()))?;
    Some(groups.swap_remove(at))
}

/// Navigate › Test (Go to Test / Go to Test Subject), or Create Test with `create`, for the active editor's file.
pub fn run(ws: &mut Workspace, create: bool, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(view) = ws.active_editor(cx) else { return };
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let (path, text, line) = {
        let v = view.read(cx);
        (v.path.clone(), v.text(cx), crate::lsp::pos_at(v.state.read(cx).text(), v.state.read(cx).cursor()).line)
    };
    let task = ws.backend().call(cx, {
        let (root, path, text) = (root.clone(), path.clone(), text.clone());
        move |host, w| async move {
            let roots = ops::project::project_roots(&host, &w).map(|r| r.roots).unwrap_or_default();
            let mut groups: Vec<Vec<PathBuf>> = Vec::new();
            // The conventional places first: the index can lag behind a file made a moment ago.
            let dirs = [path.parent().map(Path::to_path_buf), Some(test_directory_for(&root, &path, &roots))];
            for names in names_to_find(&root, &roots, &path) {
                let mut found: Vec<PathBuf> = Vec::new();
                for name in names {
                    let near = dirs.iter().flatten().map(|d| d.join(&name)).filter(|p| p.is_file());
                    let indexed = ops::nav::find_files_named(&host, &w, name.clone()).await.unwrap_or_default();
                    for p in near.chain(indexed.into_iter().map(|p| p.0)) {
                        if !found.contains(&p) {
                            found.push(p);
                        }
                    }
                }
                groups.push(found);
            }
            let found = nearest_group(&root, &roots, &path, groups).unwrap_or_default();
            // Python: the function or method around the caret has its own test.
            let wanted = (ext_of(&path.to_string_lossy()) == "py")
                .then(|| crate::pytestnav::wanted(&text, line, is_test_side(&root, &path, &roots)))
                .flatten();
            let places: HashMap<PathBuf, Pos> = wanted.map_or_else(HashMap::new, |wanted| {
                let place = |p: &PathBuf| {
                    let text = std::fs::read_to_string(p).ok()?;
                    Some((p.clone(), crate::pytestnav::find(&text, &wanted)?))
                };
                found.iter().filter_map(place).collect()
            });
            Ok((roots, found, places))
        }
    });
    cx.spawn_in(window, async move |this, cx| {
        let Ok((roots, found, places)) = task.await else { return };
        this.update_in(cx, |ws, window, cx| show(ws, &root, &roots, path, &text, found, places, create, window, cx))
            .ok();
    })
    .detach();
}

#[allow(clippy::too_many_arguments)]
fn show(
    ws: &mut Workspace,
    root: &Path,
    roots: &[SourceFolder],
    path: PathBuf,
    text: &str,
    found: Vec<PathBuf>,
    places: HashMap<PathBuf, Pos>,
    create: bool,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = split_name(&name).0.to_owned();
    let (test_side, mut list) = choices(root, roots, &path, text, found);
    for choice in &mut list {
        if let Choice::Open(path, pos @ None) = choice {
            *pos = places.get(path).copied();
        }
    }
    if create {
        if test_side {
            return ws.notify(Level::Info, "This file is a test", cx);
        }
        match list.iter().find(|c| !matches!(c, Choice::Open(..))).or(list.first()) {
            Some(choice) => apply(ws, choice.clone(), window, cx),
            None => ws.notify(Level::Info, "The test already exists", cx),
        }
        return;
    }
    let opens = list.iter().filter(|c| matches!(c, Choice::Open(..))).count();
    if test_side {
        match list.len() {
            0 => ws.notify(Level::Info, "No test subject found", cx),
            1 => apply(ws, list[0].clone(), window, cx),
            n => pick(ws, format!("Choose Test Subject for {stem} ({n} found)"), root, &name, list, window, cx),
        }
        return;
    }
    match (opens, list.len()) {
        (_, 0) => ws.notify(Level::Info, "No test found", cx),
        (1, _) => {
            let first = list.into_iter().find(|c| matches!(c, Choice::Open(..))).expect("one test");
            apply(ws, first, window, cx)
        }
        (n, _) => pick(ws, format!("Choose Test for {stem} ({n} found)"), root, &name, list, window, cx),
    }
}

fn pick(
    ws: &mut Workspace,
    title: String,
    root: &Path,
    name: &str,
    list: Vec<Choice>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let weak = cx.entity().downgrade();
    let items = list
        .into_iter()
        .map(|choice| {
            let (label, detail, path, pos) = match &choice {
                Choice::Open(p, Some(pos)) if p.extension().is_some_and(|e| e == "rs") => {
                    ("mod tests".to_owned(), format!("{name} (#[cfg(test)])"), p.clone(), Some(*pos))
                }
                Choice::Open(p, pos) => {
                    let file = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let dir = p.parent().and_then(|d| rel(root, d)).unwrap_or_default();
                    (file, dir, p.clone(), *pos)
                }
                Choice::Create(p, _) => {
                    ("Create New Test\u{2026}".to_owned(), rel(root, p).unwrap_or_default(), p.clone(), None)
                }
                Choice::CreateRustModule(p) => {
                    ("Create New Test\u{2026}".to_owned(), format!("{name} (#[cfg(test)])"), p.clone(), None)
                }
                Choice::CreatePython { test, .. } => {
                    ("Create New Test\u{2026}".to_owned(), rel(root, test).unwrap_or_default(), test.clone(), None)
                }
            };
            let pinned = !matches!(choice, Choice::Open(..));
            let run = pinned.then(|| {
                let (weak, choice) = (weak.clone(), choice.clone());
                ItemRun::new(move |window, cx| {
                    weak.update(cx, |ws, cx| apply(ws, choice.clone(), window, cx)).ok();
                })
            });
            Item { label, detail, path, pos, find: None, run, pinned }
        })
        .collect();
    ws.quick().update(cx, |q, cx| q.pick(title, items, window, cx));
}

/// Opens a test or subject, writes a new test from its template, or adds the Rust test module to the file.
pub fn apply(ws: &mut Workspace, choice: Choice, window: &mut Window, cx: &mut Context<Workspace>) {
    match choice {
        Choice::Open(path, pos) => ws.open_file(path, pos, window, cx),
        Choice::Create(path, text) => {
            let task = ws.backend().call(cx, {
                let path = path.clone();
                // Only inside the project: a symlinked test folder must not lead the test elsewhere.
                move |host, w| async move {
                    ops::fs::fs_create_project_file(&host, &w, path, ide_core::IpcBytes(text.into_bytes())).await
                }
            });
            cx.spawn_in(window, async move |this, cx| {
                let result = task.await;
                this.update_in(cx, |ws, window, cx| match result {
                    Ok(()) => ws.open_file(path, None, window, cx),
                    Err(e) => ws.notify(Level::Error, format!("Cannot create the test: {}", e.message), cx),
                })
                .ok();
            })
            .detach();
        }
        Choice::CreatePython { subject, test } => create_python(ws, subject, test, window, cx),
        Choice::CreateRustModule(path) => {
            let Some(view) = ws.active_editor(cx).filter(|v| v.read(cx).path == path) else { return };
            let text = view.read(cx).text(cx);
            let module = if text.is_empty() || text.ends_with('\n') {
                rust_test_module().to_owned()
            } else {
                format!("\n{}", rust_test_module())
            };
            let line = rust_test_module_line(&format!("{text}{module}")).unwrap_or(0);
            view.update(cx, |v, cx| v.append_text(module, window, cx));
            ws.open_file(path, Some(Pos::new(line, 0)), window, cx);
        }
    }
}

/// Create Test for a Python module: the dialog picks its functions and methods, then the test file is written (or
/// the open one extended as one undoable edit).
fn create_python(
    ws: &mut Workspace,
    subject: PathBuf,
    test: PathBuf,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let text = match ws.active_editor(cx).filter(|v| v.read(cx).path == subject) {
        Some(view) => view.read(cx).text(cx),
        None => std::fs::read_to_string(&subject).unwrap_or_default(),
    };
    let project = testcreate::project_of(&root, &subject, testcreate::PYTHON_MARKERS);
    let runner = testcreate::PyRunner::of(&crate::python::test_runner(ws.backend()), &project);
    let members = testcreate::python_members(&text);
    let module = testcreate::python_module(&subject);
    let class = testcreate::module_class(&module);
    let dialog = cx.new(|cx| testcreate::CreateTestDialog::new(&test, class, runner, members, window, cx));
    cx.subscribe_in(&dialog, window, move |ws, _, event: &testcreate::CreateTestEvent, window, cx| {
        ws.close_dialog(window, cx);
        if let testcreate::CreateTestEvent::Create(new) = event {
            write_python_test(ws, &module, new.clone(), window, cx);
        }
    })
    .detach();
    let focus = dialog.read(cx).focus_handle();
    ws.show_dialog(dialog.into(), Some(focus), window, cx);
}

/// The single edit that turns `old` into `new`: the byte range of `old` that changes and its replacement.
pub fn change(old: &str, new: &str) -> (std::ops::Range<usize>, String) {
    let prefix = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    let prefix = (0..=prefix).rev().find(|&i| old.is_char_boundary(i) && new.is_char_boundary(i)).unwrap_or(0);
    let max = old.len().min(new.len()) - prefix;
    let suffix = old.bytes().rev().zip(new.bytes().rev()).take(max).take_while(|(a, b)| a == b).count();
    let suffix = (0..=suffix)
        .rev()
        .find(|&i| old.is_char_boundary(old.len() - i) && new.is_char_boundary(new.len() - i))
        .unwrap_or(0);
    (prefix..old.len() - suffix, new[prefix..new.len() - suffix].to_owned())
}

fn write_python_test(
    ws: &mut Workspace,
    module: &str,
    new: testcreate::NewTest,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let testcreate::NewTest { file: test, runner, class, members: chosen } = new;
    if !test.is_file() {
        let text = testcreate::python_test_text((runner, &class), module, &chosen, None);
        return apply(ws, Choice::Create(test, text), window, cx);
    }
    let module = module.to_owned();
    ws.open_file(test.clone(), None, window, cx);
    cx.spawn_in(window, async move |ws, cx| {
        // The tab may still be reading the file.
        for _ in 0..200 {
            let done = ws
                .update_in(cx, |ws, window, cx| {
                    let view = ws.active_editor(cx).filter(|v| v.read(cx).path == test)?;
                    let old = view.read(cx).text(cx);
                    if old.is_empty() && std::fs::metadata(&test).is_ok_and(|m| m.len() > 0) {
                        return None;
                    }
                    if runner == testcreate::PyRunner::Unittest && testcreate::python_class_conflict(&old, &class) {
                        let source = "A class named {name} already exists and is not a unittest.TestCase";
                        ws.notify(Level::Warning, crate::locale::message(source, "name", &class), cx);
                        return Some(());
                    }
                    let new = testcreate::python_test_text((runner, &class), &module, &chosen, Some(&old));
                    let (range, text) = change(&old, &new);
                    if !range.is_empty() || !text.is_empty() {
                        view.update(cx, |v, cx| v.replace_text(range, text, window, cx));
                    }
                    Some(())
                })
                .ok()
                .flatten();
            if done.is_some() {
                return;
            }
            cx.background_executor().timer(std::time::Duration::from_millis(25)).await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn source(path: &str, kind: RootKind) -> SourceFolder {
        SourceFolder { path: path.into(), kind, detected_from: None }
    }

    #[test]
    fn names_follow_each_language() {
        assert_eq!(test_names_for("OrderService.kt")[0], "OrderServiceTest.kt");
        assert_eq!(test_names_for("x.go"), ["x_test.go"]);
        assert_eq!(subject_names_for("OrderServiceTest.kt"), ["OrderService.kt"]);
        assert_eq!(subject_names_for("TestOrder.java"), ["TestOrder.java".replace("Test", "")]);
        assert_eq!(subject_names_for("x_test.go"), ["x.go"]);
        assert!(is_test_name("OrderServiceTest.kt"));
        assert!(is_test_name("foo_test.go"));
        assert!(!is_test_name("Test.kt"));
        assert!(is_test_name("test_book.rb"));
        assert!(!is_test_name("test_helper.rb"));
        assert!(!is_test_name("Contest.kt"));
        assert!(is_test_name("counter_test.dart") && is_test_name("math_test.exs"));
        assert!(!is_test_name("CounterTest.dart") && !is_test_name("math_test.ex"));
        assert_eq!(test_names_for("counter.dart"), ["counter_test.dart"]);
        assert_eq!(test_names_for("math.ex"), ["math_test.exs"]);
        assert_eq!(subject_names_for("counter_test.dart"), ["counter.dart"]);
        assert_eq!(subject_names_for("math_test.exs"), ["math.ex", "math.exs"]);
        assert!(subject_names_for("math.exs").is_empty());
    }

    #[test]
    fn a_kotlin_class_finds_its_test_in_the_mirrored_package_first() {
        let root = Path::new("/p");
        let roots = [source("app/src/main/kotlin", RootKind::Source), source("app/src/test/kotlin", RootKind::Test)];
        let from = root.join("app/src/main/kotlin/shop/OrderService.kt");
        let found = vec![
            root.join("other/src/test/kotlin/x/OrderServiceTest.kt"),
            root.join("app/src/test/kotlin/shop/OrderServiceTest.kt"),
        ];
        let (subject, list) = choices(root, &roots, &from, "", found);
        assert!(!subject);
        assert_eq!(list[0], Choice::Open(root.join("app/src/test/kotlin/shop/OrderServiceTest.kt"), None));
        assert_eq!(list.len(), 3, "both tests and Create New Test: {list:?}");
        // And back.
        let back = names_to_find(root, &roots, &root.join("app/src/test/kotlin/shop/OrderServiceTest.kt"));
        assert_eq!(back, [["OrderService.kt"]]);
    }

    /// Where Go to Test leads from `from` among `files` below `/p`.
    fn goes(files: &[&str], roots: &[SourceFolder], from: &str) -> Vec<String> {
        let root = Path::new("/p");
        let path = root.join(from);
        let named =
            |name: &String| files.iter().map(|f| root.join(f)).filter(|p| p.ends_with(name)).collect::<Vec<_>>();
        let groups = names_to_find(root, roots, &path).iter().map(|g| g.iter().flat_map(named).collect()).collect();
        let found = nearest_group(root, roots, &path, groups).unwrap_or_default();
        let (_, list) = choices(root, roots, &path, "", found);
        let open = |c| if let Choice::Open(p, _) = c { rel(root, &p) } else { None };
        list.into_iter().filter_map(open).collect()
    }

    #[test]
    fn a_test_may_have_another_extension() {
        for (subject, test) in [
            ("include/foo.h", "test/foo_test.cc"),
            ("include/foo.hpp", "test/test_foo.cpp"),
            ("include/foo.hxx", "test/foo_test.hxx"),
            ("base/foo.h", "base/foo_unittest.cc"),
            ("src/foo.c", "test/foo_test.cc"),
            ("src/Button.tsx", "src/Button.test.ts"),
            ("src/load.cjs", "src/load.test.mjs"),
        ] {
            assert_eq!(goes(&[subject, test], &[], subject), [test]);
            assert_eq!(goes(&[subject, test], &[], test), [subject]);
        }
        let both = ["src/foo.h", "src/foo.cc", "src/foo_test.cc"];
        assert_eq!(goes(&both, &[], "src/foo.h"), ["src/foo_test.cc"]);
        assert_eq!(goes(&both, &[], "src/foo_test.cc"), ["src/foo.cc"]);
        assert_eq!(new_test_name("foo.h"), "foo_test.cpp");
        assert_eq!(new_test_name("foo.cc"), "foo_test.cc");
    }

    #[test]
    fn the_usual_extension_and_the_same_folder_come_first() {
        assert_eq!(
            goes(&["src/foo.ts", "src/foo.test.ts", "dist/foo.test.js"], &[], "src/foo.ts"),
            ["src/foo.test.ts"]
        );
        let namesakes =
            ["liba/utils.h", "liba/utils_test.cc", "libb/utils.cc", "a/B.tsx", "a/B.test.ts", "b/B.test.tsx"];
        assert_eq!(goes(&namesakes, &[], "liba/utils_test.cc"), ["liba/utils.h"]);
        assert_eq!(goes(&namesakes, &[], "a/B.tsx"), ["a/B.test.ts"]);
        let roots = [source("src", RootKind::Source), source("tests", RootKind::Test)];
        let mirrored = ["src/x/foo.c", "tests/x/foo_test.cc", "other/foo_test.c"];
        assert_eq!(goes(&mirrored, &roots, "src/x/foo.c"), ["tests/x/foo_test.cc"]);
    }

    #[test]
    fn create_test_mirrors_the_package_under_the_test_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = [source("src/main/kotlin", RootKind::Source), source("src/test/kotlin", RootKind::Test)];
        let from = root.join("src/main/kotlin/shop/OrderService.kt");
        let (_, list) = choices(root, &roots, &from, "", Vec::new());
        let Choice::Create(file, text) = &list[0] else { panic!("{list:?}") };
        assert_eq!(*file, root.join("src/test/kotlin/shop/OrderServiceTest.kt"));
        assert!(
            text.starts_with("package shop\n\nimport org.junit.jupiter.api.Test\n\nclass OrderServiceTest {"),
            "{text}"
        );
        assert_eq!(test_directory_for(root, &root.join("src/main/kotlin/a/B.kt"), &[]), root.join("src/test/kotlin/a"));
    }

    #[test]
    fn create_test_stays_in_its_own_module_and_language() {
        let root = Path::new("/p");
        let roots = [
            source("app/src/main/kotlin", RootKind::Source),
            source("lib/src/test/kotlin", RootKind::Test),
            source("lib/src/main/java", RootKind::Source),
            source("lib/src/test/java", RootKind::Test),
            source("lib/src/main/kotlin", RootKind::Source),
        ];
        assert_eq!(
            test_directory_for(root, &root.join("app/src/main/kotlin/shop/Order.kt"), &roots),
            root.join("app/src/test/kotlin/shop")
        );
        assert_eq!(
            test_directory_for(root, &root.join("lib/src/main/kotlin/shop/Order.kt"), &roots),
            root.join("lib/src/test/kotlin/shop")
        );
    }

    #[test]
    fn a_common_multiplatform_test_uses_kotlin_test() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let roots = [
            source("shared/src/commonMain/kotlin", RootKind::Source),
            source("shared/src/commonTest/kotlin", RootKind::Test),
        ];
        let from = root.join("shared/src/commonMain/kotlin/shop/Cart.kt");
        let (_, list) = choices(root, &roots, &from, "", Vec::new());
        let Choice::Create(file, text) = &list[0] else { panic!("{list:?}") };
        assert_eq!(*file, root.join("shared/src/commonTest/kotlin/shop/CartTest.kt"));
        assert!(text.contains("import kotlin.test.Test\n") && !text.contains("junit"), "{text}");
        let jvm = [source("app/src/main/kotlin", RootKind::Source), source("app/src/test/kotlin", RootKind::Test)];
        let (_, list) = choices(root, &jvm, &root.join("app/src/main/kotlin/shop/Cart.kt"), "", Vec::new());
        let Choice::Create(_, text) = &list[0] else { panic!("{list:?}") };
        assert!(text.contains("import org.junit.jupiter.api.Test\n"), "{text}");
    }

    #[test]
    fn a_go_file_gets_a_test_function_next_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let from = root.join("pkg/order_store.go");
        let (_, list) = choices(root, &[], &from, "package pkg\n\nfunc X() {}\n", Vec::new());
        assert_eq!(
            list,
            [Choice::Create(
                root.join("pkg/order_store_test.go"),
                "package pkg\n\nimport \"testing\"\n\nfunc TestOrderStore(t *testing.T) {\n}\n".into()
            )]
        );
    }

    #[test]
    fn rust_goes_to_the_test_module_or_the_integration_test() {
        let root = Path::new("/p");
        let text = "fn a() {}\n\n#[cfg(test)]\nmod tests {\n}\n";
        let from = root.join("src/parser.rs");
        let (_, list) = choices(root, &[], &from, text, vec![root.join("tests/parser.rs")]);
        assert_eq!(
            list,
            [Choice::Open(from.clone(), Some(Pos::new(2, 0))), Choice::Open(root.join("tests/parser.rs"), None)]
        );
        let (_, none) = choices(root, &[], &from, "fn a() {}\n", Vec::new());
        assert_eq!(none, [Choice::CreateRustModule(from.clone())]);
        assert!(is_test_side(root, &root.join("tests/parser.rs"), &[]));
        let (subject, back) = choices(root, &[], &root.join("tests/parser.rs"), "", vec![from.clone()]);
        assert!(subject);
        assert_eq!(back, [Choice::Open(from, None)]);
    }
}
