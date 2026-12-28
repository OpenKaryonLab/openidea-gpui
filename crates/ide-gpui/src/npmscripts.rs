//! The npm Scripts tool window: the `package.json` scripts of the project, by package, as the Run window's
//! configurations list them (one `npm run <script>` each, in the package's folder, with its package manager). It
//! reads that list and never scans the disk or starts anything by itself: Enter or a double click runs a script,
//! Debug starts it under the debugger, F4 opens its `package.json` at the script.

use crate::ctxpop::{self, Row as MenuRow};
use crate::icons;
use crate::run::Run;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{Pos, host_path};
use ide_run::RunConfig;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

actions!(npm, [ShowNpmScripts]);

const EMPTY: &str = "No npm scripts found. They are read from the package.json files of the project.";
const LOADING: &str = "Reading npm scripts\u{2026}";

pub enum NpmEvent {
    Run(Box<RunConfig>),
    Debug(Box<RunConfig>),
    /// A `package.json` to open, at the line of a script.
    Open(PathBuf, Option<Pos>),
}

impl EventEmitter<NpmEvent> for NpmPanel {}

/// A row, by what survives a reload: a package's folder (empty for the project root) or a configuration's id.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Row {
    Package(String),
    Script(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Package {
    /// The folder relative to the project, empty for the root; the folder itself for an attached project's package.
    key: String,
    title: String,
    titled: bool,
    manager: String,
    /// Configuration id and the row's text.
    scripts: Vec<(String, String)>,
}

struct Line {
    row: Row,
    depth: usize,
    open: Option<bool>,
    label: String,
    note: Option<String>,
    selector: String,
}

/// The script of an `npm run <script> [args]` configuration; anything else the Run window lists is not ours.
fn script_of(c: &RunConfig) -> Option<&str> {
    match c.args.as_slice() {
        [run, script, ..] if c.kind == "npm" && run == "run" => Some(script),
        _ => None,
    }
}

/// The folder a configuration runs in, relative to the project (empty for the root); an attached project's stays
/// absolute.
fn folder_of(c: &RunConfig, root: &Path) -> String {
    c.cwd.as_ref().map_or_else(String::new, |d| ide_core::ipc_path::to_ipc(d.0.strip_prefix(root).unwrap_or(&d.0)))
}

/// The name of the package a detected configuration is of: the detector names them `<package>: <manager> run
/// <script>`, and an attached project's `<project> / <name>`. The manager is not read from the name, as a setting can
/// change it without renaming.
fn title_of(c: &RunConfig, script: &str, attached: bool) -> Option<String> {
    if attached {
        return c.name.split_once(" / ").map(|(project, _)| project.to_owned());
    }
    if !c.detected {
        return None;
    }
    let before = &c.name[..c.name.rfind(&format!(" run {script}"))?];
    before.rfind(": ").map(|at| before[..at].to_owned())
}

/// The packages the configurations belong to, the root first and attached projects last. The root is named after the
/// project folder.
fn packages(configs: &[RunConfig], root: &Path, root_name: &str) -> Vec<Package> {
    let mut out: Vec<Package> = Vec::new();
    for c in configs {
        let Some(script) = script_of(c) else { continue };
        let key = folder_of(c, root);
        let attached = host_path::is_absolute(&key, root);
        let at = out.iter().position(|p| p.key == key).unwrap_or_else(|| {
            let title = if key.is_empty() { root_name.to_owned() } else { key.clone() };
            let titled = key.is_empty();
            out.push(Package { key, title, titled, manager: c.command.clone(), scripts: Vec::new() });
            out.len() - 1
        });
        let package = &mut out[at];
        if !package.titled
            && let Some(title) = title_of(c, script, attached)
        {
            package.title = title;
            package.titled = true;
        }
        // A saved configuration is told from the others by its own name.
        let label = if c.detected { script.to_owned() } else { c.name.clone() };
        package.scripts.push((c.id.clone(), label));
    }
    out.sort_by_cached_key(|p| (host_path::is_absolute(&p.key, root), p.key.clone()));
    out
}

fn lines(packages: &[Package], collapsed: &HashSet<String>) -> Vec<Line> {
    let mut out = Vec::new();
    for p in packages {
        let open = !collapsed.contains(&p.key);
        let note = if p.key.is_empty() || p.key == p.title {
            p.manager.clone()
        } else {
            format!("{} \u{b7} {}", p.key, p.manager)
        };
        let folder = if p.key.is_empty() { "." } else { &p.key };
        out.push(Line {
            row: Row::Package(p.key.clone()),
            depth: 0,
            open: Some(open),
            label: p.title.clone(),
            note: Some(note),
            selector: format!("npm-package-{folder}"),
        });
        if open {
            for (id, label) in &p.scripts {
                out.push(Line {
                    row: Row::Script(id.clone()),
                    depth: 1,
                    open: None,
                    label: label.clone(),
                    note: None,
                    selector: format!("npm-script-{id}"),
                });
            }
        }
    }
    out
}

/// `selected` among the rows of a reload: itself, else its package, else the nearest package row. Never another
/// script: a key press right after would run something the user did not pick.
fn restore(old: &[Row], new: &[Row], selected: &Row) -> Option<Row> {
    if new.contains(selected) {
        return Some(selected.clone());
    }
    let at = old.iter().position(|r| r == selected)?;
    let is_package = |r: &&Row| matches!(r, Row::Package(_));
    let own = matches!(selected, Row::Script(_)).then(|| old[..at].iter().rev().find(is_package)).flatten();
    let after = old[at + 1..].iter().filter(is_package);
    let before = old[..at].iter().rev().filter(is_package);
    own.into_iter().chain(after).chain(before).find(|r| new.contains(r)).cloned()
}

pub struct NpmPanel {
    run: Entity<Run>,
    workspace: WeakEntity<Workspace>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The window was opened as a tool window: the keyboard starts at the first row, once there is one.
    opened: bool,
    /// Folders of the packages that are folded.
    collapsed: HashSet<String>,
    selected: Option<Row>,
    /// The rows as last listed, to find the selection again after a reload.
    shown: Vec<Row>,
    /// Where the context menu stands and the row it was opened on.
    menu: Option<(Point<Pixels>, Row)>,
    _configs: Subscription,
}

impl NpmPanel {
    pub fn new(run: Entity<Run>, workspace: WeakEntity<Workspace>, cx: &mut Context<Self>) -> Self {
        let configs = cx.subscribe(&run, |this, _, _: &(), cx| this.settle(cx));
        Self {
            run,
            workspace,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            opened: false,
            collapsed: HashSet::new(),
            selected: None,
            shown: Vec::new(),
            menu: None,
            _configs: configs,
        }
    }

    fn project(&self, cx: &App) -> Option<(PathBuf, String)> {
        self.workspace.read_with(cx, |w, _| w.project().map(|p| (p.root.clone(), p.name.clone()))).ok().flatten()
    }

    fn packages(&self, cx: &App) -> Vec<Package> {
        let (root, name) = self.project(cx).unwrap_or_default();
        packages(self.run.read(cx).configs(), &root, &name)
    }

    fn rows(&self, cx: &App) -> Vec<Row> {
        lines(&self.packages(cx), &self.collapsed).into_iter().map(|l| l.row).collect()
    }

    /// The rows changed (a reload, a fold): keeps the selection on what is left of it.
    fn settle(&mut self, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        self.selected = self.selected.take().and_then(|s| restore(&self.shown, &rows, &s));
        if self.opened && self.selected.is_none() {
            self.selected = rows.first().cloned();
        }
        self.shown = rows;
        cx.notify();
    }

    /// The tool window opened: the keyboard starts at the first row.
    pub fn select_first(&mut self, cx: &mut Context<Self>) {
        self.opened = true;
        self.settle(cx);
    }

    fn config(&self, id: &str, cx: &App) -> Option<RunConfig> {
        self.run.read(cx).configs().iter().find(|c| c.id == id).cloned()
    }

    /// Starts the script of configuration `id`, if it is still listed.
    fn start(&mut self, id: &str, debug: bool, cx: &mut Context<Self>) {
        let Some(config) = self.config(id, cx).map(Box::new) else { return };
        cx.emit(if debug { NpmEvent::Debug(config) } else { NpmEvent::Run(config) });
    }

    fn run_selected(&mut self, debug: bool, cx: &mut Context<Self>) {
        if let Some(Row::Script(id)) = self.selected.clone() {
            self.start(&id, debug, cx);
        }
    }

    fn fold(&mut self, key: &str, open: Option<bool>, cx: &mut Context<Self>) {
        if open.unwrap_or(self.collapsed.contains(key)) {
            self.collapsed.remove(key);
        } else {
            self.collapsed.insert(key.to_owned());
        }
        self.settle(cx);
    }

    fn activate(&mut self, row: &Row, cx: &mut Context<Self>) {
        match row {
            Row::Package(key) => self.fold(key, None, cx),
            Row::Script(id) => self.start(id, false, cx),
        }
    }

    /// Opens the `package.json` of `row`'s package, at the script. The file is read off the UI thread only to find
    /// the script's line.
    fn jump(&mut self, row: Row, cx: &mut Context<Self>) {
        let (key, script) = match row {
            Row::Package(key) => (key, None),
            Row::Script(id) => {
                let (Some(c), Some((root, _))) = (self.config(&id, cx), self.project(cx)) else { return };
                (folder_of(&c, &root), script_of(&c).map(str::to_owned))
            }
        };
        let Some((root, _)) = self.project(cx) else { return };
        let path = root.join(&key).join("package.json");
        cx.spawn(async move |this, cx| {
            let read = path.clone();
            let text = cx.background_executor().spawn(async move { std::fs::read_to_string(read).ok() }).await;
            let at = script.zip(text).and_then(|(script, text)| {
                crate::targets::find("package.json", &text).into_iter().find(|t| t.name == script)
            });
            this.update(cx, |_, cx| cx.emit(NpmEvent::Open(path, at.map(|t| Pos::new(t.row, 0))))).ok();
        })
        .detach();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.rows(cx);
        let at = self.selected.as_ref().and_then(|s| rows.iter().position(|r| r == s));
        match event.keystroke.key.as_str() {
            "up" => self.selected = rows.get(at.map_or(0, |i| i.saturating_sub(1))).cloned(),
            "down" => self.selected = rows.get(at.map_or(0, |i| (i + 1).min(rows.len().saturating_sub(1)))).cloned(),
            "enter" => {
                if let Some(row) = self.selected.clone() {
                    self.activate(&row, cx);
                }
            }
            "f4" => {
                if let Some(row) = self.selected.clone() {
                    self.jump(row, cx);
                }
            }
            key @ ("left" | "right") => match self.selected.clone() {
                Some(Row::Package(package)) => self.fold(&package, Some(key == "right"), cx),
                // Left on a script goes up to its package.
                Some(Row::Script(_)) if key == "left" => {
                    let up = at.and_then(|i| rows[..i].iter().rev().find(|r| matches!(r, Row::Package(_))));
                    self.selected = up.cloned();
                }
                _ => return,
            },
            _ => return,
        }
        if let Some(i) = self.rows(cx).iter().position(|r| Some(r) == self.selected.as_ref()) {
            self.scroll.scroll_to_item(i);
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn row(&self, i: usize, line: Line, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let Line { row, depth, open, label, note, selector } = line;
        let selected = self.selected.as_ref() == Some(&row);
        let icon = if matches!(row, Row::Package(_)) { "file-npm" } else { "run" };
        let (click_row, menu_row, fold_row) = (row.clone(), row.clone(), row.clone());
        div()
            .id(("npm-row", i))
            .debug_selector(move || selector.clone())
            .w_full()
            .h(metrics::row())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(6. + 16. * depth as f32))
            .pr(px(8.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .when(selected, |d| d.bg(p.selected))
            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
            .child(div().id(("npm-fold", i)).size(px(14.)).flex_none().when_some(open, |d, open| {
                d.child(icons::icon_tinted(
                    if open { "chevron-down" } else { "chevron-right" },
                    px(12.),
                    Some(p.fg_muted),
                    cx,
                ))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Row::Package(key) = &fold_row {
                        this.fold(key, None, cx);
                    }
                    cx.stop_propagation();
                }))
            }))
            .child(icons::icon(icon, metrics::ICON, cx))
            .child(div().flex_none().child(label))
            .children(note.map(|t| div().flex_none().text_color(p.fg_muted).text_size(metrics::fs_small()).child(t)))
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                this.selected = Some(click_row.clone());
                window.focus(&this.focus, cx);
                if e.click_count() >= 2 {
                    this.activate(&click_row, cx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                    this.selected = Some(menu_row.clone());
                    this.menu = Some((e.position, menu_row.clone()));
                    window.focus(&this.focus, cx);
                    cx.notify();
                }),
            )
            .into_any_element()
    }
}

impl Focusable for NpmPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for NpmPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let packages = self.packages(cx);
        let lines = lines(&packages, &self.collapsed);
        self.shown = lines.iter().map(|l| l.row.clone()).collect();
        let script = matches!(self.selected, Some(Row::Script(_)));
        let button = |id: &'static str, icon: &'static str, tip: &'static str, enabled: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .when(enabled, |d| d.cursor_pointer().hover(|d| d.bg(p.hover)))
                .when(!enabled, |d| d.opacity(0.4))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let toolbar = div()
            .h(px(28.))
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .child(
                button("npm-refresh", "refresh", "Reload npm Scripts", true)
                    .on_click(cx.listener(|this, _, _, cx| this.run.update(cx, |r, cx| r.reload(cx)))),
            )
            .child(
                button("npm-run", "run", "Run Script", script)
                    .on_click(cx.listener(|this, _, _, cx| this.run_selected(false, cx))),
            )
            .child(
                button("npm-debug", "debug", "Debug Script", script)
                    .on_click(cx.listener(|this, _, _, cx| this.run_selected(true, cx))),
            )
            .child(button("npm-source", "file-json", "Jump to Source", self.selected.is_some()).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(row) = this.selected.clone() {
                        this.jump(row, cx);
                    }
                },
            )));
        let body: AnyElement = if lines.is_empty() {
            let run = self.run.read(cx);
            let text = match run.message() {
                Some(message) => message.to_owned(),
                None if run.loaded() => EMPTY.to_owned(),
                None => LOADING.to_owned(),
            };
            div()
                .id("npm-empty")
                .debug_selector(|| "npm-empty".to_owned())
                .p(px(12.))
                .text_color(p.fg_muted)
                .child(text)
                .into_any_element()
        } else {
            let rows: Vec<AnyElement> = lines.into_iter().enumerate().map(|(i, l)| self.row(i, l, cx)).collect();
            div()
                .id("npm-list")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll)
                .px(px(4.))
                .children(rows)
                .into_any_element()
        };
        let menu = self.menu.clone().map(|(at, row)| {
            let script = matches!(row, Row::Script(_));
            let rows = [
                MenuRow::item(0, "Run").when(script),
                MenuRow::item(1, "Debug").when(script),
                MenuRow::item(2, "Jump to Source"),
            ];
            let (pick, close) = (cx.entity(), cx.entity());
            ctxpop::menu(
                "npm-menu",
                at,
                &rows,
                move |which| {
                    let (panel, row) = (pick.clone(), row.clone());
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            this.menu = None;
                            match (which, &row) {
                                (0 | 1, Row::Script(id)) => this.start(id, which == 1, cx),
                                (2, _) => this.jump(row.clone(), cx),
                                _ => {}
                            }
                            cx.notify();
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
        div()
            .key_context("NpmPanel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(body))
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_run::RunExtras;

    const ROOT: &str = "/p";

    fn script(folder: Option<&str>, manager: &str, name: &str) -> RunConfig {
        let (id, label) = match folder {
            Some(m) => (format!("npm:{m}:{name}"), format!("{m}: {manager} run {name}")),
            None => (format!("npm:{name}"), format!("{manager} run {name}")),
        };
        RunConfig {
            id,
            name: label,
            kind: "npm".into(),
            command: manager.into(),
            args: vec!["run".into(), name.into()],
            cwd: folder.map(|m| PathBuf::from(m).into()),
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: Some("js-debug".into()),
            allow_parallel: false,
            extras: RunExtras::default(),
        }
    }

    fn project() -> Vec<RunConfig> {
        vec![
            script(None, "pnpm", "build"),
            script(None, "pnpm", "typecheck"),
            script(Some("apps/web"), "pnpm", "typecheck"),
            script(Some("packages/lib"), "pnpm", "typecheck"),
        ]
    }

    fn rows_of(configs: &[RunConfig], collapsed: &[&str]) -> Vec<Row> {
        let collapsed = collapsed.iter().map(|c| c.to_string()).collect();
        lines(&packages(configs, Path::new(ROOT), "repo"), &collapsed).into_iter().map(|l| l.row).collect()
    }

    fn without(folder: &str) -> Vec<RunConfig> {
        project().into_iter().filter(|c| c.cwd.as_ref().is_none_or(|d| d.0.as_path() != Path::new(folder))).collect()
    }

    #[test]
    fn the_same_script_in_each_package_is_its_own_row() {
        let found = packages(&project(), Path::new(ROOT), "repo");
        let keys: Vec<&str> = found.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(keys, ["", "apps/web", "packages/lib"]);
        assert_eq!(found[0].title, "repo");
        assert_eq!(found[1].title, "apps/web");
        let ids: Vec<&str> = found.iter().flat_map(|p| p.scripts.iter().map(|s| s.0.as_str())).collect();
        assert_eq!(ids, ["npm:build", "npm:typecheck", "npm:apps/web:typecheck", "npm:packages/lib:typecheck"]);
        assert!(found.iter().all(|p| p.manager == "pnpm"));
    }

    #[test]
    fn a_package_is_named_by_the_prefix_of_its_configuration_names_whatever_the_manager() {
        let mut member = script(Some("packages/lib"), "yarn", "test");
        member.name = "@acme/lib: pnpm run test".into();
        let mut install = script(None, "npm", "install");
        install.args = vec!["install".into()];
        let mut other = script(None, "npm", "start");
        other.kind = "shell".into();
        let found = packages(&[member, install, other], Path::new(ROOT), "repo");
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].title.as_str(), found[0].manager.as_str()), ("@acme/lib", "yarn"));
    }

    #[test]
    fn a_workspace_member_is_named_after_its_package_and_a_root_by_the_project() {
        let mut nested = script(Some("apps/web"), "pnpm", "dev");
        nested.name = "apps/web:@acme/web: pnpm run dev".into();
        assert_eq!(packages(&[nested], Path::new(ROOT), "repo")[0].title, "apps/web:@acme/web");
    }

    #[test]
    fn a_saved_configuration_groups_by_its_folder_with_extra_arguments_and_shows_its_own_name() {
        let mut saved = script(None, "npm", "dev");
        saved.detected = false;
        saved.name = "Dev server".into();
        saved.args = vec!["run".into(), "dev".into(), "--".into(), "--port=1".into()];
        saved.cwd = Some(PathBuf::from("/p/apps/web").into());
        let mut other = saved.clone();
        other.id = "second".into();
        other.name = "Dev on 2".into();
        let found = packages(&[saved, other], Path::new(ROOT), "repo");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].key, "apps/web");
        let labels: Vec<&str> = found[0].scripts.iter().map(|s| s.1.as_str()).collect();
        assert_eq!(labels, ["Dev server", "Dev on 2"]);
    }

    #[test]
    fn an_attached_project_is_named_after_the_project_with_its_path_shown_once() {
        let (root, folder) = if cfg!(windows) { ("C:/p", "C:/elsewhere/other") } else { (ROOT, "/elsewhere/other") };
        let mut attached = script(None, "npm", "x");
        attached.name = "other / npm run x".into();
        attached.cwd = Some(PathBuf::from(folder).into());
        let found = packages(&[attached], Path::new(root), "repo");
        assert_eq!((found[0].title.as_str(), found[0].key.as_str()), ("other", folder));
        let shown = lines(&found, &HashSet::new());
        assert_eq!(shown[0].label, "other");
        assert_eq!(shown[0].note.as_deref(), Some(format!("{folder} \u{b7} npm").as_str()));
    }

    #[test]
    fn a_collapsed_package_lists_no_scripts() {
        let rows = rows_of(&project(), &["apps/web", ""]);
        assert_eq!(
            rows,
            [
                Row::Package("".into()),
                Row::Package("apps/web".into()),
                Row::Package("packages/lib".into()),
                Row::Script("npm:packages/lib:typecheck".into()),
            ]
        );
    }

    #[test]
    fn a_selection_stays_while_its_row_exists() {
        let old = rows_of(&project(), &[]);
        let mut configs = project();
        configs.push(script(Some("apps/web"), "pnpm", "lint"));
        let selected = Row::Script("npm:apps/web:typecheck".into());
        assert_eq!(restore(&old, &rows_of(&configs, &[]), &selected), Some(selected));
    }

    #[test]
    fn a_vanished_script_selects_its_package_never_another_script() {
        let mut configs = project();
        configs.push(script(Some("apps/web"), "pnpm", "lint"));
        let old = rows_of(&configs, &[]);
        let gone = Row::Script("npm:apps/web:lint".into());
        configs.retain(|c| c.id != "npm:apps/web:lint");
        assert_eq!(restore(&old, &rows_of(&configs, &[]), &gone), Some(Row::Package("apps/web".into())));
        assert_eq!(restore(&old, &[], &gone), None);
    }

    #[test]
    fn a_vanished_package_selects_the_nearest_package() {
        let old = rows_of(&project(), &[]);
        let new = rows_of(&without("packages/lib"), &[]);
        let script = Row::Script("npm:packages/lib:typecheck".into());
        assert_eq!(restore(&old, &new, &script), Some(Row::Package("apps/web".into())));
        let package = Row::Package("apps/web".into());
        let new = rows_of(&without("apps/web"), &[]);
        assert_eq!(restore(&old, &new, &package), Some(Row::Package("packages/lib".into())));
    }

    #[test]
    fn folding_the_selected_scripts_package_selects_the_package() {
        let old = rows_of(&project(), &[]);
        let selected = Row::Script("npm:apps/web:typecheck".into());
        let folded = rows_of(&project(), &["apps/web"]);
        assert_eq!(restore(&old, &folded, &selected), Some(Row::Package("apps/web".into())));
    }
}
