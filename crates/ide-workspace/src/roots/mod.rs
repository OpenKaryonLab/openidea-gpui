//! Source / test / resource / excluded roots ("content roots" in IDEA terms).
//!
//! Roots are auto-detected from build files ([`detect`]) and merged with the
//! user's Project Structure marks ([`ProjectRoots::compute`]): a user mark on a
//! folder always wins, and `unmarked` hides a detected root. Paths are
//! project-relative and `/`-separated; `""` is the project root itself.

mod detect;
pub mod eclipse;
pub(crate) use detect::{BUILD_FILES, virtual_env_marker};
mod gradle;
mod java;
mod maven;

pub use detect::{PYTHON_FILES, affects_roots, detect};
pub use java::unmanaged_java_source_paths;

use ide_core::FileMove;
use ide_core::settings::ProjectStructureSettings;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum RootKind {
    Source,
    Test,
    Resources,
    TestResources,
    Excluded,
}

impl RootKind {
    /// Test sources and test resources.
    pub fn is_test(self) -> bool {
        matches!(self, Self::Test | Self::TestResources)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SourceFolder {
    /// Project-relative, `/`-separated; `""` = the project root.
    pub path: String,
    pub kind: RootKind,
    /// Build file the root was detected from (`"pom.xml"`, `"app/build.gradle.kts"`);
    /// `None` for a folder the user marked.
    pub detected_from: Option<String>,
}

impl SourceFolder {
    /// Whether this root is an auto-detected excluded linked Git worktree.
    pub fn is_detected_worktree(&self) -> bool {
        self.kind == RootKind::Excluded
            && self.detected_from.as_deref().is_some_and(|from| from == ".git" || from.ends_with("/.git"))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectRoots {
    /// Effective roots, sorted by path.
    pub roots: Vec<SourceFolder>,
    /// Every auto-detected root, including ones the user overrode or unmarked.
    pub detected: Vec<SourceFolder>,
}

/// Mark Directory as / Mark File as: `rel` takes `role`, or loses its mark with `None`. A mark that
/// detection already gives is not stored, and unmarking a detected root is remembered.
pub fn mark(
    ps: &ProjectStructureSettings,
    rel: &str,
    role: Option<RootKind>,
    detected: &[SourceFolder],
) -> ProjectStructureSettings {
    let rel = normalize(rel);
    let mut next = ps.clone();
    for list in [
        &mut next.source_roots,
        &mut next.test_roots,
        &mut next.resource_roots,
        &mut next.test_resource_roots,
        &mut next.excluded,
        &mut next.unmarked,
    ] {
        list.retain(|p| normalize(p) != rel);
    }
    let auto = detected.iter().find(|d| d.path == rel).map(|d| d.kind);
    let list = match role {
        None if auto.is_some() => &mut next.unmarked,
        None => return next,
        Some(kind) if Some(kind) == auto => return next,
        Some(RootKind::Source) => &mut next.source_roots,
        Some(RootKind::Test) => &mut next.test_roots,
        Some(RootKind::Resources) => &mut next.resource_roots,
        Some(RootKind::TestResources) => &mut next.test_resource_roots,
        Some(RootKind::Excluded) => &mut next.excluded,
    };
    list.push(rel);
    list.sort();
    next
}

/// `/`-separated, no leading `./` or `/`, no trailing `/` (mirrors the UI's `normalizeFolder`).
pub fn normalize(path: &str) -> String {
    let mut p = path.trim().replace('\\', "/");
    while let Some(rest) = p.strip_prefix("./") {
        p = rest.to_owned();
    }
    let p = p.trim_matches('/');
    if p == "." { String::new() } else { p.to_owned() }
}

fn is_inside(rel: &str, root: &str) -> bool {
    root.is_empty() || rel == root || (rel.starts_with(root) && rel.as_bytes().get(root.len()) == Some(&b'/'))
}

impl ProjectRoots {
    /// Merges detected roots with the user's marks.
    pub fn compute(detected: Vec<SourceFolder>, ps: &ProjectStructureSettings) -> Self {
        let mut roots: Vec<SourceFolder> = Vec::new();
        let mut user = |list: &[String], kind: RootKind| {
            for p in list.iter().map(|p| normalize(p)) {
                if !roots.iter().any(|r| r.path == p) {
                    roots.push(SourceFolder { path: p, kind, detected_from: None });
                }
            }
        };
        user(&ps.source_roots, RootKind::Source);
        user(&ps.test_roots, RootKind::Test);
        user(&ps.resource_roots, RootKind::Resources);
        user(&ps.test_resource_roots, RootKind::TestResources);
        user(&ps.excluded, RootKind::Excluded);
        let unmarked: Vec<String> = ps.unmarked.iter().map(|p| normalize(p)).collect();
        for d in &detected {
            if !unmarked.contains(&d.path) && !roots.iter().any(|r| r.path == d.path) {
                roots.push(d.clone());
            }
        }
        roots.sort_by(|a, b| a.path.cmp(&b.path));
        Self { roots, detected }
    }

    /// The innermost root containing `rel` (a project-relative path).
    pub fn root_for(&self, rel: &str) -> Option<&SourceFolder> {
        self.roots.iter().filter(|r| is_inside(rel, &r.path)).max_by_key(|r| r.path.len())
    }

    /// IDEA's "Project Test Files": under a test (resource) root, or a test file by name
    /// (`*_test.go`, `*.test.ts`, `*.spec.js`, `test_*.py`) — like IDEA's `TestSourcesFilter`s.
    pub fn is_test(&self, rel: &str) -> bool {
        match self.root_for(rel) {
            Some(r) if r.kind.is_test() => true,
            Some(r) if r.kind == RootKind::Excluded => false,
            _ => is_test_file_name(rel.rsplit('/').next().unwrap_or(rel)),
        }
    }

    /// Effective resource folders (project-relative): served at `/` for web file references.
    pub fn resource_dirs(&self) -> Vec<&str> {
        self.roots.iter().filter(|r| r.kind == RootKind::Resources).map(|r| r.path.as_str()).collect()
    }

    /// Effective excluded folders as anchored globs (`/target`), for the index, watcher and search.
    pub fn excluded_globs(&self) -> Vec<String> {
        self.roots
            .iter()
            .filter(|r| r.kind == RootKind::Excluded && !r.path.is_empty())
            .map(|r| format!("/{}", r.path))
            .collect()
    }
}

/// Test files recognised by name, whatever their folder.
pub fn is_test_file_name(name: &str) -> bool {
    if name.ends_with("_test.go") {
        return true;
    }
    if let Some(stem) = name.strip_suffix(".py") {
        return stem.starts_with("test_") || stem.ends_with("_test") || stem == "conftest";
    }
    // `x.test.ts`, `x.spec.jsx`, `x.test.mjs`, …
    let mut parts = name.rsplitn(3, '.');
    let ext = parts.next().unwrap_or("");
    let kind = parts.next().unwrap_or("");
    parts.next().is_some()
        && matches!(kind, "test" | "spec")
        && matches!(ext, "js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts")
}

/// `ps` with the marks of what `moves` renamed or moved within `root`, and of what is below it, at the
/// new paths. A mark moved out of `root` stays where it was, and so do the unmarked detected roots: their
/// paths are the build file's.
pub fn move_marks(ps: &ProjectStructureSettings, root: &Path, moves: &[FileMove]) -> ProjectStructureSettings {
    let mut next = ps.clone();
    for list in [
        &mut next.source_roots,
        &mut next.test_roots,
        &mut next.resource_roots,
        &mut next.test_resource_roots,
        &mut next.excluded,
    ] {
        let mut moved: Vec<String> = Vec::with_capacity(list.len());
        for rel in list.iter() {
            let from = root.join(rel);
            let to = crate::file_moves::moved_path(&from, moves);
            let to = match to.strip_prefix(root) {
                Ok(to) if from != root.join(to) => to.to_string_lossy().replace('\\', "/"),
                _ => rel.clone(),
            };
            if !moved.contains(&to) {
                moved.push(to);
            }
        }
        *list = moved;
    }
    next
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_follow_what_is_moved_within_the_project() {
        let strings = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let ps = ProjectStructureSettings {
            source_roots: strings(&["app/src", "application"]),
            excluded: strings(&["app/gen/", "app"]),
            unmarked: strings(&["app/target"]),
            ..Default::default()
        };
        let moved = |from: &str, to: &str| {
            let list = [FileMove { from: Path::new(from).into(), to: Path::new(to).into() }];
            move_marks(&ps, Path::new("/p"), &list)
        };
        let next = moved("/p/app", "/p/core/web");
        assert_eq!(next.source_roots, ["core/web/src", "application"]);
        assert_eq!(next.excluded, ["core/web/gen", "core/web"]);
        assert_eq!(next.unmarked, ["app/target"]);
        assert_eq!(moved("/p/app", "/elsewhere/app"), ps);
        assert_eq!(moved("/p/other", "/p/app2"), ps);
    }

    #[test]
    fn a_mark_replaces_the_previous_one_and_a_detected_root_stays_unmarked() {
        let detected =
            [SourceFolder { path: "target".into(), kind: RootKind::Excluded, detected_from: Some("pom.xml".into()) }];
        let ps = ProjectStructureSettings { source_roots: vec!["gen/".into()], ..Default::default() };
        let ps = mark(&ps, "gen", Some(RootKind::Excluded), &detected);
        assert_eq!((ps.source_roots.len(), ps.excluded.as_slice()), (0, ["gen".to_owned()].as_slice()));
        let ps = mark(&ps, "gen", None, &detected);
        assert!(ps.excluded.is_empty() && ps.unmarked.is_empty());
        // Cancel Exclusion of a detected folder is remembered; excluding it again needs no mark.
        let ps = mark(&ps, "target", None, &detected);
        assert_eq!(ps.unmarked, ["target"]);
        let ps = mark(&ps, "target", Some(RootKind::Excluded), &detected);
        assert!(ps.unmarked.is_empty() && ps.excluded.is_empty());
    }

    fn d(path: &str, kind: RootKind) -> SourceFolder {
        SourceFolder { path: path.into(), kind, detected_from: Some("pom.xml".into()) }
    }

    #[test]
    fn user_marks_override_detected_roots_and_unmarked_hides_them() {
        let detected = vec![
            d("src/main/java", RootKind::Source),
            d("src/test/java", RootKind::Test),
            d("target", RootKind::Excluded),
        ];
        let ps = ProjectStructureSettings {
            source_roots: vec!["gen/".into()],
            test_roots: vec!["./src/main/java".into()],
            unmarked: vec!["target".into()],
            ..Default::default()
        };
        let roots = ProjectRoots::compute(detected.clone(), &ps);
        let summary: Vec<(&str, RootKind, bool)> =
            roots.roots.iter().map(|r| (r.path.as_str(), r.kind, r.detected_from.is_some())).collect();
        assert_eq!(
            summary,
            vec![
                ("gen", RootKind::Source, false),
                ("src/main/java", RootKind::Test, false),
                ("src/test/java", RootKind::Test, true),
            ]
        );
        assert_eq!(roots.detected, detected);
        assert!(roots.excluded_globs().is_empty());
    }

    #[test]
    fn innermost_root_decides_test_and_production() {
        let roots = ProjectRoots::compute(
            vec![
                d("", RootKind::Source),
                d("src/test/java", RootKind::Test),
                d("src/test/resources", RootKind::TestResources),
                d("target", RootKind::Excluded),
            ],
            &ProjectStructureSettings::default(),
        );
        assert_eq!(roots.root_for("src/test/java/a/B.java").unwrap().path, "src/test/java");
        assert_eq!(roots.root_for("src/test/javax/B.java").unwrap().path, "");
        assert!(roots.is_test("src/test/java/a/B.java"));
        assert!(roots.is_test("src/test/resources/x.yml"));
        assert!(!roots.is_test("README.md"));
        assert!(roots.is_test("pkg/math_test.go"));
        assert!(roots.is_test("web/app.spec.ts"));
        assert!(!roots.is_test("target/foo_test.go"));
        assert_eq!(roots.excluded_globs(), vec!["/target"]);
    }

    #[test]
    fn test_file_names() {
        for name in ["a_test.go", "test_x.py", "x_test.py", "conftest.py", "a.test.ts", "b.spec.jsx", "c.test.mjs"] {
            assert!(is_test_file_name(name), "{name}");
        }
        for name in ["test.ts", "spec.js", "latest.go", "contest.py", "a.test.rs", "testing.py", "x.spec"] {
            assert!(!is_test_file_name(name), "{name}");
        }
    }

    #[test]
    fn normalize_paths() {
        assert_eq!(normalize("./a/b/"), "a/b");
        assert_eq!(normalize("\\a\\b"), "a/b");
        assert_eq!(normalize("."), "");
        assert_eq!(normalize("/"), "");
    }
}
