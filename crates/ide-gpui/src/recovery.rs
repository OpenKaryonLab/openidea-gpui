//! Unsaved text on disk while the user works: macOS ends the app without asking on Dock > Quit, logout
//! and shutdown, so what the buffers hold is written ahead of time, one file per dirty document.
//!
//! Every write and delete goes through one writer thread in the order it was asked, so a delete is
//! never overtaken by a write still in flight.

use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A document is written this long after the last edit...
pub const QUIET: Duration = Duration::from_millis(1000);
/// ...and at the latest this long after the first edit nobody wrote yet, however long the typing goes on.
pub const BUSY: Duration = Duration::from_millis(4000);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub root: PathBuf,
    pub path: PathBuf,
    /// Hash of the disk text the buffer is based on; `None` when that is not known.
    pub base: Option<u64>,
    pub text: String,
    /// File name of the lock its writer holds while it lives; empty in files of the older format.
    #[serde(default)]
    pub lock: String,
    /// Unix permission bits of the file when the text was written; a save that creates the file again uses them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

/// The permission bits of `path` (Unix), `None` when unknown.
fn file_mode(path: &Path) -> Option<u32> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(path).ok().map(|m| m.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

pub struct Found {
    pub file: PathBuf,
    pub entry: Entry,
}

/// FNV-1a: stable across Rust versions, unlike the std hasher.
pub fn hash(text: &str) -> u64 {
    text.bytes().fold(0xcbf29ce484222325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3))
}

fn file_name(root: &Path, path: &Path) -> String {
    let key = format!("{}\0{}", root.display(), path.display());
    format!("{:016x}.json", hash(&key))
}

enum Cmd {
    Write(PathBuf, Box<Entry>),
    Delete(PathBuf),
    Sync(Sender<()>),
}

static LOCKS: AtomicU64 = AtomicU64::new(1);

/// A lock file held for the life of the writer: the OS drops the lock when the process dies, however it dies.
pub struct Store {
    dir: PathBuf,
    lock: String,
    held: Mutex<Option<std::fs::File>>,
    tx: Mutex<Option<Sender<Cmd>>>,
}

impl Store {
    pub fn new(dir: PathBuf) -> Arc<Self> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let lock = format!("{}-{nanos:x}-{}.lock", std::process::id(), LOCKS.fetch_add(1, Ordering::Relaxed));
        let held = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::File::create(dir.join(&lock)))
            .and_then(|file| file.try_lock().map(|()| file).map_err(std::io::Error::other))
            .map_err(|e| tracing::warn!("recovery lock {lock}: {e}"))
            .ok();
        let (tx, rx) = channel();
        let thread_dir = dir.clone();
        std::thread::Builder::new().name("recovery".into()).spawn(move || run(thread_dir, rx)).ok();
        Arc::new(Self { dir, lock, held: Mutex::new(held), tx: Mutex::new(Some(tx)) })
    }

    fn send(&self, cmd: Cmd) {
        if let Some(tx) = self.tx.lock().ok().and_then(|t| t.clone()) {
            tx.send(cmd).ok();
        }
    }

    pub fn write(&self, root: &Path, path: &Path, base: Option<u64>, text: String) {
        let mode = file_mode(path);
        let entry =
            Entry { root: root.to_path_buf(), path: path.to_path_buf(), base, text, lock: self.lock.clone(), mode };
        self.send(Cmd::Write(self.dir.join(file_name(root, path)), Box::new(entry)));
    }

    pub fn delete(&self, root: &Path, path: &Path) {
        self.send(Cmd::Delete(self.dir.join(file_name(root, path))));
    }

    pub fn remove_file(&self, file: &Path) {
        self.send(Cmd::Delete(file.to_path_buf()));
    }

    /// Waits until everything asked so far is on disk, at most `limit`.
    pub fn sync(&self, limit: Duration) -> bool {
        let (done, wait) = channel();
        self.send(Cmd::Sync(done));
        wait.recv_timeout(limit).is_ok()
    }

    /// Ends this store the way a dying process ends it: its files stay, and are no longer "live".
    pub fn stop(&self) {
        self.sync(Duration::from_secs(5));
        self.tx.lock().ok().and_then(|mut t| t.take());
        self.held.lock().ok().and_then(|mut h| h.take());
    }

    /// Whether some process still holds the lock the entry names.
    fn is_live(&self, entry: &Entry) -> bool {
        !entry.lock.is_empty() && self.held_by_someone(&self.dir.join(&entry.lock))
    }

    fn held_by_someone(&self, lock: &Path) -> bool {
        std::fs::File::open(lock)
            .is_ok_and(|file| matches!(file.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)))
    }

    /// The files of `root` that no live editor owns. Damaged ones are skipped.
    pub fn scan(&self, root: &Path) -> Vec<Found> {
        let Ok(dir) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut found = Vec::new();
        let mut referenced = std::collections::HashSet::new();
        let mut locks = Vec::new();
        for item in dir.flatten() {
            let file = item.path();
            match file.extension().and_then(|e| e.to_str()) {
                Some("json") => {}
                Some("lock") => {
                    locks.push(file);
                    continue;
                }
                _ => continue,
            }
            let entry = std::fs::read(&file)
                .map_err(|e| e.to_string())
                .and_then(|bytes| serde_json::from_slice::<Entry>(&bytes).map_err(|e| e.to_string()));
            if let Ok(entry) = &entry {
                referenced.insert(entry.lock.clone());
            }
            match entry {
                Ok(entry) if entry.root == root && !self.is_live(&entry) => found.push(Found { file, entry }),
                Ok(_) => {}
                Err(e) => tracing::warn!("recovery file {} skipped: {e}", file.display()),
            }
        }
        for lock in locks {
            let name = lock.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if !referenced.contains(&name) && !self.held_by_someone(&lock) {
                std::fs::remove_file(&lock).ok();
            }
        }
        found.sort_by(|a, b| a.entry.path.cmp(&b.entry.path));
        found
    }
}

fn run(dir: PathBuf, rx: Receiver<Cmd>) {
    let mut waiting = std::collections::VecDeque::new();
    while let Some(cmd) = waiting.pop_front().or_else(|| rx.recv().ok()) {
        waiting.extend(rx.try_iter());
        match cmd {
            Cmd::Write(file, entry) => {
                // A disk slower than the typing: only the newest text is worth its time.
                let overtaken = |c: &Cmd| matches!(c, Cmd::Write(f, _) | Cmd::Delete(f) if *f == file);
                if waiting.iter().take_while(|c| !matches!(c, Cmd::Sync(_))).any(overtaken) {
                    continue;
                }
                if let Err(e) = write_atomic(&dir, &file, &entry) {
                    tracing::warn!("recovery file {}: {e}", file.display());
                }
            }
            Cmd::Delete(file) => {
                if let Err(e) = std::fs::remove_file(&file)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    tracing::warn!("recovery file {}: {e}", file.display());
                }
            }
            Cmd::Sync(done) => {
                done.send(()).ok();
            }
        }
    }
}

fn write_atomic(dir: &Path, file: &Path, entry: &Entry) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let temp = file.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    #[cfg(unix)]
    options.mode(0o600);
    let mut out = options.write(true).create(true).truncate(true).open(&temp)?;
    out.write_all(&serde_json::to_vec(entry).map_err(std::io::Error::other)?)?;
    out.sync_all()?;
    drop(out);
    std::fs::rename(&temp, file)
}

/// One window's view of the store: it knows the project root its documents belong to.
#[derive(Clone)]
pub struct Recovery {
    store: Arc<Store>,
    root: Rc<RefCell<Option<PathBuf>>>,
}

impl Recovery {
    pub fn new(store: Arc<Store>) -> Self {
        Self { store, root: Rc::default() }
    }

    pub fn set_root(&self, root: Option<PathBuf>) {
        *self.root.borrow_mut() = root;
    }

    pub fn write(&self, path: &Path, base: Option<u64>, text: String) {
        if let Some(root) = self.root.borrow().as_deref() {
            self.store.write(root, path, base, text);
        }
    }

    pub fn delete(&self, path: &Path) {
        if let Some(root) = self.root.borrow().as_deref() {
            self.store.delete(root, path);
        }
    }

    pub fn sync(&self, limit: Duration) -> bool {
        self.store.sync(limit)
    }
}
