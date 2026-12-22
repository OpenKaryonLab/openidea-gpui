//! Go module paths shared by project builds and run detection.
use crate::{CancellationToken, project_roots};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};

/// Without a go.work, a go.mod can be anywhere, including under src/ or another module.
/// Search breadth first so a large subtree cannot consume the budget ahead of its siblings.
pub fn discover_modules(root: &Path, skip_dir: &dyn Fn(&Path) -> bool, cancel: &CancellationToken) -> Vec<PathBuf> {
    discover_with_limits(root, skip_dir, cancel, 4_000, 100_000)
}

fn discover_with_limits(
    root: &Path,
    skip_dir: &dyn Fn(&Path) -> bool,
    cancel: &CancellationToken,
    mut remaining_dirs: usize,
    mut remaining_entries: usize,
) -> Vec<PathBuf> {
    let mut pending = VecDeque::from([root.to_path_buf()]);
    let mut modules = Vec::new();
    while let Some(dir) = pending.pop_front() {
        if cancel.is_cancelled() {
            break;
        }
        if dir.join("go.mod").is_file() {
            modules.push(dir.clone());
        }
        if remaining_dirs == 0 || remaining_entries == 0 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut children = Vec::new();
        for entry in entries.take(remaining_entries) {
            if cancel.is_cancelled() {
                break;
            }
            remaining_entries -= 1;
            let Ok(entry) = entry else { continue };
            if entry.file_type().is_ok_and(|t| t.is_dir())
                && !project_roots::is_skipped_dir(&entry.file_name().to_string_lossy())
            {
                let path = entry.path();
                if !skip_dir(&path) {
                    children.push(path);
                }
            }
        }
        children.sort_unstable();
        children.truncate(remaining_dirs);
        remaining_dirs -= children.len();
        pending.extend(children);
    }
    // An unusually wide directory must not hide modules the normal shallow scan would find.
    if !cancel.is_cancelled() && (remaining_dirs == 0 || remaining_entries == 0) {
        modules.extend(project_roots::discover_matching_skipping(
            root,
            project_roots::SEARCH_DEPTH,
            false,
            cancel,
            skip_dir,
            |dir| dir.join("go.mod").is_file(),
        ));
    }
    modules.sort_unstable();
    modules.dedup();
    modules
}

/// The module folders a `go.work` in `root` uses that hold a go.mod.
pub fn work_dirs(root: &Path) -> Vec<PathBuf> {
    let used = std::fs::read_to_string(root.join("go.work")).map(|t| work_modules(&t));
    used.unwrap_or_default()
        .into_iter()
        .map(|d| root.join(d).components().collect::<PathBuf>())
        .filter(|d| d.join("go.mod").is_file())
        .collect()
}

/// The folders Go tools run in for `root`: the modules of its `go.work`, its own module, the modules
/// below it, else the project folder.
pub fn run_dirs(root: &Path) -> Vec<PathBuf> {
    let is_module = |d: &PathBuf| d.join("go.mod").is_file();
    let mut dirs = work_dirs(root);
    if dirs.is_empty() && is_module(&root.to_path_buf()) {
        return vec![root.to_path_buf()];
    }
    if dirs.is_empty() {
        dirs = discover_modules(root, &|_| false, &CancellationToken::new());
    }
    if dirs.is_empty() { vec![root.to_path_buf()] } else { dirs }
}

/// Without a go.work, a go.mod can be anywhere, including under src/ or another module.
/// Search breadth first so a large subtree cannot consume the budget ahead of its siblings.
pub fn discover_modules(root: &Path, skip_dir: &dyn Fn(&Path) -> bool, cancel: &CancellationToken) -> Vec<PathBuf> {
    discover_with_limits(root, skip_dir, cancel, 4_000, 100_000)
}

fn discover_with_limits(
    root: &Path,
    skip_dir: &dyn Fn(&Path) -> bool,
    cancel: &CancellationToken,
    mut remaining_dirs: usize,
    mut remaining_entries: usize,
) -> Vec<PathBuf> {
    let mut pending = VecDeque::from([root.to_path_buf()]);
    let mut modules = Vec::new();
    while let Some(dir) = pending.pop_front() {
        if cancel.is_cancelled() {
            break;
        }
        if dir.join("go.mod").is_file() {
            modules.push(dir.clone());
        }
        if remaining_dirs == 0 || remaining_entries == 0 {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        let mut children = Vec::new();
        for entry in entries.take(remaining_entries) {
            if cancel.is_cancelled() {
                break;
            }
            remaining_entries -= 1;
            let Ok(entry) = entry else { continue };
            if entry.file_type().is_ok_and(|t| t.is_dir())
                && !project_roots::is_skipped_dir(&entry.file_name().to_string_lossy())
            {
                let path = entry.path();
                if !skip_dir(&path) {
                    children.push(path);
                }
            }
        }
        children.sort_unstable();
        children.truncate(remaining_dirs);
        remaining_dirs -= children.len();
        pending.extend(children);
    }
    // An unusually wide directory must not hide modules the normal shallow scan would find.
    if !cancel.is_cancelled() && (remaining_dirs == 0 || remaining_entries == 0) {
        modules.extend(project_roots::discover_matching_skipping(
            root,
            project_roots::SEARCH_DEPTH,
            false,
            cancel,
            skip_dir,
            |dir| dir.join("go.mod").is_file(),
        ));
    }
    modules.sort_unstable();
    modules.dedup();
    modules
}

/// Module directories from a go.work file. Quoted paths and comments follow Go's file syntax.
pub fn work_modules(text: &str) -> Vec<PathBuf> {
    let mut tokens = Vec::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\n' | '(' | ')' => tokens.push(ch.to_string()),
            ch if ch.is_whitespace() => {}
            '/' if chars.peek() == Some(&'/') => {
                for c in chars.by_ref() {
                    if c == '\n' {
                        tokens.push("\n".into());
                        break;
                    }
                }
            }
            '"' | '`' => {
                let Some(token) = quoted_work_path(&mut chars, ch) else { return Vec::new() };
                tokens.push(token);
            }
            _ => {
                let mut token = ch.to_string();
                while chars.peek().is_some_and(|c| !c.is_whitespace() && *c != '(' && *c != ')') {
                    token.push(chars.next().unwrap());
                }
                tokens.push(token);
            }
        }
    }
    let mut out = Vec::new();
    let mut start = true;
    let mut tokens = tokens.into_iter();
    while let Some(token) = tokens.next() {
        if token == "\n" {
            start = true;
            continue;
        }
        if start
            && token == "use"
            && let Some(path) = tokens.next()
        {
            if path == "(" {
                let mut paths = Vec::new();
                let mut closed = false;
                for path in tokens.by_ref() {
                    if path == ")" {
                        closed = true;
                        break;
                    }
                    if path != "\n" && !path.is_empty() {
                        paths.push(PathBuf::from(path));
                    }
                }
                if closed {
                    out.extend(paths);
                }
            } else if path != "\n" && !path.is_empty() {
                out.push(PathBuf::from(path));
            }
        }
        start = false;
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|path| seen.insert(path.clone()));
    out
}

/// Whether `text` can be an argument of `go get` that no option parser mistakes: not empty, no leading `-`, no
/// whitespace or control characters.
fn plain_argument(text: &str) -> bool {
    !text.is_empty() && !text.starts_with('-') && !text.contains(|c: char| c.is_whitespace() || c.is_control())
}

/// A module path `go get` is given.
pub fn valid_module_path(path: &str) -> bool {
    plain_argument(path) && !path.contains(['@', '\\'])
}

/// A module version `go get` is given: `v`, a digit, then the characters of a semantic version.
pub fn valid_module_version(version: &str) -> bool {
    plain_argument(version)
        && version.strip_prefix('v').is_some_and(|v| {
            v.starts_with(|c: char| c.is_ascii_digit())
                && v.chars().all(|c| c.is_ascii_alphanumeric() || "-.+".contains(c))
        })
}

/// The text of manifest files (`go.mod`, `go.sum`, `go.work`, `go.work.sum`) by path; `None` for a missing file.
pub type Manifests = BTreeMap<PathBuf, Option<String>>;

pub fn snapshot(paths: impl IntoIterator<Item = PathBuf>) -> Manifests {
    paths.into_iter().map(|path| (path.clone(), std::fs::read_to_string(path).ok())).collect()
}

/// The modules a `go.mod` requires, with their versions.
pub fn requirements(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut block = false;
    for line in text.lines() {
        let line = line.split("//").next().unwrap_or_default();
        let words: Vec<&str> = line.split_whitespace().map(|w| w.trim_matches(['"', '`'])).collect();
        match words.as_slice() {
            [")"] => block = false,
            ["require", "("] => block = true,
            ["require", module, version] | [module, version] if block || words[0] == "require" => {
                out.insert((*module).to_owned(), (*version).to_owned());
            }
            _ => {}
        }
    }
    out
}

/// The value of the `go` or `toolchain` line of a `go.mod`.
pub fn directive_value(text: &str, name: &str) -> Option<String> {
    text.lines().find_map(|line| match line.split("//").next()?.split_whitespace().collect::<Vec<_>>()[..] {
        [word, value] if word == name => Some(value.to_owned()),
        _ => None,
    })
}

/// What a `go get` of `module@version` in the `go.mod` at `target` did to the manifests under `root`.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Comparison {
    /// `target` requires `module` at `version` now.
    pub added: bool,
    /// Everything besides the module itself and its `go.sum`: requirements that moved or came with it, a changed `go` or
    /// `toolchain` line, a sibling `go.mod` or a `go.work` that changed.
    pub unexpected: Vec<String>,
}

pub fn compare(
    before: &Manifests,
    after: &Manifests,
    root: &Path,
    target: &Path,
    module: &str,
    version: &str,
) -> Comparison {
    let mut out = Comparison::default();
    let text = |all: &Manifests, path: &Path| all.get(path).cloned().flatten();
    let paths: std::collections::BTreeSet<&PathBuf> = before.keys().chain(after.keys()).collect();
    for path in paths {
        let (old, new) = (text(before, path), text(after, path));
        if old == new {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if path == target {
            let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
            let (was, now) = (requirements(&old), requirements(&new));
            for (m, v) in was.iter().filter(|(m, _)| *m != module) {
                match now.get(m) {
                    Some(n) if n == v => {}
                    Some(n) => out.unexpected.push(format!("{m} {v} \u{2192} {n}")),
                    None => out.unexpected.push(format!("{m} {v} removed")),
                }
            }
            for (m, v) in now.iter().filter(|(m, _)| *m != module && !was.contains_key(*m)) {
                out.unexpected.push(format!("{m} {v} added"));
            }
            for line in ["go", "toolchain"] {
                let (a, b) = (directive_value(&old, line), directive_value(&new, line));
                if a != b {
                    let shown = |v: Option<String>| v.unwrap_or_else(|| "none".into());
                    out.unexpected.push(format!("{line} {} \u{2192} {}", shown(a), shown(b)));
                }
            }
        } else if matches!(name, "go.mod" | "go.work") {
            let shown = path.strip_prefix(root).unwrap_or(path).display().to_string().replace('\\', "/");
            out.unexpected.push(format!("{shown} changed"));
        }
    }
    let now = requirements(&text(after, target).unwrap_or_default());
    out.added = now.get(module).is_some_and(|v| v == version);
    if !out.added {
        match now.get(module) {
            Some(v) => out.unexpected.push(format!("{module} is at {v}, not {version}")),
            None => out.unexpected.push(format!("{module} is not in go.mod")),
        }
    }
    out
}

/// The manifests whose text differs between `before` and `after`.
pub fn changed(before: &Manifests, after: &Manifests) -> Vec<PathBuf> {
    before.iter().filter(|(path, old)| after.get(*path) != Some(*old)).map(|(path, _)| path.clone()).collect()
}

/// Puts back the manifests that `after` shows changed from `before`, unless one was edited since: the files that
/// still hold what `after` has are written as `before` has them (removed when they did not exist).
pub fn restore(before: &Manifests, after: &Manifests) -> std::io::Result<Vec<PathBuf>> {
    let mut restored = Vec::new();
    for (path, old) in before {
        let new = after.get(path).cloned().flatten();
        if *old == new || std::fs::read_to_string(path).ok() != new {
            continue;
        }
        match old {
            Some(text) => std::fs::write(path, text)?,
            None => std::fs::remove_file(path)?,
        }
        restored.push(path.clone());
    }
    Ok(restored)
}

fn quoted_work_path(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, quote: char) -> Option<String> {
    let mut bytes = Vec::new();
    while let Some(ch) = chars.next() {
        if ch == quote {
            return String::from_utf8(bytes).ok();
        }
        if ch == '\\' && quote == '"' {
            let escaped = chars.next()?;
            let byte = match escaped {
                'a' => 7,
                'b' => 8,
                'f' => 12,
                'n' => 10,
                'r' => 13,
                't' => 9,
                'v' => 11,
                '\\' => b'\\',
                '"' => b'"',
                'x' => {
                    let digits: String = chars.by_ref().take(2).collect();
                    if digits.len() != 2 {
                        return None;
                    }
                    u8::from_str_radix(&digits, 16).ok()?
                }
                'u' | 'U' => {
                    let width = if escaped == 'u' { 4 } else { 8 };
                    let digits: String = chars.by_ref().take(width).collect();
                    if digits.len() != width {
                        return None;
                    }
                    let ch = char::from_u32(u32::from_str_radix(&digits, 16).ok()?)?;
                    bytes.extend_from_slice(ch.to_string().as_bytes());
                    continue;
                }
                '0'..='7' => {
                    let digits = format!("{escaped}{}", chars.by_ref().take(2).collect::<String>());
                    if digits.len() != 3 {
                        return None;
                    }
                    u8::from_str_radix(&digits, 8).ok()?
                }
                _ => return None,
            };
            bytes.push(byte);
        } else {
            if ch == '\n' && quote == '"' {
                return None;
            }
            bytes.extend_from_slice(ch.to_string().as_bytes());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn go_get_arguments_cannot_be_options_or_carry_whitespace() {
        assert!(valid_module_path("gopkg.in/yaml.v3"));
        for bad in ["", "-u", "a b", "a\tb", "a\u{7}b", "a@v1.0.0", "a\\b"] {
            assert!(!valid_module_path(bad), "{bad:?}");
        }
        assert!(valid_module_version("v3.0.1") && valid_module_version("v1.2.0-rc.1+meta"));
        for bad in ["", "v", "3.0.1", "-v1.0.0", "v1 .0", "latest", "v1.0.0\n"] {
            assert!(!valid_module_version(bad), "{bad:?}");
        }
    }

    fn manifests(files: &[(&str, &str)]) -> Manifests {
        files.iter().map(|(p, t)| (PathBuf::from(p), Some((*t).to_owned()))).collect()
    }

    const BEFORE: &str = "module a\n\ngo 1.21\n\nrequire (\n\texample.com/dep v1.0.0 // indirect\n)\n\nrequire example.com/other v1.1.0\n";

    #[test]
    fn requirements_and_directives_are_read_from_go_mod() {
        let found = requirements(BEFORE);
        assert_eq!(found.len(), 2);
        assert_eq!(found["example.com/dep"], "v1.0.0");
        assert_eq!(found["example.com/other"], "v1.1.0");
        assert_eq!(directive_value("module a\ngo 1.21 // x\ntoolchain go1.22.1\n", "go").as_deref(), Some("1.21"));
        assert_eq!(directive_value(BEFORE, "toolchain"), None);
    }

    #[test]
    fn only_the_module_and_its_sums_are_expected() {
        let root = Path::new("/w");
        let before = manifests(&[("/w/a/go.mod", BEFORE), ("/w/a/go.sum", ""), ("/w/b/go.mod", "module b\n")]);
        let mut after = before.clone();
        after.insert("/w/a/go.mod".into(), Some(format!("{BEFORE}require example.com/lib v1.1.0\n")));
        after.insert("/w/a/go.sum".into(), Some("x\n".into()));
        let found = compare(&before, &after, root, Path::new("/w/a/go.mod"), "example.com/lib", "v1.1.0");
        assert_eq!(found, Comparison { added: true, unexpected: Vec::new() });
    }

    #[test]
    fn moved_requirements_a_new_go_line_and_siblings_are_unexpected() {
        let root = Path::new("/w");
        let before = manifests(&[("/w/a/go.mod", BEFORE), ("/w/b/go.mod", "module b\n"), ("/w/go.work", "go 1.21\n")]);
        let mut after = before.clone();
        let moved = BEFORE.replace("dep v1.0.0", "dep v1.2.0").replace("go 1.21", "go 1.23\ntoolchain go1.23.1");
        after.insert("/w/a/go.mod".into(), Some(format!("{moved}require example.com/lib v1.1.0\n")));
        after.insert("/w/b/go.mod".into(), Some("module b\n\ngo 1.23\n".into()));
        after.insert("/w/go.work".into(), None);
        let found = compare(&before, &after, root, Path::new("/w/a/go.mod"), "example.com/lib", "v1.1.0");
        assert!(found.added);
        assert_eq!(
            found.unexpected,
            [
                "example.com/dep v1.0.0 \u{2192} v1.2.0",
                "go 1.21 \u{2192} 1.23",
                "toolchain none \u{2192} go1.23.1",
                "b/go.mod changed",
                "go.work changed"
            ]
        );
    }

    #[test]
    fn a_module_left_at_another_version_is_reported() {
        let before = manifests(&[("/w/go.mod", "module a\n")]);
        let after = manifests(&[("/w/go.mod", "module a\n\nrequire example.com/lib v1.3.0\n")]);
        let found = compare(&before, &after, Path::new("/w"), Path::new("/w/go.mod"), "example.com/lib", "v1.1.0");
        assert_eq!(
            (found.added, found.unexpected),
            (false, vec!["example.com/lib is at v1.3.0, not v1.1.0".to_owned()])
        );
    }

    #[test]
    fn a_requirement_that_came_with_the_module_is_reported_and_changed_files_are_listed() {
        let before = manifests(&[("/w/go.mod", "module a\n"), ("/w/go.sum", ""), ("/w/b/go.mod", "module b\n")]);
        let mut after = before.clone();
        after.insert(
            "/w/go.mod".into(),
            Some("module a\n\nrequire (\n\texample.com/lib v1.1.0\n\texample.com/new v1.0.0\n)\n".into()),
        );
        let found = compare(&before, &after, Path::new("/w"), Path::new("/w/go.mod"), "example.com/lib", "v1.1.0");
        assert_eq!((found.added, found.unexpected), (true, vec!["example.com/new v1.0.0 added".to_owned()]));
        assert_eq!(changed(&before, &after), [PathBuf::from("/w/go.mod")]);
        assert!(changed(&before, &before).is_empty());
    }

    #[test]
    fn restore_writes_back_only_files_nobody_edited_since() {
        let dir = std::env::temp_dir().join(format!("go-restore-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (kept, edited, created) = (dir.join("go.mod"), dir.join("go.work"), dir.join("go.sum"));
        std::fs::write(&kept, "run\n").unwrap();
        std::fs::write(&edited, "run\n").unwrap();
        std::fs::write(&created, "run\n").unwrap();
        let before: Manifests = [
            (kept.clone(), Some("old\n".to_owned())),
            (edited.clone(), Some("old\n".to_owned())),
            (created.clone(), None),
        ]
        .into();
        let after = snapshot([kept.clone(), edited.clone(), created.clone()]);
        std::fs::write(&edited, "mine\n").unwrap();
        let restored = restore(&before, &after).unwrap();
        assert_eq!(restored, [kept.clone(), created.clone()]);
        assert_eq!(std::fs::read_to_string(&kept).unwrap(), "old\n");
        assert_eq!(std::fs::read_to_string(&edited).unwrap(), "mine\n");
        assert!(!created.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn bounded_walk_preserves_shallow_modules_and_exclusions() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        for path in ["", "services/org/api", "a/b/c/src", "excluded/pkg", "vendor/sub", "node_modules/lib"] {
            let dir = root.join(path);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("go.mod"), "module example.com/test\n").unwrap();
        }
        let cancel = CancellationToken::new();
        let skip = |dir: &Path| dir.ends_with("excluded");
        for (dirs, entries) in [(1, 100), (100, 1)] {
            assert_eq!(
                discover_with_limits(root, &skip, &cancel, dirs, entries),
                [root.to_path_buf(), root.join("a/b/c/src"), root.join("services/org/api")]
            );
        }
        cancel.cancel();
        assert!(discover_modules(root, &skip, &cancel).is_empty());
    }
}
