//! Add Go Module: the dialog finds a module on a local stand-in for pkg.go.dev, lists its versions from a `file://`
//! proxy, runs the real `go get` in the folder of the chosen go.mod and reports what changed. The tests of this
//! binary share one process environment (one proxy, one search server).

mod common;

use common::{Rig, rig_opened, rig_prepared};
use gpui_kit::TestAppContext;
use ide_gpui::goadd::{GoAddDialog, GoAddEvent};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn go_available() -> bool {
    std::process::Command::new("go").arg("version").output().is_ok_and(|o| o.status.success())
}

fn answer(target: &str) -> (&'static str, String) {
    let query = target.split("q=").nth(1).and_then(|q| q.split('&').next()).unwrap_or_default().to_owned();
    let nth = {
        let mut asked = ASKED.lock().unwrap();
        asked.push(query.clone());
        asked.iter().filter(|q| **q == query).count()
    };
    let item = |m: &str, v: &str| {
        format!(r#"{{"packagePath":"{m}","modulePath":"{m}","version":"{v}","synopsis":"Package {m}"}}"#)
    };
    match query.as_str() {
        "retry" if nth == 1 => ("403 Forbidden", "no".into()),
        "lib" | "retry" => (
            "200 OK",
            format!(r#"{{"items":[{},{}]}}"#, item("example.com/lib", "v1.1.0"), item("example.com/alone", "v1.0.0")),
        ),
        _ => ("200 OK", r#"{"items":[]}"#.into()),
    }
}

fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buffer = [0u8; 4096];
            let n = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..n]).into_owned();
            let (status, body) = answer(request.split_whitespace().nth(1).unwrap_or_default());
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).ok();
        }
    });
    url
}

/// A module of the proxy: its `go.mod` and one source file in the zip layout `go` reads.
fn module(proxy: &Path, work: &Path, path: &str, version: &str, requires: &[&str]) {
    let at = proxy.join(path).join("@v");
    std::fs::create_dir_all(&at).unwrap();
    let source = work.join(format!("{path}@{version}"));
    std::fs::create_dir_all(&source).unwrap();
    let requires: String = requires.iter().map(|r| format!("require {r}\n")).collect();
    let text = format!("module {path}\n\ngo 1.21\n\n{requires}");
    std::fs::write(source.join("go.mod"), &text).unwrap();
    std::fs::write(source.join("x.go"), "package x\n").unwrap();
    std::fs::write(at.join(format!("{version}.mod")), &text).unwrap();
    std::fs::write(
        at.join(format!("{version}.info")),
        format!(r#"{{"Version":"{version}","Time":"2024-01-01T00:00:00Z"}}"#),
    )
    .unwrap();
    let zip = at.join(format!("{version}.zip"));
    let status = std::process::Command::new("python3")
        .args(["-I", "-m", "zipfile", "-c"])
        .arg(&zip)
        .arg(format!("{path}@{version}"))
        .current_dir(work)
        .status()
        .unwrap();
    assert!(status.success());
    let list = at.join("list");
    let old = std::fs::read_to_string(&list).unwrap_or_default();
    std::fs::write(list, format!("{old}{version}\n")).unwrap();
}

fn environment() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().to_owned();
        std::mem::forget(base);
        let (proxy, work) = (root.join("proxy"), root.join("work"));
        module(&proxy, &work, "example.com/dep", "v1.0.0", &[]);
        module(&proxy, &work, "example.com/dep", "v1.5.0", &[]);
        module(&proxy, &work, "example.com/lib", "v1.0.0", &["example.com/dep v1.0.0"]);
        module(&proxy, &work, "example.com/lib", "v1.1.0", &["example.com/dep v1.5.0"]);
        module(&proxy, &work, "example.com/lib", "v1.2.0-rc.1", &["example.com/dep v1.5.0"]);
        module(&proxy, &work, "example.com/alone", "v1.0.0", &[]);
        let url = serve();
        // SAFETY: set before any project of this binary opens; nothing else reads these variables meanwhile.
        unsafe {
            std::env::set_var("OPENIDEA_GO_SEARCH_URL", url);
            std::env::set_var("OPENIDEA_SKIP_SHELL_ENV", "1");
            std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
            std::env::set_var("no_proxy", "127.0.0.1,localhost");
            std::env::set_var("GOPROXY", format!("file://{}", proxy.display()));
            std::env::set_var("GOSUMDB", "off");
            std::env::set_var("GOFLAGS", "");
            std::env::set_var("GOENV", "off");
            std::env::set_var("GOTOOLCHAIN", "local");
            std::env::set_var("GOMODCACHE", root.join("mod"));
            std::env::set_var("GOPATH", root.join("gopath"));
            std::env::remove_var("GOPRIVATE");
            std::env::remove_var("GONOPROXY");
            std::env::remove_var("GOWORK");
        }
    });
}

fn asked(query: &str) -> usize {
    ASKED.lock().unwrap().iter().filter(|q| *q == query).count()
}

const A: &str = "module demo/a\n\ngo 1.21\n\nrequire example.com/dep v1.0.0\n";
const B: &str = "module demo/b\n\ngo 1.21\n\nrequire example.com/dep v1.0.0\n";
const WORK: &str = "go 1.21\n\nuse (\n\t./a\n\t./b\n)\n";

fn files() -> Vec<(&'static str, &'static [u8])> {
    vec![("go.work", WORK.as_bytes()), ("a/go.mod", A.as_bytes()), ("b/go.mod", B.as_bytes())]
}

fn workspace(cx: &mut TestAppContext) -> Rig {
    environment();
    let mut rig = rig_prepared(cx, &files(), false, |_| {});
    rig.trust();
    rig
}

fn dialog(rig: &mut Rig) -> gpui_kit::Entity<GoAddDialog> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.add_go_module(None, window, cx)));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<GoAddDialog>()).expect("the dialog is open")
}

fn notes(rig: &Rig) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect())
}

fn wait_note(rig: &mut Rig, needle: &'static str) {
    let ws = rig.ws.clone();
    rig.until("the report", move |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text.contains(needle)))
    });
}

fn search(rig: &mut Rig, dialog: &gpui_kit::Entity<GoAddDialog>, query: &str) {
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_query(query, window, cx);
            d.search(window, cx);
        })
    });
    let d = dialog.clone();
    rig.until("the search", move |cx| d.read_with(cx, |d, _| !d.busy()));
}

fn choose(rig: &mut Rig, dialog: &gpui_kit::Entity<GoAddDialog>, row: usize) {
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.choose(row, window, cx)));
    let d = dialog.clone();
    rig.until("the versions", move |cx| d.read_with(cx, |d, _| !d.busy()));
}

fn read(path: impl AsRef<Path>) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[gpui_kit::test]
fn typing_sends_nothing_and_add_changes_only_the_chosen_go_mod(cx: &mut TestAppContext) {
    if !go_available() {
        return common::skipped("go is not installed");
    }
    let mut rig = workspace(cx);
    let project = rig.project();
    let d = dialog(&mut rig);
    rig.cx.update(|window, cx| d.update(cx, |d, cx| d.set_query("lib", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(asked("lib"), 0, "typing alone asks nobody");
    assert!(d.read_with(&rig.cx, |d, cx| d.target_choice(cx).is_none()), "two modules, none obvious: nothing chosen");
    assert!(d.read_with(&rig.cx, |d, cx| d.command(cx).is_none()));

    search(&mut rig, &d, "lib");
    assert_eq!(asked("lib"), 1);
    let found = d.read_with(&rig.cx, |d, _| d.hits().iter().map(|h| h.module.clone()).collect::<Vec<_>>());
    assert_eq!(found, ["example.com/lib", "example.com/alone"]);
    choose(&mut rig, &d, 0);
    assert_eq!(d.read_with(&rig.cx, |d, _| d.versions().to_vec()), ["v1.2.0-rc.1", "v1.1.0", "v1.0.0"]);
    assert_eq!(d.read_with(&rig.cx, |d, cx| d.version(cx)).as_deref(), Some("v1.1.0"), "the newest release");
    assert!(d.read_with(&rig.cx, |d, cx| d.command(cx).is_none()), "Add waits for a target");

    let b = project.join("b/go.mod");
    rig.cx.update(|window, cx| d.update(cx, |d, cx| d.pick_target(&b, window, cx)));
    let command = d.read_with(&rig.cx, |d, cx| d.command(cx)).unwrap();
    assert_eq!(command.args, ["get", "--", "example.com/lib@v1.1.0"]);
    assert_eq!(command.cwd.as_ref().unwrap().0, project.join("b"));

    let (a_before, work_before) = (std::fs::read(project.join("a/go.mod")).unwrap(), read(project.join("go.work")));
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.add(cx)));
    wait_note(&mut rig, "example.com/lib@v1.1.0");
    assert!(read(&b).contains("example.com/lib v1.1.0"), "{}", read(&b));
    assert!(read(project.join("b/go.sum")).contains("example.com/lib v1.1.0"));
    assert_eq!(std::fs::read(project.join("a/go.mod")).unwrap(), a_before, "a/go.mod is byte-identical");
    assert_eq!(read(project.join("go.work")), work_before);
    let tab = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().read(cx).tab_config(0).cloned()).unwrap();
    assert_eq!(tab.cwd.unwrap().0, project.join("b"), "the Run window runs in the folder of b");
    // lib v1.1.0 requires dep v1.5.0 and b required v1.0.0.
    let report = notes(&rig).into_iter().find(|t| t.contains("example.com/lib@v1.1.0")).unwrap();
    assert!(report.contains("example.com/dep v1.0.0 \u{2192} v1.5.0"), "{report}");
    assert!(!rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<GoAddDialog>().is_some()), "the dialog closed");
}

#[gpui_kit::test]
fn an_offline_search_keeps_the_query_and_the_next_one_works(cx: &mut TestAppContext) {
    if !go_available() {
        return common::skipped("go is not installed");
    }
    let mut rig = workspace(cx);
    let d = dialog(&mut rig);
    search(&mut rig, &d, "retry");
    assert!(d.read_with(&rig.cx, |d, _| d.message().is_some_and(|m| m.contains("403"))));
    assert!(d.read_with(&rig.cx, |d, _| d.hits().is_empty()));
    rig.cx.update(|window, cx| d.update(cx, |d, cx| d.search(window, cx)));
    let probe = d.clone();
    rig.until("the second search", move |cx| probe.read_with(cx, |d, _| !d.busy()));
    assert!(d.read_with(&rig.cx, |d, _| d.message().is_none()));
    assert_eq!(d.read_with(&rig.cx, |d, _| d.hits().len()), 2, "the query stayed and Search works again");
}

#[gpui_kit::test]
fn cancel_changes_nothing_and_a_failed_run_leaves_the_manifests(cx: &mut TestAppContext) {
    if !go_available() {
        return common::skipped("go is not installed");
    }
    let mut rig = workspace(cx);
    let project = rig.project();
    let snapshot = || ["go.work", "a/go.mod", "b/go.mod"].map(|f| std::fs::read(project.join(f)).unwrap());
    let before = snapshot();
    let d = dialog(&mut rig);
    search(&mut rig, &d, "lib");
    choose(&mut rig, &d, 0);
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.close(cx)));
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<GoAddDialog>().is_none()));
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().read(cx).tab_count()), 0);
    assert_eq!(snapshot(), before);

    // A version the proxy does not have: go get fails and nothing is left behind.
    let d = dialog(&mut rig);
    let go_mod: PathBuf = project.join("b/go.mod");
    rig.cx.update(|_, cx| {
        d.update(cx, |_, cx| {
            cx.emit(GoAddEvent::Add {
                go_mod: go_mod.clone(),
                module: "example.com/lib".into(),
                version: "v9.9.9".into(),
            })
        })
    });
    wait_note(&mut rig, "example.com/lib@v9.9.9");
    let text = notes(&rig).into_iter().find(|t| t.contains("example.com/lib@v9.9.9")).unwrap();
    assert!(text.contains("failed"), "{text}");
    assert_eq!(snapshot(), before);
}

#[gpui_kit::test]
fn an_untrusted_project_opens_no_dialog(cx: &mut TestAppContext) {
    environment();
    let mut rig = rig_opened(cx, &files(), false, true, |_| {});
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.add_go_module(None, window, cx)));
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<GoAddDialog>().is_none()));
    assert!(notes(&rig).iter().any(|t| t.contains("restricted mode")), "{:?}", notes(&rig));
}
