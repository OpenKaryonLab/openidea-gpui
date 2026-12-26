//! The output of applications run through a real Gradle. Needs `JAVA_HOME` and Gradle (`OPENIDEA_TEST_GRADLE`, else
//! `gradle` on the search path); skipped without them.
use std::path::{Path, PathBuf};
use std::process::Command;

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

/// The output of an application run by a Gradle whose JVM has a legacy default charset (#12426).
/// GB18030 stands in for the GBK of a Chinese Windows: other JDKs start with it too.
#[test]
fn utf8_output_survives_a_gradle_jvm_in_a_legacy_charset() {
    let Some(gradle) = gradle() else {
        eprintln!("skipped: needs JAVA_HOME and gradle (OPENIDEA_TEST_GRADLE)");
        return;
    };
    const LINES: [&str; 5] = ["测试乱码，不传参版！", "测试乱码，拼接版！你好", "输入：你好", "🎉 好", "plain"];
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let main = format!(
        "package a;\npublic class Main {{\n    public static void main(String[] args) throws Exception {{\n        \
         java.io.PrintStream out = new java.io.PrintStream(args.length > 0 ? System.err : System.out, true, \"UTF-8\");\n        \
         for (String line : new String[] {{ {} }}) {{\n            \
             out.print(line.substring(0, 2)); out.flush(); Thread.sleep(50); out.println(line.substring(2));\n        }}\n    }}\n}}\n",
        LINES.map(|l| format!("{l:?}")).join(", ")
    );
    write(
        &base,
        &[
            ("encoding.init.gradle", ide_core::output_encoding::GRADLE_FILE_ENCODING_SCRIPT),
            (
                "app/gradle.properties",
                "org.gradle.daemon=false\norg.gradle.jvmargs=-Dfile.encoding=GB18030\n\
                 org.gradle.configuration-cache=true\n",
            ),
            ("app/settings.gradle", "rootProject.name = 'app'\n"),
            (
                "app/build.gradle",
                "plugins { id 'java' }\ncompileJava { options.encoding = 'UTF-8' }\n\
                 tasks.withType(JavaExec).configureEach { mainClass = 'a.Main'; classpath = sourceSets.main.runtimeClasspath }\n\
                 tasks.register('out', JavaExec)\ntasks.register('err', JavaExec) { args 'err' }\n",
            ),
            ("app/src/main/java/a/Main.java", &main),
        ],
    );
    for task in ["out", "err", "err"] {
        let out = Command::new(&gradle)
            .args(["--console=plain", "--init-script"])
            .arg(base.join("encoding.init.gradle"))
            .arg(task)
            .env("GRADLE_OPTS", "-Dfile.encoding=GB18030")
            .current_dir(base.join("app"))
            .output()
            .unwrap();
        let bytes = if task == "out" { &out.stdout } else { &out.stderr };
        // As the Run console does: line by line, the legacy charset where a line isn't UTF-8.
        let text: Vec<String> = bytes
            .split(|b| *b == b'\n')
            .map(|l| match std::str::from_utf8(l) {
                Ok(l) => l.trim_end().to_owned(),
                Err(_) => encoding_rs::GB18030.decode(l).0.trim_end().to_owned(),
            })
            .collect();
        assert!(out.status.success(), "{text:?}\n{}", String::from_utf8_lossy(&out.stderr));
        for line in LINES {
            assert!(text.iter().any(|l| l == line), "no `{line}` from `{task}`: {text:?}");
        }
    }
}
