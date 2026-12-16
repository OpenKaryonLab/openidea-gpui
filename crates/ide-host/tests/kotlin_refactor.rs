//! Kotlin Change Signature, Extract Interface, Extract Superclass and Introduce Parameter through the host on a copy of
//! `fixtures/kotlin-gradle`, without a Kotlin language server: the calls are found by name after a confirmation.
//! With `OPENIDEA_TEST_GRADLE=1` the result is compiled and its tests run by Gradle offline (`gradle test`).

mod common;

use ide_core::{DocId, Pos, Range};
use ide_host::{Host, ops};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const WINDOW: &str = "main";
const LIBRARY: &str = "src/main/kotlin/com/example/library/Library.kt";
const APP: &str = "src/main/kotlin/com/example/library/App.kt";
const TEST: &str = "src/test/kotlin/com/example/library/LibraryTest.kt";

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

fn project(base: &Path) -> (Arc<Host>, PathBuf) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/kotlin-gradle");
    let root = base.join("kotlin-gradle");
    copy_dir(&fixture, &root);
    let host = Arc::new(Host::new(common::host_config(&base.join("app"))));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project(WINDOW, &root).unwrap();
    (host, root)
}

async fn text(host: &Host, root: &Path, file: &str) -> (DocId, String) {
    let info = ops::doc::doc_open(host, WINDOW, root.join(file)).await.unwrap();
    let text = ops::doc::doc_snapshot(host, WINDOW, info.id).await.unwrap().text;
    (DocId(info.id.0), text)
}

fn at(text: &str, line_has: &str, word: &str) -> Pos {
    let (line, content) = text.lines().enumerate().find(|(_, l)| l.contains(line_has)).unwrap();
    let col = content.find(word).unwrap();
    Pos::new(line as u32, content[..col].encode_utf16().count() as u32)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kotlin_refactorings_change_the_gradle_fixture_and_it_still_compiles() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (host, root) = project(&base);

    // Change Signature: `member` first, `today` renamed to `on`, a new `days` with a default value.
    let (doc, library) = text(&host, &root, LIBRARY).await;
    let pos = at(&library, "fun lend(", "lend");
    let mut info = ops::lsp::lsp_signature_info(&host, WINDOW, ide_core::RequestId::next(), doc, pos).await.unwrap();
    assert_eq!(info.method_name, "lend");
    assert_eq!(info.return_type, "LoanResult");
    assert_eq!(info.parameters[2].default_value, "LocalDate.now()");
    info.parameters.swap(0, 1);
    info.parameters[2].name = "on".into();
    info.parameters.push(ide_lsp::types::SignatureParameter {
        type_name: "Long".into(),
        name: "days".into(),
        default_value: "loanDays".into(),
        original_index: -1,
    });
    let first =
        ops::lsp::lsp_change_signature(&host, WINDOW, ide_core::RequestId::next(), doc, pos, info.clone(), false, None)
            .await
            .unwrap();
    assert!(first.edit.is_none() && first.confirmation.is_some(), "calls found by name are confirmed first");
    // `shelf.lend("dune")` in ShelfTest.kt is Shelf's own `lend`: it is left as it is.
    let others = first.problems.iter().any(|p| p.message.starts_with("2 calls named lend do not fit"));
    assert!(others, "{:?}", first.problems);
    let done = ops::lsp::lsp_change_signature(
        &host,
        WINDOW,
        ide_core::RequestId::next(),
        doc,
        pos,
        info,
        false,
        first.confirmation,
    )
    .await
    .unwrap();
    ops::lsp::apply_workspace_edit(&host, WINDOW, done.edit.expect("an edit")).await.unwrap();
    let (_, library) = text(&host, &root, LIBRARY).await;
    assert!(
        library.contains(
            "fun lend(member: String, isbn: String, on: LocalDate = LocalDate.now(), days: Long = loanDays): LoanResult"
        ),
        "{library}"
    );
    assert!(!library.contains("today.plusDays") && library.contains("on.plusDays(loanDays)"), "{library}");
    let (_, app) = text(&host, &root, APP).await;
    assert!(app.contains(r#"library.lend("alice", "978-1617293290", LocalDate.of(2024, 1, 1))"#), "{app}");
    let (_, test) = text(&host, &root, TEST).await;
    assert!(test.contains(r#"lib.lend("alice", "1", day)"#) && test.contains(r#"lib.lend("bob", "1", day)"#), "{test}");

    // Introduce Parameter: the message of an unknown ISBN becomes a parameter of `lend` with it as the default.
    let (doc, library) = text(&host, &root, LIBRARY).await;
    let start = at(&library, "unknown ISBN", "\"unknown");
    let end = Pos::new(start.line, start.col + "\"unknown ISBN $isbn\"".len() as u32);
    let range = Range { start, end };
    let found = ops::lsp::lsp_kotlin_introduce_info(&host, WINDOW, doc, range).await.unwrap();
    assert_eq!(found.expression, "\"unknown ISBN $isbn\"");
    assert_eq!(found.type_name.as_deref(), Some("String"));
    assert!(found.property_error.is_some(), "a property can't read `isbn`: {found:?}");
    let edit = ops::lsp::lsp_kotlin_introduce(&host, WINDOW, doc, range, false, "unknown".into(), "String".into())
        .await
        .unwrap();
    ops::lsp::apply_workspace_edit(&host, WINDOW, edit).await.unwrap();
    let (_, library) = text(&host, &root, LIBRARY).await;
    assert!(library.contains("days: Long = loanDays, unknown: String = \"unknown ISBN $isbn\")"), "{library}");
    assert!(library.contains("?: return LoanResult.Unavailable(unknown)"), "{library}");

    // Extract Interface: `search` and `size` move to `Catalog` next to `Library`.
    let (doc, library) = text(&host, &root, LIBRARY).await;
    let pos = at(&library, "class Library(", "Library");
    let info =
        ops::lsp::lsp_extract_interface_info(&host, WINDOW, ide_core::RequestId::next(), doc, pos).await.unwrap();
    assert_eq!(info.class_name, "Library");
    let chosen: Vec<String> = info
        .members
        .iter()
        .filter(|m| m.name.starts_with("fun search") || m.name.starts_with("val size"))
        .map(|m| m.handle_identifier.clone())
        .collect();
    assert_eq!(chosen.len(), 2, "{:?}", info.members);
    let package = info.packages[0].clone();
    let done = ops::lsp::lsp_extract_interface(
        &host,
        WINDOW,
        ide_core::RequestId::next(),
        doc,
        pos,
        chosen,
        "Catalog".into(),
        package,
        None,
    )
    .await
    .unwrap();
    assert!(done.problems.is_empty(), "{:?}", done.problems);
    ops::lsp::apply_workspace_edit(&host, WINDOW, done.edit.expect("an edit")).await.unwrap();
    let (_, library) = text(&host, &root, LIBRARY).await;
    assert!(library.contains("class Library(private val loanDays: Long = 14) : Catalog {"), "{library}");
    assert!(library.contains("override fun search(query: String): List<Book>"), "{library}");
    assert!(library.contains("override val size: Int get()"), "{library}");
    let (_, catalog) = text(&host, &root, "src/main/kotlin/com/example/library/Catalog.kt").await;
    println!("CATALOG\n{catalog}");
    assert!(catalog.starts_with("package com.example.library\n") && catalog.contains("interface Catalog"), "{catalog}");

    gradle_test(&host, &root).await;
}

/// With `OPENIDEA_TEST_GRADLE=1`: the edited fixture compiles and its tests pass.
async fn gradle_test(host: &Host, root: &Path) {
    if std::env::var_os("OPENIDEA_TEST_GRADLE").is_some() {
        ops::doc::doc_save_all(host, WINDOW).await.unwrap();
        let out = std::process::Command::new("gradle")
            .args(["--offline", "-q", "test", "-Dorg.gradle.jvmargs=-Xmx1536m"])
            .current_dir(root)
            .output()
            .expect("gradle runs");
        println!("GRADLE {}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(out.status.success(), "the refactored fixture compiles and its tests pass");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kotlin_extract_superclass_moves_the_members_and_the_gradle_fixture_still_compiles() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (host, root) = project(&base);

    // Everything but `lend` (it reads the constructor's `loanDays`) moves to `AbstractLibrary`.
    let (doc, library) = text(&host, &root, LIBRARY).await;
    let pos = at(&library, "class Library(", "Library");
    let info = ops::lsp::lsp_extract_superclass_info(&host, WINDOW, doc, pos).await.unwrap();
    assert_eq!(info.class_name, "Library");
    let names: Vec<&str> = info.members.iter().map(|m| m.name.as_str()).collect();
    assert!(names.iter().any(|n| n.starts_with("val books")), "private members can move: {names:?}");
    let chosen: Vec<String> = info
        .members
        .iter()
        .filter(|m| !m.name.starts_with("fun lend") && !m.name.starts_with("val loanDays"))
        .map(|m| m.handle_identifier.clone())
        .collect();
    assert_eq!(chosen.len(), 7, "{names:?}");
    let all: Vec<String> = info.members.iter().map(|m| m.handle_identifier.clone()).collect();
    let refused =
        ops::lsp::lsp_extract_superclass(&host, WINDOW, doc, pos, all, "AbstractLibrary".into()).await.unwrap();
    assert!(refused.edit.is_none() && !refused.problems.is_empty(), "loanDays can't move");
    let done =
        ops::lsp::lsp_extract_superclass(&host, WINDOW, doc, pos, chosen, "AbstractLibrary".into()).await.unwrap();
    assert!(done.problems.is_empty(), "{:?}", done.problems);
    ops::lsp::apply_workspace_edit(&host, WINDOW, done.edit.expect("an edit")).await.unwrap();
    let (_, library) = text(&host, &root, LIBRARY).await;
    println!("LIBRARY\n{library}");
    assert!(
        library.contains("class Library(private val loanDays: Long = 14) : AbstractLibrary() {\n    fun lend("),
        "{library}"
    );
    assert!(!library.contains("fun search") && !library.contains("val size"), "{library}");
    let (_, base_class) = text(&host, &root, "src/main/kotlin/com/example/library/AbstractLibrary.kt").await;
    println!("ABSTRACT LIBRARY\n{base_class}");
    assert!(
        base_class
            .starts_with("package com.example.library\n\nimport java.time.LocalDate\n\nopen class AbstractLibrary {"),
        "{base_class}"
    );
    assert!(
        base_class.contains("    protected val books = linkedMapOf<String, Book>()"),
        "lend reads it: {base_class}"
    );
    assert!(base_class.contains("    // TODO: fines for overdue loans\n    fun overdue("), "{base_class}");

    gradle_test(&host, &root).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fill_arguments_needs_the_language_server_to_resolve_the_callee() {
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    let (host, root) = project(&base);
    let (doc, app) = text(&host, &root, APP).await;
    let pos = at(&app, "library.add(Book(", "Book");
    let err = ops::lsp::lsp_kotlin_fill_arguments(&host, WINDOW, doc, pos, false).await.unwrap_err();
    assert_eq!(err.message, "The Kotlin language server did not resolve 'Book'.");
    let err = ops::lsp::lsp_kotlin_fill_arguments(&host, WINDOW, doc, Pos::new(0, 0), false).await.unwrap_err();
    assert!(err.message.contains("caret"), "{}", err.message);
}
