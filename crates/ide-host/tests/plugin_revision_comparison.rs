//! A plugin opens a comparison of two revisions through a real sandboxed component.
mod common;

use ide_host::plugins::{CommandAnswer, Consent, HostWorkspace, PluginEvent, PluginHost, WindowRequest};
use ide_host::{Host, HostConfig};
use ide_plugin::{Invocation, Limits};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

fn git(root: &Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
    let out = std::process::Command::new("git").current_dir(root).args(who).args(args).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// Git's time, on a big repository or a slow machine, is not the plugin's.
#[tokio::test(flavor = "multi_thread")]
async fn a_comparison_slower_than_the_commands_limit_still_opens() {
    let limit = Duration::from_secs(2);
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("project");
    std::fs::create_dir(&root).unwrap();
    git(&root, &["init", "-q"]);
    git(&root, &["commit", "--allow-empty", "-qm", "one"]);
    git(&root, &["commit", "--allow-empty", "-qm", "two"]);
    let host =
        Arc::new(Host::new(HostConfig { local_data_dir: tmp.path().join("local"), ..common::host_config(tmp.path()) }));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap().refresh_repositories();
    let (tx, rx) = std::sync::mpsc::channel();
    let sink = move |_: Option<&str>, event| {
        if let PluginEvent::WindowRequest { request_id, request: WindowRequest::RevisionComparison { .. }, .. } = event
        {
            tx.send(request_id).ok();
        }
    };
    let limits = Limits { timeout: limit, ..Default::default() };
    let plugins = Arc::new(PluginHost::new(tmp.path().join("plugins"), Arc::new(sink), limits).unwrap());
    plugins.set_workspace(Some(Arc::new(HostWorkspace(Arc::downgrade(&host)))));
    host.set_plugin_host(&plugins);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/window-ui");
    plugins.install_from_dir(&fixture, &Consent::all()).unwrap();

    let arg =
        format!("{}|{}|{}", root.display(), git(&root, &["rev-parse", "HEAD~1"]), git(&root, &["rev-parse", "HEAD"]));
    let invocation =
        Invocation { client: Some("main".into()), workspace_root: Some(root.clone()), ..Default::default() };
    let runner = plugins.clone();
    let run =
        tokio::task::spawn_blocking(move || runner.run_command("test.window-ui", "compare", Some(&arg), invocation));
    let answered = tokio::task::spawn_blocking(move || {
        let id = rx.recv_timeout(Duration::from_secs(60)).expect("the request to the window");
        std::thread::sleep(limit + Duration::from_secs(1));
        plugins.answer_command("main", &id, CommandAnswer::Value(None))
    });
    assert!(answered.await.unwrap(), "the window's answer was no longer awaited");
    assert_eq!(run.await.unwrap().unwrap().as_deref(), Some("compared"));
}
