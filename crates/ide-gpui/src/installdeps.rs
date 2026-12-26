//! Install Dependencies: one item in the context menus of a package manifest (project view, editor, editor tab) that
//! installs its dependencies in the Run window with its ecosystem's tool. `package.json` uses the detected Node.js
//! package manager, `composer.json` Composer, `Podfile` CocoaPods, and a Python manifest pip, uv, Poetry, PDM or
//! Pipenv. `go.mod` and `Package.swift` have items of their own.

use crate::prompt::Level;
use crate::workspace::{ToolId, Workspace};
use gpui_kit::*;

use ide_run::RunConfig;
use ide_workspace::dependencies::python::{is_requirements_file, is_requirements_path};
use std::path::{Path, PathBuf};

actions!(run, [InstallDependencies]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manifest {
    Node,
    Composer,
    Python,
    Pods,
}

impl Manifest {
    /// The manifest at `path` of the project at `root`; `None` for other files and those of installed packages.
    pub fn of(path: &Path, root: Option<&Path>) -> Option<Self> {
        let inside = root.and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path);
        let installed = ["node_modules", "vendor", "site-packages", "Pods"];
        if inside.parent()?.components().any(|c| installed.iter().any(|i| c.as_os_str() == *i)) {
            return None;
        }
        match path.file_name()?.to_str()? {
            "package.json" => Some(Self::Node),
            "composer.json" => Some(Self::Composer),
            "Podfile" => Some(Self::Pods),
            "pyproject.toml" | "Pipfile" => Some(Self::Python),
            _ if is_requirements_path(path, root) => Some(Self::Python),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Node => "Install Node.js Dependencies",
            Self::Composer => "Composer Install",
            Self::Python => "Install Python Dependencies",
            Self::Pods => "Pod Install",
        }
    }
}

/// The interpreter a Python manifest installs into, and whether it has pip (else `uv pip` installs into it).
pub struct Target {
    pub python: PathBuf,
    pub pip: bool,
}

impl Target {
    fn new(python: Option<PathBuf>) -> Self {
        let Some(python) = python else {
            return Self { python: if cfg!(windows) { "python" } else { "python3" }.into(), pip: true };
        };
        let pip = ["pip", "pip3", "pip.exe"].iter().any(|n| python.with_file_name(n).is_file());
        Self { python, pip }
    }
}

/// `manifest` run from its folder.
fn config(manifest: &Path, kind: &str, command: &str, args: &[&str], name: String) -> RunConfig {
    RunConfig {
        id: format!("install:{}", manifest.display()),
        name,
        kind: kind.into(),
        command: command.into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: manifest.parent().map(|p| p.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

fn tool(manifest: &Path, command: &str, arg: &str) -> RunConfig {
    config(manifest, "shell", command, &[arg], format!("{command} {arg}"))
}

/// How the Python manifest at `path` installs. A lock file picks the tool that wrote it, then the tool's table in
/// `pyproject.toml`; requirements files and plain projects install with pip into `target`. `None` for a
/// `pyproject.toml` that declares no project.
///
/// pip reads `-e .` from the folder it runs in, so `requirements/base.txt` installs from the folder above, unless
/// that is outside the project at `root`.
pub fn python_config(path: &Path, target: &Target, root: Option<&Path>) -> Option<RunConfig> {
    let pip = |args: &[&str]| {
        let python = target.python.to_string_lossy();
        if target.pip {
            let all = [&["-m", "pip", "install"], args].concat();
            config(path, "python", &python, &all, format!("pip install {}", args.join(" ")))
        } else {
            let all = [&["pip", "install", "--python", &python], args].concat();
            config(path, "shell", "uv", &all, format!("uv pip install {}", args.join(" ")))
        }
    };
    let name = path.file_name()?.to_str()?;
    match name {
        "Pipfile" => return Some(tool(path, "pipenv", "install")),
        "pyproject.toml" => {}
        _ if !is_requirements_file(name) && is_requirements_path(path, root) => {
            let mut run = pip(&["-r", &format!("requirements/{name}")]);
            run.cwd = path.parent().and_then(Path::parent).map(|p| p.to_path_buf().into());
            return Some(run);
        }
        _ => return Some(pip(&["-r", name])),
    }
    let tools = [("uv", "sync"), ("poetry", "install"), ("pdm", "install")];
    if let Some((command, arg)) = tools.iter().find(|(t, _)| path.with_file_name(format!("{t}.lock")).is_file()) {
        return Some(tool(path, command, arg));
    }
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let project: toml::Table = text.parse().unwrap_or_default();
    let has = |name: &str| project.get("tool").is_some_and(|t| t.get(name).is_some());
    if let Some((command, arg)) =
        ["poetry", "pdm", "uv"].iter().find(|t| has(t)).and_then(|t| tools.iter().find(|(tool, _)| tool == t))
    {
        return Some(tool(path, command, arg));
    }
    // A pyproject.toml with the settings of tools only has nothing to install.
    project.contains_key("project").then(|| pip(&["-e", "."]))
}

/// The manifest at `path` (the menu's when `asked`, else the open file), else the nearest one in the folders above
/// it, up to the project's.
fn nearest(path: Option<&Path>, asked: bool, root: &Path) -> Option<(PathBuf, Manifest)> {
    // An open file known only by its `requirements` folder may be prose: its own menu item installs it.
    let certain = |p: &Path| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| !n.ends_with(".txt") || is_requirements_file(n))
    };
    if let Some(path) = path.filter(|p| asked || certain(p))
        && let Some(found) = Manifest::of(path, Some(root))
    {
        return Some((path.to_path_buf(), found));
    }
    let names = ["package.json", "composer.json", "pyproject.toml", "Pipfile", "requirements.txt", "Podfile"];
    let from = path.and_then(Path::parent).filter(|p| p.starts_with(root)).unwrap_or(root);
    from.ancestors().take_while(|d| d.starts_with(root)).find_map(|dir| {
        let path = names.iter().map(|n| dir.join(n)).find(|p| p.is_file())?;
        let manifest = Manifest::of(&path, Some(root))?;
        Some((path, manifest))
    })
}

/// Installs the dependencies of the manifest at `path`; without one, of the active file's nearest manifest.
pub fn start(ws: &mut Workspace, path: Option<PathBuf>, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let asked = path.is_some();
    let path = path.or_else(|| ws.active_editor(cx).map(|e| e.read(cx).path.clone()));
    let Some((path, manifest)) = nearest(path.as_deref(), asked, &root) else {
        return ws.notify(Level::Warning, "No package manifest found.", cx);
    };
    let backend = ws.backend().clone();
    cx.spawn(async move |this, cx| {
        let config = match manifest {
            Manifest::Composer => Some(tool(&path, "composer", "install")),
            Manifest::Pods => Some(tool(&path, "pod", "install")),
            Manifest::Node => {
                let dir = path.parent().unwrap_or(&root).to_path_buf();
                cx.background_spawn(async move {
                    let dir = crate::npminstall::install_root(&dir, &root);
                    Some(crate::npminstall::install_config(&dir, ide_core::project_roots::package_manager(&dir)))
                })
                .await
            }
            Manifest::Python => {
                let near = path.clone();
                let python = cx.update(|cx| {
                    backend.call_trusted(cx, move |host, w| async move {
                        ide_host::ops::sdk::sdk_python_effective(&host, &w, Some(near)).await
                    })
                });
                let python = python.await.ok().flatten().map(|p| p.to_path_buf());
                let path = path.clone();
                cx.background_spawn(async move { python_config(&path, &Target::new(python), Some(&root)) }).await
            }
        };
        this.update(cx, |this, cx| {
            let Some(config) = config else {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let text = "Nothing to install: {name} declares no project or dependency tool.";
                return this.notify(Level::Info, crate::locale::message(text, "name", &name), cx);
            };
            this.show_tool(ToolId::Run, cx);
            let run = this.run_bar().read(cx).run().clone();
            cx.defer(move |cx| run.update(cx, |r, cx| r.start_then(config, |r, _, cx| r.reload(cx), cx)));
        })
        .ok();
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{Manifest, Target, nearest, python_config};
    use std::path::Path;

    #[test]
    fn manifests_of_the_project_install_and_those_of_packages_do_not() {
        let of = |p: &str| Manifest::of(Path::new(p), Some(Path::new("/vendor/app")));
        assert_eq!(of("/vendor/app/web/package.json"), Some(Manifest::Node));
        assert_eq!(of("/vendor/app/node_modules/x/package.json"), None);
        assert_eq!(of("/vendor/app/composer.json"), Some(Manifest::Composer));
        assert_eq!(of("/vendor/app/vendor/x/composer.json"), None);
        for python in
            ["requirements-dev.txt", "dev-requirements.txt", "requirements/base.txt", "pyproject.toml", "Pipfile"]
        {
            assert_eq!(of(&format!("/vendor/app/{python}")), Some(Manifest::Python));
        }
        assert_eq!(of("/vendor/app/ios/Podfile"), Some(Manifest::Pods));
        assert_eq!(of("/vendor/app/main.py"), None);
    }

    #[test]
    fn a_python_manifest_installs_with_the_tool_of_its_project() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str, text: &str| {
            let path = dir.path().join(name);
            std::fs::write(&path, text).unwrap();
            path
        };
        let line = |path: &Path, pip: bool| {
            python_config(path, &Target { python: "/v/bin/python".into(), pip }, Some(dir.path()))
                .map(|c| format!("{} {}", c.command, c.args.join(" ")))
        };
        let requirements = at("requirements-dev.txt", "");
        assert_eq!(line(&requirements, true).unwrap(), "/v/bin/python -m pip install -r requirements-dev.txt");
        assert_eq!(
            line(&requirements, false).unwrap(),
            "uv pip install --python /v/bin/python -r requirements-dev.txt",
            "an environment of uv has no pip"
        );
        std::fs::create_dir(dir.path().join("requirements")).unwrap();
        let grouped = at("requirements/base.txt", "");
        assert_eq!(line(&grouped, true).unwrap(), "/v/bin/python -m pip install -r requirements/base.txt");
        let run = python_config(&grouped, &Target { python: "python".into(), pip: true }, Some(dir.path())).unwrap();
        assert_eq!(run.cwd.as_deref(), Some(dir.path()), "`-e .` in it is the project");
        assert_eq!(nearest(Some(&grouped), true, dir.path()), Some((grouped.clone(), Manifest::Python)));
        assert_eq!(nearest(Some(&grouped), false, dir.path()), None, "the open file may be prose");
        assert_eq!(line(&at("Pipfile", ""), true).unwrap(), "pipenv install");
        assert_eq!(line(&at("pyproject.toml", "[tool.black]\n"), true), None);
        let project = at("pyproject.toml", "[project]\nname = 'a'\n");
        assert_eq!(line(&project, true).unwrap(), "/v/bin/python -m pip install -e .");
        at("pyproject.toml", "[project]\nname = 'a'\n[tool.poetry.dependencies]\n");
        assert_eq!(line(&project, true).unwrap(), "poetry install");
        at("uv.lock", "");
        assert_eq!(line(&project, true).unwrap(), "uv sync", "a lock file wins");
    }
}
