//! The running Unity Editor of a Unity project, beside the run widget: Play, Pause, Step and the connection, whose menu
//! refreshes the assets and adds the OpenIDEA package the Editor answers through.

use crate::backend::Backend;
use crate::ctxpop::{self, Row};
use crate::icons;
use crate::locale::{message, text};
use crate::prompt::Level;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::error::ErrorKind;
use ide_core::event::{UnityEditorState, UnityPipelineState, UnityPlayMode, UnityRecompileResult};
use ide_core::{IdeEvent, RequestId};
use ide_host::ops;
use ide_workspace::unity::editor::UnityCommand;
use ide_workspace::unity::package::UnityPackage;
use std::path::PathBuf;

actions!(unity, [PlayInUnity, PauseInUnity, StepInUnity, RefreshUnityAssets, RecompileUnityScripts, AddUnityPackage]);

const REFRESH: usize = 0;
const ATTACH: usize = 1;
const PACKAGE: usize = 2;
const SETTINGS: usize = 3;
const MODEL: usize = 4;
const RECOMPILE: usize = 5;
const STATUS: usize = 6;

pub struct UnityBar {
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    /// The Unity project and whether it is trusted; `None` shows nothing.
    project: Option<(PathBuf, bool)>,
    package: UnityPackage,
    state: UnityEditorState,
    /// The Editor's com.unity.pipeline service, which recompiles scripts and says what the Editor does.
    pipeline: UnityPipelineState,
    recompiling: Option<RequestId>,
    menu: Option<Point<Pixels>>,
}

/// Why the controls are off, or `None` while they work.
fn off(state: UnityEditorState, trusted: bool) -> Option<&'static str> {
    if !trusted {
        return Some("Unity controls are disabled in Restricted Mode.");
    }
    match state {
        UnityEditorState::Connected { .. } => None,
        UnityEditorState::Reconnecting => Some("Unity is busy or reloading scripts"),
        UnityEditorState::NotRunning => Some("Open this project in the Unity Editor"),
        UnityEditorState::NotConnected => Some(
            "Unity does not answer. Install version 1.1.0 or later of the OpenIDEA package and select OpenIDEA as \
             Unity's external script editor.",
        ),
    }
}

/// What the Editor does, as its pipeline service says.
fn pipeline_lines(state: UnityPipelineState) -> Vec<&'static str> {
    match state {
        UnityPipelineState::NotConnected => Vec::new(),
        UnityPipelineState::Reconnecting => vec!["Reconnecting to Unity\u{2026}"],
        UnityPipelineState::Connected { play_mode, compiling, domain_reload } => {
            let mode = match play_mode {
                UnityPlayMode::Stopped => "Edit mode",
                UnityPlayMode::Playing => "Playing",
                UnityPlayMode::Paused => "Paused",
            };
            let compiling = compiling.then_some("Compiling scripts\u{2026}");
            let reload = domain_reload.then_some("Reloading scripts\u{2026}");
            [Some(mode), compiling, reload].into_iter().flatten().collect()
        }
    }
}

impl UnityBar {
    pub fn new(backend: Backend, workspace: WeakEntity<Workspace>) -> Self {
        let (package, state) = (UnityPackage::Installed, UnityEditorState::NotRunning);
        Self {
            backend,
            workspace,
            project: None,
            package,
            state,
            pipeline: UnityPipelineState::NotConnected,
            recompiling: None,
            menu: None,
        }
    }

    /// Follows the Unity Editor of `project` (its folder, trust and package); `None` for any other project.
    pub fn set_project(&mut self, project: Option<(PathBuf, bool, UnityPackage)>, cx: &mut Context<Self>) {
        (self.state, self.menu) = (UnityEditorState::NotRunning, None);
        self.stop_recompile();
        self.package = project.as_ref().map_or(UnityPackage::Installed, |p| p.2);
        self.project = project.map(|(root, trusted, _)| (root, trusted));
        self.follow(cx);
        cx.notify();
    }

    pub fn trust_changed(&mut self, trusted: bool, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_mut() else { return };
        project.1 = trusted;
        self.state = UnityEditorState::NotRunning;
        self.stop_recompile();
        self.follow(cx);
        cx.notify();
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let Some((root, true)) = self.project.clone() else { return };
        let task =
            self.backend.call_trusted(cx, |host, w| async move { ops::unity::unity_editor_state(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let Ok(state) = task.await else { return };
            this.update(cx, |this, cx| {
                // An event that came meanwhile is newer.
                if this.state == UnityEditorState::NotRunning && this.project == Some((root, true)) {
                    this.set_state(state, cx);
                }
            })
            .ok();
        })
        .detach();
        let (task, of) = (
            self.backend.call_trusted(cx, |host, w| async move { ops::unity::unity_pipeline_state(&host, &w).await }),
            self.project.clone(),
        );
        cx.spawn(async move |this, cx| {
            let Ok(state) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.pipeline == UnityPipelineState::NotConnected && this.project == of {
                    this.set_pipeline(state, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Forgets the service of the Editor and cancels a recompile it runs.
    fn stop_recompile(&mut self) {
        self.pipeline = UnityPipelineState::NotConnected;
        if let Some(request) = self.recompiling.take() {
            self.backend.host.cancel_request(request);
        }
    }

    pub fn set_pipeline(&mut self, state: UnityPipelineState, cx: &mut Context<Self>) {
        if self.trusted() && self.pipeline != state {
            self.pipeline = state;
            cx.notify();
        }
    }

    pub fn can_recompile(&self) -> bool {
        self.trusted() && self.recompiling.is_none() && matches!(self.pipeline, UnityPipelineState::Connected { .. })
    }

    /// Runs `then` once the files are saved: Unity reads them on disk.
    fn saved_then(&self, then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        let (this, workspace) = (cx.weak_entity(), self.workspace.clone());
        cx.defer(move |cx| {
            let Ok(editors) = workspace.read_with(cx, |w, _| w.editors().clone()) else { return };
            if editors.read(cx).to_save(cx).is_empty() {
                this.update(cx, then).ok();
                return;
            }
            let then = move |_: &mut Window, cx: &mut App| drop(this.update(cx, then));
            editors.update(cx, |e, cx| e.save_all_then(then, cx));
        });
    }

    /// Saves all files, then has Unity compile the scripts; its compiler errors go to Problems.
    pub fn recompile(&mut self, cx: &mut Context<Self>) {
        self.saved_then(Self::recompile_saved, cx);
    }

    fn recompile_saved(&mut self, cx: &mut Context<Self>) {
        if !self.can_recompile() {
            return;
        }
        let Ok(project) = self.backend.host.project(&self.backend.window) else { return };
        let request = RequestId::next();
        self.recompiling = Some(request);
        let (sink, id, host) = (project.sink.clone(), ide_core::TaskId::next(), self.backend.host.clone());
        let event = move |done| IdeEvent::Task {
            id,
            title: "Recompile Scripts".into(),
            message: None,
            fraction: None,
            done,
            cancellable: !done,
        };
        sink.emit(event(false));
        let handle = ide_core::task::on_cancel(id, move || host.cancel_request(request));
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::unity::unity_recompile_scripts(&host, &w, request).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            drop(handle);
            sink.emit(event(true));
            this.update(cx, |this, cx| {
                if this.recompiling != Some(request) {
                    return;
                }
                this.recompiling = None;
                cx.notify();
                let body = match result {
                    Ok(UnityRecompileResult::Failed { .. }) => {
                        text("Unity scripts failed to compile. Compiler errors are listed in Problems.").to_string()
                    }
                    Err(e) if e.kind != ErrorKind::Cancelled => {
                        message("Unity did not recompile scripts: {error}", "error", &text(&e.message))
                    }
                    _ => return,
                };
                this.tell(Level::Warning, body, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn set_state(&mut self, state: UnityEditorState, cx: &mut Context<Self>) {
        if self.trusted() && self.state != state {
            self.state = state;
            cx.notify();
        }
    }

    pub fn state(&self) -> UnityEditorState {
        self.state
    }

    pub fn is_unity(&self) -> bool {
        self.project.is_some()
    }

    fn trusted(&self) -> bool {
        self.project.as_ref().is_some_and(|p| p.1)
    }

    fn off(&self) -> Option<&'static str> {
        off(self.state, self.trusted())
    }

    pub fn connected(&self) -> bool {
        self.trusted() && matches!(self.state, UnityEditorState::Connected { .. })
    }

    fn playing(&self) -> bool {
        self.connected() && matches!(self.state, UnityEditorState::Connected { playing: true, .. })
    }

    fn paused(&self) -> bool {
        self.connected() && matches!(self.state, UnityEditorState::Connected { paused: true, .. })
    }

    /// Whether the project can get the package or a newer one; an unreadable manifest says what is wrong when asked.
    pub fn can_add_package(&self) -> bool {
        self.trusted() && self.package != UnityPackage::Installed
    }

    fn play_off(&self) -> Option<&'static str> {
        let broken = matches!(self.state, UnityEditorState::Connected { playing: false, compile_errors: true, .. });
        self.off().or(broken.then_some("Fix the compile errors to enter Play mode"))
    }

    fn step_off(&self) -> Option<&'static str> {
        self.off().or((!self.playing()).then_some("Available in Play mode"))
    }

    /// The command of Play, Pause or Step in the Editor's current state, or why there is none.
    pub fn command(&self, action: &dyn Action) -> Result<UnityCommand, &'static str> {
        let (why, command) = if action.partial_eq(&PlayInUnity) {
            (self.play_off(), if self.playing() { UnityCommand::Stop } else { UnityCommand::Play })
        } else if action.partial_eq(&PauseInUnity) {
            (self.off(), if self.paused() { UnityCommand::Unpause } else { UnityCommand::Pause })
        } else if action.partial_eq(&StepInUnity) {
            (self.step_off(), UnityCommand::Step)
        } else {
            (self.off(), UnityCommand::Refresh)
        };
        why.map_or(Ok(command), Err)
    }

    fn tell(&self, level: Level, body: String, cx: &mut Context<Self>) {
        let workspace = self.workspace.clone();
        cx.defer(move |cx| drop(workspace.update(cx, |w, cx| w.notify(level, body, cx))));
    }

    /// Runs `action`, or says why it is off.
    pub fn run(&mut self, action: &dyn Action, cx: &mut Context<Self>) {
        match self.command(action) {
            Err(why) => self.tell(Level::Info, text(why).to_string(), cx),
            Ok(UnityCommand::Refresh) => {
                self.saved_then(|this, cx| this.send(UnityCommand::Refresh, cx), cx);
            }
            Ok(command) => self.send(command, cx),
        }
    }

    fn send(&mut self, command: UnityCommand, cx: &mut Context<Self>) {
        if !self.connected() {
            return;
        }
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::unity::unity_editor_command(&host, &w, command).await });
        cx.spawn(async move |this, cx| {
            let Err(e) = task.await else { return };
            let body = message("Unity did not receive the command: {error}", "error", text(&e.message).as_ref());
            this.update(cx, |this, cx| this.tell(Level::Warning, body, cx)).ok();
        })
        .detach();
    }

    /// Adds the OpenIDEA package to the project's manifest, or raises its version.
    pub fn add_package(&mut self, cx: &mut Context<Self>) {
        let task =
            self.backend.call_trusted(cx, |host, w| async move { ops::unity::unity_add_package(&host, &w).await });
        let root = self.project.as_ref().map(|p| p.0.clone());
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.project.as_ref().map(|p| &p.0) != root.as_ref() {
                    return;
                }
                let (level, body) = match result {
                    Ok(before) => {
                        this.package = UnityPackage::Installed;
                        cx.notify();
                        let done = match before {
                            UnityPackage::Installed => return,
                            UnityPackage::Outdated => {
                                "OpenIDEA package updated. Switch to Unity to install the new version."
                            }
                            _ => {
                                "OpenIDEA package added. Switch to Unity to install it. Then select OpenIDEA as the \
                                 external script editor in Preferences > External Tools and regenerate the project \
                                 files."
                            }
                        };
                        (Level::Info, text(done).to_string())
                    }
                    Err(e) => {
                        let why = text(&e.message).to_string();
                        (Level::Warning, message("Packages/manifest.json was not changed: {error}", "error", &why))
                    }
                };
                this.tell(level, body, cx);
            })
            .ok();
        })
        .detach();
    }

    fn button(&self, id: &'static str, icon: &str, tip: String, on: bool, pressed: bool, cx: &App) -> Stateful<Div> {
        let p = theme::palette(cx);
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .size(metrics::titlebar_button())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::toolbar_button_radius())
            .when(pressed, |d| d.bg(p.toolbar_hover))
            .when(on, |d| d.cursor_pointer().hover(|d| d.bg(p.toolbar_hover)))
            .child(div().when(!on, |d| d.opacity(0.4)).child(icons::icon(icon, metrics::ICON, cx)))
            .tooltip(theme::tooltip(tip))
    }
}

impl Render for UnityBar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.project.is_none() {
            return div();
        }
        let tip = |label: &str, off: Option<&'static str>| match off {
            Some(why) => format!("{}: {}", text(label), text(why)),
            None => text(label).to_string(),
        };
        let (play, pause, step) = (self.play_off(), self.off(), self.step_off());
        let lines = if self.trusted() { pipeline_lines(self.pipeline) } else { Vec::new() };
        let connected = self.connected() || self.can_recompile() || self.recompiling.is_some();
        let status = if connected { "Connected to Unity Editor" } else { "Not Connected to Unity Editor" };
        let icon = if connected { "unity-connected" } else { "unity-disconnected" };
        let title = match lines.as_slice() {
            [] => tip(status, self.off()),
            lines => {
                let lines: Vec<_> = lines.iter().map(|l| text(l)).collect();
                format!("{}: {}", text(status), lines.join(" \u{b7} "))
            }
        };
        let rows = [
            ("unity-play", "run", "Play or Stop in Unity", play, self.playing()),
            ("unity-pause", "pause", "Pause or Resume in Unity", pause, self.paused()),
            ("unity-step", "unity-step", "Step One Frame in Unity", step, false),
        ];
        let buttons = rows.map(|(id, icon, label, off, pressed)| {
            self.button(id, icon, tip(label, off), off.is_none(), pressed, cx).on_click(cx.listener(
                move |this, _, _, cx| {
                    let action: &dyn Action = match id {
                        "unity-play" => &PlayInUnity,
                        "unity-pause" => &PauseInUnity,
                        _ => &StepInUnity,
                    };
                    this.run(action, cx)
                },
            ))
        });
        let connection = self.button("unity-connection", icon, title, true, self.menu.is_some(), cx).on_click(
            cx.listener(|this, e: &ClickEvent, _, cx| {
                this.menu = Some(e.position() + point(px(0.), px(12.)));
                cx.notify();
            }),
        );
        let menu = self.menu.map(|at| {
            let mut rows: Vec<Row> = lines.iter().map(|line| Row::item(STATUS, *line).when(false)).collect();
            if !rows.is_empty() {
                rows.push(Row::Sep);
            }
            rows.extend([
                Row::item(RECOMPILE, "Recompile Scripts").when(self.can_recompile()),
                Row::item(REFRESH, "Refresh Unity Assets").when(self.connected()),
                Row::item(ATTACH, "Attach to Process\u{2026}").when(self.trusted()),
                Row::item(PACKAGE, "Add or Update OpenIDEA Package").when(self.can_add_package()),
                Row::item(MODEL, "Show Unity Project Model"),
                Row::Sep,
                Row::item(SETTINGS, "Unity Settings\u{2026}"),
            ]);
            let (pick, close) = (cx.entity(), cx.entity());
            ctxpop::menu(
                "unity-menu",
                at,
                &rows,
                move |id| {
                    let bar = pick.clone();
                    Box::new(move |_, window, cx| {
                        bar.update(cx, |this, cx| {
                            this.menu = None;
                            cx.notify();
                            match id {
                                RECOMPILE => this.recompile(cx),
                                REFRESH => this.run(&RefreshUnityAssets, cx),
                                PACKAGE => this.add_package(cx),
                                _ => {}
                            }
                        });
                        match id {
                            MODEL => window.dispatch_action(crate::unitymodel::ShowUnityProjectModel.boxed_clone(), cx),
                            ATTACH => window.dispatch_action(crate::debug::AttachToProcess.boxed_clone(), cx),
                            SETTINGS => {
                                let backend = bar.read(cx).backend.clone();
                                crate::settings::open(backend, Some("languages.unity"), window, cx)
                            }
                            _ => {}
                        }
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div().flex().flex_row().items_center().gap(px(2.)).children(buttons).child(connection).children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_controls_say_why_they_are_off() {
        let connected =
            UnityEditorState::Connected { playing: false, paused: false, compiling: false, compile_errors: false };
        assert_eq!(off(connected, true), None);
        assert!(off(connected, false).unwrap().contains("Restricted Mode"));
        assert!(off(UnityEditorState::NotRunning, true).unwrap().contains("Open this project"));
        assert!(off(UnityEditorState::NotConnected, true).unwrap().contains("1.1.0"));
    }
}
