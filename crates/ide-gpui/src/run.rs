//! Run configurations: the picker and Run / Stop buttons for the title bar ([`RunBar`]) and the
//! Run tool window with one output tab per run ([`Run`]).
//!
//! Output goes into a [`TermView`]: pty runs are raw terminal data, plain runs are lines written
//! into the same view, stderr in red. Starting needs a trusted project.

mod automation;
mod chooser;
pub(crate) mod devices;
mod flutter;
mod imports;
mod importtests;
mod target;
pub mod unity;
pub(crate) mod xcode;
mod xcode_debug;
pub(crate) mod xcresult;

use crate::backend::{Backend, BackendEvent};
use crate::cmake;
use crate::debug::Debugger;
use crate::envdialog::EnvEditor;
use crate::findbar::{Closed, FindBar};
use crate::icons;
use crate::jsrecords::RecordFilter as JsRecordFilter;
use crate::links::{self, Link};
use crate::prompt::{Choice, Prompt};
use crate::runtypes::{self, Control, Params};
use crate::sanitizers::{self, SanitizerEvent, SanitizerPanel};
use crate::serial::Serial;
use crate::term::{Feed, Sink, TermView, pipe};
use crate::testtree::{self, TestEvt, TestPanel};
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::IndexPath;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::select::{Select, SelectItem, SelectState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, Pos, RunId};
use ide_host::ops::{self, Channel};
pub use ide_run::import::split_args;
use ide_run::{OutputChunk, RunConfig};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

actions!(run, [ClearConsole, ImportTests]);

/// The files the detected configurations come from (`CONFIG_FILES` of the web's `features/run/index.ts`).
static CONFIG_FILES: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(
        r"(?:^|/)(?:\.openidea/run(?:\.local)?\.toml|Package\.swift|project\.pbxproj|[^/]+\.xcscheme|pubspec\.yaml|lib/main\.dart|package\.json|deno\.jsonc?|Cargo\.toml|gleam\.toml|build\.gradle(?:\.kts)?|pom\.xml|go\.(?:mod|work)|launchSettings\.json|[^/]+\.(?:cs|fs|vb)proj|pyproject\.toml|setup\.cfg|pytest\.ini|manage\.py|(?:GNU)?[Mm]akefile|justfile|CMakeLists\.txt|CMakeCache\.txt|index-[^/]+\.json|meson\.build|intro-targets\.json)$",
    )
    .unwrap()
});
const RELOAD_AFTER: std::time::Duration = std::time::Duration::from_millis(300);
/// How long after a configure its own file changes (`.cmake` scripts, `CMakeLists.txt`) are ignored.
const CONFIGURE_SETTLE: std::time::Duration = std::time::Duration::from_secs(2);
const CMAKE_RELOAD_AFTER: std::time::Duration = std::time::Duration::from_millis(800);
/// How long a Flutter app gets to stop on its device before Stop signals `flutter run`.
const FLUTTER_STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Whether a change of `path` can change the detected configurations.
pub fn is_config_file(path: &Path) -> bool {
    CONFIG_FILES.is_match(&path.to_string_lossy().replace('\\', "/"))
}

/// The workspace file or a lock file of a package manager: a package may appear or change its manager.
fn is_node_workspace_file(path: &Path) -> bool {
    crate::npminstall::watched(path) || path.file_name().is_some_and(|n| n == "pnpm-workspace.yaml")
}

/// Whether one of the folders has a `package.json` of its own or in a folder directly below it.
fn holds_package(dirs: &[PathBuf]) -> bool {
    dirs.iter().any(|dir| {
        dir.join("package.json").is_file()
            || std::fs::read_dir(dir).is_ok_and(|mut e| {
                e.by_ref()
                    .take(200)
                    .flatten()
                    .any(|e| e.file_name() != "node_modules" && e.path().join("package.json").is_file())
            })
    })
}

/// Whether a removed path is, or holds, the folder of a package that has configurations.
fn removes_package(root: &Path, configs: &[RunConfig], removed: &[ide_core::IpcPath]) -> bool {
    configs.iter().filter_map(|c| c.extras.module.as_deref().filter(|m| !m.is_empty())).any(|module| {
        let folder = root.join(module);
        removed.iter().any(|gone| folder.starts_with(&gone.0))
    })
}

const RESTRICTED: &str = "Running is off in restricted mode. Trust the project to run configurations.";

const CONSOLE_ENDED: &str = "The console ended before the selection was run.";
/// A console that still has bracketed paste on this long after a send is taken to be ready for the next snippet.
const PASTE_SETTLE: std::time::Duration = std::time::Duration::from_millis(300);
const CONSOLE_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Snippets waiting for a console's prompt, in order, and the task that sends them.
#[derive(Default)]
struct Console {
    queue: std::collections::VecDeque<String>,
    /// The console is ready only while its terminal has bracketed paste on (a line editor).
    paste: bool,
    waiter: Option<Task<()>>,
    sent: Option<std::time::Instant>,
    /// Bracketed paste was seen off since the last send.
    off_seen: bool,
}

/// The snippets of a launch that has no tab yet (files are saved first). Dropped with the launch, which can be
/// abandoned without a word (a save that failed, one that was typed over, a Cancel): then the user is told.
struct Pending {
    queue: std::collections::VecDeque<String>,
    paste: bool,
    /// The launch was refused with a message of its own.
    silent: bool,
    gone: Option<futures::channel::oneshot::Sender<()>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        if !self.silent
            && !self.queue.is_empty()
            && let Some(gone) = self.gone.take()
        {
            gone.send(()).ok();
        }
    }
}

/// Rerun Failed derives fresh filters from the original command each time. The plain Rerun button
/// repeats the filtered command(s), including a separate rustdoc invocation when necessary.
struct CargoRerun {
    original: RunConfig,
    doctests: Option<RunConfig>,
}

type OutputSlot = std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<dyn Fn(OutputChunk) + Send + Sync>>>>;

struct RunTab {
    automatic: Option<Rc<automation::Schedule>>,
    xcode_session: Option<ide_core::DebugSessionId>,
    xcresult: Option<xcresult::Bundle>,
    flutter: Option<std::sync::Arc<std::sync::Mutex<crate::flutter::Machine>>>,
    /// The device a Flutter run went to.
    device: Option<String>,
    view: Entity<TermView>,
    id: Rc<Cell<Option<RunId>>>,
    config: RunConfig,
    serial: usize,
    exit: Option<Option<i32>>,
    stopping: bool,
    /// Stop clicks before the host gave the id: the first interrupts, a second kills.
    stops: u8,
    started: std::time::SystemTime,
    tests: Option<(testtree::Feed, Entity<TestPanel>, Subscription)>,
    cargo_rerun: Option<Rc<CargoRerun>>,
    /// Removed with the process's end.
    rundir: Option<runtypes::RunDir>,
    doctest_output: Option<Sink>,
    /// Takes the process's output; bound again to the process after a reconnect.
    output: OutputSlot,
    first_failure: Option<i32>,
    sanitizers: (sanitizers::Feed, Entity<SanitizerPanel>, Subscription),
    /// The Sanitizers view is shown instead of the console.
    show_sanitizers: bool,
    console: Console,
    /// The Unity Editor does the work of this tab: there is no process.
    unity: Option<unity::Tab>,
}

impl RunTab {
    /// Whether a start of `config` on `device` would be this run again.
    fn is_instance(&self, config: &RunConfig, device: Option<&str>) -> bool {
        self.config.id == config.id && (config.kind != "flutter" || self.device.as_deref() == device)
    }
}

/// Called when a before launch step or a launch is over: whether it succeeded.
pub type Done = Box<dyn FnOnce(&mut Run, bool, &mut Context<Run>)>;

/// How a run started with [`Run::start_then`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    /// Stop was pressed.
    pub stopped: bool,
}
/// Called once the process started, or with why it did not (an MCP client waits for that answer).
pub type Started = Box<dyn FnOnce(&mut Run, Result<(), String>, &mut Context<Run>)>;

pub type StopAndroidRun = Box<dyn FnOnce(&mut App)>;

enum OutputWatch {
    Jvm(futures::channel::mpsc::UnboundedSender<u16>, crate::jvmagent::PortWatch),
    Xcode(xcode_debug::Watch),
    Delve(Box<crate::godebugtarget::Watch>),
    /// A debug run of .NET tests: its listener gets the process id of each test host.
    Dotnet(futures::channel::mpsc::UnboundedSender<u32>, crate::dotnettests::HostWatch),
}

type AfterSteps = Box<dyn FnOnce(&mut Run, RunConfig, &mut Context<Run>)>;

type CoverageReport = Rc<std::cell::RefCell<Option<ide_coverage::CoverageReportSpec>>>;

/// What a start carries along: the configurations already launching (a cycle is refused) and who waits for the exit.
#[derive(Default)]
struct Job {
    automatic: Option<Rc<automation::Schedule>>,
    chain: Vec<String>,
    /// Add the snapshot write flag only to this process, never to the tab's normal rerun.
    update_snapshots: bool,
    cargo_rerun: Option<Rc<CargoRerun>>,
    done: Option<Done>,
    /// A before launch step: it runs whatever else runs.
    step: bool,
    /// The JVM debug ports or simulator pid announced on the console.
    watch: Option<OutputWatch>,
    /// Android Debug or a Go debug on a run target owns exactly this launch, even if another run later reuses its tab.
    android_serial: Option<Rc<Cell<Option<usize>>>>,
    /// The steps end in a debug session of the configuration, not a run.
    debug: bool,
    /// What the steps end in, instead of a run.
    then: Option<AfterSteps>,
    started: Option<Started>,
    /// Started by the IDE itself (a CMake project's first configure): its tab does not take over the tool window.
    quiet: bool,
    /// The snippets of [`Run::send_to_console`] that belong to this launch.
    console: Option<Rc<RefCell<Pending>>>,
    /// The folder a Rust Single File launch compiles into: it goes with the launch to its tab or debug session.
    rundir: Option<runtypes::RunDir>,
    /// The plugin's device this launch runs on, once it is ready.
    device: Option<devices::Chosen>,
    /// Run with Coverage of a JVM application: gets the report its agent writes, planned on the resolved launch.
    coverage: Option<CoverageReport>,
}

impl Job {
    fn finish(mut self, run: &mut Run, ok: bool, cx: &mut Context<Run>) {
        if let Some(started) = self.started.take() {
            started(run, if ok { Ok(()) } else { Err("The run did not start".to_owned()) }, cx);
        }
        if let Some(done) = self.done {
            done(run, ok, cx);
        }
    }

    /// The launch was refused before a process started, for `why`.
    fn fail(mut self, run: &mut Run, why: String, cx: &mut Context<Run>) {
        if let Some(started) = self.started.take() {
            started(run, Err(why), cx);
        }
        self.finish(run, false, cx);
    }
}

/// The serial of the only online device, else why there is no way to choose one.
/// Adds detected configurations to the host's list: not one a saved configuration of the same id stands in for, nor
/// one the user deleted (`hidden`).
pub fn add_detected(configs: &mut Vec<RunConfig>, detected: Vec<RunConfig>, hidden: &[String]) {
    for config in detected {
        if !hidden.contains(&config.id) && !configs.iter().any(|c| c.id == config.id) {
            configs.push(config);
        }
    }
}

fn single_device(found: Result<Vec<ide_android::AndroidDevice>, String>) -> Result<String, String> {
    let online: Vec<String> = found?.into_iter().filter(|d| d.is_online()).map(|d| d.serial).collect();
    match online.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err("No Android device is connected. Connect one, or choose it in Logcat or the Device field.".into()),
        _ => Err("More than one Android device is connected: choose one in Logcat or the Device field.".into()),
    }
}

pub struct Run {
    flutter: flutter::Devices,
    devices: devices::PluginDevices,
    /// The configurations whose device is being prepared.
    devices_preparing: std::collections::HashSet<String>,
    ios: xcode::Destinations,
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    configs: Vec<RunConfig>,
    /// The Gradle projects with a Kotlin Multiplatform model (see `kotlinnative`).
    kotlin: Vec<ide_build::GradleModel>,
    /// The Gradle builds with Android modules, and those modules with their selected variants.
    android_builds: Vec<ide_build::GradleModel>,
    android_modules: Vec<ide_build::android::AndroidModule>,
    /// Bumped by each load or set of `kotlin`: an older load that finishes last is dropped.
    kotlin_serial: u64,
    selected: Option<String>,
    message: Option<String>,
    /// A detection has finished for the current project.
    loaded: bool,
    /// A detection of the current project succeeded while it was trusted.
    listed: bool,
    tabs: Vec<RunTab>,
    active: usize,
    serial: usize,
    /// Exits that arrived before `run_start` returned the id.
    early: Vec<(RunId, Option<i32>)>,
    restarting: Vec<(RunConfig, Job)>,
    /// The launch a console's snippets wait for while it has no tab, by configuration id: it lives as long as the launch.
    pending: Vec<(String, std::rc::Weak<RefCell<Pending>>)>,
    /// Waiting for the exit of the tab with this serial.
    after: Vec<(usize, Done)>,
    /// Who waits for the start of a launch, by its serial.
    reporting: Vec<(usize, Started)>,
    /// Documents a launch saves first, with the automatic reruns of the launched configuration: that save reruns
    /// the other automatic tabs, not the one the launch runs anyway.
    launch_saves: std::collections::HashMap<ide_core::DocId, Vec<Rc<automation::Schedule>>>,
    key: Option<(PathBuf, bool)>,
    templates: Vec<RunConfig>,
    soft_wrap: bool,
    trace_at: Option<usize>,
    window: Rc<Cell<Option<AnyWindowHandle>>>,
    find: Option<(Entity<FindBar>, Subscription)>,
    find_open: bool,
    more_at: Option<Point<Pixels>>,
    /// Where the console's context menu is open.
    console_at: Option<Point<Pixels>>,
    /// Bumped by each `schedule_reload`; only the last one of a burst reloads.
    reload_serial: u64,
    /// The last reload asked of the host; an older answer is dropped.
    reload_request: u64,
    cmake_serial: u64,
    /// When a CMake configure last ended: the files it wrote do not configure again.
    configure_ended: Option<std::time::Instant>,
    /// The configures that ran by themselves (`cmake::NEEDS_CONFIGURE`), so a failed one is not repeated.
    configured: std::collections::HashSet<String>,
    /// The compilation database clangd reads (the active CMake profile's build directory).
    clangd_db: cmake::Database,
    /// How many times this window's clangd was started again for another database.
    clangd_restarts: usize,
    /// The CMake profiles and toolchains the configurations were detected with ([`Self::cmake_settings`]).
    cmake_settings: Option<String>,
    /// The next reload configures every CMake project of the active profile again.
    reconfigure: bool,
    _events: Subscription,
    /// How the process whose waiter is being called ended.
    last_exit: Option<Exit>,
}

impl EventEmitter<()> for Run {}

/// A run of .NET tests ended and its results are in `feed` (none, when it wrote no report).
pub struct TestsEnded {
    pub config: RunConfig,
    pub feed: testtree::Feed,
}

impl EventEmitter<TestsEnded> for Run {}

#[derive(Clone)]
struct DraggedTab(usize, String);

impl Render for DraggedTab {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        div().px(px(8.)).py(px(3.)).rounded(metrics::TAB_RADIUS).bg(p.tab_selected).child(self.1.clone())
    }
}

/// A setting the listed configurations are resolved with; `settings.toml` is the file edited by hand.
fn toolchain_setting(key: &str) -> bool {
    let under = |root: &str| key == root || key.strip_prefix(root).is_some_and(|rest| rest.starts_with('.'));
    key.is_empty() || key == "settings.toml" || ["languages", "cmake", "toolchains"].into_iter().any(under)
}

impl Run {
    pub fn new(workspace: WeakEntity<Workspace>, backend: Backend, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::FlutterDevices { list }) if matches!(this.key, Some((_, true))) => {
                this.flutter.update(list.clone());
                cx.notify();
            }
            BackendEvent::Saved { doc, result } => {
                let launched = this.launch_saves.remove(doc).unwrap_or_default();
                if result.is_ok() {
                    this.schedule_tests(&launched, cx);
                }
            }
            BackendEvent::Ide(IdeEvent::RunExited { run, code }) => this.exited(*run, *code, cx),
            // A Gradle sync reads the Android modules and their variants.
            BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => this.schedule_reload(cx),
            // Changed CMake profiles or toolchains configure again; the listed configurations carry the selected
            // toolchains (interpreter, JDK, Maven home).
            BackendEvent::Ide(IdeEvent::SettingsChanged { key }) => {
                if key.starts_with("languages.swift") && this.has_xcode() {
                    this.load_ios(cx);
                }
                if !this.cmake_settings_changed(cx) && toolchain_setting(key) {
                    this.reload(cx);
                }
            }
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) => {
                let changed = || created.iter().chain(modified).chain(removed);
                if this.has_xcode() {
                    this.xcode_files(created, removed, cx);
                    if changed().any(|p| p.file_name().is_some_and(|n| n == "Podfile" || n == "Podfile.lock")) {
                        this.check_pods(cx);
                    }
                }
                let root = this.key.as_ref().map(|k| k.0.as_path());
                if changed().any(|p| is_config_file(p) || is_node_workspace_file(p))
                    || root.is_some_and(|root| removes_package(root, &this.configs, removed))
                {
                    this.schedule_reload(cx);
                } else {
                    // A folder moved in (macOS reports only the directory) may hold packages; looked up off the UI thread.
                    let made: Vec<PathBuf> = created
                        .iter()
                        .map(|p| p.0.clone())
                        .filter(|p| p.extension().is_none() && !p.components().any(|c| c.as_os_str() == "node_modules"))
                        .collect();
                    if !made.is_empty() {
                        cx.spawn(async move |this, cx| {
                            let found = cx.background_executor().spawn(async move { holds_package(&made) }).await;
                            if found {
                                this.update(cx, |this, cx| this.schedule_reload(cx)).ok();
                            }
                        })
                        .detach();
                    }
                }
                let dirs = this.cmake_build_dirs();
                if !dirs.is_empty() && !this.configuring() && changed().any(|p| cmake::is_project_file(p, &dirs)) {
                    this.schedule_cmake_reload(cx);
                }
            }
            _ => {}
        });
        let wrap = backend.call(cx, |host, _| async move { Ok(host.global_settings.effective().console.soft_wrap) });
        cx.spawn(async move |this, cx| {
            if let Ok(on) = wrap.await {
                this.update(cx, |this, cx| {
                    this.soft_wrap = on;
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        Self {
            workspace,
            backend,
            configs: Vec::new(),
            kotlin: Vec::new(),
            android_builds: Vec::new(),
            android_modules: Vec::new(),
            kotlin_serial: 0,
            flutter: Default::default(),
            devices: Default::default(),
            devices_preparing: Default::default(),
            ios: Default::default(),
            selected: None,
            message: None,
            loaded: false,
            listed: false,
            tabs: Vec::new(),
            active: 0,
            serial: 0,
            early: Vec::new(),
            restarting: Vec::new(),
            pending: Vec::new(),
            after: Vec::new(),
            reporting: Vec::new(),
            launch_saves: Default::default(),
            key: None,
            templates: Vec::new(),
            soft_wrap: false,
            trace_at: None,
            last_exit: None,
            window: Rc::new(Cell::new(None)),
            find: None,
            find_open: false,
            more_at: None,
            console_at: None,
            reload_serial: 0,
            reload_request: 0,
            cmake_serial: 0,
            configure_ended: None,
            configured: Default::default(),
            clangd_db: cmake::Database::default(),
            clangd_restarts: 0,
            cmake_settings: None,
            reconfigure: false,
            _events: events,
        }
    }

    pub fn soft_wrap(&self) -> bool {
        self.soft_wrap
    }

    pub fn find_query(&self, cx: &App) -> Option<String> {
        self.find.as_ref().map(|(bar, _)| bar.read(cx).query(cx))
    }

    pub fn find_open(&self) -> bool {
        self.find_open
    }

    pub fn tab_name(&self, tab: usize) -> Option<&str> {
        self.tabs.get(tab).map(|t| t.config.name.as_str())
    }

    pub fn active_tab(&self) -> usize {
        self.active
    }

    pub fn move_tab(&mut self, from: usize, to: usize, cx: &mut Context<Self>) {
        if from >= self.tabs.len() || to >= self.tabs.len() || from == to {
            return;
        }
        let active_serial = self.tabs.get(self.active).map(|t| t.serial);
        let tab = self.tabs.remove(from);
        self.tabs.insert(to, tab);
        self.active = self.tabs.iter().position(|t| Some(t.serial) == active_serial).unwrap_or(0);
        cx.notify();
    }

    /// Erases the output of a tab (the process goes on).
    pub fn clear(&mut self, tab: usize, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get(tab) {
            t.view.update(cx, |v, cx| v.clear(cx));
        }
    }

    /// Console lines of the active tab that hold a file place (a stack frame, a compiler message), with their links.
    fn trace_lines(&self, cx: &App) -> Vec<Link> {
        let Some(tab) = self.tabs.get(self.active) else { return Vec::new() };
        let text = tab.view.read(cx).text();
        text.lines().filter_map(|l| links::find_links(l).into_iter().find(|k| matches!(k, Link::File { .. }))).collect()
    }

    /// Up (`-1`) or down (`1`) the stack trace: opens the previous or next place printed in the console.
    pub fn step_trace(&mut self, dir: i32, cx: &mut Context<Self>) {
        let found = self.trace_lines(cx);
        if found.is_empty() {
            return;
        }
        let last = found.len() - 1;
        let at = match (self.trace_at, dir) {
            (None, d) if d < 0 => last,
            (None, _) => 0,
            (Some(i), d) if d < 0 => i.saturating_sub(1),
            (Some(i), _) => (i + 1).min(last),
        };
        self.trace_at = Some(at);
        let cwd = self.tabs.get(self.active).and_then(|t| t.config.cwd.clone()).map(|p| p.0);
        open_link(found[at].clone(), &self.workspace, self.window.get(), &self.backend, cwd, cx);
    }

    pub fn trace_position(&self) -> Option<usize> {
        self.trace_at
    }

    /// Launches the configurations of the tests picked in a run's tree, the way the picked menu row says.
    fn launch_tests(&mut self, how: testtree::Launch, runs: Vec<RunConfig>, cx: &mut Context<Self>) {
        use testtree::Launch;
        if how == Launch::Run {
            let nextest = crate::targets::nextest(&self.backend.host, &self.backend.window);
            let runs = runs.into_iter().map(|c| crate::targets::with_rust_test_runner(c, nextest));
            return self.start_in_turn(runs.collect(), 1, false, cx);
        }
        let Some(config) = runs.into_iter().next() else { return };
        let workspace = self.workspace.clone();
        cx.defer(move |cx| {
            workspace
                .update(cx, |w, cx| match how {
                    Launch::Run => {}
                    Launch::Debug => w.debug_config(config, cx),
                    Launch::Coverage => crate::coverage::run(w, config, cx),
                    Launch::Profile => crate::profiler::run(w, config, ide_profiler::ProfileMode::Cpu, cx),
                })
                .ok();
        });
    }

    /// Starts the active tab's configuration again under the debugger.
    pub fn debug_active(&mut self, cx: &mut Context<Self>) {
        let ran = self.tabs.get(self.active).filter(|_| self.active_ran());
        let Some(config) = ran.map(|t| t.config.clone()) else { return };
        if let Ok(debugger) = self.workspace.read_with(cx, |w, _| w.debugger().clone()) {
            // A Rust Single File launch compiles into a folder of its own: the debug session compiles afresh.
            if config.kind == "rustc" {
                return cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
            }
            cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_after_steps(config, None, cx)));
        }
    }

    pub fn toggle_find(&mut self, cx: &mut Context<Self>) {
        self.find_open = !self.find_open;
        if !self.find_open
            && let Some((bar, _)) = self.find.take()
        {
            bar.update(cx, |b, cx| b.release(cx));
        }
        cx.notify();
    }

    pub fn scroll_to_end(&mut self, tab: usize, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get(tab) {
            t.view.update(cx, |v, cx| v.scroll_to_end(cx));
        }
    }

    /// The soft wrap toggle is one setting for every tab, as in the web console.
    pub fn set_soft_wrap(&mut self, on: bool, cx: &mut Context<Self>) {
        self.soft_wrap = on;
        self.backend
            .call(cx, move |host, w| async move {
                ops::project::settings_set(
                    &host,
                    &w,
                    ide_workspace::settings::SettingsScope::Global,
                    "console.softWrap".into(),
                    on.to_string(),
                )
                .map(|_| ())
            })
            .detach();
        cx.notify();
    }

    /// The configuration the picker shows; the debugger starts from it too.
    pub fn selected_config(&self) -> Option<&RunConfig> {
        let id = self.selected.as_ref()?;
        self.configs.iter().find(|c| &c.id == id)
    }

    /// The id of the selection, also while the list does not hold it yet: it was just saved or imported.
    pub fn selected_id(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    pub fn configs(&self) -> &[RunConfig] {
        &self.configs
    }

    pub fn kotlin(&self) -> &[ide_build::GradleModel] {
        &self.kotlin
    }

    pub fn root(&self) -> Option<&Path> {
        self.key.as_ref().map(|k| k.0.as_path())
    }

    /// Takes the Kotlin Multiplatform projects of a Gradle model (a finished sync brings new executables).
    pub fn set_kotlin(&mut self, models: &[ide_build::GradleModel], cx: &mut Context<Self>) {
        self.kotlin_serial += 1;
        self.kotlin = crate::kotlinnative::only_kotlin(models);
        self.android_builds = models.iter().filter(|m| m.projects.iter().any(|p| p.android)).cloned().collect();
        cx.notify();
    }

    fn load_kotlin(&mut self, cx: &mut Context<Self>) {
        self.kotlin_serial += 1;
        let serial = self.kotlin_serial;
        let task = self.backend.call_trusted(cx, |host, w| async move { ops::build::build_model(&host, &w).await });
        let asked = self.key.clone();
        cx.spawn(async move |this, cx| {
            let Ok(model) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.key == asked && this.kotlin_serial == serial {
                    this.set_kotlin(&model.gradle, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The configuration of the list that runs the same thing as `config` (a gutter or context run of a detected
    /// `package.json` script), so its runs share the detected one's name, test settings and tab.
    pub fn same_as_listed(&self, config: &RunConfig) -> Option<RunConfig> {
        let cwd = |c: &RunConfig| c.cwd.as_ref().map(|d| d.0.clone()).unwrap_or_default();
        self.configs
            .iter()
            .find(|c| c.kind == config.kind && c.args == config.args && cwd(c) == cwd(config) && c.id == config.id)
            .cloned()
    }

    /// How the last run of configuration `id` ended: passed with exit code 0, else failed; `None` while it runs.
    pub fn config_state(&self, id: &str) -> Option<testtree::Status> {
        let tab = self.tabs.iter().filter(|t| t.config.id == id).max_by_key(|t| t.serial)?;
        match tab.exit? {
            Some(0) => Some(testtree::Status::Passed),
            _ => Some(testtree::Status::Failed),
        }
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Whether the list is, or is about to be, that of a trusted project.
    pub fn lists_trusted(&self) -> bool {
        self.key.as_ref().is_some_and(|k| k.1)
    }

    pub fn loaded(&self) -> bool {
        self.loaded
    }

    /// Whether the list was read, so that no selection means there is nothing to select. Unlike [`Self::loaded`], not
    /// after a failed detection nor in restricted mode.
    pub fn listed(&self) -> bool {
        self.listed
    }

    pub fn tab_count(&self) -> usize {
        self.tabs.len()
    }

    pub fn tests(&self, tab: usize) -> Option<&Entity<TestPanel>> {
        self.tabs.get(tab).and_then(|t| t.tests.as_ref()).map(|t| &t.1)
    }

    /// The sanitizer reports of the tab's run.
    pub fn sanitizers(&self, tab: usize) -> Option<&Entity<SanitizerPanel>> {
        self.tabs.get(tab).map(|t| &t.sanitizers.1)
    }

    pub fn shows_sanitizers(&self, tab: usize) -> bool {
        self.tabs.get(tab).is_some_and(|t| t.show_sanitizers)
    }

    /// Shows the tab's Sanitizers view, or its console.
    pub fn show_sanitizers(&mut self, tab: usize, show: bool, cx: &mut Context<Self>) {
        if let Some(t) = self.tabs.get_mut(tab) {
            t.show_sanitizers = show;
            cx.notify();
        }
    }

    /// The last test result of the gutter target at `path` (module path of a Rust test), over every test run.
    pub fn test_state(&self, path: &[String], cx: &App) -> Option<testtree::Status> {
        self.test_state_in(path, None, cx)
    }

    /// The last result of the gutter target `path`; `python` is its Python file (project-relative), whose name
    /// the results must have too.
    pub fn test_state_in(&self, path: &[String], python: Option<&str>, cx: &App) -> Option<testtree::Status> {
        self.result_state(cx, |_, panel| match python {
            Some(file) => panel.state_where(|p| crate::python::result_of_target(p, file, path)),
            None => panel.state_of(path),
        })
    }

    /// The last result of the Minitest tests of `file` that `names` matches.
    pub fn minitest_state(&self, names: &regex::Regex, file: &Path, cx: &App) -> Option<testtree::Status> {
        self.result_state(cx, |_, panel| panel.minitest_state(names, file))
    }

    /// The last result of the tests `covers` accepts, over every test run.
    pub fn test_state_of(&self, covers: impl Fn(&[String]) -> bool, cx: &App) -> Option<testtree::Status> {
        self.result_state(cx, |_, panel| panel.state_where(&covers))
    }

    pub fn swift_test_state(
        &self,
        module: &str,
        target: &crate::targets::Target,
        cx: &App,
    ) -> Option<testtree::Status> {
        self.result_state(cx, |config, panel| {
            if !crate::swifttest::is_test_run(config) {
                return None;
            }
            panel.state_where(|p| crate::swift::result_of_target(p, module, target))
        })
    }

    fn result_state(
        &self,
        cx: &App,
        lookup: impl Fn(&RunConfig, &TestPanel) -> Option<testtree::Status>,
    ) -> Option<testtree::Status> {
        let mut state = None;
        for tab in &self.tabs {
            // Results of another run, maybe of another version of the code, are no state of the tests here.
            let Some((_, panel, _)) = tab.tests.as_ref().filter(|_| !testtree::imported(&tab.config)) else {
                continue;
            };
            match lookup(&tab.config, panel.read(cx)) {
                Some(testtree::Status::Failed) => return Some(testtree::Status::Failed),
                Some(s) => state = Some(s),
                None => {}
            }
        }
        state
    }

    /// The configuration that tab `tab` runs.
    pub fn tab_config(&self, tab: usize) -> Option<&RunConfig> {
        self.tabs.get(tab).map(|t| &t.config)
    }

    pub fn view(&self, tab: usize) -> Option<&Entity<TermView>> {
        self.tabs.get(tab).map(|t| &t.view)
    }

    pub fn exit_code(&self, tab: usize) -> Option<Option<i32>> {
        self.tabs.get(tab).and_then(|t| t.exit)
    }

    /// How many processes this window launched (each tab's run and every restart count).
    pub fn launches(&self) -> usize {
        self.serial
    }

    /// The active tab's run while it is a running .NET program, and its name.
    pub fn dotnet_running(&self) -> Option<(RunId, String)> {
        let t = self.tabs.get(self.active).filter(|t| t.exit.is_none() && crate::dotnetdiag::supports(&t.config))?;
        Some((t.id.get()?, t.config.name.clone()))
    }

    pub fn run_id(&self, tab: usize) -> Option<RunId> {
        self.tabs.get(tab).and_then(|t| t.id.get())
    }

    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.configs.iter().any(|c| c.id == id) {
            self.selected = Some(id.to_owned());
            cx.emit(());
            cx.notify();
        }
    }

    pub fn is_running(&self, config_id: &str) -> bool {
        self.tabs.iter().any(|t| t.config.id == config_id && t.exit.is_none())
    }

    /// Whether `config` runs where a start of it would go now: Flutter runs of one configuration are told apart by
    /// their device, so it can run on several at once.
    pub fn runs_here(&self, config: &RunConfig) -> bool {
        let device = self.device_of(config);
        self.tabs.iter().any(|t| t.exit.is_none() && t.is_instance(config, device.as_deref()))
    }

    /// The process is asked to start and has no id yet.
    pub fn is_starting(&self, config_id: &str) -> bool {
        self.tabs.iter().any(|t| t.config.id == config_id && t.exit.is_none() && t.id.get().is_none())
    }

    /// Stop was asked and the process has not exited: the next stop kills it.
    pub fn is_stopping(&self, config_id: &str) -> bool {
        self.tabs.iter().any(|t| t.config.id == config_id && t.exit.is_none() && t.stopping)
    }

    /// Selects the tab `step` places after the shown one, wrapping; `false` with fewer than two tabs.
    pub fn cycle_tab(&mut self, step: isize, cx: &mut Context<Self>) -> bool {
        if self.tabs.len() < 2 {
            return false;
        }
        self.active = (self.active as isize + step).rem_euclid(self.tabs.len() as isize) as usize;
        cx.notify();
        true
    }

    /// The running tab of `config_id`, made the active one.
    pub fn show_running(&mut self, config_id: &str, cx: &mut Context<Self>) -> bool {
        let Some(i) = self.tabs.iter().rposition(|t| t.config.id == config_id && t.exit.is_none()) else {
            return false;
        };
        self.active = i;
        cx.notify();
        true
    }

    /// The running tab of `config_id` once its process has started and printed something (a console's prompt). A
    /// console answers a first Stop's interrupt with a new prompt, so it stays ready.
    pub fn ready_tab(&self, config_id: &str, cx: &App) -> Option<usize> {
        let i = self.live_tab(config_id)?;
        let tab = &self.tabs[i];
        (tab.id.get().is_some() && !tab.view.read(cx).text().trim().is_empty()).then_some(i)
    }

    /// [`Self::ready_tab`] once the process has turned bracketed paste on, which a line editor does when its
    /// prompt is up.
    pub fn paste_ready_tab(&self, config_id: &str, cx: &App) -> Option<usize> {
        let i = self.live_tab(config_id).filter(|&i| self.tabs[i].view.read(cx).bracketed_paste())?;
        self.ready_tab(config_id, cx).filter(|&ready| ready == i)
    }

    fn live_tab(&self, config_id: &str) -> Option<usize> {
        self.tabs.iter().rposition(|t| {
            t.config.id == config_id && t.exit.is_none() && (!t.stopping || t.config.extras.emulate_terminal)
        })
    }

    /// Types `text` into the process of `tab`.
    pub fn send_input(&mut self, tab: usize, text: String, cx: &mut Context<Self>) {
        let Some(view) = self.tabs.get(tab).filter(|t| t.exit.is_none()).map(|t| t.view.clone()) else { return };
        view.update(cx, |v, cx| v.input(text, cx));
    }

    /// Kills the running instances of `config` and starts it again, without asking: a console answers the
    /// interrupt of a first Stop with a new prompt, the second Stop kills.
    pub fn kill_and_restart(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        for i in 0..self.tabs.len() {
            if self.tabs[i].config.id == config.id && self.tabs[i].exit.is_none() {
                self.stop(i, cx);
                self.stop(i, cx);
            }
        }
        self.rerun(config, cx);
    }

    /// A Rust Single File rerun compiles into a new folder first, beside the program that is stopping.
    fn rerun(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        if config.kind != "rustc" {
            return self.restart(config, Job::default(), cx);
        }
        for i in 0..self.tabs.len() {
            if self.tabs[i].config.id == config.id {
                self.stop(i, cx);
            }
        }
        self.start_job(config, Job { step: true, ..Job::default() }, cx);
    }

    /// Stops the running instances of the selected configuration and starts it again, without asking.
    pub fn rerun_selected(&mut self, cx: &mut Context<Self>) {
        match self.selected_config().cloned() {
            Some(config) => self.rerun(config, cx),
            None => self.run_selected(cx),
        }
    }

    fn trusted(&self, cx: &App) -> bool {
        self.workspace.read_with(cx, |w, _| w.project().is_some_and(|p| p.trusted)).unwrap_or(false)
    }

    fn tell(&self, text: String, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            workspace.update(cx, |w, cx| w.notify(crate::prompt::Level::Error, text, cx)).ok();
        })
        .detach();
    }

    /// Warns once that the snippets of a console that ended, was stopped or closed were not run.
    fn tell_dropped(workspace: &WeakEntity<Workspace>, dropped: Console, cx: &mut Context<Self>) {
        if !dropped.queue.is_empty() {
            let workspace = workspace.clone();
            cx.spawn(async move |_, cx| {
                workspace.update(cx, |w, cx| w.notify(crate::prompt::Level::Warning, CONSOLE_ENDED, cx)).ok();
            })
            .detach();
        }
    }

    /// Queues `code` for the console of `config` and starts the console when it is not running: the code belongs to
    /// the run of this tab, or to the launch this call starts, and goes with it.
    pub fn send_to_console(&mut self, config: RunConfig, code: String, paste: bool, cx: &mut Context<Self>) {
        if let Some(i) = self.tabs.iter().rposition(|t| t.config.id == config.id && t.exit.is_none()) {
            self.active = i;
            let console = &mut self.tabs[i].console;
            console.paste = paste;
            console.queue.push_back(code);
            self.wait_for_console(i, cx);
            cx.notify();
            return;
        }
        self.pending.retain(|p| p.1.strong_count() > 0);
        if let Some(waiting) = self.pending.iter().find(|p| p.0 == config.id).and_then(|p| p.1.upgrade()) {
            waiting.borrow_mut().queue.push_back(code);
            return;
        }
        let (gone, told) = futures::channel::oneshot::channel();
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            if told.await.is_ok() {
                workspace.update(cx, |w, cx| w.notify(crate::prompt::Level::Warning, CONSOLE_ENDED, cx)).ok();
            }
        })
        .detach();
        let pending = Rc::new(RefCell::new(Pending { queue: [code].into(), paste, silent: false, gone: Some(gone) }));
        self.pending.push((config.id.clone(), Rc::downgrade(&pending)));
        let refused = Rc::downgrade(&pending);
        let done: Done = Box::new(move |_, ok, _| {
            if let Some(pending) = refused.upgrade().filter(|_| !ok) {
                pending.borrow_mut().silent = true;
            }
        });
        self.start_job(config, Job { done: Some(done), console: Some(pending), ..Job::default() }, cx);
    }

    fn wait_for_console(&mut self, tab: usize, cx: &mut Context<Self>) {
        let t = &mut self.tabs[tab];
        if t.console.waiter.is_some() || t.console.queue.is_empty() {
            return;
        }
        let serial = t.serial;
        t.console.waiter = Some(cx.spawn(async move |this, cx| {
            while this.update(cx, |this, cx| this.console_step(serial, cx)).unwrap_or(false) {
                cx.background_executor().timer(CONSOLE_POLL).await;
            }
        }));
    }

    /// Sends the next waiting snippet when the console is ready for it; whether there are more to wait for.
    fn console_step(&mut self, serial: usize, cx: &mut Context<Self>) -> bool {
        let Some(i) = self.tabs.iter().position(|t| t.serial == serial && t.exit.is_none()) else { return false };
        let (id, paste) = (self.tabs[i].config.id.clone(), self.tabs[i].console.paste);
        let on = self.tabs[i].view.read(cx).bracketed_paste();
        let ready = if paste { on.then(|| self.paste_ready_tab(&id, cx)).flatten() } else { self.ready_tab(&id, cx) }
            == Some(i);
        let console = &mut self.tabs[i].console;
        console.off_seen |= console.sent.is_some() && !on;
        let settled = console.sent.is_none_or(|at| console.off_seen || at.elapsed() >= PASTE_SETTLE);
        if ready && (settled || !paste) {
            let batch: Vec<String> =
                if paste { console.queue.pop_front().into_iter().collect() } else { console.queue.drain(..).collect() };
            console.sent = Some(std::time::Instant::now());
            console.off_seen = false;
            for code in batch {
                self.send_input(i, code, cx);
            }
        }
        let console = &mut self.tabs[i].console;
        if console.queue.is_empty() {
            if let Some(waiter) = console.waiter.take() {
                waiter.detach();
            }
            return false;
        }
        true
    }

    /// Reloads the list when the project or its trust changed.
    pub fn sync(&mut self, cx: &mut Context<Self>) {
        let key = self.workspace.read_with(cx, |w, _| w.project().map(|p| (p.root.clone(), p.trusted))).ok().flatten();
        if key == self.key {
            return;
        }
        let project_changed = self.key.as_ref().map(|k| &k.0) != key.as_ref().map(|k| &k.0);
        self.key = key;
        // The empty list of a restricted project is not that of the project just trusted.
        self.loaded = false;
        self.listed = false;
        self.reset_devices();
        self.load_device_providers(cx);
        self.reset_ios(cx);
        if project_changed {
            self.clangd_db = cmake::Database::default();
            self.configs.clear();
            self.kotlin.clear();
            self.android_builds.clear();
            self.android_modules.clear();
            self.templates.clear();
            self.selected = None;
            for pending in self.pending.drain(..).filter_map(|p| p.1.upgrade()) {
                pending.borrow_mut().queue.clear();
            }
            while !self.tabs.is_empty() {
                self.close_tab(0, cx);
            }
        }
        self.reload(cx);
        self.offer_idea_import(cx);
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.reload_request += 1;
        let request = self.reload_request;
        if !self.trusted(cx) {
            self.configs.clear();
            self.kotlin.clear();
            self.android_builds.clear();
            self.android_modules.clear();
            self.kotlin_serial += 1;
            self.selected = None;
            self.message = self.key.is_some().then(|| RESTRICTED.to_owned());
            self.loaded = true;
            self.listed = false;
            cx.emit(());
            cx.notify();
            return;
        }
        self.message = None;
        self.load_kotlin(cx);
        self.cmake_settings = self.cmake_settings();
        let task = self.backend.call_trusted(cx, |host, w| async move { ops::run::run_configs(&host, &w).await });
        let root = self.key.as_ref().map(|k| k.0.clone());
        // The host leaves out the detected configurations the user deleted; Android and Unity ones are detected here.
        let restore = self.selected.is_none().then(|| self.backend.dirs.data.clone());
        let synced = self.backend.call(cx, |host, w| async move { ops::build::android_modules(&host, &w).await });
        let more = cx.background_spawn(async move {
            let synced = synced.await.unwrap_or_default();
            let (more, hidden, saved) = root
                .map(|r| {
                    let hidden = ide_run::load_suppressed_config_ids(&r).unwrap_or_default();
                    let saved = restore.and_then(|data| crate::session::load(&data, &r)?.tools?.run_config);
                    ([crate::android::run_configs(&r, &synced), unity::run_configs(&r)].concat(), hidden, saved)
                })
                .unwrap_or_default();
            (more, hidden, saved, synced)
        });
        let asked = self.key.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let more = more.await;
            this.update(cx, |this, cx| {
                if this.key != asked || this.reload_request != request {
                    return;
                }
                match result {
                    Ok(mut configs) => {
                        let (more, hidden, saved, synced) = more;
                        this.set_android(more.iter().any(|c| c.kind == "android"), &synced, cx);
                        configs.retain(xcode::visible);
                        add_detected(&mut configs, more, &hidden);
                        let keep = this.selected.clone().or(saved).filter(|id| configs.iter().any(|c| &c.id == id));
                        this.selected = keep.or_else(|| configs.first().map(|c| c.id.clone()));
                        let database = cmake::Database::of(&configs);
                        if this.clangd_db.restarts_clangd(&database) {
                            this.restart_clangd(cx);
                        }
                        this.clangd_db = database;
                        this.configs = configs;
                        this.listed = true;
                        if this.flutter.list.status == ide_core::event::FlutterDaemonStatus::Stopped {
                            this.load_devices(false, cx);
                        }
                        if std::mem::take(&mut this.reconfigure) {
                            this.configure_all_cmake_projects(cx);
                        } else {
                            this.configure_cmake_projects(cx);
                        }
                    }
                    Err(e) => this.message = Some(e.message),
                }
                this.load_templates(cx);
                this.loaded = true;
                cx.emit(());
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// CLion loads a CMake project by itself: each root configure whose build directory CMake never described runs once
    /// in the background (web: `reloadCMakeProjects`), and its targets show up when it is done. A failed configure
    /// is not repeated until its command changes.
    fn configure_cmake_projects(&mut self, cx: &mut Context<Self>) {
        let root = self.key.as_ref().map(|k| k.0.to_string_lossy().into_owned()).unwrap_or_default();
        let pending: Vec<RunConfig> = self
            .configs
            .iter()
            .filter(|c| cmake::configures_itself(c))
            .filter(|c| !self.tabs.iter().any(|t| t.config.id == c.id && t.exit.is_none()))
            .filter(|c| self.configured.insert(cmake::configure_key(&root, c)))
            .cloned()
            .collect();
        for config in pending {
            // Meson's introspection files are not reported by the file watcher: the targets are read again once
            // the setup is done.
            let done: Option<Done> = (config.kind == "meson").then(|| {
                Box::new(|this: &mut Run, ok: bool, cx: &mut Context<Run>| {
                    if ok {
                        this.reload(cx);
                    }
                }) as Done
            });
            self.start_job(config, Job { quiet: true, done, ..Job::default() }, cx);
        }
    }

    /// Settings › CMake and › Toolchains as the configurations were last detected with: the profiles, presets
    /// and toolchains, not the active profile (the switcher reloads by itself).
    fn cmake_settings(&self) -> Option<String> {
        let settings = self.backend.host.project(&self.backend.window).ok()?.settings.effective();
        let cmake = &settings.cmake;
        serde_json::to_string(&(&cmake.profiles, cmake.ignore_presets, &cmake.enabled_presets, &settings.toolchains))
            .ok()
    }

    /// A change of the CMake profiles or toolchains (Settings, or a hand edit of `settings.toml`) detects the
    /// configurations again and configures the active profile's CMake projects with the new options.
    /// Whether they changed (and the configurations are being detected again).
    fn cmake_settings_changed(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(before) = self.cmake_settings.clone() else { return false };
        if self.cmake_settings() == Some(before) {
            return false;
        }
        self.reconfigure = true;
        self.reload(cx);
        true
    }

    fn configure_all_cmake_projects(&mut self, cx: &mut Context<Self>) {
        let root = self.key.as_ref().map(|k| k.0.to_string_lossy().into_owned()).unwrap_or_default();
        let configures: Vec<RunConfig> =
            cmake::configure_configs(&self.configs).into_iter().filter(|c| !self.is_running(&c.id)).cloned().collect();
        for config in configures {
            self.configured.insert(cmake::configure_key(&root, &config));
            self.start_job(config, Job { quiet: true, ..Job::default() }, cx);
        }
    }

    /// A CMake configure runs or has just ended.
    fn configuring(&self) -> bool {
        let running = self
            .tabs
            .iter()
            .any(|t| t.exit.is_none() && !cmake::configure_configs(std::slice::from_ref(&t.config)).is_empty());
        running || self.configure_ended.is_some_and(|at| at.elapsed() < CONFIGURE_SETTLE)
    }

    fn cmake_build_dirs(&self) -> Vec<String> {
        let root = self.key.as_ref().map(|k| k.0.to_string_lossy().into_owned()).unwrap_or_default();
        cmake::configure_configs(&self.configs).into_iter().map(|c| cmake::build_directory(c, &root)).collect()
    }

    /// An edit of a `CMakeLists.txt` configures the project again in the background, once for a burst of saves,
    /// as CLion reloads a CMake project on its changes.
    fn schedule_cmake_reload(&mut self, cx: &mut Context<Self>) {
        self.cmake_serial += 1;
        let serial = self.cmake_serial;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CMAKE_RELOAD_AFTER).await;
            this.update(cx, |this, cx| {
                if this.cmake_serial != serial || !this.trusted(cx) {
                    return;
                }
                let configures: Vec<RunConfig> = cmake::configure_configs(&this.configs)
                    .into_iter()
                    .filter(|c| !this.is_running(&c.id))
                    .cloned()
                    .collect();
                for config in configures {
                    this.start_job(config, Job { quiet: true, ..Job::default() }, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// clangd reads the active CMake profile's `compile_commands.json` (`--compile-commands-dir`, given when it starts):
    /// another profile, or the first configure of the active one, starts this window's clangd again.
    fn restart_clangd(&mut self, cx: &mut Context<Self>) {
        self.clangd_restarts += 1;
        let task = self.backend.call_trusted(cx, |host, w| async move {
            for server in ops::lsp::lsp_servers(&host, &w)?.into_iter().filter(|s| s.name == "clangd") {
                ops::lsp::lsp_restart(&host, &w, server.id).await.ok();
            }
            Ok(())
        });
        cx.spawn(async move |_, _| task.await.ok()).detach();
    }

    pub fn clangd_restarts(&self) -> usize {
        self.clangd_restarts
    }

    /// The CMake profile the configurations come from, when the project has profiles or presets.
    pub fn cmake_profile(&self) -> Option<&str> {
        cmake::active_profile(&self.configs)
    }

    /// Makes `name` the active CMake profile (CLion's profile switcher): the configurations are detected again from it.
    pub fn select_cmake_profile(&mut self, name: String, cx: &mut Context<Self>) {
        let value = serde_json::Value::String(name).to_string();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let scope = ide_workspace::settings::SettingsScope::Project;
            ops::project::settings_set(&host, &w, scope, "cmake.activeProfile".into(), value).map(drop)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.reload(cx),
                Err(e) => this.tell(format!("Cannot change the CMake profile: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Whether the project has a Makefile (its targets are detected as `make` configurations).
    pub fn has_makefile(&self) -> bool {
        self.configs.iter().any(|c| c.kind == "make")
    }

    /// Build › Generate Compilation Database (CLion's Makefile project import): the project's `compile_commands.json`
    /// for clangd, which the host restarts on it.
    pub fn generate_compile_database(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, |host, w| async move {
            ops::build::build_compile_database(&host, &w, ide_core::RequestId::next()).await
        });
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            let (level, text) = match task.await {
                Ok(db) => (
                    crate::prompt::Level::Info,
                    format!("Compilation database written: {} ({} files)", db.path.display(), db.entries),
                ),
                Err(e) => {
                    (crate::prompt::Level::Error, format!("Cannot generate the compilation database: {}", e.message))
                }
            };
            workspace.update(cx, |w, cx| w.notify(level, text, cx)).ok();
        })
        .detach();
    }

    /// Whether the project has CMake projects to reload (the configure configurations of the active profile).
    pub fn has_cmake(&self) -> bool {
        !cmake::configure_configs(&self.configs).is_empty()
    }

    /// Build › CMake › Reload CMake Project, and Reset Cache and Reload Project with `reset` (web: `reloadCMakeProject`):
    /// configures each CMake project again, which refreshes its targets and `compile_commands.json`. A reset first
    /// deletes `CMakeCache.txt` and `CMakeFiles` and keeps the build type the cache held.
    pub fn reload_cmake(&mut self, reset: bool, cx: &mut Context<Self>) {
        let configures: Vec<RunConfig> = cmake::configure_configs(&self.configs).into_iter().cloned().collect();
        if configures.is_empty() {
            return self.tell("There is no CMake project to reload.".into(), cx);
        }
        if !reset {
            return configures.into_iter().for_each(|c| self.start(c, cx));
        }
        let root = self.key.as_ref().map(|k| k.0.to_string_lossy().into_owned()).unwrap_or_default();
        let dirs: Vec<String> = configures.iter().map(|c| cmake::build_directory(c, &root)).collect();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut types = Vec::new();
            for dir in dirs {
                types.push(ops::build::cmake_reset_cache(&host, &w, dir).await?);
            }
            Ok(types)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(types) => {
                    for (config, build_type) in configures.into_iter().zip(types) {
                        this.start(cmake::with_build_type(config, &build_type), cx);
                    }
                }
                Err(e) => this.tell(format!("Cannot reset the CMake cache: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Reloads the list shortly, once for a burst of calls (a build or a save writes several files).
    pub fn schedule_reload(&mut self, cx: &mut Context<Self>) {
        self.reload_serial += 1;
        let serial = self.reload_serial;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RELOAD_AFTER).await;
            this.update(cx, |this, cx| {
                if this.reload_serial == serial {
                    this.reload(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn load_templates(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, |host, w| async move { ops::run::run_templates(&host, &w).await });
        let asked = self.key.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(templates) = task.await {
                this.update(cx, |this, _| {
                    if this.key == asked {
                        this.templates = templates
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Stores `config` as a user configuration (a detected one it replaces stays hidden behind it).
    pub fn save(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        let task = self.save_checked(config, cx);
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| this.tell(format!("Cannot save the configuration: {}", e.message), cx)).ok();
            }
        })
        .detach();
    }

    /// Saves and selects `config`; the caller hears whether it was written.
    pub fn save_checked(&mut self, mut config: RunConfig, cx: &mut Context<Self>) -> Task<ide_core::IdeResult<()>> {
        config.detected = false;
        let mut user: Vec<RunConfig> = self.configs.iter().filter(|c| !c.detected).cloned().collect();
        match user.iter_mut().find(|c| c.id == config.id) {
            Some(slot) => *slot = config.clone(),
            None => user.push(config.clone()),
        }
        let id = config.id;
        let previous = self.selected.replace(id.clone());
        let asked = self.key.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::run::run_save_configs(&host, &w, user, None).await });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                // Not saved: the picker and the session go back to the selection before.
                this.update(cx, |this, cx| {
                    if this.key == asked && this.selected.as_ref() == Some(&id) {
                        this.selected = previous;
                        cx.notify();
                    }
                })
                .ok();
                return Err(e);
            }
            this.update(cx, |this, cx| {
                // A reload asked before the save answers without this configuration and selects another one.
                if this.key == asked {
                    this.selected = Some(id);
                }
                this.reload(cx)
            })
            .ok();
            Ok(())
        })
    }

    /// IDEA's Sort Configurations: orders by name the saved list the configuration `like` is in, or every type's.
    pub fn sort_configs(&mut self, like: Option<&str>, cx: &mut Context<Self>) {
        let like = like.and_then(|id| self.configs.iter().find(|c| c.id == id));
        let Some(sorted) = chooser::sorted(&self.configs, like) else { return };
        let user: Vec<RunConfig> = sorted.iter().filter(|c| !c.detected).cloned().collect();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::run::run_save_configs(&host, &w, user, None).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.reload(cx),
                Err(e) => this.tell(format!("Cannot save the configuration: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    fn folded_key(&self) -> Option<String> {
        self.key.as_ref().map(|(root, _)| format!("run-chooser-folded:{}", root.display()))
    }

    /// The configuration types whose groups are folded in the chooser, kept per project.
    pub fn folded_groups(&self) -> Vec<String> {
        self.folded_key().and_then(|key| crate::session::ui_load(&self.backend.dirs.data, &key)).unwrap_or_default()
    }

    pub fn toggle_group(&mut self, kind: &str, cx: &mut Context<Self>) {
        let Some(key) = self.folded_key() else { return };
        let mut folded = self.folded_groups();
        match folded.iter().position(|k| k == kind) {
            Some(at) => drop(folded.remove(at)),
            None => folded.push(kind.to_owned()),
        }
        crate::session::ui_store(&self.backend.dirs.data, &key, &folded);
        cx.notify();
    }

    /// Stores the template of `config.kind`; a new configuration of the type starts from it.
    pub fn save_template(&mut self, mut config: RunConfig, cx: &mut Context<Self>) {
        config.id = format!("template:{}", config.kind);
        config.detected = false;
        if let Some(ty) = runtypes::type_for(&config.kind) {
            config.name = ty.label.to_owned();
        }
        self.templates.retain(|t| t.kind != config.kind);
        self.templates.push(config);
        let templates = self.templates.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::run::run_save_templates(&host, &w, templates).await });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| this.tell(format!("Cannot save the templates: {}", e.message), cx)).ok();
            }
        })
        .detach();
    }

    pub fn templates(&self) -> &[RunConfig] {
        &self.templates
    }

    /// Removes a saved configuration, or hides a detected one.
    pub fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(config) = self.configs.iter().find(|c| c.id == id) else { return };
        let hidden = config.detected.then(|| vec![id.to_owned()]);
        let user: Vec<RunConfig> = self.configs.iter().filter(|c| !c.detected && c.id != id).cloned().collect();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::run::run_save_configs(&host, &w, user, hidden).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.reload(cx),
                Err(e) => this.tell(format!("Cannot delete the configuration: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Run with Valgrind Memcheck: the selected native configuration runs under Valgrind (its before launch steps
    /// first), and Memcheck's errors fill the run's Sanitizers tab when it ends.
    pub fn run_with_valgrind(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.selected_config().cloned() else {
            return self.tell("No run configuration selected.".into(), cx);
        };
        if !crate::valgrind::supports(&config) {
            return self.tell(format!("Valgrind Memcheck runs native programs; \"{}\" is not one.", config.name), cx);
        }
        let root = self.key.as_ref().map(|k| k.0.clone()).unwrap_or_default();
        let Some(valgrind) = ide_dap::adapter::resolve_binary("valgrind", &root) else {
            return self.tell("Valgrind is not installed: install it with your package manager (valgrind).".into(), cx);
        };
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let xml = std::env::temp_dir().join(format!("openidea-memcheck-{}-{stamp}.xml", std::process::id()));
        std::fs::remove_file(&xml).ok();
        let mut config = crate::valgrind::wrap(config, &valgrind.to_string_lossy(), &xml);
        config.id = format!("{}:valgrind", config.id);
        config.name = format!("{} (Valgrind Memcheck)", config.name);
        self.start(config, cx);
    }

    pub fn run_selected(&mut self, cx: &mut Context<Self>) {
        match self.selected_config().cloned() {
            Some(config) => self.start(config, cx),
            None if !self.trusted(cx) => self.tell(RESTRICTED.into(), cx),
            None => self.tell("No run configuration selected.".into(), cx),
        }
    }

    /// What the web does before a process starts (`startRun`): saves the editors, runs the before launch
    /// steps, starts the members of a compound and asks before stopping a running instance. What this window
    /// cannot do yet is refused with a message.
    pub fn start(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        self.start_job(config, Job::default(), cx);
    }

    /// Starts `config` and calls `then` once its process ends, with how it ended (none: it never started).
    pub fn start_then(
        &mut self,
        config: RunConfig,
        then: impl FnOnce(&mut Run, Option<Exit>, &mut Context<Run>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let done: Done = Box::new(move |run, _, cx| {
            let exit = run.last_exit.take();
            then(run, exit, cx)
        });
        self.start_job(config, Job { done: Some(done), ..Job::default() }, cx);
    }

    /// Starts the JVM application `config` with the coverage agent and calls `then` once it ends, also by Stop, with
    /// where its report will be (none: it never started).
    pub fn start_covered(
        &mut self,
        config: RunConfig,
        then: impl FnOnce(Option<ide_coverage::CoverageReportSpec>, &mut Context<Run>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let report = CoverageReport::default();
        let planned = report.clone();
        let done: Done = Box::new(move |run, _, cx| {
            let ran = run.last_exit.take().is_some();
            then(planned.borrow_mut().take().filter(|_| ran), cx)
        });
        self.start_job(config, Job { done: Some(done), coverage: Some(report), ..Job::default() }, cx);
    }

    /// Starts `configs` one after the other, until one is stopped.
    pub fn start_each(&mut self, mut configs: std::collections::VecDeque<RunConfig>, cx: &mut Context<Self>) {
        let Some(config) = configs.pop_front() else { return };
        let next = move |run: &mut Self, exit: Option<Exit>, cx: &mut Context<Self>| {
            if exit.is_none_or(|e| !e.stopped) {
                run.start_each(configs, cx);
            }
        };
        self.start_then(config, next, cx);
    }

    /// Starts `runs` one after the other, each in a tab of its own (`n` numbers the first), until one is stopped.
    fn start_in_turn(
        &mut self,
        mut runs: std::collections::VecDeque<RunConfig>,
        n: usize,
        update_snapshots: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(mut config) = runs.pop_front() else { return };
        if n > 1 {
            config.id = format!("{}#{n}", config.id);
            config.name = format!("{} ({n})", config.name);
        }
        let mut job = Job { update_snapshots, ..Job::default() };
        if !runs.is_empty() {
            job.done = Some(Box::new(move |run, _, cx| {
                if run.last_exit.take().is_some_and(|e| !e.stopped) {
                    run.start_in_turn(runs, n + 1, update_snapshots, cx);
                }
            }));
        }
        self.start_job(config, job, cx);
    }

    /// Starts `config` and sends each debug port its output announces (a JVM that waits for a debugger) to `ports`.
    /// On Android the returned action stops that launch and removes its JDWP forward when debugging ends.
    pub fn start_watched(
        &mut self,
        config: RunConfig,
        ports: futures::channel::mpsc::UnboundedSender<u16>,
        pinned: Option<u16>,
        cx: &mut Context<Self>,
    ) -> Option<StopAndroidRun> {
        let watch = Some(OutputWatch::Jvm(ports, crate::jvmagent::PortWatch::new(pinned)));
        let android_serial = (config.kind == "android").then(|| Rc::new(Cell::new(None)));
        self.start_job(config, Job { watch, android_serial: android_serial.clone(), ..Job::default() }, cx);
        Some(self.stop_launch(android_serial?, cx))
    }

    /// Starts `config`, a Go configuration Debug runs under Delve on its run target as `watch` says, and tells
    /// the watch's listener what its output and end announce. The tab keeps `config`. The returned action stops
    /// exactly this launch.
    pub fn start_delve(
        &mut self,
        config: RunConfig,
        watch: crate::godebugtarget::Watch,
        cx: &mut Context<Self>,
    ) -> StopAndroidRun {
        let ended = watch.events();
        let done: Done = Box::new(move |run, _, _| {
            ended.unbounded_send(crate::godebugtarget::Event::Ended(run.last_exit.take())).ok();
        });
        let owner = Rc::new(Cell::new(None));
        let watch = Some(OutputWatch::Delve(Box::new(watch)));
        self.start_job(
            config,
            Job { watch, done: Some(done), android_serial: Some(owner.clone()), ..Job::default() },
            cx,
        );
        self.stop_launch(owner, cx)
    }

    /// Starts the .NET test run `config` with test hosts that wait for a debugger, and sends their process ids to
    /// `hosts`. The returned action stops exactly this launch.
    pub fn start_dotnet_tests(
        &mut self,
        config: RunConfig,
        hosts: futures::channel::mpsc::UnboundedSender<u32>,
        cx: &mut Context<Self>,
    ) -> StopAndroidRun {
        let owner = Rc::new(Cell::new(None));
        let watch = Some(OutputWatch::Dotnet(hosts, Default::default()));
        self.start_job(config, Job { watch, android_serial: Some(owner.clone()), ..Job::default() }, cx);
        self.stop_launch(owner, cx)
    }

    /// Stops the launch `owner` is the tab serial of, unless it ended.
    fn stop_launch(&self, owner: Rc<Cell<Option<usize>>>, cx: &mut Context<Self>) -> StopAndroidRun {
        let run = cx.weak_entity();
        Box::new(move |cx| {
            let Some(serial) = owner.get() else { return };
            run.update(cx, |run, cx| {
                if let Some(tab) = run.tabs.iter().position(|t| t.serial == serial && t.exit.is_none() && !t.stopping) {
                    run.stop(tab, cx);
                }
            })
            .ok();
        })
    }

    /// An Android run goes to the device its configuration names (the Device field, else `ANDROID_SERIAL` in its
    /// environment), else to the one the Logcat window watches; the console shows what it does rather than its script.
    fn for_device(&self, mut config: RunConfig, cx: &App) -> RunConfig {
        if config.kind != "android" {
            return config;
        }
        // From its fields: a saved configuration runs the script and adb of this version.
        if let Some(kind) = crate::runtypes::type_for("android") {
            let params = config.extras.params.clone();
            config = kind.apply(config, params);
        }
        config.extras.display = Some(crate::runtypes::android_display(&config.extras.params));
        let named = config.extras.params.get("device").map(|d| d.trim().to_owned()).filter(|d| !d.is_empty());
        let serial = named
            .or_else(|| config.env.get("ANDROID_SERIAL").cloned())
            .or_else(|| self.workspace.upgrade().and_then(|w| w.read(cx).android_serial(cx)));
        if let Some(serial) = serial {
            config.env.insert("ANDROID_SERIAL".into(), serial);
        }
        config
    }

    /// Starts `config` as Run would and tells `started` once its process started, or why it did not.
    pub fn start_reporting(&mut self, config: RunConfig, started: Started, cx: &mut Context<Self>) {
        self.start_job(config, Job { started: Some(started), ..Job::default() }, cx);
    }

    fn start_job(&mut self, config: RunConfig, mut job: Job, cx: &mut Context<Self>) {
        // An attach configuration has no process to start: Run attaches the debugger as Debug does.
        if config.kind == "node-attach" {
            job.debug = true;
        }
        // A gutter run follows the project's Rust test runner.
        let config = if config.id.starts_with("gutter:") {
            let nextest = crate::targets::nextest(&self.backend.host, &self.backend.window);
            crate::targets::with_rust_test_runner(config, nextest)
        } else {
            config
        };
        let config = crate::targets::with_project_cargo_options(config, &self.backend.host, &self.backend.window);
        let config = if config.id == crate::evcxr::CONFIG_ID {
            crate::evcxr::with_toolchain(config, &self.backend.host, &self.backend.window)
        } else {
            config
        };
        if !self.trusted(cx) {
            self.message = Some(RESTRICTED.into());
            self.tell(RESTRICTED.into(), cx);
            cx.notify();
            return job.fail(self, RESTRICTED.into(), cx);
        }
        let checked = crate::targets::with_project_jdk(config.clone(), &self.backend.host, &self.backend.window);
        if let Err(why) = self.supported(&checked, job.debug, 0) {
            self.tell(why.clone(), cx);
            return job.fail(self, why, cx);
        }
        // A test of an Android module runs with the variant chosen now.
        let android = crate::android::unittests::with_variant(
            config,
            self.root().unwrap_or(Path::new("")),
            &self.android_builds,
            &self.android_modules,
        );
        let config = match android {
            Ok(config) => config,
            Err(why) => {
                self.tell(why.clone(), cx);
                return job.fail(self, why, cx);
            }
        };
        job.chain.push(config.id.clone());
        let editors = self.workspace.read_with(cx, |w, _| w.editors().clone()).ok();
        // A background configure does not save the user's files.
        let Some(editors) = editors.filter(|e| !job.quiet && !e.read(cx).to_save(cx).is_empty()) else {
            return self.steps(config, 0, job, cx);
        };
        let launched = self.tabs.iter().filter(|t| t.config.id == config.id).filter_map(|t| t.automatic.clone());
        let launched: Vec<_> = launched.chain(job.automatic.clone()).collect();
        for view in editors.read(cx).to_save(cx) {
            self.launch_saves.entry(view.read(cx).doc).or_default().extend(launched.iter().cloned());
        }
        let run = cx.entity();
        editors
            .update(cx, |e, cx| e.save_all_then(move |_, cx| run.update(cx, |r, cx| r.steps(config, 0, job, cx)), cx));
    }

    /// The `rustc` of the project's Rust toolchain, else the one on the search path.
    fn rustc(&self) -> Option<PathBuf> {
        let project = self.backend.host.project(&self.backend.window).ok()?;
        ide_sdk::cargo::rustc(&project.root, &project.settings.effective())
    }

    fn supported(&self, config: &RunConfig, debug: bool, depth: usize) -> Result<(), String> {
        let name = &config.name;
        if depth > 8 {
            return Err(format!("The compound '{name}' includes itself."));
        }
        if let Some(step) = config.extras.before_launch.iter().find(|t| !STEPS.contains(&t.kind.as_str())) {
            return Err(format!(
                "The before launch step '{}' of '{name}' is not supported here yet; it was not started.",
                step.kind
            ));
        }
        let root = self.key.as_ref().map(|k| PathBuf::from(&k.0)).unwrap_or_default();
        rustc_found(config, || self.rustc().is_some())?;
        let has_sh = || runtypes::finds_sh(config, &root);
        if let Some(why) = runtypes::unavailable(config, debug, cfg!(windows), has_sh) {
            return Err(why.to_owned());
        }
        if let Some(why) = runtypes::kotlin_unavailable(config, &root) {
            return Err(why);
        }
        if config.kind == "compound" {
            for id in &config.extras.compound {
                let member = self.configs.iter().find(|c| &c.id == id);
                member
                    .ok_or_else(|| format!("A configuration of '{name}' no longer exists."))
                    .and_then(|m| self.supported(m, debug, depth + 1))?;
            }
        }
        Ok(())
    }

    /// The before launch steps in order (as the web's `runBeforeLaunch`): a step that runs a process gets its own
    /// tab, the next one starts when it exits with 0, the first failure stops the launch.
    fn steps(&mut self, config: RunConfig, at: usize, mut job: Job, cx: &mut Context<Self>) {
        if let Some(state) = &job.automatic
            && self.scheduled_tab(state).is_none_or(|i| self.tabs[i].exit.is_none())
        {
            return job.finish(self, false, cx);
        }
        let mut config = config;
        let compiles = config
            .extras
            .before_launch
            .iter()
            .any(|t| t.kind == "command" && runtypes::rustc_compiles(&config.extras.params, &t.target));
        if config.kind == "rustc" && compiles && job.rundir.is_none() {
            match runtypes::RunDir::create() {
                Ok(dir) => {
                    config.command = dir.binary(config.extras.params.get("file").map_or("", |f| f.trim()));
                    job.rundir = Some(dir);
                }
                Err(e) => {
                    let why = format!("Cannot create the output folder: {e}");
                    return self.step_failed(&config.name, "Rust Single File", &why, job, cx);
                }
            }
        }
        if config.kind == "cmake"
            && config.args.first().is_some_and(|a| a == "--install")
            && let Some(profile) = config.extras.params.get("cmakeProfile")
            && self.cmake_profile() != Some(profile.as_str())
        {
            return self.step_failed(
                &config.name,
                "CMake Install",
                &format!("Select the saved CMake profile '{profile}' before installing."),
                job,
                cx,
            );
        }
        // These start after Debug ran the steps.
        let debugger_ran_them = matches!(job.watch, Some(OutputWatch::Delve(_) | OutputWatch::Dotnet(..)));
        let Some(task) = config.extras.before_launch.get(at).filter(|_| !debugger_ran_them).cloned() else {
            return self.proceed(config, job, cx);
        };
        let root = self.key.as_ref().map(|k| k.0.clone()).unwrap_or_default();
        let label = step_label(&task, &self.configs);
        let target = task.target.clone();
        let sub = match task.kind.as_str() {
            "run" if self.configs.iter().any(|c| c.id == target && cmake::is_build(c)) => {
                let build =
                    crate::build::Job::Project { kind: ide_build::compile::BuildKind::Build, cmake: Some(target) };
                return self.build_step(config, at, build, label, job, cx);
            }
            "build" => {
                let cmake = Some(target).filter(|t| !t.is_empty());
                let build = crate::build::Job::Project { kind: ide_build::compile::BuildKind::Build, cmake };
                return self.build_step(config, at, build, label, job, cx);
            }
            "dotnetBuild" => match dotnet_build(&config, &root, job.debug) {
                Some(build) => return self.build_step(config, at, build, label, job, cx),
                None => Err("Select a .NET project".to_owned()),
            },
            "run" => match self.configs.iter().find(|c| c.id == target).cloned() {
                _ if job.chain.contains(&target) => Err("The before launch tasks run in a cycle".to_owned()),
                Some(other) => Ok(other),
                None => Err(format!("Configuration '{target}' no longer exists")),
            },
            "command" if target.trim().is_empty() => Err("No command".to_owned()),
            "command" => {
                let line = match config.kind.as_str() {
                    "cc" => runtypes::cc_step(&config.extras.params, &target),
                    "rustc" => {
                        let rustc = self.rustc();
                        let file = config.extras.params.get("file").map_or("", |f| f.trim());
                        let out = job.rundir.as_ref().map(|d| d.binary(file)).unwrap_or_default();
                        runtypes::rustc_step(
                            &config.extras.params,
                            &target,
                            rustc.as_deref().and_then(|p| p.to_str()),
                            &out,
                        )
                    }
                    _ => target,
                };
                let mut step = step_config(&config, &line, &line, Vec::new(), config.cwd.clone());
                if config.kind == "kotlin-file" {
                    // kotlinc needs the configuration's PATH and the JAVA_HOME of the project JDK, here.
                    let local =
                        crate::targets::with_project_jdk(config.clone(), &self.backend.host, &self.backend.window);
                    step.env = if local.extras.target.as_deref().is_none_or(str::is_empty) {
                        local.env
                    } else {
                        config.env.clone()
                    };
                }
                Ok(step)
            }
            kind @ ("maven" | "gradle") => {
                let dir = task.project_dir.as_deref().filter(|d| !d.is_empty()).map(|d| root.join(d));
                let dir = dir.unwrap_or(root.clone());
                let args = build_tool_args(kind, &target);
                if args.is_empty() {
                    Err("The build tool project is unavailable or the command line is empty".to_owned())
                } else {
                    let program = before_launch_program(&dir, kind, cfg!(windows));
                    Ok(step_config(&config, &label, &program, args, Some(dir.into())))
                }
            }
            kind => Err(format!("Unknown before launch task '{kind}'")),
        };
        match sub {
            Err(why) => self.step_failed(&config.name, &label, &why, job, cx),
            Ok(sub) => {
                let (name, failed) = (config.name.clone(), sub.name.clone());
                let quiet = job.quiet;
                let chain = job.chain.clone();
                let done: Done = Box::new(move |this, ok, cx| {
                    if ok {
                        this.steps(config, at + 1, job, cx);
                    } else {
                        this.step_failed(&name, &label, &format!("'{failed}' failed"), job, cx);
                    }
                });
                self.start_job(sub, Job { quiet, chain, done: Some(done), step: true, ..Job::default() }, cx);
            }
        }
    }

    /// A before launch build in the Build tool window; the next step starts when it succeeds.
    fn build_step(
        &mut self,
        config: RunConfig,
        at: usize,
        build: crate::build::Job,
        label: String,
        job: Job,
        cx: &mut Context<Self>,
    ) {
        let name = config.name.clone();
        let then = move |this: &mut Run, ok: bool, cx: &mut Context<Run>| {
            if ok {
                this.steps(config, at + 1, job, cx);
            } else {
                this.step_failed(&name, &label, "Build failed", job, cx);
            }
        };
        let run = cx.entity();
        let Ok(panel) = self.workspace.read_with(cx, |w, _| w.build().clone()) else { return };
        let then = move |ok: bool, cx: &mut Context<crate::build::BuildPanel>| {
            cx.defer(move |cx| run.update(cx, |r, cx| then(r, ok, cx)))
        };
        panel.update(cx, |b, cx| b.run_job(build, Box::new(then), cx));
    }

    fn step_failed(&mut self, name: &str, label: &str, why: &str, job: Job, cx: &mut Context<Self>) {
        let text = format!("'{name}' was not started. Before launch: {label}: {why}");
        self.tell(text.clone(), cx);
        job.fail(self, text, cx);
    }

    /// Runs the before launch steps of `config`, then debugs it (as the web's `debugLaunch` after `prepareLaunch`);
    /// `done` learns whether the steps succeeded.
    pub fn debug_after_steps(&mut self, config: RunConfig, done: Done, cx: &mut Context<Self>) {
        self.start_job(config, Job { debug: true, done: Some(done), ..Job::default() }, cx);
    }

    /// Runs the before launch steps of `config`, then `then` instead of the configuration itself.
    pub fn after_steps(
        &mut self,
        config: RunConfig,
        then: impl FnOnce(&mut Run, RunConfig, &mut Context<Run>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.start_job(config, Job { then: Some(Box::new(then)), ..Job::default() }, cx);
    }

    fn proceed(&mut self, config: RunConfig, mut job: Job, cx: &mut Context<Self>) {
        if let Some(then) = job.then.take() {
            then(self, config, cx);
            return job.finish(self, true, cx);
        }
        if job.debug {
            // The steps have run: the session starts without running them again.
            let rundir = job.rundir.take();
            if let Ok(debugger) = self.workspace.read_with(cx, |w, _| w.debugger().clone()) {
                cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_after_steps(config, rundir, cx)));
            }
            return job.finish(self, true, cx);
        }
        if is_local_dotnet(&config) {
            let task = self.backend.call_trusted(cx, move |host, w| async move {
                ops::run::run_dotnet_resolve(&host, &w, config, false).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| match result {
                    Ok(config) => this.ready(runtypes::dotnet_resolved(config), job, cx),
                    Err(e) => {
                        this.tell(e.message.clone(), cx);
                        job.fail(this, e.message, cx);
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        if !crate::javarun::needs_resolve(&config) {
            return self.ready(config, job, cx);
        }
        let root = self.key.as_ref().map(|k| PathBuf::from(&k.0)).unwrap_or_default();
        let covered = job.coverage.is_some();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let config = match crate::javarun::resolve(&host, &w, &root, config).await? {
                Ok(resolved) => resolved.config,
                Err(why) => return Ok(Err(why)),
            };
            if !covered {
                return Ok(Ok((config, None)));
            }
            use ide_coverage::CoveragePrepared;
            Ok(match ops::coverage::coverage_prepare(&host, &w, config).await {
                Ok(CoveragePrepared::Ready { launch, report, .. }) => Ok((*launch, Some(report))),
                Ok(CoveragePrepared::Unsupported { reason }) => Err(reason),
                Ok(CoveragePrepared::MissingTool { message, .. }) => Err(message),
                Err(e) => Err(e.message),
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(Ok((config, report))) => {
                    if let Some(slot) = &job.coverage {
                        *slot.borrow_mut() = report;
                    }
                    this.ready(config, job, cx)
                }
                Ok(Err(why)) => {
                    this.tell(why.clone(), cx);
                    job.fail(this, why, cx);
                }
                Err(e) => {
                    let text = format!("Cannot resolve the classpath: {}", e.message);
                    this.tell(text.clone(), cx);
                    job.fail(this, text, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn ready(&mut self, config: RunConfig, job: Job, cx: &mut Context<Self>) {
        if config.kind == "compound" {
            let members: Vec<RunConfig> = config
                .extras
                .compound
                .iter()
                .filter_map(|id| self.configs.iter().find(|c| &c.id == id))
                .cloned()
                .collect();
            members.into_iter().for_each(|m| self.start(m, cx));
            return job.finish(self, true, cx);
        }
        // The debugger replaced its own session of a Go target run: no question about the run it ended.
        let parallel = config.allow_parallel || matches!(job.watch, Some(OutputWatch::Delve(_)));
        if job.started.is_some() && !parallel && self.runs_here(&config) {
            return job.fail(self, format!("{} is still running", config.name), cx);
        }
        if !job.step && !parallel && self.runs_here(&config) {
            let confirm =
                self.backend.call(cx, |host, _| async move { Ok(host.global_settings.effective().run.confirm_rerun) });
            cx.spawn(async move |this, cx| {
                let confirm = confirm.await.unwrap_or(true);
                this.update(
                    cx,
                    |this, cx| {
                        if confirm { this.ask_rerun(config, job, cx) } else { this.restart(config, job, cx) }
                    },
                )
                .ok();
            })
            .detach();
            return;
        }
        self.launch(config, job, cx);
    }

    fn ask_rerun(&mut self, config: RunConfig, job: Job, cx: &mut Context<Self>) {
        let (Some(handle), Ok(overlay)) = (self.window.get(), self.workspace.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return self.restart(config, job, cx);
        };
        let run = cx.entity();
        let prompt = Prompt {
            title: crate::locale::message("\"{name}\" is running", "name", &config.name),
            body: "Stop it and run it again?".into(),
            input: None,
            choices: vec![
                Choice::new("Stop and Rerun", move |_, _, cx| run.update(cx, |r, cx| r.restart(config, job, cx)))
                    .primary(),
                Choice::cancel(),
            ],
        };
        cx.spawn(async move |_, cx| {
            handle.update(cx, |_, window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
        })
        .detach();
    }

    /// Stops the running instances and starts again once they are gone (they may hold a port or a lock).
    /// `job` rides along so a debug run keeps its port watch across the stop.
    fn restart(&mut self, config: RunConfig, job: Job, cx: &mut Context<Self>) {
        let device = self.device_of(&config);
        for i in 0..self.tabs.len() {
            if self.tabs[i].is_instance(&config, device.as_deref()) {
                self.stop(i, cx);
            }
        }
        if self.runs_here(&config) {
            self.restarting.push((config, job));
        } else {
            self.launch(config, job, cx);
        }
    }

    /// Every start, rerun and restart ends here: an Android run gets its device now, or the one connected device.
    fn launch(&mut self, config: RunConfig, job: Job, cx: &mut Context<Self>) {
        let config = crate::python::with_test_runner(config, &crate::python::test_runner(&self.backend));
        let own = !job.step && !job.quiet && !matches!(job.watch, Some(OutputWatch::Delve(_)));
        if let Some(chosen) = self.chosen_device(&config).filter(|_| own && job.device.is_none()) {
            return self.launch_on_device(config, job, chosen, cx);
        }
        let mut config = self.for_device(config, cx);
        if let Some(device) = job.device.as_ref().filter(|_| config.kind == "android") {
            devices::on_device(&mut config, device, false);
        }
        if config.kind != "android" || config.env.contains_key("ANDROID_SERIAL") {
            return self.launch_on(config, job, cx);
        }
        let found = cx.background_spawn(async { ide_android::devices().map_err(|e| e.message) });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            this.update(cx, |this, cx| match single_device(found) {
                Ok(serial) => {
                    let mut config = config;
                    config.env.insert("ANDROID_SERIAL".into(), serial);
                    this.launch_on(config, job, cx);
                }
                Err(why) => {
                    this.tell(why, cx);
                    job.finish(this, false, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn launch_on(&mut self, config: RunConfig, mut job: Job, cx: &mut Context<Self>) {
        if let Some(state) = &job.automatic
            && self.scheduled_tab(state).is_none_or(|i| self.tabs[i].exit.is_none())
        {
            return job.finish(self, false, cx);
        }
        if let Some(OutputWatch::Delve(w)) = &job.watch
            && w.cancelled()
        {
            return job.finish(self, false, cx);
        }
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let config = testtree::with_report(config, root.as_deref());
        let config = sanitizers::with_defaults(testtree::with_reporting(config));
        let mut launch = config.clone();
        let xcresult = match xcresult::Bundle::prepare(&mut launch) {
            Ok(bundle) => bundle,
            Err(e) => {
                let message = format!("Cannot prepare the Xcode test results folder. {e}");
                self.tell(message.clone(), cx);
                return job.fail(self, message, cx);
            }
        };
        let pty = config.kind != "flutter" && config.extras.emulate_terminal;
        let id = Rc::new(Cell::new(None::<RunId>));
        let (sink, feed) = pipe();
        let cwd = config.cwd.clone().map(|p| p.0);
        let view = self.output_view(id.clone(), feed, pty, cwd, cx);
        self.serial += 1;
        let serial = self.serial;
        if let Some(owner) = job.android_serial {
            owner.set(Some(serial));
        }
        if let Some(done) = job.done {
            self.after.push((serial, done));
        }
        if let Some(started) = job.started.take() {
            self.reporting.push((serial, started));
        }
        let tests = testtree::recognised(&config).then(|| {
            // The paths of the results are relative to the folder the run works in.
            let cwd = testtree::run_dir(config.cwd.as_deref(), root.as_deref());
            let (feed, wake) = testtree::Shared::in_dir(&config, cwd.as_deref());
            let rerun_of = testtree::node_rerun_base(&config, root.as_deref())
                .unwrap_or_else(|| job.cargo_rerun.as_ref().map_or(&config, |r| &r.original).clone());
            let (of, data) = (rerun_of.clone(), self.backend.dirs.data.clone());
            let panel = cx.new(|cx| TestPanel::new(feed.clone(), wake, of, data, cx));
            let sub = cx.subscribe(&panel, move |this, panel, event: &TestEvt, cx| match event {
                TestEvt::Selected => cx.notify(),
                TestEvt::Jump { target, focus } => {
                    let link = Link::File { start: 0, end: 0, target: target.clone() };
                    open_link_with(link, *focus, &this.workspace, this.window.get(), &this.backend, cwd.clone(), cx);
                }
                TestEvt::Launch(how, tests) => {
                    let runs = testtree::rerun_failed_runs(&rerun_of, tests, &panel.read(cx).kotest());
                    this.launch_tests(*how, runs, cx);
                }
                TestEvt::ShowDiff { name, comparison } => {
                    show_values(&this.workspace, this.window.get(), name, comparison.clone(), cx)
                }
                TestEvt::UpdateSnapshots => match panel.read(cx).snapshot_runs(&rerun_of) {
                    Ok(runs) => this.start_in_turn(runs, 1, true, cx),
                    Err(why) => this.tell(why, cx),
                },
                TestEvt::RerunFailed => {
                    let (failed, kotest) = (panel.read(cx).failed(), panel.read(cx).kotest());
                    let runs = testtree::rerun_failed_runs(&rerun_of, &failed, &kotest);
                    if !runs.is_empty() {
                        let nextest = crate::targets::nextest(&this.backend.host, &this.backend.window);
                        let mut runs = runs.into_iter().map(|c| crate::targets::with_rust_test_runner(c, nextest));
                        if testtree::framework_of(&rerun_of) == Some(testtree::Framework::Cargo) {
                            let first = runs.next().unwrap();
                            let rerun = CargoRerun { original: rerun_of.clone(), doctests: runs.next() };
                            this.start_job(first, Job { cargo_rerun: Some(Rc::new(rerun)), ..Job::default() }, cx);
                        } else {
                            this.start_in_turn(runs.collect(), 1, false, cx);
                        }
                    }
                }
            });
            (feed, panel, sub)
        });
        let run_dir = config.cwd.clone().map(|p| match &root {
            Some(root) => ide_core::host_path::join(root, &p.0),
            None => p.0,
        });
        let (san_feed, wake, woken) = sanitizers::feed(root, run_dir.clone());
        let san_panel = cx.new(|cx| SanitizerPanel::new(san_feed.clone(), woken, cx));
        let san_sub = cx.subscribe(&san_panel, move |this, _, event: &SanitizerEvent, cx| match event {
            SanitizerEvent::Changed => cx.notify(),
            SanitizerEvent::Jump(target) => {
                let link = Link::File { start: 0, end: 0, target: target.clone() };
                open_link(link, &this.workspace, this.window.get(), &this.backend, run_dir.clone(), cx);
            }
        });
        let san = sanitizers::watches(&config).then(|| (san_feed.clone(), wake));
        let doctest_output = job.cargo_rerun.as_ref().and_then(|r| r.doctests.as_ref()).map(|_| sink.clone());
        let mut tab = RunTab {
            automatic: None,
            xcode_session: None,
            xcresult,
            flutter: (config.kind == "flutter").then(Default::default),
            device: self.device_of(&config),
            view,
            id,
            config,
            serial,
            exit: None,
            stopping: false,
            stops: 0,
            started: std::time::SystemTime::now(),
            tests,
            cargo_rerun: job.cargo_rerun,
            rundir: job.rundir,
            doctest_output,
            output: Default::default(),
            first_failure: None,
            sanitizers: (san_feed, san_panel, san_sub),
            show_sanitizers: false,
            console: Console::default(),
            unity: None,
        };
        // A finished run of the same configuration is replaced; a running one is left alone.
        let mut config = launch;
        let reuse = match &job.automatic {
            Some(state) => self.scheduled_tab(state),
            None => self.tabs.iter().position(|t| t.exit.is_some() && t.is_instance(&config, tab.device.as_deref())),
        };
        let keep_active = job.quiet && !self.tabs.is_empty();
        let index = match reuse {
            Some(i) => {
                if self.tabs[i].config.args == tab.config.args {
                    tab.automatic = self.tabs[i].automatic.take();
                }
                self.tabs[i] = tab;
                i
            }
            None => {
                self.tabs.push(tab);
                self.tabs.len() - 1
            }
        };
        if !keep_active {
            self.active = index;
        }
        if let Some(pending) = job.console.take() {
            let mut pending = pending.borrow_mut();
            let console = &mut self.tabs[index].console;
            (console.queue, console.paste) = (std::mem::take(&mut pending.queue), pending.paste);
            drop(pending);
            self.wait_for_console(index, cx);
        }
        if unity::is_unity(&config) {
            return self.start_unity(index, &config, sink, cx);
        }
        crate::flutter::prepare(&mut config, self.flutter_device());
        self.ios.apply(&mut config);
        if let Some(device) = &job.device {
            devices::on_device(&mut config, device, false);
        }
        if job.update_snapshots {
            config.args.push("-u".into());
        }
        // Only what is launched is the debug run; the tab keeps the configuration as it is.
        if let Some(OutputWatch::Delve(w)) = &job.watch {
            config = testtree::with_reporting(w.launch().clone());
        }
        if matches!(job.watch, Some(OutputWatch::Dotnet(..))) {
            let root = self.key.as_ref().map(|k| k.0.clone()).unwrap_or_default();
            let dir = config.cwd.as_ref().map_or(root.clone(), |d| root.join(&d.0));
            config = crate::dotnettests::debug_launch(config, Some(&dir));
        }
        if matches!(job.watch, Some(OutputWatch::Xcode(_))) {
            config.extras.params.insert(ide_run::xcode::WAIT_FOR_DEBUGGER_PARAM.into(), "true".into());
        }
        self.start_process(index, config, sink, san, job.watch, cx);
    }

    /// The connection to the project's machine is back: its running processes write to their tabs again.
    /// None runs on a restarted server, where their ids may name others.
    pub fn reconnected(&mut self, restarted: bool, cx: &mut Context<Self>) {
        if restarted {
            let open: Vec<_> = self.tabs.iter().filter(|t| t.exit.is_none()).filter_map(|t| t.id.get()).collect();
            return open.into_iter().for_each(|run| self.exited(run, None, cx));
        }
        for tab in self.tabs.iter().filter(|t| t.exit.is_none()) {
            let (Some(run), Some(output)) = (tab.id.get(), tab.output.lock().unwrap().clone()) else { continue };
            // Test results and reports were built from the output so far, which must not count twice.
            let replay = tab.tests.is_none();
            let (live, view) = (output.clone(), tab.view.clone());
            let task = self.backend.call(cx, move |host, w| async move {
                ops::run::run_attach(&host, &w, run, Channel::new(move |chunk| live(chunk))).await
            });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                this.update(cx, |this, cx| {
                    let running = match result {
                        Ok(attached) => {
                            if replay {
                                view.update(cx, |v, cx| v.reset(cx));
                                attached.buffered.into_iter().for_each(|chunk| output(chunk));
                            }
                            attached.info.running
                        }
                        Err(_) => false,
                    };
                    if !running && this.tabs.iter().any(|t| t.id.get() == Some(run) && t.exit.is_none()) {
                        this.exited(run, None, cx);
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn start_process(
        &self,
        index: usize,
        config: RunConfig,
        sink: Sink,
        san: Option<(sanitizers::Feed, sanitizers::Wake)>,
        watch: Option<OutputWatch>,
        cx: &mut Context<Self>,
    ) {
        let tab = &self.tabs[index];
        let (serial, id, view) = (tab.serial, tab.id.clone(), tab.view.clone());
        let feed = tab.tests.as_ref().map(|t| t.0.clone());
        let pty = config.extras.emulate_terminal;
        let output = sink.clone();
        let slot = tab.output.clone();
        let flutter = tab.flutter.clone();
        let mut watch = watch;
        let xcode_start = match &mut watch {
            Some(OutputWatch::Xcode(w)) => w.started.take(),
            _ => None,
        };
        let watch = watch.map(std::sync::Mutex::new);
        let py_records = crate::python::reports_records(&config)
            .then(|| std::sync::Mutex::new(crate::python::RecordFilter::default()));
        // The records of the Ruby test reporter go to the test tree only.
        let records = (feed.is_some() && testtree::framework_of(&config) == Some(testtree::Framework::Ruby))
            .then(|| std::sync::Mutex::new(testtree::RecordFilter::default()));
        // Swift Testing's event stream shares stdout with the readable output; the console shows only the latter.
        let swift = (testtree::framework_of(&config) == Some(testtree::Framework::Swift))
            .then(|| std::sync::Mutex::new(crate::swifttest::ConsoleFilter::default()));
        // The records of the IDE's JS test reporter are the test tree's, not the console's.
        let js_records = testtree::records_runner(&config)
            .map(|_| JsRecordFilter::default())
            .or_else(|| testtree::js_report(&config).map(JsRecordFilter::with_mark))
            .or_else(|| {
                let php = testtree::framework_of(&config) == Some(testtree::Framework::Php);
                php.then(|| JsRecordFilter::with_mark(crate::phptests::MARK))
            })
            .map(std::sync::Mutex::new);
        let started = self.backend.call_trusted(cx, move |host, w| async move {
            #[cfg(windows)]
            let (config, stream) = {
                let mut config = config;
                let file = crate::swifttest::EventFile::prepare(&mut config, || {
                    feed.is_some() && crate::swifttest::stream_supported()
                })?;
                (config, file.map(|f| std::sync::Mutex::new(Some(f))))
            };
            let take = std::sync::Arc::new(move |mut chunk: OutputChunk| {
                // The host sends its final system line after both streams drain and before RunExited.
                #[cfg(windows)]
                if let (Some(stream), Some(feed)) = (&stream, &feed) {
                    let done = matches!(&chunk, OutputChunk::System { text } if text.starts_with('\n'));
                    let mut current = stream.lock().unwrap();
                    if let Some(file) = current.as_mut() {
                        let result = file.drain(|line| feed.lock().unwrap().push_record(line));
                        if done {
                            if let Err(err) = result
                                && err.kind() != std::io::ErrorKind::NotFound
                            {
                                tracing::warn!("reading the Swift test stream: {err}");
                            }
                            current.take();
                        }
                    }
                }
                if let (Some(feed), OutputChunk::Stdout { text } | OutputChunk::Stderr { text }) = (&feed, &chunk) {
                    let stderr = matches!(chunk, OutputChunk::Stderr { .. });
                    feed.lock().unwrap().push_from(stderr, text);
                }
                if let Some(machine) = &flutter {
                    match &mut chunk {
                        OutputChunk::Stdout { text } => {
                            *text = machine.lock().unwrap().push(text);
                            if text.is_empty() {
                                return;
                            }
                        }
                        OutputChunk::System { .. } => {
                            let rest = machine.lock().unwrap().finish();
                            if !rest.is_empty() {
                                output.send(render_chunk(OutputChunk::Stdout { text: rest }, pty));
                            }
                        }
                        _ => {}
                    }
                }
                // The sanitizers write to stderr; a terminal merges the streams.
                let report_text = match &chunk {
                    OutputChunk::Stderr { text } => Some(text),
                    OutputChunk::Stdout { text } if pty => Some(text),
                    _ => None,
                };
                if let (Some((reports, wake)), Some(text)) = (&san, report_text)
                    && reports.lock().unwrap().push(text)
                {
                    wake.wake();
                }
                if let (Some(records), OutputChunk::Stdout { text }) = (&records, &mut chunk) {
                    *text = records.lock().unwrap().filter(text);
                    if text.is_empty() {
                        return;
                    }
                }
                // The host sends the final system message after draining both streams.
                if let (Some(records), OutputChunk::System { .. }) = (&records, &chunk) {
                    let rest = records.lock().unwrap().flush();
                    if !rest.is_empty() {
                        output.send(render_chunk(OutputChunk::Stdout { text: rest }, pty));
                    }
                }
                if let (Some(records), OutputChunk::Stdout { text }) = (&js_records, &mut chunk) {
                    *text = records.lock().unwrap().filter(text);
                    if text.is_empty() {
                        return;
                    }
                }
                if let Some(watch) = &watch {
                    match &mut *watch.lock().unwrap() {
                        OutputWatch::Jvm(tx, ports) => {
                            if let OutputChunk::Stdout { text } | OutputChunk::Stderr { text } = &chunk {
                                ports.push(text).into_iter().for_each(|p| tx.unbounded_send(p).unwrap_or_default());
                            }
                        }
                        OutputWatch::Dotnet(tx, hosts) => {
                            if let OutputChunk::Stdout { text } = &chunk {
                                hosts.push(text).into_iter().for_each(|p| tx.unbounded_send(p).unwrap_or_default());
                            }
                        }
                        OutputWatch::Xcode(w) => w.push(&chunk),
                        OutputWatch::Delve(w) => w.push(&chunk),
                    }
                }
                let chunk = match (&py_records, &swift, chunk) {
                    (Some(f), _, OutputChunk::Stdout { text }) => {
                        OutputChunk::Stdout { text: f.lock().unwrap().filter(&text) }
                    }
                    (_, Some(filter), OutputChunk::Stdout { text }) => {
                        OutputChunk::Stdout { text: filter.lock().unwrap().filter(&text) }
                    }
                    (_, Some(filter), OutputChunk::System { text }) => {
                        let rest = filter.lock().unwrap().flush();
                        if !rest.is_empty() {
                            output.send(render_chunk(OutputChunk::Stdout { text: rest + "\n" }, pty));
                        }
                        OutputChunk::System { text }
                    }
                    (_, _, chunk) => chunk,
                };
                output.send(render_chunk(chunk, pty))
            });
            *slot.lock().unwrap() = Some(take.clone());
            let channel = Channel::new(move |chunk| take(chunk));
            let config = crate::python::with_project_interpreter(&host, &w, config).await;
            ops::run::run_start(&host, &w, config, channel, None).await
        });
        cx.spawn(async move |this, cx| {
            let result = started.await;
            this.update(cx, |this, cx| match result {
                Ok(info) => {
                    id.set(Some(info.id));
                    if let Some(tx) = xcode_start {
                        tx.send(info.id).ok();
                    }
                    if let Some(at) = this.reporting.iter().position(|(s, _)| *s == serial) {
                        let (_, started) = this.reporting.remove(at);
                        started(this, Ok(()), cx);
                    }
                    // Stop was asked while it started: as many stops as were asked (a second one kills), so the
                    // configured graceful shutdown gets its time. A closed tab shows nothing more: it is killed.
                    let stops = match this.tabs.iter().find(|t| t.serial == serial) {
                        None => 2,
                        Some(t) if t.stopping => t.stops.clamp(1, 2),
                        Some(_) => 0,
                    };
                    for _ in 0..stops {
                        this.send_stop(info.id, cx);
                    }
                    if let Some(i) = this.early.iter().position(|(run, _)| *run == info.id) {
                        let (run, code) = this.early.remove(i);
                        this.exited(run, code, cx);
                    }
                    if info.pty {
                        let (cols, rows) = view.read(cx).size();
                        this.backend
                            .call_trusted(
                                cx,
                                move |host, _| async move { ops::run::run_resize(&host, info.id, cols, rows) },
                            )
                            .detach();
                    }
                    cx.notify();
                }
                Err(e) => {
                    sink.try_send(format!("\x1b[31m{}\x1b[0m\r\n", e.message));
                    let mut dropped = Console::default();
                    if let Some(tab) = this.tabs.iter_mut().find(|t| t.serial == serial) {
                        tab.exit = Some(None);
                        dropped = std::mem::take(&mut tab.console);
                        tab.rundir.take();
                        tab.xcresult.take();
                        if let Some((feed, ..)) = &tab.tests {
                            feed.lock().unwrap().finish(None);
                        }
                    }
                    this.tell(format!("Cannot run: {}", e.message), cx);
                    Self::tell_dropped(&this.workspace, dropped, cx);
                    if let Some(at) = this.reporting.iter().position(|(s, _)| *s == serial) {
                        let (_, started) = this.reporting.remove(at);
                        started(this, Err(e.message.clone()), cx);
                    }
                    for at in (0..this.after.len()).rev() {
                        if this.after[at].0 == serial {
                            let (_, done) = this.after.remove(at);
                            done(this, false, cx);
                        }
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn output_view(
        &self,
        id: Rc<Cell<Option<RunId>>>,
        feed: Feed,
        pty: bool,
        cwd: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> Entity<TermView> {
        let backend = self.backend.clone();
        let (workspace, link_backend, handle) = (self.workspace.clone(), self.backend.clone(), self.window.clone());
        let resize_id = id.clone();
        let resize_backend = backend.clone();
        cx.new(|cx| {
            let input = Serial::new(backend, cx, |host, w, (id, text): (RunId, String)| async move {
                host.require_trust(&w)?;
                ops::run::run_stdin(&host, id, text)
            });
            let mut view = TermView::new(
                Box::new(move |text, _| {
                    if let Some(id) = id.get() {
                        input.push((id, text));
                    }
                }),
                Box::new(move |cols, rows, cx| {
                    if let Some(id) = resize_id.get().filter(|_| pty) {
                        resize_backend
                            .call_trusted(cx, move |host, _| async move { ops::run::run_resize(&host, id, cols, rows) })
                            .detach();
                    }
                }),
                !pty,
                cx,
            );
            view.attach(feed, cx);
            view.plugin_rules = Some(link_backend.window.clone());
            let classes = link_backend.clone();
            view.look_up_classes(Rc::new(move |found, cx| crate::loggerlinks::known(found, &classes, cx)));
            view.on_link(Rc::new(move |link, cx| {
                open_link(link, &workspace, handle.get(), &link_backend, cwd.clone(), cx)
            }));
            view
        })
    }

    fn exited(&mut self, run: RunId, code: Option<i32>, cx: &mut Context<Self>) {
        let Some(index) = self.tabs.iter().position(|t| t.id.get() == Some(run)) else {
            self.early.push((run, code));
            return;
        };
        let tab = &mut self.tabs[index];
        // Rustdoc cannot share --exact with libtest. Keep the tab live across the two processes,
        // including its input/resize callbacks, and never start the second after a stop.
        if let Some(sink) = tab.doctest_output.take()
            && !tab.stopping
            && let Some(exit) = code
            && let Some(docs) = tab.cargo_rerun.as_ref().and_then(|r| r.doctests.clone())
        {
            if let Some((feed, ..)) = &tab.tests {
                feed.lock().unwrap().continue_cargo(exit);
            }
            tab.first_failure = (exit != 0).then_some(exit);
            tab.id.set(None);
            self.serial += 1;
            tab.serial = self.serial;
            let docs = crate::targets::with_project_cargo_options(docs, &self.backend.host, &self.backend.window);
            return self.start_process(index, docs, sink, None, None, cx);
        }
        let combined = if code == Some(0) { tab.first_failure.or(code) } else { code };
        tab.exit = Some(combined);
        let dropped = std::mem::take(&mut tab.console);
        Self::tell_dropped(&self.workspace, dropped, cx);
        tab.rundir.take();
        if !cmake::configure_configs(std::slice::from_ref(&tab.config)).is_empty() {
            self.configure_ended = Some(std::time::Instant::now());
        }
        if tab.sanitizers.0.lock().unwrap().finish() {
            cx.notify();
        }
        if let Some(xml) = crate::valgrind::xml_of(&tab.config) {
            let root = self.key.as_ref().map(|k| k.0.clone());
            let found = std::fs::read_to_string(&xml).map(|x| crate::valgrind::parse(&x, root.as_deref()));
            std::fs::remove_file(&xml).ok();
            if let Some(found) = found.ok().filter(|f| !f.is_empty()) {
                tab.sanitizers.0.lock().unwrap().reports.extend(found);
                tab.show_sanitizers = true;
                tab.sanitizers.1.update(cx, |_, cx| {
                    cx.emit(SanitizerEvent::Changed);
                    cx.notify();
                });
            }
        }
        if let Some((feed, ..)) = &tab.tests {
            if let Some(bundle) = tab.xcresult.take() {
                let feed = feed.clone();
                let task = self.backend.call_trusted(cx, move |host, w| async move { bundle.read(&host, &w).await });
                cx.spawn(async move |this, cx| {
                    match task.await {
                        Ok(events) => feed.lock().unwrap().results.apply(events),
                        Err(e) => {
                            this.update(cx, |r, cx| r.tell(e.message, cx)).ok();
                        }
                    }
                    feed.lock().unwrap().finish(code);
                })
                .detach();
            } else {
                feed.lock().unwrap().finish(code);
            }
            if crate::dotnettests::is_test_run(&tab.config) {
                cx.emit(TestsEnded { config: tab.config.clone(), feed: feed.clone() });
            }
            let cwd = tab.config.cwd.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let modules = testtree::gradle_test_modules(&tab.config, &cwd);
            let since_ms =
                tab.started.duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64 - 2000.0);
            if !modules.is_empty() {
                let feed = feed.clone();
                let task = self.backend.call_trusted(cx, move |host, w| async move {
                    let mut cases = Vec::new();
                    for module in modules {
                        cases.extend(ops::run::run_test_reports(&host, &w, Some(module.into()), since_ms, None).await?);
                    }
                    Ok(cases)
                });
                cx.spawn(async move |_, _| {
                    if let Ok(cases) = task.await {
                        feed.lock().unwrap().add_reports(cases);
                    }
                })
                .detach();
            }
        }
        let automatic = tab.automatic.clone();
        let (id, serial, stopped) = (tab.config.id.clone(), tab.serial, tab.stopping);
        // A configure (or a CMake build that configured) changes the targets.
        if tab.config.kind == "cmake" {
            self.schedule_reload(cx);
        }
        if let Some(at) = self.restarting.iter().position(|(c, _)| c.id == id && !self.runs_here(c)) {
            let (config, job) = self.restarting.remove(at);
            self.launch(config, job, cx);
        }
        for at in (0..self.after.len()).rev() {
            if self.after[at].0 == serial {
                let (_, done) = self.after.remove(at);
                self.last_exit = Some(Exit { code: combined, stopped });
                done(self, combined == Some(0), cx);
                self.last_exit = None;
            }
        }
        // A stop also drops the rerun a save queued while the test ran.
        match automatic {
            Some(state) if stopped => state.cancel(),
            Some(state) => self.auto_run(&state, cx),
            None => {}
        }
        cx.emit(());
        cx.notify();
    }

    /// A process still starting is stopped once the host gives its id. A first Stop of `flutter run --machine` asks
    /// it to stop the app on the device, and signals it only if it is still running [`FLUTTER_STOP_GRACE`] later.
    pub fn stop(&mut self, tab: usize, cx: &mut Context<Self>) {
        let Some(t) = self.tabs.get_mut(tab).filter(|t| t.exit.is_none()) else { return };
        let dropped = std::mem::take(&mut t.console);
        let first = !t.stopping;
        // evcxr answers the interrupt by ending only its evaluation process, which loses the values: its first Stop kills.
        let kills = first && t.config.id == crate::evcxr::CONFIG_ID;
        t.stopping = true;
        if self.stop_unity(tab, cx) {
            return cx.notify();
        }
        let t = &mut self.tabs[tab];
        match t.id.get() {
            Some(id) => match t.flutter.as_ref().filter(|_| first).and_then(|m| m.lock().unwrap().stop()) {
                Some(request) => self.stop_flutter(id, request, cx),
                None if cfg!(windows)
                    && first
                    && let Some(dir) = crate::profiler::recording_dir(&t.config) =>
                {
                    self.stop_recorded(id, dir, cx)
                }
                None => {
                    self.send_stop(id, cx);
                    if kills {
                        self.send_stop(id, cx);
                    }
                }
            },
            None => t.stops = t.stops.saturating_add(1),
        }
        Self::tell_dropped(&self.workspace, dropped, cx);
        cx.notify();
    }

    /// Stop on Windows ends the process tree before a JVM writes its flight recording: it writes it into `dir` first.
    fn stop_recorded(&mut self, id: RunId, dir: PathBuf, cx: &mut Context<Self>) {
        let dumped = cx.background_spawn(async move { crate::profiler::dump_recordings(&dir) });
        cx.spawn(async move |this, cx| {
            dumped.await;
            this.update(cx, |this, cx| this.send_stop(id, cx)).ok();
        })
        .detach();
    }

    fn stop_flutter(&mut self, id: RunId, request: String, cx: &mut Context<Self>) {
        self.backend.call_trusted(cx, move |host, _| async move { ops::run::run_stdin(&host, id, request) }).detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(FLUTTER_STOP_GRACE).await;
            this.update(cx, |this, cx| {
                if this.tabs.iter().find(|t| t.id.get() == Some(id)).is_none_or(|t| t.exit.is_none()) {
                    this.send_stop(id, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn send_stop(&self, id: RunId, cx: &mut Context<Self>) {
        let session = self.tabs.iter().find(|t| t.id.get() == Some(id)).and_then(|t| t.xcode_session);
        self.backend
            .call(cx, move |host, w| async move {
                // A suspended simulator app cannot handle the run's interrupt until LLDB disconnects.
                if let Some(session) = session {
                    ops::debug::debug_stop(&host, session).await.ok();
                }
                ops::run::run_stop(&host, &w, id)
            })
            .detach();
    }

    pub fn stop_selected(&mut self, cx: &mut Context<Self>) {
        if let Some(i) = self.stop_target() {
            self.stop(i, cx);
        }
    }

    /// The tab Stop ends: the selected configuration's, else the active one while it runs (CMake Install starts a
    /// configuration other than the selected one).
    pub fn stop_target(&self) -> Option<usize> {
        let running = |t: &RunTab| t.exit.is_none();
        let selected = self.selected.as_ref();
        self.tabs
            .iter()
            .rposition(|t| Some(&t.config.id) == selected && running(t))
            .or_else(|| self.tabs.get(self.active).filter(|t| running(t)).map(|_| self.active))
    }

    pub fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        self.stop(index, cx);
        // A console (IRB, a Rails console) answers the interrupt with a new prompt: closing its tab kills it. One
        // still starting is killed once it has an id, as its tab is gone.
        let tab = &self.tabs[index];
        if tab.config.extras.emulate_terminal
            && tab.exit.is_none()
            && let Some(id) = tab.id.get()
        {
            self.send_stop(id, cx);
        }
        let closed = self.tabs.remove(index);
        if let Some(name) = closed.config.extras.params.get(ide_host::mcp::AGENT_PARAM).cloned() {
            self.backend
                .call_trusted(cx, move |host, w| async move {
                    ide_host::mcp::service::mcp_agent_run_closed(&host, &w, name)
                })
                .detach();
        }
        if index < self.active {
            self.active -= 1;
        }
        self.active = self.active.min(self.tabs.len().saturating_sub(1));
        cx.emit(());
        cx.notify();
    }
}

fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], "")
}

/// A run that ended without an exit code and was not stopped never started (the launch failed): it is an error too.
fn tab_icon(exit: Option<Option<i32>>, stopping: bool, is_test: bool) -> &'static str {
    let failed = match exit {
        Some(Some(code)) => code != 0,
        Some(None) => !stopping,
        None => false,
    };
    match exit {
        None if is_test => "check",
        None => "run",
        Some(_) if failed => "error",
        Some(_) if is_test => "check",
        Some(_) => "success",
    }
}

const STEPS: [&str; 6] = ["build", "run", "command", "maven", "gradle", "dotnetBuild"];

fn step_label(task: &ide_run::BeforeLaunchTask, configs: &[RunConfig]) -> String {
    let name = |id: &str| configs.iter().find(|c| c.id == id).map_or(id.to_owned(), |c| c.name.clone());
    match task.kind.as_str() {
        "run" => format!("Run '{}'", name(&task.target)),
        "build" if !task.target.is_empty() => name(&task.target),
        "build" => "Build Project".to_owned(),
        "command" => format!("Run '{}'", task.target),
        "dotnetBuild" => "Build Project".to_owned(),
        "maven" => format!("Run Maven Goal: {}", task.target),
        "gradle" => format!("Run Gradle Task: {}", task.target),
        other => other.to_owned(),
    }
}

/// The Build window's part of a .NET configuration: `dotnet build` of its own project. The debugger starts the Debug output.
fn dotnet_build(config: &RunConfig, root: &Path, debug: bool) -> Option<crate::build::Job> {
    let get = |key: &str| config.extras.params.get(key).map(|v| v.trim()).filter(|v| !v.is_empty());
    let mut options = Vec::new();
    if let Some(framework) = get("framework") {
        options.extend(["--framework".to_owned(), framework.to_owned()]);
    }
    if let Some(configuration) = if debug { Some("Debug") } else { get("configuration") } {
        options.extend(["--configuration".to_owned(), configuration.to_owned()]);
    }
    Some(crate::build::Job::DotnetBuild { file: root.join(get("project")?), options })
}

/// A .NET project that runs on this machine: its launch profile is applied before it starts.
pub(crate) fn is_local_dotnet(config: &RunConfig) -> bool {
    config.kind == "dotnet"
        && config.extras.target.as_deref().is_none_or(str::is_empty)
        && config.extras.params.get("project").is_some_and(|p| !p.trim().is_empty())
}

/// The program of a Maven or Gradle step: the build's wrapper as `./mvnw` / `./gradlew` in `dir` (the
/// start maps it to the `.cmd` / `.bat` on Windows, so a WSL, SSH or container target gets the script),
/// else the tool on PATH.
fn before_launch_program(dir: &Path, kind: &str, windows: bool) -> String {
    let name = if kind == "maven" { "mvnw" } else { "gradlew" };
    if dir.join(ide_core::process::wrapper_file(name, windows)).exists() {
        format!("./{name}")
    } else {
        kind.replace("maven", "mvn")
    }
}

/// The arguments of a typed Maven or Gradle line: a leading `mvn`, `mvnw`, `mvnd` (the Maven Daemon) or `gradlew` is the
/// command, not a goal.
fn build_tool_args(kind: &str, line: &str) -> Vec<String> {
    let mut args = split_args(line);
    // As typed: the split reads the backslash of `.\mvnw.cmd` as an escape.
    let command = line.split_whitespace().next().unwrap_or_default().trim_matches('"').to_lowercase();
    let local = command.strip_prefix("./").or_else(|| command.strip_prefix(".\\")).unwrap_or(&command);
    let is_command = if kind == "maven" {
        matches!(local, "mvn" | "mvn.cmd" | "mvnw" | "mvnw.cmd")
            || matches!(command.as_str(), "mvnd" | "mvnd.cmd" | "mvnd.exe" | "mvnd.sh")
    } else {
        matches!(local, "gradle" | "gradle.bat" | "gradlew" | "gradlew.bat")
    };
    if is_command {
        args.remove(0);
    }
    args
}

/// The process of a before launch step, named as the step.
fn step_config(
    of: &RunConfig,
    name: &str,
    command: &str,
    args: Vec<String>,
    cwd: Option<ide_core::IpcPath>,
) -> RunConfig {
    RunConfig {
        id: format!("before-launch:{}:{name}", of.id),
        name: name.to_owned(),
        kind: "shell".to_owned(),
        command: command.to_owned(),
        args,
        cwd,
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// One word of a command line, quoted when splitting it again would not give it back.
fn quote(word: &str) -> String {
    let plain = !word.is_empty() && !word.chars().any(|c| c.is_whitespace() || "'\"\\$`".contains(c));
    if plain {
        return word.to_owned();
    }
    let escaped: String =
        word.chars().flat_map(|c| if "\"\\$`".contains(c) { vec!['\\', c] } else { vec![c] }).collect();
    format!("\"{escaped}\"")
}

pub fn join_args(args: &[String]) -> String {
    args.iter().map(|a| quote(a)).collect::<Vec<_>>().join(" ")
}

pub fn format_env(env: &BTreeMap<String, String>) -> String {
    env.iter().map(|(k, v)| quote(&format!("{k}={v}"))).collect::<Vec<_>>().join(" ")
}

pub fn parse_env(text: &str) -> BTreeMap<String, String> {
    split_args(text).iter().filter_map(|pair| pair.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned()))).collect()
}

/// Plain output has no line discipline, so its newlines become CR LF; stderr and system lines are colored.
fn render_chunk(chunk: OutputChunk, pty: bool) -> String {
    let lines = |text: String| if pty { text } else { text.replace("\r\n", "\n").replace('\n', "\r\n") };
    match chunk {
        OutputChunk::Stdout { text } => lines(text),
        OutputChunk::Stderr { text } => format!("\x1b[31m{}\x1b[0m", lines(text)),
        OutputChunk::System { text } => {
            let text = lines(text);
            let end = if text.ends_with('\n') { "" } else { "\r\n" };
            format!("\x1b[2m{text}\x1b[0m{end}")
        }
    }
}

pub(crate) fn show(
    workspace: WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    path: PathBuf,
    pos: Option<Pos>,
    focus: bool,
    cx: &mut App,
) {
    cx.defer(move |cx| {
        let (Some(window), Some(entity)) = (window, workspace.upgrade()) else { return };
        window
            .update(cx, |_, window, cx| {
                entity.update(cx, |w, cx| match focus {
                    true => w.open_file(path, pos, window, cx),
                    false => w.editors().clone().update(cx, |e, cx| e.peek_at(path, pos, window, cx)),
                })
            })
            .ok();
    });
}

/// Opens the values of a failed assertion in the diff viewer.
fn show_values(
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    test: &str,
    values: crate::testcompare::Comparison,
    cx: &mut App,
) {
    let (workspace, path) = (workspace.clone(), PathBuf::from(format!("{test}.txt")));
    cx.defer(move |cx| {
        let (Some(window), Some(workspace)) = (window, workspace.upgrade()) else { return };
        let shown = window.update(cx, |_, window, cx| {
            workspace.update(cx, |w, cx| w.compare_test_values(path, values, window, cx));
        });
        shown.ok();
    });
}

/// Opens what the user clicked in the output: a URL in the browser, a file at its line. A frame of a JVM stack or a
/// path that is not under the run directory is looked up in the project index.
pub(crate) fn open_link(
    link: Link,
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    backend: &Backend,
    cwd: Option<PathBuf>,
    cx: &mut App,
) {
    open_link_with(link, true, workspace, window, backend, cwd, cx)
}

/// [`open_link`]; without `focus` the keyboard focus stays where it is.
/// How long a clicked link waits for a scan of the project to find its file; later than that it would surprise.
const LINK_WAIT: Duration = Duration::from_secs(10);

fn open_link_with(
    link: Link,
    focus: bool,
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    backend: &Backend,
    cwd: Option<PathBuf>,
    cx: &mut App,
) {
    let target = match link {
        Link::Url { url, .. } => return crate::plugins::links::open(&url, Some(workspace), cx),
        Link::File { target, .. } => target,
        Link::Class { name, .. } => return crate::loggerlinks::open(name, focus, workspace, window, backend, cx),
        Link::Plugin { run, .. } => {
            workspace.update(cx, |w, cx| w.run_plugin(run, cx)).ok();
            return;
        }
    };
    let root = workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
    let base = match (cwd, root) {
        (Some(cwd), Some(root)) => Some(ide_core::host_path::join(&root, cwd)),
        (cwd, root) => cwd.or(root),
    };
    let pos = target.line.map(|l| Pos::new(l.saturating_sub(1), target.col.unwrap_or(1).saturating_sub(1)));
    let direct = links::join_path(&base.unwrap_or_default(), &target.path);
    if !target.by_name && backend.exists(&direct) {
        return show(workspace.clone(), window, direct, pos, focus, cx);
    }
    let Some(name) = Path::new(&target.path).file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
    let found = backend.call(cx, move |host, w| async move {
        let asked = Instant::now();
        loop {
            // A scan of the project may not have reached the file yet.
            let scanning = ops::nav::index_status(&host, &w)?.indexing && asked.elapsed() < LINK_WAIT;
            let paths = ops::nav::find_files_named(&host, &w, name.clone()).await?;
            let path = links::best_match(paths.into_iter().map(|p| p.0).collect(), &target.path);
            if path.is_some() || !scanning {
                return Ok(path);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
    let workspace = workspace.clone();
    cx.spawn(async move |cx| {
        if let Ok(Some(path)) = found.await {
            cx.update(|cx| show(workspace, window, path, pos, focus, cx));
        }
    })
    .detach();
}

impl Run {
    #[allow(clippy::too_many_arguments, reason = "Toolbar buttons take display attributes and GPUI bindings together")]
    fn tool(
        &self,
        id: &'static str,
        icon: &str,
        tip: &str,
        pressed: bool,
        enabled: bool,
        tint: Option<Hsla>,
        cx: &App,
    ) -> Stateful<Div> {
        let p = theme::palette(cx);
        div()
            .id(id)
            .debug_selector(move || id.to_string())
            .size(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::control_radius())
            .when(pressed, |d| d.bg(p.tab_selected))
            .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
            .when(!enabled, |d| d.opacity(0.4))
            .child(icons::icon_tinted(icon, metrics::ICON, tint, cx))
            .tooltip(theme::tooltip(tip.to_owned()))
    }

    fn test_output(&self, lines: Vec<String>, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let panel = self.tabs.get(self.active).and_then(|t| t.tests.as_ref()).map(|t| t.1.clone());
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("tests-show-all")
                    .debug_selector(|| "tests-show-all".into())
                    .flex_none()
                    .px_2()
                    .cursor_pointer()
                    .text_color(p.link)
                    .child("Show all output")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        if let Some(panel) = &panel {
                            panel.update(cx, |p, cx| p.show_all_output(cx));
                        }
                    })),
            )
            .child(
                div()
                    .id("tests-output")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .font_family(cx.theme().mono_font_family.clone())
                    .font_features(crate::theme::code_features(false))
                    .children(lines.into_iter().map(|l| div().child(l))),
            )
    }

    /// The context menu of the console shown.
    fn console_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        const COPY: usize = 0;
        const SELECT_ALL: usize = 1;
        const COMPARE: usize = 2;
        const CLEAR: usize = 3;
        use crate::ctxpop::Row;
        let at = self.console_at?;
        let view = self.tabs.get(self.active)?.view.clone();
        let selection = view.read(cx).selection();
        let rows = [
            Row::item(COPY, "Copy").when(selection.is_some()),
            Row::item(SELECT_ALL, "Select All"),
            Row::Sep,
            Row::item(COMPARE, "Compare with Clipboard").when(crate::compare::clipboard_has_text(cx)),
            Row::Sep,
            Row::item(CLEAR, "Clear All"),
        ];
        let (run, close) = (cx.entity(), cx.entity());
        let pick = move |id: usize| -> crate::ctxpop::Pick {
            let (run, view, selection) = (run.clone(), view.clone(), selection.clone());
            Box::new(move |_, window, cx| {
                let workspace = run.update(cx, |r, cx| {
                    r.console_at = None;
                    cx.notify();
                    r.workspace.clone()
                });
                window.focus(&view.focus_handle(cx), cx);
                match id {
                    COPY => view.update(cx, |v, cx| v.copy(cx)),
                    SELECT_ALL => view.update(cx, |v, cx| v.select_all(cx)),
                    COMPARE => {
                        let selected = selection.is_some();
                        let output = selection.clone().unwrap_or_else(|| view.read(cx).text().trim_end().to_owned());
                        workspace.update(cx, |w, cx| w.compare_output(output, selected, window, cx)).ok();
                    }
                    _ => run.update(cx, |r, cx| r.clear(r.active, cx)),
                }
            })
        };
        let close = move |_: &mut Window, cx: &mut App| {
            close.update(cx, |r, cx| {
                r.console_at = None;
                cx.notify()
            })
        };
        Some(crate::ctxpop::menu("run-console-menu", at, &rows, pick, close, cx).into_any_element())
    }

    fn find_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<FindBar>> {
        let view = self.tabs.get(self.active)?.view.clone();
        if !self.find.as_ref().is_some_and(|(bar, _)| bar.read(cx).view_id() == view.entity_id()) {
            if let Some((old, _)) = self.find.take() {
                old.update(cx, |b, cx| b.release(cx));
            }
            let bar = cx.new(|cx| FindBar::new(view, window, cx));
            let sub = cx.subscribe(&bar, |this, _, _: &Closed, cx| {
                this.find_open = false;
                this.find = None;
                cx.notify();
            });
            self.find = Some((bar, sub));
        }
        self.find.as_ref().map(|(bar, _)| bar.clone())
    }
}

impl Render for Run {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let wrap = self.soft_wrap;
        let console_menu = self.console_menu(cx);
        self.window.set(Some(window.window_handle()));
        if let Some(tab) = self.tabs.get(self.active) {
            tab.view.update(cx, |v, cx| v.set_soft_wrap(wrap, cx));
        }
        let find = if self.find_open { self.find_bar(window, cx) } else { None };
        let panel = self.tabs.get(self.active).and_then(|t| t.tests.as_ref()).map(|t| t.1.clone());
        let selected_output = panel.as_ref().and_then(|p| p.read(cx).selected_output());
        let output_el = selected_output.map(|l| self.test_output(l, cx).into_any_element());
        let plugin_tools = self.tabs.get(self.active).map(|t| {
            let id = t.id.get().map_or_else(|| t.serial.to_string(), |id| id.0.to_string());
            (id, t.config.clone(), t.exit.is_none())
        });
        let plugin_tools = plugin_tools.map(|(id, config, running)| {
            crate::plugins::ui::run_toolbar(id, &config, running, false, &self.backend, cx)
        });
        let plugin_tools = plugin_tools.unwrap_or_default();
        let theme = cx.theme();
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| {
                let icon = tab_icon(tab.exit, tab.stopping, tab.config.is_test);
                let name = tab.config.name.clone();
                let ghost = DraggedTab(i, name.clone());
                div()
                    .id(("run-tab", i))
                    .debug_selector(move || format!("run-tab-{i}"))
                    .flex_none()
                    .h(px(22.))
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.))
                    .rounded(metrics::TAB_RADIUS)
                    .cursor_pointer()
                    .when(i == self.active, |d| d.bg(p.tab_selected))
                    .when(i != self.active, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .on_drag(ghost, |d, _, _, cx| cx.new(|_| d.clone()))
                    .on_drop(cx.listener(move |this, d: &DraggedTab, _, cx| this.move_tab(d.0, i, cx)))
                    .child(icons::icon(icon, px(14.), cx))
                    .child(name)
                    .when(tab.sanitizers.1.read(cx).count() > 0, |d| {
                        d.child(
                            div()
                                .id(("run-tab-sanitizers", i))
                                .debug_selector(move || format!("run-tab-sanitizers-{i}"))
                                .child(icons::icon("warning", px(12.), cx))
                                .tooltip(theme::tooltip("Sanitizer reports".to_owned())),
                        )
                    })
                    .child(
                        div()
                            .id(("run-close", i))
                            .debug_selector(move || format!("run-close-{i}"))
                            .size(px(16.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(metrics::control_radius())
                            .hover(|d| d.bg(p.toolbar_hover))
                            .child(icons::icon("close", px(12.), cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.close_tab(i, cx)
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active = i;
                        cx.notify();
                    }))
            })
            .collect();
        let active = self.tabs.get(self.active);
        // CLion's Sanitizers tab, next to the console once the run reported something.
        let reports = active.map_or(0, |t| t.sanitizers.1.read(cx).count());
        let showing_reports = reports > 0 && active.is_some_and(|t| t.show_sanitizers);
        let panes = (reports > 0).then(|| {
            let pane = |id: &'static str, label: String, sanitizers: bool| {
                div()
                    .id(id)
                    .debug_selector(move || id.into())
                    .px_2()
                    .py_0p5()
                    .cursor_pointer()
                    .rounded(px(4.))
                    .when(showing_reports == sanitizers, |d| d.bg(p.tab_selected))
                    .when(showing_reports != sanitizers, |d| d.hover(|d| d.bg(p.tab_hover)))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_sanitizers(this.active, sanitizers, cx);
                        if let Some(tab) = this.tabs.get(this.active).filter(|_| sanitizers) {
                            let focus = tab.sanitizers.1.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                        }
                    }))
            };
            div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .gap_0p5()
                .px_1()
                .py(px(2.))
                .border_b_1()
                .border_color(theme.border)
                .child(pane("run-pane-console", "Console".into(), false))
                .child(pane("run-pane-sanitizers", format!("{} ({reports})", reports_label(active, cx)), true))
        });
        let running = active.is_some_and(|t| t.exit.is_none());
        let has = active.is_some();
        let ran = self.active_ran();
        let at_end = active.is_some_and(|t| t.view.read(cx).following());
        let rerun = active.map(|t| (t.config.clone(), t.cargo_rerun.clone()));
        let empty = self.message.clone().unwrap_or_else(|| "Pick a configuration and press Run.".into());
        let toolbar = div()
            .id("run-actions")
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(1.))
            .overflow_x_scroll()
            .child(self.tool("run-rerun", "rerun", "Rerun", false, ran && !running, None, cx).when(
                ran && !running,
                |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        if let Some((config, cargo_rerun)) = rerun.clone() {
                            this.start_job(config, Job { cargo_rerun, ..Job::default() }, cx)
                        }
                    }))
                },
            ))
            .when(self.can_auto_run(), |d| {
                let on = active.is_some_and(|t| t.automatic.is_some());
                let label = if on { "Stop Automatic Reruns" } else { "Rerun Automatically…" };
                d.child(
                    self.tool("run-automatic", "refresh", label, on, true, None, cx)
                        .on_click(cx.listener(|this, _, window, cx| this.auto_prompt(window, cx))),
                )
            })
            .child(
                self.tool("run-debug", "debug", "Debug", false, ran, None, cx)
                    .when(ran, |d| d.on_click(cx.listener(|this, _, _, cx| this.debug_active(cx)))),
            )
            .when(running && active.is_some_and(|t| t.flutter.is_some()), |d| {
                d.child(
                    self.tool("run-flutter-reload", "refresh", "Hot Reload", false, true, None, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.flutter_restart(false, false, cx))),
                )
                .child(
                    self.tool("run-flutter-restart", "rerun", "Hot Restart", false, true, None, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.flutter_restart(true, false, cx))),
                )
            })
            .child(
                self.tool("run-stop", "stop", "Stop", false, running, running.then_some(p.danger), cx)
                    .when(running, |d| d.on_click(cx.listener(|this, _, _, cx| this.stop(this.active, cx)))),
            )
            .when(self.dotnet_running().is_some(), |d| {
                let (counters, heap) = ("Show .NET Counters", "Capture .NET Heap Snapshot");
                d.child(self.tool("run-dotnet-counters", "counters", counters, false, true, None, cx).on_click(
                    |_, window, cx| window.dispatch_action(crate::dotnetdiag::ShowDotnetCounters.boxed_clone(), cx),
                ))
                .child(
                    self.tool("run-dotnet-heap", "heap-snapshot", heap, false, true, None, cx).on_click(
                        |_, window, cx| {
                            window.dispatch_action(crate::dotnetdiag::CaptureDotnetHeapSnapshot.boxed_clone(), cx)
                        },
                    ),
                )
            })
            .child(div().flex_none().w(px(1.)).h(px(16.)).mx(px(3.)).bg(p.border))
            .child(
                self.tool("run-trace-up", "arrow-up", "Up the Stack Trace", false, has, None, cx)
                    .when(has, |d| d.on_click(cx.listener(|this, _, _, cx| this.step_trace(-1, cx)))),
            )
            .child(
                self.tool("run-trace-down", "arrow-down", "Down the Stack Trace", false, has, None, cx)
                    .when(has, |d| d.on_click(cx.listener(|this, _, _, cx| this.step_trace(1, cx)))),
            )
            .child(
                self.tool("run-find", "search", "Find\u{2026}", self.find_open, has, None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_find(cx))),
            )
            .child(
                self.tool("run-scroll-end", "scroll-to-end", "Scroll to End", at_end, has, None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.scroll_to_end(this.active, cx))),
            )
            .child(
                self.tool("run-soft-wrap", "soft-wrap", "Soft-Wrap", wrap, true, None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.set_soft_wrap(!this.soft_wrap, cx))),
            )
            .child(
                self.tool("run-clear", "trash", "Clear All", false, has, None, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.clear(this.active, cx))),
            )
            .children(plugin_tools)
            .child(
                self.tool(
                    "run-more-actions",
                    "more-horizontal",
                    "More Actions",
                    self.more_at.is_some(),
                    true,
                    None,
                    cx,
                )
                .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                    this.more_at = Some(e.position() + point(px(10.), px(0.)));
                    cx.notify();
                })),
            );
        let more_menu = self.more_at.map(|at| {
            let (pick, close) = (cx.entity(), cx.entity());
            let rows = [crate::ctxpop::Row::item(0, "Edit Configurations\u{2026}").when(has)];
            crate::ctxpop::menu(
                "run-more-menu",
                at,
                &rows,
                move |_| {
                    let run = pick.clone();
                    Box::new(move |_, window, cx| {
                        run.update(cx, |r, cx| {
                            r.more_at = None;
                            cx.notify()
                        });
                        window.dispatch_action(crate::menus::EditConfiguration.boxed_clone(), cx);
                    })
                },
                move |_, cx| {
                    close.update(cx, |r, cx| {
                        r.more_at = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &ClearConsole, _, cx| this.clear(this.active, cx)))
            .on_action(cx.listener(|this, _: &crate::term::Find, window, cx| {
                this.find_open = true;
                cx.notify();
                if let Some(bar) = this.find.as_ref().map(|(bar, _)| bar.clone()) {
                    window.defer(cx, move |window, cx| bar.update(cx, |b, cx| b.focus(window, cx)));
                }
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(2.))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(div().id("run-tabs").flex_1().min_w_0().flex().gap_1().overflow_x_scroll().children(tabs))
                    .child(toolbar),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .when_some(panel, |d, panel| {
                        d.child(div().flex_none().w(px(320.)).border_r_1().border_color(theme.border).child(panel))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .children(panes)
                            .when_some(find.filter(|_| !showing_reports), |d, input| d.child(input))
                            .child(div().flex_1().min_h_0().p_1().map(|d| match active {
                                Some(tab) if showing_reports => d.child(tab.sanitizers.1.clone()),
                                Some(_) if output_el.is_some() => d.child(output_el.unwrap()),
                                Some(tab) => {
                                    let view = tab.view.clone();
                                    d.debug_selector(|| "run-console".into()).child(view.clone()).on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                            // A program that tracks the mouse gets the click, unless Shift is held.
                                            if e.modifiers.shift || !view.read(cx).takes_mouse() {
                                                this.console_at = Some(e.position);
                                                cx.notify();
                                            }
                                        }),
                                    )
                                }
                                None => d.text_color(theme.muted_foreground).child(empty),
                            })),
                    ),
            )
            .children(more_menu)
            .children(console_menu)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Menu {
    Chooser,
    Devices,
    PluginDevices,
    More,
    /// CLion's CMake profile switcher.
    Profiles,
}

/// The icon of a configuration kind in the chooser (`configIcon` of the web version).
pub fn config_icon(kind: &str, is_test: bool) -> &'static str {
    if is_test {
        return "check";
    }
    match kind {
        "compound" => "gutter-run-all",
        unity::CONSOLE => "unity-connected",
        "program" | "jar-application" => "file-binary",
        "spring-boot" => "spring-boot",
        "tomcat" => "tomcat",
        "npm" => "file-npm",
        "bun" => "file-bun",
        "deno" => "file-ts",
        "cargo" => "file-cargo",
        "gradle" => "file-gradle",
        "android" => "file-kotlin",
        "flutter" => "file-dart",
        "maven" => "file-maven",
        "dotnet" | "dotnet-test" => "file-csharp",
        "go" => "file-go",
        "rebar3" | "escript" => "file-erlang",
        "mix" => "file-elixir",
        "node" => "file-js",
        "application" => "class",
        "java-file" => "file-java",
        "rustc" => "file-rust",
        "cc" | "cmake-application" | "meson-application" => "file-cpp",
        "shell" => "file-shell",
        "ruby" => "file-ruby",
        "php" => "file-php",
        "perl" => "file-perl",
        "lua" => "file-lua",
        "r" => "file-r",
        "swift" | "swiftpm" => "file-swift",
        "dart" => "file-dart",
        "elixir" => "file-elixir",
        "scala-cli" | "sbt" => "file-scala",
        "kotlinc" | "kotlin-file" => "file-kotlin",
        "kotlin" => "file-kotlin-script",
        "zig" | "zig-application" => "file-zig",
        "native" => "file-binary",
        "python" | "pytest" | "unittest" | "doctest" => "file-python",
        "phpunit" | "composer" => "file-php",
        "dart-command" => "file-dart",
        _ => "toolwindow-terminal",
    }
}

/// The title bar widget: configuration chooser, Run, Debug and Stop icon buttons, and the "more" menu.
pub struct RunBar {
    run: Entity<Run>,
    workspace: WeakEntity<Workspace>,
    debugger: Entity<Debugger>,
    form: Option<Entity<ConfigForm>>,
    menu: Option<Menu>,
    /// The folded groups of the chooser, read when it opens.
    folded: Vec<String>,
    /// The enabled CMake profiles, read when their menu opens; the error when they cannot be read.
    profiles: Option<Result<Vec<String>, String>>,
    _subscriptions: Vec<Subscription>,
}

impl RunBar {
    pub fn new(
        run: Entity<Run>,
        workspace: WeakEntity<Workspace>,
        debugger: Entity<Debugger>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![cx.observe(&run, |_, run, cx| {
            run.update(cx, |r, cx| r.list_devices_once(cx));
            cx.notify()
        })];
        Self {
            run,
            workspace,
            debugger,
            form: None,
            menu: None,
            folded: Vec::new(),
            profiles: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn menu_open(&self) -> bool {
        self.menu.is_some()
    }

    pub fn toggle_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        self.menu = if self.menu == Some(menu) { None } else { Some(menu) };
        if self.menu == Some(Menu::Profiles) {
            self.load_profiles(cx);
        } else if self.menu == Some(Menu::Devices) {
            self.run.update(cx, |r, cx| r.load_devices(false, cx));
        } else if self.menu == Some(Menu::Chooser) {
            self.folded = self.run.read(cx).folded_groups();
        } else if self.menu == Some(Menu::PluginDevices) {
            self.run.update(cx, |r, cx| r.list_devices(cx));
        }
        cx.notify();
    }

    fn toggle_group(&mut self, kind: &str, cx: &mut Context<Self>) {
        self.run.update(cx, |r, cx| r.toggle_group(kind, cx));
        self.folded = self.run.read(cx).folded_groups();
        cx.notify();
    }

    /// The configurations by type, each type under a header that folds it (IDEA's chooser).
    fn chooser_rows(&self, selected: Option<&str>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let run = self.run.read(cx);
        let groups = chooser::groups(run.configs());
        let mut rows = Vec::new();
        for group in groups {
            let folded = self.folded.contains(&group.kind);
            let (kind, key) = (group.kind.clone(), group.kind.clone());
            let label = crate::locale::text(&group.label);
            let tip = if folded { "Expand {name}" } else { "Collapse {name}" };
            let toggle = cx.listener(move |this, _, _, cx| this.toggle_group(&kind, cx));
            rows.push(
                div()
                    .id(SharedString::from(format!("run-group-{key}")))
                    .debug_selector(move || format!("run-group-{key}"))
                    .tab_index(0)
                    .h(px(24.))
                    .flex_none()
                    .px(px(6.))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_muted)
                    .hover(|d| d.bg(p.hover))
                    .focus_visible(|d| d.bg(p.hover))
                    .child(icons::icon(if folded { "chevron-right" } else { "chevron-down" }, px(14.), cx))
                    .child(div().truncate().child(label.clone()))
                    .child(group.configs.len().to_string())
                    .tooltip(theme::tooltip(crate::locale::message(tip, "name", &label)))
                    .on_click(toggle)
                    .into_any_element(),
            );
            for config in group.configs.iter().filter(|_| !folded) {
                let (id, row) = (config.id.clone(), config.id.clone());
                rows.push(
                    crate::titlebar::popup_row(
                        SharedString::from(format!("run-config-{row}")),
                        Some(config_icon(&config.kind, config.is_test)),
                        config.name.clone(),
                        None,
                        cx,
                    )
                    .debug_selector(move || format!("run-config-{row}"))
                    .flex_none()
                    .when(Some(id.as_str()) == selected, |d| d.font_weight(FontWeight::SEMIBOLD))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.run.update(cx, |run, cx| run.select(&id, cx));
                        cx.notify();
                    }))
                    .into_any_element(),
                );
            }
        }
        rows
    }

    /// Lists the enabled profiles afresh (saved ones, then presets), as the web chooser does when it opens.
    fn load_profiles(&mut self, cx: &mut Context<Self>) {
        self.profiles = None;
        let backend = self.workspace.read_with(cx, |w, _| w.backend().clone());
        let Ok(backend) = backend else { return };
        let task = backend.call(cx, |host, w| async move { ops::build::cmake_profiles(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.profiles = Some(
                    result
                        .map(|list| list.profiles.into_iter().filter(|p| p.enabled).map(|p| p.name).collect())
                        .map_err(|e| e.message),
                );
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn profile_names(&self) -> Option<&[String]> {
        self.profiles.as_ref().and_then(|p| p.as_ref().ok()).map(Vec::as_slice)
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        }
    }

    pub fn run(&self) -> &Entity<Run> {
        &self.run
    }

    pub fn form(&self) -> Option<&Entity<ConfigForm>> {
        self.form.as_ref()
    }

    fn show_output(&self, cx: &mut Context<Self>) {
        self.workspace.update(cx, |w, cx| w.show_tool(ToolId::Run, cx)).ok();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.run.update(cx, |run, cx| run.stop_selected(cx));
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.show_output(cx);
        self.run.update(cx, |run, cx| run.run_selected(cx));
    }

    /// Asks before removing the selected configuration.
    pub fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(config) = self.run.read(cx).selected_config().cloned() else { return };
        let Some(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()).ok() else { return };
        let run = self.run.clone();
        let prompt = Prompt {
            title: crate::locale::message("Delete \"{name}\"?", "name", &config.name),
            body: if config.detected {
                "It is detected from the project and will be hidden.".into()
            } else {
                "The saved configuration is removed from the project.".into()
            },
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| run.update(cx, |run, cx| run.delete(&config.id, cx))).danger(),
                Choice::cancel(),
            ],
        };
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Opens the editor dialog on the selected configuration, or on a blank one.
    pub fn edit(&mut self, blank: bool, window: &mut Window, cx: &mut Context<Self>) {
        let base = if blank { None } else { self.run.read(cx).selected_config().cloned() };
        self.edit_base(base, window, cx);
    }

    /// Run > Open Core Dump: the Run/Debug Configurations dialog with a new Core Dump configuration, whose Debug opens
    /// the dump.
    pub fn open_core_dump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ty) = runtypes::type_for("core-dump") else { return };
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let blank = RunConfig {
            id: format!("user:{stamp:x}"),
            name: "Core Dump".into(),
            kind: "core-dump".into(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let config = ty.apply(blank, ty.new_params());
        self.edit_base(Some(config), window, cx);
    }

    /// The Run/Debug Configurations dialog with `config` (new or saved) in the form, as the Gradle and test trees'
    /// Modify Run Configuration opens it.
    pub fn edit_with(&mut self, config: RunConfig, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_base(Some(config), window, cx);
    }

    fn edit_base(&mut self, base: Option<RunConfig>, window: &mut Window, cx: &mut Context<Self>) {
        let templates = self.run.read(cx).templates.clone();
        let all = self.run.read(cx).configs().to_vec();
        let bar = cx.entity();
        let run = self.run.clone();
        let workspace = self.workspace.clone();
        let dialog_state = cx.new(|cx| ConfigDialog::new(bar, workspace, run.clone(), base, window, cx));
        self.form = Some(dialog_state.read(cx).form.clone());
        let _ = (templates, all);
        window.open_dialog(cx, move |dialog, _, _| {
            let (state, save_run) = (dialog_state.clone(), run.clone());
            dialog
                .title(crate::locale::text("Run/Debug Configurations"))
                .width(px(860.))
                .child(dialog_state.clone())
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("cfg-cancel")
                                .label(crate::locale::text("Cancel"))
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(Button::new("cfg-save").primary().label(crate::locale::text("Save")).on_click(
                            move |_, window, cx| {
                                let form = state.read(cx).form.clone();
                                let config = form.read(cx).config(cx);
                                if form.read(cx).is_complete(cx) {
                                    save_run.update(cx, |run, cx| run.save(config, cx));
                                    window.close_dialog(cx);
                                }
                            },
                        )),
                )
        });
    }
}

/// The Run/Debug Configurations dialog: the configurations at the left, the form of the chosen one at the right.
struct ConfigDialog {
    bar: Entity<RunBar>,
    workspace: WeakEntity<Workspace>,
    run: Entity<Run>,
    form: Entity<ConfigForm>,
    chosen: Option<String>,
    _run: Subscription,
}

impl ConfigDialog {
    fn new(
        bar: Entity<RunBar>,
        workspace: WeakEntity<Workspace>,
        run: Entity<Run>,
        base: Option<RunConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let chosen = base.as_ref().map(|c| c.id.clone());
        let form = Self::form_for(&workspace, &run, base, window, cx);
        let _run = cx.observe(&run, |_, _, cx| cx.notify());
        Self { bar, workspace, run, form, chosen, _run }
    }

    fn form_for(
        workspace: &WeakEntity<Workspace>,
        run: &Entity<Run>,
        base: Option<RunConfig>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<ConfigForm> {
        let (templates, all, backend) = {
            let r = run.read(cx);
            (r.templates.clone(), r.configs().to_vec(), r.backend.clone())
        };
        let root = workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        cx.new(|cx| {
            let mut form = ConfigForm::new(base, templates, all, backend, false, window, cx);
            form.root = root;
            form.detect_package_manager();
            form
        })
    }

    fn show(&mut self, base: Option<RunConfig>, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen = base.as_ref().map(|c| c.id.clone());
        self.form = Self::form_for(&self.workspace, &self.run, base, window, cx);
        let form = self.form.clone();
        self.bar.update(cx, |b, _| b.form = Some(form));
        cx.notify();
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut config) =
            self.chosen.as_ref().and_then(|id| self.run.read(cx).configs().iter().find(|c| &c.id == id).cloned())
        else {
            return;
        };
        config.id = format!(
            "user:{:x}",
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
        );
        config.name = format!("{} copy", config.name);
        config.detected = false;
        self.show(Some(config), window, cx);
    }

    fn remove(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.chosen.clone() else { return };
        let next = self.run.read(cx).configs().iter().find(|c| c.id != id).cloned();
        self.run.update(cx, |r, cx| r.delete(&id, cx));
        self.show(next, window, cx);
    }
}

impl Render for ConfigDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let configs = self.run.read(cx).configs().to_vec();
        let tool = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .p(px(4.))
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, px(14.), cx))
                .tooltip(theme::tooltip(tip))
        };
        let has = self.chosen.is_some();
        let list = div()
            .w(px(220.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        tool("cfg-add", "plus", "Add New Configuration", true)
                            .on_click(cx.listener(|this, _, window, cx| this.show(None, window, cx))),
                    )
                    .child(
                        tool("cfg-remove", "minus", "Remove Configuration", has)
                            .on_click(cx.listener(|this, _, window, cx| this.remove(window, cx))),
                    )
                    .child(
                        tool("cfg-copy", "copy", "Copy Configuration", has)
                            .on_click(cx.listener(|this, _, window, cx| this.copy(window, cx))),
                    )
                    .child(
                        tool("cfg-sort", "sort", "Sort Configurations", configs.iter().any(|c| !c.detected)).on_click(
                            cx.listener(|this, _, _, cx| {
                                let chosen = this.chosen.clone();
                                this.run.update(cx, |r, cx| r.sort_configs(chosen.as_deref(), cx));
                                cx.notify();
                            }),
                        ),
                    ),
            )
            .children(configs.into_iter().enumerate().map(|(i, c)| {
                let on = self.chosen.as_ref() == Some(&c.id);
                let id = format!("cfg-list-{i}");
                div()
                    .id(SharedString::from(id.clone()))
                    .debug_selector(move || id.clone())
                    .px(px(6.))
                    .py(px(3.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .overflow_hidden()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .when(on, |d| d.bg(p.tab_selected))
                    .when(!on, |d| d.hover(|d| d.bg(p.toolbar_hover)))
                    .child(icons::icon(config_icon(&c.kind, c.is_test), px(14.), cx))
                    .child(div().min_w_0().child(c.name.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.show(Some(c.clone()), window, cx)))
            }));
        div().flex().flex_row().gap_3().child(list).child(div().flex_1().min_w_0().child(self.form.clone()))
    }
}

impl RunBar {
    /// Opens the templates of the configuration types: what a new configuration of a type starts with.
    pub fn edit_templates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let templates = self.run.read(cx).templates.clone();
        let backend = self.run.read(cx).backend.clone();
        let root = self.workspace.read_with(cx, |w, _| w.project().map(|p| p.root.clone())).ok().flatten();
        let form = cx.new(|cx| {
            let first = templates.iter().find(|t| runtypes::type_for(&t.kind).is_some()).cloned();
            let mut form = ConfigForm::new(first, templates, Vec::new(), backend, true, window, cx);
            if form.kind() == "shell" && form.base.is_none() {
                form.set_kind("shell", window, cx);
            }
            form.root = root;
            form
        });
        self.form = Some(form.clone());
        let run = self.run.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let (save_form, save_run) = (form.clone(), run.clone());
            dialog.title(crate::locale::text("Run configuration templates")).child(form.clone()).footer(
                DialogFooter::new()
                    .child(
                        Button::new("cfg-cancel")
                            .label(crate::locale::text("Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("cfg-save").primary().label(crate::locale::text("Save")).on_click(
                        move |_, window, cx| {
                            let config = save_form.read(cx).config(cx);
                            save_run.update(cx, |run, cx| run.save_template(config, cx));
                            window.close_dialog(cx);
                        },
                    )),
            )
        });
    }

    fn icon_button(&self, id: &'static str, icon: &str, tip: String, tint: Option<Hsla>, cx: &App) -> Stateful<Div> {
        let p = theme::palette(cx);
        div()
            .id(id)
            .size(metrics::titlebar_button())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.toolbar_hover))
            .child(icons::icon_tinted(icon, metrics::ICON, tint, cx))
            .tooltip(theme::tooltip(tip))
    }
}

impl Render for RunBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.run.read(cx).window.set(Some(window.window_handle()));
        self.run.update(cx, |run, cx| run.sync(cx));
        self.debugger.update(cx, |d, cx| d.sync(cx));
        let p = *theme::palette(cx);
        let run = self.run.read(cx);
        let selected = run.selected_config().cloned();
        let running = selected.as_ref().is_some_and(|c| run.runs_here(c));
        let has_any = !run.configs().is_empty();
        let name = selected.as_ref().map(|c| c.name.clone());
        let profile = run.cmake_profile().map(str::to_owned);
        let flutter = (run.flutter_config().is_some() && matches!(run.key, Some((_, true))))
            .then(|| (run.flutter.label(), run.flutter.list.clone()));
        let enabled = |on: bool, d: Stateful<Div>| if on { d } else { d.opacity(0.4).cursor_default() };
        // CLion's CMake profile switcher, in projects whose configurations come from a profile.
        let profiles = profile.clone().map(|active| {
            div()
                .id("cmake-profile")
                .debug_selector(|| "cmake-profile".into())
                .h(metrics::toolbar_widget())
                .max_w(px(160.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(metrics::toolbar_button_radius())
                .cursor_pointer()
                .when(self.menu == Some(Menu::Profiles), |d| d.bg(p.toolbar_hover))
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon("settings", px(16.), cx))
                .child(div().truncate().child(active))
                .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
                .tooltip(theme::tooltip("CMake Profile"))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Profiles, cx)))
        });
        let device = flutter.as_ref().map(|(active, _)| {
            div()
                .id("flutter-devices")
                .debug_selector(|| "flutter-devices".into())
                .h(metrics::toolbar_widget())
                .max_w(px(180.))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(metrics::toolbar_button_radius())
                .cursor_pointer()
                .when(self.menu == Some(Menu::Devices), |d| d.bg(p.toolbar_hover))
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon("file-dart", px(16.), cx))
                .child(div().truncate().child(active.clone()))
                .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
                .tooltip(theme::tooltip("Flutter Device"))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Devices, cx)))
        });
        let plugin_device = self.plugin_device(cx).map(|(name, tip, muted)| {
            div()
                .id("run-devices")
                .debug_selector(|| "run-devices".into())
                .h(metrics::toolbar_widget())
                .max_w(px(180.))
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(8.))
                .rounded(metrics::toolbar_button_radius())
                .cursor_pointer()
                .when(self.menu == Some(Menu::PluginDevices), |d| d.bg(p.toolbar_hover))
                .hover(|d| d.bg(p.toolbar_hover))
                .child(div().truncate().when(muted, |d| d.text_color(p.fg_muted)).child(name))
                .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
                .tooltip(theme::tooltip(tip))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::PluginDevices, cx)))
        });
        let chooser = div()
            .id("run-chooser")
            .debug_selector(|| "run-chooser".into())
            .h(metrics::toolbar_widget())
            .max_w(px(260.))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .when(self.menu == Some(Menu::Chooser), |d| d.bg(p.toolbar_hover))
            .hover(|d| d.bg(p.toolbar_hover))
            .children(selected.as_ref().map(|c| {
                div().relative().flex_none().child(icons::icon(config_icon(&c.kind, c.is_test), px(16.), cx)).children(
                    running.then(|| {
                        div()
                            .debug_selector(|| "run-status-dot".into())
                            .absolute()
                            .top(px(-2.))
                            .right(px(-2.))
                            .size(px(7.))
                            .rounded_full()
                            .bg(p.success)
                    }),
                )
            }))
            .child(
                div()
                    .truncate()
                    .child(name.clone().unwrap_or_else(|| crate::locale::text("Select Configuration").to_string())),
            )
            .child(icons::icon_tinted("chevron-down", px(14.), Some(p.fg_muted), cx))
            .tooltip(theme::tooltip("Run/Debug Configurations"))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::Chooser, cx)));
        let starting = selected.as_ref().is_some_and(|c| run.is_starting(&c.id));
        let stopping = selected.as_ref().is_some_and(|c| run.is_stopping(&c.id));
        let paused = self.debugger.read(cx).is_stopped();
        let quoted = name.clone().unwrap_or_default();
        let with_keys = |label: String, action: &dyn Action| crate::ctxmenu::tip(&label, action, cx);
        let named = |plain: &str, message: &str| match &name {
            Some(n) => crate::locale::message(message, "name", n),
            None => crate::locale::text(plain).to_string(),
        };
        let run_tip = with_keys(named("Run", "Run '{name}'"), &crate::menus::RunSelected);
        let debug_tip = with_keys(named("Debug", "Debug '{name}'"), &crate::debug::StartDebug);
        let rerun_tip = with_keys(format!("Rerun '{quoted}'"), &crate::menus::RunSelected);
        let resume_tip = with_keys("Resume Program".into(), &crate::debug::Resume);
        let stop_tip = with_keys(format!("Stop '{quoted}'"), &crate::menus::StopSelected);
        let go = selected.is_some();
        let spinner = |id: &'static str| {
            div()
                .id(id)
                .size(metrics::titlebar_button())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(gpui_kit::component::spinner::Spinner::new().with_size(gpui_kit::component::Size::Small))
        };
        let run_button = if starting {
            spinner("run-starting").debug_selector(|| "run-starting".into()).into_any_element()
        } else if running {
            enabled(!stopping, self.icon_button("run-rerun", "rerun", rerun_tip, Some(p.success), cx))
                .debug_selector(|| "run-rerun".into())
                .when(!stopping, |d| {
                    d.on_click(cx.listener(|this, _, _, cx| {
                        this.show_output(cx);
                        this.run.update(cx, |run, cx| run.rerun_selected(cx));
                    }))
                })
                .into_any_element()
        } else {
            enabled(go, self.icon_button("run-start", "run", run_tip, Some(if go { p.success } else { p.fg_icon }), cx))
                .debug_selector(|| "run-start".into())
                .when(go, |d| d.on_click(cx.listener(|this, _, _, cx| this.start(cx))))
                .into_any_element()
        };
        let resume_button = paused.then(|| {
            let debugger = self.debugger.clone();
            self.icon_button("run-resume", "resume", resume_tip, None, cx)
                .debug_selector(|| "run-resume".into())
                .on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.resume(cx)))
        });
        let debug_button = div().debug_selector(|| "run-debug".into()).child(
            enabled(go && !running && !starting, self.icon_button("run-debug", "debug", debug_tip, None, cx)).when(
                go && !running && !starting,
                |d| {
                    // Not a listener: the debugger reads this bar, which must not be in an update then.
                    let debugger = self.debugger.clone();
                    d.on_click(move |_, _, cx| debugger.update(cx, |d, cx| d.start(cx)))
                },
            ),
        );
        let stop_button = running.then(|| {
            let tip = if stopping { "Kill process".to_string() } else { stop_tip };
            div()
                .id("run-stop-bar")
                .debug_selector(|| "run-stop-bar".into())
                .size(metrics::titlebar_button())
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .mx(px(2.))
                .rounded(metrics::toolbar_button_radius())
                .bg(p.danger)
                .cursor_pointer()
                .child(if stopping {
                    gpui_kit::component::spinner::Spinner::new()
                        .with_size(gpui_kit::component::Size::XSmall)
                        .color(p.on_accent)
                        .into_any_element()
                } else {
                    icons::icon_tinted("stop", metrics::ICON, Some(p.on_accent), cx)
                })
                .tooltip(theme::tooltip(tip))
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        });
        let more = self
            .icon_button("run-more", "more", "More Actions".into(), None, cx)
            .debug_selector(|| "run-more".into())
            .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(Menu::More, cx)));
        let mut popup = self.menu.map(|menu| {
            let frame = crate::titlebar::popup_frame("run-popup", false, px(260.), cx)
                .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, _, cx| this.close_menu(cx)));
            let row = |id: &'static str, text: &str, on: bool, cx: &App| {
                enabled(on, crate::titlebar::popup_row(id, None, text.into(), None, cx))
            };
            let frame = match menu {
                Menu::Devices => match &flutter {
                    Some((_, list)) => self.device_popup(frame, list, cx),
                    None => frame,
                },
                Menu::PluginDevices => self.plugin_device_popup(frame, cx),
                Menu::Chooser => frame
                    .children(self.chooser_rows(selected.as_ref().map(|c| c.id.as_str()), cx))
                    .when(!has_any, |d| {
                        d.child(div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("No configurations"))
                    })
                    .child(
                        crate::titlebar::popup_row(
                            "run-edit-configs",
                            Some("edit"),
                            "Edit Configurations\u{2026}".into(),
                            None,
                            cx,
                        )
                        .debug_selector(|| "run-edit-configs".into())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.menu = None;
                            this.edit(false, window, cx)
                        })),
                    ),
                Menu::Profiles => {
                    let active = profile.clone().unwrap_or_default();
                    let header = div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child("CMake Profile");
                    let names = match &self.profiles {
                        Some(Ok(names)) => names.clone(),
                        _ => Vec::new(),
                    };
                    let note = match &self.profiles {
                        None => Some("Loading\u{2026}".to_owned()),
                        Some(Err(problem)) => Some(problem.clone()),
                        Some(Ok(_)) => None,
                    };
                    frame
                        .child(header)
                        .children(names.into_iter().enumerate().map(|(i, name)| {
                            let checked = name == active;
                            let chosen = name.clone();
                            crate::titlebar::popup_row(("cmake-profile-row", i), None, name, None, cx)
                                .debug_selector(move || format!("cmake-profile-{i}"))
                                .child(
                                    div()
                                        .size(metrics::ICON)
                                        .flex_none()
                                        .when(checked, |d| d.child(icons::icon("check", metrics::ICON, cx))),
                                )
                                .when(checked, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.menu = None;
                                    let name = chosen.clone();
                                    this.run.update(cx, |r, cx| r.select_cmake_profile(name, cx));
                                    cx.notify();
                                }))
                        }))
                        .children(note.map(|n| div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child(n)))
                        .child(crate::titlebar::popup_rule(cx))
                        .child(row("cmake-reload", "Reload CMake Project", true, cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.menu = None;
                                this.run.update(cx, |r, cx| r.reload_cmake(false, cx));
                            },
                        )))
                        .child(row("cmake-reset", "Reset Cache and Reload Project", true, cx).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.menu = None;
                                this.run.update(cx, |r, cx| r.reload_cmake(true, cx));
                            },
                        )))
                }
                Menu::More => frame
                    .when_some(
                        selected.clone().filter(crate::coverage::supports).filter(|_| go && !running),
                        |d, config| {
                            let text = format!("Run '{}' with Coverage", config.name);
                            d.child(
                                crate::titlebar::popup_row("run-coverage", Some("run-coverage"), text, None, cx)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.menu = None;
                                        let config = config.clone();
                                        this.workspace.update(cx, |w, cx| crate::coverage::run(w, config, cx)).ok();
                                    })),
                            )
                        },
                    )
                    .when_some(
                        selected.clone().filter(crate::profiler::supports).filter(|_| go && !running),
                        |d, config| {
                            let text = format!("Profile '{}'", config.name);
                            d.child(
                                crate::titlebar::popup_row("run-profile", Some("profile"), text, None, cx).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.menu = None;
                                        let config = config.clone();
                                        this.workspace
                                            .update(cx, |w, cx| {
                                                crate::profiler::run(w, config, ide_profiler::ProfileMode::Cpu, cx)
                                            })
                                            .ok();
                                    }),
                                ),
                            )
                        },
                    )
                    .child(row("run-new", "New Configuration\u{2026}", true, cx).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.menu = None;
                            this.edit(true, window, cx)
                        },
                    )))
                    .child(row("run-edit", "Edit Configuration\u{2026}", has_any, cx).when(has_any, |d| {
                        d.on_click(cx.listener(|this, _, window, cx| {
                            this.menu = None;
                            this.edit(false, window, cx)
                        }))
                    }))
                    .child(row("run-templates", "Edit Configuration Templates\u{2026}", true, cx).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.menu = None;
                            this.edit_templates(window, cx)
                        }),
                    ))
                    .child(row("run-delete", "Delete Configuration\u{2026}", has_any, cx).when(has_any, |d| {
                        d.on_click(cx.listener(|this, _, window, cx| {
                            this.menu = None;
                            this.ask_delete(window, cx)
                        }))
                    })),
            };
            deferred(frame)
        });
        // Each menu opens under its own button.
        let (mut profile_popup, mut chooser_popup, mut device_popup, mut plugin_popup) = (None, None, None, None);
        match self.menu {
            Some(Menu::Profiles) => profile_popup = popup.take(),
            Some(Menu::Chooser) => chooser_popup = popup.take(),
            Some(Menu::Devices) => device_popup = popup.take(),
            Some(Menu::PluginDevices) => plugin_popup = popup.take(),
            _ => {}
        }
        div()
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .children(self.destination(cx))
            .children(profiles.map(|d| div().relative().child(d).children(profile_popup)))
            .children(device.map(|d| div().relative().child(d).children(device_popup)))
            .child(div().relative().child(chooser).children(chooser_popup))
            .children(plugin_device.map(|d| div().relative().child(d).children(plugin_popup)))
            .children(resume_button)
            .child(run_button)
            .child(debug_button)
            .children(stop_button)
            .child(more)
            .children(popup)
    }
}

/// The name of a run's reports pane: CLion's Valgrind tab for a run under Memcheck, else Sanitizers.
fn reports_label(tab: Option<&RunTab>, cx: &App) -> &'static str {
    let memcheck = tab.is_some_and(|t| {
        t.sanitizers.1.read(cx).reports().iter().any(|r| r.sanitizer == sanitizers::Sanitizer::Valgrind)
    });
    if memcheck { "Memcheck" } else { "Sanitizers" }
}

const KINDS: &[&str] = &[
    #[cfg(target_os = "macos")]
    "xcode",
    "flutter",
    "shell",
    "program",
    "cargo",
    "npm",
    "node",
    "node-attach",
    "python",
    "pytest",
    "r",
    "go",
    "application",
    "jar-application",
    "gradle",
    "maven",
    "junit",
    "ruby",
    "rake",
    "rspec",
    "remote-debug",
    "core-dump",
    "compound",
];

/// Debug adapters with a launch template (web: `ADAPTERS` of `ConfigForm.tsx`).
const ADAPTERS: [(&str, &str); 13] = [
    ("dart", "Dart / Flutter"),
    ("netcoredbg", "netcoredbg (.NET)"),
    ("java-debug", "java-debug (Java)"),
    ("kotlin-debug-adapter", "kotlin-lsp or kotlin-debug-adapter (Kotlin)"),
    ("debugpy", "debugpy (Python)"),
    ("js-debug", "js-debug (Node.js / TypeScript)"),
    ("delve", "Delve (Go)"),
    ("codelldb", "CodeLLDB (Rust, C, C++)"),
    ("lldb-dap", "lldb-dap (C, C++, Swift)"),
    ("gdb", "GDB (C, C++)"),
    ("php-debug", "php-debug (PHP)"),
    ("rdbg", "rdbg (Ruby)"),
    ("bun-dap", "bun-dap (Bun)"),
];

#[derive(Clone)]
pub struct Adapter(String, SharedString);

impl SelectItem for Adapter {
    type Value = String;

    fn title(&self) -> SharedString {
        self.1.clone()
    }

    fn value(&self) -> &String {
        &self.0
    }
}

/// Whether the form lists `adapter` by itself; the others come from the language definitions.
pub(crate) fn has_template(adapter: &str) -> bool {
    ADAPTERS.iter().any(|(id, _)| *id == adapter)
}

/// The adapters of the form: the ones with a template, then those the language definitions (a plugin's too) name.
fn adapter_items(current: &str, languages: &[ide_language::LanguageConfig]) -> Vec<Adapter> {
    let mut items = vec![Adapter(String::new(), "None".into())];
    items.extend(ADAPTERS.iter().map(|(id, label)| Adapter((*id).into(), (*label).into())));
    for language in languages {
        let Some(id) = language.debugger.as_ref().map(|d| d.adapter.trim()).filter(|id| !id.is_empty()) else {
            continue;
        };
        if !items.iter().any(|a| a.0 == id) {
            items.push(Adapter(id.into(), format!("{id} ({})", language.name).into()));
        }
    }
    if !items.iter().any(|a| a.0 == current) {
        items.push(Adapter(current.into(), format!("{current} (no launch template)").into()));
    }
    items
}
const LAUNCH_KINDS: [&str; 6] = ["build", "run", "command", "tool", "maven", "gradle"];

/// The fields of the configuration dialog that have a Browse button.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Browse {
    Cwd,
    EnvFiles,
    Stdin,
}

/// The checkboxes of the configuration dialog beyond the three always shown (the web's "Modify options").
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flag {
    ShowOnStdout,
    ShowOnStderr,
    OpenToolWindow,
    FocusToolWindow,
    IsTest,
    Watch,
    StoreAsProjectFile,
}

const FLAGS: [(Flag, &str, &str); 7] = [
    (Flag::ShowOnStdout, "cfg-stdout", "Show console when a message is printed to stdout"),
    (Flag::ShowOnStderr, "cfg-stderr", "Show console when a message is printed to stderr"),
    (Flag::OpenToolWindow, "cfg-open-tool", "Open run/debug tool window when started"),
    (Flag::FocusToolWindow, "cfg-focus-tool", "Focus run/debug tool window when started"),
    (Flag::IsTest, "cfg-is-test", "Show results in the test runner"),
    (Flag::Watch, "cfg-watch", "Watch for changes"),
    (Flag::StoreAsProjectFile, "cfg-shared", "Store as project file"),
];

pub struct ConfigForm {
    base: Option<RunConfig>,
    kind: String,
    templates: Vec<RunConfig>,
    all: Vec<RunConfig>,
    pub name: Entity<InputState>,
    pub command: Entity<InputState>,
    pub args: Entity<InputState>,
    pub cwd: Entity<InputState>,
    pub env: Entity<InputState>,
    pub env_files: Entity<InputState>,
    pub stdin_file: Entity<InputState>,
    pub output_file: Entity<InputState>,
    members: Vec<String>,
    pub adapter: Entity<SelectState<Vec<Adapter>>>,
    params: Params,
    pub texts: BTreeMap<&'static str, Entity<InputState>>,
    areas: BTreeMap<&'static str, Entity<TextareaState>>,
    env_base: BTreeMap<String, String>,
    args_base: Vec<String>,
    template: bool,
    pub env_editor: Option<Entity<EnvEditor>>,
    backend: Backend,
    pub stop_command: Entity<InputState>,
    pub on: target::RunOn,
    pub launch_target: Entity<InputState>,
    typed: bool,
    launch_kind: &'static str,
    root: Option<PathBuf>,
    before_launch: Vec<ide_run::BeforeLaunchTask>,
    allow_parallel: bool,
    emulate_terminal: bool,
    include_system_env: bool,
    show_on_stdout: bool,
    show_on_stderr: bool,
    open_tool_window: Option<bool>,
    focus_tool_window: bool,
    is_test: bool,
    watch: bool,
    local: bool,
    /// The Interpreter field's choices of a Python configuration: (path, label).
    pub interpreters: Vec<(String, String)>,
    interpreters_load: Option<Task<()>>,
}

impl ConfigForm {
    fn new(
        base: Option<RunConfig>,
        templates: Vec<RunConfig>,
        all: Vec<RunConfig>,
        backend: Backend,
        template: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let text = |value: String, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let b = base.as_ref();
        let name = text(b.map(|c| c.name.clone()).unwrap_or_default(), "Name", window, cx);
        let command = text(b.map(|c| c.command.clone()).unwrap_or_default(), "Command", window, cx);
        let args = text(b.map(|c| join_args(&c.args)).unwrap_or_default(), "Arguments, quotes allowed", window, cx);
        let cwd = text(
            b.and_then(|c| c.cwd.clone()).map(|p| p.0.display().to_string()).unwrap_or_default(),
            "Working directory (project root when empty)",
            window,
            cx,
        );
        let env = text(
            b.map(|c| format_env(&c.env)).unwrap_or_default(),
            "Environment: KEY=VALUE, quotes allowed",
            window,
            cx,
        );
        let x = b.map(|c| &c.extras);
        let env_files = text(
            x.map(|x| x.env_files.join(";")).unwrap_or_default(),
            "Paths to .env, .yaml or .json files, separated by ;",
            window,
            cx,
        );
        let stdin_file =
            text(x.and_then(|x| x.stdin_file.clone()).unwrap_or_default(), "File to redirect input from", window, cx);
        let output_file = text(
            x.and_then(|x| x.output_file.clone()).unwrap_or_default(),
            "File to save console output to",
            window,
            cx,
        );
        let current_adapter = b.and_then(|c| c.debug_adapter.clone()).unwrap_or_default();
        let items = adapter_items(&current_adapter, &backend.host.languages.all());
        let at = items.iter().position(|a| a.0 == current_adapter).map(IndexPath::new);
        let adapter = cx.new(|cx| SelectState::new(items, at, window, cx));
        let stop_command = text(
            x.and_then(|x| x.stop_command.clone()).unwrap_or_default(),
            "Shell command run on Stop, e.g. docker stop app",
            window,
            cx,
        );
        let launch_target = text(String::new(), "Target of the new step", window, cx);
        let on = target::RunOn::new(b, &backend, window, cx);
        name.update(cx, |s, cx| s.focus(window, cx));
        let kind = b.map_or_else(|| "shell".to_owned(), |c| c.kind.clone());
        let ty = runtypes::type_for(&kind);
        let typed = match (&base, ty) {
            (Some(c), Some(ty)) => ty.form_params(c),
            (None, Some(ty)) => Some(ty.new_params()),
            _ => None,
        };
        let mut form = Self {
            all,
            backend,
            template,
            env_editor: None,
            params: Params::new(),
            texts: BTreeMap::new(),
            areas: BTreeMap::new(),
            env_base: b.map(|c| c.env.clone()).unwrap_or_default(),
            args_base: b.map(|c| c.args.clone()).unwrap_or_default(),
            typed: false,
            kind,
            before_launch: x.map(|x| x.before_launch.clone()).unwrap_or_default(),
            allow_parallel: b.is_some_and(|c| c.allow_parallel),
            emulate_terminal: x.is_some_and(|x| x.emulate_terminal),
            include_system_env: x.is_none_or(|x| x.include_system_env),
            show_on_stdout: x.is_some_and(|x| x.show_on_stdout),
            show_on_stderr: x.is_some_and(|x| x.show_on_stderr),
            open_tool_window: x.and_then(|x| x.open_tool_window),
            focus_tool_window: x.is_some_and(|x| x.focus_tool_window),
            is_test: b.is_some_and(|c| c.is_test),
            watch: x.is_some_and(|x| x.watch),
            local: x.is_some_and(|x| x.local),
            interpreters: Vec::new(),
            interpreters_load: None,
            root: None,
            launch_kind: LAUNCH_KINDS[0],
            members: x.map(|x| x.compound.clone()).unwrap_or_default(),
            base,
            templates,
            name,
            command,
            args,
            cwd,
            env,
            env_files,
            stdin_file,
            output_file,
            adapter,
            stop_command,
            on,
            launch_target,
        };
        form.load_params(typed, window, cx);
        form
    }

    pub fn flag(&self, flag: Flag) -> bool {
        match flag {
            Flag::ShowOnStdout => self.show_on_stdout,
            Flag::ShowOnStderr => self.show_on_stderr,
            Flag::OpenToolWindow => self.open_tool_window.unwrap_or(true),
            Flag::FocusToolWindow => self.focus_tool_window,
            Flag::IsTest => self.is_test,
            Flag::Watch => self.watch,
            Flag::StoreAsProjectFile => !self.local,
        }
    }

    pub fn toggle(&mut self, flag: Flag, cx: &mut Context<Self>) {
        let on = !self.flag(flag);
        match flag {
            Flag::ShowOnStdout => self.show_on_stdout = on,
            Flag::ShowOnStderr => self.show_on_stderr = on,
            Flag::OpenToolWindow => self.open_tool_window = Some(on),
            Flag::FocusToolWindow => self.focus_tool_window = on,
            Flag::IsTest => {
                self.is_test = on;
                self.emulate_terminal &= !on;
                self.watch &= on;
            }
            Flag::Watch => self.watch = on,
            Flag::StoreAsProjectFile => self.local = !on,
        }
        cx.notify();
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }

    pub fn before_launch(&self) -> &[ide_run::BeforeLaunchTask] {
        &self.before_launch
    }

    /// Picks the configuration type of a new configuration; a stored template of that type fills the fields in.
    /// A file or folder chosen with a Browse button, written project relative when it lies inside the project.
    pub fn picked(&mut self, field: Browse, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let shown = match self.root.as_deref().and_then(|r| path.strip_prefix(r).ok()) {
            Some(rel) if rel.as_os_str().is_empty() => String::new(),
            Some(rel) => rel.display().to_string(),
            None => path.display().to_string(),
        };
        let (state, append) = match field {
            Browse::Cwd => (&self.cwd, false),
            Browse::EnvFiles => (&self.env_files, true),
            Browse::Stdin => (&self.stdin_file, false),
        };
        let current = state.read(cx).value().to_string();
        let value = if append && !current.trim().is_empty() { format!("{current};{shown}") } else { shown };
        state.update(cx, |s, cx| s.set_value(value, window, cx));
    }

    fn browse(&mut self, field: Browse, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: field != Browse::Cwd,
            directories: field == Browse::Cwd,
            multiple: field == Browse::EnvFiles,
            prompt: Some("Select".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update_in(cx, |this, window, cx| {
                    paths.iter().for_each(|p| this.picked(field, p, window, cx));
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn set_kind(&mut self, kind: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.kind = kind.to_owned();
        let languages = self.backend.host.languages.all();
        // CodeLLDB evaluates Rust; it is installed on the first Debug when missing.
        if kind == "cargo" && self.adapter.read(cx).selected_value().is_none_or(|a| a.is_empty()) {
            self.adapter.update(cx, |s, cx| {
                s.set_items(adapter_items("codelldb", &languages), window, cx);
                s.set_selected_value(&"codelldb".to_owned(), window, cx)
            });
        }
        let stored = self.templates.iter().find(|t| t.kind == kind).cloned();
        match stored {
            Some(t) => self.fill(&t, window, cx),
            None if self.template => {
                let blank = self.blank_config();
                self.fill(&blank, window, cx)
            }
            None => {
                // Ruby configurations debug with rdbg, as the detected ones do.
                if matches!(kind, "ruby" | "rake" | "rspec") {
                    self.adapter.update(cx, |s, cx| {
                        s.set_items(adapter_items("rdbg", &languages), window, cx);
                        s.set_selected_value(&"rdbg".to_owned(), window, cx)
                    });
                }
                // `dotnet run` builds by itself; the debugger starts what this step built.
                if kind == "dotnet" {
                    self.adapter.update(cx, |s, cx| {
                        s.set_items(adapter_items("netcoredbg", &languages), window, cx);
                        s.set_selected_value(&"netcoredbg".to_owned(), window, cx)
                    });
                    if self.before_launch.is_empty() {
                        self.before_launch
                            .push(ide_run::BeforeLaunchTask { kind: "dotnetBuild".into(), ..Default::default() });
                    }
                }
                // An RSpec run is a test run: its results fill the test tree, as a detected one's do.
                if kind == "rspec" {
                    self.is_test = true;
                    self.emulate_terminal = false;
                }
                self.load_params(runtypes::type_for(kind).map(|ty| ty.new_params()), window, cx)
            }
        }
        cx.notify();
    }

    fn blank_config(&self) -> RunConfig {
        RunConfig {
            id: format!("template:{}", self.kind),
            name: String::new(),
            kind: self.kind.clone(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    /// Puts what a stored template (or a blank one) holds into the fields; the name stays.
    fn fill(&mut self, t: &RunConfig, window: &mut Window, cx: &mut Context<Self>) {
        let set = |state: &Entity<InputState>, text: String, window: &mut Window, cx: &mut Context<Self>| {
            state.update(cx, |s, cx| s.set_value(text, window, cx))
        };
        let x = &t.extras;
        set(&self.command, t.command.clone(), window, cx);
        set(&self.args, join_args(&t.args), window, cx);
        self.args_base = t.args.clone();
        self.env_base = t.env.clone();
        set(&self.cwd, t.cwd.as_ref().map(|p| p.0.display().to_string()).unwrap_or_default(), window, cx);
        set(&self.env, format_env(&t.env), window, cx);
        set(&self.env_files, x.env_files.join(";"), window, cx);
        set(&self.stdin_file, x.stdin_file.clone().unwrap_or_default(), window, cx);
        set(&self.output_file, x.output_file.clone().unwrap_or_default(), window, cx);
        set(&self.stop_command, x.stop_command.clone().unwrap_or_default(), window, cx);
        self.on.load(t, window, cx);
        self.before_launch = x.before_launch.clone();
        self.allow_parallel = t.allow_parallel;
        self.emulate_terminal = x.emulate_terminal;
        self.include_system_env = x.include_system_env;
        self.show_on_stdout = x.show_on_stdout;
        self.show_on_stderr = x.show_on_stderr;
        self.open_tool_window = x.open_tool_window;
        self.focus_tool_window = x.focus_tool_window;
        self.is_test = t.is_test;
        let adapter = t.debug_adapter.clone().unwrap_or_default();
        let languages = self.backend.host.languages.all();
        self.adapter.update(cx, |s, cx| {
            s.set_items(adapter_items(&adapter, &languages), window, cx);
            s.set_selected_value(&adapter, window, cx)
        });
        let ty = runtypes::type_for(&self.kind);
        let params = ty.and_then(|ty| {
            ty.form_params(t).or_else(|| (t.command.is_empty() && t.args.is_empty()).then(|| ty.new_params()))
        });
        self.load_params(params, window, cx);
    }

    /// The type's own fields start from `params`; `None` leaves the command and arguments fields.
    fn load_params(&mut self, params: Option<Params>, window: &mut Window, cx: &mut Context<Self>) {
        self.texts.clear();
        self.areas.clear();
        self.typed = params.is_some();
        self.params = params.unwrap_or_default();
        let Some(ty) = runtypes::type_for(&self.kind).filter(|_| self.typed) else { return };
        if ty.fields.iter().any(|f| f.control == Control::Interpreter) {
            self.load_interpreters(cx);
        }
        if ty.fields.iter().any(|f| f.control == Control::NodeInterpreter) {
            self.load_node_interpreters(cx);
        }
        self.detect_package_manager();
        let shown = |c: Control| matches!(c, Control::Text | Control::Area | Control::NodeInterpreter);
        for field in ty.fields.iter().filter(|f| shown(f.control)) {
            let value = self.params.get(field.key).cloned().unwrap_or_default();
            if field.control == Control::Area {
                let area = cx.new(|cx| TextareaState::new(window, cx).placeholder(field.label).default_value(value));
                self.areas.insert(field.key, area);
            } else {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder(field.label).default_value(value));
                self.texts.insert(field.key, input);
            }
        }
    }

    /// The type's params as the fields show them now; keys the form has no field for are kept.
    pub fn current_params(&self, cx: &App) -> Params {
        let mut params = self.params.clone();
        let shown = self
            .texts
            .iter()
            .map(|(k, input)| (*k, input.read(cx).value().to_string()))
            .chain(self.areas.iter().map(|(k, area)| (*k, area.read(cx).value().to_string())));
        for (key, value) in shown {
            // A one-line field shows its text without line breaks and tabs; untouched, it keeps the stored one.
            if self.params.get(key).is_some_and(|old| one_line(old) == value) {
                continue;
            }
            if value.is_empty() {
                params.remove(key);
            } else {
                params.insert(key.to_owned(), value);
            }
        }
        params
    }

    pub fn is_typed(&self) -> bool {
        self.typed
    }

    pub fn param(&self, key: &str, cx: &App) -> String {
        self.current_params(cx).get(key).cloned().unwrap_or_default()
    }

    fn load_interpreters(&mut self, cx: &mut Context<Self>) {
        let chosen = crate::python::interpreter_choice(&self.params);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            Ok(crate::python::interpreter_options(&host, &w, &chosen).await)
        });
        self.interpreters_load = Some(cx.spawn(async move |this, cx| {
            let options = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.interpreters = options;
                this.interpreters_load = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// An npm configuration without a package manager shows the one of its package folder.
    fn detect_package_manager(&mut self) {
        if self.kind != "npm" || !self.typed || self.params.contains_key("packageManager") {
            return;
        }
        let Some(root) = &self.root else { return };
        let dir = root.join(self.params.get("packageDir").map_or("", |d| d.trim()));
        self.params.insert("packageManager".into(), ide_core::project_roots::package_manager(&dir).into());
    }

    fn load_node_interpreters(&mut self, cx: &mut Context<Self>) {
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { Ok(crate::node::interpreter_options(&host, &w).await) });
        self.interpreters_load = Some(cx.spawn(async move |this, cx| {
            let options = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                this.interpreters = options;
                this.interpreters_load = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// The Interpreter field's choice: `""` (Project default), an interpreter's path, or Custom command.
    pub fn interpreter(&self, cx: &App) -> String {
        crate::python::interpreter_choice(&self.current_params(cx))
    }

    pub fn loading_interpreters(&self) -> bool {
        self.interpreters_load.is_some()
    }

    pub fn choose_interpreter(&mut self, choice: &str, window: &mut Window, cx: &mut Context<Self>) {
        let params = crate::python::choose_interpreter(choice, &self.current_params(cx));
        let chosen = params.get("interpreter").cloned().unwrap_or_default();
        self.set_param("interpreter", &chosen, window, cx);
        self.set_param("command", params.get("command").map_or("", String::as_str), window, cx);
    }

    pub fn set_param(&mut self, key: &str, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.texts.get(key) {
            input.update(cx, |s, cx| s.set_value(value.to_owned(), window, cx));
        } else if let Some(area) = self.areas.get(key) {
            area.update(cx, |s, cx| s.set_value(value.to_owned(), window, cx));
        } else if value.is_empty() {
            self.params.remove(key);
        } else {
            self.params.insert(key.to_owned(), value.to_owned());
        }
        cx.notify();
    }

    pub fn open_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let env = self.env_value(cx);
        let (include, backend) = (self.include_system_env, self.backend.clone());
        let editor = cx.new(|cx| EnvEditor::new(&env, include, &backend, window, cx));
        self.env_editor = Some(editor.clone());
        let form = cx.entity();
        window.open_dialog(cx, move |dialog, _, _| {
            let (ok_editor, ok_form) = (editor.clone(), form.clone());
            dialog.title(crate::locale::text("Environment Variables")).child(editor.clone()).footer(
                DialogFooter::new()
                    .child(
                        Button::new("env-cancel")
                            .label(crate::locale::text("Cancel"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(Button::new("env-ok").primary().label(crate::locale::text("OK")).on_click(
                        move |_, window, cx| {
                            let include = ok_editor.read(cx).include;
                            if let Ok(env) = ok_editor.read(cx).env(cx) {
                                ok_form.update(cx, |f, cx| f.apply_env(&env, include, window, cx));
                                window.close_dialog(cx);
                            }
                        },
                    )),
            )
        });
    }

    pub fn apply_env(
        &mut self,
        env: &BTreeMap<String, String>,
        include: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.env.update(cx, |s, cx| s.set_value(format_env(env), window, cx));
        self.env_base = env.clone();
        self.include_system_env = include;
        cx.notify();
    }

    pub fn add_step(&mut self, cx: &mut Context<Self>) {
        let target = self.launch_target.read(cx).value().trim().to_owned();
        if target.is_empty() && self.launch_kind != "build" {
            return;
        }
        self.before_launch.push(ide_run::BeforeLaunchTask {
            kind: self.launch_kind.to_owned(),
            target,
            project_dir: None,
        });
        cx.notify();
    }

    pub fn remove_step(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.before_launch.len() {
            self.before_launch.remove(index);
            cx.notify();
        }
    }

    pub fn is_complete(&self, cx: &App) -> bool {
        self.errors(cx).is_empty()
    }

    /// The messages of `validateConfig` (`features/run/configs.ts`), by the field they belong to.
    pub fn errors(&self, cx: &App) -> BTreeMap<&'static str, String> {
        let config = self.config(cx);
        let mut errors = BTreeMap::new();
        if self.template {
            return errors;
        }
        let same = |c: &&RunConfig| c.id != config.id && c.name.trim() == config.name.trim();
        if config.name.trim().is_empty() {
            errors.insert("name", "Name is required".to_owned());
        } else if self.all.iter().any(|c| same(&c)) {
            errors.insert("name", "Another configuration has this name".to_owned());
        }
        if config.kind == "compound" {
            let members = &config.extras.compound;
            if members.is_empty() {
                errors.insert("compound", "Add at least one configuration".to_owned());
            } else if members.contains(&config.id) {
                errors.insert("compound", "A compound configuration can't include itself".to_owned());
            } else if members.iter().any(|m| !self.all.iter().any(|c| &c.id == m)) {
                errors.insert("compound", "Some configurations no longer exist".to_owned());
            }
        } else if let (true, Some(ty)) = (self.typed, runtypes::type_for(&config.kind)) {
            for field in ty.missing(&config.extras.params) {
                errors.insert(field.key, format!("{} is required", field.label));
            }
            if config.kind == "r" && config.extras.params.get("renvProject").is_some_and(|s| !s.trim().is_empty()) {
                if config.extras.target.as_deref().is_some_and(|t| !t.is_empty()) {
                    errors.insert("renvProject", "Choose a local target for renv".to_owned());
                }
                if config.extras.params.get("interpreterOptions").is_some_and(|s| {
                    ide_run::import::split_args(s).iter().any(|a| matches!(a.as_str(), "--vanilla" | "--no-init-file"))
                }) {
                    errors.insert("interpreterOptions", "Remove --vanilla and --no-init-file to load renv".to_owned());
                }
            }
            if config.kind == "science-container" {
                if config.extras.target.as_deref().is_some_and(|t| !t.is_empty()) {
                    errors.insert("runtime", "Select Local machine for container runs".to_owned());
                }
                if let Some(reason) = ide_run::science::invalid_image(&config) {
                    errors.insert("image", reason.to_owned());
                }
            }
            if config.kind == "android" {
                for (key, error) in runtypes::android_errors(&config.extras.params) {
                    errors.entry(key).or_insert_with(|| error.to_owned());
                }
            }
        } else if config.command.trim().is_empty() {
            errors.insert("command", "Command is required".to_owned());
        }
        for t in &config.extras.before_launch {
            let missing = !self.all.iter().any(|c| c.id == t.target) || t.target == config.id;
            if t.kind == "run" || (t.kind == "build" && !t.target.is_empty()) {
                if missing {
                    errors.insert(
                        "beforeLaunch",
                        "A before launch task runs a missing configuration or this one".to_owned(),
                    );
                }
            } else if !matches!(t.kind.as_str(), "build" | "buildArtifacts" | "dotnetBuild")
                && t.target.trim().is_empty()
            {
                errors.insert("beforeLaunch", "A before launch task is incomplete".to_owned());
            }
        }
        errors
    }

    /// Labels of the command and arguments fields, and whether the type uses a working directory and environment.
    fn labels(kind: &str) -> (&'static str, &'static str) {
        match kind {
            "program" => ("Executable", "Program arguments"),
            "shell" => ("Script or command", "Arguments"),
            "npm" => ("Package manager", "Command and arguments"),
            "python" => ("Interpreter", "Script and arguments"),
            "cargo" => ("Cargo", "Arguments"),
            _ => ("Command", "Arguments"),
        }
    }

    /// The environment the field shows; untouched, the stored one with its line breaks.
    fn env_value(&self, cx: &App) -> BTreeMap<String, String> {
        match self.env.read(cx).value().to_string() {
            shown if shown == one_line(&format_env(&self.env_base)) => self.env_base.clone(),
            shown => parse_env(&shown),
        }
    }

    /// The configuration the fields describe; everything the form does not show stays as it was.
    pub fn config(&self, cx: &App) -> RunConfig {
        let value = |s: &Entity<InputState>| s.read(cx).value().to_string();
        let optional = |s: &Entity<InputState>| Some(value(s).trim().to_owned()).filter(|t| !t.is_empty());
        let env = self.env_value(cx);
        let cwd = optional(&self.cwd).map(Into::into);
        let args = match value(&self.args) {
            shown if shown == one_line(&join_args(&self.args_base)) => self.args_base.clone(),
            shown => split_args(&shown),
        };
        let (name, command) = (value(&self.name).trim().to_owned(), value(&self.command).trim().to_owned());
        let blank = RunConfig {
            id: format!(
                "user:{:x}",
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
            ),
            name: String::new(),
            kind: self.kind.clone(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let mut config = RunConfig {
            name,
            command,
            args,
            cwd,
            env,
            allow_parallel: self.allow_parallel,
            ..self.base.clone().unwrap_or(blank)
        };
        config.kind = self.kind.clone();
        let x = &mut config.extras;
        x.env_files =
            value(&self.env_files).split(';').map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect();
        x.stdin_file = optional(&self.stdin_file);
        x.output_file = optional(&self.output_file);
        x.compound = self.members.clone();
        x.before_launch = self.before_launch.clone();
        x.emulate_terminal = self.emulate_terminal;
        x.include_system_env = self.include_system_env;
        x.show_on_stdout = self.show_on_stdout;
        x.show_on_stderr = self.show_on_stderr;
        x.open_tool_window = self.open_tool_window;
        x.focus_tool_window = self.focus_tool_window;
        x.watch = self.watch;
        x.local = self.local;
        x.stop_command = optional(&self.stop_command);
        self.on.write(&mut config, cx);
        config.is_test = self.is_test;
        config.debug_adapter = self.adapter.read(cx).selected_value().cloned().filter(|a| !a.is_empty());
        match runtypes::type_for(&config.kind).filter(|_| self.typed) {
            Some(ty) => ty.apply(config, self.current_params(cx)),
            None => config,
        }
    }
}

impl Render for ConfigForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let muted = cx.theme().muted_foreground;
        let errors = self.errors(cx);
        let danger = cx.theme().danger;
        let browse_row = |label: &'static str, state: &Entity<InputState>, field: Browse, cx: &mut Context<Self>| {
            let id = format!("cfg-browse-{field:?}");
            let tip =
                if field == Browse::EnvFiles { "Browse\u{2026} (.env, .yaml or .json)" } else { "Browse\u{2026}" };
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::locale::text(label)))
                .child(div().flex_1().child(Input::new(state)))
                .child(
                    div()
                        .id(SharedString::from(id.clone()))
                        .debug_selector(move || id.clone())
                        .cursor_pointer()
                        .p(px(3.))
                        .rounded(metrics::control_radius())
                        .hover(|d| d.bg(p.toolbar_hover))
                        .child(icons::icon("folder", px(14.), cx))
                        .tooltip(theme::tooltip(tip))
                        .on_click(cx.listener(move |this, _, window, cx| this.browse(field, window, cx))),
                )
        };
        let row = |label: &'static str, state: &Entity<InputState>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::locale::text(label)))
                .child(div().flex_1().child(Input::new(state)))
        };
        let error = |key: &'static str| {
            errors.get(key).map(|m| {
                div()
                    .id(format!("cfg-error-{key}"))
                    .debug_selector(move || format!("cfg-error-{key}"))
                    .pl(px(138.))
                    .text_color(danger)
                    .text_size(metrics::fs_small())
                    .child(m.clone())
            })
        };
        let (command_label, args_label) = Self::labels(&self.kind);
        let chip = |id: String, label: &str, on: bool| {
            div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .px(px(8.))
                .py(px(2.))
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(on, |d| d.bg(p.tab_selected))
                .when(!on, |d| d.hover(|d| d.bg(p.toolbar_hover)))
                .child(label.to_owned())
        };
        let check = |id: &'static str, label: &'static str, on: bool| {
            div()
                .debug_selector(move || id.to_owned())
                .child(Checkbox::new(id).label(crate::locale::text(label)).checked(on))
        };
        let check_dyn = |id: String, label: &'static str, on: bool| {
            let key = id.clone();
            div()
                .debug_selector(move || key.clone())
                .child(Checkbox::new(SharedString::from(id)).label(crate::locale::text(label)).checked(on))
        };
        let compound = self.kind == "compound";
        let ty = runtypes::type_for(&self.kind).filter(|_| self.typed);
        let params = self.current_params(cx);
        let preview = {
            let c = self.config(cx);
            std::iter::once(c.command.clone()).chain(c.args.iter().map(|a| quote(a))).collect::<Vec<_>>().join(" ")
        };
        let typed_rows = ty
            .into_iter()
            .flat_map(|ty| ty.fields.iter())
            .filter(|field| (field.visible)(&params))
            .map(|field| {
                let key = field.key;
                let id = format!("cfg-p-{key}");
                let body = match field.control {
                    Control::Text => row(field.label, &self.texts[key]).into_any_element(),
                    Control::Area => div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::locale::text(field.label)))
                        .child(div().flex_1().child(Textarea::new(&self.areas[key]).h(px(96.))))
                        .into_any_element(),
                    Control::Select(options) => div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::locale::text(field.label)))
                        .children(options.iter().map(|&(value, label)| {
                            let on = params.get(key).map_or(options[0].0 == value, |v| v == value);
                            chip(format!("{id}-{value}"), label, on).on_click(
                                cx.listener(move |this, _, window, cx| this.set_param(key, value, window, cx)),
                            )
                        }))
                        .into_any_element(),
                    Control::Interpreter => {
                        let current = crate::python::interpreter_choice(&params);
                        let choices = std::iter::once((String::new(), "Project default".to_owned()))
                            .chain(self.interpreters.iter().cloned())
                            .chain(std::iter::once((
                                crate::python::CUSTOM_INTERPRETER.to_owned(),
                                "Custom command".to_owned(),
                            )));
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .child(
                                div().w(px(130.)).flex_none().text_color(muted).child(crate::locale::text(field.label)),
                            )
                            .children(choices.enumerate().map(|(i, (value, label))| {
                                let on = value == current;
                                chip(format!("{id}-{i}"), &label, on)
                                    .when(i > 0 && value != crate::python::CUSTOM_INTERPRETER, |d| {
                                        d.tooltip(theme::tooltip(value.clone()))
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.choose_interpreter(&value, window, cx)
                                    }))
                            }))
                            .into_any_element()
                    }
                    Control::NodeInterpreter => {
                        let current = params.get(key).map_or("", |v| v.trim()).to_owned();
                        let choices = std::iter::once((String::new(), "Project default".to_owned()))
                            .chain(self.interpreters.iter().cloned());
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .w(px(130.))
                                            .flex_none()
                                            .text_color(muted)
                                            .child(crate::locale::text(field.label)),
                                    )
                                    .children(choices.enumerate().map(|(i, (value, label))| {
                                        let on = value == current;
                                        chip(format!("{id}-{i}"), &label, on)
                                            .when(i > 0, |d| d.tooltip(theme::tooltip(value.clone())))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.set_param(key, &value, window, cx)
                                            }))
                                    })),
                            )
                            .child(row("", &self.texts[key]))
                            .into_any_element()
                    }
                    Control::Check => {
                        let on = params.get(key).is_some_and(|v| v == "true");
                        check_dyn(id.clone(), field.label, on)
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, window, cx| {
                                    this.set_param(key, if on { "" } else { "true" }, window, cx)
                                }),
                            )
                            .into_any_element()
                    }
                };
                div().flex().flex_col().gap_1().child(body).children(error(key))
            })
            .collect::<Vec<_>>();
        let target_rows = self.target_rows(cx);
        let cwd_row = browse_row("Working dir", &self.cwd, Browse::Cwd, cx);
        let env_files_row = browse_row("Env files", &self.env_files, Browse::EnvFiles, cx);
        let stdin_row = browse_row("Redirect input", &self.stdin_file, Browse::Stdin, cx);
        let kinds = KINDS.iter().filter(|&&k| !self.template || k != "compound").map(|&k| {
            let label = match k {
                "xcode" => "Xcode App",
                "r" => "R Script",
                _ => k,
            };
            chip(format!("cfg-kind-{k}"), label, self.kind == k).when(self.base.is_none() || self.template, |d| {
                d.on_click(cx.listener(move |this, _, window, cx| this.set_kind(k, window, cx)))
            })
        });
        let steps = self.before_launch.iter().enumerate().map(|(i, t)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(format!("{}  {}", t.kind, t.target)))
                .child(
                    chip(format!("cfg-step-remove-{i}"), "\u{00d7}", false)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_step(i, cx))),
                )
        });
        let candidates = self.all.iter().filter(|c| Some(&c.id) != self.base.as_ref().map(|b| &b.id));
        let missing = self.members.iter().filter(|m| !self.all.iter().any(|c| &c.id == *m));
        let members = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(div().w(px(130.)).flex_none().text_color(muted).child(crate::locale::text("Configurations")))
            .children(
                candidates
                    .map(|c| (c.id.clone(), c.name.clone()))
                    .chain(missing.map(|m| (m.clone(), m.clone())))
                    .enumerate()
                    .map(|(i, (id, name))| {
                        let on = self.members.contains(&id);
                        chip(format!("cfg-member-{i}"), &name, on).on_click(cx.listener(move |this, _, _, cx| {
                            match this.members.iter().position(|m| *m == id) {
                                Some(at) => drop(this.members.remove(at)),
                                None => this.members.push(id.clone()),
                            }
                            cx.notify();
                        }))
                    }),
            );
        let launch_kinds = LAUNCH_KINDS.iter().map(|&k| {
            chip(format!("cfg-launch-{k}"), k, self.launch_kind == k).on_click(cx.listener(move |this, _, _, cx| {
                this.launch_kind = k;
                cx.notify();
            }))
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().w(px(130.)).text_color(muted).child(crate::locale::text("Type")))
                    .children(kinds),
            )
            .when(!self.template, |d| d.child(row("Name", &self.name)).children(error("name")))
            .children(target_rows)
            .when(!compound && self.typed, |d| {
                d.children(typed_rows).child(
                    div()
                        .debug_selector(|| "cfg-preview".into())
                        .pl(px(138.))
                        .text_color(muted)
                        .text_size(metrics::fs_small())
                        .child(crate::locale::message("Command line: {command}", "command", &preview)),
                )
            })
            .when(!compound && !self.typed, |d| {
                d.child(row(command_label, &self.command)).children(error("command")).child(row(args_label, &self.args))
            })
            .when(!compound, |d| {
                d.when(ty.is_none_or(|t| !t.owns_cwd), |d| d.child(cwd_row))
                    .child(
                        row("Environment", &self.env).child(
                            chip(
                                "cfg-env-dialog".into(),
                                &format!("{}\u{2026}", crate::locale::text_in_context("button", "Edit")),
                                false,
                            )
                            .on_click(cx.listener(|this, _, window, cx| this.open_env(window, cx))),
                        ),
                    )
                    .child(env_files_row)
                    .child(stdin_row)
                    .child(row("Save output to", &self.output_file))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .w(px(130.))
                                    .flex_none()
                                    .text_color(muted)
                                    .child(crate::locale::text("Debug adapter")),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .debug_selector(|| "cfg-adapter".into())
                                    .child(Select::new(&self.adapter)),
                            ),
                    )
                    .child(row("Stop command", &self.stop_command))
            })
            .when(compound, |d| d.child(members).children(error("compound")))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_x_3()
                    .child(check("cfg-parallel", "Allow multiple instances", self.allow_parallel).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.allow_parallel = !this.allow_parallel;
                            cx.notify();
                        }),
                    ))
                    .child(check("cfg-terminal", "Emulate terminal", self.emulate_terminal).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.emulate_terminal = !this.emulate_terminal;
                            cx.notify();
                        }),
                    ))
                    .child(check("cfg-sysenv", "Include system environment", self.include_system_env).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.include_system_env = !this.include_system_env;
                            cx.notify();
                        }),
                    )),
            )
            .child(div().flex().flex_row().flex_wrap().gap_x_3().children(
                FLAGS.iter().filter(|&&(flag, _, _)| !compound && (flag != Flag::Watch || self.is_test)).map(
                    |&(flag, id, label)| {
                        check(id, label, self.flag(flag))
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| this.toggle(flag, cx)))
                    },
                ),
            ))
            .child(div().text_color(muted).child(crate::locale::text("Before launch")))
            .children(steps)
            .children(error("beforeLaunch"))
            .child(div().flex().flex_row().items_center().gap_1().children(launch_kinds))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.launch_target)))
                    .child(
                        chip("cfg-step-add".into(), &crate::locale::text("Add"), false)
                            .on_click(cx.listener(|this, _, _, cx| this.add_step(cx))),
                    ),
            )
    }
}

/// A `rustc` configuration that names no compiler needs the project's, else the one on the search path.
fn rustc_found(config: &RunConfig, found: impl FnOnce() -> bool) -> Result<(), String> {
    if config.kind == "rustc" && config.extras.params.get("compiler").is_none_or(|c| c.trim().is_empty()) && !found() {
        return Err(format!(
            "'{}' was not started: no Rust compiler was found. Choose the Rust toolchain in Settings › \
             Languages › Rust, or put rustc on the PATH. Nothing is downloaded.",
            config.name
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_rust_single_file_without_a_compiler_is_refused_naming_the_toolchain_setting() {
        let mut config = RunConfig {
            id: "r".into(),
            name: "hello".into(),
            kind: "rustc".into(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let why = rustc_found(&config, || false).unwrap_err();
        assert!(why.contains("Rust toolchain in Settings") && why.contains("'hello' was not started"), "{why}");
        assert!(rustc_found(&config, || true).is_ok());
        config.extras.params.insert("compiler".into(), "/mine/rustc".into());
        assert!(rustc_found(&config, || false).is_ok());
    }

    #[test]
    fn a_before_launch_step_starts_the_wrapper_as_a_relative_posix_path() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(before_launch_program(dir.path(), "maven", true), "mvn");
        assert_eq!(before_launch_program(dir.path(), "gradle", false), "gradle");
        std::fs::write(dir.path().join("mvnw.cmd"), "").unwrap();
        std::fs::write(dir.path().join("gradlew"), "").unwrap();
        assert_eq!(before_launch_program(dir.path(), "maven", true), "./mvnw");
        assert_eq!(before_launch_program(dir.path(), "maven", false), "mvn");
        assert_eq!(before_launch_program(dir.path(), "gradle", false), "./gradlew");
        assert_eq!(before_launch_program(dir.path(), "gradle", true), "gradle");
    }

    #[test]
    fn a_before_launch_line_may_start_with_the_build_tools_command() {
        for command in ["mvn", "./mvnw", ".\\mvnw.cmd", "mvnd", "mvnd.cmd", "mvnd.exe", "MVND.CMD"] {
            assert_eq!(build_tool_args("maven", &format!("{command} -q verify")), ["-q", "verify"], "{command}");
        }
        assert_eq!(build_tool_args("maven", "mvnd"), Vec::<String>::new());
        // Only as the command, and only by that name.
        assert_eq!(build_tool_args("maven", "verify mvnd"), ["verify", "mvnd"]);
        assert_eq!(build_tool_args("maven", "mvnd:goal verify"), ["mvnd:goal", "verify"]);
        assert_eq!(build_tool_args("maven", "./mvnd verify"), ["./mvnd", "verify"]);
        assert_eq!(build_tool_args("gradle", "./gradlew :app:build"), [":app:build"]);
        assert_eq!(build_tool_args("gradle", "mvn build"), ["mvn", "build"]);
    }

    #[test]
    fn a_deleted_detected_android_configuration_stays_hidden() {
        let config = |id: &str| RunConfig {
            id: id.into(),
            name: id.into(),
            kind: "android".into(),
            command: String::new(),
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        };
        let mut configs = vec![config("saved")];
        let detected = vec![config("android::app"), config("android::wear"), config("saved")];
        add_detected(&mut configs, detected, &["android::app".to_owned()]);
        let ids: Vec<&str> = configs.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["saved", "android::wear"]);
    }

    #[test]
    fn the_form_offers_the_adapters_of_the_language_definitions_once() {
        let languages = ide_language::LanguageRegistry::load(None).unwrap().all();
        let ids: Vec<String> = adapter_items("", &languages).into_iter().map(|a| a.0).collect();
        assert_eq!(ids.iter().filter(|id| *id == "bash-debug").count(), 1);
        assert_eq!(ids.iter().filter(|id| *id == "codelldb").count(), 1);
        assert!(adapter_items("bash-debug", &languages).iter().all(|a| !a.1.contains("no launch template")));
        assert!(adapter_items("acme", &languages).last().unwrap().1.contains("no launch template"));
    }

    #[test]
    fn a_device_is_picked_only_when_exactly_one_is_online() {
        let device = |serial: &str, state: &str| ide_android::AndroidDevice {
            serial: serial.into(),
            state: state.into(),
            model: None,
            product: None,
            device: None,
            transport_id: None,
        };
        let one = single_device(Ok(vec![device("a", "device"), device("b", "offline")]));
        assert_eq!(one, Ok("a".to_owned()));
        assert!(single_device(Ok(vec![])).is_err());
        assert!(single_device(Ok(vec![device("a", "device"), device("b", "device")])).is_err());
        assert_eq!(single_device(Err("no adb".into())), Err("no adb".to_owned()));
    }

    #[test]
    fn attach_to_node_is_available_in_new_configurations() {
        let attach = crate::runtypes::type_for("node-attach").unwrap();
        assert!(KINDS.contains(&attach.id));
        assert_eq!(attach.new_params()["port"], "9229");
        assert!(attach.fields.iter().any(|field| field.key == "reconnect"));
    }

    #[test]
    fn every_kind_has_its_icon_in_the_table() {
        for (kind, test) in
            [("cargo", false), ("npm", false), ("pytest", false), ("shell", false), ("x", false), ("go", true)]
        {
            assert!(crate::icons::known(config_icon(kind, test)), "{kind}");
        }
        assert_eq!(config_icon("cargo", false), "file-cargo");
        assert_eq!(config_icon("cargo", true), "check");
    }

    #[test]
    fn arguments_and_environment_survive_the_form() {
        let args: Vec<String> =
            ["-c", "echo hi", "a\"b", "back\\slash", "it's", "", "$HOME", "plain"].map(Into::into).into();
        assert_eq!(split_args(&join_args(&args)), args);
        assert_eq!(join_args(&["-c".into(), "echo hi".into()]), "-c \"echo hi\"");
        let env: BTreeMap<String, String> =
            [("A", "1"), ("B", "two words"), ("C", "q\"uote\\"), ("D", "")].map(|(k, v)| (k.into(), v.into())).into();
        assert_eq!(parse_env(&format_env(&env)), env);
        assert_eq!(split_args("-c \"echo hi\" 'x y'"), ["-c", "echo hi", "x y"]);
    }

    #[test]
    fn build_files_and_cmake_replies_reload_the_list() {
        for path in [
            "/p/CMakeLists.txt",
            "/p/sub/CMakeLists.txt",
            "/p/build/CMakeCache.txt",
            "/p/build/.cmake/api/v1/reply/index-2026-12-08T10-00-00-0000.json",
            "/p/Cargo.toml",
            "/p/.openidea/run.toml",
            "C:\\p\\Makefile",
        ] {
            assert!(is_config_file(Path::new(path)), "{path}");
        }
        for path in ["/p/src/main.cpp", "/p/CMakeLists.txt.bak", "/p/notCargo.toml", "/p/build/index.json"] {
            assert!(!is_config_file(Path::new(path)), "{path}");
        }
    }
}

#[cfg(test)]
mod tab_icon_tests {
    use super::tab_icon;

    #[test]
    fn a_launch_that_failed_is_not_a_green_tick() {
        assert_eq!(tab_icon(Some(None), false, true), "error");
        assert_eq!(tab_icon(Some(Some(127)), false, true), "error");
        assert_eq!(tab_icon(Some(None), true, true), "check");
        assert_eq!(tab_icon(Some(Some(0)), false, true), "check");
    }

    #[test]
    fn every_tab_state_has_an_icon_that_can_be_drawn() {
        for exit in [None, Some(None), Some(Some(0)), Some(Some(1))] {
            for is_test in [false, true] {
                assert!(crate::icons::known(tab_icon(exit, false, is_test)), "{exit:?} {is_test}");
            }
        }
    }
}
