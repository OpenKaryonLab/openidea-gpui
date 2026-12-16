//! Kotlin/Native entry points: a top-level `main` of a multiplatform source set runs through the Gradle task of the
//! native executable that starts at it, never as a JVM class when the set has no JVM target.

use crate::targets::{Kind, Target};
use ide_build::{GradleModel, GradleProject, KotlinCompilation, KotlinTarget, NativeBinary};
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

/// [`resolve`] for the `main` `target` of `file`, against the models the Run list holds. A `main` inside a class or
/// object is no native entry point: its sets still never run as a JVM class.
pub fn resolve_in(run: &crate::run::Run, file: &Path, target: &Target) -> Option<Choices> {
    let package = match (target.kind, target.path.as_slice()) {
        (Kind::Main, [package, top]) if top == "top-level" => package,
        (Kind::Main, [class]) if !class.is_empty() => class,
        _ => return None,
    };
    if file.extension().is_none_or(|e| e != "kt") {
        return None;
    }
    resolve(run.kotlin(), run.root()?, file, package, host())
}

/// The compilations of a target; a model without them has the main and the test one.
fn compilations(target: &KotlinTarget) -> Vec<KotlinCompilation> {
    if !target.compilations.is_empty() {
        return target.compilations.clone();
    }
    let compilation = |name: &str, sets: &[String]| KotlinCompilation { name: name.into(), sets: sets.to_vec() };
    vec![compilation("main", &target.sets), compilation("test", &target.test_sets)]
}

fn is_test(compilation: &str) -> bool {
    compilation.to_lowercase().contains("test")
}

/// The choices of a top-level `main` of `package` (or of the class of a `main` inside one) in `file`; `None` when
/// the file belongs to no native source set and runs as before.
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
    let uses = |t: &KotlinTarget| compilations(t).iter().any(|c| c.sets.contains(&set.name));
    let native: Vec<_> = kotlin.targets.iter().filter(|t| t.platform == "native" && uses(t)).collect();
    let others: Vec<_> = kotlin.targets.iter().filter(|t| t.platform != "native" && uses(t)).collect();
    if native.is_empty() && !(others.is_empty() && conventionally_native(&set.name)) {
        return None;
    }
    let mut out = Choices {
        jvm: others.iter().any(|t| matches!(t.platform.as_str(), "jvm" | "androidJvm")),
        ..Choices::default()
    };
    let this =
        if host.is_empty() { format!("{} {}", std::env::consts::OS, std::env::consts::ARCH) } else { host.to_owned() };
    let entry = if package.is_empty() { "main".to_owned() } else { format!("{package}.main") };
    let mut matched = false;
    for target in native {
        let all = compilations(target);
        let starts_here = |binary: &NativeBinary| {
            let own = |c: &&KotlinCompilation| binary.compilation.is_empty() || c.name == binary.compilation;
            binary.entry_point.as_deref().unwrap_or("main") == entry
                && all.iter().filter(own).any(|c| !is_test(&c.name) && c.sets.contains(&set.name))
        };
        for binary in target.binaries.iter().filter(|b| starts_here(b)) {
            matched = true;
            let name = binary.task.as_deref().unwrap_or(&binary.name);
            match (&binary.task, target.konan.as_deref()) {
                (_, konan) if konan != Some(host) => out
                    .blocked
                    .push(format!("'{name}' is for {}; this computer is {this}.", konan.unwrap_or("another platform"))),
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

/// Whether the name of a source set tells it is compiled for native targets only (`nativeMain`, `macosArm64Test`).
fn conventionally_native(set: &str) -> bool {
    set.strip_suffix("Main").or_else(|| set.strip_suffix("Test")).is_some_and(|name| {
        ["native", "macos", "linux", "mingw", "apple", "ios", "tvos", "watchos", "androidNative"]
            .iter()
            .any(|p| name.starts_with(p))
    })
}

/// The Gradle run of `task` of `project`, from the build's folder; the build's folder is in the id, as two linked
/// builds can both have an `:app`.
fn config(root: &Path, model: &GradleModel, project: &GradleProject, task: &str) -> RunConfig {
    let mut config = crate::gradle::task_config(root, model, project, &[task.to_owned()], Default::default(), false);
    config.id = format!("{ID}{}:{}:{task}", model.dir, project.path);
    config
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
    use ide_build::{KotlinProject, KotlinSourceSet};

    fn binary(task: Option<&str>, entry: Option<&str>) -> NativeBinary {
        NativeBinary {
            name: "releaseExecutable".into(),
            build_type: "RELEASE".into(),
            compilation: "main".into(),
            task: task.map(Into::into),
            entry_point: entry.map(Into::into),
        }
    }

    fn compilation(name: &str, sets: &[&str]) -> KotlinCompilation {
        KotlinCompilation { name: name.into(), sets: sets.iter().map(|s| (*s).into()).collect() }
    }

    fn native(konan: &str, sets: &[&str], binaries: Vec<NativeBinary>) -> KotlinTarget {
        KotlinTarget {
            name: konan.into(),
            platform: "native".into(),
            konan: Some(konan.into()),
            sets: sets.iter().map(|s| (*s).into()).collect(),
            compilations: vec![compilation("main", sets), compilation("test", &["nativeTest"])],
            binaries,
            ..KotlinTarget::default()
        }
    }

    fn jvm(sets: &[&str]) -> KotlinTarget {
        KotlinTarget {
            name: "jvm".into(),
            platform: "jvm".into(),
            sets: sets.iter().map(|s| (*s).into()).collect(),
            compilations: vec![compilation("main", sets), compilation("test", &["jvmTest"])],
            ..KotlinTarget::default()
        }
    }

    /// `:app` at `/w/app` with the sets commonMain, nativeMain, jvmMain, nativeTest and a custom macosArm64Cli.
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
                sets: vec![
                    set("commonMain", &[]),
                    set("nativeMain", &["commonMain"]),
                    set("jvmMain", &["commonMain"]),
                    set("nativeTest", &[]),
                    set("macosArm64Cli", &[]),
                ],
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
    fn an_unsupported_host_is_named_by_its_system() {
        let m = models(vec![native(
            "mingw_x64",
            &["nativeMain"],
            vec![binary(Some("runReleaseExecutableMingwX64"), None)],
        )]);
        let c = resolve_at(&m, "nativeMain", "", "").unwrap();
        let this = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
        assert_eq!(c.blocked, [format!("'runReleaseExecutableMingwX64' is for mingw_x64; this computer is {this}.")]);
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
    fn separate_native_and_jvm_mains_each_run_their_own_way() {
        let m = models(vec![
            jvm(&["commonMain", "jvmMain"]),
            native(
                "macos_arm64",
                &["commonMain", "nativeMain"],
                vec![binary(Some("runDebugExecutableMacosArm64"), None)],
            ),
        ]);
        let c = resolve_at(&m, "nativeMain", "", "macos_arm64").unwrap();
        assert_eq!((tasks(&c), c.jvm), ([":app:runDebugExecutableMacosArm64"].to_vec(), false));
        assert!(resolve_at(&m, "jvmMain", "", "macos_arm64").is_none());
    }

    #[test]
    fn a_native_test_set_and_a_main_inside_an_object_never_run_as_jvm() {
        let m = models(vec![native(
            "macos_arm64",
            &["nativeMain"],
            vec![binary(Some("runDebugExecutableMacosArm64"), None)],
        )]);
        let c = resolve_at(&m, "nativeTest", "", "macos_arm64").unwrap();
        assert!(c.native.is_empty() && !c.jvm && c.blocked.len() == 1, "{c:?}");
        let c = resolve_at(&m, "nativeMain", "a.Tool", "macos_arm64").unwrap();
        assert!(c.native.is_empty() && !c.jvm);
        assert!(c.blocked[0].contains("starts at 'a.Tool.main'"), "{c:?}");
    }

    #[test]
    fn a_binary_of_another_compilation_does_not_start_at_the_main_of_this_one() {
        let mut target =
            native("macos_arm64", &["nativeMain"], vec![binary(Some("runDebugExecutableMacosArm64"), None)]);
        target.compilations.push(compilation("cli", &["macosArm64Cli"]));
        target.binaries.push(NativeBinary {
            compilation: "cli".into(),
            task: Some("runCliDebugExecutableMacosArm64".into()),
            ..binary(None, None)
        });
        let m = models(vec![target]);
        assert_eq!(
            tasks(&resolve_at(&m, "nativeMain", "", "macos_arm64").unwrap()),
            [":app:runDebugExecutableMacosArm64"]
        );
        assert_eq!(
            tasks(&resolve_at(&m, "macosArm64Cli", "", "macos_arm64").unwrap()),
            [":app:runCliDebugExecutableMacosArm64"]
        );
    }

    #[test]
    fn an_android_target_keeps_the_jvm_run_of_common_main() {
        let android = KotlinTarget {
            name: "android".into(),
            platform: "androidJvm".into(),
            compilations: vec![compilation("debug", &["commonMain"]), compilation("debugUnitTest", &["jvmMain"])],
            ..KotlinTarget::default()
        };
        let m = models(vec![
            android,
            native(
                "macos_arm64",
                &["commonMain", "nativeMain"],
                vec![binary(Some("runDebugExecutableMacosArm64"), None)],
            ),
        ]);
        assert!(resolve_at(&m, "commonMain", "", "macos_arm64").unwrap().jvm);
    }

    #[test]
    fn without_a_model_only_native_names_are_blocked() {
        let none: Vec<GradleModel> = Vec::new();
        let c = resolve_at(&none, "nativeMain", "", "macos_arm64").unwrap();
        assert_eq!((c.native.len(), c.blocked, c.jvm), (0, vec![RELOAD.to_owned()], false));
        for set in
            ["macosArm64Main", "linuxX64Main", "iosMain", "mingwX64Main", "appleMain", "nativeTest", "macosArm64Test"]
        {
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
                "kotlin-native:build::libs:app:runDebugExecutableMacosArm64",
                "gradle",
                "/w/gradlew",
                vec![":libs:app:runDebugExecutableMacosArm64".to_owned()]
            )
        );
        assert_eq!(config.cwd.as_deref(), Some(Path::new("/w/build")));
        assert!(!config.is_test && config.debug_adapter.is_none());
    }

    #[test]
    fn two_builds_with_the_same_project_path_get_their_own_ids() {
        let mut m = models(vec![native(
            "macos_arm64",
            &["nativeMain"],
            vec![binary(Some("runDebugExecutableMacosArm64"), None)],
        )]);
        let mut other = m[0].clone();
        m[0].dir = "a".into();
        other.dir = "b".into();
        let id = |m: &GradleModel| {
            resolve_at(std::slice::from_ref(m), "nativeMain", "", "macos_arm64").unwrap().native[0].id.clone()
        };
        assert_ne!(id(&m[0]), id(&other));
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
