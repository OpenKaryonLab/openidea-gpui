//! detekt in a Kotlin project: nothing runs before the project is trusted; Run Detekt lists the findings in Problems
//! at their ranges; Add to Detekt Baseline previews and writes one `<ID>` into the baseline, and the next run hides
//! exactly that finding. A stand-in `detekt` on the `PATH` writes both reports as detekt 1.x does, honours
//! `--baseline` and logs its arguments; with detekt itself (`brew install detekt`) the IDE runs the same commands.

#![cfg(unix)]

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use ide_core::{Pos, Range, Severity};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

const A: &str = "package shop\n\nfun foo() = 42 + 1\n";
const B: &str = "package shop\nfun bar() = 1\n";
const BASELINE: &str = "<?xml version=\"1.0\" ?>\n<SmellBaseline>\n  <ManuallySuppressedIssues>\n  </ManuallySuppressedIssues>\n  <CurrentIssues>\n    <ID>Other:x</ID>\n  </CurrentIssues>\n</SmellBaseline>\n";

const FAKE: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/args.log"
if [ "$1" = "--version" ]; then cat "$dir/version" 2>/dev/null || echo 1.23.6; exit 0; fi
while [ $# -gt 0 ]; do
  case "$1" in
    --input) input=$2; shift 2;;
    --baseline) baseline=$2; shift 2;;
    --base-path) base=$2; shift 2;;
    --report) case "$2" in sarif:*) sarif=${2#sarif:};; txt:*) txt=${2#txt:};; esac; shift 2;;
    *) shift;;
  esac
done
if [ -f "$dir/hang" ]; then echo $$ > "$dir/pid"; sleep 30; exit 0; fi
while [ -f "$dir/pause" ]; do sleep 0.1; done
results=""
: > "$txt"
add() {
  if [ ! -d "$input" ] && [ "${input%/$1}" = "$input" ]; then return; fi
  id=$(printf '%s' "$2:$5" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g')
  if [ -f "$baseline" ] && grep -qF "<ID>$id</ID>" "$baseline"; then return; fi
  c=$4; if [ -f "$dir/shift" ] && [ "$1" = A.kt ]; then c=$(($4+1)); fi
  results="$results${results:+,}{\"ruleId\":\"detekt.style.$2\",\"level\":\"warning\",\"message\":{\"text\":\"$2 here\"},\"locations\":[{\"physicalLocation\":{\"artifactLocation\":{\"uri\":\"src/$1\"},\"region\":{\"startLine\":$3,\"startColumn\":$c,\"endLine\":$3,\"endColumn\":$(($c+3))}}}]}"
  echo "$2 - [x] $2 here at $base/src/$1:$3:$c - Signature=$5" >> "$txt"
  found=1
}
add A.kt MagicNumber 3 13 'A.kt$foo(a: List<String>)'
add B.kt LongMethod 2 1 'B.kt$bar'
printf '{"runs":[{"results":[%s]}]}' "$results" > "$sarif"
touch "$dir/done"
[ -n "$found" ] && exit 2
exit 0
"#;

/// Tests of this binary share the `PATH` and the environment: one at a time.
static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());

const FILES: &[(&str, &[u8])] =
    &[("src/A.kt", A.as_bytes()), ("src/B.kt", B.as_bytes()), ("detekt-baseline.xml", BASELINE.as_bytes())];

/// The fake `detekt` first on the `PATH`; its folder, where it logs.
fn install(rig: &Rig) -> PathBuf {
    let bin = rig.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("detekt");
    std::fs::write(&fake, FAKE).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: `ONE` is held, so no other test reads the environment meanwhile.
    unsafe { std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default())) };
    bin
}

fn setting(rig: &Rig, key: &str, value: &str) {
    let (host, window) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    let scope = ide_workspace::settings::SettingsScope::Global;
    ide_host::ops::project::settings_set(&host, &window, scope, key.into(), value.into()).unwrap();
}

fn runs(bin: &Path, input: &Path) -> usize {
    let log = std::fs::read_to_string(bin.join("args.log")).unwrap_or_default();
    log.lines().filter(|l| l.starts_with(&format!("--input {} ", input.display()))).count()
}

/// Types into the open file and saves it.
fn edit_and_save(rig: &mut Rig, file: &Path) {
    let view = open(rig, file);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.append_text("// edited\n".into(), window, cx)));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.dispatch_action(ide_gpui::workspace::Save);
}

fn root(rig: &Rig) -> PathBuf {
    rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone())
}

fn found(rig: &Rig, file: &Path) -> Vec<ide_core::Diagnostic> {
    rig.ws.read_with(&rig.cx, |w, cx| w.intel().read(cx).diagnostics_for(file))
}

fn open(rig: &mut Rig, file: &Path) -> gpui_kit::Entity<ide_gpui::editor::DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let (ws, f) = (rig.ws.clone(), file.to_path_buf());
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f)));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn add_to_baseline(rig: &mut Rig, file: &Path, at: Pos) {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f, Some(at), window, cx)));
    settle(rig);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.add_to_detekt_baseline(window, cx)));
    rig.cx.run_until_parked();
}

/// Keys of the open preview: Enter adds, Escape cancels (its buttons have no debug selectors).
fn press(rig: &mut Rig, keys: &str) {
    rig.cx.simulate_keystrokes(keys);
    rig.cx.run_until_parked();
}

fn settle(rig: &mut Rig) {
    for _ in 0..100 {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[gpui_kit::test]
fn detekt_findings_reach_problems_and_the_baseline_hides_one(cx: &mut TestAppContext) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, FILES);
    let bin = install(&rig);
    let log = bin.join("args.log");
    let baseline = root(&rig).join("detekt-baseline.xml");

    assert!(
        !rig.ws.read_with(&rig.cx, |w, _| w.backend().effective().languages.detekt.check_on_save),
        "off by default"
    );
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.run_detekt(cx)));
    settle(&mut rig);
    assert!(!log.exists(), "detekt does not run in Restricted Mode");
    rig.trust();

    let (a, b) = (root(&rig).join("src/A.kt"), root(&rig).join("src/B.kt"));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.run_detekt(cx)));
    let (ws, fa, fb) = (rig.ws.clone(), a.clone(), b.clone());
    rig.until("detekt's findings", |cx| {
        ws.read_with(cx, |w, cx| {
            let intel = w.intel().read(cx);
            intel.diagnostics_for(&fa).len() == 1 && intel.diagnostics_for(&fb).len() == 1
        })
    });
    let first = found(&rig, &a).remove(0);
    assert_eq!(first.source.as_deref(), Some("detekt"));
    assert_eq!(first.code.as_deref(), Some("MagicNumber"));
    assert_eq!(first.severity, Severity::Warning);
    assert_eq!(first.range, Range::new(Pos::new(2, 12), Pos::new(2, 15)));
    assert_eq!(found(&rig, &b)[0].range.start, Pos::new(1, 0));
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(args.contains(&format!("--input {}", root(&rig).display())), "{args}");
    assert!(
        !args.contains("--baseline"),
        "a project run without a pinned baseline filters each finding itself: {args}"
    );
    assert!(args.contains("--report sarif:") && args.contains("--report txt:"), "{args}");

    // Cancel: nothing is written.
    open(&mut rig, &a);
    add_to_baseline(&mut rig, &a, Pos::new(2, 12));
    rig.until("the preview", |cx| cx.debug_bounds("edit-preview").is_some());
    press(&mut rig, "escape");
    assert_eq!(std::fs::read_to_string(&baseline).unwrap(), BASELINE);
    assert_eq!(found(&rig, &a).len(), 1);

    // A document that changed since the check: no preview, nothing written.
    let view = open(&mut rig, &b);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.append_text("// edited\n".into(), window, cx)));
    add_to_baseline(&mut rig, &b, Pos::new(1, 0));
    settle(&mut rig);
    assert!(rig.cx.debug_bounds("edit-preview").is_none());
    assert_eq!(std::fs::read_to_string(&baseline).unwrap(), BASELINE);

    // Confirm: one line is added, and only that finding is gone after the rerun.
    open(&mut rig, &a);
    add_to_baseline(&mut rig, &a, Pos::new(2, 12));
    rig.until("the preview", |cx| cx.debug_bounds("edit-preview").is_some());
    assert_eq!(std::fs::read_to_string(&baseline).unwrap(), BASELINE, "the preview writes nothing");
    press(&mut rig, "enter");
    let (ws, fa) = (rig.ws.clone(), a.clone());
    rig.until("the finding to go", |cx| ws.read_with(cx, |w, cx| w.intel().read(cx).diagnostics_for(&fa).is_empty()));
    let expected = BASELINE
        .replace("  </CurrentIssues>", "    <ID>MagicNumber:A.kt$foo(a: List&lt;String&gt;)</ID>\n  </CurrentIssues>");
    assert_eq!(std::fs::read_to_string(&baseline).unwrap(), expected);
    assert_eq!(found(&rig, &b).len(), 1, "the other finding stays");
    let args = std::fs::read_to_string(&log).unwrap();
    assert!(args.contains(&format!("--input {} ", a.display())), "the rerun checks the file alone: {args}");
    assert!(args.contains(&format!("--baseline {}", baseline.display())), "{args}");
}

/// Runs the project and waits for the findings of A and B.
fn first_run(rig: &mut Rig) -> (PathBuf, PathBuf) {
    rig.trust();
    let (a, b) = (root(rig).join("src/A.kt"), root(rig).join("src/B.kt"));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.run_detekt(cx)));
    let (ws, fa, fb) = (rig.ws.clone(), a.clone(), b.clone());
    rig.until("detekt's findings", |cx| {
        ws.read_with(cx, |w, cx| {
            let intel = w.intel().read(cx);
            intel.diagnostics_for(&fa).len() == 1 && intel.diagnostics_for(&fb).len() == 1
        })
    });
    (a, b)
}

#[gpui_kit::test]
fn detekt_2_and_a_changed_baseline_write_nothing(cx: &mut TestAppContext) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, FILES);
    let bin = install(&rig);
    let baseline = root(&rig).join("detekt-baseline.xml");
    let (a, _) = first_run(&mut rig);

    // detekt 2 has no signatures in its reports and is refused.
    std::fs::write(bin.join("version"), "2.0.0-alpha.1\n").unwrap();
    open(&mut rig, &a);
    add_to_baseline(&mut rig, &a, Pos::new(2, 12));
    settle(&mut rig);
    assert!(rig.cx.debug_bounds("edit-preview").is_none(), "no preview for detekt 2");
    assert_eq!(std::fs::read_to_string(&baseline).unwrap(), BASELINE);
    std::fs::remove_file(bin.join("version")).unwrap();

    // The baseline changes while the preview is open: Add writes nothing and says so in the dialog.
    add_to_baseline(&mut rig, &a, Pos::new(2, 12));
    rig.until("the preview", |cx| cx.debug_bounds("edit-preview").is_some());
    let changed = format!("{BASELINE}<!-- edited elsewhere -->\n");
    std::fs::write(&baseline, &changed).unwrap();
    press(&mut rig, "enter");
    rig.until("the error in the dialog", |cx| cx.debug_bounds("edit-preview-error").is_some());
    assert_eq!(std::fs::read_to_string(&baseline).unwrap(), changed);
    assert_eq!(found(&rig, &a).len(), 1);
    press(&mut rig, "escape");
}

#[gpui_kit::test]
fn a_save_during_a_project_run_and_a_cancel_leave_the_results_alone(cx: &mut TestAppContext) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, FILES);
    let bin = install(&rig);
    let (a, b) = first_run(&mut rig);
    let before = found(&rig, &a)[0].range;
    let all = root(&rig);

    // A is saved while the run reads it: the run's finding of A (now one column on) is not shown.
    std::fs::write(bin.join("pause"), "").unwrap();
    std::fs::write(bin.join("shift"), "").unwrap();
    std::fs::remove_file(bin.join("done")).unwrap();
    let before_runs = runs(&bin, &all);
    open(&mut rig, &a);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.run_detekt(cx)));
    rig.until("the run to start", |_| runs(&bin, &all) > before_runs);
    edit_and_save(&mut rig, &a);
    std::fs::remove_file(bin.join("pause")).unwrap();
    rig.until("the run to end", |_| bin.join("done").exists());
    settle(&mut rig);
    assert_eq!(found(&rig, &a)[0].range, before, "A's old finding stays: the run read other text");
    std::fs::remove_file(bin.join("shift")).unwrap();

    // Cancelling the task of a project run kills the tool and publishes nothing.
    let ids = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let seen = ids.clone();
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |_, cx| {
            cx.subscribe(&events, move |_, _, e: &ide_gpui::backend::BackendEvent, _| {
                if let ide_gpui::backend::BackendEvent::Ide(ide_core::IdeEvent::Task { id, title, done: false, .. }) = e
                    && title == "Detekt"
                {
                    seen.borrow_mut().push(*id);
                }
            })
            .detach()
        })
    });
    std::fs::write(bin.join("hang"), "").unwrap();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.run_detekt(cx)));
    rig.until("the task and the tool", |_| !ids.borrow().is_empty() && bin.join("pid").exists());
    let pid = std::fs::read_to_string(bin.join("pid")).unwrap().trim().to_owned();
    let alive = || std::process::Command::new("kill").args(["-0", &pid]).output().unwrap().status.success();
    assert!(alive());
    assert!(ide_core::task::cancel(ids.borrow()[0]));
    rig.until("the tool to be killed", |_| !alive());
    settle(&mut rig);
    assert_eq!(found(&rig, &a)[0].range, before);
    assert_eq!(found(&rig, &b).len(), 1);
}

#[gpui_kit::test]
fn check_on_save_runs_for_the_saved_file_in_a_trusted_project_only(cx: &mut TestAppContext) {
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let mut rig = rig_with(cx, FILES);
    let bin = install(&rig);
    setting(&rig, "languages.detekt.checkOnSave", "true");
    let b = root(&rig).join("src/B.kt");

    edit_and_save(&mut rig, &b);
    settle(&mut rig);
    assert!(!bin.join("args.log").exists(), "nothing runs in Restricted Mode, and no error is shown");

    rig.trust();
    edit_and_save(&mut rig, &b);
    let (ws, f) = (rig.ws.clone(), b.clone());
    rig.until("the finding of the saved file", |cx| {
        ws.read_with(cx, |w, cx| w.intel().read(cx).diagnostics_for(&f).len() == 1)
    });
    assert!(runs(&bin, &b) >= 1, "the file alone is the input");
    assert_eq!(runs(&bin, &root(&rig)), 0);
}
