//! A Kotlin `main` in a multiplatform module with a JVM and a native target: the gutter menu lists the native
//! executables of this computer (one Gradle task each) next to the JVM run, and explains what cannot run.
#![cfg(unix)]

mod common;

use common::{Rig, rig_fake_with};
use gpui_kit::{Modifiers, MouseButton, TestAppContext, point, px};
use ide_gpui::kotlinnative::host;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const MAIN: &str = "app/src/commonMain/kotlin/Main.kt";
const NATIVE: &str = "app/src/nativeMain/kotlin/Native.kt";
const JVM: &str = "app/src/jvmMain/kotlin/Jvm.kt";

fn layout(project: &Path) {
    let write = |name: &str, text: &str| {
        let file = project.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write("settings.gradle.kts", "rootProject.name = \"kn\"\ninclude(\":app\")\n");
    write("build.gradle.kts", "");
    write("app/build.gradle.kts", "");
    write("gradle/wrapper/gradle-wrapper.jar", "");
    write(
        "gradle/wrapper/gradle-wrapper.properties",
        "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.10-bin.zip\n",
    );
    write("gradlew", "#!/bin/sh\necho \"GRADLEW $*\"\necho \"$*\" >> \"$(dirname \"$0\")/args.log\"\n");
    std::fs::set_permissions(project.join("gradlew"), std::fs::Permissions::from_mode(0o755)).unwrap();
    write(MAIN, "fun main() {\n}\n");
    write(NATIVE, "fun main() {\n}\n");
    write(JVM, "fun main() {\n}\n");
}

/// `macos_arm64` as in Gradle task names: `MacosArm64`.
fn suffix(konan: &str) -> String {
    konan
        .split('_')
        .map(|s| s.chars().take(1).flat_map(char::to_uppercase).chain(s.chars().skip(1)).collect::<String>())
        .collect()
}

fn other_host() -> &'static str {
    if host() == "macos_arm64" { "macos_x64" } else { "macos_arm64" }
}

fn binary(konan: &str, kind: &str) -> serde_json::Value {
    json!({
        "name": format!("{}Executable", kind.to_lowercase()),
        "buildType": kind,
        "compilation": "main",
        "task": format!("run{}Executable{}", suffix_kind(kind), suffix(konan)),
    })
}

fn suffix_kind(kind: &str) -> String {
    suffix(&kind.to_lowercase())
}

/// The Gradle sync of the project as it would be cached: `:app` has the JVM target and the given native ones.
fn cache_sync(rig: &mut Rig, native: Vec<serde_json::Value>, jvm: bool) {
    let root = dunce::canonicalize(rig.project()).unwrap();
    let src = |set: &str| root.join("app/src").join(set).join("kotlin").to_string_lossy().into_owned();
    let mut targets = native;
    if jvm {
        let sets = ["commonMain", "jvmMain"];
        targets.push(json!({
            "name": "jvm", "platform": "jvm", "sets": sets, "compilations": [{"name": "main", "sets": sets}],
        }));
    }
    let sets =
        ["commonMain", "nativeMain", "jvmMain"].map(|set| json!({"name": set, "src": [src(set)], "dependsOn": []}));
    let cache = json!({
        "hash": "", "at_ms": 1.0, "error": null, "tasks": [], "resources": true, "kotlin": true,
        "projects": [
            {"path": ":", "dir": root},
            {"path": ":app", "dir": root.join("app"), "kotlin": {
                "sets": sets,
                "targets": targets,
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

fn native_target(konan: &str) -> serde_json::Value {
    let sets = ["commonMain", "nativeMain"];
    json!({
        "name": konan, "platform": "native", "konan": konan, "sets": sets,
        "compilations": [{"name": "main", "sets": sets}],
        "binaries": [binary(konan, "DEBUG"), binary(konan, "RELEASE")],
    })
}

fn open_menu(rig: &mut Rig) {
    open_menu_of(rig, MAIN);
}

fn open_menu_of(rig: &mut Rig, rel: &str) {
    let file = rig.project().join(rel);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let executor = rig.cx.executor();
    rig.until("the run targets", |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        view.read_with(cx, |v, _| v.decor.marks.nth(0, 0).is_some())
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (rb, icons) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::Icons).unwrap();
        (s.row_bounds(0).unwrap(), x + width)
    });
    rig.cx.simulate_mouse_down(
        point(icons - px(6.), rb.origin.y + rb.size.height / 2.),
        MouseButton::Left,
        Modifiers::none(),
    );
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_some()));
    rig.cx.run_until_parked();
}

fn fake_jdk(rig: &mut Rig) {
    let data = rig.cx.update(|_, cx| ide_gpui::backend::Backend::data_dir(cx));
    let home = ide_tools::jdk::jdks_dir(&data).join("jdk-21");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(home.join("release"), "JAVA_VERSION=\"21.0.1\"\n").unwrap();
    std::fs::write(home.join("bin/java"), "#!/bin/sh\necho 'openjdk version \"21.0.1\"' >&2\n").unwrap();
    std::fs::set_permissions(home.join("bin/java"), std::fs::Permissions::from_mode(0o755)).unwrap();
    ide_sdk::java::rescan_jdks();
}

fn click(rig: &mut Rig, selector: &'static str) {
    let bounds = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
    rig.cx.simulate_click(bounds.center(), Modifiers::none());
}

#[gpui_kit::test]
fn the_gutter_runs_the_chosen_native_binary_through_gradle_and_rerun_keeps_it(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], layout).0;
    fake_jdk(&mut rig);
    cache_sync(&mut rig, vec![native_target(host()), native_target(other_host())], true);
    open_menu(&mut rig);

    let release = format!("run-native-kotlin-native:::app:runReleaseExecutable{}", suffix(host()));
    let debug = format!("run-native-kotlin-native:::app:runDebugExecutable{}", suffix(host()));
    for id in [release.as_str(), debug.as_str(), "run-item", "run-blocked-0", "run-blocked-1"] {
        let id: &'static str = Box::leak(id.to_owned().into_boxed_str());
        assert!(rig.cx.debug_bounds(id).is_some(), "{id}");
    }
    assert!(rig.cx.debug_bounds("run-blocked-2").is_none());
    click(&mut rig, Box::leak(release.into_boxed_str()));

    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let task = format!(":app:runReleaseExecutable{}", suffix(host()));
    let r = run.clone();
    rig.until("the run", |cx| {
        r.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("GRADLEW")))
    });
    let text = run.read_with(&rig.cx, |r, cx| r.view(0).unwrap().read(cx).text());
    assert!(text.contains("GRADLEW ") && text.contains(&task), "{text}");
    rig.until("the exit", |cx| run.read_with(cx, |r, _| r.exit_code(0) == Some(Some(0))));

    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    click(&mut rig, "run-rerun");
    let log = rig.project().join("args.log");
    let lines =
        |log: &Path| std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_owned).collect::<Vec<_>>();
    rig.until("the second launch", |_| lines(&log).len() >= 2);
    let logged = lines(&log);
    assert!(logged[0].ends_with(&task) && logged[0] == logged[1], "{logged:?}");
}

#[gpui_kit::test]
fn run_context_with_several_choices_asks_in_a_list_the_keyboard_answers(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], layout).0;
    fake_jdk(&mut rig);
    cache_sync(&mut rig, vec![native_target(host())], true);
    let file = rig.project().join(MAIN);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.dispatch_action(ide_gpui::menus::RunContext);
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.until("the list", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    rig.cx.simulate_keystrokes("enter");
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the launch", |cx| run.read_with(cx, |r, _| r.launches() >= 1));
}

#[gpui_kit::test]
fn a_native_main_and_a_jvm_main_of_one_module_run_their_own_way(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], layout).0;
    cache_sync(&mut rig, vec![native_target(host())], true);
    open_menu_of(&mut rig, NATIVE);
    let native = format!("run-native-kotlin-native:::app:runReleaseExecutable{}", suffix(host()));
    assert!(rig.cx.debug_bounds(Box::leak(native.into_boxed_str())).is_some());
    assert!(rig.cx.debug_bounds("run-item").is_none());
}

#[gpui_kit::test]
fn the_jvm_main_of_a_multiplatform_module_keeps_its_jvm_run(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], layout).0;
    cache_sync(&mut rig, vec![native_target(host())], true);
    open_menu_of(&mut rig, JVM);
    assert!(rig.cx.debug_bounds("run-item").is_some());
    assert!(rig.cx.debug_bounds("run-blocked-0").is_none());
}

#[gpui_kit::test]
fn a_binary_of_another_architecture_is_explained_and_no_jvm_run_is_offered(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], layout).0;
    cache_sync(&mut rig, vec![native_target(other_host())], false);
    open_menu(&mut rig);

    for id in ["run-item", "debug-item", "run-blocked-2"] {
        assert!(rig.cx.debug_bounds(id).is_none(), "{id}");
    }
    assert!(rig.cx.debug_bounds("run-blocked-0").is_some() && rig.cx.debug_bounds("run-blocked-1").is_some());
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    assert_eq!(run.read_with(&rig.cx, |r, _| r.launches()), 0);
}

#[gpui_kit::test]
fn debug_context_of_a_native_only_main_says_it_is_not_supported(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], layout).0;
    cache_sync(&mut rig, vec![native_target(host())], true);
    let file = rig.project().join(NATIVE);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.dispatch_action(ide_gpui::menus::DebugContext);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the message", |cx| {
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|b| b.text.contains("Debugging Kotlin/Native")))
    });
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    assert_eq!(run.read_with(&rig.cx, |r, _| r.launches()), 0);
}

#[gpui_kit::test]
fn the_project_tree_offers_the_native_executable_of_a_native_main_and_no_debug(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], layout).0;
    // The tree offers a native-only main one executable: with two it offers none.
    let mut target = native_target(host());
    target["binaries"] = json!([binary(host(), "RELEASE")]);
    cache_sync(&mut rig, vec![target], true);
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let files = [rig.project().join(NATIVE), dunce::canonicalize(rig.project()).unwrap().join(NATIVE)];
    rig.cx.update(|window, cx| {
        for file in &files {
            tree.update(cx, |t, cx| t.select_opened(file, window, cx));
        }
    });
    let row = {
        let mut found = None;
        rig.until("the file row", |cx| {
            cx.update(|window, _| window.refresh());
            found = tree.read_with(cx, |t, _| t.visible().iter().position(|n| n == "Native.kt"));
            found.is_some()
        });
        found.unwrap()
    };
    // The rows of the tree start at the root: the file's row is `row` or the one after it.
    for index in [row, row + 1] {
        let selector: &'static str = Box::leak(format!("tree-row-{index}").into_boxed_str());
        let Some(bounds) = rig.cx.debug_bounds(selector) else { continue };
        rig.cx.simulate_mouse_down(bounds.center(), MouseButton::Right, Modifiers::none());
        rig.cx.simulate_mouse_up(bounds.center(), MouseButton::Right, Modifiers::none());
        rig.cx.run_until_parked();
        if rig.cx.debug_bounds("tree-menu-14").is_some() {
            break;
        }
    }
    assert!(rig.cx.debug_bounds("tree-menu-14").is_some(), "Run");
    assert!(rig.cx.debug_bounds("tree-menu-15").is_none(), "Debug");
}

#[gpui_kit::test]
fn a_finished_gradle_sync_gives_the_run_list_the_native_executables(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], layout).0;
    fake_jdk(&mut rig);
    let root = dunce::canonicalize(rig.project()).unwrap();
    let src = |set: &str| root.join("app/src").join(set).join("kotlin").to_string_lossy().into_owned();
    let sets = ["commonMain", "nativeMain"];
    let app = json!({"path": ":app", "dir": root.join("app"), "kotlin": {
        "sets": [{"name": "nativeMain", "src": [src("nativeMain")], "dependsOn": []}],
        "targets": [{"name": "native", "platform": "native", "konan": host(), "sets": sets,
            "compilations": [{"name": "main", "sets": sets}], "binaries": [binary(host(), "DEBUG")]}],
    }});
    let lines = [json!({"path": ":", "dir": root}), app].map(|p| format!("@openidea-model\t{p}\n")).concat();
    std::fs::write(root.join("model.txt"), lines).unwrap();
    std::fs::write(
        root.join("gradlew"),
        "#!/bin/sh\ncase \"$*\" in *init-script*) cat \"$(dirname \"$0\")/model.txt\";; *) echo \"GRADLEW $*\";; esac\n",
    )
    .unwrap();
    let gradle = rig.ws.read_with(&rig.cx, |w, _| w.gradle().clone());
    rig.cx.update(|_, cx| gradle.update(cx, |g, cx| g.reload(None, cx)));
    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    rig.until("the Kotlin model of the sync", |cx| run.read_with(cx, |r, _| !r.kotlin().is_empty()));
}
