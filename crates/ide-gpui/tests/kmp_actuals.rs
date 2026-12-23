//! Code › Generate Missing Actuals… on a module with a JVM actual and no native one: only the native source set is
//! offered, Enter writes the stub, and a second run finds nothing to add. An actual in `nativeMain` serves
//! `iosArm64Main`.

mod common;

use common::{Rig, rig_fake_with, rig_with};
use gpui_kit::component::input::Position;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;
use ide_gpui::kmpactuals::GenerateMissingActuals;
use std::path::Path;
use std::time::{Duration, Instant};

const EXPECT: &str = "package a\n\nexpect fun platform(): String\n";
const JVM: &str = "package a\n\nactual fun platform(): String = \"JVM\"\n";
const OTHER: &str = "package a\n\nval ios = 1\n";

fn wait_for(rig: &mut Rig, what: &str, done: impl Fn(&mut Rig) -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !done(rig) {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        rig.cx.executor().advance_clock(Duration::from_millis(100));
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn open(rig: &mut Rig, file: &Path) -> Entity<DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let (ws, f) = (rig.ws.clone(), file.to_path_buf());
    wait_for(rig, "the editor", |r| {
        ws.read_with(&r.cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f))
    });
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn said(rig: &Rig, needle: &str) -> bool {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text.contains(needle)))
}

fn generate(rig: &mut Rig, view: &Entity<DocView>) {
    generate_at(rig, view, 2);
}

fn generate_at(rig: &mut Rig, view: &Entity<DocView>, row: u32) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(row, 0), window, cx);
        s.focus(window, cx);
    });
    rig.cx.dispatch_action(GenerateMissingActuals);
    rig.cx.run_until_parked();
}

fn module(files: &[(&str, &str)]) -> Vec<(String, Vec<u8>)> {
    files.iter().map(|(p, t)| (format!("shared/src/{p}"), t.as_bytes().to_vec())).collect()
}

fn start(cx: &mut TestAppContext, files: &[(&str, &str)]) -> (Rig, Entity<DocView>) {
    let owned = module(files);
    let refs: Vec<(&str, &[u8])> = owned.iter().map(|(p, t)| (p.as_str(), t.as_slice())).collect();
    let mut rig = rig_with(cx, &refs);
    let file = dunce::canonicalize(rig.project()).unwrap().join("shared/src/commonMain/kotlin/a/Platform.kt");
    let view = open(&mut rig, &file);
    (rig, view)
}

#[gpui_kit::test]
fn only_the_missing_target_is_offered_and_the_stub_is_written_once(cx: &mut TestAppContext) {
    let (mut rig, view) = start(
        cx,
        &[
            ("commonMain/kotlin/a/Platform.kt", EXPECT),
            ("jvmMain/kotlin/a/Platform.jvm.kt", JVM),
            ("iosArm64Main/kotlin/a/Other.kt", OTHER),
        ],
    );
    generate(&mut rig, &view);
    wait_for(&mut rig, "the preview", |r| r.cx.debug_bounds("edit-preview").is_some());
    assert!(rig.cx.debug_bounds("edit-preview-row-0").is_some());
    assert!(rig.cx.debug_bounds("edit-preview-row-1").is_none(), "only the target without an actual");
    rig.cx.simulate_keystrokes("enter");
    let ios = dunce::canonicalize(rig.project()).unwrap().join("shared/src/iosArm64Main/kotlin/a/Platform.iosArm64.kt");
    wait_for(&mut rig, "the dialog to close", |r| r.cx.debug_bounds("edit-preview").is_none());
    assert!(ios.exists());
    // A new file gets the system's line ending, CRLF on Windows.
    assert_eq!(
        std::fs::read_to_string(&ios).unwrap().replace("\r\n", "\n"),
        "package a\n\nactual fun platform(): String = TODO(\"Not yet implemented\")\n"
    );
    let jvm = dunce::canonicalize(rig.project()).unwrap().join("shared/src/jvmMain/kotlin/a/Platform.jvm.kt");
    assert_eq!(std::fs::read_to_string(jvm).unwrap(), JVM);

    generate(&mut rig, &view);
    wait_for(&mut rig, "the answer", |r| said(r, "lacks an actual for 'platform'"));
    assert!(rig.cx.debug_bounds("edit-preview").is_none(), "a second run offers nothing");
}

#[gpui_kit::test]
fn an_actual_in_a_shared_set_suppresses_the_stubs_below_it(cx: &mut TestAppContext) {
    let (mut rig, view) = start(
        cx,
        &[
            ("commonMain/kotlin/a/Platform.kt", EXPECT),
            ("jvmMain/kotlin/a/Platform.jvm.kt", JVM),
            ("nativeMain/kotlin/a/Platform.native.kt", "package a\n\nactual fun platform(): String = \"native\"\n"),
            ("iosArm64Main/kotlin/a/Other.kt", OTHER),
        ],
    );
    generate(&mut rig, &view);
    wait_for(&mut rig, "the answer", |r| said(r, "lacks an actual for 'platform'"));
    assert!(rig.cx.debug_bounds("edit-preview").is_none());
}

#[gpui_kit::test]
fn one_undo_in_the_expect_editor_takes_back_a_new_and_an_extended_file(cx: &mut TestAppContext) {
    const IOS: &str = "package a\n\nval ios = 1\n";
    let (mut rig, view) = start(
        cx,
        &[
            ("commonMain/kotlin/a/Platform.kt", EXPECT),
            ("jvmMain/kotlin/a/Platform.jvm.kt", JVM),
            ("iosArm64Main/kotlin/a/Platform.kt", IOS),
            ("iosX64Main/kotlin/a/Other.kt", OTHER),
        ],
    );
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    // Text typed before stays undoable after Generate.
    let typed = format!("// t\n{EXPECT}");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.insert("// t\n".to_owned(), window, cx);
    });
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), typed);
    generate_at(&mut rig, &view, 3);
    wait_for(&mut rig, "the preview", |r| r.cx.debug_bounds("edit-preview-row-1").is_some());
    rig.cx.simulate_keystrokes("enter");
    let root = dunce::canonicalize(rig.project()).unwrap().join("shared/src");
    let (extended, created) =
        (root.join("iosArm64Main/kotlin/a/Platform.kt"), root.join("iosX64Main/kotlin/a/Platform.iosX64.kt"));
    wait_for(&mut rig, "both files", |_| created.exists());
    let stub = "actual fun platform(): String = TODO(\"Not yet implemented\")\n";
    assert_eq!(std::fs::read_to_string(&extended).unwrap(), format!("{IOS}\n{stub}"));
    wait_for(&mut rig, "the closed dialog and the refactoring", |r| {
        r.cx.debug_bounds("edit-preview").is_none() && view.read_with(&r.cx, |v, _| v.refactoring())
    });

    let undo = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };
    rig.cx.simulate_keystrokes(undo);
    wait_for(&mut rig, "the undo", |_| !created.exists());
    wait_for(&mut rig, "the host undo to finish", |r| view.read_with(&r.cx, |v, _| !v.refactoring()));
    assert_eq!(std::fs::read_to_string(&extended).unwrap(), IOS);
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), typed, "the typing is kept");
    rig.cx.simulate_keystrokes(undo);
    wait_for(&mut rig, "the typing undone", |r| view.read_with(&r.cx, |v, cx| v.text(cx)) == EXPECT);
}

/// The Gradle sync of the project as it would be cached: `:shared` with a JVM and a `desktop` target.
fn cache_model(rig: &mut Rig) {
    let root = dunce::canonicalize(rig.project()).unwrap();
    let src = |set: &str| root.join("shared/src").join(set).join("kotlin").to_string_lossy().into_owned();
    let set = |name: &str, on: &[&str]| serde_json::json!({"name": name, "src": [src(name)], "dependsOn": on});
    let cache = serde_json::json!({
        "hash": "", "at_ms": 1.0, "error": null, "tasks": [], "resources": true,
        "projects": [
            {"path": ":", "dir": root},
            {"path": ":shared", "dir": root.join("shared"), "kotlin": {
                "sets": [set("commonMain", &[]), set("jvmMain", &["commonMain"]), set("desktopMain", &["commonMain"])],
                "targets": [
                    {"name": "metadata", "platform": "common", "sets": ["commonMain"]},
                    {"name": "jvm", "platform": "jvm", "sets": ["jvmMain", "commonMain"]},
                    {"name": "desktop", "platform": "jvm", "sets": ["desktopMain", "commonMain"]},
                ],
            }},
        ],
    });
    let (host, window) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    let dir = host.project(&window).unwrap().build_cache_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("gradle.json"), cache.to_string()).unwrap();
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.reload(cx)));
    rig.until("the Kotlin model", |cx| run.read_with(cx, |r, _| !r.kotlin().is_empty()));
}

#[gpui_kit::test]
fn the_gradle_model_offers_a_target_that_has_no_folder_yet(cx: &mut TestAppContext) {
    let layout = |project: &Path| {
        let write = |name: &str, text: &str| {
            let file = project.join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        };
        write("settings.gradle.kts", "rootProject.name = \"kn\"\ninclude(\":shared\")\n");
        write("build.gradle.kts", "");
        write("shared/build.gradle.kts", "");
        write("shared/src/commonMain/kotlin/a/Platform.kt", EXPECT);
        write("shared/src/jvmMain/kotlin/a/Platform.jvm.kt", JVM);
    };
    let mut rig = rig_fake_with(cx, &[], layout).0;
    cache_model(&mut rig);
    let file = dunce::canonicalize(rig.project()).unwrap().join("shared/src/commonMain/kotlin/a/Platform.kt");
    let view = open(&mut rig, &file);
    generate(&mut rig, &view);
    wait_for(&mut rig, "the preview", |r| r.cx.debug_bounds("edit-preview-row-0").is_some());
    assert!(rig.cx.debug_bounds("edit-preview-row-1").is_none(), "only desktopMain, which has no folder");
    rig.cx.simulate_keystrokes("enter");
    let desktop = file.ancestors().nth(4).unwrap().join("desktopMain/kotlin/a/Platform.desktop.kt");
    wait_for(&mut rig, "the new file", |_| desktop.exists());
}
