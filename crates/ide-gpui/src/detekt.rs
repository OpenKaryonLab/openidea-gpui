//! detekt for Kotlin projects: Run Detekt checks the project, and with `languages.detekt.checkOnSave` a saved Kotlin
//! file is checked alone, in a trusted project. The findings are problems of their files under the source `detekt`.
//! "Add to Detekt Baseline…" (Problems) previews and writes one `<ID>` into the project's baseline (detekt 1.x).

use crate::backend::Backend;
use crate::editor::DocView;
use crate::editpreview::{self, Handlers, Row, Spec};
use crate::lsp::Intel;
use crate::prompt::Level;
use crate::workspace::{ToolId, Workspace};
use gpui_kit::*;
use ide_core::settings::DetektSettings;
use ide_core::{
    CancellationToken, Diagnostic, FileEdit, IdeError, IdeResult, Pos, Range, Severity, TextEdit, WorkspaceEdit,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

gpui_kit::actions!(detekt, [RunDetekt, AddToDetektBaseline]);

/// The producer of the problems in the Problems view.
pub const SOURCE: &str = "detekt";

const LIMIT: Duration = Duration::from_secs(300);
const WHERE: &str = "Settings \u{203a} Languages & Frameworks \u{203a} Detekt";
const CONFIGS: [&str; 4] = ["detekt.yml", ".detekt.yml", "config/detekt/detekt.yml", "config/detekt.yml"];
const BASELINES: [&str; 3] = ["detekt-baseline.xml", "config/detekt/baseline.xml", "config/detekt/detekt-baseline.xml"];

pub fn kotlin(file: &Path) -> bool {
    file.extension().is_some_and(|e| e == "kt" || e == "kts")
}

fn hash(text: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::hash::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

// ---- reports

/// One finding of a run; `signature` is the part of its baseline ID that follows the rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    pub diag: Diagnostic,
    pub signature: Option<String>,
}

/// One line of the txt report, as written: 1-based line and column.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub rule: String,
    pub path: PathBuf,
    pub line: u32,
    pub col: u32,
    pub signature: String,
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A report's location: a `file:` URI or a path, absolute or relative to `base`.
fn resolve(uri: &str, base: &Path) -> PathBuf {
    let path = percent_decode(uri.strip_prefix("file://").unwrap_or(uri));
    // `file:///C:/x` leaves `/C:/x`.
    let path = match path.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => path[1..].to_owned(),
        _ => path,
    };
    base.join(path)
}

fn severity(level: &str) -> Severity {
    match level {
        "error" => Severity::Error,
        "note" => Severity::Info,
        "none" => Severity::Hint,
        _ => Severity::Warning,
    }
}

/// The findings of a SARIF report; relative locations are relative to `base`. One finding per file, range and rule.
pub fn parse_sarif(json: &str, base: &Path) -> Result<Vec<Found>, String> {
    let doc: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("detekt wrote a report that cannot be read: {e}"))?;
    let runs = doc["runs"].as_array().ok_or("detekt wrote a report that cannot be read: no runs")?;
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for result in runs.iter().flat_map(|r| r["results"].as_array().into_iter().flatten()) {
        let rule = result["ruleId"].as_str().and_then(|id| id.rsplit('.').next()).unwrap_or_default().to_owned();
        let level = severity(result["level"].as_str().unwrap_or("warning"));
        let message = result["message"]["text"].as_str().unwrap_or_default().to_owned();
        for place in result["locations"].as_array().into_iter().flatten() {
            let physical = &place["physicalLocation"];
            let Some(uri) = physical["artifactLocation"]["uri"].as_str() else { continue };
            let region = &physical["region"];
            let number = |key: &str| region[key].as_u64().map(|n| n.saturating_sub(1) as u32);
            let (line, col) = (number("startLine").unwrap_or(0), number("startColumn").unwrap_or(0));
            let start = Pos::new(line, col);
            let end = Pos::new(number("endLine").unwrap_or(line), number("endColumn").unwrap_or(col));
            let range = Range::new(start, if end < start { start } else { end });
            let path = resolve(uri, base);
            if !seen.insert((
                path.clone(),
                range.start.line,
                range.start.col,
                range.end.line,
                range.end.col,
                rule.clone(),
            )) {
                continue;
            }
            let diag = Diagnostic {
                range,
                severity: level,
                message: message.clone(),
                source: Some(SOURCE.to_owned()),
                code: Some(rule.clone()),
                unnecessary: false,
                deprecated: false,
                server: Some(SOURCE.to_owned()),
            };
            out.push(Found { path, diag, signature: None });
        }
    }
    Ok(out)
}

/// The lines `<Rule> - <message> at <path>:<line>:<col> - Signature=<signature>` of the txt report.
pub fn parse_txt(text: &str, base: &Path) -> Vec<Signed> {
    text.lines()
        .filter_map(|line| {
            let (head, signature) = line.rsplit_once(" - Signature=")?;
            let (head, place) = head.rsplit_once(" at ")?;
            let (rule, _) = head.split_once(" - ")?;
            let (rest, col) = place.rsplit_once(':')?;
            let (path, row) = rest.rsplit_once(':')?;
            Some(Signed {
                rule: rule.trim().to_owned(),
                path: base.join(path),
                line: row.parse().ok()?,
                col: col.trim().parse().ok()?,
                signature: signature.to_owned(),
            })
        })
        .collect()
}

fn attach(found: &mut [Found], signed: &[Signed]) {
    for f in found {
        let (line, col) = (f.diag.range.start.line + 1, f.diag.range.start.col + 1);
        f.signature = signed
            .iter()
            .find(|s| Some(&s.rule) == f.diag.code.as_ref() && s.path == f.path && s.line == line && s.col == col)
            .map(|s| s.signature.clone());
    }
}

// ---- baseline

/// The IDs of a baseline file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Baseline {
    pub manual: Vec<String>,
    pub current: Vec<String>,
}

/// Replaces `text[start..end]` with `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Insertion {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Default)]
struct Section {
    start: usize,
    close: Option<usize>,
    end: usize,
    last_id: Option<usize>,
}

fn scan(text: &str) -> Result<(Baseline, Option<Section>), String> {
    use quick_xml::events::Event;
    let (unsupported, malformed) =
        (|what: String| format!("unsupported baseline: {what}"), |e: String| format!("malformed baseline: {e}"));
    let mut reader = quick_xml::Reader::from_str(text);
    let mut open: Vec<String> = Vec::new();
    let (mut baseline, mut current, mut id_at) = (Baseline::default(), None::<Section>, 0);
    let mut root = false;
    loop {
        let before = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|e| malformed(e.to_string()))?;
        let after = reader.buffer_position() as usize;
        let (name, empty) = match &event {
            Event::Start(e) => (e.name().as_ref().to_owned(), false),
            Event::Empty(e) => (e.name().as_ref().to_owned(), true),
            Event::End(_) => {
                let name = open.pop().unwrap_or_default();
                match (open.as_slice(), name.as_str()) {
                    ([_, section], "ID") => {
                        let raw = quick_xml::escape::unescape(text[id_at..before].trim())
                            .map_err(|e| malformed(e.to_string()))?
                            .into_owned();
                        let list =
                            if section == "CurrentIssues" { &mut baseline.current } else { &mut baseline.manual };
                        list.push(raw);
                    }
                    ([_], "CurrentIssues") => {
                        if let Some(c) = &mut current {
                            (c.close, c.end) = (Some(before), after);
                        }
                    }
                    _ => {}
                }
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        match (open.len(), name.as_str()) {
            (0, "SmellBaseline") => root = true,
            (0, other) => return Err(unsupported(format!("the root element is <{other}>, not <SmellBaseline>"))),
            (1, "ManuallySuppressedIssues") => {}
            (1, "CurrentIssues") => {
                current = Some(Section { start: before, end: after, ..Section::default() })
            }
            (1, other) => return Err(unsupported(format!("<{other}> is not a section of detekt 1.x baselines"))),
            (2, "ID") => {
                id_at = after;
                if open[1] == "CurrentIssues"
                    && let Some(c) = &mut current
                {
                    c.last_id = Some(before);
                }
            }
            (_, other) => return Err(unsupported(format!("unexpected <{other}>"))),
        }
        if !empty {
            open.push(name);
        }
    }
    if !root || !open.is_empty() {
        return Err(malformed("the document is incomplete".into()));
    }
    Ok((baseline, current))
}

/// The IDs of a detekt 1.x baseline.
pub fn read_baseline(text: &str) -> Result<Baseline, String> {
    scan(text).map(|(baseline, _)| baseline)
}

fn indent_before(text: &str, at: usize) -> &str {
    let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at];
    if line.trim().is_empty() { line } else { "" }
}

fn indent_unit(text: &str, tag_indent: &str) -> String {
    if tag_indent.contains('\t') || text.lines().any(|l| l.starts_with('\t')) {
        return "\t".into();
    }
    let widths = text
        .lines()
        .filter(|l| l.trim_start().starts_with('<'))
        .map(|l| l.len() - l.trim_start().len())
        .filter(|w| *w > 0);
    " ".repeat(widths.min().unwrap_or(2))
}

/// The one `<ID>` line that adds `id` to the end of `CurrentIssues`; everything else of `text` stays.
pub fn add_to_baseline(text: &str, id: &str) -> Result<Insertion, String> {
    let (baseline, section) = scan(text)?;
    if baseline.manual.iter().any(|i| i == id) {
        return Err(format!("{id} is already suppressed manually (ManuallySuppressedIssues)"));
    }
    if baseline.current.iter().any(|i| i == id) {
        return Err(format!("{id} is already in the baseline (CurrentIssues)"));
    }
    let section = section.ok_or("unsupported baseline: it has no CurrentIssues section")?;
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let escaped = id.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let line = format!("<ID>{escaped}</ID>");
    let tag_indent = indent_before(text, section.start);
    let child = || match section.last_id.map(|at| indent_before(text, at)).filter(|i| !i.is_empty()) {
        Some(indent) => indent.to_owned(),
        None => format!("{tag_indent}{}", indent_unit(text, tag_indent)),
    };
    if let Some(close) = section.close {
        let line_start = text[..close].rfind('\n').map_or(0, |i| i + 1);
        if text[line_start..close].trim().is_empty() {
            return Ok(Insertion { start: line_start, end: line_start, text: format!("{}{line}{eol}", child()) });
        }
        if section.last_id.is_some() {
            return Ok(Insertion { start: close, end: close, text: line });
        }
    }
    let expanded = format!("<CurrentIssues>{eol}{}{line}{eol}{tag_indent}</CurrentIssues>", child());
    Ok(Insertion { start: section.start, end: section.end, text: expanded })
}

fn excerpt(text: &str, ins: &Insertion) -> (String, String) {
    let first = text[..ins.start].matches('\n').count().saturating_sub(2);
    let after = format!("{}{}{}", &text[..ins.start], ins.text, &text[ins.end..]);
    let grown = ins.text.matches('\n').count().saturating_sub(text[ins.start..ins.end].matches('\n').count());
    let window = |s: &str, n: usize| s.lines().skip(first).take(n).collect::<Vec<_>>().join("\n");
    (window(text, 5), window(&after, 5 + grown))
}

// ---- configuration

/// What a run needs, found in the settings and the project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    pub bin: PathBuf,
    pub config: Option<PathBuf>,
    pub baseline: Option<PathBuf>,
}

fn configured(value: &str, root: &Path, what: &str) -> Result<Option<PathBuf>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let path = root.join(value);
    if path.is_file() {
        Ok(Some(path))
    } else {
        Err(format!("The detekt {what} {} does not exist. Check {WHERE}.", path.display()))
    }
}

/// The first of `names` in `from` or the folders above it, up to `root`.
fn discover(names: &[&str], from: &Path, root: &Path) -> Option<PathBuf> {
    from.ancestors()
        .take_while(|d| d.starts_with(root))
        .find_map(|d| names.iter().map(|n| d.join(n)).find(|p| p.is_file()))
}

/// The tool, configuration and baseline for a run on `from` (the project root or the folder of a file).
pub fn setup(settings: &DetektSettings, root: &Path, from: &Path) -> Result<Setup, String> {
    let name = settings.executable.trim();
    let bin = if name.contains(['/', '\\']) {
        configured(name, root, "executable")?
    } else {
        let path = std::env::var_os("PATH").unwrap_or_default();
        ide_core::process::find_executable(if name.is_empty() { "detekt" } else { name }, &path)
    };
    let bin = bin.ok_or_else(|| {
        format!("detekt was not found. Install it (for example `brew install detekt`) or set its path in {WHERE}.")
    })?;
    let config = configured(&settings.config, root, "configuration file")?.or_else(|| discover(&CONFIGS, from, root));
    let baseline = configured(&settings.baseline, root, "baseline file")?.or_else(|| discover(&BASELINES, from, root));
    Ok(Setup { bin, config, baseline })
}

// ---- running

fn exec(bin: &Path, args: &[OsString], cwd: &Path, cancel: &CancellationToken) -> IdeResult<std::process::Output> {
    let mut command = Command::new(bin);
    command.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child =
        ide_core::process::prepare(&mut command).spawn().map_err(|e| IdeError::unavailable(format!("detekt: {e}")))?;
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                pipe.read_to_end(&mut bytes).ok();
            }
            bytes
        })
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| IdeError::internal(format!("detekt: {e}")))? {
            break status;
        }
        if cancel.is_cancelled() || started.elapsed() > LIMIT {
            child.kill().ok();
            child.wait().ok();
            return Err(if cancel.is_cancelled() {
                IdeError::cancelled()
            } else {
                IdeError::unavailable("detekt did not finish in 5 minutes")
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn failure(out: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(if out.stderr.trim_ascii().is_empty() { &out.stdout } else { &out.stderr });
    let lines: Vec<_> = text.lines().map(str::trim).filter(|l| !l.is_empty()).take(3).collect();
    let code = out.status.code().map_or("a signal".to_owned(), |c| format!("exit code {c}"));
    if lines.is_empty() { format!("detekt failed ({code})") } else { format!("detekt: {}", lines.join(" ")) }
}

/// Runs detekt on `input` (a file or the project root); the reports go to a folder that is removed afterwards.
pub fn run(setup: &Setup, root: &Path, input: &Path, cancel: &CancellationToken) -> IdeResult<Vec<Found>> {
    let dir = tempfile::tempdir().map_err(|e| IdeError::internal(format!("detekt: {e}")))?;
    let (sarif, txt) = (dir.path().join("detekt.sarif"), dir.path().join("detekt.txt"));
    let mut args: Vec<OsString> = vec!["--input".into(), input.into()];
    if let Some(config) = &setup.config {
        args.extend(["--config".into(), config.into(), "--build-upon-default-config".into()]);
    }
    if let Some(baseline) = &setup.baseline {
        args.extend(["--baseline".into(), baseline.into()]);
    }
    let report = |kind: &str, file: &Path| OsString::from(format!("{kind}:{}", file.display()));
    args.extend(["--base-path".into(), root.into(), "--report".into(), report("sarif", &sarif)]);
    args.extend(["--report".into(), report("txt", &txt)]);
    let out = exec(&setup.bin, &args, root, cancel)?;
    // 2 means findings above the limit: the reports are there.
    if !matches!(out.status.code(), Some(0 | 2)) {
        return Err(IdeError::invalid(failure(&out)));
    }
    let json = std::fs::read_to_string(&sarif)
        .map_err(|e| IdeError::invalid(format!("detekt wrote a report that cannot be read: {e}")))?;
    let mut found = parse_sarif(&json, root).map_err(IdeError::invalid)?;
    attach(&mut found, &parse_txt(&std::fs::read_to_string(&txt).unwrap_or_default(), root));
    Ok(found)
}

fn major(bin: &Path, root: &Path) -> Result<u32, String> {
    let out = exec(bin, &["--version".into()], root, &CancellationToken::new()).map_err(|e| e.message)?;
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .find_map(|t| t.split('.').next()?.parse().ok())
        .ok_or_else(|| "detekt did not print its version".to_owned())
}

// ---- results

/// The newest run of each file, or of the project (by its root): a newer one stops the one running.
static RUNS: LazyLock<Mutex<HashMap<PathBuf, (u64, CancellationToken)>>> = LazyLock::new(Default::default);

fn begin(key: &Path) -> (u64, CancellationToken) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let token = CancellationToken::new();
    if let Some((_, older)) = RUNS.lock().unwrap().insert(key.to_path_buf(), (number, token.clone())) {
        older.cancel();
    }
    (number, token)
}

fn end(key: &Path, number: u64) -> bool {
    let mut runs = RUNS.lock().unwrap();
    let newest = runs.get(key).is_some_and(|(n, _)| *n == number);
    if newest {
        runs.remove(key);
    }
    newest
}

/// What the baseline needs of a finding, and the text it was found in.
#[derive(Clone, Debug)]
struct Known {
    rule: String,
    at: Pos,
    signature: String,
    hash: u64,
}

static SIGNED: LazyLock<Mutex<HashMap<PathBuf, Vec<Known>>>> = LazyLock::new(Default::default);
static PUBLISHED: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Default::default);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Project,
    File(PathBuf),
}

struct Outcome {
    found: Vec<Found>,
    /// The hash of each file's text as detekt read it.
    hashes: HashMap<PathBuf, u64>,
}

/// Publishes `out` as the results of `scope`, but not for a file whose open text is not the one detekt read.
/// The number of findings shown.
fn publish(intel: &Entity<Intel>, scope: &Scope, out: Outcome, now: &HashMap<PathBuf, u64>, cx: &mut App) -> usize {
    let stale = |p: &PathBuf| matches!((now.get(p), out.hashes.get(p)), (Some(n), Some(h)) if n != h);
    let mut by_file: BTreeMap<PathBuf, Vec<Found>> = BTreeMap::new();
    for f in out.found.iter().filter(|f| matches!(scope, Scope::Project) || Scope::File(f.path.clone()) == *scope) {
        by_file.entry(f.path.clone()).or_default().push(f.clone());
    }
    let mut published = PUBLISHED.lock().unwrap();
    let affected: BTreeSet<PathBuf> = match scope {
        Scope::File(path) => [path.clone()].into(),
        Scope::Project => published.iter().cloned().chain(by_file.keys().cloned()).collect(),
    };
    let mut shown = 0;
    for path in affected.into_iter().filter(|p| !stale(p)) {
        let found = by_file.remove(&path).unwrap_or_default();
        shown += found.len();
        let hash = out.hashes.get(&path).copied().unwrap_or_default();
        let known: Vec<Known> = found
            .iter()
            .filter_map(|f| {
                Some(Known {
                    rule: f.diag.code.clone()?,
                    at: f.diag.range.start,
                    signature: f.signature.clone()?,
                    hash,
                })
            })
            .collect();
        if known.is_empty() {
            SIGNED.lock().unwrap().remove(&path);
        } else {
            SIGNED.lock().unwrap().insert(path.clone(), known);
        }
        if found.is_empty() {
            published.remove(&path);
        } else {
            published.insert(path.clone());
        }
        let items = found.into_iter().map(|f| f.diag).collect();
        intel.update(cx, |intel, cx| intel.publish(path, SOURCE, items, cx));
    }
    shown
}

/// The texts of the open Kotlin files, by hash.
fn open_hashes(editors: &Entity<crate::editor::EditorArea>, cx: &App) -> HashMap<PathBuf, u64> {
    let views = editors.read(cx).views();
    views.iter().map(|v| v.read(cx)).filter(|v| kotlin(&v.path)).map(|v| (v.path.clone(), hash(&v.text(cx)))).collect()
}

type Now = Rc<dyn Fn(&App) -> HashMap<PathBuf, u64>>;

/// Runs detekt on `scope`: the number of findings now shown, `None` when a newer run took over.
fn start(
    backend: &Backend,
    intel: &Entity<Intel>,
    scope: Scope,
    now: Now,
    cx: &mut App,
) -> Task<Result<Option<usize>, String>> {
    let project = match backend.host.project(&backend.window) {
        Ok(project) => project,
        Err(e) => return Task::ready(Err(e.message)),
    };
    let settings = project.settings.read_effective(|s| s.languages.detekt.clone());
    let root = project.root.clone();
    let (input, key) = match &scope {
        Scope::Project => (root.clone(), root.clone()),
        Scope::File(path) => (path.clone(), path.clone()),
    };
    let before = now(cx);
    let (number, cancel) = begin(&key);
    let hashes = before;
    let task = backend.call_trusted(cx, move |host, _| async move {
        host.blocking(move || {
            let from = if input.is_dir() { input.clone() } else { input.parent().unwrap_or(&root).to_path_buf() };
            let setup = setup(&settings, &root, &from).map_err(IdeError::invalid)?;
            let found = run(&setup, &root, &input, &cancel)?;
            let mut hashes = hashes;
            for f in &found {
                hashes
                    .entry(f.path.clone())
                    .or_insert_with(|| hash(&std::fs::read_to_string(&f.path).unwrap_or_default()));
            }
            Ok(Outcome { found, hashes })
        })
        .await
    });
    let intel = intel.clone();
    cx.spawn(async move |cx| {
        let result = task.await;
        if !end(&key, number) {
            return Ok(None);
        }
        let out = result.map_err(|e| e.message)?;
        Ok(Some(cx.update(|cx| publish(&intel, &scope, out, &now(cx), cx))))
    })
}

impl DocView {
    /// Checks a saved Kotlin file with detekt when `checkOnSave` is on; its findings replace the file's earlier ones.
    pub fn detekt_check(&mut self, cx: &mut Context<Self>) {
        if !kotlin(&self.path) {
            return;
        }
        let Ok(project) = self.backend.host.project(&self.backend.window) else { return };
        if !project.settings.read_effective(|s| s.languages.detekt.check_on_save) {
            return;
        }
        let view = cx.weak_entity();
        let now: Now = Rc::new(move |cx| {
            view.read_with(cx, |v, cx| HashMap::from([(v.path.clone(), hash(&v.text(cx)))])).unwrap_or_default()
        });
        let task = start(&self.backend, &self.intel, Scope::File(self.path.clone()), now, cx);
        cx.spawn(async move |this, cx| {
            if let Err(message) = task.await {
                this.update(cx, |this, cx| this.say(Level::Error, message, cx)).ok();
            }
        })
        .detach();
    }
}

impl Workspace {
    /// Run Detekt: checks the project and lists the findings in Problems (Project Errors).
    pub fn run_detekt(&mut self, cx: &mut Context<Self>) {
        let editors = self.editors().clone();
        let task =
            start(self.backend(), self.intel(), Scope::Project, Rc::new(move |cx| open_hashes(&editors, cx)), cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Err(message) => this.notify(Level::Error, message, cx),
                Ok(Some(0)) => this.notify(Level::Info, "detekt found no issues", cx),
                Ok(Some(_)) => {
                    this.problems().update(cx, |p, cx| p.set_tab(crate::problems::Tab::Project, cx));
                    this.show_tool(ToolId::Problems, cx);
                }
                Ok(None) => {}
            })
            .ok();
        })
        .detach();
    }

    /// Add to Detekt Baseline… for the selected problem of Problems: previews the one new baseline line first.
    pub fn add_to_detekt_baseline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, pos)) = self.problems().read(cx).selected() else { return };
        let found = self.intel().read(cx).diagnostics_for(&path);
        let Some(rule) = found
            .into_iter()
            .find(|d| d.source.as_deref() == Some(SOURCE) && d.range.start == pos)
            .and_then(|d| d.code)
        else {
            return self.notify(Level::Info, "Select a detekt problem first", cx);
        };
        let backend = self.backend().clone();
        let Ok(project) = backend.host.project(&backend.window) else { return };
        let settings = project.settings.read_effective(|s| s.languages.detekt.clone());
        let root = project.root.clone();
        let open = open_hashes(self.editors(), cx).get(&path).copied();
        let task = backend.call_trusted(cx, move |host, _| async move {
            host.blocking(move || prepare(&settings, &root, &path, &rule, pos, open).map_err(IdeError::invalid)).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(prepared) => this.confirm_baseline(prepared, window, cx),
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    fn confirm_baseline(&mut self, prepared: Prepared, window: &mut Window, cx: &mut Context<Self>) {
        let (before, after) = excerpt(&prepared.text, &prepared.insertion);
        let spec = Spec {
            title: "Add to Detekt Baseline".into(),
            note: Some("Section: CurrentIssues".into()),
            action: "Add".into(),
            extra: None,
            rows: vec![Row {
                label: prepared.id.clone(),
                detail: prepared.baseline.display().to_string(),
                before,
                after,
                checked: true,
                blocked: None,
                fixed: false,
            }],
        };
        let (backend, intel, editors) = (self.backend().clone(), self.intel().clone(), self.editors().clone());
        let apply = move |checked: Vec<usize>, _: &mut Window, cx: &mut App| -> Task<Result<(), String>> {
            if checked.is_empty() {
                return Task::ready(Ok(()));
            }
            let open = editors.read(cx).views().into_iter().find(|v| v.read(cx).path == prepared.baseline);
            if open.is_some_and(|v| v.read(cx).text(cx) != prepared.text) {
                return Task::ready(
                    Err("The baseline has unsaved changes; save it first. Nothing was written.".into()),
                );
            }
            let p = prepared.clone();
            let written = backend.call_trusted(cx, move |host, window| async move { write(&host, &window, p).await });
            let (backend, intel, editors, path) =
                (backend.clone(), intel.clone(), editors.clone(), prepared.path.clone());
            cx.spawn(async move |cx| {
                written.await.map_err(|e| e.message)?;
                let rerun = cx.update(|cx| {
                    let now: Now = Rc::new(move |cx| open_hashes(&editors, cx));
                    start(&backend, &intel, Scope::File(path), now, cx)
                });
                rerun.await.map(drop).map_err(|e| format!("The baseline was updated, but the check failed: {e}"))
            })
        };
        editpreview::open(spec, Handlers { toggled: None, apply: Box::new(apply), extra: None }, window, cx);
    }
}

// ---- Add to Baseline

#[derive(Clone, Debug)]
struct Prepared {
    path: PathBuf,
    baseline: PathBuf,
    text: String,
    id: String,
    insertion: Insertion,
}

/// Everything Add to Baseline checks before it shows the preview.
fn prepare(
    settings: &DetektSettings,
    root: &Path,
    path: &Path,
    rule: &str,
    at: Pos,
    open: Option<u64>,
) -> Result<Prepared, String> {
    let known = SIGNED
        .lock()
        .unwrap()
        .get(path)
        .and_then(|k| k.iter().find(|k| k.rule == rule && k.at == at).cloned())
        .ok_or("detekt did not report a signature for this finding. Run Detekt again (detekt 1.x writes it).")?;
    let from = path.parent().unwrap_or(root);
    let setup = setup(settings, root, from)?;
    let version = major(&setup.bin, root)?;
    if version != 1 {
        return Err(format!("Add to Baseline needs detekt 1.x, this is detekt {version}."));
    }
    let baseline = setup.baseline.ok_or(
        "This project has no detekt baseline. Create detekt-baseline.xml first (detekt --create-baseline), or set it in the settings."
            .to_owned(),
    )?;
    let current = open.unwrap_or_else(|| hash(&std::fs::read_to_string(path).unwrap_or_default()));
    if current != known.hash {
        return Err("The file changed since detekt checked it. Run Detekt again.".into());
    }
    let text = std::fs::read_to_string(&baseline).map_err(|e| format!("The baseline cannot be read: {e}"))?;
    let id = format!("{rule}:{}", known.signature);
    let insertion = add_to_baseline(&text, &id)?;
    Ok(Prepared { path: path.to_path_buf(), baseline, text, id, insertion })
}

/// Writes the insertion as a workspace edit unless the baseline changed since the preview.
async fn write(host: &ide_host::Host, window: &str, p: Prepared) -> IdeResult<()> {
    let file = p.baseline.clone();
    let now = host.blocking(move || std::fs::read_to_string(&file).map_err(IdeError::from)).await?;
    if now != p.text {
        return Err(IdeError::invalid("The baseline changed since the preview. Nothing was written."));
    }
    let range =
        Range::new(crate::ktlint::pos_of(&p.text, p.insertion.start), crate::ktlint::pos_of(&p.text, p.insertion.end));
    let edit = WorkspaceEdit {
        files: vec![FileEdit::Edit {
            path: p.baseline.clone().into(),
            edits: vec![TextEdit { range, new_text: p.insertion.text.clone() }],
            version: None,
        }],
        preconditions: Vec::new(),
    };
    ide_host::ops::lsp::apply_workspace_edit(host, window, edit).await?;
    let (file, id) = (p.baseline, p.id);
    let saved = host.blocking(move || Ok(std::fs::read_to_string(file).is_ok_and(|t| t.contains(&id)))).await?;
    if saved { Ok(()) } else { Err(IdeError::invalid("Added to the open baseline. Save it, then run Detekt again.")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn base() -> PathBuf {
        std::env::temp_dir().join("proj")
    }

    #[test]
    fn sarif_findings() {
        let json = r#"{"runs":[{"results":[
          {"ruleId":"detekt.style.MagicNumber","level":"warning","message":{"text":"magic"},"locations":[{"physicalLocation":
            {"artifactLocation":{"uri":"src/My%20App.kt"},"region":{"startLine":3,"startColumn":5,"endLine":3,"endColumn":8}}}]},
          {"ruleId":"detekt.style.MagicNumber","level":"warning","message":{"text":"magic"},"locations":[{"physicalLocation":
            {"artifactLocation":{"uri":"src/My%20App.kt"},"region":{"startLine":3,"startColumn":5,"endLine":3,"endColumn":8}}}]},
          {"ruleId":"detekt.complexity.LongMethod","level":"error","message":{"text":"long"},"locations":[{"physicalLocation":
            {"artifactLocation":{"uri":"file:///abs/B.kt"},"region":{"startLine":10,"startColumn":1}}}]}
        ]}]}"#;
        let found = parse_sarif(json, &base()).unwrap();
        assert_eq!(found.len(), 2, "the duplicate is dropped");
        assert_eq!(found[0].path, base().join("src/My App.kt"));
        assert_eq!(found[0].diag.range, Range::new(Pos::new(2, 4), Pos::new(2, 7)));
        assert_eq!(found[0].diag.code.as_deref(), Some("MagicNumber"));
        assert_eq!(found[0].diag.severity, Severity::Warning);
        assert_eq!(found[1].path, PathBuf::from("/abs/B.kt"));
        assert_eq!(found[1].diag.range, Range::new(Pos::new(9, 0), Pos::new(9, 0)), "a missing end is the start");
        assert_eq!(found[1].diag.severity, Severity::Error);
        assert!(parse_sarif("nope", &base()).is_err());
    }

    #[test]
    fn txt_lines_give_the_signature() {
        let root = base();
        let text = format!(
            "MagicNumber - [x] This expression contains a magic number - 7 at {}:3:5 - Signature=My App.kt$foo\nnoise\n",
            root.join("src/My App.kt").display()
        );
        let signed = parse_txt(&text, &root);
        assert_eq!(
            signed,
            vec![Signed {
                rule: "MagicNumber".into(),
                path: root.join("src/My App.kt"),
                line: 3,
                col: 5,
                signature: "My App.kt$foo".into()
            }]
        );
        let mut found = vec![Found {
            path: root.join("src/My App.kt"),
            diag: parse_sarif(
                r#"{"runs":[{"results":[{"ruleId":"detekt.style.MagicNumber","message":{"text":"m"},"locations":[{"physicalLocation":{"artifactLocation":{"uri":"src/My%20App.kt"},"region":{"startLine":3,"startColumn":5}}}]}]}]}"#,
                &root,
            )
            .unwrap()
            .remove(0)
            .diag,
            signature: None,
        }];
        attach(&mut found, &signed);
        assert_eq!(found[0].signature.as_deref(), Some("My App.kt$foo"));
    }

    const BASELINE: &str = "<?xml version=\"1.0\" ?>\n<SmellBaseline>\n  <ManuallySuppressedIssues>\n    <ID>Manual:a</ID>\n  </ManuallySuppressedIssues>\n  <CurrentIssues>\n    <ID>MagicNumber:A.kt$x</ID>\n  </CurrentIssues>\n</SmellBaseline>\n";

    fn apply(text: &str, ins: &Insertion) -> String {
        format!("{}{}{}", &text[..ins.start], ins.text, &text[ins.end..])
    }

    #[test]
    fn reads_both_sections() {
        let b = read_baseline(BASELINE).unwrap();
        assert_eq!(b.manual, ["Manual:a"]);
        assert_eq!(b.current, ["MagicNumber:A.kt$x"]);
    }

    #[test]
    fn inserts_one_line_and_keeps_the_rest() {
        let ins = add_to_baseline(BASELINE, "LongMethod:B.kt$f(a: String = \"<x>\" & $y)").unwrap();
        let out = apply(BASELINE, &ins);
        let expected = BASELINE.replace(
            "  </CurrentIssues>",
            "    <ID>LongMethod:B.kt$f(a: String = \"&lt;x&gt;\" &amp; $y)</ID>\n  </CurrentIssues>",
        );
        assert_eq!(out, expected);
        assert_eq!(read_baseline(&out).unwrap().current[1], "LongMethod:B.kt$f(a: String = \"<x>\" & $y)");
    }

    #[test]
    fn keeps_crlf_and_tabs() {
        let text = BASELINE.replace("    <ID>", "\t\t<ID>").replace("  <", "\t<").replace('\n', "\r\n");
        let out = apply(&text, &add_to_baseline(&text, "R:s").unwrap());
        assert!(out.contains("\t\t<ID>MagicNumber:A.kt$x</ID>\r\n\t\t<ID>R:s</ID>\r\n\t</CurrentIssues>"), "{out:?}");
        assert_eq!(out.matches('\n').count(), out.matches("\r\n").count());
    }

    #[test]
    fn fills_an_empty_section() {
        for empty in ["<CurrentIssues/>", "<CurrentIssues></CurrentIssues>", "<CurrentIssues>\n  </CurrentIssues>"] {
            let text = format!("<SmellBaseline>\n  <ManuallySuppressedIssues/>\n  {empty}\n</SmellBaseline>\n");
            let out = apply(&text, &add_to_baseline(&text, "R:s").unwrap());
            assert_eq!(
                out,
                "<SmellBaseline>\n  <ManuallySuppressedIssues/>\n  <CurrentIssues>\n    <ID>R:s</ID>\n  </CurrentIssues>\n</SmellBaseline>\n",
                "{empty}"
            );
        }
    }

    #[test]
    fn says_where_an_id_already_is() {
        let manual = add_to_baseline(BASELINE, "Manual:a").unwrap_err();
        assert!(manual.contains("manually"), "{manual}");
        let current = add_to_baseline(BASELINE, "MagicNumber:A.kt$x").unwrap_err();
        assert!(current.contains("CurrentIssues"), "{current}");
    }

    #[test]
    fn refuses_other_schemas_and_broken_files() {
        let old = "<SmellBaseline>\n  <Blacklist timestamp=\"1\">\n  </Blacklist>\n  <Whitelist>\n  </Whitelist>\n</SmellBaseline>\n";
        assert!(add_to_baseline(old, "R:s").unwrap_err().contains("unsupported"));
        assert!(read_baseline("<Other/>").unwrap_err().contains("unsupported"));
        for broken in ["<SmellBaseline><CurrentIssues></SmellBaseline>", "<SmellBaseline>", "", "not xml <"] {
            assert!(read_baseline(broken).unwrap_err().contains("malformed"), "{broken}");
        }
    }

    #[test]
    fn finds_the_configuration_and_the_baseline() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("config/detekt")).unwrap();
        std::fs::create_dir_all(root.join("app/src")).unwrap();
        std::fs::write(root.join("config/detekt/detekt.yml"), "").unwrap();
        std::fs::write(root.join("app/detekt-baseline.xml"), "").unwrap();
        assert_eq!(discover(&CONFIGS, &root.join("app/src"), root), Some(root.join("config/detekt/detekt.yml")));
        assert_eq!(discover(&BASELINES, &root.join("app/src"), root), Some(root.join("app/detekt-baseline.xml")));
        assert_eq!(discover(&BASELINES, root, root), None);
        let err = configured("missing.yml", root, "configuration file").unwrap_err();
        assert!(err.contains("missing.yml") && err.contains("Detekt"), "{err}");
        assert_eq!(configured("", root, "x"), Ok(None));
    }
}
