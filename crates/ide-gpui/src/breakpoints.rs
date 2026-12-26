//! Line breakpoints: the list per file, shifting with edits, the JSON file they live in and the push to the host.
//!
//! The editor reads them through [`Breakpoints`] (a global entity, like `Intel`); clicks in its gutter and
//! the Debug window change them here. The host keeps them across sessions but not across restarts, so the
//! file under the config directory is the record; it holds every project's breakpoints, keyed by root.
//! Java exception breakpoints on chosen classes live beside them, in their own file.

mod inline;

use crate::backend::Backend;
use gpui_kit::{AssetSource, Context, EventEmitter, SharedString, Task};
use ide_dap::ExceptionClassBreakpoint;
use ide_host::ops;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The kit's own icons.
pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        gpui_kit::assets::Assets.list(path)
    }
}

/// What the adapter said about a breakpoint of the live session.
#[derive(Clone, Debug, PartialEq)]
pub struct Verified {
    pub ok: bool,
    pub message: Option<String>,
}

/// A breakpoint on a 0-based line.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Bp {
    pub line: u32,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(default)]
    pub condition: Option<String>,
    #[serde(default)]
    pub hit_condition: Option<String>,
    #[serde(default)]
    pub log_message: Option<String>,
    /// The user's note, only shown: the debugger is never sent it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip)]
    pub state: Option<Verified>,
}

fn yes() -> bool {
    true
}

impl Bp {
    pub fn new(line: u32) -> Self {
        Self {
            line,
            enabled: true,
            condition: None,
            hit_condition: None,
            log_message: None,
            description: None,
            state: None,
        }
    }

    fn to_host(&self) -> ide_dap::Breakpoint {
        let text = |t: &Option<String>| t.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
        ide_dap::Breakpoint {
            line: self.line,
            condition: text(&self.condition),
            hit_condition: text(&self.hit_condition),
            log_message: text(&self.log_message),
            enabled: self.enabled,
        }
    }
}

/// A breakpoint on a function by its name (Breakpoints dialog): `main`, `my_crate::parse`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionBp {
    pub name: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    #[serde(skip)]
    pub state: Option<Verified>,
}

/// A watchpoint set from Variables (a DAP data breakpoint): the program stops when the value changes (`write`) or is
/// read (`read`). `data_id` is the adapter's: an address for native code, `Class#field` for java-debug.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Watchpoint {
    pub data_id: String,
    /// What the user watched, as Variables showed it (`p.x`).
    pub label: String,
    pub access: String,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// The debug adapter whose session made `data_id`: only its sessions get it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    #[serde(skip)]
    pub state: Option<Verified>,
}

/// The function breakpoints and watchpoints of a project, stored next to its line breakpoints.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Others {
    pub functions: Vec<FunctionBp>,
    pub watchpoints: Vec<Watchpoint>,
}

impl Others {
    fn is_empty(&self) -> bool {
        self.functions.is_empty() && self.watchpoints.is_empty()
    }

    /// A native watchpoint is an address of one run: only a `Class#field` id means the same in the next session.
    fn keep_stable(&mut self) {
        self.watchpoints.retain(|w| w.data_id.contains('#'));
    }
}

/// The function breakpoints and watchpoints of `root` in the file at `path`.
pub fn load_others(path: &Path, root: &Path) -> Others {
    let all: BTreeMap<String, Others> =
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut others = all.get(root.to_string_lossy().as_ref()).cloned().unwrap_or_default();
    others.keep_stable();
    others
}

fn save_others(path: &Path, root: &Path, others: &Others) -> std::io::Result<()> {
    let mut all: BTreeMap<String, Others> =
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let key = root.to_string_lossy().into_owned();
    let mut others = others.clone();
    others.keep_stable();
    if others.is_empty() {
        all.remove(&key);
    } else {
        all.insert(key, others);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, serde_json::to_vec_pretty(&all)?)?;
    std::fs::rename(temp, path)
}

/// One edit in rows: it replaced `start..old_end` with text that now ends at `new_end` (row, column).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowEdit {
    pub start: (usize, usize),
    pub old_end: (usize, usize),
    pub new_end: (usize, usize),
}

/// Moves the breakpoints of one file with an edit: a breakpoint follows its line, and one whose line is
/// removed or merged into the one above goes away.
pub fn shift(list: &mut Vec<Bp>, edit: RowEdit) {
    shift_by(list, edit, |bp| &mut bp.line);
}

/// `shift` for any list of lines: `at` reaches the row of an entry.
pub fn shift_by<T>(list: &mut Vec<T>, edit: RowEdit, at: impl Fn(&mut T) -> &mut u32) {
    let (start, old_end, new_end) = (edit.start.0 as i64, edit.old_end.0 as i64, edit.new_end.0 as i64);
    if start == old_end && start == new_end {
        return;
    }
    let (removed, added) = (old_end - start, new_end - start);
    // As many lines as before, such as Replace All, which reports the whole text: every line keeps its place.
    if removed == added {
        return;
    }
    let whole_lines = edit.start.1 == 0 && edit.old_end.1 == 0 && removed > 0 && edit.new_end == (edit.start.0, 0);
    let inserted_above = edit.start.1 == 0 && removed == 0 && added > 0;
    list.retain_mut(|bp| {
        let line = i64::from(*at(bp));
        let moved = if whole_lines {
            match line {
                l if l < start => l,
                l if l < old_end => return false,
                l => l - removed,
            }
        } else {
            match line {
                l if l < start => l,
                l if l == start => l + if inserted_above { added } else { 0 },
                l if l <= old_end => return false,
                l => l + added - removed,
            }
        };
        *at(bp) = moved as u32;
        true
    });
    let mut keyed: Vec<(u32, T)> = list.drain(..).map(|mut t| (*at(&mut t), t)).collect();
    keyed.sort_by_key(|k| k.0);
    keyed.dedup_by_key(|k| k.0);
    list.extend(keyed.into_iter().map(|k| k.1));
}

type Files = BTreeMap<PathBuf, Vec<Bp>>;

/// Where each line of `old` is in `new`, a text another program or the host put in its place; none for lines that are
/// gone. As many lines as before with other text (a formatter, a changed value) are the same lines rewritten.
pub fn carried_rows(old: &str, new: &str) -> Vec<Option<u32>> {
    let split = |text| str::lines(text).collect::<Vec<_>>();
    let (a, b) = (split(old), split(new));
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(200);
    let ops = similar::capture_diff_slices_deadline(similar::Algorithm::Myers, &a, &b, Some(deadline));
    let mut out = vec![None; a.len().max(1)];
    for op in ops {
        let (from, to) = (op.old_range(), op.new_range());
        if op.tag() == similar::DiffTag::Equal {
            from.zip(to).for_each(|(i, j)| out[i] = Some(j as u32));
            continue;
        }
        let code = |lines: &[&str], range: std::ops::Range<usize>| -> Vec<usize> {
            range.filter(|i| !lines[*i].trim().is_empty()).collect()
        };
        let (olds, news) = (code(&a, from), code(&b, to));
        if olds.len() == news.len() {
            olds.into_iter().zip(news).for_each(|(i, j)| out[i] = Some(j as u32));
        }
    }
    out
}

/// A breakpoint whose line a reload took away: the debugger doesn't get it, and it is back when the file has the text
/// again it was on a line of.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Lost {
    path: PathBuf,
    bp: Bp,
    /// The length and hash of that text.
    len: usize,
    hash: u64,
}

/// Moves the breakpoints of `path` from the text `old` to `new`, which the user didn't type.
fn carry(files: &mut Files, lost: &mut Vec<Lost>, path: &Path, old: &str, new: &str) {
    let Some(list) = files.get_mut(path) else { return };
    let rows = carried_rows(old, new);
    let mut kept: Vec<Bp> = Vec::with_capacity(list.len());
    for bp in list.drain(..) {
        match rows.get(bp.line as usize).copied().flatten().filter(|row| kept.iter().all(|b| b.line != *row)) {
            Some(line) => kept.push(Bp { line, ..bp }),
            None => lost.push(Lost {
                path: path.to_path_buf(),
                bp: Bp { state: None, ..bp },
                len: old.len(),
                hash: crate::recovery::hash(old),
            }),
        }
    }
    kept.sort_by_key(|b| b.line);
    *list = kept;
}

/// Puts back the breakpoints lost from `path` that were on a line of `text`, unless another one is there now.
fn bring_back(files: &mut Files, lost: &mut Vec<Lost>, path: &Path, text: &str) -> bool {
    if !lost.iter().any(|l| l.path == path && l.len == text.len()) {
        return false;
    }
    let hash = crate::recovery::hash(text);
    let list = files.entry(path.to_path_buf()).or_default();
    let before = list.len();
    lost.retain(|l| {
        let back = l.path == path && l.hash == hash && list.iter().all(|b| b.line != l.bp.line);
        if back {
            list.push(l.bp.clone());
        }
        !back
    });
    list.sort_by_key(|b| b.line);
    list.len() != before
}

/// The breakpoints of `root` in the file at `path`; a missing or broken file has none.
pub fn load(path: &Path, root: &Path) -> Files {
    let all: BTreeMap<String, Files> =
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let mut files = all.get(root.to_string_lossy().as_ref()).cloned().unwrap_or_default();
    files.retain(|_, list| !list.is_empty());
    files
}

/// Stores `files` as the breakpoints of `root`, leaving the other projects' alone.
pub fn save(path: &Path, root: &Path, files: &Files) -> std::io::Result<()> {
    let mut all: BTreeMap<String, Files> =
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let key = root.to_string_lossy().into_owned();
    let files: Files = files.iter().filter(|(_, l)| !l.is_empty()).map(|(p, l)| (p.clone(), l.clone())).collect();
    if files.is_empty() {
        all.remove(&key);
    } else {
        all.insert(key, files);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, serde_json::to_vec_pretty(&all)?)?;
    std::fs::rename(temp, path)
}

/// A per-project list in the file at `path` (`{ root: [...] }`); a missing or broken file has none.
fn load_list<T: serde::de::DeserializeOwned>(path: &Path, root: &Path) -> Vec<T> {
    let mut all: BTreeMap<String, Vec<T>> =
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    all.remove(root.to_string_lossy().as_ref()).unwrap_or_default()
}

fn save_list<T: serde::Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    root: &Path,
    list: &[T],
) -> std::io::Result<()> {
    let mut all: BTreeMap<String, serde_json::Value> =
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    let key = root.to_string_lossy().into_owned();
    if list.is_empty() {
        all.remove(&key);
    } else {
        all.insert(key, serde_json::to_value(list)?);
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, serde_json::to_vec_pretty(&all)?)?;
    std::fs::rename(temp, path)
}

/// IntelliJ's class filter field: patterns split by spaces, commas or semicolons, `-` before an excluded one.
pub fn parse_class_filters(text: &str) -> (Vec<String>, Vec<String>) {
    let (mut include, mut exclude) = (Vec::new(), Vec::new());
    for token in text.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|t| !t.is_empty()) {
        match token.strip_prefix('-') {
            Some("") => {}
            Some(excluded) => exclude.push(excluded.to_owned()),
            None => include.push(token.to_owned()),
        }
    }
    (include, exclude)
}

/// The filter field text of a breakpoint's patterns.
pub fn class_filters_text(b: &ExceptionClassBreakpoint) -> String {
    b.class_filters
        .iter()
        .cloned()
        .chain(b.class_exclusion_filters.iter().map(|p| format!("-{p}")))
        .collect::<Vec<_>>()
        .join(" ")
}

pub use inline::{InlineChanged, InlineWatch};

pub struct Changed;

impl EventEmitter<Changed> for Breakpoints {}

pub struct Breakpoints {
    backend: Backend,
    store: PathBuf,
    others_store: PathBuf,
    others: Others,
    root: Option<PathBuf>,
    trusted: bool,
    files: Files,
    lost: Vec<Lost>,
    lost_store: PathBuf,
    inline: Vec<InlineWatch>,
    inline_store: PathBuf,
    /// Files whose list the host has not been given yet.
    dirty: BTreeSet<PathBuf>,
    /// The host holds files this window no longer lists, or none of this project's: replace its whole list first.
    replace: bool,
    flusher: Option<Task<()>>,
    live: bool,
    /// Muted breakpoints stay listed but the host is given none.
    muted: bool,
    /// Java exception breakpoints on chosen classes, kept in their own file.
    exceptions: Vec<ExceptionClassBreakpoint>,
    exception_store: PathBuf,
    /// Called once the host has every edit made so far.
    flushed: Vec<Flushed>,
    /// Lists the host refused during this flush, by file (empty for the whole replacement), with why.
    refused: BTreeMap<PathBuf, String>,
    /// An exception breakpoint list is on its way to the host; `exceptions_again`: send the
    /// current one when it arrives, so that an older list never lands after a newer one.
    exceptions_sending: bool,
    exceptions_again: bool,
    /// The same for the function breakpoints and watchpoints.
    others_sending: bool,
    others_again: bool,
}

/// Called once the host has the breakpoints.
/// Told whether the host took every edit: `Err` names the lists it refused.
type Flushed = Box<dyn FnOnce(Result<(), String>, &mut gpui_kit::App)>;

impl Breakpoints {
    pub fn new(backend: Backend) -> Self {
        Breakpoints {
            store: backend.project_store().join("breakpoints.json"),
            exception_store: backend.project_store().join("exception-breakpoints.json"),
            exceptions: Vec::new(),
            others_store: backend.project_store().join("watchpoints.json"),
            others: Others::default(),
            lost_store: backend.project_store().join("lost-breakpoints.json"),
            inline: Vec::new(),
            inline_store: backend.project_store().join("inline-watches.json"),
            backend,
            root: None,
            trusted: false,
            files: Files::new(),
            lost: Vec::new(),
            dirty: BTreeSet::new(),
            replace: false,
            flusher: None,
            live: false,
            muted: false,
            flushed: Vec::new(),
            refused: BTreeMap::new(),
            exceptions_sending: false,
            exceptions_again: false,
            others_sending: false,
            others_again: false,
        }
    }

    /// Switches to a project (and its trust): loads its breakpoints and gives them to the host.
    pub fn set_project(&mut self, root: Option<PathBuf>, trusted: bool, cx: &mut Context<Self>) {
        let sync = self.root != root || (trusted && !self.trusted);
        if self.root != root {
            self.files = root.as_deref().map(|r| load(&self.store, r)).unwrap_or_default();
            self.lost = root.as_deref().map(|r| load_list(&self.lost_store, r)).unwrap_or_default();
            self.inline = root.as_deref().map(|r| load_list(&self.inline_store, r)).unwrap_or_default();
            self.exceptions = root.as_deref().map(|r| load_list(&self.exception_store, r)).unwrap_or_default();
            self.others = root.as_deref().map(|r| load_others(&self.others_store, r)).unwrap_or_default();
            self.root = root;
            self.replace = true;
        } else if trusted && !self.trusted {
            self.replace = true;
        }
        self.trusted = trusted;
        if self.replace {
            self.dirty = self.files.keys().cloned().collect();
            self.flush(cx);
            self.send_others(cx);
        }
        if sync {
            self.send_exceptions(cx);
        }
        cx.notify();
    }

    /// The Java exception breakpoints on chosen classes.
    pub fn exceptions(&self) -> &[ExceptionClassBreakpoint] {
        &self.exceptions
    }

    /// Adds a breakpoint on `class_name` (and its subclasses), caught and uncaught, thrown from
    /// classes matching `filters` (`com.acme.*`; `-` before one excludes it). Returns its id.
    pub fn add_exception(&mut self, class_name: &str, filters: &str, cx: &mut Context<Self>) -> String {
        let id = format!(
            "exc-{}",
            self.exceptions.iter().map(|b| b.id.trim_start_matches("exc-").parse().unwrap_or(0)).max().unwrap_or(0u64)
                + 1
        );
        let (include, exclude) = parse_class_filters(filters);
        self.exceptions.push(ExceptionClassBreakpoint {
            id: id.clone(),
            class_name: class_name.trim().to_owned(),
            caught: true,
            uncaught: true,
            enabled: true,
            class_filters: include,
            class_exclusion_filters: exclude,
        });
        self.exceptions_changed(cx);
        id
    }

    pub fn update_exception(
        &mut self,
        id: &str,
        f: impl FnOnce(&mut ExceptionClassBreakpoint),
        cx: &mut Context<Self>,
    ) {
        if let Some(b) = self.exceptions.iter_mut().find(|b| b.id == id) {
            f(b);
            self.exceptions_changed(cx);
        }
    }

    pub fn remove_exception(&mut self, id: &str, cx: &mut Context<Self>) {
        self.exceptions.retain(|b| b.id != id);
        self.exceptions_changed(cx);
    }

    fn exceptions_changed(&mut self, cx: &mut Context<Self>) {
        if let Some(root) = &self.root
            && let Err(e) = save_list(&self.exception_store, root, &self.exceptions)
        {
            tracing::warn!("exception breakpoints not saved: {e}");
        }
        self.send_exceptions(cx);
        cx.emit(Changed);
        cx.notify();
    }

    /// Gives the host the list (muted: all disabled); it arms it in every JVM session, and in later ones.
    fn send_exceptions(&mut self, cx: &mut Context<Self>) {
        if !self.trusted || self.root.is_none() {
            return;
        }
        if self.exceptions_sending {
            self.exceptions_again = true;
            return;
        }
        self.exceptions_sending = true;
        let muted = self.muted;
        let list: Vec<_> = self
            .exceptions
            .iter()
            .filter(|b| !b.class_name.is_empty())
            .map(|b| ExceptionClassBreakpoint { enabled: b.enabled && !muted, ..b.clone() })
            .collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::debug::debug_set_exception_class_breakpoints(&host, &w, list).await
        });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                tracing::warn!("exception breakpoints not sent: {e}");
            }
            this.update(cx, |this, cx| {
                this.exceptions_sending = false;
                if std::mem::take(&mut this.exceptions_again) {
                    this.send_exceptions(cx);
                }
                this.settle(cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn in_file(&self, path: &Path) -> &[Bp] {
        self.files.get(path).map_or(&[], Vec::as_slice)
    }

    pub fn all(&self) -> impl Iterator<Item = (&Path, &Bp)> {
        self.files.iter().flat_map(|(p, l)| l.iter().map(move |b| (p.as_path(), b)))
    }

    /// What the host gets when a session starts.
    pub fn for_host(&self) -> BTreeMap<PathBuf, Vec<ide_dap::Breakpoint>> {
        if self.muted {
            return BTreeMap::new();
        }
        self.files.iter().map(|(p, l)| (p.clone(), l.iter().map(Bp::to_host).collect())).collect()
    }

    /// Whether a live session is judging them; without one, no breakpoint is shown as unverified.
    pub fn set_live(&mut self, live: bool, cx: &mut Context<Self>) {
        if self.live != live {
            self.live = live;
            if !live {
                self.files.values_mut().flatten().for_each(|b| b.state = None);
                self.others.functions.iter_mut().for_each(|f| f.state = None);
                self.others.watchpoints.iter_mut().for_each(|w| w.state = None);
                self.others.keep_stable();
            }
            cx.notify();
        }
    }

    pub fn is_muted(&self) -> bool {
        self.muted
    }

    pub fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        if self.muted != muted {
            self.muted = muted;
            self.replace = true;
            self.dirty = self.files.keys().cloned().collect();
            self.flush(cx);
            self.send_exceptions(cx);
            self.send_others(cx);
            cx.notify();
        }
    }

    pub fn is_live(&self) -> bool {
        self.live
    }

    pub fn toggle(&mut self, path: &Path, line: u32, cx: &mut Context<Self>) {
        let list = self.files.entry(path.to_path_buf()).or_default();
        match list.iter().position(|b| b.line == line) {
            Some(i) => {
                list.remove(i);
            }
            None => {
                list.push(Bp::new(line));
                list.sort_by_key(|b| b.line);
            }
        }
        self.changed(path, cx);
    }

    pub fn update(&mut self, path: &Path, line: u32, f: impl FnOnce(&mut Bp), cx: &mut Context<Self>) {
        if let Some(bp) = self.files.get_mut(path).and_then(|l| l.iter_mut().find(|b| b.line == line)) {
            let before = bp.to_host();
            f(bp);
            // Sending a breakpoint again may restart its hit count.
            if bp.to_host() == before {
                self.store();
                cx.emit(Changed);
                return cx.notify();
            }
            self.changed(path, cx);
        }
    }

    /// Sets the breakpoint at `bp.line` of `path` (an MCP client's edit), replacing one already there.
    pub fn put(&mut self, path: &Path, mut bp: Bp, cx: &mut Context<Self>) {
        let list = self.files.entry(path.to_path_buf()).or_default();
        if bp.description.is_none() {
            bp.description = list.iter().find(|b| b.line == bp.line).and_then(|b| b.description.clone());
        }
        list.retain(|b| b.line != bp.line);
        list.push(bp);
        list.sort_by_key(|b| b.line);
        self.changed(path, cx);
    }

    /// Removes the breakpoints of `path`, or every breakpoint.
    pub fn clear(&mut self, path: Option<&Path>, cx: &mut Context<Self>) {
        let lost = self.lost.len();
        self.lost.retain(|l| path.is_some_and(|p| p != l.path));
        self.save_lost(self.lost.len() != lost);
        let paths: Vec<PathBuf> = match path {
            Some(path) => self.files.contains_key(path).then(|| path.to_path_buf()).into_iter().collect(),
            None => self.files.keys().cloned().collect(),
        };
        for path in paths {
            if let Some(list) = self.files.get_mut(&path) {
                list.clear();
            }
            self.changed(&path, cx);
        }
    }

    /// Calls `then` once the host has been given every edit made so far, with an error when it refused one.
    pub fn when_flushed(
        &mut self,
        then: impl FnOnce(Result<(), String>, &mut gpui_kit::App) + 'static,
        cx: &mut Context<Self>,
    ) {
        let sent = self.dirty.is_empty() && !self.replace && !self.exceptions_sending && !self.others_sending;
        if self.flusher.is_none() && (sent || !self.trusted || self.root.is_none()) {
            return then(Ok(()), cx);
        }
        self.flushed.push(Box::new(then));
        self.flush(cx);
    }

    /// Calls what waits in `flushed` once nothing is on its way to the host any more.
    fn settle(&mut self, cx: &mut Context<Self>) {
        if self.flusher.is_some() || self.exceptions_sending || self.others_sending {
            return;
        }
        let refused = std::mem::take(&mut self.refused);
        let result = match refused.into_values().next() {
            None => Ok(()),
            Some(why) => Err(format!("Breakpoints were not sent to the debugger: {why}")),
        };
        for then in std::mem::take(&mut self.flushed) {
            then(result.clone(), cx);
        }
    }

    pub fn remove(&mut self, path: &Path, line: u32, cx: &mut Context<Self>) {
        if let Some(list) = self.files.get_mut(path) {
            list.retain(|b| b.line != line);
            self.changed(path, cx);
        }
    }

    pub fn shift(&mut self, path: &Path, edit: RowEdit, cx: &mut Context<Self>) {
        self.shift_inline(path, edit, cx);
        let Some(list) = self.files.get_mut(path) else { return };
        let before: Vec<u32> = list.iter().map(|b| b.line).collect();
        shift(list, edit);
        if list.iter().map(|b| b.line).ne(before) {
            self.changed(path, cx);
        }
    }

    /// The text of `path` became `new` without the user typing (a reload from disk, a host's edit).
    pub fn replaced(&mut self, path: &Path, old: &str, new: &str, cx: &mut Context<Self>) {
        self.replace_inline(path, old, new, cx);
        let lines = |t: &Self| t.in_file(path).iter().map(|b| b.line).collect::<Vec<_>>();
        let (before, lost) = (lines(self), self.lost.len());
        carry(&mut self.files, &mut self.lost, path, old, new);
        let back = bring_back(&mut self.files, &mut self.lost, path, new);
        self.save_lost(back || self.lost.len() != lost);
        if lines(self) != before {
            self.changed(path, cx);
        }
    }

    /// Whether [`Self::text_is`] has anything to do for `path`.
    pub fn has_lost(&self, path: &Path, len: usize) -> bool {
        self.lost.iter().any(|l| l.path == path && l.len == len)
    }

    /// `path` has the text `text`: the breakpoints it lost from that text are back.
    pub fn text_is(&mut self, path: &Path, text: &str, cx: &mut Context<Self>) {
        if bring_back(&mut self.files, &mut self.lost, path, text) {
            self.save_lost(true);
            self.changed(path, cx);
        }
    }

    fn save_lost(&self, changed: bool) {
        if let Some(root) = self.root.as_ref().filter(|_| changed)
            && let Err(e) = save_list(&self.lost_store, root, &self.lost)
        {
            tracing::warn!("breakpoints without a line not saved: {e}");
        }
    }

    fn changed(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.files.get(path).is_some_and(Vec::is_empty) {
            self.files.remove(path);
            // The host needs the empty list to drop the file.
            self.dirty.insert(path.to_path_buf());
        } else {
            self.files.get_mut(path).into_iter().flatten().for_each(|b| b.state = None);
            self.dirty.insert(path.to_path_buf());
        }
        self.store();
        self.flush(cx);
        cx.emit(Changed);
        cx.notify();
    }

    fn store(&self) {
        if let Some(root) = &self.root
            && let Err(e) = save(&self.store, root, &self.files)
        {
            tracing::warn!("breakpoints not saved: {e}");
        }
    }

    /// Sends what is dirty, one file at a time; an edit that comes in meanwhile is sent after.
    fn flush(&mut self, cx: &mut Context<Self>) {
        if self.flusher.is_some() || !self.trusted || self.root.is_none() {
            return;
        }
        self.flusher = Some(cx.spawn(async move |this, cx| {
            loop {
                let Ok(next) = this.update(cx, |t, cx| t.next_call(cx)) else { return };
                let Some((path, sent, task)) = next else { break };
                let result = task.await;
                this.update(cx, |t, cx| t.sent(path, sent, result, cx)).ok();
            }
            this.update(cx, |t, cx| {
                t.flusher = None;
                t.settle(cx);
            })
            .ok();
        }));
    }

    #[allow(clippy::type_complexity)]
    fn next_call(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(PathBuf, Vec<u32>, Task<ide_core::IdeResult<Vec<ide_dap::BreakpointState>>>)> {
        if std::mem::take(&mut self.replace) {
            let files = self.for_host();
            let task = self.backend.call_trusted(cx, move |host, w| async move {
                ops::debug::debug_replace_breakpoints(&host, &w, files).await.map(|()| Vec::new())
            });
            return Some((PathBuf::new(), Vec::new(), task));
        }
        let path = self.dirty.pop_first()?;
        let list = self.in_file(&path);
        let sent = list.iter().map(|b| b.line).collect();
        let list: Vec<_> = if self.muted { Vec::new() } else { list.iter().map(Bp::to_host).collect() };
        let at = path.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::debug::debug_set_breakpoints(&host, &w, at, list).await
        });
        Some((path, sent, task))
    }

    fn sent(
        &mut self,
        path: PathBuf,
        lines: Vec<u32>,
        result: ide_core::IdeResult<Vec<ide_dap::BreakpointState>>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(states) => {
                self.refused.remove(&path);
                if !path.as_os_str().is_empty() {
                    self.apply_states(&path, &lines, &states, cx);
                }
            }
            Err(e) => {
                tracing::warn!("breakpoints not sent: {e}");
                self.refused.insert(path, e.message);
            }
        }
    }

    /// States come back in the order the list was sent; they are dropped when the list moved on since.
    fn apply_states(
        &mut self,
        path: &Path,
        lines: &[u32],
        states: &[ide_dap::BreakpointState],
        cx: &mut Context<Self>,
    ) {
        let Some(list) = self.files.get_mut(path) else { return };
        if list.iter().map(|b| b.line).ne(lines.iter().copied()) {
            return;
        }
        for (bp, state) in list.iter_mut().zip(states) {
            bp.state = Some(Verified { ok: state.verified, message: state.message.clone() });
        }
        cx.notify();
    }

    pub fn functions(&self) -> &[FunctionBp] {
        &self.others.functions
    }

    pub fn watchpoints(&self) -> &[Watchpoint] {
        &self.others.watchpoints
    }

    /// Adds a breakpoint on the function `name`, unless there is one.
    pub fn add_function(&mut self, name: &str, cx: &mut Context<Self>) {
        let name = name.trim();
        if name.is_empty() || self.others.functions.iter().any(|f| f.name == name) {
            return;
        }
        self.others.functions.push(FunctionBp { name: name.to_owned(), enabled: true, state: None });
        self.others_changed(cx);
    }

    /// Adds a watchpoint, or gives the one on the same data the new access.
    pub fn add_watchpoint(
        &mut self,
        data_id: String,
        label: String,
        access: &str,
        adapter: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        let list = &mut self.others.watchpoints;
        let adapter = adapter.map(str::to_owned);
        match list.iter_mut().find(|w| w.data_id == data_id) {
            Some(w) => (w.access, w.enabled, w.adapter) = (access.to_owned(), true, adapter),
            None => {
                list.push(Watchpoint { data_id, label, access: access.to_owned(), enabled: true, adapter, state: None })
            }
        }
        self.others_changed(cx);
    }

    /// Adds a watchpoint on writes of the field, or removes the one it has (`Toggle Field Watchpoint` on a JVM field).
    pub fn toggle_watchpoint(&mut self, data_id: String, label: String, cx: &mut Context<Self>) {
        match self.others.watchpoints.iter().position(|w| w.data_id == data_id) {
            Some(at) => self.remove_watchpoint(at, cx),
            None => self.add_watchpoint(data_id, label, "write", Some(crate::javadebug::JAVA_ADAPTER), cx),
        }
    }

    pub fn set_function_enabled(&mut self, index: usize, on: bool, cx: &mut Context<Self>) {
        if let Some(f) = self.others.functions.get_mut(index) {
            f.enabled = on;
            self.others_changed(cx);
        }
    }

    pub fn set_watchpoint_enabled(&mut self, index: usize, on: bool, cx: &mut Context<Self>) {
        if let Some(w) = self.others.watchpoints.get_mut(index) {
            w.enabled = on;
            self.others_changed(cx);
        }
    }

    pub fn remove_function(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.others.functions.len() {
            self.others.functions.remove(index);
            self.others_changed(cx);
        }
    }

    pub fn remove_watchpoint(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.others.watchpoints.len() {
            self.others.watchpoints.remove(index);
            self.others_changed(cx);
        }
    }

    fn others_changed(&mut self, cx: &mut Context<Self>) {
        self.others.functions.iter_mut().for_each(|f| f.state = None);
        self.others.watchpoints.iter_mut().for_each(|w| w.state = None);
        if let Some(root) = &self.root
            && let Err(e) = save_others(&self.others_store, root, &self.others)
        {
            tracing::warn!("watchpoints not saved: {e}");
        }
        self.send_others(cx);
        cx.emit(Changed);
        cx.notify();
    }

    /// Gives the host this window's function breakpoints and watchpoints (none while muted); the states that come
    /// back are kept while the lists are still the ones sent.
    /// At a stop the session is configured: asks its adapter about the function breakpoints and watchpoints it has not
    /// answered for yet (a session that starts is told about them before it can answer).
    pub fn verify_others(&mut self, cx: &mut Context<Self>) {
        let unanswered = self.others.functions.iter().any(|f| f.state.is_none())
            || self.others.watchpoints.iter().any(|w| w.state.is_none());
        if self.live && !self.muted && unanswered {
            self.send_others(cx);
        }
    }

    fn send_others(&mut self, cx: &mut Context<Self>) {
        if !self.trusted || self.root.is_none() {
            return;
        }
        if self.others_sending {
            self.others_again = true;
            return;
        }
        self.others_sending = true;
        let sent = self.others.clone();
        let (functions, data) = if self.muted {
            (Vec::new(), Vec::new())
        } else {
            let functions = sent
                .functions
                .iter()
                .map(|f| ide_dap::FunctionBreakpoint {
                    name: f.name.clone(),
                    condition: None,
                    hit_condition: None,
                    enabled: f.enabled,
                })
                .collect();
            let data = sent
                .watchpoints
                .iter()
                .map(|w| ide_dap::DataBreakpoint {
                    data_id: w.data_id.clone(),
                    access_type: Some(w.access.clone()),
                    condition: None,
                    hit_condition: None,
                    enabled: w.enabled,
                    adapter: w.adapter.clone(),
                })
                .collect();
            (functions, data)
        };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let functions = ops::debug::debug_set_function_breakpoints(&host, &w, functions).await?;
            let data = ops::debug::debug_set_data_breakpoints(&host, &w, data).await?;
            Ok((functions, data))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.others_sending = false;
                match result {
                    Ok((functions, data)) if this.others == sent && !this.muted => {
                        let verified =
                            |s: &ide_dap::BreakpointState| Verified { ok: s.verified, message: s.message.clone() };
                        for (f, s) in this.others.functions.iter_mut().zip(&functions) {
                            f.state = this.live.then(|| verified(s));
                        }
                        for (w, s) in this.others.watchpoints.iter_mut().zip(&data) {
                            w.state = this.live.then(|| verified(s));
                        }
                        cx.notify();
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("function breakpoints and watchpoints not sent: {e}"),
                }
                if std::mem::take(&mut this.others_again) {
                    this.send_others(cx);
                }
                this.settle(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The host re-judged a file (`BreakpointsChanged`).
    pub fn refresh_states(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let at = path.clone();
        let task =
            self.backend.call_trusted(cx, move |host, _| async move { ops::debug::debug_breakpoint_states(&host, at) });
        let lines: Vec<u32> = self.in_file(&path).iter().map(|b| b.line).collect();
        cx.spawn(async move |this, cx| {
            if let Ok(states) = task.await {
                this.update(cx, |t, cx| t.apply_states(&path, &lines, &states, cx)).ok();
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_field_watchpoints_outlive_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("watchpoints.json");
        let watch = |id: &str| Watchpoint {
            data_id: id.into(),
            label: "x".into(),
            access: "write".into(),
            enabled: true,
            adapter: None,
            state: None,
        };
        let others = Others { functions: vec![], watchpoints: vec![watch("0x7fffffffd9cc/4"), watch("a.B#f")] };
        save_others(&file, Path::new("/p"), &others).unwrap();
        assert_eq!(load_others(&file, Path::new("/p")).watchpoints, vec![watch("a.B#f")]);
    }

    #[test]
    fn class_filters_split_like_intellij_and_lists_are_kept_per_project() {
        let (include, exclude) = parse_class_filters("com.acme.*, *Test;-com.acme.gen.* -");
        assert_eq!(
            (include, exclude),
            (vec!["com.acme.*".to_owned(), "*Test".to_owned()], vec!["com.acme.gen.*".to_owned()])
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config/exception-breakpoints.json");
        let npe = ExceptionClassBreakpoint {
            id: "exc-1".into(),
            class_name: "java.lang.NullPointerException".into(),
            caught: false,
            uncaught: true,
            enabled: true,
            class_filters: vec!["com.acme.*".into()],
            class_exclusion_filters: vec!["com.acme.gen.*".into()],
        };
        assert_eq!(class_filters_text(&npe), "com.acme.* -com.acme.gen.*");
        save_list(&file, Path::new("/p/a"), std::slice::from_ref(&npe)).unwrap();
        save_list::<ExceptionClassBreakpoint>(&file, Path::new("/p/b"), &[]).unwrap();
        assert_eq!(load_list::<ExceptionClassBreakpoint>(&file, Path::new("/p/a")), vec![npe]);
        assert!(load_list::<ExceptionClassBreakpoint>(&file, Path::new("/p/b")).is_empty());
        std::fs::write(&file, "not json").unwrap();
        assert!(load_list::<ExceptionClassBreakpoint>(&file, Path::new("/p/a")).is_empty());
    }

    fn at(lines: &[u32]) -> Vec<Bp> {
        lines.iter().map(|l| Bp::new(*l)).collect()
    }

    fn lines(list: &[Bp]) -> Vec<u32> {
        list.iter().map(|b| b.line).collect()
    }

    fn edit(start: (usize, usize), old_end: (usize, usize), new_end: (usize, usize)) -> RowEdit {
        RowEdit { start, old_end, new_end }
    }

    fn shifted(list: &[u32], e: RowEdit) -> Vec<u32> {
        let mut list = at(list);
        shift(&mut list, e);
        lines(&list)
    }

    #[test]
    fn typing_on_a_line_moves_nothing() {
        assert_eq!(shifted(&[1, 5], edit((3, 2), (3, 2), (3, 6))), [1, 5]);
    }

    #[test]
    fn a_line_break_inside_a_line_moves_the_lines_below() {
        assert_eq!(shifted(&[1, 3, 5], edit((3, 4), (3, 4), (4, 0))), [1, 3, 6]);
    }

    #[test]
    fn a_line_break_at_the_start_of_a_line_takes_its_breakpoint_along() {
        assert_eq!(shifted(&[3, 5], edit((3, 0), (3, 0), (4, 0))), [4, 6]);
    }

    #[test]
    fn deleting_whole_lines_removes_their_breakpoints() {
        assert_eq!(shifted(&[1, 3, 4, 7], edit((3, 0), (5, 0), (3, 0))), [1, 5]);
    }

    #[test]
    fn joining_lines_drops_the_breakpoint_of_the_absorbed_one() {
        assert_eq!(shifted(&[3, 4, 6], edit((3, 5), (4, 0), (3, 5))), [3, 5]);
    }

    #[test]
    fn a_paste_over_several_lines_moves_the_rest() {
        assert_eq!(shifted(&[0, 9], edit((2, 1), (4, 3), (3, 2))), [0, 8]);
    }

    #[test]
    fn replacing_the_text_by_as_many_lines_moves_nothing() {
        assert_eq!(shifted(&[1, 3, 7], edit((0, 0), (9, 0), (9, 0))), [1, 3, 7]);
    }

    #[test]
    fn breakpoints_follow_their_lines_through_a_reload() {
        let rows = |old: &str, new: &str| carried_rows(old, new);
        assert_eq!(rows("a\nb\nc", "x\na\nc"), [Some(1), None, Some(2)]);
        // Rewritten in place, and a text replaced as a whole that keeps its lines.
        assert_eq!(rows("a\n  b(1)\nc", "a\n    b(2)\nc"), [Some(0), Some(1), Some(2)]);
        assert_eq!(rows("l1()\nl2()\nl3()", "l2()"), [None, Some(0), None]);
        assert_eq!(rows("a\r\nb\r\n", "a\nb\n"), [Some(0), Some(1)]);
    }

    #[test]
    fn a_breakpoint_whose_line_a_reload_took_is_back_with_the_text() {
        let path = Path::new("/p/a.rs");
        let (full, short) = ("one\ntwo\nthree\nfour\n", "one\nfour\n");
        let mut two = Bp::new(1);
        two.condition = Some("x > 1".into());
        let mut files = Files::from([(path.to_path_buf(), vec![two.clone(), Bp::new(3)])]);
        let mut lost = Vec::new();
        carry(&mut files, &mut lost, path, full, short);
        // It doesn't stop on the line that took the place of its own.
        assert_eq!(files[path], [Bp::new(1)]);
        assert!(!bring_back(&mut files, &mut lost, path, short));
        carry(&mut files, &mut lost, path, short, full);
        assert!(bring_back(&mut files, &mut lost, path, full));
        assert_eq!((files[path].clone(), lost.len()), (vec![two, Bp::new(3)], 0));
    }

    #[test]
    fn a_lost_breakpoint_waits_while_another_is_on_its_line() {
        let path = Path::new("/p/a.rs");
        let mut files = Files::from([(path.to_path_buf(), vec![Bp::new(1)])]);
        let mut lost = Vec::new();
        carry(&mut files, &mut lost, path, "a\nb\n", "a\n");
        files.get_mut(path).unwrap().push(Bp::new(1));
        assert!(!bring_back(&mut files, &mut lost, path, "a\nb\n"));
        assert_eq!(lost.len(), 1);
    }

    #[test]
    fn colliding_lines_keep_one() {
        let mut list = at(&[3, 4]);
        shift(&mut list, edit((2, 0), (4, 0), (2, 0)));
        assert_eq!(lines(&list), [2]);
    }

    #[test]
    fn breakpoints_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config/breakpoints.json");
        let (a, b) = (Path::new("/proj/a"), Path::new("/proj/b"));
        let mut files = Files::new();
        let mut bp = Bp::new(4);
        bp.condition = Some("i == 2".into());
        bp.hit_condition = Some("3".into());
        bp.log_message = Some("hit {i}".into());
        bp.description = Some("the third order".into());
        bp.enabled = false;
        bp.state = Some(Verified { ok: false, message: Some("not yet".into()) });
        files.insert(PathBuf::from("/proj/src/main.rs"), vec![bp.clone(), Bp::new(9)]);
        save(&file, a, &files).unwrap();
        save(&file, b, &Files::new()).unwrap();
        let loaded = load(&file, a);
        bp.state = None;
        assert_eq!(loaded[Path::new("/proj/src/main.rs")], [bp, Bp::new(9)]);
        assert!(load(&file, b).is_empty());
        save(&file, a, &Files::new()).unwrap();
        assert!(load(&file, a).is_empty());
        std::fs::write(&file, "not json").unwrap();
        assert!(load(&file, a).is_empty());
    }

    #[test]
    fn a_save_keeps_other_projects() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("breakpoints.json");
        let files = Files::from([(PathBuf::from("/x/a.rs"), at(&[1]))]);
        save(&file, Path::new("/x"), &files).unwrap();
        save(&file, Path::new("/y"), &Files::from([(PathBuf::from("/y/b.rs"), at(&[2]))])).unwrap();
        assert_eq!(lines(&load(&file, Path::new("/x"))[Path::new("/x/a.rs")]), [1]);
        assert_eq!(lines(&load(&file, Path::new("/y"))[Path::new("/y/b.rs")]), [2]);
    }

    #[test]
    fn the_host_gets_trimmed_text_and_no_empty_conditions() {
        let mut bp = Bp::new(2);
        bp.condition = Some("  ".into());
        bp.hit_condition = Some(" 3 ".into());
        let host = bp.to_host();
        assert_eq!((host.condition, host.hit_condition, host.enabled), (None, Some("3".into()), true));
    }
}
