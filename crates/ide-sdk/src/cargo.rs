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
    /// `publish`: `None` for any registry, an empty list for `publish = false`, else the registries allowed.
    #[serde(default)]
    pub publish: Option<Vec<String>>,
    #[serde(default)]
    pub dependencies: Vec<CargoDependency>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct CargoDependency {
    /// The package's name (not the rename).
    pub name: String,
    /// The version requirement; `*` when the manifest gives none.
    pub req: String,
    /// `None` for a normal dependency, else `dev` or `build`.
    pub kind: Option<String>,
    /// The folder of a path dependency.
    pub path: Option<PathBuf>,
    /// The index URL of a dependency from an alternate registry; `None` for crates.io or a path.
    pub registry: Option<String>,
    /// `git+…` for a git dependency, `registry+…` for a registry one, `None` for a path.
    #[serde(default)]
    pub source: Option<String>,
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
    #[serde(default)]
    publish: Option<Vec<String>>,
    #[serde(default)]
    dependencies: Vec<MetaDependency>,
}

#[derive(Deserialize)]
struct MetaDependency {
    name: String,
    req: String,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    path: Option<PathBuf>,
    #[serde(default)]
    registry: Option<String>,
    #[serde(default)]
    source: Option<String>,
}

#[derive(Deserialize)]
struct MetaTarget {
    name: String,
    kind: Vec<String>,
    src_path: PathBuf,
    #[serde(default, rename = "required-features")]
    required_features: Vec<String>,
}

/// The index of crates.io, git or sparse: `registry = "crates-io"` gives its URL.
fn is_crates_io(index: &str) -> bool {
    let url = index.trim_start_matches("registry+").trim_end_matches('/');
    matches!(
        url,
        "https://github.com/rust-lang/crates.io-index" | "sparse+https://index.crates.io" | "https://index.crates.io"
    )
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
                publish: p.publish,
                dependencies: p
                    .dependencies
                    .into_iter()
                    .map(|d| CargoDependency {
                        name: d.name,
                        req: d.req,
                        kind: d.kind,
                        path: d.path,
                        registry: d.registry.filter(|r| !is_crates_io(r)),
                        source: d.source,
                    })
                    .collect(),
            }
        })
        .collect();
    Ok(CargoWorkspace { root: meta.workspace_root, packages, root_package })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindingLevel {
    /// Confirmed from the manifests: publishing fails.
    Blocker,
    /// Cannot be told without the registry or the other manifest.
    Unknown,
    Info,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub level: FindingLevel,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishStep {
    pub name: String,
    pub version: String,
    pub manifest: PathBuf,
    /// The steps that use this one directly, in plan order; empty for the selected package.
    pub needed_by: Vec<String>,
    pub findings: Vec<Finding>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PublishPlan {
    /// Dependencies first, the selected package last, each local crate once.
    pub steps: Vec<PublishStep>,
    /// What holds for the whole plan.
    pub notes: Vec<Finding>,
}

struct Walk<'a> {
    w: &'a CargoWorkspace,
    /// 0 unseen, 1 on the stack, 2 done.
    state: Vec<u8>,
    order: Vec<usize>,
    needed_by: Vec<Vec<usize>>,
    findings: Vec<Vec<Finding>>,
    /// The local crates each crate uses.
    uses: Vec<Vec<usize>>,
}

impl Walk<'_> {
    fn add(&mut self, at: usize, level: FindingLevel, text: String) {
        let finding = Finding { level, text };
        if !self.findings[at].contains(&finding) {
            self.findings[at].push(finding);
        }
    }

    fn visit(&mut self, i: usize) {
        let w = self.w;
        self.state[i] = 1;
        let crates_io_only = matches!(&w.packages[i].publish, Some(l) if l.len() == 1 && l[0] == "crates-io");
        let mut edges = Vec::new();
        for d in &w.packages[i].dependencies {
            let dev = d.kind.as_deref() == Some("dev");
            if let (Some(url), true, false) = (&d.registry, crates_io_only, dev && d.path.is_some()) {
                let text = format!("publishes only to crates.io but '{}' comes from another registry ({url})", d.name);
                self.add(i, FindingLevel::Blocker, text);
            }
            if dev {
                continue;
            }
            let git = d.source.as_deref().is_some_and(|s| s.starts_with("git+"));
            if d.req == "*" {
                match &d.registry {
                    None => {
                        let text =
                            format!("'{}' has no version requirement (or \"*\"), which crates.io rejects", d.name);
                        self.add(i, FindingLevel::Blocker, text);
                    }
                    Some(url) if d.path.is_some() || git => {
                        let text = format!(
                            "'{}' has no version requirement or \"*\": cargo always refuses a missing version, a written \"*\" depends on {url}, and the metadata cannot tell them apart",
                            d.name
                        );
                        self.add(i, FindingLevel::Unknown, text);
                    }
                    Some(url) => {
                        let text = format!("'{}' requires \"*\"; cannot tell offline whether {url} accepts it", d.name);
                        self.add(i, FindingLevel::Unknown, text);
                    }
                }
            }
            let Some(path) = &d.path else { continue };
            match w.packages.iter().position(|p| p.manifest.parent() == Some(path.as_path())) {
                Some(j) => edges.push((j, d)),
                None => {
                    let manifest = path.join("Cargo.toml");
                    let text =
                        format!("'{}' is a path dependency outside the workspace ({})", d.name, manifest.display());
                    self.add(i, FindingLevel::Unknown, text);
                }
            }
        }
        edges.sort_by(|a, b| (&w.packages[a.0].name, a.0).cmp(&(&w.packages[b.0].name, b.0)));
        for (j, d) in edges {
            let to = &w.packages[j];
            match (&d.registry, &to.publish) {
                (None, Some(list)) if !list.is_empty() && !list.iter().any(|r| r == "crates-io") => {
                    let text =
                        format!("'{}' is expected on crates.io but publishes only to {}", to.name, list.join(", "));
                    self.add(i, FindingLevel::Blocker, text);
                }
                (Some(url), Some(list)) if !list.is_empty() => {
                    let text = format!(
                        "'{}' is expected from {url}; cannot match it with publish = [{}] offline",
                        to.name,
                        list.join(", ")
                    );
                    self.add(i, FindingLevel::Unknown, text);
                }
                _ => {}
            }
            if !self.needed_by[j].contains(&i) {
                self.needed_by[j].push(i);
                self.uses[i].push(j);
            }
            if self.state[j] == 0 {
                self.visit(j);
            }
        }
        self.state[i] = 2;
        self.order.push(i);
    }

    /// The crates `from` reaches through `uses`, itself only when it is in a cycle.
    fn reach(&self, from: usize) -> Vec<bool> {
        let mut seen = vec![false; self.uses.len()];
        let mut todo = self.uses[from].clone();
        while let Some(k) = todo.pop() {
            if !std::mem::replace(&mut seen[k], true) {
                todo.extend(&self.uses[k]);
            }
        }
        seen
    }
}

/// What publishing the member `root` takes, from the manifests alone: the local crates it reaches through normal
/// and build dependencies (matched by folder, so a rename does not matter), dependencies first.
pub fn publish_plan(w: &CargoWorkspace, root: usize) -> PublishPlan {
    let n = w.packages.len();
    let mut walk = Walk {
        w,
        state: vec![0; n],
        order: Vec::new(),
        needed_by: vec![Vec::new(); n],
        findings: vec![Vec::new(); n],
        uses: vec![Vec::new(); n],
    };
    walk.visit(root);
    let reach: Vec<Vec<bool>> = (0..n).map(|k| walk.reach(k)).collect();
    for k in walk.order.clone() {
        if reach[k][k] {
            let mut group: Vec<&str> =
                (0..n).filter(|&m| reach[k][m] && reach[m][k]).map(|m| w.packages[m].name.as_str()).collect();
            group.sort();
            walk.add(k, FindingLevel::Blocker, format!("Dependency cycle: {}", group.join(", ")));
        }
    }
    let mut position = vec![0; n];
    for (at, &i) in walk.order.iter().enumerate() {
        position[i] = at;
    }
    let steps = walk
        .order
        .iter()
        .map(|&i| {
            let p = &w.packages[i];
            let own = match &p.publish {
                Some(list) if list.is_empty() => {
                    Some(Finding { level: FindingLevel::Blocker, text: "publish = false".into() })
                }
                Some(list) => {
                    Some(Finding { level: FindingLevel::Info, text: format!("Only to: {}", list.join(", ")) })
                }
                None => None,
            };
            let mut by = walk.needed_by[i].clone();
            by.sort_by_key(|&k| position[k]);
            PublishStep {
                name: p.name.clone(),
                version: p.version.clone(),
                manifest: p.manifest.clone(),
                needed_by: by.into_iter().map(|k| w.packages[k].name.clone()).collect(),
                findings: own.into_iter().chain(walk.findings[i].iter().cloned()).collect(),
            }
        })
        .collect();
    let notes = vec![Finding {
        level: FindingLevel::Unknown,
        text: "Whether these versions are already on the registry cannot be told offline".into(),
    }];
    PublishPlan { steps, notes }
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

    fn member(name: &str, publish: Option<&[&str]>, dependencies: Vec<CargoDependency>) -> CargoPackage {
        CargoPackage {
            name: name.into(),
            version: "0.1.0".into(),
            manifest: format!("/w/{name}/Cargo.toml").into(),
            publish: publish.map(|l| l.iter().map(|r| r.to_string()).collect()),
            dependencies,
            ..Default::default()
        }
    }

    fn dep(name: &str) -> CargoDependency {
        CargoDependency {
            name: name.into(),
            req: "^0.1".into(),
            path: Some(format!("/w/{name}").into()),
            ..Default::default()
        }
    }

    fn plan_of(packages: Vec<CargoPackage>) -> PublishPlan {
        let w = CargoWorkspace { root: "/w".into(), packages, root_package: None };
        publish_plan(&w, 0)
    }

    fn names(plan: &PublishPlan) -> Vec<&str> {
        plan.steps.iter().map(|s| s.name.as_str()).collect()
    }

    fn texts(step: &PublishStep, level: FindingLevel) -> Vec<&str> {
        step.findings.iter().filter(|f| f.level == level).map(|f| f.text.as_str()).collect()
    }

    #[test]
    fn dependencies_come_first_each_once_and_only_the_reached_ones() {
        let dev = CargoDependency { kind: Some("dev".into()), ..dep("d") };
        let registry = CargoDependency { name: "serde".into(), req: "^1".into(), ..Default::default() };
        let plan = plan_of(vec![
            member("a", None, vec![dep("b"), dev, dep("c"), registry]),
            member("b", None, vec![dep("c")]),
            member("c", None, vec![]),
            member("d", None, vec![]),
            member("unrelated", None, vec![dep("c")]),
        ]);
        assert_eq!(names(&plan), ["c", "b", "a"]);
        assert_eq!(plan.steps[0].needed_by, ["b", "a"]);
        assert!(plan.steps[2].needed_by.is_empty());
        assert!(plan.steps.iter().all(|s| s.findings.is_empty()));
        assert_eq!(plan.notes.len(), 1);
    }

    #[test]
    fn a_build_dependency_counts_and_a_renamed_one_is_found_by_its_folder() {
        let build = CargoDependency { kind: Some("build".into()), ..dep("b") };
        let renamed = CargoDependency { name: "other".into(), ..dep("c") };
        let plan = plan_of(vec![
            member("a", None, vec![build, renamed]),
            member("b", None, vec![]),
            member("c", None, vec![]),
        ]);
        assert_eq!(names(&plan), ["b", "c", "a"]);
    }

    #[test]
    fn a_cycle_is_named_and_the_plan_ends() {
        let plan = plan_of(vec![
            member("a", None, vec![dep("b")]),
            member("b", None, vec![dep("c")]),
            member("c", None, vec![dep("b")]),
        ]);
        assert_eq!(names(&plan), ["c", "b", "a"]);
        let cycle = ["Dependency cycle: b, c"];
        assert_eq!(texts(&plan.steps[0], FindingLevel::Blocker), cycle);
        assert_eq!(texts(&plan.steps[1], FindingLevel::Blocker), cycle);
        assert!(plan.steps[2].findings.is_empty());
    }

    #[test]
    fn publish_false_blocks_its_own_step_only() {
        let plan = plan_of(vec![
            member("a", None, vec![dep("b")]),
            member("b", Some(&[]), vec![dep("c")]),
            member("c", None, vec![]),
        ]);
        assert_eq!(texts(&plan.steps[1], FindingLevel::Blocker), ["publish = false"]);
        assert!(plan.steps[0].findings.is_empty() && plan.steps[2].findings.is_empty());
    }

    #[test]
    fn a_path_dependency_without_a_version_blocks_the_crate_that_uses_it() {
        let bare = CargoDependency { req: "*".into(), ..dep("b") };
        let plan = plan_of(vec![member("a", None, vec![bare]), member("b", None, vec![])]);
        assert_eq!(
            texts(&plan.steps[1], FindingLevel::Blocker),
            ["'b' has no version requirement (or \"*\"), which crates.io rejects"]
        );
    }

    #[test]
    fn a_registry_list_is_information_and_a_mismatch_is_a_blocker_only_when_it_is_certain() {
        let at_url = CargoDependency { registry: Some("sparse+https://r.example/index/".into()), ..dep("b") };
        let plan = plan_of(vec![member("a", None, vec![dep("b")]), member("b", Some(&["my-reg"]), vec![])]);
        assert_eq!(texts(&plan.steps[0], FindingLevel::Info), ["Only to: my-reg"]);
        assert_eq!(
            texts(&plan.steps[1], FindingLevel::Blocker),
            ["'b' is expected on crates.io but publishes only to my-reg"]
        );
        let plan = plan_of(vec![member("a", None, vec![at_url.clone()]), member("b", Some(&["my-reg"]), vec![])]);
        assert!(texts(&plan.steps[1], FindingLevel::Blocker).is_empty());
        assert_eq!(texts(&plan.steps[1], FindingLevel::Unknown).len(), 1);
        let plan = plan_of(vec![member("a", None, vec![dep("b")]), member("b", Some(&["crates-io", "x"]), vec![])]);
        assert!(texts(&plan.steps[1], FindingLevel::Blocker).is_empty());
        let plan = plan_of(vec![member("a", None, vec![at_url]), member("b", None, vec![])]);
        assert!(plan.steps[1].findings.is_empty());
    }

    #[test]
    fn a_path_dependency_outside_the_workspace_is_unknown_with_its_manifest() {
        let outside = CargoDependency { path: Some("/elsewhere/x".into()), ..dep("x") };
        let dev = CargoDependency { kind: Some("dev".into()), ..outside.clone() };
        let plan = plan_of(vec![member("a", None, vec![outside, dev])]);
        assert_eq!(names(&plan), ["a"]);
        let unknown = texts(&plan.steps[0], FindingLevel::Unknown);
        assert_eq!(unknown.len(), 1);
        assert!(
            unknown[0].contains(&Path::new("/elsewhere/x").join("Cargo.toml").display().to_string()),
            "{unknown:?}"
        );
    }

    #[test]
    fn metadata_gives_the_publish_list_and_the_dependencies() {
        let json = r#"{"packages":[
          {"name":"a","version":"0.1.0","manifest_path":"/w/a/Cargo.toml","publish":["my-reg"],"targets":[],"features":{},
           "dependencies":[
             {"name":"b","req":"*","kind":null,"rename":"bb","path":"/w/b","registry":null,"optional":false,"target":null},
             {"name":"x","req":"^1","kind":"dev","registry":"sparse+https://r.example/index/"}]},
          {"name":"b","version":"0.1.0","manifest_path":"/w/b/Cargo.toml","publish":null,"targets":[],"features":{},"dependencies":[]}],
          "workspace_members":[],"workspace_root":"/w","target_directory":"/w/target","version":1}"#;
        let w = parse(json).unwrap();
        assert_eq!(w.packages[0].publish, Some(vec!["my-reg".to_owned()]));
        assert_eq!(w.packages[1].publish, None);
        let [b, x] = &w.packages[0].dependencies[..] else { panic!("two dependencies") };
        assert_eq!((b.req.as_str(), b.kind.as_deref(), b.path.as_deref()), ("*", None, Some(Path::new("/w/b"))));
        assert_eq!((x.kind.as_deref(), x.registry.as_deref()), (Some("dev"), Some("sparse+https://r.example/index/")));
    }

    #[test]
    fn every_crate_that_can_reach_itself_is_flagged() {
        let plan = plan_of(vec![
            member("a", None, vec![dep("b"), dep("c")]),
            member("b", None, vec![dep("a")]),
            member("c", None, vec![dep("b")]),
        ]);
        assert_eq!(plan.steps.len(), 3);
        for step in &plan.steps {
            assert_eq!(texts(step, FindingLevel::Blocker), ["Dependency cycle: a, b, c"], "{}", step.name);
        }
        let own = plan_of(vec![member("a", None, vec![dep("a")])]);
        assert_eq!(texts(&own.steps[0], FindingLevel::Blocker), ["Dependency cycle: a"]);
    }

    #[test]
    fn a_missing_version_blocks_for_a_path_outside_the_workspace_and_for_git() {
        let outside = CargoDependency { req: "*".into(), path: Some("/elsewhere/x".into()), ..dep("x") };
        let git = CargoDependency {
            name: "g".into(),
            req: "*".into(),
            source: Some("git+https://example.com/g.git".into()),
            ..Default::default()
        };
        let with_version = CargoDependency { req: "^1".into(), ..git.clone() };
        let dev = CargoDependency { kind: Some("dev".into()), ..git.clone() };
        let plan = plan_of(vec![member("a", None, vec![outside, git, with_version, dev])]);
        let blockers = texts(&plan.steps[0], FindingLevel::Blocker);
        assert_eq!(blockers.len(), 2, "{blockers:?}");
        assert!(blockers[0].starts_with("'x' has no version") && blockers[1].starts_with("'g' has no version"));
        assert_eq!(texts(&plan.steps[0], FindingLevel::Unknown).len(), 1, "the outside note stays");
    }

    #[test]
    fn a_wildcard_for_another_registry_is_unknown_not_a_blocker() {
        let url = "sparse+https://r.example/index/";
        let bare = CargoDependency { req: "*".into(), registry: Some(url.into()), ..dep("b") };
        let plan = plan_of(vec![member("a", None, vec![bare]), member("b", None, vec![])]);
        assert!(texts(&plan.steps[1], FindingLevel::Blocker).is_empty());
        assert!(texts(&plan.steps[1], FindingLevel::Unknown)[0].contains("no version requirement"));
    }

    #[test]
    fn a_crates_io_only_crate_cannot_depend_on_another_registry() {
        let url = "sparse+https://r.example/index/";
        let from_reg =
            CargoDependency { name: "x".into(), req: "^1".into(), registry: Some(url.into()), ..Default::default() };
        let dev = CargoDependency { kind: Some("dev".into()), ..from_reg.clone() };
        let only = |list: &[&str], deps| plan_of(vec![member("a", Some(list), deps)]);
        let plan = only(&["crates-io"], vec![from_reg.clone(), dev.clone()]);
        assert_eq!(
            texts(&plan.steps[0], FindingLevel::Blocker),
            [format!("publishes only to crates.io but 'x' comes from another registry ({url})")]
        );
        assert_eq!(texts(&only(&["crates-io"], vec![dev]).steps[0], FindingLevel::Blocker).len(), 1);
        let dev_path = CargoDependency { kind: Some("dev".into()), path: Some("/w/b".into()), ..from_reg.clone() };
        assert!(texts(&only(&["crates-io"], vec![dev_path]).steps[0], FindingLevel::Blocker).is_empty());
        assert!(texts(&only(&["crates-io", "r"], vec![from_reg]).steps[0], FindingLevel::Blocker).is_empty());
    }

    #[test]
    fn an_explicit_crates_io_registry_is_no_alternate_registry() {
        let json = r#"{"packages":[
          {"name":"a","version":"0.1.0","manifest_path":"/w/a/Cargo.toml","targets":[],"features":{},
           "dependencies":[
             {"name":"s","req":"^1","registry":"https://github.com/rust-lang/crates.io-index","source":"registry+https://github.com/rust-lang/crates.io-index"},
             {"name":"t","req":"^1","registry":"sparse+https://index.crates.io/"},
             {"name":"g","req":"*","registry":null,"source":"git+https://example.com/g.git"},
             {"name":"o","req":"^1","registry":"sparse+https://r.example/index/"}]}],
          "workspace_members":[],"workspace_root":"/w","target_directory":"/w/target","version":1}"#;
        let deps = &parse(json).unwrap().packages[0].dependencies;
        let registries: Vec<_> = deps.iter().map(|d| d.registry.as_deref()).collect();
        assert_eq!(registries, [None, None, None, Some("sparse+https://r.example/index/")]);
        assert_eq!(deps[2].source.as_deref(), Some("git+https://example.com/g.git"));
    }

    #[test]
    fn a_wildcard_from_crates_io_is_a_blocker() {
        let star = CargoDependency { name: "x".into(), req: "*".into(), ..Default::default() };
        let plan = plan_of(vec![member("a", None, vec![star])]);
        assert_eq!(texts(&plan.steps[0], FindingLevel::Blocker).len(), 1);
    }
}
