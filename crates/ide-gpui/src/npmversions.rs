//! Explain npm Versions: per dependency the range `package.json` declares, the version the lock file resolves and the
//! one in `node_modules`, and what to run when they disagree. Reads files only: nothing is installed or executed.
//! `npm ci` fixes an outdated install; a manifest the lock file does not satisfy needs `npm install`, which `npm ci`
//! refuses.

use crate::npminstall::{install_config, read_json};
use ide_run::RunConfig;
use semver::{Version, VersionReq};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Ok,
    /// The lock file satisfies the declared range; `node_modules` has another version or none.
    StaleInstall,
    /// The locked version does not satisfy the declared range, or the lock file has no entry.
    LockOutdated,
    Unknown(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The workspace member's folder relative to the install root; empty for the root package.
    pub member: String,
    pub name: String,
    pub declared: String,
    pub locked: Option<String>,
    pub installed: Option<String>,
    pub state: State,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub root: PathBuf,
    /// Workspace members read besides the root package.
    pub members: usize,
    /// Why the rows may be incomplete; no command is offered then.
    pub notice: Option<&'static str>,
    /// Mismatches first, then unknown, then matching ones.
    pub rows: Vec<Row>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// `npm install`: updates the lock file and `node_modules`.
    Install,
    /// `npm ci`: replaces `node_modules` with what the lock file lists.
    CleanInstall,
}

impl Command {
    pub fn config(self, root: &Path) -> RunConfig {
        let install = install_config(root, "npm");
        match self {
            Command::Install => install,
            Command::CleanInstall => RunConfig {
                id: format!("npm:ci:{}", root.display()),
                name: "npm ci".into(),
                args: vec!["ci".into()],
                ..install
            },
        }
    }
}

/// One comparator of an npm range as the semver crate reads it; empty when it matches any release.
/// The crate takes a bare `1.2.3` as `^1.2.3` where npm means exactly that, so it gets `=`; `.x` parts are dropped.
fn comparator(token: &str) -> Option<String> {
    let at = token.find(|c: char| !"<>=~^".contains(c)).unwrap_or(token.len());
    let (op, rest) = token.split_at(at);
    let mut rest = rest.strip_prefix(['v', 'V']).unwrap_or(rest);
    while let Some(shorter) = [".x", ".X", ".*"].iter().find_map(|s| rest.strip_suffix(s)) {
        rest = shorter;
    }
    if matches!(rest, "" | "x" | "X" | "*") {
        return Some(String::new());
    }
    if !rest.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some(format!("{}{rest}", if op.is_empty() { "=" } else { op }))
}

/// The alternatives (`||`) of an npm range, `None` among them for one that takes any version; `None` for what is not a version range (tags, aliases, URLs, `file:`).
fn requirement(range: &str) -> Option<Vec<Option<VersionReq>>> {
    range
        .split("||")
        .map(|set| {
            let set = set.trim();
            let mut parts = Vec::new();
            if let Some((from, to)) = set.split_once(" - ") {
                parts.push(comparator(&format!(">={}", from.trim()))?);
                parts.push(comparator(&format!("<={}", to.trim()))?);
            } else {
                let mut op = String::new();
                for token in set.split_whitespace() {
                    // `>= 1.2`: the operator stands apart from its version.
                    if token.chars().all(|c| "<>=~^".contains(c)) {
                        op.push_str(token);
                        continue;
                    }
                    parts.push(comparator(&format!("{op}{token}"))?);
                    op.clear();
                }
                if !op.is_empty() {
                    return None;
                }
            }
            parts.retain(|p| !p.is_empty());
            if parts.is_empty() {
                return Some(None);
            }
            VersionReq::parse(&parts.join(", ")).ok().map(Some)
        })
        .collect()
}

/// Whether `version` satisfies the npm `range`; `None` when either is not understood.
pub fn satisfies(range: &str, version: &str) -> Option<bool> {
    let alternatives = requirement(range)?;
    let version = Version::parse(version).ok()?;
    // `*`, `x` and the empty range take every version, prereleases too.
    Some(alternatives.iter().any(|r| r.as_ref().is_none_or(|r| r.matches(&version))))
}

enum Lock {
    Packages(Map<String, Value>),
    Unknown(&'static str),
}

fn read_lock(root: &Path) -> Lock {
    for name in ["npm-shrinkwrap.json", "package-lock.json"] {
        let path = root.join(name);
        if !path.is_file() {
            continue;
        }
        let Some(lock) = read_json(&path) else { return Lock::Unknown("The lock file cannot be read") };
        let version = lock["lockfileVersion"].as_u64();
        let packages = match lock {
            Value::Object(mut o) => o.remove("packages"),
            _ => None,
        };
        return match (version, packages) {
            (Some(2 | 3), Some(Value::Object(packages))) => Lock::Packages(packages),
            (Some(1), _) => Lock::Unknown("lockfileVersion 1 is not read"),
            _ => Lock::Unknown("The lock file format is not recognized"),
        };
    }
    for (file, reason) in [
        ("pnpm-lock.yaml", "pnpm-lock.yaml is not read"),
        ("yarn.lock", "yarn.lock is not read"),
        ("bun.lock", "bun.lock is not read"),
        ("bun.lockb", "bun.lockb is not read"),
    ] {
        if root.join(file).is_file() {
            return Lock::Unknown(reason);
        }
    }
    Lock::Unknown("There is no lock file")
}

/// `<dir>/node_modules/<name>` from the member's folder up to the root, nearest first, as Node looks packages up.
fn candidates(member: &str, name: &str) -> Vec<String> {
    let mut dirs = Vec::new();
    let mut dir = member;
    loop {
        dirs.push(dir);
        if dir.is_empty() {
            break;
        }
        dir = dir.rsplit_once('/').map_or("", |(parent, _)| parent);
    }
    dirs.iter()
        .map(|d| if d.is_empty() { format!("node_modules/{name}") } else { format!("{d}/node_modules/{name}") })
        .collect()
}

/// The lock file's entry for the package a member resolves: `None` without an entry, `Some(None)` without a version.
/// A `link` entry is a workspace package, whose version is its own entry's.
fn locked(packages: &Map<String, Value>, member: &str, name: &str) -> Option<Option<String>> {
    let entry = candidates(member, name).iter().find_map(|key| packages.get(key))?;
    let entry = if entry["link"].as_bool() == Some(true) {
        entry["resolved"].as_str().and_then(|target| packages.get(target))
    } else {
        Some(entry)
    };
    Some(entry.and_then(|e| e["version"].as_str()).map(str::to_owned))
}

fn installed(root: &Path, member: &str, name: &str) -> Option<String> {
    let package = candidates(member, name).iter().find_map(|key| read_json(&root.join(key).join("package.json")))?;
    package["version"].as_str().map(str::to_owned)
}

/// The packages the root's `overrides` replace the range of.
fn overridden(package: &Value) -> HashSet<String> {
    let keys = package["overrides"].as_object().into_iter().flat_map(|o| o.keys());
    keys.map(|k| k.rfind('@').filter(|&i| i > 0).map_or(k.as_str(), |i| &k[..i]).to_owned()).collect()
}

/// `name` or `@scope/name`: dependency names come from a file nobody vouches for and become paths.
fn valid_name(name: &str) -> bool {
    let parts: Vec<&str> = name.split('/').collect();
    let plain = |p: &str| !p.is_empty() && p != "." && p != ".." && !p.contains(['\\', ':']);
    match parts.as_slice() {
        [one] => plain(one) && !one.starts_with('@'),
        [scope, one] => scope.len() > 1 && scope.starts_with('@') && plain(scope) && plain(one),
        _ => false,
    }
}

/// Whether `expand_members` lists what npm does for a `workspaces` pattern.
fn faithful(pattern: &str) -> bool {
    let pattern = pattern.trim().trim_start_matches("./").trim_end_matches('/');
    let odd = ['*', '?', '[', '{', '!'];
    match pattern.strip_suffix("/*") {
        Some(base) => !base.contains(odd),
        None => !pattern.contains(odd),
    }
}

fn peers(package: &Value) -> BTreeMap<&str, &str> {
    let peers = package["peerDependencies"].as_object().into_iter().flatten();
    peers.map(|(name, range)| (name.as_str(), range.as_str().unwrap_or_default())).collect()
}

struct Dependency<'a> {
    member: &'a str,
    name: &'a str,
    range: &'a str,
    optional: bool,
    overridden: bool,
}

fn judge(d: &Dependency, lock: &Lock, installed: Option<&str>) -> (Option<String>, State) {
    let found = match lock {
        Lock::Packages(packages) if valid_name(d.name) => locked(packages, d.member, d.name),
        Lock::Packages(_) => None,
        Lock::Unknown(_) => None,
    };
    let version = found.clone().flatten();
    let state = if !valid_name(d.name) {
        State::Unknown("Not a package name")
    } else if matches!(lock, Lock::Packages(_)) && found.is_none() {
        State::LockOutdated
    } else if d.overridden {
        State::Unknown("Its range is replaced by overrides")
    } else if requirement(d.range).is_none() {
        State::Unknown("Not a version range")
    } else if let Lock::Unknown(reason) = lock {
        State::Unknown(reason)
    } else {
        match &found {
            None => State::Unknown("There is no lock file"),
            Some(None) => State::Unknown("The lock entry has no version"),
            Some(Some(v)) => match satisfies(d.range, v) {
                None => State::Unknown("The locked version is not semver"),
                Some(false) => State::LockOutdated,
                // Not installed on this platform.
                Some(true) if d.optional && installed.is_none() => State::Ok,
                Some(true) if installed == Some(v.as_str()) => State::Ok,
                Some(true) => State::StaleInstall,
            },
        }
    };
    (version, state)
}

/// The versions of the root package's and its workspace members' dependencies (not peer dependencies).
pub fn report(root: &Path) -> Report {
    let manager = ide_core::project_roots::package_manager(root);
    let lock = match manager {
        "npm" => read_lock(root),
        "pnpm" => Lock::Unknown("The project uses pnpm"),
        "yarn" => Lock::Unknown("The project uses yarn"),
        _ => Lock::Unknown("The project uses bun"),
    };
    let root_package = read_json(&root.join("package.json")).unwrap_or(Value::Null);
    let replaced = overridden(&root_package);
    let mut notice = None;
    let patterns = match &root_package["workspaces"] {
        Value::Array(list) => list.clone(),
        other => other["packages"].as_array().cloned().unwrap_or_default(),
    };
    if !patterns.iter().filter_map(Value::as_str).all(faithful) {
        notice = Some("The workspace patterns cannot be listed completely");
    }
    let mut packages = vec![(String::new(), root_package)];
    for dir in ide_core::project_roots::node_workspace_members(root) {
        let member = dir.strip_prefix(root).map(ide_core::ipc_path::to_ipc).unwrap_or_default();
        if let Some(package) = read_json(&dir.join("package.json")) {
            packages.push((member, package));
        }
    }
    if let Lock::Packages(map) = &lock {
        let known: HashSet<&str> = packages.iter().map(|(m, _)| m.as_str()).collect();
        let stray = |key: &String| {
            !key.is_empty()
                && !known.contains(key.as_str())
                && !key.split('/').any(|s| s == "node_modules")
                && root.join(key).join("package.json").is_file()
        };
        if map.keys().any(stray) {
            notice = Some("The lock file lists workspace packages that are not listed here");
        }
    }
    let mut rows = Vec::new();
    for (member, package) in &packages {
        if let Lock::Packages(map) = &lock {
            let outdated = |name: &str| Row {
                member: member.clone(),
                name: name.to_owned(),
                declared: String::new(),
                locked: None,
                installed: None,
                state: State::LockOutdated,
            };
            match map.get(member) {
                None if !member.is_empty() => rows.push(outdated(package["name"].as_str().unwrap_or(member))),
                Some(entry) if peers(package) != peers(entry) => rows.push(outdated("peerDependencies")),
                _ => {}
            }
        }
        let mut declared: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
        for (field, optional) in [("dependencies", false), ("devDependencies", false), ("optionalDependencies", true)] {
            for (name, range) in package[field].as_object().into_iter().flatten() {
                declared.insert(name, (range.as_str().unwrap_or_default(), optional));
            }
        }
        for (name, (range, optional)) in declared {
            let dependency = Dependency { member, name, range, optional, overridden: replaced.contains(name) };
            let installed = if valid_name(name) { installed(root, member, name) } else { None };
            let (locked, state) = judge(&dependency, &lock, installed.as_deref());
            rows.push(Row {
                member: member.clone(),
                name: name.to_owned(),
                declared: range.to_owned(),
                locked,
                installed,
                state,
            });
        }
    }
    let rank = |s: &State| match s {
        State::LockOutdated => 0,
        State::StaleInstall => 1,
        State::Unknown(_) => 2,
        State::Ok => 3,
    };
    rows.sort_by_cached_key(|r| (rank(&r.state), r.member.clone(), r.name.clone()));
    Report { root: root.to_path_buf(), members: packages.len() - 1, notice, rows }
}

/// What to run: an install when the lock file does not satisfy the manifest (`npm ci` would refuse), else a clean
/// install when only `node_modules` is behind. Unknown rows lead to nothing.
pub fn advice(report: &Report) -> Option<Command> {
    if report.notice.is_some() {
        return None;
    }
    let any = |state: State| report.rows.iter().any(|r| r.state == state);
    if any(State::LockOutdated) {
        Some(Command::Install)
    } else if any(State::StaleInstall) {
        Some(Command::CleanInstall)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use serde_json::json;

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn installed_package(root: &Path, dir: &str, version: &str) {
        write(root, &format!("{dir}/package.json"), &json!({ "version": version }).to_string());
    }

    fn lock(root: &Path, packages: Value) {
        write(root, "package-lock.json", &json!({ "lockfileVersion": 3, "packages": packages }).to_string());
    }

    fn row<'a>(report: &'a Report, member: &str, name: &str) -> &'a Row {
        report.rows.iter().find(|r| r.member == member && r.name == name).unwrap_or_else(|| panic!("{name}"))
    }

    fn typescript(range: &str, locked: &str, installed: Option<&str>) -> (tempfile::TempDir, Report) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", &json!({ "devDependencies": { "typescript": range } }).to_string());
        lock(root, json!({ "": {}, "node_modules/typescript": { "version": locked } }));
        if let Some(v) = installed {
            installed_package(root, "node_modules/typescript", v);
        }
        let report = report(root);
        (dir, report)
    }

    #[test]
    fn a_stale_install_gets_a_clean_install() {
        let (_dir, r) = typescript("^5.4.0", "5.4.5", Some("5.3.3"));
        let row = row(&r, "", "typescript");
        assert_eq!(
            (row.locked.as_deref(), row.installed.as_deref(), &row.state),
            (Some("5.4.5"), Some("5.3.3"), &State::StaleInstall)
        );
        assert_eq!(advice(&r), Some(Command::CleanInstall));
        let config = Command::CleanInstall.config(&r.root);
        assert_eq!((config.command.as_str(), config.args.as_slice()), ("npm", ["ci".to_owned()].as_slice()));
        assert_eq!(config.id, format!("npm:ci:{}", r.root.display()));
        assert_eq!(config.cwd.unwrap().0, r.root);
        let (_dir, r) = typescript("^5.4.0", "5.4.5", None);
        assert_eq!(row_state(&r), State::StaleInstall);
    }

    fn row_state(r: &Report) -> State {
        r.rows[0].state.clone()
    }

    #[test]
    fn a_matching_install_needs_nothing() {
        let (_dir, r) = typescript("^5.4.0", "5.4.5", Some("5.4.5"));
        assert_eq!((row_state(&r), advice(&r)), (State::Ok, None));
    }

    #[test]
    fn an_incompatible_range_needs_an_install_even_beside_a_stale_one() {
        let (_dir, r) = typescript("^5.5.0", "5.4.5", Some("5.3.3"));
        assert_eq!((row_state(&r), advice(&r)), (State::LockOutdated, Some(Command::Install)));
        let config = Command::Install.config(&r.root);
        assert_eq!(config.args, ["install".to_owned()]);

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", r#"{"dependencies": {"a": "^2", "b": "^1", "c": "^1"}}"#);
        lock(root, json!({ "node_modules/a": {"version": "1.0.0"}, "node_modules/b": {"version": "1.2.0"} }));
        installed_package(root, "node_modules/b", "1.1.0");
        let r = report(root);
        let states: Vec<_> = r.rows.iter().map(|x| (x.name.as_str(), x.state.clone())).collect();
        assert_eq!(
            states,
            [("a", State::LockOutdated), ("c", State::LockOutdated), ("b", State::StaleInstall)],
            "the lock has no entry for c"
        );
        assert_eq!(advice(&r), Some(Command::Install));
    }

    #[test]
    fn a_workspace_member_resolves_like_node_does() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "package.json",
            r#"{"workspaces": ["apps/*", "packages/*"], "devDependencies": {"typescript": "^5"}}"#,
        );
        write(
            root,
            "apps/web/package.json",
            r#"{"name": "web", "dependencies": {"typescript": "^4", "@acme/lib": "*"}}"#,
        );
        write(
            root,
            "packages/lib/package.json",
            r#"{"name": "@acme/lib", "version": "1.0.0", "devDependencies": {"typescript": "^5"}}"#,
        );
        lock(
            root,
            json!({
                "": {},
                "node_modules/typescript": {"version": "5.4.5"},
                "apps/web/node_modules/typescript": {"version": "4.9.5"},
                "node_modules/@acme/lib": {"resolved": "packages/lib", "link": true},
                "packages/lib": {"version": "1.0.0"},
                "apps/web": {"version": "1.0.0", "dependencies": {"typescript": "^4", "@acme/lib": "*"}},
            }),
        );
        installed_package(root, "node_modules/typescript", "5.4.5");
        installed_package(root, "apps/web/node_modules/typescript", "4.9.4");
        std::fs::create_dir_all(root.join("node_modules/@acme")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("packages/lib"), root.join("node_modules/@acme/lib")).unwrap();
        #[cfg(not(unix))]
        installed_package(root, "node_modules/@acme/lib", "1.0.0");
        let r = report(root);
        let web = row(&r, "apps/web", "typescript");
        assert_eq!(
            (web.locked.as_deref(), web.installed.as_deref(), &web.state),
            (Some("4.9.5"), Some("4.9.4"), &State::StaleInstall)
        );
        assert_eq!(row(&r, "packages/lib", "typescript").state, State::Ok, "the hoisted copy");
        assert_eq!(row(&r, "", "typescript").state, State::Ok);
        let lib = row(&r, "apps/web", "@acme/lib");
        assert_eq!(
            (lib.locked.as_deref(), lib.installed.as_deref(), &lib.state),
            (Some("1.0.0"), Some("1.0.0"), &State::Ok)
        );
        assert_eq!(advice(&r), Some(Command::CleanInstall));
    }

    #[test]
    fn scoped_names_are_looked_up_whole() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", r#"{"dependencies": {"@types/node": "^20"}}"#);
        lock(root, json!({ "node_modules/@types/node": {"version": "20.1.0"} }));
        installed_package(root, "node_modules/@types/node", "20.1.0");
        assert_eq!(row_state(&report(root)), State::Ok);
    }

    #[test]
    fn an_unreadable_lock_makes_rows_unknown_but_keeps_the_versions() {
        let cases: [(&str, &str, &str); 5] = [
            ("package-lock.json", r#"{"lockfileVersion": 1, "dependencies": {}}"#, "lockfileVersion 1 is not read"),
            ("package-lock.json", "{ nope", "The lock file cannot be read"),
            ("package-lock.json", r#"{"lockfileVersion": 4}"#, "The lock file format is not recognized"),
            ("pnpm-lock.yaml", "lockfileVersion: 9", "The project uses pnpm"),
            ("yarn.lock", "", "The project uses yarn"),
        ];
        for (file, text, reason) in cases {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            write(root, "package.json", r#"{"dependencies": {"a": "^1"}}"#);
            write(root, file, text);
            installed_package(root, "node_modules/a", "1.0.0");
            let r = report(root);
            let row = row(&r, "", "a");
            assert_eq!(row.state, State::Unknown(reason), "{file} {text}");
            assert_eq!(
                (row.locked.as_deref(), row.installed.as_deref(), row.declared.as_str()),
                (None, Some("1.0.0"), "^1")
            );
            assert_eq!(advice(&r), None);
        }
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "package.json", r#"{"dependencies": {"a": "^1"}}"#);
        assert_eq!(row_state(&report(dir.path())), State::Unknown("There is no lock file"));
    }

    #[test]
    fn what_cannot_be_compared_is_unknown_and_leads_to_no_command() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "package.json",
            r#"{"dependencies": {"tag": "latest", "alias": "npm:other@^1", "git": "github:a/b", "file": "file:../x", "ws": "workspace:*",
                "url": "https://example.com/a.tgz", "novers": "^1", "pinned": "^1"},
                "overrides": {"pinned": "1.0.0", "other@2": "2.0.0"}}"#,
        );
        lock(
            root,
            json!({
                "node_modules/novers": {},
                "node_modules/pinned": {"version": "2.0.0"},
                "node_modules/tag": {"version": "1.0.0"},
                "node_modules/alias": {"version": "1.0.0"},
                "node_modules/git": {"version": "1.0.0"},
                "node_modules/file": {"version": "1.0.0"},
                "node_modules/ws": {"version": "1.0.0"},
                "node_modules/url": {"version": "1.0.0"},
            }),
        );
        let r = report(root);
        assert!(r.rows.iter().all(|x| matches!(x.state, State::Unknown(_))), "{:?}", r.rows);
        assert_eq!(row(&r, "", "pinned").state, State::Unknown("Its range is replaced by overrides"));
        assert_eq!(row(&r, "", "novers").state, State::Unknown("The lock entry has no version"));
        assert_eq!(row(&r, "", "tag").state, State::Unknown("Not a version range"));
        assert_eq!(advice(&r), None);
    }

    #[test]
    fn a_missing_optional_dependency_is_fine_and_a_duplicate_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "package.json",
            r#"{"dependencies": {"fsevents": "^2", "a": "^1"}, "optionalDependencies": {"fsevents": "^2"}, "peerDependencies": {"react": "^18"}}"#,
        );
        lock(root, json!({ "node_modules/fsevents": {"version": "2.3.3"}, "node_modules/a": {"version": "1.0.0"} }));
        installed_package(root, "node_modules/a", "1.0.0");
        let r = report(root);
        assert_eq!(r.rows.len(), 2, "peer dependencies are left out: {:?}", r.rows);
        assert_eq!(row(&r, "", "fsevents").state, State::Ok);
        assert_eq!(advice(&r), None);
    }

    /// Every case where npm and the semver crate could differ.
    #[test]
    fn npm_ranges_are_read_as_npm_does() {
        let yes = [
            ("^1.2.3", "1.9.0"),
            ("^0.2.3", "0.2.9"),
            ("^0.0.3", "0.0.3"),
            ("~1.2", "1.2.9"),
            ("1.x", "1.9.9"),
            ("1.2", "1.2.7"),
            ("1", "1.8.0"),
            ("1.2.3", "1.2.3"),
            ("v1.2.3", "1.2.3"),
            (">=1.2 <2", "1.9.0"),
            (">= 1.2 < 2", "1.2.0"),
            (">1.2", "1.3.0"),
            ("<=1.2", "1.2.9"),
            ("1.2 - 2.3", "2.3.5"),
            ("1.2.3 - 2.3.4", "1.2.3"),
            ("^1 || ^2", "2.5.0"),
            ("*", "7.0.0"),
            ("", "7.0.0"),
            ("x", "7.0.0"),
            ("*", "7.0.0-beta"),
            ("", "1.0.0-rc.1"),
            ("5.4.0-beta", "5.4.0-beta"),
            ("^5.4.0-beta", "5.4.0-beta"),
            ("^5.4.0-beta", "5.4.0"),
        ];
        for (range, version) in yes {
            assert_eq!(satisfies(range, version), Some(true), "{range} {version}");
        }
        let no = [
            ("^1.2.3", "2.0.0"),
            ("^1.2.3", "1.2.2"),
            ("^0.2.3", "0.3.0"),
            ("^0.0.3", "0.0.4"),
            ("~1.2", "1.3.0"),
            ("1.x", "2.0.0"),
            ("1.2", "1.3.0"),
            ("1.2.3", "1.2.4"),
            (">=1.2 <2", "2.0.0"),
            (">1.2", "1.2.5"),
            ("<=1.2", "1.3.0"),
            ("1.2 - 2.3", "2.4.0"),
            ("^1 || ^2", "3.0.0"),
            ("^5.3.0", "5.4.0-beta"),
        ];
        for (range, version) in no {
            assert_eq!(satisfies(range, version), Some(false), "{range} {version}");
        }
        for range in
            ["latest", "next", "npm:a@1", "file:../a", "workspace:^1", "git+https://x/y.git", "^1 || beta", ">="]
        {
            assert_eq!(satisfies(range, "1.0.0"), None, "{range}");
        }
        assert_eq!(satisfies("^1", "not a version"), None);
    }
    #[test]
    fn a_member_the_lock_file_does_not_list_needs_an_install() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", r#"{"workspaces": ["packages/*"]}"#);
        write(root, "packages/lib/package.json", r#"{"name": "lib"}"#);
        lock(root, json!({ "": {} }));
        let r = report(root);
        assert_eq!(
            (r.rows.len(), r.rows[0].member.as_str(), &r.rows[0].state),
            (1, "packages/lib", &State::LockOutdated)
        );
        assert_eq!(advice(&r), Some(Command::Install));
    }

    #[test]
    fn a_member_list_that_cannot_be_trusted_gives_no_command() {
        for patterns in [r#"["packages/*", "!packages/x"]"#, r#"["packages/**"]"#, r#"["pkg-*/app"]"#] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            write(root, "package.json", &format!(r#"{{"workspaces": {patterns}, "dependencies": {{"a": "^2"}}}}"#));
            lock(root, json!({ "": {}, "node_modules/a": {"version": "1.0.0"} }));
            let r = report(root);
            assert_eq!(row(&r, "", "a").state, State::LockOutdated, "{patterns}");
            assert!(r.notice.is_some() && advice(&r).is_none(), "{patterns}");
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", r#"{"workspaces": ["packages/*"], "dependencies": {"a": "^2"}}"#);
        write(root, "packages/deep/inner/package.json", r#"{"name": "inner"}"#);
        lock(
            root,
            json!({ "": {}, "node_modules/a": {"version": "1.0.0"}, "packages/deep/inner": {"version": "1.0.0"} }),
        );
        let r = report(root);
        assert!(r.notice.is_some() && advice(&r).is_none(), "a package the lock lists that is not a member");
        assert_eq!(r.rows.len(), 1);
    }

    #[test]
    fn a_missing_lock_entry_beats_an_unsupported_range() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", r#"{"dependencies": {"new": "npm:other@^1", "old": "latest"}}"#);
        lock(root, json!({ "": {}, "node_modules/old": {"version": "1.0.0"} }));
        let r = report(root);
        assert_eq!(row(&r, "", "new").state, State::LockOutdated);
        assert_eq!(row(&r, "", "old").state, State::Unknown("Not a version range"));
        assert_eq!(advice(&r), Some(Command::Install));
    }

    #[test]
    fn peer_dependencies_are_compared_with_the_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", r#"{"peerDependencies": {"react": "^18"}}"#);
        lock(root, json!({ "": {} }));
        let r = report(root);
        assert_eq!((r.rows[0].name.as_str(), &r.rows[0].state), ("peerDependencies", &State::LockOutdated));
        assert_eq!(advice(&r), Some(Command::Install));
        lock(root, json!({ "": {"peerDependencies": {"react": "^18"}} }));
        assert!(report(root).rows.is_empty());
    }

    #[test]
    fn only_package_names_become_paths() {
        for ok in ["a", "a-b.c", "@scope/name"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "..", ".", "../x", "a/b", "@a", "@/x", "@a/b/c", "a\\b", "C:x", "@a/..", "a//b"] {
            assert!(!valid_name(bad), "{bad}");
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "package.json", r#"{"dependencies": {"../evil": "^1", "a/b": "^1"}}"#);
        write(root, "evil/package.json", r#"{"version": "1.0.0"}"#);
        lock(root, json!({ "": {}, "node_modules/../evil": {"version": "1.0.0"} }));
        let r = report(root);
        assert!(r.rows.iter().all(|x| x.state == State::Unknown("Not a package name") && x.installed.is_none()));
        assert_eq!(advice(&r), None);
    }
}
