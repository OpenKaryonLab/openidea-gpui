//! Run devices plugins list (`contributes.devices`: simulators, emulators, phones): the provider that applies to a
//! configuration, the device chosen for it per project, and what running on that device adds to the launch.

use super::*;
use ide_host::plugins::commands::{plugin_device_prepare, plugin_device_providers, plugin_devices};
use ide_host::plugins::devices::{Device, DeviceProvider};

/// A device and the provider that listed it.
pub type Chosen = (DeviceProvider, Device);

#[derive(Default)]
pub(super) struct PluginDevices {
    providers: Vec<DeviceProvider>,
    lists: BTreeMap<String, Listing>,
    /// By provider key, in this project.
    selected: BTreeMap<String, Device>,
    revision: usize,
}

#[derive(Default)]
struct Listing {
    devices: Option<Vec<Device>>,
    error: Option<String>,
    loading: bool,
    asked: usize,
}

fn key(p: &DeviceProvider) -> String {
    format!("{}/{}", p.plugin_id, p.id)
}

/// Whether the devices of `p` are for `config`: its pattern finds the command line or a parameter.
fn applies(p: &DeviceProvider, config: &RunConfig) -> bool {
    let words = std::iter::once(&config.command).chain(&config.args).chain(config.extras.params.values());
    let line = words.map(String::as_str).collect::<Vec<_>>().join(" ");
    regex::Regex::new(&p.applies_to).is_ok_and(|r| r.is_match(&line))
}

/// `config` on its device: the provider's environment, and its arguments unless a debugger starts the program.
pub fn on_device(config: &mut RunConfig, (provider, device): &Chosen, debug: bool) {
    let expand = |s: &String| s.replace("${device.id}", &device.id).replace("${device.name}", &device.name);
    config.env.extend(provider.env.iter().map(|(k, v)| (k.clone(), expand(v))));
    if !debug {
        config.args.extend(provider.run_args.iter().map(expand));
    }
}

type Saved = BTreeMap<PathBuf, BTreeMap<String, Device>>;

impl Run {
    fn device_choices(&self) -> (PathBuf, Saved) {
        let path = self.backend.dirs.config.join("run-devices.json");
        let saved = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        (path, saved)
    }

    /// Reads which providers the enabled plugins have, and the devices chosen in this project.
    pub fn load_device_providers(&mut self, cx: &mut Context<Self>) {
        let revision = self.devices.revision + 1;
        self.devices.revision = revision;
        let Some((root, true)) = self.key.clone() else {
            self.devices = PluginDevices { revision, ..Default::default() };
            return;
        };
        let Some(plugins) = self.backend.plugins() else { return };
        self.devices.selected = self.device_choices().1.remove(&root).unwrap_or_default();
        let task = self.backend.call_trusted(cx, move |_, _| async move { plugin_device_providers(&plugins).await });
        cx.spawn(async move |this, cx| {
            let providers = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.devices.revision == revision && this.devices.providers != providers {
                    this.devices.providers = providers;
                    this.devices.lists.clear();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The provider whose devices the selected configuration runs on.
    pub fn device_provider(&self) -> Option<&DeviceProvider> {
        self.provider_for(self.selected_config()?)
    }

    fn provider_for(&self, config: &RunConfig) -> Option<&DeviceProvider> {
        self.devices.providers.iter().find(|p| applies(p, config))
    }

    /// The device `config` runs on, when a provider applies to it and one is chosen.
    pub fn chosen_device(&self, config: &RunConfig) -> Option<Chosen> {
        let provider = self.provider_for(config)?;
        Some((provider.clone(), self.devices.selected.get(&key(provider))?.clone()))
    }

    /// Lists the devices of the selected configuration the first time it is shown, so that a running one is chosen
    /// before the first run.
    pub(super) fn list_devices_once(&mut self, cx: &mut Context<Self>) {
        if self.device_provider().is_some_and(|p| !self.devices.lists.contains_key(&key(p))) {
            self.list_devices(cx);
        }
    }

    /// Lists the devices of the selected configuration's provider now; a failure keeps the previous list.
    pub fn list_devices(&mut self, cx: &mut Context<Self>) {
        let Some(provider) = self.device_provider().cloned() else { return };
        let Some(plugins) = self.backend.plugins() else { return };
        let list = self.devices.lists.entry(key(&provider)).or_default();
        list.loading = true;
        list.asked += 1;
        let (asked, project) = (list.asked, self.key.clone());
        let (plugin, id) = (provider.plugin_id.clone(), provider.id.clone());
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { plugin_devices(&host, &plugins, &w, plugin, id).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                let Some(list) = this.devices.lists.get_mut(&key(&provider)).filter(|l| l.asked == asked) else {
                    return;
                };
                if this.key != project {
                    return;
                }
                list.loading = false;
                match result {
                    Ok(devices) => {
                        list.error = None;
                        // Nothing chosen yet: the device that is already running.
                        let chosen = match this.devices.selected.get(&key(&provider)) {
                            Some(d) => devices.iter().find(|x| x.id == d.id && x != &d).cloned(),
                            None => devices.iter().find(|d| d.running).cloned(),
                        };
                        list.devices = Some(devices);
                        if let Some(device) = chosen {
                            this.select_device(&provider, device, cx);
                        }
                    }
                    Err(e) => list.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn select_device(&mut self, provider: &DeviceProvider, device: Device, cx: &mut Context<Self>) {
        self.devices.selected.insert(key(provider), device);
        if let Some((root, _)) = &self.key {
            let (path, mut saved) = self.device_choices();
            saved.insert(root.clone(), self.devices.selected.clone());
            if let Ok(json) = serde_json::to_vec(&saved)
                && let Err(e) = ide_vfs::write_atomic(&path, &json)
            {
                self.tell(format!("Could not save the run device: {e}"), cx);
            }
        }
        cx.notify();
    }

    /// Gets the device ready (its provider may boot an emulator, which takes minutes) and answers it with the id to
    /// run with.
    pub fn prepare_device(
        &self,
        (provider, mut device): Chosen,
        cx: &mut Context<Self>,
    ) -> Task<Result<Chosen, String>> {
        let Some(plugins) = self.backend.plugins() else { return Task::ready(Err("no plugins".into())) };
        let (plugin, id, on) = (provider.plugin_id.clone(), provider.id.clone(), device.id.clone());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            plugin_device_prepare(&host, &plugins, &w, plugin, id, on).await
        });
        let text = crate::locale::message("Preparing {device}\u{2026}", "device", &device.name);
        let workspace = self.workspace.clone();
        cx.spawn(async move |_, cx| {
            workspace.update(cx, |w, cx| w.notify(crate::prompt::Level::Info, text, cx)).ok();
            device.id = task.await.map_err(|e| e.message)?;
            Ok((provider, device))
        })
    }

    /// Prepares the device and then launches `config` on it.
    pub(super) fn launch_on_device(&mut self, config: RunConfig, mut job: Job, chosen: Chosen, cx: &mut Context<Self>) {
        if !self.devices_preparing.insert(config.id.clone()) {
            let why = format!("{} is already starting", config.name);
            return job.fail(self, why, cx);
        }
        let task = self.prepare_device(chosen, cx);
        let project = self.key.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.devices_preparing.remove(&config.id);
                match result {
                    _ if this.key != project => job.finish(this, false, cx),
                    Ok(chosen) => {
                        job.device = Some(chosen);
                        this.launch(config, job, cx);
                    }
                    Err(e) => {
                        let why = prepare_failed(&config.name, &e);
                        this.tell(why.clone(), cx);
                        job.fail(this, why, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }
}

pub fn prepare_failed(config: &str, why: &str) -> String {
    format!("{} {why}", crate::locale::message("Cannot prepare the device for '{config}'.", "config", config))
}

impl RunBar {
    /// The name on the device chooser, when a plugin's devices are for the selected configuration.
    pub(super) fn plugin_device(&self, cx: &App) -> Option<String> {
        let run = self.run.read(cx);
        let provider = run.device_provider()?;
        let chosen = run.devices.selected.get(&key(provider));
        Some(chosen.map_or_else(|| crate::locale::text("Select Device").to_string(), |d| d.name.clone()))
    }

    pub(super) fn plugin_device_popup(&self, frame: Stateful<Div>, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        let run = self.run.read(cx);
        let Some(provider) = run.device_provider().cloned() else { return frame };
        let list = run.devices.lists.get(&key(&provider));
        let selected = run.devices.selected.get(&key(&provider)).map(|d| d.id.clone());
        let devices = list.and_then(|l| l.devices.clone());
        let (error, loading) = (list.and_then(|l| l.error.clone()), list.is_some_and(|l| l.loading));
        let mut groups: Vec<(String, Vec<Device>)> = Vec::new();
        for d in devices.iter().flatten() {
            let group = d.group.clone().unwrap_or_else(|| provider.name.clone());
            match groups.iter_mut().find(|g| g.0 == group) {
                Some(g) => g.1.push(d.clone()),
                None => groups.push((group, vec![d.clone()])),
            }
        }
        let note = |text: SharedString| div().px(px(8.)).py(px(4.)).text_color(p.fg_muted).child(text);
        let mut frame = frame;
        for (title, devices) in groups {
            frame = frame.child(note(title.into()).text_size(metrics::fs_small()));
            for d in devices {
                let (id, provider) = (d.id.clone(), provider.clone());
                let icon = (selected.as_ref() == Some(&d.id)).then_some("check");
                let row_id = SharedString::from(format!("run-device-{id}"));
                let row = crate::titlebar::popup_row(row_id, icon, d.name.clone(), d.detail.clone(), cx)
                    .when(icon.is_none(), |r| r.pl(px(16.) + metrics::ICON))
                    .debug_selector(move || format!("run-device-{id}"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.run.update(cx, |r, cx| r.select_device(&provider, d.clone(), cx));
                        cx.notify();
                    }));
                frame = frame.child(row);
            }
        }
        if let Some(error) = error {
            frame = frame.child(note(error.into()));
        } else if devices.is_some_and(|d| d.is_empty()) {
            frame = frame.child(note(crate::locale::text("No devices found")));
        }
        let label = if loading { "Refreshing\u{2026}" } else { "Refresh Devices" };
        let refresh = crate::titlebar::popup_row("run-devices-refresh", Some("refresh"), label.into(), None, cx)
            .debug_selector(|| "run-devices-refresh".into())
            .on_click(cx.listener(|this, _, _, cx| this.run.update(cx, |r, cx| r.list_devices(cx))));
        frame.child(crate::titlebar::popup_rule(cx)).child(refresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn provider(applies_to: &str) -> DeviceProvider {
        DeviceProvider {
            plugin_id: "p".into(),
            id: "sims".into(),
            name: "Simulators".into(),
            applies_to: applies_to.into(),
            run_args: vec!["--device".into(), "${device.id}".into()],
            env: BTreeMap::from([("SIM".into(), "${device.id}/${device.name}".into())]),
        }
    }

    fn config(args: &[&str]) -> RunConfig {
        serde_json::from_value(serde_json::json!({
            "id": "app", "name": "App", "kind": "shell", "command": "dotnet", "args": args, "cwd": null, "env": {},
            "detected": false, "isTest": false, "debugAdapter": null,
        }))
        .unwrap()
    }

    #[test]
    fn a_provider_is_for_the_configurations_its_pattern_finds() {
        let ios = provider(r"net\d+\.\d+-ios");
        assert!(applies(&ios, &config(&["run", "-f", "net9.0-ios"])));
        assert!(!applies(&ios, &config(&["run", "-f", "net9.0-android"])));
        let mut by_param = config(&["run"]);
        by_param.extras.params.insert("framework".into(), "net10.0-ios".into());
        assert!(applies(&ios, &by_param));
        assert!(!applies(&provider("("), &by_param), "an invalid pattern matches nothing");
    }

    #[test]
    fn a_run_gets_the_arguments_and_the_environment_a_debug_session_only_the_environment() {
        let device = Device { id: "A1".into(), name: "iPhone".into(), detail: None, group: None, running: true };
        let chosen = (provider(""), device);
        let mut run = config(&["run"]);
        on_device(&mut run, &chosen, false);
        assert_eq!(run.args, ["run", "--device", "A1"]);
        assert_eq!(run.env["SIM"], "A1/iPhone");
        let mut debug = config(&["run"]);
        on_device(&mut debug, &chosen, true);
        assert_eq!(debug.args, ["run"]);
        assert_eq!(debug.env["SIM"], "A1/iPhone");
    }
}
