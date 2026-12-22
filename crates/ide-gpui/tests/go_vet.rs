//! Check Project with go vet from the Code menu action, with the real `go` and no network: results per
//! module, opening a finding in a file nobody opened, and a rerun that replaces only its own results.

mod common;

use common::{Rig, rig_fake_with};
use gpui_kit::{Entity, TestAppContext};
use ide_core::{Diagnostic, Pos, Range, Severity};
use ide_gpui::backend::BackendEvent;
use ide_gpui::inspect::Scope;
use ide_gpui::structural::{self, Panel};
use std::time::{Duration, Instant};

const PRINTF: &str = "package m\n\nimport \"fmt\"\n\nfunc F() string { return fmt.Sprintf(\"%d\", \"x\") }\n";

fn go_available() -> bool {
    std::process::Command::new("go").arg("version").output().is_ok_and(|o| o.status.success())
}

fn wait(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn current(rig: &Rig) -> Entity<Panel> {
    rig.ws.read_with(&rig.cx, |w, cx| w.inspection().read(cx).analysis.clone().expect("analysis open"))
}

fn settle(rig: &mut Rig, panel: &Entity<Panel>) {
    wait(rig, "go vet", |r| panel.read_with(&r.cx, |p, _| !p.running()));
    panel.read_with(&rig.cx, |p, _| assert_eq!(p.error, None));
}

fn headings(rig: &Rig, panel: &Entity<Panel>) -> Vec<String> {
    panel.read_with(&rig.cx, |p, _| p.hits().iter().filter_map(|h| h.heading.clone()).collect())
}

#[gpui_kit::test]
fn the_action_groups_findings_by_module_and_a_rerun_replaces_only_its_results(cx: &mut TestAppContext) {
    if !go_available() {
        return common::skipped("no go");
    }
    let files: [(&str, &[u8]); 6] = [
        ("go.work", b"go 1.22\n\nuse (\n\t./a\n\t./b\n)\n"),
        ("a/go.mod", b"module ex.com/a\n\ngo 1.22\n"),
        ("a/a.go", PRINTF.as_bytes()),
        ("b/go.mod", b"module ex.com/b\n\ngo 1.22\n"),
        ("b/b.go", PRINTF.as_bytes()),
        ("src/x.fk", b"let x = UnresolvedA;\n"),
    ];
    let (mut rig, _) = rig_fake_with(cx, &files, |project| {
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        let env = "[languages.go.modules.env]\nGOPROXY = \"off\"\nGOFLAGS = \"-mod=readonly\"\n";
        std::fs::write(config.join("settings.toml"), env).unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let root = dunce::canonicalize(rig.project()).unwrap();
    let a_go = root.join("a/a.go");

    // Another tool's results: Inspect Code finds the fake server's error, Problems has a `test` diagnostic.
    rig.cx
        .update(|window, cx| rig.ws.update(cx, |w, cx| ide_gpui::inspect::start(w, Scope::Project, None, window, cx)));
    let inspection = rig.ws.read_with(&rig.cx, |w, _| w.inspection());
    wait(&mut rig, "Inspect Code", |r| inspection.read_with(&r.cx, |p, _| !p.running() && p.summary().is_some()));
    let found = inspection.read_with(&rig.cx, |p, _| p.summary().unwrap().problems);
    assert!(found > 0);
    let other = Diagnostic {
        range: Range::new(Pos::new(0, 0), Pos::new(0, 7)),
        severity: Severity::Warning,
        message: "other".into(),
        source: Some("test".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event =
        ide_core::IdeEvent::Diagnostics { path: a_go.clone().into(), source: "test".into(), items: vec![other] };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
    let other_source = |rig: &Rig| {
        rig.ws.read_with(&rig.cx, |w, cx| {
            let list = w.intel().read(cx).diagnostics_for(&a_go);
            list.iter().filter(|d| d.source.as_deref() == Some("test")).count()
        })
    };
    assert_eq!(other_source(&rig), 1);

    rig.cx.dispatch_action(structural::GoVetProject);
    rig.cx.run_until_parked();
    let panel = current(&rig);
    settle(&mut rig, &panel);
    assert_eq!(headings(&rig, &panel), ["ex.com/a  ·  a", "ex.com/b  ·  b"]);
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.hits().len(), 2);
        assert_eq!(p.summary(), "2 problems in 2 modules");
        assert!(p.hits()[0].label.ends_with("  ·  printf"), "{}", p.hits()[0].label);
        assert_eq!(p.hits()[0].path, a_go);
    });

    // The finding is in a file no editor has open: choosing it opens the file and selects the verb.
    panel.update_in(&mut rig.cx, |p, win, cx| p.open(0, win, cx));
    wait(&mut rig, "the editor", |r| {
        r.ws.read_with(&r.cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                let s = v.state.read(cx);
                v.path == a_go && s.text().slice(s.selected_range()) == "%d"
            })
        })
    });

    // Fixed in the editor and not saved: the rerun saves it first and no longer reports it.
    let editor = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = editor.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            let verb = s.text().to_string().find("%d").unwrap();
            s.replace_text_in_ranges(&[(verb..verb + 2, "%s".to_owned())], window, cx)
        })
    });
    wait(&mut rig, "the edit", |r| editor.read_with(&r.cx, |v, _| v.is_dirty()));
    panel.update(&mut rig.cx, |p, cx| p.run(cx));
    wait(&mut rig, "the rerun", |r| headings(r, &panel) == ["ex.com/b  ·  b"]);
    settle(&mut rig, &panel);
    panel.read_with(&rig.cx, |p, _| assert_eq!(p.summary(), "1 problem in 1 module"));
    assert!(std::fs::read_to_string(&a_go).unwrap().contains("Sprintf(\"%s\""));
    assert!(!editor.read_with(&rig.cx, |v, _| v.is_dirty()));
    assert_eq!(inspection.read_with(&rig.cx, |p, _| p.summary().unwrap().problems), found, "Inspect Code stays");
    assert_eq!(other_source(&rig), 1, "the other diagnostic stays in Problems");
}

#[cfg(unix)]
#[gpui_kit::test]
fn cancelling_keeps_the_modules_that_finished_and_a_second_cancel_changes_nothing(cx: &mut TestAppContext) {
    use std::os::unix::fs::PermissionsExt;
    let files: [(&str, &[u8]); 5] = [
        ("go.work", b"go 1.22\n\nuse (\n\t./a\n\t./b\n)\n"),
        ("a/go.mod", b"module ex.com/a\n\ngo 1.22\n"),
        ("a/a.go", PRINTF.as_bytes()),
        ("b/go.mod", b"module ex.com/b\n\ngo 1.22\n"),
        ("b/b.go", PRINTF.as_bytes()),
    ];
    let (mut rig, _) = rig_fake_with(cx, &files, |project| {
        let base = project.parent().unwrap();
        let (log, go) = (base.join("starts.log"), base.join("fake/bin/go"));
        std::fs::create_dir_all(go.parent().unwrap()).unwrap();
        let script = format!(
            "#!/bin/sh\ncase \"$(pwd)\" in\n*/a) echo a >> '{log}'\n\
             printf '{{\"ex.com/a\":{{\"printf\":[{{\"posn\":\"%s/a.go:5:39\",\"message\":\"m\"}}]}}}}\\n' \"$(pwd)\"\nexit 0;;\nesac\n\
             echo b >> '{log}'\nsleep 30\n",
            log = log.display()
        );
        std::fs::write(&go, script).unwrap();
        std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = base.join("config");
        std::fs::create_dir_all(&config).unwrap();
        let settings = format!(
            "[languages.go]\ngoroot = {:?}\n\n[languages.go.modules.env]\nGOPROXY = \"off\"\nGOFLAGS = \"-mod=readonly\"\n",
            base.join("fake").display().to_string()
        );
        std::fs::write(config.join("settings.toml"), settings).unwrap();
    });
    let log = rig.project().parent().unwrap().join("starts.log");

    rig.cx.dispatch_action(structural::GoVetProject);
    rig.cx.run_until_parked();
    let panel = current(&rig);
    wait(&mut rig, "the second module to start", |_| {
        std::fs::read_to_string(&log).is_ok_and(|t| t.lines().count() == 2)
    });
    panel.update(&mut rig.cx, |p, cx| p.cancel(cx));
    settle(&mut rig, &panel);
    assert_eq!(headings(&rig, &panel), ["ex.com/a  ·  a"]);
    panel.read_with(&rig.cx, |p, _| assert_eq!(p.summary(), "Cancelled · 1 problem in 1 module"));

    panel.update(&mut rig.cx, |p, cx| p.cancel(cx));
    rig.cx.run_until_parked();
    assert_eq!(headings(&rig, &panel), ["ex.com/a  ·  a"]);
    panel.read_with(&rig.cx, |p, _| assert_eq!(p.summary(), "Cancelled · 1 problem in 1 module"));
}
