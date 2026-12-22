//! Sync Requirements from Imports: the Python files next to a `requirements*.txt` are scanned for the modules they
//! import, the host maps them to the distributions installed in the project's interpreter, and a small dialog lists
//! the ones the file lacks. Ambiguous imports need a choice; nothing is written until Apply, and declared
//! requirements are never removed.

use crate::dialog;
use crate::prompt::Level;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::{RequestId, WorkspaceEditPrecondition};
use ide_host::ops;
use ide_workspace::dependencies::RequirementsSync;
use ide_workspace::dependencies::python::is_requirements_file;
use ide_workspace::dependencies::python_sync::normalize;
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(python, [SyncRequirements]);

/// A distribution the file lacks, with the imports that need it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Addition {
    pub package: String,
    pub imports: Vec<String>,
    pub on: bool,
    /// Another requirements file that declares it: the row starts unticked.
    pub declared_in: Option<String>,
}

/// An import several installed distributions provide: ticked, it needs one of them chosen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub import: String,
    pub candidates: Vec<String>,
    pub chosen: Option<usize>,
    pub on: bool,
    /// Another requirements file that declares a candidate: the row starts unticked.
    pub declared_in: Option<String>,
}

/// What the dialog proposes and what the user kept of it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub additions: Vec<Addition>,
    pub picks: Vec<Pick>,
    /// Installed from a local path or URL: to add by hand.
    pub manual: Vec<Addition>,
    pub unresolved: Vec<String>,
    /// The file pins hashes: it is not edited here.
    pub pins_hashes: bool,
}

impl Plan {
    pub fn new(found: &RequirementsSync) -> Self {
        let addition = |a: &ide_workspace::dependencies::SyncAddition| Addition {
            package: a.package.clone(),
            imports: a.imports.clone(),
            on: a.declared_in.is_none(),
            declared_in: a.declared_in.clone(),
        };
        Self {
            additions: found.additions.iter().map(addition).collect(),
            picks: found
                .choices
                .iter()
                .map(|c| Pick {
                    import: c.import.clone(),
                    candidates: c.candidates.clone(),
                    chosen: None,
                    on: c.declared_in.is_none(),
                    declared_in: c.declared_in.clone(),
                })
                .collect(),
            manual: found.manual.iter().map(addition).collect(),
            unresolved: found.unresolved.clone(),
            pins_hashes: found.pins_hashes,
        }
    }

    /// Nothing to add and nothing to tell: everything the project imports is declared.
    pub fn is_empty(&self) -> bool {
        self.additions.is_empty() && self.picks.is_empty() && self.manual.is_empty()
    }

    /// The distributions to append: the ticked additions, then the chosen candidates of the ticked picks.
    pub fn packages(&self) -> Vec<String> {
        let mut seen = std::collections::HashSet::new();
        let ticked = self.additions.iter().filter(|a| a.on).map(|a| a.package.clone());
        let chosen = self.picks.iter().filter(|p| p.on).filter_map(|p| p.candidates.get(p.chosen?).cloned());
        ticked.chain(chosen).filter(|p| seen.insert(normalize(p))).collect()
    }

    /// Apply is possible: something is ticked, every ticked ambiguous import has its distribution chosen, and the
    /// file is one this edits.
    pub fn ready(&self) -> bool {
        !self.pins_hashes && self.picks.iter().all(|p| !p.on || p.chosen.is_some()) && !self.packages().is_empty()
    }
}

pub enum SyncEvent {
    Close,
    Apply { packages: Vec<String>, preconditions: Vec<WorkspaceEditPrecondition> },
}

impl EventEmitter<SyncEvent> for SyncDialog {}

enum Phase {
    Scanning,
    Failed(String),
    Ready(Plan, Vec<WorkspaceEditPrecondition>),
}

pub struct SyncDialog {
    file: String,
    python: Option<String>,
    phase: Phase,
    /// The host request of the scan, which closing the dialog cancels.
    pub request: RequestId,
    focus: FocusHandle,
}

impl SyncDialog {
    pub fn new(file: String, request: RequestId, cx: &mut Context<Self>) -> Self {
        Self { file, python: None, phase: Phase::Scanning, request, focus: cx.focus_handle() }
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    fn finish(&mut self, found: &RequirementsSync, root: &Path, cx: &mut Context<Self>) {
        let python: &Path = &found.python;
        self.python = Some(python.strip_prefix(root).unwrap_or(python).display().to_string());
        self.phase = Phase::Ready(Plan::new(found), found.preconditions.clone());
        cx.notify();
    }

    fn fail(&mut self, message: String, cx: &mut Context<Self>) {
        self.phase = Phase::Failed(message);
        cx.notify();
    }

    fn plan_mut(&mut self) -> Option<&mut Plan> {
        match &mut self.phase {
            Phase::Ready(plan, _) => Some(plan),
            _ => None,
        }
    }

    /// The proposal, once the scan has answered.
    pub fn plan(&self) -> Option<&Plan> {
        match &self.phase {
            Phase::Ready(plan, _) => Some(plan),
            _ => None,
        }
    }

    pub fn toggle_addition(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(a) = self.plan_mut().and_then(|plan| plan.additions.get_mut(i)) {
            a.on = !a.on;
        }
        cx.notify();
    }

    pub fn toggle_pick(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some(pick) = self.plan_mut().and_then(|plan| plan.picks.get_mut(i)) {
            pick.on = !pick.on;
        }
        cx.notify();
    }

    /// Picks the `j`-th candidate for the `i`-th ambiguous import, which ticks it.
    pub fn choose(&mut self, i: usize, j: usize, cx: &mut Context<Self>) {
        if let Some(pick) = self.plan_mut().and_then(|plan| plan.picks.get_mut(i)).filter(|p| j < p.candidates.len()) {
            (pick.chosen, pick.on) = (Some(j), true);
        }
        cx.notify();
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        cx.emit(SyncEvent::Close);
    }

    pub fn apply(&mut self, cx: &mut Context<Self>) {
        let Phase::Ready(plan, preconditions) = &self.phase else { return };
        if plan.ready() {
            cx.emit(SyncEvent::Apply { packages: plan.packages(), preconditions: preconditions.clone() });
        }
    }

    /// Enter applies from the dialog itself; a focused button or checkbox keeps its own Enter.
    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key == "enter" && self.focus.is_focused(window) {
            cx.stop_propagation();
            self.apply(cx);
        }
    }
}

impl Render for SyncDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let weak = cx.entity().downgrade();
        let mut body = div().flex().flex_col().gap_2().child(dialog::hint(self.file.clone(), cx));
        if let Some(python) = &self.python {
            body = body.child(dialog::hint(format!("Interpreter: {python}"), cx));
        }
        let mut ready = false;
        match &self.phase {
            Phase::Scanning => body = body.child(dialog::hint("Scanning imports\u{2026}", cx)),
            Phase::Failed(message) => body = body.child(div().text_color(p.danger).child(message.clone())),
            Phase::Ready(plan, _) => {
                ready = plan.ready();
                let mut rows = Vec::new();
                for (i, a) in plan.additions.iter().enumerate() {
                    let on = weak.clone();
                    rows.push(
                        div()
                            .id(("req-sync-add", i))
                            .debug_selector(move || format!("req-sync-add-{i}"))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .child(
                                Checkbox::new(("req-sync-add-box", i))
                                    .label(format!("+ {}", a.package))
                                    .checked(a.on)
                                    .on_click(move |_, _, cx| {
                                        on.update(cx, |d, cx| d.toggle_addition(i, cx)).ok();
                                    }),
                            )
                            .child(div().min_w_0().truncate().text_color(p.fg_secondary).child(match &a.declared_in {
                                Some(file) => format!("{} (declared in {file})", a.imports.join(", ")),
                                None => a.imports.join(", "),
                            }))
                            .into_any_element(),
                    );
                }
                for (i, pick) in plan.picks.iter().enumerate() {
                    let on = weak.clone();
                    let chips = pick.candidates.iter().enumerate().map(|(j, name)| {
                        Button::new(SharedString::from(format!("req-sync-pick-{i}-{j}")))
                            .ghost()
                            .small()
                            .selected(pick.chosen == Some(j))
                            .label(name.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.choose(i, j, cx)))
                    });
                    rows.push(
                        div()
                            .id(("req-sync-pick", i))
                            .debug_selector(move || format!("req-sync-pick-{i}"))
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .child(
                                Checkbox::new(("req-sync-pick-box", i))
                                    .label(format!("{} \u{2192}", pick.import))
                                    .checked(pick.on)
                                    .on_click(move |_, _, cx| {
                                        on.update(cx, |d, cx| d.toggle_pick(i, cx)).ok();
                                    }),
                            )
                            .children(chips)
                            .when_some(pick.declared_in.clone(), |d, file| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(p.fg_secondary)
                                        .child(format!("(declared in {file})")),
                                )
                            })
                            .into_any_element(),
                    );
                }
                body = body
                    .when(plan.pins_hashes, |d| {
                        d.child(div().text_color(p.danger).child(
                            "This file pins hashes. Change it with the tool that generates it; the missing packages are listed below.",
                        ))
                    })
                    .child(
                        div()
                            .id("req-sync-list")
                            .max_h(px(320.))
                            .overflow_y_scroll()
                            .border_1()
                            .border_color(p.border)
                            .rounded(metrics::control_radius())
                            .p_1()
                            .children(rows),
                    )
                    .when(plan.picks.iter().any(|x| x.on && x.chosen.is_none()), |d| {
                        d.child(dialog::hint("Choose the package for each import, or untick it.", cx))
                    })
                    .when(!plan.manual.is_empty(), |d| {
                        let list: Vec<String> = plan.manual.iter().map(|m| m.package.clone()).collect();
                        d.child(dialog::heading("Installed from a local path or URL, add it by hand", cx))
                            .child(dialog::hint(list.join(", "), cx))
                    })
                    .when(!plan.unresolved.is_empty(), |d| {
                        d.child(dialog::heading("Not installed in this interpreter", cx))
                            .child(dialog::hint(plan.unresolved.join(", "), cx))
                    });
            }
        }
        let buttons = vec![
            Button::new("req-sync-cancel")
                .small()
                .label("Cancel")
                .on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))
                .into_any_element(),
            Button::new("req-sync-apply")
                .small()
                .primary()
                .label("Apply")
                .disabled(!ready)
                .on_click(cx.listener(|this, _, _, cx| this.apply(cx)))
                .into_any_element(),
        ];
        dialog::modal(
            "req-sync",
            "Sync Requirements from Imports",
            px(460.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(SyncEvent::Close)).ok();
            },
            cx,
        )
        .on_key_down(cx.listener(Self::on_key))
    }
}

/// The requirements file to sync: `path`, else the active editor's when it is one, else the project's.
fn target(ws: &Workspace, path: Option<PathBuf>, root: &Path, cx: &App) -> PathBuf {
    let editing = ws.active_editor(cx).map(|v| v.read(cx).path.clone());
    let is_file = |p: &PathBuf| p.file_name().and_then(|n| n.to_str()).is_some_and(is_requirements_file);
    path.or(editing.filter(is_file)).unwrap_or_else(|| root.join("requirements.txt"))
}

/// Opens the dialog for `path` (see [`target`]) and scans in the background; Cancel stops the scan, and so does
/// asking again.
pub fn start(ws: &mut Workspace, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let path = target(ws, path, &root, cx);
    let named = path.file_name().and_then(|n| n.to_str()).is_some_and(is_requirements_file);
    if !named || !path.is_file() {
        return ws.notify(Level::Info, "Open a requirements file, or add requirements.txt to the project folder", cx);
    }
    let host = ws.backend().host.clone();
    if let Some(open) = ws.deploy_dialog::<SyncDialog>() {
        host.cancel_request(open.read(cx).request);
    }
    let request = RequestId::next();
    let scanned = path.clone();
    let shown = path.strip_prefix(&root).unwrap_or(&path).display().to_string();
    let dialog = cx.new(|cx| SyncDialog::new(shown.clone(), request, cx));
    let id = dialog.entity_id();
    let current = move |ws: &Workspace| ws.deploy_dialog::<SyncDialog>().is_some_and(|d| d.entity_id() == id);
    cx.subscribe_in(&dialog, window, move |ws, _, event: &SyncEvent, window, cx| {
        if !current(ws) {
            return;
        }
        ws.close_dialog(window, cx);
        match event {
            SyncEvent::Close => host.cancel_request(request),
            SyncEvent::Apply { packages, preconditions } => {
                apply(ws, path.clone(), packages.clone(), preconditions.clone(), cx)
            }
        }
    })
    .detach();
    let focus = dialog.read(cx).focus_handle();
    ws.show_dialog(dialog.clone().into(), Some(focus), window, cx);
    cx.spawn_in(window, async move |ws, cx| {
        // What was just typed counts: the host scans once it has the text of the open files.
        for _ in 0..200 {
            let pending = ws.read_with(cx, |ws, cx| {
                let tabs = ws.editors().read(cx).tabs();
                current(ws) && tabs.iter().any(|t| t.read(cx).sync_state(t.read(cx).sync_len()) == Some(false))
            });
            if !pending.unwrap_or(false) {
                break;
            }
            cx.background_executor().timer(Duration::from_millis(10)).await;
        }
        let scan = ws.read_with(cx, |ws, cx| {
            current(ws).then(|| {
                ws.backend().call_trusted(cx, move |host, w| async move {
                    ops::dependencies::python_requirements_sync(&host, &w, scanned, request).await
                })
            })
        });
        let Ok(Some(scan)) = scan else { return };
        let found = scan.await;
        ws.update_in(cx, |ws, window, cx| {
            // The answer of a dialog that was closed or replaced is dropped.
            if !current(ws) {
                return;
            }
            match found {
                Ok(found) if found.scanned == 0 => {
                    ws.close_dialog(window, cx);
                    ws.notify(Level::Info, format!("No Python files found next to {shown}"), cx);
                }
                Ok(found) if found.additions.is_empty() && found.choices.is_empty() && found.manual.is_empty() => {
                    ws.close_dialog(window, cx);
                    let rest = match found.unresolved.len() {
                        0 => String::new(),
                        _ => format!(" Not installed in the interpreter: {}.", found.unresolved.join(", ")),
                    };
                    let text = format!("Nothing to add: the requirements cover the project's imports.{rest}");
                    ws.notify(Level::Info, text, cx);
                }
                Ok(found) => {
                    dialog.update(cx, |d, cx| d.finish(&found, &root, cx));
                }
                Err(e) if e.kind == ErrorKind::Cancelled => {}
                Err(e) => {
                    dialog.update(cx, |d, cx| d.fail(e.message, cx));
                }
            }
        })
        .ok();
    })
    .detach();
}

/// Appends `packages` to `path` as one workspace edit: undoable, and refused when the file is not what was scanned.
fn apply(
    ws: &mut Workspace,
    path: PathBuf,
    packages: Vec<String>,
    preconditions: Vec<WorkspaceEditPrecondition>,
    cx: &mut Context<Workspace>,
) {
    let count = packages.len();
    let task = ws.backend().call(cx, move |host, w| async move {
        let edit = ops::dependencies::python_requirements_sync_edit(&host, &w, path, packages, preconditions).await?;
        if edit.files.is_empty() {
            return Ok(false);
        }
        ops::lsp::apply_workspace_edit(&host, &w, edit).await?;
        Ok(true)
    });
    cx.spawn(async move |ws, cx| {
        let result = task.await;
        ws.update(cx, |ws, cx| match result {
            Ok(true) => {
                let plural = if count == 1 { "" } else { "s" };
                ws.notify(Level::Info, format!("Added {count} requirement{plural}"), cx)
            }
            Ok(false) => ws.notify(Level::Info, "Nothing to add", cx),
            Err(e) if e.kind == ErrorKind::OutOfSync => {
                ws.notify(Level::Warning, "The requirements file changed since it was scanned. Sync again", cx)
            }
            Err(e) => ws.notify(Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_workspace::dependencies::{SyncAddition, SyncChoice};

    fn found() -> RequirementsSync {
        RequirementsSync {
            python: PathBuf::from("/p/.venv/bin/python").into(),
            file: PathBuf::from("/p/requirements.txt").into(),
            additions: vec![
                SyncAddition { package: "Requests".into(), imports: vec!["requests".into()], declared_in: None },
                SyncAddition { package: "PyYAML".into(), imports: vec!["yaml".into()], declared_in: None },
            ],
            choices: vec![SyncChoice {
                import: "google".into(),
                candidates: vec!["google-x".into(), "google-y".into()],
                declared_in: None,
            }],
            manual: Vec::new(),
            scanned: 3,
            pins_hashes: false,
            unresolved: vec!["vanished".into()],
            preconditions: Vec::new(),
        }
    }

    #[test]
    fn an_ambiguous_import_blocks_apply_until_chosen_or_unticked() {
        let mut plan = Plan::new(&found());
        assert_eq!(plan.packages(), ["Requests", "PyYAML"]);
        assert!(!plan.ready(), "the google import has no choice yet");
        plan.picks[0].chosen = Some(1);
        assert!(plan.ready());
        assert_eq!(plan.packages(), ["Requests", "PyYAML", "google-y"]);
        plan.picks[0].chosen = None;
        plan.picks[0].on = false;
        assert!(plan.ready());
        assert_eq!(plan.packages(), ["Requests", "PyYAML"]);
    }

    #[test]
    fn unticked_rows_are_left_out_and_nothing_ticked_is_not_ready() {
        let mut plan = Plan::new(&found());
        plan.picks[0].on = false;
        plan.additions[0].on = false;
        assert_eq!(plan.packages(), ["PyYAML"]);
        plan.additions[1].on = false;
        assert!(plan.packages().is_empty() && !plan.ready());
    }

    #[test]
    fn a_choice_naming_a_package_already_added_is_added_once() {
        let mut plan = Plan::new(&found());
        plan.picks[0].candidates = vec!["pyyaml".into()];
        plan.picks[0].chosen = Some(0);
        assert_eq!(plan.packages(), ["Requests", "PyYAML"]);
        assert!(!Plan::new(&found()).is_empty() && Plan::default().is_empty());
    }

    #[test]
    fn a_package_another_file_declares_starts_unticked() {
        let mut data = found();
        data.additions[0].declared_in = Some("requirements-dev.txt".into());
        let plan = Plan::new(&data);
        assert!(!plan.additions[0].on && plan.additions[1].on);
        assert_eq!(plan.additions[0].declared_in.as_deref(), Some("requirements-dev.txt"));
    }

    #[test]
    fn a_choice_with_a_candidate_another_file_declares_starts_unticked() {
        let mut data = found();
        data.choices[0].declared_in = Some("requirements-dev.txt".into());
        let plan = Plan::new(&data);
        assert!(!plan.picks[0].on && plan.ready());
        assert_eq!(plan.picks[0].declared_in.as_deref(), Some("requirements-dev.txt"));
    }

    #[test]
    fn a_file_that_pins_hashes_is_never_ready() {
        let mut data = found();
        data.choices.clear();
        assert!(Plan::new(&data).ready());
        data.pins_hashes = true;
        let plan = Plan::new(&data);
        assert!(!plan.ready() && !plan.additions.is_empty());
    }
}
