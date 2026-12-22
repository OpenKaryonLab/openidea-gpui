use super::{container, ssh};
use ide_core::{IdeError, IdeResult};
use ide_host::Host;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Port(pub String, pub u16);

impl Port {
    pub fn local(number: u16) -> Self {
        Self("127.0.0.1".into(), number)
    }
    pub fn label(&self) -> String {
        if self.0 == "127.0.0.1" { self.1.to_string() } else { format!("{}:{}", self.0, self.1) }
    }
}

pub enum Tunnel {
    Ssh(ide_ssh::Tunnel),
    Container(ide_remote::container_tunnel::Tunnel),
}

impl Tunnel {
    pub fn port(&self) -> u16 {
        match self {
            Self::Ssh(t) => t.port(),
            Self::Container(t) => t.port(),
        }
    }
}

#[derive(Clone)]
pub enum Transport {
    Ssh(Arc<ide_ssh::Session>),
    Container(Arc<container::Container>),
}

impl Transport {
    pub async fn listeners(&self) -> IdeResult<BTreeSet<Port>> {
        let ports = match self {
            Self::Ssh(session) => ssh::ports(session.clone()).await?,
            Self::Container(c) => c.listeners().await?,
        };
        Ok(ports.into_iter().map(Port::local).collect())
    }

    pub async fn forward(&self, port: &Port) -> IdeResult<Tunnel> {
        match self {
            Self::Ssh(session) => {
                ide_ssh::Tunnel::listen_on(session.clone(), Some(port.1), "127.0.0.1", port.1).await.map(Tunnel::Ssh)
            }
            Self::Container(c) => c.forward(port).await,
        }
    }
}

/// A connection whose project is open on its server.
pub struct Connected {
    /// The project's folder over there (a container's own, not the local one it was built from).
    pub root: String,
    pub transport: Transport,
    pub tunnels: BTreeMap<Port, Tunnel>,
}

#[derive(Clone)]
pub enum Target {
    Ssh(ssh::Target),
    Container(PathBuf),
}

impl Target {
    pub fn label(&self) -> String {
        match self {
            Self::Ssh(target) => target.label(),
            Self::Container(_) => "Dev Container".into(),
        }
    }
    pub async fn prepare(&self, host: &Host) -> IdeResult<Prepared> {
        match self {
            Self::Ssh(ssh) => {
                let ready = ssh.prepare(host).await?;
                Ok(Prepared {
                    location: ready.location.clone(),
                    root: ready.root.clone(),
                    endpoint: Endpoint::Ssh(ready),
                })
            }
            Self::Container(folder) => {
                let canonical = tokio::fs::canonicalize(folder).await?;
                if !host.trust.trusted(&canonical)? {
                    return Err(IdeError::invalid("Trust the local project before reopening it in a container."));
                }
                let root = ide_core::ipc_path::to_ipc(&canonical);
                let location = serde_json::json!([{"kind":"devContainer","folder":root,"config":""}]).to_string();
                // The Dev Containers CLI and the container's labels name the folder as it was opened.
                Ok(Prepared { location, root, endpoint: Endpoint::Container(folder.clone()) })
            }
        }
    }
}

enum Endpoint {
    Ssh(ssh::Prepared),
    Container(PathBuf),
}

pub struct Prepared {
    pub location: String,
    pub root: String,
    endpoint: Endpoint,
}

impl Prepared {
    #[cfg(all(test, unix))]
    pub fn container_folder(&self) -> Option<&std::path::Path> {
        match &self.endpoint {
            Endpoint::Container(folder) => Some(folder),
            Endpoint::Ssh(_) => None,
        }
    }

    /// Starts the server and opens the project in `remote`, the host of `window`; `host` is this
    /// machine's, `data` its data folder.
    pub async fn connect(self, host: &Host, data: PathBuf, remote: &Arc<Host>, window: &str) -> IdeResult<Connected> {
        match self.endpoint {
            Endpoint::Ssh(ssh) => {
                let transport = Transport::Ssh(ssh.connect(host, data, remote, window).await?);
                Ok(Connected { root: self.root, transport, tunnels: BTreeMap::new() })
            }
            Endpoint::Container(folder) => container::connect(host, folder, self.location, data, remote, window).await,
        }
    }
}
