//! The Cargo tool window's model: the workspace's packages, their targets and features, from
//! `cargo metadata --no-deps --offline` (which resolves no dependency and runs no build script).

use crate::exe;
use ide_core::settings::Settings;
use ide_core::{IdeError, IdeResult};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CargoWorkspace {
    pub root: PathBuf,
    /// The workspace members, in `cargo metadata` order.
    pub packages: Vec<CargoPackage>,
    /// The package of the root `Cargo.toml`, when it is not a virtual manifest: the one a
    /// command without `-p` selects.
    pub root_package: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CargoPackage {
    pub name: String,
    pub version: String,
    pub manifest: PathBuf,
    pub targets: Vec<CargoTarget>,
    /// Every feature but `default`, by name, with what each enables.
    pub features: Vec<CargoFeature>,
    /// What `default` enables.
    pub default_features: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CargoTarget {
    pub name: String,
    /// `bin`, `lib`, `example`, `test`, `bench`, `custom-build`, `proc-macro`; a library's
    /// crate types (`rlib`, `cdylib`) are `lib`.
    pub kind: String,
    pub src: PathBuf,
    pub required_features: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CargoFeature {
    pub name: String,
    pub enables: Vec<String>,
}

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<MetaPackage>,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct MetaPackage {
    name: String,
    version: String,
    manifest_path: PathBuf,
    #[serde(default)]
    targets: Vec<MetaTarget>,
    #[serde(default)]
    features: BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct MetaTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

const LIBRARY_KINDS: [&str; 5] = ["lib", "rlib", "dylib", "cdylib", "staticlib"];

/// `cargo metadata --no-deps` output as the tool window shows it.
pub fn parse(json: &str) -> IdeResult<CargoWorkspace> {
    let meta: Metadata =
        serde_json::from_str(json).map_err(|e| IdeError::internal(format!("cannot read cargo metadata: {e}")))?;
    let root_manifest = meta.workspace_root.join("Cargo.toml");
    let root_package = meta.packages.iter().find(|p| p.manifest_path == root_manifest).map(|p| p.name.clone());
    let packages = meta
        .packages
        .into_iter()
        .map(|p| {
            let mut features = p.features;
            let default_features = features.remove("default").unwrap_or_default();
            CargoPackage {
                name: p.name,
                version: p.version,
                manifest: p.manifest_path,
                targets: p
                    .targets
                    .into_iter()
                    .map(|t| {
                        let kind = if t.kind.iter().any(|k| LIBRARY_KINDS.contains(&k.as_str())) {
                            "lib".to_owned()
                        } else {
                            t.kind.into_iter().next().unwrap_or_default()
                        };
                        CargoTarget { name: t.name, kind, src: t.src_path, required_features: t.required_features }
                    })
                    .collect(),
                features: features.into_iter().map(|(name, enables)| CargoFeature { name, enables }).collect(),
                default_features,
            }
        })
        .collect();
    Ok(CargoWorkspace { root: meta.workspace_root, packages, root_package })
}

/// The `cargo` of the project's Rust toolchain (Settings › Rust), else the one on the search path.
pub fn cargo(root: &Path, settings: &Settings) -> Option<PathBuf> {
    tool(root, settings, "cargo")
}

/// The `rustc` of the project's Rust toolchain (Settings › Rust), else the one on the search path.
pub fn rustc(root: &Path, settings: &Settings) -> Option<PathBuf> {
    tool(root, settings, "rustc")
}

fn tool(root: &Path, settings: &Settings, name: &str) -> Option<PathBuf> {
    let bin = crate::apply::rust_bin(root, settings).map(|(b, _)| b);
    bin.map(|b| b.join(exe(name))).filter(|p| p.is_file()).or_else(|| crate::exec::which(name))
}

/// Reads the workspace of the Cargo project at `root`; cargo's own message when it fails.
pub fn load(root: &Path, settings: &Settings) -> IdeResult<CargoWorkspace> {
    let cargo = cargo(root, settings).ok_or_else(|| IdeError::unavailable("`cargo` not found"))?;
    let mut cmd = Command::new(&cargo);
    cmd.args(["metadata", "--format-version", "1", "--no-deps", "--offline"]).current_dir(root);
    cmd.env("PATH", crate::exec::search_path_for(&cmd));
    let out = ide_core::process::prepare(&mut cmd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| IdeError::unavailable(format!("cannot run {}: {e}", cargo.display())))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let message = stderr.trim().strip_prefix("error: ").unwrap_or(stderr.trim()).to_owned();
        return Err(IdeError::invalid(message));
    }
    parse(&String::from_utf8_lossy(&out.stdout))
}

/// The features a cargo command selecting `package` may name (`--features`), from the project's
/// chosen `package/feature` list: those of `package`, or all when the command selects every member
/// of a virtual workspace (`package` is `None` and there is no root package).
pub fn features_for(selected: &[String], package: Option<&str>) -> Vec<String> {
    selected
        .iter()
        .filter(|f| match (package, f.split_once('/')) {
            (Some(p), Some((owner, _))) => owner == p,
            (None, Some(_)) => true,
            (_, None) => false,
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rustc_is_the_project_toolchains_before_the_one_on_the_path() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("toolchain/bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join(exe("rustc")), "").unwrap();
        let mut settings = Settings::default();
        settings.languages.rust.toolchain = dir.path().join("toolchain").to_string_lossy().into_owned();
        assert_eq!(rustc(dir.path(), &settings), Some(bin.join(exe("rustc"))));
        assert_eq!(cargo(dir.path(), &settings).filter(|c| c.starts_with(&bin)), None, "it has no cargo");
    }

    /// `cargo metadata --format-version 1 --no-deps` (cargo 1.100) of a workspace, trimmed.
    const METADATA: &str = r#"{"packages":[
      {"name":"app","version":"0.2.0","manifest_path":"/w/Cargo.toml","features":{"default":["fast"],"fast":[],"tls":["dep:rustls"]},
       "targets":[{"name":"app","kind":["bin"],"src_path":"/w/src/main.rs"},
                  {"name":"tool","kind":["bin"],"src_path":"/w/src/bin/tool.rs","required-features":["tls"]},
                  {"name":"build-script-build","kind":["custom-build"],"src_path":"/w/build.rs"}]},
      {"name":"core","version":"0.1.0","manifest_path":"/w/core/Cargo.toml","features":{},
       "targets":[{"name":"core","kind":["rlib","cdylib"],"src_path":"/w/core/src/lib.rs"},
                  {"name":"it","kind":["test"],"src_path":"/w/core/tests/it.rs"},
                  {"name":"demo","kind":["example"],"src_path":"/w/core/examples/demo.rs"}]}],
      "workspace_members":[],"workspace_root":"/w","target_directory":"/w/target","version":1}"#;

    #[test]
    fn metadata_becomes_packages_targets_and_features() {
        let w = parse(METADATA).unwrap();
        assert_eq!(w.root, Path::new("/w"));
        assert_eq!(w.root_package.as_deref(), Some("app"));
        let app = &w.packages[0];
        assert_eq!(app.default_features, ["fast"]);
        assert_eq!(
            app.features,
            [
                CargoFeature { name: "fast".into(), enables: vec![] },
                CargoFeature { name: "tls".into(), enables: vec!["dep:rustls".into()] }
            ]
        );
        assert_eq!(app.targets[1].required_features, ["tls"]);
        let kinds: Vec<(&str, &str)> =
            w.packages[1].targets.iter().map(|t| (t.name.as_str(), t.kind.as_str())).collect();
        assert_eq!(kinds, [("core", "lib"), ("it", "test"), ("demo", "example")]);
    }

    #[test]
    fn a_command_names_only_the_features_of_the_packages_it_selects() {
        let chosen = ["app/fast".to_owned(), "core/simd".to_owned(), "stray".to_owned()];
        assert_eq!(features_for(&chosen, Some("core")), ["core/simd"]);
        assert_eq!(features_for(&chosen, None), ["app/fast", "core/simd"]);
    }
}
