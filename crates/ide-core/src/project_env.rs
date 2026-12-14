//! Environments of project folders (a project's direnv `.envrc`), for the children started
//! inside them. One process can hold several projects (desktop windows), so unlike the
//! process-wide overlay ([`crate::process::set_env_overlay`]) these are kept per root and
//! found from a child's working directory: see [`crate::process::host_env`] and the `_in`
//! variants next to it.

use crate::CancellationToken;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

pub type Changes = Arc<Vec<(OsString, Option<OsString>)>>;

/// Missing keyring credentials for an explicit login must not turn into Automatic.
#[derive(Default, PartialEq, Eq)]
enum GitHubAccount {
    #[default]
    Automatic,
    SignedIn(OsString),
    Unavailable,
}

struct Entry {
    root: PathBuf,
    direnv: Vec<(OsString, Option<OsString>)>,
    github: GitHubAccount,
    git_credentials: Vec<(OsString, OsString)>,
    developer_dir: Option<OsString>,
    changes: Changes,
    loading: bool,
}

impl Entry {
    fn new(root: PathBuf) -> Self {
        Self {
            root,
            direnv: Vec::new(),
            github: GitHubAccount::Automatic,
            git_credentials: Vec::new(),
            developer_dir: None,
            changes: Changes::default(),
            loading: false,
        }
    }

    fn rebuild(&mut self) {
        // The project's GitHub token is not here: only the IDE's GitHub operations get it
        // ([`github_token`], [`git_env`]), not every process started in the project.
        let mut combined = self.direnv.clone();
        // The project's chosen Xcode overrides a `DEVELOPER_DIR` from `.envrc`: it is set for this project only.
        if let Some(dir) = &self.developer_dir {
            combined.retain(|(k, _)| k != DEVELOPER_DIR);
            combined.push((DEVELOPER_DIR.into(), Some(dir.clone())));
        }
        self.changes = Arc::new(combined);
    }

    fn is_idle_empty(&self) -> bool {
        !self.loading
            && self.direnv.is_empty()
            && self.github == GitHubAccount::Automatic
            && self.git_credentials.is_empty()
            && self.developer_dir.is_none()
    }
}

static ENTRIES: Mutex<Vec<Entry>> = Mutex::new(Vec::new());
static SETTLED: Condvar = Condvar::new();

fn entries() -> MutexGuard<'static, Vec<Entry>> {
    ENTRIES.lock().unwrap_or_else(|e| e.into_inner())
}

/// `root`'s environment is being read: [`wait`] blocks until [`set`] or [`remove`]. Children
/// started meanwhile keep getting the last one read.
pub fn begin_loading(root: &Path) {
    let mut entries = entries();
    match entries.iter_mut().find(|e| e.root == root) {
        Some(entry) => entry.loading = true,
        None => {
            let mut entry = Entry::new(root.to_path_buf());
            entry.loading = true;
            entries.push(entry);
        }
    }
}

/// What children started in `root` (or below it) get from direnv on top of the IDE's own
/// environment (`None`: removed). Ends a [`begin_loading`].
pub fn set(root: &Path, changes: Vec<(OsString, Option<OsString>)>) {
    let mut entries = entries();
    match entries.iter_mut().position(|e| e.root == root) {
        Some(idx) => {
            let entry = &mut entries[idx];
            entry.direnv = changes;
            entry.loading = false;
            entry.rebuild();
            if entry.is_idle_empty() {
                entries.remove(idx);
            }
        }
        None if !changes.is_empty() => {
            let mut entry = Entry::new(root.to_path_buf());
            entry.direnv = changes;
            entry.rebuild();
            entries.push(entry);
        }
        None => {}
    }
    SETTLED.notify_all();
}

/// Ends a [`begin_loading`] that read nothing new (an error): the last environment stays.
pub fn settle(root: &Path) {
    let mut entries = entries();
    if let Some(idx) = entries.iter().position(|e| e.root == root) {
        entries[idx].loading = false;
        if entries[idx].is_idle_empty() {
            entries.remove(idx);
        }
    }
    SETTLED.notify_all();
}

/// `root` has no direnv environment of its own any more (no `.envrc`, closed, or not trusted).
/// Preserves any project-scoped GitHub token until [`remove_all`] or [`set_github_account`].
pub fn remove(root: &Path) {
    let mut entries = entries();
    if let Some(idx) = entries.iter().position(|e| e.root == root) {
        let entry = &mut entries[idx];
        entry.direnv.clear();
        entry.loading = false;
        entry.rebuild();
        if entry.is_idle_empty() {
            entries.remove(idx);
        }
    }
    SETTLED.notify_all();
}

/// Sets or clears the GitHub account chosen for `root`: the token the IDE's own `gh` calls in it
/// run with ([`github_token`]) and the environment its git commands get so they authenticate to
/// GitHub as that account ([`git_env`]). Processes of the project get neither. Returns whether
/// the account changed.
pub fn set_github_account(root: &Path, token: Option<OsString>, git: Vec<(OsString, OsString)>) -> bool {
    match token.filter(|t| !t.is_empty()) {
        Some(token) => set_github(root, GitHubAccount::SignedIn(token), git),
        None => set_github(root, GitHubAccount::Automatic, Vec::new()),
    }
}

/// Keep the selected account unavailable until its credentials are restored
/// or the user explicitly switches to Automatic.
pub fn set_github_unavailable(root: &Path, git: Vec<(OsString, OsString)>) -> bool {
    set_github(root, GitHubAccount::Unavailable, git)
}

fn set_github(root: &Path, account: GitHubAccount, git: Vec<(OsString, OsString)>) -> bool {
    let mut entries = entries();
    let idx = match entries.iter().position(|e| e.root == root) {
        Some(idx) if entries[idx].github == account && entries[idx].git_credentials == git => return false,
        Some(idx) => idx,
        None if account == GitHubAccount::Automatic => return false,
        None => {
            entries.push(Entry::new(root.to_path_buf()));
            entries.len() - 1
        }
    };
    let entry = &mut entries[idx];
    let changed = entry.github != account;
    (entry.github, entry.git_credentials) = (account, git);
    entry.rebuild();
    if entry.is_idle_empty() {
        entries.remove(idx);
    }
    changed
}

const DEVELOPER_DIR: &str = "DEVELOPER_DIR";

/// Sets or clears the `DEVELOPER_DIR` (the Xcode `xcrun`, `xcodebuild` and sourcekit-lsp use)
/// injected for children started in `root`. Returns whether it changed.
pub fn set_developer_dir(root: &Path, dir: Option<OsString>) -> bool {
    let dir = dir.filter(|d| !d.is_empty());
    let mut entries = entries();
    let idx = match entries.iter().position(|e| e.root == root) {
        Some(idx) if entries[idx].developer_dir == dir => return false,
        Some(idx) => idx,
        None if dir.is_none() => return false,
        None => {
            entries.push(Entry::new(root.to_path_buf()));
            entries.len() - 1
        }
    };
    let entry = &mut entries[idx];
    entry.developer_dir = dir;
    entry.rebuild();
    if entry.is_idle_empty() {
        entries.remove(idx);
    }
    true
}

/// The token of the GitHub account chosen for the innermost project holding `dir`, if any: the
/// `GH_TOKEN` of the IDE's `gh` calls there.
pub fn github_token(dir: &Path) -> crate::IdeResult<Option<OsString>> {
    match find(&entries(), dir).map(|entry| &entry.github) {
        Some(GitHubAccount::Unavailable) => Err(crate::IdeError::unavailable(
            "The selected GitHub account is unavailable. Sign in with gh or choose another account in Settings.",
        )),
        Some(GitHubAccount::SignedIn(token)) => Ok(Some(token.clone())),
        _ => Ok(None),
    }
}

/// What the IDE's git commands in `dir` get on top of their environment so GitHub authenticates
/// them as the project's chosen account (empty without one).
pub fn git_env(dir: &Path) -> Vec<(OsString, OsString)> {
    find(&entries(), dir).map(|e| e.git_credentials.clone()).unwrap_or_default()
}

/// Removes both direnv and project GitHub token entries for `root` (project closed or untrusted).
pub fn remove_all(root: &Path) {
    entries().retain(|e| e.root != root);
    SETTLED.notify_all();
}

/// The innermost root holding `dir`.
fn find<'a>(entries: &'a [Entry], dir: &Path) -> Option<&'a Entry> {
    entries.iter().filter(|e| dir.starts_with(&e.root)).max_by_key(|e| e.root.components().count())
}

/// The environment of the project holding `dir` (empty outside every project, or before it was read).
pub fn for_dir(dir: &Path) -> Changes {
    find(&entries(), dir).map(|e| e.changes.clone()).unwrap_or_default()
}

/// Whether the environment of the project holding `dir` is being read.
pub fn is_loading(dir: &Path) -> bool {
    find(&entries(), dir).is_some_and(|e| e.loading)
}

/// Blocks while the environment of the project holding `dir` is being read, or until `cancel`.
/// For what must not start without it: language servers.
pub fn wait(dir: &Path, cancel: &CancellationToken) {
    let mut entries = entries();
    while !cancel.is_cancelled() && find(&entries, dir).is_some_and(|e| e.loading) {
        entries = SETTLED.wait_timeout(entries, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(k: &str, v: Option<&str>) -> (OsString, Option<OsString>) {
        (k.into(), v.map(Into::into))
    }

    #[test]
    fn the_innermost_project_holding_a_folder_applies() {
        let outer = Path::new("/openidea-test-env/outer");
        let inner = Path::new("/openidea-test-env/outer/inner");
        set(outer, vec![change("A", Some("outer"))]);
        set(inner, vec![change("A", Some("inner")), change("B", None)]);
        assert_eq!(*for_dir(&outer.join("src")), [change("A", Some("outer"))]);
        assert_eq!(*for_dir(&inner.join("src/deep")), [change("A", Some("inner")), change("B", None)]);
        assert!(for_dir(Path::new("/openidea-test-env/outer-sibling")).is_empty(), "whole components only");
        remove(inner);
        assert_eq!(*for_dir(inner), [change("A", Some("outer"))]);
        remove(outer);
        assert!(for_dir(inner).is_empty());
    }

    #[test]
    fn the_projects_xcode_wins_over_envrc_and_clears() {
        let root = Path::new("/openidea-test-env/xcode");
        set(root, vec![change("DEVELOPER_DIR", Some("/envrc")), change("A", Some("1"))]);
        assert!(set_developer_dir(root, Some("/Applications/Xcode-beta.app/Contents/Developer".into())));
        assert!(!set_developer_dir(root, Some("/Applications/Xcode-beta.app/Contents/Developer".into())));
        assert_eq!(
            *for_dir(&root.join("App")),
            [change("A", Some("1")), change("DEVELOPER_DIR", Some("/Applications/Xcode-beta.app/Contents/Developer"))]
        );
        assert!(set_developer_dir(root, None));
        assert_eq!(*for_dir(root), [change("DEVELOPER_DIR", Some("/envrc")), change("A", Some("1"))]);
        remove(root);
        assert!(for_dir(root).is_empty());
        let alone = Path::new("/openidea-test-env/xcode-alone");
        assert!(!set_developer_dir(alone, Some("".into())), "empty is the system default");
        assert!(set_developer_dir(alone, Some("/X".into())));
        assert_eq!(*for_dir(alone), [change("DEVELOPER_DIR", Some("/X"))]);
        assert!(set_developer_dir(alone, None));
        assert!(entries().iter().all(|e| e.root != alone), "an empty entry is dropped");
    }

    #[test]
    fn waiting_ends_once_the_environment_is_read() {
        let root = Path::new("/openidea-test-env/waiting");
        set(root, vec![change("OLD", Some("1"))]);
        begin_loading(root);
        assert!(is_loading(&root.join("src")));
        assert_eq!(*for_dir(root), [change("OLD", Some("1"))], "the last one read stays until then");
        let reader = std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            set(Path::new("/openidea-test-env/waiting"), vec![change("NEW", Some("2"))]);
        });
        wait(&root.join("src"), &CancellationToken::new());
        assert_eq!(*for_dir(root), [change("NEW", Some("2"))]);
        reader.join().unwrap();

        begin_loading(root);
        let cancel = CancellationToken::new();
        cancel.cancel();
        wait(root, &cancel);
        settle(root);
        assert!(!is_loading(root));
        assert_eq!(*for_dir(root), [change("NEW", Some("2"))]);
        remove(root);
    }

    #[test]
    fn the_github_account_reaches_github_operations_but_not_project_processes() {
        let root = Path::new("/openidea-test-env/gh-project");
        let worktrees = Path::new("/openidea-test-env/gh-project.worktrees");
        let git = vec![(OsString::from("GIT_CONFIG_COUNT"), OsString::from("2"))];
        assert!(set_github_account(root, Some("gho_work".into()), git.clone()));
        assert!(!set_github_account(root, Some("gho_work".into()), git.clone()), "idempotent");
        assert!(set_github_account(worktrees, Some("gho_work".into()), git.clone()));
        remove(root); // no `.envrc` in `root`
        assert!(for_dir(&root.join("src")).is_empty(), "a test or terminal gets no GH_TOKEN");
        assert!(for_dir(&worktrees.join("task-1")).is_empty());
        assert_eq!(github_token(&worktrees.join("task-1")).unwrap(), Some("gho_work".into()));
        assert_eq!(git_env(&root.join("src")), git);

        // A `.envrc` still sets what it sets.
        set(root, vec![change("GH_TOKEN", Some("gho_from_envrc")), change("FOO", Some("bar"))]);
        assert_eq!(*for_dir(root), [change("GH_TOKEN", Some("gho_from_envrc")), change("FOO", Some("bar"))]);

        assert!(set_github_unavailable(worktrees, git.clone()));
        assert!(github_token(&worktrees.join("task-1")).is_err());
        assert!(for_dir(worktrees).is_empty());
        assert_eq!(git_env(worktrees), git);
        assert!(set_github_account(worktrees, None, git));
        assert!(github_token(worktrees).unwrap().is_none());
        assert!(git_env(worktrees).is_empty());

        remove_all(root);
        remove_all(worktrees);
        assert!(for_dir(root).is_empty());
        assert!(for_dir(worktrees).is_empty());
    }
}
