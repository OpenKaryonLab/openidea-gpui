//! Go inspections with the real tools: gopls' staticcheck and analyses follow `languages.go`, and
//! Run golangci-lint lists its issues in Problems, where a `//nolint` comment silences one. Runs on
//! request, with gopls (and golangci-lint) on `PATH` or in `~/go/bin`:
//! `cargo test -p ide-gpui --test go_lint -- --ignored --nocapture --test-threads=1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAIN: &str = "package main\n\nimport (\n\t\"errors\"\n\t\"fmt\"\n)\n\nfunc main() {\n\tok := len(\"x\") > 0\n\tif ok == true {\n\t\terrors.New(\"x\")\n\t}\n\tfmt.Printf(\"%d\\n\", \"x\")\n}\n";

fn tool_dir(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).chain(dirs::home_dir().map(|h| h.join("go/bin"))).find(|d| d.join(name).is_file())
}

fn rig(cx: &mut TestAppContext, settings: &str) -> Option<Rig> {
    let gopls = tool_dir("gopls")?;
    let settings = settings.to_owned();
    let mut rig =
        rig_prepared(cx, &[("go.mod", b"module demo\n\ngo 1.21\n"), ("main.go", MAIN.as_bytes())], false, |project| {
            let config = project.parent().unwrap().join("config");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("settings.toml"), settings).unwrap();
            let path = std::env::var_os("PATH").unwrap_or_default();
            let all = std::env::join_paths(std::iter::once(gopls).chain(std::env::split_paths(&path))).unwrap();
            // SAFETY: set before the project opens; the tests of this binary run one at a time (`--test-threads=1`).
            unsafe { std::env::set_var("PATH", all) };
        });
    rig.trust();
    Some(rig)
}

fn open(rig: &mut Rig) -> PathBuf {
    let file = rig.project().join("main.go");
    let target = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    file
}

/// `source: code message` of every problem of `file`.
fn problems(rig: &Rig, file: &Path) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| {
        let list = w.intel().read(cx).diagnostics_for(file);
        list.iter()
            .map(|d| {
                format!("{}: {} {}", d.source.as_deref().unwrap_or(""), d.code.as_deref().unwrap_or(""), d.message)
            })
            .collect()
    })
}

/// The problems of `file` once gopls has reported for a while (it publishes the analyzers' findings late).
fn settled(rig: &mut Rig, file: &Path, until: impl Fn(&[String]) -> bool) -> Vec<String> {
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        rig.cx.run_until_parked();
        let got = problems(rig, file);
        if until(&got) || Instant::now() > end {
            return got;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[gpui_kit::test]
#[ignore = "needs gopls"]
fn staticcheck_and_analyses_follow_the_go_settings(cx: &mut TestAppContext) {
    let Some(mut on) = rig(cx, "[languages.go]\nstaticcheck = true\n") else { return eprintln!("skipped: no gopls") };
    let file = open(&mut on);
    let found = settled(&mut on, &file, |p| {
        p.iter().any(|m| m.contains("unusedresult")) && p.iter().any(|m| m.contains("S1002"))
    });
    eprintln!("{found:#?}");
    assert!(found.iter().any(|m| m.contains("unusedresult")), "result of errors.New not used: {found:?}");
    assert!(found.iter().any(|m| m.contains("S1002")), "staticcheck's omit comparison to bool: {found:?}");
    drop(on);

    let Some(mut off) = rig(cx, "[languages.go.analyses]\nunusedresult = false\n") else { return };
    let file = open(&mut off);
    // The printf check stays on: once it is reported, gopls has analyzed the file.
    let found = settled(&mut off, &file, |p| p.iter().any(|m| m.contains("printf")));
    eprintln!("{found:#?}");
    assert!(found.iter().any(|m| m.contains("printf")), "gopls analyzed the file: {found:?}");
    assert!(!found.iter().any(|m| m.contains("unusedresult")), "the analysis is off: {found:?}");
    assert!(!found.iter().any(|m| m.contains("S1002")), "staticcheck is off by default: {found:?}");
}

#[gpui_kit::test]
#[ignore = "needs golangci-lint"]
fn golangci_lint_issues_reach_problems_and_nolint_silences_them(cx: &mut TestAppContext) {
    if tool_dir("golangci-lint").is_none() || tool_dir("go").is_none() && !Path::new("/usr/local/go/bin/go").is_file() {
        return eprintln!("skipped: no golangci-lint or go");
    }
    let Some(mut rig) = rig(cx, "") else { return eprintln!("skipped: no gopls") };
    let file = open(&mut rig);
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.golangci_lint(cx)));
    let found = settled(&mut rig, &file, |p| p.iter().any(|m| m.starts_with("golangci-lint: errcheck")));
    eprintln!("{found:#?}");
    assert!(found.iter().any(|m| m.starts_with("golangci-lint: errcheck")), "{found:?}");
    let (problems_open, project_tab) = rig.ws.read_with(&rig.cx, |w, cx| (w.open_tools(), w.problems().read(cx).tab()));
    assert!(matches!(
        problems_open,
        (Some(ide_gpui::workspace::ToolId::Problems), _) | (_, Some(ide_gpui::workspace::ToolId::Problems))
    ));
    assert_eq!(project_tab, ide_gpui::problems::Tab::Project);

    // The suppress action of the issue writes `//nolint:errcheck` on its line.
    let text = std::fs::read_to_string(&file).unwrap();
    let row = text.lines().position(|l| l.contains("errors.New")).unwrap() as u32;
    let at = ide_core::Range::new(ide_core::Pos::new(row, 3), ide_core::Pos::new(row, 3));
    let actions = ide_gpui::golint::suppress_actions(&file, &text, at, None);
    assert_eq!(actions.len(), 1, "{:?}", actions.iter().map(|a| &a.title).collect::<Vec<_>>());
    let Some(ide_core::FileEdit::Edit { edits, .. }) = actions[0].edit.as_ref().map(|e| e.files[0].clone()) else {
        panic!()
    };
    assert_eq!(edits[0].new_text, " //nolint:errcheck");
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    lines[row as usize].push_str(&edits[0].new_text);
    std::fs::write(&file, lines.join("\n") + "\n").unwrap();

    // The next run has no errcheck issue left, and Problems drops it.
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.golangci_lint(cx)));
    let found = settled(&mut rig, &file, |p| !p.iter().any(|m| m.starts_with("golangci-lint: errcheck")));
    assert!(!found.iter().any(|m| m.starts_with("golangci-lint: errcheck")), "{found:?}");
}
