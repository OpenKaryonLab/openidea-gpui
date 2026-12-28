//! Tests of an Android module started from the editor: the Android Gradle plugin has a unit test task per variant and
//! a lifecycle `test` that takes no `--tests`, so a launch takes the task of the variant chosen now. A Gradle
//! configuration the user wrote runs the tasks written in it.

use crate::locale::message;
use ide_build::android::AndroidModule;
use ide_build::{GradleModel, GradleProject};
use ide_run::RunConfig;
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

/// `testFreeDebugUnitTest`.
pub fn is_task(name: &str) -> bool {
    name.strip_prefix("test").and_then(|n| n.strip_suffix("UnitTest")).is_some_and(|variant| !variant.is_empty())
}

/// The project-relative test file of an editor's configuration (`gutter:app/src/test/java/ATest.java:adds`).
fn test_file(id: &str) -> Option<&str> {
    static FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^gutter:(.+?\.(?:java|kt)):").unwrap());
    Some(FILE.captures(id)?.get(1)?.as_str())
}

/// Whether `file` is in a device test source set (`src/androidTest`) of the module in `dir`.
fn on_device(dir: &str, file: &str) -> bool {
    let inside = if dir.is_empty() { Some(file) } else { file.strip_prefix(dir).and_then(|f| f.strip_prefix('/')) };
    let set = inside.and_then(|f| f.strip_prefix("src/")).and_then(|f| f.split('/').next()).unwrap_or_default();
    ["androidTest", "androidInstrumentedTest"].iter().any(|s| set.starts_with(s))
}

/// `demo.NotesTest.adds` as the instrumentation runner names it (`demo.NotesTest#adds`).
fn runner_class(filter: &str) -> String {
    match filter.rsplit_once('.') {
        Some((class, method))
            if !method.starts_with(char::is_uppercase)
                && class.rsplit(['.', '$']).next().is_some_and(|c| c.starts_with(char::is_uppercase)) =>
        {
            format!("{class}#{method}")
        }
        _ => filter.to_owned(),
    }
}

/// The unit test task running `file`: the first one, the chosen variant's when it has it, whose source folders hold it.
fn unit_test_task(project: &GradleProject, file: &str) -> Result<String, String> {
    let tasks = project.test_tasks.as_deref().unwrap_or_default();
    let holds = |folder: &String| Path::new(file).starts_with(folder);
    if let Some(task) = tasks.iter().find(|t| t.source_folders.iter().any(holds)) {
        return Ok(task.name.clone());
    }
    let Some(chosen) = tasks.iter().find(|t| is_task(&t.name)) else {
        return Err(message("The Android module {module} has no unit tests", "module", &project.path));
    };
    let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
    // Only variants without unit tests hold it (`src/testRelease` with AGP 9). Other unreported folders may still be
    // shared with the unit tests (`src/commonTest` of a multiplatform module).
    if folder.split_once("src/").is_some_and(|(_, set)| set.starts_with("test")) {
        return Err(message("No unit test task runs the tests in {folder}", "folder", folder));
    }
    Ok(chosen.name.clone())
}

/// `config` with the tasks of the build variant chosen now, when it is a test the editor started in an Android module
/// of `builds`. The error says why nothing can run it.
pub fn with_variant(
    mut config: RunConfig,
    root: &Path,
    builds: &[GradleModel],
    modules: &[AndroidModule],
) -> Result<RunConfig, String> {
    let Some(file) = test_file(&config.id).filter(|_| config.kind == "gradle" && config.is_test) else {
        return Ok(config);
    };
    let [task, flag, filter, ..] = config.args.as_slice() else { return Ok(config) };
    let (path, name) = task.rsplit_once(':').unwrap_or(("", task));
    if flag != "--tests" || name != "test" && !is_task(name) {
        return Ok(config);
    }
    let cwd = config.cwd.as_ref().map(|d| ide_core::host_path::join(root, &d.0)).unwrap_or_else(|| root.to_owned());
    let same = |dir: &str| root.join(dir).components().eq(cwd.components());
    let gradle_path = if path.is_empty() { ":" } else { path };
    let build = builds.iter().find(|b| same(&b.dir));
    let Some(project) = build.and_then(|b| b.projects.iter().find(|p| p.android && p.path == gradle_path)) else {
        return Ok(config);
    };
    if on_device(&project.dir, file) {
        let module = modules.iter().find(|m| Path::new(&m.dir) == root.join(&project.dir));
        let Some(task) = module.and_then(|m| m.android_test_task.clone()) else {
            let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
            return Err(message("No unit test task runs the tests in {folder}", "folder", folder));
        };
        let class = format!("-Pandroid.testInstrumentationRunnerArguments.class={}", runner_class(filter));
        config.args.splice(..3, [task, class]);
        return Ok(config);
    }
    let task = unit_test_task(project, file)?;
    config.args[0] = format!("{path}{}{task}", if path.is_empty() { "" } else { ":" });
    Ok(config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_build::gradle::GradleTestTask;

    fn builds(tasks: &[(&str, &[&str])]) -> Vec<GradleModel> {
        let test_tasks = tasks.iter().map(|(name, folders)| GradleTestTask {
            name: (*name).into(),
            source_folders: folders.iter().map(|f| (*f).into()).collect(),
        });
        let app: GradleProject = serde_json::from_value(serde_json::json!({
            "path": ":app", "name": "app", "dir": "app", "buildFile": null, "plugins": [], "dependencies": [],
            "tasks": [], "android": true, "testTasks": test_tasks.collect::<Vec<_>>(),
        }))
        .unwrap();
        vec![GradleModel { projects: vec![app], ..Default::default() }]
    }

    fn run(file: &str, tasks: &[(&str, &[&str])]) -> Result<Vec<String>, String> {
        let config: RunConfig = serde_json::from_value(serde_json::json!({
            "id": format!("gutter:{file}:adds"), "name": "Test adds", "kind": "gradle", "command": "./gradlew",
            "args": [":app:test", "--tests", "demo.NotesTest.adds"], "cwd": "/p", "env": {}, "detected": false,
            "isTest": true, "debugAdapter": null,
        }))
        .unwrap();
        let module: AndroidModule = serde_json::from_value(serde_json::json!({
            "path": ":app", "dir": "/p/app", "kind": "application", "selected": "freeDebug", "variants": [],
            "sourceRoots": [], "androidTestTask": ":app:connectedFreeDebugAndroidTest",
        }))
        .unwrap();
        with_variant(config, Path::new("/p"), &builds(tasks), &[module]).map(|c| c.args)
    }

    const TASKS: &[(&str, &[&str])] = &[
        ("testFreeDebugUnitTest", &["app/src/test/java", "app/src/testFree/java"]),
        ("testPaidDebugUnitTest", &["app/src/test/java", "app/src/testPaid/java"]),
    ];

    #[test]
    fn a_test_runs_with_the_chosen_variant_that_holds_it() {
        let args = |task: &str| Ok(vec![task.to_owned(), "--tests".into(), "demo.NotesTest.adds".into()]);
        assert_eq!(run("app/src/test/java/demo/NotesTest.java", TASKS), args(":app:testFreeDebugUnitTest"));
        assert_eq!(run("app/src/testPaid/java/demo/NotesTest.java", TASKS), args(":app:testPaidDebugUnitTest"));
        assert_eq!(run("app/src/commonTest/kotlin/NotesTest.kt", TASKS), args(":app:testFreeDebugUnitTest"));
        assert!(run("app/src/testRelease/java/demo/NotesTest.java", TASKS).unwrap_err().contains("src/testRelease"));
        assert!(run("app/src/test/java/demo/NotesTest.java", &[]).unwrap_err().contains(":app"));
    }

    #[test]
    fn a_device_test_runs_the_connected_task_with_the_runners_class_filter() {
        assert_eq!(
            run("app/src/androidTest/java/demo/NotesTest.java", TASKS).unwrap(),
            [
                ":app:connectedFreeDebugAndroidTest",
                "-Pandroid.testInstrumentationRunnerArguments.class=demo.NotesTest#adds"
            ]
        );
        assert_eq!(runner_class("demo.NotesTest"), "demo.NotesTest");
        assert_eq!(runner_class("demo.Outer$Inner.adds"), "demo.Outer$Inner#adds");
    }

    #[test]
    fn a_task_without_a_variant_is_no_unit_test_task() {
        assert!(is_task("testDebugUnitTest"));
        assert!(!is_task("testUnitTest") && !is_task("test") && !is_task("assembleDebug"));
    }
}
