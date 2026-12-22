//! History held by an ACP provider. Listing never opens a session or grants a client capability.
use super::*;

/// How long importing a session waits for the agent to start and replay it.
const IMPORT_TIMEOUT: Duration = if cfg!(test) { Duration::from_secs(3) } else { Duration::from_secs(120) };

impl AgentManager {
    fn check_import_trust(&self) -> IdeResult<()> {
        if let Some(check) = self.shared.dispatch_trust.read().clone() {
            check(&self.shared.paths.project_root, Isolation::Local).map_err(IdeError::invalid)?;
        }
        Ok(())
    }

    pub(super) fn order_sessions(&self, sessions: &mut Vec<ExternalSession>) {
        let Ok(root) = dunce::canonicalize(&self.shared.paths.project_root) else {
            sessions.clear();
            return;
        };
        // A lexical prefix is insufficient for local transcripts with ".." or symlinked
        // subfolders. Pin the resolved directory before exposing any title to the picker.
        sessions.retain_mut(|entry| {
            let Some(cwd) = entry.cwd.as_deref().and_then(|s| session_directory(s, &root)) else { return false };
            entry.cwd = Some(cwd);
            true
        });
        let mut seen = self.imported_session_ids();
        sessions.sort_by(|a, b| {
            b.updated_ms
                .total_cmp(&a.updated_ms)
                .then_with(|| a.provider.cmp(&b.provider))
                .then_with(|| a.session_id.cmp(&b.session_id))
        });
        sessions.retain(|s| seen.insert((s.provider.clone(), s.session_id.clone())));
    }

    /// Use a live connection when available. An explicit request for another
    /// provider starts a short-lived connection with no task or client handler.
    pub async fn listed_sessions(&self, provider: &str) -> IdeResult<Vec<ExternalSession>> {
        self.check_import_trust()?;
        let root = dunce::canonicalize(&self.shared.paths.project_root)
            .map_err(|_| IdeError::unavailable("The project is no longer available."))?;
        let live = self.tasks.read().values().find_map(|task| {
            task.live.lock().as_ref().filter(|l| l.provider == provider && !l.peer.is_closed()).cloned()
        });
        let mut out = tokio::time::timeout(PROBE_TIMEOUT, async {
            if let Some(live) = live {
                return pages(&live.peer, &live.init, &root, provider).await;
            }
            let spec = self.shared.spec(provider).ok_or_else(|| IdeError::invalid("Unknown agent."))?;
            let handler = acp::Dialect::wrap(Arc::new(ide_jsonrpc::NoopHandler));
            let peer = (self.shared.connector)(&spec, &root, handler.clone(), Box::new(|_| {}))
                .map_err(|_| IdeError::unavailable("Could not start the selected agent."))?;
            let connection = Listing(acp::Conn::new(peer, handler));
            let init = connection
                .0
                .initialize(&client_info())
                .await
                .map_err(|_| IdeError::unavailable("The agent could not initialize."))?;
            pages(&connection.0, &init, &root, provider).await
        })
        .await
        .map_err(|_| IdeError::unavailable("The agent did not answer in time."))??;
        self.check_import_trust()?;
        self.order_sessions(&mut out);
        Ok(out)
    }

    pub async fn import_listed_session(&self, provider: &str, session_id: &str) -> IdeResult<AgentTask> {
        // Revalidate against the owning agent, never accept a cwd or title from a client.
        let found = self
            .listed_sessions(provider)
            .await?
            .into_iter()
            .find(|s| s.session_id == session_id)
            .ok_or_else(|| IdeError::not_found("The agent no longer lists that session for this project."))?;
        self.load_import(found).await
    }

    /// Native Import Sessions waits for a successful replay of local recordings too.
    /// A failed replay must not consume the selected row or leave a blank task behind.
    pub async fn import_local_session(self: &Arc<Self>, provider: String, session_id: String) -> IdeResult<AgentTask> {
        self.check_import_trust()?;
        let manager = self.clone();
        let found = blocking(move || manager.local_recording(&provider, &session_id)).await?;
        self.load_import(found).await
    }

    async fn load_import(&self, found: ExternalSession) -> IdeResult<AgentTask> {
        self.check_import_trust()?;
        let (task, handle, epoch) = self.register_import(found, true)?;
        let loaded = tokio::time::timeout(IMPORT_TIMEOUT, handle.ensure_session(epoch)).await;
        if !matches!(loaded, Ok(Ok(_))) {
            let _ = self.delete(&task.id, None, false).await;
            return Err(IdeError::unavailable(match loaded {
                Err(_) => "The agent did not load the selected session in time. Try again.",
                Ok(_) => "The agent could not load the selected session. Try again.",
            }));
        }
        if let Err(error) = self.check_import_trust() {
            let _ = self.delete(&task.id, None, false).await;
            return Err(error);
        }
        handle.state.lock().ephemeral = false;
        handle.persist_for_epoch(epoch);
        handle.emit_task();
        handle.release_when_idle();
        Ok(task)
    }
}

struct Listing(acp::Conn);
impl Drop for Listing {
    fn drop(&mut self) {
        self.0.kill();
    }
}

async fn pages(
    peer: &acp::Conn,
    init: &acp::Negotiated,
    root: &Path,
    provider: &str,
) -> IdeResult<Vec<ExternalSession>> {
    if !init.session("list") || !init.load_session() {
        return Err(IdeError::unavailable("This agent cannot list resumable sessions. Try local history."));
    }
    let mut sessions = Vec::new();
    let mut seen = HashSet::new();
    let mut params = json!({ "cwd": root });
    loop {
        let page: Value = peer
            .request("session/list", &params, None)
            .await
            .map_err(|_| IdeError::unavailable("The agent could not list its sessions."))?;
        let rows = page["sessions"].as_array().ok_or_else(|| IdeError::invalid("Invalid session list."))?;
        sessions.extend(rows.iter().filter_map(|row| record(row, root, provider)));
        match &page["nextCursor"] {
            Value::Null => return Ok(sessions),
            Value::String(cursor) if cursor.is_empty() => return Ok(sessions),
            Value::String(cursor) if seen.len() < 1024 && seen.insert(cursor.clone()) => {
                params["cursor"] = json!(cursor);
            }
            _ => return Err(IdeError::invalid("Invalid or repeated session cursor.")),
        }
    }
}

fn record(row: &Value, root: &Path, provider: &str) -> Option<ExternalSession> {
    let id = row["sessionId"].as_str().filter(|s| !s.trim().is_empty())?;
    let cwd = session_directory(row["cwd"].as_str()?, root)?;
    let title = row["title"].as_str().filter(|s| !s.trim().is_empty()).unwrap_or(id);
    let updated_ms = row["updatedAt"]
        .as_str()
        .and_then(|t| t.parse::<jiff::Timestamp>().ok())
        .map_or(0., |t| t.as_millisecond() as f64);
    Some(ExternalSession {
        provider: provider.into(),
        session_id: id.into(),
        cwd: Some(cwd),
        title: external::short(title),
        updated_ms,
        in_use: false,
    })
}

fn session_directory(cwd: &str, root: &Path) -> Option<String> {
    let path = Path::new(cwd);
    if !path.is_absolute() {
        return None;
    }
    let resolved = dunce::canonicalize(path).ok()?;
    if !resolved.starts_with(root) || !resolved.is_dir() {
        return None;
    }
    resolved.to_str().map(str::to_owned)
}
