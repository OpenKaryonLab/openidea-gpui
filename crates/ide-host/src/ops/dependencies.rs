//! Repository version lookups for manifest inspections and completion.
use crate::Host;
use ide_command::command;
use ide_core::{
    CancellationToken, DocId, FileEdit, IdeError, IdeResult, RequestId, WorkspaceEdit, WorkspaceEditPrecondition,
};
use ide_workspace::dependencies::{
    CargoCompletion, CargoCompletionItem, DependencyVersionSource, DependencyVersions, PythonRequirements,
    RequirementsSync, UnsatisfiedRequirement, cargo, go, gradle, maven, npm, pypi, python, python_sync,
};
use ide_workspace::file_moves::read_text;
use parking_lot::Mutex;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

struct CratesIo;
struct PypiVersions;
impl DependencyVersionSource for PypiVersions {
    fn id(&self) -> &'static str {
        "pipfile-pypi"
    }
    fn cache_key(&self, name: &str) -> Option<String> {
        pypi::project_url(name)?;
        Some(format!("pipfile-pypi-{}", name.to_ascii_lowercase()))
    }
    fn fetch(&self, package: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let url = pypi::project_url(package).ok_or_else(|| IdeError::invalid("invalid package name"))?;
        let path = std::env::var_os("PATH").unwrap_or_default();
        let body = ide_tools::Http::new(&path)?.https_only().get_text_limited_or_empty_on_404(
            &url,
            16 * 1024 * 1024,
            cancel,
        )?;
        if body == "[]" {
            return Ok(Vec::new());
        }
        Ok(pypi::parse_project(&body).ok_or_else(|| IdeError::internal("invalid PyPI response"))?.versions)
    }
}

impl DependencyVersionSource for CratesIo {
    fn id(&self) -> &'static str {
        "crates-io"
    }

    fn fetch(&self, package: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let text = crates_io_index(package, cancel)?;
        cargo::parse_index(&text).ok_or_else(|| IdeError::internal("invalid sparse index"))
    }
}

fn crates_io_index(package: &str, cancel: &CancellationToken) -> IdeResult<String> {
    let path = cargo::index_path(package).ok_or_else(|| IdeError::internal("invalid crate name"))?;
    let search_path = std::env::var_os("PATH").unwrap_or_default();
    ide_tools::Http::new(&search_path)?.https_only().get_text_limited(
        &format!("https://index.crates.io/{path}"),
        Some(16 * 1024 * 1024),
        cancel,
    )
}

/// crates.io's crates whose name matches a typed prefix, most downloaded first, as `name\tversion`.
struct CratesSearch;
impl DependencyVersionSource for CratesSearch {
    fn id(&self) -> &'static str {
        "crates-io-search"
    }

    fn cache_key(&self, query: &str) -> Option<String> {
        Some(hashed_key(self.id(), &query.to_ascii_lowercase()))
    }

    fn fetch(&self, query: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let url = cargo::search_url(query).ok_or_else(|| IdeError::internal("invalid crate name"))?;
        let search_path = std::env::var_os("PATH").unwrap_or_default();
        let text =
            ide_tools::Http::new(&search_path)?.https_only().get_text_limited(&url, Some(4 * 1024 * 1024), cancel)?;
        cargo::parse_search(&text, query).ok_or_else(|| IdeError::internal("invalid crates.io response"))
    }
}

/// The features of a crate at a requirement, asked as `name\nrequirement`.
struct CrateFeatures;
impl DependencyVersionSource for CrateFeatures {
    fn id(&self) -> &'static str {
        "crates-io-features"
    }

    fn cache_key(&self, key: &str) -> Option<String> {
        Some(hashed_key(self.id(), key))
    }

    fn fetch(&self, key: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let (package, requirement) = key.split_once('\n').unwrap_or((key, ""));
        let text = crates_io_index(package, cancel)?;
        Ok(cargo::parse_features(&text, requirement).unwrap_or_default())
    }
}

/// A cache key for a `package` that is not a filesystem-safe name (a Maven
/// coordinate with dots, a query): hashed under the source's id.
pub(crate) fn hashed_key(id: &str, package: &str) -> String {
    let mut hash = DefaultHasher::new();
    package.hash(&mut hash);
    format!("{id}-{:016x}", hash.finish())
}

/// Maven Central's group-id suggestions: the search endpoint's groups matching
/// a typed prefix, most recently updated first.
pub(crate) struct MavenCentralGroups;
impl DependencyVersionSource for MavenCentralGroups {
    fn id(&self) -> &'static str {
        "maven-central-groups"
    }

    fn cache_key(&self, prefix: &str) -> Option<String> {
        Some(hashed_key(self.id(), prefix))
    }

    fn fetch(&self, prefix: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let url = maven::groups_url(prefix).ok_or_else(|| IdeError::internal("invalid group prefix"))?;
        let search_path = std::env::var_os("PATH").unwrap_or_default();
        let text =
            ide_tools::Http::new(&search_path)?.https_only().get_text_limited(&url, Some(1024 * 1024), cancel)?;
        maven::parse_search_groups(&text).ok_or_else(|| IdeError::internal("invalid search response"))
    }
}

/// The artifacts of one group matching a typed prefix, from the same endpoint.
pub(crate) struct MavenCentralArtifacts {
    pub group: String,
}
impl DependencyVersionSource for MavenCentralArtifacts {
    fn id(&self) -> &'static str {
        "maven-central-artifacts-v2"
    }

    fn cache_key(&self, prefix: &str) -> Option<String> {
        Some(hashed_key(self.id(), &format!("{}\u{1}{prefix}", self.group)))
    }

    fn fetch(&self, prefix: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let url =
            maven::artifacts_url(&self.group, prefix).ok_or_else(|| IdeError::internal("invalid artifact prefix"))?;
        let search_path = std::env::var_os("PATH").unwrap_or_default();
        let text =
            ide_tools::Http::new(&search_path)?.https_only().get_text_limited(&url, Some(1024 * 1024), cancel)?;
        let entries = maven::parse_search_artifacts_with_versions(&text)
            .ok_or_else(|| IdeError::internal("invalid search response"))?;
        Ok(entries.into_iter().map(|(a, v)| maven::encode_artifact_version(&a, v.as_deref())).collect())
    }
}

/// Artifacts across all groups matching a typed `artifactId` prefix, from the same endpoint
/// (for completing `<artifactId>` before `<groupId>` is filled).
pub(crate) struct MavenCentralArtifactsByName;
impl DependencyVersionSource for MavenCentralArtifactsByName {
    fn id(&self) -> &'static str {
        "maven-central-artifacts-by-name"
    }

    fn cache_key(&self, prefix: &str) -> Option<String> {
        Some(hashed_key(self.id(), prefix))
    }

    fn fetch(&self, prefix: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let url =
            maven::artifacts_by_prefix_url(prefix).ok_or_else(|| IdeError::internal("invalid artifact prefix"))?;
        let search_path = std::env::var_os("PATH").unwrap_or_default();
        let text =
            ide_tools::Http::new(&search_path)?.https_only().get_text_limited(&url, Some(1024 * 1024), cancel)?;
        let entries = maven::parse_search_artifact_entries(&text, prefix)
            .ok_or_else(|| IdeError::internal("invalid search response"))?;
        Ok(entries.iter().map(maven::encode_artifact_entry).collect())
    }
}

/// Every version published of one `group:artifact` on Central, newest first.
pub(crate) struct MavenCentralVersions;
impl DependencyVersionSource for MavenCentralVersions {
    fn id(&self) -> &'static str {
        "maven-central-versions"
    }

    fn cache_key(&self, coordinates: &str) -> Option<String> {
        Some(hashed_key(self.id(), coordinates))
    }

    fn fetch(&self, coordinates: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let (group, artifact) = coordinates.split_once(':').ok_or_else(|| IdeError::internal("invalid coordinates"))?;
        let url = maven::metadata_url(group, artifact).ok_or_else(|| IdeError::internal("invalid coordinates"))?;
        let search_path = std::env::var_os("PATH").unwrap_or_default();
        let text =
            ide_tools::Http::new(&search_path)?.https_only().get_text_limited(&url, Some(2 * 1024 * 1024), cancel)?;
        Ok(maven::parse_metadata_versions(&text))
    }
}

struct NpmRegistry;
impl DependencyVersionSource for NpmRegistry {
    fn id(&self) -> &'static str {
        "npm"
    }

    /// Scoped names (`@scope/name`) aren't file-name safe.
    fn cache_key(&self, package: &str) -> Option<String> {
        let mut hash = DefaultHasher::new();
        package.hash(&mut hash);
        Some(format!("{}-{:016x}", self.id(), hash.finish()))
    }

    fn fetch(&self, package: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        let path = npm::registry_path(package).ok_or_else(|| IdeError::internal("invalid package name"))?;
        let search_path = std::env::var_os("PATH").unwrap_or_default();
        // The abbreviated metadata: the full document of a large package runs to tens of megabytes.
        let text = ide_tools::Http::new(&search_path)?
            .https_only()
            .accept("application/vnd.npm.install-v1+json")
            .get_text_limited(&format!("https://registry.npmjs.org/{path}"), Some(32 * 1024 * 1024), cancel)?;
        npm::registry_versions(&text).ok_or_else(|| IdeError::internal("invalid registry metadata"))
    }
}

pub(super) struct GoModules {
    root: PathBuf,
    env: BTreeMap<String, String>,
}

impl GoModules {
    /// `go` of the project's SDK, with its proxy and private module configuration, run in `dir`.
    pub(super) fn command(&self, dir: &Path) -> IdeResult<Command> {
        let search = self
            .env
            .get("PATH")
            .map(std::ffi::OsString::from)
            .unwrap_or_else(|| ide_core::tool_path::search_path_in(&self.root));
        let go = ide_core::tool_path::find_command("go", &search, &self.root)
            .ok_or_else(|| IdeError::unavailable("Go SDK is unavailable"))?;
        let mut cmd = Command::new(go);
        // `dir` is outside the project, so `.envrc` does not reach the command by its working directory.
        for (key, value) in ide_core::project_env::for_dir(&self.root).iter() {
            match value {
                Some(value) => cmd.env(key, value),
                None => cmd.env_remove(key),
            };
        }
        cmd.current_dir(dir)
            .env("PATH", search)
            .envs(&self.env)
            .env("GO111MODULE", "on")
            .env("GOFLAGS", "")
            .env("GOWORK", "off")
            .env("GIT_TERMINAL_PROMPT", "0");
        Ok(cmd)
    }

    /// The output of `cmd`, which fails as timed out after 10 seconds.
    pub(super) fn run(&self, cmd: Command, cancel: &CancellationToken) -> IdeResult<String> {
        let query = cancel.child_token();
        // Fetches run on Host::blocking's Tokio pool, which keeps a runtime current.
        let deadline = tokio::spawn({
            let query = query.clone();
            async move {
                tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                query.cancel();
            }
        });
        let output = ide_tools::run_streamed(cmd, &query, &|_| {});
        deadline.abort();
        if output.is_err() && query.is_cancelled() && !cancel.is_cancelled() {
            return Err(IdeError::new(
                ide_core::error::ErrorKind::TimedOut,
                "Go did not answer within 10 seconds (timed out)",
            ));
        }
        output
    }
}

impl DependencyVersionSource for GoModules {
    fn id(&self) -> &'static str {
        "go-modules"
    }

    fn cache_key(&self, package: &str) -> Option<String> {
        let mut hash = DefaultHasher::new();
        (&self.root, &self.env, package).hash(&mut hash);
        Some(format!("{}-{:016x}", self.id(), hash.finish()))
    }

    fn fetch(&self, package: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>> {
        // A partially edited go.mod is often invalid. Query outside it while
        // keeping the SDK and proxy/private module configuration.
        let dir = tempfile::tempdir()?;
        let mut cmd = self.command(dir.path())?;
        cmd.args(["list", "-m", "-versions", "-f", "{{range .Versions}}{{println .}}{{end}}", "--", package]);
        Ok(go::listed_versions(&self.run(cmd, cancel)?))
    }
}

#[cfg(all(test, unix))]
#[path = "dependencies/go_tests.rs"]
mod go_tests;

pub(super) fn go_source(project: &crate::Project, config_dir: &Path, path: &Path) -> IdeResult<GoModules> {
    let member = ide_workspace::workspace::Workspace::load(&project.root)?.and_then(|workspace| {
        workspace
            .projects
            .into_iter()
            .filter(|root| **root != project.root && path.starts_with(root))
            .max_by_key(|root| root.components().count())
    });
    let settings = match &member {
        Some(root) => ide_workspace::SettingsStore::load(config_dir, Some(root)).effective(),
        None => project.settings.effective(),
    };
    let root = member.unwrap_or_else(|| project.root.clone());
    let mut env = BTreeMap::new();
    ide_sdk::go::configure_environment(&root, &settings, &mut env);
    Ok(GoModules { root, env })
}

#[command(trust = trusted)]
pub async fn dependency_versions(
    host: &Host,
    window: &str,
    doc: DocId,
    offset: Option<u32>,
    request: RequestId,
) -> IdeResult<Vec<DependencyVersions>> {
    // `offset` limits a completion request to its version string; inspections omit it.
    let project = host.project(window)?;
    let cache = host.dependency_versions.clone();
    let config_dir = host.config_dir.clone();
    // npm and crates.io are asked directly; `go` goes through the configured GOPROXY.
    let public_registries = !host.configured_registries_only();
    let cancel = host.begin_project_read_request(window, request);
    let result = host
        .blocking(move || {
            let snap = project.documents.snapshot(doc)?;
            if snap.large || snap.read_only {
                return Ok(Vec::new());
            }
            if snap.path.file_name().is_some_and(|name| name == "go.mod") {
                let Some(dependency) = offset.and_then(|offset| go::dependency_at(&snap.text, offset)) else {
                    return Ok(Vec::new());
                };
                project.require_trust()?;
                let source = go_source(&project, &config_dir, snap.path.as_ref())?;
                let versions = cache.versions(&source, &dependency.package, &cancel)?;
                return Ok(vec![DependencyVersions { dependency, versions, update: None }]);
            }
            if !public_registries {
                return Ok(Vec::new());
            }
            let name = snap.path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if name == "Pipfile" {
                project.require_trust()?;
                let mut out = Vec::new();
                for dependency in python::pipfile_versions(&snap.text) {
                    if offset.is_some_and(|pos| pos < dependency.from || pos > dependency.to) {
                        continue;
                    }
                    if cancel.is_cancelled() {
                        return Err(IdeError::cancelled());
                    }
                    let Ok(versions) = cache.versions(&PypiVersions, &dependency.package, &cancel) else { continue };
                    let update = python::pipfile_update(&dependency.requirement, &versions);
                    out.push(DependencyVersions { dependency, versions, update });
                }
                return Ok(out);
            }
            if gradle::is_gradle_file(name) {
                // Gradle scripts and version catalogs: Maven Central's versions of each plain coordinate.
                let mut out = Vec::new();
                for dependency in gradle::dependencies(name, &snap.text) {
                    if offset.is_some_and(|pos| pos < dependency.from || pos > dependency.to) {
                        continue;
                    }
                    if cancel.is_cancelled() {
                        return Err(IdeError::cancelled());
                    }
                    let Ok(versions) = cache.versions(&MavenCentralVersions, &dependency.package, &cancel) else {
                        continue;
                    };
                    let update = gradle::update(&dependency.requirement, &versions);
                    out.push(DependencyVersions { dependency, versions, update });
                }
                return Ok(out);
            }
            if snap.path.file_name().is_some_and(|name| name == "package.json") {
                let Some(dependency) = offset.and_then(|offset| npm::dependency_at(&snap.text, offset)) else {
                    return Ok(Vec::new());
                };
                let versions = cache.versions(&NpmRegistry, &dependency.package, &cancel)?;
                return Ok(vec![DependencyVersions { dependency, versions, update: None }]);
            }
            if snap.path.file_name().is_none_or(|name| name != "Cargo.toml") {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            for dependency in cargo::dependencies(&snap.text) {
                if offset.is_some_and(|pos| pos < dependency.from || pos > dependency.to) {
                    continue;
                }
                if cancel.is_cancelled() {
                    return Err(IdeError::cancelled());
                }
                let versions = cache.versions(&CratesIo, &dependency.package, &cancel)?;
                let update = cargo::update(&dependency.requirement, &versions);
                out.push(DependencyVersions { dependency, versions, update });
            }
            Ok(out)
        })
        .await;
    host.end_request(request);
    result
}

/// Completion in a `Cargo.toml` at the UTF-16 `offset`: crate names from crates.io at the start of a line of a
/// dependency table, versions in a requirement, and the crate's features in `features = [...]`. `None` elsewhere,
/// and when only the configured registries may be used.
#[command(trust = trusted)]
pub async fn cargo_completion(
    host: &Host,
    window: &str,
    doc: DocId,
    offset: u32,
    request: RequestId,
) -> IdeResult<Option<CargoCompletion>> {
    let project = host.project(window)?;
    let cache = host.dependency_versions.clone();
    if host.configured_registries_only() {
        return Ok(None);
    }
    let cancel = host.begin_project_read_request(window, request);
    let result = host
        .blocking(move || {
            let snap = project.documents.snapshot(doc)?;
            if snap.large || snap.path.file_name().is_none_or(|name| name != "Cargo.toml") {
                return Ok(None);
            }
            let Some(spot) = cargo::completion_at(&snap.text, offset) else { return Ok(None) };
            let item =
                |label: String, insert: String, detail: Option<String>| CargoCompletionItem { label, insert, detail };
            let items = match spot.context {
                cargo::CompletionContext::Name { prefix, assigned } => cache
                    .versions(&CratesSearch, &prefix, &cancel)?
                    .into_iter()
                    .filter_map(|row| {
                        let (name, version) = row.split_once('\t')?;
                        let insert = if assigned { name.to_owned() } else { format!("{name} = \"{version}\"") };
                        Some(item(name.to_owned(), insert, Some(version.to_owned())))
                    })
                    .collect(),
                cargo::CompletionContext::Version { package } => cache
                    .versions(&CratesIo, &package, &cancel)?
                    .into_iter()
                    .map(|v| item(v.clone(), v, Some(package.clone())))
                    .collect(),
                cargo::CompletionContext::Feature { package, requirement } => cache
                    .versions(&CrateFeatures, &format!("{package}\n{requirement}"), &cancel)?
                    .into_iter()
                    .map(|f| item(f.clone(), f, Some(package.clone())))
                    .collect(),
            };
            let pos = |units: u32| {
                let text = &snap.text;
                let (mut line, mut col, mut seen) = (0, 0, 0);
                for c in text.chars() {
                    if seen >= units {
                        break;
                    }
                    seen += c.len_utf16() as u32;
                    if c == '\n' {
                        line += 1;
                        col = 0;
                    } else {
                        col += c.len_utf16() as u32;
                    }
                }
                ide_core::Pos::new(line, col)
            };
            Ok(Some(CargoCompletion { range: ide_core::Range::new(pos(spot.from), pos(spot.to)), items }))
        })
        .await;
    host.end_request(request);
    result
}

/// The requirements of a `requirements*.txt` / `pyproject.toml` the project's interpreter
/// doesn't satisfy; `None` for other files, or with no local interpreter to ask.
#[command(trust = trusted)]
pub async fn python_requirements(
    host: &Host,
    window: &str,
    doc: DocId,
    request: RequestId,
) -> IdeResult<Option<PythonRequirements>> {
    let project = host.project(window)?;
    let config_dir = host.config_dir.clone();
    let cancel = host.begin_project_read_request(window, request);
    let result = host
        .blocking(move || {
            let snap = project.documents.snapshot(doc)?;
            if snap.large || snap.read_only {
                return Ok(None);
            }
            let dependencies = python::requirements_of(&snap.path, Some(&project.root), &snap.text);
            if dependencies.is_empty() {
                return Ok(None);
            }
            // Running the interpreter runs project code (sitecustomize, .pth files).
            project.require_trust()?;
            let Some(python) = crate::ops::sdk::effective_python(&config_dir, &project, snap.path.parent()) else {
                return Ok(None);
            };
            let requirements: Vec<&str> = dependencies.iter().map(|d| d.requirement.as_str()).collect();
            let states = ide_sdk::python::unsatisfied_requirements(&python, &requirements, &cancel)?;
            let unsatisfied = dependencies
                .into_iter()
                .zip(states)
                .filter_map(|(dependency, state)| {
                    state.map(|s| UnsatisfiedRequirement { dependency, installed: s.installed })
                })
                .collect();
            Ok(Some(PythonRequirements { python: python.into(), unsatisfied }))
        })
        .await;
    host.end_request(request);
    result
}

/// Python files bigger than this are not scanned for imports.
const MAX_SCANNED_BYTES: u64 = 2 * 1024 * 1024;
/// Requirements files included with `-r` and bigger than this are not read.
const MAX_INCLUDED_BYTES: u64 = 1024 * 1024;

/// The text of a file as the editor sees it: an open buffer's, else the disk's.
fn file_text(documents: &ide_workspace::Documents, path: &Path) -> Option<String> {
    documents.text_of(path).or_else(|| std::fs::read(path).ok().map(|b| String::from_utf8_lossy(&b).into_owned()))
}

/// A file included from a requirements file, decoded as a document is (BOM, UTF-16); regular files only.
fn included_text(documents: &ide_workspace::Documents, path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    (meta.is_file() && meta.len() <= MAX_INCLUDED_BYTES).then(|| read_text(documents, path).ok()).flatten()
}

fn top(name: &str) -> &str {
    name.split('.').next().unwrap_or(name)
}

/// A folder the files of a requirements file's module do not include: hidden, a virtualenv, vendored
/// packages, or a module of its own (it has a manifest).
fn is_other_module(dir: &Path) -> bool {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    name.starts_with('.')
        || matches!(name, "node_modules" | "__pycache__" | "site-packages")
        || dir.join("pyvenv.cfg").is_file()
        || dir.join("conda-meta").is_dir()
        || dir.join("pyproject.toml").is_file()
        || std::fs::read_dir(dir).is_ok_and(|entries| {
            entries.flatten().any(|e| e.file_name().to_str().is_some_and(python::is_requirements_file))
        })
}

/// Whether `dir` holds Python modules, at any depth up to a few levels.
fn holds_python(dir: &Path) -> bool {
    let mut pending = vec![(dir.to_path_buf(), 3)];
    while let Some((dir, depth)) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            if e.file_type().is_ok_and(|t| t.is_dir()) {
                if depth > 0 && !e.file_name().to_string_lossy().starts_with('.') {
                    pending.push((e.path(), depth - 1));
                }
            } else if e.path().extension().is_some_and(|x| x == "py" || x == "pyi") {
                return true;
            }
        }
    }
    false
}

/// Local modules and packages, and folders that may be namespace packages.
type Locals = (BTreeSet<String>, BTreeSet<String>);

/// What `import` finds in `dirs`: the modules and regular packages (always local), and the folders of Python
/// files without an `__init__.py` (local unless an installed distribution provides the name: `alembic/env.py`
/// importing `alembic`).
fn local_names(dirs: &[PathBuf]) -> Locals {
    let (mut certain, mut namespace) = (BTreeSet::new(), BTreeSet::new());
    for dir in dirs {
        let Ok(entries) = std::fs::read_dir(dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if name.starts_with('.') {
                    continue;
                }
                if path.join("__init__.py").is_file() || path.join("__init__.pyi").is_file() {
                    certain.insert(name);
                } else if holds_python(&path) {
                    namespace.insert(name);
                }
            } else if path.extension().is_some_and(|x| x == "py" || x == "pyi")
                && let Some(stem) = path.file_stem()
            {
                certain.insert(stem.to_string_lossy().into_owned());
            }
        }
    }
    (certain, namespace)
}

/// The folders `import` resolves in besides the importing file's own: the module's folder, its `src`, the
/// project folder and the project's Python source roots.
fn local_modules(project: &crate::Project, folder: &Path) -> Locals {
    let mut dirs = vec![folder.to_path_buf(), folder.join("src"), project.root.to_path_buf(), project.root.join("src")];
    dirs.extend(
        project
            .roots()
            .roots
            .iter()
            .filter(|r| matches!(r.kind, ide_workspace::roots::RootKind::Source | ide_workspace::roots::RootKind::Test))
            .map(|r| project.root.join(&r.path)),
    );
    local_names(&dirs)
}

#[derive(Default)]
struct Scan {
    /// Dotted names the Python files import, but for the modules beside each file.
    imports: BTreeSet<String>,
    /// Top names of folders beside an importing file that may be namespace packages.
    namespaced: BTreeSet<String>,
    files: u32,
}

/// The imports of the Python files under `folder`.
fn scanned_imports(
    project: &crate::Project,
    folder: &Path,
    syntax: &ide_language::Syntax,
    cancel: &CancellationToken,
) -> IdeResult<Scan> {
    let found = Mutex::new(Scan::default());
    let skipped: Mutex<HashMap<PathBuf, bool>> = Mutex::default();
    let beside: Mutex<HashMap<PathBuf, Locals>> = Mutex::default();
    let excludes = ide_vfs::ExcludeMatcher::new(&project.exclude_globs());
    let excluded = |dir: &Path| dir.strip_prefix(&project.root).is_ok_and(|rel| excludes.is_match(rel));
    ide_vfs::walk_files(folder, &[], |path| {
        if cancel.is_cancelled() || path.extension().is_none_or(|e| e != "py") || excluded(path) {
            return;
        }
        let mut dir = path.parent();
        while let Some(d) = dir.filter(|d| *d != folder) {
            if *skipped.lock().entry(d.to_path_buf()).or_insert_with(|| is_other_module(d) || excluded(d)) {
                return;
            }
            dir = d.parent();
        }
        if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_SCANNED_BYTES) {
            return;
        }
        let Some(text) = file_text(&project.documents, path) else { return };
        let imports = syntax.python_imports(&text);
        let near = path.parent().map(|d| {
            let known = beside.lock().get(d).cloned();
            known.unwrap_or_else(|| {
                // A package imports its siblings by their package name, not by the bare module name.
                // Folders above it without an `__init__.py` are import roots too (`backend/` of a Django project).
                let dirs: Vec<PathBuf> = d
                    .ancestors()
                    .take_while(|a| a.starts_with(folder))
                    .filter(|a| !a.join("__init__.py").is_file())
                    .map(Path::to_path_buf)
                    .collect();
                let names = local_names(&dirs);
                beside.lock().insert(d.to_path_buf(), names.clone());
                names
            })
        });
        let (certain, namespace) = near.unwrap_or_default();
        let mut found = found.lock();
        found.files += 1;
        for import in imports {
            let name = top(&import);
            if certain.contains(name) {
                continue;
            }
            if namespace.contains(name) {
                found.namespaced.insert(name.to_owned());
            }
            found.imports.insert(import);
        }
    });
    if cancel.is_cancelled() {
        return Err(IdeError::cancelled());
    }
    Ok(found.into_inner())
}

/// A requirements file of the project, as the sync ops need it.
fn sync_target(project: &crate::Project, path: &Path) -> IdeResult<()> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !python::is_requirements_file(name) {
        return Err(IdeError::invalid("not a requirements file"));
    }
    let roots: Vec<PathBuf> = std::iter::once(project.root.to_path_buf())
        .chain(project.content_roots())
        .filter_map(|r| dunce::canonicalize(r).ok())
        .collect();
    let real = dunce::canonicalize(path)?;
    if !super::fs::inside_any_root(&real, &roots) {
        return Err(IdeError::invalid("the file is outside the project"));
    }
    Ok(())
}

/// What the requirements file `path` lacks for the imports of the Python files of its folder (a folder
/// with a manifest of its own belongs to itself): distributions to add, imports with several candidates,
/// distributions installed from a path or URL, and imports no installed distribution provides. Asks the project's
/// interpreter, so only in a trusted project. Declared requirements are never reported for removal.
#[command(trust = trusted)]
pub async fn python_requirements_sync(
    host: &Host,
    window: &str,
    path: PathBuf,
    request: RequestId,
) -> IdeResult<RequirementsSync> {
    let project = host.project(window)?;
    let config_dir = host.config_dir.clone();
    let syntax = host.syntax();
    let cancel = host.begin_project_read_request(window, request);
    let result = host
        .blocking(move || {
            sync_target(&project, &path)?;
            project.require_trust()?;
            let folder = path.parent().ok_or_else(|| IdeError::invalid("not a requirements file"))?;
            let Some(python) = crate::ops::sdk::effective_python(&config_dir, &project, Some(folder)) else {
                return Err(IdeError::unavailable("No Python interpreter is selected for this project"));
            };
            // Captured before the text is read: a change in between refuses the edit.
            let mut guard = WorkspaceEdit {
                files: vec![FileEdit::Edit { path: path.clone().into(), edits: Vec::new(), version: None }],
                preconditions: Vec::new(),
            };
            project.documents.prepare_workspace_edit(&mut guard)?;
            let text = read_text(&project.documents, &path)?;
            let mut declared = python_sync::declared(&path, &text, &|p| included_text(&project.documents, p));
            let scan = scanned_imports(&project, folder, &syntax, &cancel)?;
            let (certain, namespace) = local_modules(&project, folder);
            let names: Vec<String> = scan.imports.into_iter().filter(|n| !certain.contains(top(n))).collect();
            let mut found = ide_sdk::python::ImportMetadata::default();
            if !names.is_empty() {
                found = ide_sdk::python::import_metadata(&python, &names, &cancel)?;
            }
            let rest: BTreeSet<String> = names
                .iter()
                .filter(|n| !found.stdlib.contains(*n))
                .filter(|n| {
                    let maybe_local = namespace.contains(top(n)) || scan.namespaced.contains(top(n));
                    !maybe_local || found.distributions.contains_key(found.module(n))
                })
                .map(|n| found.module(n).to_owned())
                .collect();
            let rest: Vec<String> = rest.into_iter().collect();
            // Installed from a path or URL: the project's own editable install is not listed; the others are
            // covered by a requirement that names their source.
            let mut direct = BTreeSet::new();
            let own = [
                python_sync::direct_key(&folder.to_string_lossy()),
                python_sync::direct_key(&project.root.to_string_lossy()),
            ];
            for (dist, url) in &found.direct {
                let key = python_sync::direct_key(url);
                if own.contains(&key) || declared.refs.contains(&key) {
                    declared.names.insert(python_sync::normalize(dist));
                } else {
                    direct.insert(python_sync::normalize(dist));
                }
            }
            let mut found_sync = python_sync::classify(&rest, &found.distributions, &declared.names, &direct);
            let this = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let siblings: Vec<(String, BTreeSet<String>)> = std::fs::read_dir(folder)
                .into_iter()
                .flatten()
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_str()?.to_owned();
                    let other = e.path();
                    if name == this || !python::is_requirements_file(&name) || !other.is_file() {
                        return None;
                    }
                    let text = included_text(&project.documents, &other)?;
                    Some((name, python_sync::declared(&other, &text, &|p| included_text(&project.documents, p)).names))
                })
                .collect();
            let declared_in = |packages: &[&str]| {
                siblings
                    .iter()
                    .find(|(_, names)| packages.iter().any(|p| names.contains(&python_sync::normalize(p))))
                    .map(|(n, _)| n.clone())
            };
            for addition in &mut found_sync.additions {
                addition.declared_in = declared_in(&[&addition.package]);
            }
            for choice in &mut found_sync.choices {
                let all: Vec<&str> = choice.candidates.iter().map(String::as_str).collect();
                choice.declared_in = declared_in(&all);
            }
            Ok(RequirementsSync {
                python: python.into(),
                file: path.into(),
                additions: found_sync.additions,
                choices: found_sync.choices,
                manual: found_sync.manual,
                scanned: scan.files,
                pins_hashes: declared.hashes,
                unresolved: found_sync.unresolved,
                preconditions: guard.preconditions,
            })
        })
        .await;
    host.end_request(request);
    result
}

/// The edit that appends `packages` (bare distribution names the user accepted) to the requirements file
/// `path`, skipping any it declares by now. Applied with [`crate::ops::lsp::apply_workspace_edit`], it is
/// refused when the file differs from what `preconditions` (from the scan) fingerprinted. Empty when
/// nothing is left to add; a file that pins hashes gets no edit.
#[command(trust = always)]
pub async fn python_requirements_sync_edit(
    host: &Host,
    window: &str,
    path: PathBuf,
    packages: Vec<String>,
    preconditions: Vec<WorkspaceEditPrecondition>,
) -> IdeResult<WorkspaceEdit> {
    let project = host.project(window)?;
    host.blocking(move || {
        sync_target(&project, &path)?;
        if let Some(bad) = packages.iter().find(|p| !python_sync::is_plain_name(p)) {
            return Err(IdeError::invalid(format!("{bad} is not a package name")));
        }
        let text = read_text(&project.documents, &path)?;
        let mut declared = python_sync::declared(&path, &text, &|p| included_text(&project.documents, p));
        if declared.hashes {
            return Err(IdeError::invalid("The file pins hashes: change it with the tool that generates it"));
        }
        let wanted: Vec<String> =
            packages.into_iter().filter(|p| declared.names.insert(python_sync::normalize(p))).collect();
        let Some(edit) = python_sync::append_edit(&text, &wanted) else { return Ok(WorkspaceEdit::default()) };
        let mut edit = WorkspaceEdit {
            files: vec![FileEdit::Edit { path: path.into(), edits: vec![edit], version: None }],
            preconditions,
        };
        project.documents.prepare_workspace_edit(&mut edit)?;
        Ok(edit)
    })
    .await
}

/// A project on pypi.org by its exact name; `None` when PyPI has no such project.
#[command(trust = outside_restricted)]
pub async fn pypi_package(
    host: &Host,
    window: &str,
    name: String,
    request: RequestId,
) -> IdeResult<Option<pypi::PypiPackage>> {
    let url = pypi::project_url(name.trim()).ok_or_else(|| IdeError::invalid("not a package name"))?;
    if host.configured_registries_only() {
        return Ok(None);
    }
    let cancel = host.begin_project_read_request(window, request);
    let result = host
        .blocking(move || {
            let search_path = std::env::var_os("PATH").unwrap_or_default();
            let text = ide_tools::Http::new(&search_path)?.https_only().get_text_limited_or_empty_on_404(
                &url,
                16 * 1024 * 1024,
                &cancel,
            )?;
            // The helper's body for a 404.
            if text == "[]" {
                return Ok(None);
            }
            pypi::parse_project(&text).map(Some).ok_or_else(|| IdeError::internal("invalid PyPI response"))
        })
        .await;
    host.end_request(request);
    result
}

/// PyPI project names containing `query`, best match first, 51 at most (50 are shown). Answers from a cached copy of
/// PyPI's name list, which the first search downloads and a search a day later refreshes.
#[command(trust = outside_restricted)]
pub async fn pypi_search(host: &Host, window: &str, query: String, request: RequestId) -> IdeResult<Vec<String>> {
    if host.configured_registries_only() {
        return Ok(Vec::new());
    }
    let names = host.pypi_names.clone();
    let cancel = host.begin_project_read_request(window, request);
    let result = host
        .blocking(move || {
            let fetch: pypi::Fetch = std::sync::Arc::new(|cancel: &CancellationToken| {
                let search_path = std::env::var_os("PATH").unwrap_or_default();
                ide_tools::Http::new(&search_path)?
                    .https_only()
                    .accept(pypi::SIMPLE_INDEX_ACCEPT)
                    .compressed()
                    .get_text_limited(pypi::SIMPLE_INDEX_URL, Some(256 * 1024 * 1024), cancel)
            });
            let index = names.index(&cancel, fetch)?;
            // One more than shown, so the UI can tell the list was cut.
            index.search(&query, 51, &cancel)
        })
        .await;
    host.end_request(request);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HostConfig;

    struct Source;
    impl DependencyVersionSource for Source {
        fn id(&self) -> &'static str {
            "crates-io"
        }
        fn fetch(&self, _: &str, _: &CancellationToken) -> IdeResult<Vec<String>> {
            Ok(vec!["1.10.0".into(), "0.2.1".into()])
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn host_uses_synced_document_cache_and_cursor_filter_without_network() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let root = base.join("project");
        std::fs::create_dir(&root).unwrap();
        let text = "# 中文 😀\n[dependencies]\ntokio = { version = \"0.2\", features = [\"full\"] }\nserde = \"1.0.100\"\nlocal = { path = \"../x\", version = \"0.2\" }\n";
        let path = root.join("Cargo.toml");
        std::fs::write(&path, text).unwrap();
        let host = Host::new(HostConfig { local_data_dir: base.join("local"), ..HostConfig::for_test(&base) });
        let project = host.open_project("main", &root).unwrap();
        let info = project.documents.open(&path).unwrap();
        for package in ["tokio", "serde"] {
            host.dependency_versions.versions(&Source, package, &CancellationToken::new()).unwrap();
        }
        let all = dependency_versions(&host, "main", info.id, None, RequestId(410)).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].update.as_ref().unwrap().replacement, "1.10");
        assert!(all[1].update.is_none());
        let offset = all[1].dependency.from;
        let at_cursor = dependency_versions(&host, "main", info.id, Some(offset), RequestId(411)).await.unwrap();
        assert_eq!(at_cursor.len(), 1);
        assert_eq!(at_cursor[0].dependency.package, "serde");
        assert!(dependency_versions(&host, "main", info.id, Some(0), RequestId(412)).await.unwrap().is_empty());
        host.cancel_request(RequestId(413));
        assert!(dependency_versions(&host, "main", info.id, None, RequestId(413)).await.is_err());
        let other = root.join("other.toml");
        std::fs::write(&other, text).unwrap();
        let info = project.documents.open(&other).unwrap();
        assert!(dependency_versions(&host, "main", info.id, None, RequestId(414)).await.unwrap().is_empty());
        host.close_project("main");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn requirements_are_checked_against_the_project_virtualenv() {
        let Some(base) = ide_core::tool_path::find_command(
            "python3",
            &ide_core::tool_path::search_path_in(&std::env::temp_dir()),
            &std::env::temp_dir(),
        ) else {
            return;
        };
        let temp = tempfile::tempdir().unwrap();
        let base_dir = dunce::canonicalize(temp.path()).unwrap();
        let root = base_dir.join("project");
        std::fs::create_dir(&root).unwrap();
        let status = std::process::Command::new(base)
            .args(["-I", "-m", "venv", "--without-pip"])
            .arg(root.join(".venv"))
            .status()
            .unwrap();
        assert!(status.success());
        let text = "# 中文\nopenidea-missing-xyz>=1\n-r other.txt\n";
        let path = root.join("requirements.txt");
        std::fs::write(&path, text).unwrap();
        let host = Host::new(HostConfig { local_data_dir: base_dir.join("local"), ..HostConfig::for_test(&base_dir) });
        let project = host.open_project("main", &root).unwrap();
        let info = project.documents.open(&path).unwrap();
        // Restricted Mode never runs the interpreter.
        assert!(python_requirements(&host, "main", info.id, RequestId(429)).await.is_err());
        project.trusted.store(true, std::sync::atomic::Ordering::Release);
        let found = python_requirements(&host, "main", info.id, RequestId(430)).await.unwrap().unwrap();
        assert!(found.python.0.starts_with(root.join(".venv")));
        assert_eq!(found.unsatisfied.len(), 1);
        assert_eq!(found.unsatisfied[0].dependency.package, "openidea-missing-xyz");
        assert_eq!(found.unsatisfied[0].installed, None);
        let other = root.join("notes.txt");
        std::fs::write(&other, text).unwrap();
        let info = project.documents.open(&other).unwrap();
        assert!(python_requirements(&host, "main", info.id, RequestId(431)).await.unwrap().is_none());
        host.close_project("main");
    }

    fn write_dist(site: &Path, folder: &str, name: &str, files: &[&str]) {
        let dir = site.join(folder);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("METADATA"), format!("Metadata-Version: 2.1\nName: {name}\nVersion: 1\n")).unwrap();
        std::fs::write(dir.join("RECORD"), files.iter().map(|f| format!("{f},,\n")).collect::<String>()).unwrap();
        // Python 3.12 leaves the files of RECORD that are missing out of the distribution's file list.
        for file in files {
            let path = site.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn requirements_sync_proposes_what_the_imports_need_and_applies_it() {
        use ide_core::error::ErrorKind;
        let Some(base) = ide_core::tool_path::find_command(
            "python3",
            &ide_core::tool_path::search_path_in(&std::env::temp_dir()),
            &std::env::temp_dir(),
        ) else {
            return;
        };
        let temp = tempfile::tempdir().unwrap();
        let base_dir = dunce::canonicalize(temp.path()).unwrap();
        let root = base_dir.join("project");
        std::fs::create_dir_all(root.join("pkg")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::create_dir_all(root.join("alembic")).unwrap();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        let venv = root.join(".venv");
        let made = std::process::Command::new(&base).args(["-I", "-m", "venv", "--without-pip"]).arg(&venv).status();
        assert!(made.unwrap().success());
        let python = [venv.join("bin/python"), venv.join("Scripts/python.exe")].into_iter().find(|p| p.exists());
        let site = std::process::Command::new(python.unwrap())
            .args(["-I", "-c", "import sysconfig; print(sysconfig.get_paths()['purelib'])"])
            .output()
            .unwrap();
        let site = PathBuf::from(String::from_utf8(site.stdout).unwrap().trim());
        write_dist(&site, "Requests-2.dist-info", "Requests", &["requests/__init__.py"]);
        write_dist(&site, "PyYAML-6.dist-info", "PyYAML", &["yaml/__init__.py"]);
        write_dist(&site, "google_x-1.dist-info", "google-x", &["google/protobuf/__init__.py", "google/x.py"]);
        write_dist(&site, "google_y-1.dist-info", "google-y", &["google/protobuf/__init__.py"]);
        write_dist(&site, "Alembic-1.dist-info", "Alembic", &["alembic/__init__.py"]);
        write_dist(&site, "localdist-1.dist-info", "localdist", &["localmod.py"]);
        std::fs::write(
            site.join("localdist-1.dist-info/direct_url.json"),
            "{\"url\": \"file:///elsewhere/localdist\", \"dir_info\": {\"editable\": true}}",
        )
        .unwrap();
        let original = "# 中文 pins\nflask==2.0 ; python_version >= \"3\"\n-r base.txt\n";
        let path = root.join("requirements.txt");
        std::fs::write(&path, original).unwrap();
        std::fs::write(root.join("base.txt"), "numpy>=1  # core\n").unwrap();
        let app = "import os\nimport requests\nimport helper\nimport flask\nimport numpy\nfrom google import protobuf\n\
                   import vanished\nfrom . import sibling\nfrom google.cloud import storage\n\
                   from google.genai import types, errors\nfrom google import genai\n\ndef f():\n    import yaml\n";
        std::fs::write(root.join("app.py"), app).unwrap();
        std::fs::write(root.join("helper.py"), "import json\n").unwrap();
        std::fs::write(root.join("pkg/__init__.py"), "import pkgdep\n").unwrap();
        std::fs::write(root.join("pkg/celery.py"), "from celery import Celery\n").unwrap();
        std::fs::write(root.join("requirements-dev.txt"), "google-y\n").unwrap();
        std::fs::write(root.join("alembic/env.py"), "from alembic import context\n").unwrap();
        std::fs::write(root.join("scripts/run.py"), "import util\nimport localmod\n").unwrap();
        std::fs::write(root.join("scripts/util.py"), "").unwrap();
        // Source roots below the requirements file: a Django project and a test folder without packages.
        std::fs::create_dir_all(root.join("backend/config")).unwrap();
        std::fs::create_dir_all(root.join("backend/shop")).unwrap();
        std::fs::create_dir_all(root.join("suite/unit")).unwrap();
        std::fs::write(root.join("backend/manage.py"), "").unwrap();
        std::fs::write(root.join("backend/config/__init__.py"), "").unwrap();
        std::fs::write(root.join("backend/config/urls.py"), "from shop import views\nimport nowhere\n").unwrap();
        std::fs::write(root.join("backend/shop/__init__.py"), "").unwrap();
        std::fs::write(root.join("suite/helpers.py"), "").unwrap();
        std::fs::write(root.join("suite/unit/test_a.py"), "import helpers\n").unwrap();
        std::fs::write(root.join("sub/requirements.txt"), "x\n").unwrap();
        std::fs::write(root.join("sub/own.py"), "import belongs_to_sub\n").unwrap();
        let host = Host::new(HostConfig { local_data_dir: base_dir.join("local"), ..HostConfig::for_test(&base_dir) });
        let project = host.open_project("main", &root).unwrap();
        // Restricted Mode never runs the interpreter.
        assert!(python_requirements_sync(&host, "main", path.clone(), RequestId(440)).await.is_err());
        project.trusted.store(true, std::sync::atomic::Ordering::Release);
        let found = python_requirements_sync(&host, "main", path.clone(), RequestId(441)).await.unwrap();
        assert!(found.python.0.starts_with(&venv));
        let added: Vec<(&str, Vec<&str>)> = found
            .additions
            .iter()
            .map(|a| (a.package.as_str(), a.imports.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(added, [("Alembic", vec!["alembic"]), ("PyYAML", vec!["yaml"]), ("Requests", vec!["requests"])]);
        assert_eq!(found.choices.len(), 1);
        assert_eq!(found.choices[0].import, "google.protobuf");
        assert_eq!(found.manual.len(), 1);
        assert_eq!(found.manual[0].package, "localdist");
        assert!(!found.pins_hashes && found.scanned >= 5);
        assert_eq!(found.choices[0].candidates, ["google-x", "google-y"]);
        assert_eq!(found.choices[0].declared_in.as_deref(), Some("requirements-dev.txt"));
        assert_eq!(
            found.unresolved,
            ["celery", "google.cloud.storage", "google.genai", "nowhere", "pkgdep", "vanished"]
        );
        assert_eq!(found.preconditions.len(), 1);

        let packages = ["Alembic", "PyYAML", "Requests", "google-x"].map(String::from).to_vec();
        let edit = python_requirements_sync_edit(&host, "main", path.clone(), packages.clone(), found.preconditions)
            .await
            .unwrap();
        // Nothing is written until the edit is applied.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        let bad = vec!["-e .".to_owned()];
        assert!(python_requirements_sync_edit(&host, "main", path.clone(), bad, Vec::new()).await.is_err());
        crate::ops::lsp::apply_workspace_edit(&host, "main", edit).await.unwrap();
        let synced = format!("{original}Alembic\nPyYAML\nRequests\ngoogle-x\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), synced);

        let again = python_requirements_sync(&host, "main", path.clone(), RequestId(442)).await.unwrap();
        assert!(again.additions.is_empty() && again.choices.is_empty());
        let precondition = again.preconditions.clone();
        let none = python_requirements_sync_edit(&host, "main", path.clone(), packages, precondition).await.unwrap();
        assert!(none.files.is_empty());

        let late = vec!["late".to_owned()];
        let edit = python_requirements_sync_edit(&host, "main", path.clone(), late, again.preconditions).await.unwrap();
        std::fs::write(&path, format!("{synced}other\n")).unwrap();
        let refused = crate::ops::lsp::apply_workspace_edit(&host, "main", edit).await.unwrap_err();
        assert_eq!(refused.kind, ErrorKind::OutOfSync);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{synced}other\n"));

        // A file that pins hashes is scanned but gets no edit.
        std::fs::write(&path, "flask==2.0 --hash=sha256:ab\n").unwrap();
        let pinned = python_requirements_sync(&host, "main", path.clone(), RequestId(443)).await.unwrap();
        assert!(pinned.pins_hashes && !pinned.additions.is_empty());
        let packages = vec!["Requests".to_owned()];
        assert!(
            python_requirements_sync_edit(&host, "main", path.clone(), packages, pinned.preconditions).await.is_err()
        );
        host.close_project("main");
    }

    struct CachedNpm;
    impl DependencyVersionSource for CachedNpm {
        fn id(&self) -> &'static str {
            "npm"
        }
        fn cache_key(&self, package: &str) -> Option<String> {
            NpmRegistry.cache_key(package)
        }
        fn fetch(&self, _: &str, _: &CancellationToken) -> IdeResult<Vec<String>> {
            Ok(vec!["20.11.0".into(), "18.19.3".into()])
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn package_json_completes_the_version_at_the_cursor() {
        let temp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(temp.path()).unwrap();
        let root = base.join("project");
        std::fs::create_dir(&root).unwrap();
        let text = "{\n  \"devDependencies\": { \"@types/node\": \"^20\" }\n}\n";
        let path = root.join("package.json");
        std::fs::write(&path, text).unwrap();
        let host = Host::new(HostConfig { local_data_dir: base.join("local"), ..HostConfig::for_test(&base) });
        let project = host.open_project("main", &root).unwrap();
        let info = project.documents.open(&path).unwrap();
        host.dependency_versions.versions(&CachedNpm, "@types/node", &CancellationToken::new()).unwrap();
        let offset = text.find("^20").unwrap() as u32 + 2;
        let found = dependency_versions(&host, "main", info.id, Some(offset), RequestId(420)).await.unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].dependency.package, "@types/node");
        assert_eq!(found[0].versions, ["20.11.0", "18.19.3"]);
        // Inspections (no offset) and positions outside a version ask nothing.
        assert!(dependency_versions(&host, "main", info.id, None, RequestId(421)).await.unwrap().is_empty());
        assert!(dependency_versions(&host, "main", info.id, Some(2), RequestId(422)).await.unwrap().is_empty());
        host.close_project("main");
    }
}

ide_command::domain!(
    dependencies: dependency_versions,
    cargo_completion,
    python_requirements,
    python_requirements_sync,
    python_requirements_sync_edit,
    pypi_package,
    pypi_search
);
