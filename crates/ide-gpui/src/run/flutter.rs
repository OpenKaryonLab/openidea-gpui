use super::*;
use ide_core::event::{FlutterDaemonStatus, FlutterDeviceList};

#[derive(Default)]
pub(super) struct Devices {
    pub(super) list: FlutterDeviceList,
    pinned: Option<String>,
    revision: usize,
}

impl Devices {
    pub(super) fn update(&mut self, list: FlutterDeviceList) {
        self.list = list;
        self.revision += 1;
    }

    fn active(&self) -> Option<&ide_core::event::FlutterDevice> {
        self.list.devices.iter().find(|d| {
            d.unavailable.is_none()
                && self.pinned.as_ref().is_none_or(|p| &d.id == p || d.emulator_id.as_ref() == Some(p))
        })
    }

    pub(super) fn label(&self) -> String {
        if let Some(d) = self.active() {
            return d.name.clone();
        }
        match &self.list.status {
            FlutterDaemonStatus::Failed { .. } => "Flutter daemon failed".into(),
            FlutterDaemonStatus::NotInstalled => "Flutter not found".into(),
            FlutterDaemonStatus::Ready => {
                self.pinned.as_ref().map_or_else(|| "No devices".into(), |pin| format!("⚠ {pin} unavailable"))
            }
            _ => "Finding devices…".into(),
        }
    }
}

impl Run {
    pub fn flutter_config(&self) -> Option<&RunConfig> {
        self.selected_config()
            .filter(|c| c.kind == "flutter")
            .or_else(|| self.configs.iter().find(|c| c.kind == "flutter"))
    }

    pub fn flutter_devices(&self) -> &FlutterDeviceList {
        &self.flutter.list
    }

    pub fn flutter_device(&self) -> Option<&str> {
        self.flutter.active().map(|d| d.id.as_str()).or(self.flutter.pinned.as_deref())
    }

    /// The device a start of `config` goes to now: its own, else the one of the toolbar. `None` but for Flutter.
    pub(super) fn device_of(&self, config: &RunConfig) -> Option<String> {
        let mut config = config.clone();
        crate::flutter::prepare(&mut config, self.flutter_device());
        (config.kind == "flutter").then(|| config.extras.params.remove("device")).flatten()
    }

    fn pins(&self) -> (PathBuf, BTreeMap<PathBuf, String>) {
        let path = self.backend.dirs.config.join("flutter-devices.json");
        let pins = std::fs::read(&path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        (path, pins)
    }

    pub(super) fn reset_devices(&mut self) {
        let pinned = self.key.as_ref().and_then(|(root, _)| self.pins().1.remove(root));
        self.flutter = Devices { pinned, ..Default::default() };
    }

    pub fn select_flutter_device(&mut self, device: Option<String>, cx: &mut Context<Self>) {
        let Some((root, true)) = &self.key else { return };
        let (path, mut pins) = self.pins();
        match &device {
            Some(id) => {
                pins.insert(root.clone(), id.clone());
            }
            None => {
                pins.remove(root);
            }
        }
        self.flutter.pinned = device;
        if let Ok(json) = serde_json::to_vec(&pins)
            && let Err(e) = ide_vfs::write_atomic(&path, &json)
        {
            self.tell(format!("Could not save the Flutter device: {e}"), cx);
        }
        cx.notify();
    }

    pub fn load_devices(&mut self, restart: bool, cx: &mut Context<Self>) {
        if !matches!(self.key, Some((_, true))) || self.flutter_config().is_none() {
            return;
        }
        let key = self.key.clone();
        self.flutter.revision += 1;
        let revision = self.flutter.revision;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if restart {
                ops::flutter::flutter_daemon_restart(&host, &w)
            } else {
                let list = ops::flutter::flutter_devices(&host, &w)?;
                ops::flutter::flutter_devices_refresh(&host, &w)?;
                Ok(list)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                // Never replace a newer daemon event with the initial snapshot.
                if this.key != key || this.flutter.revision != revision {
                    return;
                }
                match result {
                    Ok(list) => this.flutter.update(list),
                    Err(e) => this.tell(e.message, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn launch_flutter_emulator(&mut self, id: String, cx: &mut Context<Self>) {
        let key = self.key.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::flutter::flutter_emulator_launch(&host, &w, id.clone()).await?;
            Ok(id)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.key != key {
                    return;
                }
                match result {
                    Ok(id) => this.select_flutter_device(Some(id), cx),
                    Err(e) => this.tell(e.message, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn flutter_tab(&self) -> Option<usize> {
        std::iter::once(self.active)
            .chain((0..self.tabs.len()).rev())
            .find(|&i| self.tabs.get(i).is_some_and(|tab| tab.exit.is_none() && tab.flutter.is_some()))
    }

    pub fn flutter_service(&self) -> Option<String> {
        self.tabs[self.flutter_tab()?].flutter.as_ref()?.lock().unwrap().service.clone()
    }

    pub fn flutter_restart(&mut self, full: bool, save: bool, cx: &mut Context<Self>) {
        if let Some(tab) = self.flutter_tab() {
            let message = self.tabs[tab].flutter.as_ref().unwrap().lock().unwrap().restart(full, save);
            if let Some(message) = message {
                return self.send_input(tab, message, cx);
            }
        }
        if !save {
            self.tell("No Flutter app is ready for hot reload.".into(), cx);
        }
    }
}

impl RunBar {
    pub(super) fn device_popup(
        &self,
        frame: Stateful<Div>,
        list: &FlutterDeviceList,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let auto = crate::titlebar::popup_row("flutter-auto", None, "Automatic device".into(), None, cx).on_click(
            cx.listener(|this, _, _, cx| {
                this.menu = None;
                this.run.update(cx, |r, cx| r.select_flutter_device(None, cx));
                cx.notify();
            }),
        );
        let devices = list.devices.iter().enumerate().map(|(i, d)| {
            let pin = d.emulator_id.clone().unwrap_or_else(|| d.id.clone());
            let label = d
                .unavailable
                .as_ref()
                .map_or_else(|| format!("{} ({})", d.name, d.id), |state| format!("{} — {state}", d.name));
            crate::titlebar::popup_row(("flutter-device", i), Some("file-dart"), label, None, cx)
                .when(d.unavailable.is_some(), |row| row.opacity(0.5).cursor_default())
                .when(d.unavailable.is_none(), |row| {
                    row.on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.run.update(cx, |r, cx| r.select_flutter_device(Some(pin.clone()), cx));
                        cx.notify();
                    }))
                })
        });
        let emulators = list.emulators.iter().enumerate().map(|(i, d)| {
            let id = d.id.clone();
            crate::titlebar::popup_row(("flutter-emulator", i), Some("run"), format!("Start {}", d.name), None, cx)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.menu = None;
                    this.run.update(cx, |r, cx| r.launch_flutter_emulator(id.clone(), cx));
                    cx.notify();
                }))
        });
        frame.child(auto).children(devices).children(emulators).when_some(
            match &list.status {
                FlutterDaemonStatus::Failed { message } => Some(message.clone()),
                _ => None,
            },
            |frame, message| frame.child(div().px(px(8.)).child(message)),
        )
    }
}
