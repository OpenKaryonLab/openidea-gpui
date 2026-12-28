//! SSH is used only to reach an explicitly chosen host, bootstrap its server and forward selected ports.

use super::{client, windows};
use ide_core::remote_settings::{SshAuth, SshConfiguration};
use ide_core::{IdeError, IdeResult};
use ide_host::Host;
use ide_jsonrpc::Peer;
use ide_ssh::shell::quote;
use ide_ssh::{RemoteFs, Session, SshTarget};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Host-key rejection and a forbidden folder can also be PermissionDenied. Neither
/// should solicit a new secret or retry a previously rejected one.
pub fn credential_error(error: &IdeError) -> bool {
    error.kind == ide_core::error::ErrorKind::PermissionDenied
        && [
            "SSH authentication failed for ",
            "SSH password required for ",
            "SSH key passphrase required for ",
            "cannot decrypt SSH key ",
        ]
        .iter()
        .any(|prefix| error.message.starts_with(*prefix))
}

pub fn aliases(text: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for line in text.lines() {
        let mut words = line.split('#').next().unwrap_or_default().split([' ', '\t', '=']).filter(|s| !s.is_empty());
        if words.next().is_some_and(|key| key.eq_ignore_ascii_case("Host")) {
            names.extend(words.filter(|s| !s.contains(['!', '*', '?'])).map(String::from));
        }
    }
    names
}

#[derive(Clone)]
pub struct Target {
    config: SshConfiguration,
    secret: Option<String>,
    pub path: String,
}

impl Target {
    pub fn new(host: &Host, name: &str, path: &str, password: bool, secret: String) -> IdeResult<Self> {
        let name = name.trim();
        if name.is_empty() || name.contains(char::is_whitespace) {
            return Err(IdeError::invalid("Enter an SSH host or user@host."));
        }
        let mut config = host.ssh.configs().into_iter().find(|c| c.label() == name).unwrap_or_else(|| {
            let (user, host) = name.split_once('@').unwrap_or(("", name));
            let (host, port) = host
                .rsplit_once(':')
                .and_then(|(address, port)| Some((address, Some(port.parse::<u16>().ok()?))))
                .unwrap_or((host, None));
            SshConfiguration { host: host.into(), user: user.into(), port, ..Default::default() }
        });
        if config.host.is_empty() || config.host.starts_with('-') || config.host.contains(['/', '\\', '@']) {
            return Err(IdeError::invalid("Invalid SSH host"));
        }
        // The field label determines how a typed secret may be used. A matching saved
        // configuration must never turn a key passphrase into a password or vice versa.
        let saved = (!config.id.is_empty() && password == (config.auth == SshAuth::Password))
            .then(|| host.ssh.secret(&config))
            .flatten();
        if password {
            config.auth = SshAuth::Password;
        } else if config.auth == SshAuth::Password {
            config.auth = SshAuth::OpenSsh;
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        config.id = format!("remote:{}:{}", NEXT.fetch_add(1, Ordering::Relaxed), config.label());
        let secret = (!secret.is_empty()).then_some(secret).or(saved);
        Ok(Self { config, path: path.trim().to_owned(), secret })
    }

    pub fn uses_password(&self) -> bool {
        self.config.auth == SshAuth::Password
    }

    /// Reauthenticate the same endpoint without re-resolving a possibly changed saved profile.
    pub fn replace_secret(&mut self, value: String) {
        self.secret = (!value.is_empty()).then_some(value);
    }

    pub fn id(&self) -> String {
        self.config.id.clone()
    }
    pub fn label(&self) -> String {
        self.config.label()
    }

    pub async fn test(self, host: &Host) -> IdeResult<String> {
        ide_host::ops::ssh::ssh_test(host, self.config, self.secret).await
    }

    pub async fn prepare(&self, host: &Host) -> IdeResult<Prepared> {
        let session =
            Arc::new(host.ssh.connect(&self.id(), &SshTarget::from(&self.config), self.secret.as_deref()).await?);
        let sftp = session.sftp().await?;
        let path = self.path.strip_prefix("~/").unwrap_or(&self.path);
        let drive = ide_ssh::windows::drive_path(path);
        let path = drive.as_deref().unwrap_or(if path.is_empty() || path == "~" { "." } else { path });
        let canonical = sftp.canonicalize(path).await;
        sftp.close().await.ok();
        let root = canonical.map_err(|e| IdeError::invalid(format!("Cannot resolve the remote folder: {e}")))?;
        let drive = windows::folder(&session, &root).await?;
        let windows = drive.is_some();
        let root = drive.unwrap_or(root);
        if !client::folder(&root) {
            return Err(IdeError::invalid("Invalid remote folder"));
        }
        let location =
            serde_json::json!([{"kind": "ssh", "config": self.label(), "address": session.label()}, root]).to_string();
        Ok(Prepared { session, root, location, windows })
    }

    pub async fn folders(&self, host: &Host) -> IdeResult<Vec<String>> {
        let prepared = self.prepare(host).await?;
        let fs = RemoteFs::new(prepared.session.sftp().await?);
        let listed = if prepared.windows { format!("/{}", prepared.root) } else { prepared.root.clone() };
        let children = fs.list(&listed).await;
        fs.close().await;
        let mut folders: Vec<_> = children?.into_iter().filter(|e| e.is_dir).map(|e| e.path).collect();
        if prepared.windows {
            folders.iter_mut().for_each(|path| *path = path.trim_start_matches('/').to_owned());
        }
        folders.sort();
        folders.insert(0, prepared.root.clone());
        if let Some(parent) = ide_ssh::sftp::parent(&prepared.root) {
            // `C:` alone is not the drive's root.
            let root = if prepared.windows && !parent.contains('/') { "/" } else { "" };
            folders.insert(0, format!("{parent}{root}"));
        }
        Ok(folders)
    }
}

pub struct Prepared {
    pub session: Arc<Session>,
    pub root: String,
    pub location: String,
    pub windows: bool,
}

impl Prepared {
    /// Installs the server when needed and opens the folder in `remote`, the host of `window`. Returns the folder as the server
    /// names it.
    pub async fn connect(
        self,
        host: &Host,
        data: PathBuf,
        remote: &Arc<Host>,
        window: &str,
    ) -> IdeResult<(String, Arc<Session>)> {
        client::check_trust(&host.trust, &self.location)?;
        let command = if self.windows {
            windows::attach_command(&self.session, &data, &self.root).await?
        } else {
            let bin = ensure_server(&self.session, &data).await?;
            ide_ssh::shell::posix_command(&format!("{} --attach {} 2>&1", quote(&bin), quote(&self.root)))
        };
        let stream = self
            .session
            .exec_stream_raw(&command)
            .await
            .map_err(|e| IdeError::unavailable(format!("Cannot start openidea-server: {e}")))?;
        let (reader, writer) = tokio::io::split(stream);
        let root =
            client::open(remote, window, &self.root, |handler| Ok(Peer::connect(reader, writer, handler))).await?;
        Ok((root, self.session))
    }
}

/// Keep the remote machine from choosing which local file gets uploaded. Only known platforms
/// can select a package, and a site's explicit override takes precedence over a bundled server.
pub(super) fn server_binary(data: &Path, uname: &str) -> Option<Server> {
    let mut parts = uname.split_whitespace();
    let os = match parts.next()? {
        "Darwin" => "macos",
        "Linux" => "linux",
        "Windows" => "windows",
        _ => return None,
    };
    let arch = match parts.next()? {
        "arm64" | "aarch64" => "aarch64",
        "amd64" | "x86_64" => "x86_64",
        _ => return None,
    };
    let local = std::env::var_os("OPENIDEA_SERVER_BINARY")
        .map(PathBuf::from)
        .or_else(|| {
            if os != std::env::consts::OS || arch != std::env::consts::ARCH {
                return None;
            }
            Some(
                std::env::current_exe()
                    .ok()?
                    .with_file_name(format!("openidea-server{}", std::env::consts::EXE_SUFFIX)),
            )
            .filter(|p| p.is_file())
        })
        .or_else(|| {
            Some(ide_tools::server::cached_path(data, env!("CARGO_PKG_VERSION"), os, arch)).filter(|p| p.is_file())
        });
    Some(local.map_or(Server::Release { os, arch }, Server::Local))
}

/// The local server build to upload.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Server {
    Local(PathBuf),
    /// No build for this platform here yet: the verified release download.
    Release {
        os: &'static str,
        arch: &'static str,
    },
}

impl Server {
    pub(super) async fn path(self, data: &Path) -> IdeResult<PathBuf> {
        let data = data.to_owned();
        let cancel = ide_core::CancellationToken::new();
        let _stop = cancel.clone().drop_guard();
        tokio::task::spawn_blocking(move || self.fetch(&data, &ide_tools::server::ReleaseSource::default(), &cancel))
            .await
            .map_err(|e| IdeError::internal(e.to_string()))?
    }

    /// [`Self::path`] on a thread that may block.
    pub(super) fn fetch(
        self,
        data: &Path,
        source: &ide_tools::server::ReleaseSource,
        cancel: &ide_core::CancellationToken,
    ) -> IdeResult<PathBuf> {
        let (os, arch) = match self {
            Self::Local(path) => return Ok(path),
            Self::Release { os, arch } => (os, arch),
        };
        let version = env!("CARGO_PKG_VERSION");
        ide_tools::server::fetch(data, version, os, arch, source, cancel, &|_| {}).map_err(|e| {
            IdeError::unavailable(format!(
                "Could not download openidea-server {version} for {os}-{arch}: {}. Install openidea-server on the remote machine or set OPENIDEA_SERVER_BINARY to a build for {os}-{arch}.",
                e.message.trim_end_matches('.')
            ))
        })
    }
}

/// Whether `openidea-server --version` names this client's protocol, which `initialize` requires.
fn speaks_protocol(version: &str) -> bool {
    let protocol = version.trim().strip_suffix(')').and_then(|s| s.rsplit_once("(protocol ")).map(|(_, n)| n);
    protocol.and_then(|n| n.parse().ok()) == Some(ide_host::rpc::PROTOCOL_VERSION)
}

/// The server a host gets.
pub(super) enum Choice {
    /// Its own, at this path over there.
    Installed(String),
    /// The build at this path here.
    Upload(PathBuf),
}

/// Picks between the server `installed` on a machine that calls itself `uname` and a build to upload; `version`
/// answers what the installed one prints for `--version`.
pub(super) async fn choose_server(
    data: &Path,
    uname: &str,
    installed: Option<String>,
    version: impl AsyncFnOnce(String) -> IdeResult<String>,
) -> IdeResult<Choice> {
    let server = match (server_binary(data, uname), installed) {
        (Some(Server::Local(path)), _) => return Ok(Choice::Upload(path)),
        (None, installed) => {
            return installed.map(Choice::Installed).ok_or_else(|| {
                IdeError::unavailable(
                    "Install openidea-server on the host or set OPENIDEA_SERVER_BINARY to a compatible local binary.",
                )
            });
        }
        // A download can wait long behind a firewall: a server already there that speaks this protocol comes first.
        (Some(release), Some(bin)) => {
            if speaks_protocol(&version(bin.clone()).await?) {
                return Ok(Choice::Installed(bin));
            }
            release
        }
        (Some(release), None) => release,
    };
    server.path(data).await.map(Choice::Upload)
}

async fn ensure_server(session: &Session, data: &Path) -> IdeResult<String> {
    let probe = session
        .exec("uname -sm; command -v openidea-server || true", None)
        .await?
        .into_stdout("checking the server")?;
    let mut lines = probe.lines();
    let uname = lines.next().unwrap_or_default();
    let installed = lines.find(|s| client::absolute(s)).map(String::from);
    let version = async |bin: String| {
        let version = session.exec(&format!("{} --version", quote(&bin)), None).await?;
        Ok(if version.success() { version.stdout_str() } else { String::new() })
    };
    let path = match choose_server(data, uname, installed, version).await? {
        Choice::Installed(bin) => return Ok(bin),
        Choice::Upload(path) => path,
    };
    let fs = RemoteFs::new(session.sftp().await?);
    let home = fs.resolve("~").await;
    fs.close().await;
    let bytes = tokio::fs::read(path).await?;
    let build = blake3::hash(&bytes).to_hex();
    let bin = format!("{}/.karyoforge/server/{}/{build}/openidea-server", home?, env!("CARGO_PKG_VERSION"));
    if session.exec(&format!("test -x {}", quote(&bin)), None).await?.success() {
        return Ok(bin);
    }
    // Publish atomically. Other windows may be using a different build.
    let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let tmp = format!("{bin}.{nonce}.part");
    session.put(&tmp, &bytes).await?;
    let cmd = format!("chmod 700 {tmp} && mv -f {tmp} {bin}", tmp = quote(&tmp), bin = quote(&bin));
    session.exec(&cmd, None).await?.into_stdout("installing the server")?;
    Ok(bin)
}

/// Installs the server on its stdin as the build `$1` and prints its path.
pub(super) const INSTALL: &str = r#"set -eu
d="$HOME/.karyoforge/server/$1"
mkdir -p "$d"
p="$d/openidea-server.part.$$"
cat > "$p"
chmod 700 "$p"
mv -f "$p" "$d/openidea-server"
printf '%s' "$d/openidea-server""#;

pub(super) const PORTS: &str = "if command -v ss >/dev/null && command -v awk >/dev/null; then ss -H -lnt | awk '{print $4}'; \
     elif [ -r /proc/net/tcp ]; then cat /proc/net/tcp; cat /proc/net/tcp6 2>/dev/null || true; \
     else lsof -nP -iTCP -sTCP:LISTEN -Fn; fi";

/// Ask the selected host's own socket table, without making any network probes.
pub async fn ports(session: Arc<Session>) -> IdeResult<BTreeSet<u16>> {
    let output = session.exec(PORTS, None).await?.into_stdout("listing remote ports")?;
    Ok(parse_ports(&output))
}

pub(super) fn parse_ports(output: &str) -> BTreeSet<u16> {
    // `/proc/net/tcp`: "0: 0100007F:1F90 00000000:0000 0A …", where 0A is a listening socket.
    let port = |line: &str| {
        let mut fields = line.split_whitespace();
        if let (Some(_), Some(local), Some(_), Some(state)) =
            (fields.next().filter(|n| n.ends_with(':')), fields.next(), fields.next(), fields.next())
        {
            return u16::from_str_radix(local.rsplit_once(':')?.1, 16).ok().filter(|_| state == "0A");
        }
        line.trim().rsplit_once(':')?.1.parse().ok()
    };
    output.lines().filter_map(port).filter(|&p| p > 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concrete_aliases_and_listener_addresses() {
        let denied = |message| IdeError::new(ide_core::error::ErrorKind::PermissionDenied, message);
        assert!(credential_error(&denied("SSH authentication failed for user@box")));
        assert!(credential_error(&denied("SSH key passphrase required for /key")));
        assert!(!credential_error(&denied("SSH host key changed for user@box")));
        assert_eq!(
            aliases("Host * !ignored\nHOST=box dev-? # note\n  HostName other\nHost dev box\n"),
            BTreeSet::from(["box".into(), "dev".into()])
        );
        assert_eq!(parse_ports("*:3000\n[::1]:8080\nn127.0.0.1:3000\np35\n*:0\n"), BTreeSet::from([3000, 8080]));
        let proc = "  sl  local_address rem_address   st tx_queue rx_queue\n   \
                    0: 0100007F:1F90 00000000:0000 0A 00000000:00000000\n   \
                    1: 0100007F:2328 0100007F:1F90 01 00000000:00000000\n";
        assert_eq!(parse_ports(proc), BTreeSet::from([8080]), "the connection is no listener");
        assert!(server_binary(Path::new("/"), "Linux ../../etc").is_none());
    }

    #[test]
    fn a_platform_without_a_local_build_gets_the_release_server() {
        if std::env::var_os("OPENIDEA_SERVER_BINARY").is_some() {
            return;
        }
        let data = tempfile::tempdir().unwrap();
        // This app never bundles a server for another operating system.
        let (uname, os, arch) = if cfg!(target_os = "macos") {
            ("Linux x86_64", "linux", "x86_64")
        } else {
            ("Darwin arm64", "macos", "aarch64")
        };
        assert!(server_binary(data.path(), uname).is_some(), "a supported host must get a server");
        assert_eq!(server_binary(data.path(), uname), Some(Server::Release { os, arch }));
        let cached = ide_tools::server::cached_path(data.path(), env!("CARGO_PKG_VERSION"), os, arch);
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, b"server").unwrap();
        assert_eq!(server_binary(data.path(), uname), Some(Server::Local(cached)));
        assert_eq!(server_binary(data.path(), "Plan9 x86_64"), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_compatible_server_on_the_host_is_used_without_a_download() {
        if std::env::var_os("OPENIDEA_SERVER_BINARY").is_some() {
            return;
        }
        let uname = if cfg!(target_os = "macos") { "Linux x86_64" } else { "Darwin arm64" };
        let tmp = tempfile::tempdir().unwrap();
        let port = ide_ssh::testing::sshd(
            tmp.path().into(),
            Arc::new(move |cmd| match cmd {
                "uname -sm; command -v openidea-server || true" => (format!("{uname}\n/opt/bin/openidea-server\n"), 0),
                "/opt/bin/openidea-server --version" => {
                    (format!("openidea-server 0.1.0 (protocol {})\n", ide_host::rpc::PROTOCOL_VERSION), 0)
                }
                _ => (String::new(), 127),
            }),
        )
        .await;
        let target = SshTarget {
            host: "127.0.0.1".into(),
            port: Some(port),
            user: "dev".into(),
            auth: SshAuth::Password,
            key_file: String::new(),
        };
        let files = ide_ssh::SshFiles { known_hosts: tmp.path().join("known_hosts"), config: None };
        let session = match Session::connect(&target, Some("secret"), &files).await {
            Err(ide_ssh::ConnectError::UnknownHostKey(key)) => {
                key.trust(&files.known_hosts).unwrap();
                Session::connect(&target, Some("secret"), &files).await.ok().unwrap()
            }
            other => other.ok().unwrap(),
        };
        let data = tmp.path().join("data");
        assert_eq!(ensure_server(&session, &data).await.unwrap(), "/opt/bin/openidea-server");
        assert!(!data.join("server").exists(), "nothing was downloaded");

        assert!(speaks_protocol(&format!("openidea-server 0.2.0 (protocol {})", ide_host::rpc::PROTOCOL_VERSION)));
        assert!(!speaks_protocol(&format!("openidea-server 0.2.0 (protocol {})", ide_host::rpc::PROTOCOL_VERSION + 1)));
        assert!(!speaks_protocol("openidea-server 0.2.0"));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ssh_requires_host_and_project_trust_and_forwards_only_selected_ports() {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        use tokio::net::{TcpListener, TcpStream};

        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path();
        std::fs::create_dir_all(base.join("project/child")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ssh_port = ide_ssh::testing::sshd(
            base.into(),
            Arc::new(move |cmd| {
                if cmd.starts_with("if command -v ss") {
                    (format!("127.0.0.1:{port}\n"), 0)
                } else {
                    ("Linux".into(), 0)
                }
            }),
        )
        .await;
        let mut host = Host::new(ide_host::HostConfig {
            config_dir: base.join("config"),
            data_dir: base.join("data"),
            local_data_dir: base.join("data"),
            languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
            syntax: Arc::default(),
            sink_for: Box::new(|_| Arc::new(ide_core::NullSink)),
            owner: |w| w,
            runtime: tokio::runtime::Handle::current(),
            project_environment: false,
        });
        host.ssh = Arc::new(ide_ssh::SshManager::with_files(
            base.join("secrets"),
            ide_ssh::SshFiles { known_hosts: base.join("known_hosts"), config: None },
        ));
        host.ssh.set_configs(vec![
            SshConfiguration { id: "p".into(), host: "box".into(), auth: SshAuth::Password, ..Default::default() },
            SshConfiguration { id: "k".into(), host: "other".into(), auth: SshAuth::KeyPair, ..Default::default() },
        ]);
        host.ssh.set_secret("p", Some("password".into()), false).unwrap();
        host.ssh.set_secret("k", Some("passphrase".into()), false).unwrap();
        let credentials = |name, password, secret: &str| {
            let t = Target::new(&host, name, "~", password, secret.into()).unwrap();
            (t.config.auth, t.secret)
        };
        assert_eq!(credentials("box", false, "typed"), (SshAuth::OpenSsh, Some("typed".into())));
        assert_eq!(credentials("box", false, ""), (SshAuth::OpenSsh, None));
        assert_eq!(credentials("box", true, ""), (SshAuth::Password, Some("password".into())));
        assert_eq!(credentials("other", true, ""), (SshAuth::Password, None));
        assert_eq!(credentials("other", false, ""), (SshAuth::KeyPair, Some("passphrase".into())));
        let target =
            Target::new(&host, &format!("dev@127.0.0.1:{ssh_port}"), "/project", true, "secret".into()).unwrap();
        let mut renewed = target.clone();
        renewed.replace_secret(String::new());
        assert!(renewed.secret.is_none());
        renewed.replace_secret("replacement".into());
        assert_eq!(renewed.secret.as_deref(), Some("replacement"));
        assert!(renewed.uses_password());
        assert_eq!((renewed.id(), renewed.label()), (target.id(), target.label()));
        let unknown = target.clone().test(&host).await.unwrap_err();
        assert!(unknown.message.starts_with("Unknown SSH host key for "), "{unknown}");
        ide_host::ops::ssh::ssh_trust_host(&host, target.id()).await.unwrap();
        assert!(target.clone().test(&host).await.unwrap().contains("Linux"));
        assert!(target.folders(&host).await.unwrap().contains(&"/project/child".to_string()));
        let prepared = target.prepare(&host).await.unwrap();
        let session = prepared.session.clone();
        let host = Arc::new(host);
        let err = prepared.connect(&host, base.to_owned(), &host, "w").await.err().unwrap();
        assert!(err.message.contains("Trust this remote project"));
        assert_eq!(ports(session.clone()).await.unwrap(), BTreeSet::from([port]));
        let tunnel = ide_ssh::Tunnel::listen_on(session, None, "127.0.0.1", port).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut client = TcpStream::connect(("127.0.0.1", tunnel.port())).await.unwrap();
            client.write_all(b"remote").await.unwrap();
            let (mut service, _) = listener.accept().await.unwrap();
            let mut payload = [0; 6];
            service.read_exact(&mut payload).await.unwrap();
            assert_eq!(&payload, b"remote");
        })
        .await
        .unwrap();
        tunnel.close().await;
    }
}
