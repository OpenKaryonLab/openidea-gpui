//! Confirming Clean Install in Explain npm Versions runs `npm ci` in the install root, and the rows follow the result.
//! A fake `npm` on PATH stands for the real one, so this runs offline. It is the only test of this binary, so
//! nothing else reads the environment while PATH is set; the real `npm` must never run.

#![cfg(unix)]

mod common;

use common::rig_prepared;
use gpui_kit::{Action as _, Modifiers, TestAppContext};
use ide_gpui::npmversions::State;
use ide_gpui::npmversionsview::{ExplainNpmVersions, KEY, NpmVersions};
use std::path::PathBuf;

const FILES: &[(&str, &[u8])] = &[
    ("package.json", br#"{"name": "app", "devDependencies": {"typescript": "^5.4.0"}}"#),
    (
        "package-lock.json",
        br#"{"lockfileVersion": 3, "packages": {"": {"devDependencies": {"typescript": "^5.4.0"}}, "node_modules/typescript": {"version": "5.4.5"}}}"#,
    ),
    ("node_modules/typescript/package.json", br#"{"version": "5.3.3"}"#),
];

/// An `npm` that "installs" what the lock file lists.
fn put_fake_npm_on_path(bin: &std::path::Path) {
    let script = bin.join("npm");
    std::fs::write(&script, "#!/bin/sh\necho '{\"version\": \"5.4.5\"}' > node_modules/typescript/package.json\n")
        .unwrap();
    common::make_executable(&script);
    let path = std::env::var_os("PATH").unwrap_or_default();
    let all = std::env::join_paths(std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&path))).unwrap();
    // SAFETY: the only test of this binary, set before the project opens.
    unsafe { std::env::set_var("PATH", all) };
}

#[gpui_kit::test]
fn confirming_runs_npm_ci_in_the_root_and_the_rows_follow_the_result(cx: &mut TestAppContext) {
    let bin = tempfile::tempdir().unwrap();
    let mut rig = rig_prepared(cx, FILES, false, |_| put_fake_npm_on_path(bin.path()));
    rig.trust();
    rig.cx.update(|window, cx| window.dispatch_action(ExplainNpmVersions.boxed_clone(), cx));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).view_tabs().iter().any(|t| t.key == KEY)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| {
        let tab = w.editors().read(cx).view_tabs().into_iter().find(|t| t.key == KEY).unwrap();
        tab.view.downcast::<NpmVersions>().expect("an NpmVersions")
    });
    rig.until("the report", |cx| view.read_with(cx, |v, _| !v.is_loading()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds("npmv-command-0").expect("the button").center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Clean Install", window, cx)));
    rig.cx.run_until_parked();

    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the run", |cx| run.read_with(cx, |r, _| r.launches() == 1 && r.exit_code(0).is_some()));
    let config = run.read_with(&rig.cx, |r, _| r.tab_config(0).cloned()).unwrap();
    assert_eq!((config.command.as_str(), config.args.as_slice()), ("npm", ["ci".to_owned()].as_slice()));
    let cwd: PathBuf = config.cwd.unwrap().0;
    assert_eq!(cwd.canonicalize().unwrap(), rig.project().canonicalize().unwrap());

    rig.until("the rows to follow", |cx| {
        view.read_with(cx, |v, _| !v.is_loading() && v.reports()[0].rows[0].state == State::Ok)
    });
    let ok = view.read_with(&rig.cx, |v, _| v.reports()[0].rows[0].installed.clone());
    assert_eq!(ok.as_deref(), Some("5.4.5"));
}
