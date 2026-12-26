//! The Logcat tool window (`features/logcat`): what an Android device prints, through `adb logcat` (`ide-android`),
//! live, with its time, pid, tag and message coloured by level. The device picker lists what `adb devices -l` reports;
//! one stream runs for the chosen device, off the UI thread, and stops when another device is chosen or the window goes.
//! The picker also starts the SDK's Android Virtual Devices, and watches the emulator once it is online.
//! On macOS the booted iOS Simulators are listed too, and their unified log reads like an Android one.
//! A minimum level and a filter expression (`query`) narrow the lines; filters used before are kept across restarts.
//! The lines shown can be saved, and the selected ones copied, in `adb logcat -v threadtime` form.

pub mod query;

use crate::backend::Backend;
use crate::icons;
use crate::theme::{self, metrics};
use futures::StreamExt as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_android::{AndroidDevice, BootedSimulator, LogcatLevel, LogcatLine};
use ide_core::CancellationToken;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::links::{self, Link};

actions!(logcat, [OlderFilter, NewerFilter, CopyLines, SelectAllLines]);

/// Kept lines; a chatty device must not grow the buffer without bound.
pub const MAX_LINES: usize = 20_000;
/// Filters remembered, newest first.
const MAX_HISTORY: usize = 20;
const HISTORY_KEY: &str = "logcatFilters";
const WRAP_KEY: &str = "logcatSoftWrap";
/// How often the device's process table is read again while a `package:` filter is on: a restarted app gets a new pid.
const PROCESSES_EVERY: Duration = Duration::from_secs(2);
/// How often `adb devices` is asked while an emulator starts, and how long it may take to come online.
/// Polls of `adb devices` that must all miss the watched device before it is deselected.
const GONE_POLLS: u8 = 3;
const BOOT_POLL: Duration = Duration::from_secs(2);
const BOOT_WAIT: Duration = Duration::from_secs(300);
/// Picker row ids of the AVDs start here, after the devices and simulators.
const AVD_ROW: usize = 1 << 20;
/// How long quitting waits for `adb logcat` to be killed: the app's own exit would leave it running.
const QUIT_WAIT: Duration = Duration::from_millis(150);

/// The levels the filter offers as a minimum, least severe first.
pub const LEVELS: [LogcatLevel; 6] = [
    LogcatLevel::Verbose,
    LogcatLevel::Debug,
    LogcatLevel::Info,
    LogcatLevel::Warn,
    LogcatLevel::Error,
    LogcatLevel::Fatal,
];

pub fn level_name(level: LogcatLevel) -> &'static str {
    match level {
        LogcatLevel::Verbose => "Verbose",
        LogcatLevel::Debug => "Debug",
        LogcatLevel::Info => "Info",
        LogcatLevel::Warn => "Warn",
        LogcatLevel::Error => "Error",
        LogcatLevel::Fatal => "Fatal",
        LogcatLevel::Unknown => "Unknown",
    }
}

/// Puts `query` at the front of `history` (an empty one is not worth remembering).
pub fn remember(history: &mut Vec<String>, query: &str) {
    let text = query.trim();
    if text.is_empty() {
        return;
    }
    history.retain(|q| q != text);
    history.insert(0, text.to_owned());
    history.truncate(MAX_HISTORY);
}

/// A line plus the identity the list needs: old lines leave from the front, so an index is not stable.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: u64,
    pub line: Rc<LogcatLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Running,
    /// The stream stopped with this message.
    Stopped(String),
}

/// "11-04 12:52:39.123" → "12:52:39.123": the date is the same for the whole session.
pub fn short_time(time: &str) -> &str {
    time.get(6..).filter(|_| time.len() > 6).unwrap_or(time)
}

/// Picker value of a simulator; an Android serial never starts with it.
pub const IOS_PREFIX: &str = "ios:";

/// The simulator UDID a picker value names, or `None` for an Android serial.
pub fn simulator_udid(serial: &str) -> Option<&str> {
    serial.strip_prefix(IOS_PREFIX)
}

/// What the picker shows for a simulator: its name and runtime. Simulators often share a name, so the UDID's start
/// is the row's detail.
pub fn simulator_label(sim: &BootedSimulator) -> String {
    format!("{} ({} Simulator)", sim.name, sim.runtime)
}

/// What the picker shows for a device: its model and serial, and why it cannot be used when it cannot.
pub fn device_label(device: &AndroidDevice) -> String {
    match &device.model {
        Some(model) if !model.trim().is_empty() => format!("{model} ({})", device.serial),
        _ => device.serial.clone(),
    }
}

/// A line as `adb logcat -v threadtime` prints it, so a saved or copied log reads like one taken with adb; each line
/// of a multi-line message gets the header again, as logcat does. A line logcat printed unformatted stays as it was.
pub fn format_line(line: &LogcatLine) -> String {
    if line.time.is_empty() && line.level == LogcatLevel::Unknown {
        return line.message.clone();
    }
    let head = format!("{} {:>5} {:>5} {} {:<8}: ", line.time, line.pid, line.tid, line.level.letter(), line.tag);
    line.message.split('\n').map(|m| format!("{head}{m}")).collect::<Vec<_>>().join("\n")
}

/// Lines in [`format_line`] form, one per line, ending with a newline.
pub fn format_lines<'a>(lines: impl IntoIterator<Item = &'a LogcatLine>) -> String {
    lines.into_iter().map(|l| format_line(l) + "\n").collect()
}

/// What the picker shows for an AVD: its name as Android Studio shows it, `Pixel_7_API_35` → `Pixel 7 API 35`.
pub fn avd_label(avd: &str) -> String {
    avd.replace('_', " ")
}

/// The text colour of a line of `level`, as Android Studio: errors red, warnings amber, info plain, the rest muted.
pub fn level_color(level: LogcatLevel, p: &theme::Palette) -> Hsla {
    match level {
        LogcatLevel::Verbose | LogcatLevel::Debug | LogcatLevel::Unknown => p.fg_subtle,
        LogcatLevel::Info => p.fg,
        LogcatLevel::Warn => p.warning,
        LogcatLevel::Error | LogcatLevel::Fatal => p.danger,
    }
}

/// Writes `text` to a file next to `path` and renames it over `path` once it is complete: a write that fails
/// (a full disk) leaves the file that was there as it was.
pub fn write_replacing(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    let name = path.file_name().map_or_else(|| "log".into(), |n| n.to_string_lossy().into_owned());
    let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let written = std::fs::File::create(&temp).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        file.sync_all()
    });
    match written.and_then(|()| std::fs::rename(&temp, path)) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(&temp);
            Err(e)
        }
    }
}

/// The running `adb logcat`: dropping it cancels the stream, which kills the process.
struct Stream {
    cancel: CancellationToken,
    /// Hangs up when the stream's thread is done, its process killed.
    done: std::sync::mpsc::Receiver<()>,
    /// Its entry in [`live_streams`].
    id: u64,
    _task: Task<()>,
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.cancel.cancel();
        live_streams::remove(self.id);
    }
}

/// What a stream's thread has read and the panel not yet taken: at most a buffer's worth, the oldest dropped first.
#[derive(Default)]
pub struct Inbox {
    pub lines: VecDeque<LogcatLine>,
    pub dropped: usize,
    pub end: Option<Result<(), String>>,
}

impl Inbox {
    pub fn push(&mut self, batch: Vec<LogcatLine>, cap: usize) {
        self.lines.extend(batch);
        if self.lines.len() > cap {
            let over = self.lines.len() - cap;
            self.lines.drain(..over);
            self.dropped += over;
        }
    }
}

/// Every running stream, so an exit that skips the app's quit (a SIGTERM) still ends their `adb logcat`.
mod live_streams {
    use ide_core::CancellationToken;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    type Live = (u64, CancellationToken, Arc<AtomicBool>);
    static LIVE: Mutex<Vec<Live>> = Mutex::new(Vec::new());
    static NEXT: AtomicU64 = AtomicU64::new(0);

    pub(super) fn add(cancel: CancellationToken, ended: Arc<AtomicBool>) -> u64 {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        LIVE.lock().unwrap_or_else(|e| e.into_inner()).push((id, cancel, ended));
        id
    }

    pub(super) fn remove(id: u64) {
        LIVE.lock().unwrap_or_else(|e| e.into_inner()).retain(|(i, ..)| *i != id);
    }

    /// Cancels every stream and waits, at most `limit`, for their processes to be gone.
    pub fn stop_all(limit: Duration) {
        let live = std::mem::take(&mut *LIVE.lock().unwrap_or_else(|e| e.into_inner()));
        for (_, cancel, _) in &live {
            cancel.cancel();
        }
        let deadline = Instant::now() + limit;
        while live.iter().any(|(.., ended)| !ended.load(Ordering::Acquire)) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Ends every Logcat stream of the process (see [`live_streams`]); for exits that do not run the app's quit.
pub fn stop_streams(limit: Duration) {
    live_streams::stop_all(limit);
}

pub struct LogcatPanel {
    focus: FocusHandle,
    devices: Vec<AndroidDevice>,
    /// Booted iOS Simulators (macOS only; always empty elsewhere).
    simulators: Vec<BootedSimulator>,
    devices_error: Option<String>,
    loading_devices: bool,
    /// `adb -s` value of the device being watched.
    serial: Option<String>,
    paused: bool,
    status: Status,
    lines: VecDeque<Row>,
    /// Lines received while paused, applied on resume.
    pending: Vec<Row>,
    /// Lines the stream dropped because they came faster than the panel took them.
    dropped: usize,
    next_id: u64,
    list: ListState,
    /// The rows the list shows, in order: the lines that pass the filters.
    shown: Vec<Row>,
    stream: Option<Stream>,
    devices_task: Option<Task<()>>,
    started: bool,
    /// Where the device picker opened, while it is open.
    picker: Option<Point<Pixels>>,
    /// The least severe level shown.
    level: LogcatLevel,
    level_menu: Option<Point<Pixels>>,
    filter: Entity<InputState>,
    compiled: query::Filter,
    /// Filters used before, newest first; ↑/↓ in the box and the history menu walk it.
    history: Vec<String>,
    /// Where ↑/↓ are in the history, and the text typed before it; `None` while the box holds typed text.
    browse: Option<(usize, String)>,
    history_menu: Option<Point<Pixels>>,
    /// pid → process name on the watched device, while a `package:` filter needs it.
    processes: HashMap<i32, String>,
    processes_task: Option<Task<()>>,
    /// Polls in a row that did not list the watched device.
    missed_polls: u8,
    /// The open project, and the application ids of its Android modules (`package:mine`).
    root: Option<PathBuf>,
    mine: Vec<String>,
    mine_task: Option<Task<()>>,
    /// The selected rows: the ids of the row clicked first and of the row the selection extends to.
    selection: Option<(u64, u64)>,
    /// Where the row menu opened, while it is open.
    row_menu: Option<Point<Pixels>>,
    /// Long messages wrap; off, they are cut at the window's edge.
    wrap: bool,
    /// What the last Save or emulator start did, shown in the status bar.
    notice: Option<Result<String, String>>,
    /// The SDK's AVDs (`emulator -list-avds`), which the picker starts.
    avds: Vec<String>,
    /// The AVD being started, until its emulator is online or failed.
    starting: Option<String>,
    avd_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl LogcatPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        list.set_follow_mode(FollowMode::Tail);
        let filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter, e.g. tag:glide -message:bitmap level:error"));
        let subscriptions = vec![cx.subscribe_in(&filter, window, |this, _, event: &InputEvent, _, cx| match event {
            InputEvent::Change => {
                this.browse = None;
                this.query_changed(cx);
            }
            InputEvent::PressEnter { .. } => {
                this.browse = None;
                this.remember_filter(cx);
            }
            _ => {}
        })];
        cx.on_app_quit(|this, _| {
            if let Some(stream) = this.stream.take() {
                stream.cancel.cancel();
                let _ = stream.done.recv_timeout(QUIT_WAIT);
            }
            async {}
        })
        .detach();
        let data = Backend::data_dir(cx);
        let history = crate::session::ui_load(&data, HISTORY_KEY).unwrap_or_default();
        let wrap = crate::session::ui_load(&data, WRAP_KEY).unwrap_or(true);
        Self {
            focus: cx.focus_handle(),
            devices: Vec::new(),
            simulators: Vec::new(),
            devices_error: None,
            loading_devices: false,
            serial: None,
            paused: false,
            status: Status::Idle,
            lines: VecDeque::new(),
            pending: Vec::new(),
            dropped: 0,
            next_id: 0,
            list,
            shown: Vec::new(),
            stream: None,
            devices_task: None,
            started: false,
            picker: None,
            level: LogcatLevel::Verbose,
            level_menu: None,
            filter,
            compiled: query::Filter::default(),
            history,
            browse: None,
            history_menu: None,
            processes: HashMap::new(),
            processes_task: None,
            missed_polls: 0,
            root: None,
            mine: Vec::new(),
            mine_task: None,
            selection: None,
            row_menu: None,
            wrap,
            notice: None,
            avds: Vec::new(),
            starting: None,
            avd_task: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn level(&self) -> LogcatLevel {
        self.level
    }

    /// Shows the lines of `level` and above (and those logcat printed outside its format).
    pub fn set_level(&mut self, level: LogcatLevel, cx: &mut Context<Self>) {
        self.level = level;
        self.level_menu = None;
        self.refilter(cx);
    }

    pub fn filter_text(&self, cx: &App) -> String {
        self.filter.read(cx).value().to_string()
    }

    /// Why the filter expression is ignored, when it is.
    pub fn filter_error(&self) -> Option<&str> {
        self.compiled.error.as_deref()
    }

    pub fn history(&self) -> &[String] {
        &self.history
    }

    pub fn focus_filter(&self, window: &mut Window, cx: &mut App) {
        let focus = self.filter.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Types `text` into the filter box.
    pub fn set_filter(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.filter.update(cx, |f, cx| f.set_value(text.to_owned(), window, cx));
        self.query_changed(cx);
    }

    fn query_changed(&mut self, cx: &mut Context<Self>) {
        let text = self.filter_text(cx);
        self.compiled = query::compile(&text);
        self.watch_processes(cx);
        self.refilter(cx);
    }

    /// The project whose application ids `package:mine` stands for.
    pub fn set_root(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        if self.root == root {
            return;
        }
        self.root = root.clone();
        self.mine.clear();
        let Some(root) = root else { return };
        let ids = cx.background_spawn(async move {
            let mut ids: Vec<String> =
                crate::android::app_modules(&root).iter().filter_map(|m| m.package().map(str::to_owned)).collect();
            ids.dedup();
            ids
        });
        self.mine_task = Some(cx.spawn(async move |this, cx| {
            let ids = ids.await;
            this.update(cx, |this, cx| {
                this.mine = ids;
                if this.compiled.uses_package {
                    this.refilter(cx);
                }
            })
            .ok();
        }));
    }

    /// The application ids `package:mine` stands for.
    pub fn mine(&self) -> &[String] {
        &self.mine
    }

    pub fn processes(&self) -> &HashMap<i32, String> {
        &self.processes
    }

    /// Reads the device's process table now and every few seconds while a `package:` filter is on; stops otherwise.
    fn watch_processes(&mut self, cx: &mut Context<Self>) {
        let serial = self.serial.clone().filter(|s| simulator_udid(s).is_none());
        let Some(serial) = serial.filter(|_| self.compiled.uses_package) else {
            self.processes_task = None;
            return;
        };
        if self.processes_task.is_some() {
            return;
        }
        self.processes_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let who = serial.clone();
                let read = cx.background_spawn(async move { ide_android::processes(&who) }).await;
                let changed = this.update(cx, |this, cx| {
                    let Ok(list) = read else { return };
                    // Kept for the whole session: crash lines of a pid that has died still match its package.
                    let mut changed = false;
                    for (pid, name) in list {
                        if this.processes.get(&pid) != Some(&name) {
                            this.processes.insert(pid, name);
                            changed = true;
                        }
                    }
                    if changed {
                        this.refilter(cx);
                    }
                });
                if changed.is_err() {
                    break;
                }
                cx.background_executor().timer(PROCESSES_EVERY).await;
            }
        }));
    }

    /// Applies the filter in the box again and keeps it in the history (Enter, or picking one from the history):
    /// `age:` counts back from now, while the lines being read stay in view until then.
    pub fn remember_filter(&mut self, cx: &mut Context<Self>) {
        self.query_changed(cx);
        let text = self.filter_text(cx);
        // Another window may have remembered one since: add to what is stored, not to this window's copy.
        self.reload_history(cx);
        remember(&mut self.history, &text);
        crate::session::ui_store(&Backend::data_dir(cx), HISTORY_KEY, &self.history);
        cx.notify();
    }

    pub fn forget_filters(&mut self, cx: &mut Context<Self>) {
        self.history.clear();
        self.history_menu = None;
        crate::session::ui_store(&Backend::data_dir(cx), HISTORY_KEY, &self.history);
        cx.notify();
    }

    /// ↑ (`older`) walks back in the history, ↓ returns towards what was typed.
    pub fn recall(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.browse.is_none() {
            self.reload_history(cx);
        }
        if self.history.is_empty() {
            return;
        }
        let typed = self.filter_text(cx);
        let (at, draft) = match self.browse.take() {
            Some((at, draft)) => (Some(at), draft),
            None => (None, typed),
        };
        let next = match (at, older) {
            (None, true) => Some(0),
            (None, false) => None,
            (Some(i), true) => Some((i + 1).min(self.history.len() - 1)),
            (Some(0), false) => None,
            (Some(i), false) => Some(i - 1),
        };
        let text = next.map_or(draft.clone(), |i| self.history[i].clone());
        self.filter.update(cx, |f, cx| f.set_value(text, window, cx));
        self.query_changed(cx);
        self.browse = next.map(|i| (i, draft));
    }

    /// Another window may have remembered a filter since: the history is one for all of them.
    fn reload_history(&mut self, cx: &App) {
        self.history = crate::session::ui_load(&Backend::data_dir(cx), HISTORY_KEY).unwrap_or_default();
    }

    fn pick_history(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.history_menu = None;
        if let Some(text) = self.history.get(index).cloned() {
            self.browse = None;
            self.set_filter(&text, window, cx);
            self.remember_filter(cx);
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn devices(&self) -> &[AndroidDevice] {
        &self.devices
    }

    pub fn simulators(&self) -> &[BootedSimulator] {
        &self.simulators
    }

    pub fn devices_error(&self) -> Option<&str> {
        self.devices_error.as_deref()
    }

    pub fn loading_devices(&self) -> bool {
        self.loading_devices
    }

    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    /// The watched device when it is an Android one, not a simulator: what adb can be pointed at.
    pub fn android_serial(&self) -> Option<&str> {
        self.serial().filter(|s| simulator_udid(s).is_none())
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    /// The buffered lines, oldest first.
    pub fn lines(&self) -> Vec<LogcatLine> {
        self.lines.iter().map(|r| (*r.line).clone()).collect()
    }

    /// The lines the window shows, oldest first.
    pub fn shown(&self) -> Vec<LogcatLine> {
        self.shown.iter().map(|r| (*r.line).clone()).collect()
    }

    pub fn following(&self) -> bool {
        self.list.is_following_tail()
    }

    /// Asks `adb devices -l` again; the watched device stays chosen while it is still online.
    pub fn refresh_devices(&mut self, cx: &mut Context<Self>) {
        self.loading_devices = true;
        cx.notify();
        let list = cx.background_spawn(async move {
            let android = ide_android::devices().map_err(|e| e.message);
            let avds = ide_android::avds().unwrap_or_default();
            (android, ide_android::booted_simulators().unwrap_or_default(), avds)
        });
        self.devices_task = Some(cx.spawn(async move |this, cx| {
            let (android, simulators, avds) = list.await;
            this.update(cx, |this, cx| {
                this.avds = avds;
                this.set_devices(android, simulators, cx)
            })
            .ok();
        }));
    }

    /// Takes fresh device lists, keeping the watched device while it is still there. adb missing is only an error
    /// when there are no simulators to show instead.
    pub fn set_devices(
        &mut self,
        android: Result<Vec<AndroidDevice>, String>,
        simulators: Vec<BootedSimulator>,
        cx: &mut Context<Self>,
    ) {
        self.loading_devices = false;
        let (devices, error) = match android {
            Ok(devices) => (devices, None),
            Err(message) => (Vec::new(), simulators.is_empty().then_some(message)),
        };
        let usable: Vec<String> = devices
            .iter()
            .filter(|d| d.is_online())
            .map(|d| d.serial.clone())
            .chain(simulators.iter().map(|s| format!("{IOS_PREFIX}{}", s.udid)))
            .collect();
        self.devices = devices;
        self.simulators = simulators;
        self.devices_error = error;
        let keep = self.serial.clone().filter(|s| usable.contains(s));
        if keep.is_some() {
            self.missed_polls = 0;
        } else if self.serial.is_some() && self.missed_polls + 1 < GONE_POLLS {
            // One failed or empty `adb devices` is a hiccup: the device keeps its log until it stays gone.
            self.missed_polls += 1;
            cx.notify();
            return;
        }
        self.select(keep.or_else(|| usable.first().cloned()), cx);
        cx.notify();
    }

    pub fn avds(&self) -> &[String] {
        &self.avds
    }

    pub fn starting(&self) -> Option<&str> {
        self.starting.as_deref()
    }

    pub fn notice(&self) -> Option<&Result<String, String>> {
        self.notice.as_ref()
    }

    /// Starts AVD `avd` with the SDK's emulator, off the UI thread, and watches the emulator once `adb` lists it
    /// online. An emulator that exits at once (a missing system image, the AVD already running) says why.
    pub fn start_avd(&mut self, avd: String, cx: &mut Context<Self>) {
        if self.starting.is_some() {
            return;
        }
        self.starting = Some(avd.clone());
        self.notice = Some(Ok(format!("Starting {}\u{2026}", avd_label(&avd))));
        cx.notify();
        let before: HashSet<String> = self.devices.iter().map(|d| d.serial.clone()).collect();
        self.avd_task = Some(cx.spawn(async move |this, cx| {
            let name = avd.clone();
            let launched = cx.background_spawn(async move { ide_android::launch_emulator(&name) }).await;
            if let Err(e) = launched {
                this.update(cx, |this, cx| {
                    this.starting = None;
                    this.notice = Some(Err(format!("{} did not start: {}", avd_label(&avd), e.message)));
                    cx.notify()
                })
                .ok();
                return;
            }
            let end = Instant::now() + BOOT_WAIT;
            loop {
                // Another emulator can come online meanwhile: the one that runs this AVD is the one it says.
                let (before, wanted) = (before.clone(), avd.clone());
                let (android, online) = cx
                    .background_spawn(async move {
                        let android = ide_android::devices().map_err(|e| e.message);
                        let online = android.as_ref().ok().and_then(|list| {
                            list.iter()
                                .filter(|d| {
                                    d.is_online() && d.serial.starts_with("emulator-") && !before.contains(&d.serial)
                                })
                                .find(|d| ide_android::emulator_avd(&d.serial).ok().flatten() == Some(wanted.clone()))
                                .map(|d| d.serial.clone())
                        });
                        (android, online)
                    })
                    .await;
                let done = this.update(cx, |this, cx| {
                    let simulators = this.simulators.clone();
                    this.set_devices(android, simulators, cx);
                    if let Some(serial) = online {
                        this.starting = None;
                        this.notice = None;
                        this.select(Some(serial), cx);
                        true
                    } else if Instant::now() > end {
                        this.starting = None;
                        this.notice = Some(Err(format!("{} did not come online", avd_label(&avd))));
                        cx.notify();
                        true
                    } else {
                        false
                    }
                });
                if !matches!(done, Ok(false)) {
                    break;
                }
                cx.background_executor().timer(BOOT_POLL).await;
            }
        }));
    }

    /// Watches `serial` (an online device of the list), or nothing.
    pub fn select(&mut self, serial: Option<String>, cx: &mut Context<Self>) {
        // A stream that ended (device unplugged and back) starts again.
        if self.serial == serial && (serial.is_none() || self.status == Status::Running) {
            return;
        }
        if self.serial != serial {
            self.clear(cx);
            // Another device's log: `age:` counts anew.
            self.compiled = query::compile(&self.filter_text(cx));
        }
        let resume = self.serial == serial && !self.lines.is_empty();
        self.serial = serial.clone();
        self.stream = None;
        self.status = Status::Idle;
        self.processes.clear();
        self.processes_task = None;
        if let Some(serial) = serial {
            self.start(serial, resume, cx);
            self.watch_processes(cx);
        }
        cx.notify();
    }

    fn start(&mut self, serial: String, resume: bool, cx: &mut Context<Self>) {
        let cancel = CancellationToken::new();
        // The thread queues lines in a bounded inbox and wakes the panel; it never waits for the panel, so neither it
        // nor the pipe reader before it falls behind a device that logs faster than the panel shows.
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let (wake, mut woken) = futures::channel::mpsc::channel::<()>(1);
        let (who, stop) = (serial, cancel.clone());
        let (finished, done) = std::sync::mpsc::channel::<()>();
        let ended = Arc::new(AtomicBool::new(false));
        let id = live_streams::add(cancel.clone(), ended.clone());
        let queue = inbox.clone();
        // `adb logcat` runs until cancelled: a thread of its own, not one of the shared background workers.
        std::thread::Builder::new()
            .name("logcat".into())
            .spawn(move || {
                let mut signal = wake.clone();
                let mut send = |batch| {
                    queue.lock().unwrap_or_else(|e| e.into_inner()).push(batch, MAX_LINES);
                    let _ = signal.try_send(());
                };
                let result = match simulator_udid(&who) {
                    Some(udid) => ide_android::simulator_log(udid, &stop, &mut send),
                    None => ide_android::logcat(&who, false, resume, &stop, &mut send),
                };
                queue.lock().unwrap_or_else(|e| e.into_inner()).end = Some(result.map_err(|e| e.message));
                let mut wake = wake;
                let _ = wake.try_send(());
                ended.store(true, Ordering::Release);
                drop(finished);
            })
            .ok();
        self.status = Status::Running;
        let task = cx.spawn(async move |this, cx| {
            while woken.next().await.is_some() {
                let (batch, dropped, end) = {
                    let mut inbox = inbox.lock().unwrap_or_else(|e| e.into_inner());
                    (std::mem::take(&mut inbox.lines), std::mem::take(&mut inbox.dropped), inbox.end.take())
                };
                let alive = this
                    .update(cx, |this, cx| {
                        this.dropped += dropped;
                        if !batch.is_empty() {
                            this.append(batch.into(), cx);
                        }
                        if let Some(result) = end {
                            // A simulator's stream ends when it shuts down: it leaves the picker.
                            if result.is_ok() && this.serial.as_deref().is_some_and(|s| simulator_udid(s).is_some()) {
                                this.refresh_devices(cx);
                            }
                            this.status = match result {
                                Ok(()) => Status::Idle,
                                Err(message) => Status::Stopped(message),
                            };
                            cx.notify();
                        }
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        });
        self.stream = Some(Stream { cancel, done, id, _task: task });
    }

    /// Lines the stream read faster than the panel took them, and dropped (the oldest first).
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Applies a stream batch. While paused the lines wait instead, so resuming shows what happened meanwhile.
    pub fn append(&mut self, batch: Vec<LogcatLine>, cx: &mut Context<Self>) {
        let rows: Vec<Row> = batch
            .into_iter()
            .map(|line| {
                self.next_id += 1;
                Row { id: self.next_id, line: Rc::new(line) }
            })
            .collect();
        if self.paused {
            self.pending.extend(rows);
            if self.pending.len() > MAX_LINES {
                self.pending.drain(..self.pending.len() - MAX_LINES);
            }
            return;
        }
        self.push(rows);
        cx.notify();
    }

    fn push(&mut self, rows: Vec<Row>) {
        let passing: Vec<Row> = rows.iter().filter(|r| self.passes(&r.line)).cloned().collect();
        self.lines.extend(rows);
        let at = self.shown.len();
        self.shown.extend(passing);
        self.list.splice(at..at, self.shown.len() - at);
        if self.lines.len() > MAX_LINES {
            self.lines.drain(..self.lines.len() - MAX_LINES);
            let first = self.lines.front().map_or(u64::MAX, |r| r.id);
            let gone = self.shown.iter().take_while(|r| r.id < first).count();
            if gone > 0 {
                self.shown.drain(..gone);
                self.list.splice(0..gone, 0);
            }
        }
    }

    /// Whether a line passes the filters of the window.
    fn passes(&self, line: &LogcatLine) -> bool {
        let lookup = query::Lookup { processes: Some(&self.processes), mine: &self.mine, now: None };
        query::at_least(line.level, self.level) && self.compiled.test(line, &lookup)
    }

    /// Shows the lines that pass the filters again, after a filter changed.
    fn refilter(&mut self, cx: &mut Context<Self>) {
        let shown: Vec<Row> = self.lines.iter().filter(|r| self.passes(&r.line)).cloned().collect();
        if shown.iter().map(|r| r.id).eq(self.shown.iter().map(|r| r.id)) {
            return;
        }
        self.shown = shown;
        self.list.reset(self.shown.len());
        if self.list.is_following_tail() {
            self.list.scroll_to_end();
        }
        cx.notify();
    }

    pub fn set_paused(&mut self, paused: bool, cx: &mut Context<Self>) {
        self.paused = paused;
        if !paused && !self.pending.is_empty() {
            let rows = std::mem::take(&mut self.pending);
            self.push(rows);
        }
        cx.notify();
    }

    /// Empties the view (the device's own buffer stays).
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.lines.clear();
        self.pending.clear();
        self.selection = None;
        self.refilter(cx);
    }

    /// Scroll to End: back to the last line, following it again.
    pub fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.list.set_follow_mode(FollowMode::Tail);
        self.list.scroll_to_end();
        cx.notify();
    }

    /// Click selects a row; Shift-click extends the selection from the row clicked before.
    pub fn select_row(&mut self, id: u64, extend: bool, cx: &mut Context<Self>) {
        self.selection = match self.selection {
            Some((anchor, _)) if extend => Some((anchor, id)),
            _ => Some((id, id)),
        };
        cx.notify();
    }

    pub fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selection = self.shown.first().zip(self.shown.last()).map(|(a, b)| (a.id, b.id));
        cx.notify();
    }

    fn is_selected(&self, id: u64) -> bool {
        self.selection.is_some_and(|(a, b)| (a.min(b)..=a.max(b)).contains(&id))
    }

    /// The ids of the shown rows, in order ([`Self::select_row`] takes one).
    pub fn shown_ids(&self) -> Vec<u64> {
        self.shown.iter().map(|r| r.id).collect()
    }

    /// The selected lines that are still shown, in order.
    pub fn selected_lines(&self) -> Vec<LogcatLine> {
        self.shown.iter().filter(|r| self.is_selected(r.id)).map(|r| (*r.line).clone()).collect()
    }

    /// Copies the selected lines in threadtime form; `false` when nothing is selected.
    pub fn copy_selection(&self, cx: &mut App) -> bool {
        let lines = self.selected_lines();
        if lines.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(format_lines(&lines).trim_end_matches('\n').to_owned()));
        true
    }

    /// Writes the lines that pass the filters, in threadtime form.
    pub fn save_to(&self, path: &std::path::Path) -> std::io::Result<()> {
        write_replacing(path, &format_lines(self.shown.iter().map(|r| &*r.line)))
    }

    /// Asks where to save the shown lines, then writes them.
    fn ask_save(&mut self, cx: &mut Context<Self>) {
        let dir = self.root.clone().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
        let device = self.serial.as_deref().map_or("logcat".to_owned(), |s| s.replace(['/', '\\', ':'], "_"));
        let asked = cx.prompt_for_new_path(&dir, Some(&format!("{device}.txt")));
        let text = format_lines(self.shown.iter().map(|r| &*r.line));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            let written = cx.background_spawn({
                let path = path.clone();
                async move { write_replacing(&path, &text) }
            });
            let notice = match written.await {
                Ok(()) => Ok(format!("Saved to {}", path.display())),
                Err(e) => Err(format!("Could not save {}: {e}", path.display())),
            };
            this.update(cx, |this, cx| {
                this.notice = Some(notice);
                cx.notify()
            })
            .ok();
        })
        .detach();
    }

    pub fn wrap(&self) -> bool {
        self.wrap
    }

    /// Soft-Wrap: long messages wrap, or are cut at the edge; remembered across restarts.
    pub fn set_wrap(&mut self, wrap: bool, cx: &mut Context<Self>) {
        self.wrap = wrap;
        crate::session::ui_store(&Backend::data_dir(cx), WRAP_KEY, &wrap);
        self.list.remeasure();
        cx.notify();
    }

    pub fn picker_rows(&self) -> Vec<crate::ctxpop::Row> {
        use crate::ctxpop::Row as Item;
        let mut rows: Vec<Item> = self
            .devices
            .iter()
            .enumerate()
            .map(|(i, d)| {
                let row = Item::data(i, device_label(d))
                    .active(self.serial.as_deref() == Some(d.serial.as_str()))
                    .when(d.is_online());
                if d.is_online() { row } else { row.hint(&d.state) }
            })
            .collect();
        let first = self.devices.len();
        rows.extend(self.simulators.iter().enumerate().map(|(i, sim)| {
            let value = format!("{IOS_PREFIX}{}", sim.udid);
            Item::data(first + i, simulator_label(sim))
                .active(self.serial.as_deref() == Some(value.as_str()))
                .hint(sim.udid.get(..8).unwrap_or(&sim.udid))
        }));
        if rows.is_empty() {
            rows.push(Item::item(usize::MAX, "No devices").when(false));
        }
        if !self.avds.is_empty() {
            rows.push(Item::Sep);
            rows.extend(self.avds.iter().enumerate().map(|(i, avd)| {
                let starting = self.starting.as_deref() == Some(avd.as_str());
                Item::data(AVD_ROW + i, avd_label(avd)).when(self.starting.is_none()).hint(if starting {
                    "Starting\u{2026}"
                } else {
                    "Start"
                })
            }));
        }
        rows
    }

    pub fn pick(&mut self, index: usize, cx: &mut Context<Self>) {
        self.picker = None;
        if let Some(avd) = index.checked_sub(AVD_ROW).and_then(|i| self.avds.get(i)) {
            let avd = avd.clone();
            self.start_avd(avd, cx);
        } else if let Some(device) = self.devices.get(index).filter(|d| d.is_online()) {
            let serial = device.serial.clone();
            self.select(Some(serial), cx);
        } else if let Some(sim) = index.checked_sub(self.devices.len()).and_then(|i| self.simulators.get(i)) {
            let serial = format!("{IOS_PREFIX}{}", sim.udid);
            self.select(Some(serial), cx);
        }
        cx.notify();
    }

    fn render_row(&self, row: &Row, this: &Entity<Self>, cx: &App) -> AnyElement {
        let p = theme::palette(cx);
        let line = &row.line;
        let color = level_color(line.level, p);
        let id = row.id;
        let (select, menu) = (this.clone(), this.clone());
        div()
            .w_full()
            .px_2()
            .flex()
            .flex_row()
            .gap_2()
            .text_color(color)
            .map(|d| if self.is_selected(id) { d.bg(p.selected) } else { d.hover(|d| d.bg(p.hover)) })
            .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, window, cx| {
                select.update(cx, |this, cx| {
                    window.focus(&this.focus, cx);
                    this.select_row(id, e.modifiers.shift, cx)
                })
            })
            .on_mouse_down(MouseButton::Right, move |e: &MouseDownEvent, window, cx| {
                menu.update(cx, |this, cx| {
                    window.focus(&this.focus, cx);
                    if !this.is_selected(id) {
                        this.select_row(id, false, cx);
                    }
                    this.row_menu = Some(e.position);
                    cx.notify()
                })
            })
            .child(div().flex_none().w(px(92.)).text_color(p.fg_subtle).child(short_time(&line.time).to_owned()))
            .child(div().flex_none().w(px(44.)).flex().justify_end().text_color(p.fg_subtle).child(if line.pid == 0 {
                String::new()
            } else {
                line.pid.to_string()
            }))
            .child(div().flex_none().max_w(px(180.)).truncate().text_color(p.fg_muted).child(line.tag.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(line.level == LogcatLevel::Fatal, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .when(!self.wrap, |d| d.truncate())
                    .child(self.message(
                        id,
                        if self.wrap {
                            line.message.clone()
                        } else {
                            // Cut, a multi-line message shows its first line.
                            line.message.split('\n').next().unwrap_or_default().to_owned()
                        },
                        this,
                        cx,
                    )),
            )
            .into_any_element()
    }

    /// The message, its stack frames as links to their source.
    fn message(&self, id: u64, text: String, this: &Entity<Self>, cx: &App) -> AnyElement {
        let frames = frames(&text);
        if frames.is_empty() {
            return text.into_any_element();
        }
        let link = theme::palette(cx).link;
        let style = HighlightStyle {
            color: Some(link),
            underline: Some(UnderlineStyle { thickness: px(1.), color: Some(link), wavy: false }),
            ..Default::default()
        };
        let (ranges, links): (Vec<_>, Vec<_>) = frames.into_iter().unzip();
        let styled = StyledText::new(text).with_highlights(ranges.iter().map(|r| (r.clone(), style)));
        let this = this.clone();
        InteractiveText::new(("logcat-frames", id), styled)
            .on_click(ranges, move |i, _, cx| {
                let link = links[i].clone();
                this.update(cx, |_, cx| cx.emit(FrameClicked(link)));
            })
            .into_any_element()
    }
}

/// The stack frames in `message`, by byte range.
pub fn frames(message: &str) -> Vec<(std::ops::Range<usize>, Link)> {
    let mut at = 0;
    let mut out = Vec::new();
    for line in message.split('\n') {
        // A link counts characters.
        let byte = |n: usize| at + line.char_indices().nth(n).map_or(line.len(), |(i, _)| i);
        for link in links::find_links(line) {
            if matches!(&link, Link::File { target, .. } if target.by_name) {
                let (start, end) = link.range();
                out.push((byte(start)..byte(end), link));
            }
        }
        at += line.len() + 1;
    }
    out
}

/// A click on a stack frame of a message.
pub struct FrameClicked(pub Link);

impl EventEmitter<FrameClicked> for LogcatPanel {}

fn tool_button(id: &'static str, icon: &'static str, tip: &'static str, pressed: bool, cx: &App) -> Stateful<Div> {
    let p = theme::palette(cx);
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .cursor_pointer()
        .when(pressed, |d| d.bg(p.selected))
        .hover(|d| d.bg(p.hover))
        .tooltip(theme::tooltip(tip))
        .child(icons::icon(icon, metrics::ICON, cx))
}

impl Focusable for LogcatPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for LogcatPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started {
            self.started = true;
            self.refresh_devices(cx);
        }
        let p = *theme::palette(cx);
        let chosen = self
            .serial
            .as_ref()
            .and_then(|s| {
                self.devices.iter().find(|d| &d.serial == s).map(device_label).or_else(|| {
                    let udid = simulator_udid(s)?;
                    self.simulators.iter().find(|sim| sim.udid == udid).map(simulator_label)
                })
            })
            .unwrap_or_else(|| "No devices".to_owned());
        let picker = div()
            .id("logcat-device")
            .debug_selector(|| "logcat-device".to_owned())
            .h(px(24.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .min_w_0()
            .max_w(px(260.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .tooltip(theme::tooltip("Device"))
            .child(div().min_w_0().truncate().child(chosen))
            .child(icons::icon("chevron-down", metrics::ICON, cx))
            .on_click(cx.listener(|this, _, window, cx| {
                this.picker = Some(window.mouse_position());
                cx.notify()
            }));
        let toolbar = div()
            .flex_none()
            .h(px(30.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .border_b_1()
            .border_color(p.border)
            .child(picker)
            .child(
                div()
                    .id("logcat-level")
                    .debug_selector(|| "logcat-level".to_owned())
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .flex_none()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .tooltip(theme::tooltip("Minimum Level"))
                    .child(level_name(self.level))
                    .child(icons::icon("chevron-down", metrics::ICON, cx))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.level_menu = Some(window.mouse_position());
                        cx.notify()
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .key_context("LogcatFilter")
                    .on_action(cx.listener(|this, _: &OlderFilter, window, cx| this.recall(true, window, cx)))
                    .on_action(cx.listener(|this, _: &NewerFilter, window, cx| this.recall(false, window, cx)))
                    .when(self.compiled.error.is_some(), |d| {
                        d.rounded(metrics::control_radius()).border_1().border_color(p.danger)
                    })
                    .child(Input::new(&self.filter).small()),
            )
            .child(tool_button("logcat-history", "search", "Filter History", false, cx).on_click(cx.listener(
                |this, _, window, cx| {
                    this.reload_history(cx);
                    this.history_menu = (!this.history.is_empty()).then(|| window.mouse_position());
                    cx.notify()
                },
            )))
            .child(
                tool_button(
                    "logcat-pause",
                    if self.paused { "resume" } else { "pause" },
                    if self.paused { "Resume" } else { "Pause" },
                    self.paused,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let paused = !this.paused;
                    this.set_paused(paused, cx)
                })),
            )
            .child(
                tool_button(
                    "logcat-end",
                    "scroll-to-end",
                    if self.following() { "Following the End" } else { "Scroll to End" },
                    self.following(),
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.scroll_to_end(cx))),
            )
            .child(tool_button("logcat-wrap", "soft-wrap", "Soft-Wrap", self.wrap, cx).on_click(cx.listener(
                |this, _, _, cx| {
                    let wrap = !this.wrap;
                    this.set_wrap(wrap, cx)
                },
            )))
            .child(
                tool_button("logcat-save", "export", "Save Log\u{2026}", false, cx)
                    .when(!self.shown.is_empty(), |d| d.on_click(cx.listener(|this, _, _, cx| this.ask_save(cx)))),
            )
            .child(
                tool_button("logcat-clear", "trash", "Clear", false, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.clear(cx))),
            )
            .child(
                tool_button("logcat-refresh", "refresh", "Refresh Devices", false, cx)
                    .when(!self.loading_devices, |d| {
                        d.on_click(cx.listener(|this, _, _, cx| this.refresh_devices(cx)))
                    }),
            );
        let empty = |title: &str, detail: &str| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .px_4()
                .child(div().text_color(p.fg).child(title.to_owned()))
                .child(div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(detail.to_owned()))
                .into_any_element()
        };
        let body = if let Some(error) = &self.devices_error {
            empty("No Android devices", error)
        } else if self.devices.is_empty() && self.simulators.is_empty() {
            empty(
                if self.loading_devices { "Looking for devices\u{2026}" } else { "No Android devices" },
                if self.avds.is_empty() {
                    "Connect a device over USB, or start an emulator. Logcat uses the Android SDK's adb."
                } else {
                    "Connect a device over USB, or start an emulator from the device list."
                },
            )
        } else if self.shown.is_empty() {
            empty(if self.lines.is_empty() { "Waiting for output\u{2026}" } else { "No lines match the filter" }, "")
        } else {
            let this = cx.entity();
            list(self.list.clone(), move |i, _, cx| {
                let panel = this.read(cx);
                match panel.shown.get(i) {
                    Some(row) => panel.render_row(row, &this, cx),
                    None => div().into_any_element(),
                }
            })
            .flex_1()
            .min_h_0()
            .font_family(theme::CODE_FONT)
            .text_size(metrics::fs_code())
            .into_any_element()
        };
        let count = if self.shown.len() == self.lines.len() {
            self.lines.len().to_string()
        } else {
            format!("{} / {}", self.shown.len(), self.lines.len())
        };
        let status = div()
            .flex_none()
            .h(px(22.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(p.border)
            .text_size(metrics::fs_small())
            .text_color(p.fg_muted)
            .child(match &self.status {
                Status::Running => "Streaming",
                Status::Stopped(_) => "Stopped",
                Status::Idle => "Idle",
            })
            .when(self.paused, |d| d.child(div().text_color(p.warning).child("Paused")))
            .when_some(self.compiled.error.clone(), |d, error| {
                d.child(div().min_w_0().truncate().text_color(p.danger).child(format!("Filter ignored: {error}")))
            })
            .child(div().flex_1())
            .when_some(self.notice.clone(), |d, notice| {
                let (text, color) = match notice {
                    Ok(text) => (text, p.fg_muted),
                    Err(text) => (text, p.danger),
                };
                d.child(div().min_w_0().truncate().text_color(color).child(text))
            })
            .when_some(
                match &self.status {
                    Status::Stopped(message) => Some(message.clone()),
                    _ => None,
                },
                |d, message| d.child(div().min_w_0().truncate().text_color(p.danger).child(message)),
            )
            .child(count);
        let rows = self.picker_rows();
        let menu = self.picker.map(|at| {
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "logcat-devices",
                at,
                &rows,
                move |i| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| panel.update(cx, |this, cx| this.pick(i, cx)))
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.picker = None;
                        cx.notify()
                    })
                },
                cx,
            )
        });
        let levels: Vec<crate::ctxpop::Row> = LEVELS
            .iter()
            .enumerate()
            .map(|(i, l)| crate::ctxpop::Row::item(i, level_name(*l)).active(*l == self.level))
            .collect();
        let level_menu = self.level_menu.map(|at| {
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "logcat-levels",
                at,
                &levels,
                move |i| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| panel.update(cx, |this, cx| this.set_level(LEVELS[i], cx)))
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.level_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
        });
        let mut past: Vec<crate::ctxpop::Row> =
            self.history.iter().enumerate().map(|(i, q)| crate::ctxpop::Row::data(i, q.clone())).collect();
        past.push(crate::ctxpop::Row::Sep);
        past.push(crate::ctxpop::Row::item(usize::MAX, "Clear History"));
        let history_menu = self.history_menu.map(|at| {
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "logcat-history-menu",
                at,
                &past,
                move |i| {
                    let panel = pick.clone();
                    Box::new(move |_, window, cx| {
                        panel.update(cx, |this, cx| {
                            if i == usize::MAX { this.forget_filters(cx) } else { this.pick_history(i, window, cx) }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.history_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
        });
        let selected = self.shown.iter().any(|r| self.is_selected(r.id));
        let row_items = vec![
            crate::ctxpop::Row::item(0, "Copy").when(selected).hint(if cfg!(target_os = "macos") {
                "\u{2318}C"
            } else {
                "Ctrl+C"
            }),
            crate::ctxpop::Row::item(1, "Select All").hint(if cfg!(target_os = "macos") {
                "\u{2318}A"
            } else {
                "Ctrl+A"
            }),
            crate::ctxpop::Row::Sep,
            crate::ctxpop::Row::item(2, "Clear"),
        ];
        let row_menu = self.row_menu.map(|at| {
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "logcat-row-menu",
                at,
                &row_items,
                move |i| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            this.row_menu = None;
                            match i {
                                0 => {
                                    this.copy_selection(cx);
                                }
                                1 => this.select_all(cx),
                                _ => this.clear(cx),
                            }
                            cx.notify()
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.row_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
        });
        div()
            .id("logcat")
            .key_context("Logcat")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &CopyLines, _, cx| {
                this.copy_selection(cx);
            }))
            .on_action(cx.listener(|this, _: &SelectAllLines, _, cx| this.select_all(cx)))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(body)
            .child(status)
            .children(menu)
            .children(level_menu)
            .children(history_menu)
            .children(row_menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_that_outpaces_the_panel_keeps_a_bounded_inbox_and_counts_what_it_dropped() {
        let line = |n: usize| ide_android::parse_line(&format!("12-08 10:00:00.000     7     7 I T       : {n}"));
        let mut inbox = Inbox::default();
        for start in (0..50).step_by(10) {
            inbox.push((start..start + 10).map(line).collect(), 25);
        }
        assert_eq!(inbox.lines.len(), 25);
        assert_eq!(inbox.dropped, 25);
        assert_eq!(inbox.lines.front().map(|l| l.message.as_str()), Some("25"), "the oldest go first");
    }
    use core::prelude::v1::test;

    #[test]
    fn the_time_drops_the_date() {
        assert_eq!(short_time("11-04 12:52:39.123"), "12:52:39.123");
        assert_eq!(short_time(""), "");
    }

    #[test]
    fn a_device_is_named_by_its_model_and_serial() {
        let d = AndroidDevice {
            serial: "emulator-5554".into(),
            state: "device".into(),
            model: Some("sdk_gphone64_x86_64".into()),
            product: None,
            device: None,
            transport_id: None,
        };
        assert_eq!(device_label(&d), "sdk_gphone64_x86_64 (emulator-5554)");
        assert_eq!(device_label(&AndroidDevice { model: None, ..d }), "emulator-5554");
    }
}
