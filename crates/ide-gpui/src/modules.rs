//! Module roots of the project tree: the folders of a build's modules that lie outside the project folder.

use std::path::{Component, Path, PathBuf};

/// `base/rel` with `.` and `..` resolved by name (the folders need not exist).
pub fn join_clean(base: &Path, rel: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in base.join(rel).components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

/// The top-level module folders beside the project folder: outside it, existing, not inside another one, once each.
pub fn outside_roots(root: &Path, dirs: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut outside: Vec<PathBuf> = dirs.into_iter().filter(|d| !d.starts_with(root) && d.is_dir()).collect();
    outside.sort();
    outside.dedup();
    let all = outside.clone();
    outside.retain(|d| !all.iter().any(|o| o != d && d.starts_with(o)));
    outside
}

/// The quoted entries of `members = [...]` in the `[workspace]` table of a `Cargo.toml`; globs are left out.
pub fn cargo_members(manifest: &str) -> Vec<String> {
    let Some(table) = manifest.split("[workspace]").nth(1) else { return Vec::new() };
    let table = table.split("\n[").next().unwrap_or(table);
    let start = table
        .match_indices("members")
        .find(|(i, _)| !table[..*i].ends_with(|c: char| c == '-' || c.is_alphanumeric() || c == '_'));
    let Some(list) = start.and_then(|(i, _)| table[i..].split_once('[')).and_then(|(_, r)| r.split_once(']')) else {
        return Vec::new();
    };
    list.0.split('"').skip(1).step_by(2).filter(|m| !m.contains(['*', '?'])).map(str::to_owned).collect()
}

/// The folders of the `use` directives of a `go.work`.
pub fn go_work_uses(work: &str) -> Vec<String> {
    let mut uses = Vec::new();
    let mut block = false;
    for line in work.lines().map(|l| l.split("//").next().unwrap_or("").trim()) {
        if block {
            if line == ")" {
                block = false;
            } else if !line.is_empty() {
                uses.push(line.trim_matches('"').to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("use") {
            let rest = rest.trim();
            if rest == "(" {
                block = true;
            } else if !rest.is_empty() {
                uses.push(rest.trim_matches('"').to_owned());
            }
        }
    }
    uses
}

/// Every module folder the host knows for `root`: attached projects, Gradle and Maven modules, Cargo and Go workspace members.
pub fn module_dirs(
    host: &ide_host::Host,
    root: &Path,
    build: Option<&ide_build::BuildModel>,
    attached: Vec<PathBuf>,
) -> Vec<PathBuf> {
    let mut dirs = attached;
    if let Some(build) = build {
        dirs.extend(build.gradle.iter().flat_map(|g| g.projects.iter().map(|p| join_clean(root, &p.dir))));
        dirs.extend(build.maven.iter().flat_map(|m| m.projects.iter().map(|p| join_clean(root, &p.dir))));
    }
    if let Ok(manifest) = crate::backend::read_text(host, &root.join("Cargo.toml")) {
        dirs.extend(cargo_members(&manifest).iter().map(|m| join_clean(root, m)));
    }
    if let Ok(work) = crate::backend::read_text(host, &root.join("go.work")) {
        dirs.extend(go_work_uses(&work).iter().map(|m| join_clean(root, m)));
    }
    outside_roots(root, dirs)
}

/// The registry packages `(name, version)` of a `Cargo.lock`; path and git packages have no `source = "registry+..."`.
pub fn cargo_lock_packages(lock: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    for block in lock.split("[[package]]").skip(1) {
        let value = |key: &str| {
            block
                .lines()
                .find_map(|l| l.strip_prefix(key)?.trim_start().strip_prefix('='))
                .map(|v| v.trim().trim_matches('"').to_owned())
        };
        if let (Some(name), Some(version), Some(source)) = (value("name"), value("version"), value("source"))
            && source.starts_with("registry+")
        {
            found.push((name, version));
        }
    }
    found
}

/// The unpacked sources of `packages` under `registry/src/*` of a cargo home, those that exist.
pub fn registry_sources(cargo_home: &Path, packages: &[(String, String)]) -> Vec<PathBuf> {
    let Ok(registries) = std::fs::read_dir(cargo_home.join("registry/src")) else { return Vec::new() };
    let registries: Vec<PathBuf> = registries.flatten().map(|e| e.path()).collect();
    let mut dirs: Vec<PathBuf> = packages
        .iter()
        .flat_map(|(name, version)| registries.iter().map(move |r| r.join(format!("{name}-{version}"))))
        .filter(|d| d.is_dir())
        .collect();
    dirs.sort();
    dirs
}

/// The standard library sources (`rust-src` component) of the default toolchain of `settings.toml`, else of every installed one.
pub fn rust_std_sources(rustup_home: &Path) -> Vec<PathBuf> {
    let default = std::fs::read_to_string(rustup_home.join("settings.toml")).ok().and_then(|s| {
        s.lines().find_map(|l| {
            l.strip_prefix("default_toolchain")?
                .trim_start()
                .strip_prefix('=')
                .map(|v| v.trim().trim_matches('"').to_owned())
        })
    });
    let Ok(toolchains) = std::fs::read_dir(rustup_home.join("toolchains")) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = toolchains
        .flatten()
        .filter(|t| default.as_deref().is_none_or(|d| t.file_name().to_string_lossy() == d))
        .map(|t| t.path().join("lib/rustlib/src/rust/library"))
        .filter(|d| d.is_dir())
        .collect();
    dirs.sort();
    dirs
}

/// The std sources inside a toolchain sysroot, when the `rust-src` component is installed there.
pub fn std_library_in(sysroot: &Path) -> Option<PathBuf> {
    Some(sysroot.join("lib/rustlib/src/rust/library")).filter(|d| d.is_dir())
}

/// The toolchain a project pins: `channel` of `rust-toolchain.toml` or the legacy `rust-toolchain`. A `path` is never followed.
fn pinned_toolchain(root: &Path) -> Option<String> {
    ["rust-toolchain.toml", "rust-toolchain"].iter().find_map(|f| {
        let text = std::fs::read_to_string(root.join(f)).ok()?;
        let name = text
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim())
            .find_map(|l| {
                l.strip_prefix("channel")?
                    .trim_start()
                    .strip_prefix('=')
                    .map(|v| v.trim().trim_matches(['"', '\'']).to_owned())
            })
            .or_else(|| {
                let first = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))?;
                (!first.contains(['=', '[', ' '])).then(|| first.to_owned())
            })?;
        name.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)).then_some(name)
    })
}

/// The std sources of a `rustc` found on `path` that is not a rustup proxy (a standalone install). Nothing is executed.
fn standalone_rust_std(path: &std::ffi::OsStr) -> Option<PathBuf> {
    let found = ide_core::process::find_executable("rustc", path)?;
    let real = found.canonicalize().ok()?;
    let proxy =
        real.file_stem().is_some_and(|n| n == "rustup") || found.parent().is_some_and(|d| d.join("rustup").is_file());
    if proxy {
        return None;
    }
    std_library_in(real.parent()?.parent()?)
}

/// The std sources of the toolchain the project pins, else the rustup default, else every installed one. Nothing is executed.
fn rust_std_for_project(root: &Path, rustup_home: Option<&Path>, path: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    if let Some(std) = path.and_then(standalone_rust_std) {
        return vec![std];
    }
    let (Some(pinned), Some(home)) = (pinned_toolchain(root), rustup_home) else {
        return rustup_home.map(rust_std_sources).unwrap_or_default();
    };
    let Ok(toolchains) = std::fs::read_dir(home.join("toolchains")) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = toolchains
        .flatten()
        .filter(|t| {
            let name = t.file_name().to_string_lossy().into_owned();
            name == pinned || name.starts_with(&format!("{pinned}-"))
        })
        .filter_map(|t| std_library_in(&t.path()))
        .collect();
    dirs.sort();
    dirs
}

/// The module folders of a `go.sum` inside the module cache; capitals are escaped as `!` and the lower letter.
pub fn go_module_dirs(mod_cache: &Path, go_sum: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = go_sum
        .lines()
        .filter_map(|l| {
            let mut parts = l.split_whitespace();
            let (module, version) = (parts.next()?, parts.next()?.trim_end_matches("/go.mod"));
            let escaped: String = module
                .chars()
                .flat_map(|c| if c.is_ascii_uppercase() { vec!['!', c.to_ascii_lowercase()] } else { vec![c] })
                .collect();
            Some(mod_cache.join(format!("{escaped}@{version}")))
        })
        .filter(|d| d.is_dir())
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

/// A resolved dependency of a Swift package: its folder and the name it is shown with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwiftDependency {
    pub dir: PathBuf,
    pub label: String,
    /// The user's own package, never read-only: a local path dependency or one being edited.
    pub local: bool,
}

/// `1.8.2`, else the branch, else the short revision of a pin's or checkout's state.
fn swift_version(state: &serde_json::Value) -> Option<String> {
    let text = |k: &str| state.get(k).and_then(serde_json::Value::as_str).filter(|s| !s.is_empty());
    text("version")
        .or_else(|| text("branch"))
        .map(str::to_owned)
        .or_else(|| text("revision").map(|r| r.chars().take(7).collect()))
}

fn swift_label(name: &str, version: Option<String>) -> String {
    match version {
        Some(v) => format!("{name} {v}"),
        None => name.to_owned(),
    }
}

/// The last path segment of a repository URL or path without `.git`: the folder SwiftPM checks it out to.
fn swift_repository_name(location: &str) -> &str {
    let last = location.trim_end_matches('/').rsplit(['/', ':']).next().unwrap_or(location);
    last.strip_suffix(".git").unwrap_or(last)
}

/// The dependencies of `.build/workspace-state.json`: checkouts in `.build/checkouts`, local path
/// dependencies where `Package.swift` points, packages being edited in `Packages`.
pub fn swift_workspace_dependencies(package: &Path, state: &str) -> Vec<SwiftDependency> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(state) else { return Vec::new() };
    let deps = v.pointer("/object/dependencies").and_then(serde_json::Value::as_array);
    deps.into_iter()
        .flatten()
        .filter_map(|d| {
            let reference = d.get("packageRef")?;
            let name = reference.get("name").or_else(|| reference.get("identity"))?.as_str()?;
            let subpath = d.get("subpath").and_then(serde_json::Value::as_str).unwrap_or(name);
            let state = d.get("state")?;
            let path = state.get("path").and_then(serde_json::Value::as_str).map(PathBuf::from);
            let kind = state.get("name")?.as_str()?;
            let (dir, version) = match kind {
                "sourceControlCheckout" => {
                    (package.join(".build/checkouts").join(subpath), state.get("checkoutState").and_then(swift_version))
                }
                "fileSystem" => (path?, None),
                "edited" => (path.unwrap_or_else(|| package.join("Packages").join(subpath)), Some("edited".into())),
                "registryDownload" => {
                    let version = state.get("version").and_then(serde_json::Value::as_str)?;
                    (
                        package.join(".build/registry/downloads").join(subpath.replace('.', "/")).join(version),
                        Some(version.into()),
                    )
                }
                _ => return None,
            };
            let local = matches!(kind, "fileSystem" | "edited");
            Some(SwiftDependency { dir, label: swift_label(name, version), local })
        })
        .collect()
}

/// The pins of a `Package.resolved` (versions 1 to 3) and their checkouts in `.build/checkouts`.
pub fn swift_resolved_dependencies(package: &Path, resolved: &str) -> Vec<SwiftDependency> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(resolved) else { return Vec::new() };
    let pins = v.get("pins").or_else(|| v.pointer("/object/pins")).and_then(serde_json::Value::as_array);
    pins.into_iter()
        .flatten()
        .filter_map(|p| {
            let text = |k: &str| p.get(k).and_then(serde_json::Value::as_str);
            let location = text("location").or_else(|| text("repositoryURL"))?;
            let name = text("package").unwrap_or_else(|| swift_repository_name(location));
            let dir = package.join(".build/checkouts").join(swift_repository_name(location));
            let label = swift_label(name, p.get("state").and_then(swift_version));
            Some(SwiftDependency { dir, label, local: false })
        })
        .collect()
}

/// Resolved dependencies of the project's Swift packages, from workspace state or Package.resolved.
pub fn swift_dependencies(root: &Path) -> Vec<SwiftDependency> {
    swift_dependencies_in(root, &[])
}

fn swift_dependencies_in(root: &Path, resolved: &[PathBuf]) -> Vec<SwiftDependency> {
    use ide_core::project_roots::{SEARCH_DEPTH, discover_matching};
    let is_package = |d: &Path| d.join("Package.swift").is_file();
    let mut packages = discover_matching(root, SEARCH_DEPTH, false, is_package);
    // Resolve and Update also work on a manifest deeper than the normal search.
    packages.extend(resolved.iter().filter(|d| d.starts_with(root) && is_package(d)).cloned());
    packages.sort();
    packages.dedup();
    let mut deps: Vec<SwiftDependency> = packages
        .iter()
        .flat_map(|p| match std::fs::read_to_string(p.join(".build/workspace-state.json")) {
            Ok(state) => swift_workspace_dependencies(p, &state),
            Err(_) => std::fs::read_to_string(p.join("Package.resolved"))
                .map(|r| swift_resolved_dependencies(p, &r))
                .unwrap_or_default(),
        })
        // A path dependency in the project is in the tree already.
        .filter(|d| {
            d.dir.is_dir() && (d.dir.components().any(|c| c.as_os_str() == ".build") || !d.dir.starts_with(root))
        })
        .collect();
    deps.sort_by(|a, b| a.dir.cmp(&b.dir));
    deps.dedup_by(|a, b| a.dir == b.dir);
    deps
}

/// The jars of Maven and Gradle dependencies in their caches, those that exist.
pub fn dependency_jars(
    deps: &[ide_build::DependencyCoordinate],
    maven_repo: &Path,
    gradle_home: &Path,
) -> Vec<PathBuf> {
    let mut jars = Vec::new();
    for d in deps {
        let jar = format!("{}-{}.jar", d.artifact_id, d.version);
        if d.gradle {
            let versions =
                gradle_home.join("caches/modules-2/files-2.1").join(&d.group_id).join(&d.artifact_id).join(&d.version);
            let Ok(hashes) = std::fs::read_dir(versions) else { continue };
            jars.extend(hashes.flatten().map(|h| h.path().join(&jar)).filter(|j| j.is_file()));
        } else {
            let at = d
                .group_id
                .split('.')
                .fold(maven_repo.to_path_buf(), |p, g| p.join(g))
                .join(&d.artifact_id)
                .join(&d.version)
                .join(&jar);
            if at.is_file() {
                jars.push(at);
            }
        }
    }
    jars.sort();
    jars.dedup();
    jars
}

fn env_dir(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).or_else(|| dirs::home_dir().map(|h| h.join(fallback)))
}

/// The cache folders the library roots are read from.
#[derive(Clone, Default)]
pub struct Caches {
    pub cargo_home: Option<PathBuf>,
    pub rustup_home: Option<PathBuf>,
    pub go_mod_cache: Option<PathBuf>,
    pub gradle_home: Option<PathBuf>,
    /// The `PATH` the project's tools see; the host's when unset.
    pub path: Option<std::ffi::OsString>,
    /// Where the project's last Gradle dependency reports are kept.
    pub build_cache: Option<PathBuf>,
    /// The resolved test classpath of each Gradle module, from the project's Java server.
    pub classpaths: std::collections::HashMap<PathBuf, Vec<PathBuf>>,
}

impl Caches {
    pub fn from_env() -> Self {
        Self {
            cargo_home: env_dir("CARGO_HOME", ".cargo"),
            rustup_home: env_dir("RUSTUP_HOME", ".rustup"),
            go_mod_cache: std::env::var_os("GOMODCACHE")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("GOPATH").map(|p| PathBuf::from(p).join("pkg/mod")))
                .or_else(|| dirs::home_dir().map(|h| h.join("go/pkg/mod"))),
            gradle_home: env_dir("GRADLE_USER_HOME", ".gradle"),
            path: None,
            build_cache: None,
            classpaths: Default::default(),
        }
    }
}

/// The library roots of `root`: crate sources of its `Cargo.lock`, the Rust std sources, Go modules of its `go.sum`, Gradle and Maven jars,
/// Swift package dependencies.
pub fn library_roots(root: &Path, build: Option<&ide_build::BuildModel>, caches: &Caches) -> Vec<PathBuf> {
    libraries(root, build, caches, &[]).0
}

/// A manifest or lock file the libraries come from exists but cannot be read or parsed: the scan finds
/// none of its libraries then, which says nothing about the dependencies.
pub fn manifests_unreadable(root: &Path) -> bool {
    let unreadable = |name: &str, parses: fn(&str) -> bool| {
        let path = root.join(name);
        path.exists() && !std::fs::read_to_string(path).is_ok_and(|text| parses(&text))
    };
    unreadable("package.json", |t| serde_json::from_str::<serde_json::Value>(t).is_ok())
        || unreadable("Cargo.lock", |t| toml::from_str::<toml::Value>(t).is_ok())
}

/// The library roots with their names, and the folders among them the user develops (Swift local packages):
/// listed with the libraries, but not read-only.
pub fn libraries(
    root: &Path,
    build: Option<&ide_build::BuildModel>,
    caches: &Caches,
    resolved: &[PathBuf],
) -> (Vec<PathBuf>, std::collections::HashMap<PathBuf, String>, Vec<PathBuf>) {
    let mut libs = Vec::new();
    if let (Ok(lock), Some(home)) = (std::fs::read_to_string(root.join("Cargo.lock")), &caches.cargo_home) {
        libs.extend(registry_sources(home, &cargo_lock_packages(&lock)));
    }
    if root.join("Cargo.toml").is_file() || root.join("Cargo.lock").is_file() {
        let path = caches.path.clone().or_else(|| ide_core::process::host_var_os_in(root, "PATH"));
        libs.extend(rust_std_for_project(root, caches.rustup_home.as_deref(), path.as_deref()));
    }
    if let Ok(sum) = std::fs::read_to_string(root.join("go.sum")) {
        libs.extend(caches.go_mod_cache.iter().flat_map(|c| go_module_dirs(c, &sum)));
    }
    if let Some(build) = build {
        let deps = ide_build::dependency_coordinates_with_classpaths(
            root,
            build,
            caches.build_cache.as_deref().unwrap_or(Path::new("")),
            &caches.classpaths,
        );
        let maven = ide_build::maven::local_repository_for(&[]);
        libs.extend(dependency_jars(
            &deps,
            maven.as_deref().unwrap_or(Path::new("")),
            &caches.gradle_home.clone().unwrap_or_default(),
        ));
    }
    let swift = swift_dependencies_in(root, resolved);
    let local = swift.iter().filter(|d| d.local).map(|d| d.dir.clone()).collect();
    let swift = swift.into_iter().map(|d| (d.dir, d.label));
    let mut names = std::collections::HashMap::new();
    for (dir, label) in swift.chain(node_dependencies(root, caches.path.as_deref())) {
        names.insert(dir.clone(), label);
        libs.push(dir);
    }
    (libs, names, local)
}

/// A JavaScript project's libraries (`ide-sdk` `node_libraries`): Node.js Core (`@types/node`, installed in the
/// project or beside the runtime) first, then the `node_modules` folder of each direct dependency, with their names.
pub fn node_dependencies(root: &Path, path: Option<&std::ffi::OsStr>) -> Vec<(PathBuf, String)> {
    if !root.join("package.json").is_file() {
        return Vec::new();
    }
    let node = path
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .map(|d| d.join(if cfg!(windows) { "node.exe" } else { "node" }))
        .find(|n| n.is_file());
    ide_sdk::libraries::node_libraries(root, node.as_deref())
        .into_iter()
        .flat_map(|g| {
            let core = g.kind == "nodeCore";
            g.roots
                .into_iter()
                .map(move |r| (r.path.to_path_buf(), if core { "Node.js Core".to_owned() } else { r.name }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn cargo_members_are_the_quoted_names_without_globs() {
        let toml = "[package]\nname=\"x\"\n[workspace]\nresolver = \"2\"\nmembers = [\n  \"app\", # the app\n  \"../shared\",\n  \"crates/*\",\n]\n[dependencies]\nmembers = [\"no\"]\n";
        assert_eq!(cargo_members(toml), ["app", "../shared"]);
        assert_eq!(cargo_members("[workspace]\ndefault-members = [\"x\"]\nmembers = [\"a\"]\n"), ["a"]);
        assert!(cargo_members("[package]\nname = \"x\"\n").is_empty());
    }

    #[test]
    fn package_resolved_versions_one_to_three() {
        let p = Path::new("/w/App");
        let v1 = r#"{"object":{"pins":[{"package":"ArgumentParser","repositoryURL":"https://github.com/apple/swift-argument-parser.git",
            "state":{"branch":null,"revision":"6a52f3251125d74daf04fcbd5e6f08a75d074382","version":"1.2.0"}}]},"version":1}"#;
        let v2 = r#"{"pins":[{"identity":"swift-argument-parser","kind":"remoteSourceControl","location":"https://github.com/apple/swift-argument-parser",
            "state":{"revision":"6a52f3251125d74daf04fcbd5e6f08a75d074382","version":"1.8.2"}}],"version":2}"#;
        let v3 = r#"{"originHash":"ab","pins":[{"identity":"swift-log","kind":"remoteSourceControl","location":"git@github.com:apple/swift-log.git",
            "state":{"branch":"main","revision":"6a52f3251125d74daf04fcbd5e6f08a75d074382"}},
            {"identity":"pinned","kind":"remoteSourceControl","location":"https://example.com/pinned","state":{"revision":"0123456789abcdef"}}],"version":3}"#;
        let found =
            |text: &str| swift_resolved_dependencies(p, text).into_iter().map(|d| (d.dir, d.label)).collect::<Vec<_>>();
        let checkout = |name: &str| PathBuf::from(format!("/w/App/.build/checkouts/{name}"));
        assert_eq!(found(v1), [(checkout("swift-argument-parser"), "ArgumentParser 1.2.0".to_owned())]);
        assert_eq!(found(v2), [(checkout("swift-argument-parser"), "swift-argument-parser 1.8.2".to_owned())]);
        assert_eq!(
            found(v3),
            [(checkout("swift-log"), "swift-log main".to_owned()), (checkout("pinned"), "pinned 0123456".to_owned())]
        );
        assert!(found("not json").is_empty());
    }

    // `.build/workspace-state.json` of `swift package resolve` (Swift 6.2.4).
    #[test]
    fn swift_workspace_state_has_checkouts_and_path_dependencies() {
        let state = r#"{"object":{"artifacts":[],"dependencies":[
            {"basedOn":null,"packageRef":{"identity":"lib","kind":"fileSystem","location":"/w/Lib","name":"Lib"},
             "state":{"name":"fileSystem","path":"/w/Lib"},"subpath":"lib"},
            {"basedOn":null,"packageRef":{"identity":"swift-argument-parser","kind":"remoteSourceControl",
             "location":"https://github.com/apple/swift-argument-parser","name":"swift-argument-parser"},
             "state":{"checkoutState":{"revision":"6a52f3251125d74daf04fcbd5e6f08a75d074382","version":"1.8.2"},"name":"sourceControlCheckout"},
             "subpath":"swift-argument-parser"}],"prebuilts":[]},"version":7}"#;
        let deps = swift_workspace_dependencies(Path::new("/w/App"), state);
        assert_eq!(
            deps,
            [
                SwiftDependency { dir: "/w/Lib".into(), label: "Lib".into(), local: true },
                SwiftDependency {
                    dir: "/w/App/.build/checkouts/swift-argument-parser".into(),
                    label: "swift-argument-parser 1.8.2".into(),
                    local: false,
                },
            ]
        );
    }

    #[test]
    fn swift_dependencies_exist_and_leave_out_the_projects_own_packages() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("ws");
        for d in ["ws/App/.build/checkouts/swift-argument-parser", "ws/Lib", "Shared"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        for p in ["ws/App/Package.swift", "ws/Lib/Package.swift", "Shared/Package.swift"] {
            std::fs::write(base.join(p), "").unwrap();
        }
        let dep = |kind: &str, name: &str, path: &Path| {
            format!(
                r#"{{"packageRef":{{"identity":"{name}","kind":"{kind}","location":"x","name":"{name}"}},"state":{{"name":"fileSystem","path":{}}},"subpath":"{name}"}}"#,
                serde_json::Value::from(path.display().to_string())
            )
        };
        let state = format!(
            r#"{{"object":{{"dependencies":[{},{},{},{{"packageRef":{{"identity":"swift-argument-parser","name":"swift-argument-parser"}},
            "state":{{"name":"sourceControlCheckout","checkoutState":{{"version":"1.8.2"}}}},"subpath":"swift-argument-parser"}},
            {{"packageRef":{{"identity":"gone","name":"gone"}},"state":{{"name":"sourceControlCheckout","checkoutState":{{"version":"1.0.0"}}}},"subpath":"gone"}}]}},"version":7}}"#,
            dep("fileSystem", "Lib", &root.join("Lib")),
            dep("fileSystem", "Shared", &base.join("Shared")),
            dep("fileSystem", "Missing", &base.join("Missing")),
        );
        std::fs::create_dir_all(root.join("App/.build")).unwrap();
        std::fs::write(root.join("App/.build/workspace-state.json"), state).unwrap();
        let found: Vec<_> = swift_dependencies(&root).into_iter().map(|d| (d.dir, d.label)).collect();
        assert_eq!(
            found,
            [
                (base.join("Shared"), "Shared".to_owned()),
                (root.join("App/.build/checkouts/swift-argument-parser"), "swift-argument-parser 1.8.2".to_owned()),
            ]
        );
    }

    #[test]
    fn swift_local_packages_are_listed_with_the_libraries_but_stay_writable() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("ws");
        for d in ["ws/.build/checkouts/Kit", "Shared", "Edited"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        std::fs::write(root.join("Package.swift"), "").unwrap();
        let json_path = |p: PathBuf| serde_json::Value::from(p.display().to_string());
        let state = format!(
            r#"{{"object":{{"dependencies":[
            {{"packageRef":{{"identity":"shared","name":"Shared"}},"state":{{"name":"fileSystem","path":{}}},"subpath":"shared"}},
            {{"packageRef":{{"identity":"edited","name":"Edited"}},"state":{{"name":"edited","path":{}}},"subpath":"edited"}},
            {{"packageRef":{{"identity":"kit","name":"Kit"}},"state":{{"name":"sourceControlCheckout","checkoutState":{{"version":"1.0.0"}}}},"subpath":"Kit"}}]}},"version":7}}"#,
            json_path(base.join("Shared")),
            json_path(base.join("Edited")),
        );
        std::fs::write(root.join(".build/workspace-state.json"), state).unwrap();
        let (libs, _, local) = libraries(&root, None, &Caches::default(), &[]);
        assert!(libs.contains(&base.join("Shared")) && libs.contains(&base.join("Edited")), "{libs:?}");
        assert_eq!(local, [base.join("Edited"), base.join("Shared")]);
        let own: Vec<PathBuf> = std::iter::once(root.clone()).chain(local).collect();
        let roots = ide_workspace::LibraryRoots::new(&own, libs);
        assert!(!roots.contains(&base.join("Shared/Sources/Shared/a.swift")), "a local path dependency");
        assert!(!roots.contains(&base.join("Edited/Sources/Edited/a.swift")), "a package being edited");
        assert!(roots.contains(&root.join(".build/checkouts/Kit/Sources/Kit/a.swift")), "a checkout is a library");
    }

    #[test]
    fn swift_libraries_refresh_nested_manifests_including_one_beyond_the_search_depth() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("Package.swift"), "").unwrap();
        let ios = root.join("apps/ios");
        let deep = ios.join("tools/swift/extra");
        for package in [&ios, &deep] {
            std::fs::create_dir_all(package.join(".build/checkouts/Kit")).unwrap();
            std::fs::write(package.join("Package.swift"), "").unwrap();
            std::fs::write(
                package.join("Package.resolved"),
                r#"{"pins":[{"location":"https://example.org/Kit.git","state":{"version":"1.0.0"}}]}"#,
            )
            .unwrap();
        }
        let lib = |p: &Path| p.join(".build/checkouts/Kit");
        assert_eq!(library_roots(root, None, &Caches::default()), [lib(&ios)]);
        let (roots, names, local) = libraries(root, None, &Caches::default(), &[ios.clone(), deep.clone()]);
        assert_eq!(roots, [lib(&ios), lib(&deep)]);
        assert!(local.is_empty());
        assert_eq!(names[&lib(&deep)], "Kit 1.0.0");
    }

    #[test]
    fn go_work_uses_come_from_lines_and_blocks() {
        assert_eq!(
            go_work_uses("go 1.22\nuse ./shop\nuse (\n\t./tools // t\n\t../lib\n)\n"),
            ["./shop", "./tools", "../lib"]
        );
    }

    #[test]
    fn only_top_level_folders_outside_the_project_are_roots() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        for d in ["ws", "lib", "lib/inner"] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        let root = base.join("ws");
        let dirs = vec![
            join_clean(&root, "../lib/inner"),
            join_clean(&root, "../lib"),
            join_clean(&root, "../lib"),
            join_clean(&root, "app"),
            join_clean(&root, "../missing"),
            root.clone(),
        ];
        assert_eq!(outside_roots(&root, dirs), [base.join("lib")]);
    }

    #[test]
    fn library_roots_come_from_the_lock_files_and_the_caches() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let lock = "[[package]]\nname = \"serde\"\nversion = \"1.0.1\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n\n[[package]]\nname = \"mine\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"gone\"\nversion = \"2.0.0\"\nsource = \"registry+x\"\n";
        assert_eq!(
            cargo_lock_packages(lock),
            [("serde".to_owned(), "1.0.1".to_owned()), ("gone".to_owned(), "2.0.0".to_owned())]
        );
        std::fs::create_dir_all(base.join("cargo/registry/src/idx-1/serde-1.0.1")).unwrap();
        assert_eq!(
            registry_sources(&base.join("cargo"), &cargo_lock_packages(lock)),
            [base.join("cargo/registry/src/idx-1/serde-1.0.1")]
        );

        assert_eq!(std_library_in(&base.join("rustup/toolchains/stable")), None);
        std::fs::create_dir_all(base.join("rustup/toolchains/stable/lib/rustlib/src/rust/library")).unwrap();
        assert_eq!(
            std_library_in(&base.join("rustup/toolchains/stable")),
            Some(base.join("rustup/toolchains/stable/lib/rustlib/src/rust/library"))
        );
        assert_eq!(rust_std_sources(&base.join("rustup")).len(), 1);
        std::fs::create_dir_all(base.join("rustup/toolchains/nightly/lib/rustlib/src/rust/library")).unwrap();
        assert_eq!(rust_std_sources(&base.join("rustup")).len(), 2);
        std::fs::write(base.join("rustup/settings.toml"), "default_toolchain = \"stable\"\n").unwrap();
        assert_eq!(
            rust_std_sources(&base.join("rustup")),
            [base.join("rustup/toolchains/stable/lib/rustlib/src/rust/library")]
        );

        std::fs::create_dir_all(base.join("mod/github.com/!burnt!sushi/toml@v1.0.0")).unwrap();
        let sum = "github.com/BurntSushi/toml v1.0.0 h1:x=\ngithub.com/BurntSushi/toml v1.0.0/go.mod h1:y=\ngithub.com/none/x v1.0.0 h1:z=\n";
        assert_eq!(go_module_dirs(&base.join("mod"), sum), [base.join("mod/github.com/!burnt!sushi/toml@v1.0.0")]);

        let dep = |gradle| ide_build::DependencyCoordinate {
            gradle,
            group_id: "org.acme".into(),
            artifact_id: "lib".into(),
            version: "1.0".into(),
        };
        std::fs::create_dir_all(base.join("m2/org/acme/lib/1.0")).unwrap();
        std::fs::write(base.join("m2/org/acme/lib/1.0/lib-1.0.jar"), "").unwrap();
        std::fs::create_dir_all(base.join("gr/caches/modules-2/files-2.1/org.acme/lib/1.0/abc")).unwrap();
        std::fs::write(base.join("gr/caches/modules-2/files-2.1/org.acme/lib/1.0/abc/lib-1.0.jar"), "").unwrap();
        assert_eq!(
            dependency_jars(&[dep(false), dep(true)], &base.join("m2"), &base.join("gr")),
            [
                base.join("gr/caches/modules-2/files-2.1/org.acme/lib/1.0/abc/lib-1.0.jar"),
                base.join("m2/org/acme/lib/1.0/lib-1.0.jar")
            ]
        );
    }

    #[test]
    fn a_js_project_lists_node_js_core_and_its_installed_direct_dependencies() {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let root = base.join("app");
        let package = r#"{"name": "app", "dependencies": {"lodash": "^4.17.21", "missing": "1"},
            "devDependencies": {"@types/node": "^22", "jest": "^30"}, "peerDependencies": {"react": "*"}}"#;
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("package.json"), package).unwrap();
        for module in ["lodash", "@types/node", "jest", "react", "transitive"] {
            std::fs::create_dir_all(root.join("node_modules").join(module)).unwrap();
        }
        let modules = root.join("node_modules");
        let expected = [
            (modules.join("@types/node"), "Node.js Core".to_owned()),
            (modules.join("jest"), "jest".to_owned()),
            (modules.join("lodash"), "lodash".to_owned()),
            (modules.join("react"), "react".to_owned()),
        ];
        assert_eq!(node_dependencies(&root, None), expected);
        let roots = library_roots(&root, None, &Caches::default());
        assert_eq!(roots, expected.iter().map(|(dir, _)| dir.clone()).collect::<Vec<_>>());

        // Without its own @types/node, Node.js Core is the one installed beside the runtime on PATH.
        std::fs::remove_dir_all(modules.join("@types/node")).unwrap();
        let (bin, node, global) = if cfg!(windows) {
            ("node", "node.exe", "node/node_modules/@types/node")
        } else {
            ("node/bin", "node", "node/lib/node_modules/@types/node")
        };
        std::fs::create_dir_all(base.join(bin)).unwrap();
        std::fs::write(base.join(bin).join(node), "").unwrap();
        std::fs::create_dir_all(base.join(global)).unwrap();
        let path = std::ffi::OsString::from(base.join(bin));
        let found = node_dependencies(&root, Some(&path));
        assert_eq!(found[0], (base.join(global), "Node.js Core".to_owned()));
        assert_eq!(
            found[1..].iter().map(|(_, name)| name.as_str()).collect::<Vec<_>>(),
            ["jest", "lodash", "react"],
            "{found:?}"
        );
        assert!(node_dependencies(&base.join("node"), Some(&path)).is_empty(), "no package.json");
    }

    #[test]
    fn the_pinned_toolchain_is_read_from_files_and_never_run() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let lib = |t: &str| base.join(format!("rustup/toolchains/{t}/lib/rustlib/src/rust/library"));
        for t in ["stable-aarch64-apple-darwin", "nightly-aarch64-apple-darwin", "1.75.0-aarch64-apple-darwin"] {
            std::fs::create_dir_all(lib(t)).unwrap();
        }
        std::fs::write(base.join("rustup/settings.toml"), "default_toolchain = \"stable-aarch64-apple-darwin\"\n")
            .unwrap();
        let (proj, rustup) = (base.join("proj"), base.join("rustup"));
        std::fs::create_dir_all(proj.join("tc/lib/rustlib/src/rust/library")).unwrap();
        assert_eq!(rust_std_for_project(&proj, Some(&rustup), None), [lib("stable-aarch64-apple-darwin")]);
        std::fs::write(proj.join("rust-toolchain.toml"), "[toolchain]\nchannel = \"nightly\" # pin\n").unwrap();
        assert_eq!(rust_std_for_project(&proj, Some(&rustup), None), [lib("nightly-aarch64-apple-darwin")]);
        std::fs::write(proj.join("rust-toolchain.toml"), "[toolchain]\npath = \"./tc\"\n").unwrap();
        assert_eq!(rust_std_for_project(&proj, Some(&rustup), None), [lib("stable-aarch64-apple-darwin")]);
        std::fs::remove_file(proj.join("rust-toolchain.toml")).unwrap();
        std::fs::write(proj.join("rust-toolchain"), "1.75.0\n").unwrap();
        assert_eq!(rust_std_for_project(&proj, Some(&rustup), None), [lib("1.75.0-aarch64-apple-darwin")]);
        std::fs::write(proj.join("rust-toolchain"), "1.99.0\n").unwrap();
        assert!(rust_std_for_project(&proj, Some(&rustup), None).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_standalone_rustc_on_path_gives_its_sysroot_sources_and_a_rustup_proxy_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let sources = |sys: &str| base.join(sys).join("lib/rustlib/src/rust/library");
        std::fs::create_dir_all(sources("rust")).unwrap();
        std::fs::create_dir_all(base.join("rust/bin")).unwrap();
        std::fs::write(base.join("rust/bin/rustc"), "").unwrap();
        let proj = base.join("proj");
        std::fs::create_dir_all(&proj).unwrap();
        let path = std::ffi::OsString::from(format!("{}:/nonexistent", base.join("rust/bin").display()));
        assert_eq!(rust_std_for_project(&proj, None, Some(&path)), [sources("rust")]);

        let rustup = base.join("rustup");
        std::fs::create_dir_all(rustup.join("toolchains/stable/lib/rustlib/src/rust/library")).unwrap();
        std::fs::create_dir_all(base.join("cargo/bin")).unwrap();
        std::fs::write(base.join("cargo/bin/rustup"), "").unwrap();
        std::os::unix::fs::symlink(base.join("cargo/bin/rustup"), base.join("cargo/bin/rustc")).unwrap();
        std::fs::create_dir_all(sources("cargo")).unwrap();
        let proxy = std::ffi::OsString::from(base.join("cargo/bin"));
        assert_eq!(
            rust_std_for_project(&proj, Some(&rustup), Some(&proxy)),
            [rustup.join("toolchains/stable/lib/rustlib/src/rust/library")]
        );
    }
}
