//! The Debug window of a JVM session: the Heap tab (classes, filter, keyboard, instances and their fields) on the
//! host's answers, and the Thread Dump tab on a real JVM's `Thread.print` (`javac` and `java` from the PATH).
#![cfg(unix)]

mod common;

use common::{Rig, rig};
use gpui_kit::{ClipboardItem, Entity, Modifiers, TestAppContext};
use ide_core::DebugSessionId;
use ide_dap::{
    DebugCapabilities, JvmClassRow, JvmFieldsResult, JvmInstancesResult, JvmMemoryResult, JvmMemorySnapshot,
    JvmMemorySource, JvmThreadsResult,
};
use ide_gpui::debug::Debugger;
use ide_gpui::workspace::ToolId;
use ide_jvm_inspect::{JvmField, JvmValue};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

/// The session `stand_at` makes.
const SESSION: DebugSessionId = DebugSessionId(u32::MAX);

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

/// A paused JVM session at `file` with the Debug window open.
fn jvm_session(rig: &mut Rig, file: &Path) -> Entity<Debugger> {
    let dbg = debugger(rig);
    let file = file.to_path_buf();
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.set_test_caps(DebugCapabilities { jvm_memory: true, jvm_instances: true, ..Default::default() });
            d.stand_at(file, 0, cx);
        })
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Debug, cx)));
    rig.cx.run_until_parked();
    dbg
}

/// A selector made at run time; `debug_bounds` keeps it.
fn sel(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

fn row(name: &str, instances: u64, bytes: u64, delta: Option<i64>) -> JvmClassRow {
    JvmClassRow {
        name: name.into(),
        module: None,
        instances,
        bytes,
        delta_instances: delta,
        delta_bytes: None,
        ambiguous: false,
    }
}

fn object(id: u64) -> JvmValue {
    JvmValue::Object { id, type_name: "shop.Order".into() }
}

#[gpui_kit::test]
fn the_memory_tab_lists_classes_and_their_instances(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = rig.project().join("Main.java");
    std::fs::write(&file, "class Main {}\n").unwrap();
    let dbg = jvm_session(&mut rig, &file);

    click(&mut rig, "dbg-tab-heap");
    // Showing the tab loads the classes; the host has no such session.
    rig.until("the first load", |cx| dbg.read_with(cx, |d, _| !d.heap_loading()));
    let note = dbg.read_with(&rig.cx, |d, _| d.heap().note(true)).unwrap_or_default();
    assert!(note.contains("no debug session"), "{note}");
    assert!(rig.cx.debug_bounds("mem-note").is_some());

    let snapshot = JvmMemorySnapshot {
        rows: vec![
            row("java.lang.String", 1200, 28_800, Some(4)),
            row("shop.Order", 3, 72, Some(2)),
            row("shop.Cart", 1, 24, None),
        ],
        total_instances: 1204,
        total_bytes: 28_896,
        java_version: "21".into(),
        taken_while_suspended: true,
        has_baseline: true,
        elapsed_ms: 12,
        source: JvmMemorySource::Histogram,
    };
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.load_classes(cx);
            d.classes_loaded(SESSION, Ok(JvmMemoryResult::Ready { snapshot }), cx);
        })
    });
    rig.cx.run_until_parked();
    let summary = dbg.read_with(&rig.cx, |d, _| d.heap().summary()).unwrap();
    assert_eq!(summary, "3 classes \u{b7} 1204 instances \u{b7} 28.2 KB \u{b7} Diff since the previous load");
    for i in 0..3 {
        assert!(rig.cx.debug_bounds(sel(format!("mem-class-{i}"))).is_some(), "row {i}");
    }
    assert!(rig.cx.debug_bounds("mem-note").is_none());

    click(&mut rig, "mem-filter");
    rig.cx.simulate_input("shop");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("mem-class-1").is_some());
    assert!(rig.cx.debug_bounds("mem-class-2").is_none(), "String is filtered out");

    click(&mut rig, "mem-class-0");
    let selected = |rig: &Rig| dbg.read_with(&rig.cx, |d, _| d.heap().selected().map(str::to_owned));
    assert_eq!(selected(&rig).as_deref(), Some("shop.Order"));
    rig.cx.simulate_keystrokes("down");
    assert_eq!(selected(&rig).as_deref(), Some("shop.Cart"));
    rig.cx.simulate_keystrokes("up");
    assert_eq!(selected(&rig).as_deref(), Some("shop.Order"));
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(
        dbg.read_with(&rig.cx, |d, _| d.heap().instances_title()).as_deref(),
        Some("Instances of shop.Order (0)"),
        "Enter shows the instances of the selected class"
    );
    rig.until("the host's answer", |cx| {
        dbg.read_with(cx, |d, _| d.heap().instances_note().is_some_and(|n| n.contains("no debug session")))
    });

    let instances = vec![object(0x10), object(0x11)];
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.show_instances("shop.Order".into(), cx);
            let result = JvmInstancesResult::Ready { generation: 3, instances, truncated: false };
            d.instances_loaded("shop.Order".into(), Ok(result), cx);
        })
    });
    rig.cx.run_until_parked();
    assert_eq!(
        dbg.read_with(&rig.cx, |d, _| d.heap().instances_title()).as_deref(),
        Some("Instances of shop.Order (2)")
    );
    assert!(rig.cx.debug_bounds("mem-inst-1").is_some());

    let fields = vec![
        JvmField { name: "id".into(), value: JvmValue::Primitive { type_name: "int".into(), text: "7".into() } },
        JvmField { name: "customer".into(), value: JvmValue::Str { id: 0x20, text: Some("Ann".into()), length: 3 } },
    ];
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.toggle_instance(0, cx);
            d.fields_loaded(0, 0x10, Ok(JvmFieldsResult::Ready { fields }), cx);
        })
    });
    // The host's own answer to that request comes too, and changes nothing.
    for _ in 0..20 {
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    let tree = dbg.read_with(&rig.cx, |d, _| d.heap().instance_rows());
    let tree: Vec<(usize, &str, &str, bool, bool)> =
        tree.iter().map(|(d, n, v, e, o)| (*d, n.as_str(), v.as_str(), *e, *o)).collect();
    assert_eq!(
        tree,
        [
            (0, "", "Order@10", true, true),
            (1, "id", "7", false, false),
            (1, "customer", "\"Ann\"", false, false),
            (0, "", "Order@11", true, false),
        ]
    );
    click(&mut rig, "mem-inst-0");
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.heap().instance_rows().len()), 2, "the row closes");

    // Both rows open before either answer: the first answer moves the second row down.
    let id = |n: &str| JvmField {
        name: "id".into(),
        value: JvmValue::Primitive { type_name: "int".into(), text: n.into() },
    };
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.toggle_instance(0, cx);
            d.toggle_instance(1, cx);
            d.fields_loaded(0, 0x10, Ok(JvmFieldsResult::Ready { fields: vec![id("7")] }), cx);
            d.fields_loaded(1, 0x11, Ok(JvmFieldsResult::Ready { fields: vec![id("8")] }), cx);
        })
    });
    let tree = dbg.read_with(&rig.cx, |d, _| d.heap().instance_rows());
    let tree: Vec<(usize, &str, bool)> = tree.iter().map(|(d, _, v, _, o)| (*d, v.as_str(), *o)).collect();
    assert_eq!(tree, [(0, "Order@10", true), (1, "7", false), (0, "Order@11", true), (1, "8", false)]);
    click(&mut rig, "mem-inst-2");
    click(&mut rig, "mem-inst-0");
    click(&mut rig, "mem-inst-close");
    assert!(dbg.read_with(&rig.cx, |d, _| d.heap().instances_title()).is_none());
}

#[gpui_kit::test]
fn fields_of_two_instances_opened_together_land_under_their_own_rows(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let file = rig.project().join("Main.java");
    std::fs::write(&file, "class Main {}\n").unwrap();
    let dbg = jvm_session(&mut rig, &file);
    let field = |text: &str| {
        vec![JvmField { name: "id".into(), value: JvmValue::Primitive { type_name: "int".into(), text: text.into() } }]
    };
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.show_instances("shop.Order".into(), cx);
            let instances = vec![object(0x10), object(0x11)];
            let result = JvmInstancesResult::Ready { generation: 3, instances, truncated: false };
            d.instances_loaded("shop.Order".into(), Ok(result), cx);
            // Both open before either answer; the first answer pushes the second instance down.
            d.toggle_instance(0, cx);
            d.toggle_instance(1, cx);
            d.fields_loaded(0, 0x10, Ok(JvmFieldsResult::Ready { fields: field("7") }), cx);
            d.fields_loaded(1, 0x11, Ok(JvmFieldsResult::Ready { fields: field("8") }), cx);
        })
    });
    for _ in 0..20 {
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    let tree = dbg.read_with(&rig.cx, |d, _| d.heap().instance_rows());
    let tree: Vec<(usize, &str, &str, bool, bool)> =
        tree.iter().map(|(d, n, v, e, o)| (*d, n.as_str(), v.as_str(), *e, *o)).collect();
    assert_eq!(
        tree,
        [
            (0, "", "Order@10", true, true),
            (1, "id", "7", false, false),
            (0, "", "Order@11", true, true),
            (1, "id", "8", false, false),
        ]
    );
}

const SLEEPER: &str = "package shop;

public class Sleeper {
    public static void main(String[] args) throws Exception {
        Thread worker = new Thread(() -> {
            try {
                Thread.sleep(600000);
            } catch (InterruptedException e) {
            }
        }, \"worker\");
        worker.start(); System.out.println(\"ready\");
        Thread.sleep(600000);
    }
}
";

struct Jvm(Child);

impl Drop for Jvm {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn has(tool: &str) -> bool {
    Command::new(tool).arg("-version").output().is_ok()
}

/// `Thread.print` of a JVM running `Sleeper` from `project`.
fn real_dump(project: &Path, classes: &Path) -> (Jvm, JvmThreadsResult) {
    let source = project.join("src/main/java/shop/Sleeper.java");
    let javac = Command::new("javac").arg("-d").arg(classes).arg(&source).status().unwrap();
    assert!(javac.success());
    let log = std::fs::File::create(classes.join("java.log")).unwrap();
    let jvm = Jvm(Command::new("java")
        .current_dir(classes)
        .arg("-cp")
        .arg(classes)
        .arg("shop.Sleeper")
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap());
    let end = Instant::now() + Duration::from_secs(60);
    // A JVM still starting has no SIGQUIT handler, and the attach request's SIGQUIT would end it.
    while !std::fs::read_to_string(classes.join("java.log")).unwrap_or_default().contains("ready") {
        assert!(Instant::now() < end, "the program did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    loop {
        let result = ide_dap::run_jvm_thread_dump(jvm.0.id(), None);
        if let JvmThreadsResult::Ready { dump } = &result
            && dump.text.contains("Sleeper.main(Sleeper.java:")
            && dump.text.contains("\"worker\"")
        {
            return (jvm, result);
        }
        let pid = jvm.0.id();
        let exe = std::fs::read_link(format!("/proc/{pid}/exe"));
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
        let state = status.lines().find(|l| l.starts_with("State")).unwrap_or_default().to_owned();
        let out = std::fs::read_to_string(classes.join("java.log")).unwrap_or_default();
        assert!(Instant::now() < end, "no thread dump of {pid} ({exe:?}, {state}): {result:?}\n{out}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[gpui_kit::test]
fn thread_dump_of_a_real_jvm_lists_every_thread_with_its_stack(cx: &mut TestAppContext) {
    if !has("javac") || !has("java") {
        eprintln!("no JDK on the PATH: skipped");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let source: PathBuf = rig.project().join("src/main/java/shop/Sleeper.java");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, SLEEPER).unwrap();
    let source = source.canonicalize().unwrap();
    let classes = rig.dir.path().join("classes");
    let (_jvm, result) = real_dump(&rig.project(), &classes);
    let dbg = jvm_session(&mut rig, &source);

    let first = result.clone();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.dump_taken(Ok(result), cx)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("dbg-tab-dump").is_some(), "a Thread Dump tab");
    let (names, states, selected, main_lines) = dbg.read_with(&rig.cx, |d, _| {
        let dump = d.dump().unwrap();
        let t = &dump.threads[dump.selected];
        (
            dump.threads.iter().map(|t| t.name.clone()).collect::<Vec<_>>(),
            dump.threads.iter().map(|t| t.state.clone()).collect::<Vec<_>>(),
            t.name.clone(),
            t.lines.clone(),
        )
    });
    for name in ["main", "worker", "Reference Handler", "Finalizer", "Signal Dispatcher"] {
        assert!(names.iter().any(|n| n == name), "{name} in {names:?}");
    }
    assert!(names.len() >= 8, "{names:?}");
    assert_eq!(selected, "main", "the main thread is shown first");
    assert!(states[names.iter().position(|n| n == "main").unwrap()].starts_with("TIMED_WAITING"));
    for i in 0..names.len() {
        assert!(rig.cx.debug_bounds(sel(format!("dump-thread-{i}"))).is_some(), "thread row {i}");
    }

    let at = main_lines.iter().position(|l| l.contains("shop.Sleeper.main(Sleeper.java:")).expect("main's frame");
    let line: u32 = main_lines[at].rsplit(':').next().unwrap().trim_end_matches(')').parse().unwrap();
    assert_eq!(line, 12);
    click(&mut rig, sel(format!("dump-link-{at}")));
    let ws = rig.ws.clone();
    rig.until("Sleeper.java at the frame's line", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path == source && v.cursor(cx).line == line - 1
            })
        })
    });

    // The list takes Up and Down once a row has the focus.
    let worker = names.iter().position(|n| n == "worker").unwrap();
    click(&mut rig, "dump-thread-0");
    for _ in 0..worker {
        rig.cx.simulate_keystrokes("down");
    }
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.dump().unwrap().selected), worker);
    let lines = dbg.read_with(&rig.cx, |d, _| d.dump().unwrap().threads[d.dump().unwrap().selected].lines.clone());
    assert!(lines.iter().any(|l| l.contains("shop.Sleeper.lambda$main$0(Sleeper.java:7)")), "{lines:?}");

    // The filter looks into the stacks, and the list keeps to the threads it shows.
    click(&mut rig, "dump-filter");
    rig.cx.simulate_input("shop.sleeper.lambda");
    rig.cx.run_until_parked();
    let rows = |rig: &common::Rig| dbg.read_with(&rig.cx, |d, _| d.dump_rows());
    assert_eq!(rows(&rig), (vec![vec![worker]], Some(0)));
    assert!(rig.cx.debug_bounds("dump-thread-0").is_none());
    click(&mut rig, "dump-filter");
    rig.cx.simulate_keystrokes(if common::UNDO.starts_with("cmd-") { "cmd-a backspace" } else { "ctrl-a backspace" });
    rig.cx.run_until_parked();
    assert_eq!(rows(&rig).0.len(), names.len());

    // Two threads doing the same are one row once merged.
    let twice = "\"a\" #1\n   java.lang.Thread.State: RUNNABLE\n\tat x.Y.z(Y.java:1)\n\n\"b\" #2\n   java.lang.Thread.State: RUNNABLE\n\tat x.Y.z(Y.java:1)\n";
    let mut result = first.clone();
    let JvmThreadsResult::Ready { dump } = &mut result else { unreachable!() };
    dump.text = twice.into();
    dump.virtual_json = None;
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.dump_taken(Ok(result), cx)));
    rig.cx.run_until_parked();
    assert_eq!(rows(&rig).0, [[0], [1]]);
    click(&mut rig, "dump-merge");
    assert_eq!(rows(&rig).0, [[0, 1]]);
    assert!(rig.cx.debug_bounds("dump-similar-0").is_some());
    click(&mut rig, "dump-merge");

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.dump_taken(Ok(first), cx)));
    rig.cx.run_until_parked();
    click(&mut rig, "dump-copy");
    let copied = rig.cx.read_from_clipboard().and_then(|c: ClipboardItem| c.text()).unwrap_or_default();
    assert!(copied.contains("Full thread dump") && copied.contains("\"worker\""));
    click(&mut rig, "dump-close");
    assert!(dbg.read_with(&rig.cx, |d, _| d.dump().is_none()));
    assert!(rig.cx.debug_bounds("dbg-tab-dump").is_none());
}
