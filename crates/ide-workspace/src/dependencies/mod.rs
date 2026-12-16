//! Manifest dependencies and repository versions, independent of editor and transport.
mod cache;
pub mod cargo;
pub mod go;
pub mod gradle;
pub mod maven;
pub mod npm;
pub mod pypi;
pub mod python;
pub mod python_sync;

pub use cache::VersionCache;
use ide_core::{CancellationToken, IdeResult};
use serde::{Deserialize, Serialize};
use specta::Type;

/// A repository adapter; Maven/npm can use the same cache and editor protocol.
pub trait DependencyVersionSource: Send + Sync {
    /// A filesystem-safe, stable repository identifier.
    fn id(&self) -> &'static str;
    /// Override for case-sensitive module paths or project-specific repositories.
    fn cache_key(&self, package: &str) -> Option<String> {
        let safe = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
        let id = self.id();
        (safe(id) && safe(package) && package.len() <= 64).then(|| format!("{id}-{}", package.to_ascii_lowercase()))
    }
    /// Non-yanked versions in descending semantic order.
    fn fetch(&self, package: &str, cancel: &CancellationToken) -> IdeResult<Vec<String>>;
}

/// Completion items of a `Cargo.toml`: crate names, versions or features, each replacing `range`.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CargoCompletion {
    pub range: ide_core::Range,
    pub items: Vec<CargoCompletionItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CargoCompletionItem {
    pub label: String,
    /// The text that replaces the range: a crate name item adds `= "<latest>"`.
    pub insert: String,
    pub detail: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DependencyUpdate {
    pub latest: String,
    pub replacement: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ManifestDependency {
    pub package: String,
    pub requirement: String,
    /// UTF-16 offsets of the string's contents (quotes excluded).
    pub from: u32,
    pub to: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct DependencyVersions {
    pub dependency: ManifestDependency,
    pub versions: Vec<String>,
    pub update: Option<DependencyUpdate>,
}

/// A requirement the project's interpreter does not satisfy.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct UnsatisfiedRequirement {
    pub dependency: ManifestDependency,
    /// The installed version that misses the specifier; `None` when not installed.
    pub installed: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PythonRequirements {
    /// The interpreter checked, which installs go to.
    pub python: ide_core::IpcPath,
    pub unsatisfied: Vec<UnsatisfiedRequirement>,
}

/// One distribution a sync adds, with the imports that need it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SyncAddition {
    pub package: String,
    pub imports: Vec<String>,
    /// Another requirements file of the folder that declares it (not included by this one).
    #[specta(optional)]
    pub declared_in: Option<String>,
}

/// An import several installed distributions provide: the user picks one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct SyncChoice {
    /// The module that several distributions ship.
    pub import: String,
    pub candidates: Vec<String>,
    /// Another requirements file of the folder that declares one of the candidates.
    #[specta(optional)]
    pub declared_in: Option<String>,
}

/// What a requirements file lacks for the imports of its folder's Python files.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RequirementsSync {
    /// The interpreter that mapped imports to distributions.
    pub python: ide_core::IpcPath,
    pub file: ide_core::IpcPath,
    pub additions: Vec<SyncAddition>,
    pub choices: Vec<SyncChoice>,
    /// Distributions installed from a local path or URL: listed to add by hand, never as a bare name.
    pub manual: Vec<SyncAddition>,
    /// The Python files scanned.
    pub scanned: u32,
    /// The file (or one it includes) pins hashes: it must be changed with the tool that generates it.
    pub pins_hashes: bool,
    /// Imports no installed distribution provides: listed, never added.
    pub unresolved: Vec<String>,
    /// The file's content when scanned: the edit built from this is refused once the file changes.
    pub preconditions: Vec<ide_core::WorkspaceEditPrecondition>,
}
