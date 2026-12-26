//! Requirements of `requirements*.txt` / `pyproject.toml` that the project interpreter does not satisfy
//! (`features/dependencies/python.ts` of the web version, PyCharm's "Package requirements are not
//! satisfied"): a warning on each, an Install quick fix per line, and a banner that installs them all with
//! pip (or `uv pip`) as the interpreter settings do. Installs run one at a time as a status bar task.

use crate::backend::{Backend, BackendEvent};
use crate::lsp::{Intel, Provider};
use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, Pos, Range, RequestId, Severity, TaskId};
use ide_host::ops::{self, Channel};
use ide_workspace::dependencies::PythonRequirements;
use ide_workspace::dependencies::python::is_requirements_path;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

/// The producer the warnings are published under.
pub const PRODUCER: &str = "python-requirements";

/// Requirements files, `pyproject.toml` and `Pipfile`: the files whose requirements are checked.
pub fn is_manifest(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    matches!(name, "pyproject.toml" | "Pipfile") || is_requirements_path(path, None)
}

/// The position of the UTF-16 `offset` in `text`.
pub fn pos_of(text: &str, offset: u32) -> Pos {
    let (mut line, mut col, mut at) = (0u32, 0u32, 0u32);
    for c in text.chars() {
        if at >= offset {
            break;
        }
        at += c.len_utf16() as u32;
        if c == '\n' {
            (line, col) = (line + 1, 0);
        } else {
            col += c.len_utf16() as u32;
        }
    }
    Pos { line, col }
}

/// The warnings of one check, as the web version words them.
pub fn diagnostics(found: &PythonRequirements, text: &str) -> Vec<Diagnostic> {
    found
        .unsatisfied
        .iter()
        .map(|u| {
            let d = &u.dependency;
            Diagnostic {
                range: Range { start: pos_of(text, d.from), end: pos_of(text, d.to) },
                severity: Severity::Warning,
                message: match &u.installed {
                    None => format!("Package {} is not installed", d.package),
                    Some(v) => format!("Requirement {} is not satisfied: {v} is installed", d.requirement),
                },
                source: Some("Python".into()),
                code: None,
                unnecessary: false,
                deprecated: false,
                server: None,
            }
        })
        .collect()
}

pub enum RequirementsEvent {
    /// Open manifests check again: an install ended, the interpreter or trust changed.
    Recheck,
}

/// What the window knows about its manifests' requirements.
pub struct Requirements {
    backend: Backend,
    intel: Entity<Intel>,
    /// By file: its last check, while something is unsatisfied.
    by_path: BTreeMap<PathBuf, PythonRequirements>,
    /// Interpreters an install runs for.
    installing: HashSet<PathBuf>,
    /// The latest check of each manifest.
    checks: Checks,
    /// The banner was dismissed until the project is reopened.
    pub ignored: bool,
    _events: Subscription,
}

/// The latest check of each manifest: a newer one cancels the older on the host, and a reply that still
/// arrives from the older one is stale (it may report on another interpreter).
#[derive(Default)]
struct Checks(HashMap<PathBuf, (crate::lsp::Slot, u64)>);

impl Checks {
    fn begin(&mut self, path: &Path) -> (crate::lsp::Slot, u64) {
        let (slot, generation) = self.0.entry(path.to_path_buf()).or_default();
        *generation += 1;
        (slot.clone(), *generation)
    }

    fn is_latest(&self, path: &Path, generation: u64) -> bool {
        self.0.get(path).is_some_and(|(_, g)| *g == generation)
    }
}

impl EventEmitter<RequirementsEvent> for Requirements {}

impl Requirements {
    pub fn new(backend: Backend, intel: Entity<Intel>, cx: &mut Context<Self>) -> Self {
        let events = cx.subscribe(&backend.events.clone(), |_, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::SettingsChanged { key })
                if key.is_empty() || key == "settings.toml" || key.starts_with("languages.python") =>
            {
                cx.emit(RequirementsEvent::Recheck)
            }
            BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => {
                cx.emit(RequirementsEvent::Recheck)
            }
            _ => {}
        });
        Self {
            backend,
            intel,
            by_path: BTreeMap::new(),
            installing: HashSet::new(),
            checks: Checks::default(),
            ignored: false,
            _events: events,
        }
    }

    /// The last check of `path` while it found something.
    pub fn found(&self, path: &Path) -> Option<&PythonRequirements> {
        self.by_path.get(path)
    }

    /// What the banner of `path` installs: nothing once dismissed or while its install runs.
    pub fn banner(&self, path: &Path) -> Option<&PythonRequirements> {
        self.found(path).filter(|f| !self.ignored && !self.installing.contains(&f.python.to_path_buf()))
    }

    pub fn installing(&self) -> bool {
        !self.installing.is_empty()
    }

    pub fn ignore(&mut self, cx: &mut Context<Self>) {
        self.ignored = true;
        cx.notify();
    }

    /// Another project opened in the window: its banners show again and the last project's checks are forgotten.
    pub fn project_changed(&mut self, cx: &mut Context<Self>) {
        self.ignored = false;
        self.by_path.clear();
        self.checks = Checks::default();
        cx.notify();
    }

    /// Checks the manifest open in `provider`'s document, whose text is `text`, and publishes the warnings.
    pub fn check(&mut self, path: PathBuf, provider: &Rc<Provider>, text: String, cx: &mut Context<Self>) {
        let (slot, generation) = self.checks.begin(&path);
        let len = text.len();
        let ask = provider.ask(&slot, len, cx, move |host, w, request, doc| async move {
            ops::dependencies::python_requirements(&host, &w, doc, request).await
        });
        cx.spawn(async move |this, cx| {
            // A newer check (or an edit) cancelled this one: it reports instead.
            let found = match ask.await {
                Ok(found) => found.filter(|f| !f.unsatisfied.is_empty()),
                Err(e) => return tracing::debug!("python requirements of {}: {e}", path.display()),
            };
            this.update(cx, |this, cx| {
                if this.checks.is_latest(&path, generation) {
                    this.set(path, found, &text, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn set(&mut self, path: PathBuf, found: Option<PythonRequirements>, text: &str, cx: &mut Context<Self>) {
        let items = found.as_ref().map(|f| diagnostics(f, text)).unwrap_or_default();
        self.intel.update(cx, |i, cx| i.publish(path.clone(), PRODUCER, items, cx));
        match found {
            Some(found) => self.by_path.insert(path, found),
            None => self.by_path.remove(&path),
        };
        cx.notify();
    }

    /// Installs `requirements` into `python` one by one; the answer lists the failures.
    pub fn install(&mut self, python: PathBuf, requirements: Vec<String>, cx: &mut Context<Self>) -> Task<Vec<String>> {
        if requirements.is_empty() || !self.installing.insert(python.clone()) {
            return Task::ready(Vec::new());
        }
        cx.notify();
        let (tx, mut rx) = unbounded::<()>();
        let to = python.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let sink = host.window_sink(&w);
            let id = TaskId::next();
            let current = std::sync::Arc::new(std::sync::Mutex::new(None::<RequestId>));
            let cancelled = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (stop_host, stop_current, stop_flag) = (host.clone(), current.clone(), cancelled.clone());
            let _cancel = ide_core::task::on_cancel(id, move || {
                stop_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                if let Some(request) = *stop_current.lock().unwrap() {
                    stop_host.cancel_request(request);
                }
            });
            let total = requirements.len() as f32;
            let progress = move |i: usize, message: Option<String>, done: bool| IdeEvent::Task {
                id,
                title: "Installing package requirements".into(),
                message,
                fraction: Some(if done { 1. } else { i as f32 / total }),
                done,
                cancellable: !done,
            };
            let mut failures = Vec::new();
            for (i, requirement) in requirements.into_iter().enumerate() {
                if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
                    break;
                }
                sink.emit(progress(i, Some(requirement.clone()), false));
                let (line_sink, line_progress) = (sink.clone(), progress);
                let channel = Channel::new(move |line: String| {
                    let line = line.trim().to_owned();
                    if !line.is_empty() {
                        line_sink.emit(line_progress(i, Some(line), false));
                    }
                });
                let request = RequestId::next();
                *current.lock().unwrap() = Some(request);
                let result = ops::sdk::sdk_python_pip(
                    &host,
                    &w,
                    to.clone(),
                    requirement.clone(),
                    false,
                    false,
                    false,
                    request,
                    channel,
                )
                .await;
                if let Err(e) = result
                    && !cancelled.load(std::sync::atomic::Ordering::SeqCst)
                {
                    failures.push(format!("{requirement}: {}", e.message));
                }
            }
            sink.emit(progress(0, None, true));
            tx.unbounded_send(()).ok();
            Ok(failures)
        });
        cx.spawn(async move |this, cx| {
            let failures = task.await.unwrap_or_else(|e| vec![e.message]);
            rx.next().await;
            this.update(cx, |this, cx| {
                this.installing.remove(&python);
                cx.emit(RequirementsEvent::Recheck);
                cx.notify();
            })
            .ok();
            failures
        })
    }
}

/// The quick fixes of a manifest: Install for each unsatisfied requirement at the caret, and Install all
/// missing requirements when there are several.
pub struct Fixes {
    pub requirements: Entity<Requirements>,
    pub path: PathBuf,
    pub view: WeakEntity<crate::editor::DocView>,
}

const INSTALL_ALL: &str = "Install all missing requirements";

fn install_title(requirement: &str) -> String {
    format!("Install requirement {requirement}")
}

impl Fixes {
    /// What the fix titled `title` installs, and into which interpreter.
    fn wanted(&self, title: &str, cx: &App) -> Option<(PathBuf, Vec<String>)> {
        let found = self.requirements.read(cx).found(&self.path)?;
        let all = found.unsatisfied.iter().map(|u| u.dependency.requirement.clone());
        let wanted: Vec<String> = if title == INSTALL_ALL {
            all.collect()
        } else {
            all.filter(|r| install_title(r) == title).take(1).collect()
        };
        (!wanted.is_empty()).then(|| (found.python.to_path_buf(), wanted))
    }
}

impl gpui_kit::component::input::CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "python-requirements".into()
    }

    fn code_actions(
        &self,
        state: Entity<gpui_kit::component::input::EditorState>,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let Some(found) = self.requirements.read(cx).found(&self.path) else { return Task::ready(Ok(Vec::new())) };
        let text = state.read(cx).text().to_string();
        let utf16 = |byte: usize| text.get(..byte.min(text.len())).map_or(0, |s| s.encode_utf16().count()) as u32;
        let (from, to) = (utf16(range.start), utf16(range.end));
        let action = |title: String| lsp_types::CodeAction {
            title,
            kind: Some(lsp_types::CodeActionKind::QUICKFIX),
            ..Default::default()
        };
        let mut actions: Vec<lsp_types::CodeAction> = found
            .unsatisfied
            .iter()
            .filter(|u| from <= u.dependency.to && to >= u.dependency.from)
            .map(|u| action(install_title(&u.dependency.requirement)))
            .collect();
        if !actions.is_empty() && found.unsatisfied.len() > 1 {
            actions.push(action(INSTALL_ALL.into()));
        }
        Task::ready(Ok(actions))
    }

    fn perform_code_action(
        &self,
        _: Entity<gpui_kit::component::input::EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let Some((python, wanted)) = self.wanted(&action.title, cx) else { return Task::ready(Ok(())) };
        let view = self.view.clone();
        // The kit calls this inside the editor state's update: the install starts once it returns.
        cx.defer(move |cx| {
            view.update(cx, |v, cx| v.install_requirements(python, wanted, cx)).ok();
        });
        Task::ready(Ok(()))
    }
}

/// The banner of a manifest whose requirements are not satisfied: Install requirements / Ignore.
pub fn banner(
    requirements: &Entity<Requirements>,
    path: &Path,
    cx: &mut Context<crate::editor::DocView>,
) -> Option<AnyElement> {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::Button;
    let found = requirements.read(cx).banner(path)?;
    let python = found.python.to_path_buf();
    let all: Vec<String> = found.unsatisfied.iter().map(|u| u.dependency.requirement.clone()).collect();
    let p = *crate::theme::palette(cx);
    let ignore = requirements.clone();
    Some(
        div()
            .debug_selector(|| "requirements-banner".into())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(p.feedback_warning)
            .child(crate::icons::icon("warning", px(16.), cx))
            .child(div().flex_1().child("Package requirements are not satisfied"))
            .child(Button::new("requirements-install").small().label("Install requirements").on_click(
                cx.listener(move |this, _, _, cx| this.install_requirements(python.clone(), all.clone(), cx)),
            ))
            .child(
                Button::new("requirements-ignore")
                    .small()
                    .label("Ignore")
                    .on_click(move |_, _, cx| ignore.update(cx, |r, cx| r.ignore(cx))),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn only_the_latest_check_of_a_manifest_reports() {
        let (a, b) = (Path::new("/p/requirements.txt"), Path::new("/p/pyproject.toml"));
        let mut checks = Checks::default();
        let (_, first) = checks.begin(a);
        let (_, second) = checks.begin(a);
        let (_, other) = checks.begin(b);
        assert!(!checks.is_latest(a, first) && checks.is_latest(a, second) && checks.is_latest(b, other));
    }

    #[test]
    fn manifests_and_utf16_positions() {
        assert!(
            is_manifest(Path::new("/p/requirements-dev.txt"))
                && is_manifest(Path::new("/p/dev-requirements.txt"))
                && is_manifest(Path::new("/p/requirements/base.txt"))
                && !is_manifest(Path::new("/p/requirements/constraints.txt"))
                && is_manifest(Path::new("pyproject.toml"))
                && is_manifest(Path::new("/p/Pipfile"))
        );
        assert!(!is_manifest(Path::new("/p/setup.py")) && !is_manifest(Path::new("/p/notes.txt")));
        let text = "# é😀\nrequests>=2\n";
        assert_eq!(pos_of(text, 0), Pos { line: 0, col: 0 });
        // `# é😀\n` is 6 UTF-16 units: the next line starts there.
        assert_eq!(pos_of(text, 6), Pos { line: 1, col: 0 });
        assert_eq!(pos_of(text, 14), Pos { line: 1, col: 8 });
    }
}
