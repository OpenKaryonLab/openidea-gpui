//! Tools › Explain npm Versions: an editor tab with the declared, locked and installed version of every dependency of
//! each install root of the project, and the command that fixes a mismatch, run after a confirmation.

use crate::locale;
use crate::npminstall;
use crate::npmversions::{self, Command, Report, State};
use crate::prompt::{Choice, Level, Prompt};
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;
use std::path::{Path, PathBuf};

actions!(tools, [ExplainNpmVersions]);

pub const KEY: &str = "npm-versions";

/// Opens the tab, or brings the open one of this project forward and reads it again: the install roots of the
/// project, and the one of the active file's package when it is deeper.
pub fn open(ws: &mut Workspace, cx: &mut Context<Workspace>) {
    let Some(project) = ws.project().map(|p| p.root.clone()) else { return };
    let extra = ws.active_editor(cx).and_then(|v| {
        let file = v.read(cx).path.clone();
        let dir = file
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(&project))
            .find(|d| d.join("package.json").is_file())?;
        Some(npminstall::install_root(dir, &project))
    });
    let open = ws.editors().read(cx).extra(KEY).and_then(|v| v.downcast::<NpmVersions>().ok());
    let view = match open.filter(|v| v.read(cx).project == project) {
        Some(view) => {
            view.update(cx, |v, cx| {
                v.extra = extra;
                v.refresh(cx)
            });
            view
        }
        None => {
            let weak = cx.entity().downgrade();
            cx.new(|cx| NpmVersions::new(weak, project, extra, cx))
        }
    };
    let tab = crate::editor::ViewTab {
        key: KEY.into(),
        title: "npm Versions".into(),
        icon: "build-dependencies",
        view: view.into(),
    };
    ws.editors().update(cx, |a, cx| a.open_view(tab, cx));
}

pub struct NpmVersions {
    workspace: WeakEntity<Workspace>,
    project: PathBuf,
    extra: Option<PathBuf>,
    reports: Vec<Report>,
    loading: bool,
    generation: u64,
}

#[derive(Clone, Copy)]
enum Item {
    Section(usize),
    Heading,
    Row(usize, usize),
}

impl NpmVersions {
    fn new(workspace: WeakEntity<Workspace>, project: PathBuf, extra: Option<PathBuf>, cx: &mut Context<Self>) -> Self {
        let mut this = Self { workspace, project, extra, reports: Vec::new(), loading: false, generation: 0 };
        this.refresh(cx);
        this
    }

    pub fn reports(&self) -> &[Report] {
        &self.reports
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    /// Reads the files again on the background executor.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        cx.notify();
        let (project, extra) = (self.project.clone(), self.extra.clone());
        let task = cx.background_spawn(async move {
            let mut roots = npminstall::install_roots(&project);
            if let Some(extra) = extra.filter(|e| !roots.contains(e)) {
                roots.push(extra);
            }
            roots.iter().map(|r| npmversions::report(r)).collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let reports = task.await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.reports = reports;
                    this.loading = false;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The window still shows the project this tab was opened for: the tab outlives a project switch.
    pub fn is_current(&self, cx: &App) -> bool {
        let project = self.workspace.upgrade().and_then(|w| w.read(cx).project().map(|p| p.root.clone()));
        project.as_ref() == Some(&self.project)
    }

    /// Whether a command may run: this tab's project is the window's and it is trusted.
    pub fn can_run(&self, cx: &App) -> bool {
        self.is_current(cx) && self.workspace.upgrade().is_some_and(|w| w.read(cx).project().is_some_and(|p| p.trusted))
    }

    fn folder(&self, root: &Path) -> String {
        match root.strip_prefix(&self.project).ok().filter(|r| !r.as_os_str().is_empty()) {
            Some(rel) => ide_core::ipc_path::to_ipc(rel),
            None => root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        }
    }

    /// Asks before running `command` in `root`; the answer starts it and reads the versions again once it ends.
    pub fn ask(&mut self, command: Command, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ws) = self.workspace.upgrade() else { return };
        if !self.can_run(cx) {
            return;
        }
        let folder = self.folder(root);
        let members = self.reports.iter().find(|r| r.root == root).map_or(0, |r| r.members);
        let (title, body, label) = match command {
            Command::CleanInstall => (
                "Run npm ci?",
                format!(
                    "npm ci deletes node_modules in '{folder}'{} and installs exactly what the lock file lists. \
                     Install scripts of packages run.",
                    if members > 0 { " and in every workspace package" } else { "" }
                ),
                "Clean Install",
            ),
            Command::Install => (
                "Run npm install?",
                format!(
                    "npm install updates the lock file and node_modules in '{folder}'. Install scripts of packages run."
                ),
                "Install",
            ),
        };
        let config = command.config(root);
        let (this, workspace, project) = (cx.entity().downgrade(), self.workspace.clone(), self.project.clone());
        let mut choice = Choice::new(label, move |_, _, cx| {
            let Some(ws) = workspace.upgrade() else { return };
            ws.update(cx, |w, cx| {
                if !w.project().is_some_and(|p| p.trusted && p.root == project) {
                    return w.notify(Level::Warning, "Trust the project to run this command.", cx);
                }
                w.show_tool(ToolId::Run, cx);
                let run = w.run_bar().read(cx).run().clone();
                cx.defer(move |cx| {
                    run.update(cx, |r, cx| {
                        r.start_then(
                            config,
                            move |_, _, cx| {
                                if let Some(view) = this.upgrade() {
                                    view.update(cx, |v, cx| v.refresh(cx));
                                }
                            },
                            cx,
                        )
                    })
                });
            });
        });
        choice = if command == Command::CleanInstall { choice.danger() } else { choice.primary() };
        let prompt = Prompt { title: title.into(), body, input: None, choices: vec![choice, Choice::cancel()] };
        let overlay = ws.read(cx).overlay().clone();
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn item(&self, item: Item, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let line = || div().h(metrics::row()).flex_none().flex().flex_row().items_center().gap(px(8.)).px(px(6.));
        match item {
            Item::Heading => line()
                .text_color(p.fg_muted)
                .child(cell(("npmv-head", 0), locale::text("Dependency")))
                .child(cell(("npmv-head", 1), locale::text("Declared")))
                .child(cell(("npmv-head", 2), locale::text("Locked")))
                .child(cell(("npmv-head", 3), locale::text("Installed")))
                .child(cell(("npmv-head", 4), locale::text("Status")))
                .into_any_element(),
            Item::Section(i) => {
                let Some(report) = self.reports.get(i) else { return div().into_any_element() };
                let can_run = self.can_run(cx);
                let command = npmversions::advice(report);
                let root = report.root.clone();
                let text = locale::text(sentence(report, command));
                line()
                    .mt(px(8.))
                    .child(
                        div()
                            .flex_none()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(p.fg_strong)
                            .child(self.folder(&report.root)),
                    )
                    .child(cell(("npmv-sentence", i), text).text_color(p.fg_secondary))
                    .children(command.map(|c| {
                        let label =
                            if c == Command::CleanInstall { "Clean Install\u{2026}" } else { "Install\u{2026}" };
                        Button::new(("npmv-command", i))
                            .debug_selector(move || format!("npmv-command-{i}"))
                            .small()
                            .label(locale::text(label))
                            .disabled(!can_run)
                            .on_click(cx.listener(move |this, _, window, cx| this.ask(c, &root, window, cx)))
                    }))
                    .into_any_element()
            }
            Item::Row(i, n) => {
                let Some(row) = self.reports.get(i).and_then(|r| r.rows.get(n)) else {
                    return div().into_any_element();
                };
                let colour = match row.state {
                    State::LockOutdated => p.danger,
                    State::StaleInstall => p.warning,
                    _ => p.fg_muted,
                };
                let dash = |v: &Option<String>| v.clone().unwrap_or_else(|| "\u{2014}".into());
                let name = row.name.clone();
                let who =
                    if row.member.is_empty() { row.name.clone() } else { format!("{} ({})", row.name, row.member) };
                line()
                    .id(SharedString::from(format!("npmv-row-{i}-{n}")))
                    .debug_selector(move || format!("npmv-row-{name}"))
                    .rounded(metrics::control_radius())
                    .hover(|d| d.bg(p.hover))
                    .child(
                        div()
                            .id(("npmv-who", n))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_row()
                            .overflow_hidden()
                            .tooltip(theme::tooltip(who))
                            .child(div().flex_none().child(row.name.clone()))
                            .when(!row.member.is_empty(), |d| {
                                d.child(div().ml(px(6.)).truncate().text_color(p.fg_muted).child(row.member.clone()))
                            }),
                    )
                    .child(cell(("npmv-declared", n), row.declared.clone()))
                    .child(cell(("npmv-locked", n), dash(&row.locked)))
                    .child(cell(("npmv-installed", n), dash(&row.installed)))
                    .child(cell(("npmv-status", n), locale::text(status(&row.state))).text_color(colour))
                    .into_any_element()
            }
        }
    }
}

/// A column cell; what does not fit shows in full as a tooltip.
fn cell(id: (&'static str, usize), text: impl Into<SharedString>) -> Stateful<Div> {
    let text: SharedString = text.into();
    div().id(id).flex_1().min_w_0().truncate().tooltip(theme::tooltip(text.clone())).child(text)
}

fn sentence(report: &Report, command: Option<Command>) -> &'static str {
    match command {
        Some(Command::Install) => {
            "package.json asks for versions the lock file does not provide. Install updates the lock file."
        }
        Some(Command::CleanInstall) => {
            "node_modules differs from the lock file. A clean install replaces it with what the lock file lists."
        }
        None if report.notice.is_some() => report.notice.unwrap_or_default(),
        None if report.rows.is_empty() => "No dependencies.",
        None if report.rows.iter().all(|r| r.state == State::Ok) => "Declared, locked and installed versions agree.",
        None => "Some versions could not be compared.",
    }
}

fn status(state: &State) -> &'static str {
    match state {
        State::Ok => "Matches",
        State::StaleInstall => "node_modules is behind the lock file",
        State::LockOutdated => "The lock file does not satisfy package.json",
        State::Unknown(reason) => reason,
    }
}

impl Render for NpmVersions {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (current, can_run) = (self.is_current(cx), self.can_run(cx));
        let toolbar = div()
            .flex_none()
            .h(px(32.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                Button::new("npmv-refresh")
                    .debug_selector(|| "npmv-refresh".to_owned())
                    .small()
                    .label(locale::text("Refresh"))
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
            )
            .when(!can_run, |d| {
                let why = if current {
                    "The project must be trusted to run a command."
                } else {
                    "This tab belongs to another project."
                };
                d.child(div().text_color(p.fg_muted).child(locale::text(why)))
            });
        let body = if self.loading && self.reports.is_empty() {
            div().p(px(12.)).text_color(p.fg_muted).child(locale::text("Reading versions\u{2026}")).into_any_element()
        } else if self.reports.is_empty() {
            div()
                .p(px(12.))
                .text_color(p.fg_muted)
                .child(locale::text("No package.json found in the project"))
                .into_any_element()
        } else {
            let items: Vec<Item> = self
                .reports
                .iter()
                .enumerate()
                .flat_map(|(i, r)| {
                    [Item::Section(i), Item::Heading].into_iter().chain((0..r.rows.len()).map(move |n| Item::Row(i, n)))
                })
                .collect();
            uniform_list(
                "npmv-list",
                items.len(),
                cx.processor(move |this, range: Range<usize>, _, cx| {
                    range.filter_map(|n| items.get(n).copied()).map(|item| this.item(item, cx)).collect::<Vec<_>>()
                }),
            )
            .flex_1()
            .min_h_0()
            .px(px(8.))
            .into_any_element()
        };
        div().id("npm-versions").size_full().flex().flex_col().bg(p.island).child(toolbar).child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::npmversions::Row;
    use core::prelude::v1::test;

    fn report(states: &[State], notice: Option<&'static str>) -> Report {
        let rows = states
            .iter()
            .map(|s| Row {
                member: String::new(),
                name: "a".into(),
                declared: "^1".into(),
                locked: None,
                installed: None,
                state: s.clone(),
            })
            .collect();
        Report { root: PathBuf::new(), members: 0, notice, rows }
    }

    #[test]
    fn the_versions_agree_only_when_every_row_matches() {
        let said = |states: &[State], notice| sentence(&report(states, notice), None);
        assert_eq!(said(&[State::Ok, State::Ok], None), "Declared, locked and installed versions agree.");
        assert_eq!(said(&[State::Ok, State::Unknown("x")], None), "Some versions could not be compared.");
        assert_eq!(said(&[], None), "No dependencies.");
        assert_eq!(said(&[State::Ok], Some("partial")), "partial");
    }
}
