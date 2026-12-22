//! `${classpath}` and `${testClasspath}` of a Java configuration, resolved before the launch
//! (web: `prepareJavaLaunch`, `platform/javaLaunch.ts`; the host's own copy is `mcp/run/configs.rs`).

use crate::runtypes::{CLASSPATH, TEST_CLASSPATH};
use ide_core::{IdeResult, RequestId};
use ide_host::Host;
use ide_host::ops::{self, Channel};
use ide_lsp::jdtls::{JavaBuildStatus, JavaLaunchInfo};
use ide_run::{BuildPolicy, RunConfig};
use std::path::{Path, PathBuf};

const KINDS: [&str; 2] = ["application", "spring-boot"];
pub const JUNIT_RUNNER_MAIN: &str = "ai.openidea.junit.Runner";
const WITH_VALUE: [&str; 13] = [
    "-cp",
    "-classpath",
    "--class-path",
    "-p",
    "--module-path",
    "--upgrade-module-path",
    "--add-modules",
    "--add-opens",
    "--add-exports",
    "--add-reads",
    "--patch-module",
    "--limit-modules",
    "--enable-native-access",
];

pub fn needs_resolve(config: &RunConfig) -> bool {
    KINDS.contains(&config.kind.as_str())
}

/// The main class of `java` arguments and which classpath they use (`Some(true)`: the test classpath).
pub fn main_class(args: &[String]) -> (Option<&str>, Option<bool>) {
    let (mut test, mut i) = (None, 0);
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-jar" {
            return (None, test);
        }
        if matches!(a, "-cp" | "-classpath" | "--class-path") {
            match args.get(i + 1).map(String::as_str) {
                Some(CLASSPATH) => test = Some(false),
                Some(TEST_CLASSPATH) => test = Some(true),
                _ => {}
            }
            i += 2;
        } else if WITH_VALUE.contains(&a) {
            i += 2;
        } else if a.starts_with(['-', '@']) {
            i += 1;
        } else {
            return (Some(a), test);
        }
    }
    (None, test)
}

/// The configuration with the placeholders, the module path and the launcher filled in (`resolveJavaCommand`).
pub fn resolved(config: &RunConfig, info: &JavaLaunchInfo) -> RunConfig {
    let cp = info.class_paths.join(&info.path_list_separator);
    let mut args = Vec::new();
    if config.kind == "spring-boot" && !config.args.iter().any(|a| a.starts_with("-Dspring.output.ansi.enabled=")) {
        args.push("-Dspring.output.ansi.enabled=always".to_owned());
    }
    if !info.module_paths.is_empty() && !config.args.iter().any(|a| a == "-p" || a == "--module-path") {
        args.extend(["--module-path".to_owned(), info.module_paths.join(&info.path_list_separator)]);
    }
    args.extend(config.args.iter().map(|a| if a == CLASSPATH || a == TEST_CLASSPATH { cp.clone() } else { a.clone() }));
    let command = match (&info.java_exec, config.command.as_str()) {
        (Some(exec), "java") => exec.clone(),
        _ => config.command.clone(),
    };
    RunConfig { command, args, ..config.clone() }
}

/// The module (relative to the project root) of a JVM source file (`jvmModuleDir` without a build model).
fn module_of(rel: &str) -> Option<String> {
    let rel = rel.replace('\\', "/");
    let parts: Vec<&str> = rel.split('/').collect();
    (0..parts.len().saturating_sub(3)).find_map(|i| {
        (parts[i] == "src" && matches!(parts[i + 2], "java" | "kotlin" | "scala" | "groovy"))
            .then(|| parts[..i].join("/"))
    })
}

/// The module of a configuration saved without one (`findJavaModule`): the one that declares the main class.
async fn find_module(host: &Host, window: &str, root: &Path, main: &str) -> IdeResult<Option<String>> {
    let outer = main.split('$').next().unwrap_or(main);
    let (pkg, simple) = outer.rsplit_once('.').unwrap_or(("", outer));
    let mut names = vec![format!("{simple}.java"), format!("{simple}.kt")];
    if let Some(stem) = simple.strip_suffix("Kt") {
        names.push(format!("{stem}.kt"));
    }
    let mut modules = std::collections::BTreeSet::new();
    for name in names {
        for path in ops::nav::find_files_named(host, window, name).await? {
            let path = PathBuf::from(path);
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let declared = text
                .lines()
                .map(str::trim)
                .find_map(|l| l.strip_prefix("package "))
                .map(|p| p.trim_end_matches(';').trim())
                .unwrap_or("");
            if declared == pkg {
                let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
                modules.insert(module_of(&rel).unwrap_or_default());
            }
        }
    }
    Ok((modules.len() == 1).then(|| modules.into_iter().next().unwrap_or_default()))
}

/// `java` arguments split into VM options, main class and program arguments (`parseJavaArgs`).
#[derive(Debug, Default, PartialEq)]
pub struct JavaArgs {
    pub vm_args: Vec<String>,
    pub main_class: Option<String>,
    pub program_args: Vec<String>,
    pub explicit_classpath: Option<String>,
}

pub fn parse_java_args(args: &[String]) -> JavaArgs {
    let mut out = JavaArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "-jar" {
            out.program_args = args.get(i + 2..).unwrap_or_default().to_vec();
            return out;
        }
        if matches!(a, "-cp" | "-classpath" | "--class-path") {
            let value = args.get(i + 1).cloned().unwrap_or_default();
            if value != CLASSPATH && value != TEST_CLASSPATH {
                out.explicit_classpath = Some(value);
            }
            i += 2;
        } else if WITH_VALUE.contains(&a) {
            out.vm_args.push(a.to_owned());
            out.vm_args.push(args.get(i + 1).cloned().unwrap_or_default());
            i += 2;
        } else if a.starts_with(['-', '@']) {
            // `@file`: an argument file the launcher expands among the VM options.
            out.vm_args.push(a.to_owned());
            i += 1;
        } else {
            out.main_class = Some(a.to_owned());
            out.program_args = args[i + 1..].to_vec();
            return out;
        }
    }
    out
}

/// What a resolved launch is made of: the configuration, the host's launch facts and the module.
pub struct Resolved {
    pub config: RunConfig,
    pub info: JavaLaunchInfo,
    pub module: String,
}

/// Builds the module and resolves the classpath: the configuration to start, or the reason it cannot start.
/// `debug` asks the host for the debug build of the module (`prepareJavaLaunch`).
pub async fn resolve(
    host: &Host,
    window: &str,
    root: &Path,
    config: RunConfig,
    debug: bool,
) -> IdeResult<Result<Resolved, String>> {
    let (main, test) = main_class(&config.args);
    let Some(main) = main.map(str::to_owned) else {
        return Ok(Err(format!(
            "No main class in '{}': expected java [options] -cp ${{classpath}} <main class> [args]",
            config.name
        )));
    };
    let module = match config.extras.module.clone() {
        Some(module) => module,
        None => match find_module(host, window, root, &main).await? {
            Some(module) => module,
            None => return Ok(Err(format!("Cannot determine the module for main class '{main}'"))),
        },
    };
    let policy = config.extras.build_policy.unwrap_or_default();
    let info = ops::java::java_resolve_launch(
        host,
        window,
        PathBuf::from(&module),
        test == Some(true),
        debug,
        policy,
        RequestId::next(),
        // As Spring Boot's own run does, a launch of its main class sees the `provided` dependencies.
        config.kind == "spring-boot" && test == Some(false),
        Channel::new(|_: ide_build::compile::BuildEvent| {}),
    )
    .await?;
    if matches!(info.build, Some(JavaBuildStatus::Failed | JavaBuildStatus::WithErrors))
        && policy != BuildPolicy::MakeAndContinueOnErrors
    {
        let mut why: Vec<String> = info
            .errors
            .iter()
            .map(|e| format!("{}:{}: {}", PathBuf::from(e.path.clone()).display(), e.line, e.message))
            .collect();
        why.push(if info.build == Some(JavaBuildStatus::Failed) {
            format!("Build failed; '{}' was not started.", config.name)
        } else {
            format!("Build has compile errors; '{}' was not started.", config.name)
        });
        return Ok(Err(why.join("\n")));
    }
    if test.is_some() && info.class_paths.is_empty() {
        return Ok(Err("The classpath is empty: is the module imported by the Java language server?".to_owned()));
    }
    let mut info = info;
    let junit = if main == JUNIT_RUNNER_MAIN {
        let junit =
            ops::java::java_junit_runner(host, window, PathBuf::from(&module), info.class_paths.clone()).await?;
        info.class_paths = junit.class_paths.clone();
        Some(junit)
    } else {
        None
    };
    let mut out = resolved(&config, &info);
    if let Some(junit) = junit {
        out.args = junit.vm_args.into_iter().chain(out.args).collect();
        out.env = junit.env.into_iter().chain(out.env).collect();
        if let Some(dir) = junit.working_directory {
            out.cwd = Some(PathBuf::from(dir).into());
        }
    }
    out.extras.module = Some(module.clone());
    Ok(Ok(Resolved { config: out, info, module }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn info() -> JavaLaunchInfo {
        serde_json::from_value(serde_json::json!({
            "build": null, "projectRoot": null, "classPaths": ["/m/target/classes", "/m/lib/a.jar"], "modulePaths": [],
            "pathListSeparator": ":", "javaHome": null, "javaExec": "/jdk/bin/java", "shortenCommandLine": null,
            "errors": [], "errorCount": 0, "hints": []
        }))
        .unwrap()
    }

    #[test]
    fn the_classpath_the_main_class_and_the_launcher_are_filled_in() {
        let mut config: RunConfig = serde_json::from_value(
            serde_json::json!({"id": "a", "name": "A", "kind": "application", "command": "java", "args": [], "env": {}, "detected": false, "isTest": false, "debugAdapter": null}),
        )
        .unwrap();
        config.args = ["-ea", "-cp", "${classpath}", "app.Main", "x"].map(String::from).to_vec();
        assert_eq!(main_class(&config.args), (Some("app.Main"), Some(false)));
        let out = resolved(&config, &info());
        assert_eq!(out.command, "/jdk/bin/java");
        assert_eq!(out.args, ["-ea", "-cp", "/m/target/classes:/m/lib/a.jar", "app.Main", "x"]);
        let test_args = ["-cp", "${testClasspath}", "T"].map(String::from);
        assert_eq!(main_class(&test_args), (Some("T"), Some(true)));
    }

    fn strings(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn java_args_split_into_vm_options_main_class_and_program_arguments() {
        let a = parse_java_args(&strings(&["-ea", "--add-opens", "a/b=c", "-cp", "x.jar", "app.Main", "-v", "y"]));
        assert_eq!(a.vm_args, ["-ea", "--add-opens", "a/b=c"]);
        assert_eq!((a.main_class.as_deref(), a.explicit_classpath.as_deref()), (Some("app.Main"), Some("x.jar")));
        assert_eq!(a.program_args, ["-v", "y"]);
        let file = strings(&["@app.vmoptions", "app.Main", "@users.txt"]);
        let a = parse_java_args(&file);
        assert_eq!((a.vm_args, a.program_args), (strings(&["@app.vmoptions"]), strings(&["@users.txt"])));
        assert_eq!(main_class(&file).0, Some("app.Main"));
        let placeholder = parse_java_args(&strings(&["-cp", "${classpath}", "M"]));
        assert_eq!((placeholder.explicit_classpath, placeholder.main_class.as_deref()), (None, Some("M")));
        assert_eq!(parse_java_args(&strings(&["-Xmx1g", "-jar", "a.jar", "p"])).main_class, None);
    }

    #[test]
    fn the_module_is_the_part_before_src() {
        assert_eq!(module_of("web/src/main/java/a/B.java").as_deref(), Some("web"));
        assert_eq!(module_of("src/main/kotlin/B.kt").as_deref(), Some(""));
        assert_eq!(module_of("docs/B.java"), None);
    }
}
