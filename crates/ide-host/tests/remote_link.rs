//! A remote window's host (`Host::with_remote_link`) against a real server host behind the same RPC boundary:
//! every command runs over there, nothing here.

#![cfg(unix)]

use ide_core::error::ErrorKind;
use ide_core::{EventSink, IdeError, IdeEvent, SharedSink};
use ide_host::ops::{self, Channel};
use ide_host::remote_link::{LinkEvent, RemoteLink};
use ide_host::{Host, HostConfig, rpc};
use parking_lot::Mutex;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Default)]
struct Events(Mutex<Vec<IdeEvent>>);

impl EventSink for Events {
    fn emit(&self, event: IdeEvent) {
        self.0.lock().push(event);
    }
}

fn host(base: &Path, sink_for: impl Fn(&str) -> SharedSink + Send + Sync + 'static) -> Host {
    Host::new(HostConfig {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        local_data_dir: base.join("data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(sink_for),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    })
}

struct Rig {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    /// The window's host, on this machine.
    here: Arc<Host>,
    link: Arc<RemoteLink>,
    /// The host of the project's machine.
    there: Arc<Host>,
    server: Arc<rpc::PeerSlot>,
    trusted: Arc<AtomicBool>,
    events: Arc<Events>,
    notices: Arc<Mutex<Vec<LinkEvent>>>,
}

impl Rig {
    async fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(root.join("note.txt"), "remote text\n").unwrap();
        std::fs::create_dir_all(tmp.path().join("there/config")).unwrap();
        let server = Arc::new(rpc::PeerSlot::default());
        let slot = server.clone();
        let there =
            Arc::new(host(&tmp.path().join("there"), move |w| rpc::event_sink(slot.clone(), Some(w.to_string()))));
        let trusted = Arc::new(AtomicBool::new(true));
        let events = Arc::new(Events::default());
        let notices = Arc::new(Mutex::new(Vec::new()));
        let (allowed, seen) = (trusted.clone(), notices.clone());
        let link = RemoteLink::new(
            tokio::runtime::Handle::current(),
            Box::new(move || match allowed.load(Ordering::SeqCst) {
                true => Ok(()),
                false => Err(IdeError::invalid("not trusted")),
            }),
            events.clone(),
            move |e| seen.lock().push(e),
        );
        let here =
            Arc::new(host(&tmp.path().join("here"), |_| Arc::new(ide_core::NullSink)).with_remote_link(link.clone()));
        Self { _tmp: tmp, root, here, link, there, server, trusted, events, notices }
    }

    async fn connect(&self) {
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        tokio::spawn(rpc::serve(self.there.clone(), rpc::Dispatcher::standard(), self.server.clone(), sr, sw));
        let (cr, cw) = tokio::io::split(client);
        let info = self.link.attach(|handler| Ok(ide_jsonrpc::Peer::connect(cr, cw, handler))).await.unwrap();
        assert_eq!(info.protocol, rpc::PROTOCOL_VERSION);
    }

    /// Opens the project over there, trusted.
    async fn open(&self) {
        self.connect().await;
        ops::project::open_project(&self.here, "w7", self.root.clone()).await.unwrap();
        self.there.trust.inherit(&self.root).unwrap();
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting for {what}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn commands_run_on_the_server_and_never_here() {
    let rig = Rig::new().await;
    let note = rig.root.join("note.txt");
    let err = ops::fs::fs_read_text(&rig.here, "w7", note.clone()).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Unavailable, "without a connection nothing is read here: {err}");

    rig.open().await;
    assert!(rig.there.project("main").is_ok());
    assert!(rig.here.project("w7").is_err(), "the window's own host opened the folder");
    let doc = ops::doc::doc_open(&rig.here, "w7", note.clone()).await.unwrap();
    assert_eq!(doc.text, "remote text\n");
    let insert = ide_core::text::ChangeSet {
        changes: vec![ide_core::text::TextChange { from: 0, to: 0, insert: "ünï ".into() }],
    };
    ops::doc::doc_edit(&rig.here, "w7", doc.id, doc.version, insert).await.unwrap();
    ops::doc::doc_save(&rig.here, "w7", doc.id).await.unwrap();
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "ünï remote text\n");

    let missing = ops::doc::doc_open(&rig.here, "w7", rig.root.join("none")).await.unwrap_err();
    assert_eq!(missing.kind, ErrorKind::NotFound, "the server's own error comes back: {missing}");
    // A command that isn't async, from a thread without a runtime as the UI's.
    let (here, new) = (rig.here.clone(), rig.root.join("new.txt"));
    std::thread::spawn(move || ops::fs::fs_create_file(&here, "w7", new).unwrap()).join().unwrap();
    assert!(rig.root.join("new.txt").is_file());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn terminal_input_stays_in_order_and_output_streams_back() {
    let rig = Rig::new().await;
    rig.open().await;
    let output = Arc::new(Mutex::new(String::new()));
    let seen = output.clone();
    let options = ide_terminal::TerminalOptions {
        cwd: rig.root.clone().into(),
        shell: Some("/bin/sh".into()),
        args: Vec::new(),
        env: Default::default(),
        cols: 200,
        rows: 24,
        shell_integration: false,
    };
    let channel = Channel::new(move |chunk: String| seen.lock().push_str(&chunk));
    let id = ops::term::term_spawn(&rig.here, "w7", options, channel).await.unwrap().id;
    for c in "echo 0123456789abcdefghijklmnopqrstuvwxyz | tr a-z A-Z\n".chars() {
        ops::term::term_write(&rig.here, id, c.to_string()).unwrap();
    }
    until("the command's output", || output.lock().contains("0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ")).await;
    ops::term::term_kill(&rig.here, id).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn events_reach_the_window_and_a_dropped_connection_is_reported_once() {
    let rig = Rig::new().await;
    rig.open().await;
    let doc = ops::doc::doc_open(&rig.here, "w7", rig.root.join("note.txt")).await.unwrap();
    std::fs::write(rig.root.join("note.txt"), "changed over there\n").unwrap();
    ops::doc::doc_sync_from_disk(&rig.here, "w7").await.unwrap();
    until("an event of the document", || {
        rig.events.0.lock().iter().any(|e| matches!(e, IdeEvent::DocPatched { doc: d, .. } if *d == doc.id))
    })
    .await;

    ide_host::rpc::PeerHandle::current(&*rig.server).unwrap().kill();
    until("the end of the connection", || !rig.notices.lock().is_empty()).await;
    assert_eq!(*rig.notices.lock(), [LinkEvent::Closed]);
    assert!(!rig.link.connected());
    let err = ops::doc::doc_save(&rig.here, "w7", doc.id).await.unwrap_err();
    assert_eq!(err.kind, ErrorKind::Unavailable);

    // The same project, document and id again.
    let instance = rig.link.instance();
    rig.connect().await;
    assert!(!instance.is_empty());
    assert_eq!(rig.link.instance(), instance, "the server went on");
    ops::project::open_project(&rig.here, "w7", rig.root.clone()).await.unwrap();
    assert_eq!(ops::doc::doc_snapshot(&rig.here, "w7", doc.id).await.unwrap().text, "changed over there\n");
    rig.link.disconnect();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(*rig.notices.lock(), [LinkEvent::Closed], "a disconnect asked for is no loss");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_replaced_session_says_so_whichever_way_the_server_tells() {
    let rig = Rig::new().await;
    rig.open().await;
    let peer = ide_host::rpc::PeerHandle::current(&*rig.server).unwrap();
    let answer = peer.request::<_, ()>(rpc::SESSION_REPLACED, (), None);
    tokio::time::timeout(Duration::from_secs(5), answer).await.unwrap().unwrap();
    assert_eq!(*rig.notices.lock(), [LinkEvent::TakenOver]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn withdrawn_trust_stops_every_command() {
    let rig = Rig::new().await;
    rig.open().await;
    rig.here.require_trust("w7").unwrap();
    rig.trusted.store(false, Ordering::SeqCst);
    assert!(rig.here.require_trust("w7").is_err());
    let note = rig.root.join("note.txt");
    assert_eq!(ops::fs::fs_read_text(&rig.here, "w7", note).await.unwrap_err().message, "not trusted");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn global_settings_stay_here_and_project_settings_go_there() {
    use ide_workspace::SettingsScope::{Global, Project};
    let rig = Rig::new().await;
    rig.open().await;
    ops::project::settings_set(&rig.here, "w7", Global, "editor.fontSize".into(), "19".into()).unwrap();
    assert_eq!(ops::project::settings_get(&rig.here, "w7").editor.font_size, 19.0);
    assert_ne!(rig.there.global_settings.effective().editor.font_size, 19.0);
    assert!(rig.there.project("main").unwrap().settings.effective().editor.soft_wrap);
    ops::project::settings_set(&rig.here, "w7", Project, "editor.softWrap".into(), "false".into()).unwrap();
    assert!(!rig.there.project("main").unwrap().settings.effective().editor.soft_wrap);
}
