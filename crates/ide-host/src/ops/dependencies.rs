//! Repository version lookups for manifest inspections and completion.
use crate::Host;
use ide_command::command;
use ide_core::{CancellationToken, DocId, IdeError, IdeResult, RequestId};
use ide_workspace::dependencies::{
    CargoCompletion, CargoCompletionItem, DependencyVersionSource, DependencyVersions, PythonRequirements,
    UnsatisfiedRequirement, cargo, go, gradle, maven, npm, pypi, python,
};
use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

struct CratesIo;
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
        "maven-central-artifacts"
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
        maven::parse_search_artifacts(&text).ok_or_else(|| IdeError::internal("invalid search response"))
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
            let name = snap.path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            if snap.large || snap.read_only {
                return Ok(None);
            }
            let dependencies = python::requirements(name, &snap.text);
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
    pypi_package,
    pypi_search
);
