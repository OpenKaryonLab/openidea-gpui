//! go.mod with the real gopls and the Go module proxy: an outdated `require` gets an upgrade hint with
//! an Upgrade quick fix, a vulnerable one a vulnerability problem, and a `replace` target opens its
//! folder in the Project tree. The vulnerability comes from a one-entry database (`GOVULNDB`), so the
//! test doesn't depend on vuln.go.dev. Runs on request, with gopls on `PATH` or in `~/go/bin` and access
//! to the module proxy:
//! `cargo test -p ide-gpui --test gomod_e2e -- --ignored --nocapture --test-threads=1`.

mod common;

use common::rig_prepared;
use gpui_kit::TestAppContext;
use ide_gpui::workspace::ToolId;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const GO_MOD: &str = "module demo\n\ngo 1.21\n\nrequire golang.org/x/text v0.3.0\n\nreplace example.com/lib => ./lib\n";

const GO_SUM: &str = "golang.org/x/text v0.3.0 h1:g61tztE5qeGQ89tm6NTjjM9VPIm088od1l6aSorWRWg=\n\
golang.org/x/text v0.3.0/go.mod h1:NqM8EUOU14njkJ3fqMW+pc6Ldnwhi/IjpwHt7yyuwOQ=\n";

/// A vulnerability database (golang.org/x/vuln's file layout) with GO-2021-0113 of golang.org/x/text.
fn vuln_db(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("index")).unwrap();
    std::fs::create_dir_all(dir.join("ID")).unwrap();
    let modified = "2024-01-01T00:00:00Z";
    std::fs::write(dir.join("index/db.json"), format!(r#"{{"modified":"{modified}"}}"#)).unwrap();
    let modules = format!(
        r#"[{{"path":"golang.org/x/text","vulns":[{{"id":"GO-2021-0113","modified":"{modified}","fixed":"0.3.7"}}]}}]"#
    );
    std::fs::write(dir.join("index/modules.json"), modules).unwrap();
    let entry = serde_json::json!({
        "schema_version": "1.3.1", "id": "GO-2021-0113", "modified": modified, "published": modified,
        "summary": "Out-of-bounds read in golang.org/x/text/language", "details": "Out-of-bounds read in Parse.",
        "affected": [{
            "package": {"name": "golang.org/x/text", "ecosystem": "Go"},
            "ranges": [{"type": "SEMVER", "events": [{"introduced": "0"}, {"fixed": "0.3.7"}]}],
            "ecosystem_specific": {"imports": [{"path": "golang.org/x/text/language", "symbols": ["Parse"]}]}
        }]
    });
    std::fs::write(dir.join("ID/GO-2021-0113.json"), entry.to_string()).unwrap();
}

fn gopls_dir() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).chain(dirs::home_dir().map(|h| h.join("go/bin"))).find(|d| d.join("gopls").is_file())
}

#[gpui_kit::test]
#[ignore = "needs gopls and the Go module proxy"]
fn go_mod_shows_upgrades_and_vulnerabilities_and_opens_replace_targets(cx: &mut TestAppContext) {
    let Some(gopls) = gopls_dir() else { return eprintln!("skipped: no gopls") };
    let files: &[(&str, &[u8])] = &[
        ("go.mod", GO_MOD.as_bytes()),
        ("go.sum", GO_SUM.as_bytes()),
        (
            "main.go",
            b"package main\n\nimport \"golang.org/x/text/language\"\n\nfunc main() { language.Parse(\"en\") }\n",
        ),
        ("lib/go.mod", b"module example.com/lib\n\ngo 1.21\n"),
    ];
    let mut rig = rig_prepared(cx, files, false, move |project| {
        let db = project.parent().unwrap().join("vulndb");
        vuln_db(&db);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let all = std::env::join_paths(std::iter::once(gopls).chain(std::env::split_paths(&path))).unwrap();
        // SAFETY: set before the project opens; the only test of this binary.
        unsafe {
            std::env::set_var("PATH", all);
            std::env::set_var("GOVULNDB", format!("file://{}", db.display()));
        }
    });
    rig.trust();
    let file = rig.project().join("go.mod");
    let target = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));

    // gopls checks for upgrades once it has loaded the module; vulnerabilities come with the imports scan.
    let end = Instant::now() + Duration::from_secs(180);
    let found = loop {
        rig.cx.run_until_parked();
        let found: Vec<(u32, String)> = rig.ws.read_with(&rig.cx, |w, cx| {
            let list = w.intel().read(cx).diagnostics_for(&file);
            list.iter().map(|d| (d.range.start.line, d.message.clone())).collect()
        });
        let upgrade = found.iter().any(|(_, m)| m.contains("can be upgraded"));
        let vuln = found.iter().any(|(_, m)| m.contains("GO-20"));
        if upgrade && vuln || Instant::now() > end {
            break found;
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    eprintln!("{found:#?}");
    assert!(found.iter().any(|(l, m)| *l == 4 && m.contains("can be upgraded")), "upgrade hint on the require line");
    assert!(found.iter().any(|(l, m)| *l == 4 && m.contains("GO-20")), "vulnerability on the require line");
    let (in_problems, tally) = rig.ws.read_with(&rig.cx, |w, cx| {
        let files = w.intel().read(cx).files();
        (files.iter().any(|(p, _)| *p == file), files.len())
    });
    assert!(in_problems && tally >= 1, "go.mod is listed in Problems");

    // Alt+Enter on the require line: gopls' upgrade quick fixes.
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    let sink = answer.clone();
    rig.cx.update(|_, cx| {
        let at = ide_core::Range::new(ide_core::Pos::new(4, 10), ide_core::Pos::new(4, 10));
        let task = backend.call_trusted(cx, move |host, w| async move {
            ide_host::ops::lsp::lsp_code_actions(&host, &w, doc, at, Vec::new()).await
        });
        cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
    });
    rig.until("the code actions", |_| answer.borrow().is_some());
    let actions = answer.borrow_mut().take().unwrap().unwrap();
    let titles: Vec<String> = actions.iter().map(|a| a.title.clone()).collect();
    eprintln!("{titles:#?}");
    assert!(titles.iter().any(|t| t.starts_with("Upgrade to v0.")), "{titles:?}");

    // Cmd+click on the replace target: the folder opens in the Project tree.
    let lib = rig.project().join("lib");
    let text = std::fs::read_to_string(&file).unwrap();
    let row = text.lines().position(|l| l.starts_with("replace")).unwrap();
    let col = text.lines().nth(row).unwrap().find("./lib").unwrap() + 2;
    let cache = ide_gpui::golang::module_cache().unwrap();
    let dir = ide_gpui::golang::go_mod_target(&text, row, col, &file, &cache).unwrap();
    assert_eq!(dir, lib);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_folder(dir, window, cx)));
    rig.cx.run_until_parked();
    let (tools, selected) =
        rig.ws.read_with(&rig.cx, |w, cx| (w.open_tools(), w.tree().read(cx).selected().map(|p| p.to_path_buf())));
    assert!(tools.0 == Some(ToolId::Project) || tools.1 == Some(ToolId::Project), "{tools:?}");
    assert_eq!(selected, Some(lib));
}
