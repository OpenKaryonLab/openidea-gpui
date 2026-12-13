//! Reopen a trusted local folder using the Dev Containers CLI. Project lifecycle commands are
//! local code execution, so both the desktop project and this remote location require consent.

use super::client::{self, RemoteBackend};
use super::ssh;
use super::transport::{Connected, Port, Transport, Tunnel};
use ide_core::{IdeError, IdeResult};
use ide_host::{Host, ops::devcontainer as checks};
use ide_jsonrpc::Peer;
use ide_remote::container_tunnel::{self, Exec};
use ide_remote::devcontainer::{self, Up};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;

pub struct Container {
    docker: PathBuf,
    folder: PathBuf,
    exec: Arc<Exec>,
    _attached: ide_host::devcontainer::AttachedContainer,
}

impl Container {
    pub async fn listeners(&self) -> IdeResult<BTreeSet<u16>> {
        let output = docker(&self.docker)
            .args(["exec", self.exec.container(), "sh", "-c", ssh::PORTS])
            .kill_on_drop(true)
            .output()
            .await?;
        if !output.status.success() {
            return Err(IdeError::unavailable("Cannot list container ports."));
        }
        Ok(ssh::parse_ports(&String::from_utf8_lossy(&output.stdout)))
    }

    pub async fn forward(&self, port: &Port) -> IdeResult<Tunnel> {
        container_tunnel::Tunnel::listen(self.exec.clone(), port.1, &port.0, port.1).await.map(Tunnel::Container)
    }

    pub fn oom(&self) -> Option<String> {
        checks::inspect_container_oom(&ide_docker::DockerEndpoint::Default, &self.folder, "", self.exec.container())
            .map(|report| report.message)
    }
}

fn server_args(up: &Up, bin: &str) -> Vec<String> {
    let mut args = ["exec", "-i", "-u", &up.user, "-w", &up.folder].map(String::from).to_vec();
    for setting in [
        format!("{}={}", ide_host::trust::TRUSTED_ROOT_ENV, up.folder),
        format!("{}=1", ide_host::environment::LIFECYCLE_DONE_ENV),
    ] {
        args.extend(["-e".into(), setting]);
    }
    args.extend([up.container.clone(), bin.into(), "--attach".into(), up.folder.clone()]);
    args
}

/// `docker`, readied like every child (on Windows: no console window).
fn docker(docker: &Path) -> Command {
    let mut cmd = Command::new(docker);
    ide_core::process::prepare(cmd.as_std_mut());
    cmd
}

fn command(docker: &Path, up: &Up) -> Command {
    let mut cmd = self::docker(docker);
    cmd.args(["exec", "-i", "-u", &up.user, &up.container, "sh", "-c"]).kill_on_drop(true);
    cmd
}

async fn ensure_server(docker: &Path, up: &Up, data: &Path) -> IdeResult<String> {
    let output = command(docker, up).arg("uname -sm; command -v openidea-server || true").output().await?;
    let probe = String::from_utf8_lossy(&output.stdout);
    let mut lines = probe.lines();
    let platform = lines.next().unwrap_or_default();
    if let Some(bin) = lines.find(|s| client::absolute(s)) {
        return Ok(bin.to_owned());
    }
    let path = ssh::server_binary(data, platform).ok_or_else(|| {
        IdeError::unavailable(
            "Install openidea-server in the container or set OPENIDEA_SERVER_BINARY to a compatible local binary.",
        )
    })?;
    let bytes = tokio::fs::read(path).await?;
    let build = blake3::hash(&bytes).to_hex();
    let install = r#"set -eu
d="$HOME/.openidea/server/$1"
mkdir -p "$d"
p="$d/openidea-server.part.$$"
cat > "$p"
chmod 700 "$p"
mv -f "$p" "$d/openidea-server"
printf '%s' "$d/openidea-server""#;
    let mut child = command(docker, up)
        .args([install, "sh", build.as_str()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut stream = child.stdin.take().ok_or_else(|| IdeError::internal("Missing container input"))?;
    stream.write_all(&bytes).await?;
    drop(stream);
    let out = child.wait_with_output().await?;
    let bin = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() || !client::absolute(&bin) {
        return Err(IdeError::unavailable("Failed installing openidea-server in the container."));
    }
    Ok(bin)
}

pub async fn connect(host: &Host, folder: PathBuf, location: String, data: PathBuf) -> IdeResult<Connected> {
    client::check_trust(&host.trust, &location)?;
    let local = folder.clone();
    let trust = host.trust.clone();
    let tools = host.local_data_dir.clone();
    let cancel = ide_core::CancellationToken::new();
    let _stop = cancel.clone().drop_guard();
    let (docker, up, config) = tokio::task::spawn_blocking(move || -> IdeResult<_> {
        if !trust.trusted(&local)? {
            return Err(IdeError::invalid("Trust this local project before building its development container."));
        }
        let config = ide_workspace::devcontainer::load(&local)
            .map_err(IdeError::invalid)?
            .ok_or_else(|| IdeError::not_found("No devcontainer.json in this project."))?;
        let docker =
            ide_docker::docker_executable().ok_or_else(|| IdeError::unavailable("Docker is not installed."))?;
        let endpoint = ide_docker::DockerEndpoint::Default;
        if !ide_docker::endpoint_is_local(&endpoint)? {
            return Err(IdeError::invalid("The Docker daemon must be local to mount the project folder."));
        }
        let limits = checks::check_requirements(&local, "", &endpoint)?;
        if !limits.met {
            return Err(IdeError::unavailable(
                limits.shortfalls.into_iter().map(|s| s.message).collect::<Vec<_>>().join(" "),
            ));
        }
        let cli = ide_host::devcontainer::cli(&tools)?;
        let target = devcontainer::Target::new(local, None);
        let up = devcontainer::up(&cli, &docker, &target, &[], Duration::from_secs(1200), &mut |_| {}, &cancel)?;
        Ok((docker, up, config))
    })
    .await
    .map_err(|e| IdeError::internal(e.to_string()))??;
    let attached = host.dev_containers_attached.hold(&up.container);
    let bin = ensure_server(&docker, &up, &data).await?;
    let args = server_args(&up, &bin);
    let (server, events) = RemoteBackend::open(
        |handler| {
            Peer::spawn(&docker.to_string_lossy(), &args, &std::env::temp_dir(), &[], handler, Box::new(|_| {}))
                .map_err(|e| IdeError::unavailable(format!("Cannot start the container server: {e}")))
        },
        host.trust.clone(),
        location,
        up.folder.clone(),
    )
    .await?;
    let exec = Arc::new(Exec::new(docker.clone(), up, bin));
    let session = Transport::Container(Arc::new(Container { docker, folder, exec, _attached: attached }));
    let mut tunnels = BTreeMap::new();
    for port in config
        .forward_ports
        .into_iter()
        .map(Port::local)
        .chain(config.forward_host_ports.into_iter().map(|(host, port)| Port(host, port)))
    {
        match session.forward(&port).await {
            Ok(tunnel) => {
                tunnels.insert(port, tunnel);
            }
            Err(e) => tracing::warn!("Container port forwarding failed: {}", e.message),
        }
    }
    Ok(Connected { server, events, session, tunnels })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `docker` is readied like every child (on Windows: no console window): it gets the environment overlay.
    #[cfg(unix)]
    #[tokio::test]
    async fn docker_runs_prepared() {
        use std::os::unix::fs::PermissionsExt as _;
        ide_core::process::set_env_overlay(vec![("OPENIDEA_TEST_PREPARED".into(), Some("yes".into()))]);
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("docker");
        std::fs::write(&bin, "#!/bin/sh\necho \"prepared=$OPENIDEA_TEST_PREPARED\"\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let up = Up { container: "c".into(), user: "dev".into(), folder: "/work".into() };
        for mut cmd in [docker(&bin), command(&bin, &up)] {
            let out = cmd.output().await.unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "prepared=yes");
        }
    }

    #[test]
    fn container_attach_uses_workspace_as_one_argument_and_skips_completed_lifecycle() {
        let up = Up { container: "a".repeat(64), user: "dev".into(), folder: "/work/demo project".into() };
        let args = server_args(&up, "/opt/openidea-server");
        assert_eq!(&args[args.len() - 3..], ["/opt/openidea-server", "--attach", "/work/demo project"]);
        assert!(args.contains(&format!("{}=1", ide_host::environment::LIFECYCLE_DONE_ENV)));
        assert!(args.contains(&format!("{}={}", ide_host::trust::TRUSTED_ROOT_ENV, up.folder)));
    }
}
