//! The Xcode toolbar and project actions. The host builds schemes and owns simctl and BSP.
//! A destination chosen here is applied to the launch copy only, after saving a run configuration.
use super::*;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Sizable as _, button::ButtonVariants as _};
use ide_run::simulator::{AVAILABLE, IosSimulator};
use ide_run::xcode::{MAC, SIMULATOR_PARAM};

#[derive(Default)]
pub(super) struct Destinations {
    list: Option<Vec<IosSimulator>>,
    preferred: Option<String>,
    /// The destinations listed first, in the order they were pinned.
    pinned: Vec<Pin>,
    revision: usize,
}

/// A pinned destination: its name outlives the device missing from the list.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Pin {
    udid: String,
    name: String,
    runtime: String,
}

impl Pin {
    fn of(device: &IosSimulator) -> Self {
        Self { udid: device.udid.clone(), name: device.name.clone(), runtime: device.runtime.clone() }
    }

    fn label(&self) -> String {
        format!("{} ({})", self.name, self.runtime)
    }
}

/// A destination as the chooser lists it.
#[derive(Debug, PartialEq)]
struct DestinationRow {
    pin: Pin,
    usable: bool,
    /// Why it cannot be chosen.
    state: String,
}

impl DestinationRow {
    fn label(&self) -> String {
        if self.usable { self.pin.label() } else { format!("{} \u{2014} {}", self.pin.label(), self.state) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Boot,
    Reboot,
    ShutDown,
    CopyUdid,
    /// Pins the destination, or unpins it.
    Pin,
}

fn usable(device: &IosSimulator) -> bool {
    !device.physical || device.state == AVAILABLE
}

impl Destinations {
    fn active(&self) -> Option<&str> {
        let devices = self.list.as_ref()?;
        if let Some(id) = self.preferred.as_deref()
            && (id == MAC || devices.iter().any(|d| d.udid == id && usable(d)))
        {
            return Some(id);
        }
        devices
            .iter()
            .find(|d| !d.physical && d.state == "Booted")
            .or_else(|| devices.iter().find(|d| !d.physical && d.name.starts_with("iPhone")))
            .or_else(|| devices.iter().find(|d| !d.physical))
            .map(|d| d.udid.as_str())
    }

    /// The chooser's groups that have rows: the pinned destinations, then the others by what they are.
    fn groups(&self) -> Vec<(&'static str, Vec<DestinationRow>)> {
        let list = self.list.as_deref().unwrap_or_default();
        let row = |d: &IosSimulator| DestinationRow { pin: Pin::of(d), usable: usable(d), state: d.state.clone() };
        let pinned = self.pinned.iter().map(|pin| match list.iter().find(|d| d.udid == pin.udid) {
            Some(device) => row(device),
            None => DestinationRow {
                pin: pin.clone(),
                usable: false,
                state: crate::locale::text("Not connected").to_string(),
            },
        });
        let others = |of: fn(&IosSimulator) -> bool| {
            list.iter().filter(|d| of(d) && !self.pinned.iter().any(|p| p.udid == d.udid)).map(row).collect()
        };
        let mut groups = vec![
            ("Pinned", pinned.collect()),
            ("Booted", others(|d| !d.physical && d.state == "Booted")),
            ("Available", others(|d| !d.physical && d.state != "Booted")),
            ("Devices", others(|d| d.physical)),
        ];
        groups.retain(|(_, rows): &(_, Vec<_>)| !rows.is_empty());
        groups
    }

    /// The actions on single destinations and the ones each applies to.
    fn actions(&self) -> Vec<(&'static str, Act, Vec<Pin>)> {
        let list = self.list.as_deref().unwrap_or_default();
        let of = |state: &str| list.iter().filter(|d| !d.physical && d.state == state).map(Pin::of).collect();
        let unpinned = list.iter().map(Pin::of).filter(|p| !self.pinned.iter().any(|q| q.udid == p.udid));
        let mut actions = vec![
            ("Boot", Act::Boot, of("Shutdown")),
            ("Reboot", Act::Reboot, of("Booted")),
            ("Shut Down", Act::ShutDown, of("Booted")),
            ("Copy UDID", Act::CopyUdid, list.iter().map(Pin::of).collect()),
            ("Pin", Act::Pin, unpinned.collect()),
            ("Unpin", Act::Pin, self.pinned.clone()),
        ];
        actions.retain(|(_, _, pins): &(_, _, Vec<_>)| !pins.is_empty());
        actions
    }

    fn toggle(&mut self, pin: Pin) {
        let count = self.pinned.len();
        self.pinned.retain(|p| p.udid != pin.udid);
        if self.pinned.len() == count {
            self.pinned.push(pin);
        }
    }

    pub(super) fn apply(&self, config: &mut RunConfig) {
        let Some(id) = self.active() else { return };
        // A test, too, runs where its scheme does: the host resolves the destination as for a run.
        if matches!(config.kind.as_str(), "xcode" | "xcode-test" | ide_run::xcode_clean::KIND) {
            let configured = config.extras.params.entry(SIMULATOR_PARAM.into()).or_default();
            if configured.trim().is_empty() {
                *configured = id.to_owned();
            }
        }
    }
}

pub(crate) fn container_actions(path: &Path) -> bool {
    cfg!(target_os = "macos") && matches!(path.extension().and_then(|p| p.to_str()), Some("xcodeproj" | "xcworkspace"))
}

/// A context action never falls back to a different project, including a sibling with the same basename.
fn scheme_for<'a>(
    configs: &'a [RunConfig],
    selected: Option<&str>,
    root: &Path,
    container: Option<&Path>,
) -> Option<&'a RunConfig> {
    configs
        .iter()
        .filter(|c| {
            c.kind == "xcode"
                && container.is_none_or(|path| {
                    let dir = c.cwd.as_deref().map_or_else(|| root.to_owned(), |cwd| root.join(cwd));
                    c.extras.params.get("container").is_some_and(|name| dir.join(name) == path)
                })
        })
        .min_by_key(|c| Some(c.id.as_str()) != selected)
}

pub(super) fn visible(config: &RunConfig) -> bool {
    cfg!(target_os = "macos") || !matches!(config.kind.as_str(), "xcode" | "xcode-test" | ide_run::xcode_clean::KIND)
}

impl Run {
    pub(crate) fn has_xcode(&self) -> bool {
        cfg!(target_os = "macos") && matches!(self.key, Some((_, true))) && self.ios.list.is_some()
    }

    fn destinations_file(&self) -> (PathBuf, BTreeMap<PathBuf, String>) {
        let path = self.backend.dirs.config.join("xcode-destinations.json");
        let pins = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        (path, pins)
    }

    fn pins_file(&self) -> (PathBuf, BTreeMap<PathBuf, Vec<Pin>>) {
        let path = self.backend.dirs.config.join("xcode-pins.json");
        let pins = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        (path, pins)
    }

    fn toggle_pin(&mut self, pin: Pin, cx: &mut Context<Self>) {
        self.ios.toggle(pin);
        let Some((root, _)) = &self.key else { return };
        let (path, mut pins) = self.pins_file();
        match self.ios.pinned.as_slice() {
            [] => pins.remove(root),
            pinned => pins.insert(root.clone(), pinned.to_vec()),
        };
        if let Ok(json) = serde_json::to_vec(&pins)
            && let Err(e) = ide_vfs::write_atomic(&path, &json)
        {
            self.tell(format!("Could not save the run destination: {e}"), cx);
        }
        cx.notify();
    }

    pub(super) fn reset_ios(&mut self, cx: &mut Context<Self>) {
        self.ios = Destinations { revision: self.ios.revision + 1, ..Default::default() };
        if let Some((root, true)) = &self.key
            && cfg!(target_os = "macos")
        {
            self.ios.preferred = self.destinations_file().1.remove(root);
            self.ios.pinned = self.pins_file().1.remove(root).unwrap_or_default();
            self.load_ios(cx);
        }
    }

    fn select_ios(&mut self, id: String, cx: &mut Context<Self>) {
        let Some((root, true)) = &self.key else {
            return;
        };
        let (path, mut pins) = self.destinations_file();
        pins.insert(root.clone(), id.clone());
        self.ios.preferred = Some(id);
        if let Ok(json) = serde_json::to_vec(&pins)
            && let Err(e) = ide_vfs::write_atomic(&path, &json)
        {
            self.tell(format!("Could not save the run destination: {e}"), cx);
        }
        cx.notify();
    }

    pub(super) fn load_ios(&mut self, cx: &mut Context<Self>) {
        if !cfg!(target_os = "macos") || !matches!(self.key, Some((_, true))) {
            return;
        }
        self.ios.revision += 1;
        let revision = self.ios.revision;
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { ops::ios::ios_simulators(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.ios.revision != revision {
                    return;
                }
                let first = this.ios.list.is_none();
                match result {
                    Ok(list) => this.ios.list = list,
                    Err(e) => {
                        // A Mac-only project still has actions when the simulator runtime is missing.
                        this.ios.list.get_or_insert_default();
                        this.tell(e.message, cx);
                    }
                }
                if first && this.has_xcode() {
                    this.check_xcode(cx);
                    this.check_pods(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn simulator(&mut self, change: Option<(String, Act)>, cx: &mut Context<Self>) {
        if !self.has_xcode() {
            return;
        }
        let key = self.key.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            match change {
                Some((id, Act::Reboot)) => {
                    ops::ios::ios_simulator_shutdown(&host, id.clone()).await?;
                    ops::ios::ios_simulator_boot(&host, id).await
                }
                Some((id, Act::ShutDown)) => ops::ios::ios_simulator_shutdown(&host, id).await,
                Some((id, _)) => ops::ios::ios_simulator_boot(&host, id).await,
                None => ops::ios::ios_simulator_open_app(&host, &w).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.key != key {
                    return;
                }
                if let Err(e) = result {
                    this.tell(e.message, cx);
                }
                this.load_ios(cx);
            })
            .ok();
        })
        .detach();
    }
}

impl RunBar {
    pub(super) fn destination(&self, cx: &App) -> Option<AnyElement> {
        let state = self.run.read(cx);
        let list = state.ios.list.as_ref()?;
        let active = state.ios.active().map(str::to_owned);
        let label = match active.as_deref() {
            Some(MAC) => "My Mac".to_owned(),
            id => list
                .iter()
                .find(|d| Some(d.udid.as_str()) == id)
                .map_or_else(|| "Run Destination".into(), |d| d.name.clone()),
        };
        let run = self.run.clone();
        let refresh = self.run.clone();
        Some(
            Button::new("xcode-destination")
                .label(label)
                .small()
                .ghost()
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, window, cx| {
                    let state = run.read(cx);
                    let active = state.ios.active().map(str::to_owned);
                    let mac = run.clone();
                    menu = menu.item(PopupMenuItem::new("My Mac").checked(active.as_deref() == Some(MAC)).on_click(
                        move |_, _, cx| {
                            mac.update(cx, |r, cx| r.select_ios(MAC.to_owned(), cx));
                        },
                    ));
                    for (title, rows) in state.ios.groups() {
                        menu = menu.separator().label(crate::locale::text(title));
                        for row in rows {
                            let (run, id) = (run.clone(), row.pin.udid.clone());
                            menu = menu.item(
                                PopupMenuItem::new(row.label())
                                    .checked(active.as_ref() == Some(&id))
                                    .disabled(!row.usable)
                                    .on_click(move |_, _, cx| {
                                        run.update(cx, |r, cx| r.select_ios(id.clone(), cx));
                                    }),
                            );
                        }
                    }
                    menu = menu.separator();
                    for (title, act, pins) in state.ios.actions() {
                        let run = run.clone();
                        menu = menu.submenu(crate::locale::text(title), window, cx, move |mut sub, _, _| {
                            for pin in &pins {
                                let (run, chosen) = (run.clone(), pin.clone());
                                sub = sub.item(PopupMenuItem::new(pin.label()).on_click(move |_, _, cx| {
                                    run.update(cx, |r, cx| match act {
                                        Act::Pin => r.toggle_pin(chosen.clone(), cx),
                                        Act::CopyUdid => {
                                            cx.write_to_clipboard(ClipboardItem::new_string(chosen.udid.clone()))
                                        }
                                        act => r.simulator(Some((chosen.udid.clone(), act)), cx),
                                    });
                                }));
                            }
                            sub
                        });
                    }
                    let run = run.clone();
                    menu.item(PopupMenuItem::new("Open Simulator").on_click(move |_, _, cx| {
                        run.update(cx, |r, cx| r.simulator(None, cx));
                    }))
                })
                .on_open_change(move |open, _, cx| {
                    if *open {
                        refresh.update(cx, |r, cx| r.load_ios(cx));
                    }
                })
                .into_any_element(),
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operation {
    Clean,
    Delete,
    Regenerate,
    Check,
    Install,
    Update,
}

pub(super) fn command(cwd: &Path, program: &str, args: &[&str]) -> RunConfig {
    let name = format!("{program} {}", args.join(" "));
    RunConfig {
        id: format!("xcode:{name}:{}", cwd.display()),
        name,
        kind: "program".into(),
        command: program.into(),
        args: args.iter().map(|a| (*a).into()).collect(),
        cwd: Some(cwd.to_path_buf().into()),
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn generate(dir: &Path) -> Option<RunConfig> {
    if dir.join("project.yml").is_file() {
        Some(command(dir, "xcodegen", &["generate"]))
    } else if dir.join("Project.swift").is_file() {
        Some(command(dir, "tuist", &["generate", "--no-open"]))
    } else {
        None
    }
}

fn pods(dir: &Path, update: bool) -> RunConfig {
    let verb = if update { "update" } else { "install" };
    if dir.join("Gemfile").is_file() {
        command(dir, "bundle", &["exec", "pod", verb])
    } else {
        command(dir, "pod", &[verb])
    }
}

fn pods_outdated(root: &Path) -> bool {
    root.join("Podfile").is_file()
        && match (std::fs::read(root.join("Podfile.lock")), std::fs::read(root.join("Pods/Manifest.lock"))) {
            (Ok(lock), Ok(manifest)) => lock != manifest,
            _ => true,
        }
}

enum Setup {
    Generate(String, String),
    Install,
    Index,
    Done,
}

fn setup_step(setup: Option<ops::xcode_bsp::XcodeBspSetup>, index: bool) -> Setup {
    match setup {
        Some(s) => match s.tool {
            Some(tool) => Setup::Generate(tool, s.container),
            None => Setup::Install,
        },
        None if index => Setup::Index,
        None => Setup::Done,
    }
}

impl Run {
    fn xcode_notice(
        &self,
        message: String,
        label: &'static str,
        action: impl Fn(&mut Run, &mut Context<Run>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let run = cx.weak_entity();
        let key = self.key.clone();
        let Ok(overlay) = self.workspace.read_with(cx, |w, _| w.overlay().clone()) else {
            return;
        };
        overlay.update(cx, |o, cx| {
            o.notify_with(
                crate::prompt::Level::Warning,
                message,
                vec![(
                    label,
                    Rc::new(move |_, cx| {
                        run.update(cx, |r, cx| {
                            if r.key == key && r.has_xcode() {
                                action(r, cx);
                            }
                        })
                        .ok();
                    }),
                )],
                cx,
            )
        });
    }

    fn check_xcode(&self, cx: &mut Context<Self>) {
        let key = self.key.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let enabled = crate::backend::effective_settings(&host, &w).build.xcode_index_build;
            let mut step = setup_step(ops::xcode_bsp::xcode_bsp_setup(&host, &w).await?, enabled);
            if let Setup::Generate(tool, container) = step {
                ops::xcode_bsp::xcode_bsp_generate(&host, &w, tool, container).await?;
                step = setup_step(None, enabled);
            }
            if matches!(step, Setup::Index)
                && let ide_run::xcode_index::XcodeIndexBuild::Failed { message } =
                    ops::xcode_bsp::xcode_index_build(&host, &w).await?
            {
                return Ok(Some(format!("Xcode index build failed. {message}")));
            }
            let hint = "Install xcode-build-server (brew install xcode-build-server) or sourcekit-xcode-bsp to enable Swift navigation.";
            Ok(matches!(step, Setup::Install).then(|| hint.to_owned()))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.key != key {
                    return;
                }
                if let Some(message) = result.unwrap_or_else(|e| Some(e.message)) {
                    this.xcode_notice(message, "Check Again", |r, cx| r.check_xcode(cx), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn check_pods(&self, cx: &mut Context<Self>) {
        let Some((root, true)) = self.key.clone() else {
            return;
        };
        let check = cx.background_spawn(async move { pods_outdated(&root).then_some(root) });
        cx.spawn(async move |this, cx| {
            let Some(root) = check.await else {
                return;
            };
            this.update(cx, |r, cx| {
                if r.key.as_ref().is_some_and(|(p, t)| p == &root && *t) {
                    r.xcode_notice(
                        "CocoaPods dependencies need installation.".into(),
                        "Pod Install",
                        |r, cx| r.xcode_action(Operation::Install, cx),
                        cx,
                    );
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn xcode_files(
        &self,
        created: &[ide_core::IpcPath],
        removed: &[ide_core::IpcPath],
        cx: &mut Context<Self>,
    ) {
        use ops::xcode_files::{XcodeFileSync, xcode_file_sync};
        if !self.has_xcode() || created.is_empty() && removed.is_empty() {
            return;
        }
        let key = self.key.clone();
        let paths = |items: &[ide_core::IpcPath]| items.iter().map(|p| p.to_path_buf()).collect::<Vec<_>>();
        let (created, removed) = (paths(created), paths(removed));
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { xcode_file_sync(&host, &w, created, removed).await });
        cx.spawn(async move |this, cx| {
            let Ok(Some(sync)) = task.await else {
                return;
            };
            this.update(cx, |r, cx| {
                if r.key != key {
                    return;
                }
                match sync {
                    XcodeFileSync::Generated { dir, tool } => r.xcode_notice(
                        format!("Source files changed. Regenerate the {tool} project."),
                        "Regenerate",
                        move |r, cx| {
                            if let Some(c) = generate(&dir) {
                                r.run_xcode_command(c, cx)
                            }
                        },
                        cx,
                    ),
                    XcodeFileSync::NotInProject { project, files } => r.xcode_notice(
                        format!("Outside all Xcode targets in {} — {}", project.display(), files.join(", ")),
                        "Open in Xcode",
                        move |r, cx| {
                            if let Some(dir) = project.parent() {
                                r.run_xcode_command(command(dir, "/usr/bin/open", &[&project.to_string_lossy()]), cx)
                            }
                        },
                        cx,
                    ),
                }
            })
            .ok();
        })
        .detach();
    }

    fn run_xcode_command(&mut self, config: RunConfig, cx: &mut Context<Self>) {
        let key = self.key.clone();
        let name = config.name.clone();
        self.start_then(
            config,
            move |r, exit, cx| {
                if r.key != key {
                    return;
                }
                if let Some(exit) = exit
                    && !exit.stopped
                {
                    if exit.code == Some(0) {
                        r.reload(cx);
                    } else {
                        r.tell(format!("{name} failed. See the Run window for details."), cx);
                    }
                }
            },
            cx,
        );
    }

    pub(crate) fn xcode_action(&mut self, operation: Operation, cx: &mut Context<Self>) {
        self.xcode_action_on(operation, None, cx);
    }

    pub(crate) fn xcode_action_on(&mut self, operation: Operation, container: Option<&Path>, cx: &mut Context<Self>) {
        if !self.has_xcode() {
            return;
        }
        let Some((root, true)) = self.key.clone() else {
            return;
        };
        let config = match operation {
            Operation::Check => return self.check_xcode(cx),
            Operation::Regenerate => match generate(&root) {
                Some(c) => c,
                None => return self.tell("No project.yml or Project.swift was found.".into(), cx),
            },
            Operation::Install | Operation::Update => {
                if !root.join("Podfile").is_file() {
                    return self.tell("No Podfile was found.".into(), cx);
                }
                pods(&root, operation == Operation::Update)
            }
            Operation::Clean | Operation::Delete => {
                let Some(mut c) = scheme_for(&self.configs, self.selected.as_deref(), &root, container).cloned() else {
                    return self.tell("Choose an Xcode scheme first.".into(), cx);
                };
                if operation == Operation::Delete {
                    return self.confirm_derived_data(c, cx);
                }
                c.kind = ide_run::xcode_clean::KIND.into();
                c.id = format!("xcode-clean:{}", c.id);
                c.name = format!("Clean Build Folder ({})", c.name);
                c.debug_adapter = None;
                c.extras.before_launch.clear();
                c
            }
        };
        self.run_xcode_command(config, cx);
    }

    fn confirm_derived_data(&self, config: RunConfig, cx: &mut Context<Self>) {
        use ops::xcode_clean::{delete_confirmed, xcode_derived_data};
        let (Some(handle), Ok(overlay)) = (self.window.get(), self.workspace.read_with(cx, |w, _| w.overlay().clone()))
        else {
            return;
        };
        let key = self.key.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let cwd = config.cwd.map(|p| p.to_string_lossy().into_owned());
            let params = config.extras.params;
            let paths = xcode_derived_data(&host, &w, cwd.clone(), params.clone()).await?;
            Ok((paths, cwd, params))
        });
        cx.spawn(async move |this, cx| {
            let (paths, cwd, params) = match task.await {
                Ok((paths, _, _)) if paths.is_empty() => {
                    this.update(cx, |r, cx| r.tell("No DerivedData folders were found.".into(), cx)).ok();
                    return;
                }
                Ok(v) => v,
                Err(e) => {
                    this.update(cx, |r, cx| r.tell(e.message, cx)).ok();
                    return;
                }
            };
            if !this.read_with(cx, |r, _| r.key == key).unwrap_or(false) {
                return;
            }
            let prompt = Prompt {
                title: "Delete DerivedData".into(),
                body: crate::locale::message("Move these folders to the Trash?\n{paths}", "paths", &paths.join("\n")),
                input: None,
                choices: vec![
                    Choice::new("Move to Trash", move |_, _, cx| {
                        this.update(cx, |r, cx| {
                            if r.key != key || !r.has_xcode() {
                                return;
                            }
                            let task = r.backend.call_trusted(cx, move |host, w| async move {
                                delete_confirmed(&host, &w, cwd, params, paths).await
                            });
                            cx.spawn(async move |this, cx| {
                                if let Err(e) = task.await {
                                    this.update(cx, |r, cx| r.tell(e.message, cx)).ok();
                                }
                            })
                            .detach();
                        })
                        .ok();
                    })
                    .danger(),
                    Choice::cancel(),
                ],
            };
            handle.update(cx, |_, window, cx| overlay.update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn phone(name: &str, state: &str) -> IosSimulator {
        IosSimulator {
            udid: name.into(),
            name: name.into(),
            runtime: "iOS 26".into(),
            state: state.into(),
            physical: false,
        }
    }

    #[test]
    fn xcode_uses_a_preferred_device_or_a_booted_simulator_then_an_iphone_then_the_first() {
        let mut choices = Destinations { list: Some(vec![phone("iPad", "Shutdown")]), ..Default::default() };
        assert_eq!(choices.active(), Some("iPad"));
        choices.list.as_mut().unwrap().push(phone("iPhone 17", "Shutdown"));
        assert_eq!(choices.active(), Some("iPhone 17"));
        choices.list.as_mut().unwrap().push(phone("iPad Pro", "Booted"));
        choices.preferred = Some("gone".into());
        assert_eq!(choices.active(), Some("iPad Pro"));
        let mut device = phone("My Phone", AVAILABLE);
        device.physical = true;
        choices.list.as_mut().unwrap().push(device);
        choices.preferred = Some("My Phone".into());
        assert_eq!(choices.active(), Some("My Phone"));
        let mut c = command(Path::new("."), "xcodebuild", &[]);
        c.kind = "xcode".into();
        choices.apply(&mut c);
        assert_eq!(c.extras.params[SIMULATOR_PARAM], "My Phone");
        choices.preferred = Some(MAC.into());
        choices.apply(&mut c);
        assert_eq!(c.extras.params[SIMULATOR_PARAM], "My Phone", "an explicit configuration wins");
        let mut test = command(Path::new("."), "xcodebuild", &[]);
        test.kind = "xcode-test".into();
        choices.apply(&mut test);
        choices.apply(&mut test);
        assert_eq!(test.extras.params[SIMULATOR_PARAM], MAC);
        assert!(test.args.is_empty(), "the host picks the destination: {:?}", test.args);
        choices.preferred = None;
        let mut test = command(Path::new("."), "xcodebuild", &[]);
        test.kind = "xcode-test".into();
        choices.apply(&mut test);
        assert_eq!(test.extras.params[SIMULATOR_PARAM], "iPad Pro");
        assert!(test.args.is_empty(), "the host resolves where the scheme runs: {:?}", test.args);
    }

    #[test]
    fn pinned_destinations_come_first_and_stay_while_they_are_not_connected() {
        let mut phone_device = phone("My Phone", AVAILABLE);
        phone_device.physical = true;
        let list = vec![phone("iPad", "Booted"), phone("iPhone 17", "Shutdown"), phone_device.clone()];
        let mut ios = Destinations { list: Some(list), ..Default::default() };
        let shown = |ios: &Destinations| {
            let rows = |rows: Vec<DestinationRow>| rows.iter().map(DestinationRow::label).collect::<Vec<_>>();
            ios.groups().into_iter().map(|(title, r)| (title, rows(r))).collect::<Vec<_>>()
        };
        ios.toggle(Pin::of(&phone_device));
        ios.toggle(Pin::of(&phone("iPhone 17", "")));
        let pinned = vec!["My Phone (iOS 26)".to_owned(), "iPhone 17 (iOS 26)".to_owned()];
        assert_eq!(shown(&ios), [("Pinned", pinned), ("Booted", vec!["iPad (iOS 26)".into()])]);
        let actions = |ios: &Destinations| {
            let names = |pins: Vec<Pin>| pins.into_iter().map(|p| p.name).collect::<Vec<_>>().join(", ");
            ios.actions().into_iter().map(|(title, _, pins)| format!("{title}: {}", names(pins))).collect::<Vec<_>>()
        };
        assert_eq!(
            actions(&ios),
            [
                "Boot: iPhone 17",
                "Reboot: iPad",
                "Shut Down: iPad",
                "Copy UDID: iPad, iPhone 17, My Phone",
                "Pin: iPad",
                "Unpin: My Phone, iPhone 17",
            ]
        );

        ios.list.as_mut().unwrap().pop();
        assert_eq!(shown(&ios)[0].1[0], "My Phone (iOS 26) \u{2014} Not connected");
        assert!(!ios.groups()[0].1[0].usable, "it is only listed so it can be unpinned");
        ios.toggle(Pin::of(&phone_device));
        assert_eq!(shown(&ios)[0].1, ["iPhone 17 (iOS 26)"]);
    }

    #[test]
    fn xcode_project_actions_only_select_schemes_in_that_container() {
        let root = Path::new("/repo");
        let config = |name: &str, folder: &str| {
            let mut c = command(&root.join(folder), "xcodebuild", &[]);
            c.kind = "xcode".into();
            c.id = name.into();
            c.extras.params.insert("container".into(), "App.xcodeproj".into());
            c
        };
        let configs = [config("App", "a"), config("Demo", "b"), config("Tests", "b")];
        let target = root.join("b/App.xcodeproj");
        let pick = |name| scheme_for(&configs, Some(name), root, Some(&target)).unwrap().id.clone();
        assert_eq!(pick("App"), "Demo");
        assert_eq!(pick("Tests"), "Tests");
        assert!(scheme_for(&configs, Some("Tests"), root, Some(Path::new("/repo/App.xcodeproj"))).is_none());
        assert_eq!(container_actions(&target), cfg!(target_os = "macos"));
        assert_eq!(container_actions(Path::new("App.xcworkspace")), cfg!(target_os = "macos"));
        assert!(!container_actions(Path::new("App.swift")));
    }

    #[test]
    fn xcode_configuration_and_actions_are_macos_only() {
        let mut c = command(Path::new("."), "xcodebuild", &[]);
        for kind in ["xcode", "xcode-test", "xcode-clean"] {
            c.kind = kind.into();
            assert_eq!(visible(&c), cfg!(target_os = "macos"));
        }
        assert_eq!(KINDS.contains(&"xcode"), cfg!(target_os = "macos"));
        assert_eq!(runtypes::type_for("xcode").is_some(), cfg!(target_os = "macos"));
        let actions = crate::keymap::keymap_actions();
        for name in [
            "xcode.cleanBuildFolder",
            "xcode.deleteDerivedData",
            "xcode.regenerateProject",
            "xcode.bsp.check",
            "cocoapods.install",
            "cocoapods.update",
        ] {
            assert_eq!(actions.iter().any(|a| a.id == name), cfg!(target_os = "macos"));
        }
    }

    #[test]
    fn xcode_bsp_setup_generates_then_indexes_only_if_enabled() {
        let setup = |tool: Option<&str>| {
            Some(ops::xcode_bsp::XcodeBspSetup { container: "App.xcworkspace".into(), tool: tool.map(str::to_owned) })
        };
        assert!(matches!(setup_step(setup(None), true), Setup::Install));
        assert!(
            matches!(setup_step(setup(Some("xcode-build-server")),true),Setup::Generate(t,c) if t=="xcode-build-server" && c=="App.xcworkspace")
        );
        assert!(matches!(setup_step(None, true), Setup::Index));
        assert!(matches!(setup_step(None, false), Setup::Done));
    }

    #[test]
    fn xcode_actions_choose_the_project_generator_and_the_pods_command() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let write = |file: &str| std::fs::write(root.join(file), "").unwrap();
        let cli = |c: RunConfig| format!("{} {}", c.command, c.args.join(" "));
        assert!(generate(root).is_none());
        write("Project.swift");
        assert_eq!(cli(generate(root).unwrap()), "tuist generate --no-open");
        write("project.yml");
        assert_eq!(cli(generate(root).unwrap()), "xcodegen generate");
        assert_eq!(cli(pods(root, false)), "pod install");
        write("Gemfile");
        assert_eq!(cli(pods(root, true)), "bundle exec pod update");
        assert!(!pods_outdated(root));
        write("Podfile");
        assert!(pods_outdated(root));
        write("Podfile.lock");
        std::fs::create_dir(root.join("Pods")).unwrap();
        write("Pods/Manifest.lock");
        assert!(!pods_outdated(root));
    }
}
