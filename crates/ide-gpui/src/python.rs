//! The project's Python interpreter as the status bar shows it (`PythonStatus.tsx` of the web version):
//! the effective interpreter, the detected ones to choose from, and the choice written to
//! `languages.python.interpreter`. The host restarts the Python language servers on that change and
//! applies the interpreter to runs and terminals. Also the run targets of a Python file (its tests by
//! pytest node id or unittest name, and the `__main__` guard) and the configurations that run them.

use crate::backend::{Backend, BackendEvent};
use crate::targets::{Kind, Target};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_core::settings::DebuggerSettings;
use ide_dap::LaunchConfig;
use ide_host::ops;
use ide_run::RunConfig;
use ide_sdk::{Sdk, SdkKind};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Files that make a project a Python project even before a `.py` file is indexed.
const MARKERS: [&str; 12] = [
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "requirements.txt",
    "Pipfile",
    "pyrightconfig.json",
    "ty.toml",
    "uv.lock",
    "poetry.lock",
    "SConstruct",
    "SConscript",
    ".python-version",
];

const SETTING: &str = "languages.python.interpreter";

/// Whether `path` is a Python source or a file that marks a Python project.
pub fn is_python_path(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "pyi" | "pyw"))
        || MARKERS.contains(&name)
        || (name.starts_with("requirements") && name.ends_with(".txt"))
}

/// A row of the popup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub path: PathBuf,
    pub name: String,
    pub source: String,
    /// Shown next to the name when another choice has the same name.
    pub detail: Option<String>,
}

/// What the item last resolved for the project.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub root: PathBuf,
    /// `languages.python.interpreter` as written (empty: detected).
    pub configured: String,
    /// The project has Python files.
    pub visible: bool,
    /// The interpreter runs and the language servers use; `None` when there is none.
    pub python: Option<PathBuf>,
    /// The configured interpreter's executable is gone (runs fall back to the detected one).
    pub missing: bool,
    pub sdks: Vec<Sdk>,
}

/// What an interpreter is: its virtualenv (whose `python` links to the base binary), else the resolved binary.
fn identity(python: &Path) -> Option<PathBuf> {
    match ide_sdk::venv_of(python) {
        Some(home) => home.canonicalize().ok(),
        None => python.canonicalize().ok(),
    }
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || identity(a).is_some_and(|a| identity(b).is_some_and(|b| a == b))
}

fn home_relative(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

actions!(python, [ConfigurePythonInterpreter, PythonInterpreterSettings]);

/// The warning above every Python file of a project no interpreter resolves for, as PyCharm shows it. It follows the
/// status bar's lookup, so it appears only once that has answered.
pub fn missing_interpreter(status: &Status, root: &Path, path: &Path) -> Option<&'static str> {
    let python = matches!(path.extension().and_then(|e| e.to_str()), Some("py" | "pyi"));
    if !python || !path.starts_with(root) || !status.warns() {
        return None;
    }
    Some(match status.invalid() {
        false => "No Python interpreter configured for the project",
        true => "Invalid Python interpreter selected for the project",
    })
}

pub fn banner(text: &'static str, cx: &mut Context<crate::editor::DocView>) -> AnyElement {
    use crate::locale::text as tr;
    use crate::theme::metrics;
    use gpui_kit::component::button::{Button, ButtonVariants as _};
    let p = *crate::theme::palette(cx);
    div()
        .debug_selector(|| "python-interpreter-banner".into())
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .mx(metrics::BANNER_INSET)
        .h(metrics::banner_height())
        .gap(metrics::BANNER_GAP)
        .px(metrics::BANNER_PADDING)
        .rounded(metrics::TAB_RADIUS)
        .border_1()
        .border_color(p.feedback_warning_border)
        .bg(p.feedback_warning)
        .child(crate::icons::icon("warning", metrics::ICON, cx))
        .child(
            div()
                .id("python-interpreter-warning")
                .flex_1()
                .min_w_0()
                .truncate()
                .tooltip(crate::theme::tooltip(tr(text).to_string()))
                .child(tr(text)),
        )
        .child(
            div().debug_selector(|| "python-interpreter-configure".into()).child(
                Button::new("python-interpreter-configure")
                    .link()
                    .label(tr("Choose"))
                    .tooltip(tr("Configure Python Interpreter"))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ConfigurePythonInterpreter), cx)),
            ),
        )
        .child(
            Button::new("python-interpreter-settings")
                .link()
                .label(tr("Settings"))
                .tooltip(tr("Interpreter Settings"))
                .on_click(|_, window, cx| window.dispatch_action(Box::new(PythonInterpreterSettings), cx)),
        )
        .into_any_element()
}

impl Status {
    /// Shown when the project has Python files or names an interpreter.
    pub fn shown(&self) -> bool {
        self.visible || !self.configured.trim().is_empty()
    }

    /// A Docker or Compose run target chosen as the interpreter (`target:<id>`).
    pub fn target(&self) -> Option<&str> {
        let c = self.configured.trim();
        c.strip_prefix("target:").map(str::trim)
    }

    /// A configured interpreter the host cannot resolve (its executable is gone).
    pub fn invalid(&self) -> bool {
        self.target().is_none() && !self.configured.trim().is_empty() && (self.missing || self.python.is_none())
    }

    /// The detected interpreters, each once and without the hidden ones, plus the current one when detection missed it.
    pub fn choices(&self, hidden: &[String]) -> Vec<Choice> {
        let mut out: Vec<Choice> = Vec::new();
        for sdk in &self.sdks {
            let path = sdk.path.to_path_buf();
            if out.iter().any(|c| same(&c.path, &path)) || hidden.iter().any(|h| same(Path::new(h), &path)) {
                continue;
            }
            out.push(Choice { path, name: sdk.name.clone(), source: sdk.source.clone(), detail: None });
        }
        if let Some(current) = &self.python
            && !out.iter().any(|c| same(&c.path, current))
        {
            out.push(Choice {
                path: current.clone(),
                name: current.display().to_string(),
                source: String::new(),
                detail: None,
            });
        }
        // Several system interpreters share a name ("Python 3.12"); their paths tell them apart.
        let names: Vec<String> = out.iter().map(|c| c.name.clone()).collect();
        for c in &mut out {
            if names.iter().filter(|n| **n == c.name).count() > 1 {
                c.detail = Some(home_relative(&c.path));
            }
        }
        out
    }

    /// The choice that is in use.
    pub fn is_current(&self, choice: &Choice) -> bool {
        self.target().is_none() && self.python.as_deref().is_some_and(|p| same(p, &choice.path))
    }

    pub fn label(&self, hidden: &[String]) -> String {
        if let Some(target) = self.target() {
            return format!("Python ({target})");
        }
        if self.invalid() {
            return crate::locale::text("Invalid interpreter").to_string();
        }
        self.choices(hidden)
            .into_iter()
            .find(|c| self.is_current(c))
            .map_or_else(|| crate::locale::text("No interpreter").to_string(), |c| c.name)
    }

    pub fn tooltip(&self) -> String {
        if let Some(target) = self.target() {
            return crate::locale::message("The Python of run target {target}", "target", target);
        }
        if self.invalid() {
            let path = self.configured.trim();
            return match &self.python {
                Some(p) => crate::locale::messages(
                    "The configured interpreter does not exist: {path}. Runs use {fallback}",
                    &[("path", path), ("fallback", &p.display().to_string())],
                ),
                None => crate::locale::message("The configured interpreter does not exist: {path}", "path", path),
            };
        }
        self.python
            .as_ref()
            .map_or_else(|| crate::locale::text("No interpreter").to_string(), |p| p.display().to_string())
    }

    /// Whether the label carries a warning icon.
    pub fn warns(&self) -> bool {
        self.target().is_none() && (self.python.is_none() || self.invalid())
    }
}

/// The value written to the setting: a path inside the project is stored relative to it, so the
/// project settings stay valid in another checkout (the host resolves it against the root).
pub fn setting_value(root: &Path, python: &Path) -> String {
    match python.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
        _ => python.to_string_lossy().into_owned(),
    }
}

pub enum InterpretersEvent {
    /// The interpreter was chosen; the text tells the user.
    Selected(String),
    Failed(String),
}

impl EventEmitter<InterpretersEvent> for Interpreters {}

pub struct Interpreters {
    backend: Backend,
    status: Option<Status>,
    /// The project and trust the status was asked for; a change refreshes.
    key: Option<(PathBuf, bool)>,
    /// Detection is slow (it runs every interpreter): kept until something may have changed.
    detected: Option<Vec<Sdk>>,
    refresh: Option<Task<()>>,
    _subscription: Subscription,
}

impl Interpreters {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| {
            let BackendEvent::Ide(event) = event else { return };
            match event {
                IdeEvent::SettingsChanged { .. } => {
                    this.detected = None;
                    this.schedule(cx);
                }
                IdeEvent::IndexState { indexing: false, .. } => this.schedule(cx),
                IdeEvent::FsChanged { created, modified, removed, .. } => {
                    if !created.is_empty() || !removed.is_empty() {
                        this.detected = None;
                    }
                    let marker = |p: &ide_core::IpcPath| {
                        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| MARKERS.contains(&n))
                    };
                    if !created.is_empty() || !removed.is_empty() || modified.iter().any(marker) {
                        this.schedule(cx);
                    }
                }
                _ => {}
            }
        });
        Self { backend, status: None, key: None, detected: None, refresh: None, _subscription: subscription }
    }

    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref().filter(|s| s.shown() && self.key.as_ref().is_some_and(|(root, _)| *root == s.root))
    }

    /// Interpreters removed in Settings › Python › All Interpreters.
    pub fn hidden(&self) -> Vec<String> {
        self.backend.read_effective(|s| s.languages.python.hidden_interpreters.clone())
    }

    /// Follows the window's project; called with every render of the status bar.
    pub fn sync(&mut self, root: Option<&Path>, trusted: bool, cx: &mut Context<Self>) {
        let key = root.map(|r| (r.to_path_buf(), trusted));
        if key == self.key {
            return;
        }
        self.key = key;
        self.status = None;
        self.detected = None;
        self.refresh = None;
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::ZERO, cx);
        }
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::from_millis(300), cx);
        }
    }

    /// Asks the host again now (tests, and after a choice).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.detected = None;
        self.schedule_now(cx);
    }

    fn schedule_now(&mut self, cx: &mut Context<Self>) {
        if self.key.as_ref().is_some_and(|(_, trusted)| *trusted) {
            self.start(Duration::ZERO, cx);
        }
    }

    fn start(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some((root, _)) = self.key.clone() else { return };
        let detected = self.detected.clone();
        let call = move |host: std::sync::Arc<ide_host::Host>, w: std::sync::Arc<str>| async move {
            let configured = crate::backend::effective_settings(&host, &w).languages.python.interpreter;
            let visible = has_python_files(&host, &w, &root).await;
            if !visible && configured.trim().is_empty() {
                return Ok(Status { root, configured, visible, ..Default::default() });
            }
            let python = ops::sdk::sdk_python_effective(&host, &w, None).await?.map(|p| p.to_path_buf());
            let missing = !configured.trim().starts_with("target:")
                && host.remote_link().is_none()
                && ide_sdk::apply::setting_path(&root, &configured).is_some_and(|p| !p.is_file());
            let sdks = match detected {
                Some(sdks) => sdks,
                None => ops::sdk::sdk_detect(&host, &w, SdkKind::Python).await?,
            };
            Ok(Status { root, configured, visible, python, missing, sdks })
        };
        // The wait is on the UI side so a newer request drops it; a sweep already running is not cancelled.
        self.refresh = Some(cx.spawn(async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let Ok(task) = this.update(cx, |this, cx| this.backend.call_trusted(cx, call)) else { return };
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(status) if this.key.as_ref().is_some_and(|(root, _)| *root == status.root) => {
                        if status.shown() {
                            this.detected = Some(status.sdks.clone());
                        }
                        this.status = Some(status);
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("cannot refresh the Python interpreter: {}", e.message),
                }
                this.refresh = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Whether a refresh is on its way.
    pub fn busy(&self) -> bool {
        self.refresh.is_some()
    }

    /// Makes `python` the project interpreter.
    pub fn select(&mut self, python: PathBuf, cx: &mut Context<Self>) {
        let Some((root, _)) = self.key.clone() else { return };
        let value = setting_value(&root, &python);
        let name = self
            .status
            .as_ref()
            .and_then(|s| s.sdks.iter().find(|sdk| same(&sdk.path, &python)).map(|sdk| sdk.name.clone()))
            .unwrap_or_else(|| python.display().to_string());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let json = serde_json::to_string(&value).unwrap_or_default();
            ops::project::settings_set(&host, &w, ide_workspace::SettingsScope::Project, SETTING.into(), json)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    cx.emit(InterpretersEvent::Selected(format!("Python interpreter: {name}")));
                    this.refresh(cx);
                }
                Err(e) => {
                    cx.emit(InterpretersEvent::Failed(format!("Cannot select the Python interpreter: {}", e.message)))
                }
            })
            .ok();
        })
        .detach();
    }

    /// Adds an interpreter the user picked: a Python executable or a virtualenv folder.
    pub fn add(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::sdk::sdk_python_interpreter(&host, &w, path.clone()).await.map(|sdk| (path, sdk))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok((_, Some(sdk))) => {
                    if let Some(status) = &mut this.status
                        && !status.sdks.iter().any(|s| same(&s.path, &sdk.path))
                    {
                        status.sdks.push(sdk.clone());
                    }
                    this.select(sdk.path.to_path_buf(), cx);
                }
                Ok((path, None)) => cx.emit(InterpretersEvent::Failed(format!(
                    "{} is not a Python interpreter that can run.",
                    path.display()
                ))),
                Err(e) => cx.emit(InterpretersEvent::Failed(format!("Cannot add the interpreter: {}", e.message))),
            })
            .ok();
        })
        .detach();
    }
}

/// Whether the project has Python files, by the file index (as the web version asks it).
async fn has_python_files(host: &ide_host::Host, window: &str, root: &Path) -> bool {
    if host.remote_link().is_none() && MARKERS.iter().any(|m| root.join(m).is_file()) {
        return true;
    }
    for query in [".py", "requirements"] {
        if let Ok(found) = ops::nav::find_files(host, window, query.into(), 200).await
            && found.iter().any(|f| is_python_path(&f.path))
        {
            return true;
        }
    }
    false
}

// --- Run targets (`pythonTargets` of `features/run/targets.ts`) ---

fn indent_of(line: &str) -> usize {
    line.chars().take_while(|c| c.is_whitespace()).map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

fn ident(rest: &str) -> Option<&str> {
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_')).unwrap_or(rest.len());
    (end > 0).then(|| &rest[..end])
}

struct Class {
    indent: usize,
    name: String,
    test: bool,
}

/// Whether a class with `bases` is a unittest `TestCase`: a base ending in `TestCase`, or one of the
/// classes of the file already known to be one (`unittest`).
fn is_test_case(bases: &str, unittest: &HashSet<String>) -> bool {
    bases.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w.ends_with("TestCase") || unittest.contains(w))
}

/// A class header: its name and the text of its bases.
fn class_header(t: &str) -> Option<(&str, &str)> {
    let rest = t.strip_prefix("class")?;
    if !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let rest = rest.trim_start();
    let name = ident(rest)?;
    let after = rest[name.len()..].trim_start();
    let bases = after.strip_prefix('(').map_or("", |b| b.split(')').next().unwrap_or(b));
    Some((name, bases))
}

fn is_main_guard(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("if") else { return false };
    // `#` cannot occur in the guard itself: what follows it is a comment.
    let rest = rest.split('#').next().unwrap_or(rest);
    let rest: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
    rest == "__name__=='__main__':" || rest == "__name__==\"__main__\":"
}

/// Tests (pytest's `test*` functions and `Test*` classes, unittest's `TestCase` subclasses) and the
/// `__main__` guard. A test's path is its classes and its name; a class's its classes.
pub fn targets(text: &str) -> Vec<Target> {
    let mut out = Vec::new();
    let mut classes: Vec<Class> = Vec::new();
    let mut unittest_classes = HashSet::new();
    for (row, line) in text.lines().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let row = row as u32;
        let indent = indent_of(line);
        while classes.last().is_some_and(|c| c.indent >= indent) {
            classes.pop();
        }
        let inside_tests = classes.iter().all(|c| c.test);
        if let Some((name, bases)) = class_header(t) {
            // pytest collects `Test*` classes; unittest (and Django) any `TestCase` subclass.
            let unittest = is_test_case(bases, &unittest_classes);
            if unittest {
                unittest_classes.insert(name.to_owned());
            }
            let test = (name.starts_with("Test") || unittest) && inside_tests;
            classes.push(Class { indent, name: name.into(), test });
            if test {
                let path: Vec<String> = classes.iter().map(|c| c.name.clone()).collect();
                out.push(Target { row, kind: Kind::Suite, name: name.into(), path });
            }
            continue;
        }
        let def = t.strip_prefix("async").filter(|r| r.starts_with(char::is_whitespace)).map_or(t, str::trim_start);
        if let Some(name) =
            def.strip_prefix("def").filter(|r| r.starts_with(char::is_whitespace)).map(str::trim_start).and_then(ident)
            && name.starts_with("test")
            && inside_tests
        {
            let mut path: Vec<String> = classes.iter().map(|c| c.name.clone()).collect();
            path.push(name.into());
            out.push(Target { row, kind: Kind::Test, name: path.join("."), path });
            continue;
        }
        if indent == 0 && is_main_guard(line) {
            out.push(Target { row, kind: Kind::Main, name: "main".into(), path: Vec::new() });
        }
    }
    out
}

/// Whether the target's innermost class is a `TestCase` subclass in `text`.
fn in_unittest_class(text: &str, target: &Target) -> bool {
    let classes =
        if target.kind == Kind::Suite { &target.path[..] } else { &target.path[..target.path.len().saturating_sub(1)] };
    let Some(last) = classes.last() else { return false };
    let mut stack: Vec<Class> = Vec::new();
    let mut unittest_classes = HashSet::new();
    for line in text.lines() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        let indent = indent_of(line);
        while stack.last().is_some_and(|c| c.indent >= indent) {
            stack.pop();
        }
        if let Some((name, bases)) = class_header(t) {
            let unittest = is_test_case(bases, &unittest_classes);
            if unittest {
                unittest_classes.insert(name.to_owned());
            }
            stack.push(Class { indent, name: name.into(), test: true });
            if name == last && stack.iter().map(|c| c.name.as_str()).eq(classes.iter().map(String::as_str)) {
                return unittest;
            }
        }
    }
    false
}

/// A module of unittest tests and not pytest's (`isUnittestModule` of the web version).
fn is_unittest_module(text: &str) -> bool {
    let imports = |module: &str| {
        text.lines().any(|l| {
            let t = l.trim_start();
            [format!("import {module}"), format!("from {module}")].iter().any(|p| {
                t.strip_prefix(p.as_str()).is_some_and(|r| r.is_empty() || r.starts_with([' ', '.', ',', '\t']))
            })
        })
    };
    imports("unittest") && !imports("pytest")
}

/// The module unittest imports the file at `rel` as: dotted from the project folder, or, for a file
/// outside the project (an absolute `rel`), its name in its own folder.
fn unittest_module(rel: &str) -> Option<String> {
    let path = Path::new(rel);
    if ide_core::host_path::is_absolute_anywhere(path) {
        return path.file_stem().map(|s| s.to_string_lossy().into_owned());
    }
    Some(rel.strip_suffix(".py").unwrap_or(rel).replace('/', "."))
}

/// The project folder of `file` at `rel`, else the file's folder.
fn project_of<'a>(file: &'a Path, rel: &str) -> Option<&'a Path> {
    if ide_core::host_path::is_absolute(rel, file) {
        return file.parent();
    }
    file.ancestors().nth(Path::new(rel).components().count())
}

/// The configuration that runs `target` of the Python file `file` (at `rel` in the project); `text`
/// is the file's content. Tests run from the project folder (pytest's rootdir), on `python3`, which
/// the host replaces with the project interpreter at launch (`run_apply_settings`).
pub fn target_config(target: &Target, file: &Path, rel: &str, text: &str) -> Option<RunConfig> {
    let rel = rel.replace('\\', "/");
    let test = target.kind != Kind::Main;
    let (kind, args, cwd) = match target.kind {
        Kind::Main => ("python", vec![file.to_string_lossy().into_owned()], file.parent()?),
        _ if in_unittest_class(text, target) && is_unittest_module(text) => {
            let module = unittest_module(&rel).filter(|_| rel.ends_with(".py"))?;
            let dotted = std::iter::once(module).chain(target.path.iter().cloned()).collect::<Vec<_>>().join(".");
            ("unittest", vec!["-m".into(), "unittest".into(), dotted], project_of(file, &rel)?)
        }
        _ => {
            let id = std::iter::once(rel.clone()).chain(target.path.iter().cloned()).collect::<Vec<_>>().join("::");
            ("pytest", vec!["-m".into(), "pytest".into(), id], project_of(file, &rel)?)
        }
    };
    let short = target.path.last().cloned().unwrap_or_else(|| target.name.clone());
    Some(RunConfig {
        id: format!("gutter:{rel}:{}", if test { target.path.join("::") } else { "main".into() }),
        name: if test { short } else { file.file_name()?.to_string_lossy().into_owned() },
        kind: kind.into(),
        command: if cfg!(windows) { "python" } else { "python3" }.into(),
        args,
        cwd: Some(cwd.to_path_buf().into()),
        env: Default::default(),
        // Like the web version's implicit test runs: the host puts the project interpreter in.
        detected: test,
        is_test: test,
        debug_adapter: Some("debugpy".into()),
        allow_parallel: false,
        extras: ide_run::RunExtras {
            module: test.then(|| file.parent().map(ide_core::ipc_path::to_ipc)).flatten(),
            ..Default::default()
        },
    })
}

/// The file and the test path of a gutter test configuration (`gutter:{rel}:{Class::test}`).
fn gutter_test(config: &RunConfig) -> Option<(String, Vec<String>)> {
    let rest = config.id.strip_prefix("gutter:")?;
    let at = rest.find(".py:")? + 3;
    let names: Vec<String> = rest[at + 1..].split("::").map(str::to_owned).collect();
    (config.is_test && names.iter().all(|n| !n.is_empty())).then(|| (rest[..at].to_owned(), names))
}

/// A gutter test run on the Default test runner of Settings › Python › Testing: `unittest` runs a
/// test of a class by its dotted name, `pytest` by its node id; `auto` keeps what the file asks for
/// (unittest for a module of TestCase tests). A function outside a class stays with pytest.
pub fn with_test_runner(mut config: RunConfig, runner: &str) -> RunConfig {
    let Some((rel, names)) = gutter_test(&config) else { return config };
    match (runner, config.kind.as_str()) {
        ("unittest", "pytest") if names.len() >= 2 => {
            let Some(module) = unittest_module(&rel) else { return config };
            let dotted = std::iter::once(module).chain(names).collect::<Vec<_>>().join(".");
            (config.kind, config.args) = ("unittest".into(), vec!["-m".into(), "unittest".into(), dotted]);
        }
        ("pytest", "unittest") => {
            let id = std::iter::once(rel).chain(names).collect::<Vec<_>>().join("::");
            (config.kind, config.args) = ("pytest".into(), vec!["-m".into(), "pytest".into(), id]);
        }
        _ => {}
    }
    config
}

/// Settings › Python › Testing › Default test runner of the project.
pub fn test_runner(backend: &Backend) -> String {
    backend.effective().languages.python.test_runner
}

/// A saved member configuration is listed as detected, with its own interpreter already in `command`: another
/// pass would replace that choice with the project's.
fn names_an_interpreter(config: &RunConfig) -> bool {
    config.detected && Path::new(&config.command).components().count() > 1
}

/// `config` ready to launch: a gutter test on the Default test runner, then the project interpreter in
/// place of a bare `python3` (and a detected pytest's), as the host applies it to the configurations it
/// lists. Other kinds are returned as they are.
pub async fn with_project_interpreter(
    host: &std::sync::Arc<ide_host::Host>,
    window: &str,
    config: RunConfig,
) -> RunConfig {
    if !ide_run::is_python_kind(&config.kind) || names_an_interpreter(&config) {
        return config;
    }
    let runner = crate::backend::effective_settings(host, window).languages.python.test_runner;
    let config = with_test_runner(config, &runner);
    match ops::run::run_apply_settings(host, window, vec![config.clone()]).await {
        Ok(mut applied) if applied.len() == 1 => applied.pop().unwrap_or(config),
        _ => config,
    }
}

// --- pytest results (`withTestReporting` and `pytestParser` of `features/run/testing`) ---

/// A pytest run reports a line per test only with `-v`: added when nothing after `pytest` chooses the
/// verbosity, as the web version does.
pub fn pytest_verbose(mut config: RunConfig) -> RunConfig {
    let is_pytest = |a: &str| {
        let name = a.rsplit(['/', '\\']).next().unwrap_or(a);
        name == "pytest" || name == "pytest.exe"
    };
    let command = std::iter::once(config.command.as_str()).chain(config.args.iter().map(String::as_str));
    let Some(at) = command.clone().position(is_pytest) else { return config };
    // A `pytest` after a script is that script's own argument.
    if config.args.iter().take(at).any(|a| a.ends_with(".py")) {
        return config;
    }
    let chosen = command.skip(at + 1).any(|a| {
        let short = a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| c == 'v' || c == 'q');
        short || matches!(a, "--verbose" | "--quiet") || a.starts_with("--verbosity")
    });
    if !chosen {
        config.args.push("-v".into());
    }
    config
}

/// Where the test (or class) at `path` of a pytest tree is declared: `[file.py, Class…, test, [case]]`
/// opens the `def` in the file, `[file.py]` the file. `cwd` is the run's folder the paths are relative to.
pub fn pytest_declaration(path: &[String], cwd: &str) -> Option<crate::links::FileTarget> {
    let file = path.first().filter(|f| f.ends_with(".py"))?;
    let names: Vec<&str> = path[1..].iter().map(String::as_str).filter(|p| !p.starts_with('[')).collect();
    let line = (!names.is_empty())
        .then(|| std::fs::read_to_string(Path::new(cwd).join(file)).ok())
        .flatten()
        .and_then(|text| {
            targets(&text).into_iter().find(|t| t.path.iter().map(String::as_str).eq(names.iter().copied()))
        })
        .map(|t| t.row + 1);
    Some(crate::links::FileTarget { path: file.clone(), line, col: None, by_name: false })
}

/// Whether the pytest result at `leaf` belongs to the gutter target `path` as one of its tests: a class
/// covers its methods and a parametrized test its cases (`[file.py, Class, test, [case]]`).
pub fn pytest_group_of(leaf: &[String], path: &[String]) -> bool {
    leaf.first().is_some_and(|f| f.ends_with(".py"))
        && !path.is_empty()
        && (path.len()..leaf.len()).any(|k| leaf[..k].ends_with(path))
}

/// Whether the test result at `leaf` belongs to the gutter target `path` of the Python file `file` (relative to
/// the project, else absolute): a pytest node id names the file relative to the run's folder, a unittest record
/// its module; the names after it start with the target's, so a class covers its tests and a test its cases.
pub fn result_of_target(leaf: &[String], file: &str, path: &[String]) -> bool {
    let Some((first, names)) = leaf.split_first() else { return false };
    let file = file.replace('\\', "/");
    let same = if first.ends_with(".py") {
        let first = first.replace('\\', "/");
        file == first || file.ends_with(&format!("/{first}"))
    } else {
        let module = file.strip_suffix(".py").unwrap_or(&file).replace('/', ".");
        module == *first || module.ends_with(&format!(".{first}"))
    };
    same && !path.is_empty() && names.starts_with(path)
}

// --- unittest and doctest results (`pythonUnittest.ts`, `pythonDoctest.ts`, `records.ts`) ---

/// What the IDE's reporters print before each record; the test tree reads these lines, the console hides them.
pub const RECORD_MARK: &str = "@@openidea:test@@";
const UNITTEST_REPORTER: &str = include_str!("../data/unittestReporter.py");
const DOCTEST_REPORTER: &str = include_str!("../data/doctestReporter.py");
const UNITTEST_VAR: &str = "OPENIDEA_UNITTEST_REPORTER";
const DOCTEST_VAR: &str = "OPENIDEA_DOCTEST_REPORTER";

/// Index of `-m module` in `args`, or of the reporter's `-c <bootstrap>` that took its place.
fn module_at(args: &[String], module: &str) -> Option<usize> {
    let var = if module == "unittest" { UNITTEST_VAR } else { DOCTEST_VAR };
    // What follows the script is the script's own arguments.
    let end = args.iter().position(|a| a.ends_with(".py")).unwrap_or(args.len());
    args[..end].windows(2).position(|w| (w[0] == "-m" && w[1] == module) || (w[0] == "-c" && w[1].contains(var)))
}

/// Whether the run is `python -m unittest` or `python -m doctest`, which report through the IDE's reporters.
pub fn reports_records(config: &RunConfig) -> bool {
    matches!(config.kind.as_str(), "unittest" | "doctest")
        || module_at(&config.args, "unittest").is_some()
        || module_at(&config.args, "doctest").is_some()
}

/// `config` with `-m unittest` (`-m doctest`) replaced by the IDE's reporter, which runs unittest's
/// (doctest's) own main program with the same arguments and also prints a record per test. The
/// reporter's source travels in an environment variable, so the command line stays short.
pub fn with_reporter(mut config: RunConfig) -> RunConfig {
    for (module, var, source) in
        [("unittest", UNITTEST_VAR, UNITTEST_REPORTER), ("doctest", DOCTEST_VAR, DOCTEST_REPORTER)]
    {
        if let Some(at) = module_at(&config.args, module).filter(|&at| config.args[at] == "-m") {
            let bootstrap = format!("import os; exec(os.environ.pop(\"{var}\"))");
            config.args.splice(at..at + 2, ["-c".to_owned(), bootstrap]);
            config.env.insert(var.to_owned(), source.to_owned());
            break;
        }
    }
    config
}

#[derive(serde::Deserialize)]
struct Record {
    path: Vec<String>,
    status: String,
    ms: Option<f64>,
    file: Option<String>,
    line: Option<u32>,
    col: Option<u32>,
    error: Option<String>,
}

/// The records of the IDE's reporters (`recordsParser` of the web version): a result per test, its
/// declaration (`file`, else the path's first element) and its failure text.
#[derive(Default)]
pub struct RecordsParser;

impl crate::testtree::LineParser for RecordsParser {
    fn feed(&mut self, line: &str) -> Vec<crate::testtree::Event> {
        use crate::testtree::{Event, Status};
        let Some(at) = line.find(RECORD_MARK) else { return Vec::new() };
        let Ok(r) = serde_json::from_str::<Record>(&line[at + RECORD_MARK.len()..]) else { return Vec::new() };
        if r.path.is_empty() {
            return Vec::new();
        }
        let status = match r.status.as_str() {
            "passed" => Status::Passed,
            "skipped" => Status::Skipped,
            _ => Status::Failed,
        };
        let mut events = vec![Event::Result { path: r.path.clone(), status, ms: r.ms }];
        let file = r.file.or_else(|| (r.path.len() > 1).then(|| r.path[0].clone()));
        if let (Some(line), Some(file)) = (r.line, file) {
            let target = crate::links::FileTarget { path: file, line: Some(line), col: r.col, by_name: false };
            events.push(Event::Location { path: r.path.clone(), target });
        }
        for text in r.error.iter().flat_map(|e| e.split('\n')) {
            events.push(Event::Output { path: r.path.clone(), line: text.to_owned() });
        }
        events
    }
}

/// Drops the reporters' record lines from a run's console output, which arrives in arbitrary chunks:
/// a partial line that may still become a record waits for the rest.
#[derive(Default)]
pub struct RecordFilter {
    pending: String,
}

impl RecordFilter {
    pub fn filter(&mut self, text: &str) -> String {
        self.pending.push_str(text);
        let mut out = String::new();
        while let Some(end) = self.pending.find('\n') {
            let line: String = self.pending.drain(..=end).collect();
            if !line.contains(RECORD_MARK) {
                out.push_str(&line);
            }
        }
        let partial = self.pending.trim_start_matches('\r');
        if !partial.contains(RECORD_MARK) && !RECORD_MARK.starts_with(partial) {
            out.push_str(&std::mem::take(&mut self.pending));
        }
        out
    }
}

/// The dotted module of a file, as the doctest reporter imports it: `pkg/calc.py` is `pkg.calc`.
fn module_of(file: &str) -> String {
    let stem = file.strip_suffix(".py").unwrap_or(file);
    let stem = stem.strip_suffix("/__init__").or_else(|| (stem == "__init__").then_some("")).unwrap_or(stem);
    stem.replace('/', ".")
}

/// The arguments of a unittest or doctest run that runs only the tests at `failed` (tree paths), or
/// `None` when it is neither. unittest: a `-k` pattern per test in place of the run's own, matching exactly
/// the whole id (`[m*]odule.Class.test`: a pattern without `*` would match any id containing it); a failed
/// class or module fixture runs all of its tests (`module.Class.*`). doctest: `file::Object` per object, the
/// whole file for its module docstring, the run's options kept.
pub fn rerun_args(args: &[String], failed: &[&Vec<String>]) -> Option<Vec<String>> {
    if module_at(args, "unittest").is_some() {
        let mut kept = Vec::new();
        let mut i = 0;
        while i < args.len() {
            if args[i] == "-k" {
                i += 1;
            } else if !args[i].starts_with("-k") {
                kept.push(args[i].clone());
            }
            i += 1;
        }
        let mut ids: Vec<String> = Vec::new();
        for p in failed {
            let id = p.iter().take(3).cloned().collect::<Vec<_>>().join(".");
            let id = match id.chars().next() {
                _ if p.len() < 3 => format!("{id}.*"),
                Some(first) => format!("[{first}*]{}", &id[first.len_utf8()..]),
                None => continue,
            };
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
        kept.extend(ids.into_iter().flat_map(|id| ["-k".to_owned(), id]));
        return Some(kept);
    }
    let at = module_at(args, "doctest")?;
    let is_module = |file: &str, owner: &str| format!(".{}", module_of(file)).ends_with(&format!(".{owner}"));
    let targets: Vec<String> = failed
        .iter()
        .filter_map(|p| {
            let file = p.first()?;
            Some(match p.get(1) {
                Some(owner) if !is_module(file, owner) => format!("{file}::{owner}"),
                _ => file.clone(),
            })
        })
        .collect();
    let rest = &args[at + 2..];
    let options = rest.iter().enumerate().filter(|(i, a)| a.starts_with('-') || (*i > 0 && rest[i - 1] == "-o"));
    let whole: Vec<&String> = targets.iter().filter(|t| !t.contains("::")).collect();
    let mut out: Vec<String> = args[..at + 2].to_vec();
    out.extend(options.map(|(_, a)| a.clone()));
    for t in &targets {
        let covered = t.contains("::") && whole.iter().any(|w| t.split("::").next() == Some(w.as_str()));
        if !covered && !out[at + 2..].contains(t) {
            out.push(t.clone());
        }
    }
    Some(out)
}

// --- The Interpreter field of the Python run form (`interpreterField` of `features/run/pythonTypes.ts`) ---

/// The Interpreter choice that shows the Command field (`uv`, `poetry`, a relative path).
pub const CUSTOM_INTERPRETER: &str = "custom";

fn is_plain_python(command: &str) -> bool {
    matches!(command, "python" | "python3")
}

/// The Interpreter field's value: `""` (Project default), an interpreter's path, or
/// [`CUSTOM_INTERPRETER`]. The command is what runs; `interpreter` only records a choice the command
/// cannot tell, so configurations made before the field open with the choice their command means.
pub fn interpreter_choice(params: &crate::runtypes::Params) -> String {
    let command = params.get("command").map_or("", |c| c.trim());
    let chosen = params.get("interpreter").map_or("", String::as_str);
    if chosen == CUSTOM_INTERPRETER || (!chosen.is_empty() && chosen == command) {
        return chosen.to_owned();
    }
    if command.is_empty() || is_plain_python(command) {
        return String::new();
    }
    if ide_core::host_path::is_absolute_anywhere(command) && ide_sdk::apply::is_python_command(command) {
        command.to_owned()
    } else {
        CUSTOM_INTERPRETER.to_owned()
    }
}

/// `params` after choosing `choice`: Project default runs a plain `python3`, which the host swaps for the
/// project interpreter at launch; an interpreter runs as itself.
pub fn choose_interpreter(choice: &str, params: &crate::runtypes::Params) -> crate::runtypes::Params {
    let mut out = params.clone();
    out.remove("interpreter");
    match choice {
        CUSTOM_INTERPRETER => {
            out.insert("interpreter".into(), CUSTOM_INTERPRETER.into());
        }
        "" => {
            out.insert("command".into(), "python3".into());
        }
        path => {
            out.insert("interpreter".into(), path.into());
            out.insert("command".into(), path.into());
        }
    }
    out
}

/// The Command field shows for the Custom command choice.
pub fn custom_command_visible(params: &crate::runtypes::Params) -> bool {
    interpreter_choice(params) == CUSTOM_INTERPRETER
}

/// The detected interpreters (those removed from the list left out) as (path, label), and the chosen one
/// when detection misses it: by its name if it still runs, else marked as not found. None when the
/// project interpreter is a run target's: a local path would not run there.
pub async fn interpreter_options(
    host: &std::sync::Arc<ide_host::Host>,
    window: &str,
    chosen: &str,
) -> Vec<(String, String)> {
    let python = crate::backend::effective_settings(host, window).languages.python;
    if python.interpreter.trim().starts_with("target:") {
        return Vec::new();
    }
    let key = |p: &str| p.trim_end_matches('/').to_owned();
    let hidden: Vec<String> = python.hidden_interpreters.iter().map(|h| key(h)).collect();
    let sdks = ops::sdk::sdk_detect(host, window, SdkKind::Python).await.unwrap_or_default();
    let mut out: Vec<(String, String)> = Vec::new();
    for sdk in sdks {
        let path = sdk.path.to_path_buf().display().to_string();
        if hidden.contains(&key(&path)) || out.iter().any(|(p, _)| *p == path) {
            continue;
        }
        let label = if sdk.name.is_empty() { path.clone() } else { sdk.name.clone() };
        out.push((path, label));
    }
    if !chosen.is_empty() && chosen != CUSTOM_INTERPRETER && !out.iter().any(|(p, _)| p == chosen) {
        let found = ops::sdk::sdk_python_interpreter(host, window, PathBuf::from(chosen)).await.ok().flatten();
        let label = match found {
            Some(sdk) if !sdk.name.is_empty() => sdk.name,
            Some(_) => chosen.to_owned(),
            None => format!("{chosen} (not found)"),
        };
        out.push((chosen.to_owned(), label));
    }
    // Several interpreters share a name ("Python 3.12"); their paths tell them apart.
    let names: Vec<String> = out.iter().map(|(_, l)| l.clone()).collect();
    for (path, label) in &mut out {
        if names.iter().filter(|n| *n == label).count() > 1 {
            *label = format!("{label}  {}", home_relative(Path::new(path)));
        }
    }
    out
}

// --- Debugger settings (`debugpyLaunch` of `features/debugger/launch.ts`) ---

/// Applies the debugger settings to a debugpy launch: Just My Code (`skipLibraryCode`), attaching to
/// subprocesses and gevent. A Flask server runs without Werkzeug's in-browser debugger (it would catch
/// exceptions first) and, without subprocess attach, without its reloader (whose child process serves
/// the requests); uvicorn likewise drops `--reload`. java-debug takes the Stepping filters, js-debug
/// skips Node's internals and `node_modules` with Do not step into library code. Other adapters are
/// left alone.
pub fn apply_debugger_settings(launch: &mut LaunchConfig, settings: &DebuggerSettings) {
    match launch.adapter.as_str() {
        crate::javadebug::JAVA_ADAPTER => return crate::javadebug::apply_step_filters(launch, &settings.stepping),
        "js-debug" => return skip_library_files(launch, settings.skip_library_code),
        "netcoredbg" => {
            let extra = launch.extra_json.as_deref().and_then(|e| serde_json::from_str(e).ok());
            let mut extra: serde_json::Map<String, serde_json::Value> = extra.unwrap_or_default();
            extra.insert("justMyCode".into(), settings.skip_library_code.into());
            launch.extra_json = Some(serde_json::Value::Object(extra).to_string());
            return;
        }
        "debugpy" => {}
        _ => return,
    }
    let mut extra = match launch.extra_json.as_deref().map(serde_json::from_str::<serde_json::Value>) {
        Some(Ok(serde_json::Value::Object(map))) => map,
        _ => serde_json::Map::new(),
    };
    let attach = settings.python.attach_subprocess;
    extra.insert("justMyCode".into(), settings.skip_library_code.into());
    extra.insert("subProcess".into(), attach.into());
    if settings.python.gevent {
        extra.insert("gevent".into(), true.into());
    }
    let module = extra.get("module").and_then(|m| m.as_str()).unwrap_or_default().to_owned();
    if module == "flask"
        && let Some(run) = launch.args.iter().position(|a| a == "run")
    {
        // Flask takes the last of `--debugger` / `--no-debugger` (`--reload` / `--no-reload`).
        let on = |a: &String| a == "--debugger" || (!attach && a == "--reload");
        let kept: Vec<String> = launch.args.drain(run + 1..).filter(|a| !on(a)).collect();
        launch.args.extend(kept);
        let off = ["--no-debugger"].into_iter().chain((!attach).then_some("--no-reload"));
        let missing: Vec<String> = off.filter(|a| !launch.args.iter().any(|x| x == a)).map(str::to_owned).collect();
        launch.args.splice(run + 1..run + 1, missing);
    } else if module == "uvicorn" && !attach {
        launch.args.retain(|a| a != "--reload");
    }
    launch.extra_json = Some(serde_json::Value::Object(extra).to_string());
}

/// js-debug's `skipFiles` with Node's internals and the installed packages, unless the launch names its own.
fn skip_library_files(launch: &mut LaunchConfig, skip: bool) {
    let mut extra = match launch.extra_json.as_deref().map(serde_json::from_str::<serde_json::Value>) {
        Some(Ok(serde_json::Value::Object(map))) => map,
        _ => serde_json::Map::new(),
    };
    if !skip || extra.contains_key("skipFiles") {
        return;
    }
    extra.insert("skipFiles".into(), serde_json::json!(["<node_internals>/**", "**/node_modules/**"]));
    launch.extra_json = Some(serde_json::Value::Object(extra).to_string());
}

/// The tool to offer when the host reports that the debuggee's interpreter has no debugpy
/// (`DEBUGPY_MISSING`): OpenIDEA's private copy, which works with every interpreter. The tool list
/// can call debugpy found when only the default interpreter has it (a venv still lacks it), so this
/// asks for anything short of the private copy being installed.
pub async fn missing_debugpy(host: &ide_host::Host, window: &str, error: &str) -> Option<ide_tools::ToolInfo> {
    if !error.starts_with(ide_dap::adapter::DEBUGPY_MISSING) {
        return None;
    }
    let list = ops::tools::tools_list(host, window).await.ok()?;
    list.into_iter().find(|t| t.name == ide_dap::adapter::DEBUGPY_TOOL && t.status != ide_tools::ToolStatus::Installed)
}

// --- pytest fixtures (`features/pytest/index.ts`) ---
//
// Go to Declaration on a fixture name (a test's or fixture's parameter, a `usefixtures` /
// `getfixturevalue` string) opens the fixture pytest uses, completion offers the fixtures visible
// there, and Find Usages / Rename on a fixture cover every place that gets it. The host resolves
// them (conftest.py files, plugins, pytest's own fixtures); the language servers know none of it.

/// Text before the caret that may be inside a parameter list or a `usefixtures` / `getfixturevalue` string.
static FIXTURE_SLOT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"\bdef\s+\w+\s*\([^)]*$|\b(?:usefixtures|getfixturevalue)\s*\([^)]*["']\w*$"#).unwrap()
});

/// Text before the caret that may be inside a string argument of a decorator (`@field_validator("`, or its alias).
static PYDANTIC_SLOT: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"@\s*[\w.]+\s*\([^)]*["']\w*$"#).unwrap());

/// Whether a fixture name may go at the end of `before` (the text before the caret).
pub fn maybe_fixture_slot(before: &str) -> bool {
    let mut start = before.len().saturating_sub(2000);
    while !before.is_char_boundary(start) {
        start += 1;
    }
    FIXTURE_SLOT.is_match(&before[start..])
}

/// Whether a pydantic field name may go at the end of `before` (the text before the caret), or be under it.
pub fn maybe_pydantic_slot(before: &str) -> bool {
    let mut start = before.len().saturating_sub(2000);
    while !before.is_char_boundary(start) {
        start += 1;
    }
    PYDANTIC_SLOT.is_match(&before[start..])
}

/// A fixture's file as completion shows it: below `site-packages/` for installed ones, else project-relative.
pub fn fixture_where(path: &Path, root: Option<&Path>) -> String {
    let shown = path.to_string_lossy();
    if let Some(at) = shown.rfind("/site-packages/") {
        return shown[at + "/site-packages/".len()..].to_owned();
    }
    root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path).to_string_lossy().into_owned()
}

/// The fixtures visible at `pos` of the Python document `doc`, nearest first: each name and where it is defined.
pub async fn fixture_completions(
    host: &ide_host::Host,
    window: &str,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
    pydantic: bool,
) -> Vec<(String, String)> {
    let root = host.project(window).ok().map(|p| p.root.clone());
    if !pydantic {
        let at = ops::nav::nav_pytest_fixtures(host, window, doc, pos).await.unwrap_or_default();
        let items = at.completions.unwrap_or_default().into_iter();
        return items.map(|i| (i.name, fixture_where(&i.path, root.as_deref()))).collect();
    }
    // The fields of a pydantic model, in the strings of its `field_validator`s.
    let at = ops::nav::nav_pydantic_fields(host, window, doc, pos).await.unwrap_or_default();
    let items = at.completions.unwrap_or_default().into_iter();
    items.map(|i| (i.name, format!("{} ({})", i.class, fixture_where(&i.path, root.as_deref())))).collect()
}

/// The fixture pytest uses for the name at `pos`: the name's range and the fixture's definition. In the string of a
/// pydantic `field_validator` (`pydantic`): the field's declaration, else the server's answer.
pub async fn fixture_definition(
    host: &ide_host::Host,
    window: &str,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
    pydantic: bool,
) -> Option<(ide_core::Range, ide_core::Location)> {
    if pydantic {
        let reference = ops::nav::nav_pydantic_fields(host, window, doc, pos).await.ok()?.reference?;
        if let Some(found) = reference.definition {
            return Some((reference.range, found));
        }
        let served = ops::lsp::lsp_goto(host, window, doc, pos, ide_lsp::types::GotoKind::Definition).await;
        return Some((reference.range, served.ok()?.into_iter().next()?));
    }
    let reference = ops::nav::nav_pytest_fixtures(host, window, doc, pos).await.ok()?.reference?;
    Some((reference.range, reference.definition?))
}

/// The usages of the symbol at `pos` of a Python document: every place that gets the pytest
/// fixture named there (its definition first when `include_declaration`), else the language
/// server's references.
pub async fn references(
    host: &ide_host::Host,
    window: &str,
    id: ide_core::RequestId,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
    include_declaration: bool,
) -> ide_core::IdeResult<ide_lsp::types::References> {
    match ops::nav::nav_pytest_fixture_usages(host, window, doc, pos, id).await {
        Ok(Some(found)) => {
            let declaration = include_declaration.then_some(found.definition);
            let locations = declaration.into_iter().chain(found.usages).collect();
            return Ok(ide_lsp::types::References { locations, ..Default::default() });
        }
        Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => return Err(e),
        _ => {}
    }
    crate::hints::references(host, window, id, doc, pos, include_declaration).await
}

const KEYWORDS: [&str; 35] = [
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue", "def", "del",
    "elif", "else", "except", "finally", "for", "from", "global", "if", "import", "in", "is", "lambda", "nonlocal",
    "not", "or", "pass", "raise", "return", "try", "while", "with", "yield",
];

/// A name a fixture may be renamed to: an identifier, not a keyword.
pub fn valid_fixture_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !KEYWORDS.contains(&name)
}

/// `own` with the text edits of `other` added, one file edit per path: the fixture rename and the
/// language server's rename of the same function both rename the definition, once.
pub fn merge_edits(mut own: ide_core::WorkspaceEdit, other: ide_core::WorkspaceEdit) -> ide_core::WorkspaceEdit {
    use ide_core::FileEdit;
    for file in other.files {
        let FileEdit::Edit { path, edits, version } = file else { continue };
        let mine = own.files.iter_mut().find_map(|f| match f {
            FileEdit::Edit { path: p, edits, .. } if *p == path => Some(edits),
            _ => None,
        });
        match mine {
            Some(mine) => {
                for e in edits {
                    if !mine.iter().any(|m| m.range == e.range) {
                        mine.push(e);
                    }
                }
            }
            None => own.files.push(FileEdit::Edit { path, edits, version }),
        }
    }
    own.preconditions.extend(other.preconditions);
    own
}

/// What renaming at a place that names a pytest fixture comes to.
pub enum FixtureRename {
    /// The edit to apply, and a note when the function's Python references were left alone.
    Edit(ide_core::WorkspaceEdit, Option<String>),
    /// Why the fixture is not renamed.
    Refused(String),
}

/// The fixture named at `pos` (its definition, a place asking for it, or a read of such a
/// parameter), and whether it may be renamed: `Err` with the reason when not.
pub async fn fixture_rename_target(
    host: &ide_host::Host,
    window: &str,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
) -> Option<Result<ide_core::Range, String>> {
    let target = ops::nav::nav_pytest_fixture_target(host, window, doc, pos).await.ok()??;
    Some(if target.in_project { Ok(target.range) } else { Err("The fixture is defined outside the project".into()) })
}

/// Rename of the fixture at `pos` to `name`: its definition, every place that gets it and the
/// reads of those parameters, plus the language server's rename of the fixture's function when
/// it is named by it. `None` when `pos` names no fixture.
pub async fn rename_fixture(
    host: &ide_host::Host,
    window: &str,
    request: ide_core::RequestId,
    doc: ide_core::DocId,
    pos: ide_core::Pos,
    name: String,
) -> ide_core::IdeResult<Option<FixtureRename>> {
    let Ok(Some(target)) = ops::nav::nav_pytest_fixture_target(host, window, doc, pos).await else { return Ok(None) };
    if !target.in_project {
        return Ok(Some(FixtureRename::Refused("The fixture is defined outside the project".into())));
    }
    if !valid_fixture_name(&name) {
        return Ok(Some(FixtureRename::Refused(format!("'{name}' is not a valid fixture name"))));
    }
    let renamed = ops::nav::nav_pytest_fixture_rename(host, window, doc, pos, name.clone(), request).await?;
    if let Some(clash) = renamed.clash {
        let file = clash.path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
        let line = clash.range.start.line + 1;
        return Ok(Some(FixtureRename::Refused(format!("'{name}' is already used in {file}:{line}"))));
    }
    if !target.function_name {
        return Ok(Some(FixtureRename::Edit(renamed.edit, None)));
    }
    // Python code may import or call the fixture's function: the server renames those.
    let at = target.definition;
    let server = async {
        let opened = ops::doc::doc_open(host, window, at.path.to_path_buf()).await?;
        let server =
            ops::lsp::lsp_rename(host, window, ide_core::RequestId::next(), opened.id, at.range.start, name).await;
        ops::doc::doc_close(host, window, opened.id).await.ok();
        server
    };
    Ok(Some(match server.await {
        Ok(server) => FixtureRename::Edit(merge_edits(renamed.edit, server.edit), None),
        Err(_) => FixtureRename::Edit(
            renamed.edit,
            Some(format!(
                "Python references to the function '{}' were not renamed: no language server answered",
                target.name
            )),
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_interpreter_choice_follows_the_command_and_a_choice_sets_it() {
        let params = |pairs: &[(&str, &str)]| -> crate::runtypes::Params {
            pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        assert_eq!(interpreter_choice(&params(&[("command", "python3")])), "");
        assert_eq!(interpreter_choice(&params(&[])), "");
        let venv = if cfg!(windows) { r"C:\p\.venv\Scripts\python.exe" } else { "/p/.venv/bin/python3.12" };
        assert_eq!(interpreter_choice(&params(&[("command", venv)])), venv);
        assert_eq!(interpreter_choice(&params(&[("command", ".venv/bin/python")])), CUSTOM_INTERPRETER);
        assert_eq!(interpreter_choice(&params(&[("command", "uv")])), CUSTOM_INTERPRETER);
        assert_eq!(interpreter_choice(&params(&[("command", "/opt/py"), ("interpreter", "/opt/py")])), "/opt/py");
        assert_eq!(interpreter_choice(&params(&[("command", "python3"), ("interpreter", "custom")])), "custom");

        let chosen = choose_interpreter("/p/.venv/bin/python", &params(&[("command", "uv"), ("script", "a.py")]));
        assert_eq!(
            chosen,
            params(&[("command", "/p/.venv/bin/python"), ("interpreter", "/p/.venv/bin/python"), ("script", "a.py")])
        );
        let default = choose_interpreter("", &chosen);
        assert_eq!(default, params(&[("command", "python3"), ("script", "a.py")]));
        let custom = choose_interpreter(CUSTOM_INTERPRETER, &default);
        assert!(custom_command_visible(&custom) && !custom_command_visible(&default));
    }

    fn summary(t: &[Target]) -> Vec<(u32, Kind, String)> {
        t.iter().map(|t| (t.row, t.kind, t.path.join("::"))).collect()
    }

    #[test]
    fn pytest_and_unittest_targets_carry_their_classes() {
        let text = "import unittest\n\nclass TestCalc:\n    def test_add(self):\n        pass\n\n    class TestNested:\n        async def test_deep(self):\n            pass\n\n    def helper(self):\n        pass\n\ndef test_top():\n    pass\n\nclass Stock(unittest.TestCase):\n    def test_take(self):\n        pass\n\nclass Helper:\n    def test_not_collected(self):\n        pass\n\nif __name__ == '__main__':\n    unittest.main()\n";
        assert_eq!(
            summary(&targets(text)),
            [
                (2, Kind::Suite, "TestCalc".into()),
                (3, Kind::Test, "TestCalc::test_add".into()),
                (6, Kind::Suite, "TestCalc::TestNested".into()),
                (7, Kind::Test, "TestCalc::TestNested::test_deep".into()),
                (13, Kind::Test, "test_top".into()),
                (16, Kind::Suite, "Stock".into()),
                (17, Kind::Test, "Stock::test_take".into()),
                (24, Kind::Main, "".into()),
            ]
        );
    }

    #[test]
    fn a_test_runs_by_its_node_id_or_unittest_name_from_the_project() {
        let pytest = "class TestX:\n    def test_add(self):\n        pass\n\ndef test_add():\n    pass\n";
        let found = targets(pytest);
        let file = Path::new("/p/tests/test_x.py");
        let method = target_config(&found[1], file, "tests/test_x.py", pytest).unwrap();
        let python = if cfg!(windows) { "python" } else { "python3" };
        assert_eq!((method.kind.as_str(), method.command.as_str()), ("pytest", python));
        assert_eq!(method.args, ["-m", "pytest", "tests/test_x.py::TestX::test_add"]);
        assert_eq!(method.cwd.unwrap().0, Path::new("/p"));
        assert_eq!(method.extras.module.as_deref(), Some("/p/tests"), "the interpreter is looked up from the file");
        assert_eq!(method.debug_adapter.as_deref(), Some("debugpy"));
        assert!(method.is_test && method.detected);
        let class = target_config(&found[0], file, "tests/test_x.py", pytest).unwrap();
        assert_eq!(class.args[2], "tests/test_x.py::TestX");
        let top = target_config(&found[2], file, "tests/test_x.py", pytest).unwrap();
        assert_eq!(top.args[2], "tests/test_x.py::test_add");
        assert_ne!(top.id, method.id);

        let unittest =
            "import unittest\n\nclass StockTest(unittest.TestCase):\n    def test_take(self):\n        pass\n";
        let found = targets(unittest);
        let c = target_config(&found[1], Path::new("/p/tests/test_stock.py"), "tests/test_stock.py", unittest).unwrap();
        assert_eq!(c.kind, "unittest");
        assert_eq!(c.args, ["-m", "unittest", "tests.test_stock.StockTest.test_take"]);
        // A TestCase in a pytest module runs under pytest, which collects it too.
        let mixed = format!("import pytest\n{unittest}");
        let found = targets(&mixed);
        assert_eq!(target_config(&found[1], Path::new("/p/t.py"), "t.py", &mixed).unwrap().kind, "pytest");

        let main = targets("def main():\n    pass\n\nif __name__ == \"__main__\":\n    main()\n");
        let c = target_config(&main[0], Path::new("/p/src/app.py"), "src/app.py", "").unwrap();
        assert_eq!((c.kind.as_str(), c.args[0].as_str(), c.is_test), ("python", "/p/src/app.py", false));
        assert_eq!(c.cwd.unwrap().0, Path::new("/p/src"));
    }

    #[test]
    fn a_unittest_test_outside_the_project_runs_as_a_module_of_its_folder() {
        let unittest =
            "import unittest\n\nclass StockTest(unittest.TestCase):\n    def test_take(self):\n        pass\n";
        let found = targets(unittest);
        let folder = if cfg!(windows) { r"C:\elsewhere\checks" } else { "/elsewhere/checks" };
        let file = Path::new(folder).join("test_stock.py");
        let c = target_config(&found[1], &file, &file.to_string_lossy(), unittest).unwrap();
        assert_eq!(c.args, ["-m", "unittest", "test_stock.StockTest.test_take"]);
        assert_eq!(c.cwd.as_ref().unwrap().0, Path::new(folder));
        let pytest = with_test_runner(c, "pytest");
        let back = with_test_runner(pytest, "unittest");
        assert_eq!(back.args, ["-m", "unittest", "test_stock.StockTest.test_take"]);
    }

    #[test]
    fn a_unittest_class_through_a_project_base_keeps_its_targets() {
        let text = "import unittest\n\nclass Base(unittest.TestCase):\n    pass\n\nclass Orders(Base):\n    def test_total(self):\n        pass\n";
        let found = targets(text);
        assert_eq!(
            summary(&found),
            [
                (2, Kind::Suite, "Base".into()),
                (5, Kind::Suite, "Orders".into()),
                (6, Kind::Test, "Orders::test_total".into())
            ]
        );
        let c = target_config(&found[2], Path::new("/p/test_orders.py"), "test_orders.py", text).unwrap();
        assert_eq!(c.args, ["-m", "unittest", "test_orders.Orders.test_total"]);
    }

    #[test]
    fn a_main_guard_with_a_trailing_comment_is_a_target() {
        let found = targets("if __name__ == \"__main__\":  # pragma: no cover\n    main()\n");
        assert_eq!(summary(&found), [(0, Kind::Main, "".into())]);
        assert!(!is_main_guard("if __name__ == '__main__' or x:"));
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_interpreter_path_is_an_interpreter_choice() {
        let params: crate::runtypes::Params = [("command".to_owned(), r"C:\Python312\python.exe".to_owned())].into();
        assert_eq!(interpreter_choice(&params), r"C:\Python312\python.exe");
    }

    fn pytest_config(command: &str, args: &[&str]) -> RunConfig {
        RunConfig {
            id: "t".into(),
            name: "t".into(),
            kind: "pytest".into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: None,
            env: Default::default(),
            detected: true,
            is_test: true,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    #[test]
    fn pytest_runs_get_v_unless_they_choose_the_verbosity() {
        let args = |c: &str, a: &[&str]| pytest_verbose(pytest_config(c, a)).args;
        assert_eq!(args("pytest", &[]), ["-v"]);
        assert_eq!(args("python3", &["-m", "pytest", "tests"]), ["-m", "pytest", "tests", "-v"]);
        assert_eq!(args("uv", &["run", "pytest", "-x"]), ["run", "pytest", "-x", "-v"]);
        assert_eq!(args(".venv/bin/pytest", &["-q"]), ["-q"]);
        assert_eq!(args("pytest", &["-vv"]), ["-vv"]);
        assert_eq!(args("pytest", &["--verbosity=2"]), ["--verbosity=2"]);
        assert_eq!(args("python3", &["-v", "-m", "pytest"]), ["-v", "-m", "pytest", "-v"], "python's own -v");
        assert_eq!(args("python3", &["-m", "pytest_cov"]), ["-m", "pytest_cov"]);
        assert_eq!(args("pytest", &["t.py", "-q"]), ["t.py", "-q"], "an option after a test file");
        assert_eq!(args("pytest", &["t.py"]), ["t.py", "-v"]);
        assert_eq!(args("python3", &["tools.py", "pytest"]), ["tools.py", "pytest"], "a script's own argument");
    }

    #[test]
    fn a_pytest_class_or_parametrized_test_covers_its_results() {
        let leaf = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let case = leaf(&["t.py", "TestMath", "test_ids", "[x::y]"]);
        assert!(pytest_group_of(&case, &leaf(&["test_ids"])));
        assert!(pytest_group_of(&case, &leaf(&["TestMath"])));
        assert!(pytest_group_of(&case, &leaf(&["TestMath", "test_ids"])));
        assert!(!pytest_group_of(&case, &leaf(&["test_other"])));
        assert!(!pytest_group_of(&case, &case), "the leaf itself is matched by its end");
        assert!(!pytest_group_of(&leaf(&["pkg", "TestSum", "empty"]), &leaf(&["TestSum"])), "pytest only");
    }

    #[test]
    fn the_default_test_runner_decides_how_a_gutter_test_runs() {
        let file = Path::new("/p/tests/test_calc.py");
        let text = "import unittest\n\nclass CalcTest(unittest.TestCase):\n    def test_add(self):\n        pass\n\ndef test_free():\n    pass\n";
        let found = targets(text);
        let config = |name: &str| {
            target_config(found.iter().find(|t| t.name == name).unwrap(), file, "tests/test_calc.py", text).unwrap()
        };
        let auto = config("CalcTest.test_add");
        assert_eq!(with_test_runner(auto.clone(), "auto"), auto);
        let pytest = with_test_runner(auto.clone(), "pytest");
        assert_eq!(
            (pytest.kind.as_str(), pytest.args[2].as_str()),
            ("pytest", "tests/test_calc.py::CalcTest::test_add")
        );
        let back = with_test_runner(pytest, "unittest");
        assert_eq!((back.kind.as_str(), back.args[2].as_str()), ("unittest", "tests.test_calc.CalcTest.test_add"));
        let free = config("test_free");
        assert_eq!(with_test_runner(free.clone(), "unittest"), free, "a function stays with pytest");
        let suite = with_test_runner(config("CalcTest"), "pytest");
        assert_eq!(suite.args[2], "tests/test_calc.py::CalcTest");
    }

    #[test]
    fn a_gutter_target_covers_the_results_of_its_own_file_only() {
        let leaf = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let target = leaf(&["TestAPI", "test_fetch"]);
        let private = leaf(&["tests/test_private.py", "TestAPI", "test_fetch", "[bad]"]);
        assert!(!result_of_target(&private, "tests/test_public.py", &target));
        assert!(result_of_target(&private, "tests/test_private.py", &target));
        assert!(result_of_target(&private, "tests/test_private.py", &leaf(&["TestAPI"])));
        assert!(!result_of_target(&private, "tests/test_private.py", &leaf(&["test_fetch"])));
        let from_tests = leaf(&["test_public.py", "TestAPI", "test_fetch"]);
        assert!(result_of_target(&from_tests, "tests/test_public.py", &target), "a run from the tests folder");
        let record = leaf(&["tests.test_public", "TestAPI", "test_fetch"]);
        assert!(result_of_target(&record, "tests/test_public.py", &target));
        assert!(!result_of_target(&record, "tests/test_private.py", &target));
        assert!(result_of_target(&leaf(&["test_public", "TestAPI", "test_fetch"]), "tests/test_public.py", &target));
    }

    #[test]
    fn unittest_and_doctest_runs_go_through_the_reporters() {
        let c = with_reporter(pytest_config("python3", &["-m", "unittest", "discover", "-s", "tests"]));
        assert_eq!(c.args[0], "-c");
        assert!(c.args[1].contains(UNITTEST_VAR) && c.env[UNITTEST_VAR].contains(RECORD_MARK));
        assert_eq!(&c.args[2..], ["discover", "-s", "tests"]);
        assert!(reports_records(&c), "recognised after the replacement too");
        assert_eq!(with_reporter(c.clone()), c);
        let d = with_reporter(pytest_config("python3", &["-m", "doctest", "-v", "calc.py"]));
        assert!(d.args[1].contains(DOCTEST_VAR) && d.env.contains_key(DOCTEST_VAR));
        assert!(!reports_records(&pytest_config("python3", &["-m", "pytest"])));
    }

    #[test]
    fn a_listed_configuration_keeps_its_interpreter_path() {
        let mut saved = pytest_config("/opt/b/bin/python", &["app.py"]);
        saved.detected = true;
        assert!(names_an_interpreter(&saved));
        saved.command = "python3".into();
        assert!(!names_an_interpreter(&saved));
    }

    #[tokio::test]
    async fn a_member_configuration_keeps_its_interpreter_after_applying_the_project_one() {
        let dir = tempfile::tempdir().unwrap();
        let host = std::sync::Arc::new(ide_host::Host::new(ide_host::HostConfig {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
            local_data_dir: dir.path().join("data"),
            languages: std::sync::Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Default::default(),
            sink_for: Box::new(|_| std::sync::Arc::new(ide_core::NullSink)),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        let mut saved = pytest_config("/opt/b/bin/python", &["app.py"]);
        saved.detected = true;
        assert_eq!(with_project_interpreter(&host, "w", saved.clone()).await, saved);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelling_find_usages_cancels_its_fixture_scan() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap().join("proj");
        std::fs::create_dir_all(root.join("tests")).unwrap();
        let conftest = "import pytest\n\n\n@pytest.fixture\ndef tasks():\n    return []\n";
        std::fs::write(root.join("tests/conftest.py"), conftest).unwrap();
        std::fs::write(root.join("tests/test_a.py"), "def test_a(tasks):\n    assert tasks == []\n").unwrap();
        let host = std::sync::Arc::new(ide_host::Host::new(ide_host::HostConfig {
            config_dir: dir.path().join("config"),
            data_dir: dir.path().join("data"),
            local_data_dir: dir.path().join("data"),
            languages: std::sync::Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Default::default(),
            sink_for: Box::new(|_| std::sync::Arc::new(ide_core::NullSink)),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        host.trust.decide(&root, true, false).unwrap();
        ops::project::open(&host, "w", &root).await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while !ops::nav::index_status(&host, "w").is_ok_and(|s| !s.indexing && s.files > 0) {
            assert!(std::time::Instant::now() < deadline, "indexing timed out");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let doc = ops::doc::doc_open(&host, "w", root.join("tests/conftest.py")).await.unwrap().id;
        let at = ide_core::Pos { line: 4, col: 4 };
        let found = references(&host, "w", ide_core::RequestId::next(), doc, at, true).await.unwrap();
        assert_eq!(found.locations.len(), 2, "the definition and test_a's parameter");
        let id = ide_core::RequestId::next();
        host.cancel_request(id);
        let cancelled = references(&host, "w", id, doc, at, true).await;
        assert!(cancelled.is_err_and(|e| e.kind == ide_core::error::ErrorKind::Cancelled), "the scan stops");
    }

    #[test]
    fn a_script_s_own_module_options_are_not_rewritten() {
        let script = pytest_config("python3", &["tools.py", "-m", "unittest"]);
        assert!(!reports_records(&script));
        assert_eq!(with_reporter(script.clone()), script);
    }

    #[test]
    fn the_doctest_reporter_runs_text_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("README.txt"), ">>> 1 + 1\n2\n").unwrap();
        let out = std::process::Command::new("python3")
            .args(["-c", DOCTEST_REPORTER, "README.txt"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(out.contains(r#""path": ["README.txt", "README.txt", "1 + 1"], "status": "passed""#), "{out}");
        assert!(out.contains("1 examples, 0 failed"), "{out}");
    }

    #[test]
    fn records_fill_the_tree_and_leave_the_console() {
        use crate::testtree::{Event, LineParser, Status};
        let mut p = RecordsParser;
        let line = format!(
            r#"{RECORD_MARK}{{"path":["tests.test_a","ATest","test_x"],"status":"failed","ms":1.5,"file":"tests/test_a.py","line":7,"error":"Traceback\nAssertionError"}}"#
        );
        let events = p.feed(&line);
        assert!(matches!(&events[0], Event::Result { status: Status::Failed, ms: Some(_), .. }));
        assert!(
            matches!(&events[1], Event::Location { target, .. } if target.path == "tests/test_a.py" && target.line == Some(7))
        );
        assert_eq!(events.len(), 4);
        assert!(p.feed("Ran 1 test in 0.001s").is_empty());

        let mut f = RecordFilter::default();
        let mut out = f.filter("start\n@@open");
        out += &f.filter("idea:test@@{\"path\":[\"a\"]}\nRan 1 te");
        out += &f.filter("st\n");
        assert_eq!(out, "start\nRan 1 test\n");
    }

    #[test]
    fn reruns_select_the_failed_unittest_ids_and_doctest_objects() {
        let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let failed = [
            args(&["tests.test_a", "ATest", "test_x"]),
            args(&["tests.test_a", "ATest", "test_x", "(i=1)"]),
            args(&["tests.test_b"]),
        ];
        let failed: Vec<&Vec<String>> = failed.iter().collect();
        let rerun = rerun_args(&args(&["-m", "unittest", "discover", "-k", "old"]), &failed).unwrap();
        assert_eq!(
            rerun,
            args(&["-m", "unittest", "discover", "-k", "[t*]ests.test_a.ATest.test_x", "-k", "tests.test_b.*"])
        );

        let docs = [
            args(&["shop/money.py", "Money.add", "1"]),
            args(&["shop/money.py", "money", "1"]),
            args(&["calc.py", "double", "1"]),
        ];
        let docs: Vec<&Vec<String>> = docs.iter().collect();
        let rerun =
            rerun_args(&args(&["-m", "doctest", "-o", "ELLIPSIS", "-v", "shop/money.py", "calc.py"]), &docs).unwrap();
        assert_eq!(rerun, args(&["-m", "doctest", "-o", "ELLIPSIS", "-v", "shop/money.py", "calc.py::double"]));
        assert_eq!(rerun_args(&args(&["-m", "pytest"]), &docs), None);
    }

    #[test]
    fn a_unittest_rerun_runs_only_the_failed_ids() {
        let dir = tempfile::tempdir().unwrap();
        let case =
            "import unittest\n\nclass C(unittest.TestCase):\n    def test_x(self):\n        print('ran', __name__)\n";
        std::fs::write(dir.path().join("test_api.py"), case).unwrap();
        std::fs::write(dir.path().join("test_other_test_api.py"), case).unwrap();
        let failed = ["test_api".to_owned(), "C".to_owned(), "test_x".to_owned()];
        let args = rerun_args(&["-m".to_owned(), "unittest".to_owned()], &[&failed.to_vec()]).unwrap();
        let out = std::process::Command::new("python3").args(&args).current_dir(dir.path()).output().unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(out.lines().any(|l| l == "ran test_api") && !out.contains("test_other_test_api"), "{args:?}: {out}");
    }

    fn debugpy(module: Option<&str>, args: &[&str]) -> LaunchConfig {
        let extra = module.map_or(serde_json::json!({"justMyCode": true}), |m| serde_json::json!({"module": m}));
        LaunchConfig {
            name: "app".into(),
            adapter: "debugpy".into(),
            request: "launch".into(),
            program: None,
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: None,
            env: Default::default(),
            extra_json: Some(extra.to_string()),
        }
    }

    fn extra(l: &LaunchConfig) -> serde_json::Value {
        serde_json::from_str(l.extra_json.as_deref().unwrap()).unwrap()
    }

    #[test]
    fn debugger_settings_reach_a_debugpy_launch() {
        let mut settings = DebuggerSettings::default();
        let mut l = debugpy(None, &[]);
        apply_debugger_settings(&mut l, &settings);
        assert_eq!((extra(&l)["justMyCode"].clone(), extra(&l)["subProcess"].clone()), (true.into(), true.into()));
        assert!(extra(&l).get("gevent").is_none());

        settings.skip_library_code = false;
        settings.python.attach_subprocess = false;
        settings.python.gevent = true;
        let mut l = debugpy(None, &[]);
        apply_debugger_settings(&mut l, &settings);
        let e = extra(&l);
        assert_eq!(
            (e["justMyCode"].clone(), e["subProcess"].clone(), e["gevent"].clone()),
            (false.into(), false.into(), true.into())
        );

        let mut flask = debugpy(Some("flask"), &["--app", "app", "run", "--port", "5001"]);
        apply_debugger_settings(&mut flask, &settings);
        assert_eq!(flask.args, ["--app", "app", "run", "--no-debugger", "--no-reload", "--port", "5001"]);
        let mut uvicorn = debugpy(Some("uvicorn"), &["main:app", "--reload"]);
        apply_debugger_settings(&mut uvicorn, &settings);
        assert_eq!(uvicorn.args, ["main:app"]);

        let mut flask = debugpy(Some("flask"), &["run", "--reload", "--debugger", "--port", "5001"]);
        apply_debugger_settings(&mut flask, &settings);
        assert_eq!(flask.args, ["run", "--no-debugger", "--no-reload", "--port", "5001"], "the IDE's choice wins");

        settings.python.attach_subprocess = true;
        let mut flask = debugpy(Some("flask"), &["run", "--reload", "--debugger"]);
        apply_debugger_settings(&mut flask, &settings);
        assert_eq!(flask.args, ["run", "--no-debugger", "--reload"]);
        let mut flask = debugpy(Some("flask"), &["run", "--no-debugger"]);
        apply_debugger_settings(&mut flask, &settings);
        assert_eq!(flask.args, ["run", "--no-debugger"], "the reloader stays and no flag is doubled");
        let mut uvicorn = debugpy(Some("uvicorn"), &["main:app", "--reload"]);
        apply_debugger_settings(&mut uvicorn, &settings);
        assert_eq!(uvicorn.args, ["main:app", "--reload"]);

        let mut other = LaunchConfig { adapter: "delve".into(), extra_json: None, ..debugpy(None, &[]) };
        apply_debugger_settings(&mut other, &settings);
        assert_eq!(other.extra_json, None);
    }

    fn sdk(path: &str, name: &str, source: &str) -> Sdk {
        Sdk {
            path: PathBuf::from(path).into(),
            name: name.into(),
            version: None,
            source: source.into(),
            home: None,
            extra: None,
        }
    }

    #[test]
    fn python_paths_and_markers() {
        for p in ["a/b.py", "x.pyi", "w.pyw", "pyproject.toml", "requirements-dev.txt", "sub/uv.lock"] {
            assert!(is_python_path(Path::new(p)), "{p}");
        }
        for p in ["a.rs", "requirements.md", "notes.txt", "pyproject.toml.bak"] {
            assert!(!is_python_path(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn the_label_names_the_effective_interpreter_or_says_why_there_is_none() {
        let mut s = Status {
            root: "/p".into(),
            visible: true,
            python: Some("/p/.venv/bin/python".into()),
            sdks: vec![
                sdk("/p/.venv/bin/python", "Python 3.12 (.venv)", "venv"),
                sdk("/usr/bin/python3", "Python 3.12", "system"),
            ],
            ..Default::default()
        };
        assert_eq!(s.label(&[]), "Python 3.12 (.venv)");
        assert!(!s.warns());
        s.python = None;
        assert_eq!(s.label(&[]), "No interpreter");
        assert!(s.warns());
        let banner = |s: &Status, path: &str| missing_interpreter(s, Path::new("/p"), Path::new(path));
        assert_eq!(banner(&s, "/p/src/a.py"), Some("No Python interpreter configured for the project"));
        assert_eq!((banner(&s, "/p/README.md"), banner(&s, "/q/a.py")), (None, None));
        s.configured = "/gone/bin/python".into();
        s.missing = true;
        assert!(s.invalid());
        assert_eq!(s.label(&[]), "Invalid interpreter");
        assert_eq!(banner(&s, "/p/a.pyi"), Some("Invalid Python interpreter selected for the project"));
        s.configured = "target:web".into();
        assert!(!s.invalid() && !s.warns() && banner(&s, "/p/a.py").is_none());
        assert_eq!(s.label(&[]), "Python (web)");
        assert!(!Status { visible: false, ..Default::default() }.shown());
        assert!(Status { configured: "x".into(), ..Default::default() }.shown());
    }

    #[cfg(unix)]
    #[test]
    fn a_virtualenv_is_not_the_interpreter_it_links_to() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("base/bin/python3");
        let venv = dir.path().join("venv/bin/python");
        std::fs::create_dir_all(base.parent().unwrap()).unwrap();
        std::fs::create_dir_all(venv.parent().unwrap()).unwrap();
        std::fs::write(&base, "").unwrap();
        std::fs::write(dir.path().join("venv/pyvenv.cfg"), "").unwrap();
        std::os::unix::fs::symlink(&base, &venv).unwrap();
        let s = Status {
            visible: true,
            python: Some(venv.clone()),
            sdks: vec![
                sdk(base.to_str().unwrap(), "Python 3.12", "system"),
                sdk(venv.to_str().unwrap(), "Python 3.12 (venv)", "venv"),
            ],
            ..Default::default()
        };
        assert_eq!(s.choices(&[]).len(), 2);
        assert_eq!(s.choices(&[base.to_string_lossy().into_owned()]).len(), 1);
        let choices = s.choices(&[]);
        assert!(s.is_current(&choices[1]) && !s.is_current(&choices[0]));
    }

    #[test]
    fn choices_are_unique_without_hidden_ones_and_keep_an_undetected_current_one() {
        let s = Status {
            root: "/p".into(),
            visible: true,
            python: Some("/opt/py/bin/python".into()),
            sdks: vec![
                sdk("/usr/bin/python3", "Python 3.12", "system"),
                sdk("/usr/bin/python3", "Python 3.12", "system"),
                sdk("/usr/local/bin/python3", "Python 3.12", "system"),
                sdk("/usr/bin/python3.11", "Python 3.11", "system"),
            ],
            ..Default::default()
        };
        let choices = s.choices(&["/usr/bin/python3.11".into()]);
        let paths: Vec<_> = choices.iter().map(|c| c.path.to_string_lossy().into_owned()).collect();
        assert_eq!(paths, ["/usr/bin/python3", "/usr/local/bin/python3", "/opt/py/bin/python"]);
        assert!(choices[0].detail.is_some() && choices[1].detail.is_some(), "equal names show their paths");
        assert!(choices[2].detail.is_none());
        assert!(s.is_current(&choices[2]));
        assert_eq!(s.label(&[]), "/opt/py/bin/python");
    }

    #[test]
    fn a_project_interpreter_is_stored_relative_to_the_project() {
        assert_eq!(setting_value(Path::new("/p"), Path::new("/p/.venv/bin/python")), ".venv/bin/python");
        assert_eq!(setting_value(Path::new("/p"), Path::new("/usr/bin/python3")), "/usr/bin/python3");
    }

    #[test]
    fn fixture_slots_names_and_places() {
        assert!(maybe_fixture_slot("@x\ndef test_a(tmp, "));
        assert!(maybe_fixture_slot("request.getfixturevalue(\"ta"));
        assert!(maybe_fixture_slot("@pytest.mark.usefixtures(\"a\", '"));
        assert!(!maybe_fixture_slot("def test_a(tmp):\n    x = ("));
        assert!(!maybe_fixture_slot("print(\"ta"));
        assert_eq!(
            fixture_where(Path::new("/p/.venv/lib/python3.13/site-packages/_pytest/tmpdir.py"), None),
            "_pytest/tmpdir.py"
        );
        assert_eq!(fixture_where(Path::new("/p/tests/conftest.py"), Some(Path::new("/p"))), "tests/conftest.py");
        assert!(valid_fixture_name("task_list") && valid_fixture_name("_x1"));
        assert!(
            !valid_fixture_name("1x")
                && !valid_fixture_name("lambda")
                && !valid_fixture_name("a-b")
                && !valid_fixture_name("")
        );
    }

    #[test]
    fn the_server_rename_adds_only_the_edits_the_fixture_rename_lacks() {
        use ide_core::{FileEdit, Pos, Range, TextEdit, WorkspaceEdit};
        let edit =
            |line: u32| TextEdit { range: Range::new(Pos::new(line, 4), Pos::new(line, 9)), new_text: "b".into() };
        let file = |path: &str, lines: &[u32]| FileEdit::Edit {
            path: PathBuf::from(path).into(),
            edits: lines.iter().map(|l| edit(*l)).collect(),
            version: None,
        };
        let own = WorkspaceEdit { files: vec![file("/p/conftest.py", &[6, 11])], preconditions: Vec::new() };
        let server = WorkspaceEdit {
            files: vec![file("/p/conftest.py", &[6]), file("/p/helpers.py", &[2])],
            preconditions: Vec::new(),
        };
        let merged = merge_edits(own, server);
        assert_eq!(merged.files, vec![file("/p/conftest.py", &[6, 11]), file("/p/helpers.py", &[2])]);
    }
}
