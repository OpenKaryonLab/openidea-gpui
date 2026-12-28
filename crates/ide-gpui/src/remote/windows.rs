//! An SSH host that runs Windows. It has no POSIX shell to rely on, so the server is found and installed with
//! PowerShell, uploaded over SFTP, and started by the login shell.

use super::ssh::{self, Choice};
use ide_core::{IdeError, IdeResult};
use ide_ssh::windows::{LoginShell, drive_path, native_path, powershell_command, powershell_quote};
use ide_ssh::{RemoteFs, Session};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(30);
/// Unpacking and the antivirus scan of a new executable can take a while.
const INSTALL_WAIT: Duration = Duration::from_secs(300);
const EXE: &str = "openidea-server.exe";
/// In the home folder.
const SERVERS: &str = ".karyoforge/server";
/// Precedes the answer of a script: the login shell may print first.
const PROBE_MARK: &str = "openidea-answer:";
/// Every port something listens on, as `:<port>`.
const PORTS: &str = "$ProgressPreference = 'SilentlyContinue'
Get-NetTCPConnection -State Listen | ForEach-Object { \":$($_.LocalPort)\" }";

/// `root`, which an SFTP server gave, as programs on that host read it if it names a Windows drive: `C:/src`.
/// Whether the host runs Windows is asked, since `/C:/src` is a folder like any other elsewhere.
pub async fn folder(session: &Session, root: &str) -> IdeResult<Option<String>> {
    let Some(native) = native_path(root) else { return Ok(None) };
    let uname = answer(session, &ide_ssh::shell::posix_command("uname -sm")).await?;
    Ok(may_be_windows(uname.trim()).then_some(native))
}

/// What `command` printed, whatever its status: a missing `sh` is an answer too.
async fn answer(session: &Session, command: &str) -> IdeResult<String> {
    let out = tokio::time::timeout(WAIT, session.exec_raw(command, None))
        .await
        .map_err(|_| IdeError::unavailable("The remote host did not respond while opening the project."))??;
    Ok(out.stdout_str())
}

pub async fn ports(session: &Session) -> IdeResult<BTreeSet<u16>> {
    answer(session, &powershell_command(PORTS)).await.map(|text| ssh::parse_ports(&text))
}

/// Whether a host whose `uname -sm` printed `uname` needs the Windows probe: nothing (no `sh`), or
/// the `sh` of Git for Windows, MSYS2 or Cygwin.
fn may_be_windows(uname: &str) -> bool {
    uname.is_empty() || ["MINGW", "MSYS", "CYGWIN"].iter().any(|p| uname.starts_with(p))
}

#[derive(Debug, PartialEq, Eq)]
struct Probe {
    arch: String,
    /// `C:\Profiles\me`.
    home: String,
    /// Installed builds of this version (folder names).
    builds: Vec<String>,
}

/// Prints [`PROBE_MARK`], the CPU, the home folder and the installed builds of `version`, as UTF-8
/// whatever the console's code page.
fn probe_script(version: &str) -> String {
    format!(
        "$ProgressPreference = 'SilentlyContinue'
$dir = Join-Path $env:USERPROFILE {dir}
$arch = $env:PROCESSOR_ARCHITEW6432
if (!$arch) {{ $arch = $env:PROCESSOR_ARCHITECTURE }}
$lines = @({mark}, $arch, $env:USERPROFILE)
if (Test-Path -LiteralPath $dir) {{
  $lines += @(Get-ChildItem -LiteralPath $dir | Where-Object {{ Test-Path -LiteralPath (Join-Path $_.FullName '{EXE}') }} | ForEach-Object {{ $_.Name }})
}}
$bytes = [Text.Encoding]::UTF8.GetBytes(($lines -join \"`n\") + \"`n\")
$out = [Console]::OpenStandardOutput()
$out.Write($bytes, 0, $bytes.Length)
$out.Flush()",
        dir = powershell_quote(&format!("{SERVERS}/{version}")),
        mark = powershell_quote(PROBE_MARK),
    )
}

/// `None` when the output isn't the probe's: not a Windows host.
fn parse_probe(text: &str) -> Option<Probe> {
    let (_, text) = text.split_once(PROBE_MARK)?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let arch = match lines.next()?.to_ascii_uppercase().as_str() {
        "AMD64" => "x86_64".to_owned(),
        "ARM64" => "aarch64".to_owned(),
        other => other.to_ascii_lowercase(),
    };
    Some(Probe { arch, home: lines.next()?.to_owned(), builds: lines.map(str::to_owned).collect() })
}

/// Unpacks `archive` (`size` bytes once unpacked) as the server of `build` in `dir`, and removes
/// other builds; one that still runs keeps its file.
fn install_script(dir: &str, build: &str, archive: &str, size: u64) -> String {
    format!(
        "$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$dir = {dir}
$build = {build}
$archive = {archive}
$part = $archive + '.exe'
$exe = Join-Path (Join-Path $dir $build) '{EXE}'
$code = 0
try {{
  $in = [IO.File]::OpenRead($archive)
  try {{
    $gzip = New-Object IO.Compression.GZipStream($in, [IO.Compression.CompressionMode]::Decompress)
    $out = [IO.File]::Create($part)
    try {{ $gzip.CopyTo($out) }} finally {{ $out.Dispose() }}
  }} finally {{ $in.Dispose() }}
  $length = (Get-Item -LiteralPath $part).Length
  if ($length -ne {size}) {{ throw \"the uploaded server has $length bytes, expected {size}\" }}
  try {{ [IO.File]::Move($part, $exe) }} catch {{ if (!(Test-Path -LiteralPath $exe)) {{ throw }} }}
  Get-ChildItem -LiteralPath $dir | Where-Object {{ $_.Name -ne $build }} | Remove-Item -Recurse -Force -ErrorAction SilentlyContinue
}} catch {{
  [Console]::Error.WriteLine($_.Exception.Message)
  $code = 1
}}
Remove-Item -LiteralPath $archive, $part -Force -ErrorAction SilentlyContinue
$old = (Get-Date).AddMinutes(-30)
Get-ChildItem -LiteralPath (Join-Path $dir $build) -Filter '*.part*' | Where-Object {{ $_.LastWriteTime -lt $old }} | Remove-Item -Force -ErrorAction SilentlyContinue
exit $code",
        dir = powershell_quote(dir),
        build = powershell_quote(build),
        archive = powershell_quote(archive),
    )
}

/// The command that starts the installed server on `root`, for the login shell.
pub async fn attach_command(session: &Session, data: &Path, root: &str) -> IdeResult<String> {
    let version = env!("CARGO_PKG_VERSION");
    let probe = answer(session, &powershell_command(&probe_script(version))).await?;
    let probe = parse_probe(&probe)
        .ok_or_else(|| IdeError::unavailable("Cannot run PowerShell on the host to install openidea-server."))?;
    let shell = LoginShell::from_probe(&answer(session, LoginShell::PROBE).await?);
    let command = |build: &str| {
        let argument = ide_host::daemon::encode_project_path(root);
        shell.home_command(&format!("{SERVERS}/{version}/{build}/{EXE}"), &format!("--attach {argument}"))
    };
    let uname = format!("Windows {}", probe.arch);
    // An installed build may be another one of this version: only the one uploaded is known to fit.
    let Choice::Upload(path) = ssh::choose_server(data, &uname, None, async |_| Ok(String::new())).await? else {
        return Err(IdeError::internal("no server to upload"));
    };
    let (build, size, packed) =
        tokio::task::spawn_blocking(move || pack(&path)).await.map_err(|e| IdeError::internal(e.to_string()))??;
    if !probe.builds.contains(&build) {
        install(session, &probe.home, version, &build, size, &packed).await?;
    }
    Ok(command(&build))
}

/// The build a server binary is known by, its size and its gzip.
fn pack(binary: &Path) -> IdeResult<(String, u64, Vec<u8>)> {
    use std::io::Write as _;
    let data = std::fs::read(binary)?;
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(&data)?;
    let build = blake3::hash(&data).to_hex()[..16].to_owned();
    Ok((build, data.len() as u64, gzip.finish()?))
}

async fn install(session: &Session, home: &str, version: &str, build: &str, size: u64, packed: &[u8]) -> IdeResult<()> {
    let dir = format!("{}/{SERVERS}/{version}", home.trim_end_matches(['/', '\\']));
    // Per install: another window may be installing the same build right now.
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let archive = format!("{dir}/{build}/openidea-server.{}-{nanos}.part", std::process::id());
    let remote = drive_path(&archive)
        .ok_or_else(|| IdeError::unavailable(format!("The home folder {home} is not on a drive of the host.")))?;
    let fs = RemoteFs::new(session.sftp().await?);
    let uploaded = fs.write(&remote, packed, None).await;
    if uploaded.is_err() {
        fs.remove(&remote).await.ok();
    }
    fs.close().await;
    uploaded?;
    let command = powershell_command(&install_script(&dir, build, &archive, size));
    tokio::time::timeout(INSTALL_WAIT, session.exec_raw(&command, None))
        .await
        .map_err(|_| IdeError::unavailable("Installing openidea-server on the host timed out."))??
        .into_stdout("installing openidea-server")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_hosts_without_a_unix_answer_get_the_windows_probe() {
        for uname in ["", "MINGW64_NT-10.0-26100 x86_64", "MSYS_NT-10.0-26100 x86_64", "CYGWIN_NT-10.0 x86_64"] {
            assert!(may_be_windows(uname), "{uname}");
        }
        for uname in ["Linux x86_64", "Darwin arm64", "FreeBSD amd64"] {
            assert!(!may_be_windows(uname), "{uname}");
        }
    }

    #[test]
    fn reads_the_probe_after_its_mark() {
        let text = format!("banner\r\n{PROBE_MARK}\nAMD64\nC:\\Profiles\\Jo Doe\nab12\ncd34\n");
        assert_eq!(
            parse_probe(&text),
            Some(Probe {
                arch: "x86_64".into(),
                home: r"C:\Profiles\Jo Doe".into(),
                builds: vec!["ab12".into(), "cd34".into()]
            })
        );
        assert_eq!(parse_probe("bash: powershell: command not found"), None);
    }

    /// cmd refuses a longer command line.
    #[test]
    fn scripts_fit_a_cmd_command_line() {
        let dir = format!("C:/Profiles/{}/{SERVERS}/0.1.100", "n".repeat(64));
        let archive = format!("{dir}/0123456789abcdef/openidea-server.4294967295-{}.part", u64::MAX);
        for script in [probe_script("0.1.100"), install_script(&dir, "0123456789abcdef", &archive, u64::MAX)] {
            let command = powershell_command(&script);
            assert!(command.len() < 8000, "{} characters", command.len());
        }
    }

    /// The script of a [`powershell_command`].
    #[cfg(unix)]
    fn script(command: &str) -> Option<String> {
        use base64::Engine as _;
        let encoded = command.strip_prefix("powershell ")?.rsplit(' ').next()?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).ok()?;
        String::from_utf16(&bytes.chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect::<Vec<_>>()).ok()
    }

    /// A stand-in for a Windows host: drive folders over SFTP, no `sh`, and answers to the scripts.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_folder_on_a_windows_host_gets_the_server_and_a_command_line_for_its_shell() {
        use ide_core::remote_settings::SshAuth;
        use std::sync::Arc;
        let tmp = tempfile::tempdir().unwrap();
        let drive = tmp.path().join("C:");
        std::fs::create_dir_all(drive.join("src/app")).unwrap();
        let (home, data) = (drive.join("Profiles/me"), tmp.path().join("data"));
        std::fs::create_dir_all(&home).unwrap();
        let (servers, uploaded) = (home.join(SERVERS).join(env!("CARGO_PKG_VERSION")), tmp.path().join("installed"));
        let installed = uploaded.clone();
        let port = ide_ssh::testing::sshd(
            tmp.path().into(),
            Arc::new(move |command| {
                let builds = || std::fs::read_to_string(&installed).unwrap_or_default();
                match script(command) {
                    Some(s) if s.contains("PROCESSOR_ARCHITECTURE") => {
                        (format!("hello\r\n{PROBE_MARK}\nAMD64\nC:\\Profiles\\me\n{}", builds()), 0)
                    }
                    Some(s) if s.contains("GZipStream") => {
                        let build = std::fs::read_dir(&servers).unwrap().next().unwrap().unwrap();
                        let part = std::fs::read_dir(build.path()).unwrap().next().unwrap().unwrap().path();
                        let mut unpacked = Vec::new();
                        let packed = std::fs::File::open(part).unwrap();
                        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(packed), &mut unpacked).unwrap();
                        assert_eq!(unpacked, b"a server");
                        std::fs::write(&installed, format!("{}\n", build.file_name().to_str().unwrap())).unwrap();
                        (String::new(), 0)
                    }
                    Some(s) if s.contains("Get-NetTCPConnection") => (":3000\r\n:445\r\n".into(), 0),
                    _ if command == LoginShell::PROBE => ("Windows_NT\r\n".into(), 0),
                    _ => (String::new(), 1),
                }
            }),
        )
        .await;
        let target = ide_ssh::SshTarget {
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
        assert_eq!(folder(&session, "/C:/src/app").await.unwrap().as_deref(), Some("C:/src/app"));
        assert_eq!(folder(&session, "/srv/app").await.unwrap(), None);
        assert_eq!(ports(&session).await.unwrap(), BTreeSet::from([445, 3000]));

        let version = env!("CARGO_PKG_VERSION");
        let cached = ide_tools::server::cached_path(&data, version, "windows", "x86_64");
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, b"a server").unwrap();
        if std::env::var_os("OPENIDEA_SERVER_BINARY").is_some() {
            return;
        }
        let command = attach_command(&session, &data, "C:/src/my app").await.unwrap();
        let build = std::fs::read_to_string(&uploaded).unwrap();
        let argument = ide_host::daemon::encode_project_path("C:/src/my app");
        let program = format!(r".karyoforge\server\{version}\{}\openidea-server.exe", build.trim());
        assert_eq!(command, format!("{program} --attach {argument} 2>&1"));
        // An installed build is not sent again.
        let dir = home.join(SERVERS).join(version).join(build.trim());
        let before = std::fs::read_dir(&dir).unwrap().count();
        assert_eq!(attach_command(&session, &data, "C:/src/my app").await.unwrap(), command);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before);
    }

    /// The scripts, run by the shells sshd uses.
    #[cfg(windows)]
    #[test]
    fn installs_a_server_and_finds_it_again() {
        use std::os::windows::process::CommandExt;
        let home = tempfile::Builder::new().prefix("it's ü ").tempdir().unwrap();
        // As sshd starts them: with the machine's `PATH`, not the one `cargo test` puts its own folders on.
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let path = std::env::join_paths([system.clone(), system.join(r"WindowsPowerShell\v1.0")]).unwrap();
        let run = |shell: &[&str], script: &str| {
            let command = powershell_command(script);
            let mut cmd = std::process::Command::new(shell[0]);
            cmd.arg(shell[1]).raw_arg(&command).env("USERPROFILE", home.path()).env("PATH", &path);
            cmd.stdin(std::process::Stdio::null()).output().unwrap()
        };
        let probe = |shell: &[&str]| {
            let out = run(shell, &probe_script("1.2.3"));
            parse_probe(&String::from_utf8(out.stdout.clone()).unwrap()).unwrap_or_else(|| panic!("{out:?}"))
        };
        let source = home.path().join("source");
        let payload = vec![7u8; 300_000];
        std::fs::write(&source, &payload).unwrap();
        let (_, size, packed) = pack(&source).unwrap();
        let dir = home.path().join(SERVERS).join("1.2.3");
        std::fs::create_dir_all(dir.join("old")).unwrap();
        std::fs::write(dir.join("old").join(EXE), b"old").unwrap();

        for shell in [["cmd", "/c"], ["powershell", "-c"]] {
            let found = probe(&shell);
            assert_eq!(
                (found.arch.as_str(), found.home.as_str()),
                (std::env::consts::ARCH, home.path().to_str().unwrap())
            );
            let build = dir.join("new");
            std::fs::create_dir_all(&build).unwrap();
            let archive = build.join("openidea-server.1-1.part");
            let script = |size| install_script(dir.to_str().unwrap(), "new", archive.to_str().unwrap(), size);

            std::fs::write(&archive, &packed).unwrap();
            let out = run(&shell, &script(size + 1));
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(!build.join(EXE).exists() && !archive.exists());

            std::fs::write(&archive, &packed).unwrap();
            let out = run(&shell, &script(size));
            assert!(out.status.success(), "{out:?}");
            assert_eq!(std::fs::read(build.join(EXE)).unwrap(), payload);
            assert_eq!(std::fs::read_dir(&build).unwrap().count(), 1, "no upload left behind");
            assert_eq!(probe(&shell).builds, ["new"]);
            std::fs::remove_dir_all(&build).unwrap();
        }
    }
}
