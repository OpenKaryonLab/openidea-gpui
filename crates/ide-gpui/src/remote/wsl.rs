//! A folder in a WSL distribution of this machine: `wsl.exe` starts its server, no SSH is needed.
//!
//! Every command goes through `--exec`, which has no shell on the Windows side; only fixed scripts reach `sh -c` in
//! the distribution, and what varies is a positional argument of theirs.

use super::client;
use super::ssh::{self, Choice};
use ide_core::{IdeError, IdeResult, wsl};
use ide_host::Host;
use ide_jsonrpc::Peer;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::process::Command;

/// `wsl.exe` can wait for a distribution that is still starting.
const WAIT: Duration = Duration::from_secs(60);
const INSTALL_WAIT: Duration = Duration::from_secs(300);

/// Precedes the answer of a script: `wsl.exe` may print notices of its own first, as UTF-16.
const MARK: &str = "openidea-answer:";
/// Goes to the folder `$1`, where `~` is the home folder, and prints its real path.
const RESOLVE: &str = r#"set -e
case "$1" in "" | "~") d=$HOME ;; "~/"*) d="$HOME/${1#"~/"}" ;; *) d=$1 ;; esac
cd -- "$d"
echo openidea-answer:
pwd -P"#;
/// The folders in it, by name.
const FOLDERS: &str = r#"for d in * .*; do
  case "$d" in . | ..) ;; *) if [ -d "$d" ]; then printf '%s\n' "$d"; fi ;; esac
done"#;
const PROBE: &str = "echo openidea-answer:; uname -sm; command -v openidea-server || true";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    distro: String,
    path: String,
}

impl Target {
    /// `path` may also be written as Windows shows it, `\\wsl.localhost\<distribution>\…`.
    pub fn new(distro: &str, path: &str) -> IdeResult<Self> {
        let path = path.trim();
        let (distro, path) = match wsl::parse(Path::new(path)) {
            Some(share) => (share.distro, share.path),
            None => (distro.trim().to_owned(), path.to_owned()),
        };
        if !wsl::is_valid_distro(&distro) {
            return Err(IdeError::invalid("Choose a WSL distribution."));
        }
        if !(path.is_empty() || path == "~" || path.starts_with("~/") || client::absolute(&path)) {
            return Err(IdeError::invalid("Enter a folder of the distribution, such as ~/project."));
        }
        Ok(Self { distro, path })
    }

    pub fn label(&self) -> String {
        format!("WSL: {}", self.distro)
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(wsl::EXE);
        ide_core::process::prepare(cmd.as_std_mut());
        cmd.args(["-d", &self.distro, "--exec"]).kill_on_drop(true);
        cmd
    }

    async fn output(&self, mut cmd: Command, limit: Duration) -> IdeResult<String> {
        let out = tokio::time::timeout(limit, cmd.output())
            .await
            .map_err(|_| IdeError::unavailable(format!("The WSL distribution {} did not answer.", self.distro)))?
            .map_err(|e| IdeError::unavailable(format!("Cannot start wsl.exe: {e}")))?;
        self.answer(out)
    }

    /// What was printed after [`MARK`], or why the command failed.
    fn answer(&self, out: std::process::Output) -> IdeResult<String> {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            return Ok(text.split_once(MARK).map_or(text.as_ref(), |(_, answer)| answer).trim().to_owned());
        }
        let text = [&out.stderr, &out.stdout].map(|raw| wsl::decode_output(raw).trim().to_owned());
        let reason = text.into_iter().find(|t| !t.is_empty()).unwrap_or_default();
        Err(IdeError::unavailable(format!("{}: {}", self.label(), reason.chars().take(400).collect::<String>())))
    }

    async fn sh(&self, script: &str, args: &[&str]) -> IdeResult<String> {
        let mut cmd = self.command();
        cmd.args(["sh", "-c", script, "sh"]).args(args).stdin(Stdio::null());
        self.output(cmd, WAIT).await
    }

    pub async fn prepare(&self) -> IdeResult<Prepared> {
        let root = self.sh(RESOLVE, &[&self.path]).await?;
        self.prepared(root)
    }

    fn prepared(&self, root: String) -> IdeResult<Prepared> {
        if !client::absolute(&root) {
            return Err(IdeError::invalid("Invalid remote folder"));
        }
        let location = serde_json::json!([{"kind": "wsl", "distro": self.distro}, root]).to_string();
        Ok(Prepared { target: self.clone(), root, location })
    }

    /// The folder itself with its parent, and the folders in it.
    pub async fn folders(&self) -> IdeResult<Vec<String>> {
        let answer = self.sh(&format!("{RESOLVE}\n{FOLDERS}"), &[&self.path]).await?;
        let mut lines = answer.lines();
        let root = self.prepared(lines.next().unwrap_or_default().to_owned())?.root;
        let base = root.trim_end_matches('/');
        let mut children: Vec<_> = lines.map(|name| format!("{base}/{name}")).collect();
        children.sort();
        let parent = root.rsplit_once('/').filter(|_| root != "/").map(|(up, _)| if up.is_empty() { "/" } else { up });
        Ok(parent.map(str::to_owned).into_iter().chain([root.clone()]).chain(children).collect())
    }

    pub async fn ports(&self) -> IdeResult<BTreeSet<u16>> {
        self.sh(ssh::PORTS, &[]).await.map(|answer| ssh::parse_ports(&answer))
    }

    async fn ensure_server(&self, data: &Path) -> IdeResult<String> {
        let probe = self.sh(PROBE, &[]).await?;
        let mut lines = probe.lines();
        let uname = lines.next().unwrap_or_default();
        let installed = lines.find(|s| client::absolute(s)).map(String::from);
        let version = async |bin: String| {
            let mut cmd = self.command();
            cmd.args([bin.as_str(), "--version"]).stdin(Stdio::null());
            Ok(self.output(cmd, WAIT).await.unwrap_or_default())
        };
        let path = match ssh::choose_server(data, uname, installed, version).await? {
            Choice::Installed(bin) => return Ok(bin),
            Choice::Upload(path) => path,
        };
        let bytes = tokio::fs::read(path).await?;
        let build = blake3::hash(&bytes).to_hex();
        let mut cmd = self.command();
        cmd.args(["sh", "-c", ssh::INSTALL, "sh", build.as_str()]);
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
        let mut stream = child.stdin.take().ok_or_else(|| IdeError::internal("Missing WSL input"))?;
        let install = async {
            let sent = stream.write_all(&bytes).await;
            drop(stream);
            let bin = self.answer(child.wait_with_output().await?)?;
            // Never a success without the whole binary.
            sent?;
            Ok::<_, IdeError>(bin)
        };
        let printed = tokio::time::timeout(INSTALL_WAIT, install)
            .await
            .map_err(|_| IdeError::unavailable("Installing openidea-server in the distribution timed out."))??;
        // Notices of `wsl.exe` come before the path.
        let bin = printed.lines().last().unwrap_or_default().trim_start_matches('\0').to_owned();
        if !client::absolute(&bin) {
            return Err(IdeError::unavailable("Failed installing openidea-server in the distribution."));
        }
        Ok(bin)
    }
}

pub struct Prepared {
    target: Target,
    pub root: String,
    pub location: String,
}

impl Prepared {
    /// Installs the server when needed and opens the folder in `remote`, the host of `window`.
    pub async fn connect(self, host: &Host, data: PathBuf, remote: &Arc<Host>, window: &str) -> IdeResult<Target> {
        client::check_trust(&host.trust, &self.location)?;
        let bin = self.target.ensure_server(&data).await?;
        let args = ["-d", &self.target.distro, "--exec", &bin, "--attach", &self.root].map(str::to_owned);
        client::open(remote, window, &self.root, |handler| {
            Peer::spawn(wsl::EXE, &args, &std::env::temp_dir(), &[], handler, Box::new(|_| {}))
                .map_err(|e| IdeError::unavailable(format!("Cannot start wsl.exe: {e}")))
        })
        .await?;
        Ok(self.target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_named_as_linux_or_as_windows_shows_it() {
        let target = |distro, path| Target::new(distro, path).map(|t| (t.distro, t.path)).ok();
        let some = |distro: &str, path: &str| Some((distro.to_owned(), path.to_owned()));
        assert_eq!(target("Debian", " ~/app "), some("Debian", "~/app"));
        assert_eq!(target("Debian", ""), some("Debian", ""));
        assert_eq!(target("Debian", r"\\wsl.localhost\Ubuntu-24.04\home\me"), some("Ubuntu-24.04", "/home/me"));
        for (distro, path) in [("", "~"), ("--exec", "~"), ("a b", "~"), ("Debian", r"C:\app"), ("Debian", "app")] {
            assert_eq!(target(distro, path), None, "{distro} {path}");
        }
    }

    #[test]
    fn an_answer_follows_the_notices_and_a_failure_is_readable() {
        let target = Target::new("Debian", "~").unwrap();
        let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let out = |ok: bool, stdout: Vec<u8>| std::process::Output { status: status(ok), stdout, stderr: Vec::new() };
        let printed = [utf16("wsl: notice\r\n"), format!("{MARK}\n/home/me\n").into_bytes()].concat();
        assert_eq!(target.answer(out(true, printed)).unwrap(), "/home/me");
        let e = target.answer(out(false, utf16("There is no distribution"))).unwrap_err();
        assert_eq!(e.message, "WSL: Debian: There is no distribution");
    }

    fn status(ok: bool) -> std::process::ExitStatus {
        #[cfg(unix)]
        return std::os::unix::process::ExitStatusExt::from_raw(if ok { 0 } else { 256 });
        #[cfg(windows)]
        return std::os::windows::process::ExitStatusExt::from_raw(if ok { 0 } else { 1 });
    }
}
