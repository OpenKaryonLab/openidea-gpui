//! Run with Profiler with the profilers of this machine: a Python script under cProfile and a Node.js script under
//! `node --cpu-prof` run in the Run tool window and open in a Profiler tab (flame graph, call tree, method list) whose
//! frames open their source. A saved `.cpuprofile` opens the same way, and a JVM or Gradle run without async-profiler
//! gets the install balloon.
#![cfg(unix)]

mod common;

use common::{Rig, rig};
use gpui_kit::{Entity, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use ide_gpui::profiler::{self, Pane, ProfilerView};
use ide_gpui::workspace::Workspace;
use ide_profiler::ProfileMode;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::process::Command;

const SCRIPT: &str = "def fib(n):
    return n if n < 2 else fib(n - 1) + fib(n - 2)


def work():
    total = 0
    for _ in range(4):
        total += fib(20)
    return total


if __name__ == \"__main__\":
    print(work())
";

const NODE: &str = "function spin(n) {
  let x = 0;
  for (let i = 0; i < n; i++) x += Math.sqrt(i) % 7;
  return x;
}

function main() {
  let t = 0;
  const end = Date.now() + 400;
  while (Date.now() < end) t += spin(200000);
  console.log(t > 0);
}

main();
";

fn has(tool: &str, flag: &str) -> bool {
    Command::new(tool).arg(flag).output().is_ok_and(|o| o.status.success())
}

fn sel(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

fn config(name: &str, command: &str, args: &[&str], cwd: &Path) -> RunConfig {
    RunConfig {
        id: name.into(),
        name: name.into(),
        kind: "shell".into(),
        command: command.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        cwd: Some(cwd.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// The Profiler tabs, oldest first.
fn profiler_tabs(ws: &Entity<Workspace>, cx: &mut gpui_kit::VisualTestContext) -> Vec<Entity<ProfilerView>> {
    let editors = ws.read_with(cx, |w, _| w.editors().clone());
    editors.read_with(cx, |a, _| {
        a.view_tabs()
            .into_iter()
            .filter(|t| t.key.starts_with("profile:"))
            .filter_map(|t| t.view.downcast().ok())
            .collect()
    })
}

/// The Profiler tab that opens next, once it is there.
fn profiler_tab(rig: &mut Rig) -> Entity<ProfilerView> {
    let before = profiler_tabs(&rig.ws, &mut rig.cx).len();
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let count = |cx: &mut gpui_kit::VisualTestContext| {
        editors.read_with(cx, |a, _| a.view_tabs().iter().filter(|t| t.key.starts_with("profile:")).count())
    };
    rig.until("the Profiler tab", |cx| count(cx) > before);
    rig.cx.run_until_parked();
    profiler_tabs(&rig.ws, &mut rig.cx).pop().unwrap()
}

/// Brings the Profiler tab back in front of the source it opened.
fn front(rig: &mut Rig) {
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| {
            w.editors().update(cx, |a, cx| {
                let tab = a.view_tabs().into_iter().find(|t| t.key.starts_with("profile:")).unwrap();
                a.open_view(tab, cx);
            })
        })
    });
    rig.cx.run_until_parked();
}

fn click(rig: &mut Rig, selector: &'static str, clicks: usize) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    for _ in 0..clicks {
        rig.cx.simulate_click(at, Modifiers::default());
    }
    rig.cx.run_until_parked();
}

/// What the platform sends for a double click: a press counted once, then one counted twice.
fn double_click(rig: &mut Rig, selector: &'static str) {
    let position = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    for click_count in [1, 2] {
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        rig.cx.simulate_event(MouseDownEvent { position, button, modifiers, click_count, first_mouse: false });
        rig.cx.simulate_event(MouseUpEvent { position, button, modifiers, click_count });
    }
    rig.cx.run_until_parked();
}

fn editor_at(rig: &mut Rig, file: &Path, line: u32) {
    let ws = rig.ws.clone();
    let file = file.to_path_buf();
    rig.until("the frame's source", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path == file && v.cursor(cx).line == line
            })
        })
    });
}

fn write(rig: &Rig, name: &str, text: &str) -> PathBuf {
    let path = rig.project().join(name);
    std::fs::write(&path, text).unwrap();
    path.canonicalize().unwrap()
}

#[gpui_kit::test]
fn a_python_run_under_cprofile_opens_in_the_profiler_tab(cx: &mut TestAppContext) {
    if !has("python3", "--version") {
        eprintln!("no python3: skipped");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let script = write(&rig, "main.py", SCRIPT);
    let project = rig.project().canonicalize().unwrap();
    let run = config("main", "python3", &["main.py"], &project);
    assert!(profiler::supports(&run));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| profiler::run(w, run, ProfileMode::Cpu, cx)));
    let view = profiler_tab(&mut rig);

    let (name, fib, methods) = view.read_with(&rig.cx, |v, _| {
        let p = v.profile();
        // The outermost call of fib: the one work makes.
        let fib = (0..p.nodes.len() as u32)
            .filter(|&n| v.name(n).contains("fib"))
            .min_by_key(|&n| profiler::flame(p, 0).iter().find(|b| b.node == n).map_or(usize::MAX, |b| b.depth))
            .expect("fib in the call tree");
        let methods: Vec<String> = p.methods.iter().map(|m| p.frames[m.frame as usize].name.clone()).collect();
        (p.profiler.clone(), fib, methods)
    });
    assert_eq!(name, "cProfile");
    assert!(methods.first().is_some_and(|m| m.contains("fib")), "fib spends the most: {methods:?}");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.pane()), Pane::Flame);

    // A double click (two presses, the second counted as such) zooms into a frame of the flame
    // graph without opening its source; Escape goes back to the whole run.
    double_click(&mut rig, sel(format!("prof-box-{fib}")));
    rig.cx.executor().advance_clock(profiler::DOUBLE_CLICK * 2);
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, _| v.zoom()), fib);
    assert!(rig.cx.debug_bounds(sel(format!("prof-box-{fib}"))).is_some(), "the profiler stays in front");
    assert!(rig.cx.debug_bounds("prof-reset").is_some());
    rig.cx.simulate_keystrokes("escape");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.zoom()), 0);

    // A single click opens the frame's function once no second click follows.
    click(&mut rig, sel(format!("prof-box-{fib}")), 1);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.selected()), Some(fib));
    rig.cx.executor().advance_clock(profiler::DOUBLE_CLICK * 2);
    editor_at(&mut rig, &script, 0);
    front(&mut rig);

    // The call tree opens along the hot path down to work and fib.
    click(&mut rig, "prof-tab-tree", 1);
    let rows: Vec<String> =
        view.read_with(&rig.cx, |v, _| v.rows().iter().map(|(n, _)| v.name(*n).to_owned()).collect());
    let work = rows.iter().position(|r| r.contains("work")).expect("work in the tree");
    assert!(rows[work + 1..].iter().any(|r| r.contains("fib")), "{rows:?}");
    assert!(rig.cx.debug_bounds("prof-row-0").is_some());

    // Focus on Subtree of a row's menu shows that call alone with its callees; Escape shows the whole tree.
    let all = view.read_with(&rig.cx, |v, _| v.rows());
    let at = rig.cx.debug_bounds(sel(format!("prof-row-{work}"))).unwrap().center();
    rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    click(&mut rig, "prof-menu-0", 1);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.focused()), Some(all[work].0));
    let shown = view.read_with(&rig.cx, |v, _| v.rows());
    assert_eq!(shown[0], (all[work].0, 0));
    assert!(shown.len() > 1 && shown[1..].iter().all(|r| r.1 > 0), "{shown:?}");
    assert!(rig.cx.debug_bounds("prof-reset-focus").is_some());
    rig.cx.simulate_keystrokes("escape");
    assert_eq!(view.read_with(&rig.cx, |v, _| (v.focused(), v.rows().len())), (None, all.len()));

    // The method list, heaviest first; Enter opens the selected method.
    front(&mut rig);
    click(&mut rig, "prof-tab-methods", 1);
    click(&mut rig, "prof-method-0", 1);
    rig.cx.simulate_keystrokes("enter");
    editor_at(&mut rig, &script, 0);
}

#[gpui_kit::test]
fn a_node_run_and_a_saved_cpuprofile_open_in_the_profiler_tab(cx: &mut TestAppContext) {
    if !has("node", "--version") {
        eprintln!("no node: skipped");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let script = write(&rig, "index.js", NODE);
    let project = rig.project().canonicalize().unwrap();
    let run = config("index", "node", &["index.js"], &project);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| profiler::run(w, run, ProfileMode::Cpu, cx)));
    let view = profiler_tab(&mut rig);
    let spin = view.read_with(&rig.cx, |v, _| {
        let p = v.profile();
        assert_eq!(p.profiler, "node --cpu-prof");
        let m = p.methods.iter().find(|m| p.frames[m.frame as usize].name.contains("spin")).expect("spin");
        let f = &p.frames[m.frame as usize];
        assert_eq!(f.file.as_deref(), Some(script.as_path()));
        f.line
    });
    assert_eq!(spin, Some(0));

    // A snapshot written outside the IDE opens from File › Open Profiler Snapshot.
    let dir = rig.dir.path().join("snapshots");
    let ok = Command::new("node")
        .arg("--cpu-prof")
        .arg(format!("--cpu-prof-dir={}", dir.display()))
        .arg(&script)
        .current_dir(&project)
        .status()
        .unwrap();
    assert!(ok.success());
    let saved = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).next().expect("a .cpuprofile");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| profiler::open_snapshot(w, saved, cx)));
    let view = profiler_tab(&mut rig);
    let names: Vec<String> =
        view.read_with(&rig.cx, |v, _| v.profile().frames.iter().map(|f| f.name.clone()).collect());
    assert!(names.iter().any(|n| n.contains("spin")), "{names:?}");
}

#[gpui_kit::test]
fn an_npm_script_profiles_its_node_process_and_a_cpuprofile_opens_from_the_project_tree(cx: &mut TestAppContext) {
    if !has("npm", "--version") {
        eprintln!("no npm: skipped");
        return;
    }
    let mut rig = rig(cx);
    rig.trust();
    let script = write(&rig, "index.js", NODE);
    write(&rig, "package.json", r#"{"name": "p", "scripts": {"start": "node index.js"}}"#);
    let project = rig.project().canonicalize().unwrap();
    let run = config("start", "npm", &["run", "start"], &project);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| profiler::run(w, run, ProfileMode::Cpu, cx)));
    let view = profiler_tab(&mut rig);
    let top = view.read_with(&rig.cx, |v, _| {
        let p = v.profile();
        let m = p.methods.iter().find(|m| p.frames[m.frame as usize].name.contains("spin")).expect("spin");
        p.frames[m.frame as usize].file.clone()
    });
    assert_eq!(top.as_deref(), Some(script.as_path()), "the project's frame, through npm");
    let top = top_project_frame(&view, &rig, &project);
    assert_eq!(top, ("spin".to_owned(), 0), "the script's own hot function is the top project frame");

    let dir = rig.project().join("profiles");
    let ok = Command::new("node")
        .arg("--cpu-prof")
        .arg(format!("--cpu-prof-dir={}", dir.display()))
        .arg(&script)
        .current_dir(&project)
        .status()
        .unwrap();
    assert!(ok.success());
    let saved = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).next().expect("a .cpuprofile");
    let before = profiler_tabs(&rig.ws, &mut rig.cx).len();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|_, cx| tree.update(cx, |_, cx| cx.emit(ide_gpui::tree::TreeEvent::Open(saved.clone()))));
    rig.cx.run_until_parked();
    let ws = rig.ws.clone();
    rig.until("the snapshot's tab", |cx| profiler_tabs(&ws, cx).len() == before + 1);
    let opened = profiler_tabs(&rig.ws, &mut rig.cx).pop().unwrap();
    assert_eq!(top_project_frame(&opened, &rig, &project), ("spin".to_owned(), 0), "the saved profile too");
}

/// The project frame that spent the most time itself, the top project row of the method list: its name and 0-based line.
fn top_project_frame(view: &Entity<ProfilerView>, rig: &Rig, project: &Path) -> (String, u32) {
    view.read_with(&rig.cx, |v, _| {
        let p = v.profile();
        let frame = |m: &&ide_profiler::MethodStat| &p.frames[m.frame as usize];
        let mut own: Vec<_> =
            p.methods.iter().filter(|m| frame(m).file.as_deref().is_some_and(|f| f.starts_with(project))).collect();
        own.sort_by(|a, b| b.self_weight.total_cmp(&a.self_weight));
        let top = frame(own.first().expect("a project frame"));
        (top.name.clone(), top.line.unwrap_or_default())
    })
}

#[gpui_kit::test]
fn a_jvm_or_gradle_run_without_async_profiler_offers_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    rig.trust();
    let project = rig.project().canonicalize().unwrap();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    for run in
        [config("App", "java", &["-cp", "build", "App"], &project), config("run", "./gradlew", &["run"], &project)]
    {
        let before = overlay.read_with(&rig.cx, |o, _| o.log().len());
        rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| profiler::run(w, run, ProfileMode::Cpu, cx)));
        rig.until("the balloon", |cx| overlay.read_with(cx, |o, _| o.log().len() > before));
        let (text, actions) = overlay.read_with(&rig.cx, |o, _| {
            let e = o.log().last().unwrap();
            (e.text.clone(), e.actions.iter().map(|a| a.0).collect::<Vec<_>>())
        });
        assert!(text.starts_with("async-profiler is not installed."), "{text}");
        assert_eq!(actions, ["Open Download Page"]);
    }
    let build = config("build", "./gradlew", &["build"], &project);
    assert!(!profiler::supports(&build), "a Gradle build that starts no application JVM");
}
