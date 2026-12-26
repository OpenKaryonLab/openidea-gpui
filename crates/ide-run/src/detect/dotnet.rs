//! Runnable .NET projects and launch profiles, without a solution model.

use crate::{
    RunConfig,
    dotnet::{is_project_file, parse_project_file, profiles, solution_projects},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

fn is_skipped_dir(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with('.')
        || matches!(
            lower.as_str(),
            "bin"
                | "obj"
                | "node_modules"
                | "target"
                | "build"
                | "dist"
                | "vendor"
                | "packages"
                | "out"
                | "venv"
                | "__pycache__"
                | "sourcepackages"
                | "pods"
                | "carthage"
                | "deriveddata"
        )
        || ide_workspace::unreal::GENERATED_DIRS.iter().any(|dir| dir.eq_ignore_ascii_case(&lower))
}

/// The .NET project files below `root` and those its solutions name.
pub fn project_files(root: &Path) -> BTreeSet<PathBuf> {
    let (solutions, mut projects) = files(root);
    for (path, src) in solutions {
        let xml = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("slnx"));
        projects.extend(solution_projects(&src, xml).into_iter().filter_map(|p| Some(path.parent()?.join(p))));
    }
    projects.into_iter().filter_map(|p| dunce::canonicalize(p).ok()).collect()
}

/// The solutions below `root` with their text, and the project files.
pub fn files(root: &Path) -> (BTreeMap<PathBuf, String>, BTreeSet<PathBuf>) {
    let mut dirs = vec![root.to_path_buf()];
    let mut projects = BTreeSet::new();
    let mut solutions = BTreeMap::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else { continue };
            let file_name = entry.file_name();
            if file_type.is_dir() {
                // Case-insensitive: Unreal's generated trees (`Binaries`, `Intermediate`, …) hold
                // tens of thousands of files and copies of the engine's own tool projects.
                if !is_skipped_dir(&file_name.to_string_lossy()) {
                    dirs.push(entry.path());
                }
            } else if file_type.is_file() {
                let name_path = Path::new(&file_name);
                if is_project_file(name_path) {
                    projects.insert(entry.path());
                    continue;
                }
                let Some(ext) = name_path.extension().and_then(|e| e.to_str()) else { continue };
                if (ext.eq_ignore_ascii_case("sln") || ext.eq_ignore_ascii_case("slnx"))
                    && let Ok(src) = fs::read_to_string(entry.path())
                {
                    solutions.insert(entry.path(), src);
                }
            }
        }
    }
    (solutions, projects)
}

pub(crate) fn detect(root: &Path, out: &mut Vec<RunConfig>) {
    let projects = project_files(root);
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.into());
    for path in projects {
        let Some(project) = parse_project_file(&path, &root) else { continue };
        let rel = path.strip_prefix(&root).unwrap_or(&path).to_string_lossy().replace('\\', "/");
        let name = path.file_stem().unwrap_or_default().to_string_lossy();
        let profiles = profiles(&path);
        let mut params = BTreeMap::from([
            ("project".into(), rel.clone()),
            ("framework".into(), project.frameworks.first().cloned().unwrap_or_default()),
            ("frameworks".into(), project.frameworks.join(";")),
            ("profiles".into(), serde_json::to_string(&profiles).unwrap_or_default()),
            ("launchProfile".into(), String::new()),
            ("programArgs".into(), String::new()),
        ]);
        if project.executable && !project.test {
            out.push(detected(&rel, &name, "", params.clone(), false));
            for profile in profiles.keys() {
                params.insert("launchProfile".into(), profile.clone());
                out.push(detected(&rel, &name, profile, params.clone(), false));
            }
        }
        if project.test {
            params.insert("launchProfile".into(), String::new());
            out.push(detected(&rel, &name, "", params, true));
        }
    }
}

fn detected(project: &str, name: &str, profile: &str, params: BTreeMap<String, String>, test: bool) -> RunConfig {
    let op = if test { "test" } else { "run" };
    let mut config = super::config(
        format!("dotnet:{project}:{op}:{profile}"),
        if test {
            format!("dotnet test ({name})")
        } else if profile.is_empty() {
            format!("{name} (.NET Project)")
        } else {
            format!("{name}: {profile}")
        },
        if test { "dotnet-test" } else { "dotnet" },
        "dotnet",
        &[],
    );
    config.args = command_args(&params, test);
    config.is_test = test;
    config.debug_adapter = Some("netcoredbg".into());
    config.extras.params = params;
    if !test {
        config.extras.before_launch.push(crate::BeforeLaunchTask { kind: "dotnetBuild".into(), ..Default::default() });
    }
    config
}

fn command_args(params: &BTreeMap<String, String>, test: bool) -> Vec<String> {
    let mut args = if test {
        vec!["test".into(), params.get("project").cloned().unwrap_or_default()]
    } else {
        vec!["run".into(), "--project".into(), params.get("project").cloned().unwrap_or_default()]
    };
    if let Some(framework) = params.get("framework").filter(|s| !s.is_empty()) {
        args.extend(["--framework".into(), framework.clone()]);
    }
    if !test {
        if let Some(profile) = params.get("launchProfile").filter(|s| !s.is_empty()) {
            args.extend(["--launch-profile".into(), profile.clone()]);
        } else {
            args.push("--no-launch-profile".into());
        }
    }
    args
}
