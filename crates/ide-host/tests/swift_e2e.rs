//! Swift Package Manager projects with the real toolchain (`swift` on `PATH`); skipped without it.

mod common;

use ide_build::compile::{BuildEvent, BuildKind, BuildSystem};
use ide_core::RequestId;
use ide_core::Severity;
use ide_host::{Host, ops};
use std::fs;
use std::path::{Path, PathBuf};

fn has_swift() -> bool {
    ide_core::process::find_executable("swift", &ide_core::tool_path::search_path()).is_some()
}

/// What `swift --version` prints for the `swift` the tests find.
fn swift_version() -> String {
    let swift = ide_core::process::find_executable("swift", &ide_core::tool_path::search_path()).unwrap();
    let out = std::process::Command::new(swift).arg("--version").output().unwrap();
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)).trim().to_owned()
}

/// Whether the toolchain `swift --version` describes is one whose sourcekit-lsp never offers Expand Macro on
/// `#expect`, because its sourcekitd cannot inline that macro: Xcode 16.4's, Apple Swift 6.1.2. Other toolchains,
/// the open-source one of the same version included, are not known to lack it.
fn lacks_expand_macro_on_expect(version: &str) -> bool {
    version.split_once("Apple Swift version ").and_then(|(_, rest)| rest.split_whitespace().next()) == Some("6.1.2")
}

#[test]
fn only_xcode_16_4s_toolchain_is_known_to_lack_expand_macro() {
    assert!(lacks_expand_macro_on_expect(
        "swift-driver version: 1.120.5 Apple Swift version 6.1.2 (swiftlang-6.1.2.1.2 clang-1700.0.13.5)\n\
         Target: arm64-apple-macosx15.0"
    ));
    for other in [
        "swift-driver version: 1.120.5 Apple Swift version 6.1 (swiftlang-6.1.0.110.21 clang-1700.0.13.3)",
        "swift-driver version: 1.127.14.1 Apple Swift version 6.2 (swiftlang-6.2.0.19.9 clang-1700.3.19.1)",
        "Apple Swift version 6.1.20 (swiftlang-6.1.20.0.1)",
        "Swift version 6.1.2 (swift-6.1.2-RELEASE)\nTarget: x86_64-unknown-linux-gnu",
    ] {
        assert!(!lacks_expand_macro_on_expect(other), "{other}");
    }
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name == ".build" || name == ".swiftpm" {
            continue;
        }
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &to.join(&name));
        } else {
            fs::copy(entry.path(), to.join(&name)).unwrap();
        }
    }
}

/// A copy of `fixtures/swiftpm-app` opened as the window `main`.
fn open_package(base: &Path) -> (Host, PathBuf) {
    let root = base.join("tally");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app"), &root);
    let host = Host::new(common::host_config(base));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    (host, root)
}

async fn build(host: &Host, kind: BuildKind) -> ide_build::compile::BuildResult {
    ops::build::build_run(
        host,
        "main",
        kind,
        None,
        None,
        RequestId::next(),
        Vec::new(),
        ops::Channel::new(|_: BuildEvent| {}),
    )
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn build_project_reports_swiftc_errors_at_their_line() {
    if !has_swift() {
        eprintln!("skipped: needs swift");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let (host, root) = open_package(&base);
    let receipt = root.join("Sources/Tally/Receipt.swift");
    let good = fs::read_to_string(&receipt).unwrap();
    let line = good.lines().position(|l| l.contains("public init()")).unwrap();
    let bad = good.replace("    public init() {}", "    public init() {}\n    var count: Int = \"two\"");
    fs::write(&receipt, &bad).unwrap();

    let built = build(&host, BuildKind::Build).await;
    assert_eq!(built.system, BuildSystem::SwiftPm);
    assert!(!built.success);
    let errors: Vec<_> = built.messages.iter().filter(|m| m.severity == Severity::Error).collect();
    assert_eq!(errors.len(), 1, "{:?}", built.messages);
    assert_eq!(errors[0].text, "cannot convert value of type 'String' to specified type 'Int'");
    assert_eq!(errors[0].path.as_deref(), Some(receipt.as_path()));
    let range = errors[0].range.unwrap();
    // 0-based line, UTF-16 column of the string literal.
    assert_eq!((range.start.line, range.start.col), (line as u32 + 1, 21));

    fs::write(&receipt, &good).unwrap();
    let built = build(&host, BuildKind::Rebuild).await;
    assert!(built.success, "{:?}", built.messages);
    assert!(built.messages.is_empty(), "{:?}", built.messages);
    assert!(root.join(".build/debug").exists());
    host.shutdown().await;
}

struct Events(parking_lot::Mutex<Vec<ide_core::IdeEvent>>);

impl ide_core::EventSink for Events {
    fn emit(&self, e: ide_core::IdeEvent) {
        self.0.lock().push(e);
    }
}

/// sourcekit-lsp's Expand Macro answers with `window/showDocument` on the expansion, which the
/// windows open (`IdeEvent::LspShowDocument`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn expand_macro_shows_the_expansion() {
    let has_server = ide_core::process::find_executable("sourcekit-lsp", &ide_core::tool_path::search_path()).is_some();
    if !has_swift() || !has_server {
        eprintln!("skipped: needs swift and sourcekit-lsp");
        return;
    }
    let temp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(temp.path()).unwrap();
    let root = base.join("tally");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/swiftpm-app"), &root);
    let events = std::sync::Arc::new(Events(Default::default()));
    let sink = events.clone();
    let host = Host::new(ide_host::HostConfig {
        sink_for: Box::new(move |_| sink.clone() as ide_core::SharedSink),
        ..common::host_config(&base)
    });
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    let file = root.join("Tests/TallyTests/TallySwiftTests.swift");
    let text = fs::read_to_string(&file).unwrap();
    let line = text.lines().position(|l| l.contains("#expect(total([1, 2, 3]) == 6)")).unwrap() as u32;
    let col = text.lines().nth(line as usize).unwrap().find("#expect").unwrap() as u32 + 1;
    let doc = ops::doc::doc_open(&host, "main", file.clone()).await.unwrap().id;
    let at = ide_core::Pos::new(line, col);
    let range = ide_core::Range { start: at, end: at };

    // The first answers come before the package is loaded and the macro plugin is known. sourcekit-lsp offers
    // Expand Macro where sourcekitd can inline the macro, which Xcode 16.4's cannot for `#expect`: there, once a
    // hover on `total` shows the package loaded, a minute of answers without the action skips the test, and so
    // does the end of the wait (the hover, inside `#expect` too, may never answer there). Every other toolchain
    // has to offer it.
    let version = swift_version();
    let known_without = lacks_expand_macro_on_expect(&version);
    let total_at = ide_core::Pos::new(line, col + "expect(".len() as u32);
    let end = std::time::Instant::now() + std::time::Duration::from_secs(300);
    let mut loaded: Option<std::time::Instant> = None;
    // Whether code actions were answered once the package was loaded, not only refused.
    let mut answered = false;
    let mut offered = std::collections::BTreeSet::new();
    let mut last_error: Option<String> = None;
    let action = loop {
        match ops::lsp::lsp_code_actions(&host, "main", doc, range, Vec::new()).await {
            Ok(actions) => {
                answered |= loaded.is_some();
                offered.extend(actions.iter().map(|a| a.title.clone()));
                if let Some(a) = actions.into_iter().find(|a| a.title == "Expand Macro") {
                    break a;
                }
            }
            Err(e) => last_error = Some(e.message),
        }
        if loaded.is_none()
            && let Ok(Some(hover)) = ops::lsp::lsp_hover(&host, "main", RequestId::next(), doc, total_at).await
            && hover.contents.value.contains("func total")
        {
            loaded = Some(std::time::Instant::now());
        }
        let waited = answered && loaded.is_some_and(|at| at.elapsed() > std::time::Duration::from_secs(60));
        if known_without && (waited || std::time::Instant::now() >= end) {
            eprintln!(
                "skipped: {version:?}: sourcekit-lsp offers no Expand Macro on #expect, package loaded: {}, \
                 actions: {offered:?}, last code-action error: {last_error:?}",
                loaded.is_some()
            );
            host.shutdown().await;
            return;
        }
        assert!(
            std::time::Instant::now() < end,
            "{version:?}: no Expand Macro action, package loaded: {}, actions: {offered:?}, last code-action error: \
             {last_error:?}",
            loaded.is_some()
        );
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    };
    ops::lsp::lsp_execute_code_action(&host, "main", RequestId::next(), doc, action, Vec::new()).await.unwrap();
    let shown = loop {
        let found = events.0.lock().iter().find_map(|e| match e {
            ide_core::IdeEvent::LspShowDocument { path: Some(path), selection, .. } => {
                Some((path.to_path_buf(), *selection))
            }
            _ => None,
        });
        if let Some(found) = found {
            break found;
        }
        assert!(std::time::Instant::now() < end, "no document shown");
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    };
    let expansion = fs::read_to_string(&shown.0).unwrap();
    assert!(expansion.contains("__checkBinaryOperation") || expansion.contains("Testing."), "{expansion}");
    host.shutdown().await;
}
