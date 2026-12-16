//! Kotlin/Native entry points: a top-level `main` of a multiplatform source set runs through the Gradle task of the
//! native executable that starts at it, never as a JVM class when the set has no JVM target.

use crate::targets::{Kind, Target};
use ide_build::{GradleModel, GradleProject};
use ide_run::RunConfig;
use std::path::Path;

pub const ID: &str = "kotlin-native:";
const RELOAD: &str = "Reload the Gradle project to find its native executables.";

/// What the play icon of a `main` of a multiplatform source set offers.
#[derive(Debug, Default, PartialEq)]
pub struct Choices {
    /// The executables of this computer's platform that start at the function, one run each.
    pub native: Vec<RunConfig>,
    /// Executables that cannot run, each with its reason.
    pub blocked: Vec<String>,
    /// Whether the set also compiles for the JVM, so the JVM run stays.
    pub jvm: bool,
}

/// The Kotlin/Native name of this computer; empty where Kotlin/Native has no host.
pub fn host() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos_arm64",
        ("macos", "x86_64") => "macos_x64",
        ("linux", "x86_64") => "linux_x64",
        ("linux", "aarch64") => "linux_arm64",
        ("windows", "x86_64") => "mingw_x64",
        _ => "",
    }
}

/// [`resolve`] for the top-level `main` `target` of `file`, against the models the Run list holds.
pub fn resolve_in(run: &crate::run::Run, file: &Path, target: &Target) -> Option<Choices> {
    let top_level = target.kind == Kind::Main && target.path.get(1).is_some_and(|p| p == "top-level");
    if !top_level || file.extension().is_none_or(|e| e != "kt") {
        return None;
    }
    resolve(run.kotlin(), run.root()?, file, &target.path[0], host())
}

/// The choices of a top-level `main` of `package` in `file`; `None` when the file is no native source set of a
/// multiplatform module and runs as before.
pub fn resolve(models: &[GradleModel], root: &Path, file: &Path, package: &str, host: &str) -> Option<Choices> {
    let file = dunce::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let found = models
        .iter()
        .flat_map(|m| m.projects.iter().map(move |p| (m, p)))
        .filter_map(|(m, p)| {
            let k = p.kotlin.as_ref()?;
            let (set, len) = k
                .sets
                .iter()
                .flat_map(|s| s.src.iter().filter(|d| file.starts_with(d)).map(move |d| (s, d.len())))
                .max_by_key(|(_, len)| *len)?;
            Some((m, p, k, set, len))
        })
        .max_by_key(|f| f.4);
    let Some((model, project, kotlin, set, _)) = found else {
        let by_name = crate::kmp::source_set(&file).is_some_and(|(_, set)| conventionally_native(&set));
        return by_name.then(|| Choices { blocked: vec![RELOAD.to_owned()], ..Choices::default() });
    };
    let targets: Vec<_> = kotlin.targets.iter().filter(|t| t.sets.contains(&set.name)).collect();
    let native: Vec<_> = targets.iter().filter(|t| t.platform == "native").collect();
    if native.is_empty() {
        return None;
    }
    let mut out = Choices {
        jvm: targets.iter().any(|t| matches!(t.platform.as_str(), "jvm" | "androidJvm")),
        ..Choices::default()
    };
    let entry = if package.is_empty() { "main".to_owned() } else { format!("{package}.main") };
    let mut matched = false;
    for target in native {
        for binary in target.binaries.iter().filter(|b| b.entry_point.as_deref().unwrap_or("main") == entry) {
            matched = true;
            let name = binary.task.as_deref().unwrap_or(&binary.name);
            match (&binary.task, target.konan.as_deref()) {
                (_, konan) if konan != Some(host) => out
                    .blocked
                    .push(format!("'{name}' is for {}; this computer is {host}.", konan.unwrap_or("another platform"))),
                (None, _) => out.blocked.push(format!("'{name}' of '{}' has no Gradle run task.", project.path)),
                (Some(task), _) => out.native.push(config(root, model, project, task)),
            }
        }
    }
    if !matched {
        out.blocked.push(format!(
            "No native executable of '{}' starts at '{entry}'. Declare binaries.executable {{ entryPoint = \u{2026} }}",
            project.path
        ));
    }
    Some(out)
}

fn conventionally_native(set: &str) -> bool {
    set.strip_suffix("Main").is_some_and(|name| {
        ["native", "macos", "linux", "mingw", "apple", "ios", "tvos", "watchos", "androidNative"]
            .iter()
            .any(|p| name.starts_with(p))
    })
}

/// The Gradle run of `task` of `project`, from the build's folder.
fn config(root: &Path, model: &GradleModel, project: &GradleProject, task: &str) -> RunConfig {
    RunConfig {
        id: format!("{ID}{}:{task}", project.path),
        name: format!("{} [{task}]", project.name),
        kind: "gradle".into(),
        command: if model.command.is_empty() { "gradle".into() } else { model.command.clone() },
        args: vec![crate::gradle::task_path(project, task)],
        cwd: Some(root.join(&model.dir).into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// `all` cut down to the projects with a Kotlin model, without their tasks.
pub fn only_kotlin(all: &[GradleModel]) -> Vec<GradleModel> {
    all.iter()
        .filter_map(|m| {
            let projects: Vec<_> = m
                .projects
                .iter()
                .filter(|p| p.kotlin.is_some())
                .map(|p| GradleProject { tasks: Vec::new(), ..p.clone() })
                .collect();
            (!projects.is_empty()).then(|| GradleModel { projects, ..m.clone() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_build::{KotlinProject, KotlinSourceSet, KotlinTarget, NativeBinary};

    fn binary(task: Option<&str>, entry: Option<&str>) -> NativeBinary {
        NativeBinary {
            name: "releaseExecutable".into(),
            build_type: "RELEASE".into(),
            task: task.map(Into::into),
            entry_point: entry.map(Into::into),
        }
    }

    fn native(konan: &str, sets: &[&str], binaries: Vec<NativeBinary>) -> KotlinTarget {
        KotlinTarget {
            name: konan.into(),
            platform: "native".into(),
            konan: Some(konan.into()),
            sets: sets.iter().map(|s| (*s).into()).collect(),
            binaries,
            ..KotlinTarget::default()
        }
    }

    fn jvm(sets: &[&str]) -> KotlinTarget {
        KotlinTarget {
            name: "jvm".into(),
            platform: "jvm".into(),
            sets: sets.iter().map(|s| (*s).into()).collect(),
            ..KotlinTarget::default()
        }
    }

    /// `:app` at `/w/app` with the sets commonMain, nativeMain and jvmMain.
    fn models(targets: Vec<KotlinTarget>) -> Vec<GradleModel> {
        let set = |name: &str, parent: &[&str]| KotlinSourceSet {
            name: name.into(),
            src: vec![format!("/w/app/src/{name}/kotlin")],
            depends_on: parent.iter().map(|s| (*s).into()).collect(),
        };
        let project = GradleProject {
            path: ":app".into(),
            name: "app".into(),
            dir: "app".into(),
            kotlin: Some(KotlinProject {
                sets: vec![set("commonMain", &[]), set("nativeMain", &["commonMain"]), set("jvmMain", &["commonMain"])],
                targets,
            }),
            ..GradleProject::default()
        };
        vec![GradleModel { projects: vec![project], command: "/w/gradlew".into(), ..GradleModel::default() }]
    }

    fn resolve_at(models: &[GradleModel], set: &str, package: &str, host: &str) -> Option<Choices> {
        let file = format!("/w/app/src/{set}/kotlin/Main.kt");
        resolve(models, Path::new("/w"), Path::new(&file), package, host)
    }

    fn tasks(c: &Choices) -> Vec<&str> {
        c.native.iter().map(|n| n.args[0].as_str()).collect()
    }

    #[test]
    fn the_executable_of_this_host_runs_and_that_of_another_architecture_is_explained() {
        let m = models(vec![
            native(
                "macos_arm64",
                &["nativeMain", "commonMain"],
                vec![binary(Some("runReleaseExecutableMacosArm64"), None)],
            ),
            native(
                "macos_x64",
                &["nativeMain", "commonMain"],
                vec![binary(Some("runReleaseExecutableMacosX64"), None)],
            ),
        ]);
        let c = resolve_at(&m, "nativeMain", "", "macos_arm64").unwrap();
        assert_eq!(tasks(&c), [":app:runReleaseExecutableMacosArm64"]);
        assert_eq!(c.blocked, ["'runReleaseExecutableMacosX64' is for macos_x64; this computer is macos_arm64."]);
        assert!(!c.jvm);
        let c = resolve_at(&m, "nativeMain", "", "macos_x64").unwrap();
        assert_eq!(tasks(&c), [":app:runReleaseExecutableMacosX64"]);
        let c = resolve_at(&m, "nativeMain", "", "linux_x64").unwrap();
        assert!(c.native.is_empty() && c.blocked.len() == 2);
    }

    #[test]
    fn a_linux_host_runs_its_own_executable() {
        let m =
            models(vec![native("linux_x64", &["nativeMain"], vec![binary(Some("runDebugExecutableLinuxX64"), None)])]);
        assert_eq!(tasks(&resolve_at(&m, "nativeMain", "", "linux_x64").unwrap()), [":app:runDebugExecutableLinuxX64"]);
    }

    #[test]
    fn the_entry_point_picks_the_executables_that_start_at_the_function() {
        let m = models(vec![native(
            "macos_arm64",
            &["nativeMain"],
            vec![
                binary(Some("runDebugExecutableMacosArm64"), Some("a.main")),
                binary(Some("runReleaseExecutableMacosArm64"), Some("a.main")),
                binary(Some("runOtherExecutableMacosArm64"), Some("b.main")),
            ],
        )]);
        let c = resolve_at(&m, "nativeMain", "a", "macos_arm64").unwrap();
        assert_eq!(tasks(&c), [":app:runDebugExecutableMacosArm64", ":app:runReleaseExecutableMacosArm64"]);
        let c = resolve_at(&m, "nativeMain", "", "macos_arm64").unwrap();
        assert!(c.native.is_empty());
        assert_eq!(
            c.blocked,
            ["No native executable of ':app' starts at 'main'. Declare binaries.executable { entryPoint = \u{2026} }"]
        );
    }

    #[test]
    fn an_executable_without_a_run_task_is_blocked() {
        let m = models(vec![native("macos_arm64", &["nativeMain"], vec![binary(None, Some("main"))])]);
        let c = resolve_at(&m, "nativeMain", "", "macos_arm64").unwrap();
        assert_eq!(c.blocked, ["'releaseExecutable' of ':app' has no Gradle run task."]);
    }

    #[test]
    fn common_main_keeps_the_jvm_run_and_jvm_main_is_left_alone() {
        let m = models(vec![
            jvm(&["commonMain", "jvmMain"]),
            native(
                "macos_arm64",
                &["commonMain", "nativeMain"],
                vec![binary(Some("runDebugExecutableMacosArm64"), None)],
            ),
        ]);
        let c = resolve_at(&m, "commonMain", "", "macos_arm64").unwrap();
        assert_eq!((tasks(&c), c.jvm), ([":app:runDebugExecutableMacosArm64"].to_vec(), true));
        assert!(resolve_at(&m, "jvmMain", "", "macos_arm64").is_none());
    }

    #[test]
    fn without_a_model_only_native_names_are_blocked() {
        let none: Vec<GradleModel> = Vec::new();
        let c = resolve_at(&none, "nativeMain", "", "macos_arm64").unwrap();
        assert_eq!((c.native.len(), c.blocked, c.jvm), (0, vec![RELOAD.to_owned()], false));
        for set in ["macosArm64Main", "linuxX64Main", "iosMain", "mingwX64Main", "appleMain"] {
            assert!(resolve_at(&none, set, "", "macos_arm64").is_some(), "{set}");
        }
        for set in ["commonMain", "jvmMain", "jsMain", "wasmJsMain", "main"] {
            assert!(resolve_at(&none, set, "", "macos_arm64").is_none(), "{set}");
        }
    }

    #[test]
    fn the_config_runs_the_task_of_a_nested_module_from_the_build_with_its_wrapper() {
        let mut m = models(vec![native(
            "macos_arm64",
            &["nativeMain"],
            vec![binary(Some("runDebugExecutableMacosArm64"), None)],
        )]);
        m[0].dir = "build".into();
        m[0].projects[0].path = ":libs:app".into();
        let c = resolve_at(&m, "nativeMain", "", "macos_arm64").unwrap();
        let config = &c.native[0];
        assert_eq!(
            (config.id.as_str(), config.kind.as_str(), config.command.as_str(), config.args.clone()),
            (
                "kotlin-native::libs:app:runDebugExecutableMacosArm64",
                "gradle",
                "/w/gradlew",
                vec![":libs:app:runDebugExecutableMacosArm64".to_owned()]
            )
        );
        assert_eq!(config.cwd.as_deref(), Some(Path::new("/w/build")));
        assert!(!config.is_test && config.debug_adapter.is_none());
    }

    #[test]
    fn the_root_project_task_has_one_colon() {
        let mut m = models(vec![native(
            "macos_arm64",
            &["nativeMain"],
            vec![binary(Some("runDebugExecutableMacosArm64"), None)],
        )]);
        m[0].projects[0].path = ":".into();
        let c = resolve_at(&m, "nativeMain", "", "macos_arm64").unwrap();
        assert_eq!(c.native[0].args, [":runDebugExecutableMacosArm64"]);
    }

    #[test]
    fn only_projects_with_a_kotlin_model_are_kept() {
        let mut all = models(Vec::new());
        all[0].projects.push(GradleProject { path: ":lib".into(), ..GradleProject::default() });
        let kept = only_kotlin(&all);
        assert_eq!(kept[0].projects.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(), [":app"]);
        assert!(only_kotlin(&[GradleModel::default()]).is_empty());
    }
}
