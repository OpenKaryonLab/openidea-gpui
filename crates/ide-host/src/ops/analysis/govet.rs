//! Check Project with go vet: `go vet -json ./...` in each Go module, its findings and compile errors as editor ranges.
use ide_core::error::ErrorKind;
use ide_core::settings::Settings;
use ide_core::{CancellationToken, IdeResult, IpcPath, Pos, Range, Severity};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GoVetFinding {
    pub path: IpcPath,
    pub range: Range,
    pub analyzer: String,
    pub message: String,
    pub severity: Severity,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GoVetModule {
    /// The module path of its go.mod.
    pub module: String,
    pub dir: IpcPath,
    /// The folder relative to the project, `.` for the project folder.
    pub rel_path: String,
    pub findings: Vec<GoVetFinding>,
    /// Why this module could not be checked, or what `go vet` reported that is no finding.
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct GoVetReport {
    /// The modules that were checked before the run ended, in the order they ran.
    pub modules: Vec<GoVetModule>,
    pub cancelled: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Analyzer {
    Findings(Vec<Raw>),
    Failed { error: String },
}

#[derive(Deserialize)]
struct Raw {
    posn: String,
    #[serde(default)]
    end: String,
    message: String,
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub findings: Vec<GoVetFinding>,
    /// Failures of single analyzers and unreadable output, shown whatever the exit status.
    pub errors: Vec<String>,
    /// Output lines that are neither JSON nor a compile error: a reason only when `go vet` failed.
    pub other: Vec<String>,
}

/// `path:line:col` split from the right, as the path may hold colons. A missing column is 0.
fn split_posn(posn: &str) -> Option<(&str, u32, u32)> {
    let (rest, last) = posn.rsplit_once(':')?;
    let last: u32 = last.parse().ok()?;
    match rest.rsplit_once(':').and_then(|(file, line)| Some((file, line.parse::<u32>().ok()?))) {
        Some((file, line)) => Some((file, line, last)),
        None => Some((rest, last, 0)),
    }
}

/// A compile error without the name of the tool in front of it, which is `vet.exe` on Windows.
fn without_vet(line: &str) -> &str {
    ["vet: ", "vet.exe: "].iter().find_map(|tool| line.strip_prefix(tool)).unwrap_or(line)
}

/// `path:line:col: message` of a compile error, split from the left at the first `:number:`.
fn split_error(text: &str) -> Option<(&str, u32, u32, &str)> {
    text.match_indices(':').find_map(|(at, _)| {
        text[..at].ends_with(".go").then_some(())?;
        let (line, rest) = text[at + 1..].split_once(':')?;
        let line = line.parse().ok()?;
        let (col, message) = match rest.split_once(": ") {
            Some((col, message)) if col.parse::<u32>().is_ok() => (col.parse().ok()?, message),
            _ => (0, rest.trim_start()),
        };
        Some((&text[..at], line, col, message))
    })
}

struct Sources<'a> {
    read: &'a dyn Fn(&Path) -> Option<String>,
    texts: HashMap<PathBuf, Option<String>>,
}

impl Sources<'_> {
    /// The editor position of a 1-based line and byte column of `path`.
    fn pos(&mut self, path: &Path, line: u32, col: u32) -> Pos {
        let row = line.saturating_sub(1);
        let byte = col.saturating_sub(1) as usize;
        let text = self.texts.entry(path.to_owned()).or_insert_with(|| (self.read)(path));
        match text.as_deref().and_then(|t| t.lines().nth(row as usize)) {
            Some(src) => Pos::new(row, src[..src.floor_char_boundary(byte)].encode_utf16().count() as u32),
            None => Pos::new(row, byte as u32),
        }
    }
}

/// `a/../b` as `b`, without touching the file system.
fn clean(path: PathBuf) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir if out.file_name().is_some() => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// `go: downloading …` and the like: progress on stderr, not a failure.
fn is_progress(line: &str) -> bool {
    ["go: downloading ", "go: finding ", "go: extracting "].iter().any(|p| line.starts_with(p))
}

/// Splits one stream into JSON objects (a `{` line to the `}` line that closes it, or a one-line object)
/// and the text around them.
fn split_stream(stream: &str) -> (Vec<String>, Vec<&str>) {
    let (mut blocks, mut plain) = (Vec::new(), Vec::new());
    let mut lines = stream.lines();
    while let Some(line) = lines.next() {
        if !line.starts_with('{') {
            plain.push(line);
        } else if line.trim_end().len() > 1 && line.trim_end().ends_with('}') {
            blocks.push(line.to_owned());
        } else {
            let mut block = line.to_owned();
            for next in lines.by_ref() {
                block.push('\n');
                block.push_str(next);
                if next.trim_end() == "}" {
                    break;
                }
            }
            blocks.push(block);
        }
    }
    (blocks, plain)
}

/// The findings and errors of one `go vet -json` run in `dir`. `read` gives a file's text.
/// Newer toolchains print the JSON to stdout, older ones to stderr between `# package` lines.
pub fn parse(stdout: &str, stderr: &str, dir: &Path, read: &dyn Fn(&Path) -> Option<String>) -> Parsed {
    enum Last {
        None,
        Finding,
        Other,
    }
    let mut out = Parsed::default();
    let mut sources = Sources { read, texts: HashMap::new() };
    for stream in [stdout, stderr] {
        let (blocks, plain) = split_stream(stream);
        type Objects = BTreeMap<String, BTreeMap<String, Analyzer>>;
        for block in blocks {
            for packages in serde_json::Deserializer::from_str(&block).into_iter::<Objects>() {
                let Ok(packages) = packages else {
                    out.errors.push("go vet wrote output that is not readable".into());
                    break;
                };
                for (package, analyzers) in packages {
                    for (analyzer, found) in analyzers {
                        let found = match found {
                            Analyzer::Findings(found) => found,
                            Analyzer::Failed { error } => {
                                out.errors.push(format!("{package}: {analyzer}: {error}"));
                                continue;
                            }
                        };
                        for raw in found {
                            let Some((file, line, col)) = split_posn(&raw.posn) else {
                                out.errors.push(format!("{analyzer}: {} ({})", raw.message, raw.posn));
                                continue;
                            };
                            let path = clean(dir.join(file));
                            let start = sources.pos(&path, line, col);
                            let end = match split_posn(&raw.end) {
                                Some((end_file, line, col)) if clean(dir.join(end_file)) == path => {
                                    sources.pos(&path, line, col)
                                }
                                _ => start,
                            };
                            out.findings.push(GoVetFinding {
                                path: path.into(),
                                range: Range::new(start, end),
                                analyzer: analyzer.clone(),
                                message: raw.message,
                                severity: Severity::Warning,
                            });
                        }
                    }
                }
            }
        }
        let mut last = Last::None;
        for raw in plain.into_iter().map(str::trim_end).filter(|l| !l.trim().is_empty()) {
            if raw.starts_with([' ', '\t']) {
                // Detail lines (`have A(int)`, `go get …`) belong to the message above.
                let text = raw.trim();
                match (&last, out.findings.last_mut(), out.other.last_mut()) {
                    (Last::Finding, Some(f), _) => f.message = format!("{} {text}", f.message),
                    (Last::Other, _, Some(o)) => *o = format!("{o} {text}"),
                    _ => {}
                }
                continue;
            }
            if raw.starts_with('#') || is_progress(raw) {
                last = Last::None;
                continue;
            }
            // The go command's own message (`go: download …: dial tcp 127.0.0.1:1: …`), never a position.
            if raw.starts_with("go: ") {
                out.other.push(raw.to_owned());
                last = Last::Other;
                continue;
            }
            let Some((file, row, col, message)) = split_error(without_vet(raw)) else {
                out.other.push(raw.to_owned());
                last = Last::Other;
                continue;
            };
            let path = clean(dir.join(file));
            let at = sources.pos(&path, row, col);
            out.findings.push(GoVetFinding {
                path: path.into(),
                range: Range::point(at),
                analyzer: "compile".into(),
                message: message.to_owned(),
                severity: Severity::Error,
            });
            last = Last::Finding;
        }
    }
    out
}

/// The module path of a go.mod text.
pub fn module_path(go_mod: &str) -> Option<String> {
    let rest = go_mod.lines().find_map(|l| l.trim().strip_prefix("module").filter(|r| r.starts_with([' ', '\t'])))?;
    let path = rest.split("//").next().unwrap_or(rest).trim();
    Some(path.trim_matches(['"', '`']).to_owned())
}

/// The module folders to check: those the project's go.work uses, else the module of `active` inside
/// `root`, the project's own module or the modules below it. Each folder once. The go.work comes
/// with them when it chose them.
pub fn module_dirs(root: &Path, active: Option<&Path>) -> (Vec<PathBuf>, Option<PathBuf>) {
    let mut dirs: Vec<PathBuf> = ide_core::go::work_dirs(root).into_iter().map(clean).collect();
    let work = (!dirs.is_empty()).then(|| root.join("go.work"));
    if dirs.is_empty() {
        let nearest = active.and_then(|file| {
            file.ancestors().skip(1).take_while(|d| d.starts_with(root)).find(|d| d.join("go.mod").is_file())
        });
        dirs = nearest.map_or_else(|| ide_core::go::run_dirs(root), |d| vec![d.to_path_buf()]);
    }
    let mut seen = HashSet::new();
    dirs.retain(|d| d.join("go.mod").is_file() && seen.insert(dunce::canonicalize(d).unwrap_or_else(|_| d.clone())));
    (dirs, work)
}

/// The folder of a module for a heading: relative to the project, with `..` for one outside it.
fn relative(root: &Path, dir: &Path) -> String {
    if let Ok(rel) = dir.strip_prefix(root) {
        return if rel.as_os_str().is_empty() { ".".into() } else { ide_core::ipc_path::to_ipc(rel) };
    }
    match root.ancestors().skip(1).find(|a| a.parent().is_some() && dir.starts_with(a)) {
        Some(common) => {
            let up = root.strip_prefix(common).map_or(0, |r| r.components().count());
            let down = dir.strip_prefix(common).map(ide_core::ipc_path::to_ipc).unwrap_or_default();
            format!("{}{down}", "../".repeat(up))
        }
        None => ide_core::ipc_path::to_ipc(dir),
    }
}

pub type Seen = HashSet<(IpcPath, Pos, String, String)>;

/// Runs `go vet -json ./...` in the module `dir` and reads its findings, leaving out those `seen` has.
/// `work` is the go.work the module belongs to: it stays in force for a module outside the project.
/// An error only for a cancelled run; anything else that fails is the module's `error`.
pub fn vet(
    root: &Path,
    dir: &Path,
    work: Option<&Path>,
    settings: &Settings,
    cancel: &CancellationToken,
    seen: &mut Seen,
) -> IdeResult<GoVetModule> {
    let go_mod = std::fs::read_to_string(dir.join("go.mod")).ok();
    let mut out = GoVetModule {
        module: go_mod.as_deref().and_then(module_path).unwrap_or_else(|| dir.to_string_lossy().into_owned()),
        dir: dir.into(),
        rel_path: relative(root, dir),
        ..Default::default()
    };
    let mut env = BTreeMap::new();
    ide_sdk::go::configure_environment(root, settings, &mut env);
    let has_work = env.get("GOWORK").is_some_and(|v| !v.is_empty())
        || ide_core::process::host_var_os_in(dir, "GOWORK").is_some_and(|v| !v.is_empty());
    if let Some(work) = work.filter(|_| !has_work) {
        env.insert("GOWORK".into(), work.to_string_lossy().into_owned());
    }
    let build = ide_sdk::go::build_settings(&settings.languages.go.build_tags);
    for (key, value) in build["env"].as_object().into_iter().flatten() {
        if let Some(value) = value.as_str() {
            env.entry(key.clone()).or_insert_with(|| value.into());
        }
    }
    let search = env.get("PATH").map(OsString::from).unwrap_or_else(|| ide_core::tool_path::search_path_in(dir));
    let Some(go) = ide_core::tool_path::find_command("go", &search, dir) else {
        out.error = Some("Go SDK is unavailable".into());
        return Ok(out);
    };
    let mut cmd = Command::new(go);
    cmd.current_dir(dir).env("PATH", &search).envs(&env).args(["vet", "-json"]);
    cmd.args(build["buildFlags"].as_array().into_iter().flatten().filter_map(|f| f.as_str())).arg("./...");
    let done = match ide_tools::run_split(cmd, cancel) {
        Ok(done) => done,
        Err(e) if e.kind == ErrorKind::Cancelled => return Err(e),
        Err(e) => {
            out.error = Some(e.message);
            return Ok(out);
        }
    };
    let parsed = parse(&done.stdout, &done.stderr, dir, &|p| std::fs::read_to_string(p).ok());
    let mut errors = parsed.errors;
    // A module without packages ends with `no packages to vet`, whatever else it said.
    if !done.ok && !parsed.other.iter().any(|l| l.contains("no packages to vet")) {
        if !parsed.other.is_empty() {
            errors.push(parsed.other.join(" / "));
        } else if parsed.findings.is_empty() && errors.is_empty() {
            errors.push("go vet failed without a message".into());
        }
    }
    out.error = (!errors.is_empty()).then(|| errors.join("; "));
    out.findings = parsed.findings;
    out.findings.sort_by(|a, b| (&a.path, a.range.start).cmp(&(&b.path, b.range.start)));
    out.findings.retain(|f| seen.insert((f.path.clone(), f.range.start, f.analyzer.clone(), f.message.clone())));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(path: &Path) -> Option<String> {
        (path.file_name()? == "a.go").then(|| "package a\n\nvar s = \"é€\"; var _ = fmt.Sprintf(\"%d\", s)\n".into())
    }

    #[test]
    fn json_findings_become_editor_ranges_with_utf16_columns() {
        let dir = Path::new("/p/vet ws/a");
        // Byte column 25 follows a two-byte and a three-byte character: the UTF-16 column is 21.
        let json = r#"{ "ex.com/a": { "printf": [ { "posn": "/p/vet ws/a/a.go:3:25", "end": "/p/vet ws/a/a.go:3:27", "message": "bad verb" } ] } }
{ "ex.com/b": {} }
{ "ex.com/c": { "x": { "error": "boom" } } }
"#;
        let got = parse(json, "# ex.com/a\n", dir, &read);
        assert_eq!(got.errors, ["ex.com/c: x: boom"]);
        assert!(got.other.is_empty());
        let [f] = &got.findings[..] else { panic!("{:?}", got.findings) };
        assert_eq!(&*f.path, Path::new("/p/vet ws/a/a.go"));
        assert_eq!((f.analyzer.as_str(), f.message.as_str()), ("printf", "bad verb"));
        assert_eq!(f.range, Range::new(Pos::new(2, 21), Pos::new(2, 23)));
    }

    #[test]
    fn older_toolchains_print_the_json_to_stderr_between_package_lines() {
        let stderr = "# ex.com/a\n{\n\t\"ex.com/a\": {\n\t\t\"printf\": [\n\t\t\t{\"posn\": \"C:\\\\w\\\\a.go:7:3\", \"message\": \"m\"}\n\t\t]\n\t}\n}\n# ex.com/b\n";
        let got = parse("", stderr, Path::new("/m"), &|_| None);
        assert!(got.errors.is_empty() && got.other.is_empty());
        let [f] = &got.findings[..] else { panic!("{:?}", got.findings) };
        assert_eq!((f.path.to_string_lossy().ends_with("a.go"), f.range.start), (true, Pos::new(6, 2)));
    }

    #[test]
    fn compile_errors_beside_findings_are_kept_and_other_lines_reported() {
        let stdout = r#"{ "ex.com/a": { "printf": [ { "posn": "/m/a.go:3:1", "message": "m" } ] } }"#;
        let stderr = "# ex.com/a/inner\nvet: inner/i.go:3:23: cannot use x (variable of type int) as string value\nno packages to vet\n";
        let got = parse(stdout, stderr, Path::new("/m"), &|_| None);
        assert_eq!(got.findings.len(), 2);
        let error = &got.findings[1];
        assert_eq!((error.analyzer.as_str(), error.severity), ("compile", Severity::Error));
        assert_eq!(&*error.path, Path::new("/m/inner/i.go"));
        assert_eq!(error.range.start, Pos::new(2, 22));
        assert!(error.message.starts_with("cannot use x"));
        assert_eq!(got.other, ["no packages to vet"]);
    }

    #[test]
    fn errors_with_or_without_the_vet_prefix_keep_their_detail_lines_and_normalised_paths() {
        let stderr = "go: downloading ex.com/x v1.0.0\n# ex.com/b\n../a/a.go:3:16: cannot use 1\n\t\thave A(int)\n\t\twant A(string)\n\
            # ex.com/h\nvet: h/h.go:9:11: no\n\ta.go:3:8: no required module provides package ex.com/y; to add it:\n\tgo get ex.com/y\n";
        let got = parse("", stderr, Path::new("/m/b"), &|_| None);
        assert!(got.other.is_empty(), "{:?}", got.other);
        let [first, second] = &got.findings[..] else { panic!("{:?}", got.findings) };
        assert_eq!(&*first.path, Path::new("/m/a/a.go"));
        assert_eq!(first.message, "cannot use 1 have A(int) want A(string)");
        assert_eq!(&*second.path, Path::new("/m/b/h/h.go"));
        assert!(second.message.starts_with("no a.go:3:8: no required"), "{}", second.message);
        let windows = parse("", "vet.exe: h/h.go:9:11: no\n", Path::new("/m/b"), &|_| None);
        assert_eq!(&*windows.findings[0].path, Path::new("/m/b/h/h.go"), "go vet on Windows names its .exe");

        let got = parse(
            "",
            "a.go:3:8: no required module provides package ex.com/y; to add it:\n\tgo get ex.com/y\n",
            Path::new("/m"),
            &|_| None,
        );
        assert_eq!(got.findings.len(), 1);
        assert!(got.findings[0].message.ends_with("to add it: go get ex.com/y"));
    }

    #[test]
    fn text_between_json_blocks_does_not_lose_later_blocks() {
        let block = |n: &str| {
            format!(
                "{{\n\t\"{n}\": {{\n\t\t\"printf\": [\n\t\t\t{{\"posn\": \"/m/{n}.go:1:1\", \"message\": \"m\"}}\n\t\t]\n\t}}\n}}\n"
            )
        };
        let stderr = format!("# a\n{}\n# b\n\tdetail\nvet: x.go:1:1: bad\n{}", block("a"), block("b"));
        let got = parse("", &stderr, Path::new("/m"), &|_| None);
        assert!(got.errors.is_empty() && got.other.is_empty(), "{got:?}");
        assert_eq!(got.findings.len(), 3);
    }

    #[test]
    fn positions_split_from_the_right_and_errors_from_the_left() {
        assert_eq!(split_posn(r"C:\a b\x.go:12:5"), Some((r"C:\a b\x.go", 12, 5)));
        assert_eq!(split_posn("/a/x.go:12"), Some(("/a/x.go", 12, 0)));
        assert_eq!(split_posn("-"), None);
        assert_eq!(split_error(r"C:\a b\x.go:3:4: bad: thing"), Some((r"C:\a b\x.go", 3, 4, "bad: thing")));
        assert_eq!(split_error("x.go:3: no column"), Some(("x.go", 3, 0, "no column")));
        assert_eq!(split_error("plain text"), None);
        assert_eq!(split_error("go.mod:3: unknown directive: bogus"), None);
        let refused = "go: download go1.99.0 for darwin/arm64: Get \"https://x/go1.99.0\": dial tcp 127.0.0.1:1: connect: connection refused";
        let lookup = "go: download go1.99.0: lookup proxy.golang.org on 8.8.8.8:53: no such host";
        assert_eq!(split_error(refused), None);
        assert_eq!(split_error(lookup), None);
        let got = parse("", &format!("{refused}\n{lookup}\n"), Path::new("/m"), &|_| None);
        assert!(got.findings.is_empty());
        assert_eq!(got.other, [refused, lookup]);
    }

    #[test]
    fn module_path_skips_comments_and_quotes() {
        assert_eq!(module_path("// c\nmodule ex.com/a // note\n\ngo 1.22\n").as_deref(), Some("ex.com/a"));
        assert_eq!(module_path("module \"ex.com/q\"\n").as_deref(), Some("ex.com/q"));
        assert_eq!(module_path("go 1.22\n"), None);
    }

    #[test]
    fn modules_come_from_the_workspace_else_the_active_file_else_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        for d in ["a", "b", "b/inner", "c"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        for d in ["a", "b", "b/inner", "c"] {
            std::fs::write(root.join(d).join("go.mod"), "module x\n").unwrap();
        }
        let file = root.join("b/inner/x.go");
        let dirs = |active: Option<&Path>| module_dirs(&root, active).0;
        assert_eq!(dirs(Some(&file)), [root.join("b/inner")], "the module of the active file");
        assert_eq!(
            dirs(Some(&root.join("README.md"))),
            [root.join("a"), root.join("b"), root.join("b/inner"), root.join("c")],
            "a module inside another one is on its own"
        );
        assert_eq!(dirs(Some(Path::new("/elsewhere/x.go"))).len(), 4, "a file outside the project");
        assert_eq!(module_dirs(&root, None).1, None);
        std::fs::write(root.join("go.work"), "use (\n\t./a\n\ta\n\t./b/../a\n\t./c\n)\n").unwrap();
        assert_eq!(dirs(Some(&file)), [root.join("a"), root.join("c")], "go.work wins, each once");
        assert_eq!(module_dirs(&root, None).1, Some(root.join("go.work")));
        std::fs::remove_file(root.join("go.work")).unwrap();
        std::fs::remove_file(root.join("a/go.mod")).unwrap();
        std::fs::remove_file(root.join("b/go.mod")).unwrap();
        std::fs::remove_file(root.join("c/go.mod")).unwrap();
        std::fs::remove_file(root.join("b/inner/go.mod")).unwrap();
        assert!(dirs(None).is_empty(), "no module at all");
    }

    #[test]
    fn a_module_outside_the_project_has_a_usable_folder() {
        let root = Path::new("/w/proj");
        assert_eq!(relative(root, Path::new("/w/proj")), ".");
        assert_eq!(relative(root, Path::new("/w/proj/a/b")), "a/b");
        assert_eq!(relative(root, Path::new("/w/lib")), "../lib");
        assert_eq!(relative(root, Path::new("/other")), "/other");
    }
}
