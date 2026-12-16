//! The Rust console (View › Rust Console): a fake `evcxr` shell script that keeps its values, prints `>> `, and
//! goes on after an error stands in for the tool; one test runs the real evcxr when it is installed.
//!
//! The tests change `PATH` and `CARGO_HOME`: run them one at a time, `cargo test -p ide-gpui --test rust_console --
//! --test-threads 1`.
#![cfg(unix)]

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::evcxr::{CONFIG_ID, ExecuteSelectionInRustConsole, RestartRustConsole, RunRustConsole};
use ide_gpui::run::Run;
use std::ffi::OsString;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

/// A line editor in miniature: it turns bracketed paste on once `go` exists and off while it evaluates a line, keeps its
/// values, answers an error and goes on. `slow` evaluates until the file `release` appears. A snippet submitted line by
/// line is a parse error; a pasted one has its whitespace collapsed.
fn fake(go: &Path) -> String {
    format!(
        r#"#!/bin/sh
ESC=$(printf '\033')
TAB=$(printf '\t')
x=
printf 'fake evcxr\n'
while [ ! -f '{}' ]; do sleep 0.05; done
printf '\033[?2004h>> '
while IFS= read -r line; do
  case "$line" in
    *"$ESC[200~"*)
      block=${{line#*"$ESC[200~"}}
      while :; do
        case "$block" in *"$ESC[201~"*) break ;; esac
        IFS= read -r more || break
        block="$block $more"
      done
      block=${{block%%"$ESC[201~"*}}
      case "$block" in *"$TAB"*) echo 'tab in paste' ;; esac
      line=$(printf '%s' "$block" | tr -s '[:space:]' ' ')
      line=${{line% }} ;;
  esac
  printf '\033[?2004l'
  case "$line" in
    "") ;;
    "slow") while [ ! -f '{}' ]; do sleep 0.05; done; echo 'slow done' ;;
    "let x = 4321;") x=4321 ;;
    "let w = x + 1;") w=$((x + 1)) ;;
    "w") echo "w=$w" ;;
    "x * 2") if [ -n "$x" ]; then echo $((x * 2)); else echo 'error: cannot find value x'; fi ;;
    *) echo "error: cannot parse: $line" ;;
  esac
  printf '\033[?2004h>> '
done
"#,
        go.display(),
        go.with_file_name("release").display()
    )
}

static ENV: Mutex<()> = Mutex::new(());

/// `PATH` and `CARGO_HOME` for one test, restored when dropped; one test at a time holds it.
struct Env {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl Env {
    fn new() -> Self {
        Self { _lock: ENV.lock().unwrap_or_else(|e| e.into_inner()), saved: Vec::new() }
    }

    fn set(&mut self, name: &'static str, value: impl AsRef<std::ffi::OsStr>) {
        self.saved.push((name, std::env::var_os(name)));
        // SAFETY: the tests of this binary run one at a time (`--test-threads 1`) and hold `ENV`.
        unsafe { std::env::set_var(name, value) };
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        for (name, old) in self.saved.drain(..).rev() {
            // SAFETY: as in `set`.
            unsafe {
                match old {
                    Some(v) => std::env::set_var(name, v),
                    None => std::env::remove_var(name),
                }
            }
        }
    }
}

/// A trusted Cargo project with a Rust file of two lines; `fake` puts its script first on `PATH` as `evcxr`.
fn console_rig(cx: &mut TestAppContext, env: &mut Env, fake: Option<fn(&Path) -> String>) -> Rig {
    let mut rig = restricted_rig(cx, env, fake);
    rig.trust();
    rig
}

/// [`console_rig`] before anybody trusted the project.
fn restricted_rig(cx: &mut TestAppContext, env: &mut Env, fake: Option<fn(&Path) -> String>) -> Rig {
    rig_prepared(cx, &[], false, |project| {
        std::fs::write(project.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n").unwrap();
        std::fs::write(project.join("sample.rs"), "let w = x\n\t+ 1;\n").unwrap();
        if let Some(fake) = fake {
            use std::os::unix::fs::PermissionsExt;
            let outside = project.parent().unwrap();
            let bin = outside.join("tools");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::write(bin.join("evcxr"), fake(&outside.join("go"))).unwrap();
            std::fs::set_permissions(bin.join("evcxr"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let path = std::env::var_os("PATH").unwrap_or_default();
            env.set("PATH", std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&path))).unwrap());
        }
    })
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

/// The console's tab once its terminal takes pasted text: the tab and its process.
fn console_ready(rig: &mut Rig, other_than: Option<ide_core::RunId>) -> (usize, ide_core::RunId) {
    let run = run(rig);
    let r = run.clone();
    rig.until("the console", move |cx| {
        r.read_with(cx, |r, cx| {
            r.paste_ready_tab(CONFIG_ID, cx).and_then(|t| r.run_id(t)).is_some_and(|id| Some(id) != other_than)
        })
    });
    run.read_with(&rig.cx, |r, cx| {
        let tab = r.paste_ready_tab(CONFIG_ID, cx).unwrap();
        (tab, r.run_id(tab).unwrap())
    })
}

fn text(rig: &Rig, tab: usize) -> String {
    run(rig).read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text().to_string()).unwrap_or_default())
}

fn console_shows(rig: &mut Rig, tab: usize, what: &'static str) {
    console_shows_times(rig, tab, what, 1);
}

fn console_shows_times(rig: &mut Rig, tab: usize, what: &'static str, times: usize) {
    let run = run(rig);
    rig.until(what, move |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        run.read_with(cx, |r, cx| r.view(tab).is_some_and(|v| v.read(cx).text().matches(what).count() >= times))
    });
}

fn send(rig: &mut Rig, tab: usize, input: &str) {
    let run = run(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.send_input(tab, input.into(), cx)));
}

fn evcxr_path() -> Option<std::path::PathBuf> {
    let home = std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::home_dir().map(|h| h.join(".cargo")));
    ide_gpui::evcxr::find(&ide_core::tool_path::search_path(), home.as_deref())
}

#[gpui_kit::test]
fn the_console_keeps_values_survives_an_error_takes_a_pasted_selection_restarts_and_stops(cx: &mut TestAppContext) {
    let mut env = Env::new();
    let mut rig = console_rig(cx, &mut env, Some(fake));
    rig.cx.dispatch_action(RunRustConsole);
    let run = run(&rig);

    // The command line is printed, but the editor is not up until it turns bracketed paste on.
    let r = run.clone();
    rig.until("the banner", move |cx| r.read_with(cx, |r, cx| r.ready_tab(CONFIG_ID, cx).is_some()));
    assert!(run.read_with(&rig.cx, |r, cx| r.paste_ready_tab(CONFIG_ID, cx).is_none()));
    std::fs::write(rig.dir.path().join("go"), "").unwrap();
    let (tab, first) = console_ready(&mut rig, None);
    let config = run.read_with(&rig.cx, |r, _| r.selected_config().cloned());
    assert!(config.is_none_or(|c| c.id != CONFIG_ID), "the console is no saved configuration");

    send(&mut rig, tab, "let x = 4321;\r");
    send(&mut rig, tab, "x * 2\r");
    console_shows(&mut rig, tab, "8642");

    // A compiler error leaves the session usable.
    send(&mut rig, tab, "let = ;\r");
    console_shows(&mut rig, tab, "error: cannot parse");
    send(&mut rig, tab, "x * 2\r");
    console_shows_times(&mut rig, tab, "8642", 2);

    // Nothing is sent until the action runs: a method chain over two lines, with a tab, as one paste.
    assert!(!text(&rig, tab).contains("tab in paste"));
    let file = rig.project().join("sample.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the file", move |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let all = view.read_with(&rig.cx, |v, cx| v.state.read(cx).text().to_string().len());
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(0..all, cx))));
    rig.cx.dispatch_action(ExecuteSelectionInRustConsole);
    console_shows(&mut rig, tab, "tab in paste");
    send(&mut rig, tab, "w\r");
    console_shows(&mut rig, tab, "w=4322");
    assert_eq!(text(&rig, tab).matches("error: cannot parse").count(), 1, "the snippet was not split into lines");
    let active = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).path.clone());
    assert!(active.ends_with("sample.rs"), "the editor keeps the focus");

    // Restart clears the values.
    rig.cx.dispatch_action(RestartRustConsole);
    let (tab, second) = console_ready(&mut rig, Some(first));
    assert_ne!(first, second);
    send(&mut rig, tab, "x * 2\r");
    console_shows(&mut rig, tab, "error: cannot find value x");
    assert!(!text(&rig, tab).contains("8642"));

    // One Stop ends it.
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(tab, cx)));
    rig.until("the end", |cx| run.read_with(cx, |r, _| !r.is_running(CONFIG_ID)));
}

#[gpui_kit::test]
fn a_missing_evcxr_is_told_and_nothing_starts(cx: &mut TestAppContext) {
    let mut env = Env::new();
    let home = tempfile::tempdir().unwrap();
    env.set("PATH", "");
    env.set("CARGO_HOME", home.path());
    if evcxr_path().is_some() {
        return eprintln!("skipped: evcxr is found in a standard folder");
    }
    let mut rig = console_rig(cx, &mut env, None);
    rig.cx.dispatch_action(RunRustConsole);
    let ws = rig.ws.clone();
    rig.until("the message", move |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text == ide_gpui::evcxr::MISSING))
    });
    assert!(!run(&rig).read_with(&rig.cx, |r, _| r.is_running(CONFIG_ID)));
}

#[gpui_kit::test]
fn the_real_evcxr_evaluates_a_value_defined_before(cx: &mut TestAppContext) {
    let mut env = Env::new();
    if evcxr_path().is_none() {
        return eprintln!("skipped: evcxr is not installed");
    }
    let mut rig = console_rig(cx, &mut env, None);
    rig.cx.dispatch_action(RunRustConsole);
    let (tab, _) = console_ready(&mut rig, None);
    let on_a_line = |rig: &mut Rig, what: &'static str| {
        let run = run(rig);
        rig.until(what, move |cx| {
            cx.executor().advance_clock(std::time::Duration::from_millis(100));
            run.read_with(cx, |r, cx| r.view(tab).is_some_and(|v| v.read(cx).text().lines().any(|l| l.trim() == what)))
        });
    };
    send(&mut rig, tab, "\x1b[200~let x = 21;\x1b[201~\r");
    send(&mut rig, tab, "\x1b[200~x * 2\x1b[201~\r");
    on_a_line(&mut rig, "42");
    send(&mut rig, tab, "\x1b[200~let = ;\x1b[201~\r");
    send(&mut rig, tab, "\x1b[200~x * 3\x1b[201~\r");
    on_a_line(&mut rig, "63");
}

/// Sets the active editor's selection and runs Execute Selection in Rust Console.
fn execute(rig: &mut Rig, range: std::ops::Range<usize>) {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(range, cx))));
    rig.cx.dispatch_action(ExecuteSelectionInRustConsole);
}

fn open_sample(rig: &mut Rig) {
    let file = rig.project().join("sample.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the file", move |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
}

/// Waits `ms` of the console's clock, for what must not happen.
fn settle(rig: &mut Rig, ms: u64) {
    for _ in 0..ms / 50 {
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn busy(rig: &mut Rig, tab: usize) {
    send(rig, tab, "\x1b[200~slow\x1b[201~\r");
    let run = run(rig);
    rig.until("the console is busy", move |cx| run.read_with(cx, |r, cx| r.paste_ready_tab(CONFIG_ID, cx).is_none()));
}

fn release(rig: &Rig) {
    std::fs::write(rig.dir.path().join("release"), "").unwrap();
}

#[gpui_kit::test]
fn selections_executed_while_it_is_busy_arrive_in_order_once_it_is_ready(cx: &mut TestAppContext) {
    let mut env = Env::new();
    let mut rig = console_rig(cx, &mut env, Some(fake));
    rig.cx.dispatch_action(RunRustConsole);
    std::fs::write(rig.dir.path().join("go"), "").unwrap();
    let (tab, _) = console_ready(&mut rig, None);
    open_sample(&mut rig);
    busy(&mut rig, tab);
    execute(&mut rig, 0..9);
    execute(&mut rig, 11..15);
    settle(&mut rig, 300);
    assert!(!text(&rig, tab).contains("cannot parse"), "nothing is sent while it evaluates");
    release(&rig);
    console_shows(&mut rig, tab, "parse: + 1;");
    let out = text(&rig, tab);
    let at = |what: &str| out.find(what).unwrap_or_else(|| panic!("{what}\n{out}"));
    assert!(at("slow done") < at("parse: let w = x") && at("parse: let w = x") < at("parse: + 1;"), "{out}");
    assert_eq!(out.matches("parse: let w = x").count(), 1, "{out}");
}

#[gpui_kit::test]
fn a_restart_drops_the_selection_that_waited_for_the_old_session(cx: &mut TestAppContext) {
    let mut env = Env::new();
    let mut rig = console_rig(cx, &mut env, Some(fake));
    rig.cx.dispatch_action(RunRustConsole);
    std::fs::write(rig.dir.path().join("go"), "").unwrap();
    let (tab, first) = console_ready(&mut rig, None);
    open_sample(&mut rig);
    busy(&mut rig, tab);
    execute(&mut rig, 0..9);
    rig.cx.dispatch_action(RestartRustConsole);
    release(&rig);
    let (tab, second) = console_ready(&mut rig, Some(first));
    assert_ne!(first, second);
    settle(&mut rig, 600);
    send(&mut rig, tab, "x * 2\r");
    console_shows(&mut rig, tab, "error: cannot find value x");
    assert!(!text(&rig, tab).contains("cannot parse"), "the new session did not run it: {}", text(&rig, tab));
}

#[gpui_kit::test]
fn a_selection_refused_in_a_restricted_project_does_not_run_once_it_is_trusted(cx: &mut TestAppContext) {
    let mut env = Env::new();
    let mut rig = restricted_rig(cx, &mut env, Some(fake));
    open_sample(&mut rig);
    execute(&mut rig, 0..9);
    settle(&mut rig, 300);
    assert!(!run(&rig).read_with(&rig.cx, |r, _| r.is_running(CONFIG_ID)));
    rig.trust();
    rig.cx.dispatch_action(RunRustConsole);
    std::fs::write(rig.dir.path().join("go"), "").unwrap();
    let (tab, _) = console_ready(&mut rig, None);
    settle(&mut rig, 600);
    send(&mut rig, tab, "x * 2\r");
    console_shows(&mut rig, tab, "error: cannot find value x");
    assert!(!text(&rig, tab).contains("cannot parse"), "{}", text(&rig, tab));
}

/// Types at the end of the sample so that the editor has something to save.
fn make_dirty(rig: &mut Rig) {
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_cursor_position(gpui_kit::component::input::Position::new(2, 0), window, cx);
            s.insert("x".to_owned(), window, cx)
        })
    });
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    assert!(editors.read_with(&rig.cx, |e, cx| !e.to_save(cx).is_empty()), "the file is unsaved");
}

#[gpui_kit::test]
fn a_launch_that_saves_first_still_runs_its_selection(cx: &mut TestAppContext) {
    let mut env = Env::new();
    let mut rig = console_rig(cx, &mut env, Some(fake));
    open_sample(&mut rig);
    make_dirty(&mut rig);
    execute(&mut rig, 0..9);
    std::fs::write(rig.dir.path().join("go"), "").unwrap();
    let (tab, _) = console_ready(&mut rig, None);
    console_shows(&mut rig, tab, "parse: let w = x");
}

#[gpui_kit::test]
fn an_abandoned_launch_does_not_swallow_the_next_selection(cx: &mut TestAppContext) {
    let mut env = Env::new();
    let mut rig = console_rig(cx, &mut env, Some(fake));
    open_sample(&mut rig);
    make_dirty(&mut rig);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(0..9, cx))));
    rig.cx.update(|_, cx| rig.ws.update(cx, ide_gpui::evcxr::execute_selection));
    // Another operation that waits for the save takes the place of the launch's.
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.cx.update(|_, cx| editors.update(cx, |e, cx| e.save_all_then(|_, _| {}, cx)));
    rig.cx.run_until_parked();
    assert!(!run(&rig).read_with(&rig.cx, |r, _| r.is_running(CONFIG_ID)), "the launch was abandoned");
    let ws = rig.ws.clone();
    rig.until("the message", move |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text.contains("ended before")))
    });

    std::fs::write(rig.dir.path().join("go"), "").unwrap();
    execute(&mut rig, 11..15);
    let (tab, _) = console_ready(&mut rig, None);
    console_shows(&mut rig, tab, "parse: + 1;");
    assert!(!text(&rig, tab).contains("parse: let w = x"), "{}", text(&rig, tab));
}
