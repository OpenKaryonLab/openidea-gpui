//! Flatten Packages: every package below a Java, Kotlin, Scala or Groovy source root is one row with its qualified
//! name, a child of the root. Folders whose names cannot be package names (`META-INF`) stay below the package that
//! holds them.

use super::*;

/// Whether a folder of this name can be a package.
fn package_name(name: &str) -> bool {
    let mut chars = name.chars();
    let start = |c: char| c.is_alphabetic() || c == '_' || c == '$';
    chars.next().is_some_and(start) && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// The source and test roots whose folders are packages: those named after a JVM language and those of a Maven or
/// Gradle module.
pub(super) fn is_jvm_root(root: &SourceFolder) -> bool {
    let build = |file: &str| {
        let name = file.rsplit('/').next().unwrap_or(file);
        name == "pom.xml" || name.starts_with("build.gradle") || name.starts_with("settings.gradle")
    };
    let named = root.path.rsplit('/').next().is_some_and(|n| JVM_SOURCES.contains(&n));
    matches!(root.kind, RootKind::Source | RootKind::Test)
        && !root.path.is_empty()
        && (named || root.detected_from.as_deref().is_some_and(build))
}

impl Tree {
    fn flattens(&self) -> bool {
        self.flatten && !self.panes.is_active()
    }

    pub(super) fn flat_root(&self, dir: &Path) -> bool {
        let rel = self.relative(dir);
        self.roots.iter().any(|r| r.path == rel && is_jvm_root(r))
    }

    fn is_package(&self, entry: &FileEntry) -> bool {
        entry.kind == EntryKind::Dir && package_name(&entry.name) && {
            let rel = self.relative(&entry.path);
            !self.roots.iter().any(|r| r.path == rel)
        }
    }

    /// The flattened source root whose package the folder `dir` is; the root itself is its own.
    fn flat_root_above<'a>(&self, dir: &'a Path) -> Option<&'a Path> {
        for up in dir.ancestors() {
            let rel = self.relative(up);
            if let Some(root) = self.roots.iter().find(|r| r.path == rel && !r.path.is_empty()) {
                return is_jvm_root(root).then_some(up);
            }
            if !up.file_name().is_some_and(|n| package_name(&n.to_string_lossy())) {
                return None;
            }
        }
        None
    }

    /// Whether the package folder `entry` has its own row under the source root instead of one in `dir`.
    pub(super) fn listed_flat(&self, dir: &Path, entry: &FileEntry) -> bool {
        self.flattens() && self.is_package(entry) && self.flat_root_above(dir).is_some()
    }

    /// The packages below the source root `dir` with their qualified names; one that only holds other packages is
    /// left out with Compact Middle Packages, and so is one not read yet.
    pub(super) fn flat_packages(&self, dir: &Path) -> Vec<(String, &FileEntry)> {
        let mut found = Vec::new();
        if self.flattens() && self.flat_root(dir) {
            self.collect_packages(dir, "", &mut found);
        }
        found
    }

    fn collect_packages<'a>(&'a self, dir: &Path, prefix: &str, found: &mut Vec<(String, &'a FileEntry)>) {
        for entry in self.shown(dir).filter(|e| self.is_package(e)) {
            let name = format!("{prefix}{}", entry.name);
            let read = self.children.contains_key(&*entry.path);
            let middle =
                self.shown(&entry.path).next().is_some() && self.shown(&entry.path).all(|e| self.is_package(e));
            let waits = self.inline.as_ref().is_some_and(|i| *i.dir == *entry.path);
            if !self.compact || waits || read && !middle {
                found.push((name.clone(), entry));
            }
            self.collect_packages(&entry.path, &format!("{name}."), found);
        }
    }

    /// The packages to read for the rows of an open source root: all below `dir` that were not read.
    pub(super) fn unread_packages(&self, dir: &Path) -> Vec<PathBuf> {
        if !self.flattens() || !self.flat_root_above(dir).is_some_and(|root| self.expanded.contains(root)) {
            return Vec::new();
        }
        let packages = self.shown(dir).filter(|e| self.is_package(e) && !self.children.contains_key(&*e.path));
        packages.map(|e| e.path.to_path_buf()).collect()
    }

    /// Reads the packages of the open source roots, after the roots or the option changed.
    pub(super) fn read_flat_packages(&mut self, cx: &mut Context<Self>) {
        let unread: Vec<PathBuf> = self.children.keys().flat_map(|dir| self.unread_packages(dir)).collect();
        if !unread.is_empty() {
            self.load_all(unread, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn only_the_roots_of_jvm_modules_have_packages() {
        let root = |path: &str, kind, from: Option<&str>| {
            let from = from.map(str::to_owned);
            is_jvm_root(&SourceFolder { path: path.into(), kind, detected_from: from })
        };
        assert!(root("src/main/java", RootKind::Source, None));
        assert!(root("app/src", RootKind::Test, Some("app/build.gradle.kts")));
        assert!(root("src", RootKind::Source, Some("pom.xml")));
        assert!(!root("src", RootKind::Source, Some("package.json")));
        assert!(!root("src/main/resources", RootKind::Resources, Some("pom.xml")));
        assert!(package_name("été_1") && !package_name("META-INF") && !package_name("1a") && !package_name(""));
    }
}
