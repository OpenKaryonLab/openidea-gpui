//! A Gradle project on a Mac without a system JDK: the app's JDK folder is scanned, a Gradle/Java mismatch offers
//! the JDK the project's Gradle runs on, and the gutter test run gets that JDK as JAVA_HOME.

mod common;

use common::{Rig, rig_fake_with};
use gpui_kit::TestAppContext;
use ide_core::IdeEvent;
use ide_core::event::NotifyLevel;
use ide_gpui::backend::Backend;
use ide_gpui::targets::{Kind, Target};
use ide_host::ops;
use ide_run::OutputChunk;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn fake_jdk(dir: &Path, major: u32) {
    let home = dir.join(format!("jdk-{major}"));
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(home.join("release"), format!("JAVA_VERSION=\"{major}.0.1\"\n")).unwrap();
    let java = home.join(format!("bin/java{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&java, format!("#!/bin/sh\necho 'openjdk version \"{major}.0.1\"' >&2\n")).unwrap();
    common::make_executable(&java);
}

fn gradle_project(project: &Path) {
    let wrapper = project.join("gradle/wrapper");
    std::fs::create_dir_all(&wrapper).unwrap();
    std::fs::write(project.join("settings.gradle.kts"), "").unwrap();
    std::fs::write(project.join("build.gradle.kts"), "").unwrap();
    std::fs::write(wrapper.join("gradle-wrapper.jar"), "").unwrap();
    std::fs::write(
        wrapper.join("gradle-wrapper.properties"),
        "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.10-bin.zip\n",
    )
    .unwrap();
    let script = project.join("gradlew");
    std::fs::write(&script, "#!/bin/sh\necho \"JAVA_HOME=$JAVA_HOME\"\n").unwrap();
    common::make_executable(&script);
    std::fs::write(project.join("gradlew.bat"), "@echo off\r\necho JAVA_HOME=%JAVA_HOME%\r\n").unwrap();
}

/// The tests are about a machine without a system JDK. On Windows the scan looks at `JAVA_HOME`, the `java` on
/// `PATH` and the vendor folders below `ProgramFiles`, `ProgramW6432` and `LOCALAPPDATA`; the first scan of
/// the process runs after this, so a runner's own JDKs are not seen. Elsewhere CI hides the folders.
fn without_system_jdks() {
    #[cfg(windows)]
    {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let kept = std::env::split_paths(&path).filter(|d| !d.join("java.exe").is_file());
            let empty = std::env::temp_dir().join("no-system-jdks");
            // SAFETY: the first thing each test does, and `call_once` holds the others until it is through.
            unsafe {
                std::env::remove_var("JAVA_HOME");
                std::env::set_var("PATH", std::env::join_paths(kept).unwrap());
                for var in ["ProgramFiles", "ProgramW6432", "LOCALAPPDATA"] {
                    std::env::set_var(var, &empty);
                }
            }
        });
    }
}

fn balloons(rig: &Rig) -> Vec<(String, Vec<&'static str>)> {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    overlay.read_with(&rig.cx, |o, _| {
        o.balloons().iter().map(|e| (e.text.clone(), e.actions.iter().map(|a| a.0).collect())).collect()
    })
}

#[gpui_kit::test]
fn the_app_jdk_folder_is_scanned_and_a_mismatch_offers_the_jdk_gradle_runs_on(cx: &mut TestAppContext) {
    without_system_jdks();
    let mut rig = rig_fake_with(cx, &[], gradle_project).0;
    let data = rig.cx.update(|_, cx| Backend::data_dir(cx));
    fake_jdk(&ide_tools::jdk::jdks_dir(&data), 11);
    let found = ide_sdk::java::rescan_jdks()
        .iter()
        .any(|j| j.major == 11 && j.home.starts_with(dunce::canonicalize(&data).unwrap()));
    assert!(found, "the folder Download JDK writes to is not a JDK root");

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    backend.emit(IdeEvent::Notify {
        level: NotifyLevel::Error,
        title: "jdtls".into(),
        body: Some("Can't use Java 25.0.5.1 and Gradle 8.10 to import Gradle project gshop".into()),
    });
    let ws = rig.ws.clone();
    rig.until("the balloon", |cx| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|e| e.actions.iter().any(|a| a.0 == "Download JDK")))
    });
    let shown = balloons(&rig);
    assert!(shown[0].0.contains("Gradle runs on JDK 21"), "{shown:?}");

    rig.cx.executor().advance_clock(std::time::Duration::from_secs(60));
    rig.cx.run_until_parked();
    assert_eq!(balloons(&rig).len(), 1, "an offer waits for the user");
}

#[gpui_kit::test]
fn a_gutter_gradle_test_runs_on_the_jdk_gradle_supports(cx: &mut TestAppContext) {
    without_system_jdks();
    let mut rig = rig_fake_with(cx, &[("src/MoneyTest.kt", b"")], gradle_project).0;
    let data = rig.cx.update(|_, cx| Backend::data_dir(cx));
    fake_jdk(&ide_tools::jdk::jdks_dir(&data), 21);
    ide_sdk::java::rescan_jdks();
    let project = rig.project();
    let target = Target { row: 0, kind: Kind::Test, name: "t".into(), path: vec!["MoneyTest".into(), "t".into()] };
    let config = ide_gpui::targets::config(&target, &project.join("src/MoneyTest.kt"), "src/MoneyTest.kt").unwrap();
    assert_eq!(config.kind, "gradle");

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let out = Arc::new(Mutex::new(String::new()));
    let sink = out.clone();
    rig.cx.update(|_, cx| {
        let task = backend.call_trusted(cx, move |host, w| async move {
            let channel = ops::Channel::new(move |chunk: OutputChunk| {
                if let OutputChunk::Stdout { text } | OutputChunk::Stderr { text } = chunk {
                    sink.lock().unwrap().push_str(&text);
                }
            });
            ops::run::run_start(&host, &w, config, channel, None).await
        });
        cx.spawn(async move |_| {
            task.await.unwrap();
        })
        .detach();
    });
    rig.until("the run output", |_| out.lock().unwrap().contains('\n'));
    let expected = dunce::canonicalize(&data).unwrap().join("tools").join("jdks").join("jdk-21");
    let text = out.lock().unwrap().clone();
    assert!(text.contains(&format!("JAVA_HOME={}", expected.display())), "{text:?} vs {}", expected.display());
}

#[gpui_kit::test]
fn a_toolchain_the_build_asks_for_is_offered_and_gradle_sees_the_app_jdks(cx: &mut TestAppContext) {
    without_system_jdks();
    let mut rig = rig_fake_with(cx, &[], |project| {
        gradle_project(project);
        let plugins = project.join("build-logic/src/main/kotlin");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("kotlin-conventions.gradle.kts"), "kotlin { jvmToolchain(17) }").unwrap();
    })
    .0;
    let data = rig.cx.update(|_, cx| Backend::data_dir(cx));
    fake_jdk(&ide_tools::jdk::jdks_dir(&data), 8);
    ide_sdk::java::rescan_jdks();

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    backend.emit(IdeEvent::Notify {
        level: NotifyLevel::Error,
        title: "Gradle".into(),
        body: Some("The supplied phased action failed with an exception.".into()),
    });
    let ws = rig.ws.clone();
    rig.until("the balloon", |cx| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|e| e.actions.iter().any(|a| a.0 == "Download JDK")))
    });

    let shown = balloons(&rig);
    assert!(shown[0].0.contains("needs JDK 17"), "{shown:?}");
    let needed = Arc::new(Mutex::new(None));
    let slot = needed.clone();
    let task = rig
        .cx
        .update(|_, cx| backend.call(cx, |host, w| async move { ops::tools::gradle_jdk_needed(&host, &w).await }));
    rig.cx.spawn(async move |_| *slot.lock().unwrap() = Some(task.await.unwrap())).detach();
    rig.until("the version", |_| needed.lock().unwrap().is_some());
    assert_eq!(*needed.lock().unwrap(), Some(Some(17)));

    let project = rig.project();
    let target = Target { row: 0, kind: Kind::Test, name: "t".into(), path: vec!["MoneyTest".into(), "t".into()] };
    let mut config = ide_gpui::targets::config(&target, &project.join("src/MoneyTest.kt"), "src/MoneyTest.kt").unwrap();
    ide_sdk::apply::apply_to_run_configs_in(std::slice::from_mut(&mut config), &project, None, &Default::default());
    let jdk = dunce::canonicalize(&data).unwrap().join("tools").join("jdks").join("jdk-8");
    assert!(config.args.iter().any(|a| a.starts_with("-Porg.gradle.java.installations.fromEnv=")), "{:?}", config.args);
    assert_eq!(config.env.get("OPENIDEA_JDK_8").map(String::as_str), jdk.to_str(), "{:?}", config.env);
}

#[gpui_kit::test]
fn the_start_balloon_of_a_failed_gradle_sync_offers_the_toolchain_jdk(cx: &mut TestAppContext) {
    without_system_jdks();
    let mut rig = rig_fake_with(cx, &[], |project| {
        gradle_project(project);
        let plugins = project.join("build-logic/src/main/kotlin");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("kotlin-conventions.gradle.kts"), "kotlin { jvmToolchain(17) }").unwrap();
    })
    .0;
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    backend.emit(IdeEvent::Notify {
        level: NotifyLevel::Error,
        title: "Gradle project sync failed".into(),
        body: Some(
            "Gradle could not sync gshop.\nCause: No locally installed toolchains match and toolchain download repositories have not been configured."
                .into(),
        ),
    });
    let ws = rig.ws.clone();
    rig.until("the balloon", |cx| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|e| e.actions.iter().any(|a| a.0 == "Download JDK")))
    });
    let shown = balloons(&rig);
    assert!(shown[0].0.contains("This build needs JDK 17"), "{shown:?}");
}

#[gpui_kit::test]
fn a_gutter_run_in_a_module_uses_the_wrapper_of_the_build(cx: &mut TestAppContext) {
    without_system_jdks();
    let mut rig = rig_fake_with(cx, &[("feature/billing/src/test/kotlin/MoneyTest.kt", b"")], gradle_project).0;
    let data = rig.cx.update(|_, cx| Backend::data_dir(cx));
    fake_jdk(&ide_tools::jdk::jdks_dir(&data), 11);
    ide_sdk::java::rescan_jdks();
    let project = rig.project();
    std::fs::write(project.join("feature/billing/build.gradle.kts"), "").unwrap();
    let rel = "feature/billing/src/test/kotlin/MoneyTest.kt";
    let found = ide_gpui::targets::find(rel, "class MoneyTest {\n  @Test fun adds() {}\n}\n");
    let test = found.iter().find(|t| t.kind == Kind::Test).unwrap();
    let config = ide_gpui::targets::config(test, &project.join(rel), rel).unwrap();

    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let out = Arc::new(Mutex::new(String::new()));
    let sink = out.clone();
    let failed = Arc::new(Mutex::new(None));
    let error = failed.clone();
    rig.cx.update(|_, cx| {
        let task = backend.call_trusted(cx, move |host, w| async move {
            let channel = ops::Channel::new(move |chunk: OutputChunk| {
                if let OutputChunk::Stdout { text } | OutputChunk::Stderr { text } = chunk {
                    sink.lock().unwrap().push_str(&text);
                }
            });
            ops::run::run_start(&host, &w, config, channel, None).await
        });
        cx.spawn(async move |_| {
            if let Err(e) = task.await {
                *error.lock().unwrap() = Some(e.message);
            }
        })
        .detach();
    });
    rig.until("the run output", |_| out.lock().unwrap().contains('\n') || failed.lock().unwrap().is_some());
    assert_eq!(*failed.lock().unwrap(), None);
    assert!(out.lock().unwrap().contains("JAVA_HOME="), "{:?}", out.lock().unwrap());
}

#[gpui_kit::test]
fn a_missing_toolchain_jdk_is_offered_at_the_project_open_without_any_server_error(cx: &mut TestAppContext) {
    without_system_jdks();
    let mut rig = rig_fake_with(cx, &[], |project| {
        gradle_project(project);
        let plugins = project.join("build-logic/src/main/kotlin");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(plugins.join("kotlin-conventions.gradle.kts"), "kotlin { jvmToolchain(17) }").unwrap();
    })
    .0;
    let ws = rig.ws.clone();
    rig.until("the balloon", |cx| {
        let overlay = ws.read_with(cx, |w, _| w.overlay().clone());
        overlay.read_with(cx, |o, _| o.balloons().iter().any(|e| e.actions.iter().any(|a| a.0 == "Download JDK")))
    });
    let shown = balloons(&rig);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(shown[0].0.contains("This build needs JDK 17"), "{shown:?}");
}
