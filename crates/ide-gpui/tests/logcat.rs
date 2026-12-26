//! The Logcat window against a fake `adb` (`tests/data/adb/fake-adb`): the recorded `devices -l` and `logcat` output
//! go through the real `ide-android` code, and the fake's process shows whether a stream was stopped.

mod common;

use common::{Rig, rig, rig_with};
use gpui_kit::{AppContext as _, Entity, TestAppContext};
use ide_android::{LogcatLevel, LogcatLine};
use ide_gpui::logcat::{LogcatPanel, MAX_LINES, Status};
use ide_gpui::workspace::ToolId;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// The fake adb's folder; `ide-android` finds adb once per process, so every test of this file shares it.
fn fake() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap().keep();
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/adb");
        for entry in std::fs::read_dir(&data).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), dir.join(entry.file_name())).unwrap();
        }
        // The SDK root: its emulator is the fake one.
        let emulator = dir.join("emulator");
        std::fs::create_dir(&emulator).unwrap();
        std::fs::copy(data.join("fake-emulator"), emulator.join("emulator")).unwrap();
        common::python_program(&emulator.join("emulator"), &emulator, "emulator");
        let adb = common::python_program(&dir.join("fake-adb"), &dir, "fake-adb");
        // SAFETY: set once, before any adb or emulator lookup, by the first test that gets here.
        unsafe {
            std::env::set_var("OPENIDEA_ADB", adb);
            std::env::set_var("ANDROID_HOME", &dir);
        }
        dir
    })
}

/// The tests share the fake's files: one at a time.
fn lock() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = fake();
    if let Ok(pid) = std::fs::read_to_string(dir.join("emulator.pid")) {
        kill(pid.trim());
    }
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if name == "calls"
            || name == "devices-started.txt"
            || name.ends_with(".pid")
            || name.ends_with(".name")
            || (name.starts_with("logcat-") && name.ends_with(".exit"))
        {
            std::fs::remove_file(path).unwrap();
        }
    }
    guard
}

/// Stops the fake emulator as a user closing it would.
fn kill(pid: &str) {
    #[cfg(unix)]
    std::process::Command::new("kill").arg(pid).status().unwrap();
    // `kill_tree_of` ends only what the process started, and the fake emulator starts nothing.
    #[cfg(windows)]
    std::process::Command::new("taskkill").args(["/F", "/T", "/PID", pid]).status().unwrap();
}

fn alive(pid: u32) -> bool {
    ide_core::process::process_alive(pid)
}

/// The pid of the fake's `logcat` for `serial`, once it runs.
fn stream_pid(rig: &mut Rig, serial: &str) -> u32 {
    let file = fake().join(format!("logcat-{serial}.pid"));
    // The file exists before the fake has written the number.
    let pid = || -> Option<u32> { std::fs::read_to_string(&file).ok()?.trim().parse().ok() };
    rig.until("the logcat process", |_| pid().is_some());
    pid().unwrap()
}

fn gone(pid: u32) {
    let end = Instant::now() + Duration::from_secs(10);
    while alive(pid) {
        assert!(Instant::now() < end, "adb logcat {pid} still runs");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn open(rig: &mut Rig) -> Entity<LogcatPanel> {
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_tool(ToolId::Logcat, window, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.logcat(window, cx)))
}

fn line(n: usize) -> LogcatLine {
    LogcatLine {
        time: "12-08 10:00:00.000".into(),
        pid: 7,
        tid: 7,
        level: LogcatLevel::Info,
        tag: "T".into(),
        message: format!("line {n}"),
    }
}

#[gpui_kit::test]
fn the_window_lists_the_devices_and_shows_the_log_of_the_first_online_one(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = open(&mut rig);
    let p = panel.clone();
    rig.until("the devices", move |cx| p.read_with(cx, |p, _| !p.devices().is_empty()));
    let devices: Vec<(String, String)> =
        panel.read_with(&rig.cx, |p, _| p.devices().iter().map(|d| (d.serial.clone(), d.state.clone())).collect());
    assert_eq!(
        devices,
        [
            ("0a1b2c3d".to_owned(), "device".to_owned()),
            ("emulator-5554".to_owned(), "device".to_owned()),
            ("R58M42ABCDE".to_owned(), "unauthorized".to_owned()),
        ],
        "online devices first, then by serial"
    );
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.serial().map(str::to_owned)), Some("0a1b2c3d".to_owned()));
    let p = panel.clone();
    rig.until("the phone's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 2));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("emulator-5554".into()), cx)));
    let p = panel.clone();
    rig.until("the emulator's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 14));
    rig.cx.simulate_resize(gpui_kit::size(gpui_kit::px(900.), gpui_kit::px(600.)));
    rig.cx.run_until_parked();
    let last = rig.cx.debug_bounds("logcat-refresh").expect("the last button");
    assert!(last.right() <= gpui_kit::px(900.), "a long device name leaves room for the buttons: {last:?}");
    let lines = panel.read_with(&rig.cx, |p, _| p.shown());
    assert!(lines.iter().all(|l| !l.message.contains("hello from the phone")), "another device's lines are cleared");
    assert_eq!(lines[0].level, LogcatLevel::Unknown);
    assert_eq!(lines[0].message, "--------- beginning of main");
    let created = &lines[5];
    assert_eq!((created.pid, created.tid, created.level), (4242, 4242, LogcatLevel::Info));
    assert_eq!((created.tag.as_str(), created.message.as_str()), ("MainActivity", "onCreate: savedInstanceState=null"));
    let fatal = lines.last().unwrap();
    assert_eq!((fatal.level, fatal.tag.as_str()), (LogcatLevel::Fatal, "libc"));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.status().clone()), Status::Running);

    let calls = std::fs::read_to_string(fake().join("calls")).unwrap();
    assert!(calls.lines().any(|c| c == "devices -l"), "{calls}");
    assert!(calls.lines().any(|c| c == "-s emulator-5554 logcat -v threadtime -T 200"), "{calls}");
}

#[gpui_kit::test]
fn logcat_is_made_when_it_is_first_shown_and_kept_after_that(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    rig.cx.run_until_parked();
    let state = |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| (w.has_panel(ToolId::Logcat), w.android_serial(cx)));
    assert_eq!(state(&rig), (false, None));
    let calls = std::fs::read_to_string(fake().join("calls")).unwrap_or_default();
    assert!(!calls.contains(" logcat "), "{calls}");

    let panel = open(&mut rig);
    let p = panel.clone();
    rig.until("the device", move |cx| p.read_with(cx, |p, _| p.serial() == Some("0a1b2c3d")));
    assert_eq!(state(&rig), (true, Some("0a1b2c3d".to_owned())));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.toggle_tool(ToolId::Logcat, cx)));
    rig.cx.run_until_parked();
    assert_eq!(open(&mut rig).entity_id(), panel.entity_id(), "hiding keeps the lines and the device");
}

#[gpui_kit::test]
fn age_counts_from_when_the_filter_was_applied_and_enter_counts_anew(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = open(&mut rig);
    let p = panel.clone();
    rig.until("the phone's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 2));
    let shown =
        |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.shown().into_iter().map(|l| l.message).collect::<Vec<_>>());
    let written = jiff::Zoned::now().datetime().saturating_add(jiff::SignedDuration::from_secs(1));
    let fresh = LogcatLine { time: written.strftime("%m-%d %H:%M:%S%.3f").to_string(), ..line(1) };
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.append(vec![fresh], cx);
            p.set_filter("age:1s", window, cx);
        })
    });
    assert_eq!(shown(&rig), ["line 1"]);

    let aged = written.saturating_add(jiff::SignedDuration::from_millis(1100));
    while jiff::Zoned::now().datetime() < aged {
        std::thread::sleep(Duration::from_millis(50));
    }
    // Another filter runs over the lines again: what was being read stays.
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_level(LogcatLevel::Info, cx)));
    assert_eq!(shown(&rig), ["line 1"]);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.focus_filter(window, cx)));
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(shown(&rig), Vec::<String>::new());
}

#[gpui_kit::test]
fn another_device_or_closing_the_window_stops_adb_logcat(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("emulator-5554".into()), cx)));
    let first = stream_pid(&mut rig, "emulator-5554");
    assert!(alive(first));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("0a1b2c3d".into()), cx)));
    gone(first);
    let second = stream_pid(&mut rig, "0a1b2c3d");
    let p = panel.clone();
    rig.until("the phone's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 2));

    drop(panel);
    // Entities are released when the app next flushes its effects.
    rig.cx.update(|_, _| {});
    rig.cx.run_until_parked();
    gone(second);
}

#[gpui_kit::test]
fn quitting_the_app_stops_adb_logcat(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = open(&mut rig);
    let pid = stream_pid(&mut rig, "0a1b2c3d");
    assert!(alive(pid));
    TestAppContext::update(&rig.cx, |cx| cx.shutdown());
    gone(pid);
    drop(panel);
}

/// A SIGTERM exits without the app's quit: the signal handler ends the streams itself.
#[gpui_kit::test]
fn an_exit_on_a_signal_stops_adb_logcat(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = open(&mut rig);
    let pid = stream_pid(&mut rig, "0a1b2c3d");
    assert!(alive(pid));
    ide_gpui::logcat::stop_streams(std::time::Duration::from_secs(5));
    gone(pid);
    drop(panel);
}

#[gpui_kit::test]
fn a_stream_that_fails_says_why(cx: &mut TestAppContext) {
    let _guard = lock();
    std::fs::write(fake().join("logcat-emulator-5554.exit"), "error: device offline\n").unwrap();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("emulator-5554".into()), cx)));
    let p = panel.clone();
    rig.until("the failure", move |cx| p.read_with(cx, |p, _| matches!(p.status(), Status::Stopped(_))));
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.status().clone()),
        Status::Stopped("adb logcat on emulator-5554 stopped: error: device offline".into())
    );
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.lines().len()), 14, "what came before the failure stays");
}

#[gpui_kit::test]
fn pause_holds_lines_back_clear_empties_and_the_buffer_keeps_the_newest(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    let append = |rig: &mut Rig, range: std::ops::Range<usize>| {
        rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.append(range.map(line).collect(), cx)));
    };
    append(&mut rig, 0..3);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_paused(true, cx)));
    append(&mut rig, 3..5);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.shown().len()), 3, "paused: the new lines wait");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_paused(false, cx)));
    let shown = panel.read_with(&rig.cx, |p, _| p.shown());
    assert_eq!(
        shown.iter().map(|l| l.message.as_str()).collect::<Vec<_>>(),
        ["line 0", "line 1", "line 2", "line 3", "line 4"]
    );

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.clear(cx)));
    assert!(panel.read_with(&rig.cx, |p, _| p.shown().is_empty()));

    append(&mut rig, 0..MAX_LINES + 2_500);
    let lines = panel.read_with(&rig.cx, |p, _| p.lines());
    assert_eq!(lines.len(), MAX_LINES);
    assert_eq!(lines[0].message, "line 2500");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.shown().len()), MAX_LINES);
}

fn messages(panel: &Entity<LogcatPanel>, rig: &Rig) -> Vec<String> {
    panel.read_with(&rig.cx, |p, _| p.shown().into_iter().map(|l| format!("{}: {}", l.tag, l.message)).collect())
}

#[gpui_kit::test]
fn the_level_and_the_filter_narrow_the_lines(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("emulator-5554".into()), cx)));
    let p = panel.clone();
    rig.until("the emulator's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 14));

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_level(LogcatLevel::Warn, cx)));
    let shown = panel.read_with(&rig.cx, |p, _| p.shown());
    assert_eq!(shown.len(), 8, "W and above, and the lines outside the format: {shown:#?}");
    assert!(shown.iter().all(|l| l.level >= LogcatLevel::Warn), "Unknown sorts above Fatal");

    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_filter("tag:androidruntime -message:pid", window, cx)));
    assert_eq!(
        messages(&panel, &rig),
        ["AndroidRuntime: FATAL EXCEPTION: main", "AndroidRuntime: java.lang.IllegalStateException: boom"]
    );

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_level(LogcatLevel::Verbose, cx)));
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.set_filter("(tag:MainActivity | tag:libc) message~:\"^(on|fatal)\"", window, cx))
    });
    assert_eq!(
        messages(&panel, &rig),
        [
            "MainActivity: onCreate: savedInstanceState=null",
            "libc: Fatal signal 6 (SIGABRT), code -1 (SI_QUEUE) in tid 4242 (example.app), pid 4242 (example.app)"
        ]
    );
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_filter("#412", window, cx)));
    assert_eq!(messages(&panel, &rig).len(), 2, "both lines of pid 412");

    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_filter("(tag:a", window, cx)));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.filter_error().map(str::to_owned)), Some("Missing )".to_owned()));
    assert_eq!(messages(&panel, &rig).len(), 14, "an invalid filter is ignored");
}

#[gpui_kit::test]
fn filters_are_remembered_across_restarts_and_walked_with_the_arrows(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    for text in ["tag:glide", "level:error", "tag:glide", "  "] {
        rig.cx.update(|window, cx| {
            panel.update(cx, |p, cx| {
                p.set_filter(text, window, cx);
                p.remember_filter(cx)
            })
        });
    }
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.history().to_vec()), ["tag:glide", "level:error"]);

    // A new window (as after a restart) reads the same history.
    let again = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    assert_eq!(again.read_with(&rig.cx, |p, _| p.history().to_vec()), ["tag:glide", "level:error"]);
    rig.cx.update(|window, cx| again.update(cx, |p, cx| p.set_filter("pid:7", window, cx)));
    let text = |rig: &mut Rig| again.read_with(&rig.cx, |p, cx| p.filter_text(cx));
    rig.cx.update(|window, cx| again.update(cx, |p, cx| p.recall(true, window, cx)));
    assert_eq!(text(&mut rig), "tag:glide");
    rig.cx.update(|window, cx| again.update(cx, |p, cx| p.recall(true, window, cx)));
    assert_eq!(text(&mut rig), "level:error");
    rig.cx.update(|window, cx| again.update(cx, |p, cx| p.recall(true, window, cx)));
    assert_eq!(text(&mut rig), "level:error", "the oldest stays");
    rig.cx.update(|window, cx| again.update(cx, |p, cx| p.recall(false, window, cx)));
    rig.cx.update(|window, cx| again.update(cx, |p, cx| p.recall(false, window, cx)));
    assert_eq!(text(&mut rig), "pid:7", "back to what was typed");

    // ↑ in the box of the window on screen.
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let shown = open(&mut rig);
    rig.cx.update(|window, cx| shown.update(cx, |p, cx| p.focus_filter(window, cx)));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("up");
    assert_eq!(shown.read_with(&rig.cx, |p, cx| p.filter_text(cx)), "tag:glide");

    // Two windows remember a filter each: neither loses the other's.
    rig.cx.update(|window, cx| {
        panel.update(cx, |p, cx| {
            p.set_filter("tag:first", window, cx);
            p.remember_filter(cx)
        });
        again.update(cx, |p, cx| {
            p.set_filter("tag:second", window, cx);
            p.remember_filter(cx)
        })
    });
    let fourth = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    let merged = fourth.read_with(&rig.cx, |p, _| p.history().to_vec());
    assert_eq!(merged[..2], ["tag:second", "tag:first"], "{merged:?}");

    rig.cx.update(|_, cx| again.update(cx, |p, cx| p.forget_filters(cx)));
    let third = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    assert!(third.read_with(&rig.cx, |p, _| p.history().is_empty()));
}

fn simctl(name: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/simctl").join(name)).unwrap()
}

#[gpui_kit::test]
fn booted_simulators_join_the_picker_and_their_log_reads_like_logcat(cx: &mut TestAppContext) {
    use ide_gpui::ctxpop::Row as Item;
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    // Off macOS nothing iOS-related is asked or shown.
    if !cfg!(target_os = "macos") {
        assert!(ide_android::booted_simulators().unwrap().is_empty());
    }

    let simulators = ide_android::parse_simulators(&simctl("list-booted.json"));
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| p.set_devices(Err("adb was not found".into()), simulators.clone(), cx))
    });
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.devices_error().map(str::to_owned)), None, "a simulator is there");
    let rows = panel.read_with(&rig.cx, |p, _| p.picker_rows());
    let labels: Vec<(String, Option<String>)> = rows
        .iter()
        .filter_map(|r| match r {
            Item::Item { label, hint, .. } => Some((label.clone(), hint.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(labels, [("iPhone 17 Pro (iOS 26.1 Simulator)".to_owned(), Some("6C1E3B0A".to_owned()))]);
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.serial().map(str::to_owned)),
        Some("ios:6C1E3B0A-2F4D-4E8B-9C11-7A5D2E9F0B13".to_owned())
    );
    if !cfg!(target_os = "macos") {
        // The stream goes to `simctl`, which Linux does not have.
        let p = panel.clone();
        rig.until("the stream's end", move |cx| p.read_with(cx, |p, _| matches!(p.status(), Status::Stopped(_))));
        let status = panel.read_with(&rig.cx, |p, _| p.status().clone());
        assert!(matches!(&status, Status::Stopped(m) if m.contains("xcrun")), "{status:?}");
    }

    let lines: Vec<LogcatLine> = simctl("log-stream.ndjson").lines().filter_map(ide_android::parse_ndjson).collect();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.append(lines, cx)));
    assert_eq!(
        messages(&panel, &rig),
        [
            "MyApp (com.example.app:lifecycle): App launched",
            "MyApp (com.example.app:network): Request failed:\nThe network connection was lost.",
            "backboardd: handled touch",
        ]
    );
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_filter("process:myapp level:error", window, cx)));
    assert_eq!(
        messages(&panel, &rig),
        ["MyApp (com.example.app:network): Request failed:\nThe network connection was lost."]
    );
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_filter("subsystem:lifecycle", window, cx)));
    assert_eq!(messages(&panel, &rig), ["MyApp (com.example.app:lifecycle): App launched"]);

    // adb missing and no simulator: the window says so.
    let missing = |rig: &mut Rig| {
        rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_devices(Err("adb was not found".into()), vec![], cx)))
    };
    missing(&mut rig);
    assert!(panel.read_with(&rig.cx, |p, _| p.serial().is_some()), "one failed poll keeps the device");
    missing(&mut rig);
    missing(&mut rig);
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.devices_error().map(str::to_owned)),
        Some("adb was not found".to_owned())
    );
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.serial().map(str::to_owned)), None);
}

#[gpui_kit::test]
fn a_package_filter_keeps_the_lines_of_that_apps_processes(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig_with(
        cx,
        &[
            ("settings.gradle.kts", b"include(\":app\")\n"),
            (
                "app/build.gradle.kts",
                b"plugins { id(\"com.android.application\") }\nandroid {\n    namespace = \"com.example.app\"\n    defaultConfig { applicationId = \"com.example.app\" }\n}\n",
            ),
        ],
    );
    // The window of the project knows its application ids.
    let panel = open(&mut rig);
    let p = panel.clone();
    rig.until("the project's ids", move |cx| p.read_with(cx, |p, _| !p.mine().is_empty()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.mine().to_vec()), ["com.example.app"]);

    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select(Some("emulator-5554".into()), cx)));
    let p = panel.clone();
    rig.until("the emulator's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 14));
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_filter("package:example.app", window, cx)));
    let p = panel.clone();
    rig.until("the process table", move |cx| p.read_with(cx, |p, _| !p.processes().is_empty()));
    let app = |rig: &Rig| panel.read_with(&rig.cx, |p, _| p.shown().iter().map(|l| l.pid).collect::<Vec<_>>());
    assert_eq!(app(&rig), [4242; 10], "every line of pid 4242, none of system_server (412)");

    // A line of the app's :remote process belongs to the package too.
    let remote = LogcatLine { pid: 4290, tid: 4290, ..line(0) };
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.append(vec![remote], cx)));
    assert_eq!(app(&rig).len(), 11);

    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_filter("package:mine level:error", window, cx)));
    assert_eq!(app(&rig).len(), 5, "the app's E and F lines");
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.set_filter("-package:mine", window, cx)));
    let others = panel.read_with(&rig.cx, |p, _| p.shown());
    assert!(others.iter().all(|l| l.pid != 4242 && l.pid != 4290), "{others:#?}");
    assert!(others.iter().any(|l| l.pid == 412));

    let calls = std::fs::read_to_string(fake().join("calls")).unwrap();
    assert!(calls.lines().any(|c| c == "-s emulator-5554 shell ps -A -o PID,NAME"), "{calls}");
}

#[test]
fn lines_are_written_as_adb_logcat_prints_them() {
    use ide_gpui::logcat::format_line;
    let crash = LogcatLine {
        time: "11-04 12:52:39.123".into(),
        pid: 4242,
        tid: 4250,
        level: LogcatLevel::Error,
        tag: "AndroidRuntime".into(),
        message: "FATAL EXCEPTION: main".into(),
    };
    let text = format_line(&crash);
    assert_eq!(text, "11-04 12:52:39.123  4242  4250 E AndroidRuntime: FATAL EXCEPTION: main");
    assert_eq!(ide_android::parse_line(&text), crash, "adb's own parser reads it back");
    let short = LogcatLine { tag: "T".into(), message: "m".into(), ..crash.clone() };
    assert_eq!(format_line(&short), "11-04 12:52:39.123  4242  4250 E T       : m", "the tag is padded to 8");
    assert_eq!(ide_android::parse_line(&format_line(&short)), short);

    let trace = LogcatLine { message: "first\nsecond".into(), ..crash.clone() };
    let lines: Vec<LogcatLine> = format_line(&trace).lines().map(ide_android::parse_line).collect();
    assert_eq!(lines.iter().map(|l| l.message.as_str()).collect::<Vec<_>>(), ["first", "second"]);
    assert!(lines.iter().all(|l| l.tag == "AndroidRuntime" && l.pid == 4242), "each line keeps the header");

    let marker = ide_android::parse_line("--------- beginning of main");
    assert_eq!(format_line(&marker), "--------- beginning of main");
}

#[gpui_kit::test]
fn the_shown_lines_are_saved_and_the_selected_ones_copied(cx: &mut TestAppContext) {
    use ide_gpui::logcat::format_lines;
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    let lines: Vec<LogcatLine> = (0..6)
        .map(|n| LogcatLine { level: if n % 2 == 0 { LogcatLevel::Warn } else { LogcatLevel::Debug }, ..line(n) })
        .collect();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.append(lines.clone(), cx)));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_level(LogcatLevel::Warn, cx)));

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("log.txt");
    panel.read_with(&rig.cx, |p, _| p.save_to(&file)).unwrap();
    let saved = std::fs::read_to_string(&file).unwrap();
    assert_eq!(saved, format_lines([&lines[0], &lines[2], &lines[4]]), "only the lines that pass the filters");
    assert!(saved.starts_with("12-08 10:00:00.000     7     7 W T       : line 0\n"), "{saved}");
    let back: Vec<LogcatLine> = saved.lines().map(ide_android::parse_line).collect();
    assert_eq!(back, [lines[0].clone(), lines[2].clone(), lines[4].clone()]);

    let clipboard = |rig: &mut Rig| rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text()));
    let ids = panel.read_with(&rig.cx, |p, _| p.shown_ids());
    let copied = rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.copy_selection(cx)));
    assert!(!copied, "nothing is selected");
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.select_row(ids[2], false, cx);
            p.select_row(ids[1], true, cx);
            p.copy_selection(cx)
        })
    });
    assert_eq!(clipboard(&mut rig), Some(format_lines([&lines[2], &lines[4]]).trim_end().to_owned()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_level(LogcatLevel::Verbose, cx)));
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.selected_lines()),
        [lines[2].clone(), lines[3].clone(), lines[4].clone()],
        "a selection spans the rows between its ends as shown"
    );
}

/// Saving over a file writes a new one and renames it into place: a save that fails half way (a full disk)
/// leaves the old file whole.
#[cfg(unix)]
#[test]
fn saving_over_a_log_replaces_the_file_rather_than_truncating_it() {
    use std::os::unix::fs::MetadataExt;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("log.txt");
    std::fs::write(&file, "old").unwrap();
    let before = std::fs::metadata(&file).unwrap().ino();
    ide_gpui::logcat::write_replacing(&file, "new").unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    assert_ne!(std::fs::metadata(&file).unwrap().ino(), before, "written aside, then renamed over the old one");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no temporary file is left");
}

#[gpui_kit::test]
fn a_device_list_without_adb_repaints_the_panel(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    let repaints = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = repaints.clone();
    rig.cx.update(|_, cx| cx.observe(&panel, move |_, _| seen.set(seen.get() + 1)).detach());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_devices(Err("adb not found".into()), Vec::new(), cx)));
    assert!(!panel.read_with(&rig.cx, |p, _| p.loading_devices()));
    assert!(repaints.get() > 0, "the panel stops showing that it looks for devices");
}

#[gpui_kit::test]
fn select_all_and_copy_work_from_the_keyboard(cx: &mut TestAppContext) {
    use ide_gpui::logcat::format_lines;
    let _guard = lock();
    let mut rig = rig(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let panel = open(&mut rig);
    let p = panel.clone();
    rig.until("the phone's lines", move |cx| p.read_with(cx, |p, _| p.lines().len() == 2));
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| window.focus(p.focus_handle(), cx)));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let (select_all, copy) = if cfg!(target_os = "macos") { ("cmd-a", "cmd-c") } else { ("ctrl-a", "ctrl-c") };
    rig.cx.simulate_keystrokes(select_all);
    rig.cx.simulate_keystrokes(copy);
    let shown = panel.read_with(&rig.cx, |p, _| p.shown());
    assert_eq!(
        rig.cx.update(|_, cx| cx.read_from_clipboard().and_then(|c| c.text())),
        Some(format_lines(&shown).trim_end().to_owned())
    );
}

#[gpui_kit::test]
fn soft_wrap_is_on_by_default_and_remembered(cx: &mut TestAppContext) {
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    assert!(panel.read_with(&rig.cx, |p, _| p.wrap()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_wrap(false, cx)));
    let again = rig.cx.update(|window, cx| cx.new(|cx| LogcatPanel::new(window, cx)));
    assert!(!again.read_with(&rig.cx, |p, _| p.wrap()), "a new window (as after a restart) keeps it off");
    rig.cx.update(|_, cx| again.update(cx, |p, cx| p.set_wrap(true, cx)));
}

#[gpui_kit::test]
fn the_picker_starts_an_avd_and_watches_its_emulator_once_online(cx: &mut TestAppContext) {
    use ide_gpui::ctxpop::Row as Item;
    let _guard = lock();
    let mut rig = rig(cx);
    let panel = open(&mut rig);
    let p = panel.clone();
    rig.until("the AVDs", move |cx| p.read_with(cx, |p, _| !p.avds().is_empty()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.avds().to_vec()), ["Pixel_7_API_35", "Small_Phone_API_30"]);
    let avd_rows = |rig: &Rig| -> Vec<(usize, String, Option<String>, bool)> {
        let rows = panel.read_with(&rig.cx, |p, _| p.picker_rows());
        let after = rows.iter().position(|r| matches!(r, Item::Sep)).expect("the AVDs follow the devices");
        rows[after + 1..]
            .iter()
            .filter_map(|r| match r {
                Item::Item { id, label, hint, enabled, .. } => Some((*id, label.clone(), hint.clone(), *enabled)),
                _ => None,
            })
            .collect()
    };
    let rows = avd_rows(&rig);
    let listed: Vec<(&str, Option<&str>)> = rows.iter().map(|r| (r.1.as_str(), r.2.as_deref())).collect();
    assert_eq!(listed, [("Pixel 7 API 35", Some("Start")), ("Small Phone API 30", Some("Start"))]);

    // One that exits at once says why.
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick(rows[1].0, cx)));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.starting().map(str::to_owned)), Some("Small_Phone_API_30".into()));
    let p = panel.clone();
    rig.until("the failed start", move |cx| p.read_with(cx, |p, _| p.starting().is_none()));
    let notice = panel.read_with(&rig.cx, |p, _| p.notice().cloned());
    assert!(
        matches!(&notice, Some(Err(m)) if m.starts_with("Small Phone API 30 did not start:")
            && m.contains("Running multiple emulators with the same AVD")),
        "{notice:?}"
    );

    // An emulator started elsewhere meanwhile, running another AVD, is not the one this start waits for.
    std::fs::write(
        fake().join("devices-started.txt"),
        "emulator-5558          device product:sdk_gphone64_arm64 model:sdk_gphone64_arm64 transport_id:8\n",
    )
    .unwrap();
    std::fs::write(fake().join("avd-emulator-5558.name"), "Medium_Tablet\n").unwrap();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.pick(rows[0].0, cx)));
    let starting = avd_rows(&rig);
    assert_eq!(starting[0].2.as_deref(), Some("Starting\u{2026}"));
    assert!(starting.iter().all(|r| !r.3), "one start at a time");
    let p = panel.clone();
    rig.until("the emulator", move |cx| p.read_with(cx, |p, _| p.serial() == Some("emulator-5556")));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.starting().map(str::to_owned)), None);
    assert!(panel.read_with(&rig.cx, |p, _| p.devices().iter().any(|d| d.serial == "emulator-5556")));
    stream_pid(&mut rig, "emulator-5556");

    let calls = std::fs::read_to_string(fake().join("calls")).unwrap();
    assert!(calls.lines().any(|c| c == "emulator -list-avds"), "{calls}");
    assert!(calls.lines().any(|c| c == "emulator -avd Pixel_7_API_35"), "{calls}");
    // The emulator outlives the window, as a real one does: stop it.
    let pid = std::fs::read_to_string(fake().join("emulator.pid")).unwrap();
    kill(pid.trim());
    gone(pid.trim().parse().unwrap());
    std::fs::remove_file(fake().join("emulator.pid")).unwrap();
}

#[test]
fn an_avd_is_named_as_android_studio_names_it() {
    assert_eq!(ide_gpui::logcat::avd_label("Pixel_7_API_35"), "Pixel 7 API 35");
}

#[gpui_kit::test]
fn a_stack_frame_in_a_message_opens_its_source(cx: &mut TestAppContext) {
    let frame = "\tat com.acme.ui.Cart.total(Cart.kt:3)";
    let found = ide_gpui::logcat::frames(&format!("Ошибка: boom\n{frame}\nsee Cart.kt"));
    assert_eq!(found.len(), 1);
    assert_eq!(&format!("Ошибка: boom\n{frame}")[found[0].0.clone()], "Cart.kt:3");

    let _guard = lock();
    let mut rig =
        common::rig_with(cx, &[("app/src/main/java/com/acme/ui/Cart.kt", b"package com.acme.ui\n\nclass Cart\n")]);
    let panel = open(&mut rig);
    let link = found[0].1.clone();
    rig.cx.update(|_, cx| panel.update(cx, |_, cx| cx.emit(ide_gpui::logcat::FrameClicked(link))));
    let (ws, source) = (rig.ws.clone(), rig.project().join("app/src/main/java/com/acme/ui/Cart.kt"));
    rig.until("the source", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path == source && v.state.read(cx).cursor_position().line == 2
            })
        })
    });
}
