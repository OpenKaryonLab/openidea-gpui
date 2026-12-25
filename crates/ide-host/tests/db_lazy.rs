//! The Database services of a project start with their first use. One test: it looks at the threads of its process.
#![cfg(target_os = "linux")]

mod common;

use ide_core::{CancellationToken, IdeEvent};
use ide_db::{DataSource, DbDriver};
use ide_host::{Host, ops};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The kernel keeps the first 15 bytes of a thread's name.
const HISTORY: &str = "openidea-db-his";
const WATCH: &str = "openidea-db-sou";

fn runs(name: &str) -> bool {
    std::fs::read_dir("/proc/self/task")
        .unwrap()
        .flatten()
        .any(|t| std::fs::read_to_string(t.path().join("comm")).is_ok_and(|n| n.trim_end() == name))
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_project_without_databases_runs_no_database_threads() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (root, other) = (base.join("project"), base.join("other"));
    for dir in [&root, &other] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("main.py"), "print(1)\n").unwrap();
    }
    std::fs::File::create(root.join("app.db")).unwrap();
    let changes = Arc::new(Mutex::new(0));
    let mut config = common::host_config(&base);
    let seen = changes.clone();
    config.sink_for = Box::new(move |_| {
        let seen = seen.clone();
        Arc::new(move |event: IdeEvent| {
            if matches!(event, IdeEvent::DbSourcesChanged) {
                *seen.lock().unwrap() += 1;
            }
        })
    });
    let host = Arc::new(Host::new(config));
    for dir in [&root, &other] {
        host.trust.decide(dir, true, false).unwrap();
    }

    host.open_project("main", &root).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!runs(HISTORY) && !runs(WATCH), "opening a project starts neither thread");
    assert!(ops::db::db_connected(&host, "main").unwrap().is_empty());
    assert!(!runs(WATCH), "asking for open connections reads no sources");

    // The first reading of the sources watches their files; an edit from outside is reported.
    assert!(ops::db::db_sources(&host, "main").unwrap().is_empty());
    until("the watch", || runs(WATCH)).await;
    assert!(!runs(HISTORY));
    let source = DataSource {
        id: "s1".into(),
        name: "app".into(),
        driver: DbDriver::Sqlite,
        file: Some("app.db".into()),
        ..Default::default()
    };
    ide_db::source::save(&root, std::slice::from_ref(&source)).unwrap();
    until("the report of the edit", || *changes.lock().unwrap() > 0).await;

    // The first statement is in the history, though its thread starts with it.
    let db = host.project("main").unwrap().db.clone();
    for statement in ["SELECT 1", "SELECT 2"] {
        db.execute("s1", statement, 10, &CancellationToken::new()).await.unwrap();
    }
    let end = Instant::now() + Duration::from_secs(20);
    let texts = loop {
        let texts: Vec<String> = db.history("s1").await.unwrap().into_iter().map(|e| e.text).collect();
        if texts.len() == 2 || Instant::now() > end {
            break texts;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    assert_eq!(texts, ["SELECT 2", "SELECT 1"]);
    assert!(runs(HISTORY));

    // Another project takes the window: the threads of the first one end and its own do not start.
    drop(db);
    host.open_project("main", &other).unwrap();
    until("the threads to end", || !runs(HISTORY) && !runs(WATCH)).await;
    let closing = host.clone();
    tokio::task::spawn_blocking(move || closing.close_project("main")).await.unwrap();
}
