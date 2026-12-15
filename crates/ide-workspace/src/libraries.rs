//! Which files belong to a project's external libraries: the one rule the Project view and the
//! documents follow, so a library file is read-only however it is reached.

use std::path::{Path, PathBuf};

/// The folders of a project's external libraries, with links resolved.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LibraryRoots(Vec<PathBuf>);

impl LibraryRoots {
    /// `libraries` as External Libraries lists them, for the project with the folders `project`.
    /// What the user develops is never a library: a library folder that holds the project, a package
    /// `node_modules` links to outside a `node_modules` folder (a workspace package, also one outside
    /// the opened folder, `npm link`, a `file:` or `link:` dependency), and any other library folder
    /// that is a link into the project outside `node_modules`. Package stores (pnpm, Bun, Yarn's pnpm
    /// linker) keep their packages in a `node_modules` folder.
    pub fn new(project: &[PathBuf], libraries: impl IntoIterator<Item = PathBuf>) -> Self {
        let project: Vec<PathBuf> = project.iter().map(|p| resolve(p)).collect();
        let mut roots: Vec<PathBuf> = libraries
            .into_iter()
            .filter_map(|lib| {
                let real = resolve(&lib);
                let holds_project = project.iter().any(|p| p.starts_with(&real));
                let own = is_link(&lib, &real)
                    && !in_node_modules(&project, &real)
                    && (has_node_modules(&lib) || project.iter().any(|p| real.starts_with(p)));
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

fn has_node_modules(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == "node_modules")
}

/// `real` is in a `node_modules` folder: below each project folder that holds it, or anywhere when none does.
fn in_node_modules(project: &[PathBuf], real: &Path) -> bool {
    let mut below = project.iter().filter_map(|p| real.strip_prefix(p).ok()).peekable();
    if below.peek().is_none() {
        return has_node_modules(real);
    }
    below.all(has_node_modules)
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
    fn a_package_linked_into_node_modules_from_outside_a_node_modules_folder_is_the_users_own() {
        let tmp = tempfile::tempdir().unwrap();
        let mono = tmp.path().join("mono");
        let (app, lib) = (mono.join("packages/app"), mono.join("packages/lib"));
        let tool = tmp.path().join("src/tool");
        let global = tmp.path().join("prefix/lib/node_modules");
        let store = tmp.path().join("store/links/y/1.0.0/h/node_modules/y");
        for dir in [&app, &lib, &tool, &global.join("installed"), &store] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let modules = mono.join("node_modules");
        std::fs::create_dir_all(modules.join("@mono")).unwrap();
        // A workspace package of the monorepo, with only `packages/app` open.
        symlink(&lib, modules.join("@mono/lib")).unwrap();
        // `npm link tool`: through the global prefix to the user's checkout.
        symlink(&tool, global.join("tool")).unwrap();
        symlink(global.join("tool"), modules.join("tool")).unwrap();
        // A package installed globally and linked, and one in pnpm's global virtual store.
        symlink(global.join("installed"), modules.join("installed")).unwrap();
        symlink(&store, modules.join("y")).unwrap();

        let libs = LibraryRoots::new(
            std::slice::from_ref(&app),
            ["@mono/lib", "tool", "installed", "y"].map(|d| modules.join(d)),
        );
        assert!(!libs.contains(&lib.join("src/index.ts")), "a workspace package outside the opened folder");
        assert!(!libs.contains(&modules.join("@mono/lib/src/index.ts")));
        assert!(!libs.contains(&tool.join("index.js")), "an `npm link` checkout");
        assert!(libs.contains(&global.join("installed/index.js")));
        assert!(libs.contains(&modules.join("y/index.js")), "a package store's package");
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
        assert!(
            libs.contains(&link.join("src/lib.rs")),
            "outside node_modules, a link out of the project is a library"
        );
        assert!(LibraryRoots::default().is_empty() && !LibraryRoots::default().contains(&project));
    }
}
