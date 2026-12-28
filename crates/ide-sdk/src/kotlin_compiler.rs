//! Settings › Build › Compiler › Kotlin Compiler and the Gradle page's Offline and Parallel, as the
//! arguments every Gradle run of the project gets. The compiler options reach the Kotlin compile
//! tasks through an init script that sets their `compilerOptions` (`kotlinOptions` before Kotlin 1.8),
//! so they win over the build script's own values without editing it.

use ide_core::settings::{KotlinSettings, Settings};
use std::path::{Path, PathBuf};

/// `2.0`, `1.9`: what `-language-version` and `-api-version` take.
fn valid_kotlin_version(v: &str) -> bool {
    let mut parts = v.split('.');
    let ok =
        |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && p.len() <= 2 && p.bytes().all(|b| b.is_ascii_digit()));
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

/// `1.8`, `9` … `25`: what `-jvm-target` takes.
fn valid_jvm_target(v: &str) -> bool {
    v == "1.8"
        || (v.len() <= 2
            && !v.is_empty()
            && v.bytes().all(|b| b.is_ascii_digit())
            && v.parse::<u32>().is_ok_and(|n| n >= 9))
}

/// The values the init script applies: the valid ones, trimmed; an invalid value is left to the build.
pub fn effective(k: &KotlinSettings) -> KotlinSettings {
    let pick = |v: &str, valid: fn(&str) -> bool| {
        let v = v.trim();
        if valid(v) { v.to_owned() } else { String::new() }
    };
    KotlinSettings {
        language_version: pick(&k.language_version, valid_kotlin_version),
        api_version: pick(&k.api_version, valid_kotlin_version),
        jvm_target: pick(&k.jvm_target, valid_jvm_target),
        warnings_as_errors: k.warnings_as_errors,
    }
}

/// The Groovy init script that applies `k`; `None` when it leaves everything to the build.
pub fn init_script(k: &KotlinSettings) -> Option<String> {
    let k = effective(k);
    if k.is_default() {
        return None;
    }
    // The values are digits and dots only (`effective`), safe inside a Groovy string.
    Some(format!(
        r#"// Written by KaryoForge from Settings › Build › Compiler › Kotlin Compiler.
def openideaKotlin = [languageVersion: '{language}', apiVersion: '{api}', jvmTarget: '{jvm}', warningsAsErrors: {werror}]
allprojects {{
    tasks.configureEach {{ task ->
        if (!task.class.name.startsWith('org.jetbrains.kotlin.gradle.tasks.')) return
        try {{
            if (task.hasProperty('compilerOptions')) {{
                def options = task.compilerOptions
                def loader = task.class.classLoader
                def version = {{ v -> Enum.valueOf(loader.loadClass('org.jetbrains.kotlin.gradle.dsl.KotlinVersion'), 'KOTLIN_' + v.replace('.', '_')) }}
                if (openideaKotlin.languageVersion) options.languageVersion.set(version(openideaKotlin.languageVersion))
                if (openideaKotlin.apiVersion) options.apiVersion.set(version(openideaKotlin.apiVersion))
                if (openideaKotlin.jvmTarget && options.hasProperty('jvmTarget')) {{
                    def target = loader.loadClass('org.jetbrains.kotlin.gradle.dsl.JvmTarget')
                    options.jvmTarget.set(Enum.valueOf(target, 'JVM_' + openideaKotlin.jvmTarget.replace('.', '_')))
                }}
                if (openideaKotlin.warningsAsErrors) options.allWarningsAsErrors.set(true)
            }} else if (task.hasProperty('kotlinOptions')) {{
                def options = task.kotlinOptions
                if (openideaKotlin.languageVersion) options.languageVersion = openideaKotlin.languageVersion
                if (openideaKotlin.apiVersion) options.apiVersion = openideaKotlin.apiVersion
                if (openideaKotlin.jvmTarget && options.hasProperty('jvmTarget')) options.jvmTarget = openideaKotlin.jvmTarget
                if (openideaKotlin.warningsAsErrors) options.allWarningsAsErrors = true
            }}
        }} catch (Exception e) {{
            task.logger.warn("KaryoForge: Kotlin compiler settings not applied to ${{task.path}}: ${{e.message}}")
        }}
    }}
}}
"#,
        language = k.language_version,
        api = k.api_version,
        jvm = k.jvm_target,
        werror = k.warnings_as_errors,
    ))
}

/// FNV-1a: a name that stays the same for the same script across runs and builds of the IDE.
fn fnv(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

/// Where the script for `text` lives: one file per content, in a folder of this user that no other user can write.
fn script_path(text: &str) -> std::io::Result<PathBuf> {
    Ok(ide_core::private_temp::dir("gradle")?.join(format!("kotlin-compiler-{:016x}.gradle", fnv(text))))
}

/// Writes the init script of `k` (once per content) and returns its path.
pub fn write_init_script(k: &KotlinSettings) -> Option<PathBuf> {
    let text = init_script(k)?;
    let written = script_path(&text).and_then(|path| {
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            std::fs::write(&path, &text)?;
        }
        Ok(path)
    });
    written.inspect_err(|e| tracing::warn!("cannot write the Kotlin compiler init script: {e}")).ok()
}

/// The arguments every Gradle run gets from the settings, as groups that are added or left out
/// together: `--offline`, `--parallel`, `--init-script <file>`.
pub fn gradle_arg_groups(_root: &Path, s: &Settings) -> Vec<Vec<String>> {
    let g = &s.languages.java.gradle;
    let mut out = Vec::new();
    if g.offline {
        out.push(vec!["--offline".to_owned()]);
    }
    if g.parallel {
        out.push(vec!["--parallel".to_owned()]);
    }
    if let Some(script) = write_init_script(&s.languages.kotlin) {
        out.push(vec!["--init-script".to_owned(), script.to_string_lossy().into_owned()]);
    }
    out
}

/// Adds the groups of [`gradle_arg_groups`] that `args` lacks, ahead of the tasks.
pub fn add_gradle_args(args: &mut Vec<String>, root: &Path, s: &Settings) {
    let mut at = 0;
    for group in gradle_arg_groups(root, s) {
        if args.windows(group.len()).any(|w| w == group.as_slice()) {
            continue;
        }
        // `--offline` / `--parallel` typed by hand already count.
        if group.len() == 1 && args.contains(&group[0]) {
            continue;
        }
        let n = group.len();
        args.splice(at..at, group);
        at += n;
    }
}

/// `args` without the groups [`add_gradle_args`] adds, for saving a configuration.
pub fn remove_gradle_args(args: &mut Vec<String>, root: &Path, s: &Settings) {
    for group in gradle_arg_groups(root, s) {
        if let Some(at) = args.windows(group.len()).position(|w| w == group.as_slice()) {
            args.drain(at..at + group.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kotlin(language: &str, api: &str, jvm: &str, werror: bool) -> KotlinSettings {
        KotlinSettings {
            language_version: language.into(),
            api_version: api.into(),
            jvm_target: jvm.into(),
            warnings_as_errors: werror,
        }
    }

    #[test]
    fn nothing_set_needs_no_script() {
        assert!(init_script(&KotlinSettings::default()).is_none());
        assert!(init_script(&kotlin(" ", "x", "abc", false)).is_none(), "invalid values are left to the build");
    }

    #[test]
    fn only_valid_versions_reach_the_script() {
        let k = effective(&kotlin(" 2.0 ", "1.9", "1.8", true));
        assert_eq!((k.language_version.as_str(), k.api_version.as_str(), k.jvm_target.as_str()), ("2.0", "1.9", "1.8"));
        let k = effective(&kotlin("2", "2.0'); evil('", "8", false));
        assert_eq!((k.language_version.as_str(), k.api_version.as_str(), k.jvm_target.as_str()), ("", "", ""));
        assert_eq!(effective(&kotlin("", "", "21", false)).jvm_target, "21");
        let script = init_script(&kotlin("2.0", "", "17", true)).unwrap();
        assert!(script.contains("languageVersion: '2.0', apiVersion: '', jvmTarget: '17', warningsAsErrors: true"));
    }

    #[test]
    fn arguments_are_added_once_and_removed_for_saving() {
        let mut s = Settings::default();
        s.languages.java.gradle.parallel = true;
        s.languages.java.gradle.offline = true;
        s.languages.kotlin = kotlin("2.0", "", "", false);
        let root = Path::new("/p");
        let mut args = vec!["build".to_owned()];
        add_gradle_args(&mut args, root, &s);
        let script = write_init_script(&s.languages.kotlin).unwrap();
        assert!(script.is_file());
        assert_eq!(args, ["--offline", "--parallel", "--init-script", &script.to_string_lossy(), "build"]);
        let again = args.clone();
        add_gradle_args(&mut args, root, &s);
        assert_eq!(args, again, "applying twice changes nothing");
        remove_gradle_args(&mut args, root, &s);
        assert_eq!(args, ["build"]);

        let mut typed = vec!["build".to_owned(), "--offline".to_owned()];
        add_gradle_args(&mut typed, root, &s);
        assert_eq!(typed.iter().filter(|a| *a == "--offline").count(), 1);
    }

    /// The init script against a real Gradle build of `fixtures/kotlin-gradle`: needs Gradle and
    /// network access to Maven Central. `cargo test -p ide-sdk kotlin_compiler -- --ignored`.
    #[test]
    #[ignore]
    fn the_compiler_gets_the_settings() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-gradle");
        let dir = tempfile::tempdir().unwrap();
        for file in ["build.gradle.kts", "settings.gradle.kts"] {
            std::fs::copy(fixture.join(file), dir.path().join(file)).unwrap();
        }
        let source = dir.path().join("src/main/kotlin/demo");
        std::fs::create_dir_all(&source).unwrap();
        // A deprecated call: a warning, an error with warnings as errors.
        let app = "package demo\n\n@Deprecated(\"old\")\nfun old() = 1\n\nfun main() {\n    println(old())\n}\n";
        std::fs::write(source.join("App.kt"), app).unwrap();
        let gradle = |k: KotlinSettings| {
            let mut args = vec!["--console=plain".to_owned(), "-Dorg.gradle.jvmargs=-Xmx1536m".to_owned()];
            let mut s = Settings::default();
            s.languages.kotlin = k;
            add_gradle_args(&mut args, dir.path(), &s);
            args.extend(["compileKotlin".to_owned(), "--rerun-tasks".to_owned()]);
            let out = std::process::Command::new("gradle").args(&args).current_dir(dir.path()).output().unwrap();
            (
                out.status.success(),
                format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)),
            )
        };
        let (ok, log) = gradle(KotlinSettings::default());
        assert!(ok, "the plain build compiles: {log}");
        let (ok, log) = gradle(kotlin("", "", "", true));
        assert!(!ok && log.contains("deprecated"), "warnings as errors fails on the warning: {log}");
        let (ok, log) = gradle(kotlin("1.6", "", "", false));
        assert!(ok && log.contains("Language version 1.6"), "the language version reaches the compiler: {log}");
    }
}
