//! Run targets of a file for the gutter play icons, found with line patterns as the web version does (`features/run/targets.ts`).

use ide_run::RunConfig;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Main,
    Test,
    Suite,
    /// A request of an `.http` file: the HTTP client sends it.
    Http,
    /// Rust: a `#[bench]` function or a criterion benchmark (`path` its filter), or a whole bench target (no path).
    Bench,
    /// Rust: a code block of a `///` comment; `path` holds its name in rustdoc's output.
    Doctest,
    /// Go: a `//go:generate` directive; its name is the directive's source line.
    Generate,
    /// Docker Compose: `docker compose up` of the service `name`, or of every service when `name` is empty.
    Compose,
    /// A `package.json` script, run with the package manager.
    Script,
    /// A Makefile rule; `name` holds its goals, separated by spaces when the rule has several.
    Make,
    /// The first block of a Terraform or OpenTofu file; `name` is the command to run in its folder.
    Terraform,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub row: u32,
    pub kind: Kind,
    pub name: String,
    /// Rust: the module path of the test.
    pub path: Vec<String>,
}

/// Files above this size are not scanned (generated or minified).
pub const MAX_SCAN: usize = 400_000;

/// Strips strings and line comments, roughly, so braces inside them do not count.
fn code_only(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut quoted, mut escaped) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => quoted = false,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => quoted = true,
            '/' if chars.peek() == Some(&'/') => break,
            c => out.push(c),
        }
    }
    out
}

fn ident(rest: &str) -> Option<&str> {
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

fn strip<'a>(line: &'a str, words: &[&str]) -> &'a str {
    let mut line = line;
    loop {
        let before = line;
        for w in words {
            if let Some(rest) = line.strip_prefix(w) {
                line = rest.trim_start();
            }
        }
        if line == before {
            return line;
        }
    }
}

/// The name rustdoc gives a doctest after `(line N)`, when the info string of a doc comment's code fence makes it a
/// doctest that runs: rustdoc's rule, a block is Rust unless it only has tags rustdoc does not know (`text`, `toml`).
fn doctest_fence(info: &str) -> Option<&'static str> {
    let (mut rust, mut other, mut suffix) = (false, false, "");
    for tag in info.split(|c: char| c == ',' || c.is_whitespace()).filter(|t| !t.is_empty()) {
        match tag {
            "ignore" => return None,
            t if t.starts_with("ignore-") => return None,
            "no_run" => {
                rust = true;
                if suffix.is_empty() {
                    suffix = " - compile";
                }
            }
            "compile_fail" => {
                rust = true;
                suffix = " - compile fail";
            }
            "rust" | "should_panic" | "test_harness" | "standalone_crate" => rust = true,
            t if t.starts_with("edition") => rust = true,
            _ => other = true,
        }
    }
    (rust || !other).then_some(suffix)
}

/// The self type of an `impl` header (`impl<T: Clone> Wrap<T>`, `impl Speak for Inv`), as rustdoc names its items.
fn impl_type(body: &str) -> Option<String> {
    let mut rest = body.strip_prefix("impl")?;
    if rest.starts_with('<') {
        let mut depth = 0;
        let end = rest.char_indices().find_map(|(i, c)| {
            match c {
                '<' => depth += 1,
                '>' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(i)
        })?;
        rest = &rest[end + 1..];
    } else if !rest.starts_with(' ') {
        return None;
    }
    let head = rest.split('{').next()?;
    let head = head.split(" where ").next()?.trim();
    let ty = head.rsplit_once(" for ").map_or(head, |(_, t)| t);
    let ty = ty.split_whitespace().collect::<Vec<_>>().join(" ");
    (!ty.is_empty()).then_some(ty)
}

/// The bench target a file under `benches/` is (`benches/fib.rs`, `benches/fib/main.rs`).
fn bench_target(rel: &str) -> Option<String> {
    let rest = rel.strip_prefix("benches/").or_else(|| rel.split_once("/benches/").map(|(_, r)| r))?;
    let rest = rest.strip_suffix(".rs")?;
    Some(rest.strip_suffix("/main").unwrap_or(rest).to_owned()).filter(|r| !r.contains('/'))
}

static GROUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\w+)\s*=\s*\w+\s*\.\s*benchmark_group\(\s*"([^"]*)""#).unwrap());
static BENCH_FUNCTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?:(\w+)\s*)?\.\s*bench_function\(\s*"([^"]*)""#).unwrap());

/// An attribute that makes its function a test: `#[test]`, `#[tokio::test(…)]`, `#[rstest]`, `#[test_case(…)]`.
static RUST_TEST_ATTR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^#\[(?:(?:[\w:]+::)?(?:test|rstest)|test_case(?:::\w+)?)\s*[\](]").unwrap());
/// The start of an item, which no line inside an attribute's arguments looks like.
static RUST_ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^(?:pub\b|impl\b|(?:async|unsafe)\s+(?:extern|fn|unsafe)\b|(?:const|enum|extern|fn|mod|static|struct|trait|type|use)\s+[\w$":])"#,
    )
    .unwrap()
});

/// `loose`: no Cargo package owns the file, so it is its own crate root: its `main` runs it and its tests have no
/// module prefix of a `src/` folder.
fn rust(text: &str, rel: &str, loose: bool) -> Vec<Target> {
    let mut out = Vec::new();
    let binary = loose
        || rel.ends_with("src/main.rs")
        || rel.contains("src/bin/")
        || rel.starts_with("examples/")
        || rel.contains("/examples/");
    let prefix: Vec<String> = rel
        .strip_prefix("src/")
        .or_else(|| rel.split_once("/src/").map(|(_, r)| r))
        .filter(|_| !loose)
        .and_then(|r| r.strip_suffix(".rs"))
        .map(|r| r.split('/').map(str::to_owned).collect::<Vec<_>>())
        .filter(|p| !(p.len() == 1 && (p[0] == "lib" || p[0] == "main")) && p[0] != "bin")
        .map(|mut p| {
            if p.last().is_some_and(|l| l == "mod") {
                p.pop();
            }
            p
        })
        .unwrap_or_default();
    // Doctests are the library's: its files are under `src/`, outside the binaries.
    let library = !binary && (rel.starts_with("src/") || rel.contains("/src/"));
    let mut mods: Vec<(String, i32)> = Vec::new();
    // `impl` and `trait` blocks, which name the doctests of their items.
    let mut containers: Vec<(String, i32)> = Vec::new();
    let mut opening: Option<String> = None;
    // The doctest fences of the doc comment above the next item: (row, suffix of the name).
    let mut doc_fences: Vec<(u32, &'static str)> = Vec::new();
    let mut fence: Option<char> = None;
    let mut groups: Vec<(String, String)> = Vec::new();
    let (mut depth, mut attr, mut cfg_test) = (0i32, None::<Kind>, false);
    // Unclosed `[` of an attribute that spans lines.
    let mut brackets = 0usize;
    for (row, raw) in text.lines().enumerate() {
        if let Some(doc) = raw.trim_start().strip_prefix("///").filter(|d| !d.starts_with('/')) {
            let d = doc.trim();
            match fence {
                Some(c) if d.starts_with(&c.to_string().repeat(3)) => fence = None,
                Some(_) => {}
                None => {
                    if let Some(c) = ['`', '~'].into_iter().find(|c| d.starts_with(&c.to_string().repeat(3))) {
                        fence = Some(c);
                        let suffix = doctest_fence(d.trim_start_matches(c));
                        if let Some(suffix) = suffix.filter(|_| library) {
                            doc_fences.push((row as u32, suffix));
                        }
                    }
                }
            }
            continue;
        }
        fence = None;
        let line = code_only(raw);
        let trimmed = line.trim();
        // The attribute above was never closed.
        if trimmed.starts_with("#[") || RUST_ITEM.is_match(trimmed) {
            brackets = 0;
        }
        // The line after its leading attributes.
        let mut t = trimmed;
        while !t.is_empty() && (brackets > 0 || t.starts_with("#[")) {
            if brackets == 0 {
                if RUST_TEST_ATTR.is_match(t) {
                    attr = Some(Kind::Test);
                } else if t.starts_with("#[bench]") {
                    attr = Some(Kind::Bench);
                }
                cfg_test |= t.starts_with("#[cfg(test)]");
            }
            let end = t.char_indices().find_map(|(at, c)| {
                match c {
                    '[' => brackets += 1,
                    ']' => brackets -= 1,
                    _ => {}
                }
                (c == ']' && brackets == 0).then_some(at + 1)
            });
            t = t[end.unwrap_or(t.len())..].trim_start();
        }
        if t.starts_with("criterion_main!") {
            let stem = bench_target(rel).unwrap_or_else(|| {
                Path::new(rel).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            });
            out.push(Target { row: row as u32, kind: Kind::Bench, name: stem, path: Vec::new() });
        }
        if let Some(m) = GROUP.captures(raw) {
            groups.retain(|g| g.0 != m[1]);
            groups.push((m[1].to_owned(), m[2].to_owned()));
        }
        if let Some(m) = BENCH_FUNCTION.captures(raw) {
            let group = m.get(1).and_then(|v| groups.iter().find(|g| g.0 == v.as_str()));
            let id = group.map_or_else(|| m[2].to_owned(), |g| format!("{}/{}", g.1, &m[2]));
            out.push(Target { row: row as u32, kind: Kind::Bench, name: id.clone(), path: vec![id] });
        }
        let body = strip(t, &["pub", "async", "unsafe", "extern"]);
        let body =
            if body.starts_with('(') { body.split_once(')').map_or(body, |(_, r)| r.trim_start()) } else { body };
        let body = strip(body, &["async", "unsafe", "extern"]);
        let body = body.strip_prefix("const ").map(str::trim_start).filter(|b| b.starts_with("fn ")).unwrap_or(body);
        let body = strip(body, &["async", "unsafe", "extern"]);
        // Text after an attribute that starts no item (`#[test] /* slow */`) keeps what the attributes said.
        let code = RUST_ITEM.is_match(t) || !t.is_empty() && t == trimmed;
        if !doc_fences.is_empty() && code {
            const ITEMS: [&str; 10] =
                ["fn ", "struct ", "enum ", "union ", "trait ", "type ", "const ", "static ", "mod ", "macro_rules! "];
            let item = ITEMS
                .iter()
                .find_map(|k| body.strip_prefix(k))
                .map(|r| r.trim_start())
                .map(|r| r.strip_prefix("mut ").unwrap_or(r))
                .and_then(ident);
            if let Some(item) = item {
                let mut path = prefix.clone();
                path.extend(mods.iter().map(|m| m.0.clone()));
                path.extend(containers.iter().map(|c| c.0.clone()));
                path.push(item.into());
                let item = path.join("::");
                for (row, suffix) in doc_fences.drain(..) {
                    let name = format!("{item} (line {})", row + 1);
                    let full = format!("{name}{suffix}");
                    out.push(Target { row, kind: Kind::Doctest, name, path: vec![full] });
                }
            }
            doc_fences.clear();
        }
        if let Some(name) = body.strip_prefix("fn ").and_then(ident) {
            let mut path = prefix.clone();
            path.extend(mods.iter().map(|m| m.0.clone()));
            if let Some(kind) = attr {
                path.push(name.into());
                out.push(Target { row: row as u32, kind, name: name.into(), path });
            } else if name == "main" && depth == 0 && binary {
                out.push(Target { row: row as u32, kind: Kind::Main, name: "main".into(), path: Vec::new() });
            }
            attr = None;
            cfg_test = false;
        } else if let Some(name) = body.strip_prefix("mod ").and_then(ident).filter(|_| body.contains('{')) {
            let mut path = prefix.clone();
            path.extend(mods.iter().map(|m| m.0.clone()));
            path.push(name.into());
            if cfg_test || name == "tests" {
                out.push(Target { row: row as u32, kind: Kind::Suite, name: name.into(), path });
            }
            mods.push((name.into(), depth));
            attr = None;
            cfg_test = false;
        } else if let Some(ty) = impl_type(body).or_else(|| body.strip_prefix("trait ").and_then(ident).map(Into::into))
        {
            opening = Some(ty);
            attr = None;
            cfg_test = false;
        } else if code {
            attr = None;
            cfg_test = false;
        }
        for c in line.chars() {
            match c {
                '{' => {
                    if let Some(ty) = opening.take() {
                        containers.push((ty, depth));
                    }
                    depth += 1;
                }
                '}' => {
                    depth -= 1;
                    while mods.last().is_some_and(|m| m.1 >= depth) {
                        mods.pop();
                    }
                    while containers.last().is_some_and(|m| m.1 >= depth) {
                        containers.pop();
                    }
                }
                ';' => opening = None,
                _ => {}
            }
        }
    }
    out
}

/// Go: tests, benchmarks, fuzz targets, examples and their subtests in `_test.go` files, `main`, and
/// `//go:generate` directives.
fn go(text: &str, rel: &str) -> Vec<Target> {
    let test_file = rel.ends_with("_test.go");
    crate::gotargets::targets(text).into_iter().filter(|t| t.kind != Kind::Test || test_file).collect()
}

pub(crate) fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

fn js_is_test_file(rel: &str) -> bool {
    let rel = rel.replace('\\', "/");
    let name = rel.rsplit('/').next().unwrap_or(&rel);
    let stem = ["test", "spec", "cy", "test-d", "spec-d"].iter().any(|k| {
        name.split('.').rev().nth(1) == Some(*k)
            && matches!(name.rsplit('.').next(), Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts"))
    });
    stem || rel.starts_with("__tests__/") || rel.contains("/__tests__/")
}

/// A file in a `test/` or `spec/` folder: where `node --test` and Mocha (`test/`) and Jasmine (`spec/`) look for tests
/// whatever a file's name. Files there without test calls have no targets.
fn in_test_folder(rel: &str) -> bool {
    let mut folders = rel.split('/').rev().skip(1);
    folders.any(|f| matches!(f, "test" | "spec"))
}

fn php(text: &str) -> Vec<Target> {
    // Classes go by their full name, as the results name them.
    let namespace = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("namespace "))
        .map(|n| n.trim_end_matches([';', '{', ' ']))
        .filter(|n| !n.is_empty());
    let tests = ide_host::mcp::phpunit_tests(text).into_iter();
    tests
        .map(|(row, class, method)| {
            let full = namespace.map_or_else(|| class.clone(), |n| format!("{n}\\{class}"));
            match method {
                Some(m) => Target { row, kind: Kind::Test, name: format!("{class}::{m}"), path: vec![full, m] },
                None => Target { row, kind: Kind::Suite, name: class, path: vec![full] },
            }
        })
        .collect()
}

/// The value of a Ruby string literal or the name of a constant, the way RSpec turns a `describe` argument into a
/// description; `None` for anything else (a hash, a variable, an interpolation).
fn rspec_arg(arg: &str) -> Option<String> {
    let arg = arg.trim();
    if let Some(q) = arg.chars().next().filter(|c| *c == '"' || *c == '\'') {
        let body = arg[1..].strip_suffix(q)?;
        if q == '"' && body.contains("#{") {
            return None;
        }
        let mut out = String::new();
        let mut chars = body.chars();
        while let Some(c) = chars.next() {
            match (c, q) {
                ('\\', _) => out.extend(chars.next()),
                _ => out.push(c),
            }
        }
        return Some(out);
    }
    let constant = arg.starts_with(|c: char| c.is_ascii_uppercase())
        && arg.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':');
    constant.then(|| arg.to_owned())
}

/// The arguments of a call up to its block (`do` or `{`), split at the commas outside strings and brackets.
fn call_args(rest: &str) -> Vec<String> {
    let (mut args, mut current, mut depth, mut quote) = (Vec::new(), String::new(), 0i32, None::<char>);
    let mut chars = rest.trim_start().strip_prefix('(').map_or(rest.trim_start(), |r| r).chars().peekable();
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            current.push(c);
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, c) if c == q => quote = None,
                _ => {}
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                current.push(c);
            }
            '(' | '[' => {
                depth += 1;
                current.push(c);
            }
            ')' | ']' if depth == 0 => break,
            ')' | ']' => {
                depth -= 1;
                current.push(c);
            }
            '{' if depth == 0 => break,
            ',' if depth == 0 => args.push(std::mem::take(&mut current)),
            '#' if depth == 0 => break,
            c => current.push(c),
        }
        if depth == 0
            && (current.ends_with(" do") || current == "do")
            && chars.peek().is_none_or(|c| c.is_whitespace() || *c == '|')
        {
            current.truncate(current.len() - 2);
            break;
        }
    }
    args.push(current);
    args.into_iter().map(|a| a.trim().to_owned()).filter(|a| !a.is_empty()).collect()
}

/// RSpec example groups (`describe`, `context`, `feature`) and examples (`it`, `specify`, `example`, `scenario`, and
/// their `x`/`f` forms), named as RSpec names them in its results.
fn rspec(text: &str) -> Vec<Target> {
    const GROUPS: [&str; 10] = [
        "describe",
        "context",
        "feature",
        "example_group",
        "xdescribe",
        "xcontext",
        "xfeature",
        "fdescribe",
        "fcontext",
        "ffeature",
    ];
    const EXAMPLES: [&str; 11] = [
        "it",
        "specify",
        "example",
        "scenario",
        "xit",
        "xspecify",
        "xexample",
        "xscenario",
        "fit",
        "fspecify",
        "fexample",
    ];
    let mut groups: Vec<(usize, String)> = Vec::new();
    let mut out = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while groups.last().is_some_and(|g| g.0 >= indent) {
            groups.pop();
        }
        let t = t.strip_prefix("RSpec.").or_else(|| t.strip_prefix("::RSpec.")).unwrap_or(t);
        let word: String = t.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let rest = &t[word.len()..];
        if !(rest.is_empty() || rest.starts_with([' ', '(', '{'])) {
            continue;
        }
        let block = rest.contains(" do") || rest.trim_end().ends_with("do") || rest.contains('{');
        if GROUPS.contains(&word.as_str()) && block {
            let parts: Vec<String> = call_args(rest).iter().map_while(|a| rspec_arg(a)).collect();
            if groups.is_empty() && parts.is_empty() {
                continue;
            }
            groups.push((indent, parts.join(" ")));
            let path: Vec<String> = groups.iter().map(|g| g.1.clone()).collect();
            out.push(Target {
                row: row as u32,
                kind: Kind::Suite,
                name: crate::testtree::rspec_description(&path),
                path,
            });
        } else if EXAMPLES.contains(&word.as_str()) && block && !groups.is_empty() {
            let description = call_args(rest).first().and_then(|a| rspec_arg(a));
            let mut path: Vec<String> = groups.iter().map(|g| g.1.clone()).collect();
            // An example without a description is named by RSpec after it has run: the line identifies it.
            path.push(description.unwrap_or_else(|| format!("example at line {}", row + 1)));
            out.push(Target {
                row: row as u32,
                kind: Kind::Test,
                name: crate::testtree::rspec_description(&path),
                path,
            });
        }
    }
    out
}

/// A Rakefile or `.rake` file.
fn is_rake_file(rel: &str) -> bool {
    let name = Path::new(rel).file_name().and_then(|n| n.to_str()).unwrap_or("");
    matches!(name, "Rakefile" | "rakefile" | "Rakefile.rb") || name.ends_with(".rake")
}

/// The tasks a Rakefile or `.rake` file declares, qualified by their `namespace` blocks (as `ide-run`'s
/// detection names them): `task :name`, `task name: deps`, `task "name"`, and the tasks of `Rake::TestTask`
/// and `RSpec::Core::RakeTask`. The path is `["rake", task]`.
fn rake(text: &str) -> Vec<Target> {
    fn name_of(rest: &str) -> Option<String> {
        let rest = rest.trim_start().trim_start_matches('(').trim_start();
        let name: String = if let Some(r) = rest.strip_prefix(':') {
            r.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect()
        } else if let Some(r) = rest.strip_prefix(['"', '\'']) {
            r.split(['"', '\'']).next()?.to_owned()
        } else {
            let n: String = rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
            if !rest[n.len()..].starts_with(':') {
                return None;
            }
            n
        };
        (!name.is_empty()).then_some(name)
    }
    let mut namespaces: Vec<(usize, String)> = Vec::new();
    let mut out: Vec<Target> = Vec::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while namespaces.last().is_some_and(|(i, _)| *i >= indent) {
            namespaces.pop();
        }
        if let Some(ns) = t.strip_prefix("namespace").and_then(name_of) {
            namespaces.push((indent, ns));
            continue;
        }
        let task = if let Some(rest) = t.strip_prefix("task ").or_else(|| t.strip_prefix("task(")) {
            name_of(rest)
        } else if let Some((_, rest)) =
            t.split_once("Rake::TestTask.new").or_else(|| t.split_once("RSpec::Core::RakeTask.new"))
        {
            Some(name_of(rest).unwrap_or_else(|| if t.contains("RSpec") { "spec".into() } else { "test".into() }))
        } else {
            None
        };
        let Some(task) = task else { continue };
        let full = namespaces.iter().map(|(_, n)| n.as_str()).chain([task.as_str()]).collect::<Vec<_>>().join(":");
        if !out.iter().any(|t| t.name == full) {
            out.push(Target { row: row as u32, kind: Kind::Main, name: full.clone(), path: vec!["rake".into(), full] });
        }
    }
    out
}

fn is_rake_target(t: &Target) -> bool {
    t.kind == Kind::Main && t.path.first().is_some_and(|p| p == "rake")
}

/// `#!/usr/bin/env ruby`, `#!/usr/bin/ruby -w` on the first line.
fn ruby_shebang(text: &str) -> bool {
    text.lines().next().is_some_and(|l| {
        l.starts_with("#!")
            && l.split(|c: char| c.is_whitespace() || c == '/').any(|w| w == "ruby" || w.starts_with("ruby3"))
    })
}

/// How a Ruby target runs (web `targetConfig` with the detected `rake test` or Minitest configuration): through the
/// project's `rake test` when its Rakefile has a test task, else `ruby -Ilib -Itest`, both through Bundler with a
/// Gemfile. Minitest's `--name=` names one test exactly, a class or a module by a pattern.
fn ruby_config(target: &Target, file: &Path, rel: &str) -> Option<(&'static str, String, Vec<String>, bool, PathBuf)> {
    // The nearest folder with a Gemfile, Rakefile or `.ruby-version` (a Rails app inside a monorepo), within the
    // project for a project file; else the project root, or the file's folder.
    let marked = |d: &&Path| ["Gemfile", "Rakefile", "gems.rb", ".ruby-version"].iter().any(|m| d.join(m).is_file());
    let root = if ide_core::host_path::is_absolute(rel, file) {
        file.parent()?.ancestors().find(marked).or(file.parent())?
    } else {
        let project = file.ancestors().nth(Path::new(rel).components().count())?;
        file.parent()?.ancestors().take_while(|d| d.starts_with(project)).find(marked).unwrap_or(project)
    };
    let rel = file.strip_prefix(root).ok()?.to_string_lossy().into_owned();
    let bundle = root.join("Gemfile").is_file() || root.join("gems.rb").is_file();
    let tool = |name: &str, args: Vec<String>| -> (String, Vec<String>) {
        if bundle {
            ("bundle".into(), ["exec".to_owned(), name.to_owned()].into_iter().chain(args).collect())
        } else {
            (name.into(), args)
        }
    };
    if is_rake_target(target) {
        let task = target.path.get(1)?.clone();
        let test = ["test", "spec"].iter().any(|t| task == *t || task.ends_with(&format!(":{t}")));
        let (command, args) = tool("rake", vec![task]);
        return Some(("rake", command, args, test, root.to_path_buf()));
    }
    if target.kind == Kind::Main {
        let (command, args) = tool("ruby", vec![rel]);
        return Some(("ruby", command, args, false, root.to_path_buf()));
    }
    if rel.ends_with("_spec.rb") {
        let (command, args) = tool("rspec", vec![format!("{rel}:{}", target.row + 1)]);
        return Some(("rspec", command, args, true, root.to_path_buf()));
    }
    let full = target.path.first()?;
    // A class's tests and those of the classes inside it (`Shelf::BookTest#test_x`, `Shelf::BookTest::Edge#test_y`);
    // a module's classes, declared inside it or as `class Shelf::BookTest`.
    let pattern = match target.kind {
        _ if crate::minitest::pattern(&target.path).is_some() => full.clone(),
        Kind::Test => format!("{full}#{}", target.path.get(1)?),
        _ => format!("/^{}(#|::)/", crate::testtree::escape_regex(full)),
    };
    let rake_test = ["Rakefile", "rakefile", "Rakefile.rb"].iter().map(|r| root.join(r)).any(|r| {
        std::fs::symlink_metadata(&r).is_ok_and(|m| m.is_file())
            && std::fs::read_to_string(r).is_ok_and(|t| t.lines().any(declares_rake_test))
    });
    let under_test = rel.starts_with("test/") || rel.starts_with("test\\");
    // TestTask expands TEST as a glob, then embeds it in a double-quoted shell command.
    // Use Ruby's literal argv for paths either layer could reinterpret.
    let literal =
        rel.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b) || (cfg!(windows) && b == b'\\'));
    let (kind, (command, args)) = if rake_test && under_test && literal {
        // Rake's TestTask runs the tests through a shell, which would read the pattern's `(`, `|` and `#`.
        let opts = crate::testtree::rake_word(&format!("--name={pattern}"));
        ("rake", tool("rake", vec!["test".into(), format!("TEST={rel}"), format!("TESTOPTS={opts}")]))
    } else {
        let mut args: Vec<String> =
            ["lib", "test"].iter().filter(|d| root.join(d).is_dir()).map(|d| format!("-I{d}")).collect();
        args.extend([rel, format!("--name={pattern}")]);
        ("ruby", tool("ruby", args))
    };
    Some((kind, command, args, true, root.to_path_buf()))
}

/// A Rakefile line declaring the `test` task: `Rake::TestTask.new`, `Rake::TestTask.new do |t|`,
/// `Rake::TestTask.new(:test)`, `Rake::TestTask.new(:test => :prepare)`, `Rake::TestTask.new(name: :test)`.
fn declares_rake_test(line: &str) -> bool {
    let Some(rest) = line.trim().strip_prefix("Rake::TestTask.new") else { return false };
    let rest = rest.trim_start();
    let args = match rest.strip_prefix('(') {
        Some(r) => r.split(')').next().unwrap_or(r).trim().to_owned(),
        // `Rake::TestTask.new :test do |t|` passes the name without parentheses.
        None => {
            let head = rest.split('{').next().unwrap_or(rest);
            head.split_whitespace().take_while(|w| *w != "do").collect::<Vec<_>>().join(" ")
        }
    };
    let args = args.as_str();
    if args.is_empty() {
        return true;
    }
    let name = args.strip_prefix("name:").map(str::trim_start).unwrap_or(args);
    let name = name.split([',', ' ', '=']).next().unwrap_or("").trim_matches(|c| c == ':' || c == '"' || c == '\'');
    name == "test"
}

/// Java and Kotlin: `@Test` methods, `main`, and their class as the suite; the class name carries the package.
fn jvm(text: &str, kotlin: bool) -> Vec<Target> {
    let package =
        text.lines().find_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim_end_matches(';').trim().to_owned());
    let qualify = |c: &str| package.as_ref().map_or_else(|| c.to_owned(), |p| format!("{p}.{c}"));
    let (mut out, mut class, mut pending) = (Vec::new(), None::<(String, u32)>, false);
    let mut suite_at = None;
    for (row, raw) in text.lines().enumerate() {
        let line = code_only(raw);
        let t = line.trim();
        let row = row as u32;
        if ["@Test", "@ParameterizedTest", "@RepeatedTest", "@TestFactory", "@org.junit.Test"]
            .iter()
            .any(|a| t.starts_with(a))
        {
            pending = true;
            if !(t.contains("void ") || t.contains("fun ")) {
                continue;
            }
        }
        let decl = strip(
            t,
            &["public", "private", "protected", "internal", "abstract", "final", "open", "static", "data", "sealed"],
        );
        if let Some(name) = decl.strip_prefix("class ").or_else(|| decl.strip_prefix("object ")).and_then(ident) {
            if class.is_none() {
                class = Some((qualify(name), row));
            }
            continue;
        }
        let method = if kotlin {
            t.split_once("fun ").and_then(|(_, r)| ident(r.trim_start_matches('`')))
        } else {
            t.split_once("void ").and_then(|(_, r)| ident(r))
        };
        if let Some(m) = method {
            if pending {
                let (c, at) = class.clone().unwrap_or_default();
                suite_at.get_or_insert((c.clone(), at));
                let simple = c.rsplit('.').next().unwrap_or(&c).to_owned();
                out.push(Target { row, kind: Kind::Test, name: format!("{simple}.{m}"), path: vec![c, m.into()] });
            } else if m == "main" && (kotlin && t.starts_with("fun main") || t.contains("static void main")) {
                let c = class.clone().map_or_else(String::new, |c| c.0);
                // A Kotlin `main` outside a class belongs to the file's `<File>Kt` class.
                let top_level = kotlin && !raw.starts_with([' ', '\t']);
                let path =
                    if top_level { vec![package.clone().unwrap_or_default(), "top-level".into()] } else { vec![c] };
                out.push(Target { row, kind: Kind::Main, name: "main".into(), path });
            }
            pending = false;
        } else if !t.is_empty() && !t.starts_with('@') && !t.starts_with("//") {
            pending = false;
        }
    }
    if let Some((c, at)) = suite_at {
        let simple = c.rsplit('.').next().unwrap_or(&c).to_owned();
        out.insert(0, Target { row: at, kind: Kind::Suite, name: simple, path: vec![c] });
        out.sort_by_key(|t| t.row);
    }
    out
}

const KOTEST_STYLES: [&str; 4] = ["FunSpec", "StringSpec", "DescribeSpec", "BehaviorSpec"];

/// The builder calls that name a test or a container in a Kotest spec style.
fn kotest_calls(style: &str) -> &'static [&'static str] {
    match style {
        "FunSpec" => &["test", "context"],
        "DescribeSpec" => &["describe", "context", "it"],
        "BehaviorSpec" => &["Given", "given", "When", "`when`", "Then", "then", "And", "and", "Context", "context"],
        _ => &[],
    }
}

/// The first string literal of `s` when it is plain text (no template); `s` starts at its quote.
fn literal(s: &str) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut chars = s.strip_prefix('"')?.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((out, &s[i + 2..])),
            '$' => return None,
            '\\' => out.push(match chars.next()?.1 {
                'n' => '\n',
                't' => '\t',
                c => c,
            }),
            c => out.push(c),
        }
    }
    None
}

/// The test a line of a Kotest spec names: `test("x")`, `describe("x")`, `Given("x")`, a StringSpec `"x" {`.
fn kotest_name(t: &str, style: &str) -> Option<String> {
    if style == "StringSpec" {
        let (name, rest) = literal(t)?;
        let rest = rest.trim_start();
        return (rest.starts_with('{') || rest.starts_with(".config(")).then_some(name);
    }
    let call =
        kotest_calls(style).iter().find(|c| t.strip_prefix(**c).is_some_and(|r| r.trim_start().starts_with('(')))?;
    let (name, _) = literal(t[call.len()..].trim_start()[1..].trim_start())?;
    Some(name)
}

/// The row a line of a `withData(…)` call names: a string, or the key of a `"key" to value` pair.
fn data_row(t: &str) -> Option<String> {
    let (name, rest) = literal(t)?;
    let rest = rest.trim_start();
    (rest.is_empty() || rest.starts_with(',') || rest.starts_with(')') || rest.starts_with("to ")).then_some(name)
}

/// Kotest specs (FunSpec, StringSpec, DescribeSpec, BehaviorSpec): the spec as the suite, then its containers and
/// tests by name, nested ones under their containers (`[spec, outer, …, test]`), and the literal rows of
/// `withData`.
fn kotest(text: &str) -> Vec<Target> {
    static SPEC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"^\s*(?:(?:public|internal|private|open|abstract)\s+)*class\s+(\w+)\s*(?:\([^)]*\))?\s*:\s*(?:io\.kotest\.core\.spec\.style\.)?(\w+)\b",
        )
        .unwrap()
    });
    let package =
        text.lines().find_map(|l| l.trim().strip_prefix("package ")).map(|p| p.trim_end_matches(';').trim().to_owned());
    let mut out: Vec<Target> = Vec::new();
    // The spec: its class, style and the depth its body closes at; the open containers: (depth, name, target).
    let mut spec: Option<(String, &str, i32)> = None;
    let mut open: Vec<(i32, String, usize)> = Vec::new();
    let (mut depth, mut rows) = (0i32, None::<i32>);
    for (row, raw) in text.lines().enumerate() {
        let row = row as u32;
        let code = code_only(raw);
        let t = raw.trim();
        let before = depth;
        let parens = code.matches('(').count() as i32 - code.matches(')').count() as i32;
        depth += code.matches('{').count() as i32 - code.matches('}').count() as i32;
        open.retain(|o| o.0 <= before);
        if spec.as_ref().is_some_and(|s| before <= s.2) {
            spec = None;
        }
        if let Some(m) = SPEC.captures(raw).filter(|m| KOTEST_STYLES.contains(&&m[2])) {
            let class = package.as_ref().map_or_else(|| m[1].to_owned(), |p| format!("{p}.{}", &m[1]));
            out.push(Target { row, kind: Kind::Suite, name: m[1].to_owned(), path: vec![class.clone()] });
            let style = KOTEST_STYLES.iter().copied().find(|s| *s == &m[2]).unwrap_or_default();
            spec = Some((class, style, before));
            open.clear();
            continue;
        }
        let Some((class, style, _)) = spec.clone() else { continue };
        if let Some(inside) = rows.as_mut() {
            *inside += parens;
            if *inside <= 0 {
                rows = None;
            }
            if let Some(name) = data_row(t) {
                out.push(target_under(&class, &open, name, row));
            }
            continue;
        }
        if t.starts_with("withData(") && parens > 0 {
            rows = Some(parens);
            continue;
        }
        let Some(name) = kotest_name(t, style) else { continue };
        if let Some(parent) = open.last() {
            out[parent.2].kind = Kind::Suite;
        }
        out.push(target_under(&class, &open, name.clone(), row));
        if depth > before {
            open.push((depth, name, out.len() - 1));
        }
    }
    out
}

fn target_under(class: &str, open: &[(i32, String, usize)], name: String, row: u32) -> Target {
    let simple = class.rsplit('.').next().unwrap_or(class);
    let names: Vec<String> = open.iter().map(|o| o.1.clone()).chain([name]).collect();
    Target {
        row,
        kind: Kind::Test,
        name: format!("{simple} > {}", names.join(" > ")),
        path: std::iter::once(class.to_owned()).chain(names).collect(),
    }
}

/// The `kotest_filter_tests` pattern that runs the test at `names` (outer containers first) and everything in it.
/// Kotest matches the whole test path (`outer -- inner`) and every container on the way, and reads `*` as any text
/// and `,` as a separator.
pub fn kotest_filter(names: &[String]) -> String {
    let escape = |n: &str| {
        n.chars()
            .map(|c| match c {
                '*' | ',' => ".".to_owned(),
                c if "\\.+?^$(){}[]|".contains(c) => format!("\\{c}"),
                c => c.to_string(),
            })
            .collect::<String>()
    };
    let mut names = names.iter().rev();
    let Some(last) = names.next() else { return String::new() };
    names.fold(format!("{}( -- *)?", escape(last)), |inner, n| format!("{}( -- {inner})?", escape(n)))
}

fn cpp(text: &str) -> Vec<Target> {
    let mut out: Vec<Target> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| is_c_main(l))
        .map(|(row, _)| Target { row: row as u32, kind: Kind::Main, name: "main".into(), path: Vec::new() })
        .collect();
    out.extend(crate::cpptests::declarations(text).into_iter().map(|t| Target {
        row: t.line,
        kind: Kind::Test,
        name: t.path.join("."),
        path: t.path,
    }));
    out.sort_by_key(|t| t.row);
    out
}

/// `int main(` / `void main(` at the start of a line (web: `standaloneTargets`).
fn is_c_main(line: &str) -> bool {
    let t = line.trim_start();
    let Some(after) = t.strip_prefix("int").or_else(|| t.strip_prefix("void")) else { return false };
    let rest = after.trim_start();
    rest.len() < after.len() && rest.strip_prefix("main").is_some_and(|r| r.trim_start().starts_with('('))
}

/// A C or C++ source file, whose targets run through the CMake target that builds it.
pub fn is_native(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("c" | "cc" | "cpp" | "cxx" | "c++"))
}

/// Whether a CMake target's `cmakeSources` (canonical absolute paths, one per line) list `file`.
fn builds(config: &RunConfig, file: &Path, canonical: &Option<std::path::PathBuf>) -> bool {
    let Some(sources) = config.extras.params.get("cmakeSources") else { return false };
    let file = file.to_string_lossy().replace('\\', "/");
    let canonical = canonical.as_ref().map(|c| c.to_string_lossy().replace('\\', "/"));
    sources.lines().any(|s| s == file || canonical.as_deref() == Some(s))
}

/// The CMake target that runs a C / C++ `kind` of `file` (web: `cmakeTargets`, `cppTestExecutable`): for a test, the
/// GoogleTest, Catch2 or doctest executable built from it; for `main`, its application.
pub fn native_owner<'a>(kind: Kind, file: &Path, configs: &'a [RunConfig]) -> Option<&'a RunConfig> {
    let canonical = file.canonicalize().ok().filter(|c| c != file);
    let mut owners = configs.iter().filter(|c| builds(c, file, &canonical));
    match kind {
        Kind::Test => owners.find(|c| {
            c.extras
                .test_runner
                .as_deref()
                .and_then(crate::cpptests::CppFramework::from_runner)
                .is_some_and(|f| f != crate::cpptests::CppFramework::Ctest)
        }),
        _ => {
            let owners: Vec<&RunConfig> = owners.collect();
            owners.iter().find(|c| !c.is_test).or(owners.first()).copied()
        }
    }
}

/// The configuration that runs a C / C++ target (web: `cppTestProduction`): the CMake target, for a test with its
/// framework's filter for the declaration that `line` starts with (its arguments may be wrapped into the next lines).
pub fn native_config(target: &Target, file: &Path, rel: &str, line: &str, configs: &[RunConfig]) -> Option<RunConfig> {
    let owner = native_owner(target.kind, file, configs)?;
    if target.kind != Kind::Test {
        return Some(owner.clone());
    }
    let framework = crate::cpptests::CppFramework::from_runner(owner.extras.test_runner.as_deref()?)?;
    let test = crate::cpptests::declarations(line).into_iter().next().filter(|t| t.line == 0)?;
    let mut config = owner.clone();
    config.id = format!("context:target:{}:{rel}:{}", owner.id, test.path.join("/"));
    config.name = target.name.clone();
    config.args.extend(crate::cpptests::filter(framework, &test));
    config.detected = true;
    Some(config)
}

pub fn is_gleam(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "gleam")
}

/// The configuration of the nearest `gleam.toml` project that runs the file at `rel`: `gleam test` for any file under
/// its `test/`, `gleam run` for its main module.
pub fn gleam_config(rel: &str, configs: &[RunConfig]) -> Option<RunConfig> {
    let rel = slashes(rel);
    let nearest = configs
        .iter()
        .filter(|c| c.kind == "gleam" && c.detected)
        .filter_map(|c| {
            let module = c.extras.module.as_deref().unwrap_or_default();
            let inner = if module.is_empty() { &*rel } else { rel.strip_prefix(module)?.strip_prefix('/')? };
            Some((module.len(), inner, c))
        })
        .collect::<Vec<_>>();
    let depth = nearest.iter().map(|(depth, ..)| *depth).max()?;
    let runs = |inner: &str, c: &RunConfig| {
        if inner.starts_with("test/") { c.is_test } else { c.extras.params.get("source").is_some_and(|s| s == inner) }
    };
    nearest.into_iter().find(|(d, inner, c)| *d == depth && runs(inner, c)).map(|(.., c)| c.clone())
}

/// A Gleam file's `pub fn main`; a file below a `test/` folder without one runs as a whole.
fn gleam(text: &str, rel: &str) -> Vec<Target> {
    let main = text.lines().position(|l| {
        let mut words = l.split_whitespace();
        l.starts_with("pub")
            && (words.next(), words.next()) == (Some("pub"), Some("fn"))
            && words.collect::<String>().starts_with("main(")
    });
    let test = rel.starts_with("test/") || rel.contains("/test/");
    let name = if test { "gleam test" } else { "gleam run" };
    let row = main.or(test.then_some(0));
    row.map(|row| Target { row: row as u32, kind: Kind::Main, name: name.into(), path: Vec::new() })
        .into_iter()
        .collect()
}

/// The configuration that runs the `main` of a C or C++ file no CMake target builds (web: `compiled`): the file is
/// compiled on its own into the run cache by a before launch step, so Debug launches the same binary.
pub fn single_file_config(file: &Path, rel: &str) -> Option<RunConfig> {
    let c = file.extension().and_then(|e| e.to_str()) == Some("c");
    let tools: &[&str] = if c { &["clang", "gcc", "cc"] } else { &["clang++", "g++", "c++"] };
    let search = ide_core::tool_path::search_path();
    let compiler =
        tools.iter().copied().find(|t| ide_core::process::find_executable(t, &search).is_some()).unwrap_or(tools[2]);
    let params = [
        ("file", file.to_string_lossy().into_owned()),
        ("compiler", compiler.to_owned()),
        ("flags", if c { "" } else { "-std=c++17" }.to_owned()),
    ];
    let config = RunConfig {
        id: format!("context:file:{rel}"),
        name: file.file_name()?.to_string_lossy().into_owned(),
        kind: "cc".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras: Default::default(),
    };
    let ty = crate::runtypes::type_for("cc")?;
    Some(ty.apply(config, params.iter().map(|(k, v)| ((*k).to_owned(), v.clone())).collect()))
}

/// The configuration that runs a Rust file no Cargo package owns: `rustc` compiles it into the run cache by a before
/// launch step (with the test harness for `test`), then the binary runs with `args`; Debug launches the same binary.
pub fn rustc_config(file: &Path, id: String, name: String, test: bool, args: &[String]) -> Option<RunConfig> {
    let ty = crate::runtypes::type_for("rustc")?;
    let mut params = ty.new_params();
    params.insert("file".into(), file.to_string_lossy().into_owned());
    params.insert("programArgs".into(), crate::run::join_args(args));
    if test {
        params.insert("test".into(), "true".into());
    }
    let config = RunConfig {
        id,
        name,
        kind: "rustc".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: test,
        debug_adapter: Some("codelldb".into()),
        allow_parallel: false,
        extras: Default::default(),
    };
    Some(ty.apply(config, params))
}

/// What a play icon of a loose Rust file runs; nothing for a doctest or benchmark, which only Cargo runs.
fn loose_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let (test, args) = match target.kind {
        Kind::Main => (false, Vec::new()),
        Kind::Test => (true, vec![target.path.join("::"), "--exact".to_owned()]),
        Kind::Suite if target.path.is_empty() => (true, Vec::new()),
        Kind::Suite => (true, vec![target.path.join("::") + "::"]),
        _ => return None,
    };
    let id = format!("gutter:{rel}:{}", target.name);
    rustc_config(file, id, format!("{} {}", if test { "Test" } else { "Run" }, target.name), test, &args)
}

fn is_package_json(rel: &str) -> bool {
    rel.rsplit(['/', '\\']).next() == Some("package.json")
}

/// The scripts of a `package.json`: (row of the key, script name), read from the text so the rows are the editor's.
pub fn package_scripts(text: &str) -> Vec<(u32, String)> {
    enum Open {
        Object { key_next: bool, scripts: bool },
        Array,
    }
    let mut out = Vec::new();
    let mut stack: Vec<Open> = Vec::new();
    let (mut row, mut key, mut scripts_next) = (0u32, None::<(u32, String)>, false);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '\n' => row += 1,
            '"' => {
                let (start, mut s) = (row, String::new());
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => s.extend(chars.next()),
                        '"' => break,
                        '\n' => row += 1,
                        c => s.push(c),
                    }
                }
                if let Some(Open::Object { key_next: true, .. }) = stack.last() {
                    key = Some((start, s));
                }
            }
            ':' => {
                if let (Some((at, name)), Some(Open::Object { key_next, scripts })) = (key.take(), stack.last_mut()) {
                    *key_next = false;
                    if *scripts {
                        out.push((at, name.clone()));
                    }
                    scripts_next = stack.len() == 1 && name == "scripts";
                }
            }
            '{' => stack.push(Open::Object { key_next: true, scripts: std::mem::take(&mut scripts_next) }),
            '[' => {
                scripts_next = false;
                stack.push(Open::Array);
            }
            '}' | ']' => {
                stack.pop();
            }
            ',' => {
                scripts_next = false;
                if let Some(Open::Object { key_next, .. }) = stack.last_mut() {
                    *key_next = true;
                }
            }
            _ => {}
        }
    }
    out
}

/// Whether run icons are looked for in files like `path`; also scripts without an extension in `bin/` or `exe/`
/// (a Ruby shebang gives them a Run icon).
pub fn has_language(path: &Path) -> bool {
    let name = path.to_string_lossy();
    if is_rake_file(&name)
        || is_package_json(&name)
        || crate::makefile::is_makefile(&name)
        || is_native(path)
        || is_gleam(path)
        || crate::compose::is_yaml(path)
        || crate::terraform::is_terraform(&name)
    {
        return true;
    }
    if path.extension().is_none() {
        return path.parent().and_then(|d| d.file_name()).is_some_and(|d| d == "bin" || d == "exe");
    }
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(
            "rs" | "go"
                | "py"
                | "js"
                | "jsx"
                | "ts"
                | "tsx"
                | "mjs"
                | "cjs"
                | "mts"
                | "cts"
                | "php"
                | "rb"
                | "java"
                | "kt"
                | "kts"
                | "cs"
                | "http"
                | "rest"
                | "swift"
        )
    )
}

/// One play icon per request of an `.http` file, on its request line.
fn http(text: &str) -> Vec<Target> {
    ide_http::parse::requests(text)
        .unwrap_or_default()
        .into_iter()
        .map(|r| Target {
            row: r.line,
            kind: Kind::Http,
            name: r.name.unwrap_or_else(|| format!("{} {}", r.method, r.url)),
            path: Vec::new(),
        })
        .collect()
}

/// Compose Up on `services:` and on each service of a Docker Compose file.
fn compose(rel: &str, text: &str) -> Vec<Target> {
    if !crate::compose::is_compose(Path::new(rel), text) {
        return Vec::new();
    }
    crate::compose::targets(text)
        .into_iter()
        .map(|t| Target { row: t.row, kind: Kind::Compose, name: t.service.unwrap_or_default(), path: Vec::new() })
        .collect()
}

/// `rel` with `/` separators: the layouts targets are found by are written with them, also on Windows.
fn slashes(rel: &str) -> std::borrow::Cow<'_, str> {
    if rel.contains('\\') { rel.replace('\\', "/").into() } else { rel.into() }
}

/// [`find`] for the file at `file`: a Rust file no Cargo package owns runs on its own, so it has a `main` target and
/// tests without a module prefix, and no doctests or benchmarks (only Cargo runs those).
pub fn find_at(file: &Path, rel: &str, text: &str) -> Vec<Target> {
    find_as(rel, text, file.extension().is_some_and(|e| e == "rs") && is_loose(file))
}

/// [`find_at`] where `loose` (from [`is_loose`], which reads the disk) is already known.
pub fn find_as(rel: &str, text: &str, loose: bool) -> Vec<Target> {
    if loose && text.len() <= MAX_SCAN {
        let mut found = rust(text, &slashes(rel), true);
        found.retain(|t| !matches!(t.kind, Kind::Bench | Kind::Doctest));
        return found;
    }
    find(rel, text)
}

/// Whether `file` is an existing `.rs` file that no Cargo package owns: none of the folders above it, up to the root
/// of the disk, has a `Cargo.toml` with a `[package]`. A manifest that cannot be read or parsed counts as a package
/// (Cargo keeps the file), a virtual workspace's does not.
pub fn is_loose(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "rs")
        && file.is_file()
        && file.ancestors().skip(1).all(|dir| match std::fs::read_to_string(dir.join("Cargo.toml")) {
            Ok(text) => toml::from_str::<toml::Value>(&text).is_ok_and(|m| m.get("package").is_none()),
            Err(e) => e.kind() == std::io::ErrorKind::NotFound,
        })
}

/// The target that runs a loose file's tests as a whole (a Suite with no path), for a file with tests and no `main`.
pub fn loose_whole(found: &[Target], file: &Path, loose: bool) -> Option<Target> {
    let tests = found.iter().any(|t| t.kind == Kind::Test);
    let main = found.iter().any(|t| t.kind == Kind::Main);
    let name = file.file_name()?.to_string_lossy().into_owned();
    (tests && !main && loose).then_some(Target { row: 0, kind: Kind::Suite, name, path: Vec::new() })
}

/// The targets of `text`, a file at `rel` (relative to the project); empty for languages without any.
pub fn find(rel: &str, text: &str) -> Vec<Target> {
    if text.len() > MAX_SCAN {
        return Vec::new();
    }
    let rel = &*slashes(rel);
    if is_rake_file(rel) {
        return rake(text);
    }
    if is_package_json(rel) {
        return package_scripts(text)
            .into_iter()
            .map(|(row, name)| Target { row, kind: Kind::Script, name, path: Vec::new() })
            .collect();
    }
    if crate::makefile::is_makefile(rel) {
        return crate::makefile::rules(text)
            .into_iter()
            .map(|(row, name)| Target { row, kind: Kind::Make, name, path: Vec::new() })
            .collect();
    }
    if crate::compose::is_yaml(Path::new(rel)) {
        return compose(rel, text);
    }
    if crate::terraform::is_terraform(rel) {
        return crate::terraform::targets(text);
    }
    match Path::new(rel).extension().and_then(|e| e.to_str()) {
        Some("rs") => rust(text, rel, false),
        Some("go") => go(text, rel),
        Some("py") => crate::python::targets(text),
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts")
            if js_is_test_file(rel) || in_test_folder(rel) =>
        {
            crate::jstargets::targets(text)
        }
        Some("php") if rel.ends_with("Test.php") || rel.starts_with("test") || rel.contains("/test") => php(text),
        Some("rb") if rel.ends_with("_spec.rb") => rspec(text),
        Some("rb")
            if rel.ends_with("_test.rb")
                || rel.contains("test_")
                || rel.starts_with("test")
                || rel.contains("/test") =>
        {
            crate::minitest::targets(text)
        }
        Some("rb") | None if ruby_shebang(text) => {
            vec![Target { row: 0, kind: Kind::Main, name: "main".into(), path: Vec::new() }]
        }
        Some("java") => jvm(text, false),
        Some("kt") if text.contains("io.kotest") => {
            let mut found = kotest(text);
            let rows: Vec<u32> = found.iter().map(|t| t.row).collect();
            found.extend(jvm(text, true).into_iter().filter(|t| !rows.contains(&t.row)));
            found.sort_by_key(|t| t.row);
            found
        }
        Some("kts") if rel.ends_with(".gradle.kts") => Vec::new(),
        // A `main` in a script is no entry point: the script itself runs.
        Some("kts") => {
            let name = rel.rsplit('/').next().unwrap_or(rel).to_owned();
            let main = Target { row: 0, kind: Kind::Main, name, path: Vec::new() };
            std::iter::once(main).chain(jvm(text, true).into_iter().filter(|t| t.kind != Kind::Main)).collect()
        }
        Some("kt") => jvm(text, true),
        Some("cs") => crate::csharptargets::targets(text),
        Some("http" | "rest") => http(text),
        Some("gleam") => gleam(text, rel),
        Some("swift") => crate::swift::targets(text, rel),
        Some("c" | "cc" | "cpp" | "cxx" | "c++") => cpp(text),
        _ => Vec::new(),
    }
}

pub fn label(t: &Target) -> String {
    match t.kind {
        Kind::Main if is_script(t) || is_rake_target(t) || t.name != "main" => t.name.clone(),
        Kind::Main => "main".into(),
        Kind::Generate => "go generate".into(),
        Kind::Compose if t.name.is_empty() => "All Services".into(),
        _ => t.name.clone(),
    }
}

pub fn title(t: &Target) -> String {
    if is_rake_target(t) {
        return format!("Run 'rake {}'", t.name);
    }
    match t.kind {
        Kind::Main if is_script(t) || t.name != "main" => format!("Run '{}'", t.name),
        Kind::Main => "Run 'main'".into(),
        Kind::Generate => "Run 'go generate'".into(),
        Kind::Suite => format!("Run tests of '{}'", t.name),
        Kind::Test | Kind::Http | Kind::Script | Kind::Make | Kind::Terraform => format!("Run '{}'", t.name),
        Kind::Bench if t.path.is_empty() => format!("Run benchmarks of '{}'", t.name),
        Kind::Bench => format!("Run benchmark '{}'", t.name),
        Kind::Doctest => format!("Run doctest '{}'", t.name),
        Kind::Compose => crate::compose::title(Some(t.name.as_str()).filter(|n| !n.is_empty())),
    }
}

/// A JavaScript or TypeScript file that is not a test or a declaration file runs as a script (`Run 'index.ts'`,
/// `Run 'main.js'`). A `.tsx` file counts by its name here; [`script_in`] also asks that it has no JSX.
pub fn script(rel: &str) -> Option<Target> {
    let name = Path::new(rel).file_name()?.to_str()?;
    let ext = Path::new(rel).extension()?.to_str()?;
    let declaration = [".d.ts", ".d.mts", ".d.cts"].iter().any(|d| name.ends_with(d));
    (matches!(ext, "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs") && !declaration && !js_is_test_file(rel))
        .then(|| Target { row: 0, kind: Kind::Main, name: name.to_owned(), path: Vec::new() })
}

/// [`script`] for a file whose text is `text`: a `.tsx` file runs as a script only when it has no JSX.
pub fn script_in(rel: &str, text: &str) -> Option<Target> {
    script(rel).filter(|_| !rel.ends_with(".tsx") || !has_jsx(text))
}

/// Whether `text` has a JSX element: a closing tag (`</div`, `</>`), a self-closing one (`/>`) or a fragment (`<>`).
/// Type arguments (`Array<T>`) and comparisons have none of these.
pub fn has_jsx(text: &str) -> bool {
    static JSX: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"</[A-Za-z>]|/>|<>").unwrap());
    text.lines().filter(|l| !l.trim_start().starts_with("//")).any(|l| JSX.is_match(l))
}

fn is_script(t: &Target) -> bool {
    t.kind == Kind::Main && t.path.is_empty() && script(&t.name).is_some()
}

fn is_js(rel: &str) -> bool {
    matches!(Path::new(rel).extension().and_then(|e| e.to_str()), Some("js" | "mjs" | "cjs"))
}

/// How a TypeScript file runs, as the web version picks it (`jsRuntime` of `features/run/producers.ts`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TsRuntime {
    /// Node.js strips the types itself (23.6+, 22.18+).
    Node,
    /// Node.js 22.6-22.17 and 23.0-23.5: `--experimental-strip-types`.
    NodeFlag,
    /// The project's (or the PATH's) tsx or ts-node.
    Runner(std::path::PathBuf),
    /// Nothing that runs TypeScript was found: `npx tsx`.
    Npx,
}

/// `node`'s `--version` (`v22.23.5`), whether it strips types: natively, behind the flag, or not at all.
pub fn node_type_stripping(version: &str) -> Option<TsRuntime> {
    let mut parts = version.trim().trim_start_matches('v').split('.').map(|p| p.parse::<u32>().ok());
    let (major, minor) = (parts.next()??, parts.next()??);
    if major > 23 || (major == 23 && minor >= 6) || (major == 22 && minor >= 18) {
        Some(TsRuntime::Node)
    } else if (major == 22 && minor >= 6) || major == 23 {
        Some(TsRuntime::NodeFlag)
    } else {
        None
    }
}

/// Node.js with type stripping first, then tsx and ts-node, then `npx tsx`; a Node version that is unknown counts as one
/// that cannot strip types, and so does a file that needs more than stripping (`transform`, see [`needs_transform`]).
pub fn ts_runtime(
    node: Option<&str>,
    transform: bool,
    tsx: Option<std::path::PathBuf>,
    ts_node: Option<std::path::PathBuf>,
) -> TsRuntime {
    if let Some(strip) = node.filter(|_| !transform).and_then(node_type_stripping) {
        return strip;
    }
    match tsx.or(ts_node) {
        Some(runner) => TsRuntime::Runner(runner),
        None => TsRuntime::Npx,
    }
}

/// Whether `text` holds TypeScript that Node.js rejects when it only strips types: enums, namespaces and modules with a
/// body, parameter properties, `import x = require()` and `export =`.
pub fn needs_transform(text: &str) -> bool {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?m)^\s*(?:export\s+)?(?:(?:const\s+)?enum\s+[\w$]|(?:namespace|module)\s+[\w$.]+\s*\{",
            r"|import\s+[\w$]+\s*=\s*require\s*\()|^\s*export\s*=",
            r"|\bconstructor\s*\([^)]*\b(?:public|private|protected|readonly|override)\s+[\w$]",
        ))
        .unwrap()
    });
    RE.is_match(text)
}

/// How long `node --version` may take (a version manager installing the version a project asks for) before the
/// version counts as unknown and `node` is stopped.
const NODE_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// A pending or finished version probe. A project interpreter change invalidates the previous result.
struct NodeProbe {
    interpreter: Option<PathBuf>,
    version: Option<Option<String>>,
}

type NodeVersions = std::collections::HashMap<PathBuf, NodeProbe>;
static NODE_VERSIONS: LazyLock<std::sync::Mutex<NodeVersions>> = LazyLock::new(Default::default);

fn node_versions() -> std::sync::MutexGuard<'static, NodeVersions> {
    NODE_VERSIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `node --version` of the Node.js a script started in `dir` runs with: the one the launcher finds on that folder's
/// search path.
/// `None` when `node` did not answer in time: that is not an answer to remember.
fn ask_node_version(dir: &Path, interpreter: Option<&Path>) -> Option<Option<String>> {
    // Run prepends the project SDK to PATH. In particular .nvmrc can select a Node
    // that still needs --experimental-strip-types even when the global Node does not.
    let mut settings = ide_core::settings::Settings::default();
    if let Some(path) = interpreter {
        settings.languages.node.interpreter = path.to_string_lossy().into_owned();
    }
    let Some(node) = ide_sdk::apply::node_dir(dir, &settings)
        .and_then(|bin| ide_core::process::find_executable("node", bin.as_os_str()))
        .or_else(|| ide_core::process::find_executable("node", &ide_core::tool_path::search_path_in(dir)))
    else {
        return Some(None);
    };
    probe_version(std::process::Command::new(node), dir, NODE_PROBE_TIMEOUT)
}

/// What `command --version` prints (`Some(None)` when it exits with an error), or `None` when it outlives `timeout`.
fn probe_version(
    mut command: std::process::Command,
    dir: &Path,
    timeout: std::time::Duration,
) -> Option<Option<String>> {
    const NODE: ide_core::cli_process::CliTool =
        ide_core::cli_process::CliTool::new("node", ide_core::cli_process::Decoding::Utf8Lossy);
    command.arg("--version").current_dir(dir);
    let out = NODE.run(command, timeout, None).ok()?;
    Some(out.success.then(|| out.stdout.trim().to_owned()))
}

/// The Node.js version [`warm_node_version`] found for scripts started in `dir`: `None` until it answered,
/// `Some(None)` when there is no `node` there or it did not answer in time.
pub fn node_version_of(dir: &Path) -> Option<Option<String>> {
    node_versions().get(dir)?.version.clone()
}

fn claim_node_version(dir: &Path, interpreter: Option<&Path>) -> bool {
    let mut versions = node_versions();
    if versions.get(dir).is_some_and(|probe| probe.interpreter.as_deref() == interpreter) {
        return false;
    }
    versions.insert(dir.to_path_buf(), NodeProbe { interpreter: interpreter.map(Path::to_owned), version: None });
    true
}

fn record_node_version(dir: &Path, interpreter: Option<&Path>, version: Option<String>) {
    if let Some(probe) = node_versions().get_mut(dir)
        && probe.interpreter.as_deref() == interpreter
    {
        probe.version = Some(version);
    }
}

/// The project's configured Node.js, resolved against the project, once it is trusted; `None` while it is not: an
/// untrusted project's configured executable must not be run, even to ask for its version.
pub(crate) fn trusted_node_interpreter(backend: &crate::backend::Backend) -> Option<Option<PathBuf>> {
    let project = backend.host.project(&backend.window).ok()?;
    project.is_trusted().then(|| {
        project.settings.read_effective(|s| ide_sdk::apply::setting_path(&project.root, &s.languages.node.interpreter))
    })
}

pub(crate) fn warm_project_node_version(dir: &Path, backend: &crate::backend::Backend) {
    if let Some(interpreter) = trusted_node_interpreter(backend) {
        warm_node_version_with(dir, interpreter);
    }
}

/// Probes a folder outside an open editor using its version manager or PATH.
pub fn warm_node_version(dir: &Path) {
    warm_node_version_with(dir, None);
}

/// Keep SDK discovery and the subprocess off the UI thread. Ignore a late reply for an old SDK.
fn warm_node_version_with(dir: &Path, interpreter: Option<PathBuf>) {
    if !claim_node_version(dir, interpreter.as_deref()) {
        return;
    }
    let dir = dir.to_path_buf();
    std::thread::spawn(move || {
        if let Some(version) = ask_node_version(&dir, interpreter.as_deref()) {
            record_node_version(&dir, interpreter.as_deref(), version);
        }
    });
}

/// Whether `config` is a generated TypeScript script that runs through `npx tsx`, which it may only have been given
/// because the Node.js version of its folder was not known when it was built. Decided by the configuration alone: the
/// version may arrive at any moment between building it and starting it.
pub fn awaits_node_version(config: &RunConfig) -> bool {
    config.id.starts_with("gutter:")
        && config.kind == "node"
        && config.command == "npx"
        && config.args.first().is_some_and(|a| a == "tsx")
}

/// [`script_config`] again with the Node.js version of the folder of `config` (see [`awaits_node_version`]), asked for
/// when it is not known yet. Blocks for the probe: call it off the UI thread. A probe that times out leaves `config`.
pub fn with_node_version(config: RunConfig, interpreter: Option<PathBuf>) -> RunConfig {
    let rebuilt = || {
        let package = config.cwd.as_ref()?.to_path_buf();
        let rel = config.id.strip_prefix("gutter:")?.strip_suffix(&format!(":{}", config.name))?;
        let version = match node_version_of(&package) {
            Some(version) => version,
            None => {
                claim_node_version(&package, interpreter.as_deref());
                let version = ask_node_version(&package, interpreter.as_deref())?;
                record_node_version(&package, interpreter.as_deref(), version.clone());
                version
            }
        };
        script_config_with(&script(rel)?, &package.join(config.args.last()?), rel, None, version)
    };
    if awaits_node_version(&config) { rebuilt().unwrap_or(config) } else { config }
}

/// The folder a TypeScript file at `rel` runs from: that of its nearest `package.json` in the project, else its own.
pub fn script_dir<'a>(file: &'a Path, rel: &str) -> Option<&'a Path> {
    let dir = file.parent()?;
    let depth = Path::new(rel).components().count();
    Some(file.ancestors().skip(1).take(depth).find(|d| d.join("package.json").is_file()).unwrap_or(dir))
}

/// Runs a JavaScript file with `node` and a TypeScript file from [`script_dir`] with the runtime of [`ts_runtime`]: the Node.js version known for that
/// folder (it never waits for [`warm_node_version`]), whether `text` (else the file's) needs more than stripping types,
/// and the project's tsx or ts-node (`node_modules/.bin`, as the platform names them).
pub fn script_config(target: &Target, file: &Path, rel: &str, text: Option<&str>) -> Option<RunConfig> {
    let node = node_version_of(script_dir(file, rel)?).flatten();
    script_config_with(target, file, rel, text, node)
}

fn script_config_with(
    target: &Target,
    file: &Path,
    rel: &str,
    text: Option<&str>,
    node: Option<String>,
) -> Option<RunConfig> {
    let package = script_dir(file, rel)?;
    let root = file.ancestors().nth(Path::new(rel).components().count())?;
    let mut arg = file.strip_prefix(package).ok()?.to_string_lossy().into_owned();
    // `node -demo.ts` reads an option.
    if arg.starts_with('-') {
        arg = format!("./{arg}");
    }
    let read;
    let text = match text {
        Some(text) => text,
        None => {
            read = std::fs::read_to_string(file).unwrap_or_default();
            &read
        }
    };
    let bin = |name: &str| ide_run::wrap::node_bin(name, package, root);
    // Node's type stripping does not take `.tsx` files.
    let node = node.filter(|_| !rel.ends_with(".tsx"));
    let runtime = if is_js(rel) {
        TsRuntime::Node
    } else {
        ts_runtime(node.as_deref(), needs_transform(text), bin("tsx"), bin("ts-node"))
    };
    let (command, args) = match runtime {
        TsRuntime::Node => ("node".to_owned(), vec![arg]),
        TsRuntime::NodeFlag => ("node".to_owned(), vec!["--experimental-strip-types".to_owned(), arg]),
        TsRuntime::Runner(path) => (path.to_string_lossy().into_owned(), vec![arg]),
        TsRuntime::Npx => ("npx".to_owned(), vec!["tsx".to_owned(), arg]),
    };
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: target.name.clone(),
        kind: "node".into(),
        command,
        args,
        cwd: Some(package.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras: Default::default(),
    })
}

/// The test runner of a JavaScript or TypeScript test file: its own `node:test` import, else what its package names
/// (see [`package_runner`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsTestRunner {
    Vitest,
    Jest,
    NodeTest,
    Mocha,
    Jasmine,
}

impl JsTestRunner {
    pub(crate) fn named(name: &str) -> Option<Self> {
        let name = name.rsplit(['/', '\\']).next()?;
        match name.strip_suffix(".cmd").or_else(|| name.strip_suffix(".exe")).unwrap_or(name) {
            "vitest" => Some(Self::Vitest),
            "jest" => Some(Self::Jest),
            "mocha" | "_mocha" => Some(Self::Mocha),
            "jasmine" => Some(Self::Jasmine),
            "node-test" => Some(Self::NodeTest),
            _ => None,
        }
    }
}

fn command_runner(command: &str) -> Option<JsTestRunner> {
    let mut words = command.split_whitespace();
    let program = words
        .find(|t| !t.contains('=') && !matches!(*t, "cross-env" | "env" | "npx" | "pnpm" | "yarn" | "bunx" | "exec"))?;
    if matches!(program.rsplit('/').next(), Some("node" | "tsx")) {
        return words.take_while(|o| o.starts_with('-')).any(|o| o == "--test").then_some(JsTestRunner::NodeTest);
    }
    JsTestRunner::named(program)
}

/// For the gutter even a compound script (`tsc && mocha`) identifies the package's runner.
pub(crate) fn script_runner(script: &str) -> Option<JsTestRunner> {
    script.split(['&', '|', ';', '\n', '\r']).find_map(command_runner)
}

/// The test runner a package declares: its `test` script, its dependencies, a `jest` key or the runner's config file
/// (Vitest also reads `vite.config.*` with a `test` section).
fn package_runner(dir: &Path) -> Option<JsTestRunner> {
    let json: serde_json::Value =
        std::fs::read_to_string(dir.join("package.json")).ok().and_then(|t| serde_json::from_str(&t).ok())?;
    if let Some(runner) = json["scripts"]["test"].as_str().and_then(script_runner) {
        return Some(runner);
    }
    let depends = |name: &str| ["dependencies", "devDependencies"].iter().any(|d| json[d].get(name).is_some());
    let names: Vec<String> = std::fs::read_dir(dir)
        .map(|d| d.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    let config = |prefix: &str| names.iter().any(|n| n.starts_with(prefix));
    let vite_test = names.iter().filter(|n| n.starts_with("vite.config.")).any(|n| {
        std::fs::read_to_string(dir.join(n)).is_ok_and(|t| t.lines().any(|l| l.trim_start().starts_with("test:")))
    });
    if depends("vitest") || config("vitest.config.") || config("vitest.workspace.") || vite_test {
        Some(JsTestRunner::Vitest)
    } else if depends("jest") || json.get("jest").is_some() || config("jest.config.") {
        Some(JsTestRunner::Jest)
    } else if depends("mocha") || config(".mocharc") {
        Some(JsTestRunner::Mocha)
    } else if depends("jasmine") || dir.join("spec/support/jasmine.json").is_file() {
        Some(JsTestRunner::Jasmine)
    } else if config("vite.config.") && dir.ancestors().any(|d| d.join("node_modules/.bin/vitest").is_file()) {
        Some(JsTestRunner::Vitest)
    } else {
        None
    }
}

/// Where a JS/TS test runs and with what: a file with its own `node:test` import runs from its package; otherwise
/// the nearest package above it (inside the project) that has a test runner, else the nearest package, else the
/// project; the runner the package declares, else Vitest when one is installed above the file, else Jest (web
/// `testConfigFor`, per workspace member).
pub fn js_test_package(file: &Path, rel: &str) -> Option<(PathBuf, JsTestRunner)> {
    let text = std::fs::read_to_string(file).unwrap_or_default();
    if text.contains("'node:test'") || text.contains("\"node:test\"") {
        return Some((script_dir(file, rel)?.to_path_buf(), JsTestRunner::NodeTest));
    }
    let depth = Path::new(rel).components().count();
    let above: Vec<&Path> = if ide_core::host_path::is_absolute(rel, file) {
        file.ancestors().skip(1).collect()
    } else {
        file.ancestors().skip(1).take(depth).collect()
    };
    let packages = above.iter().filter(|d| d.join("package.json").is_file());
    if let Some((dir, runner)) = packages.clone().find_map(|d| Some((*d, package_runner(d)?))) {
        return Some((dir.to_path_buf(), runner));
    }
    let dir = packages.copied().next().or(above.last().copied())?;
    let vitest = file.ancestors().any(|d| d.join("node_modules/.bin/vitest").is_file());
    Some((dir.to_path_buf(), if vitest { JsTestRunner::Vitest } else { JsTestRunner::Jest }))
}

/// The runner of a JS/TS test file at `file`, whatever the project's depth.
pub fn js_runner(file: &Path) -> Option<JsTestRunner> {
    js_test_package(file, &file.to_string_lossy()).map(|(_, runner)| runner)
}

/// The name filter of a test or suite: its full name (the describe chain and the name, joined by `separator`, a
/// pattern) as a regular expression, `test.each` placeholders (`%s`, `$name`, `$user.name`) matching anything.
pub fn js_name_pattern(target: &Target, separator: &str) -> String {
    static PLACEHOLDER: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"%[sdifjo#p]|\\\$\\\{[^}]*\\\}|\\\$\w+(?:\\\.\w+)*").unwrap());
    let names = target.path.iter().map(|name| crate::testtree::escape_regex(name));
    let names = names.map(|name| PLACEHOLDER.replace_all(&name, ".*").into_owned());
    let pattern = names.collect::<Vec<_>>().join(separator);
    // A NUL can't be passed in an argument, nor a line break to npm's `.cmd` script on Windows.
    let pattern = pattern.chars().fold(String::new(), |mut out, c| {
        if c.is_control() {
            out.push_str(&format!("\\x{:02x}", c as u32))
        } else {
            out.push(c)
        }
        out
    });
    if target.kind == Kind::Suite { format!("^{pattern}") } else { format!("^{pattern}$") }
}

/// A JS/TS test, suite or file, run from its package folder with the path relative to it. Vitest and Jest take the
/// test's name pattern as `-t` and run a suite's whole file; Vitest type test files (`*.test-d.ts`) run with `--typecheck`.
/// node:test, Mocha and Jasmine select by [`js_name_pattern`] and report through the IDE's reporter (`jsrecords`).
/// Debugged with js-debug, which attaches to the runner's workers.
fn js_test_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let (dir, runner) = js_test_package(file, rel)?;
    let path = file.strip_prefix(&dir).ok()?.to_string_lossy().replace('\\', "/");
    let name = file.file_name()?.to_string_lossy();
    let typecheck = name.contains(".test-d.") || name.contains(".spec-d.");
    let env = BTreeMap::new();
    let (command, args, test_runner) = match runner {
        JsTestRunner::NodeTest => {
            let mut item = target.clone();
            if let Some(name) = item.path.pop() {
                item.path = vec![name];
            }
            let filter = format!("--test-name-pattern={}", js_name_pattern(&item, " "));
            ("node", vec!["--test".to_owned(), filter, path], "node-test")
        }
        JsTestRunner::Mocha => {
            ("npx", vec!["mocha".to_owned(), path, "--grep".into(), js_name_pattern(target, " ")], "mocha")
        }
        JsTestRunner::Jasmine => {
            ("npx", vec!["jasmine".to_owned(), path, format!("--filter={}", js_name_pattern(target, " "))], "jasmine")
        }
        JsTestRunner::Vitest | JsTestRunner::Jest => {
            let vitest = runner == JsTestRunner::Vitest;
            let mut args = if vitest { vec!["vitest".to_owned(), "run".into()] } else { vec!["jest".to_owned()] };
            if vitest && typecheck {
                args.push("--typecheck".into());
            }
            args.push(path);
            if target.kind == Kind::Test {
                // Vitest 5 joins the names by " > ", earlier versions and Jest by a space.
                let separator = if vitest { " (?:> )?" } else { " " };
                args.extend(["-t".into(), js_name_pattern(target, separator)]);
            }
            ("npx", args, if vitest { "vitest" } else { "jest" })
        }
    };
    let extras = ide_run::RunExtras { test_runner: Some(test_runner.to_owned()), ..Default::default() };
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: format!("Test {}", target.name),
        kind: "node".into(),
        command: command.into(),
        args,
        cwd: Some(dir.into()),
        env,
        detected: false,
        is_test: true,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras,
    })
}

/// A `package.json` script the way run detection names it (`ide-run` `push_scripts`): `npm:<script>` at the
/// project root, `npm:<folder>:<script>` below it, `npm:<member>:<script>` in a workspace member, so a detected
/// configuration and its gutter run are the same configuration. `rel` is the file's path inside the project.
fn npm_script_config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let dir = file.parent()?;
    let depth = Path::new(rel).components().count();
    let root = if ide_core::host_path::is_absolute(rel, file) { dir } else { file.ancestors().nth(depth)? };
    let folder = dir.strip_prefix(root).ok()?;
    let pm = ide_core::project_roots::package_manager(dir);
    let prefix = if folder.as_os_str().is_empty() {
        None
    } else {
        let label = ide_core::ipc_path::to_ipc(folder);
        // A workspace member is named after its package, prefixed by its workspace's folder below the root.
        let workspace = dir
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(root))
            .find(|d| ide_core::project_roots::node_workspace_members(d).iter().any(|m| m == dir));
        Some(match workspace {
            Some(ws) => {
                let name = std::fs::read(file)
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| v.get("name")?.as_str().map(str::to_owned))
                    .unwrap_or(label);
                match ws.strip_prefix(root).ok().filter(|w| !w.as_os_str().is_empty()) {
                    Some(w) => format!("{}:{name}", ide_core::ipc_path::to_ipc(w)),
                    None => name,
                }
            }
            None => label,
        })
    };
    let script = &target.name;
    let (id, name) = match &prefix {
        Some(p) => (format!("npm:{p}:{script}"), format!("{p}: {pm} run {script}")),
        None => (format!("npm:{script}"), format!("{pm} run {script}")),
    };
    let cwd = (!folder.as_os_str().is_empty()).then(|| folder.to_path_buf());
    let extras = ide_run::RunExtras { module: cwd.as_deref().map(ide_core::ipc_path::to_ipc), ..Default::default() };
    Some(RunConfig {
        id,
        name,
        kind: "npm".into(),
        command: pm.into(),
        args: vec!["run".into(), script.clone()],
        cwd: cwd.map(Into::into),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("js-debug".into()),
        allow_parallel: false,
        extras,
    })
}

/// Whether the target can be debugged: rustdoc builds and runs a doctest itself, and `go generate` runs commands, without
/// an executable to debug.
pub fn debuggable(t: &Target) -> bool {
    !matches!(t.kind, Kind::Doctest | Kind::Generate | Kind::Compose | Kind::Make | Kind::Terraform)
}

/// Whether the gutter offers Debug: the target has an executable and `config` names a debugger or runs on the JVM agent.
pub fn can_debug(t: &Target, config: &RunConfig) -> bool {
    debuggable(t)
        && (config.debug_adapter.is_some()
            || crate::jvmagent::debuggable(config)
            || crate::javarun::needs_resolve(config))
}

/// The command line that starts the nearest wrapper script (`gradlew`, `mvnw`) at or above `file` inside
/// `project`, from the run directory `cwd`: a POSIX relative path, so a run on another system and a saved
/// `run.toml` stay portable (`ide-run` maps it to `gradlew.bat` on Windows).
fn nearest_wrapper(file: &Path, project: &Path, cwd: &Path, name: &'static str) -> Option<String> {
    let script = ide_core::process::wrapper_file(name, cfg!(windows));
    let dir = file.ancestors().take_while(|d| d.starts_with(project)).find(|d| d.join(script).is_file())?;
    Some(match cwd.strip_prefix(dir) {
        Ok(up) if up.as_os_str().is_empty() => format!("./{name}"),
        Ok(up) => format!("{}{name}", "../".repeat(up.components().count())),
        Err(_) => format!("{}/{name}", dir.strip_prefix(cwd).ok()?.to_string_lossy().replace('\\', "/")),
    })
}

/// The class that holds the top-level functions of a Kotlin file: `<File>Kt`, the file name made a Java identifier with
/// its first letter in capitals, or the name of `@file:JvmName` when `text` has one.
fn file_class(package: &str, file: &Path, text: Option<&str>) -> Option<String> {
    let stem = file.file_stem()?.to_string_lossy();
    let mut chars = stem.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' });
    let first = chars.next()?;
    let mut name: String = if first.is_ascii_digit() { format!("_{first}") } else { first.to_uppercase().collect() };
    name.extend(chars);
    let jvm_name = text.and_then(|t| {
        let rest = &t[t.find("@file:JvmName(\"")? + "@file:JvmName(\"".len()..];
        Some(rest[..rest.find('"')?].to_owned()).filter(|n| !n.is_empty())
    });
    let name = jvm_name.unwrap_or_else(|| format!("{name}Kt"));
    Some(if package.is_empty() { name } else { format!("{package}.{name}") })
}

/// The configuration that runs a Kotlin file no build owns, with `kotlinc`: a `.kts` script as it is, a `.kt` file
/// compiled into the run cache by a before launch step and started on the class of its `main`.
fn kotlin_file_config(target: &Target, file: &Path, rel: &str, text: Option<&str>) -> Option<RunConfig> {
    let script = rel.ends_with(".kts");
    let mut params = vec![("file", file.to_string_lossy().into_owned())];
    let id = if script {
        format!("context:file:{rel}")
    } else {
        let saved = text.is_none().then(|| std::fs::read_to_string(file).ok()).flatten();
        let class = match target.path.as_slice() {
            [package, top] if top == "top-level" => file_class(package, file, text.or(saved.as_deref()))?,
            [class] if !class.is_empty() => class.clone(),
            _ => return None,
        };
        params.push(("mainClass", class.clone()));
        format!("context:file:{rel}:{class}")
    };
    let config = RunConfig {
        id,
        name: file.file_name()?.to_string_lossy().into_owned(),
        kind: "kotlin-file".into(),
        command: String::new(),
        args: Vec::new(),
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let ty = crate::runtypes::type_for("kotlin-file")?;
    Some(ty.apply(config, params.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()))
}

/// Whether a build descriptor sits in a folder of `file` or above it.
fn has_build(file: &Path) -> bool {
    const BUILDS: [&str; 5] = ["pom.xml", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"];
    file.ancestors().skip(1).any(|d| BUILDS.iter().any(|b| d.join(b).exists()))
}

/// The nearest folder at or above `file` with a Maven or Gradle build file.
fn build_root(file: &Path) -> Option<&Path> {
    file.ancestors()
        .find(|d| d.join("pom.xml").exists() || d.join("build.gradle").exists() || d.join("build.gradle.kts").exists())
}

/// Whether `target`, a `main` of the Kotlin file `file`, has nothing to run: a script inside a build, or a `main`
/// that only a settings file owns. The play icon, the tree menu and Run Context leave it out.
pub fn kotlin_main_runs_nothing(target: &Target, file: &Path) -> bool {
    let ext = file.extension().and_then(|e| e.to_str());
    target.kind == Kind::Main
        && matches!(ext, Some("kt" | "kts"))
        && has_build(file)
        && (ext == Some("kts") || build_root(file).is_none())
}

/// A Kotlin File `config` as a local start gets it from Settings: its run target, `JAVA_HOME` (kotlinc needs it)
/// and `java`. Only for checks and the compile step: the configuration itself stays as it was, so a Rerun after a JDK
/// change uses the new one.
pub fn with_project_jdk(config: RunConfig, host: &ide_host::Host, window: &str) -> RunConfig {
    if config.kind != "kotlin-file" {
        return config;
    }
    ide_host::ops::run::with_project_settings(host, window, config.clone()).unwrap_or(config)
}

/// An Application configuration for the class of a `main`: the module's classpath is resolved at launch.
fn main_config(target: &Target, file: &Path, project: &Path, module_dir: &Path) -> Option<RunConfig> {
    let class = if target.path.len() > 1 {
        file_class(&target.path[0], file, None)?
    } else {
        target.path.first().filter(|c| !c.is_empty())?.clone()
    };
    let module = module_dir.strip_prefix(project).ok()?.to_string_lossy().into_owned();
    let name = class.rsplit('.').next().unwrap_or(&class).to_owned();
    let extras = ide_run::RunExtras { module: Some(module.clone()), ..Default::default() };
    Some(RunConfig {
        id: format!("application:{module}:{class}"),
        name,
        kind: "application".into(),
        command: "java".into(),
        args: vec!["-cp".into(), crate::runtypes::CLASSPATH.into(), class],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras,
    })
}

/// `cargo test …` as `cargo nextest run …`, for a project whose Rust tests run with nextest. Doctests stay with
/// `cargo test`, which nextest cannot run.
pub fn with_rust_test_runner(mut config: RunConfig, nextest: bool) -> RunConfig {
    if !nextest || config.kind != "cargo" || config.args.iter().any(|a| a == "--doc") {
        return config;
    }
    let at = usize::from(config.args.first().is_some_and(|a| a.starts_with('+')));
    if config.args.get(at).is_some_and(|a| a == "test") {
        config.args.splice(at..=at, ["nextest".to_owned(), "run".to_owned()]);
    }
    config
}

/// Whether `config` is one the IDE made (gutter, detected, Cargo tool window) rather than one the user wrote: the
/// features and profile chosen in the Cargo tool window apply to these only.
pub fn takes_cargo_options(config: &RunConfig) -> bool {
    config.kind == "cargo"
        && (config.detected || config.id.starts_with("gutter:") || config.id.starts_with(crate::cargo::TARGET_ID))
}

/// `config` with the Cargo tool window's choices: the chosen `package/feature`s of the packages it selects added to
/// its `--features` (unless it has `--all-features`), and `--release` for the release profile when it names no
/// profile. `defaults` are the packages a command without `-p` selects (the root package, or the workspace's
/// `default-members`); none for every member.
pub fn with_cargo_options(mut config: RunConfig, features: &[String], profile: &str, defaults: &[String]) -> RunConfig {
    let at = usize::from(config.args.first().is_some_and(|a| a.starts_with('+')));
    let Some(sub) = config.args.get(at).cloned() else { return config };
    let mut insert = at + 1;
    if sub == "nextest" {
        if config.args.get(insert).is_none_or(|a| a != "run") {
            return config;
        }
        insert += 1;
    } else if !matches!(sub.as_str(), "run" | "build" | "test" | "bench" | "check" | "clippy" | "doc") {
        return config;
    }
    let end = config.args.iter().position(|a| a == "--").unwrap_or(config.args.len());
    let own = &config.args[..end];
    let flag_value = |names: &[&str]| {
        own.iter().enumerate().find_map(|(i, a)| {
            names.iter().find_map(|n| {
                if a == n {
                    own.get(i + 1).map(|v| (i + 1, v.clone()))
                } else {
                    a.strip_prefix(&format!("{n}=")).map(|v| (i, v.to_owned()))
                }
            })
        })
    };
    let mut specs: Vec<&str> = own
        .iter()
        .enumerate()
        .filter_map(|(i, a)| match a.as_str() {
            "-p" | "--package" => own.get(i + 1).map(String::as_str),
            _ => a.strip_prefix("--package="),
        })
        .collect();
    let workspace = own.iter().any(|a| a == "--workspace" || a == "--all");
    if specs.is_empty() && !workspace {
        specs.extend(defaults.iter().map(String::as_str));
    }
    // Nothing named but `--workspace`, or a virtual workspace: every member is selected.
    let owner = |f: &String| f.split_once('/').map(|(owner, _)| owner.to_owned());
    let mut chosen: Vec<String> = features
        .iter()
        .filter(|f| owner(f).is_some_and(|o| specs.is_empty() || specs.iter().any(|s| package_spec_matches(s, &o))))
        .cloned()
        .collect();
    chosen.dedup();
    let excluded: Vec<&str> = own
        .iter()
        .enumerate()
        .filter_map(|(i, a)| match a.as_str() {
            "--exclude" => own.get(i + 1).map(String::as_str),
            _ => a.strip_prefix("--exclude="),
        })
        .collect();
    chosen.retain(|f| owner(f).is_none_or(|o| !excluded.iter().any(|s| package_spec_matches(s, &o))));
    if !chosen.is_empty() && !own.iter().any(|a| a == "--all-features") {
        match flag_value(&["--features", "-F"]) {
            Some((i, given)) => {
                let mut all: Vec<String> =
                    given.split([',', ' ']).filter(|f| !f.is_empty()).map(str::to_owned).collect();
                let missing: Vec<String> = chosen
                    .into_iter()
                    .filter(|f| {
                        let bare = f.split_once('/').map_or(f.as_str(), |(_, n)| n);
                        !all.iter().any(|g| g == f || g == bare)
                    })
                    .collect();
                all.extend(missing);
                let joined = all.join(",");
                let arg = &mut config.args[i];
                *arg = match arg.split_once('=') {
                    Some((flag, _)) if flag.starts_with('-') => format!("{flag}={joined}"),
                    _ => joined,
                };
            }
            None => {
                config.args.splice(insert..insert, ["--features".to_owned(), chosen.join(",")]);
            }
        }
    }
    let own = &config.args[..config.args.iter().position(|a| a == "--").unwrap_or(config.args.len())];
    let named = own.iter().any(|a| a == "--release" || a == "--profile" || a.starts_with("--profile="));
    if profile == "release" && sub != "bench" && !named {
        config.args.insert(insert, "--release".into());
    }
    config
}

/// [`with_cargo_options`] with the project's Rust settings, for a configuration the IDE made.
pub fn with_project_cargo_options(config: RunConfig, host: &ide_host::Host, window: &str) -> RunConfig {
    if !takes_cargo_options(&config) {
        return config;
    }
    let rust = crate::backend::effective_settings(host, window).languages.rust;
    let root = host.project_root(window).ok();
    let defaults = root.as_deref().map(default_packages).unwrap_or_default();
    with_cargo_options(config, &rust.features, &rust.profile, &defaults)
}

/// Whether the package spec `spec` of `-p` / `--exclude` (`name`, `name@version`, a glob of names) names `package`.
fn package_spec_matches(spec: &str, package: &str) -> bool {
    let name = spec.split_once('@').map_or(spec, |(name, _)| name);
    glob_matches(name, package)
}

/// Whether `text` matches the glob `pattern` (`*` any run, `?` one character), as cargo's package and member globs.
fn glob_matches(pattern: &str, text: &str) -> bool {
    fn glob(p: &[u8], s: &[u8]) -> bool {
        match (p.first(), s.first()) {
            (None, _) => s.is_empty(),
            (Some(b'*'), _) => glob(&p[1..], s) || (!s.is_empty() && glob(p, &s[1..])),
            (Some(b'?'), Some(_)) => glob(&p[1..], &s[1..]),
            (Some(a), Some(b)) => a == b && glob(&p[1..], &s[1..]),
            (Some(_), None) => false,
        }
    }
    glob(pattern.as_bytes(), text.as_bytes())
}

/// The folders a workspace path of `root` names: the path itself, or for a glob (`crates/*`) every folder it
/// matches, sorted, as cargo expands `members` and `default-members`.
fn member_dirs(root: &Path, pattern: &str) -> Vec<PathBuf> {
    let mut dirs = vec![root.to_path_buf()];
    for segment in pattern.split('/').filter(|s| !s.is_empty() && *s != ".") {
        dirs = if segment.contains(['*', '?']) {
            let matching = |dir: &PathBuf| {
                let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .filter(|e| e.path().is_dir() && glob_matches(segment, &e.file_name().to_string_lossy()))
                    .map(|e| e.path())
                    .collect();
                found.sort();
                found
            };
            dirs.iter().flat_map(matching).collect()
        } else {
            dirs.into_iter().map(|d| d.join(segment)).collect()
        };
    }
    dirs
}

/// The packages a cargo command without `-p` or `--workspace` selects in the project at `root`: the workspace's
/// `default-members`, else the root package; none for a virtual workspace, which selects every member.
pub fn default_packages(root: &Path) -> Vec<String> {
    let manifest: Option<toml::Value> =
        std::fs::read_to_string(root.join("Cargo.toml")).ok().and_then(|t| toml::from_str(&t).ok());
    let members = manifest.as_ref().and_then(|m| m.get("workspace")?.get("default-members")?.as_array().cloned());
    match members {
        Some(members) => members
            .iter()
            .filter_map(|m| m.as_str())
            .flat_map(|m| member_dirs(root, m))
            .filter_map(|dir| root_package(&dir))
            .collect(),
        None => root_package(root).into_iter().collect(),
    }
}

/// The package of the project's root `Cargo.toml`, `None` for a virtual manifest (or no Cargo project).
pub fn root_package(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let manifest: toml::Value = toml::from_str(&text).ok()?;
    Some(manifest.get("package")?.get("name")?.as_str()?.to_owned())
}

/// Whether the project's Rust tests run with `cargo nextest run` (Rust settings, Test runner).
pub fn nextest(host: &ide_host::Host, window: &str) -> bool {
    crate::backend::effective_settings(host, window).languages.rust.test_runner == "nextest"
}

/// The `Test` task of the source set holding `file`, when it is another one than `test`: a JVM test suite or a
/// source set the build script of `module` declares (`src/integrationTest/java`), whose task has its name.
fn gradle_test_task(module: &Path, file: &Path) -> Option<String> {
    let mut parts = file.strip_prefix(module).ok()?.iter().map(|p| p.to_string_lossy());
    let (src, set, language) = (parts.next()?, parts.next()?, parts.next()?);
    if src != "src" || matches!(&*set, "main" | "test") || !matches!(&*language, "java" | "kotlin" | "groovy") {
        return None;
    }
    let script =
        ["build.gradle.kts", "build.gradle"].iter().find_map(|f| std::fs::read_to_string(module.join(f)).ok())?;
    // Multiplatform and Android builds name their test tasks after the target and the variant.
    if script.contains("multiplatform") || script.contains("com.android") {
        return None;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_';
    script.split(|c| !word(c)).any(|w| w == set).then(|| set.into_owned())
}

/// The configuration that runs `target`; `file` is the absolute path, `rel` the one inside the project.
pub fn config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    config_in(target, file, rel, None)
}

/// [`config`] where a Python file's classification, and what a TypeScript script needs to run, read `text` (the open
/// buffer) instead of the saved file.
pub fn config_in(target: &Target, file: &Path, rel: &str, text: Option<&str>) -> Option<RunConfig> {
    let rel = &*slashes(rel);
    if target.kind == Kind::Generate {
        let saved = text.is_none().then(|| std::fs::read_to_string(file).ok()).flatten();
        let directives = match text.or(saved.as_deref()) {
            Some(text) => crate::golang::directive_run(text, target.row as usize, &target.name)?,
            None => vec![target.name.as_str()],
        };
        return crate::golang::generate(file, crate::golang::Scope::File, &directives);
    }
    if target.kind == Kind::Script {
        return npm_script_config(target, file, rel);
    }
    if target.kind == Kind::Make {
        return crate::makefile::config(target.name.split(' ').next()?, file, rel);
    }
    if target.kind == Kind::Terraform {
        return crate::terraform::config(target, file, rel);
    }
    if target.kind == Kind::Compose {
        return crate::compose::config(file, rel, Some(target.name.as_str()).filter(|n| !n.is_empty()));
    }
    let dir = file.parent()?;
    if rel.ends_with(".swift") {
        return crate::swift::config(target, file, rel);
    }
    let mut command_override = None::<String>;
    let mut env = std::collections::BTreeMap::new();
    let mut ruby_root = None::<PathBuf>;
    let (kind, command, args, test, cwd): (&str, &str, Vec<String>, bool, Option<&Path>) =
        match Path::new(rel).extension().map_or(Some(""), |e| e.to_str())? {
            "rs" if is_loose(file) => return loose_config(target, file, rel),
            "rs" => match target.kind {
                Kind::Main => {
                    let mut args = vec!["run".to_owned()];
                    let stem = file.file_stem()?.to_string_lossy().into_owned();
                    if rel.contains("examples/") {
                        args.extend(["--example".into(), stem]);
                    } else if rel.contains("src/bin/") {
                        args.extend(["--bin".into(), stem]);
                    }
                    ("cargo", "cargo", args, false, None)
                }
                Kind::Suite => {
                    ("cargo", "cargo", vec!["test".into(), "--".into(), target.path.join("::") + "::"], true, None)
                }
                Kind::Test | Kind::Generate => (
                    "cargo",
                    "cargo",
                    vec!["test".into(), "--".into(), target.path.join("::"), "--exact".into()],
                    true,
                    None,
                ),
                Kind::Http | Kind::Compose | Kind::Script | Kind::Make | Kind::Terraform => return None,
                Kind::Bench => {
                    let mut args = vec!["bench".to_owned()];
                    if let Some(bench) = bench_target(rel) {
                        args.extend(["--bench".into(), bench]);
                    }
                    if !target.path.is_empty() {
                        args.extend(["--".into(), target.path.join("::"), "--exact".into()]);
                    }
                    ("cargo", "cargo", args, true, None)
                }
                // rustdoc splits its test arguments at whitespace: the doctest's item (`price` of `price (line 5)`)
                // is the one word that selects it; a crate-level doctest goes by its file.
                Kind::Doctest => {
                    let item = target.name.split(" (line").next().unwrap_or("").trim();
                    let filter = if item.is_empty() || item.contains(char::is_whitespace) {
                        Path::new(rel).file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
                    } else {
                        item.to_owned()
                    };
                    let args = vec!["test".into(), "--doc".into(), "--".into(), filter];
                    ("cargo", "cargo", args, true, None)
                }
            },
            "go" => match target.kind {
                Kind::Main => ("go", "go", vec!["run".into(), ".".into()], false, Some(dir)),
                _ => {
                    let args = [vec!["test".to_owned()], crate::gotargets::selection(target)].concat();
                    ("go", "go", args, true, Some(dir))
                }
            },
            "py" => {
                let text = text.map_or_else(|| std::fs::read_to_string(file).unwrap_or_default(), str::to_owned);
                return crate::python::target_config(target, file, rel, &text);
            }
            "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs" if is_script(target) => {
                return script_config(target, file, rel, text);
            }
            "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts" => return js_test_config(target, file, rel),
            "php" => {
                // PHPUnit reads its options up to the first path.
                let mut args = vec!["vendor/bin/phpunit".to_owned()];
                if target.kind == Kind::Test {
                    args.extend(["--filter".into(), crate::phptests::method_filter(&target.path[0], &target.path[1])]);
                }
                args.push(rel.to_owned());
                ("phpunit", "php", args, true, None)
            }
            "rb" | "" | "rake" => {
                let (kind, command, args, test, root) = ruby_config(target, file, rel)?;
                ruby_root = Some(root);
                command_override = Some(command);
                (kind, "ruby", args, test, None)
            }
            "java" | "kt" | "kts" => {
                let Some(root) = build_root(file) else {
                    let standalone = !rel.ends_with(".java")
                        && !rel.ends_with(".gradle.kts")
                        && target.kind == Kind::Main
                        && !has_build(file);
                    return if standalone { kotlin_file_config(target, file, rel, text) } else { None };
                };
                let class = target.path.first()?;
                // A Kotest spec runs as a class; Kotest itself picks the tests from `kotest_filter_*`. A JUnit class
                // beside a spec in the same file stays a JUnit one.
                let source = rel.ends_with(".kt").then(|| std::fs::read_to_string(file).ok()).flatten();
                let spec = source.is_some_and(|t| {
                    t.contains("io.kotest") && kotest(&t).iter().any(|k| k.path.first() == Some(class))
                });
                if spec {
                    env.insert("kotest_filter_specs".to_owned(), class.clone());
                    if target.path.len() > 1 {
                        env.insert("kotest_filter_tests".to_owned(), kotest_filter(&target.path[1..]));
                    }
                }
                let selector = match target.kind {
                    Kind::Test if !spec => format!("{class}#{}", target.path[1]),
                    _ => class.clone(),
                };
                let project = if ide_core::host_path::is_absolute(rel, file) {
                    // The caller knows no project folder: the top of the build is the best guess.
                    let top = |d: &&Path| d.join("settings.gradle").exists() || d.join("settings.gradle.kts").exists();
                    file.ancestors().filter(top).last().unwrap_or(root)
                } else {
                    file.ancestors().nth(Path::new(rel).components().count()).unwrap_or(root)
                };
                if target.kind == Kind::Main {
                    return main_config(target, file, project, root);
                }
                if root.join("pom.xml").exists() {
                    // The nearest mvnw inside the project; the host swaps in the configured Maven (`apply.rs`).
                    command_override = nearest_wrapper(file, project, root, "mvnw");
                    ("maven", "mvn", vec!["test".into(), format!("-Dtest={selector}")], true, Some(root))
                } else {
                    // The build is the nearest settings.gradle* above the file, the wrapper the nearest
                    // gradlew at or above it inside the project; the module's own task runs from the build.
                    let build = file
                        .ancestors()
                        .take_while(|d| d.starts_with(project))
                        .find(|d| d.join("settings.gradle").exists() || d.join("settings.gradle.kts").exists())
                        .unwrap_or(root);
                    command_override = nearest_wrapper(file, project, build, "gradlew");
                    let module: String = root
                        .strip_prefix(build)
                        .map(|m| m.components().map(|c| format!(":{}", c.as_os_str().to_string_lossy())).collect())
                        .unwrap_or_default();
                    let test = gradle_test_task(root, file).unwrap_or_else(|| "test".into());
                    let task = if module.is_empty() { test } else { format!("{module}:{test}") };
                    ("gradle", "gradle", vec![task, "--tests".into(), selector.replace('#', ".")], true, Some(build))
                }
            }
            "cs" => {
                let class = target.path.first()?;
                let root = file.ancestors().nth(Path::new(rel).components().count());
                if let Some(config) = root.and_then(|r| crate::run::unity::test_config(r, file, &target.path)) {
                    let (id, name) = (format!("gutter:{rel}:{}", target.name), format!("Test {}", target.name));
                    return Some(RunConfig { id, name, ..config });
                }
                let filter = match target.kind {
                    Kind::Test => format!("FullyQualifiedName={class}.{}", target.path[1]),
                    _ => format!("FullyQualifiedName~{class}"),
                };
                ("dotnet", "dotnet", vec!["test".into(), "--filter".into(), filter], true, Some(dir))
            }
            _ => return None,
        };
    let mut args = args;
    if kind == "cargo"
        && let Some(package) = file.ancestors().skip(1).take(Path::new(rel).components().count()).find_map(root_package)
    {
        args.splice(1..1, ["-p".to_owned(), package]);
    }
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", target.name),
        name: format!("{} {}", if test { "Test" } else { "Run" }, target.name),
        kind: kind.into(),
        command: command_override.unwrap_or_else(|| command.into()),
        args,
        cwd: ruby_root.or_else(|| cwd.map(Path::to_path_buf)).map(Into::into),
        env,
        detected: false,
        is_test: test,
        debug_adapter: match kind {
            "go" => Some("delve".to_owned()),
            "cargo" => Some("codelldb".to_owned()),
            "dotnet" => Some("netcoredbg".to_owned()),
            "ruby" | "rake" | "rspec" => Some("rdbg".to_owned()),
            _ => None,
        },
        allow_parallel: false,
        extras: Default::default(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typescript_file_that_is_no_test_runs_as_a_script() {
        let t = script("src/index.ts").unwrap();
        assert_eq!((t.kind, t.name.as_str(), title(&t).as_str()), (Kind::Main, "index.ts", "Run 'index.ts'"));
        assert!(script("src/a.mts").is_some() && script("src/a.cts").is_some());
        for no in ["src/a.d.ts", "src/a.test.ts", "src/__tests__/a.ts", "src/a.test.tsx", "src/a.test.js", "src/a.rs"] {
            assert!(script(no).is_none(), "{no}");
        }
        // The tree hands Windows paths over as they are.
        for no in ["src\\__tests__\\cart.ts", "__tests__\\cart.ts", "src\\cart.test.ts"] {
            assert!(script(no).is_none(), "{no}");
        }
        assert!(!find("src\\__tests__\\cart.ts", "describe('cart', () => {});\n").is_empty());
        let main = Target { row: 1, kind: Kind::Main, name: "main".into(), path: Vec::new() };
        assert_eq!((title(&main).as_str(), label(&main).as_str()), ("Run 'main'", "main"));
    }

    #[test]
    fn the_typescript_runtime_follows_the_node_version_then_the_project_runners() {
        use std::path::PathBuf;
        assert_eq!(node_type_stripping("v22.23.5"), Some(TsRuntime::Node));
        assert_eq!(node_type_stripping("v23.6.0"), Some(TsRuntime::Node));
        assert_eq!(node_type_stripping("v24.1.0"), Some(TsRuntime::Node));
        assert_eq!(node_type_stripping("v22.6.0"), Some(TsRuntime::NodeFlag));
        assert_eq!(node_type_stripping("v23.5.1"), Some(TsRuntime::NodeFlag));
        assert_eq!(node_type_stripping("v20.11.0"), None);
        assert_eq!(node_type_stripping("garbage"), None);
        let tsx = PathBuf::from("/p/node_modules/.bin/tsx");
        assert_eq!(ts_runtime(Some("v22.18.0"), false, Some(tsx.clone()), None), TsRuntime::Node);
        assert_eq!(ts_runtime(Some("v20.0.0"), false, Some(tsx.clone()), None), TsRuntime::Runner(tsx.clone()));
        let ts_node = PathBuf::from("/p/node_modules/.bin/ts-node");
        assert_eq!(ts_runtime(Some("v20.0.0"), false, None, Some(ts_node.clone())), TsRuntime::Runner(ts_node));
        assert_eq!(ts_runtime(Some("v20.0.0"), false, None, None), TsRuntime::Npx);
        assert_eq!(ts_runtime(None, false, Some(tsx.clone()), None), TsRuntime::Runner(tsx.clone()));
        assert_eq!(ts_runtime(None, false, None, None), TsRuntime::Npx);
        // Code that Node.js cannot only strip goes to the project's runner.
        assert_eq!(ts_runtime(Some("v22.18.0"), true, Some(tsx.clone()), None), TsRuntime::Runner(tsx));
        assert_eq!(ts_runtime(Some("v22.18.0"), true, None, None), TsRuntime::Npx);
    }

    #[test]
    fn typescript_that_node_cannot_only_strip_is_recognized() {
        for yes in [
            "enum Color { Red }\nconsole.log(Color.Red)\n",
            "export const enum E { A }\n",
            "namespace N { export const a = 1; }\n",
            "class A {\n  constructor(\n    private readonly b: number,\n  ) {}\n}\n",
            "import fs = require('fs');\n",
            "export = Foo;\n",
        ] {
            assert!(needs_transform(yes), "{yes}");
        }
        for no in [
            "declare enum D { A }\n",
            "declare namespace N { const a: number; }\n",
            "const enumerate = 1;\nmodule.exports = {};\n",
            "class A { constructor(b: number) {} }\nconst x: Array<string> = [];\n",
        ] {
            assert!(!needs_transform(no), "{no}");
        }
    }

    /// `node_modules/.bin/<name>` under `dir` as npm names it for the platform.
    fn npm_bin(dir: &Path, name: &str) -> PathBuf {
        dir.join("node_modules").join(".bin").join(if cfg!(windows) { format!("{name}.cmd") } else { name.to_owned() })
    }

    #[test]
    fn a_script_with_an_enum_runs_with_the_project_runner_even_where_node_strips_types() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        let tsx = npm_bin(dir.path(), "tsx");
        std::fs::create_dir_all(tsx.parent().unwrap()).unwrap();
        std::fs::write(&tsx, "").unwrap();
        let file = dir.path().join("colors.ts");
        std::fs::write(&file, "enum Color { Red }\nconsole.log(Color.Red)\n").unwrap();
        assert!(claim_node_version(dir.path(), None));
        record_node_version(dir.path(), None, Some("v22.18.0".into()));
        let c = script_config(&script("colors.ts").unwrap(), &file, "colors.ts", None).unwrap();
        assert_eq!(
            (c.command.as_str(), c.args.as_slice()),
            (tsx.to_str().unwrap(), ["colors.ts".to_owned()].as_slice())
        );
        let c = script_config(&script("colors.ts").unwrap(), &file, "colors.ts", Some("console.log(1)\n")).unwrap();
        assert_eq!((c.command.as_str(), c.args.as_slice()), ("node", ["colors.ts".to_owned()].as_slice()));
    }

    #[test]
    fn the_node_version_is_asked_per_folder_and_once_at_a_time() {
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        assert!(claim_node_version(a.path(), None));
        assert!(!claim_node_version(a.path(), None), "asked already");
        assert_eq!(node_version_of(a.path()), None);
        assert!(claim_node_version(b.path(), None), "another project asks its own");
        record_node_version(a.path(), None, Some("v20.0.0".into()));
        assert_eq!(node_version_of(a.path()), Some(Some("v20.0.0".into())));
        assert!(!claim_node_version(a.path(), None));
    }

    #[test]
    fn changing_the_node_sdk_invalidates_the_probe_and_discards_late_results() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("old/node");
        let second = dir.path().join("new/node");
        assert!(claim_node_version(dir.path(), Some(&first)));
        assert!(claim_node_version(dir.path(), Some(&second)));
        record_node_version(dir.path(), Some(&second), Some("v22.17.1".into()));
        record_node_version(dir.path(), Some(&first), Some("v24.22.3".into()));
        assert_eq!(node_version_of(dir.path()), Some(Some("v22.17.1".into())));
        assert!(claim_node_version(dir.path(), None));
        assert_eq!(node_version_of(dir.path()), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_version_probe_uses_the_project_node_before_path() {
        let dir = tempfile::tempdir().unwrap();
        let node = dir.path().join("node");
        std::fs::write(&node, "#!/bin/sh\ntest \"$1\" = --version && echo v22.17.1\n").unwrap();
        ide_core::script::make_executable(&node);
        let version = ask_node_version(dir.path(), Some(&node)).unwrap().unwrap();
        assert_eq!(version, "v22.17.1");
        assert_eq!(node_type_stripping(&version), Some(TsRuntime::NodeFlag));
    }

    #[cfg(unix)]
    #[test]
    fn a_stalled_version_probe_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let mut sleep = std::process::Command::new("sh");
        sleep.args(["-c", "sleep 30"]);
        let start = std::time::Instant::now();
        assert_eq!(probe_version(sleep, dir.path(), std::time::Duration::from_millis(200)), None);
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "{:?}", start.elapsed());
    }

    #[test]
    fn a_tsx_file_runs_as_a_script_only_without_jsx_and_never_with_node_stripping() {
        assert!(has_jsx("export const A = () => <div>{1}</div>;"));
        assert!(has_jsx("return <Card title=\"x\" />;"));
        assert!(has_jsx("return <>{a}</>;"));
        assert!(!has_jsx("const xs: Array<number> = [];\nif (a < b && c > d) {}\n// </div>\n"));
        assert_eq!(script_in("src/cli.tsx", "console.log(1 as number);\n").map(|t| t.name), Some("cli.tsx".into()));
        assert!(script_in("src/App.tsx", "export const A = () => <div />;\n").is_none());
        assert!(script_in("src/a.test.tsx", "console.log(1);\n").is_none());
        assert!(script_in("src/a.d.ts", "").is_none());

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        let file = dir.path().join("src/cli.tsx");
        std::fs::write(&file, "").unwrap();
        let target = script("src/cli.tsx").unwrap();
        let c = config(&target, &file, "src/cli.tsx").unwrap();
        assert_eq!((c.command.as_str(), c.args.clone()), ("npx", vec!["tsx".to_owned(), "src/cli.tsx".into()]));
        let tsx = npm_bin(dir.path(), "tsx");
        std::fs::create_dir_all(tsx.parent().unwrap()).unwrap();
        std::fs::write(&tsx, "").unwrap();
        let c = config(&target, &file, "src/cli.tsx").unwrap();
        assert_eq!((c.command, c.debug_adapter.as_deref()), (tsx.to_string_lossy().into_owned(), Some("js-debug")));
    }

    #[test]
    fn a_ts_test_runs_in_the_package_that_has_its_runner() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, text) in [
            ("package.json", r#"{"name": "mono", "private": true}"#),
            ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
            ("packages/a/package.json", r#"{"name": "a", "devDependencies": {"vitest": "^3"}}"#),
            ("packages/a/src/x.test.ts", "describe('cart', () => {\n  it('adds', () => {});\n});\n"),
            ("packages/a/src/types.test-d.ts", "test('types', () => {});\n"),
            ("packages/b/package.json", r#"{"name": "b", "devDependencies": {"ts-jest": "^29"}}"#),
            ("packages/b/jest.config.ts", "export default { preset: 'ts-jest' };\n"),
            ("packages/b/test/y.spec.ts", "test('totals', () => {});\n"),
            ("packages/c/package.json", r#"{"name": "c"}"#),
            ("packages/c/z.test.ts", "test('z', () => {});\n"),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let run = |rel: &str, row: usize| {
            let text = std::fs::read_to_string(root.join(rel)).unwrap();
            let found = find(rel, &text);
            let c = config(&found[row], &root.join(rel), rel).unwrap();
            let cwd = c.cwd.as_ref().unwrap().0.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            assert_eq!((c.kind.as_str(), c.debug_adapter.as_deref(), c.is_test), ("node", Some("js-debug"), true));
            (c.command, c.args, cwd)
        };
        let s = |v: &[&str]| v.iter().map(|a| a.to_string()).collect::<Vec<_>>();
        assert_eq!(
            run("packages/a/src/x.test.ts", 1),
            ("npx".into(), s(&["vitest", "run", "src/x.test.ts", "-t", "^cart (?:> )?adds$"]), "packages/a".into())
        );
        assert_eq!(run("packages/a/src/x.test.ts", 0).1, s(&["vitest", "run", "src/x.test.ts"]));
        assert_eq!(
            run("packages/a/src/types.test-d.ts", 0).1,
            s(&["vitest", "run", "--typecheck", "src/types.test-d.ts", "-t", "^types$"])
        );
        assert_eq!(
            run("packages/b/test/y.spec.ts", 0),
            ("npx".into(), s(&["jest", "test/y.spec.ts", "-t", "^totals$"]), "packages/b".into())
        );
        // A package without a runner of its own: its folder, and Jest unless Vitest is installed above it.
        assert_eq!(run("packages/c/z.test.ts", 0).1[0], "jest");
        std::fs::create_dir_all(root.join("node_modules/.bin")).unwrap();
        std::fs::write(root.join("node_modules/.bin/vitest"), "").unwrap();
        assert_eq!(
            run("packages/c/z.test.ts", 0),
            ("npx".into(), s(&["vitest", "run", "z.test.ts", "-t", "^z$"]), "packages/c".into())
        );
        assert!(script("src/types.test-d.ts").is_none());
    }

    #[test]
    fn a_script_runner_is_looked_up_inside_the_project_only() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        let outside = npm_bin(dir.path(), "tsx");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::write(&outside, "").unwrap();
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        let file = project.join("src/a.ts");
        std::fs::write(&file, "").unwrap();
        let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts", None).unwrap();
        assert_eq!(c.cwd.as_ref().map(|p| p.to_path_buf()), Some(project.join("src")));
        assert!(!c.command.starts_with(dir.path().to_str().unwrap()), "{}", c.command);
        let local = npm_bin(&project, "tsx");
        std::fs::create_dir_all(local.parent().unwrap()).unwrap();
        std::fs::write(&local, "").unwrap();
        let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts", None).unwrap();
        assert_eq!(c.command, local.to_string_lossy());
    }

    #[test]
    fn a_script_with_an_unknown_node_version_runs_through_npx_without_asking_node() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let file = dir.path().join("src/a.ts");
        std::fs::write(&file, "").unwrap();
        let c = script_config(&script("src/a.ts").unwrap(), &file, "src/a.ts", None).unwrap();
        assert_eq!((c.command.as_str(), c.args.first().map(String::as_str)), ("npx", Some("tsx")));
        assert!(node_versions().get(&dir.path().join("src")).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_script_built_before_the_node_version_was_known_is_rebuilt_once_it_is() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        let file = dir.path().join("src/a.ts");
        std::fs::write(&file, "").unwrap();
        let node = dir.path().join("node");
        std::fs::write(&node, "#!/bin/sh\ntest \"$1\" = --version && echo v22.17.1\n").unwrap();
        ide_core::script::make_executable(&node);
        let early = config(&script("src/a.ts").unwrap(), &file, "src/a.ts").unwrap();
        assert!(awaits_node_version(&early));
        // The warm-up answers after the configuration was built, before it starts.
        let package = dir.path().join("src");
        claim_node_version(&package, None);
        record_node_version(&package, None, Some("v24.1.0".into()));
        assert!(awaits_node_version(&early));
        let c = with_node_version(early.clone(), None);
        assert_eq!((c.command.as_str(), c.args.as_slice()), ("node", &["a.ts".to_owned()][..]));
        claim_node_version(&package, Some(&node));
        let c = with_node_version(early, Some(node));
        assert_eq!(c.command, "node");
        assert_eq!(c.args, ["--experimental-strip-types", "a.ts"]);
        assert!(!awaits_node_version(&c));
    }

    #[test]
    fn a_script_runs_from_its_package_folder() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("packages/app");
        std::fs::create_dir_all(pkg.join("src")).unwrap();
        std::fs::write(pkg.join("package.json"), "{}").unwrap();
        let file = pkg.join("src/main.ts");
        std::fs::write(&file, "console.log(1)\n").unwrap();
        let target = script("packages/app/src/main.ts").unwrap();
        let c = config(&target, &file, "packages/app/src/main.ts").unwrap();
        assert_eq!(c.cwd.as_ref().map(|p| p.to_path_buf()), Some(pkg.clone()));
        assert_eq!(c.args.last().map(String::as_str), Some("src/main.ts"));
        assert_eq!((c.kind.as_str(), c.debug_adapter.as_deref(), c.is_test), ("node", Some("js-debug"), false));
    }

    #[test]
    fn a_script_whose_name_starts_with_a_dash_is_not_taken_for_an_option() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("package.json"), "{}").unwrap();
        let file = dir.path().join("-demo.ts");
        std::fs::write(&file, "console.log(1)\n").unwrap();
        let c = config(&script("-demo.ts").unwrap(), &file, "-demo.ts").unwrap();
        assert_eq!(c.args.last().map(String::as_str), Some("./-demo.ts"));
    }

    fn summary(t: &[Target]) -> Vec<(u32, Kind, String)> {
        t.iter().map(|t| (t.row, t.kind, t.path.join("::"))).collect()
    }

    #[test]
    fn rust_finds_main_tests_and_the_test_module() {
        let text = "fn helper() {}\n\nfn main() {\n    let s = \"{\";\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {}\n\n    fn not_a_test() {}\n}\n";
        let found = find("src/main.rs", text);
        assert_eq!(
            summary(&found),
            [(2, Kind::Main, "".into()), (7, Kind::Suite, "tests".into()), (9, Kind::Test, "tests::adds".into())]
        );
        assert_eq!(summary(&find("src/util/mod.rs", "#[test]\nfn a() {}\n")), [(1, Kind::Test, "util::a".into())]);
        assert!(find("src/lib.rs", "fn main() {}\n").is_empty());
    }

    /// A crate whose doctest names were taken from `cargo test --doc` (rustc 1.100).
    const DOCTESTS: &str = r#"pub mod parser;

/// Formats.
///
/// ```
/// assert_eq!(probe::price(1), 1);
/// ```
pub fn price(c: u64) -> u64 { c }

pub struct Inv;

impl Inv {
    /// New.
    ///
    /// ```rust,no_run
    /// let _ = probe::Inv::new();
    /// ```
    pub fn new() -> Self { Inv }
}

pub struct Wrap<T>(pub T);

impl<T: Clone> Wrap<T> {
    /// ```
    /// assert_eq!(probe::Wrap(1).get(), 1);
    /// ```
    pub fn get(&self) -> T { self.0.clone() }
}

pub trait Speak {
    /// ```
    /// assert!(true);
    /// ```
    fn speak(&self) {}
}

impl Speak for Inv {
    /// ```
    /// assert!(false, "fails");
    /// ```
    fn speak(&self) {}
}

pub mod inner {
    /// ```text
    /// not rust
    /// ```
    ///
    /// ```ignore
    /// nope
    /// ```
    ///
    /// ~~~
    /// assert!(true);
    /// ~~~
    pub const X: u8 = 1;
}
"#;

    fn rust_picks(src: &str, rel: &str) -> Vec<(u32, Kind, String)> {
        find(rel, src).into_iter().map(|t| (t.row, t.kind, t.path.join("/"))).collect()
    }

    #[test]
    fn rust_async_main_is_a_program_and_only_test_attributes_make_a_test() {
        for attr in ["#[tokio::main]", "#[tokio::main(flavor = \"current_thread\")]", "#[async_std::main]"] {
            let src = format!("{attr}\nasync fn main() {{}}\nfn next() {{}}");
            assert_eq!(rust_picks(&src, "src/main.rs"), [(1, Kind::Main, String::new())], "{attr}");
        }
        assert!(find("src/lib.rs", "#[rstest::fixture]\nfn x() {}").is_empty());
        for attr in [
            "#[tokio::test(flavor = \"multi_thread\")]",
            "#[::core::prelude::v1::test]",
            "#[rstest]",
            "#[rstest::rstest]",
            "#[test_case(1, 2; \"adds\")]",
            "#[test_case::test_case(1)]",
        ] {
            let src = format!("{attr}\nfn x() {{}}");
            assert_eq!(rust_picks(&src, "src/lib.rs"), [(1, Kind::Test, "x".into())], "{attr}");
        }
    }

    #[test]
    fn rust_attributes_on_the_line_of_their_item() {
        let src = "#[tokio::main] async fn main() {}\nmod plain {\n    #[test] fn a() {}\n}\n#[cfg(test)] mod checks {\n    #[test] #[ignore] pub fn b() {}\n    #[rstest] #[case([1, 2])] fn c(#[case] v: [u8; 2]) {}\n    #[inline] fn helper() {}\n    #[test] /* slow */\n    fn d() {}\n    #[rstest]\n    #[case(\"](http://x)\")]\n    fn e(#[case] s: &str) {}\n}\n";
        let expected = [
            (0, Kind::Main, ""),
            (2, Kind::Test, "plain/a"),
            (4, Kind::Suite, "checks"),
            (5, Kind::Test, "checks/b"),
            (6, Kind::Test, "checks/c"),
            (9, Kind::Test, "checks/d"),
            (12, Kind::Test, "checks/e"),
        ];
        assert_eq!(rust_picks(src, "src/main.rs"), expected.map(|(r, k, n)| (r, k, n.to_owned())));
    }

    #[test]
    fn rust_attributes_that_span_lines() {
        let src = [
            "#[tokio::main(",
            "    flavor = \"current_thread\"",
            ")]",
            "async fn main() {}",
            "#[cfg(test)]",
            "#[allow(",
            "    dead_code,",
            ")]",
            "mod checks {",
            "    #[rstest]",
            "    #[case(",
            "        // ünïcode ]",
            "        Point { x: 1 },",
            "",
            "        [[1, 2], [3, 4]],",
            "    )] #[ignore]",
            "    fn b(#[case] p: Point, #[case] v: [[u8; 2]; 2]) {}",
            "    #[test]",
            "    #[should_panic(",
            "        expected = \"no\"",
            "    )] fn c() {}",
            "    #[allow(",
            "        dead_code",
            "    )]",
            "    fn helper() {}",
            "    #[test]",
            "    const N: [u8; 2] = [",
            "        1, 2",
            "    ];",
            "    fn not_a_test() {}",
            "}",
        ]
        .join("\n");
        let expected = [
            (3, Kind::Main, ""),
            (8, Kind::Suite, "checks"),
            (16, Kind::Test, "checks/b"),
            (20, Kind::Test, "checks/c"),
        ];
        assert_eq!(rust_picks(&src, "src/main.rs"), expected.map(|(r, k, n)| (r, k, n.to_owned())));
        for src in [
            "#[test]\n#[allow(\n    dead_code\n)] const N: u8 = 1;\nfn helper() {}",
            "#[test] const N: u8 = 1;\nfn helper() {}",
            "#[tokio::test(\nstruct Foo;\nfn helper() {}",
        ] {
            assert!(find("src/lib.rs", src).is_empty(), "{src}");
        }
        // An attribute left unclosed does not hide the tests below.
        let open = "#[allow(\nfn a() {}\n#[derive(\n#[test]\nfn b() {}\n#[path(\nmod tests {\n#[test]\nfn c() {}\n}";
        let expected = [(4, Kind::Test, "b"), (6, Kind::Suite, "tests"), (8, Kind::Test, "tests/c")];
        assert_eq!(rust_picks(open, "src/lib.rs"), expected.map(|(r, k, n)| (r, k, n.to_owned())));
    }

    #[test]
    fn rust_doc_comment_examples_are_doctests_named_as_rustdoc_names_them() {
        let found = find("src/lib.rs", DOCTESTS);
        let names: Vec<(u32, Kind, &str, &str)> =
            found.iter().map(|t| (t.row, t.kind, t.name.as_str(), t.path[0].as_str())).collect();
        assert_eq!(
            names,
            [
                (4, Kind::Doctest, "price (line 5)", "price (line 5)"),
                (14, Kind::Doctest, "Inv::new (line 15)", "Inv::new (line 15) - compile"),
                (23, Kind::Doctest, "Wrap<T>::get (line 24)", "Wrap<T>::get (line 24)"),
                (30, Kind::Doctest, "Speak::speak (line 31)", "Speak::speak (line 31)"),
                (37, Kind::Doctest, "Inv::speak (line 38)", "Inv::speak (line 38)"),
                (52, Kind::Doctest, "inner::X (line 53)", "inner::X (line 53)"),
            ]
        );
        let parser = find("src/parser.rs", "/// ```\n/// assert_eq!(1, 1);\n/// ```\npub fn parse() {}\n");
        assert_eq!(parser.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["parser::parse (line 1)"]);
        assert!(find("src/main.rs", "/// ```\n/// x\n/// ```\nfn f() {}\n").is_empty());
        let file = Path::new("/p/src/lib.rs");
        let config = config(&found[1], file, "src/lib.rs").unwrap();
        assert_eq!(config.args, ["test", "--doc", "--", "Inv::new"]);
        let windows = find(r"src\lib.rs", DOCTESTS);
        assert_eq!(windows.len(), found.len(), "a Windows path finds the same doctests");
        assert!(config.is_test && !debuggable(&found[1]));
        let target = |kind| Target { kind, ..found[1].clone() };
        assert!(!debuggable(&target(Kind::Generate)) && debuggable(&target(Kind::Main)));
        assert_eq!(title(&found[0]), "Run doctest 'price (line 5)'");
    }

    #[test]
    fn rust_benches_run_with_cargo_bench() {
        let libtest =
            "#![feature(test)]\n#[cfg(test)]\nmod benches {\n    #[bench]\n    fn adds(b: &mut Bencher) {}\n}\n";
        let found = find("src/lib.rs", libtest);
        assert_eq!(summary(&found)[1], (4, Kind::Bench, "benches::adds".into()));
        let file = Path::new("/p/src/lib.rs");
        assert_eq!(config(&found[1], file, "src/lib.rs").unwrap().args, ["bench", "--", "benches::adds", "--exact"]);

        let criterion = r#"use criterion::{criterion_group, criterion_main, Criterion};
use std::hint::black_box;

fn plain(c: &mut Criterion) {
    c.bench_function("fib 10", |b| b.iter(|| critprobe::fib(black_box(10))));
}

fn grouped(c: &mut Criterion) {
    let mut group = c.benchmark_group("small");
    group.bench_function("fib 5", |b| b.iter(|| critprobe::fib(black_box(5))));
    group.finish();
}

criterion_group!(benches, plain, grouped);
criterion_main!(benches);
"#;
        let found = find("benches/fib.rs", criterion);
        assert_eq!(
            found.iter().map(|t| (t.row, t.name.as_str(), t.path.len())).collect::<Vec<_>>(),
            [(4, "fib 10", 1), (9, "small/fib 5", 1), (14, "fib", 0)]
        );
        let file = Path::new("/p/benches/fib.rs");
        let args = |t: &Target| config(t, file, "benches/fib.rs").unwrap().args;
        assert_eq!(args(&found[1]), ["bench", "--bench", "fib", "--", "small/fib 5", "--exact"]);
        assert_eq!(args(&found[2]), ["bench", "--bench", "fib"]);
        assert_eq!(title(&found[2]), "Run benchmarks of 'fib'");
        assert!(config(&found[2], file, "benches/fib.rs").unwrap().is_test && debuggable(&found[2]));
    }

    #[test]
    fn rust_targets_of_windows_paths() {
        let doc = "/// ```\n/// f();\n/// ```\npub fn f() {}\n";
        let found = find("src\\lib.rs", doc);
        assert_eq!(found.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["f (line 1)"]);
        let found = find("benches\\speed.rs", "criterion_main!(benches);\n");
        assert_eq!(found[0].name, "speed");
        let file = Path::new("C:\\work\\app\\benches\\speed.rs");
        // The package (`-p`) comes from the folders above `file`, which a Linux test cannot have.
        let args = config(&found[0], file, "benches\\speed.rs").unwrap().args;
        assert!(args[0] == "bench" && args.ends_with(&["--bench".to_owned(), "speed".to_owned()]), "{args:?}");
        assert!(find("src\\main.rs", doc).is_empty());
    }

    fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }

    const LOOSE: &str = "fn main() {}\n#[test]\nfn a() {}\nmod tests {\n    #[test]\n    fn b() {}\n}\n\
        /// ```\n/// f();\n/// ```\npub fn f() {}\ncriterion_main!(benches);\n";

    #[test]
    fn only_a_file_no_cargo_package_owns_is_loose() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let loose = write(root, "my dir/a.rs", "fn main() {}\n");
        write(root, "member/Cargo.toml", "[package]\nname = \"m\"\n");
        let member = write(root, "member/src/lib.rs", "");
        write(root, "virtual/Cargo.toml", "[workspace]\nmembers = []\n");
        let under_virtual = write(root, "virtual/b.rs", "");
        write(root, "broken/Cargo.toml", "[package\nname =");
        let under_broken = write(root, "broken/c.rs", "");
        assert!(is_loose(&loose) && is_loose(&under_virtual));
        assert!(!is_loose(&member) && !is_loose(&under_broken));
        assert!(!is_loose(&root.join("missing.rs")), "nothing to compile");
        write(root, "Cargo.toml", "[package]\nname = \"top\"\n");
        assert!(!is_loose(&loose), "a package above the project owns it too");
        assert!(!is_loose(&under_virtual));
    }

    #[test]
    fn a_jvm_test_file_in_a_gradle_project_is_not_a_loose_file() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "build.gradle.kts", "");
        let text = "import org.junit.jupiter.api.Test\nclass ATest {\n    @Test\n    fn_a() {}\n}\n";
        for name in ["src/test/kotlin/ATest.kt", "src/test/java/ATest.java"] {
            let file = write(dir.path(), name, text);
            assert!(!is_loose(&file), "{name}");
            let found = find_at(&file, name, text);
            assert!(loose_whole(&found, &file, is_loose(&file)).is_none(), "{name}");
        }
    }

    #[test]
    fn a_loose_rust_file_is_its_own_crate_and_runs_with_rustc() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), "my dir/src/x.rs", LOOSE);
        let rel = "my dir/src/x.rs";
        let found = find_at(&file, rel, LOOSE);
        let list = |found: &[Target]| found.iter().map(|t| (t.kind, t.path.join("::"))).collect::<Vec<_>>();
        assert_eq!(
            list(&found),
            [
                (Kind::Main, String::new()),
                (Kind::Test, "a".into()),
                (Kind::Suite, "tests".into()),
                (Kind::Test, "tests::b".into())
            ]
        );
        assert!(list(&find(rel, LOOSE)).contains(&(Kind::Test, "x::a".into())), "Cargo's paths carry the file");

        let main = config(&found[0], &file, rel).unwrap();
        let output = crate::runtypes::rustc_output(&file.to_string_lossy(), false);
        assert_eq!((main.kind.as_str(), main.command.as_str(), main.is_test), ("rustc", output.as_str(), false));
        assert_eq!(main.cwd.as_ref().map(|c| c.to_path_buf()), file.parent().map(Path::to_path_buf));
        assert_eq!(main.debug_adapter.as_deref(), Some("codelldb"));
        let step = &main.extras.before_launch[0];
        assert_eq!(step.kind, "command");
        assert!(step.target.contains(" -g --crate-name x --edition 2024 -o "), "{}", step.target);
        assert!(step.target.contains("my dir/src/x.rs"), "the absolute path: {}", step.target);

        let test = config(&found[3], &file, rel).unwrap();
        assert_eq!(
            (test.args.as_slice(), test.is_test),
            (["tests::b".to_owned(), "--exact".to_owned()].as_slice(), true)
        );
        assert_eq!(test.command, crate::runtypes::rustc_output(&file.to_string_lossy(), true));
        assert!(test.extras.before_launch[0].target.contains(" -g --test "));
        assert_eq!(config(&found[2], &file, rel).unwrap().args, ["tests::"]);

        let doctest = Target { row: 0, kind: Kind::Doctest, name: "f (line 9)".into(), path: vec!["f".into()] };
        let bench = Target { row: 0, kind: Kind::Bench, name: "benches".into(), path: Vec::new() };
        assert!(config(&doctest, &file, rel).is_none() && config(&bench, &file, rel).is_none());
    }

    #[test]
    fn a_loose_file_with_only_tests_runs_them_as_a_whole() {
        let dir = tempfile::tempdir().unwrap();
        let text = "#[test]\nfn a() {}\n#[test]\nfn b() { panic!(); }\n";
        let file = write(dir.path(), "t.rs", text);
        let found = find_at(&file, "t.rs", text);
        assert!(found.iter().all(|t| t.kind == Kind::Test));
        let whole = loose_whole(&found, &file, true).unwrap();
        let c = config(&whole, &file, "t.rs").unwrap();
        assert_eq!((c.kind.as_str(), c.is_test, c.args.len()), ("rustc", true, 0));
        assert_eq!(loose_whole(&find_at(&file, "t.rs", "fn main() {}\n#[test]\nfn a() {}\n"), &file, true), None);
    }

    #[test]
    fn rust_files_of_a_package_keep_cargo() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "app/Cargo.toml", "[package]\nname = \"app\"\n");
        write(root, "broken/Cargo.toml", "[package\n");
        let text = "fn main() {}\n#[test]\nfn a() {}\n/// ```\n/// f();\n/// ```\npub fn f() {}\n";
        for (rel, kinds) in [
            ("app/src/main.rs", vec![Kind::Main, Kind::Test]),
            ("app/src/lib.rs", vec![Kind::Test, Kind::Doctest]),
            ("app/examples/demo.rs", vec![Kind::Main, Kind::Test]),
            ("app/tests/it.rs", vec![Kind::Test]),
            ("broken/src/lib.rs", vec![Kind::Test, Kind::Doctest]),
        ] {
            let file = write(root, rel, text);
            let found = find_at(&file, rel, text);
            assert_eq!(found.iter().map(|t| t.kind).collect::<Vec<_>>(), kinds, "{rel}");
            assert_eq!(found, find(rel, text), "{rel}");
            for t in &found {
                assert_eq!(config(t, &file, rel).map(|c| c.kind), Some("cargo".to_owned()), "{rel}");
            }
        }
    }

    #[test]
    fn cargo_window_features_and_profile_reach_the_ide_s_own_runs() {
        let cargo = |args: &[&str]| RunConfig {
            id: "gutter:src/main.rs:main".into(),
            name: "main".into(),
            kind: "cargo".into(),
            command: "cargo".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let chosen = ["app/tls".to_owned(), "core/simd".to_owned()];
        let with = |args: &[&str], profile, root: Option<&str>| {
            let defaults: Vec<String> = root.into_iter().map(str::to_owned).collect();
            with_cargo_options(cargo(args), &chosen, profile, &defaults).args
        };
        assert_eq!(with(&["run"], "dev", Some("app")), ["run", "--features", "app/tls"]);
        assert_eq!(with(&["run", "-p", "core"], "dev", Some("app")), ["run", "--features", "core/simd", "-p", "core"]);
        assert_eq!(
            with(&["test", "--", "tests::a", "--exact"], "release", None),
            ["test", "--release", "--features", "app/tls,core/simd", "--", "tests::a", "--exact"]
        );
        assert_eq!(
            with(&["+nightly", "nextest", "run", "--features=x", "--release"], "release", Some("app")),
            ["+nightly", "nextest", "run", "--features=x,app/tls", "--release"]
        );
        assert_eq!(with(&["test", "--features", "tls"], "dev", Some("app")), ["test", "--features", "tls"]);
        assert_eq!(with(&["test", "--all-features"], "dev", Some("app")), ["test", "--all-features"]);
        assert_eq!(
            with(&["bench", "--bench", "b"], "release", Some("app")),
            ["bench", "--features", "app/tls", "--bench", "b"]
        );
        assert_eq!(with(&["fmt"], "release", Some("app")), ["fmt"]);
        assert_eq!(
            with(&["test", "--workspace"], "dev", Some("app")),
            ["test", "--features", "app/tls,core/simd", "--workspace"]
        );
        assert_eq!(
            with(&["test", "-p", "app", "-p", "core"], "dev", None),
            ["test", "--features", "app/tls,core/simd", "-p", "app", "-p", "core"]
        );
        assert_eq!(
            with(&["test", "--workspace", "--exclude", "app"], "dev", None),
            ["test", "--features", "core/simd", "--workspace", "--exclude", "app"]
        );
        assert_eq!(
            with(&["test", "--workspace", "--exclude=core"], "dev", None),
            ["test", "--features", "app/tls", "--workspace", "--exclude=core"]
        );
        // Cargo's package specs: globs and `name@version`, and a workspace's default members.
        assert_eq!(
            with(&["test", "--workspace", "--exclude", "co*"], "dev", None),
            ["test", "--features", "app/tls", "--workspace", "--exclude", "co*"]
        );
        assert_eq!(
            with(&["test", "--workspace", "--exclude", "core@0.1.0"], "dev", None),
            ["test", "--features", "app/tls", "--workspace", "--exclude", "core@0.1.0"]
        );
        assert_eq!(
            with(&["run", "-p", "core@0.1.0"], "dev", Some("app")),
            ["run", "--features", "core/simd", "-p", "core@0.1.0"]
        );
        assert_eq!(with(&["test", "-p", "a?p"], "dev", None), ["test", "--features", "app/tls", "-p", "a?p"]);
        let members = vec!["app".to_owned(), "core".to_owned()];
        assert_eq!(
            with_cargo_options(cargo(&["test"]), &chosen, "dev", &members).args,
            ["test", "--features", "app/tls,core/simd"]
        );
        assert!(takes_cargo_options(&cargo(&["run"])));
        let mut own = cargo(&["run"]);
        own.id = "cargo:run:mine".into();
        assert!(!takes_cargo_options(&own));
    }

    #[test]
    fn a_workspace_s_default_members_are_its_default_packages() {
        let dir = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"crates/*\"]\ndefault-members = [\"crates/core\", \".\"]\n",
        );
        write("crates/core/Cargo.toml", "[package]\nname = \"core\"\n");
        write("crates/extra/Cargo.toml", "[package]\nname = \"extra\"\n");
        assert_eq!(default_packages(dir.path()), ["core", "app"]);
        write(
            "Cargo.toml",
            "[package]\nname = \"app\"\n[workspace]\nmembers = [\"crates/*\"]\ndefault-members = [\"crates/*\"]\n",
        );
        write("crates/notes/README", "not a package\n");
        assert_eq!(default_packages(dir.path()), ["core", "extra"], "a glob names every package folder it matches");
        write("Cargo.toml", "[package]\nname = \"app\"\n[workspace]\nmembers = [\"crates/*\"]\n");
        assert_eq!(default_packages(dir.path()), ["app"]);
        write("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
        assert!(default_packages(dir.path()).is_empty());
    }

    #[test]
    fn a_gleam_file_runs_in_its_nearest_project() {
        let gleam = |id: &str, module: &str, source: Option<&str>| {
            let mut c = single_file_config(Path::new("/p/a.c"), "a.c").unwrap();
            (c.id, c.kind, c.detected, c.is_test) = (id.into(), "gleam".into(), true, source.is_none());
            c.extras.module = (!module.is_empty()).then(|| module.to_owned());
            c.extras.params = source.map(|s| ("source".to_owned(), s.to_owned())).into_iter().collect();
            c
        };
        let configs =
            [gleam("run", "", Some("src/app.gleam")), gleam("test", "", None), gleam("inner-test", "libs/inner", None)];
        let id = |rel: &str| gleam_config(rel, &configs).map(|c| c.id);
        assert_eq!(id("src/app.gleam").as_deref(), Some("run"));
        assert_eq!(id("test/support/helpers.gleam").as_deref(), Some("test"));
        assert_eq!(id("libs/inner/test/inner_test.gleam").as_deref(), Some("inner-test"));
        for nothing in ["src/other.gleam", "dev/app_dev.gleam", "libs/inner/src/inner.gleam"] {
            assert_eq!(id(nothing), None, "{nothing}");
        }
        let main = "import gleam/io\n\npub fn main() {\n  io.println(\"a\")\n}\n";
        assert_eq!(summary(&find("src/app.gleam", main)), [(2, Kind::Main, "".into())]);
        assert!(find("src/app.gleam", "pub fn mainly() {}\nfn main() {}\n").is_empty());
        assert_eq!(title(&find("test/app_test.gleam", "pub fn a_test() {}\n")[0]), "Run 'gleam test'");
    }

    #[test]
    fn a_gutter_run_selects_the_package_that_owns_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let member = dir.path().join("worker");
        std::fs::create_dir_all(member.join("src")).unwrap();
        std::fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nname = \"root\"\n[workspace]\nmembers = [\"worker\"]\n",
        )
        .unwrap();
        std::fs::write(member.join("Cargo.toml"), "[package]\nname = \"worker\"\n").unwrap();
        let rel = "worker/src/lib.rs";
        let doc = find(rel, "/// ```\n/// f();\n/// ```\npub fn f() {}\n");
        let c = config(&doc[0], &dir.path().join(rel), rel).unwrap();
        assert_eq!(c.args, ["test", "-p", "worker", "--doc", "--", "f"]);
    }

    #[test]
    fn go_and_python_targets() {
        let go = find("a_test.go", "package main\n\nfunc TestAdd(t *testing.T) {\n}\nfunc main() {\n}\n");
        assert_eq!(summary(&go), [(2, Kind::Test, "TestAdd".into()), (4, Kind::Main, "".into())]);
        assert!(find("a.go", "package a\n\nfunc TestAdd(t *testing.T) {\n}\n").is_empty(), "only test files");
        let generate = find(
            "tools/gen.go",
            "package tools\n//go:generate go run gen.go -out=$GOFILE\nfunc helper() {}\n// go:generate ignored\n//go:generate   \n\t//go:generate indented\n",
        );
        assert_eq!(
            generate.iter().map(|t| (t.row, t.kind, t.name.as_str())).collect::<Vec<_>>(),
            [(1, Kind::Generate, "//go:generate go run gen.go -out=$GOFILE")]
        );
        let c = config(&generate[0], Path::new("/p/tools/gen.go"), "tools/gen.go").unwrap();
        assert_eq!(c.args, ["generate", "-run", r"^//go:generate go run gen\.go -out=\$GOFILE$", "gen.go"]);
        assert_eq!(c.cwd.unwrap().0, Path::new("/p/tools"));
        let py = find(
            "t.py",
            "class TestX:\n    def test_a(self):\n        pass\n\nif __name__ == \"__main__\":\n    pass\n",
        );
        assert_eq!(
            summary(&py),
            [(0, Kind::Suite, "TestX".into()), (1, Kind::Test, "TestX::test_a".into()), (4, Kind::Main, "".into())]
        );
        assert!(find("a.txt", "fn main() {}").is_empty());
    }

    #[test]
    fn an_unsaved_python_test_is_classified_from_the_buffer() {
        let text = "import unittest\n\nclass TestNew(unittest.TestCase):\n    def test_a(self):\n        pass\n";
        let test = find("t.py", text).into_iter().find(|t| t.kind == Kind::Test).unwrap();
        let file = Path::new("/nonexistent/t.py");
        assert_eq!(config_in(&test, file, "t.py", Some(text)).unwrap().kind, "unittest");
        assert_eq!(config_in(&test, file, "t.py", None).unwrap().kind, "pytest");
    }

    #[test]
    fn other_languages_find_their_tests_the_way_web_does() {
        let js = find(
            "src/a.test.ts",
            "describe('math', () => {\n  it.only(\"adds\", () => {});\n  test.each([1])('x %d', () => {});\n});\nconst it = 1;\n",
        );
        assert_eq!(
            js.iter().map(|t| (t.row, t.kind, t.name.as_str())).collect::<Vec<_>>(),
            [(0, Kind::Suite, "math"), (1, Kind::Test, "math > adds"), (2, Kind::Test, "math > x %d")]
        );
        assert!(find("src/a.ts", "it('a', f)").is_empty());
        let conditional = "it.skipIf(!process.env.CI)('on CI', f);\ntest.runIf(isOn(x))(\"when on\", f);\n";
        let vitest = find("src/a.test.ts", conditional);
        assert_eq!(
            vitest.iter().map(|t| (t.row, t.name.as_str())).collect::<Vec<_>>(),
            [(0, "on CI"), (1, "when on")],
            "Vitest's conditional tests"
        );
        let php = find(
            "tests/FooTest.php",
            "<?php\nclass FooTest extends TestCase {\n    public function testA() {}\n    #[Test]\n    public function other() {}\n    public function helper() {}\n}\n",
        );
        assert_eq!(
            summary(&php),
            [
                (1, Kind::Suite, "FooTest".into()),
                (2, Kind::Test, "FooTest::testA".into()),
                (4, Kind::Test, "FooTest::other".into())
            ]
        );
        let php = find(
            "tests/CalcTest.php",
            "<?php\nnamespace App;\nclass CalcTest extends TestCase\n{\n    function testImplicit() { close('}'); }\n    #[Test] public function attribute() {}\n    /** @test */ function documented() {}\n    /*\n    function testCommented() {}\n    */\n    public function testLast()\n    {\n        function testInner() {}\n    }\n}\n",
        );
        assert_eq!(
            php.iter().map(|t| (t.row, t.path.join("::"))).collect::<Vec<_>>(),
            [
                (2, "App\\CalcTest".into()),
                (4, "App\\CalcTest::testImplicit".into()),
                (5, "App\\CalcTest::attribute".into()),
                (6, "App\\CalcTest::documented".into()),
                (10, "App\\CalcTest::testLast".into())
            ]
        );
        let rb =
            find("test/a_test.rb", "class AddTest < Minitest::Test\n  def test_adds\n  end\nend\nclass Plain\nend\n");
        assert_eq!(summary(&rb), [(0, Kind::Suite, "AddTest".into()), (1, Kind::Test, "AddTest::test_adds".into())]);
        let java = find(
            "src/test/A.java",
            "package p;\nclass A {\n  @Test\n  void adds() {}\n  public static void main(String[] a) {}\n}\n",
        );
        assert_eq!(
            summary(&java),
            [(1, Kind::Suite, "p.A".into()), (3, Kind::Test, "p.A::adds".into()), (4, Kind::Main, "p.A".into())]
        );
        let kt = find("A.kt", "class B {\n  @Test fun works() {}\n}\nfun main() {}\n");
        assert_eq!(
            kt.iter().map(|t| (t.row, t.kind)).collect::<Vec<_>>(),
            [(0, Kind::Suite), (1, Kind::Test), (3, Kind::Main)]
        );
        let cs = find("A.cs", "namespace N;\nclass T {\n  [Fact]\n  public void Adds() {}\n}\n");
        assert_eq!(summary(&cs), [(1, Kind::Suite, "N.T".into()), (3, Kind::Test, "N.T::Adds".into())]);
    }

    #[test]
    fn csharp_tests_with_array_arguments_generic_ones_and_nested_classes_are_found() {
        let paths = |text: &str| -> Vec<(u32, String)> {
            find("A.cs", text).into_iter().map(|t| (t.row, t.path.join("::"))).collect()
        };
        let text = "class Sums {\n  [Theory]\n  [InlineData(new[] { 1, 2 }, 3)]\n  [InlineData(new int[] { 4, 5 },\n    9)]\n  public void Adds(int[] values, int sum) { var all = new[] { 1, 2 }; }\n  [TestCase(new[] { typeof(int[]) }, TestName = \"types\")]\n  public void Types(Type[] types) {}\n  [Test]\n  public void Lengths([Values(new[] { 1 }, new Demo.Color[2] { Color.Red, Color.Blue })] object values) {}\n  public void Helper(int[] values) {}\n}\nclass After {\n  [Fact] public void Runs() {}\n}\n";
        let expected = [
            (0, "Sums"),
            (5, "Sums::Adds"),
            (7, "Sums::Types"),
            (9, "Sums::Lengths"),
            (12, "After"),
            (13, "After::Runs"),
        ];
        assert_eq!(paths(text), expected.map(|(r, p)| (r, p.to_owned())));
        let text = "namespace N.M {\nclass Generic {\n  [Theory, InlineData(1, \"a\")]\n  public void Two<TKey, TValue>(TKey key, TValue value)\n    where TKey : struct\n    where TValue : class, IComparable<TValue>\n  {}\n  [Fact]\n  public Task<List<int>> Three<T>() where T : new() => Load<T>();\n  public void Helper<T>(T value) where T : class { Call<T>(value); }\n  class Inner { [Fact] public void Runs() {} }\n}\n}\n";
        let expected = [
            (1, "N.M.Generic"),
            (3, "N.M.Generic::Two"),
            (8, "N.M.Generic::Three"),
            (10, "N.M.Generic+Inner"),
            (10, "N.M.Generic+Inner::Runs"),
        ];
        assert_eq!(paths(text), expected.map(|(r, p)| (r, p.to_owned())));
    }

    #[test]
    fn a_cargo_package_above_the_project_root_is_not_selected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Cargo.toml"), "[package]\nname = \"outer\"\n").unwrap();
        let project = dir.path().join("proj");
        std::fs::create_dir_all(project.join("src")).unwrap();
        let rs = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let c = config(&rs[1], &project.join("src/lib.rs"), "src/lib.rs").unwrap();
        assert!(!c.args.contains(&"outer".to_owned()), "{:?}", c.args);
        std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"inner\"\n").unwrap();
        let c = config(&rs[1], &project.join("src/lib.rs"), "src/lib.rs").unwrap();
        assert!(c.args.windows(2).any(|w| w == ["-p", "inner"]), "{:?}", c.args);
    }

    #[test]
    fn the_gutter_offers_debug_only_when_a_session_can_start() {
        let rs = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let cargo = config(&rs[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
        assert!(can_debug(&rs[1], &cargo) && crate::launch::launch_config(&cargo, "/p").is_ok());
        let doc = find("src/lib.rs", "/// ```\n/// assert!(true);\n/// ```\npub fn f() {}\n");
        assert!(!can_debug(&doc[0], &config(&doc[0], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap()));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let rel = "src/test/kotlin/MoneyTest.kt";
        let kt = find(rel, "class MoneyTest {\n  @Test fun adds() {}\n}\n");
        let test = kt.iter().find(|t| t.kind == Kind::Test).unwrap();
        let jc = config(test, &dir.path().join(rel), rel).unwrap();
        assert!(can_debug(test, &jc));
        let mut go = cargo.clone();
        go.debug_adapter = Some("delve".into());
        assert!(can_debug(&rs[1], &go));
    }

    #[test]
    fn nextest_replaces_cargo_test_but_not_doctests() {
        let t = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let c = config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
        assert_eq!(with_rust_test_runner(c.clone(), false).args, c.args);
        assert_eq!(with_rust_test_runner(c, true).args, ["nextest", "run", "--", "tests::adds", "--exact"]);
        let mut doc = config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap();
        doc.args = vec!["+nightly".into(), "test".into(), "--doc".into()];
        assert_eq!(with_rust_test_runner(doc.clone(), true).args, doc.args);
        doc.args.retain(|a| a != "--doc");
        assert_eq!(with_rust_test_runner(doc, true).args, ["+nightly", "nextest", "run"]);
    }

    #[test]
    fn a_test_runs_through_cargo_with_its_module_path() {
        let t = find("src/lib.rs", "mod tests {\n    #[test]\n    fn adds() {}\n}\n");
        let args = |t: &Target| config(t, Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap().args;
        assert_eq!(args(&t[1]), ["test", "--", "tests::adds", "--exact"]);
        assert_eq!(args(&t[0]), ["test", "--", "tests::"], "a module runs its own tests, not `more_tests`");
        assert!(config(&t[1], Path::new("/p/src/lib.rs"), "src/lib.rs").unwrap().is_test);
    }

    const SPECS: &str = r#"package shop

import io.kotest.core.spec.style.BehaviorSpec
import io.kotest.core.spec.style.DescribeSpec
import io.kotest.core.spec.style.FunSpec
import io.kotest.core.spec.style.StringSpec
import io.kotest.datatest.withData

class CartSpec : FunSpec({
    test("adds items") { 1 shouldBe 1 }
    context("discounts") {
        test("ten percent") { }
        withData(
            "alpha",
            "beta",
        ) { }
    }
})

class PriceSpec : DescribeSpec({
    describe("rounding") {
        it("rounds up") { }
    }
})

class NameSpec : StringSpec({
    "trims (spaces)" { }
    "upper".config(enabled = true) { }
})

class OrderSpec : BehaviorSpec({
    Given("an order") {
        `when`("paid") {
            then("it ships") { }
        }
    }
})
"#;

    #[test]
    fn kotest_specs_have_their_containers_tests_and_rows() {
        let found = find("src/test/kotlin/shop/CartSpec.kt", SPECS);
        let rows: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.path.join(" / "))).collect();
        assert_eq!(
            rows,
            [
                (8, Kind::Suite, "shop.CartSpec".into()),
                (9, Kind::Test, "shop.CartSpec / adds items".into()),
                (10, Kind::Suite, "shop.CartSpec / discounts".into()),
                (11, Kind::Test, "shop.CartSpec / discounts / ten percent".into()),
                (13, Kind::Test, "shop.CartSpec / discounts / alpha".into()),
                (14, Kind::Test, "shop.CartSpec / discounts / beta".into()),
                (19, Kind::Suite, "shop.PriceSpec".into()),
                (20, Kind::Suite, "shop.PriceSpec / rounding".into()),
                (21, Kind::Test, "shop.PriceSpec / rounding / rounds up".into()),
                (25, Kind::Suite, "shop.NameSpec".into()),
                (26, Kind::Test, "shop.NameSpec / trims (spaces)".into()),
                (27, Kind::Test, "shop.NameSpec / upper".into()),
                (30, Kind::Suite, "shop.OrderSpec".into()),
                (31, Kind::Suite, "shop.OrderSpec / an order".into()),
                (32, Kind::Suite, "shop.OrderSpec / an order / paid".into()),
                (33, Kind::Test, "shop.OrderSpec / an order / paid / it ships".into()),
            ]
        );
        assert_eq!(found[3].name, "CartSpec > discounts > ten percent");
    }

    #[test]
    fn a_kotest_filter_matches_the_containers_on_the_way_and_escapes_names() {
        assert_eq!(kotest_filter(&["adds items".into()]), "adds items( -- *)?");
        assert_eq!(
            kotest_filter(&["an order".into(), "paid".into(), "it ships".into()]),
            "an order( -- paid( -- it ships( -- *)?)?)?"
        );
        assert_eq!(kotest_filter(&["Row(a=1, b=2)".into()]), r"Row\(a=1. b=2\)( -- *)?");
    }

    #[test]
    fn a_kotest_test_runs_its_spec_with_kotest_filters() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let file = dir.path().join("src/test/kotlin/shop/CartSpec.kt");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, SPECS).unwrap();
        let found = find("src/test/kotlin/shop/CartSpec.kt", SPECS);
        let c = config(&found[3], &file, "src/test/kotlin/shop/CartSpec.kt").unwrap();
        assert_eq!(c.args, ["test", "--tests", "shop.CartSpec"]);
        assert_eq!(c.env["kotest_filter_specs"], "shop.CartSpec");
        assert_eq!(c.env["kotest_filter_tests"], "discounts( -- ten percent( -- *)?)?");
        let spec = config(&found[0], &file, "src/test/kotlin/shop/CartSpec.kt").unwrap();
        assert_eq!(spec.args, ["test", "--tests", "shop.CartSpec"]);
        assert!(!spec.env.contains_key("kotest_filter_tests"));
    }

    #[test]
    fn a_junit_class_beside_a_kotest_spec_runs_only_its_method() {
        let text = "package shop\n\nimport io.kotest.core.spec.style.FunSpec\nimport org.junit.jupiter.api.Test\n\nclass PriceTest {\n    @Test\n    fun adds() {}\n\n    @Test\n    fun subtracts() {}\n}\n\nclass CartSpec : FunSpec({\n    test(\"empty\") {}\n})\n";
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let rel = "src/test/kotlin/shop/PriceTest.kt";
        let file = dir.path().join(rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        let found = find(rel, text);
        let adds = found.iter().find(|t| t.path == ["shop.PriceTest", "adds"]).expect("adds");
        let c = config(adds, &file, rel).unwrap();
        assert_eq!(c.args, ["test", "--tests", "shop.PriceTest.adds"]);
        assert!(c.env.is_empty(), "{:?}", c.env);
        let spec = found.iter().find(|t| t.path == ["shop.CartSpec", "empty"]).expect("the spec's test");
        let c = config(spec, &file, rel).unwrap();
        assert_eq!(c.args, ["test", "--tests", "shop.CartSpec"]);
        assert_eq!(c.env["kotest_filter_tests"], "empty( -- *)?");
    }

    #[test]
    fn a_gradle_test_uses_the_wrapper_and_a_go_test_has_a_debugger() {
        let dir = tempfile::tempdir().unwrap();
        let kt = dir.path().join("src/test/kotlin/MoneyTest.kt");
        std::fs::create_dir_all(kt.parent().unwrap()).unwrap();
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        let found = find("src/test/kotlin/MoneyTest.kt", "class MoneyTest {\n  @Test fun adds() {}\n}\n");
        let test = found.iter().find(|t| t.kind == Kind::Test).unwrap();
        let command = |file: &Path| config(test, file, "src/test/kotlin/MoneyTest.kt").unwrap().command;
        assert_eq!(command(&kt), "gradle");
        std::fs::write(dir.path().join(ide_core::process::wrapper_file("gradlew", cfg!(windows))), "").unwrap();
        assert_eq!(command(&kt), "./gradlew");

        let module = dir.path().join("feature/billing");
        std::fs::create_dir_all(module.join("src/test/kotlin")).unwrap();
        std::fs::write(dir.path().join("settings.gradle.kts"), "").unwrap();
        std::fs::write(module.join("build.gradle.kts"), "").unwrap();
        let file = module.join("src/test/kotlin/MoneyTest.kt");
        let rel = "feature/billing/src/test/kotlin/MoneyTest.kt";
        let c = config(test, &file, rel).unwrap();
        assert_eq!(c.cwd.as_ref().unwrap().0, dir.path(), "runs where the wrapper is");
        assert_eq!(c.args[..2], [":feature:billing:test", "--tests"]);
        // Another source set's tests run with its own task, once the build script declares it.
        let it = module.join("src/integrationTest/kotlin/MoneyTest.kt");
        let it_rel = "feature/billing/src/integrationTest/kotlin/MoneyTest.kt";
        assert_eq!(config(test, &it, it_rel).unwrap().args[0], ":feature:billing:test");
        let suites = "testing { suites { register<JvmTestSuite>(\"integrationTest\") } }\n";
        std::fs::write(module.join("build.gradle.kts"), suites).unwrap();
        assert_eq!(config(test, &it, it_rel).unwrap().args[0], ":feature:billing:integrationTest");
        assert_eq!(config(test, &file, rel).unwrap().args[0], ":feature:billing:test");
        let main = find("feature/billing/src/main/kotlin/Main.kt", "package shop.billing\n\nfun main() {\n}\n");
        let c = config(&main[0], &module.join("src/main/kotlin/Main.kt"), "feature/billing/src/main/kotlin/Main.kt")
            .unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("application", "java", false));
        assert_eq!(c.args, ["-cp", "${classpath}", "shop.billing.MainKt"]);
        assert_eq!(c.extras.module.as_deref(), Some("feature/billing"));
        let java = find("A.java", "package p;\npublic class A {\n  public static void main(String[] a) {}\n}\n");
        let c = config(&java[0], &dir.path().join("A.java"), "A.java").unwrap();
        assert_eq!(c.args[2], "p.A");

        // The build is the nearest settings file; a wrapper above it is used by its path.
        std::fs::write(module.join("settings.gradle.kts"), "").unwrap();
        let c = config(test, &file, rel).unwrap();
        assert_eq!(c.cwd.as_ref().unwrap().0, module);
        assert_eq!(c.args[0], "test");
        assert_eq!(c.command, "../../gradlew");
        let go = find("a_test.go", "package main\n\nfunc TestAdd(t *testing.T) {\n}\n");
        let go = config(&go[0], Path::new("/p/a_test.go"), "a_test.go").unwrap();
        assert_eq!(go.debug_adapter.as_deref(), Some("delve"));
    }

    #[test]
    fn a_kotlin_file_outside_any_build_runs_with_kotlinc() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("my app/9-hello world.kt");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let rel = "my app/9-hello world.kt";
        let found = find(
            rel,
            "package a.b

fun main() {}
",
        );
        let c = config(&found[0], &file, rel).unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str()), ("kotlin-file", "java"));
        assert_eq!(c.args[2], "a.b._9_hello_worldKt");
        assert_eq!(c.cwd.as_ref().unwrap().0, file.parent().unwrap());
        assert_eq!(c.extras.before_launch.len(), 1);
        assert!(!c.detected && c.debug_adapter.is_none());

        std::fs::write(&file, "@file:JvmName(\"Tool\")\nfun main() {}\n").unwrap();
        let c = config(&found[0], &file, rel).unwrap();
        assert_eq!(c.args[2], "a.b.Tool", "JvmName keeps the package");

        let object = find("A.kt", "object App {\n    @JvmStatic\n    fun main(a: Array<String>) {}\n}\n");
        let c = config(&object[0], &dir.path().join("A.kt"), "A.kt").unwrap();
        assert_eq!(c.args[2], "App");
        assert!(c.id.ends_with(":App"));

        let java = find("A.java", "public class A {\n  public static void main(String[] a) {}\n}\n");
        assert!(config(&java[0], &dir.path().join("A.java"), "A.java").is_none());
    }

    #[test]
    fn a_kts_script_is_one_target_unless_it_is_a_build_script() {
        let found = find("tools/run.kts", "fun main() {}\nprintln(1)\n");
        assert_eq!((found.len(), found[0].kind, found[0].name.as_str()), (1, Kind::Main, "run.kts"));
        assert!(find("build.gradle.kts", "plugins {}\n").is_empty());
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("tools/run.kts");
        let c = config(&found[0], &file, "tools/run.kts").unwrap();
        assert_eq!(
            (c.kind.as_str(), c.command.as_str(), c.args.clone()),
            ("kotlin-file", "kotlinc", vec!["-script".into(), file.to_string_lossy().into_owned()])
        );
        assert!(c.extras.before_launch.is_empty());

        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        assert!(config(&found[0], &file, "tools/run.kts").is_none());
        let kt = find("src/Main.kt", "fun main() {}\n");
        let c = config(&kt[0], &dir.path().join("src/Main.kt"), "src/Main.kt").unwrap();
        assert_eq!((c.kind.as_str(), c.args[2].as_str()), ("application", "MainKt"));
    }

    #[test]
    fn a_kotlin_main_a_build_owns_but_no_config_runs_has_no_run_entry() {
        let dir = tempfile::tempdir().unwrap();
        let kts = find("a.kts", "println(1)\n");
        let kt = find("src/A.kt", "fun main() {}\n");
        let (kts_file, kt_file) = (dir.path().join("a.kts"), dir.path().join("src/A.kt"));
        assert!(!kotlin_main_runs_nothing(&kts[0], &kts_file) && !kotlin_main_runs_nothing(&kt[0], &kt_file));
        std::fs::write(dir.path().join("settings.gradle.kts"), "").unwrap();
        assert!(kotlin_main_runs_nothing(&kts[0], &kts_file), "a script in a build");
        assert!(kotlin_main_runs_nothing(&kt[0], &kt_file), "only a settings file above it");
        std::fs::write(dir.path().join("build.gradle.kts"), "").unwrap();
        assert!(!kotlin_main_runs_nothing(&kt[0], &kt_file), "a build runs it as before");
        let c = find("a$b.kt", "fun main() {}\n");
        assert_eq!(config(&c[0], &dir.path().join("a$b.kt"), "a$b.kt").unwrap().args[2], "A_bKt");
    }

    #[test]
    fn a_maven_module_uses_the_wrapper_of_the_build() {
        let dir = tempfile::tempdir().unwrap();
        let module = dir.path().join("billing");
        let rel = "billing/src/test/java/MoneyTest.java";
        std::fs::create_dir_all(module.join("src/test/java")).unwrap();
        std::fs::write(dir.path().join("pom.xml"), "").unwrap();
        std::fs::write(module.join("pom.xml"), "").unwrap();
        let found = find(rel, "public class MoneyTest {\n  @Test void adds() {}\n}\n");
        let test = found.iter().find(|t| t.kind == Kind::Test).unwrap();
        let file = module.join("src/test/java/MoneyTest.java");
        let command = || config(test, &file, rel).unwrap().command;
        assert_eq!(command(), "mvn");
        let script = ide_core::process::wrapper_file("mvnw", cfg!(windows));
        std::fs::write(dir.path().join(script), "").unwrap();
        assert_eq!(command(), "../mvnw");
        std::fs::write(module.join(script), "").unwrap();
        assert_eq!(command(), "./mvnw");
    }

    #[test]
    fn go_benchmarks_and_subtests_run_only_themselves() {
        let text = "package calc\n\nimport \"testing\"\n\nfunc BenchmarkSum(b *testing.B) {}\n\nfunc TestSum(t *testing.T) {\n\tfor _, tc := range []struct{ name string }{\n\t\t{name: \"two items\"},\n\t} {\n\t\tt.Run(tc.name, func(t *testing.T) {})\n\t}\n}\n";
        let found = find("calc/sum_test.go", text);
        let args = |t: &Target| config(t, Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap().args;
        assert_eq!(args(&found[0]), ["test", "-run", "^$", "-bench", "^BenchmarkSum$"]);
        assert_eq!(
            (found[2].row, args(&found[2])),
            (8, vec!["test".into(), "-run".into(), "^TestSum$/^two_items$".into()])
        );
        let c = config(&found[2], Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap();
        assert_ne!(c.id, config(&found[1], Path::new("/p/calc/sum_test.go"), "calc/sum_test.go").unwrap().id);
    }

    #[test]
    fn ruby_tests_run_through_rake_or_minitest_with_bundler_and_exact_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("test")).unwrap();
        std::fs::create_dir_all(root.join("lib")).unwrap();
        let text = "require_relative \"test_helper\"\n\nmodule Outer\n  class LibraryTest < Minitest::Test\n    def test_by_author\n    end\n  end\nend\n";
        let file = root.join("test/library_test.rb");
        std::fs::write(&file, text).unwrap();
        let found = find("test/library_test.rb", text);
        let pick = |kind: Kind, name: &str| found.iter().find(|t| t.kind == kind && t.name == name).unwrap().clone();
        let (test, class, module) = (
            pick(Kind::Test, "Outer::LibraryTest#test_by_author"),
            pick(Kind::Suite, "Outer::LibraryTest"),
            pick(Kind::Suite, "Outer"),
        );
        let line = |t: &Target| {
            let c = config(t, &file, "test/library_test.rb").unwrap();
            assert!(c.is_test);
            assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
            assert_eq!(c.cwd.as_ref().unwrap().0, root);
            (c.kind, std::iter::once(c.command).chain(c.args).collect::<Vec<_>>().join(" "))
        };
        // No Gemfile, no Rakefile.
        assert_eq!(
            line(&test),
            ("ruby".into(), "ruby -Ilib -Itest test/library_test.rb --name=Outer::LibraryTest#test_by_author".into())
        );
        assert_eq!(line(&class).1, "ruby -Ilib -Itest test/library_test.rb --name=/^Outer::LibraryTest(#|::)/");
        assert_eq!(line(&module).1, "ruby -Ilib -Itest test/library_test.rb --name=/^Outer(#|::)/");
        // Bundler.
        std::fs::write(root.join("Gemfile"), "source \"https://rubygems.org\"\n").unwrap();
        assert_eq!(
            line(&test).1,
            "bundle exec ruby -Ilib -Itest test/library_test.rb --name=Outer::LibraryTest#test_by_author"
        );
        // The project's `rake test`.
        std::fs::write(root.join("Rakefile"), "require \"rake/testtask\"\nRake::TestTask.new(:test) do |t|\nend\n")
            .unwrap();
        assert_eq!(
            line(&test),
            (
                "rake".into(),
                "bundle exec rake test TEST=test/library_test.rb TESTOPTS=--name=Outer::LibraryTest#test_by_author"
                    .into()
            )
        );
        if cfg!(unix) {
            assert_eq!(
                line(&class).1,
                "bundle exec rake test TEST=test/library_test.rb TESTOPTS='--name=/^Outer::LibraryTest(#|::)/'"
            );
        }
        // A file the project does not contain finds its root from the Gemfile.
        let c = config(&test, &file, file.to_str().unwrap()).unwrap();
        assert_eq!(c.cwd.as_ref().unwrap().0, root);
        assert!(c.args.contains(&"TEST=test/library_test.rb".to_owned()), "{:?}", c.args);
        for unusual in ["price$USD", "price[1]", "a,b", "#{season}", "with spaces"] {
            let rel = format!("test/{unusual}_test.rb");
            let c = config(&test, &root.join(&rel), &rel).unwrap();
            assert_eq!(c.kind, "ruby");
            assert_eq!(c.args[4], rel);
            assert!(!c.args.iter().any(|arg| arg.starts_with("TEST=")));
        }
        // So does a project file in an app inside the project (a monorepo's backend/).
        let backend = root.join("backend");
        std::fs::create_dir_all(backend.join("test")).unwrap();
        std::fs::write(backend.join("Gemfile"), "").unwrap();
        let file = backend.join("test/library_test.rb");
        std::fs::write(&file, text).unwrap();
        let c = config(&test, &file, "backend/test/library_test.rb").unwrap();
        assert_eq!(c.cwd.as_ref().unwrap().0, backend);
        assert_eq!(
            c.args,
            ["exec", "ruby", "-Itest", "test/library_test.rb", "--name=Outer::LibraryTest#test_by_author"]
        );
    }

    #[test]
    fn a_rake_test_task_is_recognised_with_or_without_its_name() {
        for line in [
            "Rake::TestTask.new do |t|",
            "Rake::TestTask.new { |t| t.libs << \"test\" }",
            "Rake::TestTask.new(:test) do |t|",
            "Rake::TestTask.new :test do |t|",
            "Rake::TestTask.new(\"test\")",
            "Rake::TestTask.new(test: :prepare) do |t|",
            "Rake::TestTask.new(:test => [:prepare])",
            "Rake::TestTask.new(name: :test)",
        ] {
            assert!(declares_rake_test(line), "{line}");
        }
        for line in ["Rake::TestTask.new(:integration) do |t|", "Rake::TestTask.new(\"spec\")", "task :test"] {
            assert!(!declares_rake_test(line), "{line}");
        }
    }

    #[test]
    fn a_ruby_script_with_a_shebang_runs_through_bundler() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("Gemfile"), "").unwrap();
        let text = "#!/usr/bin/env ruby\n# frozen_string_literal: true\nputs 1\n";
        assert!(has_language(Path::new("bin/shelf")) && !has_language(Path::new("LICENSE")));
        let found = find("bin/shelf", text);
        assert_eq!(summary(&found), [(0, Kind::Main, String::new())]);
        let c = config(&found[0], &root.join("bin/shelf"), "bin/shelf").unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("ruby", "bundle", false));
        assert_eq!(c.args, ["exec", "ruby", "bin/shelf"]);
        assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
        assert!(find("lib/a.rb", "class A\nend\n").is_empty());
        assert!(find("bin/tool", "#!/bin/sh\necho\n").is_empty());
        assert_eq!(find("tools/report.rb", "#!/usr/bin/ruby -w\n").len(), 1);
    }

    #[test]
    fn rake_tasks_run_by_their_full_names_through_bundler() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("lib/tasks")).unwrap();
        std::fs::write(root.join("Gemfile"), "").unwrap();
        std::fs::write(root.join("Rakefile"), "").unwrap();
        let rakefile = "require \"rake/testtask\"\n\nRake::TestTask.new(:test) do |t|\n  t.libs << \"test\"\nend\n\n# task :commented\ndesc \"Print the report\"\ntask :report do\n  ruby \"bin/shelf\"\nend\n\ntask default: :test\n";
        assert!(has_language(Path::new("Rakefile")) && has_language(Path::new("lib/tasks/db.rake")));
        let found = find("Rakefile", rakefile);
        let names: Vec<(u32, &str)> = found.iter().map(|t| (t.row, t.name.as_str())).collect();
        assert_eq!(names, [(2, "test"), (8, "report"), (12, "default")]);
        assert_eq!((label(&found[1]), title(&found[1])), ("report".to_owned(), "Run 'rake report'".to_owned()));
        let c = config(&found[1], &root.join("Rakefile"), "Rakefile").unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("rake", "bundle", false));
        assert_eq!(c.args, ["exec", "rake", "report"]);
        assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
        assert!(config(&found[0], &root.join("Rakefile"), "Rakefile").unwrap().is_test);

        let db = "namespace :db do\n  desc \"Seed\"\n  task seed: :environment do\n    puts 1\n  end\n\n  namespace \"cache\" do\n    task(:clear)\n  end\nend\n\ntask \"stats\"\n";
        let found = find("lib/tasks/db.rake", db);
        let names: Vec<(u32, &str)> = found.iter().map(|t| (t.row, t.name.as_str())).collect();
        assert_eq!(names, [(2, "db:seed"), (7, "db:cache:clear"), (11, "stats")]);
        let file = root.join("lib/tasks/db.rake");
        let c = config(&found[1], &file, &file.to_string_lossy()).unwrap();
        assert_eq!(c.args, ["exec", "rake", "db:cache:clear"]);
        assert_eq!(c.cwd.map(|c| c.to_path_buf()), Some(root.to_path_buf()), "from the project, found by its markers");
    }

    #[test]
    fn rspec_groups_and_examples_are_named_as_rspec_names_them() {
        let text = r##"# frozen_string_literal: true

require "spec_helper"

RSpec.describe Shelf::Book do
  subject(:book) { described_class.new("  Dune ", "Frank Herbert", 1965) }

  it "strips the title" do
    expect(book.title).to eq("Dune")
  end

  describe "#classic?" do
    it 'is true after fifty years' do
    end

    it("is false for a new book") { expect(1).to eq(1) }
  end

  context "when \"quoted\"", :slow do
    xit "is pending" do
    end
    it { is_expected.to be_a(Shelf::Book) }
  end

  describe Shelf::Library, "with books" do
    specify "counts" do
    end
  end
end
"##;
        let found = find("spec/book_spec.rb", text);
        let got: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.name.clone())).collect();
        assert_eq!(
            got,
            [
                (4, Kind::Suite, "Shelf::Book".into()),
                (7, Kind::Test, "Shelf::Book strips the title".into()),
                (11, Kind::Suite, "Shelf::Book#classic?".into()),
                (12, Kind::Test, "Shelf::Book#classic? is true after fifty years".into()),
                (15, Kind::Test, "Shelf::Book#classic? is false for a new book".into()),
                (18, Kind::Suite, "Shelf::Book when \"quoted\"".into()),
                (19, Kind::Test, "Shelf::Book when \"quoted\" is pending".into()),
                (21, Kind::Test, "Shelf::Book when \"quoted\" example at line 22".into()),
                (24, Kind::Suite, "Shelf::Book Shelf::Library with books".into()),
                (25, Kind::Test, "Shelf::Book Shelf::Library with books counts".into()),
            ]
        );
        assert_eq!(found[3].path, ["Shelf::Book", "#classic?", "is true after fifty years"]);

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("spec")).unwrap();
        std::fs::write(dir.path().join("Gemfile"), "").unwrap();
        let c = config(&found[3], &dir.path().join("spec/book_spec.rb"), "spec/book_spec.rb").unwrap();
        assert_eq!((c.kind.as_str(), c.command.as_str(), c.is_test), ("rspec", "bundle", true));
        assert_eq!(c.args, ["exec", "rspec", "spec/book_spec.rb:13"]);
        assert_eq!(c.debug_adapter.as_deref(), Some("rdbg"));
    }

    fn cmake_target(id: &str, runner: Option<&str>, sources: &[&str]) -> RunConfig {
        let mut extras = ide_run::RunExtras { test_runner: runner.map(Into::into), ..Default::default() };
        extras.params.insert("cmakeSources".into(), sources.join("\n"));
        RunConfig {
            id: id.into(),
            name: id.rsplit(':').next().unwrap_or(id).into(),
            kind: "cmake-application".into(),
            command: format!("/p/build/{id}"),
            args: vec!["--verbose".into()],
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: runner.is_some(),
            debug_adapter: Some("lldb-dap".into()),
            allow_parallel: false,
            extras,
        }
    }

    #[test]
    fn c_and_cpp_find_main_and_the_tests_of_each_framework() {
        let text = "#include <gtest/gtest.h>\n\nint main(int argc, char** argv) {}\nvoid  main ()\nint mainly() {}\nstatic int main_(void);\nTEST(Math, Adds) {}\nTEST_F(Fix, Works) {}\nTEST_CASE(\"a, b\", \"[x]\") {}\n";
        let found = find("/p/src/t.cpp", text);
        let rows: Vec<(u32, Kind, String)> = found.iter().map(|t| (t.row, t.kind, t.name.clone())).collect();
        assert_eq!(
            rows,
            [
                (2, Kind::Main, "main".into()),
                (3, Kind::Main, "main".into()),
                (6, Kind::Test, "Math.Adds".into()),
                (7, Kind::Test, "Fix.Works".into()),
                (8, Kind::Test, "a, b".into())
            ]
        );
        assert_eq!(found[2].path, ["Math", "Adds"]);
        assert_eq!(find("/p/a.c", "int main(void) {}\n").len(), 1);
        assert!(has_language(Path::new("/p/a.cc")) && !has_language(Path::new("/p/a.h")));
        // C / C++ targets run through the CMake target that builds the file, never on their own.
        assert!(config(&found[0], Path::new("/p/src/t.cpp"), "src/t.cpp").is_none());
    }

    #[test]
    fn a_cpp_target_runs_its_cmake_target_and_a_test_adds_its_filter() {
        let configs = [
            cmake_target("cmake:app", None, &["/p/src/main.cpp", "/p/src/shapes.cpp"]),
            cmake_target("cmake:gt", Some("gtest"), &["/p/tests/gt.cpp", "/p/src/shapes.cpp"]),
            cmake_target("cmake:ct", Some("catch2"), &["/p/tests/ct.cpp"]),
        ];
        let main = find("/p/src/main.cpp", "int main() {}\n").remove(0);
        let run = native_config(&main, Path::new("/p/src/main.cpp"), "src/main.cpp", "", &configs).unwrap();
        assert_eq!((run.id.as_str(), run.args.as_slice()), ("cmake:app", &["--verbose".to_owned()][..]));
        assert!(native_owner(Kind::Main, Path::new("/p/src/other.cpp"), &configs).is_none());

        let line = "TEST_P(Param, Works) {";
        let test = find("/p/tests/gt.cpp", line).remove(0);
        let run = native_config(&test, Path::new("/p/tests/gt.cpp"), "tests/gt.cpp", line, &configs).unwrap();
        assert_eq!(run.args, ["--verbose", "--gtest_filter=*Param.Works/*"]);
        assert_eq!(
            (run.id.as_str(), run.name.as_str()),
            ("context:target:cmake:gt:tests/gt.cpp:Param/Works", "Param.Works")
        );
        assert!(run.is_test && run.detected && run.command == "/p/build/cmake:gt");

        let line = "TEST_CASE(\"adds, with [brackets]\") {";
        let test = find("/p/tests/ct.cpp", line).remove(0);
        let run = native_config(&test, Path::new("/p/tests/ct.cpp"), "tests/ct.cpp", line, &configs).unwrap();
        assert_eq!(run.args.last().unwrap(), "adds\\, with \\[brackets\\]");
        // A test declared in a file no test executable builds has nothing to run.
        assert!(native_owner(Kind::Test, Path::new("/p/src/main.cpp"), &configs).is_none());
    }

    #[test]
    fn a_javascript_program_runs_with_node_from_its_package() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, text) in [
            ("package.json", "{}"),
            ("src/main.js", ""),
            ("tools/package.json", "{}"),
            ("tools/bin/gen.mjs", ""),
            ("loose/a.cjs", ""),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let run = |rel: &str| {
            let t = script_in(rel, "console.log(1)\n").unwrap();
            assert_eq!((t.kind, title(&t)), (Kind::Main, format!("Run '{}'", rel.rsplit('/').next().unwrap())));
            let c = config(&t, &root.join(rel), rel).unwrap();
            let cwd = c.cwd.as_ref().unwrap().0.strip_prefix(root).unwrap().to_string_lossy().into_owned();
            (c.kind, c.command, c.args, cwd, c.debug_adapter, c.is_test)
        };
        let node = |args: &str, cwd: &str| {
            ("node".into(), "node".into(), vec![args.to_owned()], cwd.to_owned(), Some("js-debug".into()), false)
        };
        assert_eq!(run("src/main.js"), node("src/main.js", ""));
        assert_eq!(run("tools/bin/gen.mjs"), node("bin/gen.mjs", "tools"));
        // Without a package of its own the nearest one above it: the project's.
        assert_eq!(run("loose/a.cjs"), node("loose/a.cjs", ""));

        // A test file runs its tests, a JSX file is not run as a program.
        assert_eq!(find("src/a.test.js", "describe('a', () => {});\n")[0].kind, Kind::Suite);
        assert!(script("src/a.test.js").is_none() && script("src/A.jsx").is_none());
    }

    #[test]
    fn package_json_scripts_are_found_on_their_lines() {
        let text = "{\n  \"name\": \"x\",\n  \"config\": { \"scripts\": { \"no\": 1 } },\n  \"scripts\": {\n    \"build\": \"tsc\",\n    \"te\\\"st\": \"jest --x \\\"{\\\"\",\n    \"start:dev\": \"node a.js\"\n  },\n  \"files\": [\"a\", {\"b\": 1}]\n}\n";
        assert_eq!(
            package_scripts(text),
            [(4, "build".to_owned()), (5, "te\"st".to_owned()), (6, "start:dev".to_owned())]
        );
        let found = find("web/package.json", text);
        assert_eq!(
            found.iter().map(|t| (t.row, t.kind, title(t))).collect::<Vec<_>>()[0],
            (4, Kind::Script, "Run 'build'".into())
        );
        assert!(has_language(Path::new("/p/web/package.json")));
        assert!(package_scripts("{\"scripts\": 1, \"a\": {\"b\": 2}}").is_empty());
    }

    #[test]
    fn a_script_runs_as_the_configuration_detection_lists() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (path, text) in [
            (
                "package.json",
                r#"{"name": "top", "scripts": {"build": "tsc", "test": "jest"}, "packageManager": "pnpm@9"}"#,
            ),
            ("pnpm-workspace.yaml", "packages:\n  - 'packages/*'\n"),
            ("packages/ui/package.json", r#"{"name": "@acme/ui", "scripts": {"dev": "vite"}}"#),
            ("tools/gen/package.json", r#"{"scripts": {"gen": "node gen.js"}}"#),
        ] {
            std::fs::create_dir_all(root.join(path).parent().unwrap()).unwrap();
            std::fs::write(root.join(path), text).unwrap();
        }
        let detected = ide_run::detect(root);
        for (rel, script) in
            [("package.json", "test"), ("packages/ui/package.json", "dev"), ("tools/gen/package.json", "gen")]
        {
            let text = std::fs::read_to_string(root.join(rel)).unwrap();
            let target = find(rel, &text).into_iter().find(|t| t.name == script).unwrap();
            let c = config(&target, &root.join(rel), rel).unwrap();
            let listed = detected.iter().find(|d| d.id == c.id).unwrap_or_else(|| {
                panic!("{} not among {:?}", c.id, detected.iter().map(|d| &d.id).collect::<Vec<_>>())
            });
            assert_eq!(
                (&c.command, &c.args, &c.cwd, &c.name),
                (&listed.command, &listed.args, &listed.cwd, &listed.name)
            );
        }
    }

    #[test]
    fn a_javascript_test_runs_with_its_packages_runner_and_name_filter() {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("unit/package.json", r#"{"scripts": {"test": "node --test"}}"#),
            ("unit/test/a.js", "describe('inventory', () => {\n  it('ships %s', () => {});\n});\n"),
            ("specs/package.json", r#"{"devDependencies": {"mocha": "^10"}}"#),
            ("specs/test/b.spec.js", "describe('pricing', () => {\n  it('adds (tax)', () => {});\n});\n"),
            ("cart/package.json", r#"{"scripts": {"test": "jasmine"}}"#),
            ("cart/spec/cartSpec.js", "describe('cart', () => {\n  it('totals', () => {});\n});\n"),
            ("own/package.json", r#"{"devDependencies": {"jest": "^30"}}"#),
            ("own/test/c.test.js", "import { test } from 'node:test';\ntest('alone', () => {});\n"),
            ("web/package.json", r#"{"devDependencies": {"jest": "^30"}}"#),
            ("web/test/helper.js", "export const x = 1;\n"),
            ("site/package.json", r#"{"name": "site"}"#),
            ("site/vite.config.js", "export default {\n  test: { environment: 'node' },\n};\n"),
            ("site/test/home.test.js", "describe('home', () => {\n  it('renders', () => {});\n});\n"),
        ];
        for (rel, text) in files {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let run = |rel: &str, row: usize| {
            let text = std::fs::read_to_string(dir.path().join(rel)).unwrap();
            let found = find(rel, &text);
            config(&found[row], &dir.path().join(rel), rel).unwrap()
        };

        let node = run("unit/test/a.js", 1);
        assert_eq!(node.command, "node");
        assert_eq!(node.args, ["--test", "--test-name-pattern=^ships .*$", "test/a.js"]);
        assert_eq!(node.cwd.as_ref().unwrap().0, dir.path().join("unit"));
        assert!(!node.env.contains_key("NODE_OPTIONS"));
        assert_eq!(node.extras.test_runner.as_deref(), Some("node-test"));
        let suite = run("unit/test/a.js", 0);
        assert_eq!(suite.args[1], "--test-name-pattern=^inventory");

        let mocha = run("specs/test/b.spec.js", 1);
        assert_eq!(mocha.command, "npx");
        assert_eq!(mocha.args, ["mocha", "test/b.spec.js", "--grep", r"^pricing adds \(tax\)$"]);
        let jasmine = run("cart/spec/cartSpec.js", 1);
        assert_eq!(
            (jasmine.command.as_str(), jasmine.args.clone()),
            ("npx", vec!["jasmine".to_owned(), "spec/cartSpec.js".into(), "--filter=^cart totals$".into()])
        );
        assert_eq!(run("own/test/c.test.js", 0).command, "node", "the file's own node:test import wins");
        assert!(find("web/test/helper.js", "export const x = 1;\n").is_empty(), "no test calls, no icons");

        // A Vite configuration with a `test` section configures Vitest, installed or not.
        let vitest = run("site/test/home.test.js", 1);
        assert_eq!(vitest.command, "npx");
        assert_eq!(vitest.args, ["vitest", "run", "test/home.test.js", "-t", "^home (?:> )?renders$"]);
        assert_eq!(vitest.extras.test_runner.as_deref(), Some("vitest"));
        assert_eq!(crate::testtree::framework_of(&vitest), Some(crate::testtree::Framework::Js));
        assert_eq!(crate::testtree::framework_of(&mocha), Some(crate::testtree::Framework::Mocha));
    }

    #[test]
    fn test_scripts_name_their_runner() {
        assert_eq!(script_runner("node --test --test-concurrency=1"), Some(JsTestRunner::NodeTest));
        assert_eq!(script_runner("node server.js --test"), None, "an argument of the program");
        assert_eq!(script_runner("tsc && mocha 'test/**/*.js'"), Some(JsTestRunner::Mocha));
        assert_eq!(script_runner("./node_modules/.bin/jasmine"), Some(JsTestRunner::Jasmine));
        assert_eq!(script_runner("vitest run"), Some(JsTestRunner::Vitest));
        assert_eq!(script_runner("cross-env CI=1 jest --ci"), Some(JsTestRunner::Jest));
        assert_eq!(script_runner("echo jest"), None);
        assert_eq!(script_runner("vitest run > out"), Some(JsTestRunner::Vitest));
    }
}
