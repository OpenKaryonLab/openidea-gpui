//! The built-in server: off until it is switched on; a link opens the file at its line, one from a web page asks.

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::sync::mpsc::{Receiver, channel};

fn set(rig: &mut Rig, key: &str, json: &str) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let scope = ide_workspace::settings::SettingsScope::Global;
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), json.into()).unwrap();
}

/// Asks for `path` from another thread, as a browser would; the status line of the answer arrives later.
fn get(port: u16, path: &str, origin: Option<&str>) -> Receiver<String> {
    let (tx, rx) = channel();
    let origin = origin.map(|o| format!("Origin: {o}\r\n")).unwrap_or_default();
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost:{port}\r\n{origin}Connection: close\r\n\r\n");
    std::thread::spawn(move || {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).ok();
        tx.send(answer.lines().next().unwrap_or_default().to_owned()).ok();
    });
    rx
}

fn answer(rig: &mut Rig, rx: Receiver<String>) -> String {
    let mut got = None;
    rig.until("the answer", |_| {
        got = rx.try_recv().ok();
        got.is_some()
    });
    got.unwrap()
}

#[gpui_kit::test]
fn a_link_opens_its_file_and_a_web_page_asks_first(cx: &mut TestAppContext) {
    let mut rig =
        rig_with(cx, &[("src/main/java/shop/Cart.java", b"package shop;\n\nclass Cart {}\n"), ("b.txt", b"b\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let bound = || backend.host.runtime.block_on(backend.host.web.port());
    rig.cx.update(|_, cx| ide_gpui::filelinks::startup(cx));
    rig.settle(std::time::Duration::from_millis(200));
    assert_eq!(bound(), None, "nothing listens until it is switched on");

    set(&mut rig, "debugger.builtInServerPort", "48342");
    set(&mut rig, "debugger.builtInServer", "true");
    rig.cx.update(|_, cx| ide_gpui::filelinks::apply(cx));
    rig.until("the server", |_| bound().is_some());
    let port = bound().unwrap();

    let ws = rig.ws.clone();
    let at = |rig: &Rig| {
        ws.read_with(&rig.cx, |w, cx| {
            w.active_editor(cx).map(|v| {
                let v = v.read(cx);
                let s = v.state.read(cx);
                let name = v.path.file_name().unwrap().to_string_lossy().into_owned();
                (name, ide_gpui::lsp::pos_at(s.text(), s.cursor()).line)
            })
        })
    };
    // The files of the project are found once the index has them.
    let mut status = String::new();
    for _ in 0..200 {
        let rx = get(port, "/api/file/shop/Cart.java:3", None);
        status = answer(&mut rig, rx);
        if status.contains("200") {
            break;
        }
    }
    assert!(status.contains("200"), "{status}");
    rig.settle(std::time::Duration::from_millis(300));
    assert_eq!(at(&rig), Some(("Cart.java".into(), 2)));

    // From a web page: Cancel answers 403 and opens nothing, Open opens it.
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    for (choice, code) in [("Cancel", "403"), ("Open", "200")] {
        let rx = get(port, "/api/file/b.txt", Some("https://logs.example"));
        rig.until("the question", |cx| overlay.read_with(cx, |o, _| o.is_open()));
        assert_eq!(at(&rig).unwrap().0, "Cart.java", "nothing opens before the answer");
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(choice, window, cx)));
        let status = answer(&mut rig, rx);
        assert!(status.contains(code), "{choice}: {status}");
    }
    let ws = rig.ws.clone();
    rig.until("the text file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("b.txt")))
    });

    set(&mut rig, "debugger.builtInServer", "false");
    rig.cx.update(|_, cx| ide_gpui::filelinks::apply(cx));
    rig.until("the server to stop", |_| bound().is_none());
}
