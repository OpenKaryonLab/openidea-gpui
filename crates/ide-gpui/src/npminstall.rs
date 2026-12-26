//! Run 'npm install' (web `features/run/npmInstall.ts`): a notification when a package's dependencies are not
//! installed or changed since the last install, with Install (the folder's package manager, in the Run window) and
//! Ignore (until the dependencies change again). One per install root: a workspace member installs from its
//! workspace's root.

use ide_run::RunConfig;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

const LOCKS: [&str; 6] =
    ["package-lock.json", "npm-shrinkwrap.json", "pnpm-lock.yaml", "yarn.lock", "bun.lock", "bun.lockb"];
/// Rewritten by every install: npm, pnpm, Yarn classic, Yarn's node-modules linker.
const MARKERS: [&str; 4] = [".package-lock.json", ".modules.yaml", ".yarn-integrity", ".yarn-state.yml"];
const DEPENDENCIES: [&str; 4] = ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"];
/// bun writes its lock file just after `node_modules` and leaves no marker: a lock this close to the install counts
/// as written by it.
const SLACK: std::time::Duration = std::time::Duration::from_secs(2);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// Nothing installed yet.
    Missing,
    /// A `package.json` or the lock file is newer than the last install.
    Stale,
}

/// An install root that needs an install: what is due, its package manager, and the state Ignore remembers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pending {
    pub root: PathBuf,
    pub due: Due,
    pub manager: &'static str,
    state: String,
}

fn mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

pub(crate) fn read_json(path: &Path) -> Option<serde_json::Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn has_dependencies(package: &serde_json::Value) -> bool {
    DEPENDENCIES.iter().any(|d| package[d].as_object().is_some_and(|o| !o.is_empty()))
}

/// When `root` was last installed: an install marker, else (bun) its newest package folder, else `node_modules`
/// itself; `None` when nothing is installed.
fn installed_at(root: &Path) -> Option<SystemTime> {
    let modules = root.join("node_modules");
    let pnp = [".pnp.cjs", ".pnp.js"].iter().filter_map(|n| mtime(&root.join(n))).max();
    if !modules.is_dir() && pnp.is_none() {
        return None;
    }
    let marked = MARKERS
        .iter()
        .filter_map(|m| mtime(&modules.join(m)))
        .chain(pnp)
        .chain(mtime(&root.join(".yarn/install-state.gz")))
        .max();
    marked.or_else(|| {
        // Not `node_modules` itself first: Vite (`.vite`) or Prisma (`.prisma`) touch it without installing.
        let packages = std::fs::read_dir(&modules).ok()?.flatten();
        let newest = packages
            .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
            .filter_map(|e| mtime(&e.path()))
            .max();
        newest.or_else(|| mtime(&modules))
    })
}

/// Whether the packages of `root` (its own `package.json` and its workspace members') need an install.
pub fn due(root: &Path) -> Option<Due> {
    pending(root).map(|p| p.due)
}

fn pending(root: &Path) -> Option<Pending> {
    let mut manifests = vec![root.join("package.json")];
    manifests.extend(ide_core::project_roots::node_workspace_members(root).into_iter().map(|m| m.join("package.json")));
    let packages: Vec<(PathBuf, serde_json::Value)> =
        manifests.into_iter().filter_map(|m| Some((m.clone(), read_json(&m)?))).collect();
    if !packages.iter().any(|(_, p)| has_dependencies(p)) {
        return None;
    }
    let lock = LOCKS.iter().filter_map(|l| mtime(&root.join(l))).max();
    let edited = packages.iter().filter_map(|(m, _)| mtime(m)).max();
    let due = match installed_at(root) {
        None => Due::Missing,
        Some(at) if lock.max(edited).is_some_and(|t| t > at + SLACK) => Due::Stale,
        Some(_) => return None,
    };
    let stamp =
        |t: Option<SystemTime>| t.and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|d| d.as_millis());
    let state = format!("{due:?} {:?} {:?}", stamp(lock), stamp(edited));
    Some(Pending { root: root.to_path_buf(), due, manager: ide_core::project_roots::package_manager(root), state })
}

fn canonical(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// The workspace members of the folders looked at in one check: listing them reads every member's `package.json`.
struct Workspaces<F> {
    list: F,
    seen: HashMap<PathBuf, HashSet<PathBuf>>,
}

impl<F: Fn(&Path) -> Vec<PathBuf>> Workspaces<F> {
    fn new(list: F) -> Self {
        Self { list, seen: HashMap::new() }
    }

    fn install_root(&mut self, dir: &Path, project: &Path) -> PathBuf {
        let member = canonical(dir);
        let mut root = dir;
        for d in dir.ancestors().skip(1).take_while(|d| d.starts_with(project)) {
            let list = &self.list;
            let members =
                self.seen.entry(d.to_path_buf()).or_insert_with(|| list(d).iter().map(|m| canonical(m)).collect());
            if members.contains(&member) {
                root = d;
            }
        }
        root.to_path_buf()
    }
}

/// Where the package in `dir` installs: the outermost workspace root inside the project that lists it, else `dir`.
pub fn install_root(dir: &Path, project: &Path) -> PathBuf {
    Workspaces::new(ide_core::project_roots::node_workspace_members).install_root(dir, project)
}

/// The project's install roots: its own package and the packages right under it (`web/`, `frontend/`), each mapped
/// to its workspace root. Deeper packages are checked when their `package.json` changes.
pub fn install_roots(project: &Path) -> Vec<PathBuf> {
    let mut dirs = vec![project.to_path_buf()];
    if let Ok(entries) = std::fs::read_dir(project) {
        let mut children: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter(|e| {
                let name = e.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && name != "node_modules"
            })
            .map(|e| e.path())
            .collect();
        children.sort();
        dirs.extend(children);
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut workspaces = Workspaces::new(ide_core::project_roots::node_workspace_members);
    for dir in dirs.into_iter().filter(|d| d.join("package.json").is_file()) {
        let root = workspaces.install_root(&dir, project);
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    roots
}

/// The install roots of `project` that need an install, or of the changed `paths` (a `package.json` or lock file).
pub fn check(project: &Path, changed: Option<&[PathBuf]>) -> Vec<Pending> {
    let roots = match changed {
        None => install_roots(project),
        Some(paths) => {
            let mut roots = Vec::new();
            let mut workspaces = Workspaces::new(ide_core::project_roots::node_workspace_members);
            for path in paths.iter().filter(|p| watched(p) && p.starts_with(project)) {
                let Some(dir) = path.parent().filter(|d| d.join("package.json").is_file()) else { continue };
                let root = workspaces.install_root(dir, project);
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
            roots
        }
    };
    roots.iter().filter_map(|r| pending(r)).collect()
}

/// `found` with the package manager Settings names (`npm`, `pnpm`, `yarn`, `bun`); empty or unknown: the detected ones.
pub fn with_manager(mut found: Vec<Pending>, configured: &str) -> Vec<Pending> {
    if let Some(manager) = ["npm", "pnpm", "yarn", "bun"].into_iter().find(|m| *m == configured.trim()) {
        found.iter_mut().for_each(|p| p.manager = manager);
    }
    found
}

/// A path whose change can make an install due: a `package.json` or a lock file outside `node_modules`.
pub fn watched(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    (name == "package.json" || LOCKS.contains(&name)) && !path.components().any(|c| c.as_os_str() == "node_modules")
}

/// `<pm> install` in the install root, in the Run window.
pub fn install_config(root: &Path, manager: &str) -> RunConfig {
    RunConfig {
        id: format!("npm:install:{}", root.display()),
        name: format!("{manager} install"),
        kind: "npm".into(),
        command: manager.into(),
        args: vec!["install".into()],
        cwd: Some(root.to_path_buf().into()),
        env: BTreeMap::new(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// The notification's text.
pub fn message(pending: &Pending, project: &Path) -> String {
    let title = match pending.due {
        Due::Missing => "Dependencies are not installed",
        Due::Stale => "Dependencies changed since the last install",
    };
    let command = format!("{} install", pending.manager);
    match pending.root.strip_prefix(project).ok().filter(|r| !r.as_os_str().is_empty()) {
        Some(rel) => format!("{title}. Run '{command}' in '{}' to install them.", ide_core::ipc_path::to_ipc(rel)),
        None => format!("{title}. Run '{command}' to install them."),
    }
}

/// The states already shown this session and the ones Ignore was chosen for: neither is shown again.
static SHOWN: LazyLock<Mutex<HashSet<(PathBuf, String)>>> = LazyLock::new(Default::default);
static IGNORED: LazyLock<Mutex<HashSet<(PathBuf, String)>>> = LazyLock::new(Default::default);

/// Whether `pending` is to be shown now; marks it shown.
pub fn take_new(pending: &Pending) -> bool {
    let key = (pending.root.clone(), pending.state.clone());
    !IGNORED.lock().unwrap().contains(&key) && SHOWN.lock().unwrap().insert(key)
}

/// Ignore: this state of the root is not offered again.
pub fn ignore(pending: &Pending) {
    IGNORED.lock().unwrap().insert((pending.root.clone(), pending.state.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn age(path: &Path, seconds: u64) {
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - std::time::Duration::from_secs(seconds)).unwrap();
    }

    #[test]
    fn missing_stale_and_up_to_date_installs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let deps = r#"{"name": "x", "dependencies": {"lodash": "^4"}}"#;
        // Missing: dependencies and no node_modules.
        write(root, "fresh/package.json", deps);
        assert_eq!(due(&root.join("fresh")), Some(Due::Missing));
        // No dependencies: nothing to install.
        write(root, "bare/package.json", r#"{"name": "bare", "scripts": {"start": "node ."}}"#);
        assert_eq!(due(&root.join("bare")), None);
        // Up to date: the install marker is newer than package.json and the lock.
        write(root, "done/package.json", deps);
        write(root, "done/package-lock.json", "{}");
        age(&root.join("done/package.json"), 60);
        age(&root.join("done/package-lock.json"), 60);
        write(root, "done/node_modules/.package-lock.json", "{}");
        assert_eq!(due(&root.join("done")), None);
        // Stale: package.json edited after the install.
        write(root, "edited/node_modules/.package-lock.json", "{}");
        age(&root.join("edited/node_modules/.package-lock.json"), 60);
        write(root, "edited/package.json", deps);
        assert_eq!(due(&root.join("edited")), Some(Due::Stale));
        // A workspace: a member's dependencies count for its root, which is where it installs.
        write(root, "ws/package.json", r#"{"name": "ws", "private": true, "workspaces": ["packages/*"]}"#);
        write(root, "ws/packages/ui/package.json", deps);
        assert_eq!(due(&root.join("ws")), Some(Due::Missing));
        assert_eq!(install_root(&root.join("ws/packages/ui"), root), root.join("ws"));
        let roots = install_roots(root);
        assert!(roots.contains(&root.join("ws")) && roots.contains(&root.join("fresh")), "{roots:?}");
        let changed = check(root, Some(&[root.join("ws/packages/ui/package.json")]));
        assert_eq!(changed.iter().map(|p| p.root.clone()).collect::<Vec<_>>(), [root.join("ws")]);
        assert!(check(root, Some(&[root.join("done/node_modules/x/package.json")])).is_empty(), "inside node_modules");
    }

    #[test]
    fn one_check_lists_the_members_of_a_workspace_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", r#"{"workspaces":["packages/*"]}"#);
        let members: Vec<PathBuf> = (0..20).map(|i| root.join(format!("packages/m{i}"))).collect();
        for m in &members {
            write(m, "package.json", "{}");
        }
        let listed = std::cell::Cell::new(0);
        let mut workspaces = Workspaces::new(|d: &Path| {
            listed.set(listed.get() + 1);
            ide_core::project_roots::node_workspace_members(d)
        });
        for m in &members {
            assert_eq!(workspaces.install_root(m, root), root);
        }
        assert_eq!(listed.get(), 2, "the workspace and its packages folder");
    }

    #[test]
    fn the_install_command_follows_the_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let deps = r#"{"name": "x", "dependencies": {"a": "1"}}"#;
        for (folder, lock, manager) in [
            ("p", Some("pnpm-lock.yaml"), "pnpm"),
            ("y", Some("yarn.lock"), "yarn"),
            ("b", Some("bun.lock"), "bun"),
            ("n", Some("package-lock.json"), "npm"),
            ("none", None, "npm"),
        ] {
            write(root, &format!("{folder}/package.json"), deps);
            if let Some(lock) = lock {
                write(root, &format!("{folder}/{lock}"), "");
            }
            let pending = pending(&root.join(folder)).unwrap();
            assert_eq!(pending.manager, manager, "{folder}");
            let config = install_config(&pending.root, pending.manager);
            assert_eq!((config.command.as_str(), config.args.as_slice()), (manager, ["install".to_owned()].as_slice()));
            assert_eq!(config.cwd.unwrap().0, root.join(folder));
            assert_eq!(
                message(&pending, root),
                format!("Dependencies are not installed. Run '{manager} install' in '{folder}' to install them.")
            );
        }
    }

    #[test]
    fn a_state_is_offered_once_and_not_after_ignore() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "package.json", r#"{"dependencies": {"a": "1"}}"#);
        let pending = pending(dir.path()).unwrap();
        let manager = |configured| with_manager(vec![pending.clone()], configured)[0].manager;
        assert_eq!((manager("yarn"), manager("")), ("yarn", pending.manager));
        assert!(take_new(&pending));
        assert!(!take_new(&pending), "shown once per state");
        let other = Pending { state: "other".into(), ..pending.clone() };
        ignore(&other);
        assert!(!take_new(&other));
    }
}
