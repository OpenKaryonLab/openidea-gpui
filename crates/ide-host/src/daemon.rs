//! Persistent per-project `openidea-server` daemon over a local socket (a Unix domain socket; on Windows a
//! loopback port that only the user's processes are let into).
//!
//! * `openidea-server --attach <project_path>` connects to the daemon for `<project_path>`
//!   (spawning it detached in a new session if none is listening) and bridges its own
//!   stdin / stdout to the socket. Closing the desktop window ends the SSH / WSL /
//!   `docker exec` attach relay while the daemon — and its index, language servers,
//!   terminals, runs and agent sessions — keeps running.
//! * `openidea-server --daemon <socket_path> <build>` is the process `--attach` starts.

use crate::Host;
use crate::rpc::{self, Dispatcher, PeerSlot, RemoteIdlePolicy};
use ide_core::CancellationToken;
use std::fs::{File, OpenOptions};
use std::future::{Future, pending};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;

#[cfg(unix)]
#[path = "daemon/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "daemon/windows.rs"]
mod platform;

pub use platform::{Stream, bridge, merge_stderr, redirect_log};

const STARTUP_TIMEOUT: Duration = Duration::from_secs(15);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
const OUTPUT_TIMEOUT: Duration = Duration::from_secs(10);
const EMPTY_IDLE_EXIT: Duration = Duration::from_secs(30);
const IDLE_ENV: &str = "OPENIDEA_SERVER_IDLE_TIMEOUT_SECONDS";
pub type BuildId = [u8; 16];
const ATTACHED: u8 = b'A';
const RETIRING: u8 = b'R';
const BUSY: u8 = b'B';
/// Asks the daemon to stop, whatever it still runs (Windows, which has no SIGTERM). Build IDs are hex digits.
const STOP: u8 = b'X';
const SHUTDOWN_POLL: Duration = Duration::from_millis(50);
/// Starts a project path written in hex: no shell on a Windows host has anything to interpret in it.
const HEX: &str = "hex:";
const DAEMON_LOG_ENV: &str = "OPENIDEA_DAEMON_LOG";
const DAEMON_LOG_MAX_ENV: &str = "OPENIDEA_DAEMON_LOG_MAX_BYTES";
const DEFAULT_DAEMON_LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;

pub struct DaemonPaths {
    pub key: String,
    pub socket: PathBuf,
    pub lock: PathBuf,
    pub log: PathBuf,
}

/// The argument of `--attach` that names `path` whatever the shell it passes through.
pub fn encode_project_path(path: &str) -> String {
    path.bytes().fold(HEX.to_owned(), |out, b| format!("{out}{b:02x}"))
}

/// The project path in the argument of `--attach`, see [`encode_project_path`].
pub fn decode_project_path(argument: &str) -> Option<String> {
    let Some(hex) = argument.strip_prefix(HEX) else { return Some(argument.to_owned()) };
    let digit = |b: u8| char::from(b).to_digit(16);
    let (pairs, rest) = hex.as_bytes().as_chunks::<2>();
    let bytes: Option<Vec<u8>> = pairs.iter().map(|&[a, b]| Some((digit(a)? * 16 + digit(b)?) as u8)).collect();
    String::from_utf8(bytes?).ok().filter(|_| rest.is_empty())
}

/// Resolves `raw_path` (`~`, `~/…`, symlinks) the same way `open_project` does so
/// `~/repo` and `/home/user/repo` attach to the same daemon.
pub fn normalize_project_path(raw_path: &str, home: &Path) -> PathBuf {
    let trimmed = raw_path.trim();
    let expanded = if trimmed.is_empty() || trimmed == "~" {
        home.to_path_buf()
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(trimmed)
    };
    let canonical = dunce::canonicalize(&expanded).unwrap_or(expanded);
    let text = canonical.to_string_lossy();
    if cfg!(unix) && text.len() > 1 && text.ends_with('/') {
        PathBuf::from(text.trim_end_matches('/'))
    } else {
        canonical
    }
}

/// Deterministic socket, lock and log paths for a project and server home, across builds.
pub fn paths_for(base: &Path, home: &Path, raw_project_path: &str) -> io::Result<DaemonPaths> {
    let project = normalize_project_path(raw_project_path, home);
    std::fs::create_dir_all(base)?;
    let base_canon = dunce::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    let mut hasher = blake3::Hasher::new();
    hasher.update(project.as_os_str().as_encoded_bytes());
    hasher.update(&[0]);
    hasher.update(base_canon.as_os_str().as_encoded_bytes());
    let key = hasher.finalize().to_hex()[..16].to_owned();

    let sock_name = format!("s-{key}.sock");
    let lock_name = format!("s-{key}.lock");
    let run_dir = platform::run_dir(base, &sock_name)?;

    let log_dir = base.join("logs");
    std::fs::create_dir_all(&log_dir)?;
    Ok(DaemonPaths {
        socket: run_dir.join(sock_name),
        lock: run_dir.join(lock_name),
        log: log_dir.join(format!("server-{key}.log")),
        key,
    })
}

/// Connects to the daemon for `project_path` (spawning it if needed) and bridges
/// `input` / `output` to its socket. With `replace`, a daemon of another build that
/// refuses to retire is stopped first.
pub fn attach(
    base: &Path,
    home: &Path,
    project_path: &str,
    replace: bool,
    input: std::io::Stdin,
    output: std::io::Stdout,
) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate openidea-server: {e}"))?;
    let paths = paths_for(base, home, project_path).map_err(|e| format!("cannot prepare runtime dir: {e}"))?;
    let mut hasher = blake3::Hasher::new();
    hasher
        .update_reader(File::open(&exe).map_err(|e| format!("cannot open openidea-server: {e}"))?)
        .map_err(|e| format!("cannot identify openidea-server build: {e}"))?;
    let hex = hasher.finalize().to_hex();
    let build = &hex.as_str()[..16];
    let stream = connect_or_spawn(&exe, &paths, build, replace)?;
    bridge(stream, input, output).map_err(|e| format!("daemon relay failed: {e}"))
}

fn lock(paths: &DaemonPaths) -> Result<File, String> {
    let lock_file = platform::private(OpenOptions::new().create(true).truncate(false).read(true).write(true))
        .open(&paths.lock)
        .map_err(|e| format!("cannot open {}: {e}", paths.lock.display()))?;
    lock_file.lock().map_err(|e| format!("cannot lock {}: {e}", paths.lock.display()))?;
    Ok(lock_file)
}

fn connect_or_spawn(exe: &Path, paths: &DaemonPaths, build: &str, replace: bool) -> Result<Stream, String> {
    let _lock = lock(paths)?;
    match existing_daemon(paths, build) {
        Ok(Some(stream)) => return Ok(stream),
        Ok(None) => {}
        Err(e) if replace && e.contains(rpc::OTHER_BUILD_BUSY) => platform::stop(&paths.socket)?,
        Err(e) => return Err(e),
    }
    match std::fs::remove_file(&paths.socket) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot remove stale socket {}: {e}", paths.socket.display())),
    }
    spawn_daemon(exe, paths, build, || existing_daemon(paths, build))
}

fn spawn_daemon(
    exe: &Path,
    paths: &DaemonPaths,
    build: &str,
    connect: impl Fn() -> Result<Option<Stream>, String>,
) -> Result<Stream, String> {
    rotate_daemon_log(&paths.log, daemon_log_max_bytes())
        .map_err(|e| format!("cannot rotate {}: {e}", paths.log.display()))?;
    let mut log_file = platform::private(OpenOptions::new().create(true).append(true).read(true))
        .open(&paths.log)
        .map_err(|e| format!("cannot open {}: {e}", paths.log.display()))?;
    let log_offset = log_file.metadata().map(|m| m.len()).unwrap_or(0);
    let mut child = platform::spawn(exe, &paths.socket, build, &paths.log, &log_file)
        .map_err(|e| format!("cannot spawn openidea-server daemon: {e}"))?;

    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Some(stream) = connect()? {
            return Ok(stream);
        }
        if let Some(status) = child.exited() {
            let tail = read_log_tail(&mut log_file, log_offset);
            let detail = if tail.is_empty() { format!("exited with {status}") } else { tail };
            return Err(format!("openidea-server daemon failed to start: {detail}"));
        }
        if Instant::now() >= deadline {
            child.kill();
            let tail = read_log_tail(&mut log_file, log_offset);
            let detail = if tail.is_empty() { "timed out waiting for socket".to_owned() } else { tail };
            return Err(format!("openidea-server daemon did not start: {detail}"));
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn connect_socket(socket: &Path) -> Result<Option<Stream>, String> {
    platform::connect(socket).map_err(|e| format!("cannot connect to remote backend at {}: {e}", socket.display()))
}

fn existing_daemon(paths: &DaemonPaths, build: &str) -> Result<Option<Stream>, String> {
    let exchange = |mut stream: Stream| -> io::Result<Option<Stream>> {
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
        stream.write_all(build.as_bytes())?;
        let mut reply = [0];
        stream.read_exact(&mut reply)?;
        match reply[0] {
            ATTACHED => {
                stream.set_read_timeout(None)?;
                stream.set_write_timeout(None)?;
                Ok(Some(stream))
            }
            RETIRING => wait_until_retired(&mut stream).map(|()| None),
            BUSY => Err(io::Error::other(rpc::OTHER_BUILD_BUSY)),
            _ => Err(io::Error::other("unrecognized remote backend response")),
        }
    };
    let Some(stream) = connect_socket(&paths.socket)? else { return Ok(None) };
    exchange(stream).map_err(|e| format!("cannot attach to {}: {e}", paths.socket.display()))
}

/// Waits until a retiring daemon closes `stream`, which it keeps open until project cleanup and
/// socket removal finish.
fn wait_until_retired(stream: &mut Stream) -> io::Result<()> {
    match stream.set_read_timeout(Some(rpc::SHUTDOWN_TIMEOUT)) {
        // macOS refuses a timeout on a stream the daemon already closed (EINVAL), which an idle
        // daemon can do before the timeout is set. Reading it then cannot block.
        Err(e) if e.kind() == io::ErrorKind::InvalidInput => {}
        result => result?,
    }
    match stream.read(&mut [0]) {
        Ok(0) => Ok(()),
        // How Windows reports a peer that is gone.
        Err(e) if e.kind() == io::ErrorKind::ConnectionReset => Ok(()),
        Ok(_) => Err(io::Error::other("unexpected response from stopping daemon")),
        Err(e) => Err(e),
    }
}

fn daemon_log_max_bytes() -> u64 {
    std::env::var(DAEMON_LOG_MAX_ENV)
        .ok()
        .and_then(|value| value.parse().ok())
        .filter(|&bytes| bytes > 0)
        .unwrap_or(DEFAULT_DAEMON_LOG_MAX_BYTES)
}

fn daemon_log_backup(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".1");
    PathBuf::from(backup)
}

/// Rotates the daemon log when it exceeds the size limit, keeping one `.1` backup.
fn maybe_rotate_daemon_log() {
    let Ok(path) = std::env::var(DAEMON_LOG_ENV) else {
        return;
    };
    if let Err(e) = rotate_daemon_log(Path::new(&path), daemon_log_max_bytes()) {
        tracing::warn!("cannot rotate daemon log {}: {e}", path);
    }
}

/// Copies the log to `.1` once it reaches `max` bytes, then truncates it in place. The daemon's
/// stderr (and what its children inherited) was opened for appending, so it keeps writing at the
/// new end of the file.
fn rotate_daemon_log(path: &Path, max: u64) -> io::Result<()> {
    let size = match path.metadata() {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if size < max {
        return Ok(());
    }
    std::fs::copy(path, daemon_log_backup(path))?;
    OpenOptions::new().write(true).open(path)?.set_len(0)
}

fn read_log_tail(file: &mut File, offset: u64) -> String {
    if file.seek(SeekFrom::Start(offset)).is_err() {
        return String::new();
    }
    let mut text = String::new();
    let _ = file.read_to_string(&mut text);
    text.trim().to_owned()
}

/// The socket remains bound until cleanup finishes, so an attach can't start a
/// replacement while the previous backend is still stopping its processes.
pub async fn serve(
    socket_path: &Path,
    build: BuildId,
    host: Arc<Host>,
    dispatcher: Dispatcher,
    slot: Arc<PeerSlot>,
    cleanup: impl Future<Output = ()>,
) -> io::Result<()> {
    let (listener, mut termination) = match platform::Listener::bind(socket_path).await {
        Ok(bound) => bound,
        Err(e) => {
            cleanup.await;
            return Err(e);
        }
    };

    let shutdown = CancellationToken::new();
    host.automations.start(&host);
    let idle_policy = RemoteIdlePolicy { override_seconds: idle_override() };
    let mut check = tokio::time::interval(Duration::from_secs(idle_policy.override_seconds.unwrap_or(5).min(5)));
    let mut idle = None;
    let mut retiring = None;
    let mut active: Option<ide_jsonrpc::Peer> = None;
    let mut handshakes = tokio::task::JoinSet::new();

    let result = loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                host.set_agent_shutdown_reason(ide_agent::AgentShutdownReason::BackendStop);
                break Ok(());
            }
            _ = termination.requested() => {
                host.set_agent_shutdown_reason(ide_agent::AgentShutdownReason::BackendUpgrade);
                break Ok(());
            }
            _ = async {
                match &active {
                    Some(peer) => { peer.closed().await; }
                    None => pending().await,
                }
            } => {
                active = None;
                slot.remove();
                host.client_disconnected();
                idle = None;
            }
            accepted = listener.accept() => {
                let mut stream = match accepted {
                    Ok(stream) => stream,
                    Err(e) => break Err(e),
                };
                // One client that hasn't sent its build yet must not stop accepts.
                let gate = listener.gate();
                handshakes.spawn(async move {
                    let ready = async {
                        gate.admit(&mut stream).await.ok()?;
                        let mut requested_build = [0; 16];
                        requested_build[0] = stream.read_u8().await.ok()?;
                        if requested_build[0] == STOP {
                            return Some((stream, None));
                        }
                        stream.read_exact(&mut requested_build[1..]).await.ok()?;
                        stream.writable().await.ok()?;
                        Some((stream, Some(requested_build)))
                    };
                    tokio::time::timeout(HANDSHAKE_TIMEOUT, ready).await.ok().flatten()
                });
            }
            ready = handshakes.join_next(), if !handshakes.is_empty() => {
                let Some(Ok(Some((stream, requested_build)))) = ready else { continue };
                if active.as_ref().is_some_and(ide_jsonrpc::Peer::is_closed) {
                    active = None;
                    slot.remove();
                    host.client_disconnected();
                    idle = None;
                }
                if shutdown.is_cancelled() {
                    break Ok(());
                }
                let Some(requested_build) = requested_build else {
                    host.set_agent_shutdown_reason(ide_agent::AgentShutdownReason::BackendUpgrade);
                    break Ok(());
                };
                if requested_build != build {
                    let busy = active.is_some() || has_live_work(&host);
                    if busy {
                        let _ = stream.try_write(&[BUSY]);
                    } else if matches!(stream.try_write(&[RETIRING]), Ok(1)) {
                        host.set_agent_shutdown_reason(ide_agent::AgentShutdownReason::BackendUpgrade);
                        retiring = Some(stream);
                        break Ok(());
                    }
                    continue;
                }
                if !matches!(stream.try_write(&[ATTACHED]), Ok(1)) {
                    continue;
                }
                if let Some(old) = slot.remove() {
                    // Await an acknowledgement before tearing down the old transport.
                    let _ = tokio::time::timeout(
                        Duration::from_millis(750),
                        old.request::<_, ()>(rpc::SESSION_REPLACED, (), None),
                    ).await;
                    old.kill();
                    host.client_disconnected();
                }
                let (reader, writer) = stream.into_split();
                active = Some(rpc::connect_persistent(
                    host.clone(), dispatcher.clone(), slot.clone(), shutdown.clone(), idle_policy, reader, writer,
                ));
                idle = None;
            }
            _ = check.tick() => {
                maybe_rotate_daemon_log();
                if active.is_some() || has_live_work(&host) {
                    idle = None;
                } else {
                    if idle.is_none() {
                        let since = Instant::now();
                        let timeout = match disconnected_timeout(&host, idle_policy).await {
                            Ok(timeout) => timeout,
                            Err(e) => break Err(e),
                        };
                        idle = Some((since, timeout));
                    }
                    if let Some((since, Some(timeout))) = idle && since.elapsed() >= timeout {
                        tracing::info!("idle openidea-server daemon exiting");
                        break Ok(());
                    }
                }
            }
        }
    };

    drop(handshakes);
    shutdown.cancel();
    slot.remove();
    if let Some(peer) = &active {
        let _ = tokio::time::timeout(HANDSHAKE_TIMEOUT, peer.flush()).await;
        host.client_disconnected();
    }
    cleanup.await;
    if let Err(e) = listener.close() {
        tracing::warn!("cannot remove remote backend socket {}: {e}", socket_path.display());
    }
    if let Some(active) = active {
        active.kill();
    }
    drop(retiring);
    result
}

fn idle_override() -> Option<u64> {
    if let Some(value) = std::env::var_os(IDLE_ENV) {
        if let Some(seconds) = value.to_str().and_then(|s| s.parse::<u64>().ok()).filter(|&n| n > 0) {
            return Some(seconds);
        }
        tracing::warn!("{IDLE_ENV} must be a positive number of seconds; using the host setting");
    }
    None
}

async fn disconnected_timeout(host: &Arc<Host>, policy: RemoteIdlePolicy) -> io::Result<Option<Duration>> {
    let override_timeout = policy.override_seconds.map(Duration::from_secs);
    if host.projects().is_empty() {
        return Ok(Some(override_timeout.unwrap_or(EMPTY_IDLE_EXIT).min(EMPTY_IDLE_EXIT)));
    }
    if let Some(timeout) = override_timeout {
        return Ok(Some(timeout));
    }
    let minutes = crate::ops::project::remote_idle_timeout_minutes(host).await.map_err(io::Error::other)?;
    Ok((minutes != 0).then(|| Duration::from_secs(u64::from(minutes) * 60)))
}

/// Keeps a disconnected daemon alive: expiring would end this work, or lose the unsaved
/// edits a dropped connection left behind.
fn has_live_work(host: &Host) -> bool {
    !host.terminals.list().is_empty()
        || host.processes.has_live_runs()
        || !host.debugger.sessions(None).is_empty()
        || host.automations.keeps_remote_daemon_alive(host)
        || host
            .projects()
            .iter()
            .any(|project| project.agents.has_live_work() || project.documents.has_unsaved_changes())
}

#[cfg(test)]
mod tests {
    use super::{daemon_log_backup, decode_project_path, encode_project_path, rotate_daemon_log};
    use std::io::Write;

    #[test]
    fn a_project_path_passes_any_shell() {
        for path in ["C:/src/it's %OS% $x & ü", "~", ""] {
            let argument = encode_project_path(path);
            assert!(argument.bytes().all(|b| b.is_ascii_alphanumeric() || b == b':'), "{argument}");
            assert_eq!(decode_project_path(&argument).as_deref(), Some(path));
        }
        assert_eq!(decode_project_path("~/app").as_deref(), Some("~/app"), "a plain path stays");
        for bad in ["hex:4", "hex:zz", "hex:ff", "hex:+1"] {
            assert_eq!(decode_project_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn rotate_daemon_log_keeps_one_backup() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("server-test.log");
        std::fs::write(&log, vec![b'x'; 3000]).unwrap();
        rotate_daemon_log(&log, 4096).unwrap();
        assert!(!daemon_log_backup(&log).exists(), "a log under the limit stays");
        // The daemon's stderr: opened for appending before the rotation.
        let mut stderr = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
        rotate_daemon_log(&log, 2048).unwrap();
        assert_eq!(std::fs::metadata(daemon_log_backup(&log)).unwrap().len(), 3000);
        assert_eq!(std::fs::metadata(&log).unwrap().len(), 0);
        stderr.write_all(b"after").unwrap();
        assert_eq!(std::fs::read(&log).unwrap(), b"after", "writes continue at the new end, without a hole");
    }

    #[cfg(unix)]
    #[test]
    fn a_daemon_that_closed_before_the_wait_has_retired() {
        let (mut stream, daemon) = super::Stream::pair().unwrap();
        drop(daemon);
        super::wait_until_retired(&mut stream).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_daemon_that_answered_more_before_closing_is_an_error() {
        let (mut stream, mut daemon) = super::Stream::pair().unwrap();
        daemon.write_all(b"x").unwrap();
        drop(daemon);
        assert!(super::wait_until_retired(&mut stream).is_err());
    }
}
