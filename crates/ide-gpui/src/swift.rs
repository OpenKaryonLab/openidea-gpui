//! Swift packages: the gutter targets of a Swift file and the `swift run` / `swift test` lines they run,
//! as the web version finds them (`features/run/targets.ts` `swiftTargets`, `producers.ts` `swiftTest`).

use crate::targets::{Kind, Target};
use ide_run::RunConfig;
use regex::Regex;
use std::path::{Path, PathBuf};

/// The folder of the `Package.swift` a file at `rel` (relative to the project) belongs to, as a
/// relative path (`""` for the project folder), and the target folder name: `Sources/<target>/…` or
/// `Tests/<target>/…`, SwiftPM's layout.
pub fn package_of(rel: &str) -> Option<(String, String, bool)> {
    let parts: Vec<_> = rel.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".").collect();
    let at = parts.iter().rposition(|p| *p == "Sources" || *p == "Tests")?;
    if parts.len() < at + 3 {
        return None;
    }
    Some((parts[..at].join("/"), parts[at + 1].to_owned(), parts[at] == "Tests"))
}

/// LLDB's function breakpoint spelling for the declaration on a zero-based line. Qualify methods
/// with their enclosing types, including extensions, to avoid stopping in a different type.
pub fn method_at(path: &Path, text: &str, row: u32) -> Option<String> {
    static SYNTAX: std::sync::LazyLock<ide_language::Syntax> = std::sync::LazyLock::new(ide_language::Syntax::new);
    if path.extension()? != "swift" || text.len() > crate::targets::MAX_SCAN {
        return None;
    }
    let line = text.lines().nth(row as usize)?;
    if !line.contains("func") {
        return None;
    }
    SYNTAX
        .with_parsed(&ide_core::LanguageId::new("swift"), text, &|| false, |p| {
            line.match_indices("func").find_map(|(col, _)| {
                let point = tree_sitter::Point::new(row as usize, col);
                let end = tree_sitter::Point::new(row as usize, col + "func".len());
                let token = p.tree.root_node().descendant_for_point_range(point, end)?;
                let function = token.parent()?;
                if token.kind() != "func" || function.kind() != "function_declaration" {
                    return None;
                }
                let name = function.child_by_field_name("name")?;
                if name.kind() != "simple_identifier" || name.is_missing() {
                    return None;
                }
                let mut names = vec![text.get(name.byte_range())?.trim_matches('`')];
                for node in std::iter::successors(function.parent(), |n| n.parent()) {
                    match node.kind() {
                        "function_body" | "lambda_literal" => return None,
                        "class_declaration" => {
                            let ty = text.get(node.child_by_field_name("name")?.byte_range())?;
                            names.push(ty.split('<').next()?.trim_matches('`'));
                        }
                        _ => {}
                    }
                }
                names.reverse();
                Some(names.join("."))
            })
        })
        .ok()
        .flatten()
}

/// Blanks string literals and drops a line comment, so braces and attributes inside them do not count.
fn code(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut quoted, mut escaped) = (false, false);
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if quoted {
            match (escaped, c) {
                (true, _) => escaped = false,
                (false, '\\') => escaped = true,
                (false, '"') => {
                    quoted = false;
                    out.push('"');
                }
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                quoted = true;
                out.push('"');
            }
            '/' if chars.peek() == Some(&'/') => break,
            c => out.push(c),
        }
    }
    out
}

fn word_at(s: &str, word: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    s.match_indices(word).map(|(i, _)| i).find(|&i| {
        let before = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_' || bytes[i - 1] == b'@');
        let end = i + word.len();
        let after = end >= bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        before && after
    })
}

/// The identifier at the start of `rest` and what follows it; an escaped one (`` `default` ``) without its backticks.
fn ident(rest: &str) -> Option<(&str, &str)> {
    let rest = rest.trim_start();
    if let Some(escaped) = rest.strip_prefix('`') {
        let end = escaped.find('`')?;
        return (end > 0).then(|| (&escaped[..end], &escaped[end + 1..]));
    }
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| (&rest[..end], &rest[end..]))
}

/// A type declaration on the line: (keyword, name, what follows the name).
fn type_decl(line: &str) -> Option<(&'static str, String, String)> {
    for kw in ["class", "struct", "actor", "enum", "extension"] {
        let Some(i) = word_at(line, kw) else { continue };
        let rest = &line[i + kw.len()..];
        let Some((name, after)) = ident(rest) else { continue };
        if matches!(name, "func" | "var" | "let" | "subscript") {
            continue;
        }
        return Some((kw, name.to_owned(), after.to_owned()));
    }
    None
}

/// Swift tests: `func test…()` methods of `XCTestCase` subclasses, Swift Testing `@Test` functions (free or
/// in a type), and the types holding them or marked `@Suite`; a `@main` type and the top of a `main.swift`
/// run the executable. A test's path is its enclosing types and the function (`[TallySuite, addsPrices]`),
/// as `swift test --filter` and the results name them.
pub fn targets(text: &str, rel: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let Some((_, target, in_tests)) = package_of(rel) else { return out };
    if !in_tests {
        let file = rel.rsplit(['/', '\\']).next().unwrap_or(rel);
        if file == "main.swift" {
            let row = text.lines().position(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with("//") && !t.starts_with("import ")
            });
            out.push(Target { row: row.unwrap_or(0) as u32, kind: Kind::Main, name: target, path: Vec::new() });
            return out;
        }
        let mut main = false;
        for (row, raw) in text.lines().enumerate() {
            let line = code(raw);
            if word_at(&line, "@main").is_some() || line.trim_start().starts_with("@main") {
                main = true;
            }
            if main && type_decl(&line).is_some() {
                out.push(Target { row: row as u32, kind: Kind::Main, name: target, path: Vec::new() });
                break;
            }
        }
        return out;
    }
    let imports = text.lines().any(|l| {
        let t = l.trim_start();
        let t = t.strip_prefix("@testable ").unwrap_or(t);
        t.strip_prefix("import ").is_some_and(|m| matches!(m.trim(), "XCTest" | "Testing"))
    });
    if !imports {
        return out;
    }
    struct Open {
        name: String,
        depth: i32,
        row: u32,
        xctest: bool,
        suite: bool,
        tests: u32,
    }
    let mut types: Vec<Open> = Vec::new();
    let (mut depth, mut test_attr, mut suite_attr) = (0i32, false, false);
    for (row, raw) in text.lines().enumerate() {
        let line = code(raw);
        let row = row as u32;
        if line.contains("@Test") && word_at(&line.replace('@', " "), "Test").is_some() {
            test_attr = true;
        }
        if line.contains("@Suite") {
            suite_attr = true;
        }
        let func = word_at(&line, "func").and_then(|i| {
            let (name, after) = ident(&line[i + 4..])?;
            let after = after.trim_start();
            after.starts_with('(').then(|| (name.to_owned(), after.starts_with("()") || after.starts_with("( )")))
        });
        if let Some((kw, name, after)) = type_decl(&line).filter(|_| func.is_none() || !line.contains("func ")) {
            let xctest =
                kw == "class" && after.trim_start().starts_with(':') && word_at(&after, "XCTestCase").is_some();
            types.push(Open { name, depth, row, xctest, suite: suite_attr, tests: 0 });
            test_attr = false;
            suite_attr = false;
        } else if let Some((name, no_args)) = func {
            let owner = types.last();
            let direct = owner.map_or(depth == 0, |o| depth == o.depth + 1);
            let xctest = owner.is_some_and(|o| o.xctest) && direct && name.starts_with("test") && no_args;
            if direct && (test_attr || xctest) {
                let mut path: Vec<String> = types.iter().map(|t| t.name.clone()).collect();
                path.push(name);
                out.push(Target { row, kind: Kind::Test, name: path.join("."), path });
                types.iter_mut().for_each(|t| t.tests += 1);
            }
            test_attr = false;
            suite_attr = false;
        }
        for c in line.chars() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if let Some(t) = types.pop_if(|t| depth == t.depth)
                        && (t.tests > 0 || t.suite)
                    {
                        let mut path: Vec<String> = types.iter().map(|o| o.name.clone()).collect();
                        path.push(t.name);
                        out.push(Target { row: t.row, kind: Kind::Suite, name: path.join("."), path });
                    }
                }
                _ => {}
            }
        }
    }
    out.sort_by_key(|t| t.row);
    out
}

/// The `swift test --filter` expression of a test or suite path in the test target `module`: a regular expression
/// over `Module.Type/test()`, from the start of the module's name to the end of the last name.
pub fn filter(module: &str, path: &[String]) -> String {
    let parts: Vec<String> = path.iter().map(|p| regex::escape(p.trim_end_matches("()"))).collect();
    format!(r"(?:^|[^\w.]){}\.{}(?:[^\w]|$)", regex::escape(module), parts.join("/"))
}

/// Gutter targets omit the labels Swift Testing includes in test IDs. Keep them in the tree and in
/// rerun filters, and compare the function's base name only when painting a gutter icon.
pub fn result_of_target(result: &[String], module: &str, target: &Target) -> bool {
    let path = match result.split_first() {
        Some((m, path)) if m == module => path,
        // Corelibs XCTest can omit the module when its class is ambiguous.
        Some(_) if result.len() == 2 && !result[1].contains('(') => result,
        _ => return false,
    };
    if target.kind == Kind::Suite {
        return path.len() > target.path.len() && path.starts_with(&target.path);
    }
    let (Some((function, suite)), Some((name, owner))) = (path.split_last(), target.path.split_last()) else {
        return false;
    };
    suite == owner && function.split_once('(').map_or(function.as_str(), |(f, _)| f) == name
}

/// The executable products of a manifest whose targets include `target`; a target no product names
/// builds a product of its own name.
fn product_of(manifest: &str, target: &str) -> String {
    let quoted = format!("\"{target}\"");
    for (i, _) in manifest.match_indices(".executable(") {
        let body = &manifest[i..];
        let body = &body[..body.find(')').unwrap_or(body.len())];
        let Some(targets) = body.split_once("targets:").map(|(_, t)| t) else { continue };
        if targets.contains(&quoted)
            && let Some(name) = body.split_once("name:").and_then(|(_, n)| n.split('"').nth(1))
        {
            return name.to_owned();
        }
    }
    target.to_owned()
}

/// The configuration that runs `target` of the Swift file `file` (`rel` inside the project).
pub fn config(target: &Target, file: &Path, rel: &str) -> Option<RunConfig> {
    let (package, module, _) = package_of(rel)?;
    let depth = rel.split(['/', '\\']).filter(|s| !s.is_empty() && *s != ".").count()
        - package.split('/').filter(|p| !p.is_empty()).count();
    let dir: PathBuf = file.ancestors().nth(depth)?.to_path_buf();
    if !dir.join("Package.swift").is_file() {
        return None;
    }
    let mut extras = ide_run::RunExtras::default();
    let (name, args, test, id) = match target.kind {
        Kind::Main => {
            // As the detected `swift run` configurations: built first, then run (and debugged) without a build.
            let manifest = std::fs::read_to_string(dir.join("Package.swift")).unwrap_or_default();
            let product = product_of(&manifest, &module);
            extras.before_launch.push(ide_run::BeforeLaunchTask {
                kind: "command".into(),
                target: format!("swift build --product {product}"),
                ..Default::default()
            });
            extras.params.insert("product".into(), product.clone());
            (
                format!("Run {product}"),
                vec!["run".to_owned(), "--skip-build".to_owned(), product.clone()],
                false,
                format!("swiftpm:gutter:run:{package}:{product}"),
            )
        }
        _ => {
            // What Debug launches: the XCTest selection `Module.Class/method`, or Swift Testing's filter.
            let text = std::fs::read_to_string(file).unwrap_or_default();
            let xctest = target.path.first().is_some_and(|class| {
                let decl = Regex::new(&format!(r"\bclass\s+{}\s*:[^{{]*\bXCTestCase\b", regex::escape(class)));
                decl.is_ok_and(|d| d.is_match(&text))
            });
            if xctest {
                extras.params.insert(TEST_LIBRARY.into(), "xctest".into());
                extras.params.insert(XCTEST.into(), format!("{module}.{}", target.path.join("/")));
            } else {
                extras.params.insert(TEST_LIBRARY.into(), "swift-testing".into());
            }
            (
                format!("Test {}", target.name),
                vec!["test".to_owned(), "--filter".to_owned(), filter(&module, &target.path)],
                true,
                format!("swiftpm:gutter:test:{package}:{module}.{}", target.path.join("/")),
            )
        }
    };
    Some(RunConfig {
        id,
        name,
        kind: "swiftpm".into(),
        command: "swift".into(),
        args,
        cwd: Some(dir.into()),
        env: Default::default(),
        detected: false,
        is_test: test,
        debug_adapter: Some("lldb-dap".into()),
        allow_parallel: false,
        extras,
    })
}

/// Resolve Swift Packages / Update Swift Packages (`swift package resolve|update`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PackageOperation {
    Resolve,
    Update,
}

impl PackageOperation {
    pub fn title(self) -> &'static str {
        match self {
            PackageOperation::Resolve => "Resolve Swift Packages",
            PackageOperation::Update => "Update Swift Packages",
        }
    }

    fn command(self) -> &'static str {
        match self {
            PackageOperation::Resolve => "resolve",
            PackageOperation::Update => "update",
        }
    }
}

/// The manifest a package action runs on: `path` if it is a `Package.swift`, else the project
/// root's one, if there is one.
pub fn package_manifest(path: Option<&Path>, root: Option<&Path>) -> Option<PathBuf> {
    let is_manifest = |p: &Path| p.file_name().is_some_and(|n| n == "Package.swift");
    match path.filter(|p| is_manifest(p)) {
        Some(p) => Some(p.to_path_buf()),
        None => root.map(|r| r.join("Package.swift")).filter(|m| m.is_file()),
    }
}

/// `swift package resolve|update` in the folder of `manifest`.
pub fn package_command(operation: PackageOperation, manifest: &Path) -> Option<RunConfig> {
    let dir = manifest.parent().filter(|_| manifest.file_name().is_some_and(|n| n == "Package.swift"))?;
    Some(RunConfig {
        id: format!("swiftpm:{}:{}", operation.command(), manifest.display()),
        name: format!("swift package {}", operation.command()),
        kind: "swiftpm".into(),
        command: "swift".into(),
        args: vec!["package".into(), operation.command().into()],
        cwd: Some(dir.to_path_buf().into()),
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    })
}

/// The test library a `swift test` configuration debugs (`xctest` or `swift-testing`), and the XCTest selection.
const TEST_LIBRARY: &str = "swiftTestLibrary";
const XCTEST: &str = "swiftXCTest";
/// Marks a `swift test` configuration whose test build was added for Debug.
const DEBUG_BUILD: &str = "swiftDebugBuild";

/// The `swift build` options of a `swift run` / `swift test` line that change where the build goes.
fn build_flags(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if matches!(
            a.as_str(),
            "-c" | "--configuration" | "--scratch-path" | "--build-path" | "--triple" | "--swift-sdk"
        ) {
            out.push(a.clone());
            out.extend(it.next().cloned());
        } else if ["--configuration=", "--scratch-path=", "--build-path=", "--triple=", "--swift-sdk="]
            .iter()
            .any(|p| a.starts_with(p))
        {
            out.push(a.clone());
        } else if a == "--" {
            break;
        }
    }
    out
}

/// A flag as one shell word: quoted only when it holds more than path-safe characters.
fn quote_flag(flag: &str) -> String {
    let plain = !flag.is_empty() && flag.chars().all(|c| c.is_ascii_alphanumeric() || "-_./=:+@%,".contains(c));
    if plain { flag.to_owned() } else { crate::testtree::shell_quote(flag) }
}

/// The package name in `Package.swift`: the test bundle is `<name>PackageTests.xctest`.
fn package_name(manifest: &str) -> Option<String> {
    let at = manifest.find("Package(")?;
    let rest = &manifest[at..];
    rest.split_once("name:").and_then(|(_, n)| n.split('"').nth(1)).map(str::to_owned)
}

/// Debug of a `swift test` configuration: its tests are built first (`swift build --build-tests`).
pub fn for_debug(mut config: RunConfig) -> RunConfig {
    if !crate::swifttest::is_test_run(&config) || config.extras.params.contains_key(DEBUG_BUILD) {
        return config;
    }
    let mut line = vec!["swift".to_owned(), "build".to_owned(), "--build-tests".to_owned()];
    line.extend(build_flags(&config.args).iter().map(|f| quote_flag(f)));
    config.extras.before_launch.push(ide_run::BeforeLaunchTask {
        kind: "command".into(),
        target: line.join(" "),
        ..Default::default()
    });
    config.extras.params.insert(DEBUG_BUILD.into(), "1".into());
    config
}

/// The `--filter` values of a `swift test` line.
fn filters(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--filter" {
            out.extend(it.next().cloned());
        } else if let Some(f) = a.strip_prefix("--filter=") {
            out.push(f.to_owned());
        }
    }
    out
}

/// Where the test bundle goes in a macOS launch: the host puts the bundle `swift build --show-bin-path` names there.
const BUNDLE_ARG: &str = "${swiftpm.product}";

/// The launch that debugs the tests of a `swift test` configuration in `cwd` (its package folder): the test
/// executable (Linux, Windows) or bundle (macOS) `<Package>PackageTests.xctest`, where the host finds it with
/// `swift build --show-bin-path` and the configuration's build options, given an XCTest selection or Swift Testing's
/// options. macOS: the bundle is loaded by `xcrun xctest` (XCTest) or `swiftpm-testing-helper` (Swift Testing).
pub fn test_launch(rc: &RunConfig, cwd: &str, adapter: &str) -> Result<ide_dap::LaunchConfig, String> {
    test_launch_on(rc, cwd, adapter, cfg!(target_os = "macos"))
}

fn test_launch_on(rc: &RunConfig, cwd: &str, adapter: &str, macos: bool) -> Result<ide_dap::LaunchConfig, String> {
    let manifest = std::fs::read_to_string(Path::new(cwd).join("Package.swift"))
        .map_err(|_| format!("No Package.swift in {cwd}: the tests of '{}' cannot be found.", rc.name))?;
    let name = package_name(&manifest).ok_or("Package.swift names no package.")?;
    let bundle = format!("{name}PackageTests.xctest");
    let build = build_flags(&rc.args);
    let swift_testing = rc.extras.params.get(TEST_LIBRARY).is_some_and(|l| l == "swift-testing");
    let mut args: Vec<String> = Vec::new();
    if swift_testing {
        args.extend(["--testing-library".to_owned(), "swift-testing".to_owned()]);
        for f in filters(&rc.args) {
            args.extend(["--filter".to_owned(), f]);
        }
    } else if let Some(selection) = rc.extras.params.get(XCTEST) {
        args.push(selection.clone());
    }
    let mut vars = rc.env.clone();
    if macos && swift_testing {
        helper_env(&mut vars, xcrun_platform().as_deref());
    }
    let env: Vec<String> = vars.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let mut extra = serde_json::json!({});
    if adapter == "lldb-dap" {
        extra["env"] = serde_json::json!(env);
    }
    let program = if macos {
        // As `swift test`: xctest loads the bundle, the Swift Testing helper dlopens the binary inside it.
        let product = if swift_testing { format!("{bundle}/Contents/MacOS/{name}PackageTests") } else { bundle };
        extra["swiftpm"] = serde_json::json!({ "product": product, "buildArgs": build, "argument": BUNDLE_ARG });
        if swift_testing {
            args.splice(0..0, ["--test-bundle-path".to_owned(), BUNDLE_ARG.to_owned()]);
            // /usr/bin/swift is a shim; the helper sits beside the selected toolchain.
            let swift = xcrun_find("swift")
                .map(PathBuf::from)
                .or_else(|| which("swift"))
                .unwrap_or_else(|| PathBuf::from("/usr/bin/swift"));
            let helper = swift.parent().unwrap_or(Path::new("/")).join("../libexec/swift/pm/swiftpm-testing-helper");
            helper.to_string_lossy().into_owned()
        } else {
            let selection = std::mem::take(&mut args);
            args = selection.into_iter().flat_map(|s| ["-XCTest".to_owned(), s]).collect();
            args.push(BUNDLE_ARG.to_owned());
            xcrun_find("xctest").unwrap_or_else(|| "xctest".into())
        }
    } else {
        extra["swiftpm"] = serde_json::json!({ "product": bundle, "buildArgs": build });
        format!("{cwd}/.build/debug/{bundle}")
    };
    Ok(ide_dap::LaunchConfig {
        name: rc.name.clone(),
        adapter: adapter.to_owned(),
        request: "launch".into(),
        program: Some(program),
        args,
        cwd: Some(PathBuf::from(cwd).into()),
        env: vars,
        extra_json: Some(extra.to_string()),
    })
}

/// What `swift test` adds for the Swift Testing helper on macOS: the macOS platform's developer frameworks and
/// libraries (Testing, XCTest and, since Xcode 16, XCTestCore among the private frameworks), which the test binary
/// the helper dlopens links against.
fn helper_env(vars: &mut std::collections::BTreeMap<String, String>, platform: Option<&Path>) {
    let Some(platform) = platform else { return };
    let paths =
        |dirs: &[&str]| dirs.iter().map(|d| platform.join(d).to_string_lossy().into_owned()).collect::<Vec<_>>();
    for (key, dirs) in [
        ("DYLD_FRAMEWORK_PATH", paths(&["Developer/Library/Frameworks", "Developer/Library/PrivateFrameworks"])),
        ("DYLD_LIBRARY_PATH", paths(&["Developer/usr/lib"])),
    ] {
        let dir = dirs.join(":");
        let value = match vars.get(key).filter(|v| !v.is_empty()) {
            Some(own) => format!("{own}:{dir}"),
            None => dir,
        };
        vars.insert(key.to_owned(), value);
    }
}

/// `xcrun --sdk macosx --show-sdk-platform-path`: the macOS platform of the selected Xcode.
fn xcrun_platform() -> Option<PathBuf> {
    let out =
        std::process::Command::new("xcrun").args(["--sdk", "macosx", "--show-sdk-platform-path"]).output().ok()?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
}

fn which(tool: &str) -> Option<PathBuf> {
    ide_core::tool_path::find_command(tool, &ide_core::tool_path::search_path(), Path::new("/"))
}

/// `xcrun -f <tool>`: the tool of the selected Xcode.
fn xcrun_find(tool: &str) -> Option<String> {
    let out = std::process::Command::new("xcrun").args(["-f", tool]).output().ok()?;
    let path = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !path.is_empty()).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swift_method_breakpoints_use_qualified_names_only_on_func_lines() {
        let src = r#"// func comment() {}
struct Holder {
    class Worker {
        static func `default`(_ value: String) -> String {
            func local() {}
            return "func string()"
        }
    }
}
extension Holder.Worker {
    func start() {}
}
func launch() {}"#;
        let path = Path::new("App.swift");
        assert_eq!(method_at(path, src, 3).as_deref(), Some("Holder.Worker.default"));
        assert_eq!(method_at(path, src, 10).as_deref(), Some("Holder.Worker.start"));
        assert_eq!(method_at(path, src, 12).as_deref(), Some("launch"));
        for row in [0, 1, 4, 5, 9, 13] {
            assert_eq!(method_at(path, src, row), None);
        }
        assert_eq!(method_at(Path::new("App.go"), src, 3), None);
    }

    #[test]
    fn package_actions_run_in_the_manifests_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let manifest = root.join("Package.swift");
        let source = root.join("Sources/App/main.swift");
        assert_eq!(package_manifest(Some(&source), Some(root)), None);
        std::fs::write(&manifest, "").unwrap();
        assert_eq!(package_manifest(Some(&source), Some(root)), Some(manifest.clone()));
        let nested = root.join("Tools/Package.swift");
        assert_eq!(package_manifest(Some(&nested), Some(root)), Some(nested.clone()));
        assert_eq!(package_manifest(None, None), None);

        let c = package_command(PackageOperation::Update, &nested).unwrap();
        assert_eq!((c.command.as_str(), c.args.join(" ")), ("swift", "package update".to_owned()));
        assert_eq!(c.cwd.map(|p| p.0), Some(root.join("Tools")));
        assert_eq!(c.name, "swift package update");
        assert!(package_command(PackageOperation::Resolve, &source).is_none());
        assert_eq!(PackageOperation::Resolve.title(), "Resolve Swift Packages");
    }

    const SWIFT_TESTS: &str = include_str!("../../../fixtures/swiftpm-app/Tests/TallyTests/TallySwiftTests.swift");
    const XC_TESTS: &str = include_str!("../../../fixtures/swiftpm-app/Tests/TallyTests/TallyXCTests.swift");

    fn summary(t: &[Target]) -> Vec<(u32, Kind, String)> {
        t.iter().map(|t| (t.row, t.kind, t.path.join("/"))).collect()
    }

    #[test]
    fn swift_testing_functions_their_suite_and_free_tests() {
        let found = targets(SWIFT_TESTS, "Tests/TallyTests/TallySwiftTests.swift");
        assert_eq!(
            summary(&found),
            [
                (4, Kind::Suite, "TallySuite".into()),
                (5, Kind::Test, "TallySuite/addsPrices".into()),
                (10, Kind::Test, "TallySuite/singlePrice".into()),
                (16, Kind::Test, "TallySuite/deliberatelyFails".into()),
                (21, Kind::Test, "freeFunctionTest".into()),
            ]
        );
    }

    #[test]
    fn xctest_methods_without_arguments_of_an_xctestcase_subclass() {
        let found = targets(XC_TESTS, "Tests/TallyTests/TallyXCTests.swift");
        assert_eq!(
            summary(&found),
            [
                (3, Kind::Suite, "TallyXCTests".into()),
                (4, Kind::Test, "TallyXCTests/testTotalOfNothingIsZero".into()),
                (8, Kind::Test, "TallyXCTests/testTotalAddsPrices".into()),
                (13, Kind::Test, "TallyXCTests/testDeliberatelyFails".into()),
            ]
        );
        let helper = "import XCTest\nclass Base: XCTestCase {\n    func testWith(_ x: Int) {}\n    func helper() {}\n    let s = \"class Fake: XCTestCase {\"\n}\n";
        assert!(targets(helper, "Tests/T/A.swift").is_empty());
        assert!(targets(XC_TESTS, "Sources/Tally/A.swift").is_empty(), "tests only in a test target");
        assert!(targets("@Test func a() {}\n", "Tests/T/A.swift").is_empty(), "no testing import");
    }

    #[test]
    fn nested_types_and_extensions_name_the_path() {
        let text = "import Testing\n\nextension Outer {\n    @Suite(\"Inner\") struct Inner {\n        @Test(arguments: [1, 2]) func each(n: Int) {}\n    }\n}\n";
        let found = targets(text, "Pkg/Tests/T/A.swift");
        assert_eq!(
            summary(&found),
            [
                (2, Kind::Suite, "Outer".into()),
                (3, Kind::Suite, "Outer/Inner".into()),
                (4, Kind::Test, "Outer/Inner/each".into())
            ]
        );
    }

    #[test]
    fn an_executable_runs_from_main_swift_or_its_main_type() {
        let main = targets("import Foundation\n\nprint(\"hi\")\n", "Sources/greet/main.swift");
        assert_eq!(summary(&main), [(2, Kind::Main, "".into())]);
        assert_eq!(main[0].name, "greet");
        let app =
            targets("import ArgumentParser\n\n@main\nstruct Tool: ParsableCommand {\n}\n", "Sources/Tool/Tool.swift");
        assert_eq!(summary(&app), [(3, Kind::Main, "".into())]);
        assert!(targets("struct Plain {}\n", "Sources/Lib/Plain.swift").is_empty());
    }

    #[test]
    fn filters_match_what_swift_test_names() {
        let re = |m: &str, p: &[&str]| {
            regex::Regex::new(&filter(m, &p.iter().map(|s| s.to_string()).collect::<Vec<_>>())).unwrap()
        };
        assert!(re("TallyTests", &["TallySuite", "addsPrices"]).is_match("TallyTests.TallySuite/addsPrices()"));
        assert!(
            re("TallyTests", &["TallySuite", "addsPrices"]).is_match("TallyTests.TallySuite/addsPrices()/A.swift:5:6")
        );
        assert!(!re("TallyTests", &["TallySuite", "adds"]).is_match("TallyTests.TallySuite/addsPrices()"));
        let xc = re("TallyTests", &["TallyXCTests", "testTotalAddsPrices"]);
        assert!(xc.is_match("TallyTests.TallyXCTests/testTotalAddsPrices"));
        assert!(re("TallyTests", &["TallySuite"]).is_match("TallyTests.TallySuite/singlePrice()"));
        assert!(re("TallyTests", &["freeFunctionTest"]).is_match("TallyTests.freeFunctionTest()"));
    }

    #[test]
    fn swift_gutter_states_match_function_labels_in_the_selected_module() {
        let found = targets(SWIFT_TESTS, "Tests/TallyTests/TallySwiftTests.swift");
        let result = ["TallyTests", "TallySuite", "addsPrices(amount:)"].map(String::from);
        assert!(result_of_target(&result, "TallyTests", &found[0]));
        assert!(result_of_target(&result, "TallyTests", &found[1]));
        assert!(!result_of_target(&result, "TallyTests", &found[2]));
        assert!(!result_of_target(&result, "OtherTests", &found[1]));
        let free = ["TallyTests", "freeFunctionTest()"].map(String::from);
        assert!(result_of_target(&free, "TallyTests", &found[4]));
        let xc = targets(XC_TESTS, "Tests/TallyTests/TallyXCTests.swift");
        let result = ["TallyXCTests", "testTotalAddsPrices"].map(String::from);
        assert!(result_of_target(&result, "TallyTests", &xc[2]));
    }

    #[test]
    fn swift_targets_and_working_directory_accept_native_windows_separators() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("tools/pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(pkg.join("Package.swift"), "").unwrap();
        let rel = r"tools\pkg\Tests\TallyTests\A.swift";
        let found = targets(SWIFT_TESTS, rel);
        let c = config(&found[1], &pkg.join("Tests/TallyTests/A.swift"), rel).unwrap();
        assert_eq!(c.cwd.unwrap().0, pkg);
        assert!(c.id.contains("tools/pkg:TallyTests."));
        let rel = r"tools\pkg\Sources\App\main.swift";
        let main = targets("print(1)", rel);
        assert_eq!(config(&main[0], &pkg.join("Sources/App/main.swift"), rel).unwrap().cwd.unwrap().0, pkg);
    }

    #[test]
    fn a_gutter_filter_selects_its_own_test_module() {
        let path = ["ParserTests".to_owned(), "testEmpty".to_owned()];
        let core = regex::Regex::new(&filter("CoreTests", &path)).unwrap();
        assert!(core.is_match("CoreTests.ParserTests/testEmpty"));
        assert!(!core.is_match("UITests.ParserTests/testEmpty"));
        assert!(!core.is_match("MyCoreTests.ParserTests/testEmpty"));
        assert!(!core.is_match("CoreTests.ParserTests/testEmptyList"));
    }

    #[test]
    fn a_backtick_named_test_function_gets_its_target() {
        let text = "import Testing\n\nstruct `Edge cases` {\n    @Test func `default`() {}\n}\n";
        let found = targets(text, "Tests/T/A.swift");
        assert_eq!(
            summary(&found),
            [(2, Kind::Suite, "Edge cases".into()), (3, Kind::Test, "Edge cases/default".into())]
        );
    }

    #[test]
    fn a_target_runs_in_its_package_folder() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("tools/pkg");
        std::fs::create_dir_all(pkg.join("Tests/AppTests")).unwrap();
        std::fs::write(
            pkg.join("Package.swift"),
            "let package = Package(name: \"P\", products: [.executable(name: \"app\", targets: [\"App\"])], targets: [])\n",
        )
        .unwrap();
        let rel = "tools/pkg/Tests/AppTests/A.swift";
        let found = targets("import XCTest\nfinal class ATests: XCTestCase {\n    func testA() {}\n}\n", rel);
        let c = config(&found[1], &dir.path().join(rel), rel).unwrap();
        assert_eq!((c.command.as_str(), c.kind.as_str(), c.is_test), ("swift", "swiftpm", true));
        assert_eq!(c.args, ["test", "--filter", r"(?:^|[^\w.])AppTests\.ATests/testA(?:[^\w]|$)"]);
        assert_eq!(c.cwd.unwrap().0, pkg);
        let rel = "tools/pkg/Sources/App/main.swift";
        let main = targets("print(1)\n", rel);
        let c = config(&main[0], &dir.path().join(rel), rel).unwrap();
        assert_eq!(c.args, ["run", "--skip-build", "app"], "the product that builds the target");
        assert_eq!(c.extras.params.get("product").map(String::as_str), Some("app"));
        assert_eq!(c.extras.before_launch[0].target, "swift build --product app");
        assert!(config(&main[0], &dir.path().join("x/Sources/App/main.swift"), "x/Sources/App/main.swift").is_none());
    }

    #[test]
    fn debugging_a_test_builds_the_tests_and_launches_the_test_executable() {
        let pkg = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app");
        let pkg = pkg.canonicalize().unwrap();
        let config_of = |rel: &str, name: &str| {
            let file = pkg.join(rel);
            let text = std::fs::read_to_string(&file).unwrap();
            let t = targets(&text, rel).into_iter().find(|t| t.path.last().is_some_and(|l| l == name)).unwrap();
            config(&t, &file, rel).unwrap()
        };
        let xc = config_of("Tests/TallyTests/TallyXCTests.swift", "testTotalAddsPrices");
        let debug = for_debug(xc.clone());
        assert_eq!(debug.extras.before_launch[0].target, "swift build --build-tests");
        assert_eq!(for_debug(debug.clone()).extras.before_launch.len(), 1, "added once");
        let cwd = pkg.to_string_lossy();
        let l = test_launch(&xc, &cwd, "lldb-dap").unwrap();
        let extra: serde_json::Value = serde_json::from_str(l.extra_json.as_deref().unwrap()).unwrap();
        if cfg!(target_os = "macos") {
            assert_eq!(l.args[..2], ["-XCTest", "TallyTests.TallyXCTests/testTotalAddsPrices"]);
        } else {
            assert_eq!(l.args, ["TallyTests.TallyXCTests/testTotalAddsPrices"]);
            assert_eq!(extra["swiftpm"], serde_json::json!({ "product": "TallyPackageTests.xctest", "buildArgs": [] }));
        }
        let st = config_of("Tests/TallyTests/TallySwiftTests.swift", "addsPrices");
        let l = test_launch(&st, &cwd, "lldb-dap").unwrap();
        let tail = [
            "--testing-library",
            "swift-testing",
            "--filter",
            r"(?:^|[^\w.])TallyTests\.TallySuite/addsPrices(?:[^\w]|$)",
        ];
        assert_eq!(l.args[l.args.len() - 4..], tail);
        let mut release = st.clone();
        release.args.extend(["-c".to_owned(), "release".to_owned()]);
        assert_eq!(for_debug(release).extras.before_launch[0].target, "swift build --build-tests -c release");
        let mut spaced = st.clone();
        spaced.args.extend(["--scratch-path".to_owned(), "/my dir/.b".to_owned()]);
        let spaced = for_debug(spaced);
        assert_eq!(spaced.extras.before_launch[0].target, "swift build --build-tests --scratch-path '/my dir/.b'");
    }

    #[test]
    fn a_macos_test_launch_takes_the_bundle_from_the_build_the_prerequisite_made() {
        let pkg = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app").canonicalize().unwrap();
        let cwd = pkg.to_string_lossy();
        let config_of = |rel: &str, name: &str| {
            let file = pkg.join(rel);
            let text = std::fs::read_to_string(&file).unwrap();
            let t = targets(&text, rel).into_iter().find(|t| t.path.last().is_some_and(|l| l == name)).unwrap();
            let mut c = config(&t, &file, rel).unwrap();
            c.args.extend(["--scratch-path", "/tmp/swift-build", "--configuration=release"].map(String::from));
            c
        };
        let swiftpm = serde_json::json!({
            "product": "TallyPackageTests.xctest",
            "buildArgs": ["--scratch-path", "/tmp/swift-build", "--configuration=release"],
            "argument": BUNDLE_ARG,
        });
        let xc = config_of("Tests/TallyTests/TallyXCTests.swift", "testTotalAddsPrices");
        let l = test_launch_on(&xc, &cwd, "lldb-dap", true).unwrap();
        assert_eq!(l.args, ["-XCTest", "TallyTests.TallyXCTests/testTotalAddsPrices", BUNDLE_ARG]);
        let extra: serde_json::Value = serde_json::from_str(l.extra_json.as_deref().unwrap()).unwrap();
        assert_eq!(extra["swiftpm"], swiftpm);
        let st = config_of("Tests/TallyTests/TallySwiftTests.swift", "addsPrices");
        let l = test_launch_on(&st, &cwd, "lldb-dap", true).unwrap();
        assert_eq!(l.args[..2], ["--test-bundle-path", BUNDLE_ARG]);
        let extra: serde_json::Value = serde_json::from_str(l.extra_json.as_deref().unwrap()).unwrap();
        // The helper dlopens what follows --test-bundle-path: the bundle's binary, not the bundle.
        let binary = "TallyPackageTests.xctest/Contents/MacOS/TallyPackageTests";
        let mut helper = swiftpm.clone();
        helper["product"] = binary.into();
        assert_eq!(extra["swiftpm"], helper);
        // The host puts the binary where the build options put it.
        let mut arguments = serde_json::json!({ "args": l.args });
        let built = Path::new("/tmp/swift-build/release").join(binary);
        ide_dap::swiftpm::apply(&mut arguments, &helper, &built);
        assert_eq!(
            arguments["args"][1],
            "/tmp/swift-build/release/TallyPackageTests.xctest/Contents/MacOS/TallyPackageTests"
        );
    }

    #[test]
    fn the_swift_testing_helper_gets_the_platform_frameworks_after_the_configurations_own_paths() {
        let platform = Path::new("/X.app/Contents/Developer/Platforms/MacOSX.platform");
        let mut vars = std::collections::BTreeMap::from([("DYLD_LIBRARY_PATH".to_owned(), "/mine".to_owned())]);
        helper_env(&mut vars, Some(platform));
        assert_eq!(
            vars["DYLD_FRAMEWORK_PATH"],
            "/X.app/Contents/Developer/Platforms/MacOSX.platform/Developer/Library/Frameworks:\
             /X.app/Contents/Developer/Platforms/MacOSX.platform/Developer/Library/PrivateFrameworks"
        );
        assert_eq!(
            vars["DYLD_LIBRARY_PATH"],
            "/mine:/X.app/Contents/Developer/Platforms/MacOSX.platform/Developer/usr/lib"
        );
        let mut none = std::collections::BTreeMap::new();
        helper_env(&mut none, None);
        assert!(none.is_empty());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_swift_testing_helper_is_found_in_the_selected_toolchain() {
        if xcrun_find("swift").is_none() {
            return;
        }
        let pkg = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app").canonicalize().unwrap();
        let rel = "Tests/TallyTests/TallySwiftTests.swift";
        let t =
            targets(SWIFT_TESTS, rel).into_iter().find(|t| t.path.last().is_some_and(|l| l == "addsPrices")).unwrap();
        let rc = config(&t, &pkg.join(rel), rel).unwrap();
        let l = test_launch(&rc, &pkg.to_string_lossy(), "lldb-dap").unwrap();
        let program = PathBuf::from(l.program.unwrap());
        assert!(program.canonicalize().is_ok(), "{} does not exist", program.display());
    }
}
