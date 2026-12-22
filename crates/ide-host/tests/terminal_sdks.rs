//! Settings › Tools › Terminal › Use the project's SDKs, in a real shell.
#![cfg(unix)]

mod common;

use ide_host::{Host, ops};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_finds_the_selected_maven_only_when_asked() {
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    let bin = root.join("maven/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("mvn"), "").unwrap();
    let host = Arc::new(Host::new(common::host_config(tmp.path())));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    let project = host.project("main").unwrap();
    let scope = ide_workspace::SettingsScope::Project;
    project.settings.set(scope, "languages.java.maven.home", serde_json::json!("maven")).unwrap();
    let marker = root.join("path.txt");
    for on in [false, true] {
        project.settings.set(scope, "terminal.useProjectSdks", serde_json::json!(on)).unwrap();
        let options = ide_terminal::TerminalOptions {
            cwd: root.clone().into(),
            shell: Some("/bin/sh".into()),
            args: vec!["-c".into(), "echo \"${PATH%%:*}\" > path.tmp; mv path.tmp path.txt; sleep 5".into()],
            env: Default::default(),
            cols: 80,
            rows: 24,
            shell_integration: false,
        };
        let terminal = ops::term::term_spawn(&host, "main", options, ops::Channel::new(|_| {})).await.unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !marker.exists() {
            assert!(Instant::now() < deadline, "the shell writes the marker");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let first = std::fs::read_to_string(&marker).unwrap();
        assert_eq!(std::path::Path::new(first.trim()) == bin, on, "{first}");
        std::fs::remove_file(&marker).unwrap();
        host.terminals.kill(terminal.id).unwrap();
    }
    host.shutdown().await;
}
