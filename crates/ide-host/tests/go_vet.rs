//! Check Project with go vet, with the real `go` (no network) and a fake one for cancelling.
mod common;

use ide_core::{Pos, RequestId};
use ide_host::ops::analysis::{self, GoVetReport};
use ide_host::{Host, HostConfig};
use ide_workspace::settings::SettingsScope;
use std::path::PathBuf;
use std::sync::Arc;

const MODULE: &str = "module ex.com/m\n\ngo 1.22\n";
// The verb `%d` starts at byte 44, which is UTF-16 column 41 after the two-byte and the three-byte character.
const PRINTF: &str = "package a\n\nimport \"fmt\"\n\nfunc F() string { return fmt.Sprintf(\"é€ %d\", \"x\") }\n";
const EXTRA: &str =
    "//go:build extra\n\npackage a\n\nimport \"fmt\"\n\nfunc G() string { return fmt.Sprintf(\"%s\", 1) }\n";
const CLEAN: &str = "package b\n\nfunc B() int { return 1 }\n";

struct Project {
    _temp: tempfile::TempDir,
    root: PathBuf,
    host: Arc<Host>,
}

fn go_available() -> bool {
    std::process::Command::new("go").arg("version").output().is_ok_and(|o| o.status.success())
}

fn settings(host: &Host, key: &str, value: serde_json::Value) {
    ide_host::ops::project::set_settings(host, "main", SettingsScope::Global, key, &value.to_string()).unwrap();
}

/// A trusted project below a folder with a space in its name, offline, with go.work files as given.
async fn project(files: &[(&str, &str)], trusted: bool) -> Project {
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let root = base.join("vet ws");
    for (name, text) in files {
        let file = root.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }
    let host = Arc::new(Host::new(HostConfig { local_data_dir: base.join("local"), ..common::host_config(&base) }));
    host.trust.decide(&root, trusted, false).unwrap();
    host.open_project("main", &root).unwrap();
    settings(&host, "languages.go.modules.env", serde_json::json!({"GOPROXY": "off", "GOFLAGS": "-mod=readonly"}));
    Project { _temp: temp, root, host }
}

impl Project {
    async fn vet(&self, active: Option<&str>) -> ide_core::IdeResult<GoVetReport> {
        let active = active.map(|a| ide_core::IpcPath::from(self.root.join(a)));
        analysis::go_vet_project(&self.host, "main", RequestId::next(), active).await
    }
}

const WORK: &str = "go 1.22\n\nuse (\n\t./a\n\t./b\n)\n";

fn two_modules() -> Vec<(&'static str, &'static str)> {
    vec![
        ("go.work", WORK),
        ("a/go.mod", "module ex.com/a\n\ngo 1.22\n"),
        ("a/a.go", PRINTF),
        ("b/go.mod", "module ex.com/b\n\ngo 1.22\n"),
        ("b/b.go", CLEAN),
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workspace_is_checked_module_by_module_including_files_never_opened() {
    if !go_available() {
        return eprintln!("skipped: no go");
    }
    let p = project(&two_modules(), true).await;
    let report = p.vet(None).await.unwrap();
    assert!(!report.cancelled);
    let names: Vec<_> = report.modules.iter().map(|m| (m.module.as_str(), m.rel_path.as_str())).collect();
    assert_eq!(names, [("ex.com/a", "a"), ("ex.com/b", "b")]);
    assert!(report.modules.iter().all(|m| m.error.is_none()), "{report:?}");
    assert!(report.modules[1].findings.is_empty());
    let [finding] = &report.modules[0].findings[..] else { panic!("{report:?}") };
    assert_eq!(&*finding.path, p.root.join("a/a.go"));
    assert_eq!(finding.analyzer, "printf");
    assert!(finding.message.contains("format %d has arg \"x\""), "{}", finding.message);
    assert_eq!((finding.range.start, finding.range.end), (Pos::new(4, 41), Pos::new(4, 43)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_standalone_module_is_checked_where_the_active_file_is() {
    if !go_available() {
        return eprintln!("skipped: no go");
    }
    let files =
        [("go.mod", MODULE), ("a.go", PRINTF), ("sub/go.mod", "module ex.com/sub\n\ngo 1.22\n"), ("sub/b.go", CLEAN)];
    let p = project(&files, true).await;
    let whole = p.vet(Some("a.go")).await.unwrap();
    assert_eq!(whole.modules.len(), 1);
    assert_eq!((whole.modules[0].module.as_str(), whole.modules[0].rel_path.as_str()), ("ex.com/m", "."));
    assert_eq!(whole.modules[0].findings.len(), 1);
    let nested = p.vet(Some("sub/b.go")).await.unwrap();
    assert_eq!(nested.modules.len(), 1);
    assert_eq!((nested.modules[0].module.as_str(), nested.modules[0].rel_path.as_str()), ("ex.com/sub", "sub"));
    assert!(nested.modules[0].findings.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_behind_a_build_constraint_is_checked_only_with_the_tag_set() {
    if !go_available() {
        return eprintln!("skipped: no go");
    }
    let p = project(&[("go.mod", MODULE), ("a.go", PRINTF), ("a_extra.go", EXTRA)], true).await;
    let files = |r: &GoVetReport| {
        r.modules[0]
            .findings
            .iter()
            .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(files(&p.vet(None).await.unwrap()), ["a.go"]);
    settings(&p.host, "languages.go.buildTags.custom", serde_json::json!("extra"));
    assert_eq!(files(&p.vet(None).await.unwrap()), ["a.go", "a_extra.go"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_package_that_does_not_compile_keeps_the_findings_of_the_others() {
    if !go_available() {
        return eprintln!("skipped: no go");
    }
    let broken = "package inner\n\nvar S string = 1\n";
    let p = project(&[("go.mod", MODULE), ("a.go", PRINTF), ("inner/i.go", broken)], true).await;
    let report = p.vet(None).await.unwrap();
    let module = &report.modules[0];
    assert_eq!(module.error, None, "{module:?}");
    let found: Vec<_> =
        module.findings.iter().map(|f| (f.path.file_name().unwrap().to_str().unwrap(), f.analyzer.as_str())).collect();
    assert_eq!(found, [("a.go", "printf"), ("i.go", "compile")]);
    assert_eq!(module.findings[1].severity, ide_core::Severity::Error);
    assert_eq!(module.findings[1].range.start, Pos::new(2, 15));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_module_without_packages_is_not_a_failure_and_a_project_without_modules_says_so() {
    if !go_available() {
        return eprintln!("skipped: no go");
    }
    let p = project(&[("go.mod", MODULE)], true).await;
    let report = p.vet(None).await.unwrap();
    assert_eq!(
        (report.modules.len(), report.modules[0].error.as_deref(), report.modules[0].findings.len()),
        (1, None, 0)
    );
    let none = project(&[("README.md", "x")], true).await;
    let err = none.vet(None).await.unwrap_err();
    assert!(err.message.contains("No Go module"), "{}", err.message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_untrusted_project_is_refused() {
    let p = project(&two_modules(), false).await;
    let err = p.vet(None).await.unwrap_err();
    assert!(err.message.contains("Restricted Mode"), "{}", err.message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn errors_of_a_dependency_and_their_detail_lines_stay_with_their_file() {
    if !go_available() {
        return eprintln!("skipped: no go");
    }
    let broken = "package inner\n\nvar S string = 1\n";
    let sibling = "package b\n\nimport \"ex.com/m/inner\"\n\nvar _ = inner.S\n";
    let have =
        "package h\n\ntype T struct{}\n\nfunc (T) A(s string) {}\n\ntype I interface{ A(int) }\n\nvar _ I = T{}\n";
    let files = [("go.mod", MODULE), ("inner/i.go", broken), ("b/b.go", sibling), ("h/h.go", have)];
    let p = project(&files, true).await;
    let module = &p.vet(None).await.unwrap().modules[0];
    assert_eq!(module.error, None, "{module:?}");
    let found: Vec<_> =
        module.findings.iter().map(|f| (f.path.strip_prefix(&p.root).unwrap().to_owned(), f.range.start)).collect();
    assert_eq!(found, [(PathBuf::from("h/h.go"), Pos::new(8, 10)), (PathBuf::from("inner/i.go"), Pos::new(2, 15))]);
    assert!(module.findings[0].message.ends_with("have A(string) want A(int)"), "{}", module.findings[0].message);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_workspace_module_outside_the_project_runs_in_the_workspace() {
    if !go_available() {
        return eprintln!("skipped: no go");
    }
    let lib = "package lib\n\nimport (\n\t\"fmt\"\n\n\t\"ex.com/app\"\n)\n\nfunc L() string { return fmt.Sprintf(\"%d\", \"x\") + fmt.Sprint(app.A()) }\n";
    let files = [
        ("go.work", "go 1.22\n\nuse (\n\t./app\n\t../lib\n)\n"),
        ("app/go.mod", "module ex.com/app\n\ngo 1.22\n"),
        ("app/app.go", "package app\n\nfunc A() int { return 1 }\n"),
        ("../lib/go.mod", "module ex.com/lib\n\ngo 1.22\n"),
        ("../lib/l.go", lib),
    ];
    let p = project(&files, true).await;
    let report = p.vet(None).await.unwrap();
    let names: Vec<_> = report.modules.iter().map(|m| (m.module.as_str(), m.rel_path.as_str())).collect();
    assert_eq!(names, [("ex.com/app", "app"), ("ex.com/lib", "../lib")]);
    assert!(report.modules.iter().all(|m| m.error.is_none()), "{report:?}");
    assert_eq!(report.modules[1].findings.len(), 1, "{report:?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_kills_the_running_go_keeps_finished_modules_and_starts_no_further_one() {
    use std::os::unix::fs::PermissionsExt;
    let mut files = two_modules();
    files[0] = ("go.work", "go 1.22\n\nuse (\n\t./a\n\t./b\n\t./c\n)\n");
    files.push(("c/go.mod", "module ex.com/c\n\ngo 1.22\n"));
    let p = project(&files, true).await;
    let log = p.root.parent().unwrap().join("starts.log");
    let go = p.root.parent().unwrap().join("fake/bin/go");
    std::fs::create_dir_all(go.parent().unwrap()).unwrap();
    let script = format!(
        "#!/bin/sh\ncase \"$(pwd)\" in\n*/a) echo \"$$ 0 $(pwd)\" >> '{log}'\n\
         printf '{{\"ex.com/a\":{{\"printf\":[{{\"posn\":\"%s/a.go:5:39\",\"message\":\"m\"}}]}}}}\\n' \"$(pwd)\"\nexit 0;;\nesac\n\
         sleep 30 &\necho \"$$ $! $(pwd)\" >> '{log}'\nwait\n",
        log = log.display()
    );
    std::fs::write(&go, script).unwrap();
    std::fs::set_permissions(&go, std::fs::Permissions::from_mode(0o755)).unwrap();
    settings(&p.host, "languages.go.goroot", serde_json::json!(go.parent().unwrap().parent().unwrap()));

    let id = RequestId::next();
    let host = p.host.clone();
    let run = tokio::spawn(async move { analysis::go_vet_project(&host, "main", id, None).await });
    wait_for(|| std::fs::read_to_string(&log).ok().filter(|t| t.lines().count() == 2 && t.ends_with('\n')));
    p.host.cancel_request(id);
    let report = run.await.unwrap().unwrap();
    assert!(report.cancelled);
    let done: Vec<_> = report.modules.iter().map(|m| (m.module.as_str(), m.findings.len())).collect();
    assert_eq!(done, [("ex.com/a", 1)], "the interrupted module is not reported: {report:?}");
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    let text = std::fs::read_to_string(&log).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 2, "the third module never started: {lines:?}");
    let fields: Vec<_> = lines[1].splitn(3, ' ').collect();
    assert!(std::path::Path::new(fields[2]).ends_with("b"), "it ran in the second module: {}", lines[1]);
    for pid in &fields[..2] {
        assert!(!ide_core::process::process_alive(pid.parse().unwrap()), "process {pid} is still running");
    }
}

#[cfg(unix)]
fn wait_for<T>(mut check: impl FnMut() -> Option<T>) -> T {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        if let Some(found) = check() {
            return found;
        }
        assert!(std::time::Instant::now() < end, "timed out");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}
