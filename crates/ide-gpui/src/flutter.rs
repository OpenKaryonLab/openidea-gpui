//! Flutter run configurations and the line-oriented `flutter run --machine` protocol.

pub mod properties;

use crate::run::join_args;
use crate::runtypes::Params;
use ide_run::RunConfig;
use ide_run::import::split_args;
use serde_json::{Value, json};

fn value<'a>(params: &'a Params, key: &str) -> &'a str {
    params.get(key).map_or("", |s| s.trim())
}

pub fn form(config: &RunConfig) -> Option<Params> {
    if config.args.first().map(String::as_str) != Some("run") {
        return None;
    }
    let mut params = Params::from([("entry".into(), "lib/main.dart".into()), ("mode".into(), "debug".into())]);
    let mut args = config.args[1..].iter();
    let mut extra = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--machine" => (),
            "--profile" | "--release" | "--debug" => {
                params.insert("mode".into(), arg[2..].into());
            }
            "-t" | "--target" | "-d" | "--device-id" | "--flavor" => {
                let key = match arg.as_str() {
                    "-t" | "--target" => "entry",
                    "--flavor" => "flavor",
                    _ => "device",
                };
                params.insert(key.into(), args.next()?.clone());
            }
            _ => extra.push(arg.clone()),
        }
    }
    params.insert("arguments".into(), join_args(&extra));
    Some(params)
}

pub fn arguments(params: &Params) -> Vec<String> {
    let mut args = vec!["run".to_owned(), "--machine".into()];
    for (key, flag) in [("entry", "-t"), ("device", "-d"), ("flavor", "--flavor")] {
        let v = value(params, key);
        if !v.is_empty() {
            args.extend([flag.into(), v.into()]);
        }
    }
    let mode = value(params, "mode");
    if matches!(mode, "profile" | "release") {
        args.push(format!("--{mode}"));
    }
    args.extend(split_args(value(params, "arguments")));
    args
}

pub fn prepare(config: &mut RunConfig, device: Option<&str>) {
    if config.kind != "flutter" {
        return;
    }
    if config.extras.params.is_empty() {
        let Some(params) = form(config) else { return };
        config.extras.params = params;
    }
    let params = &mut config.extras.params;
    if let Some(device) = device
        && value(params, "device").is_empty()
    {
        params.insert("device".into(), device.into());
    }
    config.args = arguments(params);
    // A line of control JSON must not be echoed into the process's output.
    config.extras.emulate_terminal = false;
    config.debug_adapter = Some("dart".into());
}

pub fn launch_args(config: &RunConfig) -> (bool, String, Value) {
    let derived = form(config).unwrap_or_default();
    let p = if config.extras.params.is_empty() { &derived } else { &config.extras.params };
    let attach = value(p, "flutterAttach") == "true";
    let mut tool = split_args(value(p, if attach { "attachArguments" } else { "arguments" }));
    if !attach && !value(p, "flavor").is_empty() {
        tool.extend(["--flavor".to_owned(), value(p, "flavor").into()]);
    }
    // ide-dap switches Dart's adapter to flutter debug_adapter and appends the chosen device once.
    let mut extra = json!({"__flutter":true,"toolArgs":tool});
    if !value(p, "device").is_empty() {
        extra["__flutterDevice"] = json!(value(p, "device"));
    }
    if !attach && matches!(value(p, "mode"), "profile" | "release") {
        extra["flutterMode"] = json!(value(p, "mode"));
    }
    (attach, value(p, "entry").into(), extra)
}

#[derive(Default)]
pub struct Machine {
    pending: String,
    app: Option<String>,
    ready: bool,
    next: u64,
    pub service: Option<String>,
}

impl Machine {
    pub fn push(&mut self, text: &str) -> String {
        let mut output = String::new();
        for part in text.split_inclusive('\n') {
            self.pending.push_str(part);
            if !part.ends_with('\n') {
                if self.pending.len() > 1024 * 1024 {
                    output.push_str(&std::mem::take(&mut self.pending));
                }
                continue;
            }
            let line = std::mem::take(&mut self.pending);
            let Ok(events) = serde_json::from_str::<Vec<Value>>(&line) else {
                output.push_str(&line);
                continue;
            };
            for event in events {
                let p = &event["params"];
                let id = p["appId"].as_str();
                let msg = match event["event"].as_str() {
                    Some("app.start") => {
                        self.app = id.map(str::to_owned);
                        self.ready = false;
                        self.service = None;
                        None
                    }
                    Some("app.started") if id == self.app.as_deref() => {
                        self.ready = true;
                        Some("Flutter app started")
                    }
                    Some("app.stop") if id == self.app.as_deref() => {
                        self.ready = false;
                        self.service = None;
                        Some("Flutter app stopped")
                    }
                    Some("app.debugPort") if id == self.app.as_deref() => {
                        self.service = p["wsUri"].as_str().map(str::to_owned);
                        None
                    }
                    Some("app.log" | "daemon.logMessage") => p["log"].as_str().or_else(|| p["message"].as_str()),
                    Some("app.progress") => p["message"].as_str(),
                    _ => event["error"]["message"].as_str().or_else(|| event["result"]["message"].as_str()),
                };
                if let Some(msg) = msg {
                    output.push_str(msg);
                    if !msg.ends_with('\n') {
                        output.push('\n');
                    }
                }
            }
        }
        output
    }

    pub fn finish(&mut self) -> String {
        self.ready = false;
        std::mem::take(&mut self.pending)
    }

    /// The request that stops the app on its device; a signal ends only the tool. None before the app has an id.
    pub fn stop(&mut self) -> Option<String> {
        let app = self.app.as_deref()?;
        self.next += 1;
        let message = json!([{"id": self.next, "method": "app.stop", "params": {"appId": app}}]);
        Some(format!("{message}\n"))
    }

    pub fn restart(&mut self, full: bool, save: bool) -> Option<String> {
        if !self.ready {
            return None;
        }
        let app = self.app.as_deref()?;
        self.next += 1;
        let message = json!([{"id": self.next, "method":"app.restart",
            "params":{"appId":app,"fullRestart":full,"pause":false,"reason":if save {"save"} else {"manual"}}}]);
        Some(format!("{message}\n"))
    }
}

use crate::workspace::Workspace;
use gpui_kit::*;
use std::path::Path;

pub fn is_pubspec(path: &Path, text: &str) -> bool {
    path.file_name().is_some_and(|name| name == "pubspec.yaml")
        && text.lines().any(|line| {
            let code = line.split('#').next().unwrap_or_default().trim();
            code.strip_prefix("sdk:").is_some_and(|v| v.trim().trim_matches(['\'', '"']) == "flutter")
        })
}

#[derive(Clone, Copy)]
pub enum Command {
    Apk,
    Bundle,
    Web,
    Ios,
    Xcode,
    Studio,
    Get,
    Upgrade,
    Outdated,
    Doctor,
}

impl Command {
    pub fn config(self, root: &Path) -> RunConfig {
        let (executable, args) = match self {
            Self::Apk => ("flutter", vec!["build", "apk"]),
            Self::Bundle => ("flutter", vec!["build", "appbundle"]),
            Self::Web => ("flutter", vec!["build", "web"]),
            Self::Ios => ("flutter", vec!["build", "ios"]),
            Self::Get => ("flutter", vec!["pub", "get"]),
            Self::Upgrade => ("flutter", vec!["pub", "upgrade"]),
            Self::Outdated => ("flutter", vec!["pub", "outdated"]),
            Self::Doctor => ("flutter", vec!["doctor"]),
            Self::Xcode => (
                "open",
                vec![
                    "-a",
                    "Xcode",
                    if root.join("ios").is_dir() { "ios/Runner.xcworkspace" } else { "macos/Runner.xcworkspace" },
                ],
            ),
            Self::Studio if cfg!(target_os = "macos") => ("open", vec!["-a", "Android Studio", "android"]),
            Self::Studio => (
                [
                    "/opt/android-studio/bin/studio",
                    "/opt/android-studio/bin/studio.sh",
                    "/usr/local/android-studio/bin/studio.sh",
                    "/snap/bin/android-studio",
                ]
                .into_iter()
                .find(|s| Path::new(s).is_file())
                .unwrap_or("studio"),
                vec!["android"],
            ),
        };
        let name = format!("{executable} {}", args.join(" "));
        RunConfig {
            id: format!("flutter:{name}"),
            name,
            kind: "flutter-command".into(),
            command: executable.into(),
            args: args.into_iter().map(String::from).collect(),
            cwd: Some(root.to_owned().into()),
            env: Default::default(),
            detected: true,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    pub fn run(self, ws: &mut Workspace, cx: &mut Context<Workspace>) {
        if let Some(project) = ws.project().filter(|p| p.trusted) {
            ws.run_config(self.config(&project.root), cx);
        }
    }
}

pub fn attach(ws: &Workspace, cx: &mut Context<Workspace>) {
    let run = ws.run_bar().read(cx).run().read(cx);
    let Some(mut config) = run.flutter_config().cloned() else { return };
    prepare(&mut config, run.flutter_device());
    config.extras.params.insert("flutterAttach".into(), "true".into());
    let debugger = ws.debugger().clone();
    cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
}

pub fn devtools_url(base: &str, page: &str, service: Option<&str>) -> String {
    let mut url = format!("{}/#/{page}", base.trim_end_matches('/'));
    if let Some(service) = service {
        url.push_str("?uri=");
        for byte in service.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
                url.push(byte as char);
            } else {
                use std::fmt::Write;
                let _ = write!(url, "%{byte:02X}");
            }
        }
    }
    url
}

pub fn open_devtools(ws: &Workspace, page: &'static str, cx: &mut Context<Workspace>) {
    let service =
        ws.debugger().read(cx).flutter_service().or_else(|| ws.run_bar().read(cx).run().read(cx).flutter_service());
    let task = ws.backend().call_trusted(cx, move |host, w| async move {
        use ide_host::ops::flutter;
        if page == "widget-preview" {
            flutter::flutter_widget_preview_url(&host, &w).await
        } else {
            let base = flutter::flutter_devtools_url(&host, &w).await?;
            Ok(devtools_url(&base, page, service.as_deref()))
        }
    });
    cx.spawn(async move |ws, cx| {
        let result = task.await;
        ws.update(cx, |ws, cx| match result {
            Ok(url) => cx.open_url(&url),
            Err(e) => ws.notify(crate::prompt::Level::Error, e.message, cx),
        })
        .ok();
    })
    .detach();
}

pub fn banner(cx: &App) -> gpui_kit::AnyElement {
    use crate::menus::*;
    use gpui_kit::component::{Sizable as _, button::Button};
    use gpui_kit::*;
    type BannerAction = (&'static str, &'static str, fn() -> Box<dyn Action>);
    let actions: [BannerAction; 4] = [
        ("dart-get", "Pub Get", || Box::new(FlutterGet)),
        ("dart-upgrade", "Pub Upgrade", || Box::new(FlutterUpgrade)),
        ("dart-outdated", "Pub Outdated", || Box::new(FlutterOutdated)),
        ("flutter-doctor", "Flutter Doctor", || Box::new(FlutterDoctor)),
    ];
    div()
        .debug_selector(|| "flutter-pubspec".into())
        .flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .child(crate::icons::icon("file-dart", px(16.), cx))
        .children(actions.into_iter().map(|(id, label, action)| {
            Button::new(id).small().label(label).on_click(move |_, window, cx| window.dispatch_action(action(), cx))
        }))
        .into_any_element()
}
