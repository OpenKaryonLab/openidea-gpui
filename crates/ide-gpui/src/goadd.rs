//! Add Go Module: look a public module up on pkg.go.dev (only when Enter or Search is pressed), choose one of its
//! versions and the `go.mod` it goes to, see the exact `go get`, run it after one click and report what changed.

use crate::backend::Backend;
use crate::golang;
use crate::locale;
use crate::prompt::{Choice, Level, Prompt};
use crate::quick::{QuickClose, QuickDown, QuickUp};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, IndexPath, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_core::go::{Manifests, changed, compare, restore, snapshot};
use ide_host::ops::{self, go_modules::GoModuleHit};
use ide_run::RunConfig;
use std::path::{Path, PathBuf};

pub enum GoAddEvent {
    Close,
    /// `targets`: the `go.mod` files the dialog lists, whose manifests are compared afterwards.
    Add {
        go_mod: PathBuf,
        module: String,
        version: String,
        targets: Vec<PathBuf>,
    },
}

impl EventEmitter<GoAddEvent> for GoAddDialog {}

#[derive(Clone)]
struct Pick {
    value: String,
    title: SharedString,
}

impl Pick {
    fn of(value: String) -> Self {
        Self { title: value.clone().into(), value }
    }
}

impl SelectItem for Pick {
    type Value = String;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn value(&self) -> &String {
        &self.value
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Work {
    Searching,
    Versions,
}

pub struct GoAddDialog {
    backend: Backend,
    root: PathBuf,
    /// The `go.mod` the command was called on: always a target.
    called_on: Option<PathBuf>,
    /// The file open in the editor: the `go.mod` above it is the target unless the command was called on one.
    active: Option<PathBuf>,
    targets: Vec<PathBuf>,
    query: Entity<InputState>,
    /// The query of the search the rows below answer.
    searched: String,
    hits: Vec<GoModuleHit>,
    /// The row the arrow keys are on.
    cursor: Option<usize>,
    /// The row whose versions are listed.
    chosen: Option<usize>,
    versions: Entity<SelectState<Vec<Pick>>>,
    listed: Vec<String>,
    target: Entity<SelectState<Vec<Pick>>>,
    note: Option<(String, bool)>,
    working: Option<Work>,
    request: Option<RequestId>,
    generation: u64,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

fn shown(root: &Path, go_mod: &Path) -> String {
    go_mod.strip_prefix(root).unwrap_or(go_mod).to_string_lossy().replace('\\', "/")
}

impl GoAddDialog {
    fn new(
        backend: Backend,
        root: PathBuf,
        called_on: Option<PathBuf>,
        active: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let targets: Vec<PathBuf> = called_on.iter().cloned().collect();
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder(locale::text("Search public Go modules or type a module path"))
        });
        query.update(cx, |q, cx| q.focus(window, cx));
        let picks: Vec<Pick> = targets
            .iter()
            .map(|t| Pick { value: t.to_string_lossy().into_owned(), title: shown(&root, t).into() })
            .collect();
        let at = (!picks.is_empty()).then_some(IndexPath::new(0));
        let target = cx.new(|cx| SelectState::new(picks, at, window, cx));
        let versions = cx.new(|cx| SelectState::new(Vec::<Pick>::new(), None, window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.enter(window, cx),
                InputEvent::Change => {
                    this.cursor = None;
                    cx.notify();
                }
                _ => {}
            }),
            cx.subscribe(&versions, |_, _, _: &SelectEvent<Vec<Pick>>, cx| cx.notify()),
            cx.subscribe_in(&target, window, |this, _, _: &SelectEvent<Vec<Pick>>, window, cx| {
                this.load_versions(true, window, cx)
            }),
        ];
        Self {
            backend,
            root,
            called_on,
            active,
            targets,
            query,
            searched: String::new(),
            hits: Vec::new(),
            cursor: None,
            chosen: None,
            versions,
            listed: Vec::new(),
            target,
            note: None,
            working: None,
            request: None,
            generation: 0,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        }
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.query.read(cx).focus_handle(cx)
    }

    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |q, cx| q.set_value(text.to_owned(), window, cx));
    }

    pub fn hits(&self) -> &[GoModuleHit] {
        &self.hits
    }

    /// The line under the search: a refusal or an error.
    pub fn message(&self) -> Option<&str> {
        self.note.as_ref().map(|(text, _)| text.as_str())
    }

    /// The `go.mod` files the Add to list offers; the background search adds to it.
    pub fn targets(&self) -> &[PathBuf] {
        &self.targets
    }

    pub fn busy(&self) -> bool {
        self.working.is_some()
    }

    /// The versions of the chosen module, newest first.
    pub fn versions(&self) -> &[String] {
        &self.listed
    }

    pub fn version(&self, cx: &App) -> Option<String> {
        self.versions.read(cx).selected_value().cloned()
    }

    pub fn target_choice(&self, cx: &App) -> Option<PathBuf> {
        self.target.read(cx).selected_value().map(PathBuf::from)
    }

    /// The command Add would run.
    pub fn command(&self, cx: &App) -> Option<RunConfig> {
        let hit = self.hits.get(self.chosen?)?;
        let version = self.versions.read(cx).selected_value()?;
        let target = self.target.read(cx).selected_value()?;
        golang::get_command(Path::new(target), &hit.module, version)
    }

    fn cancel(&mut self) {
        if let Some(request) = self.request.take() {
            self.backend.host.cancel_request(request);
        }
    }

    /// Enter: the row the arrows are on when the rows answer this query, else a search.
    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.query.read(cx).value().trim().to_owned();
        match self.cursor {
            Some(i) if typed == self.searched && i < self.hits.len() => self.choose(i, window, cx),
            _ => self.search(window, cx),
        }
    }

    /// Asks pkg.go.dev, or says why Go's settings forbid it.
    pub fn search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.cancel();
        self.generation += 1;
        let generation = self.generation;
        self.working = Some(Work::Searching);
        self.note = None;
        self.hits.clear();
        self.cursor = None;
        self.chosen = None;
        self.searched = query.clone();
        self.listed.clear();
        self.versions.update(cx, |v, cx| v.set_items(Vec::new(), window, cx));
        let request = RequestId::next();
        self.request = Some(request);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::go_modules::go_module_search(&host, &w, query, request).await
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.working = None;
                this.request = None;
                match found {
                    Ok(found) => {
                        this.note = found.refused.map(|why| (why, true));
                        this.hits = found.hits;
                        if this.hits.len() == 1 && this.hits[0].private {
                            this.choose(0, window, cx);
                        }
                    }
                    Err(e) => this.note = Some((e.message, false)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The module of row `i`: `go list` is asked for its versions.
    pub fn choose(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i >= self.hits.len() {
            return;
        }
        self.cursor = Some(i);
        self.chosen = Some(i);
        self.load_versions(false, window, cx);
    }

    /// Asks `go list` for the versions of the chosen module with the settings of the chosen `go.mod`.
    fn load_versions(&mut self, keep: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.chosen.and_then(|i| self.hits.get(i)) else { return };
        let module = hit.module.clone();
        let kept = self.version(cx).filter(|_| keep);
        self.cancel();
        self.generation += 1;
        let generation = self.generation;
        self.working = None;
        self.note = None;
        self.listed.clear();
        self.versions.update(cx, |v, cx| v.set_items(Vec::new(), window, cx));
        let Some(go_mod) = self.target_choice(cx) else { return cx.notify() };
        self.working = Some(Work::Versions);
        let request = RequestId::next();
        self.request = Some(request);
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::go_modules::go_module_versions(&host, &w, module, go_mod, request).await
        });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let found = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                this.working = None;
                this.request = None;
                match found {
                    Ok(found) if found.versions.is_empty() => {
                        this.note = Some((locale::text("This module has no tagged versions.").to_string(), true));
                    }
                    Ok(found) => {
                        this.listed = found.versions.clone();
                        let items: Vec<Pick> = found.versions.iter().cloned().map(Pick::of).collect();
                        let version = kept.filter(|v| found.versions.contains(v)).or(found.preselected);
                        this.versions.update(cx, |v, cx| {
                            v.set_items(items, window, cx);
                            if let Some(version) = &version {
                                v.set_selected_value(version, window, cx);
                            }
                        });
                    }
                    Err(e) => this.note = Some((e.message, false)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The `go.mod` files found below the root, in the background: they join the one the command was called on.
    fn scan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let found = cx.background_spawn(async move { go_mods(&root) });
        cx.spawn_in(window, async move |this, cx| {
            let found = found.await;
            this.update_in(cx, |this, window, cx| this.set_targets(found, window, cx)).ok();
        })
        .detach();
    }

    fn set_targets(&mut self, mut targets: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        targets.extend(self.called_on.clone());
        targets.sort();
        targets.dedup();
        if targets.is_empty() {
            self.note = Some((locale::text("There is no go.mod in the project.").to_string(), true));
            return cx.notify();
        }
        let picks: Vec<Pick> = targets
            .iter()
            .map(|t| Pick { value: t.to_string_lossy().into_owned(), title: shown(&self.root, t).into() })
            .collect();
        self.targets = targets;
        self.target.update(cx, |t, cx| t.set_items(picks, window, cx));
        if self.target_choice(cx).is_none() {
            let above = |path: &Path| {
                path.ancestors().skip(1).find_map(|a| self.targets.iter().position(|t| *t == a.join("go.mod")))
            };
            let at = self
                .called_on
                .as_deref()
                .and_then(|p| self.targets.iter().position(|t| t == p))
                .or_else(|| self.active.as_deref().and_then(above))
                .or_else(|| (self.targets.len() == 1).then_some(0));
            if let Some(at) = at {
                self.target.update(cx, |t, cx| t.set_selected_index(Some(IndexPath::new(at)), window, cx));
                self.load_versions(false, window, cx);
            }
        }
        cx.notify();
    }

    pub fn pick_version(&mut self, version: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.versions.update(cx, |v, cx| v.set_selected_value(&version.to_owned(), window, cx));
    }

    pub fn pick_target(&mut self, go_mod: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let value = go_mod.to_string_lossy().into_owned();
        self.target.update(cx, |t, cx| t.set_selected_value(&value, window, cx));
        self.load_versions(true, window, cx);
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.hits.is_empty() {
            return;
        }
        let n = self.hits.len() as isize;
        self.cursor = Some(match self.cursor {
            None if by > 0 => 0,
            None => (n - 1) as usize,
            Some(at) => (at as isize + by).rem_euclid(n) as usize,
        });
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.cancel();
        cx.emit(GoAddEvent::Close);
    }

    pub fn add(&mut self, cx: &mut Context<Self>) {
        if self.command(cx).is_none() || self.working.is_some() {
            return;
        }
        let module = self.hits[self.chosen.unwrap_or_default()].module.clone();
        let version = self.versions.read(cx).selected_value().cloned().unwrap_or_default();
        let go_mod = self.target_choice(cx).unwrap_or_default();
        self.cancel();
        cx.emit(GoAddEvent::Add { go_mod, module, version, targets: self.targets.clone() });
    }
}

impl Drop for GoAddDialog {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Render for GoAddDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let rows: Vec<AnyElement> = self
            .hits
            .iter()
            .enumerate()
            .map(|(i, hit)| {
                let detail = if hit.private { locale::text("private").to_string() } else { hit.version.clone() };
                div()
                    .id(("go-add-row", i))
                    .debug_selector(move || format!("go-add-row-{i}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .when(self.cursor == Some(i), |r| r.bg(p.selected))
                    .when(self.cursor != Some(i), |r| r.hover(|r| r.bg(p.hover)))
                    .when(self.chosen == Some(i), |r| r.font_weight(FontWeight::SEMIBOLD))
                    .child(div().flex_none().child(hit.module.clone()))
                    .child(div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(detail))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(hit.synopsis.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.choose(i, window, cx)))
                    .into_any_element()
            })
            .collect();
        let status = match self.working {
            Some(Work::Searching) => Some(locale::text("Searching\u{2026}")),
            Some(Work::Versions) => Some(locale::text("Loading versions\u{2026}")),
            None => None,
        };
        let command = self.command(cx);
        let preview = match &command {
            Some(config) => {
                let folder = config.cwd.as_ref().map(|c| shown(&self.root, &c.0)).unwrap_or_default();
                let folder = if folder.is_empty() { ".".to_owned() } else { folder };
                div()
                    .id("go-add-preview")
                    .debug_selector(|| "go-add-preview".to_owned())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(p.fg_strong)
                            .child(golang::command_line(config)),
                    )
                    .child(dialog_hint(format!("{}: {folder}", locale::text("Folder")), cx))
            }
            None => div().id("go-add-preview").child(dialog_hint(
                locale::text("Choose a module, a version and a go.mod to see the command.").to_string(),
                cx,
            )),
        };
        let label = |text: &'static str| div().w(px(70.)).flex_none().text_color(p.fg_muted).child(locale::text(text));
        let body = div()
            .key_context("QuickOpen")
            .on_action(cx.listener(|this, _: &QuickUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &QuickDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &QuickClose, _, cx| this.close(cx)))
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(dialog_hint(locale::text("The search asks pkg.go.dev with the text you typed.").to_string(), cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(div().flex_1().debug_selector(|| "go-add-query".to_owned()).child(Input::new(&self.query)))
                    .child(
                        Button::new("go-add-search")
                            .small()
                            .label(locale::text("Search"))
                            .on_click(cx.listener(|this, _, window, cx| this.search(window, cx))),
                    ),
            )
            .when_some(self.note.clone(), |d, (text, refused)| {
                d.child(
                    div()
                        .id("go-add-note")
                        .debug_selector(|| "go-add-note".to_owned())
                        .text_size(metrics::fs_small())
                        .text_color(if refused { p.warning } else { p.danger })
                        .child(text),
                )
            })
            .when_some(status, |d, text| d.child(dialog_hint(text.to_string(), cx)))
            .when(!self.hits.is_empty(), |d| {
                d.child(
                    div()
                        .id("go-add-results")
                        .max_h(px(200.))
                        .overflow_y_scroll()
                        .border_1()
                        .border_color(p.border)
                        .rounded(metrics::control_radius())
                        .p_1()
                        .children(rows),
                )
            })
            .child(div().flex().flex_row().items_center().gap_2().child(label("Version")).child(div().flex_1().child(
                Select::new(&self.versions).placeholder(locale::text(
                    if self.chosen.is_some() && self.target_choice(cx).is_none() {
                        "Choose a go.mod first"
                    } else {
                        "Choose a version"
                    },
                )),
            )))
            .child(
                div().flex().flex_row().items_center().gap_2().child(label("Add to")).child(
                    div().flex_1().child(Select::new(&self.target).placeholder(locale::text("Choose a go.mod"))),
                ),
            )
            .child(preview);
        let buttons = vec![
            Button::new("go-add-cancel")
                .small()
                .label(locale::text("Cancel"))
                .on_click(cx.listener(|this, _, _, cx| this.close(cx)))
                .into_any_element(),
            Button::new("go-add-run")
                .small()
                .primary()
                .label(locale::text("Add"))
                .disabled(command.is_none() || self.working.is_some())
                .on_click(cx.listener(|this, _, _, cx| this.add(cx)))
                .into_any_element(),
        ];
        let weak = cx.entity().downgrade();
        crate::dialog::modal(
            "go-add",
            locale::text("Add Go Module"),
            px(560.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                weak.update(cx, |this, cx| this.close(cx)).ok();
            },
            cx,
        )
    }
}

fn dialog_hint(text: String, cx: &App) -> Div {
    crate::dialog::hint(text, cx)
}

/// The `go.mod` files of the modules of the project: those of its `go.work`, else the ones found below the root.
pub fn go_mods(root: &Path) -> Vec<PathBuf> {
    let dirs = match std::fs::read_to_string(root.join("go.work")) {
        Ok(work) => {
            ide_core::go::work_modules(&work).iter().map(|m| golang::local(root, &m.to_string_lossy())).collect()
        }
        Err(_) => ide_core::project_roots::discover_matching(root, ide_core::project_roots::SEARCH_DEPTH, false, |d| {
            d.join("go.mod").is_file()
        }),
    };
    let mut mods: Vec<PathBuf> = dirs.into_iter().map(|d| d.join("go.mod")).filter(|m| m.is_file()).collect();
    mods.sort();
    mods.dedup();
    mods
}

/// The manifests a `go get` may touch: the `go.mod` and `go.sum` of every module, `go.work` and `go.work.sum`.
fn manifest_files(root: &Path, mods: &[PathBuf]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = mods.iter().flat_map(|m| [m.clone(), m.with_file_name("go.sum")]).collect();
    files.extend([root.join("go.work"), root.join("go.work.sum")]);
    files
}

/// Opens the dialog. `from` is the file the command was called on: when it is a `go.mod` it is the target, else the
/// `go.mod` above the active file is. The other `go.mod` files of the project are looked for in the background.
pub fn open(ws: &mut Workspace, from: Option<PathBuf>, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let called_on = from.filter(|p| p.file_name().is_some_and(|n| n == "go.mod"));
    let active = ws.active_editor(cx).map(|v| v.read(cx).path.clone());
    let backend = ws.backend().clone();
    let dialog = cx.new(|cx| GoAddDialog::new(backend, root, called_on, active, window, cx));
    dialog.update(cx, |d, cx| d.scan(window, cx));
    cx.subscribe_in(&dialog, window, |ws, _, event: &GoAddEvent, window, cx| {
        ws.close_dialog(window, cx);
        if let GoAddEvent::Add { go_mod, module, version, targets } = event {
            start(ws, go_mod.clone(), module.clone(), version.clone(), targets, window.window_handle(), cx);
        }
    })
    .detach();
    let focus = dialog.read(cx).focus_handle(cx);
    ws.show_dialog(dialog.into(), Some(focus), window, cx);
}

struct Add {
    config: RunConfig,
    root: PathBuf,
    files: Vec<PathBuf>,
    go_mod: PathBuf,
    module: String,
    version: String,
    window: AnyWindowHandle,
}

fn start(
    ws: &mut Workspace,
    go_mod: PathBuf,
    module: String,
    version: String,
    targets: &[PathBuf],
    window: AnyWindowHandle,
    cx: &mut Context<Workspace>,
) {
    let (Some(root), Some(config)) =
        (ws.project().map(|p| p.root.clone()), golang::get_command(&go_mod, &module, &version))
    else {
        return;
    };
    let mut files = manifest_files(&root, targets);
    if !files.contains(&go_mod) {
        files.extend([go_mod.clone(), go_mod.with_file_name("go.sum")]);
    }
    let add = Add { config, root, files, go_mod, module, version, window };
    // The files are read once the editors have written their changes: what the run did is measured against them.
    let editors = ws.editors().clone();
    if editors.read(cx).to_save(cx).is_empty() {
        return run(ws, add, cx);
    }
    let weak = cx.weak_entity();
    editors.update(cx, |e, cx| {
        e.save_all_then(
            move |_, cx| {
                weak.update(cx, |ws, cx| run(ws, add, cx)).ok();
            },
            cx,
        )
    });
}

fn run(ws: &mut Workspace, add: Add, cx: &mut Context<Workspace>) {
    let before = snapshot(add.files.clone());
    let config = add.config.clone();
    let weak = cx.weak_entity();
    ws.run_config_then(
        config,
        move |_, exit, cx| {
            // After the update that ended the run: the question needs the window.
            cx.defer(move |cx| {
                add.window
                    .update(cx, |_, window, cx| {
                        weak.update(cx, |ws, cx| finished(ws, add, before, exit, window, cx)).ok();
                    })
                    .ok();
            });
        },
        cx,
    );
}

fn finished(
    ws: &mut Workspace,
    add: Add,
    before: Manifests,
    exit: Option<crate::run::Exit>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    // The module may be in go.mod already and only be missing from the cache: no manifest tells the views.
    ws.tree().update(cx, |t, cx| t.go_modules_changed(cx));
    let after = snapshot(add.files.clone());
    let what = format!("{}@{}", add.module, add.version);
    if !exit.is_some_and(|e| e.code == Some(0) && !e.stopped) {
        let why = if exit.is_some_and(|e| e.stopped) { "was stopped" } else { "failed" };
        let left = changed(&before, &after);
        if left.is_empty() {
            return ws.notify(Level::Warning, format!("go get {what} {why}; no file was changed."), cx);
        }
        let names: Vec<_> = left.iter().map(|f| shown(&add.root, f)).collect();
        let body = format!(
            "go get {what} {why}.\n{}\n{}",
            locale::text(
                "These files changed during the run. Restore puts back what they held before it and also removes edits made to them in that time, unless a file was edited after this question."
            ),
            names.join("\n")
        );
        ws.notify(Level::Warning, format!("go get {what} {why}; changed during the run: {}.", names.join(", ")), cx);
        let this = cx.entity();
        let root = add.root;
        let prompt = Prompt {
            title: "Add Go Module".into(),
            body,
            input: None,
            choices: vec![
                Choice::new("Restore", move |_, _, cx| {
                    let text = match restore(&before, &after) {
                        Ok(files) if files.is_empty() => {
                            (Level::Warning, "Nothing was restored: the files were edited since.".to_owned())
                        }
                        Ok(files) => {
                            let names: Vec<_> = files.iter().map(|f| shown(&root, f)).collect();
                            (Level::Info, format!("Restored {}.", names.join(", ")))
                        }
                        Err(e) => (Level::Error, format!("Cannot restore the files: {e}")),
                    };
                    this.update(cx, |ws, cx| ws.notify(text.0, text.1, cx));
                })
                .primary(),
                Choice::new("Keep", |_, _, _| {}),
            ],
        };
        return ws.overlay().update(cx, |o, cx| o.ask(prompt, window, cx));
    }
    let found = compare(&before, &after, &add.root, &add.go_mod, &add.module, &add.version);
    let file = shown(&add.root, &add.go_mod);
    if found.unexpected.is_empty() {
        ws.notify(Level::Info, format!("Added {what} to {file}."), cx);
    } else {
        let list = found.unexpected.join("; ");
        ws.notify(Level::Warning, format!("go get {what} in {file} also changed: {list}."), cx);
    }
}
