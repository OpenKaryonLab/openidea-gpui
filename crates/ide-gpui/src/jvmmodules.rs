//! The Maven and Gradle modules a Java tool (JShell Console, Generate Javadoc) can work on.

use crate::backend::Backend;
use gpui_kit::*;
use ide_build::BuildModel;
use ide_core::IdeResult;
use ide_host::ops;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JvmModule {
    /// Relative to the project (`""`: the project folder), absolute outside it.
    pub dir: String,
    pub name: String,
}

/// The modules with classes of their own; `pom` packaging only groups modules, so it is left out when others exist.
pub fn jvm_modules(model: &BuildModel) -> Vec<JvmModule> {
    let mut found: BTreeMap<&str, (&str, bool)> = BTreeMap::new();
    for p in model.maven.iter().flat_map(|m| &m.projects) {
        found.insert(&p.dir, (&p.artifact_id, p.packaging == "pom"));
    }
    for p in model.gradle.iter().flat_map(|g| &g.projects) {
        found.insert(&p.dir, (&p.name, false));
    }
    let every = found.values().all(|(_, groups)| *groups);
    found
        .into_iter()
        .filter(|(_, (_, groups))| every || !groups)
        .map(|(dir, (name, _))| JvmModule { dir: dir.to_owned(), name: name.to_owned() })
        .collect()
}

/// The module of `file` (relative to the project), or `None` when the user has to choose: no file is open, or it
/// belongs to the root of a multi-module build without being one of its sources.
pub fn module_of<'a>(file: Option<&str>, modules: &'a [JvmModule]) -> Option<&'a JvmModule> {
    if let [only] = modules {
        return Some(only);
    }
    let file = file?;
    let inside = |m: &&JvmModule| !m.dir.is_empty() && Path::new(file).starts_with(&m.dir);
    modules
        .iter()
        .filter(inside)
        .max_by_key(|m| m.dir.len())
        .or_else(|| modules.iter().find(|m| m.dir.is_empty() && file.starts_with("src/")))
}

/// The modules of the project at `root` and the one of `file`. Without a Maven or Gradle build: the folder a run of
/// the file takes, else the project's.
pub fn load(
    backend: &Backend,
    root: &Path,
    file: Option<&Path>,
    cx: &App,
) -> Task<IdeResult<(Vec<JvmModule>, Option<JvmModule>)>> {
    let file = file.map(|f| f.strip_prefix(root).unwrap_or(f).to_string_lossy().replace('\\', "/"));
    let project = root.file_name().unwrap_or_default().to_string_lossy().into_owned();
    backend.call_trusted(cx, move |host, w| async move {
        let modules = jvm_modules(&ops::build::build_model(&host, &w).await?);
        if modules.is_empty() {
            let dir = file.as_deref().and_then(crate::javarun::module_of).unwrap_or_default();
            let name = dir.rsplit('/').next().filter(|n| !n.is_empty()).map_or(project, str::to_owned);
            let module = JvmModule { dir, name };
            return Ok((vec![module.clone()], Some(module)));
        }
        let module = module_of(file.as_deref(), &modules).cloned();
        Ok((modules, module))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_file_names_its_module_unless_it_is_only_in_the_root_folder() {
        let module = |dir: &str| JvmModule { dir: dir.into(), name: dir.into() };
        let modules = [module(""), module("app"), module("app/core"), module("application")];
        let of = |file| module_of(file, &modules).map(|m| m.dir.as_str());
        assert_eq!(of(Some("app/src/main/java/A.java")), Some("app"));
        assert_eq!(of(Some("app/core/pom.xml")), Some("app/core"));
        assert_eq!(of(Some("application/pom.xml")), Some("application"));
        assert_eq!(of(Some("src/main/java/A.java")), Some(""));
        assert_eq!(of(Some("README.md")), None);
        assert_eq!(of(None), None);
        assert_eq!(module_of(None, &modules[1..2]).map(|m| m.dir.as_str()), Some("app"));
    }
}
