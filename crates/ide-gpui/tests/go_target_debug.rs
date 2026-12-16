//! Debug on a Go configuration with a Docker run target, with a stand-in `docker` that runs the start script of the
//! IDE on this machine (the real `go` and `dlv`, the "container" being the project folder itself).
#![cfg(unix)]

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::debug::Debugger;
use ide_gpui::prompt::Overlay;
use ide_run::RunConfig;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Mutex, MutexGuard, OnceLock};

const MAIN: &str = "package main

import (
	\"fmt\"
	\"time\"
)

func main() {
	for i := 0; i < 600; i++ {
		fmt.Println(\"tick\", i)
		time.Sleep(50 * time.Millisecond)
	}
}
";

/// `docker run …` runs what follows the image (`sh -c <script> dlv …`) in the `--workdir` folder, as the container
/// would; `docker stop <name>` ends that. `mode` (a file next to it) is `ready`, `nodelve` (Delve is not found), `ended`
/// or `hang`; `calls` gets one line per `run`.
const DOCKER: &str = "#!/bin/sh
d=$(dirname \"$0\")
case \"$1\" in
context) echo unix:///var/run/docker.sock; exit 0;;
stop) kill $(cat \"$d/pid-$2\") 2>/dev/null; exit 0;;
run) ;;
*) exit 0;;
esac
all=\"$*\"
name=; dir=.
while [ $# -gt 0 ]; do
  case \"$1\" in
  --name) name=$2;;
  --workdir) dir=$2;;
  sh) break;;
  esac
  shift
done
echo $$ > \"$d/pid-$name\"
echo \"$all\" >> \"$d/calls\"
cd \"$dir\" || exit 1
case \"$(cat \"$d/mode\")\" in
ended) echo \"the container failed\"; exit 3;;
hang) exec sleep 120;;
nodelve) case \"$all\" in *\"go install\"*) exec \"$@\";; esac
  exec env PATH=\"$d/nodlv:/usr/bin:/bin\" GOPATH=\"$d/gopath\" \"$@\";;
*) exec \"$@\";;
esac
";

struct Fake {
    dir: PathBuf,
}

impl Fake {
    fn mode(&self, mode: &str) {
        std::fs::write(self.dir.join("mode"), mode).unwrap();
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
    }
}

fn on_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH").and_then(|p| std::env::split_paths(&p).map(|d| d.join(name)).find(|f| f.is_file()))
}

/// The stand-in, once per process (`OPENIDEA_DOCKER` is looked up once), cleaned for each test.
fn fake() -> (MutexGuard<'static, ()>, Fake) {
    static LOCK: Mutex<()> = Mutex::new(());
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = DIR
        .get_or_init(|| {
            let dir = dunce::canonicalize(tempfile::tempdir().unwrap().keep()).unwrap();
            let docker = dir.join("docker");
            std::fs::write(&docker, DOCKER).unwrap();
            common::make_executable(&docker);
            std::fs::create_dir_all(dir.join("nodlv")).unwrap();
            // SAFETY: set once, before any docker lookup, by the first test that gets here.
            unsafe { std::env::set_var("OPENIDEA_DOCKER", &docker) };
            dir
        })
        .clone();
    if let Some(go) = on_path("go") {
        let link = dir.join("nodlv/go");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(std::fs::canonicalize(go).unwrap(), link).unwrap();
    }
    let _ = std::fs::remove_file(dir.join("calls"));
    (guard, Fake { dir })
}

/// A project with the module in `svc`, the run target `box` (an image whose project folder is the folder itself), and
/// a Go Run configuration on it.
fn project(cx: &mut TestAppContext) -> (Rig, Entity<Debugger>, RunConfig, PathBuf) {
    let mut rig =
        rig_with(cx, &[("svc/go.mod", b"module example.com/svc\n\ngo 1.21\n"), ("svc/main.go", MAIN.as_bytes())]);
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let targets = serde_json::json!([{
        "kind": "docker", "id": "box", "name": "Go box", "image": "golang:test",
        "containerRoot": root.to_string_lossy(),
    }]);
    ide_host::ops::project::set_settings(
        &backend.host,
        &backend.window,
        ide_workspace::settings::SettingsScope::Project,
        "runTargets",
        &targets.to_string(),
    )
    .unwrap();
    let ty = ide_gpui::runtypes::type_for("go").unwrap();
    let mut params = ty.new_params();
    params.extend(
        [("goKind", "run"), ("scope", "package"), ("target", "."), ("module", "svc")]
            .map(|(k, v)| (k.into(), v.into())),
    );
    let base = RunConfig {
        id: "go:svc".into(),
        name: "svc".into(),
        kind: "go".into(),
        command: "go".into(),
        args: vec![],
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: ide_run::RunExtras { target: Some("box".into()), ..Default::default() },
    };
    let config = ty.apply(base, params);
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    (rig, dbg, config, root)
}

fn overlay(rig: &Rig) -> Entity<Overlay> {
    rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone())
}

fn asked(rig: &mut Rig, title: &str) -> String {
    let o = overlay(rig);
    rig.until(title, |cx| o.read_with(cx, |o, _| o.title().is_some_and(|t| t.starts_with(title))));
    o.read_with(&rig.cx, |o, _| o.body().unwrap().to_owned())
}

fn choose(rig: &mut Rig, label: &str) {
    let o = overlay(rig);
    rig.cx.update(|window, cx| o.update(cx, |o, cx| o.choose(label, window, cx)));
}

fn debug(rig: &mut Rig, dbg: &Entity<Debugger>, config: &RunConfig) {
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config.clone()), cx)));
}

fn message(rig: &mut Rig, dbg: &Entity<Debugger>) -> String {
    let d = dbg.clone();
    rig.until("the message", |cx| d.read_with(cx, |d, _| d.message().is_some()));
    dbg.read_with(&rig.cx, |d, _| d.message().unwrap().to_owned())
}

fn stop_and_wait(rig: &mut Rig, dbg: &Entity<Debugger>) {
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end", |cx| d.read_with(cx, |d, _| !d.is_live()));
}

fn running_run(rig: &Rig) -> Entity<ide_gpui::run::Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

/// Opens `main.go` and breaks at its `Println`; the line it is on.
fn break_in_main(rig: &mut Rig, root: &Path) -> u32 {
    let main = root.join("svc/main.go");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(main.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let line = MAIN.lines().position(|l| l.contains("fmt.Println")).unwrap() as u32;
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&main, line, cx)));
    line
}

#[gpui_kit::test]
fn the_first_debug_run_asks_once_then_the_breakpoint_in_the_local_file_is_hit(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    if on_path("dlv").is_none() || on_path("go").is_none() {
        common::skipped("needs delve and go");
        return;
    }
    fake.mode("ready");
    let (mut rig, dbg, config, root) = project(cx);
    let line = break_in_main(&mut rig, &root);

    debug(&mut rig, &dbg, &config);
    let body = asked(&mut rig, "Debug on Go box");
    for part in ["image golang:test", "Go and Delve", "go run", "loopback only"] {
        assert!(body.contains(part), "{part}: {body}");
    }
    assert_eq!(overlay(&rig).read_with(&rig.cx, |o, _| o.labels()), ["Debug", "Cancel"]);
    choose(&mut rig, "Cancel");
    rig.cx.run_until_parked();
    assert!(fake.calls().is_empty(), "Cancel starts nothing: {:?}", fake.calls());
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()));

    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Debug on Go box");
    choose(&mut rig, "Debug");
    let d = dbg.clone();
    rig.until("the stop", |cx| {
        d.read_with(cx, |d, _| (d.is_stopped() && !d.frame_list().is_empty()) || d.message().is_some())
    });
    let failed = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(failed.is_none(), "{failed:?}");
    let top = dbg.read_with(&rig.cx, |d, _| d.frame_list().first().map(|f| (f.name.clone(), f.line)));
    assert_eq!(top, Some(("main.main".to_owned(), line)), "the breakpoint of the local file");
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(calls[0].contains("--publish 127.0.0.1:") && calls[0].contains("dlv debug . --headless"), "{}", calls[0]);
    assert!(!calls[0].contains("go install"), "{}", calls[0]);

    stop_and_wait(&mut rig, &dbg);
    // The window remembers the answer for this configuration and target.
    debug(&mut rig, &dbg, &config);
    let d = dbg.clone();
    rig.until("the second session", |cx| d.read_with(cx, |d, _| d.is_live()));
    assert!(overlay(&rig).read_with(&rig.cx, |o, _| o.title().is_none()));
    stop_and_wait(&mut rig, &dbg);
}

#[gpui_kit::test]
fn a_target_without_delve_asks_before_installing_and_only_that_answer_lets_the_script_install(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    if on_path("dlv").is_none() || on_path("go").is_none() {
        common::skipped("needs delve and go");
        return;
    }
    fake.mode("nodelve");
    let (mut rig, dbg, config, _root) = project(cx);
    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Debug on Go box");
    choose(&mut rig, "Debug");
    let body = asked(&mut rig, "Delve is not installed on Go box");
    assert!(body.contains("go install github.com/go-delve/delve/cmd/dlv@latest"), "{body}");
    assert!(body.contains("removed after the run") && body.contains("this run only"), "{body}");
    assert_eq!(overlay(&rig).read_with(&rig.cx, |o, _| o.labels()), ["Install and Debug", "Cancel"]);
    let calls = fake.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert!(!calls[0].contains("go install"), "no install without the answer: {}", calls[0]);

    choose(&mut rig, "Cancel");
    rig.cx.run_until_parked();
    assert_eq!(fake.calls().len(), 1, "Cancel starts nothing more");
    assert!(dbg.read_with(&rig.cx, |d, _| d.message().is_none() && !d.is_live()));

    // Asked again, then allowed: the run carries the install parameter (the stand-in does not install anything).
    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Delve is not installed on Go box");
    choose(&mut rig, "Install and Debug");
    rig.until("the install run", |_| fake.calls().len() == 3);
    assert!(fake.calls()[2].contains("go install github.com/go-delve/delve/cmd/dlv@latest"), "{}", fake.calls()[2]);
    let d = dbg.clone();
    rig.until("a session", |cx| d.read_with(cx, |d, _| d.is_live() || d.message().is_some()));
    assert!(
        dbg.read_with(&rig.cx, |d, _| d.is_live()),
        "{:?}",
        dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned))
    );
    let params = running_run(&rig)
        .read_with(&rig.cx, |r, _| r.tab_config(0).map(|c| c.extras.params.clone()).unwrap_or_default());
    assert!(!params.contains_key("targetDebug") && !params.contains_key("targetDebugInstall"), "{params:?}");
    stop_and_wait(&mut rig, &dbg);

    // The install answer is not remembered: the next start asks again.
    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Delve is not installed on Go box");
    assert!(!fake.calls()[3].contains("go install"), "{}", fake.calls()[3]);
    choose(&mut rig, "Cancel");
}

#[gpui_kit::test]
fn a_run_that_ends_before_delve_listens_says_so(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    fake.mode("ended");
    let (mut rig, dbg, config, _root) = project(cx);
    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Debug on Go box");
    choose(&mut rig, "Debug");
    let message = message(&mut rig, &dbg);
    assert!(message.contains("ended before Delve was ready") && message.contains("exit code 3"), "{message}");
    assert!(!dbg.read_with(&rig.cx, |d, _| d.is_live()));
}

#[gpui_kit::test]
fn stop_in_debug_while_waiting_ends_the_run_and_nothing_else(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    fake.mode("hang");
    let (mut rig, dbg, config, _root) = project(cx);
    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Debug on Go box");
    choose(&mut rig, "Debug");
    rig.until("the run", |_| fake.calls().len() == 1);
    let run = running_run(&rig);
    assert!(dbg.read_with(&rig.cx, |d, _| d.can_stop() && !d.is_live()), "Stop is enabled while waiting");
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(ide_gpui::debug::StopDebug);
    let r = run.clone();
    rig.until("the end of the run", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
    assert!(dbg.read_with(&rig.cx, |d, _| d.message().is_none()), "a stop is not an error");
    let params = run.read_with(&rig.cx, |r, _| r.tab_config(0).map(|c| c.extras.params.clone()).unwrap_or_default());
    assert!(!params.contains_key("targetDebug") && !params.contains_key("targetDebugInstall"), "{params:?}");
    let d = dbg.clone();
    rig.until("nothing waiting", |cx| d.read_with(cx, |d, _| !d.can_stop()));

    // Debug works again, and does not ask again.
    fake.mode("ended");
    debug(&mut rig, &dbg, &config);
    let m = message(&mut rig, &dbg);
    assert!(m.contains("ended before Delve was ready"), "{m}");
    assert!(overlay(&rig).read_with(&rig.cx, |o, _| o.title().is_none()));
}

#[gpui_kit::test]
fn a_go_remote_configuration_is_not_started_on_its_target(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    fake.mode("ready");
    let (mut rig, dbg, mut config, _root) = project(cx);
    config.extras.params.insert("goKind".into(), "remote".into());
    config.extras.params.insert("host".into(), "127.0.0.1".into());
    config.extras.params.insert("port".into(), "1".into());
    debug(&mut rig, &dbg, &config);
    rig.cx.run_until_parked();
    assert!(overlay(&rig).read_with(&rig.cx, |o, _| o.title().is_none()), "no question: it attaches");
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}

#[gpui_kit::test]
fn debugging_again_does_not_ask_to_stop_the_run_of_the_session_it_replaces(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    if on_path("dlv").is_none() || on_path("go").is_none() {
        common::skipped("needs delve and go");
        return;
    }
    fake.mode("ready");
    let (mut rig, dbg, config, _root) = project(cx);
    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Debug on Go box");
    choose(&mut rig, "Debug");
    let d = dbg.clone();
    rig.until("the first session", |cx| d.read_with(cx, |d, _| d.is_live()));

    // A press while the first start still attaches does nothing: press again until the second run begins.
    let d = dbg.clone();
    rig.until("the second run", |cx| {
        if fake.calls().len() == 1 {
            cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config.clone()), cx)));
        }
        fake.calls().len() == 2 || d.read_with(cx, |d, _| d.message().is_some())
    });
    let message = dbg.read_with(&rig.cx, |d, _| d.message().map(str::to_owned));
    assert!(message.is_none(), "{message:?}");
    assert!(overlay(&rig).read_with(&rig.cx, |o, _| o.title().is_none()), "no question about the run");
    let d = dbg.clone();
    rig.until("the second session", |cx| d.read_with(cx, |d, _| d.is_live() || d.message().is_some()));
    assert!(dbg.read_with(&rig.cx, |d, _| d.message().is_none()));
    assert!(overlay(&rig).read_with(&rig.cx, |o, _| o.title().is_none()));
    stop_and_wait(&mut rig, &dbg);
}

#[gpui_kit::test]
fn stop_right_after_debug_is_chosen_starts_nothing(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    fake.mode("ready");
    let (mut rig, dbg, config, _root) = project(cx);
    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Debug on Go box");
    choose(&mut rig, "Debug");
    assert!(dbg.read_with(&rig.cx, |d, _| d.can_stop()), "the start is waiting");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    rig.until("the end of the start", |cx| d.read_with(cx, |d, _| !d.can_stop()));
    rig.cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(300));
    rig.cx.run_until_parked();
    assert!(fake.calls().is_empty(), "the run was not started: {:?}", fake.calls());
    assert_eq!(running_run(&rig).read_with(&rig.cx, |r, _| r.tab_count()), 0);
    assert!(dbg.read_with(&rig.cx, |d, _| d.message().is_none()), "a stop is not an error");
}

#[gpui_kit::test]
fn the_before_launch_steps_run_once(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    if on_path("dlv").is_none() || on_path("go").is_none() {
        common::skipped("needs delve and go");
        return;
    }
    fake.mode("ready");
    let (mut rig, dbg, mut config, root) = project(cx);
    let log = root.join("steps.log");
    config.extras.before_launch = vec![ide_run::BeforeLaunchTask {
        kind: "command".into(),
        target: format!("echo step >> '{}'", log.to_string_lossy()),
        project_dir: None,
    }];
    debug(&mut rig, &dbg, &config);
    asked(&mut rig, "Debug on Go box");
    choose(&mut rig, "Debug");
    let d = dbg.clone();
    rig.until("a session", |cx| d.read_with(cx, |d, _| d.is_live() || d.message().is_some()));
    assert!(dbg.read_with(&rig.cx, |d, _| d.is_live()));
    assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 1, "the steps ran once");
    stop_and_wait(&mut rig, &dbg);
}

#[gpui_kit::test]
fn a_cancelled_question_answers_the_agent_that_waits(cx: &mut TestAppContext) {
    let (_guard, fake) = fake();
    fake.mode("ready");
    let (mut rig, dbg, config, _root) = project(cx);
    let answer = Rc::new(RefCell::new(None));
    let sink = answer.clone();
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.start_reporting(config.clone(), Box::new(move |result, _| *sink.borrow_mut() = Some(result)), cx)
        })
    });
    asked(&mut rig, "Debug on Go box");
    choose(&mut rig, "Cancel");
    rig.until("the answer", |_| answer.borrow().is_some());
    assert!(answer.borrow().as_ref().unwrap().is_err());
    assert!(fake.calls().is_empty(), "{:?}", fake.calls());
}
