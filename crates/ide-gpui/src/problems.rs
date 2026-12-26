//! The problems tool window: diagnostics of every file, grouped by file.

use crate::backend::Backend;
use crate::ctxpop;
use crate::editor::EditorArea;
use crate::lsp::{Intel, IntelEvent};
use crate::theme::{self, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{Diagnostic, Pos, Severity};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The problems of every file with the same problem (place, severity, message) listed once: what the build and a
/// language server both report is one problem, as in the web's `mergedSources`.
pub fn distinct(files: Vec<(PathBuf, Vec<Diagnostic>)>) -> Vec<(PathBuf, Vec<Diagnostic>)> {
    files
        .into_iter()
        .map(|(path, list)| {
            let mut seen = HashSet::new();
            let list = list.into_iter().filter(|d| seen.insert((d.range, d.severity, d.message.clone()))).collect();
            (path, list)
        })
        .collect()
}

/// Whether the problem at `line` of `path` was reported for an older text of its open tab: an edit since touched
/// its line or changed the line count above it. The next analysis brings it up to date.
pub fn out_of_date(editors: &EditorArea, path: &Path, line: u32, cx: &App) -> bool {
    editors.tabs().iter().any(|t| t.read(cx).path == path && !t.read(cx).diagnostic_current(line, None))
}

/// A merged row is current if any of its producers has confirmed it since the edit.
fn stale_rows(
    editors: &EditorArea,
    intel: &Intel,
    path: &Path,
    cx: &App,
) -> HashSet<(ide_core::Range, Severity, String)> {
    let mut stale = HashSet::new();
    let Some(view) = editors.tabs().iter().map(|t| t.read(cx)).find(|v| v.path == path) else { return stale };
    if !view.has_stale_reports() {
        return stale;
    }
    let mut current = HashSet::new();
    for (source, d) in intel.reports(path) {
        let key = (d.range, d.severity, d.message);
        if view.diagnostic_current(d.range.start.line, Some(source)) {
            current.insert(key);
        } else {
            stale.insert(key);
        }
    }
    stale.retain(|key| !current.contains(key));
    stale
}

/// Errors and warnings over every file, each problem once.
pub fn counts(intel: &Intel) -> (usize, usize) {
    intel.counts()
}

/// The number on the File tab: errors and warnings of that file, as the web counts them (no hints or infos).
pub fn in_file_count(all: &[(PathBuf, Vec<Diagnostic>)], file: &Path) -> usize {
    all.iter()
        .filter(|(f, _)| f == file)
        .flat_map(|(_, d)| d)
        .filter(|d| matches!(d.severity, Severity::Error | Severity::Warning))
        .count()
}

actions!(problems, [ShowQuickFixes]);

const OPTION_SORT: usize = 0;
const OPTION_SEVERITY: usize = 1;
const OPTION_NAME: usize = 2;
const OPTION_PREVIEW: usize = 3;
const OPTION_AUTOSCROLL: usize = 4;
const OPTION_TSC_WATCH: usize = 5;
const OPTION_BY_INSPECTION: usize = 6;

/// Rows drawn; the rest is counted in the header.
const MAX_ROWS: usize = 500;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    File,
    Project,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opt {
    Errors,
    Warnings,
    Infos,
    BySeverity,
    ByName,
    ByInspection,
    Preview,
    Autoscroll,
}

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub errors: bool,
    pub warnings: bool,
    pub infos: bool,
    pub by_severity: bool,
    pub by_name: bool,
    pub by_inspection: bool,
    pub preview: bool,
    pub autoscroll: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            errors: true,
            warnings: true,
            infos: true,
            by_severity: false,
            by_name: false,
            by_inspection: false,
            preview: false,
            autoscroll: true,
        }
    }
}

type FileProblems = (PathBuf, Vec<Problem>);

fn rank(severity: Severity) -> u8 {
    match severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Info => 2,
        Severity::Hint => 3,
    }
}

/// What a tab shows: the files with their problems after the severity filters and the sort options.
pub fn arrange(
    files: Vec<(PathBuf, Vec<Diagnostic>)>,
    tab: Tab,
    active: Option<&Path>,
    o: &Options,
) -> Vec<FileProblems> {
    let shown = |d: &Diagnostic| match d.severity {
        Severity::Error => o.errors,
        Severity::Warning => o.warnings,
        _ => o.infos,
    };
    let mut out: Vec<FileProblems> = files
        .into_iter()
        .filter(|(path, _)| tab == Tab::Project || active == Some(path.as_path()))
        .map(|(path, items)| (path, group(items.into_iter().filter(shown).collect())))
        .filter(|(_, items)| !items.is_empty())
        .collect();
    out.sort_by(|a, b| a.0.cmp(&b.0));
    if o.by_severity {
        out.sort_by_key(|(_, items)| items.iter().map(|(d, _)| rank(d.severity)).min());
    }
    for (_, items) in &mut out {
        if o.by_name {
            items.sort_by(|a, b| a.0.message.cmp(&b.0.message));
        }
        if o.by_severity {
            items.sort_by_key(|(d, _)| rank(d.severity));
        }
    }
    out
}

type Problem = (Diagnostic, Vec<Diagnostic>);

/// The inspection that reported `d`: its source and code ("eslint no-unused-vars"), or neither.
fn inspection(d: &Diagnostic) -> Option<String> {
    let parts = [d.source.as_deref(), d.code.as_deref()];
    let name = parts.into_iter().flatten().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ");
    (!name.is_empty()).then_some(name)
}

/// `items` under the inspection that reported them, in the order of each inspection's first problem; the problems
/// no inspection names stay together without a head.
pub fn by_inspection(items: Vec<Problem>) -> Vec<(Option<String>, Vec<Problem>)> {
    let mut out: Vec<(Option<String>, Vec<Problem>)> = Vec::new();
    for item in items {
        let name = inspection(&item.0);
        match out.iter_mut().find(|(n, _)| *n == name) {
            Some((_, list)) => list.push(item),
            None => out.push((name, vec![item])),
        }
    }
    out
}

/// "2 errors, 1 warning" for the problems of an inspection.
fn severity_counts(items: &[Problem]) -> String {
    let typos = items.iter().filter(|(d, _)| crate::lsp::is_typo(d)).count();
    let count =
        |of: fn(Severity) -> bool| items.iter().filter(|(d, _)| of(d.severity) && !crate::lsp::is_typo(d)).count();
    [
        (count(|s| s == Severity::Error), "1 error", "{count} errors"),
        (count(|s| s == Severity::Warning), "1 warning", "{count} warnings"),
        (count(|s| matches!(s, Severity::Info | Severity::Hint)), "1 info", "{count} infos"),
        (typos, "1 typo", "{count} typos"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, one, many)| crate::locale::message(if n == 1 { one } else { many }, "count", &n.to_string()))
    .collect::<Vec<_>>()
    .join(", ")
}

struct Preview {
    first: u32,
    hit: u32,
    lines: Vec<String>,
}

pub struct ProblemsPanel {
    backend: Backend,
    intel: Entity<Intel>,
    editors: Entity<EditorArea>,
    tab: Tab,
    options: Options,
    collapsed: HashSet<PathBuf>,
    /// Inspections folded under their file.
    folded: HashSet<(PathBuf, String)>,
    selected: Option<(PathBuf, Pos)>,
    /// Message and code of the selected problem, to find it again when the diagnostics change.
    selected_diag: Option<(String, Option<String>)>,
    /// The row that was clicked, with its range: problems can share a position, a message and a code.
    clicked: Option<Diagnostic>,
    menu: Option<Point<Pixels>>,
    row_menu: Option<(PathBuf, Pos, Point<Pixels>)>,
    focus: FocusHandle,
    preview: Option<Preview>,
    task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl ProblemsPanel {
    pub fn new(backend: Backend, intel: Entity<Intel>, editors: Entity<EditorArea>, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.subscribe(&intel, |this, _, event: &IntelEvent, cx| {
                if let IntelEvent::Diagnostics(path, _) = event {
                    this.refind_selected(path, cx);
                    cx.notify();
                }
            }),
            cx.observe(&editors, |_, _, cx| cx.notify()),
        ];
        Self {
            backend,
            intel,
            editors,
            tab: Tab::File,
            options: Options::default(),
            collapsed: HashSet::new(),
            folded: HashSet::new(),
            selected: None,
            selected_diag: None,
            clicked: None,
            menu: None,
            row_menu: None,
            focus: cx.focus_handle(),
            preview: None,
            task: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn options(&self) -> Options {
        self.options
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        self.tab = tab;
        cx.notify();
    }

    pub fn toggle(&mut self, opt: Opt, cx: &mut Context<Self>) {
        let o = &mut self.options;
        let flag = match opt {
            Opt::Errors => &mut o.errors,
            Opt::Warnings => &mut o.warnings,
            Opt::Infos => &mut o.infos,
            Opt::BySeverity => &mut o.by_severity,
            Opt::ByName => &mut o.by_name,
            Opt::ByInspection => &mut o.by_inspection,
            Opt::Preview => &mut o.preview,
            Opt::Autoscroll => &mut o.autoscroll,
        };
        *flag = !*flag;
        cx.notify();
    }

    /// Problems › TypeScript project errors: the project's own `tsc --watch` (a project setting).
    pub fn tsc_watch(&self) -> bool {
        self.backend
            .host
            .project(&self.backend.window)
            .is_ok_and(|p| p.settings.effective().languages.typescript.watch_problems)
    }

    pub fn set_tsc_watch(&mut self, on: bool, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, move |host, w| async move {
            use ide_workspace::SettingsScope::Project;
            ide_host::ops::project::settings_set(
                &host,
                &w,
                Project,
                "languages.typescript.watchProblems".into(),
                on.to_string(),
            )
            .map(drop)
        });
        let overlay = self.editors.read(cx).overlay().clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                let text = format!("TypeScript Project Errors not saved: {}", e.message);
                overlay.update(cx, |o, cx| o.notify(crate::prompt::Level::Error, text, cx));
            }
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
        cx.notify();
    }

    pub fn collapse_all(&mut self, collapse: bool, cx: &mut Context<Self>) {
        let files = if collapse { self.arranged(cx) } else { Vec::new() };
        self.folded = files
            .iter()
            .filter(|_| self.options.by_inspection)
            .flat_map(|(path, items)| items.iter().filter_map(|(d, _)| Some((path.clone(), inspection(d)?))))
            .collect();
        self.collapsed = files.into_iter().map(|(p, _)| p).collect();
        cx.notify();
    }

    #[cfg(feature = "test-support")]
    pub fn stale_messages(&self, path: &Path, cx: &App) -> Vec<String> {
        stale_rows(self.editors.read(cx), self.intel.read(cx), path, cx)
            .into_iter()
            .map(|(_, _, message)| message)
            .collect()
    }

    pub fn collapsed_count(&self) -> usize {
        self.collapsed.len()
    }

    pub fn selected(&self) -> Option<(PathBuf, Pos)> {
        self.selected.clone()
    }

    /// The row the panel's own selection means, while the panel has the focus: path, start, message, code and,
    /// when the row was clicked, its range.
    #[allow(clippy::type_complexity)]
    pub fn focused_row(
        &self,
        window: &Window,
        cx: &App,
    ) -> Option<(PathBuf, Pos, String, Option<String>, Option<ide_core::Range>)> {
        let ((path, pos), (message, code)) = self.selected.clone().zip(self.selected_diag.clone())?;
        let range = self.clicked.as_ref().filter(|d| d.range.start == pos && d.message == message && d.code == code);
        self.focus.contains_focused(window, cx).then_some((path, pos, message, code, range.map(|d| d.range)))
    }

    pub fn preview_lines(&self) -> Vec<String> {
        self.preview.as_ref().map(|p| p.lines.clone()).unwrap_or_default()
    }

    /// The files and problems the current tab and filters show.
    pub fn arranged(&self, cx: &App) -> Vec<FileProblems> {
        let active = self.editors.read(cx).active().map(|v| v.read(cx).path.clone());
        arrange(distinct(self.intel.read(cx).files()), self.tab, active.as_deref(), &self.options)
    }

    fn remember(&mut self, cx: &App) {
        self.selected_diag = self.selected.as_ref().and_then(|(path, pos)| {
            let d = self.intel.read(cx).diagnostics_for(path).into_iter().find(|d| d.range.start == *pos)?;
            Some((d.message, d.code))
        });
    }

    /// The selected problem moves with its diagnostic, or the selection goes when the problem is gone.
    fn refind_selected(&mut self, path: &Path, cx: &App) {
        let Some((target, pos)) = self.selected.clone().filter(|(p, _)| p == path) else { return };
        let found = self.selected_diag.as_ref().and_then(|(message, code)| {
            let same = |d: &&Diagnostic| d.message == *message && d.code == *code;
            let all = self.intel.read(cx).diagnostics_for(path);
            all.iter()
                .filter(same)
                .map(|d| d.range.start)
                .min_by_key(|s| (s.line.abs_diff(pos.line), s.col.abs_diff(pos.col)))
        });
        self.selected = found.map(|p| (target, p));
        if found.is_none() {
            self.selected_diag = None;
        }
    }

    /// Opens the file at the problem and lists the code actions there, as alt-enter does in the editor.
    pub fn show_quick_fixes(&mut self, path: PathBuf, pos: Pos, cx: &mut Context<Self>) {
        self.selected = Some((path.clone(), pos));
        self.remember(cx);
        self.intel.update(cx, |i, cx| i.quick_fixes(path, pos, cx));
        cx.notify();
    }

    pub fn select(&mut self, path: PathBuf, pos: Pos, cx: &mut Context<Self>) {
        self.clicked = None;
        self.selected = Some((path.clone(), pos));
        self.remember(cx);
        if self.options.autoscroll {
            self.intel.update(cx, |i, cx| i.open(path.clone(), Some(pos), cx));
        }
        if self.options.preview {
            let first = pos.line.saturating_sub(4);
            let host = self.backend.host.clone();
            let read = cx.background_spawn(async move {
                let text = crate::backend::read_text(&host, &path).unwrap_or_default();
                text.lines()
                    .skip(first as usize)
                    .take((pos.line - first + 8) as usize)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            });
            self.task = Some(cx.spawn(async move |this, cx| {
                let lines = read.await;
                this.update(cx, |this, cx| {
                    this.preview = Some(Preview { first, hit: pos.line, lines });
                    cx.notify();
                })
                .ok();
            }));
        }
        cx.notify();
    }

    fn button(
        &self,
        id: &'static str,
        name: &'static str,
        pressed: bool,
        p: &theme::Palette,
        cx: &App,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .size(px(22.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(pressed, |d| d.bg(p.selected))
            .hover(|d| d.bg(p.hover))
            .child(crate::icons::icon(name, metrics::ICON, cx))
    }
}

/// Hints (a language server's "expected due to this") belong to the problem next to them; they are
/// notes under it, not problems of their own. A file with nothing but hints lists them as they are.
pub fn group(mut items: Vec<Diagnostic>) -> Vec<(Diagnostic, Vec<Diagnostic>)> {
    items.sort_by_key(|d| (d.range.start.line, d.range.start.col));
    let (hints, primary): (Vec<_>, Vec<_>) = items.into_iter().partition(|d| d.severity == Severity::Hint);
    if primary.is_empty() {
        return hints.into_iter().map(|h| (h, Vec::new())).collect();
    }
    let mut groups: Vec<(Diagnostic, Vec<Diagnostic>)> = primary.into_iter().map(|d| (d, Vec::new())).collect();
    for hint in hints {
        let line = hint.range.start.line as i64;
        let nearest = groups
            .iter()
            .enumerate()
            .min_by_key(|(_, (d, _))| (line - d.range.start.line as i64).abs())
            .map_or(0, |(i, _)| i);
        groups[nearest].1.push(hint);
    }
    groups
}

/// The path as the project shows it: relative to the root, or as it is outside the root.
pub fn shown(path: &Path, root: Option<&Path>) -> String {
    let notebook = crate::notebook::cell_target(path).map(|(notebook, _)| notebook);
    let path = notebook.as_deref().unwrap_or(path);
    root.and_then(|root| path.strip_prefix(root).ok()).unwrap_or(path).display().to_string()
}

fn mark(d: &Diagnostic) -> &'static str {
    match d.severity {
        _ if crate::lsp::is_typo(d) => "T",
        Severity::Error => "E",
        Severity::Warning => "W",
        Severity::Info => "I",
        Severity::Hint => "H",
    }
}

impl Render for ProblemsPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = self.backend.host.project_root(&self.backend.window).ok();
        let (danger, warning, muted, list_hover) = {
            let t = cx.theme();
            (t.danger, t.warning, t.muted_foreground, t.list_hover)
        };
        let p = *theme::palette(cx);
        let (all, (errors, _)) = {
            let intel = self.intel.read(cx);
            (distinct(intel.files()), counts(intel))
        };
        let active = self.editors.read(cx).active().map(|v| v.read(cx).path.clone());
        let in_file = active.as_deref().map_or(0, |a| in_file_count(&all, a));
        let files = arrange(all, self.tab, active.as_deref(), &self.options);
        let o = self.options;
        let tab = |id: &'static str, label: String, mine: Tab, count: usize, cx: &mut Context<Self>| {
            div()
                .id(id)
                .px_2()
                .h(px(24.))
                .flex()
                .items_center()
                .gap_1()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(self.tab == mine, |d| d.bg(p.selected))
                .child(label)
                .when(count > 0, |d| d.child(div().text_color(p.fg_secondary).child(count.to_string())))
                .on_click(cx.listener(move |this, _, _, cx| this.set_tab(mine, cx)))
        };
        let file_label = match &active {
            Some(a) => format!("File {}", a.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()),
            None => "File".into(),
        };
        let toggle = |id: &'static str, icon: &'static str, opt: Opt, on: bool, cx: &mut Context<Self>| {
            self.button(id, icon, on, &p, cx).on_click(cx.listener(move |this, _, _, cx| this.toggle(opt, cx)))
        };
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .child(tab("tab-file", file_label, Tab::File, in_file, cx))
            .child(tab("tab-project", "Project Errors".into(), Tab::Project, errors, cx))
            .child(div().flex_1())
            .child(
                self.button("expand-all", "expand-all", false, &p, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(false, cx))),
            )
            .child(
                self.button("collapse-all", "collapse-all", false, &p, cx)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all(true, cx))),
            )
            .child(toggle("show-errors", "error", Opt::Errors, o.errors, cx))
            .child(toggle("show-warnings", "warning", Opt::Warnings, o.warnings, cx))
            .child(toggle("show-infos", "info", Opt::Infos, o.infos, cx))
            .child(
                self.button("problems-options", "more", self.menu.is_some(), &p, cx)
                    .debug_selector(|| "problems-options".to_owned())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.menu = Some(window.mouse_position());
                        cx.notify()
                    })),
            );
        let tsc_watch = self.menu.is_some() && self.tsc_watch();
        let menu = self.menu.map(|at| {
            let rows = vec![
                ctxpop::Row::item(OPTION_SORT, "Sort By").when(false),
                ctxpop::Row::item(OPTION_SEVERITY, "Severity").active(o.by_severity),
                ctxpop::Row::item(OPTION_NAME, "Name").active(o.by_name),
                ctxpop::Row::Sep,
                ctxpop::Row::item(OPTION_BY_INSPECTION, "Group by Inspection").active(o.by_inspection),
                ctxpop::Row::Sep,
                ctxpop::Row::item(OPTION_PREVIEW, "Show Preview").active(o.preview),
                ctxpop::Row::item(OPTION_AUTOSCROLL, "Autoscroll to Source").active(o.autoscroll),
                ctxpop::Row::Sep,
                ctxpop::Row::item(OPTION_TSC_WATCH, "TypeScript Project Errors (tsc --watch)")
                    .active(tsc_watch)
                    .when(root.is_some()),
            ];
            let (pick, close) = (cx.entity(), cx.entity());
            ctxpop::menu(
                "problems-menu",
                at,
                &rows,
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            this.menu = None;
                            if id == OPTION_TSC_WATCH {
                                return this.set_tsc_watch(!tsc_watch, cx);
                            }
                            let opt = match id {
                                OPTION_SEVERITY => Opt::BySeverity,
                                OPTION_NAME => Opt::ByName,
                                OPTION_BY_INSPECTION => Opt::ByInspection,
                                OPTION_PREVIEW => Opt::Preview,
                                _ => Opt::Autoscroll,
                            };
                            this.toggle(opt, cx)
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
        let row_menu = self.row_menu.clone().map(|(path, pos, at)| {
            let (pick, close) = (cx.entity(), cx.entity());
            let mut items = vec![ctxpop::Row::item(0, "Show Quick Fixes").hint(if cfg!(target_os = "macos") {
                "\u{2325}\u{21a9}"
            } else {
                "Alt+Enter"
            })];
            let range = self.clicked.as_ref().map(|d| d.range);
            let row = self.selected_diag.as_ref().map(|(m, c)| (m.as_str(), c.as_deref(), range));
            if crate::detekt::pick(self.intel.read(cx).diagnostics_for(&path), pos, row).is_some() {
                items.push(ctxpop::Row::item(1, "Add to Detekt Baseline\u{2026}"));
            }
            ctxpop::menu(
                "problem-menu",
                at,
                &items,
                move |id| {
                    let (panel, path) = (pick.clone(), path.clone());
                    Box::new(move |_, window, cx| {
                        panel.update(cx, |this, cx| {
                            this.row_menu = None;
                            if id == 0 {
                                this.show_quick_fixes(path.clone(), pos, cx)
                            }
                        });
                        if id == 1 {
                            window.dispatch_action(Box::new(crate::detekt::AddToDetektBaseline), cx);
                        }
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
            .into_any_element()
        });
        let mut rows = Vec::new();
        let mut drawn = 0;
        for (n, (path, items)) in files.into_iter().enumerate() {
            if drawn >= MAX_ROWS {
                break;
            }
            let name = shown(&path, root.as_deref());
            let folded = self.collapsed.contains(&path);
            let key = path.clone();
            rows.push(
                div()
                    .id(("file", n))
                    .px_2()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(if folded { "\u{25b8}" } else { "\u{25be}" })
                    .child(format!("{name} ({})", items.len()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.collapsed.remove(&key) {
                            this.collapsed.insert(key.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if folded {
                continue;
            }
            let stale = stale_rows(self.editors.read(cx), self.intel.read(cx), &path, cx);
            let groups = if o.by_inspection { by_inspection(items) } else { vec![(None, items)] };
            let mut i = 0;
            for (g, (inspection, items)) in groups.into_iter().enumerate() {
                let under = if inspection.is_some() { px(16.) } else { px(0.) };
                if let Some(name) = inspection {
                    let key = (path.clone(), name.clone());
                    let folded = self.folded.contains(&key);
                    rows.push(
                        div()
                            .id(("inspection", n * 100_000 + g))
                            .debug_selector(move || format!("problem-inspection-{n}-{g}"))
                            .pl_6()
                            .pr_2()
                            .flex()
                            .flex_row()
                            .gap_1()
                            .cursor_pointer()
                            .hover(|s| s.bg(list_hover))
                            .child(if folded { "\u{25b8}" } else { "\u{25be}" })
                            .child(div().min_w_0().truncate().child(name))
                            .child(div().flex_none().text_color(muted).child(severity_counts(&items)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.folded.remove(&key) {
                                    this.folded.insert(key.clone());
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                    if folded {
                        i += items.len();
                        continue;
                    }
                }
                for (d, notes) in items {
                    if drawn >= MAX_ROWS {
                        break;
                    }
                    let i = {
                        i += 1;
                        i - 1
                    };
                    drawn += 1;
                    let colour = match d.severity {
                        Severity::Error => danger,
                        Severity::Warning => warning,
                        _ => muted,
                    };
                    let old = !stale.is_empty() && stale.contains(&(d.range, d.severity, d.message.clone()));
                    let open = |pos: Pos, target: PathBuf| {
                        cx.listener(move |this, _: &ClickEvent, window, cx| {
                            window.focus(&this.focus, cx);
                            this.select(target.clone(), pos, cx)
                        })
                    };
                    rows.push(
                        div()
                            .id(("problem", n * 100_000 + i))
                            .pl(px(24.) + under)
                            .pr_2()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .cursor_pointer()
                            .hover(|s| s.bg(list_hover))
                            .when(self.selected.as_ref() == Some(&(path.clone(), d.range.start)), |s| s.bg(p.selected))
                            .child(div().text_color(colour).child(mark(&d)))
                            .child(
                                div()
                                    .flex_1()
                                    .truncate()
                                    .when(old, |d| d.text_color(muted))
                                    .child(d.message.lines().next().unwrap_or_default().to_owned()),
                            )
                            .when(old, |row| {
                                row.child(
                                    div()
                                        .id(("problem-old", n * 100_000 + i))
                                        .debug_selector(|| "problem-out-of-date".to_owned())
                                        .flex_none()
                                        .text_color(muted)
                                        .child("out of date")
                                        .tooltip(theme::tooltip("The file changed here since it was analysed")),
                                )
                            })
                            .child(div().text_color(muted).child(format!(
                                "{}:{}",
                                d.range.start.line + 1,
                                d.range.start.col + 1
                            )))
                            .on_click({
                                let (target, shown) = (path.clone(), d.clone());
                                cx.listener(move |this, _: &ClickEvent, window, cx| {
                                    window.focus(&this.focus, cx);
                                    this.select(target.clone(), shown.range.start, cx);
                                    this.selected_diag = Some((shown.message.clone(), shown.code.clone()));
                                    this.clicked = Some(shown.clone());
                                })
                            })
                            .on_mouse_down(MouseButton::Right, {
                                let (target, pos) = (path.clone(), d.range.start);
                                let row = d.clone();
                                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                                    window.focus(&this.focus, cx);
                                    this.selected = Some((target.clone(), pos));
                                    this.remember(cx);
                                    // Several problems can start at one position: the menu is for this row.
                                    this.selected_diag = Some((row.message.clone(), row.code.clone()));
                                    this.clicked = Some(row.clone());
                                    this.row_menu = Some((target.clone(), pos, e.position));
                                    cx.notify();
                                })
                            })
                            .into_any_element(),
                    );
                    for (k, note) in notes.into_iter().enumerate() {
                        rows.push(
                            div()
                                .id(("note", n * 100_000 + i * 100 + k))
                                .pl(px(48.) + under)
                                .pr_2()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .text_sm()
                                .text_color(muted)
                                .cursor_pointer()
                                .hover(|s| s.bg(list_hover))
                                .child(
                                    div()
                                        .flex_1()
                                        .truncate()
                                        .child(note.message.lines().next().unwrap_or_default().to_owned()),
                                )
                                .child(format!("{}:{}", note.range.start.line + 1, note.range.start.col + 1))
                                .on_click(open(note.range.start, path.clone()))
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        let preview = self.preview.as_ref().filter(|_| o.preview).map(|pv| {
            div().h(px(150.)).flex_none().overflow_hidden().border_t_1().border_color(p.border).children(
                pv.lines.iter().enumerate().map(|(n, text)| {
                    let line = pv.first + n as u32;
                    div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .px_2()
                        .when(line == pv.hit, |d| d.bg(p.selected))
                        .child(div().w(px(36.)).text_color(p.fg_secondary).child((line + 1).to_string()))
                        .child(text.clone())
                }),
            )
        });
        div()
            .id("problems")
            .key_context("ProblemsPanel")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ShowQuickFixes, _, cx| {
                if let Some((path, pos)) = this.selected.clone() {
                    this.show_quick_fixes(path, pos, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .id("problem-rows")
                    .flex_1()
                    .overflow_y_scroll()
                    .when(rows.is_empty(), |d| d.child(div().px_2().child("No problems")))
                    .children(rows),
            )
            .children(preview)
            .children(menu)
            .children(row_menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_core::Range;

    fn diag(line: u32, col: u32, severity: Severity, message: &str) -> Diagnostic {
        Diagnostic {
            range: Range { start: Pos::new(line, col), end: Pos::new(line, col + 1) },
            severity,
            message: message.into(),
            source: None,
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        }
    }

    #[test]
    fn the_file_tab_counts_errors_and_warnings_only() {
        let file = PathBuf::from("/p/main.rs");
        let all = vec![(
            file.clone(),
            vec![
                diag(1, 0, Severity::Error, "e"),
                diag(2, 0, Severity::Warning, "w"),
                diag(3, 0, Severity::Hint, "h"),
                diag(4, 0, Severity::Info, "i"),
            ],
        )];
        assert_eq!(in_file_count(&all, &file), 2);
    }

    #[test]
    fn a_hint_hangs_under_the_nearest_problem() {
        let items = vec![
            diag(10, 0, Severity::Error, "other"),
            diag(2, 19, Severity::Error, "mismatched types"),
            diag(2, 11, Severity::Hint, "expected due to this"),
        ];
        let groups = group(items);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0.message, "mismatched types");
        assert_eq!(groups[0].1[0].message, "expected due to this");
        assert!(groups[1].1.is_empty());
        assert_eq!(group(vec![diag(1, 0, Severity::Hint, "alone")]).len(), 1);
    }

    #[test]
    fn tabs_filters_and_sorting_arrange_the_files() {
        let files = vec![
            (PathBuf::from("/p/b.rs"), vec![diag(1, 0, Severity::Warning, "w"), diag(2, 0, Severity::Error, "z")]),
            (PathBuf::from("/p/a.rs"), vec![diag(1, 0, Severity::Warning, "only a warning")]),
        ];
        let mut o = Options::default();
        let names =
            |v: Vec<FileProblems>| v.into_iter().map(|(p, i)| (p.display().to_string(), i.len())).collect::<Vec<_>>();
        assert_eq!(
            names(arrange(files.clone(), Tab::Project, None, &o)),
            [("/p/a.rs".into(), 1), ("/p/b.rs".into(), 2)]
        );
        assert_eq!(names(arrange(files.clone(), Tab::File, Some(Path::new("/p/b.rs")), &o)), [("/p/b.rs".into(), 2)]);
        assert!(arrange(files.clone(), Tab::File, None, &o).is_empty());
        o.warnings = false;
        assert_eq!(names(arrange(files.clone(), Tab::Project, None, &o)), [("/p/b.rs".into(), 1)]);
        o = Options { by_severity: true, ..Options::default() };
        let sorted = arrange(files, Tab::Project, None, &o);
        assert_eq!(sorted[0].0, PathBuf::from("/p/b.rs"));
        assert_eq!(sorted[0].1[0].0.message, "z");
    }

    #[test]
    fn problems_group_under_their_inspection_in_the_order_of_its_first_problem() {
        let of = |line, source: &str, code: Option<&str>| {
            let source = (!source.is_empty()).then(|| source.to_owned());
            let d = Diagnostic { source, code: code.map(Into::into), ..diag(line, 0, Severity::Error, "m") };
            (d, Vec::new())
        };
        let items = vec![
            of(1, "eslint", Some("semi")),
            of(2, "", None),
            of(3, "eslint", Some("no-undef")),
            of(4, "eslint", Some("semi")),
        ];
        let lines = |list: &[Problem]| list.iter().map(|(d, _)| d.range.start.line).collect::<Vec<_>>();
        let groups = by_inspection(items);
        let shown: Vec<_> = groups.iter().map(|(name, list)| (name.as_deref(), lines(list))).collect();
        assert_eq!(shown, [(Some("eslint semi"), vec![1, 4]), (None, vec![2]), (Some("eslint no-undef"), vec![3])]);
        assert_eq!(severity_counts(&groups[0].1), "2 errors");
        let typo = Diagnostic { source: Some("spelling".into()), ..diag(1, 0, Severity::Info, "Typo") };
        assert_eq!(mark(&typo), "T");
        let mixed = [typo, diag(2, 0, Severity::Info, "i")].map(|d| (d, Vec::new()));
        assert_eq!(severity_counts(&mixed), "1 info, 1 typo");
    }

    #[test]
    fn a_problem_both_the_build_and_a_server_report_is_listed_once() {
        let twice = vec![diag(1, 0, Severity::Warning, "unused"), diag(1, 0, Severity::Warning, "unused")];
        let other = diag(1, 0, Severity::Error, "unused");
        let files = distinct(vec![(PathBuf::from("/p/a.rs"), [twice, vec![other]].concat())]);
        assert_eq!(files[0].1.len(), 2);
    }

    #[test]
    fn paths_are_relative_to_the_project() {
        assert_eq!(shown(Path::new("/p/src/a.rs"), Some(Path::new("/p"))), "src/a.rs");
        assert_eq!(shown(Path::new("/q/a.rs"), Some(Path::new("/p"))), "/q/a.rs");
        assert_eq!(shown(Path::new("/q/a.rs"), None), "/q/a.rs");
    }
}
