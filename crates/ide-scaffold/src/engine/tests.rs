use super::*;
use crate::catalog::{def, defs, parse};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

fn request(generator: &str, location: &Path, name: &str, values: &[(&str, &str)]) -> CreateRequest {
    CreateRequest {
        generator: generator.into(),
        location: location.to_path_buf().into(),
        name: name.into(),
        git: false,
        values: values.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        tool_dirs: Vec::new(),
    }
}

/// Relative paths of the files under `dir`, sorted.
fn tree(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.push(p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn source_def(id: &str) -> Def {
    parse(id, crate::catalog::SOURCES.iter().find(|(i, _)| *i == id).unwrap().1).unwrap()
}

/// Creates a template project, without the optional `after` steps (a Gradle wrapper) and the
/// tools it requires (Xcode for the Apple templates): the tests check what the template writes.
fn create_template(generator: &str, name: &str, values: &[(&str, &str)]) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let mut def = source_def(generator);
    def.after.clear();
    def.requires.clear();
    let req = request(generator, tmp.path(), name, values);
    let path = create_with(&def, &req, &CancellationToken::new(), &|_| {}).unwrap();
    (tmp, path)
}

#[test]
fn java_maven_and_gradle_trees() {
    let (_tmp, dir) = create_template("java", "My App", &[("jdk", "/opt/jdk-21")]);
    assert_eq!(dir.file_name().unwrap(), "My App");
    assert_eq!(
        tree(&dir),
        [".gitignore", ".openidea/settings.toml", "pom.xml", "src/main/java/com/example/myapp/Main.java"]
    );
    let pom = std::fs::read_to_string(dir.join("pom.xml")).unwrap();
    assert!(pom.contains("<artifactId>my-app</artifactId>"), "{pom}");
    assert!(pom.starts_with("<?xml"));
    let main = std::fs::read_to_string(dir.join("src/main/java/com/example/myapp/Main.java")).unwrap();
    assert!(main.starts_with("package com.example.myapp;"));
    let settings = std::fs::read_to_string(dir.join(".openidea/settings.toml")).unwrap();
    let settings: ide_core::settings::Settings = toml::from_str(&settings).unwrap();
    assert_eq!(settings.languages.java.jdk, "/opt/jdk-21");
    // The staging directory is gone.
    assert_eq!(std::fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);

    let (_tmp, dir) = create_template("java", "demo", &[("build", "gradle"), ("sample", "false")]);
    assert_eq!(tree(&dir), [".gitignore", "build.gradle.kts", "settings.gradle.kts"]);
}

#[test]
fn every_jvm_generator_records_the_chosen_jdk_in_project_settings() {
    for name in ["java", "kotlin", "scala", "ktor", "spring-boot", "quarkus", "micronaut"] {
        let dir = tempfile::tempdir().unwrap();
        let def = source_def(name);
        let values = Values::from([("jdk".into(), "/opt/jdk 21".into())]);
        write_settings(&def, &values, dir.path()).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".openidea/settings.toml")).unwrap();
        let settings: ide_core::settings::Settings = toml::from_str(&text).unwrap();
        assert_eq!(settings.languages.java.jdk, "/opt/jdk 21", "{name}");
    }
}

#[test]
fn kotlin_and_other_template_trees() {
    let (_tmp, dir) = create_template("kotlin", "demo", &[]);
    assert_eq!(
        tree(&dir),
        [".gitignore", "build.gradle.kts", "settings.gradle.kts", "src/main/kotlin/com/example/demo/Main.kt"]
    );
    let (_tmp, dir) = create_template("cpp", "hello world", &[("lang", "c")]);
    assert_eq!(tree(&dir), [".gitignore", "CMakeLists.txt", "src/main.c"]);
    let cmake = std::fs::read_to_string(dir.join("CMakeLists.txt")).unwrap();
    assert!(cmake.contains("project(hello_world LANGUAGES C)"));
    let (_tmp, dir) = create_template("html", "site", &[]);
    assert_eq!(tree(&dir), ["index.html", "script.js", "style.css"]);
    let (_tmp, dir) = create_template("empty", "nothing", &[]);
    assert!(tree(&dir).is_empty());
}

#[test]
fn php_namespace_is_escaped_in_json() {
    let mut def = source_def("php");
    def.requires.clear();
    def.after.clear();
    let tmp = tempfile::tempdir().unwrap();
    let dir = create_with(&def, &request("php", tmp.path(), "shop", &[]), &CancellationToken::new(), &|_| {}).unwrap();
    let composer: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("composer.json")).unwrap()).unwrap();
    assert_eq!(composer.pointer("/autoload/psr-4/Acme\\Shop\\").unwrap(), "src/");
    let index = std::fs::read_to_string(dir.join("public/index.php")).unwrap();
    assert!(index.contains(r"new \Acme\Shop\App()"), "{index}");
}

#[test]
fn android_empty_activity_tree() {
    let read = |dir: &Path, path: &str| std::fs::read_to_string(dir.join(path)).unwrap().replace("\r\n", "\n");
    let (_tmp, dir) = create_template("android", "My Application", &[("jdk", "/opt/jdk-17")]);
    let src = "app/src/main/java/com/example/myapplication";
    let files = tree(&dir);
    for path in [
        "settings.gradle.kts",
        "build.gradle.kts",
        "gradle.properties",
        "gradle/libs.versions.toml",
        "gradle/wrapper/gradle-wrapper.properties",
        "app/build.gradle.kts",
        "app/src/main/AndroidManifest.xml",
        "app/src/main/res/values/strings.xml",
        "app/src/main/res/values/themes.xml",
        "app/src/main/res/mipmap-anydpi-v26/ic_launcher.xml",
        &format!("{src}/MainActivity.kt"),
        &format!("{src}/ui/theme/Theme.kt"),
        "app/src/test/java/com/example/myapplication/ExampleUnitTest.kt",
        ".gitignore",
    ] {
        assert!(files.iter().any(|f| f == path), "{path} missing from {files:#?}");
    }
    let app = read(&dir, "app/build.gradle.kts");
    assert!(app.contains("namespace = \"com.example.myapplication\""), "{app}");
    assert!(app.contains("applicationId = \"com.example.myapplication\""), "{app}");
    assert!(app.contains("minSdk = 24"), "{app}");
    assert!(read(&dir, "settings.gradle.kts").contains("rootProject.name = \"My Application\""));
    assert!(read(&dir, "app/src/main/res/values/strings.xml").contains(">My Application</string>"));
    assert!(read(&dir, "app/src/main/AndroidManifest.xml").contains("@style/Theme.MyApplication"));
    let main = read(&dir, &format!("{src}/MainActivity.kt"));
    assert!(main.starts_with("package com.example.myapplication\n"), "{main}");
    assert!(main.contains("import com.example.myapplication.ui.theme.MyApplicationTheme"), "{main}");
    assert!(read(&dir, &format!("{src}/ui/theme/Theme.kt")).contains("fun MyApplicationTheme("));
    assert_eq!(read(&dir, ".openidea/settings.toml").trim(), "[java]\njdk = \"/opt/jdk-17\"");

    // A chosen package and minimum SDK; a name that starts with a digit still makes Kotlin names.
    let (_tmp, dir) = create_template("android", "2048 game", &[("package", "org.acme.game"), ("min-sdk", "37")]);
    assert!(read(&dir, "app/build.gradle.kts").contains("minSdk = 37"));
    let main = read(&dir, "app/src/main/java/org/acme/game/MainActivity.kt");
    assert!(main.contains("_2048GameTheme {"), "{main}");
    assert!(read(&dir, "app/src/main/res/values/themes.xml").contains("name=\"Theme._2048Game\""));
}

/// The command lines of every command generator, with the field defaults.
#[test]
fn command_lines() {
    let mut lines = BTreeMap::new();
    for def in defs() {
        let values = with_defaults(def, "my-app", &Values::new());
        let steps: Vec<String> = def
            .steps
            .iter()
            .chain(&def.after)
            .filter(|s| s.applies(&values))
            .map(|s| argv(s, &values).join(" "))
            .collect();
        if !steps.is_empty() {
            lines.insert(def.id.clone(), steps);
        }
    }
    insta::assert_yaml_snapshot!(lines);
}

#[test]
fn package_steps_use_the_chosen_runner() {
    let def = def("vite").unwrap();
    let step = &def.steps[0];
    let mut values = with_defaults(&def, "web", &Values::new());
    assert_eq!(argv(step, &values)[..3], ["npx", "--yes", "create-vite@latest"]);
    values.insert("pm".into(), "pnpm".into());
    assert_eq!(argv(step, &values)[..3], ["pnpm", "dlx", "create-vite@latest"]);
    values.insert("pm".into(), "bun".into());
    assert_eq!(argv(step, &values)[..2], ["bunx", "create-vite@latest"]);
}

#[test]
fn create_vue_runs_without_prompting() {
    let def = def("vue").unwrap();
    let mut values = with_defaults(&def, "My App", &Values::new());
    // A valid package name, or create-vue asks for one.
    assert_eq!(argv(&def.steps[0], &values)[2..], ["create-vue@latest", "my-app", "--ts"]);
    values.insert("ts".into(), "false".into());
    assert!(argv(&def.steps[0], &values).ends_with(&["--oxlint".to_owned()]));
    for flag in ["router", "pinia", "vitest", "eslint"] {
        values.insert(flag.into(), "true".into());
    }
    assert!(argv(&def.steps[0], &values).ends_with(&["--router", "--pinia", "--vitest", "--eslint"].map(String::from)));
}

#[test]
fn hono_and_elysia_run_without_prompting() {
    let hono = def("hono").unwrap();
    let mut values = with_defaults(&hono, "api", &Values::new());
    assert_eq!(
        argv(&hono.steps[0], &values),
        ["npx", "--yes", "create-hono@latest", "api", "--template", "nodejs", "--pm", "npm", "--install"]
    );
    values.insert("template".into(), "cloudflare-workers".into());
    values.insert("pm".into(), "pnpm".into());
    assert_eq!(
        argv(&hono.steps[0], &values),
        ["pnpm", "dlx", "create-hono@latest", "api", "--template", "cloudflare-workers", "--pm", "pnpm", "--install"]
    );

    let elysia = def("elysia").unwrap();
    let mut values = with_defaults(&elysia, "api", &Values::new());
    assert_eq!(argv(&elysia.steps[0], &values), ["bun", "create", "--no-install", "--no-git", "elysia", "api"]);
    assert!(elysia.after[0].applies(&values));
    values.insert("install".into(), "false".into());
    assert!(!elysia.after[0].applies(&values));
}

/// `gleam new` writes either target with Gleam alone: neither Erlang nor Node.js is required.
#[test]
fn gleam_creates_either_target_with_gleam_alone() {
    let def = def("gleam").unwrap();
    let mut values = with_defaults(&def, "web-demo", &Values::new());
    values.insert("target".into(), "javascript".into());
    values.insert("package".into(), "web_app".into());
    assert_eq!(argv(&def.steps[0], &values), ["gleam", "new", ".", "--name", "web_app", "--template", "javascript"]);
    for target in ["erlang", "javascript"] {
        values.insert("target".into(), target.into());
        let required: Vec<&str> =
            def.requires.iter().filter(|r| matches(&r.when, &values)).map(|r| r.program.as_str()).collect();
        assert_eq!(required, ["gleam"], "{target}");
    }
}

#[test]
fn conditional_arguments() {
    let def = def("python").unwrap();
    let mut values = with_defaults(&def, "app", &Values::new());
    assert!(!argv(&def.steps[0], &values).contains(&"--python".to_owned()));
    values.insert("python".into(), "3.13".into());
    assert!(argv(&def.steps[0], &values).ends_with(&["--python".to_owned(), "3.13".to_owned()]));
    for kind in ["--app", "--package", "--lib"] {
        values.insert("kind".into(), kind.into());
        assert_eq!(argv(&def.steps[0], &values).contains(&"--no-package".to_owned()), kind == "--app");
    }
}

#[test]
fn dotnet_pins_the_sdk_and_creates_a_solution() {
    let def = def("dotnet").unwrap();
    assert!(def.steps.is_empty(), "dotnet commands must run after writing global.json");
    let render = |pairs: &[(&str, &str)]| {
        let given = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let values = with_defaults(&def, "Shop", &given);
        let project = tempfile::tempdir().unwrap();
        write_files(&def, &values, project.path()).unwrap();
        let pin = std::fs::read_to_string(project.path().join("global.json"))
            .ok()
            .map(|text| serde_json::from_str::<serde_json::Value>(&text).unwrap());
        let lines =
            def.after.iter().filter(|s| s.applies(&values)).map(|s| argv(s, &values).join(" ")).collect::<Vec<_>>();
        (pin, lines)
    };
    let (pin, lines) = render(&[("sdk", "8.0.404"), ("solution-name", "Store")]);
    assert_eq!(pin, Some(serde_json::json!({"sdk": {"version": "8.0.404", "rollForward": "latestFeature"}})));
    assert_eq!(
        lines,
        [
            "dotnet new sln --name Store",
            "dotnet new console --name Shop --output Shop --language C#",
            "dotnet sln add Shop",
            "dotnet new gitignore",
        ]
    );
    let (pin, lines) = render(&[("solution", "false")]);
    assert_eq!(pin, None);
    assert_eq!(lines, ["dotnet new console --name Shop --output . --language C#", "dotnet new gitignore"]);

    // A project for an open solution: no solution, pin or .gitignore of its own.
    let (pin, lines) = render(&[("solution", "existing"), ("sdk", "8.0.404")]);
    assert_eq!(pin, None);
    assert_eq!(lines, ["dotnet new console --name Shop --output . --language C#"]);

    // With the installed templates listed, the chosen template's options follow, and the fixed
    // language field (hidden then, so it renders empty) is replaced by the template's own.
    let (_, lines) = render(&[
        ("template", "worker"),
        ("opt:worker:language", "F#"),
        ("opt:worker:aot", "true"),
        ("opt:worker:langVersion", ""),
        ("opt:webapi:auth", "Windows"),
    ]);
    assert_eq!(lines[1], "dotnet new worker --name Shop --output Shop --aot=true --language=F#");

    // What the form submits with the installed templates listed: the hidden fixed `lang` is not
    // sent (the engine fills its default `C#` in), so `--language` comes from the template's own
    // Language field and appears once.
    let (_, lines) = render(&[("template", "console"), ("opt:console:language", "F#"), ("solution", "false")]);
    assert_eq!(lines[0], "dotnet new console --name Shop --output . --language=F#");
    let (_, lines) = render(&[("template", "classlib"), ("opt:classlib:language", "C#"), ("solution", "false")]);
    assert_eq!(lines[0], "dotnet new classlib --name Shop --output . --language=C#");

    // #5732: the top folder is the solution's (Store/Store.slnx, Store/Shop/Shop.csproj), as in
    // Rider and Visual Studio; without a solution `solution-name` isn't sent and it is the project's.
    let folder = |pairs: &[(&str, &str)]| {
        let given = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        project_folder(&def, "Shop", &with_defaults(&def, "Shop", &given))
    };
    assert_eq!(folder(&[("solution-name", "Store")]), "Store");
    assert_eq!(folder(&[]), "Shop");
    assert_eq!(folder(&[("solution", "false")]), "Shop");
    assert_eq!(folder(&[("solution", "existing")]), "Shop");
    assert_eq!(folder(&[("solution-name", " ")]), "Shop");
}

#[cfg(unix)]
#[test]
fn dotnet_templates_see_the_selected_sdk_before_running() {
    let tmp = tempfile::tempdir().unwrap();
    let inherited = r#"{"sdk":{"version":"8.0.100","rollForward":"disable"}}"#;
    let parent_pin = tmp.path().join("global.json");
    std::fs::write(&parent_pin, inherited).unwrap();
    let tool = tmp.path().join("fake-dotnet");
    std::fs::write(
        &tool,
        "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 10.0.400; exit 0; fi\ngrep -q '10.0.400' global.json\n",
    )
    .unwrap();
    ide_core::script::make_executable(&tool);

    let mut def = source_def("dotnet");
    def.requires[0].program = tool.to_string_lossy().into_owned();
    for step in def.steps.iter_mut().chain(&mut def.after) {
        step.program = def.requires[0].program.clone();
    }
    let req = request("dotnet", tmp.path(), "Shop", &[("sdk", "10.0.400")]);
    let project = create_with(&def, &req, &CancellationToken::new(), &|_| {}).unwrap();
    let pin: serde_json::Value = serde_json::from_slice(&std::fs::read(project.join("global.json")).unwrap()).unwrap();
    assert_eq!(pin["sdk"]["version"], "10.0.400");
    assert_eq!(std::fs::read_to_string(parent_pin).unwrap(), inherited);
    // A solution named apart from the project names the folder.
    let req = request("dotnet", tmp.path(), "Api", &[("sdk", "10.0.400"), ("solution-name", "Store")]);
    let project = create_with(&def, &req, &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(project, tmp.path().join("Store"));
    assert!(project.join("global.json").is_file());
}

/// `dotnet` of a runtime-only install: `--version` fails ("No .NET SDKs were found").
#[cfg(unix)]
#[test]
fn a_failing_version_command_does_not_meet_a_minimum() {
    let bin = tempfile::tempdir().unwrap();
    let tool = bin.path().join("fake-dotnet");
    std::fs::write(&tool, "#!/bin/sh\necho 'No .NET SDKs were found. Install 8.0 from the site.'\nexit 145\n").unwrap();
    ide_core::script::make_executable(&tool);
    let search = bin.path().as_os_str().to_owned();
    let def = |min: &str| -> RequireDef { toml::from_str(&format!("program = \"fake-dotnet\"\n{min}")).unwrap() };
    let (req, denied) = check_requirement(&def(r#"min = "8.0""#), &Values::new(), &search, None);
    assert!(!req.satisfied);
    assert_eq!(req.found, None);
    assert_eq!(denied, None);
    // Only a minimum asks for a usable version; the program alone is found.
    let (req, denied) = check_requirement(&def(""), &Values::new(), &search, None);
    assert!(req.satisfied);
    assert_eq!(denied, None);
}

/// New Project › Ruby with a Ruby chosen in Settings: its folder comes before `PATH` for the requirement check and
/// the steps.
#[cfg(unix)]
#[test]
fn tool_dirs_come_before_path_for_requirements_and_steps() {
    let bin = tempfile::tempdir().unwrap();
    let tool = bin.path().join("openidea-fake-tool");
    std::fs::write(&tool, "#!/bin/sh\n[ \"$1\" = --version ] || echo 9.8.7 > from-tool-dirs.txt\necho 9.8.7\n")
        .unwrap();
    ide_core::script::make_executable(&tool);
    let def = failing_def(
        r#"
[[requires]]
program = "openidea-fake-tool"
version-args = ["--version"]
min = "9.0"
[[after]]
label = "Tool"
program = "openidea-fake-tool"
"#,
    );
    let dirs = [bin.path().to_path_buf()];
    let search = search_path_with(&dirs);
    assert_eq!(std::env::split_paths(&search).next().as_deref(), Some(bin.path()));
    let (found, _) = check_requirement(&def.requires[0], &Values::new(), &search, None);
    assert!(found.satisfied);
    assert_eq!(found.found.as_deref(), Some("9.8.7"));
    assert!(!check_requirement(&def.requires[0], &Values::new(), &search_path(), None).0.satisfied);

    let tmp = tempfile::tempdir().unwrap();
    let err = create_with(&def, &request("t", tmp.path(), "p", &[]), &CancellationToken::new(), &|_| {}).unwrap_err();
    assert!(err.message.contains("openidea-fake-tool"), "{}", err.message);
    let mut req = request("t", tmp.path(), "p", &[]);
    req.tool_dirs = vec![bin.path().to_path_buf().into()];
    let dir = create_with(&def, &req, &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(std::fs::read_to_string(dir.join("from-tool-dirs.txt")).unwrap(), "9.8.7\n");
}

fn failing_def(steps: &str) -> Def {
    toml::from_str(&format!(
        r#"
id = "t"
name = "T"
group = "T"
icon = "folder"
[[files]]
path = "a.txt"
content = "a"
{steps}
"#
    ))
    .unwrap()
}

#[test]
fn a_failed_step_leaves_nothing_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let def = failing_def(
        r#"
[[after]]
label = "Fail"
program = "definitely-not-a-program-openidea"
"#,
    );
    let err = create_with(&def, &request("t", tmp.path(), "p", &[]), &CancellationToken::new(), &|_| {}).unwrap_err();
    assert!(err.message.contains("not installed"), "{}", err.message);
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn rollback_only_removes_unchanged_files_from_staging() {
    for cancel_during_step in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("p");
        let cancel = CancellationToken::new();
        let def = failing_def(
            r#"
[[files]]
path = "src/test.py"
content = "original"
[[files]]
path = "sub/generated"
content = "cleanup"
[[after]]
label = "Finishing"
program = "definitely-not-a-program-openidea"
optional = true
[[after]]
label = "Fail"
program = "definitely-not-a-program-openidea"
"#,
        );
        let result = create_with(&def, &request("t", tmp.path(), "p", &[]), &cancel, &|e| {
            if matches!(e, ScaffoldEvent::Step { text } if text == "Finishing") {
                std::fs::write(target.join("notes.txt"), "new").unwrap();
                std::fs::write(target.join("src/test.py"), "modified").unwrap();
                std::fs::write(target.join("sub/notes.txt"), "nested").unwrap();
                if cancel_during_step {
                    cancel.cancel();
                }
            }
        });
        let error = result.unwrap_err();
        assert_eq!(error.kind == ErrorKind::Cancelled, cancel_during_step);
        assert!(error.message.contains(&target.display().to_string()), "{}", error.message);
        assert_eq!(tree(&target), ["notes.txt", "src/test.py", "sub/notes.txt"]);
        assert_eq!(std::fs::read_to_string(target.join("src/test.py")).unwrap(), "modified");
    }
}

#[cfg(unix)]
#[test]
fn rollback_does_not_follow_a_replaced_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let external = tmp.path().join("other");
    std::fs::create_dir(&external).unwrap();
    std::fs::write(external.join("a.txt"), "a").unwrap();
    let subdir = tmp.path().join("p/sub");
    let def = failing_def(
        r#"
[[files]]
path = "sub/a.txt"
content = "a"
[[after]]
label = "Fail"
program = "definitely-not-a-program-openidea"
"#,
    );
    let result = create_with(&def, &request("t", tmp.path(), "p", &[]), &CancellationToken::new(), &|e| {
        if matches!(e, ScaffoldEvent::Step { text } if text == "Fail") {
            std::fs::rename(&subdir, tmp.path().join("moved")).unwrap();
            std::os::unix::fs::symlink(&external, &subdir).unwrap();
        }
    });
    assert!(result.is_err());
    assert!(subdir.is_symlink());
    assert_eq!(std::fs::read_to_string(external.join("a.txt")).unwrap(), "a");
}

#[test]
fn another_run_cannot_clear_an_existing_staging_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let old = tmp.path().join(format!(".p.openidea-new-{}", std::process::id()));
    std::fs::create_dir(&old).unwrap();
    std::fs::write(old.join("pending"), "work").unwrap();
    create_with(&failing_def(""), &request("t", tmp.path(), "p", &[]), &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(std::fs::read_to_string(old.join("pending")).unwrap(), "work");
}

#[cfg(unix)]
#[test]
fn after_steps_run_in_the_final_folder_and_a_failure_keeps_an_empty_one() {
    let tmp = tempfile::tempdir().unwrap();
    let def = failing_def(
        r#"
[[after]]
label = "Where"
program = "sh"
args = ["-c", "pwd -P > where.txt"]
"#,
    );
    let dir = create_with(&def, &request("t", tmp.path(), "p", &[]), &CancellationToken::new(), &|_| {}).unwrap();
    let ran_in = std::fs::read_to_string(dir.join("where.txt")).unwrap();
    assert_eq!(Path::new(ran_in.trim()), dir.canonicalize().unwrap());

    std::fs::create_dir(tmp.path().join("q")).unwrap();
    let def = failing_def(
        r#"
[[after]]
label = "Fail"
program = "sh"
args = ["-c", "exit 3"]
"#,
    );
    assert!(create_with(&def, &request("t", tmp.path(), "q", &[]), &CancellationToken::new(), &|_| {}).is_err());
    assert_eq!(std::fs::read_dir(tmp.path().join("q")).unwrap().count(), 0, "the chosen empty folder stays, empty");
}

#[test]
fn an_optional_missing_program_is_skipped() {
    let tmp = tempfile::tempdir().unwrap();
    let def = failing_def(
        r#"
[[after]]
label = "Maybe"
program = "definitely-not-a-program-openidea"
optional = true
"#,
    );
    let lines = Mutex::new(Vec::new());
    let dir = create_with(&def, &request("t", tmp.path(), "p", &[]), &CancellationToken::new(), &|e| {
        lines.lock().unwrap().push(format!("{e:?}"))
    })
    .unwrap();
    assert_eq!(tree(&dir), ["a.txt"]);
    assert!(lines.lock().unwrap().iter().any(|l| l.contains("skipped")));
}

#[test]
fn cancelling_leaves_nothing_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    cancel.cancel();
    let def = failing_def("");
    let err = create_with(&def, &request("t", tmp.path(), "p", &[]), &cancel, &|_| {}).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Cancelled);
    assert_eq!(std::fs::read_dir(tmp.path()).unwrap().count(), 0);
}

#[test]
fn refuses_a_non_empty_target_and_bad_names() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("p")).unwrap();
    std::fs::write(tmp.path().join("p/x"), "").unwrap();
    let def = failing_def("");
    assert!(create_with(&def, &request("t", tmp.path(), "p", &[]), &CancellationToken::new(), &|_| {}).is_err());
    assert!(std::fs::read_dir(tmp.path().join("p")).unwrap().count() == 1);
    for bad in ["", " ", "a/b", "..", ".hidden"] {
        assert!(name_error(bad).is_some(), "{bad:?}");
    }
    // An existing empty folder is used.
    std::fs::create_dir(tmp.path().join("q")).unwrap();
    let dir = create_with(&def, &request("t", tmp.path(), "q", &[]), &CancellationToken::new(), &|_| {}).unwrap();
    assert_eq!(tree(&dir), ["a.txt"]);
}

#[test]
fn zip_top_folder_is_hoisted() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(tmp.path().join("demo/src")).unwrap();
    std::fs::write(tmp.path().join("demo/pom.xml"), "").unwrap();
    hoist_single_dir(tmp.path()).unwrap();
    assert_eq!(tree(tmp.path()), ["pom.xml"]);
    assert!(tmp.path().join("src").is_dir());
}

#[test]
fn versions_and_ansi() {
    assert!(version_at_least("20.19.1", "20.19"));
    assert!(version_at_least("22.0.0", "20.19"));
    assert!(!version_at_least("20.18.3", "20.19"));
    assert!(version_at_least("0.15.1", "0.14"));
    assert_eq!(strip_ansi("\u{1b}[32m✔\u{1b}[0m done\r"), "✔ done");
    assert_eq!(strip_ansi("\u{1b}]8;;http://x\u{7}link\u{1b}]8;;\u{7}"), "link");
}

#[test]
fn taken_targets_and_free_names() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |n: &str| tmp.path().join(n);
    assert!(!target_taken(&at("untitled")));
    assert_eq!(free_name(tmp.path(), "untitled"), "untitled");

    std::fs::create_dir(at("untitled")).unwrap();
    assert!(!target_taken(&at("untitled")), "an empty folder takes the project");
    std::fs::write(at("untitled/a.txt"), "").unwrap();
    assert!(target_taken(&at("untitled")));
    std::fs::write(at("untitled1"), "").unwrap();
    assert!(target_taken(&at("untitled1")), "a file is in the way");
    assert_eq!(free_name(tmp.path(), "untitled"), "untitled2");
}

const APPLE_PLATFORMS: [&str; 3] = ["multiplatform", "ios", "macos"];
const TESTING_SYSTEMS: [&str; 3] = ["swift-testing", "xctest", "none"];

/// The 24-digit object ids `pbxproj` defines (`ID /* … */ = {` / `ID = {`) and refers to.
fn pbxproj_ids(pbxproj: &str) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut defined = BTreeSet::new();
    let mut used = BTreeSet::new();
    for line in pbxproj.lines() {
        let words: Vec<&str> = line
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|w| w.len() == 24 && w.chars().all(|c| c.is_ascii_hexdigit()))
            .collect();
        for w in &words {
            used.insert(w.to_string());
        }
        let t = line.trim_start();
        if let Some(first) = words.first()
            && t.starts_with(first)
            && (t.contains(" = {") || t.contains("= {isa"))
            && !t.starts_with(&format!("{first} = {first}"))
        {
            defined.insert(first.to_string());
        }
    }
    (defined, used)
}

fn balanced(text: &str) -> bool {
    let mut stack = Vec::new();
    for c in text.chars() {
        match c {
            '{' | '(' => stack.push(c),
            '}' if stack.pop() != Some('{') => return false,
            ')' if stack.pop() != Some('(') => return false,
            _ => {}
        }
    }
    stack.is_empty()
}

#[test]
fn cpp_projects_are_executables_or_libraries() {
    let read = |dir: &Path, file: &str| std::fs::read_to_string(dir.join(file)).unwrap().replace("\r\n", "\n");

    let (_tmp, dir) = create_template("cpp", "My Lib", &[("lang", "cpp"), ("kind", "executable")]);
    assert_eq!(tree(&dir), [".gitignore", "CMakeLists.txt", "src/main.cpp"]);
    let cmake = read(&dir, "CMakeLists.txt");
    assert!(cmake.contains("project(my_lib LANGUAGES CXX)\n\nset(CMAKE_CXX_STANDARD 20)\n"), "{cmake}");
    assert!(cmake.contains("set(CMAKE_CXX_STANDARD_REQUIRED ON)\nset(CMAKE_EXPORT_COMPILE_COMMANDS ON)\n"), "{cmake}");
    assert!(cmake.ends_with("\nadd_executable(my_lib src/main.cpp)\n"), "{cmake}");

    let (_tmp, dir) = create_template("cpp", "My Lib", &[("lang", "cpp"), ("kind", "library"), ("libtype", "static")]);
    assert_eq!(tree(&dir), [".gitignore", "CMakeLists.txt", "include/my_lib.h", "src/my_lib.cpp"]);
    let cmake = read(&dir, "CMakeLists.txt");
    assert!(
        cmake.ends_with(
            "\nadd_library(my_lib STATIC src/my_lib.cpp)\ntarget_include_directories(my_lib PUBLIC include)\n"
        ),
        "{cmake}"
    );
    assert!(!cmake.contains("WINDOWS_EXPORT_ALL_SYMBOLS"), "{cmake}");
    assert!(read(&dir, "include/my_lib.h").contains("namespace my_lib {\n\nvoid hello();"));
    assert!(read(&dir, "src/my_lib.cpp").starts_with("#include \"my_lib.h\"\n"));

    let (_tmp, dir) = create_template("cpp", "My Lib", &[("lang", "c"), ("kind", "library"), ("libtype", "shared")]);
    assert_eq!(tree(&dir), [".gitignore", "CMakeLists.txt", "include/my_lib.h", "src/my_lib.c"]);
    let cmake = read(&dir, "CMakeLists.txt");
    assert!(cmake.contains("project(my_lib LANGUAGES C)\n\nset(CMAKE_C_STANDARD 17)\n"), "{cmake}");
    assert!(!cmake.contains("CXX"), "{cmake}");
    assert!(
        cmake.contains("set(CMAKE_WINDOWS_EXPORT_ALL_SYMBOLS ON)\n\nadd_library(my_lib SHARED src/my_lib.c)\n"),
        "{cmake}"
    );
    assert_eq!(read(&dir, "include/my_lib.h"), "#pragma once\n\nvoid my_lib_hello(void);\n");

    let (_tmp, dir) = create_template("cpp", "My Lib", &[("lang", "c"), ("kind", "executable")]);
    assert_eq!(tree(&dir), [".gitignore", "CMakeLists.txt", "src/main.c"]);
    assert!(read(&dir, "CMakeLists.txt").ends_with("\nadd_executable(my_lib src/main.c)\n"));
}

fn apple_project(generator: &str, platform: &str, testing: &str) -> (tempfile::TempDir, PathBuf) {
    create_template(generator, "My App", &[("platform", platform), ("testing", testing), ("org", "com.acme")])
}

#[test]
fn apple_app_trees() {
    let (_tmp, dir) = apple_project("apple-app", "ios", "swift-testing");
    assert_eq!(
        tree(&dir),
        [
            ".gitignore",
            "My App.xcodeproj/project.pbxproj",
            "My App.xcodeproj/project.xcworkspace/contents.xcworkspacedata",
            "My App.xcodeproj/xcshareddata/xcschemes/My App.xcscheme",
            "My App/Assets.xcassets/AccentColor.colorset/Contents.json",
            "My App/Assets.xcassets/AppIcon.appiconset/Contents.json",
            "My App/Assets.xcassets/Contents.json",
            "My App/ContentView.swift",
            "My App/My_AppApp.swift",
            "My AppTests/My AppTests.swift",
            "My AppUITests/My AppUITests.swift",
        ]
    );
    let app = std::fs::read_to_string(dir.join("My App/My_AppApp.swift")).unwrap();
    assert!(app.contains("struct My_AppApp: App"), "{app}");
    // A Windows checkout gives the generator's templates CRLF line endings.
    let test = std::fs::read_to_string(dir.join("My AppTests/My AppTests.swift")).unwrap().replace("\r\n", "\n");
    assert!(test.starts_with("import Testing\n@testable import My_App\n"), "{test}");
    let pbxproj = std::fs::read_to_string(dir.join("My App.xcodeproj/project.pbxproj")).unwrap();
    assert!(pbxproj.contains("PRODUCT_BUNDLE_IDENTIFIER = \"com.acme.My-App\";"), "{pbxproj}");
    assert!(pbxproj.contains("SDKROOT = iphoneos;"));
    assert!(!pbxproj.contains("macosx"));

    let (_tmp, dir) = apple_project("apple-app", "macos", "none");
    let files = tree(&dir);
    assert!(files.contains(&"My App/My App.entitlements".to_owned()));
    assert!(!files.iter().any(|f| f.contains("Tests")), "{files:?}");
    let pbxproj = std::fs::read_to_string(dir.join("My App.xcodeproj/project.pbxproj")).unwrap();
    assert!(!pbxproj.contains("Tests"));
    assert!(pbxproj.contains("SDKROOT = macosx;"));
    let scheme = std::fs::read_to_string(dir.join("My App.xcodeproj/xcshareddata/xcschemes/My App.xcscheme")).unwrap();
    assert!(!scheme.contains("Testables"));
}

#[test]
fn apple_framework_tree() {
    let (_tmp, dir) = apple_project("apple-framework", "ios", "xctest");
    assert_eq!(
        tree(&dir),
        [
            ".gitignore",
            "My App.xcodeproj/project.pbxproj",
            "My App.xcodeproj/project.xcworkspace/contents.xcworkspacedata",
            "My App.xcodeproj/xcshareddata/xcschemes/My App.xcscheme",
            "My App/My_App.swift",
            "My AppTests/My AppTests.swift",
        ]
    );
    let pbxproj = std::fs::read_to_string(dir.join("My App.xcodeproj/project.pbxproj")).unwrap();
    assert!(pbxproj.contains("path = \"My_App.framework\""));
    assert!(pbxproj.contains("com.apple.product-type.framework"));
}

/// Every platform and testing system renders a well-formed project: no template text left,
/// balanced brackets, every object id it refers to defined, valid JSON asset catalogs.
#[test]
fn apple_projects_are_well_formed() {
    for generator in ["apple-app", "apple-framework"] {
        for platform in APPLE_PLATFORMS {
            for testing in TESTING_SYSTEMS {
                let case = format!("{generator} {platform} {testing}");
                let (_tmp, dir) = apple_project(generator, platform, testing);
                for file in tree(&dir) {
                    let text = std::fs::read_to_string(dir.join(&file)).unwrap();
                    assert!(!text.contains("{{"), "{case}: {file} has template text");
                    if file.ends_with(".json") {
                        serde_json::from_str::<serde_json::Value>(&text)
                            .unwrap_or_else(|e| panic!("{case}: {file}: {e}\n{text}"));
                    }
                }
                let pbxproj = std::fs::read_to_string(dir.join("My App.xcodeproj/project.pbxproj")).unwrap();
                assert!(balanced(&pbxproj), "{case}: unbalanced\n{pbxproj}");
                let (defined, used) = pbxproj_ids(&pbxproj);
                let undefined: Vec<_> = used.difference(&defined).collect();
                assert!(undefined.is_empty(), "{case}: undefined ids {undefined:?}");
                let scheme =
                    std::fs::read_to_string(dir.join("My App.xcodeproj/xcshareddata/xcschemes/My App.xcscheme"))
                        .unwrap();
                for id in scheme.split('"').filter(|w| w.len() == 24 && w.chars().all(|c| c.is_ascii_hexdigit())) {
                    assert!(defined.contains(id), "{case}: the scheme's {id} is not a target");
                }
                assert_eq!(scheme.contains("Testables"), testing != "none", "{case}");
            }
        }
    }
}

fn xcodebuild_available() -> bool {
    Command::new("xcodebuild").arg("-version").output().is_ok_and(|o| o.status.success())
}

/// Xcode reads each generated project: `plutil` parses the pbxproj, and `xcodebuild -list`
/// lists its targets and the shared scheme. Skipped where Xcode is not installed.
#[test]
fn xcode_lists_apple_projects() {
    if !xcodebuild_available() {
        eprintln!("xcodebuild is not available; skipped");
        return;
    }
    for generator in ["apple-app", "apple-framework"] {
        for platform in APPLE_PLATFORMS {
            for testing in ["swift-testing", "none"] {
                let case = format!("{generator} {platform} {testing}");
                let (tmp, dir) = apple_project(generator, platform, testing);
                let lint =
                    Command::new("plutil").arg("-lint").arg(dir.join("My App.xcodeproj/project.pbxproj")).output();
                let lint = lint.unwrap();
                assert!(lint.status.success(), "{case}: {}", String::from_utf8_lossy(&lint.stdout));
                let out = Command::new("xcodebuild")
                    // `-derivedDataPath` (it needs `-scheme`) keeps xcodebuild from leaving a
                    // folder per run in ~/Library/Developer/Xcode/DerivedData.
                    .args(["-list", "-project", "My App.xcodeproj", "-scheme", "My App", "-derivedDataPath"])
                    .arg(tmp.path().join("DerivedData"))
                    .current_dir(&dir)
                    .output()
                    .unwrap();
                let text = String::from_utf8_lossy(&out.stdout);
                assert!(out.status.success(), "{case}: {text}{}", String::from_utf8_lossy(&out.stderr));
                let schemes = text.split("Schemes:").nth(1).unwrap_or_default();
                assert!(schemes.lines().any(|l| l.trim() == "My App"), "{case}: {text}");
                assert_eq!(text.contains("My AppTests"), testing != "none", "{case}: {text}");
            }
        }
    }
}

/// Builds and tests every Apple project on this Mac (`--ignored`; minutes): iOS ones on a
/// simulator named by `OPENIDEA_TEST_SIMULATOR` (a UDID), macOS ones here.
#[test]
#[ignore = "builds with Xcode; run with --ignored"]
fn xcode_builds_and_tests_apple_projects() {
    let simulator = std::env::var("OPENIDEA_TEST_SIMULATOR").expect("OPENIDEA_TEST_SIMULATOR: a simulator UDID");
    for generator in ["apple-app", "apple-framework"] {
        for platform in APPLE_PLATFORMS {
            for testing in TESTING_SYSTEMS {
                let case = format!("{generator} {platform} {testing}");
                let (tmp, dir) = apple_project(generator, platform, testing);
                let destination =
                    if platform == "macos" { "platform=macOS".to_owned() } else { format!("id={simulator}") };
                let action = if testing == "none" { "build" } else { "test" };
                let out = Command::new("xcodebuild")
                    .args(["-project", "My App.xcodeproj", "-scheme", "My App", "-destination", &destination])
                    .arg("-derivedDataPath")
                    .arg(tmp.path().join("DerivedData"))
                    // One simulator, no clones: parallel testing boots a copy per test bundle.
                    .args(["-parallel-testing-enabled", "NO", "-maximum-concurrent-test-simulator-destinations", "1"])
                    .arg(action)
                    .current_dir(&dir)
                    .output()
                    .unwrap();
                let log = String::from_utf8_lossy(&out.stdout);
                let tail: String =
                    log.lines().rev().take(40).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                assert!(out.status.success(), "{case}:\n{tail}\n{}", String::from_utf8_lossy(&out.stderr));
                eprintln!("{case}: {action} ok");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn staged_templates_and_settings_do_not_write_through_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("staging");
    let external = dir.path().join("outside");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&external).unwrap();
    let existing = external.join("settings.toml");
    std::fs::write(&existing, "important").unwrap();
    let def = failing_def("[settings]\nname = 'generated'");
    let values = Values::default();
    symlink(&external, project.join(".openidea")).unwrap();
    assert!(write_settings(&def, &values, &project).is_err());
    let generated = project.join("a.txt");
    symlink(&existing, &generated).unwrap();
    assert!(write_files(&def, &values, &project).is_err());
    std::fs::remove_file(&generated).unwrap();
    std::fs::hard_link(&existing, &generated).unwrap();
    assert!(write_files(&def, &values, &project).is_err());
    assert_eq!(std::fs::read_to_string(existing).unwrap(), "important");
}

/// New Project looks for an installed Go only for the generators that run `go`.
#[test]
fn only_go_generators_need_go() {
    assert!(needs_program("go", &Values::new(), "go"));
    assert!(!needs_program("node", &Values::new(), "go"));
    assert!(!needs_program("no-such-generator", &Values::new(), "go"));
}
