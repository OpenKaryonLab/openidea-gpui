//! Kotlin Multiplatform: the source set a file belongs to (`src/commonMain/kotlin/…`) and the `expect` / `actual`
//! declarations that pair across source sets, for the status bar and the gutter arrows.

use ide_core::Pos;
use ide_language::ActualStub;
use std::path::{Path, PathBuf};

/// The module folder and source set of a Kotlin file under `src/<set>/kotlin` (or `src/<set>/java`); `main` and `test`
/// of a plain JVM module are left out: only multiplatform-style names (`commonMain`, `jvmTest`, …) are shown.
pub fn source_set(path: &Path) -> Option<(PathBuf, String)> {
    let parts: Vec<_> = path.components().collect();
    let at = parts.iter().rposition(|c| c.as_os_str() == "src")?;
    let set = parts.get(at + 1)?.as_os_str().to_str()?;
    let lang = parts.get(at + 2)?.as_os_str();
    if !(lang == "kotlin" || lang == "java") || parts.len() <= at + 3 {
        return None;
    }
    let multiplatform = set.len() > 4 && (set.ends_with("Main") || set.ends_with("Test"));
    multiplatform.then(|| (parts[..at].iter().collect(), set.to_owned()))
}

const KINDS: [&str; 7] = ["fun", "class", "interface", "object", "val", "var", "typealias"];

/// What tells declarations of one name apart: functions, properties and classifiers (a class may be actual as a
/// typealias), the receiver, and a function's parameter types (unknown when its parameters go on past the line).
#[derive(Debug, PartialEq)]
struct Shape {
    kind: u8,
    receiver: String,
    params: Option<Vec<String>>,
}

impl Shape {
    fn pairs(&self, other: &Shape) -> bool {
        self.kind == other.kind
            && self.receiver == other.receiver
            && (self.params.is_none() || other.params.is_none() || self.params == other.params)
    }
}

/// The parameter types of the list `(x: Int, y: String = "")` at the start of `rest`, without spaces; None when the
/// list does not close on this line.
fn parameter_types(rest: &str) -> Option<Vec<String>> {
    let inner = rest.trim_start().strip_prefix('(')?;
    let mut depth = 0;
    let mut params = vec![String::new()];
    for c in inner.chars() {
        match c {
            ')' if depth == 0 => {
                let types = params.iter().filter(|p| !p.trim().is_empty()).map(|p| {
                    let ty = p.split_once(':').map_or(p.as_str(), |(_, t)| t);
                    let ty = ty.split('=').next().unwrap_or(ty);
                    ty.split_whitespace().collect::<String>()
                });
                return Some(types.collect());
            }
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' if depth > 0 => depth -= 1,
            ',' if depth == 0 => {
                params.push(String::new());
                continue;
            }
            _ => {}
        }
        params.last_mut()?.push(c);
    }
    None
}

/// The `expect` (or `actual`) declarations of `text`: (row, column of the name, name). A declaration is named by the
/// word after its keyword (`fun`, `class`, …); an extension function `fun Foo.bar` is `bar`.
pub fn declarations(text: &str, modifier: &str) -> Vec<(u32, u32, String)> {
    shaped_declarations(text, modifier).into_iter().map(|(row, col, name, _)| (row, col, name)).collect()
}

fn shaped_declarations(text: &str, modifier: &str) -> Vec<(u32, u32, String, Shape)> {
    let mut out = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.starts_with("//") || t.starts_with('*') {
            continue;
        }
        let words: Vec<&str> = t.split_whitespace().collect();
        let Some(m) = words.iter().position(|w| *w == modifier) else { continue };
        // The modifier comes before the keyword, among other modifiers only.
        let Some(k) = words[m + 1..].iter().position(|w| KINDS.contains(w)).map(|k| k + m + 1) else { continue };
        let Some(token) = words.get(k + 1) else { continue };
        // `fun String.shout()` is named after the receiver's dot, `class Box<T>` before its `<`.
        let callable = matches!(words[k], "fun" | "val" | "var");
        let from = if callable { token.split('(').next().unwrap_or(token).rfind('.').map_or(0, |d| d + 1) } else { 0 };
        let rest = token[from..].trim_start_matches('<');
        let name: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        if name.is_empty() {
            continue;
        }
        let keyword = line.find(&format!("{} ", words[k])).unwrap_or(0);
        let at = keyword + line[keyword..].find(token).unwrap_or(0) + from + (token[from..].len() - rest.len());
        let shape = Shape {
            kind: match words[k] {
                "fun" => 0,
                "val" | "var" => 1,
                _ => 2,
            },
            receiver: token[..from].trim_end_matches('.').to_owned(),
            params: if words[k] == "fun" { parameter_types(&line[at + name.len()..]) } else { None },
        };
        out.push((row as u32, line[..at].encode_utf16().count() as u32, name, shape));
    }
    out
}

/// The package a Kotlin file declares.
pub fn package(text: &str) -> String {
    text.lines().find_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim().to_owned()).unwrap_or_default()
}

/// The Kotlin files of the module's other source sets (`src/*/kotlin`), at most `limit`.
pub fn sibling_files(module: &Path, own_set: &str, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(sets) = std::fs::read_dir(module.join("src")) else { return out };
    let mut dirs: Vec<PathBuf> = sets
        .flatten()
        .filter(|e| e.file_name() != own_set)
        .map(|e| e.path().join("kotlin"))
        .filter(|d| d.is_dir())
        .collect();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "kt") {
                out.push(p);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out.sort();
    out
}

/// For each `expect` (or `actual`, `wanted` = "expect") declaration of the file at `path`, the matching declarations
/// in the module's other source sets with the same package: (row of the declaration here, places there).
pub fn counterparts(path: &Path, text: &str, here: &str, wanted: &str) -> Vec<(u32, Vec<(PathBuf, Pos)>)> {
    let ours = shaped_declarations(text, here);
    let Some((module, set)) = source_set(path).filter(|_| !ours.is_empty()) else { return Vec::new() };
    let pkg = package(text);
    let mut found: Vec<(u32, Vec<(PathBuf, Pos)>)> = ours.iter().map(|d| (d.0, Vec::new())).collect();
    for file in sibling_files(&module, &set, 2000) {
        let Ok(other) = std::fs::read_to_string(&file) else { continue };
        if !other.contains(wanted) || package(&other) != pkg {
            continue;
        }
        for (row, col, name, shape) in shaped_declarations(&other, wanted) {
            for (i, d) in ours.iter().enumerate() {
                if d.2 == name && d.3.pairs(&shape) {
                    found[i].1.push((file.clone(), Pos::new(row, col)));
                }
            }
        }
    }
    found.retain(|f| !f.1.is_empty());
    found
}

/// A source set of the module: the folders of its Kotlin files and the sets it depends on.
#[derive(Clone, Debug, PartialEq)]
pub struct SetInfo {
    pub name: String,
    pub src: Vec<PathBuf>,
    pub depends_on: Vec<String>,
}

/// A target and the source sets it compiles (those of the kind the expect declaration is in: Main or Test).
#[derive(Clone, Debug, PartialEq)]
pub struct TargetInfo {
    pub name: String,
    pub sets: Vec<String>,
    /// The target's own source set when it is not `<name>Main` / `<name>Test` (`androidUnitTest`).
    pub own: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GradleInput {
    pub sets: Vec<SetInfo>,
    pub targets: Vec<TargetInfo>,
    /// Source set folders the default hierarchy does not know (folder mode only).
    pub unrecognised: Vec<String>,
}

/// A target of the Gradle model as the planning reads it: none for the `common` metadata target, the test sets for an
/// expect in a test set, and `androidUnitTest` as the own set of an Android target's tests.
pub fn target_info(
    name: &str,
    platform: &str,
    sets: &[String],
    test_sets: &[String],
    test: bool,
) -> Option<TargetInfo> {
    if platform == "common" {
        return None;
    }
    let own = (test && platform == "androidJvm").then(|| {
        let mine = |s: &&String| s.starts_with(name);
        let unit = test_sets.iter().filter(mine).find(|s| s.contains("UnitTest"));
        let any = || test_sets.iter().filter(mine).find(|s| s.ends_with("Test"));
        unit.or_else(any).cloned().unwrap_or_else(|| "androidUnitTest".to_owned())
    });
    Some(TargetInfo { name: name.to_owned(), sets: if test { test_sets } else { sets }.to_vec(), own })
}

/// The Gradle model of the module (the project whose source set `expect_set` lives in `module`) as the planning below
/// reads it; None before a sync brought one, and the set folders stand in for it ([`folder_input`]).
pub fn gradle_input(models: &[ide_build::GradleModel], module: &Path, expect_set: &str) -> Option<GradleInput> {
    let canonical = |p: &Path| dunce::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let module = canonical(module);
    let test = expect_set.ends_with("Test");
    let kotlin = models.iter().flat_map(|m| &m.projects).filter_map(|p| p.kotlin.as_ref()).find(|k| {
        k.sets
            .iter()
            .any(|s| s.name == expect_set && s.src.iter().any(|d| canonical(Path::new(d)).starts_with(&module)))
    })?;
    let sets = kotlin
        .sets
        .iter()
        .map(|s| SetInfo {
            name: s.name.clone(),
            src: s.src.iter().map(PathBuf::from).collect(),
            depends_on: s.depends_on.clone(),
        })
        .collect();
    let targets =
        kotlin.targets.iter().filter_map(|t| target_info(&t.name, &t.platform, &t.sets, &t.test_sets, test)).collect();
    Some(GradleInput { sets, targets, unrecognised: Vec::new() })
}

/// The set a set of the default hierarchy template builds on (`iosArm64Main` > `iosMain` > `appleMain` > `nativeMain` >
/// `commonMain`).
fn parent_set(name: &str) -> Option<String> {
    let kind = ["Main", "Test"].into_iter().find(|k| name.ends_with(k))?;
    let stem = &name[..name.len() - kind.len()];
    let up = match stem {
        "common" => return None,
        "native" | "jvm" | "android" | "js" | "wasmJs" | "wasmWasi" => "common",
        "apple" | "linux" | "mingw" | "androidNative" => "native",
        "ios" | "macos" | "tvos" | "watchos" => "apple",
        _ => ["androidNative", "ios", "macos", "tvos", "watchos", "linux", "mingw"]
            .into_iter()
            .find(|f| stem.strip_prefix(f).is_some_and(|r| r.starts_with(|c: char| c.is_ascii_uppercase())))?,
    };
    Some(format!("{up}{kind}"))
}

/// What Gradle would say, read from the folders under `src/`: the existing sets of the expect's kind, the sets
/// between them and `commonMain` by the default hierarchy template, and a target for each lowest existing folder.
pub fn folder_input(module: &Path, expect_set: &str) -> GradleInput {
    let kind = if expect_set.ends_with("Test") { "Test" } else { "Main" };
    let src = module.join("src");
    let mut existing: Vec<String> = std::fs::read_dir(&src)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(kind) && (parent_set(n).is_some() || n.starts_with("common")))
        .collect();
    existing.sort();
    let mut unrecognised: Vec<String> = std::fs::read_dir(&src)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| (n.ends_with("Main") || n.ends_with("Test")) && !n.starts_with("common") && parent_set(n).is_none())
        .collect();
    unrecognised.sort();
    let chain = |n: &str| {
        let mut v = vec![n.to_owned()];
        while let Some(p) = v.last().and_then(|l| parent_set(l)) {
            v.push(p);
        }
        v
    };
    let names: std::collections::BTreeSet<String> = existing.iter().flat_map(|n| chain(n)).collect();
    let sets = names
        .into_iter()
        .map(|n| SetInfo {
            src: vec![src.join(&n).join("kotlin")],
            depends_on: parent_set(&n).into_iter().collect(),
            name: n,
        })
        .collect();
    let targets = existing
        .iter()
        .filter(|n| *n != expect_set && chain(n).iter().any(|c| c == expect_set))
        .filter(|n| !existing.iter().any(|o| o != *n && chain(o).contains(n)))
        .map(|n| TargetInfo { name: n[..n.len() - kind.len()].to_owned(), sets: chain(n), own: None })
        .collect();
    GradleInput { sets, targets, unrecognised }
}

/// One place a stub can go: a source set, the targets it serves and whether it is on by default.
#[derive(Clone, Debug, PartialEq)]
pub struct Dest {
    pub set: String,
    pub covers: Vec<String>,
    /// The sets this one builds on: choosing one of them already serves this set's targets.
    pub ancestors: Vec<String>,
    pub dir: PathBuf,
    pub exists: bool,
    pub checked: bool,
}

/// The destinations for the targets that still lack an actual of an `expect` in `expect_set`, given the sets that
/// have one (`covered`): each needy target's own set, and each shared set that serves needy targets only (and several
/// of them, or exists). The default selection is the fewest sets serving every needy target, preferring existing
/// shared sets. Empty when every target has an actual.
pub fn needs(
    module: &Path,
    expect_set: &str,
    covered: &std::collections::BTreeSet<String>,
    input: &GradleInput,
) -> Vec<Dest> {
    use std::collections::BTreeSet;
    let kind = if expect_set.ends_with("Test") { "Test" } else { "Main" };
    let closure = |start: &str| -> BTreeSet<String> {
        let mut seen = BTreeSet::new();
        let mut todo = vec![start.to_owned()];
        while let Some(n) = todo.pop() {
            if seen.insert(n.clone())
                && let Some(s) = input.sets.iter().find(|s| s.name == n)
            {
                todo.extend(s.depends_on.iter().cloned());
            }
        }
        seen
    };
    let own = |t: &TargetInfo| t.own.clone().unwrap_or_else(|| format!("{}{kind}", t.name));
    let reach: Vec<(&TargetInfo, BTreeSet<String>)> =
        input.targets.iter().map(|t| (t, t.sets.iter().flat_map(|s| closure(s)).collect())).collect();
    let needy: Vec<&TargetInfo> = reach
        .iter()
        .filter(|(t, r)| {
            own(t) != expect_set && r.contains(expect_set) && !r.iter().any(|s| s != expect_set && covered.contains(s))
        })
        .map(|(t, _)| *t)
        .collect();
    let own_sets: BTreeSet<String> = needy.iter().map(|t| own(t)).collect();
    let dir_of = |set: &str| {
        let known = input.sets.iter().find(|s| s.name == set).and_then(|s| s.src.first().cloned());
        known.unwrap_or_else(|| module.join("src").join(set).join("kotlin"))
    };
    let exists = |set: &str| {
        let d = dir_of(set);
        d.is_dir() || d.parent().is_some_and(Path::is_dir)
    };
    let mut dests = Vec::new();
    for s in input.sets.iter().filter(|s| s.name != expect_set && !own_sets.contains(&s.name)) {
        let mut ancestors = closure(&s.name);
        if !ancestors.remove(&s.name) || !ancestors.contains(expect_set) {
            continue;
        }
        let covers: Vec<String> =
            reach.iter().filter(|(_, r)| r.contains(&s.name)).map(|(t, _)| t.name.clone()).collect();
        let only_needy = !covers.is_empty() && covers.iter().all(|c| needy.iter().any(|t| &t.name == c));
        if only_needy && (covers.len() > 1 || exists(&s.name)) {
            let (dir, exists) = (dir_of(&s.name), exists(&s.name));
            dests.push(Dest {
                set: s.name.clone(),
                covers,
                ancestors: ancestors.into_iter().collect(),
                dir,
                exists,
                checked: false,
            });
        }
    }
    // The highest set first: of equal reach, the one with fewer sets above it.
    dests.sort_by(|a, b| {
        let key = |d: &Dest| (std::cmp::Reverse(d.covers.len()), d.ancestors.len());
        key(a).cmp(&key(b)).then(a.set.cmp(&b.set))
    });
    for t in &needy {
        let set = own(t);
        let mut ancestors = closure(&set);
        ancestors.remove(&set);
        if ancestors.is_empty() {
            ancestors = t.sets.iter().filter(|s| **s != set).cloned().collect();
        }
        let (dir, exists) = (dir_of(&set), exists(&set));
        dests.push(Dest {
            set,
            covers: vec![t.name.clone()],
            ancestors: ancestors.into_iter().collect(),
            dir,
            exists,
            checked: false,
        });
    }
    let mut remaining: BTreeSet<String> = needy.iter().map(|t| t.name.clone()).collect();
    while let Some(i) = dests
        .iter()
        .position(|d| !d.checked && d.exists && d.covers.iter().all(|c| remaining.contains(c)) && !d.covers.is_empty())
    {
        dests[i].checked = true;
        for c in &dests[i].covers.clone() {
            remaining.remove(c);
        }
    }
    for d in dests.iter_mut().filter(|d| own_sets.contains(&d.set) && remaining.contains(&d.covers[0])) {
        d.checked = true;
    }
    dests
}

/// Most Kotlin files of the other source sets that are read to find the existing actuals.
pub const SCAN_LIMIT: usize = 2000;

/// The source sets (other than `set`) that hold an `actual` for the `expect` described by `stub`, read through `read`
/// so that unsaved text counts. An error when the module is too big to look through.
pub fn covered_sets(
    module: &Path,
    set: &str,
    stub: &ActualStub,
    read: &dyn Fn(&Path) -> Option<String>,
    syntax: &ide_language::Syntax,
    model: Option<&[SetInfo]>,
) -> Result<std::collections::BTreeSet<String>, String> {
    let files: Vec<(Option<String>, PathBuf)> = match model {
        Some(sets) => sets
            .iter()
            .filter(|s| s.name != set)
            .flat_map(|s| {
                s.src.iter().flat_map(|d| kotlin_files_in(d, SCAN_LIMIT + 1)).map(|f| (Some(s.name.clone()), f))
            })
            .collect(),
        None => sibling_files(module, set, SCAN_LIMIT + 1).into_iter().map(|f| (None, f)).collect(),
    };
    if files.len() > SCAN_LIMIT {
        return Err(format!(
            "The module has more than {SCAN_LIMIT} Kotlin files in other source sets: its actuals can't be checked"
        ));
    }
    let lang = ide_core::LanguageId::new("kotlin");
    let mut found = std::collections::BTreeSet::new();
    for (named, file) in files {
        let Some(text) = read(&file).filter(|t| t.contains("actual") && package(t) == stub.package) else { continue };
        if syntax.kotlin_shapes(&lang, &text, "actual").iter().any(|a| stub.shape.pairs(a))
            && let Some(other) = named.or_else(|| source_set(&file).map(|(_, other)| other))
        {
            found.insert(other);
        }
    }
    Ok(found)
}

/// The Kotlin files below `dir`, at most `limit`.
fn kotlin_files_in(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let (mut out, mut todo) = (Vec::new(), vec![dir.to_path_buf()]);
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                todo.push(p);
            } else if p.extension().is_some_and(|x| x == "kt") {
                out.push(p);
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

/// Where a stub for `set` goes: the file under the set's folder and the expect's package, `<Stem>.<set>.kt`.
#[derive(Clone, Debug, PartialEq)]
pub enum Landing {
    New(PathBuf),
    Append(PathBuf, String),
    /// The file there declares another package.
    Blocked(String),
}

/// The file for the stub of `stem` in `dir` (the set's Kotlin folder): `<Stem>.kt` or `<Stem>.<set>.kt` when it is
/// there already with the same package, else the new `<Stem>.<set>.kt`.
pub fn landing(dir: &Path, pkg: &str, stem: &str, set: &str, read: &dyn Fn(&Path) -> Option<String>) -> Landing {
    let folder = pkg.split('.').filter(|p| !p.is_empty()).fold(dir.to_path_buf(), |d, p| d.join(p));
    let short = set.strip_suffix("Main").or_else(|| set.strip_suffix("Test")).unwrap_or(set);
    let named = folder.join(format!("{stem}.{short}.kt"));
    for file in [folder.join(format!("{stem}.kt")), named.clone()] {
        if let Some(text) = read(&file) {
            let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            return if package(&text) == pkg {
                Landing::Append(file, text)
            } else {
                Landing::Blocked(format!("{name} declares another package"))
            };
        }
    }
    Landing::New(named)
}

fn utf16(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// The insertions that put `stub` (and the `imports` it lacks) into a file: a new file's whole text, or edits against
/// the `existing` one. Also the text the preview shows.
pub fn insertion(existing: Option<&str>, pkg: &str, imports: &[String], stub: &str) -> (Vec<(Pos, String)>, String) {
    let Some(existing) = existing else {
        let mut text = String::new();
        if !pkg.is_empty() {
            text.push_str(&format!("package {pkg}\n\n"));
        }
        if !imports.is_empty() {
            text.push_str(&format!("{}\n\n", imports.join("\n")));
        }
        text.push_str(stub);
        return (vec![(Pos::new(0, 0), text.clone())], text);
    };
    let lines: Vec<&str> = existing.split('\n').collect();
    let have: Vec<&str> = lines.iter().map(|l| l.trim()).collect();
    let missing: Vec<&String> = imports.iter().filter(|i| !have.contains(&i.as_str())).collect();
    let prefix = if existing.is_empty() {
        ""
    } else if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    let end = Pos::new(lines.len() as u32 - 1, utf16(lines[lines.len() - 1]));
    let mut preview = String::new();
    let mut edits = Vec::new();
    if !missing.is_empty() {
        let block = missing.iter().map(|i| i.as_str()).collect::<Vec<_>>().join("\n");
        preview = format!("{block}\n\n");
        let after = |i: usize| Pos::new(i as u32, utf16(lines[i]));
        match lines.iter().rposition(|l| l.starts_with("import ")) {
            Some(i) => edits.push((after(i), format!("\n{block}"))),
            None => match lines.iter().position(|l| l.starts_with("package ")) {
                Some(i) => edits.push((after(i), format!("\n\n{block}"))),
                None => edits.push((Pos::new(0, 0), format!("{block}\n\n"))),
            },
        }
    }
    preview.push_str(stub);
    match edits.last_mut() {
        Some((at, text)) if *at == end => text.push_str(&format!("{prefix}{stub}")),
        _ => edits.push((end, format!("{prefix}{stub}"))),
    }
    (edits, preview)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_multiplatform_source_set_is_named_by_its_folder() {
        let (module, set) = source_set(Path::new("/p/shared/src/commonMain/kotlin/a/B.kt")).unwrap();
        assert_eq!((module, set.as_str()), (PathBuf::from("/p/shared"), "commonMain"));
        assert_eq!(source_set(Path::new("/p/app/src/main/kotlin/a/B.kt")), None);
        assert_eq!(source_set(Path::new("/p/app/src/jvmTest/kotlin/a/BTest.kt")).unwrap().1, "jvmTest");
        assert_eq!(source_set(Path::new("/p/app/src/commonMain/resources/x.txt")), None);
    }

    #[test]
    fn expect_and_actual_declarations_are_found_by_name() {
        let text = "package a\n\nexpect fun platform(): String\n// expect fun not(): Int\nexpect class Clock() {\n    fun now(): Long\n}\ninternal expect val name: String\nexpect fun String.shout(): String\n";
        let found: Vec<(u32, String)> = declarations(text, "expect").into_iter().map(|d| (d.0, d.2)).collect();
        assert_eq!(found, [(2, "platform".into()), (4, "Clock".into()), (7, "name".into()), (8, "shout".into())]);
        assert_eq!(declarations(text, "expect")[0].1, 11);
        let actual = "actual fun platform(): String = \"JVM\"\n";
        assert_eq!(declarations(actual, "actual"), [(0, 11, "platform".to_owned())]);
    }

    #[test]
    fn an_expect_finds_its_actuals_in_the_other_source_sets() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let p = dir.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let common = "package a\n\nexpect fun platform(): String\n";
        let file = write("shared/src/commonMain/kotlin/a/Platform.kt", common);
        let jvm =
            write("shared/src/jvmMain/kotlin/a/Platform.jvm.kt", "package a\n\nactual fun platform() = \"JVM\"\n");
        write("shared/src/jsMain/kotlin/b/Platform.js.kt", "package b\n\nactual fun platform() = \"JS\"\n");
        let found = counterparts(&file, common, "expect", "actual");
        assert_eq!(found, [(2, vec![(jvm.clone(), Pos::new(2, 11))])]);
        let back = counterparts(&jvm, "package a\n\nactual fun platform() = \"JVM\"\n", "actual", "expect");
        assert_eq!(back, [(2, vec![(file, Pos::new(2, 11))])]);
    }

    #[test]
    fn overloads_and_other_kinds_pair_only_with_their_own_counterpart() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let p = dir.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let common = "package a\n\nexpect fun convert(x: Int): String\nexpect fun convert(x: String = \"\"): String\nexpect fun Int.show(): String\nexpect class Clock\n";
        let file = write("shared/src/commonMain/kotlin/a/Convert.kt", common);
        let jvm = write(
            "shared/src/jvmMain/kotlin/a/Convert.jvm.kt",
            "package a\n\nactual fun convert(x: String): String = x\nactual fun convert(x: Int): String = \"$x\"\nactual fun String.show(): String = this\nactual fun Int.show(): String = \"$this\"\nactual typealias Clock = java.time.Clock\nactual val convert: Int = 1\n",
        );
        let found = counterparts(&file, common, "expect", "actual");
        assert_eq!(
            found,
            [
                (2, vec![(jvm.clone(), Pos::new(3, 11))]),
                (3, vec![(jvm.clone(), Pos::new(2, 11))]),
                (4, vec![(jvm.clone(), Pos::new(5, 15))]),
                (5, vec![(jvm, Pos::new(6, 17))]),
            ]
        );
    }

    fn module_with(sets: &[&str]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for set in sets {
            std::fs::create_dir_all(dir.path().join("src").join(set).join("kotlin")).unwrap();
        }
        dir
    }

    fn covered(sets: &[&str]) -> std::collections::BTreeSet<String> {
        sets.iter().map(|s| s.to_string()).collect()
    }

    fn offered(module: &Path, covered: &std::collections::BTreeSet<String>) -> Vec<(String, bool)> {
        let input = folder_input(module, "commonMain");
        needs(module, "commonMain", covered, &input).into_iter().map(|d| (d.set, d.checked)).collect()
    }

    #[test]
    fn the_default_hierarchy_places_a_set_under_its_parent() {
        let up = |n: &str| parent_set(n);
        assert_eq!(up("iosArm64Main").as_deref(), Some("iosMain"));
        assert_eq!(up("iosMain").as_deref(), Some("appleMain"));
        assert_eq!(up("appleMain").as_deref(), Some("nativeMain"));
        assert_eq!(up("linuxX64Test").as_deref(), Some("linuxTest"));
        assert_eq!(up("androidNativeArm64Main").as_deref(), Some("androidNativeMain"));
        assert_eq!(up("androidNativeMain").as_deref(), Some("nativeMain"));
        assert_eq!(up("androidMain").as_deref(), Some("commonMain"));
        assert_eq!(up("jvmTest").as_deref(), Some("commonTest"));
        assert_eq!((up("commonMain"), up("customMain")), (None, None));
    }

    #[test]
    fn only_the_target_without_an_actual_is_offered() {
        let dir = module_with(&["commonMain", "jvmMain", "iosArm64Main"]);
        assert_eq!(offered(dir.path(), &covered(&["jvmMain"])), [("iosArm64Main".to_owned(), true)]);
        assert_eq!(offered(dir.path(), &covered(&["jvmMain", "iosArm64Main"])), []);
    }

    #[test]
    fn an_actual_in_a_shared_set_serves_the_targets_below_it() {
        let dir = module_with(&["commonMain", "jvmMain", "nativeMain", "iosArm64Main", "iosX64Main"]);
        assert_eq!(offered(dir.path(), &covered(&["jvmMain", "nativeMain"])), []);
    }

    #[test]
    fn the_highest_existing_shared_set_is_the_default() {
        let dir = module_with(&["commonMain", "jvmMain", "nativeMain", "iosArm64Main", "iosX64Main"]);
        let found = offered(dir.path(), &covered(&["jvmMain"]));
        let on: Vec<&str> = found.iter().filter(|(_, on)| *on).map(|(s, _)| s.as_str()).collect();
        assert_eq!(on, ["nativeMain"]);
        let names: Vec<&str> = found.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(names, ["nativeMain", "appleMain", "iosMain", "iosArm64Main", "iosX64Main"]);
        let both = module_with(&["commonMain", "jvmMain", "nativeMain", "iosMain", "iosArm64Main", "iosX64Main"]);
        let on: Vec<String> =
            offered(both.path(), &covered(&["jvmMain"])).into_iter().filter(|(_, on)| *on).map(|(s, _)| s).collect();
        assert_eq!(on, ["nativeMain"], "of equal reach the highest set wins");
        let own = module_with(&["commonMain", "jvmMain", "iosArm64Main", "iosX64Main"]);
        let on: Vec<String> =
            offered(own.path(), &covered(&["jvmMain"])).into_iter().filter(|(_, on)| *on).map(|(s, _)| s).collect();
        assert_eq!(on, ["iosArm64Main", "iosX64Main"]);
    }

    #[test]
    fn the_gradle_model_offers_a_target_without_a_folder_and_skips_the_metadata_target() {
        use ide_build::{GradleModel, GradleProject, KotlinProject, KotlinSourceSet, KotlinTarget};
        let dir = module_with(&["commonMain", "jvmMain"]);
        let module = dir.path();
        let set = |name: &str, on: &[&str]| KotlinSourceSet {
            name: name.into(),
            src: vec![module.join("src").join(name).join("kotlin").to_string_lossy().into_owned()],
            depends_on: on.iter().map(|s| s.to_string()).collect(),
        };
        let target = |name: &str, platform: &str, sets: &[&str]| KotlinTarget {
            name: name.into(),
            platform: platform.into(),
            sets: sets.iter().map(|s| s.to_string()).collect(),
            ..KotlinTarget::default()
        };
        let kotlin = KotlinProject {
            sets: vec![set("commonMain", &[]), set("jvmMain", &["commonMain"]), set("desktopMain", &["commonMain"])],
            targets: vec![
                target("metadata", "common", &["commonMain"]),
                target("jvm", "jvm", &["jvmMain", "commonMain"]),
                target("desktop", "jvm", &["desktopMain", "commonMain"]),
            ],
        };
        let models = [GradleModel {
            projects: vec![GradleProject { kotlin: Some(kotlin), ..GradleProject::default() }],
            ..GradleModel::default()
        }];
        let input = gradle_input(&models, module, "commonMain").unwrap();
        assert_eq!(input.targets.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["jvm", "desktop"]);
        let found = needs(module, "commonMain", &covered(&["jvmMain"]), &input);
        assert_eq!(
            found.iter().map(|d| (d.set.as_str(), d.exists, d.checked)).collect::<Vec<_>>(),
            [("desktopMain", false, true)]
        );
        assert_eq!(gradle_input(&models, module, "iosMain"), None);
    }

    #[test]
    fn the_model_finds_actuals_in_custom_sets_and_extra_source_folders() {
        let dir = tempfile::tempdir().unwrap();
        let module = dir.path().join("m");
        let write = |rel: &str, text: &str| {
            let p = module.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
        };
        write("src/commonJvm/kotlin/a/A.kt", "package a\n\nactual fun platform(): String = \"x\"\n");
        write("shared-extra/kotlin/a/B.kt", "package a\n\nactual fun other(): String = \"x\"\n");
        let set = |name: &str, src: Vec<PathBuf>| SetInfo { name: name.into(), src, depends_on: vec![] };
        let sets = [
            set("commonJvm", vec![module.join("src/commonJvm/kotlin")]),
            set("jvmMain", vec![module.join("shared-extra/kotlin")]),
            set("androidMain", vec![module.join("shared-extra/kotlin")]),
        ];
        let syntax = ide_language::Syntax::new();
        let stub = |text: &str| {
            let at = text.find("expect").unwrap();
            syntax.kotlin_actual_stub(&ide_core::LanguageId::new("kotlin"), text, at).unwrap().unwrap()
        };
        let read = |p: &Path| std::fs::read_to_string(p).ok();
        let found = |text: &str| covered_sets(&module, "commonMain", &stub(text), &read, &syntax, Some(&sets)).unwrap();
        assert_eq!(
            found("package a\n\nexpect fun platform(): String\n").into_iter().collect::<Vec<_>>(),
            ["commonJvm"]
        );
        assert_eq!(
            found("package a\n\nexpect fun other(): String\n").into_iter().collect::<Vec<_>>(),
            ["androidMain", "jvmMain"]
        );
    }

    #[test]
    fn a_target_whose_own_set_is_the_expects_set_needs_nothing() {
        let input = GradleInput {
            sets: vec![],
            targets: vec![TargetInfo { name: "common".into(), sets: vec!["commonMain".into()], own: None }],
            unrecognised: vec![],
        };
        assert!(needs(Path::new("/m"), "commonMain", &Default::default(), &input).is_empty());
    }

    #[test]
    fn unknown_set_folders_are_named() {
        let dir = module_with(&["commonMain", "jvmMain", "webMain"]);
        assert_eq!(folder_input(dir.path(), "commonMain").unrecognised, ["webMain"]);
    }

    #[test]
    fn the_gradle_model_adapter_skips_common_and_names_android_tests() {
        let sets = vec!["jvmMain".to_owned()];
        let tests = vec!["jvmTest".to_owned()];
        assert_eq!(target_info("metadata", "common", &sets, &tests, false), None);
        let jvm = target_info("jvm", "jvm", &sets, &tests, true).unwrap();
        assert_eq!((jvm.sets, jvm.own), (tests.clone(), None));
        let android = target_info("android", "androidJvm", &sets, &tests, true).unwrap();
        assert_eq!(android.own.as_deref(), Some("androidUnitTest"));
        let named = vec!["mobileInstrumentedTest".to_owned(), "mobileUnitTest".to_owned(), "commonTest".to_owned()];
        assert_eq!(
            target_info("mobile", "androidJvm", &sets, &named, true).unwrap().own.as_deref(),
            Some("mobileUnitTest")
        );
        assert_eq!(target_info("android", "androidJvm", &sets, &tests, false).unwrap().own, None);
    }

    #[test]
    fn existing_actuals_are_found_by_their_declaration_not_their_line() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let p = dir.path().join("m/src").join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
        };
        write(
            "jvmMain/kotlin/a/A.kt",
            "package a\n\nactual fun <T> encode(v: T) {}\nactual class Clock {\n    actual fun platform() {}\n}\n",
        );
        write(
            "jsMain/kotlin/a/B.kt",
            "package a\n\nactual fun decode(s: kotlin.String): Int = 1\nactual typealias Action = Runnable\n",
        );
        let module = dir.path().join("m");
        let syntax = ide_language::Syntax::new();
        let read = |p: &Path| std::fs::read_to_string(p).ok();
        let found = |expect: &str| {
            let stub = syntax
                .kotlin_actual_stub(&ide_core::LanguageId::new("kotlin"), expect, expect.find("expect").unwrap())
                .unwrap()
                .unwrap();
            covered_sets(&module, "commonMain", &stub, &read, &syntax, None).unwrap().into_iter().collect::<Vec<_>>()
        };
        assert_eq!(found("package a\n\nexpect fun <T> decode(s: String): T\n"), ["jsMain"]);
        assert_eq!(found("package a\n\nexpect fun platform()\n"), Vec::<String>::new());
        assert_eq!(found("package a\n\nexpect fun <T> encode(v: T)\n"), ["jvmMain"]);
    }

    #[test]
    fn a_test_expect_uses_the_test_sets() {
        let dir = module_with(&["commonTest", "jvmTest", "commonMain", "jsMain"]);
        let input = folder_input(dir.path(), "commonTest");
        let found = needs(dir.path(), "commonTest", &covered(&[]), &input);
        assert_eq!(found.iter().map(|d| d.set.as_str()).collect::<Vec<_>>(), ["jvmTest"]);
    }

    #[test]
    fn a_stub_goes_to_the_named_file_or_the_one_there() {
        let dir = Path::new("/m/src/nativeMain/kotlin");
        let none = |_: &Path| None;
        assert_eq!(
            landing(dir, "a.b", "Platform", "nativeMain", &none),
            Landing::New(dir.join("a/b/Platform.native.kt"))
        );
        let read = |p: &Path| p.ends_with("a/Platform.kt").then(|| "package a\n".to_owned());
        assert_eq!(
            landing(dir, "a", "Platform", "nativeMain", &read),
            Landing::Append(dir.join("a/Platform.kt"), "package a\n".into())
        );
        let other = |p: &Path| p.ends_with("a/Platform.native.kt").then(|| "package b\n".to_owned());
        assert!(matches!(landing(dir, "a", "Platform", "nativeMain", &other), Landing::Blocked(_)));
    }

    #[test]
    fn a_new_file_has_the_package_imports_and_stub() {
        let (edits, text) = insertion(None, "a", &["import x.Y".into()], "actual fun f() {}\n");
        assert_eq!(text, "package a\n\nimport x.Y\n\nactual fun f() {}\n");
        assert_eq!(edits, [(Pos::new(0, 0), text)]);
    }

    #[test]
    fn appending_adds_only_the_missing_imports_and_never_replaces() {
        let existing = "package a\n\nimport x.Y\n\nactual fun g() {}\n";
        let imports = ["import x.Y".to_owned(), "import x.Z".to_owned()];
        let (edits, preview) = insertion(Some(existing), "a", &imports, "actual fun f() {}\n");
        assert_eq!(
            edits,
            [(Pos::new(2, 10), "\nimport x.Z".to_owned()), (Pos::new(5, 0), "\nactual fun f() {}\n".to_owned()),]
        );
        assert_eq!(preview, "import x.Z\n\nactual fun f() {}\n");
        let (edits, _) = insertion(Some("package a"), "a", &[], "actual fun f() {}\n");
        assert_eq!(edits, [(Pos::new(0, 9), "\n\nactual fun f() {}\n".to_owned())]);
    }
}
