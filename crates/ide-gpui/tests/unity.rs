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
