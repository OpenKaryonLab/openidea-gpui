//! Explain npm Versions: the tab shows the declared, locked and installed version of a dependency and offers the
//! command that fixes a mismatch, which runs only after a confirmation in a trusted project. Nothing here confirms:
//! the test that runs a command, with a fake `npm`, is `npm_versions_run.rs`.

#![cfg(unix)]

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Action as _, Entity, Modifiers, TestAppContext};
use ide_gpui::npmversions::{Command, State};
use ide_gpui::npmversionsview::{ExplainNpmVersions, KEY, NpmVersions};

const FILES: &[(&str, &[u8])] = &[
    ("package.json", br#"{"name": "app", "devDependencies": {"typescript": "^5.4.0"}}"#),
    (
        "package-lock.json",
        br#"{"lockfileVersion": 3, "packages": {"": {}, "node_modules/typescript": {"version": "5.4.5"}}}"#,
    ),
    ("node_modules/typescript/package.json", br#"{"version": "5.3.3"}"#),
];

fn rig(cx: &mut TestAppContext) -> Rig {
    rig_prepared(cx, FILES, false, |_| {})
}

fn open_tab(rig: &mut Rig) -> Entity<NpmVersions> {
    rig.cx.update(|window, cx| window.dispatch_action(ExplainNpmVersions.boxed_clone(), cx));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).view_tabs().iter().any(|t| t.key == KEY)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| {
        let tab = w.editors().read(cx).view_tabs().into_iter().find(|t| t.key == KEY).unwrap();
        assert_eq!(tab.title.as_ref(), "npm Versions");
        tab.view.downcast::<NpmVersions>().expect("an NpmVersions")
    });
    rig.until("the report", |cx| view.read_with(cx, |v, _| !v.is_loading()));
    view
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

fn prompt(rig: &Rig) -> Option<(String, String)> {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| Some((o.title()?.to_owned(), o.body()?.to_owned())))
}

fn launches(rig: &Rig) -> usize {
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    run.read_with(&rig.cx, |r, _| r.launches())
}

fn typescript(view: &Entity<NpmVersions>, rig: &Rig) -> (Option<String>, Option<String>, State, Option<Command>) {
    view.read_with(&rig.cx, |v, _| {
        let report = &v.reports()[0];
        let row = report.rows.iter().find(|r| r.name == "typescript").unwrap();
        (row.locked.clone(), row.installed.clone(), row.state.clone(), ide_gpui::npmversions::advice(report))
    })
}

#[gpui_kit::test]
fn a_stale_install_shows_both_versions_and_offers_a_clean_install_after_a_warning(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let view = open_tab(&mut rig);
    assert_eq!(
        typescript(&view, &rig),
        (Some("5.4.5".into()), Some("5.3.3".into()), State::StaleInstall, Some(Command::CleanInstall))
    );
    assert_eq!(launches(&rig), 0, "opening the tab runs nothing");

    click(&mut rig, "npmv-command-0");
    let (title, body) = prompt(&rig).expect("the warning");
    assert_eq!(title, "Run npm ci?");
    assert!(body.contains("npm ci deletes node_modules in 'project'"), "{body}");
    assert!(body.contains("Install scripts"), "{body}");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Cancel", window, cx)));
    rig.cx.run_until_parked();
    assert_eq!((prompt(&rig), launches(&rig)), (None, 0), "Cancel does nothing");
}

#[gpui_kit::test]
fn an_untrusted_project_shows_the_report_but_cannot_run_the_command(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let view = open_tab(&mut rig);
    assert_eq!(typescript(&view, &rig).2, State::StaleInstall);
    click(&mut rig, "npmv-command-0");
    assert_eq!((prompt(&rig), launches(&rig)), (None, 0), "the button is disabled");
}

#[gpui_kit::test]
fn a_tab_of_another_project_cannot_run_anything(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let view = open_tab(&mut rig);
    let root = view.read_with(&rig.cx, |v, _| v.reports()[0].root.clone());
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("package.json"), "{}").unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_project(other.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the other project", |cx| {
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other")))
    });
    rig.trust();
    assert!(view.read_with(&rig.cx, |v, cx| !v.is_current(cx) && !v.can_run(cx)), "trusted, but not its project");
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.ask(Command::CleanInstall, &root, window, cx)));
    rig.cx.run_until_parked();
    assert_eq!((prompt(&rig), launches(&rig)), (None, 0));
}

#[gpui_kit::test]
fn the_action_again_brings_the_same_tab_forward(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let first = open_tab(&mut rig);
    let second = open_tab(&mut rig);
    assert_eq!(first.entity_id(), second.entity_id());
    let tabs =
        rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).view_tabs().iter().filter(|t| t.key == KEY).count());
    assert_eq!(tabs, 1);
}
