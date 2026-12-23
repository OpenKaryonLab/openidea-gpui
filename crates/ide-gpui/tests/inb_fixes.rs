//! The Remote Host list follows the project and ignores stale loads, Run Again repeats the request that is shown, and
//! Upload acts on the notebook in front.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use std::io::{Read, Write};

#[gpui_kit::test]
fn the_remote_host_list_is_cleared_when_the_project_changes(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.remote_host_panel());
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, _| {
            p.server = Some("stale".into());
            p.root = Some("/".into());
        })
    });
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_project(other, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the other project", |cx| {
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other")))
    });
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.server.clone()), None);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.root.clone()), None);
}

fn serve() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            if !matches!(stream.read(&mut buf), Ok(n) if n > 0) {
                continue;
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").ok();
        }
    });
    port
}

#[gpui_kit::test]
fn a_request_opened_from_the_history_cannot_be_run_again_as_another_one(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let port = serve();
    let ws = rig.ws.clone();
    let path = rig.project().join("r.http");
    for method in ["GET", "POST"] {
        let source = ide_gpui::httpclient::Source {
            path: path.clone(),
            text: format!("{method} http://127.0.0.1:{port}/{method}\n\nx\n"),
            index: 0,
        };
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.http_send(source, window, cx)));
        let view =
            rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(ide_gpui::httpclient::TAB_KEY)).unwrap();
        let view = view.downcast::<ide_gpui::httpclient::ResponseView>().unwrap();
        rig.until("the response", |cx| view.read_with(cx, |v, _| !v.running && v.exchange.is_some()));
    }
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.http_history(window, cx)));
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.until("the history", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    rig.cx.update(|window, cx| {
        chooser.update(cx, |c, cx| {
            c.set_query("GET", window, cx);
            c.pick(window, cx)
        })
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(ide_gpui::httpclient::TAB_KEY)).unwrap();
    let view = view.downcast::<ide_gpui::httpclient::ResponseView>().unwrap();
    rig.until("the old exchange", |cx| {
        view.read_with(cx, |v, _| v.exchange.as_ref().is_some_and(|e| e.request.method == "GET"))
    });
    assert!(view.read_with(&rig.cx, |v, _| v.source.is_none()), "no request to run again for a history entry");
}

#[gpui_kit::test]
fn a_load_started_in_another_project_is_ignored(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.remote_host_panel());
    let old = panel.read_with(&rig.cx, |p, _| p.generation());
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.choose(None, cx);
            p.server = Some("a".into());
            let root = ide_remote::service::DeploymentRoot { root: "/".into(), mappings: Vec::new() };
            p.loaded("a", old, Ok((root, Vec::new())), cx);
        })
    });
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.root.clone()), None);
}

#[gpui_kit::test]
fn upload_acts_on_the_notebook_in_front_not_the_tree_selection(cx: &mut TestAppContext) {
    let mut rig =
        rig_with(cx, &[("a.txt", b"a"), ("n.ipynb", br#"{"cells":[],"metadata":{},"nbformat":4,"nbformat_minor":5}"#)]);
    let ws = rig.ws.clone();
    let (a, nb) = (rig.project().join("a.txt"), rig.project().join("n.ipynb"));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(a, None, window, cx)));
    let p = nb.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(p, None, window, cx)));
    let p = nb.clone();
    rig.until("the notebook", |cx| ws.read_with(cx, |w, cx| w.notebook(&p, cx).is_some()));
    let targets = rig.cx.update(|window, cx| ws.read(cx).deploy_targets(&*window, cx));
    assert_eq!(targets, vec![nb]);
}
