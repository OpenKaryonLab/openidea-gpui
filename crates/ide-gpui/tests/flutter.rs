//! Flutter run/debug commands and recorded daemon / machine streams.
mod common;

// The tests that run the fake flutter script are Unix only.
#[cfg(unix)]
use gpui_kit::{AppContext as _, TestAppContext};
use ide_gpui::flutter::{self, Command, Machine};
#[cfg(unix)]
use ide_gpui::run::Run;
use ide_gpui::{launch, runtypes};
use ide_run::RunConfig;
use serde_json::{Value, json};
use std::path::Path;

fn detected() -> RunConfig {
    RunConfig {
        id: "flutter:run".into(),
        name: "flutter run".into(),
        kind: "flutter".into(),
        command: "flutter".into(),
        args: vec!["run".into(), "-t".into(), "lib/main.dart".into()],
        cwd: None,
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: Some("dart".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}

#[test]
fn detected_config_opens_in_the_flutter_form_and_builds_all_modes() {
    let ty = runtypes::type_for("flutter").unwrap();
    let detected = detected();
    let mut params = ty.form_params(&detected).unwrap();
    assert_eq!(params["entry"], "lib/main.dart");
    params.insert("flavor".into(), "demo".into());
    params.insert("arguments".into(), "--dart-define 'TITLE=My App'".into());
    for mode in ["debug", "profile", "release"] {
        params.insert("mode".into(), mode.into());
        let mut c = ty.apply(detected.clone(), params.clone());
        flutter::prepare(&mut c, Some("chrome"));
        let mut expected = vec!["run", "--machine", "-t", "lib/main.dart", "-d", "chrome", "--flavor", "demo"];
        match mode {
            "profile" => expected.push("--profile"),
            "release" => expected.push("--release"),
            _ => {}
        }
        expected.extend(["--dart-define", "TITLE=My App"]);
        assert_eq!(c.args, expected);
        assert!(!c.extras.emulate_terminal);
        assert_eq!(c.debug_adapter.as_deref(), Some("dart"));
    }
}

#[test]
fn dap_uses_flutter_adapter_and_device_for_launch_and_attach() {
    let mut config = detected();
    flutter::prepare(&mut config, Some("chrome"));
    let params = &mut config.extras.params;
    params.insert("mode".into(), "profile".into());
    params.insert("flavor".into(), "demo".into());
    params.insert("attachArguments".into(), "--debug-port 1234".into());
    let launch = launch::launch_config(&config, "/app").unwrap();
    assert_eq!(launch.adapter, "dart");
    assert_eq!(launch.request, "launch");
    assert_eq!(launch.program.as_deref(), Some("/app/lib/main.dart"));
    let extra: Value = serde_json::from_str(launch.extra_json.as_deref().unwrap()).unwrap();
    assert_eq!(
        extra,
        json!({"__flutter":true,"__flutterDevice":"chrome","toolArgs":["--flavor","demo"],"flutterMode":"profile"})
    );
    config.extras.params.insert("flutterAttach".into(), "true".into());
    let attach = launch::launch_config(&config, "/app").unwrap();
    assert_eq!(attach.request, "attach");
    assert!(attach.program.is_none());
    let extra: Value = serde_json::from_str(attach.extra_json.as_deref().unwrap()).unwrap();
    assert_eq!(extra, json!({"__flutter":true,"__flutterDevice":"chrome","toolArgs":["--debug-port","1234"]}));
}

#[test]
fn machine_preserves_partial_lines_and_waits_for_the_matching_started_event() {
    let mut machine = Machine::default();
    assert_eq!(machine.push("prelude\n[{\"event\":\"app.start\","), "prelude\n");
    assert_eq!(machine.push("\"params\":{\"appId\":\"app42\"}}]\n"), "");
    assert_eq!(machine.push("[{\"event\":\"app.started\",\"params\":{\"appId\":\"other\"}}]\n"), "");
    assert!(machine.restart(false, true).is_none());
    assert_eq!(
        machine.push("[{\"event\":\"app.started\",\"params\":{\"appId\":\"app42\"}}]\n"),
        "Flutter app started\n"
    );
    let reload: Value = serde_json::from_str(&machine.restart(false, true).unwrap()).unwrap();
    assert_eq!(reload[0]["params"]["reason"], "save");
    let restart: Value = serde_json::from_str(&machine.restart(true, false).unwrap()).unwrap();
    assert_eq!(restart[0]["params"]["fullRestart"], true);
    assert_eq!(machine.push("tail"), "");
    assert_eq!(machine.finish(), "tail");
    assert!(machine.restart(false, false).is_none());
}

#[test]
fn flutter_commands_and_pubspec_banner_are_scoped_to_flutter() {
    let root = Path::new("/app");
    for (op, args) in [
        (Command::Apk, "build apk"),
        (Command::Bundle, "build appbundle"),
        (Command::Web, "build web"),
        (Command::Ios, "build ios"),
        (Command::Get, "pub get"),
        (Command::Upgrade, "pub upgrade"),
        (Command::Outdated, "pub outdated"),
        (Command::Doctor, "doctor"),
    ] {
        let cfg = op.config(root);
        assert_eq!(cfg.command, "flutter");
        assert_eq!(cfg.args.join(" "), args);
        assert_eq!(cfg.cwd.unwrap().to_path_buf(), root);
    }
    let pubspec = root.join("pubspec.yaml");
    assert!(flutter::is_pubspec(&pubspec, "dependencies:\n  flutter:\n    sdk: flutter\n"));
    assert!(!flutter::is_pubspec(&pubspec, "environment:\n  sdk: ^3.0.0\n# sdk: flutter\n"));
    assert!(!flutter::is_pubspec(&root.join("other.yaml"), "sdk: flutter\n"));
    assert_eq!(
        flutter::devtools_url("http://127.0.0.1:4242", "inspector", Some("ws://localhost:1/t=/ws")),
        "http://127.0.0.1:4242/#/inspector?uri=ws%3A%2F%2Flocalhost%3A1%2Ft%3D%2Fws"
    );
}

#[cfg(unix)]
const TOOL: &[u8] = br#"#!/bin/sh
case "$1" in
daemon)
    echo '[{"event":"daemon.connected","params":{"version":"0.6.1","pid":1}}]'
    read enable; read get; read emulators
    echo '[{"id":1,"result":null}]'
    echo '[{"id":3,"result":[{"id":"avd","name":"Pixel","category":"mobile","platformType":"android"}]}]'
    echo '[{"id":2,"result":[{"id":"chrome","name":"Chrome","category":"web","emulator":false},{"id":"desktop","name":"Linux","category":"desktop","emulator":false}]}]'
    cat >/dev/null
    ;;
run)
    echo "$*" >run-args
    echo '[{"event":"app.start","params":{"appId":"app42"}}]'
    echo '[{"event":"app.progress","params":{"appId":"app42","message":"Compiling..."}}]'
    echo '[{"event":"app.debugPort","params":{"appId":"app42","wsUri":"ws://localhost:1/ws"}}]'
    echo '[{"event":"app.started","params":{"appId":"app42"}}]'
    echo '[{"event":"app.log","params":{"appId":"app42","log":"Hello from Flutter!"}}]'
    read -r request
    echo "$request" >reload
    # An app that does not stop on its device: the tool runs until it is signalled.
    if [ -f ignore-stop ]; then while :; do sleep 1; done; fi
    ;;
debug_adapter)
    exec python3 "$(dirname "$0")/dap.py"
    ;;
devtools)
    echo '{"event":"server.started","params":{"port":4242}}'
    cat >/dev/null
    ;;
esac
"#;

/// `flutter debug_adapter`: answers every request and records each launch's arguments in `launches`.
#[cfg(unix)]
const DAP: &[u8] = br#"import json, sys
seq = 0
def send(message):
    global seq
    seq += 1
    data = json.dumps(dict(seq=seq, **message)).encode()
    sys.stdout.buffer.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
    sys.stdout.buffer.flush()
while True:
    size = 0
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            sys.exit(0)
        if not line.strip():
            break
        if line.lower().startswith(b"content-length:"):
            size = int(line.split(b":")[1])
    request = json.loads(sys.stdin.buffer.read(size))
    command = request["command"]
    body = {"supportsConfigurationDoneRequest": True} if command == "initialize" else {}
    if command == "launch":
        with open("launches", "a") as f:
            f.write(json.dumps(request["arguments"]) + "\n")
        send({"type": "event", "event": "initialized"})
    send({"type": "response", "request_seq": request["seq"], "command": command, "success": True, "body": body})
    if command == "disconnect":
        sys.exit(0)
"#;

/// A Flutter project whose SDK is the fake [`TOOL`], trusted.
#[cfg(unix)]
fn fake_flutter(cx: &mut TestAppContext) -> (common::Rig, gpui_kit::Entity<Run>, RunConfig) {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = common::rig_prepared(
        cx,
        &[
            ("pubspec.yaml", b"dependencies:\n  flutter:\n    sdk: flutter\n"),
            ("lib/main.dart", b"void main() {}\n"),
            (".openidea/settings.toml", b"[languages.flutter]\nsdk = 'fake-sdk'\n"),
            ("fake-sdk/bin/flutter", TOOL),
            ("fake-sdk/bin/dart", TOOL),
            ("fake-sdk/bin/dap.py", DAP),
        ],
        false,
        |root| {
            for tool in ["flutter", "dart"] {
                std::fs::set_permissions(root.join("fake-sdk/bin").join(tool), std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
        },
    );
    rig.trust();
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let r = run.clone();
    rig.until("the Flutter configuration", move |cx| r.read_with(cx, |r, _| r.flutter_config().is_some()));
    let config = run.read_with(&rig.cx, |r, _| r.flutter_config().cloned().unwrap());
    (rig, run, config)
}

#[cfg(unix)]
fn started_app(rig: &mut common::Rig, run: &gpui_kit::Entity<Run>, config: RunConfig) {
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    rig.until("the Flutter app", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("Hello from Flutter!")))
    });
}

#[cfg(unix)]
#[gpui_kit::test]
fn stop_asks_flutter_to_stop_the_app_on_its_device(cx: &mut TestAppContext) {
    let (mut rig, run, config) = fake_flutter(cx);
    started_app(&mut rig, &run, config);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    rig.until("the Flutter app to stop", |cx| run.read_with(cx, |r, _| r.exit_code(0).is_some()));
    let request: Value = serde_json::from_slice(&std::fs::read(rig.project().join("reload")).unwrap()).unwrap();
    assert_eq!(request[0]["method"], "app.stop");
    assert_eq!(request[0]["params"]["appId"], "app42");
}

#[cfg(unix)]
#[gpui_kit::test]
fn stop_signals_flutter_when_the_app_does_not_stop(cx: &mut TestAppContext) {
    let (mut rig, run, config) = fake_flutter(cx);
    std::fs::write(rig.project().join("ignore-stop"), "").unwrap();
    started_app(&mut rig, &run, config);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    let reload = rig.project().join("reload");
    rig.until("the stop request", |_| std::fs::read_to_string(&reload).is_ok_and(|r| r.contains("app.stop")));
    std::thread::sleep(std::time::Duration::from_millis(300));
    rig.cx.run_until_parked();
    assert_eq!(run.read_with(&rig.cx, |r, _| r.exit_code(0)), None, "signalled before the app had time to stop");
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(5));
    rig.until("Stop to end the tool", |cx| run.read_with(cx, |r, _| r.exit_code(0).is_some()));
}

/// One configuration runs on a second device beside the first; on the same device it asks before it restarts.
#[cfg(unix)]
#[gpui_kit::test]
fn a_configuration_runs_on_several_devices_at_once(cx: &mut TestAppContext) {
    let (mut rig, run, config) = fake_flutter(cx);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.select_flutter_device(Some("chrome".into()), cx)));
    started_app(&mut rig, &run, config.clone());
    assert!(run.read_with(&rig.cx, |r, _| r.runs_here(&config)));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.select_flutter_device(Some("desktop".into()), cx)));
    assert!(!run.read_with(&rig.cx, |r, _| r.runs_here(&config)), "nothing runs on the second device yet");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    rig.until("the second app", |cx| {
        run.read_with(cx, |r, cx| r.view(1).is_some_and(|v| v.read(cx).text().contains("Hello from Flutter!")))
    });
    assert_eq!(run.read_with(&rig.cx, |r, _| r.exit_code(0)), None, "the first keeps running");
    let args = std::fs::read_to_string(rig.project().join("run-args")).unwrap();
    assert!(args.trim().ends_with("-d desktop"), "{args}");
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.title().is_some()));
}

#[cfg(unix)]
#[gpui_kit::test]
fn debug_rerun_runs_on_the_device_chosen_since(cx: &mut TestAppContext) {
    let (mut rig, run, config) = fake_flutter(cx);
    let debugger = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    let launches = rig.project().join("launches");
    let launched = move |n: usize| std::fs::read_to_string(&launches).unwrap_or_default().lines().count() >= n;
    rig.cx.update(|_, cx| {
        run.update(cx, |r, cx| r.select_flutter_device(Some("chrome".into()), cx));
        debugger.update(cx, |d, cx| d.start_with(Some(config), cx));
    });
    let first = launched.clone();
    rig.until("the first launch", move |_| first(1));
    rig.until("the session", |cx| debugger.read_with(cx, |d, _| d.is_live() && d.can_rerun()));
    rig.cx.update(|_, cx| {
        run.update(cx, |r, cx| r.select_flutter_device(Some("desktop".into()), cx));
        debugger.update(cx, |d, cx| d.rerun(cx));
    });
    rig.until("the rerun's launch", move |_| launched(2));
    let text = std::fs::read_to_string(rig.project().join("launches")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert!(lines[0].contains("\"chrome\"") && !lines[0].contains("\"desktop\""), "{}", lines[0]);
    assert!(lines[1].contains("\"desktop\"") && !lines[1].contains("\"chrome\""), "{}", lines[1]);
}

#[cfg(unix)]
#[gpui_kit::test]
fn chooser_persists_the_device_and_run_renders_machine_output_and_reloads(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let mut rig = common::rig_prepared(
        cx,
        &[
            ("pubspec.yaml", b"dependencies:\n  flutter:\n    sdk: flutter\n"),
            ("lib/main.dart", b"void main() {}\n"),
            (".openidea/settings.toml", b"[languages.flutter]\nsdk = 'fake-sdk'\n"),
            ("fake-sdk/bin/flutter", TOOL),
            ("fake-sdk/bin/dart", TOOL),
        ],
        false,
        |root| {
            for tool in ["flutter", "dart"] {
                std::fs::set_permissions(root.join("fake-sdk/bin").join(tool), std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
        },
    );
    rig.trust();
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("Flutter daemon devices", |cx| {
        run.read_with(cx, |r, _| {
            let list = r.flutter_devices();
            list.devices.iter().any(|d| d.id == "chrome") && list.emulators.iter().any(|d| d.id == "avd")
        })
    });
    let project = rig.project();
    let config = run.read_with(&rig.cx, |r, _| r.flutter_config().cloned().unwrap());
    rig.cx.update(|_, cx| {
        run.update(cx, |r, cx| r.select_flutter_device(Some("chrome".into()), cx));
        let other = cx.new(|cx| Run::new(rig.ws.downgrade(), rig.ws.read(cx).backend().clone(), cx));
        other.update(cx, |r, cx| r.sync(cx));
        assert_eq!(other.read(cx).flutter_device(), Some("chrome"));
        run.update(cx, |r, cx| r.start(config, cx));
    });
    rig.until("the Flutter log", |cx| {
        run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("Hello from Flutter!")))
    });
    let output = run.read_with(&rig.cx, |r, cx| r.view(0).unwrap().read(cx).text());
    assert!(output.contains("Compiling..."), "{output}");
    assert!(!output.contains("app.progress"), "{output}");
    assert_eq!(run.read_with(&rig.cx, |r, _| r.flutter_service()).as_deref(), Some("ws://localhost:1/ws"));
    assert_eq!(
        std::fs::read_to_string(project.join("run-args")).unwrap().trim(),
        "run --machine -t lib/main.dart -d chrome"
    );
    rig.cx.update(|_, cx| rig.ws.update(cx, |ws, cx| flutter::open_devtools(ws, "inspector", cx)));
    rig.until("the Flutter Inspector URL", |cx| cx.opened_url().is_some());
    assert_eq!(
        rig.cx.opened_url().as_deref(),
        Some("http://127.0.0.1:4242/#/inspector?uri=ws%3A%2F%2Flocalhost%3A1%2Fws")
    );
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.flutter_restart(false, false, cx)));
    rig.until("the Flutter app to exit", |cx| run.read_with(cx, |r, _| r.exit_code(0).is_some()));
    let request: Value = serde_json::from_slice(&std::fs::read(project.join("reload")).unwrap()).unwrap();
    assert_eq!(request[0]["method"], "app.restart");
    assert_eq!(request[0]["params"]["appId"], "app42");
    assert_eq!(request[0]["params"]["fullRestart"], false);
}

#[cfg(unix)]
#[gpui_kit::test]
fn dart_server_publishes_widgets_and_edits_properties_at_the_caret(cx: &mut TestAppContext) {
    use ide_gpui::workspace::ToolId;
    use std::os::unix::fs::PermissionsExt;
    let mut rig = common::rig_prepared(
        cx,
        &[
            ("pubspec.yaml", b"dependencies:\n  flutter:\n    sdk: flutter\n"),
            ("lib/main.dart", b"Padding(padding: 1)\n"),
            (".openidea/settings.toml", b"[languages.flutter]\nsdk = 'fake-sdk'\n"),
            ("fake-sdk/bin/flutter", TOOL),
            ("fake-sdk/bin/dart", include_bytes!("data/flutter/dart.py")),
        ],
        false,
        |root| {
            for tool in ["flutter", "dart"] {
                std::fs::set_permissions(root.join("fake-sdk/bin").join(tool), std::fs::Permissions::from_mode(0o755))
                    .unwrap();
            }
        },
    );
    rig.trust();
    let path = rig.project().join("lib/main.dart");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, Some(ide_core::Pos::new(0, 9)), window, cx)));
    rig.until("the Flutter outline and closing labels", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(500));
        ws.read_with(cx, |w, cx| {
            w.structure().read(cx).rows(cx).contains(&"Padding".to_owned())
                && w.active_editor(cx)
                    .is_some_and(|v| v.read(cx).state.read(cx).inlay_hints().iter().any(|h| h.label == "// Padding"))
        })
    });
    let panel = ws.read_with(&rig.cx, |w, _| w.flutter_properties());
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::FlutterProperties, window, cx)));
    rig.until("the widget properties", |cx| {
        cx.update(|window, _| window.refresh());
        panel.read_with(cx, |p, _| p.arguments().is_some_and(|a| a.arguments[0].name == "padding"))
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.edit(0, Some("42"), cx)));
    rig.until("Dart's workspace/applyEdit", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).text(cx).contains("padding: 42")))
    });
}
