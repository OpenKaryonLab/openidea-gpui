//! One process per data folder: a second launch hands its folders and files to the running process and exits.
//!
//! The first process holds `instance-<key>.lock` for its whole life (the OS drops it however the process ends),
//! listens on `instance-<key>.sock` next to it (in the runtime folder when that path is too long) and writes the
//! socket's path into the lock file. A launch that cannot take the lock connects to the socket written there, sends
//! its arguments and waits for the answer that they were taken.

use std::io::{Read as _, Write as _};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Set to any value to start a separate process even when one runs for the same data folder.
pub const ENV_NEW_INSTANCE: &str = "KARYOFORGE_GPUI_NEW_INSTANCE";

const HELLO: &[u8] = b"karyoforge-gpui open 1\n";
const TAKEN: &[u8] = b"ok\n";
/// How long a second launch waits for a first one that is still starting to listen.
const CONNECT_LIMIT: Duration = Duration::from_secs(5);
/// `sun_path` holds 104 bytes on macOS (108 on Linux), the NUL included.
const SUN_PATH_LIMIT: usize = 100;
const ANSWER_LIMIT: Duration = Duration::from_secs(10);
/// The largest hand-off read: the hello line and a few thousand paths.
const REQUEST_LIMIT: u64 = 1 << 20;

pub enum Claim {
    /// This process is the first: arguments of later launches arrive through `Primary::serve`.
    Primary(Primary),
    /// Another process took the arguments; this one should exit.
    Forwarded,
    /// No single-instance service: an error, or the environment asked for a separate process.
    Alone,
}

pub struct Primary {
    _lock: std::fs::File,
    listener: UnixListener,
    socket: PathBuf,
}

/// One pair per executable: a development build started from a terminal does not hand its folders to the
/// installed app that shares the data folder.
fn paths(dir: &Path) -> (PathBuf, PathBuf) {
    paths_in(dir, || std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.is_absolute()))
}

/// `runtime` is the folder for a socket whose path in `dir` is too long; the system temp folder without one.
fn paths_in(dir: &Path, runtime: impl FnOnce() -> Option<PathBuf>) -> (PathBuf, PathBuf) {
    let exe = std::env::current_exe().ok().and_then(|e| e.canonicalize().ok()).unwrap_or_default();
    let key = format!("{:08x}", crate::recovery::hash(&exe.to_string_lossy()) as u32);
    let sock = format!("instance-{key}.sock");
    let socket = dir.join(&sock);
    if socket.as_os_str().len() < SUN_PATH_LIMIT {
        return (dir.join(format!("instance-{key}.lock")), socket);
    }
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let base = runtime().unwrap_or_else(std::env::temp_dir);
    (dir.join(format!("instance-{key}.lock")), base.join(format!("karyoforge-gpui-{uid}")).join(sock))
}

/// Creates `dir` private to this user, or accepts an existing one only if it is a real directory of ours that
/// no one else can enter: a socket in a directory another user controls could be taken over.
fn private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    let meta = std::fs::symlink_metadata(dir)?;
    // SAFETY: getuid has no preconditions and cannot fail.
    if meta.is_dir() && meta.uid() == unsafe { libc::getuid() } && meta.mode() & 0o077 == 0 {
        Ok(())
    } else {
        Err(std::io::Error::other("not a private directory of this user"))
    }
}

/// Takes the lock of `dir` or hands `args` to the process that holds it.
pub fn claim(dir: &Path, args: &[PathBuf]) -> Claim {
    if std::env::var_os(ENV_NEW_INSTANCE).is_some() {
        return Claim::Alone;
    }
    claim_at(dir, paths(dir), args)
}

fn claim_at(dir: &Path, (lock, socket): (PathBuf, PathBuf), args: &[PathBuf]) -> Claim {
    let made = std::fs::create_dir_all(dir);
    let file = made.and_then(|()| std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(&lock));
    let file = match file {
        Ok(file) => file,
        Err(e) => {
            tracing::warn!("single instance: {}: {e}", lock.display());
            return Claim::Alone;
        }
    };
    if let Some(e) = socket.parent().filter(|p| p != &dir).and_then(|p| private_dir(p).err()) {
        tracing::warn!("single instance: {}: {e}", socket.display());
        return Claim::Alone;
    }
    match file.try_lock() {
        Ok(()) => {
            std::fs::remove_file(&socket).ok();
            match UnixListener::bind(&socket) {
                Ok(listener) => {
                    // Only this user may connect, whatever the umask or the folder's group allows.
                    use std::os::unix::fs::PermissionsExt as _;
                    if let Err(e) = std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600)) {
                        tracing::warn!("single instance: {}: {e}", socket.display());
                    }
                    // A later launch may pick another runtime folder (an ssh shell has its own): it reads this one.
                    if let Err(e) = file.set_len(0).and_then(|()| (&file).write_all(socket.as_os_str().as_bytes())) {
                        tracing::warn!("single instance: {}: {e}", lock.display());
                    }
                    Claim::Primary(Primary { _lock: file, listener, socket })
                }
                Err(e) => {
                    tracing::warn!("single instance: {}: {e}", socket.display());
                    Claim::Alone
                }
            }
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            match forward(|| recorded(dir, &lock).unwrap_or(socket.clone()), args) {
                Ok(()) => Claim::Forwarded,
                Err(e) => {
                    tracing::warn!("single instance: the running process did not take the arguments: {e}");
                    Claim::Alone
                }
            }
        }
        Err(std::fs::TryLockError::Error(e)) => {
            tracing::warn!("single instance: {}: {e}", lock.display());
            Claim::Alone
        }
    }
}

/// The socket the process holding `lock` listens on, as it wrote it: in `dir` or a private folder of this user.
fn recorded(dir: &Path, lock: &Path) -> Option<PathBuf> {
    let bytes = std::fs::read(lock).ok().filter(|b| !b.is_empty())?;
    let socket = PathBuf::from(std::ffi::OsString::from_vec(bytes));
    let parent = socket.parent().filter(|_| socket.is_absolute())?;
    (parent == dir || private_dir(parent).is_ok()).then_some(socket)
}

fn forward(socket: impl Fn() -> PathBuf, args: &[PathBuf]) -> std::io::Result<()> {
    let end = Instant::now() + CONNECT_LIMIT;
    let mut stream = loop {
        match UnixStream::connect(socket()) {
            Ok(stream) => break stream,
            // The first process holds the lock but may not listen yet.
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e),
        }
    };
    stream.set_read_timeout(Some(ANSWER_LIMIT))?;
    stream.write_all(&encode(args))?;
    stream.shutdown(std::net::Shutdown::Write)?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    if answer == TAKEN { Ok(()) } else { Err(std::io::Error::other("no answer")) }
}

/// The request of one launch: at most [`REQUEST_LIMIT`] bytes within [`ANSWER_LIMIT`] in all, else `None`.
fn read_request(stream: &mut UnixStream) -> Option<Vec<u8>> {
    let end = Instant::now() + ANSWER_LIMIT;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let left = end.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())?;
        stream.set_read_timeout(Some(left)).ok()?;
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return Some(bytes);
        }
        bytes.extend_from_slice(&chunk[..n]);
        // Anything that is not a hand-off is dropped as soon as that shows.
        let head = bytes.len().min(HELLO.len());
        if bytes.len() as u64 > REQUEST_LIMIT || bytes[..head] != HELLO[..head] {
            return None;
        }
    }
}

/// Whether the process at the other end of `stream` runs as this user.
fn same_user(stream: &UnixStream) -> bool {
    use std::os::fd::AsRawFd as _;
    let fd = stream.as_raw_fd();
    // SAFETY: getuid has no preconditions and cannot fail.
    let me = unsafe { libc::getuid() };
    #[cfg(target_os = "linux")]
    {
        let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: `cred` and `len` are valid for writes of the sizes given; `fd` is an open socket.
        let ok =
            unsafe { libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &raw mut len) }
                == 0;
        ok && cred.uid == me
    }
    #[cfg(not(target_os = "linux"))]
    {
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: `uid` and `gid` are valid for writes; `fd` is an open socket.
        let ok = unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } == 0;
        ok && uid == me
    }
}

/// The hello line, then each argument followed by a NUL: a path holds any byte but NUL.
fn encode(args: &[PathBuf]) -> Vec<u8> {
    let mut out = HELLO.to_vec();
    for arg in args {
        out.extend_from_slice(arg.as_os_str().as_bytes());
        out.push(0);
    }
    out
}

fn decode(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let rest = bytes.strip_prefix(HELLO)?;
    let args = rest.split(|b| *b == 0).filter(|a| !a.is_empty());
    Some(args.map(|a| PathBuf::from(std::ffi::OsString::from_vec(a.to_vec()))).collect())
}

impl Primary {
    /// Calls `take` on a thread of its own with the arguments of every later launch of this user; the launch
    /// exits once `take` returned `true` (accepted), and opens its own window when it returned `false`.
    pub fn serve(self, take: impl Fn(Vec<PathBuf>) -> bool + Send + 'static) {
        let Primary { _lock: lock, listener, .. } = self;
        std::thread::Builder::new()
            .name("single-instance".into())
            .spawn(move || {
                // The thread owns the lock: it is held as long as the process listens.
                let _lock = lock;
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    if !same_user(&stream) {
                        continue;
                    }
                    let Some(bytes) = read_request(&mut stream) else { continue };
                    if let Some(args) = decode(&bytes)
                        && take(args)
                    {
                        stream.write_all(TAKEN).ok();
                    }
                }
            })
            .ok();
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn primary(claim: Claim) -> Primary {
        match claim {
            Claim::Primary(p) => p,
            _ => panic!("not the first process"),
        }
    }

    #[test]
    fn arguments_with_spaces_and_newlines_survive_the_trip() {
        let args = vec![PathBuf::from("/a b/c"), PathBuf::from("/x\ny"), PathBuf::from("/\u{e9}t\u{e9}")];
        assert_eq!(decode(&encode(&args)), Some(args));
        assert_eq!(decode(&encode(&[])), Some(vec![]));
        assert_eq!(decode(b"something else\n/a\0"), None);
    }

    #[test]
    fn a_long_data_folder_still_gets_a_socket_that_fits() {
        let dir = tempfile::tempdir().unwrap();
        let long = dir.path().join("a".repeat(120));
        let first = primary(claim(&long, &[]));
        assert!(first.socket().as_os_str().len() < 104);
        let (tx, rx) = std::sync::mpsc::channel();
        first.serve(move |args| tx.send(args).is_ok());
        assert!(matches!(claim(&long, &[PathBuf::from("/p")]), Claim::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), vec![PathBuf::from("/p")]);
    }

    #[test]
    fn a_launch_with_another_runtime_folder_still_finds_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let long = dir.path().join("a".repeat(120));
        let (one, two) = (dir.path().join("run-1"), dir.path().join("run-2"));
        let first = primary(claim_at(&long, paths_in(&long, || Some(one.clone())), &[]));
        assert!(first.socket().starts_with(&one));
        let (tx, rx) = std::sync::mpsc::channel();
        first.serve(move |args| tx.send(args).is_ok());
        let second = claim_at(&long, paths_in(&long, || Some(two.clone())), &[PathBuf::from("/p")]);
        assert!(matches!(second, Claim::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), vec![PathBuf::from("/p")]);
    }

    #[test]
    fn a_launch_the_first_process_cannot_take_opens_its_own_window() {
        let dir = tempfile::tempdir().unwrap();
        let first = primary(claim(dir.path(), &[]));
        first.serve(|_| false);
        assert!(matches!(claim(dir.path(), &[PathBuf::from("/p")]), Claim::Alone));
    }

    #[test]
    fn a_request_that_is_not_a_hand_off_is_dropped_without_reading_it_all() {
        let dir = tempfile::tempdir().unwrap();
        let first = primary(claim(dir.path(), &[]));
        let socket = first.socket().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        first.serve(move |args| tx.send(args).is_ok());
        let mut other = UnixStream::connect(&socket).unwrap();
        other.write_all(b"GET / HTTP/1.1\r\n").unwrap();
        // The server closed it: a later write fails, or the read ends with nothing.
        let mut answer = Vec::new();
        other.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = other.read_to_end(&mut answer);
        assert!(answer.is_empty());
        assert!(matches!(claim(dir.path(), &[PathBuf::from("/p")]), Claim::Forwarded), "the next launch is served");
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), vec![PathBuf::from("/p")]);
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn a_directory_others_can_enter_is_not_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let shared = dir.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(private_dir(&shared).is_err());
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(private_dir(&shared).is_ok());
        std::os::unix::fs::symlink(&shared, dir.path().join("link")).unwrap();
        assert!(private_dir(&dir.path().join("link")).is_err());
    }

    #[test]
    fn a_second_claim_hands_its_arguments_to_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let first = primary(claim(dir.path(), &[]));
        let (tx, rx) = std::sync::mpsc::channel();
        first.serve(move |args| tx.send(args).is_ok());
        let args = vec![PathBuf::from("/one"), PathBuf::from("/two/file.rs")];
        assert!(matches!(claim(dir.path(), &args), Claim::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), args);
        assert!(matches!(claim(dir.path(), &[]), Claim::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Vec::<PathBuf>::new());
    }

    #[test]
    fn the_lock_of_a_gone_process_and_its_socket_file_do_not_stop_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let first = primary(claim(dir.path(), &[]));
        assert!(first.socket().exists());
        drop(first);
        assert!(paths(dir.path()).1.exists(), "the file stays, as after a crash");
        let again = primary(claim(dir.path(), &[]));
        let (tx, rx) = std::sync::mpsc::channel();
        again.serve(move |args| tx.send(args).is_ok());
        assert!(matches!(claim(dir.path(), &[PathBuf::from("/p")]), Claim::Forwarded));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), vec![PathBuf::from("/p")]);
    }
}
