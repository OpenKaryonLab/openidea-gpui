//! Run Anything (`features/run-anything`, double Ctrl): the command lines run before, newest first, then the run
//! configurations of the project. A typed line that matches nothing runs through the shell in a Run tab.

use crate::chooser::Item;
use gpui_kit::actions;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};

actions!(run_anything, [RunAnything]);

pub const MAX_HISTORY: usize = 30;
/// Rows per group.
pub const GROUP_LIMIT: usize = 8;

/// What a row of the popup does.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Line(String),
    Config(String),
    /// A recent project: it opens as Open Recent does.
    Project(PathBuf),
}

/// What follows `open` in the typed line: the filter of the recent projects. `None` for any other line.
pub fn open_filter(line: &str) -> Option<&str> {
    let line = line.trim_start();
    let word = line.get(..4).filter(|w| w.eq_ignore_ascii_case("open"))?;
    let rest = &line[word.len()..];
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// The rows of `open <filter>`: the recent projects, as (name, path, branch).
pub fn project_rows(projects: &[(String, PathBuf, Option<String>)]) -> (Vec<Item>, Vec<Target>) {
    projects
        .iter()
        .map(|(name, path, branch)| {
            let path_text = path.display().to_string();
            let detail = branch.as_ref().map_or(path_text.clone(), |b| format!("{path_text} \u{b7} {b}"));
            let item = Item::new(name.clone()).detail(detail).icon("folder").section("Recent Projects").any_case();
            (item.when_typed(open_filter), Target::Project(path.clone()))
        })
        .unzip()
}

/// The file of the command history of one project, in the app's data folder. Its name is an FNV-1a hash of the
/// project path, the same with every toolchain; a file named by the earlier (toolchain-dependent) hash moves to it.
pub fn history_file(data: &Path, root: &Path) -> PathBuf {
    let dir = data.join("run-anything");
    let file = dir.join(format!("{:016x}.json", fnv1a(root.as_os_str().as_encoded_bytes())));
    if !file.exists() {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        root.hash(&mut h);
        let old = dir.join(format!("{:016x}.json", h.finish()));
        if old.exists() {
            std::fs::rename(&old, &file).ok();
        }
    }
    file
}

fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Whether `line` seems to carry a secret (a token, a password): such a line runs but is not remembered.
pub fn looks_secret(line: &str) -> bool {
    const PREFIXES: &[&str] =
        &["ghp_", "gho_", "ghu_", "ghs_", "github_pat_", "glpat-", "xoxb-", "xoxp-", "sk-", "AKIA"];
    const WORDS: &[&str] = &["password", "passwd", "secret", "token", "apikey", "api_key", "api-key", "authorization:"];
    let lower = line.to_ascii_lowercase();
    WORDS.iter().any(|w| lower.contains(w))
        || line
            .split(|c: char| c.is_whitespace() || "=:'\"".contains(c))
            .any(|w| PREFIXES.iter().any(|p| w.starts_with(p)))
        || line.split_whitespace().any(|w| {
            w.contains("://")
                && w.split("://").nth(1).is_some_and(|r| r.split('/').next().is_some_and(|a| a.contains('@')))
        })
}

pub fn read_history(file: &Path) -> Vec<String> {
    std::fs::read(file)
        .ok()
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
        .into_iter()
        .filter(|l| !l.trim().is_empty())
        .take(MAX_HISTORY)
        .collect()
}

/// Puts `line` first (once) in the history and saves it, readable by this user only. A line that
/// [looks secret](looks_secret) is not saved.
pub fn push_history(file: &Path, line: &str) -> Vec<String> {
    let line = line.trim();
    let mut history = read_history(file);
    if line.is_empty() || looks_secret(line) {
        return history;
    }
    history.retain(|h| h != line);
    history.insert(0, line.to_owned());
    history.truncate(MAX_HISTORY);
    if let Some(dir) = file.parent() {
        private_dir(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(&history) {
        ide_vfs::write_atomic(file, &bytes).ok();
        owner_only(file);
    }
    history
}

#[cfg(unix)]
fn private_dir(dir: &Path) {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).ok();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).ok();
}

#[cfg(not(unix))]
fn private_dir(dir: &Path) {
    std::fs::create_dir_all(dir).ok();
}

#[cfg(unix)]
fn owner_only(file: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).ok();
}

#[cfg(not(unix))]
fn owner_only(_: &Path) {}

/// The rows of the popup: recent command lines, then the run configurations (the chooser filters them).
pub fn rows(history: &[String], configs: &[RunConfig]) -> (Vec<Item>, Vec<Target>) {
    let mut items = Vec::new();
    let mut targets = Vec::new();
    for line in history.iter().take(MAX_HISTORY) {
        items.push(Item::new(line.clone()).icon("undo").section("Recent"));
        targets.push(Target::Line(line.clone()));
    }
    for c in configs {
        items.push(
            Item::new(c.name.clone()).detail(c.kind.clone()).icon("run").section("Run Configurations").any_case(),
        );
        targets.push(Target::Config(c.id.clone()));
    }
    (items, targets)
}

/// A temporary run configuration that runs `line` through the shell in `cwd`.
pub fn shell_config(line: &str, cwd: &Path) -> RunConfig {
    let name = if line.chars().count() > 60 {
        format!("{}\u{2026}", line.chars().take(57).collect::<String>())
    } else {
        line.to_owned()
    };
    RunConfig {
        id: format!("runAnything:{line}"),
        name,
        kind: "shell".into(),
        command: "/bin/sh".into(),
        args: vec!["-c".into(), line.to_owned()],
        cwd: Some(cwd.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: true,
        extras: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_the_newest_first_once() {
        let t = tempfile::tempdir().unwrap();
        let file = history_file(t.path(), Path::new("/p"));
        push_history(&file, "ls");
        push_history(&file, "pwd");
        assert_eq!(push_history(&file, " ls "), ["ls", "pwd"]);
        assert_eq!(read_history(&file), ["ls", "pwd"]);
        assert_ne!(file, history_file(t.path(), Path::new("/q")), "each project has its own history");
    }

    #[test]
    fn the_history_file_name_does_not_depend_on_the_toolchain_and_an_old_one_moves() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(fnv1a(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a(b"a"), 0xaf63_dc4c_8601_ec8c);
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        Path::new("/old").hash(&mut h);
        let old = t.path().join("run-anything").join(format!("{:016x}.json", h.finish()));
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        std::fs::write(&old, r#"["make"]"#).unwrap();
        let file = history_file(t.path(), Path::new("/old"));
        assert_eq!(read_history(&file), ["make"]);
        assert!(!old.exists());
    }

    #[test]
    fn a_line_with_a_secret_runs_but_is_not_remembered() {
        let t = tempfile::tempdir().unwrap();
        let file = history_file(t.path(), Path::new("/p"));
        for line in [
            "curl -H 'Authorization: Bearer x' https://a",
            "export GITHUB_TOKEN=abc",
            "gh auth login --with-token ghp_abcdef",
            "git clone https://me:pw@host/r.git",
            "mysql --password=x",
        ] {
            assert!(looks_secret(line), "{line}");
            assert!(push_history(&file, line).is_empty());
        }
        assert!(!looks_secret("cargo test -p ide-gpui"));
        push_history(&file, "ls");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(file.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn recent_lines_come_before_the_configurations() {
        let cwd = Path::new("/p");
        let (items, targets) = rows(&["echo hi".into()], &[shell_config("make", cwd)]);
        assert_eq!(items[0].section.as_deref(), Some("Recent"));
        assert_eq!(targets, [Target::Line("echo hi".into()), Target::Config("runAnything:make".into())]);
    }

    #[test]
    fn a_shell_line_runs_in_the_project_folder() {
        let c = shell_config("cargo test", Path::new("/p"));
        assert_eq!(
            (c.command.as_str(), c.args.as_slice()),
            ("/bin/sh", &["-c".to_owned(), "cargo test".to_owned()][..])
        );
        assert_eq!(c.cwd.unwrap().into_path_buf(), PathBuf::from("/p"));
        assert!(shell_config(&"x".repeat(80), Path::new("/p")).name.ends_with('\u{2026}'));
    }
}
