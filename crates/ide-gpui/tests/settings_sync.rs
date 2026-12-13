//! Settings › Settings Sync › Sync automatically: a sync that needs the user's answer says so.

mod common;

use common::rig_prepared;
use gpui_kit::TestAppContext;
use ide_gpui::backend::Backend;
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
