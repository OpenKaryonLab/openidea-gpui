//! New Cargo Crate: a member crate made by `cargo new` inside an existing workspace. [`plan`] reads the workspace
//! manifest and says what would be created or why not; [`create`] runs the project's cargo and makes sure the workspace
//! lists the folder exactly once.

use ide_core::{IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use toml_edit::{Array, DocumentMut, Item, value};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CrateKind {
    Library,
    Binary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CrateField {
    Name,
    Location,
}

/// What the dialog showed: the manifest text the preview came from and whether it changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Previewed {
    pub manifest: String,
    pub changes: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CrateRequest {
    pub workspace: PathBuf,
    pub folder: PathBuf,
    pub name: String,
    pub kind: CrateKind,
    /// Package names `cargo metadata` lists, which include members the manifests do not name (path dependencies).
    pub taken: Vec<String>,
    /// Set by Create: the plan it was made from.
    pub previewed: Option<Previewed>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
pub struct CrateRejection {
    pub field: CrateField,
    pub message: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CratePlan {
    /// The crate's folder, with `..` and links resolved against the workspace folder.
    pub folder: PathBuf,
    /// The `members` entry for it: its path from the workspace folder.
    pub member: String,
    /// What `cargo new` writes.
    pub files: Vec<PathBuf>,
    /// The workspace `members` entry that already covers the folder (a glob such as `crates/*`).
    pub covered_by: Option<String>,
    /// The workspace manifest as read, for [`Previewed`].
    pub manifest_text: String,
    /// The changed lines of the workspace manifest in context (`+` marks the new ones); empty when it stays as it is.
    pub manifest_preview: Vec<String>,
    pub rejection: Option<CrateRejection>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CrateCreated {
    pub folder: PathBuf,
    /// `src/lib.rs` or `src/main.rs`.
    pub entry: PathBuf,
    /// What cargo said about the workspace configuration, if it was not happy with it.
    pub warning: Option<String>,
}

const KEYWORDS: [&str; 52] = [
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in",
    "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self", "Self", "static", "struct", "super",
    "trait", "true", "type", "unsafe", "use", "where", "while", "async", "await", "dyn", "abstract", "become", "box",
    "do", "final", "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "test",
];

/// Why `cargo new --name` would refuse `name`.
pub fn name_error(name: &str, kind: CrateKind) -> Option<String> {
    let mut chars = name.chars();
    let first = chars.next()?;
    if !(first.is_alphabetic() || first == '_') {
        return Some("A crate name starts with a letter or `_`".into());
    }
    if let Some(bad) = chars.find(|c| !(c.is_alphanumeric() || *c == '-' || *c == '_')) {
        return Some(format!("`{bad}` is not allowed in a crate name: use letters, digits, `-` and `_`"));
    }
    if kind == CrateKind::Binary && ["build", "deps", "examples", "incremental"].contains(&name) {
        return Some(format!("`{name}` conflicts with a folder cargo uses in `target`"));
    }
    KEYWORDS.contains(&name).then(|| format!("`{name}` is a Rust keyword or conflicts with the test library"))
}

/// Where the dialog starts: the folder of the first `dir/*` member when the workspace folder itself was clicked.
pub fn default_parent(workspace: &Path, clicked: &Path) -> PathBuf {
    let members = read_manifest(workspace).map(|doc| strings(doc.get("workspace").and_then(|w| w.get("members"))));
    let glob = members.into_iter().flatten().find_map(|m| {
        let dir = m.trim_start_matches("./").strip_suffix("/*")?.to_owned();
        (!dir.contains(['*', '?', '['])).then(|| workspace.join(dir))
    });
    glob.filter(|_| clicked == workspace).unwrap_or_else(|| clicked.to_path_buf())
}

/// The nearest folder from `dir` up to `project` whose `Cargo.toml` has a `[workspace]`.
pub fn workspace_root(project: &Path, dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .take_while(|d| d.starts_with(project))
        .find(|d| read_manifest(d).is_some_and(|m| m.contains_key("workspace")))
        .map(Path::to_path_buf)
}

fn read_manifest(dir: &Path) -> Option<DocumentMut> {
    std::fs::read_to_string(dir.join("Cargo.toml")).ok()?.parse().ok()
}

fn strings(item: Option<&Item>) -> Vec<String> {
    let list = item.and_then(Item::as_array).into_iter().flatten();
    list.filter_map(|v| v.as_str().map(str::to_owned)).collect()
}

/// `path` with links resolved as far as it exists and `..` applied to the rest, until nothing changes: a `..` after a
/// missing folder can lead back to a link.
pub fn resolve(path: &Path) -> PathBuf {
    let mut current = path.to_path_buf();
    for _ in 0..16 {
        let next = resolve_once(&current);
        if next == current {
            break;
        }
        current = next;
    }
    current
}

fn resolve_once(path: &Path) -> PathBuf {
    let Some(base) = path.ancestors().find(|a| dunce::canonicalize(a).is_ok()) else { return path.to_path_buf() };
    let mut out = dunce::canonicalize(base).unwrap_or_default();
    for part in path.strip_prefix(base).unwrap_or(path).components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

fn covering<'a>(patterns: &'a [String], rel: &str) -> Option<&'a String> {
    patterns.iter().find(|p| {
        let pattern = p.trim_start_matches("./").trim_end_matches('/');
        globset::GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .is_ok_and(|g| g.compile_matcher().is_match(rel))
    })
}

/// The folders a `members` list names, globs expanded one path part at a time (`**` counts as one level).
fn expand(base: &Path, pattern: &[&str], out: &mut Vec<PathBuf>) {
    let Some((first, rest)) = pattern.split_first() else { return out.push(base.to_path_buf()) };
    if !first.contains(['*', '?', '[']) {
        return expand(&base.join(first), rest, out);
    }
    let Ok(glob) = globset::Glob::new(first) else { return };
    let matcher = glob.compile_matcher();
    for entry in std::fs::read_dir(base).into_iter().flatten().flatten() {
        if entry.path().is_dir() && matcher.is_match(entry.file_name()) {
            expand(&entry.path(), rest, out);
        }
    }
}

/// The package names of the root and of the member folders that lie inside it (a member outside is not read).
fn package_names(root: &Path, doc: &DocumentMut, members: &[String]) -> Vec<String> {
    let mut dirs = vec![root.to_path_buf()];
    for member in members {
        let parts: Vec<&str> = member.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
        if !parts.contains(&"..") {
            expand(root, &parts, &mut dirs);
        }
    }
    let real_root = resolve(root);
    dirs.retain(|d| resolve(d).starts_with(&real_root));
    let own = doc.get("package").and_then(|p| p.get("name")).and_then(Item::as_str).map(str::to_owned);
    let others =
        dirs.iter().skip(1).filter_map(|d| read_manifest(d)?.get("package")?.get("name")?.as_str().map(str::to_owned));
    own.into_iter().chain(others).collect()
}

fn with_member(mut doc: DocumentMut, member: &str) -> Option<String> {
    let workspace = doc.get_mut("workspace")?.as_table_like_mut()?;
    match workspace.get_mut("members").and_then(Item::as_array_mut) {
        Some(list) => {
            let names: Vec<&str> = list.iter().filter_map(|v| v.as_str()).collect();
            // Cargo keeps a sorted list sorted.
            if names.len() == list.len() && names.is_sorted() {
                list.insert(names.partition_point(|n| *n < member), member);
            } else {
                list.push(member);
            }
        }
        None => {
            workspace.insert("members", value(Array::from_iter([member])));
        }
    }
    Some(doc.to_string())
}

fn changed_lines(old: &str, new: &str) -> Vec<String> {
    let (old, new): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..].iter().rev().zip(new[head..].iter().rev()).take_while(|(a, b)| a == b).count();
    let added = head..new.len() - tail;
    (head.saturating_sub(1)..(added.end + 1).min(new.len()))
        .map(|i| format!("{} {}", if added.contains(&i) { '+' } else { ' ' }, new[i]))
        .collect()
}

/// What creating the crate `name` at `folder` in the workspace at `root` would do, or why it is refused.
pub fn plan(request: &CrateRequest) -> CratePlan {
    let mut plan = CratePlan { folder: request.folder.clone(), ..Default::default() };
    plan.rejection = check(request, &mut plan).err();
    plan
}

fn crlf(text: &str) -> bool {
    text.contains("\r\n") && !text.replace("\r\n", "").contains('\n')
}

fn to_crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

fn check(request: &CrateRequest, plan: &mut CratePlan) -> Result<(), CrateRejection> {
    let CrateRequest { workspace: root, folder, name, kind, taken, .. } = request;
    let (root, folder, name, kind) = (root.as_path(), folder.as_path(), name.as_str(), *kind);
    let refuse = |field, message: String| CrateRejection { field, message };
    let (name_field, place) = (CrateField::Name, CrateField::Location);
    if name.is_empty() {
        return Err(refuse(name_field, "Enter a crate name".into()));
    }
    if let Some(message) = name_error(name, kind) {
        return Err(refuse(name_field, message));
    }
    let manifest = root.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest)
        .map_err(|e| refuse(place, format!("Cannot read {}: {e}", manifest.display())))?;
    let doc: DocumentMut =
        text.parse().map_err(|e| refuse(place, format!("Cannot read {}: {e}", manifest.display())))?;
    let Some(workspace) = doc.get("workspace") else {
        return Err(refuse(place, format!("{} has no [workspace]", manifest.display())));
    };
    plan.manifest_text = text.clone();
    let real_root = resolve(root);
    let real = resolve(folder);
    let rel = real.strip_prefix(&real_root).ok().filter(|r| !r.as_os_str().is_empty());
    let Some(rel) = rel.and_then(|r| r.to_str()).map(|r| r.replace('\\', "/")) else {
        return Err(refuse(place, "The crate must be in a folder inside the workspace".into()));
    };
    plan.folder = root.join(&rel);
    plan.member = rel.clone();
    if std::fs::symlink_metadata(folder).is_ok() || std::fs::symlink_metadata(&real).is_ok() {
        return Err(refuse(place, format!("{} already exists", folder.display())));
    }
    if rel.split('/').any(|part| part == "target") {
        return Err(refuse(place, "`target` holds build output, not crates".into()));
    }
    let nested = real
        .ancestors()
        .skip(1)
        .take_while(|a| *a != real_root)
        .find(|a| read_manifest(a).is_some_and(|m| m.contains_key("workspace")));
    if let Some(nested) = nested {
        return Err(refuse(place, format!("{} is a workspace of its own", nested.display())));
    }
    let exclude = strings(workspace.get("exclude"));
    let mut prefix = String::new();
    for part in rel.split('/') {
        prefix = if prefix.is_empty() { part.to_owned() } else { format!("{prefix}/{part}") };
        if let Some(pattern) = exclude.iter().find(|e| e.trim_start_matches("./").trim_end_matches('/') == prefix) {
            return Err(refuse(place, format!("`{pattern}` is excluded from the workspace")));
        }
    }
    let members = strings(workspace.get("members"));
    let mut prefix = String::new();
    let parents = rel.rsplit_once('/').map_or("", |(parents, _)| parents);
    for part in parents.split('/').filter(|p| !p.is_empty()) {
        prefix = if prefix.is_empty() { part.to_owned() } else { format!("{prefix}/{part}") };
        if let Some(pattern) = covering(&members, &prefix)
            && !root.join(&prefix).join("Cargo.toml").is_file()
        {
            return Err(refuse(place, format!("{prefix} would match `{pattern}` and has no Cargo.toml")));
        }
    }
    let src = format!("{rel}/src");
    if let Some(pattern) = covering(&members, &src) {
        return Err(refuse(place, format!("{src} would match `{pattern}` and has no Cargo.toml")));
    }
    if package_names(root, &doc, &members).iter().chain(taken).any(|n| n == name) {
        return Err(refuse(name_field, format!("The workspace already has a package named {name}")));
    }
    let source = if kind == CrateKind::Library { "lib.rs" } else { "main.rs" };
    plan.files = vec![plan.folder.join("Cargo.toml"), plan.folder.join("src").join(source)];
    match covering(&members, &rel) {
        Some(pattern) => plan.covered_by = Some(pattern.clone()),
        None => {
            let mut new = with_member(doc, &rel).ok_or_else(|| refuse(place, "`workspace` is not a table".into()))?;
            if crlf(&text) {
                new = to_crlf(&new);
            }
            plan.manifest_preview = changed_lines(&text, &new);
        }
    }
    Ok(())
}

fn message_of(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let from = text.lines().position(|l| l.starts_with("error: ")).unwrap_or(0);
    let kept = text.lines().skip(from).collect::<Vec<_>>().join("\n");
    kept.trim().strip_prefix("error: ").unwrap_or(kept.trim()).to_owned()
}

fn warning_of(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().skip_while(|l| !l.contains("invalid workspace configuration")).collect();
    let kept: Vec<&str> = lines.into_iter().take_while(|l| !l.starts_with("note:")).collect();
    (!kept.is_empty()).then(|| kept.join("\n").trim().to_owned())
}

/// Runs `cargo new` for the crate [`plan`] describes and lists the folder in the workspace's `members` unless it
/// already does. Nothing is deleted: when it fails the message says what cargo said and what exists now.
pub fn create(cargo: &Path, request: &CrateRequest) -> IdeResult<CrateCreated> {
    let CratePlan { folder, member, mut files, covered_by, rejection, manifest_text, manifest_preview, .. } =
        plan(request);
    if let Some(rejection) = rejection {
        return Err(IdeError::invalid(rejection.message));
    }
    let changes = !manifest_preview.is_empty();
    if request.previewed.as_ref().is_some_and(|p| p.manifest != manifest_text || p.changes != changes) {
        return Err(IdeError::invalid("The workspace manifest changed, check the preview again"));
    }
    let root = &request.workspace;
    let manifest = root.join("Cargo.toml");
    let mut cmd = Command::new(cargo);
    cmd.args(["new", "--vcs", "none", if request.kind == CrateKind::Library { "--lib" } else { "--bin" }, "--name"])
        .arg(&request.name)
        .arg(&folder)
        .current_dir(root)
        .env("CARGO_NET_OFFLINE", "true");
    cmd.env("PATH", crate::exec::search_path_for(&cmd));
    let out = ide_core::process::prepare(&mut cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| IdeError::unavailable(format!("cannot run {}: {e}", cargo.display())))?;
    let mut left = Vec::new();
    if std::fs::symlink_metadata(&folder).is_ok() {
        left.push(format!("{} was created", folder.display()));
    }
    if std::fs::read(&manifest).ok().as_deref() != Some(manifest_text.as_bytes()) {
        left.push(format!("{} was changed", manifest.display()));
    }
    let summary = |left: &[String]| if left.is_empty() { "Nothing was created.".to_owned() } else { left.join("\n") };
    if !out.status.success() {
        return Err(IdeError::invalid(format!("{}\n{}", message_of(&out.stderr), summary(&left))));
    }
    if covered_by.is_some() {
        restore_previewed(&manifest, &manifest_text, &member)
            .map_err(|e| IdeError::invalid(format!("{e}\n{}", summary(&left))))?;
    }
    add_member(&manifest, &member, crlf(&manifest_text))
        .map_err(|e| IdeError::invalid(format!("{e}\n{}", summary(&left))))?;
    Ok(CrateCreated { entry: files.pop().unwrap_or_default(), folder, warning: warning_of(&out.stderr) })
}

/// Lists `member` in the manifest's `members` unless an entry covers it, and keeps CRLF line ends a CRLF manifest
/// had, if the file is as it was read.
fn add_member(manifest: &Path, member: &str, was_crlf: bool) -> Result<(), String> {
    let shown = manifest.display();
    let text = std::fs::read_to_string(manifest).map_err(|e| format!("Cannot read {shown}: {e}"))?;
    let doc: DocumentMut = text.parse().map_err(|e| format!("Cannot read {shown}: {e}"))?;
    let hint = format!("Add \"{member}\" to workspace.members in {shown} yourself.");
    let mut new = if covering(&strings(doc.get("workspace").and_then(|w| w.get("members"))), member).is_some() {
        text.clone()
    } else {
        with_member(doc, member).ok_or_else(|| format!("`workspace` in {shown} is not a table"))?
    };
    if was_crlf {
        new = to_crlf(&new);
    }
    if new == text {
        return Ok(());
    }
    replace_manifest(manifest, &text, &new, &hint)
}

/// A glob like `./crates/*` covers the folder, but `cargo new` does not see it that way and lists the folder too: put
/// the previewed text back when the text now is exactly the previewed one with that entry listed.
fn restore_previewed(manifest: &Path, previewed: &str, member: &str) -> Result<(), String> {
    let Ok(now) = std::fs::read_to_string(manifest) else { return Ok(()) };
    let Some(listed) = previewed.parse().ok().and_then(|doc| with_member(doc, member)) else { return Ok(()) };
    // cargo can leave a CRLF manifest with mixed line ends.
    if now.replace("\r\n", "\n") != listed.replace("\r\n", "\n") {
        return Ok(());
    }
    let hint = format!("Remove \"{member}\" from workspace.members in {} yourself.", manifest.display());
    replace_manifest(manifest, &now, previewed, &hint)
}

fn replace_manifest(manifest: &Path, was: &str, new: &str, hint: &str) -> Result<(), String> {
    let shown = manifest.display();
    if std::fs::read_to_string(manifest).ok().as_deref() != Some(was) {
        return Err(format!("{shown} changed meanwhile and was left alone. {hint}"));
    }
    write_atomic(manifest, new).map_err(|e| format!("Cannot write {shown}: {e}. {hint}"))
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    let path = dunce::canonicalize(path)?;
    let path = path.as_path();
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    file.write_all(text.as_bytes())?;
    file.as_file().set_permissions(std::fs::metadata(path)?.permissions())?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::process::Command;

    const LIB: CrateKind = CrateKind::Library;

    fn workspace(manifest: &str, members: &[(&str, &str)]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("Cargo.toml"), manifest).unwrap();
        for (path, name) in members {
            let member = dir.path().join(path);
            fs::create_dir_all(member.join("src")).unwrap();
            let package = format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n");
            fs::write(member.join("Cargo.toml"), package).unwrap();
            fs::write(member.join("src/lib.rs"), "").unwrap();
        }
        dir
    }

    fn rejected(root: &Path, folder: &str, name: &str) -> String {
        let plan = plan_of(root, &root.join(folder), name, LIB);
        plan.rejection.unwrap_or_else(|| panic!("{folder} {name} was not refused")).message
    }

    fn request(root: &Path, folder: &Path, name: &str, kind: CrateKind) -> CrateRequest {
        CrateRequest {
            workspace: root.to_path_buf(),
            folder: folder.to_path_buf(),
            name: name.into(),
            kind,
            taken: Vec::new(),
            previewed: None,
        }
    }

    fn plan_of(root: &Path, folder: &Path, name: &str, kind: CrateKind) -> CratePlan {
        plan(&request(root, folder, name, kind))
    }

    fn create_of(cargo: &Path, root: &Path, folder: &Path, name: &str, kind: CrateKind) -> IdeResult<CrateCreated> {
        create(cargo, &request(root, folder, name, kind))
    }

    fn manifest(root: &Path) -> String {
        fs::read_to_string(root.join("Cargo.toml")).unwrap()
    }

    fn cargo() -> Option<PathBuf> {
        crate::exec::which("cargo")
    }

    /// A `cargo` that makes the folder it is given (the last argument) like `cargo new`, then runs `after`.
    #[cfg(unix)]
    fn fake_cargo(dir: &Path, after: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("fake-cargo");
        let script = format!("#!/bin/sh\nfor a; do last=\"$a\"; done\nmkdir -p \"$last/src\"\n{after}\n");
        fs::write(&path, script).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// A `cargo` that makes the folder it is given and leaves `manifest` as the workspace's Cargo.toml.
    fn rewriting_cargo(dir: &Path, manifest: &str) -> PathBuf {
        fs::write(dir.join("rewritten.toml"), manifest).unwrap();
        #[cfg(unix)]
        return fake_cargo(dir, "cp rewritten.toml Cargo.toml");
        #[cfg(windows)]
        {
            let path = dir.join("fake-cargo.cmd");
            let script = "@echo off\r\n:next\r\nif not \"%~2\"==\"\" (\r\nshift\r\ngoto next\r\n)\r\n\
                mkdir \"%~1\\src\"\r\ncopy /y rewritten.toml Cargo.toml >nul\r\n";
            fs::write(&path, script).unwrap();
            path
        }
    }

    #[test]
    fn names_follow_what_cargo_new_refuses() {
        for bad in ["1x", "-x", "a b", "a.b", "fn", "self", "test", "crate"] {
            assert!(name_error(bad, LIB).is_some(), "{bad}");
        }
        for good in ["foo", "foo-bar", "_x", "Foo", "core", "gen", "x2"] {
            assert_eq!(name_error(good, LIB), None, "{good}");
        }
        for name in ["build", "deps", "examples", "incremental"] {
            assert!(name_error(name, CrateKind::Binary).is_some(), "{name}");
            assert_eq!(name_error(name, LIB), None, "{name}");
        }
    }

    #[test]
    fn a_glob_member_covers_the_folder_and_the_manifest_stays() {
        let dir = workspace("[workspace]\nmembers = [\"crates/*\"]\n", &[("crates/a", "a"), ("crates/x", "x")]);
        let plan = plan_of(dir.path(), &dir.path().join("crates/b"), "b", LIB);
        assert_eq!(plan.rejection, None);
        assert_eq!(plan.covered_by.as_deref(), Some("crates/*"));
        assert!(plan.manifest_preview.is_empty());
        assert_eq!(plan.files[1], dir.path().join("crates/b/src/lib.rs"));
        let deep = plan_of(dir.path(), &dir.path().join("crates/x/b"), "b", LIB);
        assert_eq!(deep.rejection, None);
        assert_eq!(deep.covered_by, None, "`*` stops at a slash");
        assert_eq!(deep.manifest_preview.len(), 2, "{:?}", deep.manifest_preview);
        let Some(cargo) = cargo() else { return };
        let before = manifest(dir.path());
        let made = create_of(&cargo, dir.path(), &dir.path().join("crates/b"), "b", LIB).unwrap();
        assert_eq!(made.entry, dir.path().join("crates/b/src/lib.rs"));
        assert!(made.entry.is_file());
        assert_eq!(manifest(dir.path()), before);
    }

    #[test]
    fn a_glob_spelled_differently_leaves_the_manifest_as_previewed() {
        let Some(cargo) = cargo() else { return };
        let comments = "# top\n[workspace]\nmembers = [\n    \"./crates/*\", # keep\n    # tail\n]\nresolver = \"2\"\n";
        for text in [
            "[workspace]\nmembers = [\"./crates/*\"]\n",
            "[workspace]\nmembers = [\"crates/*/\"]\n",
            comments,
            &comments.replace('\n', "\r\n"),
        ] {
            let dir = workspace(text, &[("crates/a", "a")]);
            let mut req = request(dir.path(), &dir.path().join("crates/b"), "b", LIB);
            let shown = plan(&req);
            assert!(shown.covered_by.is_some(), "{text}");
            req.previewed = Some(Previewed { manifest: shown.manifest_text, changes: false });
            create(&cargo, &req).unwrap();
            assert_eq!(manifest(dir.path()), text);
            assert!(dir.path().join("crates/b/src/lib.rs").is_file());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_manifest_edited_while_cargo_ran_is_left_alone() {
        let text = "[workspace]\nmembers = [\n    \"./crates/*\", # keep\n]\n";
        let dir = workspace(text, &[("crates/a", "a")]);
        let edited = with_member(text.parse().unwrap(), "crates/b").unwrap().replace("# keep", "# edit");
        fs::write(dir.path().join("edited.toml"), &edited).unwrap();
        let fake = fake_cargo(dir.path(), "cp edited.toml Cargo.toml");
        create_of(&fake, dir.path(), &dir.path().join("crates/b"), "b", LIB).unwrap();
        assert_eq!(manifest(dir.path()), edited);
        let silent = fake_cargo(dir.path(), "");
        fs::write(dir.path().join("Cargo.toml"), text).unwrap();
        let ino = std::os::unix::fs::MetadataExt::ino(&fs::metadata(dir.path().join("Cargo.toml")).unwrap());
        create_of(&silent, dir.path(), &dir.path().join("crates/c"), "c", LIB).unwrap();
        let now = fs::metadata(dir.path().join("Cargo.toml")).unwrap();
        assert_eq!(std::os::unix::fs::MetadataExt::ino(&now), ino, "nothing was written");
    }

    #[test]
    fn a_crate_whose_src_would_be_a_member_is_refused() {
        let dir = workspace("[workspace]\nmembers = [\"crates/*/*\"]\n", &[("crates/net/http", "http")]);
        let root = dir.path();
        assert_eq!(
            rejected(root, "crates/foo", "foo"),
            "crates/foo/src would match `crates/*/*` and has no Cargo.toml"
        );
        let deep = workspace("[workspace]\nmembers = [\"crates/**\"]\n", &[]);
        assert!(rejected(deep.path(), "crates/foo", "foo").contains("crates/foo/src would match `crates/**`"));
        let Some(cargo) = cargo() else { return };
        let made = workspace("[workspace]\nmembers = [\"crates/*/*\"]\n", &[("crates/net/http", "http")]);
        let new = Command::new(&cargo)
            .args(["new", "--vcs", "none", "--lib", "--name", "foo", "crates/foo"])
            .current_dir(made.path())
            .output()
            .unwrap();
        assert!(new.status.success());
        let meta = Command::new(&cargo)
            .args(["metadata", "--no-deps", "--offline"])
            .current_dir(made.path())
            .output()
            .unwrap();
        assert!(!meta.status.success(), "the layout the refusal is for really breaks cargo");
        assert!(String::from_utf8_lossy(&meta.stderr).replace('\\', "/").contains("crates/foo/src"));
    }

    #[test]
    fn a_covering_glob_with_other_changes_is_left_alone() {
        let text = "[workspace]\nmembers = [\"./crates/*\"]\n";
        let dir = workspace(text, &[("crates/a", "a")]);
        let rewritten = "[workspace]\nmembers = [\"./crates/*\", \"crates/b\"]\nresolver = \"2\"\n";
        let fake = rewriting_cargo(dir.path(), rewritten);
        create_of(&fake, dir.path(), &dir.path().join("crates/b"), "b", LIB).unwrap();
        assert!(manifest(dir.path()).contains("resolver"), "{}", manifest(dir.path()));
    }

    #[test]
    fn a_crate_below_a_glob_member_without_a_manifest_is_refused() {
        let dir = workspace("[workspace]\nmembers = [\"crates/*\", \"w/**\"]\n", &[("crates/a", "a")]);
        let root = dir.path();
        let net = "crates/net would match `crates/*` and has no Cargo.toml";
        assert_eq!(rejected(root, "crates/net/http", "http"), net);
        fs::create_dir_all(root.join("crates/net")).unwrap();
        assert_eq!(rejected(root, "crates/net/http", "http"), net, "a broken workspace stays refused");
        assert!(rejected(root, "w/a/b/k", "k").starts_with("w/a would match `w/**`"));
        assert_eq!(plan_of(root, &root.join("crates/a/sub/k"), "k", LIB).rejection, None);
    }

    #[test]
    fn an_explicit_list_gains_one_entry_and_keeps_its_comments() {
        let text = "# top\n[workspace]\nmembers = [\n    \"a\", # keep\n]\nresolver = \"2\"\n";
        let dir = workspace(text, &[("a", "a")]);
        let plan = plan_of(dir.path(), &dir.path().join("b"), "b", CrateKind::Binary);
        assert_eq!(plan.rejection, None);
        assert!(plan.manifest_preview.iter().any(|l| l.starts_with("+ ") && l.contains("\"b\"")));
        assert_eq!(plan.files[1], dir.path().join("b/src/main.rs"));
        if let Some(cargo) = cargo() {
            create_of(&cargo, dir.path(), &dir.path().join("b"), "b", CrateKind::Binary).unwrap();
            let now = manifest(dir.path());
            assert_eq!(now.matches("\"b\"").count(), 1, "{now}");
            assert!(now.starts_with("# top\n") && now.contains("# keep"), "{now}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_cargo_that_does_not_add_the_member_gets_exactly_one_entry() {
        let dir = workspace("[workspace]\nmembers = [\"a\"]\n# end\n", &[("a", "a")]);
        let fake = fake_cargo(dir.path(), "");
        create_of(&fake, dir.path(), &dir.path().join("b"), "b", LIB).unwrap();
        assert_eq!(manifest(dir.path()), "[workspace]\nmembers = [\"a\", \"b\"]\n# end\n");
        let again = dir.path().join("fake-again");
        fs::write(&again, "#!/bin/sh\nfor a; do last=\"$a\"; done\nmkdir -p \"$last/src\"\nsed -i.bak 's/\"a\"/\"a\", \"c\"/' Cargo.toml\n")
            .unwrap();
        fs::set_permissions(&again, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        create_of(&again, dir.path(), &dir.path().join("c"), "c", LIB).unwrap();
        assert_eq!(manifest(dir.path()).matches("\"c\"").count(), 1, "cargo added it, so we do not");
    }

    #[test]
    fn a_member_list_without_members_gets_one() {
        let dir = workspace("[workspace]\nresolver = \"2\"\n", &[]);
        let plan = plan_of(dir.path(), &dir.path().join("z"), "z", LIB);
        assert_eq!(plan.rejection, None);
        assert_eq!(plan.manifest_preview, ["  resolver = \"2\"", "+ members = [\"z\"]"]);
    }

    #[test]
    fn rejections_say_which_field_and_why() {
        let text = "[workspace]\nmembers = [\"a\", \"nested/*\"]\nexclude = [\"skip\"]\n";
        let dir = workspace(text, &[("a", "a")]);
        let root = dir.path();
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::write(root.join("file"), "x").unwrap();
        fs::create_dir_all(root.join("inner")).unwrap();
        fs::write(root.join("inner/Cargo.toml"), "[workspace]\n").unwrap();
        assert!(rejected(root, "x", "1x").contains("starts with"));
        assert!(rejected(root, "x", "fn").contains("keyword"));
        assert!(rejected(root, "empty", "empty").contains("already exists"), "an empty folder counts");
        assert!(rejected(root, "file", "file").contains("already exists"));
        assert!(rejected(root, "a2", "a").contains("package named a"));
        assert!(rejected(root, "skip/k", "k").contains("excluded"));
        assert!(rejected(root, "../out", "out").contains("inside the workspace"));
        assert!(rejected(root, "a/../../out", "out").contains("inside the workspace"));
        assert!(rejected(root, "inner/k", "k").contains("workspace of its own"));
        assert!(rejected(root, "target/k", "k").contains("target"));
        let fields = |name: &str, folder: &str| plan_of(root, &root.join(folder), name, LIB).rejection.map(|r| r.field);
        assert_eq!(fields("a", "a2"), Some(CrateField::Name));
        assert_eq!(fields("k", "skip/k"), Some(CrateField::Location));
        let single = workspace("[package]\nname = \"p\"\nversion = \"0.1.0\"\n", &[]);
        assert!(rejected(single.path(), "k", "k").contains("no [workspace]"));
        assert!(rejected(root, "nested/n/k", "k").starts_with("nested/n would match `nested/*`"));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_workspace_does_not_pass() {
        let outside = tempfile::tempdir().unwrap();
        let dir = workspace("[workspace]\nmembers = []\n", &[]);
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        assert!(rejected(dir.path(), "link/k", "k").contains("inside the workspace"));
        assert!(rejected(dir.path(), "missing/../link/k", "k").contains("inside the workspace"));
    }

    #[cfg(unix)]
    #[test]
    fn a_failing_cargo_reports_what_exists_and_nothing_is_deleted() {
        let dir = workspace("[workspace]\nmembers = [\"a\"]\n", &[("a", "a")]);
        let silent = fake_cargo(dir.path(), "echo 'error: no such luck' >&2\nexit 101");
        let e = create_of(&silent, dir.path(), &dir.path().join("b"), "b", LIB).unwrap_err();
        assert!(e.message.contains("no such luck") && e.message.contains("b was created"), "{}", e.message);
        assert!(!e.message.contains("was changed"), "{}", e.message);
        assert!(dir.path().join("b/src").is_dir(), "what it made stays");
        let loud = fake_cargo(dir.path(), "echo 'members = []' >> Cargo.toml\necho 'error: half done' >&2\nexit 101");
        let e = create_of(&loud, dir.path(), &dir.path().join("c"), "c", LIB).unwrap_err();
        assert!(e.message.contains("half done") && e.message.contains("Cargo.toml was changed"), "{}", e.message);
        let missing = dir.path().join("no-such-cargo");
        let e = create_of(&missing, dir.path(), &dir.path().join("d"), "d", LIB).unwrap_err();
        assert!(!dir.path().join("d").exists(), "{}", e.message);
    }

    #[test]
    fn an_existing_crate_is_never_overwritten() {
        let dir = workspace("[workspace]\nmembers = [\"a\"]\n", &[("a", "a")]);
        let before = fs::read(dir.path().join("a/Cargo.toml")).unwrap();
        let fake = dir.path().join("never-runs");
        let e = create_of(&fake, dir.path(), &dir.path().join("a"), "other", LIB).unwrap_err();
        assert!(e.message.contains("already exists"), "{}", e.message);
        assert_eq!(fs::read(dir.path().join("a/Cargo.toml")).unwrap(), before);
    }

    #[test]
    fn the_workspace_is_the_nearest_manifest_with_a_workspace_table() {
        let dir = workspace("[workspace]\nmembers = [\"crates/*\"]\n", &[("crates/a", "a")]);
        let root = dir.path();
        assert_eq!(workspace_root(root, &root.join("crates/a/src")), Some(root.to_path_buf()));
        let single = workspace("[package]\nname = \"p\"\nversion = \"0.1.0\"\n", &[]);
        assert_eq!(workspace_root(single.path(), single.path()), None);
        assert_eq!(default_parent(root, root), root.join("crates"));
        assert_eq!(default_parent(root, &root.join("crates/a")), root.join("crates/a"));
    }

    #[test]
    fn the_added_entry_is_where_and_how_cargo_puts_it() {
        let Some(cargo) = cargo() else { return };
        let cases = [
            "[workspace]\nmembers = [\"a\", \"e\"]\n",
            "[workspace]\nmembers = [\"c\", \"e\"]\n",
            "[workspace]\nmembers = [\"e\", \"a\"]\n",
            "[workspace]\nmembers = []\n",
            "[workspace]\nmembers = [\n  \"a\",\n  \"e\",\n]\n",
            "[workspace]\nmembers = [\n  \"a\",\n  \"e\"\n]\n",
            "[workspace]\nmembers = [\n  \"a\", # one\n  # two\n  \"e\", # three\n]\n",
            "[workspace]\nresolver = \"2\"\n",
            "[workspace]\n[workspace.package]\nversion = \"1.0.0\"\n",
        ];
        for text in cases {
            let dir = workspace(text, &[]);
            let root = dir.path();
            let plan = plan_of(root, &root.join("d"), "d", LIB);
            let status = Command::new(&cargo)
                .args(["new", "--vcs", "none", "--lib", "--name", "d"])
                .arg(root.join("d"))
                .current_dir(root)
                .output()
                .unwrap()
                .status;
            assert!(status.success());
            let written = manifest(root);
            assert_eq!(plan.manifest_preview, changed_lines(text, &written), "{text}");
            assert_eq!(with_member(text.parse().unwrap(), "d").unwrap(), written, "{text}");
        }
    }

    #[test]
    fn a_crlf_manifest_keeps_its_line_ends() {
        let crlf_text = "[workspace]\r\nmembers = [\"a\"]\r\nresolver = \"2\"\r\n";
        let dir = workspace(crlf_text, &[("a", "a")]);
        let plan = plan_of(dir.path(), &dir.path().join("b"), "b", LIB);
        assert!(plan.manifest_preview.iter().all(|l| !l.contains('\r')), "{:?}", plan.manifest_preview);
        if let Some(cargo) = cargo() {
            create_of(&cargo, dir.path(), &dir.path().join("b"), "b", LIB).unwrap();
            assert!(crlf(&manifest(dir.path())), "{:?}", manifest(dir.path()));
        }
        #[cfg(unix)]
        {
            let dir = workspace(crlf_text, &[("a", "a")]);
            let fake = fake_cargo(dir.path(), "printf '# note\\n' >> Cargo.toml");
            create_of(&fake, dir.path(), &dir.path().join("c"), "c", LIB).unwrap();
            let now = manifest(dir.path());
            assert!(crlf(&now) && now.contains("# note") && now.contains("\"c\""), "{now:?}");
        }
    }

    #[test]
    fn create_refuses_a_manifest_that_is_not_the_one_previewed() {
        let dir = workspace("[workspace]\nmembers = [\"a\"]\n", &[("a", "a")]);
        let mut req = request(dir.path(), &dir.path().join("b"), "b", LIB);
        let shown = plan(&req);
        req.previewed = Some(Previewed { manifest: shown.manifest_text.clone(), changes: true });
        fs::write(dir.path().join("Cargo.toml"), "[workspace]\nmembers = [\"a\", \"z\"]\n").unwrap();
        let e = create(&dir.path().join("never-runs"), &req).unwrap_err();
        assert!(e.message.contains("check the preview again"), "{}", e.message);
        assert!(!dir.path().join("b").exists());
        req.previewed = Some(Previewed { manifest: manifest(dir.path()), changes: false });
        let e = create(&dir.path().join("never-runs"), &req).unwrap_err();
        assert!(e.message.contains("check the preview again"), "a change that no longer matches is refused too");
    }

    #[test]
    fn names_from_cargo_metadata_and_members_outside_the_workspace() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().join("ws");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[workspace]\nmembers = [\"../*/*\", \"../other/pkg\"]\nexclude = [\"sk*\"]\n",
        )
        .unwrap();
        let outside = base.path().join("other/pkg");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("Cargo.toml"), "[package]\nname = \"far\"\nversion = \"0.1.0\"\n").unwrap();
        assert_eq!(plan_of(&root, &root.join("far"), "far", LIB).rejection, None, "nothing outside is read");
        let mut req = request(&root, &root.join("dep"), "dep", LIB);
        req.taken = vec!["dep".into()];
        let rejection = plan(&req).rejection.unwrap();
        assert_eq!((rejection.field, rejection.message.contains("package named dep")), (CrateField::Name, true));
        let globbed = plan_of(&root, &root.join("skip/k"), "k", LIB);
        assert_eq!(globbed.rejection, None, "`exclude` is paths, not globs");
    }

    #[test]
    fn cargo_new_failures_keep_their_reason() {
        let stderr = b"    Creating library `b` package\nwarning: x\nerror: failed to create package `b`\n\nCaused by:\n  no space left\n";
        assert_eq!(message_of(stderr), "failed to create package `b`\n\nCaused by:\n  no space left");
        assert_eq!(message_of(b" plain \n"), "plain");
    }

    #[cfg(unix)]
    #[test]
    fn writing_the_manifest_keeps_a_link() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("real.toml"), "a").unwrap();
        std::os::unix::fs::symlink("real.toml", dir.path().join("Cargo.toml")).unwrap();
        write_atomic(&dir.path().join("Cargo.toml"), "b").unwrap();
        assert!(fs::symlink_metadata(dir.path().join("Cargo.toml")).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(dir.path().join("real.toml")).unwrap(), "b");
    }

    #[test]
    fn the_workspace_warning_of_cargo_is_kept() {
        let stderr = b"    Creating library `b` package\nwarning: compiling this new package may not work due to invalid workspace configuration\n\nfailed to load manifest for workspace member `/w/a`\nnote: see more\n";
        let warning = warning_of(stderr).unwrap();
        assert!(warning.starts_with("warning: compiling") && warning.ends_with("`/w/a`"), "{warning}");
        assert_eq!(warning_of(b"    Creating library `b` package\n"), None);
    }
}
