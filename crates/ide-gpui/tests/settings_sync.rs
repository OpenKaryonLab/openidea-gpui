//! Settings › Settings Sync › Sync automatically: a sync that needs the user's answer says so.

mod common;

use common::rig_prepared;
use gpui_kit::{AppContext as _, Modifiers, TestAppContext, VisualTestContext, point, px};
use ide_gpui::backend::Backend;
use ide_gpui::settings::{Draft, PageScope};
use std::path::Path;
use std::time::Duration;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.test", "-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[gpui_kit::test]
fn an_automatic_sync_that_needs_a_choice_tells_the_user(cx: &mut TestAppContext) {
    let origin = tempfile::tempdir().unwrap();
    let remote = origin.path().join("settings.git");
    let work = origin.path().join("work");
    git(origin.path(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    git(origin.path(), &["clone", "-q", remote.to_str().unwrap(), work.to_str().unwrap()]);
    std::fs::write(work.join("editor.json"), "{\n  \"fontSize\": 21\n}\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-qm", "settings"]);
    git(&work, &["push", "-q", "origin", "HEAD:main"]);
    let settings = format!("[settingsSync]\nrepository = {:?}\n", remote.to_str().unwrap());
    let mut rig = rig_prepared(cx, &[], false, |project| {
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("settings.toml"), &settings).unwrap();
    });

    // The startup sync finds settings this computer never synced with.
    rig.cx.executor().advance_clock(Duration::from_secs(4));
    let ws = rig.ws.clone();
    let asked = |cx: &mut gpui_kit::VisualTestContext| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| {
            o.log()
                .iter()
                .filter(|e| e.text.contains("Settings Sync is paused"))
                .map(|e| e.actions.iter().map(|a| a.0).collect::<Vec<_>>())
                .collect::<Vec<_>>()
        })
    };
    rig.until("the sync question", |cx| !asked(cx).is_empty());
    assert_eq!(asked(&mut rig.cx), [["Open Settings"]]);
    let font_size = rig.cx.update(|_, cx| Backend::settings(cx).unwrap().editor.font_size);
    assert_ne!(font_size, 21.0, "nothing is applied before the user answers");
    assert_eq!(git(&remote, &["rev-list", "--count", "main"]).trim(), "1", "nothing is published");
}

fn shown(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    cx.debug_bounds(selector).is_some()
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    assert!(shown(cx, selector), "{selector} is on screen");
    let at = cx.debug_bounds(selector).unwrap().center();
    cx.simulate_click(at, Modifiers::default());
    cx.simulate_mouse_move(point(px(5.), px(5.)), None, Modifiers::default());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_question_after_a_sync_from_settings_is_told_again(cx: &mut TestAppContext) {
    let origin = tempfile::tempdir().unwrap();
    let remote = origin.path().join("settings.git");
    let work = origin.path().join("work");
    git(origin.path(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    git(origin.path(), &["clone", "-q", remote.to_str().unwrap(), work.to_str().unwrap()]);
    std::fs::write(work.join("editor.json"), "{\n  \"editor\": { \"fontSize\": 21 }\n}\n").unwrap();
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-qm", "settings"]);
    git(&work, &["push", "-q", "origin", "HEAD:main"]);
    let settings = format!("[settingsSync]\nrepository = {:?}\n", remote.to_str().unwrap());
    let mut rig = rig_prepared(cx, &[], false, |project| {
        let config = project.parent().unwrap().join("config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("settings.toml"), &settings).unwrap();
    });
    let ws = rig.ws.clone();
    let asked = move |cx: &mut VisualTestContext| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.log().iter().filter(|e| e.text.contains("Settings Sync is paused")).count())
    };
    let font_size = |cx: &mut VisualTestContext| cx.update(|_, cx| Backend::settings(cx).unwrap().editor.font_size);
    rig.cx.executor().advance_clock(Duration::from_secs(4));
    rig.until("the first question", |cx| asked(cx) == 1);

    // The user answers in Settings › Settings Sync.
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let page = backend.clone();
    rig.cx.update(|window, cx| ide_gpui::settings::open(page, Some("tools.settingsSync"), window, cx));
    let view = rig.cx.update(|_, cx| ide_gpui::settings::dialog_view(cx)).expect("Settings");
    view.update_in(&mut rig.cx, |v, window, cx| v.search("sync now", window, cx));
    rig.until("Sync Now", |cx| shown(cx, "settings-sync-now"));
    click(&mut rig.cx, "settings-sync-now");
    rig.until("the choice", |cx| shown(cx, "settings-sync-merge"));
    click(&mut rig.cx, "settings-sync-merge");
    rig.until("the merge", |cx| font_size(cx) == 21.0 && shown(cx, "settings-sync-now"));

    // Both computers change the font size: the next automatic sync needs a choice again.
    git(&work, &["pull", "-q", "--ff-only", "origin", "main"]);
    std::fs::write(work.join("editor.json"), "{\n  \"editor\": { \"fontSize\": 30 }\n}\n").unwrap();
    git(&work, &["commit", "-qam", "elsewhere"]);
    git(&work, &["push", "-q", "origin", "HEAD:main"]);
    let draft = rig.cx.update(|_, cx| cx.new(|_| Draft::new(backend)));
    rig.cx.update(|_, cx| draft.update(cx, |d, cx| d.set("editor.fontSize", 25.into(), PageScope::Global, cx)));
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
    // The settings watcher (once a second, real time) reports the write too, and that starts the delay again,
    // also while the sync the write started runs: keep the test clock moving until the question comes.
    rig.until("the second question", |cx| {
        cx.executor().advance_clock(Duration::from_secs(1));
        asked(cx) == 2
    });
    assert_eq!(font_size(&mut rig.cx), 25.0, "nothing is applied before the user answers");
}
