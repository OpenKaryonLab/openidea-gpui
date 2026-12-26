//! Lightweight .NET project discovery; MSBuild remains the authority for build outputs.

use crate::RunConfig;
pub use crate::detect::dotnet_project_files as project_files;
use ide_core::{IdeError, IdeResult};
use quick_xml::{Reader, XmlVersion, events::Event};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, PartialEq)]
pub struct Project {
    pub executable: bool,
    pub frameworks: Vec<String>,
    pub test: bool,
}

#[derive(Default)]
pub(crate) struct Element {
    pub name: String,
    pub attrs: BTreeMap<String, String>,
    pub text: String,
    /// The element it is in, by its place in the list.
    pub parent: Option<usize>,
    conditional: bool,
}

pub(crate) fn elements(xml: &str) -> Option<Vec<Element>> {
    let mut reader = Reader::from_str(xml);
    let mut out: Vec<Element> = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    loop {
        let event = reader.read_event().ok()?;
        let empty = matches!(&event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                let attrs: BTreeMap<_, _> = tag
                    .attributes()
                    .map(|a| {
                        let a = a.ok()?;
                        Some((
                            a.key.as_ref().to_owned(),
                            a.normalized_value(XmlVersion::Implicit1_0).ok()?.into_owned(),
                        ))
                    })
                    .collect::<Option<_>>()?;
                let conditional = attrs.contains_key("Condition") || stack.last().is_some_and(|i| out[*i].conditional);
                out.push(Element {
                    name: tag.local_name().as_ref().to_owned(),
                    attrs,
                    parent: stack.last().copied(),
                    conditional,
                    ..Default::default()
                });
                // Empty elements have no corresponding End event.
                if !empty {
                    stack.push(out.len() - 1);
                }
            }
            Event::End(_) => {
                stack.pop()?;
            }
            Event::Text(text) => {
                if let Some(i) = stack.last() {
                    out[*i].text.push_str(&text.xml_content(XmlVersion::Implicit1_0));
                }
            }
            Event::CData(text) => {
                if let Some(i) = stack.last() {
                    out[*i].text.push_str(text.as_ref());
                }
            }
            Event::GeneralRef(reference) => {
                let name = reference.as_ref();
                let escaped = format!("&{name};");
                if let Some(i) = stack.last() {
                    out[*i].text.push_str(&quick_xml::escape::unescape(&escaped).ok()?);
                }
            }
            Event::Eof => return stack.is_empty().then_some(out),
            _ => {}
        }
    }
}

pub fn parse_project(xml: &str) -> Option<Project> {
    let tags = elements(xml)?;
    parse_project_tags(&tags)
}

/// Parses a project file together with ancestor `Directory.Build.props` files under `root`
/// (following MSBuild's rule: stop at the nearest `Directory.Build.props` unless it chains upward
/// with `GetPathOfFileAbove`).
pub fn parse_project_file(path: &Path, root: &Path) -> Option<Project> {
    parse_project_tags(&project_tags(path, root)?)
}

/// The elements of a project file after those of the `Directory.Build.props` files it gets.
pub(crate) fn project_tags(path: &Path, root: &Path) -> Option<Vec<Element>> {
    let xml = fs::read_to_string(path).ok()?;
    let project_tags = elements(&xml)?;
    if project_tags.first()?.name != "Project" {
        return None;
    }
    let mut props = Vec::new();
    let mut dir = path.parent();
    while let Some(d) = dir {
        if !d.starts_with(root) {
            break;
        }
        let candidate = d.join("Directory.Build.props");
        if let Ok(src) = fs::read_to_string(&candidate) {
            let chains = src.contains("GetPathOfFileAbove");
            if let Some(tags) = elements(&src) {
                props.push(tags);
            }
            if !chains {
                break;
            }
        }
        dir = d.parent();
    }
    let mut combined: Vec<Element> = Vec::new();
    for tags in props.into_iter().rev().chain([project_tags]) {
        let before = combined.len();
        combined.extend(tags.into_iter().map(|t| Element { parent: t.parent.map(|p| p + before), ..t }));
    }
    Some(combined)
}

fn parse_project_tags(tags: &[Element]) -> Option<Project> {
    if tags.first()?.name != "Project" {
        return None;
    }
    let property = |name: &str| tags.iter().rev().find(|t| t.name == name && !t.conditional).map(|t| t.text.trim());
    let uses_sdk = |name: &str| {
        tags.iter().any(|t| {
            t.attrs
                .get("Sdk")
                .or_else(|| (t.name == "Sdk").then(|| t.attrs.get("Name")).flatten())
                .is_some_and(|s| s.split(';').any(|sdk| sdk.split('/').next().is_some_and(|n| n.trim() == name)))
        })
    };
    let web = uses_sdk("Microsoft.NET.Sdk.Web");
    let executable = match property("OutputType") {
        Some(output) => output.eq_ignore_ascii_case("exe") || output.eq_ignore_ascii_case("winexe"),
        None => web,
    };
    let frameworks = property("TargetFramework")
        .filter(|v| !v.is_empty())
        .or_else(|| property("TargetFrameworks"))
        .unwrap_or_default()
        .split(';')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .collect();
    let packages: Vec<&str> = tags
        .iter()
        .filter(|t| t.name == "PackageReference")
        .filter_map(|t| t.attrs.get("Include").or_else(|| t.attrs.get("Update")))
        .map(|v| v.trim())
        .collect();
    let flag = |name: &str| property(name).map(|v| v.eq_ignore_ascii_case("true"));
    // Microsoft.Testing.Platform test projects (xUnit v3, MSTest runner, TUnit) are executables
    // that need not reference Microsoft.NET.Test.Sdk.
    let testing_platform = [
        "IsTestingPlatformApplication",
        "TestingPlatformDotnetTestSupport",
        "EnableMSTestRunner",
        "UseMicrosoftTestingPlatformRunner",
    ]
    .into_iter()
    .any(|name| flag(name) == Some(true))
        || packages.iter().any(|p| p.to_ascii_lowercase().starts_with("xunit.v3.mtp"));
    let test = flag("IsTestProject") == Some(true)
        || testing_platform
        || (flag("IsTestProject") != Some(false)
            && (uses_sdk("MSTest.Sdk") || packages.iter().any(|p| is_test_framework_package(p))));
    Some(Project { executable, frameworks, test })
}

/// A package only a test project references: the test SDK, or a test framework's main package.
fn is_test_framework_package(id: &str) -> bool {
    ["Microsoft.NET.Test.Sdk", "MSTest", "NUnit", "xunit", "xunit.v3", "TUnit"]
        .iter()
        .any(|p| id.eq_ignore_ascii_case(p))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Profile {
    pub command_name: String,
    pub command_line_args: String,
    pub working_directory: String,
    pub application_url: String,
    pub environment_variables: BTreeMap<String, String>,
}

pub fn parse_profiles(json: &str) -> BTreeMap<String, Profile> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&ide_core::jsonc::strip(json)) else {
        return BTreeMap::new();
    };
    json["profiles"]
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(name, value)| {
            let profile: Profile = serde_json::from_value(value.clone()).ok()?;
            (profile.command_name == "Project").then(|| (name.clone(), profile))
        })
        .collect()
}

/// An MSBuild project file of C#, F# or Visual Basic.
pub(crate) fn is_project_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["csproj", "fsproj", "vbproj"].iter().any(|ext| e.eq_ignore_ascii_case(ext)))
}

pub fn solution_projects(src: &str, xml: bool) -> Vec<PathBuf> {
    let paths: Vec<String> = if xml {
        elements(src)
            .unwrap_or_default()
            .into_iter()
            .filter(|e| e.name == "Project")
            .filter_map(|mut e| e.attrs.remove("Path"))
            .collect()
    } else {
        src.lines()
            .filter_map(|line| {
                let line = line.trim();
                if !line.starts_with("Project(") {
                    return None;
                }
                Some(line.split_once('=')?.1.split('"').nth(3)?.to_owned())
            })
            .collect()
    };
    paths.into_iter().map(|p| PathBuf::from(p.replace('\\', "/"))).filter(|p| is_project_file(p)).collect()
}

pub(crate) fn profiles(project: &Path) -> BTreeMap<String, Profile> {
    // Where `dotnet run` looks: Visual Basic keeps its properties folder as `My Project`.
    let vb = project.extension().is_some_and(|e| e.eq_ignore_ascii_case("vbproj"));
    let folder = if vb { "My Project" } else { "Properties" };
    project
        .parent()
        .and_then(|p| fs::read_to_string(p.join(folder).join("launchSettings.json")).ok())
        .map(|s| parse_profiles(&s))
        .unwrap_or_default()
}

/// A folder publish profile (`Properties/PublishProfiles/*.pubxml`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct PublishProfile {
    pub name: String,
    /// `LastUsedBuildConfiguration`: `dotnet publish` ignores it, so it is passed like Visual Studio does.
    pub configuration: String,
    pub framework: String,
    pub directory: String,
}

/// An application whose `Program` can run the migrations of a project.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct StartupProject {
    pub path: ide_core::IpcPath,
    pub frameworks: Vec<String>,
}

/// What the Publish and EF Core dialogs offer for one project.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ProjectOptions {
    pub frameworks: Vec<String>,
    pub profiles: Vec<PublishProfile>,
    /// Profiles left out because they publish to a server or a container.
    pub hidden_profiles: usize,
    /// The applications that are this project or reference it.
    pub startups: Vec<StartupProject>,
}

/// `None` for a profile that publishes to a server or a container.
fn publish_profile(name: String, xml: &str) -> Option<PublishProfile> {
    // An unreadable file stays listed: publishing with it reports MSBuild's own error.
    let tags = elements(xml.trim_start_matches('\u{feff}')).unwrap_or_default();
    let value =
        |tag: &str| tags.iter().find(|t| t.name == tag).map(|t| t.text.trim().to_owned()).filter(|v| !v.is_empty());
    let method = value("WebPublishMethod").or_else(|| value("PublishProtocol"));
    if method.is_some_and(|m| !m.eq_ignore_ascii_case("filesystem")) {
        return None;
    }
    Some(PublishProfile {
        name,
        configuration: value("LastUsedBuildConfiguration").unwrap_or_default(),
        framework: value("TargetFramework").unwrap_or_default(),
        directory: value("PublishDir").or_else(|| value("PublishUrl")).unwrap_or_default(),
    })
}

/// The projects a project file references, as existing canonical paths.
fn references(project: &Path, xml: &str) -> Vec<PathBuf> {
    let dir = project.parent().unwrap_or(project);
    elements(xml)
        .unwrap_or_default()
        .iter()
        .filter(|t| t.name == "ProjectReference")
        .filter_map(|t| t.attrs.get("Include"))
        .flat_map(|v| v.split(';'))
        .filter_map(|v| dunce::canonicalize(dir.join(v.trim().replace('\\', "/"))).ok())
        .collect()
}

pub fn project_options(root: &Path, project: &Path) -> IdeResult<ProjectOptions> {
    let project = dunce::canonicalize(project)?;
    let own = parse_project(&fs::read_to_string(&project)?).unwrap_or_default();
    let vb = project.extension().is_some_and(|e| e.eq_ignore_ascii_case("vbproj"));
    let dir = project.with_file_name(if vb { "My Project" } else { "Properties" }).join("PublishProfiles");
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pubxml")))
        .collect();
    files.sort();
    let found: Vec<Option<PublishProfile>> = files
        .iter()
        .map(|p| {
            let name = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            publish_profile(name, &fs::read_to_string(p).unwrap_or_default())
        })
        .collect();
    let hidden_profiles = found.iter().filter(|p| p.is_none()).count();

    let all: BTreeMap<PathBuf, (Project, Vec<PathBuf>)> = project_files(root)
        .into_iter()
        .filter_map(|path| {
            let xml = fs::read_to_string(&path).ok()?;
            let refs = references(&path, &xml);
            Some((path, (parse_project(&xml)?, refs)))
        })
        .collect();
    let reaches = |from: &PathBuf| {
        let (mut queue, mut seen) = (vec![from], std::collections::BTreeSet::new());
        while let Some(path) = queue.pop() {
            if *path == project {
                return true;
            }
            if seen.insert(path) {
                queue.extend(all.get(path).into_iter().flat_map(|(_, refs)| refs));
            }
        }
        false
    };
    // Test projects are executables too, but not what runs an application's migrations.
    let startups = all
        .iter()
        .filter(|(path, (p, _))| p.executable && !p.test && reaches(path))
        .map(|(path, (p, _))| StartupProject { path: path.clone().into(), frameworks: p.frameworks.clone() })
        .collect();
    Ok(ProjectOptions {
        frameworks: own.frameworks,
        profiles: found.into_iter().flatten().collect(),
        hidden_profiles,
        startups,
    })
}

/// The file `dotnet ef migrations add <name>` wrote: the newest `<timestamp>_<name>.cs` below the project.
pub fn newest_migration(project: &Path, name: &str) -> Option<PathBuf> {
    let mut dirs = vec![project.parent()?.to_path_buf()];
    let mut found: Option<(String, PathBuf)> = None;
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let (path, file) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                if !file.starts_with('.') && !matches!(file.as_str(), "bin" | "obj" | "node_modules") {
                    dirs.push(path);
                }
                continue;
            }
            let Some((stamp, rest)) = file.split_once('_') else { continue };
            let wanted = stamp.len() == 14
                && stamp.bytes().all(|b| b.is_ascii_digit())
                && ["cs", "fs", "vb"].iter().any(|ext| rest.eq_ignore_ascii_case(&format!("{name}.{ext}")));
            if wanted && found.as_ref().is_none_or(|(best, _)| file > *best) {
                found = Some((file, path));
            }
        }
    }
    found.map(|(_, path)| path)
}

/// Resolves the selected profile afresh so changing project/profile never reuses stale values.
pub fn resolve(root: &Path, mut config: RunConfig) -> IdeResult<RunConfig> {
    let params = &config.extras.params;
    let project = params
        .get("project")
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| IdeError::invalid("Select a .NET project"))?;
    let project = dunce::canonicalize(root.join(project))?;
    let dir = project.parent().ok_or_else(|| IdeError::invalid("Invalid .NET project path"))?;
    let profile_name = params.get("launchProfile").cloned().unwrap_or_default();
    let profile = if profile_name.is_empty() {
        Profile::default()
    } else {
        profiles(&project).remove(&profile_name).ok_or_else(|| {
            IdeError::invalid(format!(".NET launch profile '{profile_name}' is missing or is not a Project profile"))
        })?
    };
    let mut env = profile.environment_variables;
    if !profile.application_url.is_empty() {
        env.insert("ASPNETCORE_URLS".into(), profile.application_url);
    }
    if !profile_name.is_empty() {
        env.insert("DOTNET_LAUNCH_PROFILE".into(), profile_name);
    }
    env.extend(config.env);
    config.env = env;
    config.cwd = Some(
        config
            .cwd
            .map(|p| root.join(&*p))
            .unwrap_or_else(|| {
                if profile.working_directory.is_empty() { dir.into() } else { dir.join(&profile.working_directory) }
            })
            .into(),
    );
    config.extras.params.insert("project".into(), project.to_string_lossy().into_owned());
    config.extras.params.insert("profileArgs".into(), profile.command_line_args);
    Ok(config)
}

/// Queries the evaluated output path, including AssemblyName, OutputPath and imported properties.
pub async fn target_path(root: &Path, config: &RunConfig) -> IdeResult<String> {
    let params = &config.extras.params;
    let project = params.get("project").ok_or_else(|| IdeError::invalid("Select a .NET project"))?;
    let mut args = vec![
        "msbuild".to_owned(),
        root.join(project).to_string_lossy().into_owned(),
        "-nologo".into(),
        "-getProperty:TargetPath".into(),
        "-p:Configuration=Debug".into(),
    ];
    if let Some(framework) = params.get("framework").filter(|s| !s.is_empty()) {
        args.push(format!("-p:TargetFramework={framework}"));
    }
    let mut command = std::process::Command::new(&config.command);
    command.args(args).current_dir(root);
    ide_core::process::prepare(&mut command);
    if !config.extras.include_system_env {
        command.env_clear();
    } else {
        command.envs(ide_core::process::shell_env_in(root));
    }
    command.envs(crate::resolved_env(root, config)?);
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(30), command.output())
        .await
        .map_err(|_| IdeError::unavailable(".NET output resolution timed out"))??;
    if !output.status.success() {
        return Err(IdeError::invalid(format!(
            ".NET output resolution failed: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    let target = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if target.is_empty() || !Path::new(&target).is_file() {
        return Err(IdeError::invalid(
            ".NET build output is missing; run dotnet build before running, debugging or profiling",
        ));
    }
    Ok(target)
}

#[cfg(test)]
mod options_tests {
    use super::*;

    #[test]
    fn options_list_folder_profiles_and_the_applications_that_reach_a_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let project = |output: &str, body: &str| {
            format!(
                "<Project Sdk=\"Microsoft.NET.Sdk\"><PropertyGroup>{output}<TargetFrameworks>net8.0;net10.0</TargetFrameworks></PropertyGroup><ItemGroup>{body}</ItemGroup></Project>"
            )
        };
        let exe = "<OutputType>Exe</OutputType>";
        write("Data/Data.csproj", &project("", ""));
        write("Core/Core.csproj", &project("", r#"<ProjectReference Include="..\Data\Data.csproj" />"#));
        write("App/App.csproj", &project(exe, r#"<ProjectReference Include="..\Core\Core.csproj" />"#));
        write("Other/Other.csproj", &project(exe, ""));
        write(
            "Tests/Tests.csproj",
            &project(exe, r#"<PackageReference Include="xunit" /><ProjectReference Include="..\Data\Data.csproj" />"#),
        );
        let data = project_options(&root, &root.join("Data/Data.csproj")).unwrap();
        assert_eq!(
            data.startups.iter().map(|s| s.path.to_path_buf()).collect::<Vec<_>>(),
            [root.join("App/App.csproj")]
        );
        assert_eq!(data.frameworks, ["net8.0", "net10.0"]);

        let profile = |body: &str| format!("\u{feff}<Project><PropertyGroup>{body}</PropertyGroup></Project>");
        write(
            "App/Properties/PublishProfiles/Folder.pubxml",
            &profile(
                "<WebPublishMethod>FileSystem</WebPublishMethod><LastUsedBuildConfiguration>Release</LastUsedBuildConfiguration><PublishUrl>out</PublishUrl>",
            ),
        );
        write(
            "App/Properties/PublishProfiles/Server.pubxml",
            &profile("<WebPublishMethod>MSDeploy</WebPublishMethod>"),
        );
        let app = project_options(&root, &root.join("App/App.csproj")).unwrap();
        let folder = PublishProfile {
            name: "Folder".into(),
            configuration: "Release".into(),
            directory: "out".into(),
            ..Default::default()
        };
        assert_eq!((app.profiles, app.hidden_profiles), (vec![folder], 1));
    }

    #[test]
    fn the_newest_migration_of_a_name_is_found_outside_build_output() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "Migrations/20260101000000_Init.cs",
            "Migrations/20260201000000_Init.cs",
            "Migrations/20260201000000_Init.Designer.cs",
            "obj/20270101000000_Init.cs",
        ] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }
        let project = dir.path().join("App.csproj");
        assert_eq!(newest_migration(&project, "Init"), Some(dir.path().join("Migrations/20260201000000_Init.cs")));
        assert_eq!(newest_migration(&project, "Gone"), None);
    }
}
