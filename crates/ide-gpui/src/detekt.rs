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
    CancellationToken, Diagnostic, FileEdit, IdeError, IdeEvent, IdeResult, Pos, Range, Severity, TextEdit,
    WorkspaceEdit,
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

/// The hash of a text as the editor holds it: no BOM, `\n` line ends.
fn hash(text: &str) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = std::hash::DefaultHasher::new();
    ide_text::normalize_line_endings(text.strip_prefix('\u{feff}').unwrap_or(text)).hash(&mut hasher);
    hasher.finish()
}

fn disk_hash(path: &Path) -> u64 {
    hash(&std::fs::read_to_string(path).unwrap_or_default())
}

// ---- reports

/// One finding of a run; `signature` is the part of its baseline ID that follows the rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    pub diag: Diagnostic,
    pub signature: Option<String>,
}

/// One line of the txt report, as written: `<Rule> - <message> at <path>:<line>:<col>`, then the signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signed {
    pub head: String,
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

/// A report's location: a `file:` URI or a path, absolute or relative to `base`. detekt writes paths as they are,
/// so a file that exists under its raw name wins over the percent-decoded one.
fn resolve(uri: &str, base: &Path) -> PathBuf {
    let raw = uri.strip_prefix("file://").unwrap_or(uri);
    // `file:///C:/x` leaves `/C:/x`.
    let place = |p: &str| match p.as_bytes() {
        [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => base.join(&p[1..]),
        _ => base.join(p),
    };
    let (plain, decoded) = (place(raw), place(&percent_decode(raw)));
    if plain != decoded && plain.exists() { plain } else { decoded }
}

fn severity(level: &str) -> Severity {
    match level {
        "error" => Severity::Error,
        "note" => Severity::Info,
        "none" => Severity::Hint,
        _ => Severity::Warning,
    }
}

/// The findings of a SARIF report, duplicates included (see [`dedupe`]); relative locations are relative to `base`.
pub fn parse_sarif(json: &str, base: &Path) -> Result<Vec<Found>, String> {
    let doc: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("detekt wrote a report that cannot be read: {e}"))?;
    let runs = doc["runs"].as_array().ok_or("detekt wrote a report that cannot be read: no runs")?;
    let mut out = Vec::new();
    for result in runs.iter().flat_map(|r| r["results"].as_array().into_iter().flatten()) {
        let rule = result["ruleId"].as_str().and_then(|id| id.rsplit('.').next()).unwrap_or_default().to_owned();
        let level = severity(result["level"].as_str().unwrap_or("warning"));
        let message = result["message"]["text"].as_str().unwrap_or_default().to_owned();
        // The other locations are references of the same finding.
        for place in result["locations"].as_array().into_iter().flatten().take(1) {
            let physical = &place["physicalLocation"];
            let Some(uri) = physical["artifactLocation"]["uri"].as_str() else { continue };
            let region = &physical["region"];
            let number = |key: &str| region[key].as_u64().map(|n| n.saturating_sub(1) as u32);
            let (line, col) = (number("startLine").unwrap_or(0), number("startColumn").unwrap_or(0));
            let start = Pos::new(line, col);
            let end = Pos::new(number("endLine").unwrap_or(line), number("endColumn").unwrap_or(col));
            let range = Range::new(start, if end < start { start } else { end });
            let path = resolve(uri, base);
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
pub fn parse_txt(text: &str) -> Vec<Signed> {
    text.lines()
        .filter_map(|line| {
            let (head, signature) = line.split_once(" - Signature=")?;
            Some(Signed { head: head.to_owned(), signature: signature.to_owned() })
        })
        .collect()
}

/// One finding per file, range and rule. After [`attach`]: a dropped duplicate has used its txt line.
fn dedupe(found: Vec<Found>) -> Vec<Found> {
    let mut seen = HashSet::new();
    found.into_iter().filter(|f| seen.insert((f.path.clone(), f.diag.range, f.diag.code.clone()))).collect()
}

/// Gives each finding the signature of the line for its rule and place, in report order: one line serves one finding.
fn attach(found: &mut [Found], signed: &[Signed], root: &Path) {
    let mut used = vec![false; signed.len()];
    for f in found {
        let Some(rule) = f.diag.code.clone() else { continue };
        let (line, col) = (f.diag.range.start.line + 1, f.diag.range.start.col + 1);
        // `C:\p\src/A.kt` and `C:\p\src\A.kt` are one file.
        let norm = |s: &str| s.replace('\\', "/");
        let places: Vec<String> = [Some(f.path.as_path()), f.path.strip_prefix(root).ok()]
            .into_iter()
            .flatten()
            .map(|p| norm(&format!(" at {}:{line}:{col}", p.display())))
            .collect();
        let hit = signed.iter().enumerate().position(|(i, s)| {
            let head = norm(&s.head);
            !used[i] && head.starts_with(&norm(&format!("{rule} - "))) && places.iter().any(|p| head.ends_with(p))
        });
        if let Some(i) = hit {
            used[i] = true;
            f.signature = Some(signed[i].signature.clone());
        }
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
    // The reader skips a BOM without counting it.
    let bom = if text.starts_with('\u{feff}') { '\u{feff}'.len_utf8() } else { 0 };
    let mut reader = quick_xml::Reader::from_str(&text[bom..]);
    let mut open: Vec<String> = Vec::new();
    let (mut baseline, mut current, mut id_at) = (Baseline::default(), None::<Section>, 0);
    let mut root = false;
    loop {
        let before = reader.buffer_position() as usize + bom;
        let event = reader.read_event().map_err(|e| malformed(e.to_string()))?;
        let after = reader.buffer_position() as usize + bom;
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
            (1, "CurrentIssues") => current = Some(Section { start: before, end: after, ..Section::default() }),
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
        let text = match section.last_id {
            Some(_) => line,
            None => format!("{eol}{}{line}{eol}{tag_indent}", child()),
        };
        return Ok(Insertion { start: close, end: close, text });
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
    /// The baseline is the one of the settings, for every file.
    pub pinned: bool,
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
    let pinned = configured(&settings.baseline, root, "baseline file")?;
    let baseline = pinned.clone().or_else(|| discover(&BASELINES, from, root));
    Ok(Setup { bin, config, baseline, pinned: pinned.is_some() })
}

// ---- running

fn exec(bin: &Path, args: &[OsString], cwd: &Path, cancel: &CancellationToken) -> IdeResult<std::process::Output> {
    let mut command = Command::new(bin);
    ide_core::process::own_group(&mut command);
    command.args(args).current_dir(cwd).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child =
        ide_core::process::prepare(&mut command).spawn().map_err(|e| IdeError::unavailable(format!("detekt: {e}")))?;
    let drain = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        let buffer = std::sync::Arc::new(Mutex::new(Vec::new()));
        let shared = buffer.clone();
        let reader = std::thread::spawn(move || {
            let mut chunk = [0u8; 8192];
            if let Some(mut pipe) = pipe {
                while let Ok(n) = pipe.read(&mut chunk) {
                    if n == 0 {
                        break;
                    }
                    shared.lock().unwrap().extend_from_slice(&chunk[..n]);
                }
            }
        });
        (reader, buffer)
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().map_err(|e| IdeError::internal(format!("detekt: {e}")))? {
            break status;
        }
        if cancel.is_cancelled() || started.elapsed() > LIMIT {
            ide_core::process::kill_tree(&mut child);
            return Err(if cancel.is_cancelled() {
                IdeError::cancelled()
            } else {
                IdeError::unavailable("detekt did not finish in 5 minutes")
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Ok(std::process::Output { status, stdout: collect(stdout), stderr: collect(stderr) })
}

type Reader = (std::thread::JoinHandle<()>, std::sync::Arc<Mutex<Vec<u8>>>);

/// What a reader thread read, also when something the tool started still holds its pipe after it ended.
fn collect((reader, buffer): Reader) -> Vec<u8> {
    let end = std::time::Instant::now() + Duration::from_secs(2);
    while !reader.is_finished() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::mem::take(&mut *buffer.lock().unwrap())
}

fn failure(out: &std::process::Output) -> String {
    let text = String::from_utf8_lossy(if out.stderr.trim_ascii().is_empty() { &out.stdout } else { &out.stderr });
    // The JVM's own notices come first on some JDKs and hide the tool's message.
    let lines: Vec<_> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("WARNING:") && !l.starts_with("Picked up"))
        .take(3)
        .collect();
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
    // A project run without a pinned baseline gives detekt none when its findings carry signatures (detekt 1.x):
    // each finding is filtered by its own baseline below. Without signatures only detekt can apply one.
    let per_finding = !setup.pinned && input.is_dir() && major(&setup.bin, root) == Ok(1);
    let passed = if per_finding { None } else { setup.baseline.clone() };
    if let Some(baseline) = &passed {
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
    attach(&mut found, &parse_txt(&std::fs::read_to_string(&txt).unwrap_or_default()), root);
    let mut found = dedupe(found);
    // The baseline of a finding is the pinned one, else the nearest above its file; detekt applied only `passed`.
    let mut cache: HashMap<PathBuf, Baseline> = HashMap::new();
    let mut shown = Vec::new();
    for f in found.drain(..) {
        let own = if setup.pinned {
            setup.baseline.clone()
        } else {
            discover(&BASELINES, f.path.parent().unwrap_or(root), root)
        };
        if let (Some(file), Some(signature), Some(rule)) = (&own, &f.signature, &f.diag.code)
            && Some(file) != passed.as_ref()
        {
            if !cache.contains_key(file) {
                let read = std::fs::read_to_string(file)
                    .map_err(|e| e.to_string())
                    .and_then(|text| read_baseline(&text))
                    .map_err(|e| IdeError::invalid(format!("The baseline {} cannot be used: {e}", file.display())))?;
                cache.insert(file.clone(), read);
            }
            let id = format!("{rule}:{signature}");
            if cache[file].current.contains(&id) || cache[file].manual.contains(&id) {
                continue;
            }
        }
        shown.push(f);
    }
    Ok(shown)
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
    range: Range,
    signature: String,
    hash: u64,
}

/// By project root and file: the windows of other projects have their own.
type Key = (PathBuf, PathBuf);

static SIGNED: LazyLock<Mutex<HashMap<Key, Vec<Known>>>> = LazyLock::new(Default::default);
static PUBLISHED: LazyLock<Mutex<HashMap<PathBuf, HashSet<PathBuf>>>> = LazyLock::new(Default::default);
/// The number of the newest run that published each file: an older run that ends later leaves it alone.
static STAMPS: LazyLock<Mutex<HashMap<Key, u64>>> = LazyLock::new(Default::default);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Scope {
    Project,
    File(PathBuf),
}

struct Outcome {
    root: PathBuf,
    found: Vec<Found>,
    /// The hash of each file's text on disk, as detekt read it.
    hashes: HashMap<PathBuf, u64>,
    /// Files that were written while the run was going.
    changed: HashSet<PathBuf>,
}

/// Publishes `out` as the results of `scope`, but not for a file whose open text, when the run started or now, is
/// not the one detekt read, or that was written meanwhile. The number of findings shown and of files left out.
fn publish(
    intel: &Entity<Intel>,
    scope: &Scope,
    number: u64,
    out: Outcome,
    texts: [&HashMap<PathBuf, u64>; 2],
    cx: &mut App,
) -> (usize, usize) {
    let differs = |p: &PathBuf, open: &HashMap<PathBuf, u64>| matches!((open.get(p), out.hashes.get(p)), (Some(n), Some(h)) if n != h);
    let stale = |p: &PathBuf| out.changed.contains(p) || texts.iter().any(|open| differs(p, open));
    let mut by_file: BTreeMap<PathBuf, Vec<Found>> = BTreeMap::new();
    for f in out.found.iter().filter(|f| matches!(scope, Scope::Project) || Scope::File(f.path.clone()) == *scope) {
        by_file.entry(f.path.clone()).or_default().push(f.clone());
    }
    let mut all = PUBLISHED.lock().unwrap();
    let published = all.entry(out.root.clone()).or_default();
    let mut stamps = STAMPS.lock().unwrap();
    let affected: BTreeSet<PathBuf> = match scope {
        Scope::File(path) => [path.clone()].into(),
        Scope::Project => published.iter().cloned().chain(by_file.keys().cloned()).collect(),
    };
    let skipped = by_file.keys().filter(|p| stale(p)).count();
    let mut shown = 0;
    for path in affected.into_iter().filter(|p| !stale(p)) {
        let key = (out.root.clone(), path.clone());
        if stamps.get(&key).is_some_and(|newer| *newer > number) {
            continue;
        }
        stamps.insert(key.clone(), number);
        let found = by_file.remove(&path).unwrap_or_default();
        shown += found.len();
        let hash = out.hashes.get(&path).copied().unwrap_or_default();
        let known: Vec<Known> = found
            .iter()
            .filter_map(|f| {
                Some(Known { rule: f.diag.code.clone()?, range: f.diag.range, signature: f.signature.clone()?, hash })
            })
            .collect();
        if known.is_empty() {
            SIGNED.lock().unwrap().remove(&key);
        } else {
            SIGNED.lock().unwrap().insert(key, known);
        }
        if found.is_empty() {
            published.remove(&path);
        } else {
            published.insert(path.clone());
        }
        let items = found.into_iter().map(|f| f.diag).collect();
        intel.update(cx, |intel, cx| intel.publish(path, SOURCE, items, cx));
    }
    (shown, skipped)
}

/// The texts of the open Kotlin files, by hash.
fn open_hashes(editors: &Entity<crate::editor::EditorArea>, cx: &App) -> HashMap<PathBuf, u64> {
    let views = editors.read(cx).views();
    views.iter().map(|v| v.read(cx)).filter(|v| kotlin(&v.path)).map(|v| (v.path.clone(), hash(&v.text(cx)))).collect()
}

type Now = Rc<dyn Fn(&App) -> HashMap<PathBuf, u64>>;

/// Runs detekt on `scope`: the findings now shown and the files left out (changed), `None` when a newer run or a cancel took over.
/// A project run is a background task of the status bar that can be cancelled there.
fn start(
    backend: &Backend,
    intel: &Entity<Intel>,
    scope: Scope,
    before: HashMap<PathBuf, u64>,
    now: Now,
    cx: &mut App,
) -> Task<Result<Option<(usize, usize)>, String>> {
    let project = match backend.host.project(&backend.window) {
        Ok(project) => project,
        Err(e) => return Task::ready(Err(e.message)),
    };
    let settings = project.settings.read_effective(|s| s.languages.detekt.clone());
    let (root, sink) = (project.root.clone(), project.sink.clone());
    let (input, key) = match &scope {
        Scope::Project => (root.clone(), root.clone()),
        Scope::File(path) => (path.clone(), path.clone()),
    };
    let (number, cancel) = begin(&key);
    let run_scope = scope.clone();
    let task = backend.call_trusted(cx, move |host, _| async move {
        host.blocking(move || {
            let id = matches!(run_scope, Scope::Project).then(ide_core::TaskId::next);
            let task_event = |done| IdeEvent::Task {
                id: id.unwrap_or_else(ide_core::TaskId::next),
                title: "Detekt".into(),
                message: None,
                fraction: None,
                done,
                cancellable: true,
            };
            let _handle = id.map(|id| {
                sink.emit(task_event(false));
                let token = cancel.clone();
                ide_core::task::on_cancel(id, move || token.cancel())
            });
            // The disk text before the run: what detekt reads of a file it is asked about.
            let mut hashes = HashMap::new();
            if let Scope::File(path) = &run_scope {
                hashes.insert(path.clone(), disk_hash(path));
            }
            let started = std::time::SystemTime::now();
            let from = if input.is_dir() { input.clone() } else { input.parent().unwrap_or(&root).to_path_buf() };
            let found = setup(&settings, &root, &from)
                .map_err(IdeError::invalid)
                .and_then(|setup| run(&setup, &root, &input, &cancel));
            if id.is_some() {
                sink.emit(task_event(true));
            }
            let found = found?;
            for f in &found {
                hashes.entry(f.path.clone()).or_insert_with(|| disk_hash(&f.path));
            }
            let changed = found
                .iter()
                .filter(|f| std::fs::metadata(&f.path).and_then(|m| m.modified()).is_ok_and(|m| m > started))
                .map(|f| f.path.clone())
                .collect();
            Ok(Outcome { root, found, hashes, changed })
        })
        .await
    });
    let intel = intel.clone();
    cx.spawn(async move |cx| {
        let result = task.await;
        if !end(&key, number) {
            return Ok(None);
        }
        let out = match result {
            Ok(out) => out,
            Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => return Ok(None),
            Err(e) => return Err(e.message),
        };
        Ok(Some(cx.update(|cx| publish(&intel, &scope, number, out, [&before, &now(cx)], cx))))
    })
}

impl DocView {
    /// Checks a saved Kotlin file with detekt when `checkOnSave` is on; its findings replace the file's earlier ones.
    pub fn detekt_check(&mut self, cx: &mut Context<Self>) {
        if !kotlin(&self.path) {
            return;
        }
        let Ok(project) = self.backend.host.project(&self.backend.window) else { return };
        let on = project.settings.read_effective(|s| s.languages.detekt.check_on_save);
        if !on || self.backend.host.require_trust(&self.backend.window).is_err() {
            return;
        }
        let view = cx.weak_entity();
        let now: Now = Rc::new(move |cx| {
            view.read_with(cx, |v, cx| HashMap::from([(v.path.clone(), hash(&v.text(cx)))])).unwrap_or_default()
        });
        // The view is being updated now: its text is read here, not through `now`.
        let before = HashMap::from([(self.path.clone(), hash(&self.text(cx)))]);
        let task = start(&self.backend, &self.intel, Scope::File(self.path.clone()), before, now, cx);
        cx.spawn(async move |this, cx| {
            if let Err(message) = task.await {
                this.update(cx, |this, cx| this.say(Level::Error, message, cx)).ok();
            }
        })
        .detach();
    }
}

/// The detekt finding a row or the caret means. `row` is the message and code of the row clicked in Problems:
/// several rules report at one position. Without it, the finding around `pos` that is the smallest.
pub fn pick(all: Vec<Diagnostic>, pos: Pos, row: Option<(&str, Option<&str>, Option<Range>)>) -> Option<Diagnostic> {
    let mut mine = all.into_iter().filter(|d| d.source.as_deref() == Some(SOURCE));
    match row {
        Some((message, code, range)) => mine.find(|d| {
            d.range.start == pos
                && d.message == message
                && d.code.as_deref() == code
                && range.is_none_or(|r| r == d.range)
        }),
        None => mine.filter(|d| d.range.start <= pos && pos <= d.range.end.max(d.range.start)).min_by_key(|d| {
            (d.range.end.line.saturating_sub(d.range.start.line), d.range.end.col.saturating_sub(d.range.start.col))
        }),
    }
}

impl Workspace {
    /// Run Detekt: checks the project and lists the findings in Problems (Project Errors).
    pub fn run_detekt(&mut self, cx: &mut Context<Self>) {
        let editors = self.editors().clone();
        let before = open_hashes(&editors, cx);
        let task = start(
            self.backend(),
            self.intel(),
            Scope::Project,
            before,
            Rc::new(move |cx| open_hashes(&editors, cx)),
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Err(message) => this.notify(Level::Error, message, cx),
                Ok(Some((shown, skipped))) => {
                    if shown > 0 {
                        this.problems().update(cx, |p, cx| p.set_tab(crate::problems::Tab::Project, cx));
                        this.show_tool(ToolId::Problems, cx);
                    } else if skipped == 0 {
                        this.notify(Level::Info, "detekt found no issues", cx);
                    }
                    if skipped > 0 {
                        let text = format!(
                            "detekt's findings of {skipped} file(s) are not shown: they have unsaved changes or changed during the run. Save them and run Detekt again."
                        );
                        this.notify(Level::Warning, text, cx);
                    }
                }
                Ok(None) => {}
            })
            .ok();
        })
        .detach();
    }

    /// Add to Detekt Baseline… for the row of Problems that has the focus, else for the finding at the caret:
    /// previews the one new baseline line first.
    pub fn add_to_detekt_baseline(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let problems = self.problems();
        let (path, pos, row) = match problems.read(cx).focused_row(window, cx) {
            Some((path, pos, message, code, range)) => (path, pos, Some((message, code, range))),
            None => {
                let Some(view) = self.active_editor(cx) else { return };
                let (path, at) = (view.read(cx).path.clone(), view.read(cx).cursor(cx));
                (path, Pos::new(at.line, at.character), None)
            }
        };
        let all = self.intel().read(cx).diagnostics_for(&path);
        let Some(found) = pick(all, pos, row.as_ref().map(|(m, c, r)| (m.as_str(), c.as_deref(), *r))) else {
            return self.notify(Level::Info, "There is no detekt finding here", cx);
        };
        let (Some(rule), range) = (found.code, found.range) else { return };
        let backend = self.backend().clone();
        let Ok(project) = backend.host.project(&backend.window) else { return };
        let settings = project.settings.read_effective(|s| s.languages.detekt.clone());
        let root = project.root.clone();
        let open = open_hashes(self.editors(), cx).get(&path).copied();
        let task = backend.call_trusted(cx, move |host, _| async move {
            host.blocking(move || prepare(&settings, &root, &path, &rule, range, open).map_err(IdeError::invalid)).await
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
            if open.is_some_and(|v| hash(&v.read(cx).text(cx)) != hash(&prepared.text)) {
                return Task::ready(
                    Err("The baseline has unsaved changes; save it first. Nothing was written.".into()),
                );
            }
            if open_hashes(&editors, cx).get(&prepared.path).is_some_and(|h| *h != prepared.hash) {
                return Task::ready(Err(CHANGED.into()));
            }
            let p = prepared.clone();
            let written = backend.call_trusted(cx, move |host, window| async move { write(&host, &window, p).await });
            let (backend, intel, editors, path) =
                (backend.clone(), intel.clone(), editors.clone(), prepared.path.clone());
            cx.spawn(async move |cx| {
                written.await.map_err(|e| e.message)?;
                let rerun = cx.update(|cx| {
                    let before = open_hashes(&editors, cx);
                    let now: Now = Rc::new(move |cx| open_hashes(&editors, cx));
                    start(&backend, &intel, Scope::File(path), before, now, cx)
                });
                rerun.await.map(drop).map_err(|e| format!("The baseline was updated, but the check failed: {e}"))
            })
        };
        editpreview::open(spec, Handlers { toggled: None, apply: Box::new(apply), extra: None }, window, cx);
    }
}

// ---- Add to Baseline

const CHANGED: &str = "The file changed since detekt checked it. Run Detekt again. Nothing was written.";

#[derive(Clone, Debug)]
struct Prepared {
    path: PathBuf,
    hash: u64,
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
    range: Range,
    open: Option<u64>,
) -> Result<Prepared, String> {
    let known = SIGNED
        .lock()
        .unwrap()
        .get(&(root.to_path_buf(), path.to_path_buf()))
        .and_then(|k| k.iter().find(|k| k.rule == rule && k.range == range).cloned())
        .ok_or("detekt did not report a signature for this finding. Run Detekt again (detekt 1.x writes it).")?;
    let setup = setup(settings, root, path.parent().unwrap_or(root))?;
    let version = major(&setup.bin, root)?;
    if version != 1 {
        return Err(format!("Add to Baseline needs detekt 1.x, this is detekt {version}."));
    }
    let baseline = setup.baseline.ok_or(
        "This project has no detekt baseline. Create detekt-baseline.xml first (detekt --create-baseline), or set it in the settings."
            .to_owned(),
    )?;
    if open.unwrap_or_else(|| disk_hash(path)) != known.hash {
        return Err(CHANGED.into());
    }
    let text = std::fs::read_to_string(&baseline).map_err(|e| format!("The baseline cannot be read: {e}"))?;
    let id = format!("{rule}:{}", known.signature);
    let insertion = add_to_baseline(&text, &id)?;
    Ok(Prepared { path: path.to_path_buf(), hash: known.hash, baseline, text, id, insertion })
}

/// Whether `text` lists `id` under CurrentIssues (it is stored escaped).
fn lists(text: &str, id: &str) -> bool {
    read_baseline(text).is_ok_and(|b| b.current.iter().any(|i| i == id))
}

/// Writes the insertion as a workspace edit unless the baseline or the checked file changed since the preview.
async fn write(host: &ide_host::Host, window: &str, p: Prepared) -> IdeResult<()> {
    let (file, source) = (p.baseline.clone(), p.path.clone());
    let (now, source_hash) = host
        .blocking(move || Ok((std::fs::read_to_string(&file).map_err(IdeError::from)?, disk_hash(&source))))
        .await?;
    if now != p.text {
        return Err(IdeError::invalid("The baseline changed since the preview. Nothing was written."));
    }
    if source_hash != p.hash {
        return Err(IdeError::invalid(CHANGED));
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
    let saved = host.blocking(move || Ok(std::fs::read_to_string(file).is_ok_and(|t| lists(&t, &id)))).await?;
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
        let found = dedupe(parse_sarif(json, &base()).unwrap());
        assert_eq!(found.len(), 2, "the duplicate is dropped");
        assert_eq!(found[0].path, base().join("src/My App.kt"));
        assert_eq!(found[0].diag.range, Range::new(Pos::new(2, 4), Pos::new(2, 7)));
        assert_eq!(found[0].diag.code.as_deref(), Some("MagicNumber"));
        assert_eq!(found[0].diag.severity, Severity::Warning);
        let absolute = Path::new("/abs/B.kt");
        assert_eq!(found[1].path, base().join(absolute), "on Windows on the drive of the project");
        assert_eq!(found[1].diag.range, Range::new(Pos::new(9, 0), Pos::new(9, 0)), "a missing end is the start");
        assert_eq!(found[1].diag.severity, Severity::Error);
        assert!(parse_sarif("nope", &base()).is_err());
    }

    fn sarif_at(path: &str, rule: &str, line: u32, col: u32, end: u32) -> String {
        format!(
            r#"{{"ruleId":"detekt.style.{rule}","message":{{"text":"m"}},"locations":[{{"physicalLocation":{{"artifactLocation":{{"uri":"{path}"}},"region":{{"startLine":{line},"startColumn":{col},"endLine":{line},"endColumn":{end}}}}}}}]}}"#
        )
    }

    #[test]
    fn txt_lines_give_the_signature_in_report_order() {
        let root = base();
        // The path has " at " in it; two findings of one rule start at the same place.
        let dir = root.join("look at me");
        let head = |rule: &str| format!("{rule} - [x] msg - 7 at {}:3:5", dir.join("A.kt").display());
        let text = format!(
            "{} - Signature=A.kt$outer\n{} - Signature=A.kt$inner\n{} - Signature=A.kt$other\nnoise\n",
            head("Cascade"),
            head("Cascade"),
            head("Magic")
        );
        let signed = parse_txt(&text);
        assert_eq!(signed.len(), 3);
        let json = format!(
            r#"{{"runs":[{{"results":[{},{},{}]}}]}}"#,
            sarif_at("look%20at%20me/A.kt", "Cascade", 3, 5, 9),
            sarif_at("look%20at%20me/A.kt", "Cascade", 3, 5, 12),
            sarif_at("look%20at%20me/A.kt", "Magic", 3, 5, 6),
        );
        let mut found = parse_sarif(&json, &root).unwrap();
        attach(&mut found, &signed, &root);
        let got: Vec<_> = found.iter().map(|f| f.signature.as_deref()).collect();
        assert_eq!(got, [Some("A.kt$outer"), Some("A.kt$inner"), Some("A.kt$other")]);
    }

    #[test]
    fn only_the_first_location_is_the_finding() {
        let doc = r#"{"runs":[{"results":[{"ruleId":"detekt.style.Dup","message":{"text":"m"},"locations":[
          {"physicalLocation":{"artifactLocation":{"uri":"A.kt"},"region":{"startLine":1,"startColumn":1}}},
          {"physicalLocation":{"artifactLocation":{"uri":"A.kt"},"region":{"startLine":9,"startColumn":1}}}]}]}]}"#;
        assert_eq!(parse_sarif(doc, &base()).unwrap().len(), 1);
    }

    #[test]
    fn a_dropped_duplicate_keeps_its_signature_line() {
        let root = base();
        let head = |col: u32| format!("Magic - [x] m at {}:3:{col}", root.join("A.kt").display());
        let text =
            format!("{h} - Signature=A.kt$one\n{h} - Signature=A.kt$two\n{h} - Signature=A.kt$three\n", h = head(5));
        let json = format!(
            r#"{{"runs":[{{"results":[{},{},{}]}}]}}"#,
            sarif_at("A.kt", "Magic", 3, 5, 6),
            sarif_at("A.kt", "Magic", 3, 5, 6),
            sarif_at("A.kt", "Magic", 3, 5, 9),
        );
        let mut found = parse_sarif(&json, &root).unwrap();
        attach(&mut found, &parse_txt(&text), &root);
        let found = dedupe(found);
        let got: Vec<_> = found.iter().map(|f| f.signature.as_deref()).collect();
        assert_eq!(got, [Some("A.kt$one"), Some("A.kt$three")]);
    }

    #[test]
    fn a_windows_path_matches_the_txt_line() {
        let root = PathBuf::from("C:\\p");
        let json = format!(r#"{{"runs":[{{"results":[{}]}}]}}"#, sarif_at("src/A.kt", "Magic", 3, 5, 6));
        let mut found = parse_sarif(&json, &root).unwrap();
        found[0].path = PathBuf::from("C:\\p\\src/A.kt");
        let line = "Magic - [x] m at C:\\p\\src\\A.kt:3:5 - Signature=A.kt$f";
        attach(&mut found, &parse_txt(line), &root);
        assert_eq!(found[0].signature.as_deref(), Some("A.kt$f"));
    }

    #[cfg(unix)]
    #[test]
    fn detekt_2_gets_the_baseline_because_its_findings_have_no_signatures() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let (bin, log) = (root.join("detekt"), root.join("args.log"));
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 2.0.0-alpha.1; exit 0; fi\necho \"$*\" > {}\nwhile [ $# -gt 0 ]; do case \"$1\" in --report) case \"$2\" in sarif:*) s=${{2#sarif:}};; txt:*) t=${{2#txt:}};; esac; shift 2;; *) shift;; esac; done\necho '{{\"runs\":[{{\"results\":[]}}]}}' > \"$s\"\n: > \"$t\"\n",
            log.display()
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let baseline = root.join("detekt-baseline.xml");
        let setup = Setup { bin, config: None, baseline: Some(baseline.clone()), pinned: false };
        run(&setup, root, root, &CancellationToken::new()).unwrap();
        let args = std::fs::read_to_string(log).unwrap();
        assert!(args.contains(&format!("--baseline {}", baseline.display())), "{args}");
    }

    #[cfg(unix)]
    #[test]
    fn output_is_kept_when_a_descendant_holds_the_pipe() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("detekt");
        std::fs::write(&bin, "#!/bin/sh\necho 'Invalid config: bad.yml' >&2\nsleep 5 &\nexit 3\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = exec(&bin, &[], dir.path(), &CancellationToken::new()).unwrap();
        assert_eq!(failure(&out), "detekt: Invalid config: bad.yml");
    }

    #[test]
    fn a_raw_name_wins_over_the_decoded_one() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a%20b.kt"), "").unwrap();
        assert_eq!(resolve("a%20b.kt", dir.path()), dir.path().join("a%20b.kt"));
        assert_eq!(resolve("c%20d.kt", dir.path()), dir.path().join("c d.kt"));
    }

    fn diag(code: &str, message: &str, source: &str, start: (u32, u32), end: (u32, u32)) -> Diagnostic {
        Diagnostic {
            range: Range::new(Pos::new(start.0, start.1), Pos::new(end.0, end.1)),
            severity: Severity::Warning,
            message: message.into(),
            source: Some(source.into()),
            code: Some(code.into()),
            unnecessary: false,
            deprecated: false,
            server: None,
        }
    }

    #[test]
    fn the_row_picks_its_own_finding() {
        let all = vec![
            diag("ktlint", "k", "ktlint", (1, 0), (1, 3)),
            diag("LongMethod", "long", SOURCE, (1, 0), (1, 3)),
            diag("ReturnCount", "returns", SOURCE, (1, 0), (1, 3)),
            diag("Magic", "magic", SOURCE, (1, 1), (1, 2)),
        ];
        let row = pick(all.clone(), Pos::new(1, 0), Some(("returns", Some("ReturnCount"), None))).unwrap();
        assert_eq!(row.code.as_deref(), Some("ReturnCount"));
        assert!(pick(all.clone(), Pos::new(1, 0), Some(("k", Some("ktlint"), None))).is_none(), "not a detekt row");
        let caret = pick(all.clone(), Pos::new(1, 1), None).unwrap();
        assert_eq!(caret.code.as_deref(), Some("Magic"), "the smallest finding around the caret");
        assert!(pick(all, Pos::new(5, 0), None).is_none());
    }

    #[test]
    fn a_written_id_with_markup_is_found_again() {
        let id = "LongMethod:A.kt$Foo$fun load(ids: List<String>)";
        let out = apply(BASELINE, &add_to_baseline(BASELINE, id).unwrap());
        assert!(lists(&out, id));
        assert!(!lists(BASELINE, id));
    }

    #[test]
    fn a_byte_order_mark_does_not_shift_the_insertion() {
        let text =
            "\u{feff}<SmellBaseline>\n  <ManuallySuppressedIssues/>\n  <CurrentIssues/>\n</SmellBaseline>\n".to_owned();
        let out = apply(&text, &add_to_baseline(&text, "R:\u{e9}").unwrap());
        assert_eq!(
            out,
            "\u{feff}<SmellBaseline>\n  <ManuallySuppressedIssues/>\n  <CurrentIssues>\n    <ID>R:\u{e9}</ID>\n  </CurrentIssues>\n</SmellBaseline>\n"
        );
        assert!(add_to_baseline(&out, "R:\u{e9}").unwrap_err().contains("already"));
    }

    #[test]
    fn a_one_line_section_keeps_what_is_in_it() {
        let text = "<SmellBaseline>\n  <CurrentIssues><!-- keep --></CurrentIssues>\n</SmellBaseline>\n";
        let out = apply(text, &add_to_baseline(text, "R:s").unwrap());
        assert_eq!(
            out,
            "<SmellBaseline>\n  <CurrentIssues><!-- keep -->\n    <ID>R:s</ID>\n  </CurrentIssues>\n</SmellBaseline>\n"
        );
    }

    #[test]
    fn jvm_notices_do_not_hide_the_error() {
        let out = std::process::Output {
            status: exit_status(3),
            stdout: Vec::new(),
            stderr:
                b"WARNING: A terminally deprecated method\nPicked up JAVA_TOOL_OPTIONS: -x\nInvalid config: bad.yml\n"
                    .to_vec(),
        };
        assert_eq!(failure(&out), "detekt: Invalid config: bad.yml");
    }

    #[cfg(unix)]
    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::unix::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code << 8)
    }

    #[cfg(windows)]
    fn exit_status(code: i32) -> std::process::ExitStatus {
        use std::os::windows::process::ExitStatusExt as _;
        std::process::ExitStatus::from_raw(code as u32)
    }

    #[test]
    fn hashes_ignore_line_ends_and_the_bom() {
        assert_eq!(hash("a\r\nb\r\n"), hash("a\nb\n"));
        assert_eq!(hash("\u{feff}a\n"), hash("a\n"));
        assert_ne!(hash("a\n"), hash("b\n"));
    }

    #[cfg(unix)]
    #[test]
    fn a_module_baseline_hides_its_findings_of_a_project_run() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("app/src")).unwrap();
        std::fs::write(
            root.join("app/detekt-baseline.xml"),
            "<SmellBaseline><ManuallySuppressedIssues/><CurrentIssues><ID>Magic:A.kt$f</ID></CurrentIssues></SmellBaseline>",
        )
        .unwrap();
        let bin = root.join("detekt");
        let finding = |file: &str| sarif_at(&format!("app/src/{file}"), "Magic", 1, 1, 2);
        let sarif = format!(r#"{{"runs":[{{"results":[{},{}]}}]}}"#, finding("A.kt"), finding("B.kt"));
        let txt = format!(
            "Magic - [x] m at {r}/app/src/A.kt:1:1 - Signature=A.kt$f\nMagic - [x] m at {r}/app/src/B.kt:1:1 - Signature=B.kt$g\n",
            r = root.display()
        );
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 1.23.6; exit 0; fi\nwhile [ $# -gt 0 ]; do case \"$1\" in --report) case \"$2\" in sarif:*) s=${{2#sarif:}};; txt:*) t=${{2#txt:}};; esac; shift 2;; *) shift;; esac; done\ncat > \"$s\" <<'EOS'\n{sarif}\nEOS\ncat > \"$t\" <<'EOS'\n{txt}\nEOS\nexit 2\n"
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let setup = Setup { bin, config: None, baseline: None, pinned: false };
        let found = run(&setup, root, root, &CancellationToken::new()).unwrap();
        assert_eq!(found.len(), 1, "A.kt is in the module's baseline");
        assert!(found[0].path.ends_with("B.kt"));
        std::fs::write(root.join("app/detekt-baseline.xml"), "<Blacklist/>").unwrap();
        assert!(run(&setup, root, root, &CancellationToken::new()).unwrap_err().message.contains("cannot be used"));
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
