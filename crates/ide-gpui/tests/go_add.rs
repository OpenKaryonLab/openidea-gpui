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

/// What the stand-in for pkg.go.dev was asked. Every test searches words of its own, so none reads another's rows.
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
        "wide" => ("200 OK", format!(r#"{{"items":[{}]}}"#, item("example.com/wide", "v1.0.0"))),
        q if q.starts_with("lib") || q == "retry" => (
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

const ZIP: &str = "import sys, zipfile\nwith zipfile.ZipFile(sys.argv[1], 'w', zipfile.ZIP_DEFLATED) as z:\n    z.writestr(sys.argv[2] + '/go.mod', sys.argv[3])\n    z.writestr(sys.argv[2] + '/x.go', sys.argv[4])\n";

/// A module of the proxy: its `go.mod` and one source file in the zip layout `go` reads (full entry names, no
/// directory entries).
fn module(proxy: &Path, path: &str, version: &str, requires: &[&str]) {
    module_with(proxy, path, version, requires, "package x\n")
}

fn module_with(proxy: &Path, path: &str, version: &str, requires: &[&str], source: &str) {
    let at = proxy.join(path).join("@v");
    std::fs::create_dir_all(&at).unwrap();
    let requires: String = requires.iter().map(|r| format!("require {r}\n")).collect();
    let text = format!("module {path}\n\ngo 1.21\n\n{requires}");
    std::fs::write(at.join(format!("{version}.mod")), &text).unwrap();
    std::fs::write(
        at.join(format!("{version}.info")),
        format!(r#"{{"Version":"{version}","Time":"2024-01-01T00:00:00Z"}}"#),
    )
    .unwrap();
    let status = std::process::Command::new("python3")
        .args(["-I", "-c", ZIP])
        .arg(at.join(format!("{version}.zip")))
        .arg(format!("{path}@{version}"))
        .arg(&text)
        .arg(source)
        .status()
        .unwrap();
    assert!(status.success());
    let list = at.join("list");
    let old = std::fs::read_to_string(&list).unwrap_or_default();
    std::fs::write(list, format!("{old}{version}\n")).unwrap();
}

/// The `file://` URL of a folder: `file:///C:/…` on Windows.
fn file_url(folder: &Path) -> String {
    format!("file:///{}", folder.to_string_lossy().replace('\\', "/").trim_start_matches('/'))
}

fn environment() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().to_owned();
        std::mem::forget(base);
        let proxy = root.join("proxy");
        module(&proxy, "example.com/dep", "v1.0.0", &[]);
        module(&proxy, "example.com/dep", "v1.5.0", &[]);
        module(&proxy, "example.com/lib", "v1.0.0", &["example.com/dep v1.0.0"]);
        module(&proxy, "example.com/lib", "v1.1.0", &["example.com/dep v1.5.0"]);
        module(&proxy, "example.com/lib", "v1.2.0-rc.1", &["example.com/dep v1.5.0"]);
        module(&proxy, "example.com/alone", "v1.0.0", &[]);
        module(&proxy, "example.com/extra", "v1.0.0", &[]);
        module_with(
            &proxy,
            "example.com/wide",
            "v1.0.0",
            &["example.com/extra v1.0.0"],
            "package x\n\nimport _ \"example.com/extra\"\n",
        );
        let url = serve();
        // SAFETY: set before any project of this binary opens; nothing else reads these variables meanwhile.
        unsafe {
            std::env::set_var("OPENIDEA_GO_SEARCH_URL", url);
            std::env::set_var("OPENIDEA_SKIP_SHELL_ENV", "1");
            std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
            std::env::set_var("no_proxy", "127.0.0.1,localhost");
            std::env::set_var("GOPROXY", file_url(&proxy));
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

fn dialog_on(rig: &mut Rig, from: Option<PathBuf>) -> gpui_kit::Entity<GoAddDialog> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.add_go_module(from, window, cx)));
    rig.cx.run_until_parked();
    rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<GoAddDialog>()).expect("the dialog is open")
}

fn dialog(rig: &mut Rig) -> gpui_kit::Entity<GoAddDialog> {
    dialog_on(rig, None)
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

fn idle(rig: &mut Rig, dialog: &gpui_kit::Entity<GoAddDialog>) {
    let d = dialog.clone();
    rig.until("the dialog to be idle", move |cx| d.read_with(cx, |d, _| !d.busy()));
}

fn search(rig: &mut Rig, dialog: &gpui_kit::Entity<GoAddDialog>, query: &str) {
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_query(query, window, cx);
            d.search(window, cx);
        })
    });
    idle(rig, dialog);
}

fn choose(rig: &mut Rig, dialog: &gpui_kit::Entity<GoAddDialog>, row: usize) {
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.choose(row, window, cx)));
    idle(rig, dialog);
}

fn pick_target(rig: &mut Rig, dialog: &gpui_kit::Entity<GoAddDialog>, go_mod: &Path) {
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.pick_target(go_mod, window, cx)));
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
    let project = dunce::canonicalize(rig.project()).unwrap();
    let d = dialog(&mut rig);
    let found = d.clone();
    rig.until("the go.mod files", move |cx| found.read_with(cx, |d, _| d.targets().len() == 2));
    rig.cx.update(|window, cx| d.update(cx, |d, cx| d.set_query("lib-typing", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!(asked("lib-typing"), 0, "typing alone asks nobody");
    assert!(d.read_with(&rig.cx, |d, cx| d.target_choice(cx).is_none()), "two modules, none obvious: nothing chosen");
    assert!(d.read_with(&rig.cx, |d, cx| d.command(cx).is_none()));

    search(&mut rig, &d, "lib-typing");
    assert_eq!(asked("lib-typing"), 1);
    let found = d.read_with(&rig.cx, |d, _| d.hits().iter().map(|h| h.module.clone()).collect::<Vec<_>>());
    assert_eq!(found, ["example.com/lib", "example.com/alone"]);
    choose(&mut rig, &d, 0);
    assert!(d.read_with(&rig.cx, |d, _| d.versions().is_empty()), "no target, no question to `go list`");
    assert!(d.read_with(&rig.cx, |d, cx| d.command(cx).is_none()), "Add waits for a target");

    let (a, b) = (project.join("a").join("go.mod"), project.join("b").join("go.mod"));
    pick_target(&mut rig, &d, &b);
    idle(&mut rig, &d);
    assert_eq!(d.read_with(&rig.cx, |d, _| d.versions().to_vec()), ["v1.2.0-rc.1", "v1.1.0", "v1.0.0"]);
    assert_eq!(d.read_with(&rig.cx, |d, cx| d.version(cx)).as_deref(), Some("v1.1.0"), "the newest release");
    pick_target(&mut rig, &d, &a);
    assert!(d.read_with(&rig.cx, |d, _| d.busy()), "another target asks again");
    idle(&mut rig, &d);
    assert_eq!(d.read_with(&rig.cx, |d, _| d.versions().len()), 3);
    pick_target(&mut rig, &d, &b);
    idle(&mut rig, &d);
    let command = d.read_with(&rig.cx, |d, cx| d.command(cx)).unwrap();
    assert_eq!(command.args, ["get", "--", "example.com/lib@v1.1.0"]);
    assert_eq!(command.cwd.as_ref().unwrap().0, project.join("b"));

    let (a_before, work_before) = (std::fs::read(&a).unwrap(), read(project.join("go.work")));
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.add(cx)));
    wait_note(&mut rig, "example.com/lib@v1.1.0");
    assert!(read(&b).contains("example.com/lib v1.1.0"), "{}", read(&b));
    assert!(read(project.join("b/go.sum")).contains("example.com/lib v1.1.0"));
    assert_eq!(std::fs::read(&a).unwrap(), a_before, "a/go.mod is byte-identical");
    assert_eq!(read(project.join("go.work")), work_before);
    let tab = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().read(cx).tab_config(0).cloned()).unwrap();
    assert_eq!(tab.cwd.unwrap().0, project.join("b"), "the Run window runs in the folder of b");
    // lib v1.1.0 requires dep v1.5.0 and b required v1.0.0.
    let report = notes(&rig).into_iter().find(|t| t.contains("example.com/lib@v1.1.0")).unwrap();
    assert!(report.contains("example.com/dep v1.0.0 \u{2192} v1.5.0"), "{report}");
    assert!(!rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<GoAddDialog>().is_some()), "the dialog closed");
}

#[gpui_kit::test]
fn a_requirement_added_besides_the_module_is_reported(cx: &mut TestAppContext) {
    if !go_available() {
        return common::skipped("go is not installed");
    }
    let mut rig = workspace(cx);
    let b = rig.project().join("b/go.mod");
    let d = dialog_on(&mut rig, Some(b.clone()));
    search(&mut rig, &d, "wide");
    choose(&mut rig, &d, 0);
    assert_eq!(d.read_with(&rig.cx, |d, cx| d.version(cx)).as_deref(), Some("v1.0.0"));
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.add(cx)));
    wait_note(&mut rig, "example.com/wide@v1.0.0");
    let report = notes(&rig).into_iter().find(|t| t.contains("example.com/wide@v1.0.0")).unwrap();
    assert!(report.contains("example.com/extra v1.0.0 added"), "{report}");
}

#[gpui_kit::test]
fn the_go_mod_the_command_was_called_on_is_a_target_even_outside_go_work(cx: &mut TestAppContext) {
    if !go_available() {
        return common::skipped("go is not installed");
    }
    environment();
    let mut files = files();
    files.push(("c/deep/go.mod", &b"module demo/c\n\ngo 1.21\n"[..]));
    let mut rig = rig_prepared(cx, &files, false, |_| {});
    rig.trust();
    let deep = rig.project().join("c/deep/go.mod");
    let d = dialog_on(&mut rig, Some(deep.clone()));
    assert_eq!(d.read_with(&rig.cx, |d, cx| d.target_choice(cx)), Some(deep.clone()));
    rig.cx.run_until_parked();
    assert_eq!(d.read_with(&rig.cx, |d, cx| d.target_choice(cx)), Some(deep), "the search for the others keeps it");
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
    idle(&mut rig, &d);
    assert!(d.read_with(&rig.cx, |d, _| d.message().is_none()));
    assert_eq!(d.read_with(&rig.cx, |d, _| d.hits().len()), 2, "the query stayed and Search works again");
}

fn add_event(rig: &mut Rig, dialog: &gpui_kit::Entity<GoAddDialog>, go_mod: &Path, module: &str, version: &str) {
    let root = go_mod.parent().and_then(Path::parent).unwrap().to_owned();
    let targets = vec![root.join("a/go.mod"), root.join("b/go.mod")];
    rig.cx.update(|_, cx| {
        dialog.update(cx, |_, cx| {
            cx.emit(GoAddEvent::Add {
                go_mod: go_mod.to_owned(),
                module: module.into(),
                version: version.into(),
                targets,
            })
        })
    });
}

#[gpui_kit::test]
fn cancel_changes_nothing_and_a_failed_run_that_changed_no_file_says_so(cx: &mut TestAppContext) {
    if !go_available() {
        return common::skipped("go is not installed");
    }
    let mut rig = workspace(cx);
    let project = rig.project();
    let snapshot = || ["go.work", "a/go.mod", "b/go.mod"].map(|f| std::fs::read(project.join(f)).unwrap());
    let before = snapshot();
    let d = dialog(&mut rig);
    search(&mut rig, &d, "lib-cancel");
    choose(&mut rig, &d, 0);
    rig.cx.update(|_, cx| d.update(cx, |d, cx| d.close(cx)));
    rig.cx.run_until_parked();
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<GoAddDialog>().is_none()));
    assert_eq!(rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().read(cx).tab_count()), 0);
    assert_eq!(snapshot(), before);

    // A version the proxy does not have: go get fails before it writes anything.
    let d = dialog(&mut rig);
    add_event(&mut rig, &d, &project.join("b/go.mod"), "example.com/lib", "v9.9.9");
    wait_note(&mut rig, "example.com/lib@v9.9.9");
    let text = notes(&rig).into_iter().find(|t| t.contains("example.com/lib@v9.9.9")).unwrap();
    assert!(text.contains("failed") && text.contains("no file was changed"), "{text}");
    assert!(!rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).is_open()), "nothing to ask");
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

#[cfg(unix)]
mod fake_go {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    const EDIT: &str = "printf '\\nrequire example.com/lib v1.1.0\\n' >> go.mod\n";

    /// A project whose `go` is `script`, found through `languages.go.goroot`.
    pub fn workspace(cx: &mut TestAppContext, script: impl FnOnce(&Path) -> String) -> Rig {
        environment();
        let mut rig = rig_prepared(cx, &files(), false, |project| {
            let root = project.parent().unwrap().join("fakego");
            std::fs::create_dir_all(root.join("bin")).unwrap();
            let go = root.join("bin/go");
            std::fs::write(&go, format!("#!/bin/sh\n{}", script(&root))).unwrap();
            std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::create_dir_all(project.join(".openidea")).unwrap();
            std::fs::write(
                project.join(".openidea/settings.toml"),
                format!("[languages.go]\ngoroot = '{}'\n", root.display()),
            )
            .unwrap();
        });
        rig.trust();
        rig
    }

    pub fn fails(_: &Path) -> String {
        format!("{EDIT}echo 'go: fake failure' >&2\nexit 1\n")
    }

    pub fn waits(root: &Path) -> String {
        format!("{EDIT}echo $$ > '{}'\nexec sleep 60\n", root.join("pid").display())
    }

    pub fn ask(rig: &mut Rig) {
        let b = rig.project().join("b/go.mod");
        let d = dialog(rig);
        add_event(rig, &d, &b, "example.com/lib", "v1.1.0");
    }

    pub fn question(rig: &mut Rig) -> (String, Vec<&'static str>) {
        let ws = rig.ws.clone();
        rig.until("the question", move |cx| ws.read_with(cx, |w, cx| w.overlay().read(cx).is_open()));
        rig.ws.read_with(&rig.cx, |w, cx| {
            let o = w.overlay().read(cx);
            (o.body().unwrap().to_owned(), o.labels())
        })
    }

    pub fn answer(rig: &mut Rig, label: &str) {
        let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        rig.cx.run_until_parked();
    }
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_failed_run_that_changed_a_file_asks_and_keep_leaves_it(cx: &mut TestAppContext) {
    let mut rig = fake_go::workspace(cx, fake_go::fails);
    let b = rig.project().join("b/go.mod");
    fake_go::ask(&mut rig);
    let (body, labels) = fake_go::question(&mut rig);
    assert_eq!(labels, ["Restore", "Keep"]);
    assert!(body.contains("failed") && body.contains("b/go.mod"), "{body}");
    assert!(!body.contains("a/go.mod"), "{body}");
    fake_go::answer(&mut rig, "Keep");
    assert!(read(&b).contains("example.com/lib v1.1.0"), "{}", read(&b));
    assert!(!notes(&rig).iter().any(|t| t.contains("Restored")), "{:?}", notes(&rig));
}

#[cfg(unix)]
#[gpui_kit::test]
fn restore_puts_the_copy_back_but_not_over_a_file_edited_since(cx: &mut TestAppContext) {
    let mut rig = fake_go::workspace(cx, fake_go::fails);
    let b = rig.project().join("b/go.mod");
    fake_go::ask(&mut rig);
    fake_go::question(&mut rig);
    fake_go::answer(&mut rig, "Restore");
    assert_eq!(read(&b), B);
    assert!(notes(&rig).iter().any(|t| t.contains("Restored") && t.contains("b/go.mod")), "{:?}", notes(&rig));

    fake_go::ask(&mut rig);
    fake_go::question(&mut rig);
    std::fs::write(&b, "module demo/b\n\n// mine\n").unwrap();
    fake_go::answer(&mut rig, "Restore");
    assert_eq!(read(&b), "module demo/b\n\n// mine\n", "an edit made after the question stays");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_stopped_run_ends_the_process_and_asks_the_same_question(cx: &mut TestAppContext) {
    let mut rig = fake_go::workspace(cx, fake_go::waits);
    let pid = rig.dir.path().join("fakego/pid");
    let b = rig.project().join("b/go.mod");
    fake_go::ask(&mut rig);
    {
        let pid = pid.clone();
        rig.until("the process", move |_| std::fs::read_to_string(&pid).is_ok_and(|p| !p.trim().is_empty()));
    }
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    let (body, labels) = fake_go::question(&mut rig);
    assert_eq!(labels, ["Restore", "Keep"]);
    assert!(body.contains("was stopped") && body.contains("b/go.mod"), "{body}");
    let id = read(&pid).trim().to_owned();
    rig.until("the process to be gone", move |_| {
        !std::process::Command::new("kill").args(["-0", &id]).status().is_ok_and(|s| s.success())
    });
    fake_go::answer(&mut rig, "Restore");
    assert_eq!(read(&b), B);
}
