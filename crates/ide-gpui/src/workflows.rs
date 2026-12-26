//! `uses:` in GitHub workflows and action files (`githubWorkflows.ts` of the web), for Go to Declaration where the
//! YAML server has no answer: `./path` leads to the action or reusable workflow in the repository,
//! `owner/repo/path@ref` to that version on GitHub.

use regex::Regex;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static USES: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*(?:-\s+)*(?:uses|"uses"|'uses')\s*:\s+(?:"([^\s"'#][^\s"']*)"|'([^\s"'#][^\s"']*)'|([^\s"'#][^\s"']*))(?:\s+#.*|\s*)$"#)
        .unwrap()
});
static REMOTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([\w.-]+/[\w.-]+)((?:/[^/@]+)*)@([^@]+)$").unwrap());

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    File(PathBuf),
    Url(String),
}

fn is_yaml(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "yml" || e == "yaml")
}

/// The repository of a workflow file.
fn workflow_root(path: &Path) -> Option<&Path> {
    let workflows = path.parent().filter(|p| is_yaml(path) && p.file_name().is_some_and(|n| n == "workflows"))?;
    let github = workflows.parent().filter(|p| p.file_name().is_some_and(|n| n == ".github"))?;
    github.parent()
}

fn is_action(path: &Path) -> bool {
    is_yaml(path) && path.file_stem().is_some_and(|n| n == "action")
}

/// Whether `path` is a workflow or an action's file.
pub fn applies(path: &Path) -> bool {
    workflow_root(path).is_some() || is_action(path)
}

/// The `uses:` value at byte `offset` of `text`, and where it leads.
pub fn target(path: &Path, text: &str, offset: usize) -> Option<(Range<usize>, Target)> {
    let start = text.get(..offset)?.rfind('\n').map_or(0, |i| i + 1);
    let line = text[start..].lines().next()?;
    let uses = USES.captures(line)?;
    let value = uses.get(1).or(uses.get(2)).or(uses.get(3))?;
    let range = start + value.start()..start + value.end();
    if !(range.start..=range.end).contains(&offset) {
        return None;
    }
    let value = value.as_str();
    let Some(local) = value.strip_prefix("./") else { return Some((range, Target::Url(url(value)?))) };
    let root = match workflow_root(path) {
        Some(root) => root,
        None => path.ancestors().skip(1).find(|dir| dir.join(".git").exists())?,
    };
    let place = crate::links::join_path(root, local);
    // In the runner's order: the first one is the action.
    let itself = is_yaml(&place).then(|| place.clone());
    let files = itself.into_iter().chain(["action.yml", "action.yaml", "Dockerfile"].map(|name| place.join(name)));
    files.into_iter().find(|f| f.is_file()).map(|f| (range, Target::File(f)))
}

fn url(value: &str) -> Option<String> {
    let parts = REMOTE.captures(value)?;
    let (repo, path, reference) = (&parts[1], &parts[2], &parts[3]);
    let view = if path.ends_with(".yml") || path.ends_with(".yaml") { "blob" } else { "tree" };
    Some(format!("https://github.com/{repo}/{view}/{}{}", encoded(reference), encoded(path)))
}

fn encoded(path: &str) -> String {
    let mut out = String::new();
    for b in path.bytes() {
        match b {
            b'/' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ if b.is_ascii_alphanumeric() => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(path: &Path, line: &str) -> Option<Target> {
        let text = format!("jobs:\n{line}\n");
        let offset = text.find('/').unwrap();
        target(path, &text, offset).map(|(_, t)| t)
    }

    #[test]
    fn a_remote_action_leads_to_its_version_on_github() {
        let path = Path::new("/p/.github/workflows/ci.yml");
        let url = |line: &str| match at(path, line) {
            Some(Target::Url(url)) => Some(url),
            _ => None,
        };
        assert_eq!(
            url("  - uses: actions/checkout@v4").as_deref(),
            Some("https://github.com/actions/checkout/tree/v4")
        );
        assert_eq!(url("    uses: 'a/b/.github/workflows/x y.yml@main'").as_deref(), None, "a value holds no space");
        assert_eq!(
            url("    \"uses\": \"a/b/.github/workflows/x.yml@feat/1\" # why").as_deref(),
            Some("https://github.com/a/b/blob/feat/1/.github/workflows/x.yml")
        );
        assert_eq!(url("    uses: a/b/c#d@v1").as_deref(), Some("https://github.com/a/b/tree/v1/c%23d"));
        for line in ["  uses: docker://alpine", "  uses: a/b", "  # uses: a/b@v1", "  run: a/b@v1"] {
            assert_eq!(url(line), None, "{line}");
        }
        assert!(applies(path) && applies(Path::new("/p/x/action.yaml")) && !applies(Path::new("/p/x/ci.yml")));
        let text = "  - uses: a/b@v1";
        assert!(target(path, text, 5).is_none());
        assert_eq!(target(path, text, 12).unwrap().0, 10..16);
    }

    #[test]
    fn a_local_one_leads_to_its_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for file in [
            ".git/HEAD",
            ".github/workflows/ci.yml",
            ".github/workflows/x.yml",
            "a/action.yaml",
            "a/Dockerfile",
            "b/Dockerfile",
        ] {
            std::fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            std::fs::write(root.join(file), "").unwrap();
        }
        let ci = root.join(".github/workflows/ci.yml");
        let file = |name: &str| Some(Target::File(root.join(name)));
        assert_eq!(at(&ci, "uses: ./.github/workflows/x.yml"), file(".github/workflows/x.yml"));
        assert_eq!(at(&ci, "uses: ./a"), file("a/action.yaml"));
        assert_eq!(at(&root.join("a/action.yaml"), "uses: ./b"), file("b/Dockerfile"));
        assert_eq!(at(&ci, "uses: ./missing"), None);
    }
}
