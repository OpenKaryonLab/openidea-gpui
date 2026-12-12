//! The remote project has a separate op and event boundary. Neither paths nor events from this peer
//! enter a local workspace, and a disconnected project never falls back to opening a local path.

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use ide_core::{IdeError, IdeEvent, IdeResult};
use ide_host::rpc::{self, EventMessage, Invoke, ServerInfo};
use ide_host::trust::TrustStore;
use ide_jsonrpc::{Handler, Peer};
use ide_workspace::DocumentInfo;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub enum Event {
    Modified,
    Notice(String),
    TakenOver,
    Closed,
}

struct Client(UnboundedSender<Event>);

impl Handler for Client {
    fn on_notification(&self, method: &str, params: Value) {
        let event = match method {
            rpc::SESSION_REPLACED => Event::TakenOver,
            "event" => {
                let Ok(m) = serde_json::from_value::<EventMessage>(params) else { return };
                if m.window.as_deref().is_some_and(|w| w != "main") || !rpc::client_accepts(&m.event, false) {
                    return;
                }
                match m.event {
                    IdeEvent::FsChanged { .. } => Event::Modified,
                    IdeEvent::Notify { title, body, .. } => Event::Notice(body.unwrap_or(title)),
                    IdeEvent::DocDiskConflict { .. } => Event::Notice("A file changed on the remote disk.".into()),
                    _ => return,
                }
            }
            _ => return,
        };
        self.0.unbounded_send(event).ok();
    }

    fn on_request(&self, method: &str, _: Value) -> Result<Value, (i64, String)> {
        // In particular a peer cannot read this desktop's plugin secrets.
        Err((ide_jsonrpc::codes::METHOD_NOT_FOUND, method.to_owned()))
    }
}

pub struct RemoteBackend {
    peer: Peer,
    pub root: String,
    trust: Arc<TrustStore>,
    location: String,
}

impl Drop for RemoteBackend {
    fn drop(&mut self) {
        self.peer.kill();
    }
}

pub fn check_trust(store: &TrustStore, location: &str) -> IdeResult<()> {
    if store.remote_decision(location)? != Some(true) {
        return Err(IdeError::invalid("Trust this remote project before opening it."));
    }
    Ok(())
}

pub fn absolute(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['\\', '\0', '\r', '\n'])
        && !path.split('/').any(|p| matches!(p, "." | ".."))
}

impl RemoteBackend {
    pub async fn open(
        start: impl FnOnce(Arc<dyn Handler>) -> IdeResult<Peer>,
        trust: Arc<TrustStore>,
        location: String,
        root: String,
    ) -> IdeResult<(Arc<Self>, UnboundedReceiver<Event>)> {
        check_trust(&trust, &location)?;
        if !absolute(&root) {
            return Err(IdeError::invalid("Invalid remote folder"));
        }
        let (notify, events) = unbounded();
        let peer = start(Arc::new(Client(notify.clone())))?;
        let this = Arc::new(Self { peer, trust, location, root });
        let info: ServerInfo = tokio::time::timeout(
            Duration::from_secs(30),
            this.peer.request("initialize", json!({"version": rpc::PROTOCOL_VERSION}), None),
        )
        .await
        .map_err(|_| IdeError::unavailable("The remote server did not start in 30 seconds."))?
        .map_err(rpc::error_from_reply)?;
        if info.protocol != rpc::PROTOCOL_VERSION {
            return Err(IdeError::unavailable(format!(
                "Remote server protocol {} is incompatible with {}.",
                info.protocol,
                rpc::PROTOCOL_VERSION
            )));
        }
        let opened: Value = this.invoke("open_project", json!({"path": this.root})).await?;
        if opened["root"].as_str() != Some(&this.root) {
            return Err(IdeError::invalid("Remote server opened a different project folder."));
        }
        let peer = this.peer.clone();
        tokio::spawn(async move {
            peer.closed().await;
            notify.unbounded_send(Event::Closed).ok();
        });
        Ok((this, events))
    }

    pub fn authorize(&self) -> IdeResult<()> {
        check_trust(&self.trust, &self.location)
    }

    async fn invoke<T: DeserializeOwned>(&self, cmd: &str, args: Value) -> IdeResult<T> {
        self.authorize()?;
        let call = Invoke { window: "main".into(), cmd: cmd.into(), args };
        self.peer.request("invoke", call, None).await.map_err(rpc::error_from_reply)
    }

    fn check_path(&self, path: &str) -> IdeResult<()> {
        let under =
            path.strip_prefix(self.root.trim_end_matches('/')).is_some_and(|s| s.is_empty() || s.starts_with('/'));
        if !absolute(path) || !under {
            return Err(IdeError::invalid("Path is outside this remote project"));
        }
        Ok(())
    }

    pub async fn files(&self, path: &str) -> IdeResult<Vec<ide_vfs::FileEntry>> {
        self.check_path(path)?;
        self.invoke("fs_read_dir", json!({"path": path})).await
    }

    async fn open_document(&self, path: &str) -> IdeResult<DocumentInfo> {
        self.check_path(path)?;
        self.invoke("doc_open", json!({"path": path})).await
    }

    pub async fn release(&self, id: ide_core::DocId) -> IdeResult<()> {
        self.invoke("doc_close", json!({"doc": id})).await
    }

    pub async fn document(&self, path: &str) -> IdeResult<DocumentInfo> {
        let doc = self.open_document(path).await?;
        // The editor owns a text snapshot, not a server document. A clean snapshot should
        // never pin stale text on the remote host. Recovered unsaved buffers stay alive
        // until their owner explicitly saves or discards them.
        if !doc.dirty {
            self.release(doc.id).await?;
        }
        Ok(doc)
    }

    /// IDs belong to one server process. Reopen by path after reconnect, accepting a
    /// previously submitted value only when the server holds exactly those bytes.
    pub async fn save(
        &self,
        path: &str,
        original: &str,
        attempted: Option<&str>,
        text: &str,
    ) -> IdeResult<DocumentInfo> {
        self.check_path(path)?;
        self.invoke::<()>("doc_sync_from_disk", json!({})).await?;
        let doc = self.open_document(path).await?;
        let result = self.write_document(&doc, original, attempted, text).await;
        // Close our transient reference on conflict too, so a failed doc_edit cannot
        // become the next read's baseline. Keep pre-existing recovered edits on failure.
        if !doc.dirty || result.is_ok() || doc.text == original || attempted == Some(doc.text.as_str()) {
            self.release(doc.id).await?;
        }
        result
    }

    async fn write_document(
        &self,
        doc: &DocumentInfo,
        original: &str,
        attempted: Option<&str>,
        text: &str,
    ) -> IdeResult<DocumentInfo> {
        let conflict = || IdeError::invalid("The remote file changed. Your draft was kept.");
        if doc.read_only || doc.too_large {
            return Err(IdeError::invalid("This remote file is read-only."));
        }
        if doc.text != text {
            if doc.text != original && attempted != Some(doc.text.as_str()) {
                return Err(conflict());
            }
            let changes = json!({"changes": [{"from": 0, "to": doc.text.encode_utf16().count(), "insert": text}]});
            let _: u32 =
                self.invoke("doc_edit", json!({"doc":doc.id, "baseVersion":doc.version, "changes":changes})).await?;
        }
        // An explicit doc_save overwrites disk conflicts. A remote edit and its save are
        // separate round trips, so check the disk on the server before writing.
        if !self.invoke::<bool>("doc_autosave", json!({"doc": doc.id})).await? {
            return Err(conflict());
        }
        let saved: DocumentInfo = self.invoke("doc_snapshot", json!({"doc": doc.id})).await?;
        if saved.dirty || saved.text != text {
            return Err(conflict());
        }
        Ok(saved)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use ide_host::{Host, HostConfig};
    use std::sync::OnceLock;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn remote_editor_uses_rpc_preserves_unicode_and_rechecks_trust() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        let root = base.join("project");
        std::fs::create_dir(&root).unwrap();
        let file = root.join("note.txt");
        let original = "📓 draft\n";
        std::fs::write(&file, original).unwrap();
        std::fs::create_dir(base.join("config")).unwrap();
        std::fs::write(base.join("config/settings.toml"), "[files]\nsyncOnFocus = false\n").unwrap();
        let root = root.canonicalize().unwrap().to_string_lossy().into_owned();
        let slot = Arc::new(OnceLock::new());
        let sink = slot.clone();
        let host = Arc::new(Host::new(HostConfig {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            local_data_dir: base.join("data"),
            languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Arc::default(),
            sink_for: Box::new(move |w| rpc::event_sink(sink.clone(), Some(w.to_string()))),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        let trust = host.trust.clone();
        let location = "test-host:/project";
        assert!(
            RemoteBackend::open(|_| panic!("started before trust"), trust.clone(), location.into(), root.clone())
                .await
                .is_err()
        );
        trust.decide_remote(location, true).unwrap();
        let (client, server) = tokio::io::duplex(1 << 20);
        let (sr, sw) = tokio::io::split(server);
        let serving = tokio::spawn(rpc::serve(host, rpc::Dispatcher::standard(), slot, sr, sw));
        let (cr, cw) = tokio::io::split(client);
        let (client, _) = RemoteBackend::open(
            |handler| Ok(Peer::connect(cr, cw, handler)),
            trust.clone(),
            location.into(),
            root.clone(),
        )
        .await
        .unwrap();
        let path = format!("{root}/note.txt");
        assert!(client.files(&root).await.unwrap().iter().any(|entry| entry.name == "note.txt"));
        assert!(client.files(&format!("{root}/../outside")).await.is_err());
        let doc = client.document(&path).await.unwrap();
        assert_eq!(doc.text, original);
        assert!(client.invoke::<DocumentInfo>("doc_snapshot", json!({"doc":doc.id})).await.is_err());
        client.save(&path, original, None, "écrit\n").await.unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "écrit\n");
        assert!(client.save(&path, original, None, "stale draft").await.is_err());
        // A save reached disk, but its reply was lost. A later edit can still be saved
        // without accepting unrelated text as the new baseline.
        client.save(&path, original, Some("écrit\n"), "second\n").await.unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "second\n");
        std::fs::write(&file, "external\n").unwrap();
        assert!(client.save(&path, original, Some("second\n"), "third\n").await.is_err());
        assert_eq!(client.document(&path).await.unwrap().text, "external\n");
        client.save(&path, "external\n", None, "écrit\n").await.unwrap();
        // Simulate losing the connection just after doc_edit, then an independent change
        // to the same file before our save retries against that dirty buffer.
        let doc = client.open_document(&path).await.unwrap();
        let changes = json!({"changes": [{"from": 0, "to": 0, "insert": "new "}]});
        let _: u32 = client
            .invoke("doc_edit", json!({"doc": doc.id, "baseVersion": doc.version, "changes": changes}))
            .await
            .unwrap();
        std::fs::write(&file, "someone else's edit\n").unwrap();
        assert!(client.save(&path, "écrit\n", None, "new écrit\n").await.is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "someone else's edit\n");
        assert_eq!(client.document(&path).await.unwrap().text, "new écrit\n");
        trust.decide_remote(location, false).unwrap();
        assert!(client.document(&path).await.is_err());
        drop(client);
        tokio::time::timeout(Duration::from_secs(10), serving).await.unwrap().unwrap();
    }
}
