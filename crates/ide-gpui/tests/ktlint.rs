//! ktlint in a Kotlin project whose `.editorconfig` configures Kotlin files: nothing runs before the project is
//! trusted; then the problems ktlint reports show for a file once it opens, and Reformat Code runs `ktlint --format`
//! and checks again. A stand-in `ktlint` on the `PATH` answers as ktlint does (`--reporter=json`, and the formatted
//! text for `--format`); with ktlint itself (`brew install ktlint`) the IDE runs the same commands.

#![cfg(unix)]

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;

const PRICES: &str = "package shop\n\nfun total(a: Int, b: Int): Int {\n    return a + b\n}\n";

/// Reports a wrong indent while the body is indented by four, nothing once it is indented by two.
const FAKE: &str = r#"#!/bin/sh
for a in "$@"; do echo "$a" >> "$(dirname "$0")/args.log"; done
input=$(cat)
case "$*" in
  *--format*) printf '%s\n' "$input" | sed 's/^    /  /' ;;
  *)
    if printf '%s\n' "$input" | grep -q '^    return'; then
      echo '[{"file":"<stdin>","errors":[{"line":4,"column":5,"message":"Unexpected indentation (4) (should be 2)","rule":"standard:indent"}]}]' >&2
      exit 1
    else
      echo '[]' >&2
    fi ;;
esac
"#;

fn open(rig: &mut common::Rig, file: &std::path::Path) -> gpui_kit::Entity<ide_gpui::editor::DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    let f = file.to_path_buf();
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f)));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

#[gpui_kit::test]
fn ktlint_reports_problems_and_reformats_by_the_editorconfig(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        (".editorconfig", b"root = true\n\n[*.{kt,kts}]\nindent_size = 2\n"),
        ("src/Prices.kt", PRICES.as_bytes()),
        ("src/Report.kt", PRICES.as_bytes()),
    ];
    let mut rig = rig_with(cx, files);
    let bin = rig.dir.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let fake = bin.join("ktlint");
    std::fs::write(&fake, FAKE).unwrap();
    ide_core::script::make_executable(&fake);
    // SAFETY: this test binary holds this one test, so nothing reads the environment meanwhile.
    unsafe { std::env::set_var("PATH", format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default())) };

    let src = rig.project().canonicalize().unwrap().join("src");
    open(&mut rig, &src.join("Prices.kt"));
    for _ in 0..100 {
        rig.cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!bin.join("args.log").exists(), "ktlint does not run in Restricted Mode");
    rig.trust();

    let file = src.join("Report.kt");
    assert!(ide_gpui::ktlint::applies(&file));
    let view = open(&mut rig, &file);
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());

    let (i, f) = (intel.clone(), file.clone());
    rig.until("ktlint's problem", |cx| i.read_with(cx, |i, _| !i.diagnostics_for(&f).is_empty()));
    let found = intel.read_with(&rig.cx, |i, _| i.diagnostics_for(&file));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].source.as_deref(), Some("ktlint"));
    assert_eq!(found[0].code.as_deref(), Some("indent"));
    assert_eq!((found[0].range.start.line, found[0].range.start.col), (3, 4));
    assert!(intel.read_with(&rig.cx, |i, _| i.files().iter().any(|(p, _)| *p == file)), "listed in Problems");

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    rig.cx.dispatch_action(ide_gpui::lsp::FormatDocument);
    let v = view.clone();
    rig.until("the reformat", |cx| v.read_with(cx, |v, cx| v.text(cx)).contains("\n  return a + b\n"));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), PRICES.replace("    return", "  return"));
    let (i, f) = (intel.clone(), file.clone());
    rig.until("the check after the reformat", |cx| i.read_with(cx, |i, _| i.diagnostics_for(&f).is_empty()));

    let args = std::fs::read_to_string(bin.join("args.log")).unwrap();
    assert!(args.contains("--stdin") && args.contains(&format!("--stdin-path={}", file.display())));
    assert!(args.contains("--reporter=json") && args.contains("--format"));
}
