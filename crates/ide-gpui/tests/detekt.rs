//! detekt in a Kotlin project: nothing runs before the project is trusted; Run Detekt lists the findings in Problems
//! at their ranges; Add to Detekt Baseline previews and writes one `<ID>` into the baseline, and the next run hides
//! exactly that finding. A stand-in `detekt` on the `PATH` writes both reports as detekt 1.x does, honours
//! `--baseline` and logs its arguments; with detekt itself (`brew install detekt`) the IDE runs the same commands.

#![cfg(unix)]

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Modifiers, TestAppContext};
use ide_core::{Pos, Range, Severity};
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

const A: &str = "package shop\n\nfun foo() = 42 + 1\n";
const B: &str = "package shop\nfun bar() = 1\n";
const BASELINE: &str = "<?xml version=\"1.0\" ?>\n<SmellBaseline>\n  <ManuallySuppressedIssues>\n  </ManuallySuppressedIssues>\n  <CurrentIssues>\n    <ID>Other:x</ID>\n  </CurrentIssues>\n</SmellBaseline>\n";

const FAKE: &str = r#"#!/bin/sh
dir=$(dirname "$0")
echo "$*" >> "$dir/args.log"
if [ "$1" = "--version" ]; then echo 1.23.6; exit 0; fi
while [ $# -gt 0 ]; do
  case "$1" in
    --input) input=$2; shift 2;;
    --baseline) baseline=$2; shift 2;;
    --base-path) base=$2; shift 2;;
    --report) case "$2" in sarif:*) sarif=${2#sarif:};; txt:*) txt=${2#txt:};; esac; shift 2;;
    *) shift;;
  esac
done
results=""
: > "$txt"
add() {
  if [ ! -d "$input" ] && [ "${input%/$1}" = "$input" ]; then return; fi
  id=$(printf '%s' "$2:$5" | sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g')
  if [ -f "$baseline" ] && grep -qF "<ID>$id</ID>" "$baseline"; then return; fi
  results="$results${results:+,}{\"ruleId\":\"detekt.style.$2\",\"level\":\"warning\",\"message\":{\"text\":\"$2 here\"},\"locations\":[{\"physicalLocation\":{\"artifactLocation\":{\"uri\":\"src/$1\"},\"region\":{\"startLine\":$3,\"startColumn\":$4,\"endLine\":$3,\"endColumn\":$(($4+3))}}}]}"
  echo "$2 - [x] $2 here at $base/src/$1:$3:$4 - Signature=$5" >> "$txt"
  found=1
}
add A.kt MagicNumber 3 13 'A.kt$foo(a: List<String>)'
add B.kt LongMethod 2 1 'B.kt$bar'
printf '{"runs":[{"results":[%s]}]}' "$results" > "$sarif"
[ -n "$found" ] && exit 2
exit 0
"#;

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

fn click(rig: &mut Rig, selector: &'static str) {
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}")).center();
    rig.cx.simulate_click(at, Modifiers::default());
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
    let files: &[(&str, &[u8])] =
        &[("src/A.kt", A.as_bytes()), ("src/B.kt", B.as_bytes()), ("detekt-baseline.xml", BASELINE.as_bytes())];
    let mut rig = rig_with(cx, files);
    let bin = rig.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("detekt");
    std::fs::write(&fake, FAKE).unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    // SAFETY: this test binary holds this one test, so nothing reads the environment meanwhile.
    unsafe { std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default())) };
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
    assert!(args.contains(&format!("--baseline {}", baseline.display())), "{args}");
    assert!(args.contains("--report sarif:") && args.contains("--report txt:"), "{args}");

    // Cancel: nothing is written.
    open(&mut rig, &a);
    add_to_baseline(&mut rig, &a, Pos::new(2, 12));
    rig.until("the preview", |cx| cx.debug_bounds("edit-preview").is_some());
    click(&mut rig, "edit-preview-cancel");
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
    click(&mut rig, "edit-preview-apply");
    let (ws, fa) = (rig.ws.clone(), a.clone());
    rig.until("the finding to go", |cx| ws.read_with(cx, |w, cx| w.intel().read(cx).diagnostics_for(&fa).is_empty()));
    let expected = BASELINE
        .replace("  </CurrentIssues>", "    <ID>MagicNumber:A.kt$foo(a: List&lt;String&gt;)</ID>\n  </CurrentIssues>");
    assert_eq!(std::fs::read_to_string(&baseline).unwrap(), expected);
    assert_eq!(found(&rig, &b).len(), 1, "the other finding stays");
}
