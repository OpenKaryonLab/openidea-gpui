//! golangci-lint (new, not in upstream; GoLand's golangci-lint plugin): Run golangci-lint lints the Go module,
//! shows each issue in Problems and the editor under the source `golangci-lint`, and Alt+Enter on one
//! offers to suppress it with `//nolint:<linter>`.

use ide_core::{Diagnostic, FileEdit, Pos, Range, Severity, TextEdit, WorkspaceEdit};
use ide_lsp::types::CodeAction;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

gpui_kit::actions!(go, [RunGolangciLint]);

pub const SOURCE: &str = "golangci-lint";

pub const INSTALL: &str = "go install github.com/golangci/golangci-lint/v2/cmd/golangci-lint@latest";

/// The issues of the last run of each project root, by file: what the editor's quick fixes look up.
static ISSUES: Mutex<BTreeMap<PathBuf, BTreeMap<PathBuf, Vec<Diagnostic>>>> = Mutex::new(BTreeMap::new());

/// The command line that lints every package below the folder it runs in, with the JSON report in `report`:
/// absolute paths, every issue, and exit code 1 for issues whatever the project's configuration says.
pub fn args(report: &Path) -> Vec<String> {
    [
        "run".to_owned(),
        format!("--output.json.path={}", report.display()),
        "--path-mode=abs".to_owned(),
        "--show-stats=false".to_owned(),
        "--max-issues-per-linter=0".to_owned(),
        "--max-same-issues=0".to_owned(),
        "--uniq-by-line=false".to_owned(),
        "--issues-exit-code=1".to_owned(),
        "./...".to_owned(),
    ]
    .to_vec()
}

/// The folders golangci-lint runs in for `root`: its Go module, the modules of its `go.work`, the modules
/// right below it, else the project folder.
pub fn run_dirs(root: &Path) -> Vec<PathBuf> {
    let is_module = |d: &PathBuf| d.join("go.mod").is_file();
    let used = std::fs::read_to_string(root.join("go.work")).map(|t| ide_core::go::work_modules(&t));
    let mut dirs: Vec<PathBuf> = used
        .unwrap_or_default()
        .into_iter()
        .map(|d| root.join(d).components().collect::<PathBuf>())
        .filter(is_module)
        .collect();
    if dirs.is_empty() && is_module(&root.to_path_buf()) {
        return vec![root.to_path_buf()];
    }
    if dirs.is_empty() {
        dirs = std::fs::read_dir(root).into_iter().flatten().flatten().map(|e| e.path()).filter(is_module).collect();
        dirs.sort();
    }
    if dirs.is_empty() { vec![root.to_path_buf()] } else { dirs }
}

fn word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

/// UTF-16 column of byte `at` in `line`.
fn utf16(line: &str, at: usize) -> u32 {
    line[..line.floor_char_boundary(at)].encode_utf16().count() as u32
}

/// The range an issue at 1-based `line` and byte `column` marks: the expression it points into, else the line.
fn range_at(text: &str, line: u32, column: u32) -> Range {
    let row = line.saturating_sub(1);
    let src = text.lines().nth(row as usize).unwrap_or_default();
    let indent = src.len() - src.trim_start().len();
    let whole = Range::new(Pos::new(row, utf16(src, indent)), Pos::new(row, utf16(src, src.trim_end().len())));
    if column == 0 {
        return whole;
    }
    let at = src.floor_char_boundary((column as usize - 1).min(src.len()));
    let start = src[..at].char_indices().rev().take_while(|(_, c)| word(*c)).last().map_or(at, |(i, _)| i);
    let end = at + src[at..].chars().take_while(|c| word(*c)).map(char::len_utf8).sum::<usize>();
    if start == end {
        return whole;
    }
    Range::new(Pos::new(row, utf16(src, start)), Pos::new(row, utf16(src, end)))
}

/// The issues of golangci-lint's JSON report (`dir` is where it ran), by file. `read` gives a file's text.
pub fn parse(
    json: &str,
    dir: &Path,
    read: impl Fn(&Path) -> Option<String>,
) -> Result<BTreeMap<PathBuf, Vec<Diagnostic>>, serde_json::Error> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Report {
        #[serde(default)]
        issues: Option<Vec<Issue>>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Issue {
        from_linter: String,
        text: String,
        #[serde(default)]
        severity: String,
        pos: IssuePos,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct IssuePos {
        filename: String,
        line: u32,
        #[serde(default)]
        column: u32,
    }
    let report = serde_json::from_str::<Report>(json)?;
    let mut texts: BTreeMap<PathBuf, String> = BTreeMap::new();
    let mut out: BTreeMap<PathBuf, Vec<Diagnostic>> = BTreeMap::new();
    for issue in report.issues.unwrap_or_default() {
        let path = dir.join(&issue.pos.filename);
        let text = texts.entry(path.clone()).or_insert_with(|| read(&path).unwrap_or_default());
        let severity = match issue.severity.to_ascii_lowercase().as_str() {
            "error" => Severity::Error,
            "info" => Severity::Info,
            "hint" => Severity::Hint,
            _ => Severity::Warning,
        };
        out.entry(path).or_default().push(Diagnostic {
            range: range_at(text, issue.pos.line, issue.pos.column),
            severity,
            message: issue.text,
            source: Some(SOURCE.into()),
            code: Some(issue.from_linter),
            unnecessary: false,
            deprecated: false,
            server: Some(SOURCE.into()),
        });
    }
    Ok(out)
}

type IssuesByFile = BTreeMap<PathBuf, Vec<Diagnostic>>;
type LintReport = (IssuesByFile, Vec<(PathBuf, String)>);

/// Runs golangci-lint on the Go modules of `root` and reads their issues, with the failures of single modules
/// (module folder and message; an error only when every module failed). Blocking.
pub fn run(root: &Path) -> ide_core::IdeResult<LintReport> {
    merge(run_dirs(root).into_iter().map(|dir| (run_in(&dir), dir)).collect())
}

fn merge(results: Vec<(ide_core::IdeResult<IssuesByFile>, PathBuf)>) -> ide_core::IdeResult<LintReport> {
    let (mut all, mut failed, mut first) = (BTreeMap::new(), Vec::new(), None);
    let total = results.len();
    for (result, dir) in results {
        match result {
            Ok(issues) => all.extend(issues),
            Err(e) => {
                failed.push((dir.clone(), format!("{}: {}", dir.display(), e.message)));
                first.get_or_insert(e);
            }
        }
    }
    match first {
        Some(e) if failed.len() == total => Err(e),
        _ => Ok((all, failed)),
    }
}

/// A new empty folder only this user can enter, for the report: `create_dir` fails on an existing name, so a
/// planted symlink is never followed.
fn private_dir() -> std::io::Result<PathBuf> {
    use std::hash::{BuildHasher, Hasher};
    loop {
        let id = std::collections::hash_map::RandomState::new().build_hasher().finish();
        let dir = std::env::temp_dir().join(format!("golangci-lint-{id:016x}"));
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        match builder.create(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            result => return result.map(|()| dir),
        }
    }
}

/// A private folder removed when dropped, on every way out of a run.
struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn run_in(dir: &Path) -> ide_core::IdeResult<BTreeMap<PathBuf, Vec<Diagnostic>>> {
    let folder =
        Folder(private_dir().map_err(|e| ide_core::IdeError::unavailable(format!("Cannot run golangci-lint: {e}")))?);
    let report = folder.0.join("report.json");
    let out = ide_core::process::prepare(std::process::Command::new("golangci-lint").current_dir(dir))
        .args(args(&report))
        .output()
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                ide_core::IdeError::unavailable(format!("golangci-lint is not installed: {INSTALL}"))
            }
            _ => ide_core::IdeError::unavailable(format!("Cannot run golangci-lint: {e}")),
        })?;
    // 0: no issues, 1: issues found; anything else is a failure (bad config, a package that doesn't build).
    let json = std::fs::read_to_string(&report);
    if !matches!(out.status.code(), Some(0 | 1)) {
        let text = String::from_utf8_lossy(&out.stderr);
        let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("it stopped with an error");
        return Err(ide_core::IdeError::invalid(format!("golangci-lint failed: {first}")));
    }
    let json = json.map_err(|e| ide_core::IdeError::invalid(format!("golangci-lint wrote no report: {e}")))?;
    parse(&json, dir, |p| std::fs::read_to_string(p).ok())
        .map_err(|e| ide_core::IdeError::invalid(format!("golangci-lint wrote an unreadable report: {e}")))
}

/// Keeps the issues of a run on `root` for the quick fixes; the files whose issues the previous run on `root`
/// had, for clearing. Files below a `failed` folder keep their previous issues: that module was not linted.
pub fn remember(root: &Path, issues: &BTreeMap<PathBuf, Vec<Diagnostic>>, failed: &[PathBuf]) -> Vec<PathBuf> {
    let mut all = ISSUES.lock().unwrap_or_else(|e| e.into_inner());
    let last = all.entry(root.to_path_buf()).or_default();
    let kept = |p: &PathBuf| failed.iter().any(|d| p.starts_with(d));
    let mut next = issues.clone();
    let mut gone = Vec::new();
    for (path, old) in last.iter() {
        if issues.contains_key(path) {
        } else if kept(path) {
            next.insert(path.clone(), old.clone());
        } else {
            gone.push(path.clone());
        }
    }
    *last = next;
    gone
}

/// The edit that adds `linter` to the `//nolint` comment of `row` (0-based) of `text`, or writes one.
fn nolint_edit(text: &str, row: u32, linter: &str) -> TextEdit {
    let line = text.lines().nth(row as usize).unwrap_or_default();
    let end = Pos::new(row, utf16(line, line.trim_end().len()));
    if let Some(at) = comment_start(line).filter(|&at| line[at..].starts_with("//nolint")) {
        let rest = &line[at + "//nolint".len()..];
        let names_end = rest.find(|c: char| c.is_whitespace() || c == '/').unwrap_or(rest.len());
        let names = &rest[..names_end];
        if names.is_empty() || names.trim_start_matches(':').split(',').any(|n| n.trim() == linter) {
            // `//nolint` alone silences every linter already.
            let pos = Pos::new(row, utf16(line, at + "//nolint".len() + names_end));
            return TextEdit { range: Range::new(pos, pos), new_text: String::new() };
        }
        let pos = Pos::new(row, utf16(line, at + "//nolint".len() + names_end));
        return TextEdit { range: Range::new(pos, pos), new_text: format!(",{linter}") };
    }
    // The directive must open the comment, so it goes before an ordinary trailing one.
    match comment_start(line) {
        Some(at) => {
            let pos = Pos::new(row, utf16(line, at));
            TextEdit { range: Range::new(pos, pos), new_text: format!("//nolint:{linter} ") }
        }
        None => TextEdit { range: Range::new(end, end), new_text: format!(" //nolint:{linter}") },
    }
}

/// The byte where the `//` comment of a Go `line` starts, past string and rune literals.
fn comment_start(line: &str) -> Option<usize> {
    let mut quote = None;
    let mut chars = line.char_indices();
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '/') if line[i..].starts_with("//") => return Some(i),
            (Some(q), _) if c == q => quote = None,
            (Some(q), '\\') if q != '`' => _ = chars.next(),
            _ => {}
        }
    }
    None
}

/// Suppress actions for the golangci-lint issues of `path` on the lines of `range`.
pub fn suppress_actions(path: &Path, text: &str, range: Range, version: Option<i32>) -> Vec<CodeAction> {
    let all = ISSUES.lock().unwrap_or_else(|e| e.into_inner());
    let issues = all.values().find_map(|files| files.get(path)).cloned().unwrap_or_default();
    drop(all);
    let mut seen = std::collections::BTreeSet::new();
    issues
        .into_iter()
        .filter(|d| d.range.start.line >= range.start.line && d.range.start.line <= range.end.line)
        .filter_map(|d| {
            let linter = d.code.clone()?;
            seen.insert((d.range.start.line, linter.clone())).then_some(())?;
            let edit = nolint_edit(text, d.range.start.line, &linter);
            Some(CodeAction {
                title: format!("Suppress '{linter}' for this line with //nolint"),
                diagnostics: vec![d],
                original_diagnostics: None,
                kind: Some("quickfix".into()),
                is_preferred: false,
                disabled_reason: None,
                edit: Some(WorkspaceEdit {
                    files: vec![FileEdit::Edit { path: path.to_path_buf().into(), edits: vec![edit], version }],
                    preconditions: Vec::new(),
                }),
                command: None,
                data: None,
                server: ide_core::ServerId(0),
            })
        })
        .collect()
}

/// The file and issue a suppress action of [`suppress_actions`] silences.
pub fn suppressing(action: &CodeAction) -> Option<(PathBuf, Diagnostic)> {
    let issue = action.diagnostics.first().filter(|d| d.source.as_deref() == Some(SOURCE))?;
    let path = action.edit.as_ref()?.files.iter().find_map(|f| match f {
        FileEdit::Edit { path, .. } => Some(path.to_path_buf()),
        _ => None,
    })?;
    Some((path, issue.clone()))
}

/// Forgets `issue` of `path` (its linter on its line); the issues of the file left.
pub fn forget(path: &Path, issue: &Diagnostic) -> (PathBuf, Vec<Diagnostic>) {
    let mut all = ISSUES.lock().unwrap_or_else(|e| e.into_inner());
    let Some(list) = all.values_mut().find_map(|files| files.get_mut(path)) else {
        return (path.to_path_buf(), Vec::new());
    };
    list.retain(|d| d.range.start.line != issue.range.start.line || d.code != issue.code);
    (path.to_path_buf(), list.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"Issues":[
        {"FromLinter":"errcheck","Text":"Error return value of `errors.New` is not checked","Severity":"",
         "Pos":{"Filename":"main.go","Offset":67,"Line":2,"Column":12}},
        {"FromLinter":"staticcheck","Text":"SA4006: x","Severity":"error","Pos":{"Filename":"sub/a.go","Line":1,"Column":0}}
    ],"Report":{}}"#;

    #[test]
    fn issues_mark_the_expression_they_point_into() {
        let read = |p: &Path| {
            Some(if p.ends_with("main.go") { "package main\n\terrors.New(\"é\")\n" } else { "  var x = 1  \n" }.into())
        };
        let got = parse(JSON, Path::new("/m"), read).unwrap();
        let main = &got[Path::new("/m/main.go")][0];
        assert_eq!((main.range.start, main.range.end), (Pos::new(1, 1), Pos::new(1, 11)), "errors.New");
        assert_eq!(
            (main.code.as_deref(), main.source.as_deref(), main.severity),
            (Some("errcheck"), Some(SOURCE), Severity::Warning)
        );
        let a = &got[Path::new("/m/sub/a.go")][0];
        assert_eq!((a.range.start, a.range.end, a.severity), (Pos::new(0, 2), Pos::new(0, 11), Severity::Error));
        assert!(parse("not json", Path::new("/m"), read).is_err());
        assert!(parse(r#"{"Issues":null}"#, Path::new("/m"), read).unwrap().is_empty());
    }

    #[test]
    fn a_workspace_or_a_folder_of_modules_is_linted_module_by_module() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for d in ["api", "cli", "docs"] {
            std::fs::create_dir(root.join(d)).unwrap();
        }
        for d in ["api", "cli"] {
            std::fs::write(root.join(d).join("go.mod"), "module x\n").unwrap();
        }
        assert_eq!(run_dirs(root), [root.join("api"), root.join("cli")], "modules below a plain folder");
        std::fs::write(root.join("go.work"), "go 1.22\n\nuse (\n\t./cli\n)\n").unwrap();
        assert_eq!(run_dirs(root), [root.join("cli")], "the modules go.work uses");
        std::fs::write(root.join("go.mod"), "module root\n").unwrap();
        assert_eq!(run_dirs(root), [root.join("cli")], "go.work wins over a root go.mod");
        std::fs::write(root.join("go.work"), "go 1.22\n\nuse (\n\t.\n\t./api\n)\n").unwrap();
        assert_eq!(run_dirs(root), [root.to_path_buf(), root.join("api")], "root and a nested module");
        assert_eq!(run_dirs(root)[0].to_str(), root.to_str(), "no trailing dot");
        std::fs::remove_file(root.join("go.work")).unwrap();
        assert_eq!(run_dirs(root), [root]);
    }

    #[test]
    fn a_failing_module_keeps_the_issues_of_the_others() {
        let issues = |f: &str| BTreeMap::from([(PathBuf::from(f), Vec::new())]);
        let fail = || Err(ide_core::IdeError::invalid("golangci-lint failed: boom"));
        let at = |r, d: &str| (r, PathBuf::from(d));
        let (all, failed) =
            merge(vec![at(Ok(issues("/a/a.go")), "/a"), at(fail(), "/f"), at(Ok(issues("/b/b.go")), "/b")]).unwrap();
        assert_eq!((all.len(), failed.len()), (2, 1));
        assert_eq!(failed[0].0, Path::new("/f"));
        assert!(failed[0].1.contains("/f") && failed[0].1.contains("boom"));
        assert!(merge(vec![at(fail(), "/f"), at(fail(), "/g")]).is_err());
        assert!(merge(vec![at(Ok(issues("/a/a.go")), "/a")]).unwrap().1.is_empty());
    }

    #[test]
    fn the_report_goes_to_a_fresh_private_folder() {
        let a = private_dir().unwrap();
        let b = private_dir().unwrap();
        assert_ne!(a, b);
        assert!(a.is_dir() && std::fs::read_dir(&a).unwrap().next().is_none());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&a).unwrap().permissions().mode() & 0o777, 0o700);
        }
        std::fs::remove_dir(a).unwrap();
        std::fs::remove_dir(b).unwrap();
    }

    #[test]
    fn the_report_folder_goes_when_the_run_ends_early() {
        let folder = Folder(private_dir().unwrap());
        let path = folder.0.clone();
        drop(folder);
        assert!(!path.exists());
    }

    #[test]
    fn nolint_comments_are_written_or_extended() {
        let text = "a()\nb() //nolint:errcheck\nc() //nolint\nd() // note\n";
        let e = nolint_edit(text, 0, "errcheck");
        assert_eq!((e.range.start, e.new_text.as_str()), (Pos::new(0, 3), " //nolint:errcheck"));
        let e = nolint_edit(text, 1, "staticcheck");
        assert_eq!((e.range.start, e.new_text.as_str()), (Pos::new(1, 21), ",staticcheck"));
        assert!(nolint_edit(text, 1, "errcheck").new_text.is_empty());
        assert!(nolint_edit(text, 2, "errcheck").new_text.is_empty());
        let e = nolint_edit(text, 3, "errcheck");
        assert_eq!((e.range.start, e.new_text.as_str()), (Pos::new(3, 4), "//nolint:errcheck "));
        let url = nolint_edit("f(\"http://x\") // y\n", 0, "errcheck");
        assert_eq!((url.range.start, url.new_text.as_str()), (Pos::new(0, 14), "//nolint:errcheck "));
        assert_eq!(nolint_edit("f(\"http://x\")\n", 0, "errcheck").new_text, " //nolint:errcheck");
    }

    #[test]
    fn suppress_actions_come_from_the_last_run() {
        let path = Path::new("/sup/main.go");
        let text = "package main\n\terrors.New(\"x\")\n";
        let issues = parse(JSON, Path::new("/sup"), |_| Some(text.into())).unwrap();
        remember(Path::new("/sup"), &issues, &[]);
        let at = Range::new(Pos::new(1, 3), Pos::new(1, 3));
        let actions = suppress_actions(path, text, at, Some(4));
        assert_eq!(actions.len(), 1);
        let failed = [PathBuf::from("/sup")];
        assert!(remember(Path::new("/sup"), &BTreeMap::new(), &failed).is_empty(), "a failed module keeps its issues");
        assert_eq!(suppress_actions(path, text, at, None).len(), 1);
        assert_eq!(actions[0].title, "Suppress 'errcheck' for this line with //nolint");
        assert!(suppress_actions(path, text, Range::new(Pos::new(0, 0), Pos::new(0, 0)), None).is_empty());
        assert_eq!(suppressing(&actions[0]).map(|(p, _)| p), Some(path.to_path_buf()));
        let (_, left) = forget(path, &actions[0].diagnostics[0]);
        assert!(left.is_empty());
        assert!(suppress_actions(path, text, at, None).is_empty());
        let gone = remember(Path::new("/sup"), &BTreeMap::new(), &[]);
        assert_eq!(gone, [PathBuf::from("/sup/main.go"), PathBuf::from("/sup/sub/a.go")]);
    }

    #[test]
    fn each_project_keeps_the_issues_of_its_own_run() {
        let text = "package main\n\terrors.New(\"x\")\n";
        let at = Range::new(Pos::new(1, 3), Pos::new(1, 3));
        let a = parse(JSON, Path::new("/proj-a"), |_| Some(text.into())).unwrap();
        let b = parse(JSON, Path::new("/proj-b"), |_| Some(text.into())).unwrap();
        remember(Path::new("/proj-a"), &a, &[]);
        assert!(remember(Path::new("/proj-b"), &b, &[]).is_empty(), "B's run clears none of A's files");
        assert_eq!(suppress_actions(Path::new("/proj-a/main.go"), text, at, None).len(), 1);
        assert_eq!(suppress_actions(Path::new("/proj-b/main.go"), text, at, None).len(), 1);
    }

    #[test]
    fn the_run_reports_every_issue_with_absolute_paths_and_exit_code_one() {
        let args = args(Path::new("/r/report.json"));
        for flag in ["--path-mode=abs", "--uniq-by-line=false", "--issues-exit-code=1"] {
            assert!(args.iter().any(|a| a == flag), "{flag} in {args:?}");
        }
        let json = r#"{"Issues":[{"FromLinter":"errcheck","Text":"x","Pos":{"Filename":"/p/svc/main.go","Line":1}}]}"#;
        let got = parse(json, Path::new("/p/svc"), |_| Some("a()\n".into())).unwrap();
        assert!(got.contains_key(Path::new("/p/svc/main.go")), "{got:?}");
    }

    #[test]
    fn nolint_in_a_string_is_not_a_directive() {
        let e = nolint_edit("errors.New(\"//nolint:unused\")\n", 0, "errcheck");
        assert_eq!((e.range.start, e.new_text.as_str()), (Pos::new(0, 29), " //nolint:errcheck"));
        let e = nolint_edit("f(`//nolint`) //nolint:unused\n", 0, "errcheck");
        assert_eq!((e.range.start, e.new_text.as_str()), (Pos::new(0, 29), ",errcheck"));
    }
}
