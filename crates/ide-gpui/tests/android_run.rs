//! The "Android App" run configuration with a fake adb and a fake Gradle wrapper: detected for an app module,
//! Run builds, installs and starts the app on the device Logcat watches, Stop force-stops it.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::run::Run;
use ide_gpui::workspace::ToolId;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};

/// The fake adb's folder (`tests/data/adb`), shared by the tests of this file: adb is found once per process.
fn fake() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap().keep();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/adb");
        for entry in std::fs::read_dir(&data).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
        }
        let adb = common::python_program(&dir.join("fake-adb"), &dir, "fake-adb");
        // SAFETY: set once, before any adb lookup, by the first test that gets here.
        unsafe { std::env::set_var("OPENIDEA_ADB", adb) };
        dir
    })
}

/// The fake adb as a program (see `common::python_program`).
fn adb() -> PathBuf {
    fake().join(if cfg!(windows) { "fake-adb.exe" } else { "fake-adb" })
}

fn lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for name in ["calls", "install.exit", "app-running", "forward-remove.delay"] {
        let _ = std::fs::remove_file(fake().join(name));
    }
    guard
}

/// A Gradle wrapper that logs its arguments and leaves the debug APK where the Android Gradle plugin does.
const GRADLEW: &[u8] = b"echo \"$*\" >> gradle-calls
mkdir -p app/build/outputs/apk/debug
echo apk > app/build/outputs/apk/debug/app-debug.apk
echo 'BUILD SUCCESSFUL in 1s'
";

fn project(cx: &mut TestAppContext) -> Rig {
    let mut rig = rig_with(
        cx,
        &[
            ("settings.gradle.kts", b"include(\":app\", \":lib\")\n"),
            ("gradlew", GRADLEW),
            (
                "app/build.gradle.kts",
                b"plugins { id(\"com.android.application\") }\nandroid {\n    namespace = \"com.example.app\"\n    defaultConfig { applicationId = \"com.example.app\" }\n}\n",
            ),
            ("lib/build.gradle.kts", b"plugins { id(\"com.android.library\") }\n"),
        ],
    );
    rig.trust();
    rig
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn detected(rig: &mut Rig) -> RunConfig {
    let run = run(rig);
    let r = run.clone();
    rig.until("the Android configuration", move |cx| {
        r.read_with(cx, |r, _| r.configs().iter().any(|c| c.kind == "android"))
    });
    let android: Vec<RunConfig> =
        run.read_with(&rig.cx, |r, _| r.configs().iter().filter(|c| c.kind == "android").cloned().collect());
    assert_eq!(android.len(), 1, "the app module only, not the library: {android:#?}");
    android[0].clone()
}

/// Opens Logcat, which watches the first online device of the fake (`0a1b2c3d`).
fn watch_phone(rig: &mut Rig) {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::Logcat, window, cx)));
    let logcat = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.logcat(window, cx)));
    rig.until("the phone", move |cx| logcat.read_with(cx, |l, _| l.serial() == Some("0a1b2c3d")));
    // The panel's own `adb logcat` starts in the background: let it, before a test reads the calls of a run.
    rig.until("its log", |_| calls().iter().any(|c| c.contains(" logcat ")));
}

fn text(rig: &Rig, run: &Entity<Run>) -> String {
    run.read_with(&rig.cx, |r, cx| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default())
}

fn wait_text(rig: &mut Rig, run: &Entity<Run>, needle: &str) {
    let r = run.clone();
    rig.until(needle, move |cx| r.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains(needle))));
}

fn wait_exit(rig: &mut Rig, run: &Entity<Run>) -> Option<i32> {
    let r = run.clone();
    rig.until("the exit", move |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
    run.read_with(&rig.cx, |r, _| r.exit_code(0).unwrap())
}

/// The force-stop adb gets from Stop: on Windows straight from the platform shell, elsewhere from `sh`.
fn force_stop(serial: &str) -> String {
    let package = if cfg!(windows) { "com.example.app" } else { "'com.example.app'" };
    format!("[{serial}] shell am force-stop {package}")
}

/// The calls to adb, without those of the title bar's device chooser, which lists the devices at any moment.
fn calls() -> Vec<String> {
    let calls = std::fs::read_to_string(fake().join("calls")).unwrap_or_default();
    let listing = |c: &str| c == "devices -l" || c.ends_with(" emu avd name");
    calls.lines().filter(|c| !listing(c)).map(str::to_owned).collect()
}

#[gpui_kit::test]
fn run_builds_installs_and_starts_the_app_on_the_watched_device_and_stop_force_stops_it(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = project(cx);
    let config = detected(&mut rig);
    assert_eq!((config.id.as_str(), config.name.as_str()), ("android::app", "app"));
    let params = &config.extras.params;
    assert_eq!(params.get("package").map(String::as_str), Some("com.example.app"));
    assert_eq!(params.get("module").map(String::as_str), Some(":app"));
    assert_eq!(params.get("wrapper").map(String::as_str), Some("true"));
    let adb = adb().display().to_string();
    let stop = config.extras.stop_command.clone().unwrap();
    if cfg!(windows) {
        // Windows stops the app with adb alone, in the platform shell.
        assert!(stop.contains(&adb) && stop.ends_with(" shell am force-stop com.example.app"), "{stop}");
    } else {
        assert!(
            stop.starts_with("'sh' '-c' ") && stop.ends_with(&format!("'android-stop' '{adb}' 'com.example.app'")),
            "{stop}"
        );
    }

    watch_phone(&mut rig);
    let _ = std::fs::remove_file(fake().join("calls"));
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    wait_text(&mut rig, &run, "Starting: Intent { cmp=com.example.app/.MainActivity }");
    let shown = text(&rig, &run);
    assert!(shown.contains("./gradlew :app:assembleDebug, adb install, start com.example.app"), "{shown}");
    assert!(shown.contains("BUILD SUCCESSFUL") && shown.contains("Success"), "{shown}");
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    assert_eq!(std::fs::read_to_string(root.join("gradle-calls")).unwrap(), ":app:assembleDebug\n");
    let rig_calls = calls();
    let apk = "app/build/outputs/apk/debug/app-debug.apk";
    assert_eq!(
        rig_calls[..3],
        [
            format!("[0a1b2c3d] install -r -t {apk}"),
            "[0a1b2c3d] shell cmd package resolve-activity --brief -c android.intent.category.LAUNCHER 'com.example.app'"
                .to_owned(),
            "[0a1b2c3d] shell am start -n 'com.example.app/.MainActivity'".to_owned(),
        ],
        "{rig_calls:#?}"
    );
    assert!(run.read_with(&rig.cx, |r, _| r.exit_code(0).is_none()), "the run lasts while the app does");

    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    assert_eq!(wait_exit(&mut rig, &run), Some(0));
    wait_text(&mut rig, &run, "com.example.app is no longer running");
    assert!(calls().contains(&force_stop("0a1b2c3d")), "{:#?}", calls());
}

#[gpui_kit::test]
fn a_failed_install_shows_what_adb_said(cx: &mut TestAppContext) {
    let _guard = lock();
    std::fs::copy(fake().join("install-failure.txt"), fake().join("install.exit")).unwrap();
    let mut rig = project(cx);
    let mut config = detected(&mut rig);
    config.env.insert("ANDROID_SERIAL".into(), "emulator-5554".into());
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    assert_eq!(wait_exit(&mut rig, &run), Some(1));
    let shown = text(&rig, &run);
    assert!(shown.contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE"), "{shown}");
    assert!(!calls().iter().any(|c| c.contains("am start")), "nothing is started: {:#?}", calls());
    assert!(calls().iter().all(|c| c.starts_with("[emulator-5554] ")), "the configured device: {:#?}", calls());
}

#[gpui_kit::test]
fn the_form_edits_the_variant_the_launch_and_the_device(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = project(cx);
    let config = detected(&mut rig);
    let kind = ide_gpui::runtypes::type_for("android").unwrap();
    let mut params = kind.form_params(&config).unwrap();
    params.insert("variant".into(), "freeRelease".into());
    params.insert("launch".into(), "activity".into());
    assert_eq!(kind.missing(&params).iter().map(|f| f.key).collect::<Vec<_>>(), ["activity"]);
    params.insert("activity".into(), ".SettingsActivity".into());
    params.insert("device".into(), "R58M42ABCDE".into());
    let edited = kind.apply(config, params);
    assert_eq!(
        edited.args[3..9],
        [
            "./gradlew",
            ":app:assembleFreeRelease",
            "app/build/outputs/apk/free/release",
            "com.example.app",
            "activity",
            ".SettingsActivity"
        ]
    );
    assert_eq!(edited.extras.params.get("device").map(String::as_str), Some("R58M42ABCDE"));
}

#[gpui_kit::test]
fn the_device_field_wins_over_the_watched_device(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = project(cx);
    let config = detected(&mut rig);
    watch_phone(&mut rig);
    let kind = ide_gpui::runtypes::type_for("android").unwrap();
    let mut params = kind.form_params(&config).unwrap();
    params.insert("device".into(), "emulator-5554".into());
    params.insert("launch".into(), "none".into());
    let config = kind.apply(config, params);
    let _ = std::fs::remove_file(fake().join("calls"));
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    assert_eq!(wait_exit(&mut rig, &run), Some(0), "installed, nothing started: {}", text(&rig, &run));
    assert_eq!(calls(), ["[emulator-5554] install -r -t app/build/outputs/apk/debug/app-debug.apk"]);
}

// Android Debug is not available on Windows (`runtypes::unavailable`): the script that keeps the
// forward takes the IDE for gone at once there.
#[cfg(unix)]
#[gpui_kit::test]
fn debug_starts_the_app_waiting_and_announces_its_forwarded_jdwp_port_until_it_ends(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = project(cx);
    let config = detected(&mut rig);
    assert!(ide_gpui::jvmagent::debuggable(&config));
    let mut launch = ide_gpui::jvmagent::launch(&config, None, None).unwrap();
    launch.env.insert("ANDROID_SERIAL".into(), "emulator-5554".into());
    let (tx, mut ports) = futures::channel::mpsc::unbounded();
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start_watched(launch, tx, None, cx)));
    let mut port = None;
    rig.until("the debug port", |_| {
        port = port.or_else(|| ports.try_recv().ok());
        port.is_some()
    });
    assert_eq!(port, Some(45123));
    let made = calls();
    let at = |call: &str| made.iter().position(|c| c == &format!("[emulator-5554] {call}"));
    let started = at("shell am start -D -n 'com.example.app/.MainActivity'").expect("am start -D");
    let forwarded = at("forward tcp:0 jdwp:4242").expect("the forward");
    assert!(started < forwarded, "{made:#?}");

    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(0, cx)));
    assert_eq!(wait_exit(&mut rig, &run), Some(0));
    let made = calls();
    assert!(made.contains(&force_stop("emulator-5554")), "{made:#?}");
    assert!(made.contains(&"[emulator-5554] forward --remove tcp:45123".to_owned()), "the forward goes: {made:#?}");
}

#[test]
fn an_app_that_is_only_installed_has_nothing_to_debug() {
    fake(); // adb is looked up once per process: the fake must be there first.
    let mut config = ide_gpui::android::run_config(
        Path::new("/p"),
        &ide_gpui::android::AppModule {
            dir: "/p/app".into(),
            path: ":app".into(),
            application_id: Some("com.example.app".into()),
            namespace: None,
            variant: None,
        },
    )
    .unwrap();
    assert!(ide_gpui::jvmagent::debuggable(&config));
    config.extras.params.insert("launch".into(), "none".into());
    assert!(!ide_gpui::jvmagent::debuggable(&config));
}

// Android Debug is not available on Windows (`runtypes::unavailable`): the script that keeps the
// forward takes the IDE for gone at once there.
#[cfg(unix)]
#[gpui_kit::test]
fn debug_attaches_the_java_debugger_to_the_forwarded_port(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = project(cx);
    let mut config = detected(&mut rig);
    config.extras.params.insert("device".into(), "emulator-5554".into());
    let (server, attached) = common::dap::java_adapter(false);
    config.extras.params.insert("testJavaDebugServer".into(), server.to_string());
    let debugger = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
    rig.until("a running Java debugger session", |cx| {
        debugger.read_with(cx, |d, _| {
            assert!(d.message().is_none(), "{:?}", d.message());
            assert!(d.missing().is_none(), "the recording adapter should not need a download");
            d.is_live() && d.active().is_some() && d.can_rerun()
        })
    });
    let attach = attached.try_recv().expect("the Java adapter received an attach request");
    assert_eq!(attach["hostName"], "127.0.0.1");
    assert_eq!(attach["port"], 45123);
    assert_eq!(attach["projectName"], "app");
    let made = calls();
    assert!(
        made.contains(&"[emulator-5554] shell am start -D -n 'com.example.app/.MainActivity'".to_owned()),
        "{made:#?}"
    );
    assert!(made.contains(&"[emulator-5554] forward tcp:0 jdwp:4242".to_owned()), "{made:#?}");
    // Debugger Stop must also retire the paired adb forward.
    let run = run(&rig);
    rig.cx.update(|_, cx| debugger.update(cx, |d, cx| d.stop(cx)));
    rig.until("the debug session to end", |cx| debugger.read_with(cx, |d, _| !d.is_live()));
    wait_exit(&mut rig, &run);
    assert!(calls().contains(&"[emulator-5554] forward --remove tcp:45123".to_owned()), "{:#?}", calls());
}

#[cfg(unix)]
fn install(apks: &[&str], metadata: Option<&str>) -> std::process::Output {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("the apks");
    std::fs::create_dir(&folder).unwrap();
    for apk in apks {
        std::fs::write(folder.join(apk), b"").unwrap();
    }
    if let Some(metadata) = metadata {
        std::fs::write(folder.join("output-metadata.json"), metadata).unwrap();
    }
    std::process::Command::new("sh")
        .current_dir(dir.path())
        .env("TMPDIR", dir.path())
        .env("ANDROID_SERIAL", "s1")
        .args([
            "-c",
            ide_gpui::runtypes::ANDROID_SCRIPT,
            "android-run",
            "true",
            ":app:assembleDebug",
            "the apks",
            "com.example.app",
            "none",
            "",
        ])
        .arg(adb())
        .args(["false", env!("CARGO_BIN_EXE_openidea-gpui")])
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn apk_metadata_overrides_filenames_and_prevents_installing_an_unrelated_artifact() {
    let _guard = lock();
    let metadata = r#"{"elements":[
        {"type":"UNIVERSAL","filters":[],"outputFile":"universal.apk"},
        {"type":"ONE_OF_MANY","filters":[{"filterType":"ABI","value":"x86"}],"outputFile":"app-arm64-v8a-debug.apk"},
        {"type":"ONE_OF_MANY","filters":[{"filterType":"ABI","value":"armeabi-v7a"}],"outputFile":"second.apk"},
        {"type":"ONE_OF_MANY","filters":[{"filterType":"ABI","value":"arm64-v8a"}],"outputFile":"best match.apk"}
    ]}"#;
    let result = install(&["universal.apk", "app-arm64-v8a-debug.apk", "second.apk", "best match.apk"], Some(metadata));
    assert!(result.status.success(), "{result:?}");
    assert_eq!(calls().last().unwrap(), "[s1] install -r -t the apks/best match.apk");

    let bad = install(&["other.apk"], Some(r#"{"elements":[{"filters":[],"outputFile":"../outside.apk"}]}"#));
    assert!(!bad.status.success());
    assert_eq!(calls().iter().filter(|c| c.contains(" install ")).count(), 1);
}

#[cfg(unix)]
#[test]
fn extracted_bundle_splits_install_together_for_the_device() {
    let _guard = lock();
    let result = install(
        &["base-master.apk", "base-arm64_v8a.apk", "base-x86.apk", "base-xxhdpi.apk", "base-en.apk", "base-de.apk"],
        None,
    );
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        calls().last().unwrap(),
        "[s1] install-multiple -r -t the apks/base-master.apk the apks/base-arm64_v8a.apk the apks/base-xxhdpi.apk the apks/base-en.apk"
    );
    assert!(!install(&["base-master.apk", "base-x86.apk"], None).status.success());
    assert_eq!(calls().iter().filter(|c| c.contains("install-multiple")).count(), 1);
}

#[gpui_kit::test]
fn android_attach_lists_jdwp_only_and_detaches_without_stopping_the_existing_app(cx: &mut TestAppContext) {
    use ide_gpui::android::attach;
    let _guard = lock();
    let mut rig = project(cx);
    let mut config = detected(&mut rig);
    let serial = "emulator-5554";
    let logcat = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.logcat(window, cx)));
    rig.cx.update(|_, cx| logcat.update(cx, |l, cx| l.select(Some(serial.into()), cx)));
    std::fs::write(fake().join("app-running"), "").unwrap();
    let processes = attach::debuggable(serial).unwrap();
    assert_eq!(processes, vec![(4242, "com.example.app".to_owned())]);
    assert!(attach::Forward::open(serial.into(), &(4290, "com.example.app:remote".into())).is_err());
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| attach::choose(w, window, cx)));
    rig.until("the Android process chooser", |cx| chooser.read_with(cx, |c, _| c.is_open()));
    assert_eq!(
        chooser.read_with(&rig.cx, |c, _| c.selected_label().map(str::to_owned)).as_deref(),
        Some("com.example.app")
    );
    let (server, attached) = common::dap::java_adapter(false);
    config.extras.params.insert("testJavaDebugServer".into(), server.to_string());
    let debugger = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx
        .update(|_, cx| rig.ws.update(cx, |w, cx| attach::attach(w, config, serial.into(), processes[0].clone(), cx)));
    rig.until("the Java debugger to attach", |cx| {
        debugger.read_with(cx, |d, _| {
            assert!(d.message().is_none(), "{:?}", d.message());
            d.is_live() && d.active().is_some()
        })
    });
    let request = attached.try_recv().expect("the Android process attach request");
    assert_eq!(request["port"], 45123);
    assert_eq!(request["projectName"], "app");
    rig.cx.update(|_, cx| debugger.update(cx, |d, cx| d.stop(cx)));
    rig.until("JDWP forwarding cleanup", |_| {
        calls().contains(&"-s emulator-5554 forward --remove tcp:45123".to_owned())
    });
    assert!(fake().join("app-running").exists(), "detach should leave the app running");
    assert!(!calls().iter().any(|line| line.contains("am start ") || line.contains(" install ")));
}

#[gpui_kit::test]
fn android_attach_does_not_point_adb_at_the_simulator_logcat_watches(cx: &mut TestAppContext) {
    use ide_gpui::android::attach;
    let _guard = lock();
    let mut rig = project(cx);
    detected(&mut rig);
    let logcat = rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.logcat(window, cx)));
    rig.cx.update(|_, cx| logcat.update(cx, |l, cx| l.select(Some("ios:SIM-UDID".into()), cx)));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| attach::choose(w, window, cx)));
    let ws = rig.ws.clone();
    let notice = move |cx: &mut gpui_kit::VisualTestContext| {
        let log =
            ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect::<Vec<_>>());
        log.into_iter().find(|t| t.contains("Logcat") || t.contains("adb"))
    };
    let shown = notice.clone();
    rig.until("why there is nothing to attach to", move |cx| shown(cx).is_some());
    assert!(!calls().iter().any(|c| c.contains("ios:")), "adb was given the simulator: {:#?}", calls());
    // Two Android devices are online: the simulator Logcat watches chooses none of them.
    assert_eq!(notice(&mut rig.cx).as_deref(), Some("Choose an Android device in Logcat first."));
}

#[test]
fn dropping_a_jdwp_forward_does_not_wait_for_adb() {
    use ide_gpui::android::attach;
    let _guard = lock();
    std::fs::write(fake().join("app-running"), "").unwrap();
    let forward = attach::Forward::open("emulator-5554".into(), &(4242, "com.example.app".into())).unwrap();
    std::fs::write(fake().join("forward-remove.delay"), "3").unwrap();
    let start = std::time::Instant::now();
    drop(forward);
    let took = start.elapsed();
    assert!(took < std::time::Duration::from_secs(1), "the drop waited {took:?} for adb");
    let removed = "-s emulator-5554 forward --remove tcp:45123".to_owned();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !calls().contains(&removed) {
        assert!(std::time::Instant::now() < deadline, "the forward was never removed: {:#?}", calls());
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// An SDK with one virtual device, `Small`: its adb lists `emulator-5554` once the emulator was started.
#[cfg(unix)]
fn sdk_with_an_avd() -> tempfile::TempDir {
    let sdk = tempfile::tempdir().unwrap();
    let program = |path: &str, script: &str| {
        let file = sdk.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, format!("#!/bin/sh\nup='{}/up'\n{script}", sdk.path().display())).unwrap();
        common::make_executable(&file);
    };
    program(
        "platform-tools/adb",
        "case \"$*\" in\n\
         'devices -l') echo 'List of devices attached'; [ -f \"$up\" ] && echo 'emulator-5554 device model:sdk'; exit 0;;\n\
         *'emu avd name') printf 'Small\\r\\nOK\\r\\n';;\n\
         *'emu kill') rm \"$up\";;\n\
         'pair 10.0.0.2:37123 123456') echo 'Successfully paired to 10.0.0.2:37123';;\n\
         pair*) echo 'Failed: Wrong password or connection was dropped.';;\n\
         esac\n",
    );
    program(
        "emulator/emulator",
        "case \"$1\" in -list-avds) echo Small;; *) touch \"$up\"; while [ -f \"$up\" ]; do sleep 0.1; done;; esac\n",
    );
    sdk
}

#[cfg(unix)]
fn with_sdk(cx: &mut TestAppContext, sdk: &Path) -> (Rig, Entity<Run>) {
    let properties = format!("sdk.dir={}\n", sdk.display());
    let mut rig = rig_with(
        cx,
        &[
            ("settings.gradle.kts", b"include(\":app\")\n"),
            ("local.properties", properties.as_bytes()),
            ("gradlew", GRADLEW),
            (
                "app/build.gradle.kts",
                b"plugins { id(\"com.android.application\") }\nandroid { namespace = \"com.example.app\" }\n",
            ),
        ],
    );
    rig.trust();
    detected(&mut rig);
    let run = run(&rig);
    (rig, run)
}

#[cfg(unix)]
fn click(rig: &mut Rig, selector: &'static str) {
    rig.until(selector, |cx| cx.debug_bounds(selector).is_some());
    let at = rig.cx.debug_bounds(selector).unwrap().center();
    rig.cx.simulate_click(at, Default::default());
    rig.cx.run_until_parked();
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_run_on_a_stopped_virtual_device_starts_its_emulator_first(cx: &mut TestAppContext) {
    let _guard = lock();
    let sdk = sdk_with_an_avd();
    let (mut rig, run) = with_sdk(cx, sdk.path());
    let config = detected(&mut rig);
    click(&mut rig, "run-devices");
    click(&mut rig, "run-device-avd:Small");
    assert_eq!(
        run.read_with(&rig.cx, |r, _| r.chosen_emulator().map(|(d, on)| (d.name.clone(), on))).unwrap().0,
        "Small"
    );
    run.update(&mut rig.cx, |r, cx| r.start(config, cx));
    rig.until_clocked("the app on the emulator", |_| {
        calls().iter().any(|c| c.starts_with("[emulator-5554] shell am start"))
    });
    assert!(sdk.path().join("up").exists(), "the emulator was started");
    assert!(calls().iter().any(|c| c.starts_with("[emulator-5554] install")), "{:#?}", calls());
    // The run lasts while the app does.
    run.update(&mut rig.cx, |r, cx| r.stop(0, cx));
    wait_exit(&mut rig, &run);

    run.update(&mut rig.cx, |r, cx| r.list_devices(cx));
    rig.until("the running emulator", |cx| run.read_with(cx, |r, _| r.chosen_emulator().is_some_and(|e| e.1.1)));
    click(&mut rig, "run-devices");
    click(&mut rig, "android::StopEmulator");
    rig.until("the stopped emulator", |cx| run.read_with(cx, |r, _| r.chosen_emulator().is_some_and(|e| e.1.0)));
    assert!(!sdk.path().join("up").exists());
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_wrong_pairing_code_keeps_the_dialog_open_and_the_right_one_closes_it(cx: &mut TestAppContext) {
    use ide_gpui::android::devices::{PairDevices, PairDialog};
    let _guard = lock();
    let sdk = sdk_with_an_avd();
    let (mut rig, _) = with_sdk(cx, sdk.path());
    rig.cx.dispatch_action(PairDevices);
    rig.cx.run_until_parked();
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<PairDialog>()).expect("the dialog");
    let (pairing, code) = dialog.read_with(&rig.cx, |d, _| (d.pairing.clone(), d.code.clone()));
    let set = |rig: &mut Rig, code_text: &'static str| {
        pairing.update_in(&mut rig.cx, |i, window, cx| i.set_value("10.0.0.2:37123", window, cx));
        code.update_in(&mut rig.cx, |i, window, cx| i.set_value(code_text, window, cx));
        rig.cx.run_until_parked();
        click(rig, "pair-ok");
    };
    set(&mut rig, "000000");
    rig.until("adb's answer", |cx| {
        dialog.read_with(cx, |d, _| d.error().is_some_and(|e| e.contains("Wrong password")))
    });
    set(&mut rig, "123456");
    let ws = rig.ws.clone();
    rig.until("the closed dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<PairDialog>().is_none()));
}
