//! JVM sessions in the Debug window: the Memory tab (loaded classes with their instance counts and the change since the
//! previous load, the live instances of a class while the program is paused) and the Thread Dump tab.

use super::{DebugPanel, DebugTab, Debugger};
use crate::ctxpop::{self, Row};
use crate::icons;
use crate::theme;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Input;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DebugSessionId, Pos};
use ide_dap::{
    JvmClassRow, JvmFieldsResult, JvmInspectUnavailable, JvmInstancesResult, JvmMemoryResult, JvmMemorySource,
    JvmMemoryUnavailable, JvmObjectRef, JvmThreadsResult, JvmThreadsUnavailable, VirtualThreadsNote,
};
use ide_host::ops;
use ide_jvm_inspect::{JvmField, JvmValue, ObjectId};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Instances listed for a class; the host allows up to 1000.
const INSTANCES: u32 = 100;
const SHOW_INSTANCES: usize = 1;
const JUMP_TO_SOURCE: usize = 2;

/// The Memory tab of the active session.
#[derive(Default)]
pub struct Memory {
    session: Option<DebugSessionId>,
    result: Option<JvmMemoryResult>,
    error: Option<String>,
    loading: bool,
    /// Counts the class loads: only the newest one's answer is shown.
    load: u64,
    /// The tab is on screen: each stop loads the classes again.
    pub(super) visible: bool,
    pub(super) selected: Option<String>,
    instances: Option<Instances>,
    pub(super) menu: Option<Point<Pixels>>,
}

struct Instances {
    class: String,
    generation: u64,
    rows: Vec<Inst>,
    truncated: bool,
    note: Option<String>,
    loading: bool,
}

/// A row of the instances tree: an instance, or a field of an open row above it.
struct Inst {
    depth: usize,
    name: String,
    value: JvmValue,
    open: bool,
    /// Its fields were asked for and have not come yet.
    loading: bool,
}

/// A parsed `Thread.print`.
pub struct Dump {
    pub text: String,
    pub threads: Vec<DumpThread>,
    pub selected: usize,
    pub note: Option<String>,
}

#[derive(Debug, PartialEq)]
pub struct DumpThread {
    pub name: String,
    /// `RUNNABLE`, `WAITING (on object monitor)`, …; empty for the VM's own threads.
    pub state: String,
    /// The thread's lines as printed, header first.
    pub lines: Vec<String>,
}

impl DumpThread {
    /// What the thread is doing: its lines without the header; `None` without a stack (the VM's own threads).
    fn stack(&self) -> Option<&[String]> {
        let lines = &self.lines[1..];
        lines.iter().any(|l| l.trim_start().starts_with("at ")).then(|| {
            let end = lines.iter().rposition(|l| !l.trim().is_empty()).map_or(0, |i| i + 1);
            &lines[..end]
        })
    }

    fn matches(&self, needle: &str) -> bool {
        // The rest of the header is addresses and times.
        let has = |text: &str| text.to_lowercase().contains(needle);
        has(&self.name) || self.lines[1..].iter().any(|l| has(l))
    }
}

/// The rows of the thread list, each the threads it stands for: those with `filter` in their name, state, stack or
/// locks. With `merge`, threads with the same state, frames and locks share a row.
pub fn dump_rows(threads: &[DumpThread], filter: &str, merge: bool) -> Vec<Vec<usize>> {
    let needle = filter.trim().to_lowercase();
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut by_stack: HashMap<&[String], usize> = HashMap::new();
    for (i, t) in threads.iter().enumerate().filter(|(_, t)| needle.is_empty() || t.matches(&needle)) {
        if let Some(stack) = t.stack().filter(|_| merge) {
            let row = *by_stack.entry(stack).or_insert(rows.len());
            if let Some(row) = rows.get_mut(row) {
                row.push(i);
                continue;
            }
        }
        rows.push(vec![i]);
    }
    rows
}

/// One `at` line of a stack.
#[derive(Debug, PartialEq)]
pub struct StackLine {
    pub class: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

/// `text` with the threads of the `Thread.dump_to_file` JSON that it does not list (the virtual ones), in its format.
fn with_virtual(mut text: String, json: Option<&str>) -> String {
    let Some(json) = json.and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok()) else { return text };
    let listed: std::collections::HashSet<u64> = text
        .lines()
        .filter_map(|l| l.strip_prefix('"')?.rsplit_once("\" #")?.1.split_whitespace().next()?.parse().ok())
        .collect();
    let containers = json["threadDump"]["threadContainers"].as_array().into_iter().flatten();
    for t in containers.flat_map(|c| c["threads"].as_array().into_iter().flatten()) {
        let Some(tid) = t["tid"].as_u64().filter(|tid| !listed.contains(tid)) else { continue };
        text.push_str(&format!("\n\"{}\" #{tid} virtual\n", t["name"].as_str().unwrap_or_default()));
        for frame in t["stack"].as_array().into_iter().flatten().filter_map(|f| f.as_str()) {
            text.push_str(&format!("\tat {frame}\n"));
        }
    }
    text
}

/// The threads of a `Thread.print -l` dump, in its order.
pub fn parse_dump(text: &str) -> Vec<DumpThread> {
    let mut threads: Vec<DumpThread> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        if let Some(name) = thread_name(line) {
            threads.push(DumpThread { name, state: String::new(), lines: vec![line.to_owned()] });
            open = true;
        } else if open {
            if line.starts_with("JNI global refs") {
                open = false;
                continue;
            }
            let t = threads.last_mut().expect("an open thread");
            if let Some(state) = line.trim().strip_prefix("java.lang.Thread.State: ") {
                t.state = state.to_owned();
            }
            t.lines.push(line.to_owned());
        }
    }
    for t in &mut threads {
        while t.lines.last().is_some_and(|l| l.trim().is_empty()) {
            t.lines.pop();
        }
    }
    threads
}

/// The name in a thread's header line (`"worker "one"" #19 [3597] prio=5 …`); names may hold quotes.
fn thread_name(line: &str) -> Option<String> {
    let rest = line.strip_prefix('"')?;
    const NEXT: [&str; 5] = ["#", "daemon", "prio=", "os_prio=", "tid="];
    let end = rest
        .match_indices("\" ")
        .map(|(i, _)| i)
        .find(|&i| NEXT.iter().any(|n| rest[i + 2..].starts_with(n)))
        .or_else(|| rest.rfind('"'))?;
    Some(rest[..end].to_owned())
}

/// `\tat shop.Main.main(Main.java:5)`: the class and where it is; `None` for any other line.
pub fn stack_line(line: &str) -> Option<StackLine> {
    let rest = line.trim_start().strip_prefix("at ")?;
    let open = rest.find('(')?;
    let method = &rest[..open];
    let class = &method[..method.rfind('.')?];
    let place = rest[open + 1..].strip_suffix(')')?;
    // `java.base@21/Thread.java:509`: the module goes.
    let place = place.rsplit('/').next().unwrap_or(place);
    let (file, line) = match place.rsplit_once(':') {
        Some((file, line)) => (Some(file.to_owned()), line.parse().ok()),
        None if place.contains('.') => (Some(place.to_owned()), None),
        None => (None, None),
    };
    Some(StackLine { class: class.to_owned(), file, line })
}

const SKIPPED_DIRS: [&str; 6] = ["build", "target", "out", "node_modules", "bin", "dist"];

/// The project file of class `class` (`shop.Main$Inner`): `file` when the stack names one, else the outer class's
/// `.java` or `.kt` file (`Main.kt` for the facade `MainKt`), else a Kotlin file of the package that declares it
/// or names it with `@file:JvmName`. The package must match the folders.
pub fn find_source(root: &Path, class: &str, file: Option<&str>) -> Option<PathBuf> {
    let (package, simple) = class.rsplit_once('.').unwrap_or(("", class));
    let outer = simple.split('$').next().unwrap_or(simple);
    let names: Vec<String> = match file {
        Some(f) => vec![f.to_owned()],
        None => {
            let mut names = vec![format!("{outer}.java"), format!("{outer}.kt")];
            // `MainKt`: the file facade of `Main.kt`.
            if let Some(stem) = outer.strip_suffix("Kt").filter(|s| !s.is_empty()) {
                names.push(format!("{stem}.kt"));
            }
            names
        }
    };
    let dir: PathBuf = package.split('.').filter(|s| !s.is_empty()).collect();
    let in_package = |p: &Path| p.parent().is_some_and(|d| d.ends_with(&dir));
    let mut kotlin = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(at) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&at) else { continue };
        for entry in entries.flatten() {
            seen += 1;
            if seen > 50_000 {
                return None;
            }
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()) {
                    stack.push(path);
                }
            } else if in_package(&path) {
                if names.contains(&name) {
                    return Some(path);
                }
                if file.is_none() && name.ends_with(".kt") {
                    kotlin.push(path);
                }
            }
        }
    }
    // A file facade (`MainKt`) is the file `Main.kt`, or the one renamed by `@file:JvmName("Helpers")`.
    let facade = outer.strip_suffix("Kt").filter(|s| !s.is_empty()).map(|s| format!("{s}.kt"));
    let declares = |text: &str| {
        text.contains(&format!("@file:JvmName(\"{outer}\")"))
            || ["class", "object", "interface"].iter().any(|k| {
                text.match_indices(&format!("{k} {outer}")).any(|(i, m)| {
                    let after = text[i + m.len()..].chars().next();
                    !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
                })
            })
    };
    kotlin.sort();
    if let Some(file) = facade.and_then(|f| kotlin.iter().find(|p| p.file_name().is_some_and(|n| *n == *f)).cloned()) {
        return Some(file);
    }
    kotlin.into_iter().find(|p| std::fs::read_to_string(p).is_ok_and(|t| declares(&t)))
}

/// `12.3 MB`.
pub fn size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64 / 1024.;
    let mut unit = 0;
    while v >= 1024. && unit + 1 < UNITS.len() {
        v /= 1024.;
        unit += 1;
    }
    format!("{v:.1} {}", UNITS[unit])
}

/// `+12`, `-3`; nothing when unchanged or unknown.
pub fn delta(d: Option<i64>) -> String {
    match d {
        Some(d) if d > 0 => format!("+{d}"),
        Some(d) if d < 0 => d.to_string(),
        _ => String::new(),
    }
}

fn memory_reason(reason: &JvmMemoryUnavailable) -> String {
    use JvmMemoryUnavailable as R;
    match reason {
        R::AttachedJvmNotFound => "The debugged JVM is not on this machine, so its classes cannot be listed.".into(),
        R::ListenModeNotSupported => "Classes cannot be listed for a JVM that connected to the IDE.".into(),
        R::UnsupportedPlatform => "Classes cannot be listed on this platform.".into(),
        R::NoJvmProcess => "No JVM process belongs to this session.".into(),
        R::ListenerNotRunning => "The JVM's attach listener is not running.".into(),
        R::UnsafeWhileSuspended { java_major: 0 } => {
            "This JVM cannot be asked while it is paused. Resume the program to load the classes.".into()
        }
        R::UnsafeWhileSuspended { java_major } => {
            format!("Java {java_major} cannot be asked while it is paused. Resume the program to load the classes.")
        }
        R::ProgramExited => "The program has exited.".into(),
        R::TimedOut => "The JVM did not answer in time.".into(),
    }
}

fn inspect_reason(reason: &JvmInspectUnavailable) -> String {
    use JvmInspectUnavailable as R;
    match reason {
        R::NoBackend => "Instances cannot be listed in this session.".into(),
        R::Unsupported { detail } => format!("Instances cannot be listed: {detail}"),
        R::NotSuspended => "Pause the program to show instances.".into(),
        R::Stale => "The program has moved on. Show the instances again.".into(),
        R::Collected => "The object was garbage collected.".into(),
        R::ClassNotLoaded => "The class is not loaded.".into(),
        R::VmNotFound => "The debugged JVM was not found.".into(),
        R::TimedOut => "The JVM did not answer in time. Try again.".into(),
        R::BackendClosed => "The debugger connection closed.".into(),
    }
}

fn threads_reason(reason: &JvmThreadsUnavailable) -> String {
    match reason {
        JvmThreadsUnavailable::Jvm { reason } => memory_reason(reason).replace("load the classes", "dump the threads"),
        JvmThreadsUnavailable::ListenerDidNotStart => {
            "The JVM did not start its attach listener (is it run with -XX:+DisableAttachMechanism?).".into()
        }
        JvmThreadsUnavailable::RemoteRun => "The program runs on another machine.".into(),
        JvmThreadsUnavailable::Failed { message } => format!("The thread dump failed: {message}"),
    }
}

/// How an instance or field value reads: `Order@1a2b`, `"text"`, `int[3]`, `42`.
pub fn value_text(v: &JvmValue) -> String {
    let short = |t: &str| t.rsplit('.').next().unwrap_or(t).to_owned();
    match v {
        JvmValue::Null => "null".into(),
        JvmValue::Primitive { text, .. } => text.clone(),
        JvmValue::Str { text: Some(text), .. } => format!("\"{text}\""),
        JvmValue::Str { length, id, .. } => format!("String@{id:x} ({length} chars)"),
        JvmValue::Boxed { text, type_name, .. } => format!("{text} ({})", short(type_name)),
        JvmValue::Object { id, type_name } => format!("{}@{id:x}", short(type_name)),
        JvmValue::Array { id, type_name, length } => {
            let t = short(type_name);
            let t = t.strip_suffix("[]").unwrap_or(&t).to_owned();
            format!("{t}[{length}]@{id:x}")
        }
    }
}

fn expandable(v: &JvmValue) -> bool {
    matches!(v, JvmValue::Object { .. } | JvmValue::Array { length: 1.., .. } | JvmValue::Boxed { .. })
}

impl Memory {
    pub(super) fn live_objects(&self, id: DebugSessionId) -> Vec<(JvmObjectRef, String)> {
        let Some(instances) = self.instances.as_ref().filter(|_| self.session == Some(id)) else { return Vec::new() };
        instances
            .rows
            .iter()
            .filter(|r| r.depth == 0)
            .filter_map(|r| {
                let id = r.value.object_id()?;
                Some((JvmObjectRef { generation: instances.generation, id }, value_text(&r.value)))
            })
            .collect()
    }

    fn reset(&mut self, session: Option<DebugSessionId>) {
        *self = Self { visible: self.visible, session, ..Self::default() };
    }

    /// The rows the filter matches (by any part of the class name, case ignored), as the host ordered them.
    pub fn rows(&self, filter: &str) -> Vec<&JvmClassRow> {
        let filter = filter.trim().to_lowercase();
        match &self.result {
            Some(JvmMemoryResult::Ready { snapshot }) => {
                snapshot.rows.iter().filter(|r| filter.is_empty() || r.name.to_lowercase().contains(&filter)).collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn selected(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// Why there is no list, or what is going on.
    pub fn note(&self, paused: bool) -> Option<String> {
        if let Some(e) = &self.error {
            return Some(e.clone());
        }
        match &self.result {
            None if self.loading => Some("Loading classes\u{2026}".into()),
            None => Some("Press Load Classes to list the classes the JVM has loaded.".into()),
            Some(JvmMemoryResult::Unavailable { can_count_when_paused: true, .. }) if !paused => {
                Some("Pause the program to count the instances of the loaded classes.".into())
            }
            Some(JvmMemoryResult::Unavailable { reason, .. }) => Some(memory_reason(reason)),
            Some(JvmMemoryResult::Ready { .. }) => None,
        }
    }

    /// `1,204 classes · 45,210 instances · 12.3 MB`.
    pub fn summary(&self) -> Option<String> {
        let Some(JvmMemoryResult::Ready { snapshot }) = &self.result else { return None };
        let mut s = format!("{} classes \u{b7} {} instances", snapshot.rows.len(), snapshot.total_instances);
        if snapshot.source == JvmMemorySource::Histogram {
            s.push_str(&format!(" \u{b7} {}", size(snapshot.total_bytes)));
        }
        if snapshot.has_baseline {
            s.push_str(" \u{b7} Diff since the previous load");
        }
        Some(s)
    }

    pub fn instances_title(&self) -> Option<String> {
        let i = self.instances.as_ref()?;
        let count = i.rows.iter().filter(|r| r.depth == 0).count();
        let more = if i.truncated { "+" } else { "" };
        Some(format!("Instances of {} ({count}{more})", i.class))
    }

    /// The instance tree as `(depth, name, value, expandable, open)`.
    pub fn instance_rows(&self) -> Vec<(usize, String, String, bool, bool)> {
        self.instances.as_ref().map_or_else(Vec::new, |i| {
            i.rows
                .iter()
                .map(|r| (r.depth, r.name.clone(), value_text(&r.value), expandable(&r.value), r.open))
                .collect()
        })
    }

    /// The object id of each row of [`Self::instance_rows`].
    pub(super) fn instance_ids(&self) -> Vec<Option<u64>> {
        let id = |v: &JvmValue| match v {
            JvmValue::Str { id, .. } | JvmValue::Object { id, .. } | JvmValue::Array { id, .. } => Some(*id),
            _ => None,
        };
        self.instances.iter().flat_map(|i| &i.rows).map(|r| id(&r.value)).collect()
    }

    pub fn instances_note(&self) -> Option<String> {
        let i = self.instances.as_ref()?;
        if i.loading && i.rows.is_empty() {
            return Some("Loading instances\u{2026}".into());
        }
        i.note.clone().or_else(|| i.rows.is_empty().then(|| "No live instances.".into()))
    }
}

impl Debugger {
    pub fn heap(&self) -> &Memory {
        &self.heap
    }

    pub fn dump(&self) -> Option<&Dump> {
        self.dump.as_ref()
    }

    /// The active session debugs a JVM, so it has a Memory tab.
    pub fn has_heap(&self) -> bool {
        self.caps().jvm_memory
    }

    /// Whether the Memory tab is waiting for a class table.
    pub fn heap_loading(&self) -> bool {
        self.heap.loading
    }

    fn sync_heap(&mut self) {
        if self.heap.session != self.active {
            self.heap.reset(self.active);
        }
    }

    /// The Memory tab came on screen or left it: on screen it loads the classes unless it has them.
    pub fn set_heap_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        self.sync_heap();
        self.heap.visible = visible;
        if visible && self.heap.result.is_none() && !self.heap.loading && self.has_heap() {
            self.load_classes(cx);
        }
    }

    /// A stop while the Memory tab shows: the counts and the open instances are read again.
    pub(super) fn heap_on_stop(&mut self, id: DebugSessionId, cx: &mut Context<Self>) {
        self.sync_heap();
        if self.heap.session != Some(id) || !self.has_heap() {
            return;
        }
        if !self.heap.visible {
            // A breakpoint's object picker must never offer the previous stop's handles.
            self.heap.instances = None;
            return;
        }
        self.load_classes(cx);
        if let Some(class) = self.heap.instances.as_ref().map(|i| i.class.clone()) {
            self.show_instances(class, cx);
        }
    }

    pub fn load_classes(&mut self, cx: &mut Context<Self>) {
        self.sync_heap();
        let Some(id) = self.active else { return };
        self.heap.loading = true;
        self.heap.error = None;
        self.heap.load += 1;
        let load = self.heap.load;
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            ops::debug::debug_jvm_memory_classes(&host, &window, id).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // An earlier load's answer describes an earlier stop.
                if this.heap.load == load {
                    this.classes_loaded(id, result, cx)
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows a class table; also how tests show one without a JVM.
    #[doc(hidden)]
    pub fn classes_loaded(
        &mut self,
        id: DebugSessionId,
        result: ide_core::IdeResult<JvmMemoryResult>,
        cx: &mut Context<Self>,
    ) {
        self.sync_heap();
        // Another session's answer, or one a newer load already replaced.
        if self.heap.session != Some(id) || !self.heap.loading {
            return;
        }
        self.heap.loading = false;
        match result {
            Ok(r) => {
                if matches!(r, JvmMemoryResult::Ready { .. }) {
                    self.heap.error = None;
                }
                // An unavailable answer keeps the last table on screen; its note says why it is not fresh.
                if matches!(r, JvmMemoryResult::Ready { .. })
                    || !matches!(self.heap.result, Some(JvmMemoryResult::Ready { .. }))
                {
                    self.heap.result = Some(r);
                } else if let JvmMemoryResult::Unavailable { reason, .. } = &r {
                    self.heap.error = Some(memory_reason(reason));
                }
            }
            Err(e) => self.heap.error = Some(e.message),
        }
        if self.heap.selected.is_none() {
            self.heap.selected = self.heap.rows("").first().map(|r| r.name.clone());
        }
        cx.notify();
    }

    pub fn select_class(&mut self, name: String, cx: &mut Context<Self>) {
        self.heap.selected = Some(name);
        cx.notify();
    }

    /// Lists the live instances of `class` beside the table.
    pub fn show_instances(&mut self, class: String, cx: &mut Context<Self>) {
        self.sync_heap();
        let Some(id) = self.active else { return };
        self.heap.menu = None;
        self.heap.instances = Some(Instances {
            class: class.clone(),
            generation: 0,
            rows: Vec::new(),
            truncated: false,
            note: None,
            loading: true,
        });
        let name = class.clone();
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            ops::debug::debug_jvm_memory_instances(&host, &window, id, name, INSTANCES).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.instances_loaded(class, result, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Shows the instances of `class`; also how tests show them without a JVM.
    #[doc(hidden)]
    pub fn instances_loaded(
        &mut self,
        class: String,
        result: ide_core::IdeResult<JvmInstancesResult>,
        cx: &mut Context<Self>,
    ) {
        // The pane was closed, or shows another class or a newer answer by now.
        if !self.heap.instances.as_ref().is_some_and(|i| i.loading && i.class == class) {
            return;
        }
        let mut shown =
            Instances { class, generation: 0, rows: Vec::new(), truncated: false, note: None, loading: false };
        match result {
            Ok(JvmInstancesResult::Ready { generation, instances, truncated }) => {
                shown.generation = generation;
                shown.truncated = truncated;
                shown.rows = instances
                    .into_iter()
                    .map(|value| Inst { depth: 0, name: String::new(), value, open: false, loading: false })
                    .collect();
            }
            Ok(JvmInstancesResult::Unavailable { reason }) => shown.note = Some(inspect_reason(&reason)),
            Err(e) => shown.note = Some(e.message),
        }
        self.heap.instances = Some(shown);
        cx.notify();
    }

    pub fn close_instances(&mut self, cx: &mut Context<Self>) {
        self.heap.instances = None;
        cx.notify();
    }

    /// Opens or closes a row of the instances tree; opening reads the object's fields.
    pub fn toggle_instance(&mut self, row: usize, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let Some(inst) = self.heap.instances.as_mut() else { return };
        let Some(r) = inst.rows.get_mut(row) else { return };
        if r.open {
            r.open = false;
            let depth = r.depth;
            let end =
                inst.rows[row + 1..].iter().position(|r| r.depth <= depth).map_or(inst.rows.len(), |n| row + 1 + n);
            inst.rows.drain(row + 1..end);
            return cx.notify();
        }
        let Some(object) = r.value.object_id().filter(|_| expandable(&r.value)) else { return };
        r.open = true;
        r.loading = true;
        let generation = inst.generation;
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            ops::debug::debug_jvm_memory_fields(&host, &window, id, JvmObjectRef { generation, id: object }).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.heap.instances.as_ref().is_some_and(|i| i.generation == generation) {
                    this.fields_loaded(row, object, result, cx)
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Puts the fields of the object at `row` under it; also how tests show them without a JVM.
    #[doc(hidden)]
    pub fn fields_loaded(
        &mut self,
        row: usize,
        object: ObjectId,
        result: ide_core::IdeResult<JvmFieldsResult>,
        cx: &mut Context<Self>,
    ) {
        let Some(inst) = self.heap.instances.as_mut() else { return };
        // Rows opened meanwhile may have moved the object's row: look for it from where it was.
        let waiting = |r: &Inst| r.open && r.loading && r.value.object_id() == Some(object);
        let Some(row) =
            inst.rows.get(row).filter(|r| waiting(r)).map(|_| row).or_else(|| inst.rows.iter().position(waiting))
        else {
            return;
        };
        let parent = &mut inst.rows[row];
        parent.loading = false;
        let depth = parent.depth + 1;
        let children: Vec<Inst> = match result {
            Ok(JvmFieldsResult::Ready { fields }) => fields
                .into_iter()
                .map(|JvmField { name, value }| Inst { depth, name, value, open: false, loading: false })
                .collect(),
            Ok(JvmFieldsResult::Unavailable { reason }) => {
                inst.note = Some(inspect_reason(&reason));
                inst.rows[row].open = false;
                return cx.notify();
            }
            Err(e) => {
                inst.note = Some(e.message);
                inst.rows[row].open = false;
                return cx.notify();
            }
        };
        inst.rows.splice(row + 1..row + 1, children);
        cx.notify();
    }

    /// Opens the project file of `class`, when there is one.
    pub fn jump_to_class(&mut self, class: String, cx: &mut Context<Self>) {
        self.heap.menu = None;
        self.open_source(class, None, None, cx);
    }

    /// Opens the file a stack line names, at its line.
    pub fn open_stack_line(&mut self, line: &str, cx: &mut Context<Self>) {
        if let Some(at) = stack_line(line) {
            self.open_source(at.class, at.file, at.line, cx);
        }
    }

    pub(super) fn open_source(
        &mut self,
        class: String,
        file: Option<String>,
        line: Option<u32>,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.key.as_ref().map(|k| k.0.clone()) else { return };
        let intel = self.intel.clone();
        let found = cx.background_spawn(async move { find_source(&root, &class, file.as_deref()) });
        cx.spawn(async move |_, cx| {
            if let Some(path) = found.await {
                let pos = line.map(|l| Pos::new(l.saturating_sub(1), 0));
                intel.update(cx, |i, cx| i.open(path, pos, cx));
            }
        })
        .detach();
        cx.notify();
    }

    pub(super) fn thread_dump(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.active else { return };
        let task = self.backend.call_trusted(cx, move |host, window| async move {
            ops::debug::debug_jvm_thread_dump(&host, &window, id).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| this.dump_taken(result, cx)).ok();
        })
        .detach();
    }

    /// Opens the Thread Dump tab on a dump; also how tests show one.
    #[doc(hidden)]
    pub fn dump_taken(&mut self, result: ide_core::IdeResult<JvmThreadsResult>, cx: &mut Context<Self>) {
        let (text, note) = match result {
            Ok(JvmThreadsResult::Ready { dump }) => {
                let note = match dump.virtual_note {
                    Some(VirtualThreadsNote::WhileSuspended) => {
                        Some("Virtual threads are not listed while the program is paused.")
                    }
                    Some(VirtualThreadsNote::TooLarge) => Some("Virtual threads are not listed: too many."),
                    Some(VirtualThreadsNote::Failed) => Some("Virtual threads could not be listed."),
                    None => None,
                };
                (with_virtual(dump.text, dump.virtual_json.as_deref()), note.map(str::to_owned))
            }
            Ok(JvmThreadsResult::Unavailable { reason }) => (String::new(), Some(threads_reason(&reason))),
            Err(e) => (String::new(), Some(e.message)),
        };
        let threads = parse_dump(&text);
        let selected = threads.iter().position(|t| t.name == "main").unwrap_or(0);
        self.dump = Some(Dump { text, threads, selected, note });
        self.show_tab(DebugTab::Dump, cx);
    }

    /// The rows of the Thread Dump tab, and which of them is selected.
    pub fn dump_rows(&self) -> (Vec<Vec<usize>>, Option<usize>) {
        let Some(dump) = &self.dump else { return Default::default() };
        let (filter, merge) = &self.dump_filter;
        let rows = dump_rows(&dump.threads, filter, *merge);
        let mut selected = rows.iter().position(|row| row.contains(&dump.selected));
        if selected.is_none() && *merge {
            // The filter dropped the selected thread but not the ones doing the same.
            let stack = dump.threads.get(dump.selected).and_then(DumpThread::stack);
            selected = rows.iter().position(|row| stack.is_some() && dump.threads[row[0]].stack() == stack);
        }
        (rows, selected)
    }

    pub(super) fn set_dump_filter(&mut self, filter: String, cx: &mut Context<Self>) {
        self.dump_filter.0 = filter;
        cx.notify();
    }

    pub(super) fn toggle_dump_merge(&mut self, cx: &mut Context<Self>) {
        self.dump_filter.1 = !self.dump_filter.1;
        cx.notify();
    }

    pub fn select_dump_thread(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(d) = self.dump.as_mut().filter(|d| i < d.threads.len()) {
            d.selected = i;
            cx.notify();
        }
    }

    pub fn close_dump(&mut self, cx: &mut Context<Self>) {
        self.dump = None;
        cx.notify();
    }
}

// --- the tabs ------------------------------------------------------------------------------------

fn header_cell(text: &'static str, width: Option<f32>) -> Div {
    let d = div().truncate().child(text);
    match width {
        Some(w) => d.w(px(w)).flex_none().text_right(),
        None => d.flex_1().min_w_0(),
    }
}

impl DebugPanel {
    pub(super) fn heap_body(&mut self, stopped: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let p = *theme::palette(cx);
        let filter = self.memory_filter.read(cx).value().to_string();
        let (rows, note, summary, selected, histogram, instances_title, instance_rows, instances_note, menu) = {
            let d = self.debugger.read(cx);
            let m = d.heap();
            let rows: Vec<JvmClassRow> = m.rows(&filter).into_iter().cloned().collect();
            let histogram = matches!(&m.result, Some(JvmMemoryResult::Ready { snapshot }) if snapshot.source == JvmMemorySource::Histogram);
            (
                rows,
                m.note(stopped),
                m.summary(),
                m.selected.clone(),
                histogram,
                m.instances_title(),
                d.instance_rows(),
                m.instances_note(),
                m.menu,
            )
        };
        let can_instances = stopped && self.debugger.read(cx).caps().jvm_instances;
        let loading = self.debugger.read(cx).heap().loading;
        let (load, show, debugger) = (self.debugger.clone(), self.debugger.clone(), self.debugger.clone());
        let picked = selected.clone();
        let toolbar = div()
            .px_2()
            .py_0p5()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .child(
                div()
                    .w(px(220.))
                    .flex_none()
                    .debug_selector(|| "mem-filter".into())
                    .child(Input::new(&self.memory_filter).small()),
            )
            .child(
                div().debug_selector(|| "mem-load".into()).child(
                    Button::new("mem-load")
                        .ghost()
                        .small()
                        .label("Load Classes")
                        .disabled(loading)
                        .tooltip("Load the classes again; Diff shows the change since this load")
                        .on_click(move |_, _, cx| load.update(cx, |d, cx| d.load_classes(cx))),
                ),
            )
            .child(
                div().debug_selector(|| "mem-show".into()).child(
                    Button::new("mem-show")
                        .ghost()
                        .small()
                        .label("Show Instances")
                        .disabled(!can_instances || picked.is_none())
                        .tooltip(if stopped { "Show Instances (Enter)" } else { "Pause the program to show instances" })
                        .on_click(move |_, _, cx| {
                            if let Some(class) = picked.clone() {
                                show.update(cx, |d, cx| d.show_instances(class, cx));
                            }
                        }),
                ),
            )
            .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).children(summary));

        let header = div()
            .px_2()
            .flex()
            .flex_row()
            .gap_2()
            .text_color(theme.muted_foreground)
            .border_b_1()
            .border_color(theme.border)
            .child(header_cell("Class", None))
            .child(header_cell("Count", Some(80.)))
            .child(header_cell("Diff", Some(64.)))
            .when(histogram, |d| d.child(header_cell("Size", Some(80.))));
        let count = rows.len();
        let rows = std::rc::Rc::new(rows);
        let list_rows = rows.clone();
        let list = uniform_list(
            "mem-classes",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let theme = cx.theme().clone();
                range
                    .map(|i| {
                        let r = &list_rows[i];
                        let on = this.debugger.read(cx).heap().selected.as_deref() == Some(r.name.as_str());
                        let (click, menu_name) = (r.name.clone(), r.name.clone());
                        let grew = r.delta_instances.is_some_and(|d| d > 0);
                        div()
                            .id(("mem-class", i))
                            .debug_selector(move || format!("mem-class-{i}"))
                            .h(px(22.))
                            .px_2()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .cursor_pointer()
                            .when(on, |d| d.bg(theme.list_active))
                            .when(!on, |d| d.hover(|s| s.bg(theme.list_hover)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_1()
                                    .child(icons::icon("symbol-class", px(14.), cx))
                                    .child(div().truncate().child(r.name.clone())),
                            )
                            .child(div().w(px(80.)).flex_none().text_right().child(r.instances.to_string()))
                            .child(
                                div()
                                    .w(px(64.))
                                    .flex_none()
                                    .text_right()
                                    .when(grew, |d| d.text_color(theme.primary))
                                    .child(delta(r.delta_instances)),
                            )
                            .when(histogram, |d| {
                                d.child(div().w(px(80.)).flex_none().text_right().child(size(r.bytes)))
                            })
                            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                window.focus(&this.memory_focus, cx);
                                let class = click.clone();
                                this.debugger.update(cx, |d, cx| {
                                    d.select_class(class.clone(), cx);
                                    if e.click_count() == 2 {
                                        d.show_instances(class, cx);
                                    }
                                });
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                    let (class, at) = (menu_name.clone(), e.position);
                                    this.debugger.update(cx, |d, cx| {
                                        d.heap.selected = Some(class);
                                        d.heap.menu = Some(at);
                                        cx.notify();
                                    });
                                }),
                            )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.memory_scroll)
        .flex_1()
        .min_h_0();

        let keys_rows = rows.clone();
        let table = div()
            .id("mem-table")
            .track_focus(&self.memory_focus)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                let names: Vec<&str> = keys_rows.iter().map(|r| r.name.as_str()).collect();
                let at =
                    this.debugger.read(cx).heap().selected.as_deref().and_then(|s| names.iter().position(|n| *n == s));
                let next = match e.keystroke.key.as_str() {
                    "down" => at.map_or(0, |i| (i + 1).min(names.len().saturating_sub(1))),
                    "up" => at.map_or(0, |i| i.saturating_sub(1)),
                    "home" => 0,
                    "end" => names.len().saturating_sub(1),
                    "enter" => {
                        if let Some(class) = at.map(|i| names[i].to_owned()) {
                            this.debugger.update(cx, |d, cx| d.show_instances(class, cx));
                        }
                        return cx.stop_propagation();
                    }
                    _ => return,
                };
                if let Some(name) = names.get(next) {
                    let name = (*name).to_owned();
                    this.memory_scroll.scroll_to_item(next, ScrollStrategy::Nearest);
                    this.debugger.update(cx, |d, cx| d.select_class(name, cx));
                }
                cx.stop_propagation();
            }))
            .child(header)
            .child(list);

        let instances = instances_title.map(|title| {
            let rows = instance_rows.into_iter().enumerate().map(|(i, (depth, name, value, expandable, open))| {
                let debugger = self.debugger.clone();
                div()
                    .id(("mem-inst", i))
                    .debug_selector(move || format!("mem-inst-{i}"))
                    .pl(px(8. + 12. * depth as f32))
                    .flex()
                    .flex_row()
                    .gap_2()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .child(div().w(px(10.)).child(if !expandable {
                        ""
                    } else if open {
                        "\u{25be}"
                    } else {
                        "\u{25b8}"
                    }))
                    .when(!name.is_empty(), |d| d.child(div().flex_none().child(format!("{name} ="))))
                    .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(value))
                    .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.toggle_instance(i, cx)))
            });
            let close = debugger.clone();
            div()
                .w(relative(0.45))
                .flex_none()
                .flex()
                .flex_col()
                .border_l_1()
                .border_color(theme.border)
                .child(
                    div()
                        .px_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .child(div().flex_1().truncate().text_color(theme.muted_foreground).child(title))
                        .child(
                            div()
                                .id("mem-inst-close")
                                .debug_selector(|| "mem-inst-close".into())
                                .cursor_pointer()
                                .rounded(px(4.))
                                .hover(|d| d.bg(p.toolbar_hover))
                                .tooltip(theme::tooltip("Close".to_owned()))
                                .child(icons::icon("close", px(14.), cx))
                                .on_click(move |_, _, cx| close.update(cx, |d, cx| d.close_instances(cx))),
                        ),
                )
                .children(instances_note.map(|n| div().px_2().text_color(theme.muted_foreground).child(n)))
                .child(div().id("mem-instances").flex_1().overflow_y_scroll().children(rows))
        });

        let menu = menu.map(|at| {
            let rows = vec![
                Row::item(SHOW_INSTANCES, "Show Instances").when(can_instances),
                Row::item(JUMP_TO_SOURCE, "Jump to Source"),
            ];
            let (pick, close) = (self.debugger.clone(), self.debugger.clone());
            ctxpop::menu(
                "mem-menu",
                at,
                &rows,
                move |id| {
                    let debugger = pick.clone();
                    Box::new(move |_, _, cx| {
                        debugger.update(cx, |d, cx| {
                            let Some(class) = d.heap.selected.clone() else { return };
                            match id {
                                SHOW_INSTANCES => d.show_instances(class, cx),
                                _ => d.jump_to_class(class, cx),
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |d, cx| {
                        d.heap.menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });

        let body = match note {
            Some(note) if count == 0 => div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .debug_selector(|| "mem-note".into())
                .text_color(theme.muted_foreground)
                .child(note)
                .into_any_element(),
            note => div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .children(note.map(|n| div().px_2().text_color(theme.warning).child(n)))
                .child(div().flex_1().min_h_0().flex().flex_row().child(table).children(instances))
                .into_any_element(),
        };
        div().flex_1().min_w_0().flex().flex_col().child(toolbar).child(body).children(menu).into_any_element()
    }

    pub(super) fn dump_body(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let debugger = self.debugger.read(cx);
        let Some(dump) = debugger.dump() else { return div().into_any_element() };
        let (rows, selected) = debugger.dump_rows();
        let merge = debugger.dump_filter.1;
        let note = dump.note.clone();
        let text = dump.text.clone();
        let list = rows.iter().enumerate().map(|(n, row)| {
            let (i, similar) = (row[0], row.len() - 1);
            let (t, on) = (&dump.threads[i], selected == Some(n));
            let debugger = self.debugger.clone();
            let icon = match t.state.split_whitespace().next() {
                Some("RUNNABLE") | None => "thread-running",
                _ => "thread-suspended",
            };
            div()
                .id(("dump-thread", i))
                .debug_selector(move || format!("dump-thread-{i}"))
                .px_2()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .cursor_pointer()
                .when(on, |d| d.bg(theme.list_active))
                .when(!on, |d| d.hover(|s| s.bg(theme.list_hover)))
                .child(icons::icon(icon, px(14.), cx))
                .child(div().flex_none().max_w(relative(0.6)).truncate().child(t.name.clone()))
                .when(similar > 0, |d| {
                    let text = crate::locale::message("and {similar} similar", "similar", &similar.to_string());
                    d.child(
                        div()
                            .debug_selector(move || format!("dump-similar-{i}"))
                            .flex_none()
                            .text_color(theme.muted_foreground)
                            .child(text),
                    )
                })
                .child(div().flex_1().min_w_0().truncate().text_color(theme.muted_foreground).child(t.state.clone()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.dump_focus, cx);
                    debugger.update(cx, |d, cx| d.select_dump_thread(i, cx));
                }))
        });
        let shown = selected.map_or(&[][..], |n| &rows[n]);
        let mut lines = shown.first().map_or_else(Vec::new, |i| dump.threads[*i].lines.clone());
        if shown.len() > 1 {
            // Below the stack, so that a long list does not push it away.
            lines.extend([String::new(), crate::locale::text("Threads with this stack trace:").to_string()]);
            lines.extend(shown.iter().map(|i| dump.threads[*i].lines[0].clone()));
        }
        let stack = lines.into_iter().enumerate().map(|(i, line)| {
            let link = stack_line(&line).filter(|s| s.line.is_some());
            let row = div().id(("dump-line", i)).px_2().whitespace_nowrap().child(line.replace('\t', "    "));
            match link {
                Some(_) => {
                    let debugger = self.debugger.clone();
                    row.debug_selector(move || format!("dump-link-{i}"))
                        .cursor_pointer()
                        .text_color(theme.primary)
                        .hover(|d| d.underline())
                        .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.open_stack_line(&line, cx)))
                }
                None => row,
            }
        });
        let close = self.debugger.clone();
        let count = dump.threads.len();
        let merging = self.debugger.clone();
        let firsts: Vec<usize> = rows.iter().map(|row| row[0]).collect();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .px_2()
                    .py_0p5()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().text_color(theme.muted_foreground).child(format!("{count} threads")))
                    .children(note.map(|n| div().text_color(theme.warning).truncate().child(n)))
                    .child(div().flex_1())
                    .child(
                        div()
                            .debug_selector(|| "dump-filter".into())
                            .w(px(180.))
                            .child(Input::new(&self.dump_query).small()),
                    )
                    .child(
                        div().debug_selector(|| "dump-merge".into()).child(
                            Checkbox::new("dump-merge")
                                .label("Merge identical stack traces")
                                .checked(merge)
                                .on_click(move |_, _, cx| merging.update(cx, |d, cx| d.toggle_dump_merge(cx))),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dump-copy".into()).child(
                            Button::new("dump-copy")
                                .ghost()
                                .small()
                                .label("Copy to Clipboard")
                                .disabled(text.is_empty())
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
                                }),
                        ),
                    )
                    .child(
                        div().debug_selector(|| "dump-close".into()).child(
                            Button::new("dump-close")
                                .ghost()
                                .small()
                                .label("Close")
                                .on_click(move |_, _, cx| close.update(cx, |d, cx| d.close_dump(cx))),
                        ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(
                        div()
                            .id("dump-threads")
                            .track_focus(&self.dump_focus)
                            .track_scroll(&self.dump_scroll)
                            .on_key_down(cx.listener(move |this, e: &KeyDownEvent, _, cx| {
                                let last = firsts.len().saturating_sub(1);
                                let next = match e.keystroke.key.as_str() {
                                    "down" => selected.map_or(0, |n| (n + 1).min(last)),
                                    "up" => selected.map_or(0, |n| n.saturating_sub(1)),
                                    "home" => 0,
                                    "end" => last,
                                    _ => return,
                                };
                                let Some(&thread) = firsts.get(next) else { return };
                                this.dump_scroll.scroll_to_item(next);
                                this.debugger.update(cx, |d, cx| d.select_dump_thread(thread, cx));
                                cx.stop_propagation();
                            }))
                            .w(relative(0.35))
                            .flex_none()
                            .overflow_y_scroll()
                            .border_r_1()
                            .border_color(theme.border)
                            .children(list),
                    )
                    .child(
                        div()
                            .id("dump-stack")
                            .flex_1()
                            .min_w_0()
                            .overflow_scroll()
                            .font_family(theme::CODE_FONT)
                            .children(stack),
                    ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn virtual_threads_join_the_dump() {
        let json = r#"{"threadDump":{"threadContainers":[{"container":"<root>","threads":[{"tid":1,"name":"main","stack":[]}]},
            {"container":"pool","threads":[{"tid":22,"name":"v-1","stack":["java.base/java.lang.VirtualThread.park(VirtualThread.java:686)"]}]}]}}"#;
        let text = with_virtual("\"main\" #1 [3580] prio=5 tid=0x1\n\tat a.B.c(B.java:1)\n".into(), Some(json));
        let threads = parse_dump(&text);
        assert_eq!(threads.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["main", "v-1"]);
        assert!(threads[1].lines[1].contains("VirtualThread.park"));
        assert_eq!(with_virtual("x".into(), Some("not json")), "x");
    }

    const DUMP: &str = "2026-12-07 23:21:16
Full thread dump OpenJDK 64-Bit Server VM (21.0.13.1+2-1-24.04.1-Ubuntu mixed mode, sharing):

Threads class SMR info:
_java_thread_list=0x00007fd9c4002110, length=12, elements={
0x00007fda4c01a8a0, 0x00007fda4c12e2b0
}

\"main\" #1 [3580] prio=5 os_prio=0 cpu=28.90ms elapsed=2.22s tid=0x00007fda4c01a8a0 nid=3580 waiting on condition  [0x00007fda53dfe000]
   java.lang.Thread.State: TIMED_WAITING (sleeping)
\tat java.lang.Thread.sleep0(java.base@21.0.13.1/Native Method)
\tat java.lang.Thread.sleep(java.base@21.0.13.1/Thread.java:509)
\tat Sleeper.main(Sleeper.java:5)

   Locked ownable synchronizers:
\t- None

\"worker \"one\"\" #19 [3597] prio=5 os_prio=0 cpu=0.19ms elapsed=2.19s tid=0x00007fda4c175580 nid=3597 waiting on condition  [0x00007fda3078c000]
   java.lang.Thread.State: TIMED_WAITING (sleeping)
\tat Sleeper.lambda$main$0(Sleeper.java:3)
\t- locked <0x00000007378181f8> (a java.lang.Class for Sleeper)
\tat Sleeper$$Lambda/0x00007fd9dc000a08.run(Unknown Source)

\"VM Thread\" os_prio=0 cpu=1.02ms elapsed=2.20s tid=0x00007fda4c1259d0 nid=3587 runnable

\"GC Thread#0\" os_prio=0 cpu=0.12ms elapsed=2.21s tid=0x00007fda4c077480 nid=3581 runnable

JNI global refs: 5, weak refs: 0
";

    #[test]
    fn threads_of_a_dump() {
        let threads = parse_dump(DUMP);
        let names: Vec<&str> = threads.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["main", "worker \"one\"", "VM Thread", "GC Thread#0"]);
        assert_eq!(threads[0].state, "TIMED_WAITING (sleeping)");
        assert_eq!(threads[0].lines.len(), 8);
        assert_eq!(threads[0].lines[7], "\t- None");
        assert_eq!(threads[2].state, "");
        assert_eq!(threads[3].lines.len(), 1, "{:?}", threads[3].lines);
    }

    #[test]
    fn threads_are_filtered_by_what_they_do_and_merged_when_they_do_the_same() {
        let pool = |n: u32, lock: &str| {
            format!(
                "\"pool-{n}\" #{n} [35{n}] tid=0x00{n} nid=35{n} waiting on condition\n   java.lang.Thread.State: WAITING (parking)\n\tat jdk.Unsafe.park(Native Method)\n\t- parking to wait for  <{lock}> (a Sync)\n\n"
            )
        };
        let text =
            [DUMP.split("JNI").next().unwrap(), &pool(41, "0xaa"), &pool(42, "0xbb"), &pool(43, "0xaa")].concat();
        let threads = parse_dump(&text);
        let names = |filter: &str, merge: bool| {
            let row = |row: &Vec<usize>| row.iter().map(|i| threads[*i].name.as_str()).collect::<Vec<_>>().join("+");
            dump_rows(&threads, filter, merge).iter().map(row).collect::<Vec<_>>()
        };
        assert_eq!(names("", false).len(), 7);
        assert_eq!(
            names("", true),
            ["main", "worker \"one\"", "VM Thread", "GC Thread#0", "pool-41+pool-43", "pool-42"],
            "another lock is another stack, and threads without one stay apart"
        );
        assert_eq!(names("POOL-4", true), ["pool-41+pool-43", "pool-42"]);
        assert_eq!(names("0xaa", false), ["pool-41", "pool-43"]);
        assert_eq!(names("timed_waiting", false), ["main", "worker \"one\""]);
        assert_eq!(names("Sleeper.lambda", false), ["worker \"one\""]);
        assert!(names("nid=", false).is_empty());
    }

    #[test]
    fn lines_of_a_stack() {
        let at = |c: &str, f: Option<&str>, l| StackLine { class: c.into(), file: f.map(Into::into), line: l };
        assert_eq!(stack_line("\tat Sleeper.main(Sleeper.java:5)"), Some(at("Sleeper", Some("Sleeper.java"), Some(5))));
        assert_eq!(
            stack_line("\tat java.lang.Thread.sleep(java.base@21.0.13.1/Thread.java:509)"),
            Some(at("java.lang.Thread", Some("Thread.java"), Some(509)))
        );
        assert_eq!(
            stack_line("\tat shop.Main$Inner.run(Main.kt:12)"),
            Some(at("shop.Main$Inner", Some("Main.kt"), Some(12)))
        );
        assert_eq!(stack_line("\tat x.Y.z(java.base@21/Native Method)"), Some(at("x.Y", None, None)));
        assert_eq!(stack_line("\t- locked <0x1> (a java.lang.Class for Sleeper)"), None);
    }

    #[test]
    fn sources_by_package_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = |rel: &str, text: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let java = file("src/main/java/shop/Order.java", "package shop; class Order {}");
        file("build/classes/shop/Order.java", "");
        file("src/main/java/other/Order.java", "package other; class Order {}");
        let kt =
            file("src/main/kotlin/shop/Models.kt", "package shop\n\ndata class Cart(val n: Int)\nclass CartItem\n");
        let main = file("src/main/kotlin/Main.kt", "fun main() {}");
        assert_eq!(find_source(root, "shop.Order", None), Some(java.clone()));
        assert_eq!(find_source(root, "shop.Order$Line", None), Some(java));
        assert_eq!(find_source(root, "shop.Cart", None), Some(kt));
        assert_eq!(find_source(root, "MainKt", Some("Main.kt")), Some(main));
        assert_eq!(find_source(root, "shop.Missing", None), None);
        // Class lists name file facades without a file.
        let util = file("src/main/kotlin/shop/Util.kt", "package shop\n\nfun tax() = 1\n");
        let named = file("src/main/kotlin/shop/Prices.kt", "@file:JvmName(\"PriceTools\")\npackage shop\n");
        assert_eq!(find_source(root, "shop.UtilKt", None), Some(util));
        assert_eq!(find_source(root, "shop.PriceTools", None), Some(named));
    }

    #[test]
    fn a_kotlin_file_facade_finds_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let file = |rel: &str, text: &str| {
            let p = root.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, text).unwrap();
            p
        };
        let main = file("src/main/kotlin/shop/Main.kt", "package shop\n\nfun main() {}\n");
        let named = file("src/main/kotlin/shop/Util.kt", "@file:JvmName(\"Helpers\")\npackage shop\n\nfun help() {}\n");
        assert_eq!(find_source(root, "shop.MainKt", None), Some(main));
        assert_eq!(find_source(root, "shop.Helpers", None), Some(named));
    }

    #[test]
    fn numbers() {
        assert_eq!(size(512), "512 B");
        assert_eq!(size(1536), "1.5 KB");
        assert_eq!(size(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(delta(Some(3)), "+3");
        assert_eq!(delta(Some(-2)), "-2");
        assert_eq!(delta(Some(0)), "");
        assert_eq!(delta(None), "");
        let obj = JvmValue::Object { id: 0x1f, type_name: "shop.Order".into() };
        assert_eq!(value_text(&obj), "Order@1f");
        let arr = JvmValue::Array { id: 2, type_name: "int[]".into(), length: 3 };
        assert_eq!(value_text(&arr), "int[3]@2");
    }
}
