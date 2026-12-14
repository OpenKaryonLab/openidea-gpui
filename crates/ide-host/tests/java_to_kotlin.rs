//! Code › Convert Java File to Kotlin File through the host on a copy of `fixtures/kotlin-gradle`: `Shelf.java`
//! becomes `Shelf.kt`. With `OPENIDEA_TEST_GRADLE=1` the result is compiled and the fixture's tests (`ShelfTest`
//! among them) run by Gradle offline.

mod common;

use ide_host::{Host, ops};
use std::path::Path;
use std::sync::Arc;

const WINDOW: &str = "main";

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let name = e.file_name();
        if matches!(name.to_str(), Some("build" | ".gradle" | ".kotlin")) {
            continue;
        }
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to.join(&name));
        } else {
            std::fs::copy(e.path(), to.join(&name)).unwrap();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_java_file_of_the_gradle_fixture_becomes_kotlin_that_compiles() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-gradle");
    let root = base.join("kotlin-gradle");
    copy_dir(&fixture, &root);
    let host = Arc::new(Host::new(common::host_config(&base.join("app"))));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project(WINDOW, &root).unwrap();

    let java = root.join("src/main/java/com/example/library/Shelf.java");
    let kotlin = java.with_extension("kt");
    // Open, as the editor has it when the action runs.
    ops::doc::doc_open(&host, WINDOW, java.clone()).await.unwrap();
    let out = ops::syntax::syntax_java_file_to_kotlin(&host, WINDOW, java.clone()).await.unwrap();
    assert!(out.problems.is_empty(), "{:?}", out.problems);
    assert_eq!(AsRef::<Path>::as_ref(&out.target), kotlin.as_path());
    ops::lsp::apply_workspace_edit(&host, WINDOW, out.edit).await.unwrap();
    ops::doc::doc_save_all(&host, WINDOW).await.unwrap();
    assert!(!java.exists());
    let info = ops::doc::doc_open(&host, WINDOW, kotlin.clone()).await.unwrap();
    let text = ops::doc::doc_snapshot(&host, WINDOW, info.id).await.unwrap().text;
    // The editor's text has LF line endings, the file those of its platform (or of the Java file).
    let saved = std::fs::read_to_string(&kotlin).unwrap().replace("\r\n", "\n");
    assert_eq!(saved, text, "the converted text is saved");
    println!("{text}");
    for wanted in [
        "class Shelf(private val label: String) {",
        "private var note: String? = null",
        "fun find(prefix: String): String? {",
        "return if (titles.isEmpty()) 0.0 else titles.size.toDouble() / CAPACITY",
        "companion object {\n        const val CAPACITY: Int = 8",
    ] {
        assert!(text.contains(wanted), "{wanted}");
    }

    let again = ops::syntax::syntax_java_file_to_kotlin(&host, WINDOW, kotlin.clone()).await;
    assert!(again.is_err(), "only .java files are converted");

    if std::env::var_os("OPENIDEA_TEST_GRADLE").is_some() {
        let out = std::process::Command::new("gradle")
            .args(["--offline", "-q", "test", "-Dorg.gradle.jvmargs=-Xmx1536m"])
            .current_dir(&root)
            .output()
            .expect("gradle runs");
        println!("GRADLE {}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "the converted fixture compiles and its tests pass");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pasted_java_is_offered_as_kotlin() {
    let tmp = tempfile::tempdir().unwrap();
    let host = Host::new(common::host_config(tmp.path()));
    let java = "List<String> names = new ArrayList<>();\nfor (String n : all) {\n    if (n.length() > 3) names.add(n.toUpperCase());\n}\n";
    let out = ops::syntax::syntax_java_fragment_to_kotlin(&host, java.into()).await.unwrap().unwrap();
    assert_eq!(
        out.text,
        "val names: MutableList<String> = ArrayList()\nfor (n in all) {\n    if (n.length > 3) {\n        names.add(n.uppercase())\n    }\n}\n"
    );
    let kotlin = "val names = mutableListOf<String>()\nnames += \"a\"\n";
    assert!(ops::syntax::syntax_java_fragment_to_kotlin(&host, kotlin.into()).await.unwrap().is_none());
}
