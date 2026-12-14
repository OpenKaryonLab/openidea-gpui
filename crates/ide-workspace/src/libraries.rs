//! Which files belong to a project's external libraries: the one rule the Project view and the
//! documents follow, so a library file is read-only however it is reached.

use std::path::{Path, PathBuf};

/// The folders of a project's external libraries, with links resolved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryRoots(Vec<PathBuf>);

impl LibraryRoots {
    /// `libraries` as External Libraries lists them, for the project with the folders `project`.
    /// What the project develops itself is never a library: a library folder that is a link to a
    /// folder of the project outside `node_modules` (a workspace package `node_modules` links to),
    /// and one that holds the project.
    pub fn new(project: &[PathBuf], libraries: impl IntoIterator<Item = PathBuf>) -> Self {
        let project: Vec<PathBuf> = project.iter().map(|p| resolve(p)).collect();
        let mut roots: Vec<PathBuf> = libraries
            .into_iter()
            .filter_map(|lib| {
                let real = resolve(&lib);
                let holds_project = project.iter().any(|p| p.starts_with(&real));
                let own = is_link(&lib, &real) && project.iter().any(|p| outside_node_modules(p, &real));
                (!holds_project && !own).then_some(real)
            })
            .collect();
        roots.sort();
        roots.dedup();
        Self(roots)
    }

    /// Whether `path`, with links resolved, is in one of the libraries.
    pub fn contains(&self, path: &Path) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let real = resolve(path);
        self.0.iter().any(|root| real.starts_with(root))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// `real` is inside `project` and not in a `node_modules` folder of it.
fn outside_node_modules(project: &Path, real: &Path) -> bool {
    real.strip_prefix(project).is_ok_and(|rest| !rest.components().any(|c| c.as_os_str() == "node_modules"))
}

/// `path` itself is a link (or a junction): resolved, it is not where its folder says.
fn is_link(path: &Path, real: &Path) -> bool {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => resolve(parent).join(name) != real,
        _ => false,
    }
}

/// `path` with links resolved, through its nearest existing ancestor when it does not exist.
fn resolve(path: &Path) -> PathBuf {
    for ancestor in path.ancestors() {
        if let Ok(real) = dunce::canonicalize(ancestor) {
            return match path.strip_prefix(ancestor) {
                Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
                _ => real,
            };
        }
    }
    path.to_path_buf()
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_workspace_package_that_node_modules_links_to_is_the_projects_own() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("mono");
        let a = root.join("packages/a");
        std::fs::create_dir_all(a.join("src")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/@mono")).unwrap();
        symlink(&a, root.join("node_modules/@mono/a")).unwrap();
        // pnpm: the dependency links into its store inside node_modules.
        let store = root.join("node_modules/.pnpm/lodash@4.17.21/node_modules/lodash");
        std::fs::create_dir_all(&store).unwrap();
        symlink(&store, root.join("node_modules/lodash")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/plain")).unwrap();

        let libs = LibraryRoots::new(
            std::slice::from_ref(&root),
            ["@mono/a", "lodash", "plain"].map(|d| root.join("node_modules").join(d)),
        );
        assert!(!libs.contains(&a.join("src/index.ts")));
        assert!(!libs.contains(&root.join("node_modules/@mono/a/src/index.ts")));
        assert!(libs.contains(&root.join("node_modules/lodash/index.d.ts")));
        assert!(libs.contains(&store.join("index.d.ts")));
        assert!(libs.contains(&root.join("node_modules/plain/index.d.ts")));
        assert!(libs.contains(&root.join("node_modules/plain/new.d.ts")), "a file not yet on disk");
        assert!(!libs.contains(&root.join("src/main.ts")));
    }

    #[test]
    fn a_library_that_holds_the_project_or_lies_outside_it_through_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = tmp.path().join("cache");
        let project = cache.join("std/library");
        std::fs::create_dir_all(&project).unwrap();
        let elsewhere = tmp.path().join("disk/registry");
        std::fs::create_dir_all(elsewhere.join("serde")).unwrap();
        symlink(&elsewhere, tmp.path().join("registry")).unwrap();
        let link = tmp.path().join("linked-serde");
        symlink(elsewhere.join("serde"), &link).unwrap();

        let libs = LibraryRoots::new(
            std::slice::from_ref(&project),
            [cache.join("std"), tmp.path().join("registry/serde"), link.clone()],
        );
        assert!(!libs.contains(&project.join("core/src/lib.rs")), "the project's own folder is never a library");
        assert!(libs.contains(&elsewhere.join("serde/src/lib.rs")));
        assert!(libs.contains(&link.join("src/lib.rs")), "a link to a folder outside the project is a library");
        assert!(LibraryRoots::default().is_empty() && !LibraryRoots::default().contains(&project));
    }
}
