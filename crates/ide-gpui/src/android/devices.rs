//! The Android devices of the title bar's device chooser: phones and running emulators from `adb`, virtual devices
//! (AVDs) from the SDK's emulator, and the Pair Devices Using Wi-Fi dialog.
//!
//! A phone, or an emulator whose AVD is unknown, goes by its adb serial; an AVD, running or not, is `avd:<name>`, so
//! the choice survives restarting it.

use crate::dialog;
use crate::locale::{message, text};
use crate::theme;
use crate::workspace::Workspace;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;
use ide_android::AndroidRunTargets;
use ide_build::android::AndroidModule;
use ide_core::IdeResult;
use ide_host::Host;
use ide_host::ops;
use ide_host::plugins::devices::{Device, DeviceProvider};
use ide_run::RunConfig;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

actions!(android, [LaunchEmulator, ColdBootEmulator, StopEmulator, PairDevices]);

/// The `plugin_id` of a provider built into the IDE.
const BUILTIN: &str = "openidea";
const AVD: &str = "avd:";
/// How long a started emulator gets to come online, and how often it is looked for.
pub const BOOT: Duration = Duration::from_secs(180);
pub const POLL: Duration = Duration::from_secs(2);

pub fn provider() -> DeviceProvider {
    DeviceProvider {
        plugin_id: BUILTIN.into(),
        id: "android-devices".into(),
        name: "Android".into(),
        applies_to: String::new(),
        run_args: Vec::new(),
        // adb, Gradle's install tasks and the Android run configuration all honour it.
        env: BTreeMap::from([("ANDROID_SERIAL".into(), "${device.id}".into())]),
    }
}

pub fn is_builtin(p: &DeviceProvider) -> bool {
    p.plugin_id == BUILTIN
}

/// The AVD a device id names; `None` for a phone.
pub fn avd_of(id: &str) -> Option<&str> {
    id.strip_prefix(AVD)
}

/// The last listing: the serial behind each device id, the AVDs, and why they could not be listed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Targets {
    pub serials: BTreeMap<String, String>,
    pub avds: BTreeSet<String>,
    pub avd_error: Option<String>,
}

impl Targets {
    pub fn of(found: &AndroidRunTargets) -> Self {
        let serials = found.devices.iter().map(|d| (device_id(found, &d.serial), d.serial.clone())).collect();
        let avds = found.avds.iter().map(|a| a.name.clone()).collect();
        Self { serials, avds, avd_error: found.avd_error.clone() }
    }

    /// Whether device `id` is an AVD that can be started, or an emulator that can be stopped.
    pub fn emulator(&self, id: &str) -> (bool, bool) {
        let serial = self.serials.get(id);
        let known = avd_of(id).is_some_and(|name| self.avds.contains(name));
        (known && serial.is_none(), serial.is_some_and(|s| s.starts_with("emulator-")))
    }
}

fn device_id(found: &AndroidRunTargets, serial: &str) -> String {
    match found.avds.iter().find(|a| a.serial.as_deref() == Some(serial)) {
        Some(avd) => format!("{AVD}{}", avd.name),
        None => serial.to_owned(),
    }
}

fn state_label(state: &str) -> String {
    match state {
        "unauthorized" => text("Unauthorized: allow USB debugging on the device").to_string(),
        "offline" => text("Offline").to_string(),
        "no permissions" => text("No permissions: check the udev rules").to_string(),
        other => other.to_owned(),
    }
}

/// `API 35`, unless the name of the AVD says it already.
fn api(level: Option<u32>, name: &str) -> Option<String> {
    let label = format!("API {}", level?);
    (!name.contains(&label)).then_some(label)
}

/// The chooser's devices: phones, then running emulators, then the AVDs that are not running.
pub fn device_list(found: &AndroidRunTargets) -> Vec<Device> {
    let join = |parts: [Option<String>; 3]| {
        let parts: Vec<String> = parts.into_iter().flatten().collect();
        (!parts.is_empty()).then(|| parts.join(" \u{b7} "))
    };
    let (mut phones, mut emulators) = (Vec::new(), Vec::new());
    for d in &found.devices {
        let running = d.is_online();
        let state = (!running).then(|| state_label(&d.state));
        let model = d.model.as_ref().map(|m| m.replace('_', " "));
        let id = device_id(found, &d.serial);
        if d.serial.starts_with("emulator-") {
            let avd = found.avds.iter().find(|a| a.serial.as_ref() == Some(&d.serial));
            let name = avd.map(|a| a.display_name.clone()).or(model).unwrap_or_else(|| d.serial.clone());
            let level = avd.and_then(|a| api(a.api_level, &a.display_name));
            let detail = join([level, Some(d.serial.clone()), state]);
            emulators.push(Device { id, name, detail, group: Some(text("Running Emulators").to_string()), running });
        } else {
            let wifi = d.serial.contains(':').then(|| "Wi-Fi".to_owned());
            let name = model.unwrap_or_else(|| d.serial.clone());
            let group = Some(text("Physical Devices").to_string());
            phones.push(Device { id, name, detail: join([wifi, state, None]), group, running });
        }
    }
    let stopped = found.avds.iter().filter(|a| a.serial.is_none()).map(|a| Device {
        id: format!("{AVD}{}", a.name),
        name: a.display_name.clone(),
        detail: api(a.api_level, &a.display_name),
        group: Some(text("Virtual Devices").to_string()),
        running: false,
    });
    phones.into_iter().chain(emulators).chain(stopped).collect()
}

/// The device tasks of the synced modules' variants (`install<Variant>`, `uninstall<Variant>`,
/// `connected<Variant>AndroidTest`), alone or with their module's path. Never a JVM task (`installDist`).
pub fn device_tasks(modules: &[AndroidModule]) -> Option<Regex> {
    let (mut tasks, mut paths) = (BTreeSet::new(), BTreeSet::new());
    for m in modules.iter().filter(|m| !m.variants.is_empty()) {
        paths.insert(regex::escape(if m.path == ":" { ":" } else { &m.path }));
        for v in &m.variants {
            let mut letters = v.name.chars();
            let name: String = letters.next().into_iter().flat_map(char::to_uppercase).chain(letters).collect();
            tasks.extend(["install", "uninstall"].map(|t| format!("{t}{name}")));
            tasks.insert(format!("connected{name}AndroidTest"));
        }
    }
    let any = |set: BTreeSet<String>| set.into_iter().collect::<Vec<_>>().join("|");
    (!tasks.is_empty()).then(|| Regex::new(&format!("^(?:(?:{}):?)?(?:{})$", any(paths), any(tasks))).ok()).flatten()
}

static GRADLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[\\/])gradlew?(\.bat)?$").unwrap());

/// Whether `config` runs on the chosen Android device: the Android run configuration, or a Gradle run of a device
/// task. One that names its device itself does not.
pub fn applies(tasks: Option<&Regex>, config: &RunConfig) -> bool {
    let named = config.extras.params.get("device").is_some_and(|d| !d.trim().is_empty());
    if named || config.env.contains_key("ANDROID_SERIAL") {
        return false;
    }
    let gradle = config.kind == "gradle" || GRADLE.is_match(&config.command);
    config.kind == "android" || gradle && tasks.is_some_and(|t| config.args.iter().any(|a| t.is_match(a)))
}

/// Runs `f` with the Android SDK of the window's project, found on each call so that a changed setting takes effect.
pub async fn with_sdk<T: Send + 'static>(
    host: Arc<Host>,
    window: Arc<str>,
    f: impl FnOnce(Option<&Path>) -> IdeResult<T> + Send + 'static,
) -> IdeResult<T> {
    let project = host.project(&window)?;
    ops::blocking(move || {
        let sdk: Option<PathBuf> = ide_host::android_env::tools_sdk(&project);
        f(sdk.as_deref())
    })
    .await
}

/// `host:port` as adb takes it; never an option.
fn is_address(value: &str) -> bool {
    static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[^\s:-]\S*:\d{1,5}$").unwrap());
    ADDRESS.is_match(value.trim())
}

/// Whether the pairing dialog's fields make a request: the pairing address with its six-digit code, an address to
/// connect to, or both.
pub fn can_pair(pairing: &str, code: &str, address: &str) -> bool {
    let (pairing, code, address) = (pairing.trim(), code.trim(), address.trim());
    let pairs = !pairing.is_empty() || !code.is_empty();
    let pair_ok = is_address(pairing) && code.len() == 6 && code.chars().all(|c| c.is_ascii_digit());
    let connect_ok = address.is_empty() && pairs || is_address(address);
    connect_ok && (!pairs || pair_ok)
}

pub enum PairEvent {
    Close,
    Paired,
}

/// Android Studio's Pair devices using Wi-Fi with a pairing code: `adb pair`, then `adb connect`. Either half may be
/// left empty.
pub struct PairDialog {
    workspace: WeakEntity<Workspace>,
    pub pairing: Entity<InputState>,
    pub code: Entity<InputState>,
    pub address: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<PairEvent> for PairDialog {}

impl PairDialog {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = |hint: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint))
        };
        let pairing = field("192.168.1.20:37123", window, cx);
        let code = field("123456", window, cx);
        let address = field("192.168.1.20:41235", window, cx);
        let on_input = |this: &mut Self, _: Entity<InputState>, event: &InputEvent, cx: &mut Context<Self>| match event
        {
            InputEvent::PressEnter { .. } => this.submit(cx),
            _ => cx.notify(),
        };
        let subscriptions = [&pairing, &code, &address].map(|input| cx.subscribe(input, on_input)).into();
        let focus = cx.focus_handle();
        Self { workspace, pairing, code, address, busy: false, error: None, focus, _subscriptions: subscriptions }
    }

    fn values(&self, cx: &App) -> [String; 3] {
        [&self.pairing, &self.code, &self.address].map(|i| i.read(cx).value().trim().to_owned())
    }

    fn submit(&mut self, cx: &mut Context<Self>) {
        let [pairing, code, address] = self.values(cx);
        let Some(ws) = self.workspace.upgrade().filter(|_| !self.busy && can_pair(&pairing, &code, &address)) else {
            return;
        };
        (self.busy, self.error) = (true, None);
        let task = ws.read(cx).backend().call_trusted(cx, move |host, w| {
            with_sdk(host, w, move |sdk| ide_android::pair_wifi(sdk, &pairing, &code, &address))
        });
        cx.spawn(async move |this, cx| {
            let answer = task.await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match answer {
                    Ok(_) => cx.emit(PairEvent::Paired),
                    // Stays open with what adb said (a wrong code), to try again.
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

impl Render for PairDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let row = |label: &'static str, input: &Entity<InputState>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(150.)).flex_none().text_color(p.fg_muted).child(text(label)))
                .child(div().flex_1().min_w_0().child(Input::new(input).small()))
        };
        let how =
            "On the device, open Developer options \u{203a} Wireless debugging \u{203a} Pair device with pairing code.";
        let connect = "The IP address and port on the Wireless debugging screen. Leave it empty if the device connects by itself.";
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().child(text(how)))
            .child(row("Pairing address", &self.pairing))
            .child(row("Pairing code", &self.code))
            .child(row("Connect to address", &self.address))
            .child(dialog::hint(text(connect), cx))
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)));
        let [pairing, code, address] = self.values(cx);
        let ready = !self.busy && can_pair(&pairing, &code, &address);
        let buttons = vec![
            Button::new("pair-cancel")
                .small()
                .label(text("Cancel"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(PairEvent::Close)))
                .into_any_element(),
            div()
                .debug_selector(|| "pair-ok".into())
                .child(
                    Button::new("pair-ok")
                        .small()
                        .primary()
                        .label(text(if self.busy { "Pairing\u{2026}" } else { "Pair" }))
                        .disabled(!ready)
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                )
                .into_any_element(),
        ];
        let weak = cx.weak_entity();
        dialog::modal(
            "pair-dialog",
            "Pair Devices Using Wi-Fi",
            px(480.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(PairEvent::Close)).ok();
            },
            cx,
        )
    }
}

pub fn pair(ws: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let me = cx.weak_entity();
    let dialog = cx.new(|cx| PairDialog::new(me, window, cx));
    cx.subscribe_in(&dialog, window, |ws, _, event: &PairEvent, window, cx| {
        ws.close_dialog(window, cx);
        if matches!(event, PairEvent::Paired) {
            let run = ws.run_bar().read(cx).run().clone();
            run.update(cx, |r, cx| r.list_devices(cx));
        }
    })
    .detach();
    let focus = dialog.read(cx).pairing.focus_handle(cx);
    ws.show_dialog(dialog.into(), Some(focus), window, cx);
}

/// `<name> did not come online`.
pub fn not_online(name: &str) -> String {
    message("{device} did not come online", "device", name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_android::{AndroidDevice, Avd};

    fn device(serial: &str, state: &str, model: Option<&str>) -> AndroidDevice {
        serde_json::from_value(serde_json::json!({ "serial": serial, "state": state, "model": model })).unwrap()
    }

    fn avd(name: &str, serial: Option<&str>) -> Avd {
        let display_name = name.replace('_', " ");
        Avd { name: name.into(), display_name, api_level: Some(35), device: None, serial: serial.map(str::to_owned) }
    }

    fn found() -> AndroidRunTargets {
        AndroidRunTargets {
            devices: vec![
                device("emulator-5554", "device", None),
                device("0a1b", "unauthorized", Some("Pixel_8")),
                device("192.168.1.2:5555", "device", None),
            ],
            avds: vec![avd("Pixel_9_API_35", Some("emulator-5554")), avd("Small", None)],
            avd_error: None,
        }
    }

    #[test]
    fn phones_come_first_then_running_emulators_then_stopped_avds() {
        let list = device_list(&found());
        let rows: Vec<_> =
            list.iter().map(|d| (d.id.as_str(), d.name.as_str(), d.detail.as_deref(), d.running)).collect();
        assert_eq!(
            rows,
            [
                ("0a1b", "Pixel 8", Some("Unauthorized: allow USB debugging on the device"), false),
                ("192.168.1.2:5555", "192.168.1.2:5555", Some("Wi-Fi"), true),
                ("avd:Pixel_9_API_35", "Pixel 9 API 35", Some("emulator-5554"), true),
                ("avd:Small", "Small", Some("API 35"), false),
            ]
        );
    }

    #[test]
    fn a_stopped_avd_can_be_started_and_a_running_emulator_stopped() {
        let targets = Targets::of(&found());
        assert_eq!(targets.serials["avd:Pixel_9_API_35"], "emulator-5554");
        assert_eq!(targets.emulator("avd:Pixel_9_API_35"), (false, true));
        assert_eq!(targets.emulator("avd:Small"), (true, false));
        assert_eq!(targets.emulator("avd:Deleted"), (false, false));
        assert_eq!(targets.emulator("0a1b"), (false, false));
    }

    #[test]
    fn device_tasks_of_the_modules_run_on_the_device_and_others_do_not() {
        let module: AndroidModule = serde_json::from_value(serde_json::json!({
            "path": ":app", "dir": "app", "kind": "application", "selected": "freeDebug",
            "variants": [{ "name": "freeDebug", "buildType": "debug", "flavors": ["free"] }],
        }))
        .unwrap();
        let tasks = device_tasks(&[module]);
        let config = |kind: &str, command: &str, args: &[&str]| -> RunConfig {
            serde_json::from_value(serde_json::json!({
                "id": "x", "name": "x", "kind": kind, "command": command, "args": args, "cwd": null, "env": {},
                "detected": false, "isTest": false, "debugAdapter": null,
            }))
            .unwrap()
        };
        let on = |c: &RunConfig| applies(tasks.as_ref(), c);
        assert!(on(&config("gradle", "./gradlew", &[":app:installFreeDebug"])));
        assert!(on(&config("shell", "/p/gradlew", &["connectedFreeDebugAndroidTest"])));
        assert!(!on(&config("gradle", "./gradlew", &["installDist"])));
        assert!(!on(&config("shell", "echo", &["installFreeDebug"])));
        assert!(!applies(None, &config("gradle", "./gradlew", &["installFreeDebug"])), "nothing was synced");
        let mut android = config("android", "sh", &[]);
        assert!(on(&android));
        android.extras.params.insert("device".into(), "0a1b".into());
        assert!(!on(&android), "its own Device field wins");
    }

    #[test]
    fn pairing_takes_an_address_with_its_code_or_an_address_to_connect_to() {
        assert!(can_pair("10.0.0.2:37123", "123456", ""));
        assert!(can_pair("", "", "10.0.0.2:5555"));
        assert!(can_pair("10.0.0.2:37123", " 123456 ", "10.0.0.2:5555"));
        for (pairing, code, address) in [
            ("", "", ""),
            ("10.0.0.2:37123", "", ""),
            ("10.0.0.2:37123", "12345", ""),
            ("", "123456", "10.0.0.2:5555"),
            ("-s:1", "123456", ""),
            ("10.0.0.2:37123", "123456", "10.0.0.2"),
        ] {
            assert!(!can_pair(pairing, code, address), "{pairing} {code} {address}");
        }
    }
}
