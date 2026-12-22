//! The Python Packages tool window (`features/python-packages` of the web version, PyCharm's Python
//! Packages): the packages of the interpreter the active file runs on, with their newer releases, a
//! PyPI project looked up by name or found in PyPI's name list, and install / upgrade / uninstall
//! through pip (or `uv pip --python`, `conda install`), as the host's `sdk_python_pip` does it.

use crate::backend::{Backend, BackendEvent};
use crate::editor::EditorArea;
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::theme::{self, metrics};
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, RequestId};
use ide_host::ops::{self, Channel};
use ide_sdk::python::PythonPackage;
use ide_workspace::dependencies::pypi::PypiPackage;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(python, [ShowPythonPackages]);

/// PyPI matches listed; the host sends one more, to tell when there are others.
pub const SHOWN_NAMES: usize = 50;
/// Versions offered beside the installed one: the newest releases.
const SHOWN_VERSIONS: usize = 12;
const LOG_LINES: usize = 400;

/// How pip and PyPI compare names (PEP 503).
pub fn normalize(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut dash = false;
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            dash = true;
            continue;
        }
        if dash && !out.is_empty() {
            out.push('-');
        }
        dash = false;
        out.extend(c.to_lowercase());
    }
    if dash {
        out.push('-');
    }
    out
}

/// Whether `text` can be a distribution name, so it is worth asking PyPI for.
pub fn is_package_name(text: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric();
    text.len() <= 128
        && text.chars().next().is_some_and(ok)
        && text.chars().last().is_some_and(ok)
        && text.chars().all(|c| ok(c) || matches!(c, '.' | '_' | '-'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Installed { name: String, version: String, latest: Option<String> },
    Pypi { name: String, latest: Option<String> },
}

impl Row {
    pub fn name(&self) -> &str {
        match self {
            Row::Installed { name, .. } | Row::Pypi { name, .. } => name,
        }
    }
}

/// What the context menu of a row runs: an installed package upgrades (when a newer release is known) and
/// uninstalls, a PyPI project installs.
fn row_ops(row: &Row) -> Vec<(Op, String)> {
    match row {
        Row::Installed { latest, .. } => {
            let upgrade =
                latest.as_ref().map(|l| (Op::Upgrade, crate::locale::message("Upgrade to {version}", "version", l)));
            upgrade.into_iter().chain([(Op::Uninstall, crate::locale::text("Uninstall").to_string())]).collect()
        }
        Row::Pypi { .. } => vec![(Op::Install, crate::locale::text("Install").to_string())],
    }
}

/// The installed packages matching `query`, then the PyPI projects that are not installed: `found`,
/// the project the query names exactly, and `names`, the search results. `newer` maps a package to
/// its newer release.
pub fn list_rows(
    installed: &[PythonPackage],
    newer: Option<&HashMap<String, String>>,
    found: Option<&PypiPackage>,
    names: &[String],
    query: &str,
) -> (Vec<Row>, Vec<Row>) {
    // `typing-extensions` finds `typing_extensions`, as pip would.
    let q = normalize(query.trim());
    let mine: Vec<Row> = installed
        .iter()
        .filter(|p| q.is_empty() || normalize(&p.name).contains(&q))
        .map(|p| Row::Installed {
            name: p.name.clone(),
            version: p.version.clone(),
            latest: newer.and_then(|n| n.get(&p.name)).filter(|l| **l != p.version).cloned(),
        })
        .collect();
    let mut listed: std::collections::HashSet<String> = installed.iter().map(|p| normalize(&p.name)).collect();
    let mut pypi = Vec::new();
    let found = found.map(|f| (f.name.clone(), Some(f.latest.clone()).filter(|l| !l.is_empty())));
    for (name, latest) in found.into_iter().chain(names.iter().map(|n| (n.clone(), None))) {
        if listed.insert(normalize(&name)) {
            pypi.push(Row::Pypi { name, latest });
        }
    }
    (mine, pypi)
}

/// `name==version`, or the bare name for the newest release.
pub fn requirement_of(name: &str, version: Option<&str>) -> String {
    version.map_or_else(|| name.to_owned(), |v| format!("{name}=={v}"))
}

/// What pip installs for a repository URL: `git+https://…` and other `vcs+` forms as they are, a plain
/// `https://`, `ssh://` or `git://` URL and scp-like `git@host:path` as Git.
pub fn vcs_requirement(url: &str) -> String {
    let text = url.trim();
    let lower = text.to_ascii_lowercase();
    if ["http://", "https://", "ssh://", "git://"].iter().any(|s| lower.starts_with(s)) {
        return format!("git+{text}");
    }
    if let Some((user_host, path)) = text.split_once(':')
        && !path.starts_with("//")
        && !path.is_empty()
        && let Some((user, host)) = user_host.split_once('@')
        && !user.is_empty()
        && !host.is_empty()
        && user_host.chars().all(|c| c.is_alphanumeric() || matches!(c, '@' | '.' | '-' | '_'))
    {
        return format!("git+ssh://{user_host}/{path}");
    }
    text.to_owned()
}

/// Whether `url` (after [`vcs_requirement`]) is a version control URL pip can install, bare
/// (`git+https://…`, `bzr+lp:project`) or as a direct reference (`name @ git+https://…`).
pub fn is_vcs_url(url: &str) -> bool {
    static RE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)^([A-Za-z0-9][\w.-]*(\[[^\]]*\])?\s*@\s*)?((git|hg|svn|bzr)\+[a-z]+://|bzr\+lp:)\S+$")
            .unwrap()
    });
    RE.is_match(url)
}

/// A wheel or source archive, which pip can install but not in editable mode.
pub fn is_archive(path: &Path) -> bool {
    let name = path.to_string_lossy().to_ascii_lowercase();
    [".whl", ".zip", ".tar.gz", ".tgz", ".tar.bz2", ".tar.xz"].iter().any(|e| name.ends_with(e))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    Install,
    Upgrade,
    Uninstall,
}

pub struct Job {
    pub op: Op,
    pub target: String,
    request: RequestId,
}

/// A PyPI lookup: its answer (`None` when PyPI has no such project), or why it failed.
enum Lookup {
    Asking,
    Found(Option<PypiPackage>),
    Failed(String),
}

pub struct PackagesPanel {
    backend: Backend,
    editors: Entity<EditorArea>,
    overlay: Entity<Overlay>,
    workspace: WeakEntity<crate::workspace::Workspace>,
    pub query: Entity<InputState>,
    /// The folder of the active file, which picks the interpreter as runs do.
    near: Option<PathBuf>,
    /// The interpreter resolved; `python` is `None` when there is none.
    resolved: bool,
    pub python: Option<PathBuf>,
    /// A run target's interpreter: its snapshot's packages, read-only.
    pub container: bool,
    pub packages: Option<Vec<PythonPackage>>,
    pub error: Option<String>,
    loading: bool,
    /// Newer releases by package name; `None` until checked, or when the check failed.
    newer: Option<HashMap<String, String>>,
    checking: bool,
    check_failed: bool,
    /// A package index other than PyPI for this interpreter: `Some(None)` is PyPI, `None` unknown.
    custom_index: Option<Option<String>>,
    /// With another index, names go to PyPI only when asked: the name asked for.
    asked: Option<String>,
    /// PyPI projects looked up this session, by normalised name.
    pypi: HashMap<String, Lookup>,
    /// PyPI names containing the query: (query, names, failed).
    names: Option<(String, Vec<String>, bool)>,
    names_downloading: bool,
    /// The selected package, by normalised name, so it stays selected when installing moves it.
    pub selected: Option<String>,
    /// An installed package whose PyPI details were asked for (its name may be a private one).
    details_of: Option<String>,
    /// The version chosen for the selected package; `None`: the preset.
    pub choice: Option<String>,
    pub job: Option<Job>,
    /// The context menu of a row, and where it opened.
    menu: Option<(Point<Pixels>, Row)>,
    pub log: Vec<String>,
    pub job_error: Option<String>,
    generation: u64,
    started: bool,
    search: Option<Task<()>>,
    details: Option<Task<()>>,
    lines: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl PackagesPanel {
    pub fn new(
        backend: Backend,
        editors: Entity<EditorArea>,
        overlay: Entity<Overlay>,
        workspace: WeakEntity<crate::workspace::Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx
            .new(|cx| InputState::new(window, cx).placeholder("Search installed packages or type a PyPI package name"));
        let subscriptions = vec![
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.query_changed(cx);
                }
            }),
            cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
                BackendEvent::Ide(IdeEvent::SettingsChanged { key })
                    if key.is_empty() || key == "settings.toml" || key.starts_with("languages.python") =>
                {
                    this.reload(cx)
                }
                BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => this.reload(cx),
                _ => {}
            }),
            cx.observe(&editors, |this, editors, cx| {
                let near = Self::folder(&editors, cx);
                if this.started && near != this.near {
                    this.near = near;
                    this.resolve(cx);
                }
            }),
        ];
        Self {
            backend,
            editors,
            overlay,
            workspace,
            query,
            near: None,
            resolved: false,
            python: None,
            container: false,
            packages: None,
            error: None,
            loading: false,
            newer: None,
            checking: false,
            check_failed: false,
            custom_index: None,
            asked: None,
            pypi: HashMap::new(),
            names: None,
            names_downloading: false,
            selected: None,
            details_of: None,
            choice: None,
            job: None,
            menu: None,
            log: Vec::new(),
            job_error: None,
            generation: 0,
            started: false,
            search: None,
            details: None,
            lines: None,
            _subscriptions: subscriptions,
        }
    }

    fn folder(editors: &Entity<EditorArea>, cx: &App) -> Option<PathBuf> {
        editors.read(cx).active().and_then(|v| v.read(cx).path.parent().map(Path::to_path_buf))
    }

    /// Whether the list or the interpreter is still being worked out.
    pub fn loading(&self) -> bool {
        !self.resolved || self.loading
    }

    pub fn checking(&self) -> bool {
        self.checking
    }

    fn setting(&self) -> String {
        let settings = ops::project::settings_get(&self.backend.host, &self.backend.window);
        settings.languages.python.interpreter.clone()
    }

    /// Resolves the interpreter again and lists its packages.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.started {
            self.resolve(cx);
        }
    }

    fn resolve(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.resolved = false;
        // pip.conf or the environment may have changed: decide again before any name goes to the index.
        self.custom_index = None;
        self.container = self.setting().trim().starts_with("target:");
        cx.notify();
        if self.container {
            let task =
                self.backend.call_trusted(cx, |host, w| async move { ops::sdk::sdk_container_python(&host, &w).await });
            cx.spawn(async move |this, cx| {
                let found = task.await;
                this.update(cx, |this, cx| {
                    if this.generation != generation {
                        return;
                    }
                    this.resolved = true;
                    this.python = None;
                    this.newer = None;
                    match found {
                        Ok(info) => {
                            this.loading = info.as_ref().is_some_and(|i| i.updating);
                            let packages = info.map(|i| i.packages).unwrap_or_default();
                            (this.packages, this.error) = (Some(packages), None);
                        }
                        Err(e) => (this.packages, this.error) = (None, Some(e.message)),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        }
        let near = self.near.clone();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::sdk::sdk_python_effective(&host, &w, near).await });
        cx.spawn(async move |this, cx| {
            let python = task.await.ok().flatten().map(|p| p.to_path_buf());
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.resolved = true;
                let changed = this.python != python;
                this.python = python;
                if changed {
                    (this.packages, this.newer) = (None, None);
                    this.selected = None;
                }
                this.index(cx);
                this.list(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Lists the interpreter's packages, then asks the package index which have newer releases.
    fn list(&mut self, cx: &mut Context<Self>) {
        let Some(python) = self.python.clone() else {
            cx.notify();
            return;
        };
        let generation = self.generation;
        (self.loading, self.checking, self.check_failed) = (true, false, false);
        cx.notify();
        let p = python.clone();
        let listed = self.backend.call_trusted(cx, move |host, w| async move {
            ops::sdk::sdk_python_packages(&host, &w, p, false, RequestId::next()).await
        });
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            let listed = listed.await;
            let ok = listed.is_ok();
            let go = this
                .update(cx, |this, cx| {
                    if this.generation != generation {
                        return false;
                    }
                    this.loading = false;
                    match listed {
                        Ok(packages) => (this.packages, this.error) = (Some(packages), None),
                        Err(e) => (this.packages, this.error) = (None, Some(e.message)),
                    }
                    this.checking = ok;
                    cx.notify();
                    ok
                })
                .unwrap_or(false);
            if !go {
                return;
            }
            // The list shows first: this asks the package index, which can take a while.
            let outdated = cx.update(|cx| {
                backend.call_trusted(cx, move |host, w| async move {
                    ops::sdk::sdk_python_packages(&host, &w, python, true, RequestId::next()).await
                })
            });
            let outdated = outdated.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.checking = false;
                match outdated {
                    Ok(list) => {
                        this.newer =
                            Some(list.into_iter().map(|p| (p.name, p.latest_version.unwrap_or(p.version))).collect())
                    }
                    Err(_) => this.check_failed = true,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether installing uses a package index other than PyPI.
    fn index(&mut self, cx: &mut Context<Self>) {
        let Some(python) = self.python.clone() else { return };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::sdk::sdk_python_package_index(&host, &w, python, RequestId::next()).await
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            // Unknown counts as custom: names stay on this machine.
            let index = task.await.unwrap_or_else(|_| Some(String::new()));
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.custom_index = Some(index);
                    this.query_changed(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn query_text(&self, cx: &App) -> String {
        self.query.read(cx).value().trim().to_owned()
    }

    /// Names go to pypi.org on their own only when installing uses PyPI too.
    fn may_ask_pypi(&self, name: &str) -> bool {
        !self.container && (self.custom_index == Some(None) || self.asked.as_deref() == Some(name))
    }

    fn query_changed(&mut self, cx: &mut Context<Self>) {
        let name = self.query_text(cx);
        cx.notify();
        if !self.may_ask_pypi(&name) {
            self.search = None;
            return;
        }
        let exact = is_package_name(&name) && !self.pypi.contains_key(&normalize(&name));
        let search = name.len() >= 2 && self.names.as_ref().is_none_or(|(q, ..)| *q != name);
        if !exact && !search {
            return;
        }
        self.search = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            if exact {
                this.update(cx, |this, cx| this.lookup(name.clone(), cx)).ok();
            }
            if search {
                this.update(cx, |this, _| this.names_downloading = this.names.is_none()).ok();
                let ask = this.update(cx, |this, cx| {
                    let query = name.clone();
                    this.backend.call_trusted(cx, move |host, w| async move {
                        ops::dependencies::pypi_search(&host, &w, query, RequestId::next()).await
                    })
                });
                let Ok(ask) = ask else { return };
                let found = ask.await;
                this.update(cx, |this, cx| {
                    this.names_downloading = false;
                    this.names = Some(match found {
                        Ok(names) => (name.clone(), names, false),
                        Err(_) => (name.clone(), Vec::new(), true),
                    });
                    cx.notify();
                })
                .ok();
            }
        }));
    }

    /// Asks PyPI for the project `name`, once per session.
    fn lookup(&mut self, name: String, cx: &mut Context<Self>) {
        let key = normalize(&name);
        if matches!(self.pypi.get(&key), Some(Lookup::Asking | Lookup::Found(_))) {
            return;
        }
        self.pypi.insert(key.clone(), Lookup::Asking);
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::dependencies::pypi_package(&host, &w, name, RequestId::next()).await
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                let answer = match found {
                    Ok(found) => Lookup::Found(found),
                    Err(e) => Lookup::Failed(e.message),
                };
                this.pypi.insert(key, answer);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The PyPI project the query names, when looked up.
    fn found(&self, name: &str) -> Option<&PypiPackage> {
        match self.pypi.get(&normalize(name)) {
            Some(Lookup::Found(Some(found))) => Some(found),
            _ => None,
        }
    }

    /// The rows: installed packages matching the query, then PyPI projects not installed.
    pub fn rows(&self, cx: &App) -> (Vec<Row>, Vec<Row>) {
        let query = self.query_text(cx);
        let names = match &self.names {
            Some((q, names, _)) if *q == query && self.may_ask_pypi(&query) => &names[..names.len().min(SHOWN_NAMES)],
            _ => &[][..],
        };
        let found = self.may_ask_pypi(&query).then(|| self.found(&query)).flatten();
        list_rows(self.packages.as_deref().unwrap_or_default(), self.newer.as_ref(), found, names, &query)
    }

    fn picked(&self, cx: &App) -> Option<Row> {
        let selected = self.selected.as_ref()?;
        let (mine, pypi) = self.rows(cx);
        mine.into_iter().chain(pypi).find(|r| normalize(r.name()) == *selected)
    }

    pub fn select(&mut self, name: &str, cx: &mut Context<Self>) {
        let key = normalize(name);
        if self.selected.as_ref() != Some(&key) {
            self.choice = None;
        }
        self.selected = Some(key);
        let Some(row) = self.picked(cx) else { return cx.notify() };
        // An installed package's name is sent to PyPI only when asked for: it may be a private one.
        if matches!(row, Row::Pypi { .. }) && !self.container {
            self.ask_details(row.name().to_owned(), cx);
        }
        cx.notify();
    }

    /// Show PyPI Details of the selected package.
    pub fn show_details(&mut self, cx: &mut Context<Self>) {
        let Some(row) = self.picked(cx) else { return };
        self.details_of = Some(normalize(row.name()));
        self.ask_details(row.name().to_owned(), cx);
    }

    fn ask_details(&mut self, name: String, cx: &mut Context<Self>) {
        self.details = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            this.update(cx, |this, cx| this.lookup(name, cx)).ok();
        }));
    }

    pub fn choose_version(&mut self, version: String, cx: &mut Context<Self>) {
        self.choice = Some(version);
        cx.notify();
    }

    /// Runs pip (or uv, conda) for `requirement`; the list reloads afterwards.
    pub fn run(&mut self, op: Op, requirement: String, editable: bool, cx: &mut Context<Self>) {
        let Some(python) = self.python.clone() else { return };
        if self.job.is_some() {
            return;
        }
        let request = RequestId::next();
        self.job = Some(Job { op, target: requirement.clone(), request });
        self.log.clear();
        self.job_error = None;
        let (tx, mut rx) = unbounded::<String>();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let channel = Channel::new(move |line: String| {
                tx.unbounded_send(line).ok();
            });
            let (uninstall, upgrade) = (op == Op::Uninstall, op == Op::Upgrade);
            ops::sdk::sdk_python_pip(&host, &w, python, requirement, uninstall, upgrade, editable, request, channel)
                .await
        });
        self.lines = Some(cx.spawn(async move |this, cx| {
            while let Some(line) = rx.next().await {
                let kept = this.update(cx, |this, cx| {
                    this.log.push(line);
                    let over = this.log.len().saturating_sub(LOG_LINES);
                    this.log.drain(..over);
                    cx.notify();
                });
                if kept.is_err() {
                    return;
                }
            }
        }));
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.job = None;
                if let Err(e) = result
                    && e.kind != ide_core::error::ErrorKind::Cancelled
                {
                    this.job_error = Some(e.message);
                }
                // A failed or cancelled run can still have installed some of the packages.
                this.list(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn cancel_job(&mut self, cx: &mut Context<Self>) {
        if let Some(job) = &self.job {
            self.backend.host.cancel_request(job.request);
        }
        cx.notify();
    }

    /// Install from Version Control…: a repository URL, as PyCharm's Advanced Package Install.
    pub fn install_from_vcs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.entity();
        let prompt = Prompt {
            title: "Install from Version Control".into(),
            body: "A repository URL: git+https://…, https://…, git@host:path, or name @ git+https://…".into(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Install", move |url, _, cx| {
                    let requirement = vcs_requirement(&url.unwrap_or_default());
                    panel.update(cx, |p, cx| {
                        if is_vcs_url(&requirement) {
                            p.run(Op::Install, requirement, false, cx)
                        } else {
                            let text = format!("'{requirement}' is not a version control URL pip can install");
                            p.overlay.update(cx, |o, cx| o.notify(Level::Error, text, cx))
                        }
                    });
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Install from Disk…: a project folder (editable when asked) or a wheel or source archive.
    pub fn install_from_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("Install from Disk\u{2026}".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update_in(cx, |this, window, cx| this.install_path(path, window, cx)).ok();
        })
        .detach();
    }

    /// Installs the folder or archive at `path`; a folder may be installed in editable mode.
    pub fn install_path(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let requirement = path.to_string_lossy().into_owned();
        if is_archive(&path) || !path.is_dir() {
            return self.run(Op::Install, requirement, false, cx);
        }
        let (panel, again) = (cx.entity(), cx.entity());
        let (folder, editable) = (requirement.clone(), requirement);
        let prompt = Prompt {
            title: "Install from Disk".into(),
            body: format!(
                "Install {folder}? In editable mode, changes to its sources take effect without reinstalling."
            ),
            input: None,
            choices: vec![
                Choice::new("Install", move |_, _, cx| panel.update(cx, |p, cx| p.run(Op::Install, folder, false, cx)))
                    .primary(),
                Choice::new("Install Editable", move |_, _, cx| {
                    again.update(cx, |p, cx| p.run(Op::Install, editable, true, cx))
                }),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn interpreter_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace
            .update(cx, |w, cx| {
                w.status_bar().clone().update(cx, |b, cx| b.interpreter_settings(window, cx));
            })
            .ok();
    }
}

impl Focusable for PackagesPanel {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }
}

fn icon_button(id: &'static str, name: &'static str, tip: &'static str, cx: &App) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .size(px(22.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .cursor_pointer()
        .hover(|d| d.bg(p.hover))
        .tooltip(theme::tooltip(tip.to_owned()))
        .child(crate::icons::icon(name, metrics::ICON, cx))
}

fn chip(id: String, label: String, on: bool, cx: &App) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .px(px(8.))
        .py(px(2.))
        .rounded(metrics::control_radius())
        .cursor_pointer()
        .when(on, |d| d.bg(p.tab_selected))
        .when(!on, |d| d.hover(|d| d.bg(p.toolbar_hover)))
        .child(label)
}

fn note(text: impl Into<SharedString>, cx: &App) -> Div {
    let p = *theme::palette(cx);
    div().px_2().py_1().text_size(metrics::fs_small()).text_color(p.fg_muted).child(text.into())
}

impl PackagesPanel {
    fn render_list(&mut self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let (mine, pypi) = self.rows(cx);
        let query = self.query_text(cx);
        let selected = self.selected.clone();
        let row = |kind: &'static str, n: usize, r: Row, cx: &mut Context<Self>| {
            let on = selected.as_deref() == Some(normalize(r.name()).as_str());
            let name = r.name().to_owned();
            let (version, latest, installed) = match &r {
                Row::Installed { version, latest, .. } => (Some(version.clone()), latest.clone(), true),
                Row::Pypi { latest, .. } => (None, latest.clone(), false),
            };
            let id = format!("package-{kind}-{n}");
            div()
                .id(SharedString::from(id.clone()))
                .debug_selector(move || id.clone())
                .px_2()
                .flex()
                .flex_row()
                .gap_2()
                .cursor_pointer()
                .when(on, |d| d.bg(p.selected))
                .when(!on, |d| d.hover(|d| d.bg(p.hover)))
                .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                .children(version.map(|v| div().flex_none().text_color(p.fg_muted).child(v)))
                .children(latest.map(|l| {
                    let shown = if installed { format!("\u{2191} {l}") } else { l };
                    div().flex_none().text_color(if installed { p.accent } else { p.fg_muted }).child(shown)
                }))
                .when(!self.container, |d| {
                    let name = name.clone();
                    d.on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.select(&name, cx);
                            this.menu = Some((e.position, r.clone()));
                            cx.notify();
                        }),
                    )
                })
                .on_click(cx.listener(move |this, _, _, cx| this.select(&name, cx)))
                .into_any_element()
        };
        let section = |label: &'static str| {
            div()
                .px_2()
                .pt_1()
                .text_size(metrics::fs_small())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(p.fg_muted)
                .child(label)
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        if !mine.is_empty() {
            rows.push(section("Installed").into_any_element());
            for (n, r) in mine.iter().cloned().enumerate() {
                rows.push(row("installed", n, r, cx));
            }
        }
        if !pypi.is_empty() {
            rows.push(section("PyPI").into_any_element());
            for (n, r) in pypi.iter().cloned().enumerate() {
                rows.push(row("pypi", n, r, cx));
            }
        }
        let searching = matches!(self.pypi.get(&normalize(&query)), Some(Lookup::Asking))
            || self.search.is_some()
                && self.names.as_ref().is_none_or(|(q, ..)| *q != query)
                && self.may_ask_pypi(&query)
                && query.len() >= 2;
        let empty = if self.loading() {
            "Loading packages\u{2026}"
        } else if searching {
            "Searching PyPI\u{2026}"
        } else if !query.is_empty() {
            "No packages match"
        } else {
            "No packages installed"
        };
        let mut notes: Vec<AnyElement> = Vec::new();
        if self.check_failed {
            notes.push(note("Could not check for newer versions of the packages.", cx).into_any_element());
        }
        if is_package_name(&query)
            && !self.container
            && matches!(self.custom_index, Some(Some(_)))
            && self.asked.as_deref() != Some(&query)
        {
            let name = query.clone();
            notes.push(
                note("Installing uses another package index, so names are not sent to PyPI on their own.", cx)
                    .child(
                        div()
                            .id("packages-ask-pypi")
                            .debug_selector(|| "packages-ask-pypi".into())
                            .cursor_pointer()
                            .text_color(p.link)
                            .child(format!("Search PyPI for {name}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.asked = Some(name.clone());
                                this.query_changed(cx);
                            })),
                    )
                    .into_any_element(),
            );
        }
        if let Some(Lookup::Failed(_)) = self.pypi.get(&normalize(&query)) {
            notes.push(note("Could not load package information from PyPI.", cx).into_any_element());
        }
        if let Some((q, names, failed)) = &self.names
            && *q == query
        {
            if names.len() > SHOWN_NAMES {
                notes.push(
                    note("Only the first 50 PyPI matches are listed. Type more of the name to narrow them.", cx)
                        .into_any_element(),
                );
            }
            if *failed {
                notes.push(
                    note(
                        "Could not load the list of PyPI package names. Type a package's exact name to look it up.",
                        cx,
                    )
                    .into_any_element(),
                );
            }
        }
        if self.names_downloading && self.search.is_some() {
            notes.push(note("Downloading the list of PyPI package names\u{2026}", cx).into_any_element());
        }
        let busy = self.loading() || self.job.is_some();
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .child(div().flex_1().min_w_0().child(Input::new(&self.query)))
            .child(
                icon_button("packages-reload", "refresh", "Reload List of Packages", cx)
                    .when(self.container || !busy, |d| d.on_click(cx.listener(|this, _, _, cx| this.reload(cx)))),
            )
            .when(!self.container, |d| {
                d.child(
                    icon_button("packages-from-vcs", "plus", "Install from Version Control\u{2026}", cx)
                        .when(!busy && self.python.is_some(), |d| {
                            d.on_click(cx.listener(|this, _, window, cx| this.install_from_vcs(window, cx)))
                        }),
                )
                .child(
                    icon_button("packages-from-disk", "folder", "Install from Disk\u{2026}", cx)
                        .when(!busy && self.python.is_some(), |d| {
                            d.on_click(cx.listener(|this, _, window, cx| this.install_from_disk(window, cx)))
                        }),
                )
                .child(
                    icon_button("packages-sync-requirements", "download", "Sync Requirements from Imports\u{2026}", cx)
                        .when(self.python.is_some(), |d| {
                            d.on_click(|_, window, cx| {
                                window.dispatch_action(Box::new(crate::reqsync::SyncRequirements), cx)
                            })
                        }),
                )
            });
        let root = self.backend.host.project(&self.backend.window).ok().map(|p| p.root.clone());
        let interpreter = self.python.as_ref().map(|python| {
            let shown = root.as_deref().and_then(|r| python.strip_prefix(r).ok()).unwrap_or(python);
            note(shown.display().to_string(), cx).truncate()
        });
        let status = (self.loading() || self.checking).then(|| {
            note(if self.loading() { "Loading packages\u{2026}" } else { "Checking for newer versions\u{2026}" }, cx)
        });
        div()
            .flex_1()
            .min_w(px(220.))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(p.border)
            .child(toolbar)
            .children(interpreter)
            .children(status)
            .child(match &self.error {
                Some(error) => div().id("packages-error").flex_1().px_2().text_color(p.danger).child(error.clone()),
                None => div()
                    .id("packages-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(rows.is_empty(), |d| d.child(note(empty, cx)))
                    .children(rows),
            })
            .children(notes)
    }

    fn render_details(&mut self, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let busy = self.loading() || self.job.is_some();
        let mut body = div().flex_1().min_w(px(260.)).h_full().flex().flex_col().gap_2().p_2();
        match self.picked(cx) {
            None => body = body.child(note("Select a package to see its versions.", cx)),
            Some(row) => {
                let name = row.name().to_owned();
                let installed = match &row {
                    Row::Installed { version, .. } => Some(version.clone()),
                    Row::Pypi { .. } => None,
                };
                let asked =
                    matches!(row, Row::Pypi { .. }) || self.details_of.as_deref() == Some(normalize(&name).as_str());
                let lookup = self.pypi.get(&normalize(&name));
                let found = match lookup {
                    Some(Lookup::Found(Some(f))) => Some(f.clone()),
                    _ => None,
                };
                body = body.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .items_baseline()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(name.clone()))
                        .child(
                            div()
                                .text_color(p.fg_muted)
                                .child(installed.clone().unwrap_or_else(|| "Not installed".into())),
                        ),
                );
                if let Some(summary) = found.as_ref().map(|f| f.summary.clone()).filter(|s| !s.is_empty()) {
                    body = body.child(div().child(summary));
                }
                if !self.container && !asked {
                    body = body.child(
                        div().child(
                            gpui_kit::component::button::Button::new("packages-details")
                                .label("Show PyPI Details")
                                .on_click(cx.listener(|this, _, _, cx| this.show_details(cx))),
                        ),
                    );
                }
                match lookup {
                    Some(Lookup::Asking) if asked => {
                        body = body.child(note("Loading package information from PyPI\u{2026}", cx))
                    }
                    Some(Lookup::Failed(why)) if asked => {
                        body = body.child(note(format!("Could not load package information from PyPI: {why}"), cx))
                    }
                    Some(Lookup::Found(None)) if asked && !self.container => {
                        body = body.child(note("This package is not on PyPI.", cx))
                    }
                    _ => {}
                }
                if !self.container {
                    // The installed version, else the newest release; a pre-release only when nothing else exists.
                    let versions = found.as_ref().map(|f| f.versions.clone()).unwrap_or_default();
                    let preset = installed
                        .clone()
                        .or_else(|| found.as_ref().map(|f| f.latest.clone()).filter(|l| !l.is_empty()))
                        .or_else(|| versions.first().cloned());
                    let version = self.choice.clone().or(preset);
                    let mut shown: Vec<String> = versions.iter().take(SHOWN_VERSIONS).cloned().collect();
                    if let Some(v) = &version
                        && !shown.contains(v)
                    {
                        shown.insert(0, v.clone());
                    }
                    if !shown.is_empty() {
                        body = body.child(div().flex().flex_row().flex_wrap().gap_1().children(
                            shown.into_iter().enumerate().map(|(i, v)| {
                                let on = version.as_deref() == Some(v.as_str());
                                let pick = v.clone();
                                chip(format!("package-version-{i}"), v, on, cx).when(!busy, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| this.choose_version(pick.clone(), cx)))
                                })
                            }),
                        ));
                    }
                    let choice = self.choice.clone();
                    let button = |id: &'static str, label: String| {
                        gpui_kit::component::button::Button::new(id).label(label).disabled(busy)
                    };
                    let mut actions = div().flex().flex_row().flex_wrap().gap_1();
                    match &installed {
                        None => {
                            let (n, c) = (name.clone(), choice.clone());
                            actions = actions.child(button("packages-install", "Install".into()).primary().on_click(
                                cx.listener(move |this, _, _, cx| {
                                    // Left at the preset, pip picks the newest release this interpreter can install.
                                    this.run(Op::Install, requirement_of(&n, c.as_deref()), false, cx)
                                }),
                            ));
                        }
                        Some(current) => {
                            let (n, c) = (name.clone(), choice.clone());
                            let same = choice.as_deref().is_none_or(|c| c == current);
                            actions = actions.child(
                                button("packages-install-version", "Install Version".into())
                                    .disabled(busy || same)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.run(Op::Install, requirement_of(&n, c.as_deref()), false, cx)
                                    })),
                            );
                            if let Row::Installed { latest: Some(latest), .. } = &row {
                                let n = name.clone();
                                actions = actions.child(
                                    button("packages-upgrade", format!("Upgrade to {latest}")).primary().on_click(
                                        cx.listener(move |this, _, _, cx| this.run(Op::Upgrade, n.clone(), false, cx)),
                                    ),
                                );
                            }
                            let n = name.clone();
                            actions = actions.child(button("packages-uninstall", "Uninstall".into()).on_click(
                                cx.listener(move |this, _, _, cx| this.run(Op::Uninstall, n.clone(), false, cx)),
                            ));
                        }
                    }
                    body = body.child(actions);
                }
                if let Some(found) = found.filter(|_| asked) {
                    let pypi = format!("https://pypi.org/project/{}/", found.name);
                    let links = std::iter::once(("PyPI".to_owned(), pypi.clone())).chain(
                        found
                            .links
                            .iter()
                            .filter(|l| !l.url.trim_end_matches('/').eq_ignore_ascii_case(pypi.trim_end_matches('/')))
                            .map(|l| (l.label.clone(), l.url.clone())),
                    );
                    body = body.child(div().flex().flex_row().flex_wrap().gap_2().children(links.enumerate().map(
                        |(i, (label, url))| {
                            let tip = url.clone();
                            div()
                                .id(("package-link", i))
                                .cursor_pointer()
                                .text_color(p.link)
                                .tooltip(theme::tooltip(tip))
                                .child(label)
                                .on_click(move |_, _, cx| cx.open_url(&url))
                        },
                    )));
                    if !found.description.trim().is_empty() {
                        body = body.child(
                            div()
                                .id("package-description")
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .text_size(metrics::fs_small())
                                .child(found.description.clone()),
                        );
                    }
                }
            }
        }
        if self.container {
            body = body.child(note("Packages come from the container image and are read-only here.", cx));
        }
        if let Some(job) = &self.job {
            let doing = match job.op {
                Op::Install => "Installing",
                Op::Upgrade => "Upgrading",
                Op::Uninstall => "Uninstalling",
            };
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().child(format!("{doing} {}\u{2026}", job.target)))
                    .child(
                        gpui_kit::component::button::Button::new("packages-cancel")
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| this.cancel_job(cx))),
                    ),
            );
        }
        if let Some(error) = &self.job_error {
            body = body.child(div().id("packages-job-error").text_color(p.danger).child(error.clone()));
        }
        if !self.log.is_empty() {
            body = body.child(
                div()
                    .id("packages-log")
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(metrics::fs_small())
                    .children(self.log.iter().map(|l| div().child(l.clone()))),
            );
        }
        body
    }
}

impl Render for PackagesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.started {
            self.started = true;
            self.near = Self::folder(&self.editors, cx);
            cx.spawn(async move |this, cx| this.update(cx, |this, cx| this.resolve(cx)).ok().unwrap_or_default())
                .detach();
        }
        let base = div().id("python-packages").size_full().text_size(metrics::fs_ui());
        if self.resolved && !self.container && self.python.is_none() {
            let p = *theme::palette(cx);
            return base
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("No Python interpreter"))
                .child(
                    div()
                        .text_color(p.fg_muted)
                        .child("Select an interpreter for this project to manage its packages."),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .child(
                            gpui_kit::component::button::Button::new("packages-interpreter-settings")
                                .label("Interpreter Settings\u{2026}")
                                .on_click(cx.listener(|this, _, window, cx| this.interpreter_settings(window, cx))),
                        )
                        .child(
                            gpui_kit::component::button::Button::new("packages-retry")
                                .label("Retry")
                                .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
                        ),
                );
        }
        let list = self.render_list(cx);
        let details = self.render_details(cx);
        let menu = self.menu.clone().map(|(at, row)| {
            let busy = self.python.is_none() || self.job.is_some() || self.loading();
            let ops = row_ops(&row);
            let items: Vec<_> = ops
                .iter()
                .enumerate()
                .map(|(i, (_, label))| crate::ctxpop::Row::data(i, label.clone()).when(!busy))
                .collect();
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "package-menu",
                at,
                &items,
                move |i| {
                    let (panel, op, name) = (pick.clone(), ops[i].0, row.name().to_owned());
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            this.menu = None;
                            this.run(op, name.clone(), false, cx);
                            cx.notify()
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        base.flex().flex_row().child(list).child(details).children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn pkg(name: &str, version: &str) -> PythonPackage {
        PythonPackage { name: name.into(), version: version.into(), latest_version: None }
    }

    #[test]
    fn names_compare_as_pip_compares_them() {
        assert_eq!(normalize("Typing_Extensions"), "typing-extensions");
        assert_eq!(normalize("zope.interface"), "zope-interface");
        assert_eq!(normalize("a__-b"), "a-b");
        assert!(is_package_name("requests") && is_package_name("zope.interface") && is_package_name("a"));
        assert!(!is_package_name("-x") && !is_package_name("x-") && !is_package_name("a b") && !is_package_name(""));
    }

    #[test]
    fn rows_list_matching_installed_packages_then_pypi_projects_not_installed() {
        let installed = [pkg("pip", "24.0"), pkg("typing_extensions", "4.0")];
        let newer: HashMap<String, String> = [("pip".to_owned(), "25.1".to_owned())].into();
        let (mine, pypi) = list_rows(&installed, Some(&newer), None, &[], "");
        assert_eq!(mine[0], Row::Installed { name: "pip".into(), version: "24.0".into(), latest: Some("25.1".into()) });
        assert_eq!(mine.len(), 2);
        assert!(pypi.is_empty());
        let (mine, _) = list_rows(&installed, None, None, &[], "typing-ext");
        assert_eq!(mine.len(), 1, "a dash finds an underscore");
        let names = ["typing-extensions".to_owned(), "typing-inspect".to_owned()];
        let (_, pypi) = list_rows(&installed, None, None, &names, "typing");
        assert_eq!(pypi, vec![Row::Pypi { name: "typing-inspect".into(), latest: None }]);
    }

    #[test]
    fn the_menu_of_a_package_offers_what_its_row_can_do() {
        let ops = |row: Row| row_ops(&row).into_iter().collect::<Vec<_>>();
        let mine = |latest: Option<&str>| Row::Installed {
            name: "Django".into(),
            version: "5.1.3".into(),
            latest: latest.map(str::to_owned),
        };
        assert_eq!(
            ops(mine(Some("5.2"))),
            [(Op::Upgrade, "Upgrade to 5.2".to_owned()), (Op::Uninstall, "Uninstall".to_owned())]
        );
        assert_eq!(ops(mine(None)), [(Op::Uninstall, "Uninstall".to_owned())]);
        assert_eq!(ops(Row::Pypi { name: "flask".into(), latest: None }), [(Op::Install, "Install".to_owned())]);
    }

    #[test]
    fn requirements_of_versions_repositories_and_archives() {
        assert_eq!(requirement_of("requests", Some("2.0")), "requests==2.0");
        assert_eq!(requirement_of("requests", None), "requests");
        assert_eq!(vcs_requirement("https://github.com/a/b.git"), "git+https://github.com/a/b.git");
        assert_eq!(vcs_requirement("git@github.com:a/b.git"), "git+ssh://git@github.com/a/b.git");
        assert_eq!(vcs_requirement("git+https://x/y"), "git+https://x/y");
        assert!(is_vcs_url("git+https://x/y") && is_vcs_url("pkg @ git+ssh://git@h/p") && is_vcs_url("bzr+lp:proj"));
        assert!(!is_vcs_url("requests") && !is_vcs_url("https://x/y"));
        assert!(is_archive(Path::new("/w/a-1.0-py3-none-any.whl")) && is_archive(Path::new("/w/a-1.0.tar.gz")));
        assert!(!is_archive(Path::new("/w/project")));
    }
}
