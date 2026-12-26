//! Opening a trusted remote project through a window's link (`ide_host::remote_link`).

use ide_core::{IdeError, IdeResult};
use ide_host::trust::TrustStore;
use ide_host::{Host, ops};
use ide_jsonrpc::{Handler, Peer};
use std::sync::Arc;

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

/// [`absolute`], or a folder on a drive of a Windows host: `C:/src`.
pub fn folder(path: &str) -> bool {
    let drive = ide_ssh::windows::native_path(path).filter(|native| native == path);
    absolute(path) || drive.is_some_and(|p| absolute(&p[2..]))
}

/// Connects the link of `remote` (a window's host) through the peer `start` makes and opens `root`
/// over there: the same project, documents and terminals when the server still has them. Returns the folder as the
/// server names it.
pub async fn open(
    remote: &Arc<Host>,
    window: &str,
    root: &str,
    start: impl FnOnce(Arc<dyn Handler>) -> IdeResult<Peer>,
) -> IdeResult<String> {
    if !folder(root) {
        return Err(IdeError::invalid("Invalid remote folder"));
    }
    let link = remote.remote_link().ok_or_else(|| IdeError::internal("not a remote window"))?;
    link.attach(start).await?;
    let opened = async {
        let info = ops::project::open_project(remote, window, root.into()).await?;
        let opened = ide_core::ipc_path::to_ipc(&info.root.0);
        // Windows opens a folder whatever the case it is written in, and answers with the real one.
        let same = opened == root || (!absolute(root) && folder(&opened) && opened.eq_ignore_ascii_case(root));
        if !same {
            return Err(IdeError::invalid("Remote server opened a different project folder."));
        }
        link.set_root(info.root.to_path_buf());
        if !info.trusted {
            // The user trusted this location here; the server only learns about it.
            ops::project::project_trust_set(remote, root.into(), true, false).await?;
        }
        Ok(opened)
    }
    .await;
    if opened.is_err() {
        link.disconnect();
    }
    opened
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;
    use std::path::Path;
    use std::sync::OnceLock;

    /// A host as `openidea-server` runs it, under `base`; call it on a Tokio runtime.
    pub fn server_host(base: &Path) -> (Arc<Host>, Arc<OnceLock<Peer>>) {
        let slot = Arc::new(OnceLock::new());
        let sink = slot.clone();
        let host = Arc::new(Host::new(ide_host::HostConfig {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            local_data_dir: base.join("data"),
            languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Arc::default(),
            sink_for: Box::new(move |w| ide_host::rpc::event_sink(sink.clone(), Some(w.to_string()))),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        }));
        (host, slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_plain_absolute_folder_is_opened() {
        for ok in ["/", "/srv/app", "/srv/.app/a b"] {
            assert!(absolute(ok), "{ok}");
        }
        for bad in ["", "srv", "//host/share", "/srv/../etc", "/srv/./a", "C:\\a", "/a\\b", "/a\nb"] {
            assert!(!absolute(bad), "{bad:?}");
        }
        for ok in ["C:/", "C:/src/my app", "/srv"] {
            assert!(folder(ok), "{ok}");
        }
        for bad in ["C:", r"C:\src", "/C:/../x", "C:/src/../x", "C://host", "C:x", "//host/share"] {
            assert!(!folder(bad), "{bad:?}");
        }
    }
}
