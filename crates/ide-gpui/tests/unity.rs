//! The Unity Editor controls beside the run widget, with a stand-in for the Editor: it answers on the port the OpenIDEA
//! package for Unity listens on.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_core::event::UnityEditorState;
use std::net::UdpSocket;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::Receiver;
use std::time::Duration;

/// The Editor of `project`: a process whose id gives the port, and the commands it receives. It is in Play mode.
fn fake_editor(project: String) -> (Child, Receiver<i32>) {
    let mut busy = Vec::new();
    let (process, socket) = loop {
        assert!(busy.len() < 100, "no free port for a fake Unity Editor");
        // Waits for its input to end.
        let mut command = Command::new(if cfg!(windows) { "cmd" } else { "cat" });
        let process = command.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().unwrap();
        match UdpSocket::bind(("127.0.0.1", (56000 + process.id() % 1000 + 2) as u16)) {
            Ok(socket) => break (process, socket),
            Err(_) => busy.push(process),
        }
    };
    for mut process in busy {
        _ = process.wait();
    }
    let (sender, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = [0; 1024];
        while let Ok((_, client)) = socket.recv_from(&mut buffer) {
            let kind = i32::from_le_bytes(buffer[..4].try_into().unwrap());
            let answer = match kind {
                15 => project.as_str(),
                1001 => "playing",
                _ if sender.send(kind).is_err() => return,
                _ => continue,
            };
            let mut reply = kind.to_le_bytes().to_vec();
            reply.extend((answer.len() as i32).to_le_bytes());
            reply.extend(answer.as_bytes());
            socket.send_to(&reply, client).unwrap();
        }
    });
    (process, received)
}

#[gpui_kit::test]
fn the_title_bar_controls_the_unity_editor(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("Assets/Player.cs", b"class Player {}\n"),
            ("ProjectSettings/ProjectVersion.txt", b"m_EditorVersion: 6000.7.0f1\n"),
            ("Packages/manifest.json", b"{\n  \"dependencies\": {\n    \"com.unity.ugui\": \"2.0.0\"\n  }\n}\n"),
            ("Library/EditorInstance.json", b"{}"),
        ],
    );
    let root = rig.project();
    let (mut editor, received) = fake_editor(root.to_string_lossy().into_owned());
    std::fs::write(root.join("Library/EditorInstance.json"), format!("{{\"process_id\": {}}}", editor.id())).unwrap();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.unity().clone());
    rig.until("the controls", |cx| cx.debug_bounds("unity-play").is_some());
    rig.trust();
    let b = bar.clone();
    rig.until("the Editor's answer", |cx| b.read_with(cx, |b, _| b.connected()));
    let playing = UnityEditorState::Connected { playing: true, paused: false, compiling: false, compile_errors: false };
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.state()), playing);
    for (button, kind) in [("unity-play", 4), ("unity-pause", 5), ("unity-step", 1000)] {
        let at = rig.cx.debug_bounds(button).unwrap().center();
        rig.cx.simulate_click(at, Default::default());
        let mut got = None;
        rig.until(button, |_| {
            got = got.or(received.recv_timeout(Duration::from_millis(10)).ok());
            got.is_some()
        });
        assert_eq!(got, Some(kind), "{button}: 4 leaves Play mode, 5 pauses, 1000 steps");
    }

    // Nothing is unsaved: the refresh is sent at once.
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::unity::RefreshUnityAssets), cx));
    rig.until("the refresh", |_| received.recv_timeout(Duration::from_millis(10)) == Ok(8));

    assert!(bar.read_with(&rig.cx, |b, _| b.can_add_package()));
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::unity::AddUnityPackage), cx));
    let manifest = root.join("Packages/manifest.json");
    rig.until("the package", |_| std::fs::read_to_string(&manifest).unwrap().contains("\"com.openidea.ide\""));
    let b = bar.clone();
    rig.until("nothing left to add", |cx| b.read_with(cx, |b, _| !b.can_add_package()));

    drop(editor.stdin.take());
    editor.wait().unwrap();
    rig.until("the Editor to be gone", |cx| bar.read_with(cx, |b, _| !b.connected()));
}

#[gpui_kit::test]
fn the_tree_and_the_project_model_show_assemblies_and_missing_meta_files(cx: &mut TestAppContext) {
    let meta = b"fileFormatVersion: 2\nguid: 11111111111111111111111111111111\n";
    let mut rig = rig_with(
        cx,
        &[
            ("Assets/Core.meta", b"guid: 22222222222222222222222222222222\n"),
            ("Assets/Core/Game.asmdef", b"{ \"name\": \"My.Game\", \"references\": [\"Missing\"] }\n"),
            ("Assets/Core/Game.asmdef.meta", meta),
            ("Assets/Core/Player.cs", b"class Player {}\n"),
            ("ProjectSettings/ProjectVersion.txt", b"m_EditorVersion: 6000.7.0f1\n"),
        ],
    );
    let root = rig.project();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let core = root.join("Assets/Core");
    let (t, dir) = (tree.clone(), core.clone());
    rig.cx.update(|window, cx| t.update(cx, |t, cx| t.open_folder(&dir, window, cx)));
    let (t, asmdef) = (tree.clone(), core.join("Game.asmdef"));
    rig.until("the assembly's name", |cx| {
        t.read_with(cx, |t, _| t.unity_marks(&asmdef)) == (false, Some("My.Game".into()))
    });
    let player = core.join("Player.cs");
    assert_eq!(tree.read_with(&rig.cx, |t, _| t.unity_marks(&player)), (true, None));
    std::fs::write(core.join("Player.cs.meta"), "guid: 33333333333333333333333333333333\n").unwrap();
    let t = tree.clone();
    rig.until("the new .meta file", |cx| t.read_with(cx, |t, _| t.unity_marks(&player)) == (false, None));

    let view = rig.ws.update_in(&mut rig.cx, |w, _, cx| ide_gpui::unitymodel::show(w, cx));
    let v = view.clone();
    rig.until("the project model", |cx| v.read_with(cx, |v, _| v.model.is_some()));
    assert!(rig.cx.debug_bounds("unity-model").is_some());
    let (version, name, wrong) = view.read_with(&rig.cx, |v, _| {
        let m = v.model.as_ref().unwrap();
        let wrong: Vec<String> = m.diagnostics.iter().map(ide_gpui::unitymodel::diagnostic_text).collect();
        (m.editor_version.clone(), m.assemblies[0].name.clone(), wrong)
    });
    assert_eq!((version.as_deref(), name.as_str()), (Some("6000.7.0f1"), "My.Game"));
    assert_eq!(wrong, ["Unresolved reference \"Missing\" in Assets/Core/Game.asmdef"]);
}

/// The Editor's com.unity.pipeline service: it is in Play mode, and the scripts have one error.
fn fake_pipeline(root: std::path::PathBuf) {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::fs::create_dir_all(root.join("Library/Pipeline")).unwrap();
    let descriptor = serde_json::json!({
        "pid": std::process::id(), "port": port, "projectPath": root, "evalToken": "secret", "mode": "editor",
    });
    std::fs::write(root.join("Library/Pipeline/.unity-pipeline-port"), descriptor.to_string()).unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = BufReader::new(stream.unwrap());
            let (mut request, mut length, mut allowed) = (String::new(), 0, false);
            stream.read_line(&mut request).unwrap();
            loop {
                let mut line = String::new();
                stream.read_line(&mut line).unwrap();
                let line = line.trim().to_ascii_lowercase();
                match line.split_once(": ") {
                    Some(("content-length", n)) => length = n.parse().unwrap(),
                    Some(("authorization", token)) => allowed = token == "bearer secret",
                    _ if line.is_empty() => break,
                    _ => {}
                }
            }
            let mut body = vec![0; length];
            stream.read_exact(&mut body).unwrap();
            let status = serde_json::json!({
                "status": "ready", "compiling": false, "domainReloadInProgress": false, "playMode": "playing",
                "projectPath": root,
            });
            let error = format!("{}/Assets/Player.cs(1,7): error CS1002: ; expected", root.display());
            let answer = match String::from_utf8(body).unwrap() {
                _ if !allowed => serde_json::json!({ "error": "Unauthorized" }),
                _ if request.contains("/api/editor_status") => status,
                body if body.contains("recompile_status") => serde_json::json!({ "success": true, "result": {
                    "status": "completed", "failed": true, "errors": [error], "compilationFailed": true,
                }}),
                body if body.contains("run_tests") => {
                    std::fs::write(root.join("Library/asked.json"), body).unwrap();
                    serde_json::json!({ "success": true, "result": { "status": "running" } })
                }
                body if body.contains("test_status") => serde_json::json!({ "success": true, "result": {
                    "status": "completed",
                    "summary": { "total": 2, "passed": 1, "failed": 1 },
                    "results": [
                        { "fullName": "Game.Tests.PlayerTests.Lives", "status": "Passed", "duration": 0.01 },
                        {
                            "fullName": "Game.Tests.PlayerTests.Dies", "status": "Failed", "duration": 0.02,
                            "message": "Expected: 0 But was: 3",
                            "stackTrace": "at PlayerTests.Dies () (at Assets/Tests/PlayerTests.cs:4)",
                        },
                    ],
                }}),
                body if body.contains("console get") => {
                    let entries = std::fs::read_to_string(root.join("Library/console.json"));
                    let entries = entries.ok().and_then(|t| serde_json::from_str(&t).ok());
                    let entries: serde_json::Value = entries.unwrap_or_else(|| serde_json::json!([]));
                    let cursor = entries.as_array().map_or(0, Vec::len);
                    let result = serde_json::json!({ "entries": entries, "cursor": cursor, "session": "s" });
                    serde_json::json!({ "success": true, "result": result })
                }
                _ => serde_json::json!({ "success": true, "result": { "status": "compiling" } }),
            };
            let (code, answer) = (if allowed { 200 } else { 401 }, answer.to_string());
            let head = format!("HTTP/1.1 {code} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", answer.len());
            stream.get_mut().write_all((head + &answer).as_bytes()).ok();
        }
    });
}

#[gpui_kit::test]
fn recompiling_scripts_lists_the_compiler_errors(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("Assets/Player.cs", b"class Player {}\n"),
            ("ProjectSettings/ProjectVersion.txt", b"m_EditorVersion: 6000.7.0f1\n"),
        ],
    );
    fake_pipeline(rig.project());
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.unity().clone());
    assert!(!bar.read_with(&rig.cx, |b, _| b.can_recompile()), "a Restricted project does not reach the Editor");
    rig.trust();
    let b = bar.clone();
    rig.until("the pipeline service", |cx| b.read_with(cx, |b, _| b.can_recompile()));
    let found = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (sink, events) = (found.clone(), rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone()));
    let _events = rig.cx.update(|_, cx| {
        cx.subscribe(&events, move |_, event: &ide_gpui::backend::BackendEvent, _| {
            if let ide_gpui::backend::BackendEvent::Ide(ide_core::IdeEvent::Diagnostics { path, items, .. }) = event {
                sink.borrow_mut().extend(items.iter().map(|d| (path.to_path_buf(), d.message.clone())));
            }
        })
    });
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::unity::RecompileUnityScripts), cx));
    rig.until("the compiler error", |_| !found.borrow().is_empty());
    let (path, message) = found.borrow()[0].clone();
    assert!(path.ends_with("Assets/Player.cs"), "{path:?}");
    assert!(message.contains("; expected"), "{message}");
    rig.until("the end of the recompile", |cx| bar.read_with(cx, |b, _| b.can_recompile()));
}

#[gpui_kit::test]
fn the_test_runner_and_the_console_of_unity_fill_run_tabs(cx: &mut TestAppContext) {
    use ide_gpui::testtree::Status;
    let tests = "namespace Game.Tests;\npublic class PlayerTests {\n  [UnityTest]\n  public IEnumerator Dies() {}\n}\n";
    let mut rig = rig_with(
        cx,
        &[
            ("Assets/Tests/PlayerTests.cs", tests.as_bytes()),
            ("Assets/Tests/Tests.asmdef", b"{ \"name\": \"Tests\", \"includePlatforms\": [\"Editor\"] }\n"),
            ("ProjectSettings/ProjectVersion.txt", b"m_EditorVersion: 6000.7.0f1\n"),
        ],
    );
    let root = rig.project();
    fake_pipeline(root.clone());
    let (bar, run) = rig.ws.read_with(&rig.cx, |w, cx| (w.unity().clone(), w.run_bar().read(cx).run().clone()));
    rig.trust();
    let b = bar.clone();
    rig.until_clocked("the pipeline service", |cx| b.read_with(cx, |b, _| b.can_test()));
    let r = run.clone();
    rig.until_clocked("the configurations", |cx| {
        r.read_with(cx, |r, _| r.configs().iter().any(|c| c.kind == "unity-console"))
    });

    bar.update(&mut rig.cx, |b, cx| b.set_test_filter(" Player ", cx));
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::unity::RunUnityEditModeTests), cx));
    let r = run.clone();
    rig.until_clocked("the end of the tests", |cx| {
        r.read_with(cx, |r, _| r.config_state("unity-test:editMode")) == Some(Status::Failed)
    });
    let asked = || std::fs::read_to_string(root.join("Library/asked.json")).unwrap();
    assert!(asked().contains("\"filter\":\"Player\""), "{}", asked());
    let (failed, out) =
        run.read_with(&rig.cx, |r, cx| (r.tests(0).unwrap().read(cx).failed(), r.view(0).unwrap().read(cx).text()));
    assert_eq!(failed, [["Game.Tests.PlayerTests", "Dies"]]);
    assert!(out.contains("Expected: 0 But was: 3"), "{out}");

    // The gutter's run asks the Editor for that test only.
    let rel = "Assets/Tests/PlayerTests.cs";
    let target = ide_gpui::targets::find(rel, tests).pop().unwrap();
    let config = ide_gpui::targets::config(&target, &root.join(rel), rel).unwrap();
    let id = config.id.clone();
    run.update(&mut rig.cx, |r, cx| r.start(config, cx));
    let r = run.clone();
    rig.until_clocked("the end of the test", |cx| r.read_with(cx, |r, _| r.config_state(&id)) == Some(Status::Failed));
    assert!(asked().contains("\"filter\":\"Game.Tests.PlayerTests.Dies\""), "{}", asked());

    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::unity::ShowUnityConsole), cx));
    let r = run.clone();
    rig.until_clocked("the console", |cx| r.read_with(cx, |r, _| r.is_running("unity-console")));
    let entry = serde_json::json!([{
        "seq": 1, "level": "warn", "message": "Low health", "stackTrace": "Player.Update () (at Assets/Player.cs:9)",
    }]);
    std::fs::write(root.join("Library/console.json"), entry.to_string()).unwrap();
    let r = run.clone();
    let text = move |cx: &gpui_kit::App| r.read(cx).view(2).unwrap().read(cx).text();
    let t = text.clone();
    rig.until_clocked("the warning", |cx| cx.update(|_, cx| t(cx)).contains("Low health"));
    let shown = rig.cx.update(|_, cx| text(cx));
    assert!(shown.contains("(at Assets/Player.cs:9)"), "{shown}");
    run.update(&mut rig.cx, |r, cx| r.stop(2, cx));
    assert!(!run.read_with(&rig.cx, |r, _| r.is_running("unity-console")));
}
