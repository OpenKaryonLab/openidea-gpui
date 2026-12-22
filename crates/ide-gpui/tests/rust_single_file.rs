//! A Rust file outside any Cargo package, run by the Run tool window with the real `rustc`: the before launch step
//! compiles it into a folder of its own in the run cache, then the binary runs, and the folder goes with the run.
//!
//! Skipped where `rustc` is not on PATH: `cargo test -p ide-gpui --test rust_single_file`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::run::Run;
use ide_gpui::testtree::{CargoParser, Counts, Results, rerun_failed};
use ide_gpui::{links, targets};
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The tests share the run cache and the process id its folders are named by.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

const HELLO: &[u8] = b"fn main() {\n    let args: Vec<String> = std::env::args().skip(1).collect();\n    \
                       println!(\"hello from rustc: {}\", args.join(\",\"));\n}\n";

const UNITS: &[u8] = b"#[test]\nfn adds() {\n    assert_eq!(1 + 1, 2);\n}\n\n#[test]\nfn fails() {\n    \
                       assert_eq!(1 + 1, 3);\n}\n";

const SLEEPER: &[u8] = b"fn main() {\n    println!(\"up {}\", std::env::current_exe().unwrap().display());\n    \
                         std::thread::sleep(std::time::Duration::from_secs(120));\n}\n";

fn has_rustc() -> bool {
    ide_core::process::find_executable("rustc", &ide_core::tool_path::search_path()).is_some()
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    rig.until(what, |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        done(cx)
    });
}

fn project(rig: &Rig) -> PathBuf {
    dunce::canonicalize(rig.project()).unwrap()
}

/// The configuration the play icon of `main` (or the whole-file icon of a test-only file) of `rel` runs.
fn config_of(rig: &Rig, rel: &str) -> RunConfig {
    let file = project(rig).join(rel);
    let text = std::fs::read_to_string(&file).unwrap();
    let found = targets::find_at(&file, rel, &text);
    let target = found
        .iter()
        .find(|t| t.kind == targets::Kind::Main)
        .cloned()
        .or_else(|| targets::loose_whole(&found, &file, true))
        .expect("a play icon");
    targets::config(&target, &file, rel).unwrap()
}

fn text_of(rig: &Rig, tab: usize) -> String {
    run(rig).read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default())
}

fn launches(rig: &Rig) -> usize {
    run(rig).read_with(&rig.cx, |r, _| r.launches())
}

/// Starts `config`; the tab of the process that starts last, once `ready` holds for its text.
fn start_until(rig: &mut Rig, config: &RunConfig, ready: impl Fn(&str, Option<Option<i32>>) -> bool) -> usize {
    let (before, run) = (launches(rig), run(rig));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    let mut tab = None;
    until(rig, &format!("{} to start", config.name), |cx| {
        run.read_with(cx, |r, cx| {
            tab = (0..r.tab_count()).rev().find(|&t| {
                let text = r.view(t).map(|v| v.read(cx).text()).unwrap_or_default();
                r.launches() > before && ready(&text, r.exit_code(t))
            });
            tab.is_some()
        })
    });
    tab.unwrap()
}

/// Runs `config` to its end: the tab and the exit code.
fn run_to_end(rig: &mut Rig, config: &RunConfig) -> (usize, Option<i32>, String) {
    let name = config.name.clone();
    let tab = {
        let run = run(rig);
        let before = launches(rig);
        rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
        let mut tab = None;
        until(rig, &format!("{name} to end"), |cx| {
            run.read_with(cx, |r, _| {
                tab = (0..r.tab_count()).rev().find(|&t| r.tab_name(t) == Some(name.as_str()));
                // The compile step and then the program.
                r.launches() >= before + 2 && tab.is_some_and(|t| r.exit_code(t).is_some())
            })
        });
        tab.unwrap()
    };
    let code = run(rig).read_with(&rig.cx, |r, _| r.exit_code(tab)).flatten();
    (tab, code, text_of(rig, tab))
}

/// The folders this process made in the run cache and has not removed.
fn our_folders() -> Vec<String> {
    let prefix = format!("rustc-run-{}-", std::process::id());
    let Ok(entries) = std::fs::read_dir(ide_sdk::locate::compile_dir().unwrap()) else { return Vec::new() };
    let names = entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned());
    names.filter(|n| n.starts_with(&prefix)).collect()
}

fn no_folders_left(rig: &mut Rig) {
    until(rig, "the run cache to be empty of our folders", |_| our_folders().is_empty());
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn tree(output: &str) -> Results {
    let mut parser = CargoParser::default();
    let mut results = Results::default();
    for line in output.lines() {
        results.apply(parser.feed(line));
    }
    results
}

fn rig_of(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    rig
}

#[gpui_kit::test]
fn a_main_in_a_folder_with_spaces_runs_and_leaves_nothing_behind(cx: &mut TestAppContext) {
    if !has_rustc() {
        return common::skipped("rustc is not installed");
    }
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let files: &[(&str, &[u8])] = &[("sample code/hello.rs", HELLO), ("sample code/my file.rs", HELLO)];
    let mut rig = rig_of(cx, files);
    let dir = project(&rig).join("sample code");
    let before = names(&dir);
    let top = names(&project(&rig));

    for rel in ["sample code/hello.rs", "sample code/my file.rs"] {
        let mut config = config_of(&rig, rel);
        assert_eq!((config.kind.as_str(), config.debug_adapter.as_deref()), ("rustc", Some("codelldb")));
        config.args = vec!["one".into(), "two words".into()];
        let (_, code, text) = run_to_end(&mut rig, &config);
        assert_eq!(code, Some(0), "{text}");
        assert!(text.contains("hello from rustc: one,two words"), "{rel}: {text}");
        assert_eq!(names(&dir), before, "nothing new beside the source");
        assert_eq!(names(&project(&rig)), top, "no Cargo project");
        no_folders_left(&mut rig);
    }
}

#[gpui_kit::test]
fn a_test_only_file_runs_with_the_test_harness_and_reruns_its_failure(cx: &mut TestAppContext) {
    if !has_rustc() {
        return common::skipped("rustc is not installed");
    }
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_of(cx, &[("sample code/units.rs", UNITS)]);
    let rel = "sample code/units.rs";
    let file = project(&rig).join(rel);
    let config = config_of(&rig, rel);
    assert!(config.is_test && config.args.is_empty());

    let (_, code, text) = run_to_end(&mut rig, &config);
    assert_eq!(code, Some(101), "{text}");
    let results = tree(&text);
    assert_eq!(results.counts(), Counts { passed: 1, failed: 1, skipped: 0, running: 0 }, "{text}");
    let failed = results.failed_paths();
    assert_eq!(failed, [["fails"]]);
    assert_eq!(names(file.parent().unwrap()), ["units.rs"], "nothing new beside the source");

    // The panic's location is the absolute path, which the console links as a whole despite its spaces.
    let at = text.lines().find(|l| l.contains("panicked at")).expect("a panic line");
    let Some(links::Link::File { target, .. }) = links::find_links(at.trim_end()).into_iter().next() else {
        panic!("no link in {at}")
    };
    assert_eq!((Path::new(&target.path), target.line), (file.as_path(), Some(8)));

    let again = rerun_failed(&config, &failed).unwrap();
    assert_eq!(again.args, ["fails", "--exact"]);
    let (_, code, text) = run_to_end(&mut rig, &again);
    assert_eq!(code, Some(101), "{text}");
    assert_eq!(tree(&text).counts(), Counts { passed: 0, failed: 1, skipped: 0, running: 0 }, "{text}");
    no_folders_left(&mut rig);
}

#[gpui_kit::test]
fn a_compile_error_after_a_good_run_starts_nothing(cx: &mut TestAppContext) {
    if !has_rustc() {
        return common::skipped("rustc is not installed");
    }
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_of(cx, &[("sample code/hello.rs", HELLO)]);
    let rel = "sample code/hello.rs";
    let file = project(&rig).join(rel);
    let config = config_of(&rig, rel);
    let (_, code, text) = run_to_end(&mut rig, &config);
    assert_eq!((code, text.contains("hello from rustc")), (Some(0), true), "{text}");
    no_folders_left(&mut rig);

    std::fs::write(&file, "fn main() {\n    let n: u32 = \"text\";\n}\n").unwrap();
    let before = launches(&rig);
    let tab = start_until(&mut rig, &config, |text, exit| exit.is_some() && text.contains("error"));
    let text = text_of(&rig, tab);
    assert!(text.contains("error[E0308]"), "{text}");
    assert_eq!(launches(&rig), before + 1, "only the compile step started a process: {text}");
    assert!(!text.contains("hello from rustc"));
    no_folders_left(&mut rig);
    assert_eq!(names(file.parent().unwrap()), ["hello.rs"], "nothing new beside the source");

    // The diagnostic's position links to the file, whose folder has a space.
    let arrow = text.lines().find(|l| l.trim_start().starts_with("-->")).expect("a position");
    let Some(links::Link::File { target, .. }) = links::find_links(arrow.trim_end()).into_iter().next() else {
        panic!("no link in {arrow}")
    };
    assert_eq!((Path::new(&target.path), target.line), (file.as_path(), Some(2)));
}

#[gpui_kit::test]
fn stop_and_run_again_starts_the_new_binary_and_removes_the_old_folder(cx: &mut TestAppContext) {
    if !has_rustc() {
        return common::skipped("rustc is not installed");
    }
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_of(cx, &[("sample code/sleeper.rs", SLEEPER)]);
    let config = config_of(&rig, "sample code/sleeper.rs");

    let first = start_until(&mut rig, &config, |text, _| text.contains("up "));
    let first_exe =
        text_of(&rig, first).lines().find_map(|l| l.strip_prefix("up ").map(|p| p.trim().to_owned())).unwrap();
    assert!(Path::new(&first_exe).is_file());
    assert_eq!(our_folders().len(), 1);
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(first, cx)));
    let r = run.clone();
    until(&mut rig, "the stop", move |cx| r.read_with(cx, |r, _| r.exit_code(first).is_some()));

    let second = start_until(&mut rig, &config, |text, exit| text.contains("up ") && exit.is_none());
    let second_exe =
        text_of(&rig, second).lines().find_map(|l| l.strip_prefix("up ").map(|p| p.trim().to_owned())).unwrap();
    assert_ne!(first_exe, second_exe, "a launch of its own");
    assert!(Path::new(&second_exe).is_file());
    assert!(!Path::new(&first_exe).exists(), "the stopped run's folder is gone");
    assert_eq!(our_folders().len(), 1);

    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(second, cx)));
    let r = run.clone();
    until(&mut rig, "the stop", move |cx| r.read_with(cx, |r, _| r.exit_code(second).is_some()));
    no_folders_left(&mut rig);
}

#[gpui_kit::test]
fn the_title_bar_rerun_while_it_runs_starts_the_new_binary(cx: &mut TestAppContext) {
    if !has_rustc() {
        return common::skipped("rustc is not installed");
    }
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_of(cx, &[("sample code/sleeper.rs", SLEEPER)]);
    let config = config_of(&rig, "sample code/sleeper.rs");

    let first = start_until(&mut rig, &config, |text, _| text.contains("up "));
    let first_exe =
        text_of(&rig, first).lines().find_map(|l| l.strip_prefix("up ").map(|p| p.trim().to_owned())).unwrap();
    let run = run(&rig);
    let before = launches(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.kill_and_restart(config.clone(), cx)));
    let mut second = None;
    until(&mut rig, "the new binary", |cx| {
        run.read_with(cx, |r, cx| {
            second = (0..r.tab_count()).rev().find(|&t| {
                let text = r.view(t).map(|v| v.read(cx).text()).unwrap_or_default();
                text.contains("up ") && !text.contains(&first_exe) && r.exit_code(t).is_none()
            });
            r.launches() > before && second.is_some()
        })
    });
    let second = second.unwrap();
    let text = text_of(&rig, second);
    let second_exe = text.lines().find_map(|l| l.strip_prefix("up ").map(|p| p.trim().to_owned())).unwrap();
    assert!(!text.contains("not found"), "{text}");
    assert_ne!(first_exe, second_exe);
    assert!(Path::new(&second_exe).is_file());

    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.stop(second, cx)));
    let r = run.clone();
    until(&mut rig, "the stop", move |cx| r.read_with(cx, |r, _| r.exit_code(second).is_some()));
    no_folders_left(&mut rig);
}

#[gpui_kit::test]
fn a_compile_step_the_user_replaced_runs_the_saved_command(cx: &mut TestAppContext) {
    let _one = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_of(cx, &[("sample code/hello.rs", HELLO)]);
    let mut config = config_of(&rig, "sample code/hello.rs");
    for step in &mut config.extras.before_launch {
        step.target = "echo replaced step".into();
    }
    let saved = config.command.clone();
    let tab = start_until(&mut rig, &config, |text, exit| exit.is_some() && text.contains("replaced step"));
    assert!(our_folders().is_empty(), "no folder for a step that is not ours");
    let text = text_of(&rig, tab);
    assert!(!text.contains("hello from rustc"), "{text}");
    assert!(saved.contains("hello") && !saved.contains("rustc-run-"), "{saved}");
}
