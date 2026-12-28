//! The debug launch of a Java or Kotlin configuration: the classpath is resolved with the debug build,
//! then java-debug (inside jdtls) or the Kotlin adapter gets what `javaLaunchConfig` hands it in the web
//! app (`src/features/debugger/java.ts`).

use crate::javarun::{self, JavaArgs};
use crate::launch::join;
use ide_core::{IdeError, IdeResult};
use ide_dap::LaunchConfig;
use ide_host::Host;
use ide_host::ops;
use ide_run::RunConfig;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

pub const JAVA_ADAPTER: &str = "java-debug";

/// Settings › Debugger › Stepping as java-debug's `stepFilters` launch argument (read by every
/// Step Into of the session); a launch that sets its own filters keeps them.
pub fn apply_step_filters(launch: &mut ide_dap::LaunchConfig, stepping: &ide_core::settings::SteppingSettings) {
    let mut extra = match launch.extra_json.as_deref().map(serde_json::from_str::<serde_json::Value>) {
        Some(Ok(serde_json::Value::Object(map))) => map,
        _ => serde_json::Map::new(),
    };
    if extra.contains_key("stepFilters") {
        return;
    }
    let classes: Vec<&str> = if stepping.skip_classes_enabled {
        stepping.skip_classes.iter().map(|c| c.trim()).filter(|c| !c.is_empty()).collect()
    } else {
        Vec::new()
    };
    extra.insert(
        "stepFilters".into(),
        serde_json::json!({
            "skipClasses": classes,
            "skipSynthetics": stepping.skip_synthetics,
            "skipStaticInitializers": stepping.skip_static_initializers,
            "skipConstructors": stepping.skip_constructors,
        }),
    );
    launch.extra_json = Some(serde_json::Value::Object(extra).to_string());
}
pub const KOTLIN_ADAPTER: &str = "kotlin-debug-adapter";
pub const JAVA_ANALYZER: &str = "java-analyzer";

pub fn is_jvm_adapter(adapter: &str) -> bool {
    matches!(adapter, JAVA_ADAPTER | KOTLIN_ADAPTER)
}

/// VM options a launch adds for the console (`consoleVmArgs`): Spring only colours output on a terminal.
fn console_vm_args(config: &RunConfig, own: &[String]) -> Vec<String> {
    let set = own.iter().any(|a| a.starts_with("-Dspring.output.ansi.enabled="));
    if config.kind == "spring-boot" && !set { vec!["-Dspring.output.ansi.enabled=always".into()] } else { vec![] }
}

/// java-debug takes `args` / `vmArgs` as text (`joinJavaArgs`).
pub fn join_java_args(args: &[String]) -> String {
    args.iter()
        .map(|a| {
            if a.is_empty() {
                "\"\"".to_owned()
            } else if a.contains(|c: char| c.is_whitespace() || c == '"') {
                format!("\"{}\"", a.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                a.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn base_name(p: &str) -> &str {
    p.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(p)
}

fn tag(text: &str, name: &str) -> Option<String> {
    let re = regex::Regex::new(&format!(r"<{name}>\s*([^<\s]+)\s*</{name}>")).ok()?;
    re.captures(text).map(|c| c[1].to_owned())
}

fn own_pom(pom: &str) -> String {
    regex::Regex::new(r"(?s)<parent>.*?</parent>").map(|re| re.replace(pom, "").into_owned()).unwrap_or_default()
}

/// A dependency-only Maven module (`packaging=pom`): jdtls has no Java project for it.
fn is_pom_only(root: &Path) -> bool {
    let pom = std::fs::read_to_string(root.join("pom.xml")).unwrap_or_default();
    regex::Regex::new(r"<packaging>\s*pom\s*</packaging>").is_ok_and(|re| re.is_match(&own_pom(&pom)))
}

/// The name jdtls knows the folder's Java project by (`javaProjectName`): Eclipse's descriptor, the Maven
/// artifactId, else the folder name. Gradle projects are named by their folder.
pub fn java_project_name(root: &Path) -> String {
    let read = |f: &str| std::fs::read_to_string(root.join(f)).unwrap_or_default();
    if let Some(name) = tag(&read(".project"), "name") {
        return name;
    }
    match tag(&own_pom(&read("pom.xml")), "artifactId") {
        Some(a) if !a.contains("${") => a,
        _ => base_name(&root.to_string_lossy()).to_owned(),
    }
}

/// The name jdtls imported the Java project at `root` under, asked from the server: it names Maven projects after a
/// configurable template. The files name it when the server finds no main class to answer with.
async fn imported_name(host: &Host, window: &str, root: &Path, main_class: Option<&str>) -> String {
    let named = ops::java::java_project_name(host, window, root.to_path_buf(), main_class.map(str::to_owned)).await;
    named.ok().flatten().unwrap_or_else(|| java_project_name(root))
}

/// A `.{ext}` file kept anywhere under `src` (symlinked directories are not followed). A Gradle
/// build's top directory holds no `src`: its modules do, so the whole tree counts there, except
/// hidden and generated folders, `buildSrc` and builds of their own (a nested `settings.gradle*`).
fn has_sources(module: &Path, ext: &str) -> bool {
    let has_settings = |d: &Path| d.join("settings.gradle").exists() || d.join("settings.gradle.kts").exists();
    let multi = has_settings(module);
    let mut pending = vec![if multi { module.to_path_buf() } else { module.join("src") }];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if kind.is_dir() {
                let skip = multi
                    && (name.starts_with('.')
                        || matches!(&*name, "build" | "bin" | "node_modules" | "buildSrc")
                        || has_settings(&entry.path()));
                if !skip {
                    pending.push(entry.path());
                }
            } else if entry.path().extension().is_some_and(|e| e == ext) {
                return true;
            }
        }
    }
    false
}

fn has_kotlin_sources(module: &Path) -> bool {
    has_sources(module, "kt")
}

/// Who debugs the JVM of `dir`: java-debug, which keeps Java breakpoints, Evaluate and Reload Changed Classes.
/// A module that mixes Java and Kotlin moves to kotlin-lsp's debugger only when it is ready and a `.kt`
/// breakpoint is set; never to kotlin-debug-adapter, which has none of those. A Kotlin-only module is
/// kotlin-debug-adapter's (or kotlin-lsp's, as the host chooses).
enum Debugger {
    Java,
    Kotlin,
    KotlinLsp(u16),
}

async fn debugger_for(
    host: &Host,
    window: &str,
    dir: &Path,
    explicit_kotlin: bool,
    kotlin_breakpoint: bool,
) -> Debugger {
    if explicit_kotlin {
        return Debugger::Kotlin;
    }
    if !has_kotlin_sources(dir) {
        return Debugger::Java;
    }
    if !has_sources(dir, "java") {
        return Debugger::Kotlin;
    }
    if kotlin_breakpoint && let Some(port) = ops::debug::kotlin_lsp_debug_port(host, window, dir.to_path_buf()).await {
        return Debugger::KotlinLsp(port);
    }
    Debugger::Java
}

/// Whether one of the breakpoints is in a `.kt` file.
pub fn has_kotlin_breakpoint<V>(files: &std::collections::BTreeMap<PathBuf, V>) -> bool {
    files.keys().any(|p| p.extension().is_some_and(|e| e == "kt"))
}

fn into_kotlin_lsp(mut launch: LaunchConfig, port: u16) -> LaunchConfig {
    let mut extra: Value = launch.extra_json.as_deref().and_then(|e| serde_json::from_str(e).ok()).unwrap_or(json!({}));
    extra["debugServer"] = json!(port);
    launch.adapter = ide_dap::kotlin_lsp::ADAPTER.into();
    launch.extra_json = Some(extra.to_string());
    launch
}

/// The Java module a session debugs, and which compiler's classes its program runs: HotSwap builds it again.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Module {
    /// Relative to the project root.
    pub dir: String,
    /// The program runs the test classes too.
    pub test: bool,
    /// The IDE's Java build (or the build tool) compiled it, not jdtls.
    pub own_build: bool,
}

pub struct Facts<'a> {
    pub config: &'a RunConfig,
    pub parsed: &'a JavaArgs,
    pub root: &'a str,
    pub module: &'a str,
    pub class_paths: Vec<String>,
    pub module_paths: Vec<String>,
    /// The class folders the launch's build wrote; empty when jdtls compiled the module.
    pub output_dirs: Vec<String>,
    pub java_exec: &'a str,
    pub shorten: Option<&'a str>,
}

fn base(f: &Facts, adapter: &str, extra: Value) -> LaunchConfig {
    let cwd = f.config.cwd.as_ref().map(|c| join(f.root, &c.0.to_string_lossy())).unwrap_or_else(|| f.root.to_owned());
    LaunchConfig {
        name: f.config.name.clone(),
        adapter: adapter.to_owned(),
        request: "launch".into(),
        program: None,
        args: vec![],
        cwd: Some(PathBuf::from(cwd).into()),
        env: f.config.env.clone(),
        extra_json: Some(extra.to_string()),
    }
}

fn with_enhanced(extra: &mut Value, config: &RunConfig) {
    if config.extras.params.get("enhancedClassRedefinition").is_some_and(|v| v == "true") {
        extra["enhancedClassRedefinition"] = json!(true);
    }
}

/// The configuration's own Shorten command line; `None` for Automatic.
fn chosen_shortening(config: &RunConfig) -> Option<&str> {
    config.extras.params.get("shortenCommandLine").map(|v| v.trim()).filter(|v| !v.is_empty())
}

fn vm_args(f: &Facts) -> Vec<String> {
    console_vm_args(f.config, &f.parsed.vm_args).into_iter().chain(f.parsed.vm_args.iter().cloned()).collect()
}

pub fn kotlin_launch(f: &Facts) -> LaunchConfig {
    let mut extra = json!({
        "projectRoot": join(f.root, f.module),
        "mainClass": f.parsed.main_class,
        "classPaths": f.class_paths,
        "modulePaths": f.module_paths,
        "javaExec": f.java_exec,
        "vmArguments": vm_args(f),
        "programArgs": f.parsed.program_args,
    });
    with_enhanced(&mut extra, f.config);
    base(f, KOTLIN_ADAPTER, extra)
}

/// `project` is the name of the Java project java-debug evaluates in; `None` for a dependency-only POM.
pub fn java_launch_config(f: &Facts, port: u16, project: Option<String>) -> LaunchConfig {
    let mut extra = Map::new();
    extra.insert("debugServer".into(), json!(port));
    extra.insert("mainClass".into(), json!(f.parsed.main_class));
    extra.insert("classPaths".into(), json!(f.class_paths));
    extra.insert("modulePaths".into(), json!(f.module_paths));
    if !f.output_dirs.is_empty() {
        // HotSwap reloads what changes in them; the host takes them out before java-debug sees the request.
        extra.insert("outputDirs".into(), json!(f.output_dirs));
    }
    if let Some(project) = project {
        extra.insert("projectName".into(), json!(project));
    }
    if f.java_exec != "java" {
        extra.insert("javaExec".into(), json!(f.java_exec));
    }
    extra.insert("vmArgs".into(), json!(join_java_args(&vm_args(f))));
    extra.insert("args".into(), json!(join_java_args(&f.parsed.program_args)));
    extra.insert("shortenCommandLine".into(), json!(chosen_shortening(f.config).or(f.shorten).unwrap_or("none")));
    extra.insert("console".into(), json!("internalConsole"));
    extra.insert("stopOnEntry".into(), json!(false));
    let mut extra = Value::Object(extra);
    with_enhanced(&mut extra, f.config);
    base(f, JAVA_ADAPTER, extra)
}

/// The debug launch of `config` and its module: the module is built and its classpath resolved first, as a run does.
pub async fn java_launch(
    host: &Host,
    window: &str,
    root: &Path,
    config: RunConfig,
    kotlin_breakpoint: bool,
) -> IdeResult<(LaunchConfig, Module)> {
    let parsed = javarun::parse_java_args(&config.args);
    if parsed.main_class.is_none() {
        return Err(IdeError::invalid(format!("No main class in '{}'", config.name)));
    }
    let resolved = javarun::resolve(host, window, root, config.clone()).await?.map_err(IdeError::unavailable)?;
    let module = resolved.module;
    let info = resolved.info;
    let root_text = root.to_string_lossy().into_owned();
    let class_paths = match &parsed.explicit_classpath {
        Some(cp) => cp.split(info.path_list_separator.as_str()).map(str::to_owned).collect(),
        None => info.class_paths.clone(),
    };
    let java_exec = resolved.config.command.clone();
    let facts = Facts {
        config: &config,
        parsed: &parsed,
        root: &root_text,
        module: &module,
        class_paths,
        module_paths: info.module_paths.clone(),
        output_dirs: info.output_dirs.clone(),
        java_exec: &java_exec,
        shorten: info.shorten_command_line.as_deref(),
    };
    let module_dir = root.join(&module);
    let built = Module {
        dir: module.clone(),
        test: javarun::main_class(&config.args).1 == Some(true),
        own_build: !info.output_dirs.is_empty(),
    };
    let explicit = config.debug_adapter.as_deref() == Some(KOTLIN_ADAPTER);
    match debugger_for(host, window, &module_dir, explicit, kotlin_breakpoint).await {
        Debugger::Kotlin => return Ok((kotlin_launch(&facts), built)),
        Debugger::KotlinLsp(port) => return Ok((into_kotlin_lsp(kotlin_launch(&facts), port), built)),
        Debugger::Java => {}
    }
    if ops::java::java_debug_adapter(host, window, PathBuf::from(&module)).await? == JAVA_ANALYZER {
        return Err(IdeError::unavailable(
            "This module is served by java-analyzer, whose debugger is not supported yet in this editor.",
        ));
    }
    let port = ops::java::java_debug_server(host, window, PathBuf::from(&module)).await?;
    let project_root = info.project_root.as_ref().map(|p| p.0.clone()).unwrap_or(module_dir);
    let project = match is_pom_only(&project_root) {
        true => None,
        false => Some(imported_name(host, window, &project_root, facts.parsed.main_class.as_deref()).await),
    };
    Ok((java_launch_config(&facts, port, project), built))
}

/// The Java project an attach evaluates in. jdtls names a Gradle project per module, and java-debug finds none for an
/// attach to the top of a multi-module build ("Cannot evaluate, please specify projectName in launch.json"): the
/// module that applies the `application` plugin stands in for it, when there is exactly one. Its classpath holds
/// the build's other modules, so the frames of those evaluate too.
fn attach_project_dir(dir: &Path, config: &RunConfig) -> Option<PathBuf> {
    // An Android App run names its module (`:feature:demo`); the Java project is that module's.
    if config.kind == "android" {
        let module = config.extras.params.get("module").map_or("", |m| m.trim().trim_matches(':'));
        return Some(dir.join(module.replace(':', "/")));
    }
    let top =
        config.kind == "gradle" && (dir.join("settings.gradle").exists() || dir.join("settings.gradle.kts").exists());
    if !top {
        return Some(dir.to_path_buf());
    }
    static APPLICATION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r#"(?m)^\s*(application\b|id\(\s*["']application["']\s*\)|apply\s+plugin:\s*["']application["'])"#,
        )
        .unwrap()
    });
    let mut apps = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), 0)];
    while let Some((module, depth)) = pending.pop() {
        let script =
            ["build.gradle.kts", "build.gradle"].iter().find_map(|f| std::fs::read_to_string(module.join(f)).ok());
        if depth > 0 && script.is_some_and(|s| APPLICATION.is_match(&s)) {
            apps.push(module.clone());
        }
        if depth < 4 {
            for entry in std::fs::read_dir(&module).into_iter().flatten().flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let skip =
                    name.starts_with('.') || matches!(&*name, "build" | "bin" | "src" | "node_modules" | "buildSrc");
                if entry.file_type().is_ok_and(|t| t.is_dir()) && !skip {
                    pending.push((entry.path(), depth + 1));
                }
            }
        }
    }
    match apps.as_slice() {
        [only] => Some(only.clone()),
        _ => None,
    }
}

/// The module of a build tool run, relative to the project root: its working directory.
pub fn run_module(root: &Path, config: &RunConfig) -> String {
    let cwd = config.cwd.as_ref().map(|c| ide_core::host_path::join(root, &c.0)).unwrap_or_else(|| root.to_owned());
    cwd.strip_prefix(root)
        .map(|m| m.to_string_lossy().into_owned())
        .unwrap_or_else(|_| cwd.to_string_lossy().into_owned())
}

/// The attach request for the JVM a Maven or Gradle run started with a JDWP agent listening on `port`
/// (`javaAttachConfig`); `config` is that run.
pub async fn attach_launch(
    host: &Host,
    window: &str,
    root: &Path,
    config: &RunConfig,
    port: u16,
    kotlin_breakpoint: bool,
) -> IdeResult<(LaunchConfig, String)> {
    let module = run_module(root, config);
    let dir = root.join(&module);
    let attach = |adapter: &str, extra: Value| LaunchConfig {
        name: config.name.clone(),
        adapter: adapter.to_owned(),
        request: "attach".into(),
        program: None,
        args: vec![],
        cwd: Some(dir.clone().into()),
        env: Default::default(),
        extra_json: Some(extra.to_string()),
    };
    let listening = json!({"projectRoot": dir, "hostName": "127.0.0.1", "port": port, "timeout": 30_000});
    match debugger_for(host, window, &dir, false, kotlin_breakpoint).await {
        Debugger::Kotlin => {
            let mut listening = listening;
            if config.kind == "android" {
                let modules = ops::build::android_modules(host, window).await.unwrap_or_default();
                let app = config.extras.params.get("module").map_or("", String::as_str);
                let roots = android_source_roots(&modules, app);
                if !roots.is_empty() {
                    listening["sourceRoots"] = json!(roots);
                }
            }
            return Ok((attach(KOTLIN_ADAPTER, listening), module));
        }
        Debugger::KotlinLsp(port) => return Ok((into_kotlin_lsp(attach(KOTLIN_ADAPTER, listening), port), module)),
        Debugger::Java => {}
    }
    // Integration tests can substitute a local DAP server for jdtls without changing the attach request.
    #[cfg(feature = "test-support")]
    let recorded = config.extras.params.get("testJavaDebugServer").and_then(|s| s.parse::<u16>().ok());
    #[cfg(not(feature = "test-support"))]
    let recorded: Option<u16> = None;
    let server = match recorded {
        Some(server) => server,
        None => {
            if ops::java::java_debug_adapter(host, window, PathBuf::from(&module)).await? == JAVA_ANALYZER {
                return Ok((attach(JAVA_ANALYZER, listening), module));
            }
            ops::java::java_debug_server(host, window, PathBuf::from(&module)).await?
        }
    };
    let mut extra = json!({"debugServer": server, "hostName": "127.0.0.1", "port": port, "timeout": 30_000});
    if let Some(project) = attach_project_dir(&dir, config) {
        extra["projectName"] = json!(imported_name(host, window, &project, None).await);
    }
    Ok((attach(JAVA_ADAPTER, extra), module))
}

/// The source folders of the app module `app` and the project's libraries, in their selected variants: the other
/// flavors' copies of a class stay out. Empty when Gradle never reported `app`.
fn android_source_roots(modules: &[ide_build::android::AndroidModule], app: &str) -> Vec<String> {
    let Some(app) = modules.iter().find(|m| m.path == app) else { return Vec::new() };
    let libraries = modules.iter().filter(|m| m.path != app.path && m.kind != "application");
    std::iter::once(app).chain(libraries).flat_map(|m| m.source_roots.iter().cloned()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_android_app_is_debugged_with_its_variants_sources_and_those_of_the_libraries() {
        let module = |path: &str, kind: &str, roots: &[&str]| -> ide_build::android::AndroidModule {
            serde_json::from_value(json!({
                "path": path, "dir": "", "kind": kind, "selected": "debug", "variants": [], "sourceRoots": roots,
            }))
            .unwrap()
        };
        let modules = [
            module(":core", "library", &["/p/core/src/main/kotlin"]),
            module(":app", "application", &["/p/app/src/main/kotlin", "/p/app/src/free/kotlin"]),
            module(":other", "application", &["/p/other/src/main/kotlin"]),
        ];
        assert_eq!(
            android_source_roots(&modules, ":app"),
            ["/p/app/src/main/kotlin", "/p/app/src/free/kotlin", "/p/core/src/main/kotlin"]
        );
        assert!(android_source_roots(&modules, ":gone").is_empty());
    }

    #[test]
    fn the_stepping_settings_become_java_debug_step_filters() {
        let mut stepping = ide_core::settings::SteppingSettings {
            skip_classes: vec!["com.acme.*".into(), " ".into()],
            skip_constructors: true,
            ..Default::default()
        };
        let java = || ide_dap::LaunchConfig {
            name: String::new(),
            adapter: JAVA_ADAPTER.into(),
            request: "launch".into(),
            program: None,
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            extra_json: None,
        };
        let mut launch = java();
        crate::python::apply_debugger_settings(
            &mut launch,
            &ide_core::settings::DebuggerSettings { stepping: stepping.clone(), ..Default::default() },
        );
        let extra: serde_json::Value = serde_json::from_str(launch.extra_json.as_deref().unwrap()).unwrap();
        assert_eq!(extra["stepFilters"]["skipClasses"], serde_json::json!(["com.acme.*"]));
        assert_eq!(extra["stepFilters"]["skipConstructors"], true);

        stepping.skip_classes_enabled = false;
        let mut launch = java();
        apply_step_filters(&mut launch, &stepping);
        let extra: serde_json::Value = serde_json::from_str(launch.extra_json.as_deref().unwrap()).unwrap();
        assert_eq!(extra["stepFilters"]["skipClasses"], serde_json::json!([]), "the class filter is off");
    }
    use core::prelude::v1::test;

    fn config(kind: &str, args: &[&str]) -> RunConfig {
        let mut c: RunConfig = serde_json::from_value(
            json!({"id": "a", "name": "A", "kind": kind, "command": "java", "args": [], "env": {}, "detected": false, "isTest": false, "debugAdapter": null}),
        )
        .unwrap();
        c.args = args.iter().map(|s| s.to_string()).collect();
        c
    }

    fn extra(l: &LaunchConfig) -> Value {
        serde_json::from_str(l.extra_json.as_deref().unwrap()).unwrap()
    }

    fn facts<'a>(c: &'a RunConfig, p: &'a JavaArgs, exec: &'a str) -> Facts<'a> {
        Facts {
            config: c,
            parsed: p,
            root: "/p",
            module: "app",
            class_paths: vec!["/p/app/build/classes".into()],
            module_paths: vec![],
            output_dirs: vec![],
            java_exec: exec,
            shorten: None,
        }
    }

    #[test]
    fn java_debug_gets_its_server_main_class_and_joined_arguments() {
        let c = config("spring-boot", &["-Dx=a b", "-cp", "${classpath}", "app.Main", "one two", ""]);
        let p = javarun::parse_java_args(&c.args);
        let l = java_launch_config(&facts(&c, &p, "java"), 4711, Some("app".into()));
        assert_eq!(l.adapter, "java-debug");
        assert_eq!(l.cwd.as_ref().unwrap().0.to_str().unwrap(), "/p");
        assert_eq!(
            extra(&l),
            json!({
                "debugServer": 4711, "mainClass": "app.Main", "classPaths": ["/p/app/build/classes"], "modulePaths": [],
                "projectName": "app",
                "vmArgs": "-Dspring.output.ansi.enabled=always \"-Dx=a b\"",
                "args": "\"one two\" \"\"", "shortenCommandLine": "none", "console": "internalConsole", "stopOnEntry": false,
            })
        );
        let l = java_launch_config(&facts(&c, &p, "/jdk/bin/java"), 1, None);
        assert_eq!(extra(&l)["javaExec"], "/jdk/bin/java");
        assert!(extra(&l).get("projectName").is_none());
        let built = Facts { output_dirs: vec!["/p/app/target/classes".into()], ..facts(&c, &p, "java") };
        assert_eq!(extra(&java_launch_config(&built, 1, None))["outputDirs"], json!(["/p/app/target/classes"]));
    }

    #[test]
    fn the_configurations_shortening_wins_over_the_automatic_one() {
        let mut c = config("application", &["-cp", "${classpath}", "app.Main"]);
        let p = javarun::parse_java_args(&c.args);
        let of = |c: &RunConfig| {
            let facts = Facts { shorten: Some("argfile"), ..facts(c, &p, "java") };
            extra(&java_launch_config(&facts, 1, None))["shortenCommandLine"].clone()
        };
        assert_eq!(of(&c), "argfile");
        c.extras.params.insert("shortenCommandLine".into(), "jarmanifest".into());
        assert_eq!(of(&c), "jarmanifest");
    }

    #[test]
    fn the_module_of_a_run_is_its_folder_below_the_root() {
        let mut c = config("gradle", &["test"]);
        assert_eq!(run_module(Path::new("/p"), &c), "");
        c.cwd = Some(PathBuf::from("/p/app").into());
        assert_eq!(run_module(Path::new("/p"), &c), "app");
        c.cwd = Some(PathBuf::from("lib").into());
        assert_eq!(run_module(Path::new("/p"), &c), "lib");
    }

    #[test]
    fn kotlin_gets_its_own_extras() {
        let mut c = config("application", &["-ea", "app.MainKt", "x"]);
        c.extras.params.insert("enhancedClassRedefinition".into(), "true".into());
        let p = javarun::parse_java_args(&c.args);
        let l = kotlin_launch(&facts(&c, &p, "/jdk/bin/java"));
        assert_eq!(l.adapter, "kotlin-debug-adapter");
        assert_eq!(
            extra(&l),
            json!({
                "projectRoot": "/p/app", "mainClass": "app.MainKt", "classPaths": ["/p/app/build/classes"], "modulePaths": [],
                "javaExec": "/jdk/bin/java", "vmArguments": ["-ea"], "programArgs": ["x"], "enhancedClassRedefinition": true,
            })
        );
    }

    #[test]
    fn the_project_is_named_as_jdtls_names_it() {
        let dir = std::env::temp_dir().join(format!("javadebug-{}", std::process::id()));
        let module = dir.join("shop-api");
        std::fs::create_dir_all(&module).unwrap();
        assert_eq!(java_project_name(&module), "shop-api");
        std::fs::write(
            module.join("pom.xml"),
            "<project><parent><artifactId>shop</artifactId></parent><artifactId>api</artifactId></project>",
        )
        .unwrap();
        assert_eq!(java_project_name(&module), "api");
        std::fs::write(module.join(".project"), "<projectDescription><name>eclipse-name</name></projectDescription>")
            .unwrap();
        assert_eq!(java_project_name(&module), "eclipse-name");
        std::fs::create_dir_all(module.join("src/main/java")).unwrap();
        assert!(!has_kotlin_sources(&module));
        std::fs::write(module.join("src/main/java/A.kt"), "").unwrap();
        assert!(has_kotlin_sources(&module));
        let top = dir.join("gshop");
        std::fs::create_dir_all(top.join("app/src/main/kotlin")).unwrap();
        std::fs::write(top.join("app/src/main/kotlin/Main.kt"), "").unwrap();
        assert!(!has_kotlin_sources(&top), "a plain folder without src");
        std::fs::write(top.join("settings.gradle.kts"), "").unwrap();
        assert!(has_kotlin_sources(&top), "the modules of a Gradle build count");
        let deep = top.join("a/b/c/d/e/f/g/h");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("D.java"), "").unwrap();
        assert!(has_sources(&top, "java"), "no depth limit below the build top");
        std::fs::remove_dir_all(top.join("a")).unwrap();
        std::fs::create_dir_all(top.join("buildSrc/src")).unwrap();
        std::fs::write(top.join("buildSrc/src/B.java"), "").unwrap();
        std::fs::create_dir_all(top.join("other")).unwrap();
        std::fs::write(top.join("other/settings.gradle"), "").unwrap();
        std::fs::write(top.join("other/O.java"), "").unwrap();
        assert!(!has_sources(&top, "java"), "buildSrc and builds of their own are not this build's");
        assert!(has_kotlin_breakpoint(&std::collections::BTreeMap::from([(PathBuf::from("/p/Main.kt"), ())])));
        assert!(!has_kotlin_breakpoint(&std::collections::BTreeMap::from([(PathBuf::from("/p/A.java"), ())])));
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn the_top_of_a_gradle_build_names_its_one_application_module() {
        let dir = std::env::temp_dir().join(format!("javadebug-top-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let c = config("gradle", &["run"]);
        assert_eq!(attach_project_dir(&dir, &c), Some(dir.clone()));
        std::fs::write(dir.join("settings.gradle.kts"), "").unwrap();
        assert_eq!(attach_project_dir(&dir, &c), None);
        std::fs::create_dir_all(dir.join("lib")).unwrap();
        std::fs::write(dir.join("lib/build.gradle.kts"), "plugins {\n    `java-library`\n}\n").unwrap();
        std::fs::create_dir_all(dir.join("app")).unwrap();
        std::fs::write(
            dir.join("app/build.gradle.kts"),
            "plugins {\n    id(\"kotlin-conventions\")\n    application\n}\n",
        )
        .unwrap();
        assert_eq!(attach_project_dir(&dir, &c), Some(dir.join("app")));
        std::fs::create_dir_all(dir.join("tool")).unwrap();
        std::fs::write(dir.join("tool/build.gradle"), "apply plugin: 'application'\n").unwrap();
        assert_eq!(attach_project_dir(&dir, &c), None, "two applications: no guess");
        assert!(attach_project_dir(&dir, &config("maven", &["test"])).is_some());
        let mut android = config("android", &[]);
        android.extras.params.insert("module".into(), ":feature:demo".into());
        assert_eq!(attach_project_dir(&dir, &android), Some(dir.join("feature/demo")), "an Android run's own module");
        std::fs::remove_dir_all(dir).ok();
    }
}
