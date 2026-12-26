//! The .NET solutions of a project for the Solution pane: solution folders, projects and what the project files
//! reference. Read from the files alone, without MSBuild, so it needs no SDK; conditions are not evaluated.

use crate::detect::{dotnet_files, dotnet_project_files};
use crate::dotnet::{Element, elements, project_tags};
use ide_core::IpcPath;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

const SOLUTION_FOLDER: &str = "2150E333-8FDC-42A3-9474-1A3956D46DE8";
/// Solution folders in solution folders deeper than this are a cycle.
const MAX_DEPTH: usize = 64;

/// A virtual folder of a solution: its folder names, its solution items and its projects.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Folder {
    pub path: Vec<String>,
    pub files: Vec<IpcPath>,
    pub projects: Vec<IpcPath>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Solution {
    pub path: IpcPath,
    /// Every project, those in folders included.
    pub projects: Vec<IpcPath>,
    /// Parents before children.
    pub folders: Vec<Folder>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Package {
    pub name: String,
    /// Empty when the project files do not say.
    pub version: String,
}

/// A project and what its file references by itself; what these bring in turn is not known without a restore.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Project {
    pub path: IpcPath,
    /// A solution lists it, but the file is not there.
    pub missing: bool,
    pub packages: Vec<Package>,
    pub projects: Vec<IpcPath>,
    pub frameworks: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize, specta::Type)]
pub struct Workspace {
    pub solutions: Vec<Solution>,
    /// The projects outside every solution.
    pub loose: Vec<IpcPath>,
    /// Those of the solutions and the loose ones.
    pub projects: Vec<Project>,
}

/// `relative` of a solution or project file, with `\` or `/`, below `dir`.
fn resolve(dir: &Path, relative: &str) -> PathBuf {
    let mut out = PathBuf::new();
    for part in dir.join(relative.trim().replace('\\', "/")).components() {
        match part {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            part => out.push(part),
        }
    }
    out
}

/// Any MSBuild project, a JavaScript or SQL one too.
fn is_project(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e.to_string_lossy().to_ascii_lowercase().ends_with("proj"))
}

fn is_xml(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("slnx"))
}

/// The solution at `path` whose text is `src`.
pub fn parse(path: &Path, src: &str) -> Solution {
    let dir = path.parent().unwrap_or(Path::new(""));
    let (projects, mut folders) = if is_xml(path) { parse_xml(dir, src) } else { parse_classic(dir, src) };
    folders.sort_by_key(|f| f.path.len());
    let mut seen = BTreeSet::new();
    let projects = projects.into_iter().filter(|p| seen.insert(p.clone())).map(Into::into).collect();
    Solution { path: path.into(), projects, folders }
}

fn parse_xml(dir: &Path, src: &str) -> (Vec<PathBuf>, Vec<Folder>) {
    let tags = elements(src).unwrap_or_default();
    let mut folders: BTreeMap<usize, Folder> = BTreeMap::new();
    let mut projects = Vec::new();
    for (i, tag) in tags.iter().enumerate() {
        let attr = |name: &str| tag.attrs.get(name).map(String::as_str).unwrap_or_default();
        let folder = tag.parent.and_then(|p| folders.get_mut(&p));
        match tag.name.as_str() {
            "Folder" => {
                let path: Vec<String> = attr("Name").split('/').filter(|n| !n.is_empty()).map(str::to_owned).collect();
                if !path.is_empty() {
                    folders.insert(i, Folder { path, ..Default::default() });
                }
            }
            "Project" if is_project(attr("Path")) => {
                let project = resolve(dir, attr("Path"));
                projects.push(project.clone());
                if let Some(folder) = folder {
                    folder.projects.push(project.into());
                }
            }
            "File" if !attr("Path").is_empty() => {
                if let Some(folder) = folder {
                    folder.files.push(resolve(dir, attr("Path")).into());
                }
            }
            _ => {}
        }
    }
    (projects, folders.into_values().collect())
}

#[derive(Default)]
struct Entry {
    folder: bool,
    name: String,
    path: String,
    items: Vec<String>,
}

fn parse_classic(dir: &Path, src: &str) -> (Vec<PathBuf>, Vec<Folder>) {
    let mut entries: Vec<(String, Entry)> = Vec::new();
    let mut parents: BTreeMap<String, String> = BTreeMap::new();
    let (mut open, mut items, mut nested) = (false, false, false);
    let guid = |text: &str| text.trim().trim_matches(['{', '}']).to_ascii_uppercase();
    for line in src.lines().map(str::trim) {
        if line.starts_with("Project(") {
            // Project("{type}") = "name", "path", "{id}"
            let quoted: Vec<&str> = line.split('"').skip(1).step_by(2).collect();
            let &[kind, name, path, id] = &quoted[..] else { continue };
            let folder = guid(kind) == SOLUTION_FOLDER;
            entries.push((guid(id), Entry { folder, name: name.into(), path: path.into(), items: Vec::new() }));
            open = true;
        } else if line == "EndProject" {
            open = false;
        } else if line.starts_with("ProjectSection(SolutionItems)") {
            items = true;
        } else if line == "EndProjectSection" {
            items = false;
        } else if line.starts_with("GlobalSection(NestedProjects)") {
            nested = true;
        } else if line == "EndGlobalSection" {
            nested = false;
        } else if let Some((key, value)) = line.split_once('=') {
            if nested {
                parents.insert(guid(key), guid(value));
            } else if let Some((_, entry)) = entries.last_mut().filter(|_| items && open) {
                entry.items.push(key.trim().to_owned());
            }
        }
    }
    let by_id: BTreeMap<&str, &Entry> = entries.iter().map(|(id, e)| (id.as_str(), e)).collect();
    // The names of the folders from the top down to `id`; none for what is no folder or is in itself.
    let path_of = |id: &str| {
        let (mut names, mut at) = (Vec::new(), Some(id));
        while let Some(id) = at {
            let entry = by_id.get(id).filter(|e| e.folder && names.len() < MAX_DEPTH)?;
            names.insert(0, entry.name.clone());
            at = parents.get(id).map(String::as_str);
        }
        Some(names)
    };
    let mut folders: Vec<Folder> = Vec::new();
    for (id, entry) in entries.iter().filter(|(_, e)| e.folder) {
        let Some(path) = path_of(id) else { continue };
        let files = entry.items.iter().map(|f| resolve(dir, f).into());
        match folders.iter_mut().find(|f| f.path == path) {
            Some(same) => same.files.extend(files),
            None => folders.push(Folder { path, files: files.collect(), projects: Vec::new() }),
        }
    }
    let mut projects = Vec::new();
    for (id, entry) in entries.iter().filter(|(_, e)| !e.folder && is_project(&e.path)) {
        let project = resolve(dir, &entry.path);
        projects.push(project.clone());
        let path = parents.get(id).and_then(|up| path_of(up));
        if let Some(folder) = path.and_then(|path| folders.iter_mut().find(|f| f.path == path)) {
            folder.projects.push(project.into());
        }
    }
    (projects, folders)
}

/// CMake's Visual Studio generator writes solutions of C++ projects only.
fn is_native(solution: &Solution) -> bool {
    let native =
        |p: &IpcPath| p.extension().is_some_and(|e| ["vcxproj", "vcproj"].iter().any(|x| e.eq_ignore_ascii_case(x)));
    !solution.projects.is_empty() && solution.projects.iter().all(native)
}

/// The value of attribute `name`, or of the child element `name`, of the tag at `i`.
fn value<'a>(tags: &'a [Element], i: usize, name: &str) -> &'a str {
    let child = || tags[i + 1..].iter().find(|t| t.parent == Some(i) && t.name == name).map(|t| t.text.as_str());
    tags[i].attrs.get(name).map(String::as_str).or_else(child).unwrap_or_default().trim()
}

/// The versions `Directory.Packages.props` above `dir` gives packages (central package management).
fn central_versions(dir: &Path, root: &Path) -> BTreeMap<String, String> {
    let mut above = dir.ancestors().take_while(|d| d.starts_with(root));
    let Some(src) = above.find_map(|d| fs::read_to_string(d.join("Directory.Packages.props")).ok()) else {
        return BTreeMap::new();
    };
    let tags = elements(&src).unwrap_or_default();
    let versions = (0..tags.len()).filter(|i| tags[*i].name == "PackageVersion");
    versions.map(|i| (value(&tags, i, "Include").to_lowercase(), value(&tags, i, "Version").to_owned())).collect()
}

/// What the project file and the `Directory.Build.props` above it reference.
pub fn project(project: &Path, root: &Path) -> Project {
    let dir = project.parent().unwrap_or(root);
    let tags = project_tags(project, root).unwrap_or_default();
    let mut found = Project {
        path: project.into(),
        missing: !project.is_file(),
        packages: Vec::new(),
        projects: Vec::new(),
        frameworks: Vec::new(),
    };
    let mut central = None;
    for (i, tag) in tags.iter().enumerate() {
        let includes = || value(&tags, i, "Include").split(';').map(str::trim).filter(|n| !n.is_empty());
        match tag.name.as_str() {
            "PackageReference" => {
                for name in includes().map(str::to_owned) {
                    if found.packages.iter().any(|p| p.name.eq_ignore_ascii_case(&name)) {
                        continue;
                    }
                    let mut version = value(&tags, i, "Version").to_owned();
                    if version.is_empty() {
                        let central = central.get_or_insert_with(|| central_versions(dir, root));
                        version = central.get(&name.to_lowercase()).cloned().unwrap_or_default();
                    }
                    found.packages.push(Package { name, version });
                }
            }
            "ProjectReference" => {
                // A path MSBuild computes (`$(Root)/A.csproj`) is not known here.
                found.projects.extend(includes().filter(|n| !n.contains("$(")).map(|n| resolve(dir, n).into()));
            }
            "FrameworkReference" => found.frameworks.extend(includes().map(str::to_owned)),
            _ => {}
        }
    }
    let by_name = |a: &str, b: &str| a.to_lowercase().cmp(&b.to_lowercase());
    found.packages.sort_by(|a, b| by_name(&a.name, &b.name));
    found.projects.sort_by(|a, b| a.0.cmp(&b.0));
    found.projects.dedup();
    found.frameworks.sort();
    found.frameworks.dedup();
    found
}

/// The solutions and projects below `root`.
pub fn workspace(root: &Path) -> Workspace {
    let (solutions, projects) = dotnet_files(root);
    let solutions: Vec<Solution> = solutions
        .into_iter()
        .map(|(path, src)| parse(&path, &src))
        .filter(|s| !(is_native(s) || s.projects.is_empty() && s.folders.is_empty()))
        .collect();
    let listed: BTreeSet<&Path> = solutions.iter().flat_map(|s| &s.projects).map(|p| p.0.as_path()).collect();
    let loose: Vec<PathBuf> = projects.into_iter().filter(|p| !listed.contains(p.as_path())).collect();
    let projects = listed.into_iter().chain(loose.iter().map(PathBuf::as_path)).map(|p| project(p, root)).collect();
    Workspace { loose: loose.into_iter().map(Into::into).collect(), projects, solutions }
}

/// The project files at any depth below `dir`, a folder `dotnet new` wrote, and the solutions it wrote with them.
pub fn created(dir: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (solutions, _) = dotnet_files(dir);
    (dotnet_project_files(dir).into_iter().collect(), solutions.into_keys().collect())
}

/// `dotnet` arguments that add `projects` to `solution`, into the solution folder `folder` (empty for the top level).
/// Without a place the CLI makes solution folders out of the projects' paths.
pub fn add_args(solution: &Path, folder: &[String], projects: &[PathBuf]) -> Vec<String> {
    let mut args = vec!["sln".to_owned(), solution.to_string_lossy().into_owned(), "add".into()];
    match folder {
        [] => args.push("--in-root".into()),
        folder => args.extend(["--solution-folder".into(), folder.join("/")]),
    }
    args.extend(projects.iter().map(|p| p.to_string_lossy().into_owned()));
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLASSIC: &str = r#"
Project("{2150E333-8FDC-42A3-9474-1A3956D46DE8}") = "src", "src", "{AAAAAAAA-0000-0000-0000-000000000001}"
EndProject
Project("{2150E333-8FDC-42A3-9474-1A3956D46DE8}") = "libs", "libs", "{aaaaaaaa-0000-0000-0000-000000000002}"
	ProjectSection(SolutionItems) = preProject
		docs\notes.md = docs\notes.md
	EndProjectSection
EndProject
Project("{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}") = "Core", "src\Core\Core.csproj", "{BBBBBBBB-0000-0000-0000-000000000001}"
EndProject
Project("{FAE04EC0-301F-11D3-BF4B-00C04F79EFBC}") = "App", "App\App.csproj", "{BBBBBBBB-0000-0000-0000-000000000002}"
EndProject
Global
	GlobalSection(NestedProjects) = preSolution
		{AAAAAAAA-0000-0000-0000-000000000002} = {AAAAAAAA-0000-0000-0000-000000000001}
		{BBBBBBBB-0000-0000-0000-000000000001} = {AAAAAAAA-0000-0000-0000-000000000002}
	EndGlobalSection
EndGlobal
"#;
    const XML: &str = r#"<Solution>
  <Folder Name="/src/" />
  <Folder Name="/src/libs/"><File Path="docs/notes.md" /><Project Path="src/Core/Core.csproj" /></Folder>
  <Project Path="App/App.csproj" />
</Solution>"#;

    #[test]
    fn both_formats_give_the_folders_with_their_projects_and_items() {
        for (name, src) in [("All.sln", CLASSIC), ("All.slnx", XML)] {
            let solution = parse(&Path::new("/p").join(name), src);
            let path = |p: &str| Path::new("/p").join(p);
            let mut projects: Vec<PathBuf> = solution.projects.iter().map(|p| p.to_path_buf()).collect();
            projects.sort();
            assert_eq!(projects, [path("App/App.csproj"), path("src/Core/Core.csproj")], "{name}");
            let names = |f: &Folder| f.path.join("/");
            assert_eq!(solution.folders.iter().map(names).collect::<Vec<_>>(), ["src", "src/libs"], "{name}");
            assert!(solution.folders[0].projects.is_empty() && solution.folders[0].files.is_empty());
            assert_eq!(solution.folders[1].projects, [path("src/Core/Core.csproj")], "{name}");
            assert_eq!(solution.folders[1].files, [path("docs/notes.md")], "{name}");
        }
    }

    #[test]
    fn a_folder_in_itself_is_left_out() {
        let looped = CLASSIC.replace(
            "{AAAAAAAA-0000-0000-0000-000000000002} = {AAAAAAAA-0000-0000-0000-000000000001}",
            "{AAAAAAAA-0000-0000-0000-000000000002} = {AAAAAAAA-0000-0000-0000-000000000002}",
        );
        let solution = parse(Path::new("/p/All.sln"), &looped);
        assert_eq!(solution.folders.len(), 1);
        assert_eq!(solution.projects.len(), 2, "its project stays in the solution");
    }

    #[test]
    fn a_workspace_has_its_references_and_the_projects_no_solution_lists() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = tmp.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write("All.slnx", XML);
        write("build/ALL.sln", r#"Project("{8BC9CEB8}") = "x", "x.vcxproj", "{1}""#);
        write(
            "Directory.Packages.props",
            r#"<Project><ItemGroup><PackageVersion Include="Serilog" Version="4.1.0" /></ItemGroup></Project>"#,
        );
        write(
            "App/App.csproj",
            r#"<Project><ItemGroup><PackageReference Include="serilog" /><PackageReference Include="Dapper"><Version>2.1</Version></PackageReference><ProjectReference Include="..\src\Core\Core.csproj" /><FrameworkReference Include="Microsoft.AspNetCore.App" /></ItemGroup></Project>"#,
        );
        write("src/Core/Core.csproj", "<Project />");
        write("tools/Gen/Gen.fsproj", "<Project />");
        let found = workspace(tmp.path());
        let at = |p: &str| tmp.path().join(p);
        assert_eq!(found.solutions.len(), 1, "a solution of C++ projects is CMake's");
        assert_eq!(found.loose, [at("tools/Gen/Gen.fsproj")]);
        let app = found.projects.iter().find(|p| p.path == at("App/App.csproj")).unwrap();
        let packages: Vec<_> = app.packages.iter().map(|p| (p.name.as_str(), p.version.as_str())).collect();
        assert_eq!(packages, [("Dapper", "2.1"), ("serilog", "4.1.0")]);
        assert!(!app.missing);
        assert_eq!(app.projects, [at("src/Core/Core.csproj")]);
        assert_eq!(app.frameworks, ["Microsoft.AspNetCore.App"]);
    }

    #[test]
    fn a_project_is_added_where_it_was_asked_for() {
        let args = |folder: &[&str]| {
            let folder: Vec<String> = folder.iter().map(|f| (*f).to_owned()).collect();
            add_args(Path::new("/p/All.sln"), &folder, &["/p/A/A.csproj".into()]).join(" ")
        };
        assert_eq!(args(&[]), "sln /p/All.sln add --in-root /p/A/A.csproj");
        assert_eq!(args(&["src", "libs"]), "sln /p/All.sln add --solution-folder src/libs /p/A/A.csproj");
    }
}
