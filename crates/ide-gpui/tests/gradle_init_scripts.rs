//! The init scripts of Gradle run, debug, test and profile launches on a real Gradle, with and without
//! Isolated Projects (#8261). Needs `JAVA_HOME` and Gradle (`OPENIDEA_TEST_GRADLE`, else
//! `gradle` on the search path); skipped without them, like ide-build's Gradle tests.
use std::path::{Path, PathBuf};
use std::process::Command;

const MAIN: &str = r#"package a;
public class Main {
    public static void main(String[] args) {
        String own = "";
        for (String a : java.lang.management.ManagementFactory.getRuntimeMXBean().getInputArguments())
            if (a.startsWith("-Dopenidea.") || a.startsWith("-agentlib:jdwp")) own += " " + a.replaceAll("=transport.*", "");
        System.out.println("APP " + String.join(",", args) + " enc=" + System.getProperty("file.encoding") + " vm=" + System.getProperty("openidea.vm") + own);
    }
}
"#;

const TEST: &str = r#"package l;
class LTest {
    @org.junit.jupiter.api.Test
    void ok() {
        System.out.println("TEST vm=" + System.getProperty("openidea.vm") + " late=" + System.getProperty("openidea.late") + " profile=" + System.getProperty("openidea.profile"));
    }
}
"#;

const JUNIT: &str = "org.junit.jupiter:junit-jupiter:5.11.0";

fn gradle() -> Option<PathBuf> {
    std::env::var_os("JAVA_HOME")?;
    std::env::var_os("OPENIDEA_TEST_GRADLE")
        .map(PathBuf::from)
        .or_else(|| ide_core::process::find_executable("gradle", &ide_core::tool_path::search_path()))
}

fn write(root: &Path, files: &[(&str, &str)]) {
    for (rel, text) in files {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

/// Runs `tasks` with every init script; the output, or the failure with it.
fn run(gradle: &Path, root: &Path, tasks: &[&str]) -> Result<String, String> {
    let scripts = root.parent().unwrap().join("scripts");
    let mut args = vec!["--console=plain".to_owned()];
    for name in ["jvm", "encoding", "debug", "profile"] {
        args.extend(["--init-script".to_owned(), scripts.join(format!("{name}.init.gradle")).display().to_string()]);
    }
    args.push("--info".to_owned());
    args.extend(tasks.iter().map(|t| t.to_string()));
    let out = Command::new(gradle).args(&args).current_dir(root).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() { Ok(text) } else { Err(text) }
}

/// The test JVM got the VM options, the profiler's among them, and the debug agent.
fn assert_test_jvm(out: &str, late: &str) {
    assert!(out.contains(&format!("TEST vm=1 late={late} profile=1")), "{out}");
    assert!(out.lines().filter(|l| l.contains("Listening for transport dt_socket")).count() >= 3, "{out}");
}

fn app_line<'a>(out: &'a str, arg: &str) -> &'a str {
    let prefix = format!("APP {arg} ");
    out.lines().find(|l| l.starts_with(&prefix)).unwrap_or_else(|| panic!("no `{prefix}` line:\n{out}"))
}

/// Asserts the `line` of a program: how it starts and, in any order, its JVM options.
fn assert_app(line: &str, head: &str, options: [&str; 3]) {
    let rest = line.strip_prefix(head).unwrap_or_else(|| panic!("{line}"));
    let mut found: Vec<_> = rest.split_whitespace().collect();
    let mut expected = options.to_vec();
    found.sort_unstable();
    expected.sort_unstable();
    assert_eq!(found, expected, "{line}");
}

/// Gradle's version, as (major, minor).
fn version(gradle: &Path) -> (u32, u32) {
    let out = Command::new(gradle).arg("--version").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let v = text.lines().find_map(|l| l.strip_prefix("Gradle ")).expect("a `Gradle x.y` line");
    let mut parts = v.trim().split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap(), parts.next().unwrap_or(0))
}

#[test]
fn run_debug_and_test_scripts_configure_each_project() {
    let Some(gradle) = gradle() else {
        eprintln!("skipped: needs JAVA_HOME and gradle (OPENIDEA_TEST_GRADLE)");
        return;
    };
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let jvm = ide_run::gradle_jvm::init_script(&["-Dopenidea.vm=1".to_owned()]);
    // The JVMs do not wait here: no debugger attaches.
    let debug = ide_gpui::jvmagent::gradle_script().replace("suspend=y", "suspend=n");
    write(
        &base,
        &[
            ("scripts/jvm.init.gradle", &jvm),
            ("scripts/encoding.init.gradle", ide_core::output_encoding::GRADLE_FILE_ENCODING_SCRIPT),
            ("scripts/debug.init.gradle", &debug),
            ("scripts/profile.init.gradle", &ide_gpui::profiler::gradle_script(&["-Dopenidea.profile=1".to_owned()])),
        ],
    );

    // Without Isolated Projects, in the Groovy DSL: the build's own setting still wins over the
    // scripts' UTF-8 default, also when the root configures its subprojects.
    let plain = base.join("plain");
    write(
        &plain,
        &[
            ("gradle.properties", "org.gradle.daemon=false\n"),
            ("settings.gradle", "rootProject.name = 'plain'\ninclude 'app', 'lib'\n"),
            (
                "build.gradle",
                "subprojects { tasks.withType(JavaExec).configureEach { defaultCharacterEncoding = 'ISO-8859-1' } }\n",
            ),
            (
                "app/build.gradle",
                "plugins { id 'application' }\napplication { mainClass = 'a.Main' }\ntasks.named('run') { args 'run' }\n\
                 tasks.register('bootRun', JavaExec) { mainClass = 'a.Main'; classpath = sourceSets.main.runtimeClasspath; args 'boot' }\n",
            ),
            ("app/src/main/java/a/Main.java", MAIN),
            (
                "lib/build.gradle",
                &format!(
                    "plugins {{ id 'java' }}\nrepositories {{ mavenCentral() }}\n\
                     dependencies {{ testImplementation '{JUNIT}'; testRuntimeOnly 'org.junit.platform:junit-platform-launcher' }}\n\
                     test {{ useJUnitPlatform() }}\n"
                ),
            ),
            ("lib/src/test/java/l/LTest.java", TEST),
        ],
    );
    let out = run(&gradle, &plain, &[":app:run", ":app:bootRun", ":lib:test"]).unwrap();
    assert_app(
        app_line(&out, "run"),
        "APP run enc=ISO-8859-1 vm=1 ",
        ["-Dopenidea.vm=1", "-agentlib:jdwp", "-Dopenidea.profile=1"],
    );
    assert_app(
        app_line(&out, "boot"),
        "APP boot enc=ISO-8859-1 vm=1 ",
        ["-Dopenidea.vm=1", "-agentlib:jdwp", "-Dopenidea.profile=1"],
    );
    assert_test_jvm(&out, "null");

    // With Isolated Projects, in the Kotlin DSL, on a configuration cache miss and then a hit.
    let isolated = base.join("isolated");
    write(
        &isolated,
        &[
            (
                "gradle.properties",
                "org.gradle.daemon=false\norg.gradle.configuration-cache=true\n\
                 org.gradle.isolated-projects=true\norg.gradle.unsafe.isolated-projects=true\n",
            ),
            ("settings.gradle.kts", "rootProject.name = \"isolated\"\ninclude(\"app\", \"lib\")\n"),
            ("build.gradle.kts", ""),
            (
                "app/build.gradle.kts",
                "plugins { application }\napplication { mainClass.set(\"a.Main\") }\n\
                 tasks.named<JavaExec>(\"run\") { args(\"run\"); defaultCharacterEncoding = \"ISO-8859-1\"; jvmArgs(\"-Dopenidea.vm=build\") }\n\
                 tasks.register<JavaExec>(\"bootRun\") { mainClass.set(\"a.Main\"); classpath = sourceSets[\"main\"].runtimeClasspath; args(\"boot\") }\n\
                 afterEvaluate { tasks.named<JavaExec>(\"bootRun\") { setJvmArgs(listOf(\"-Dopenidea.late=1\")) } }\n",
            ),
            ("app/src/main/java/a/Main.java", MAIN),
            (
                "lib/build.gradle.kts",
                &format!(
                    "plugins {{ java }}\nrepositories {{ mavenCentral() }}\n\
                     dependencies {{ testImplementation(\"{JUNIT}\"); testRuntimeOnly(\"org.junit.platform:junit-platform-launcher\") }}\n\
                     tasks.test {{ useJUnitPlatform() }}\n\
                     afterEvaluate {{ tasks.named<Test>(\"test\") {{ systemProperty(\"openidea.late\", \"1\") }} }}\n"
                ),
            ),
            ("lib/src/test/java/l/LTest.java", TEST),
        ],
    );
    let tasks = [":app:run", ":app:bootRun", ":lib:test"];
    if version(&gradle) < (8, 8) {
        // Before Gradle 8.8 the scripts keep reading every project, as the build above checked.
        return;
    }
    for pass in ["miss", "hit"] {
        let out = run(&gradle, &isolated, &tasks).unwrap_or_else(|e| panic!("cache {pass}:\n{e}"));
        assert_eq!(out.contains("Reusing configuration cache."), pass == "hit", "{out}");
        // The build's own charset and VM option win over the scripts' values.
        let run = app_line(&out, "run");
        assert!(run.starts_with("APP run enc=ISO-8859-1 vm=build "), "{run}");
        // The agents come after the build's own `afterEvaluate`, which replaced the JVM arguments.
        assert_app(
            app_line(&out, "boot"),
            "APP boot enc=UTF-8 vm=null ",
            ["-Dopenidea.late=1", "-agentlib:jdwp", "-Dopenidea.profile=1"],
        );
        // Test tasks always run, also on a cache hit, with what the build's own `afterEvaluate` sets.
        assert_test_jvm(&out, "1");
    }
}
