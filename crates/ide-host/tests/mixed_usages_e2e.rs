//! Java navigation into Kotlin on the gshop fixture with real jdtls and kotlin-lsp (see `gradle_toolchain_e2e`
//! for the data folder and project variables): usages of a Java class used from Kotlin, and the super method of a
//! Java override of a Kotlin interface method.
//!
//! `cargo test -p ide-host --test mixed_usages_e2e -- --ignored --nocapture`

mod common;

use ide_core::{DocId, IdeEvent, Pos};
use ide_host::{Host, HostConfig, ops};
use ide_lsp::types::GotoKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WINDOW: &str = "main";

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        let kind = entry.file_type().unwrap();
        if kind.is_symlink() {
            common::copy_link(&entry.path(), &target);
        } else if kind.is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn jdk(data: &Path, major: u32) -> PathBuf {
    std::fs::read_dir(data.join("tools/jdks"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_name().unwrap().to_string_lossy().starts_with(&format!("temurin-{major}.")))
        .unwrap_or_else(|| panic!("no temurin-{major} in {}", data.display()))
}

async fn goto(host: &Host, root: &Path, file: &str, line_has: &str, word: &str) -> Vec<String> {
    let info = ops::doc::doc_open(host, WINDOW, root.join(file)).await.unwrap();
    let text = ops::doc::doc_snapshot(host, WINDOW, info.id).await.unwrap().text;
    let (line, content) = text.lines().enumerate().find(|(_, l)| l.contains(line_has)).unwrap();
    let col = content.find(word).unwrap();
    let pos = Pos::new(line as u32, content[..col].encode_utf16().count() as u32);
    let found = ops::lsp::lsp_goto(host, WINDOW, DocId(info.id.0), pos, GotoKind::Definition).await;
    found.map(|l| l.iter().map(|l| l.path.display().to_string()).collect()).unwrap_or_default()
}

struct Fixture {
    source: PathBuf,
    app: PathBuf,
    root: PathBuf,
    host: Arc<Host>,
    events: Arc<Mutex<Vec<IdeEvent>>>,
    _tmp: Option<tempfile::TempDir>,
}

/// A fresh app dir and project copy with JDK 21 only, the project open.
async fn start() -> Fixture {
    let source = PathBuf::from(std::env::var("GPUI_CHECK_DATA").unwrap_or("/private/tmp/gpui-check/data".into()));
    let project = PathBuf::from(
        std::env::var("GPUI_CHECK_PROJECT").unwrap_or("/private/tmp/gpui-check/projects.orig/gshop".into()),
    );
    let tmp = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(tmp.path()).unwrap();
    println!("temp dir {}", base.display());
    let keep = std::env::var_os("GPUI_KEEP_TEMP").is_some();
    let app = base.join("app");
    let data = app.join("data");
    std::fs::create_dir_all(data.join("tools/jdks")).unwrap();
    for tool in ["jdtls", "java-debug", "lombok"] {
        copy_dir(&source.join("tools").join(tool), &data.join("tools").join(tool));
    }
    for jar in
        std::fs::read_dir(&source).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "jar"))
    {
        std::fs::copy(jar.path(), data.join(jar.file_name())).unwrap();
    }
    common::dir_link(&source.join("tools/kotlin-lsp"), &data.join("tools/kotlin-lsp"));
    common::dir_link(&source.join("language-server-runtimes"), &data.join("language-server-runtimes"));
    let jdks = data.join("tools/jdks");
    common::dir_link(&jdk(&source, 21), &jdks.join("temurin-21"));
    common::dir_link(&jdk(&source, 17), &jdks.join("temurin-17"));
    let root = base.join("gshop");
    copy_dir(&project, &root);

    // Nothing of the machine reaches the servers: their caches and the JDK list are this test's.
    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let gradle_home =
        std::env::var("GRADLE_USER_HOME").unwrap_or_else(|_| format!("{}/.gradle", std::env::var("HOME").unwrap()));
    unsafe {
        std::env::remove_var("JAVA_HOME");
        std::env::set_var("PATH", ide_tools::path_with_tools(&data, "/usr/bin:/bin:/usr/sbin:/sbin".as_ref()));
        std::env::set_var("GRADLE_USER_HOME", &gradle_home);
        let options = if std::env::var_os("GPUI_REAL_HOME").is_some() {
            format!("-Didea.system.path={0}/sys -Didea.config.path={0}/cfg -Didea.log.path={0}/log", home.display())
        } else {
            format!("-Duser.home={}", home.display())
        };
        std::env::set_var("JAVA_TOOL_OPTIONS", options);
    }
    ide_sdk::java::add_jdk_root(&jdks);
    let seen: Vec<u32> = ide_sdk::java::rescan_jdks().iter().map(|j| j.major).collect();
    println!("JDKs visible at the start: {seen:?}");

    let (host, events) = open_host(&app, &root);
    let tmp = if keep {
        std::mem::forget(tmp);
        None
    } else {
        Some(tmp)
    };
    Fixture { source, app, root, host, events, _tmp: tmp }
}

fn open_host(app: &Path, root: &Path) -> (Arc<Host>, Arc<Mutex<Vec<IdeEvent>>>) {
    let events: Arc<Mutex<Vec<IdeEvent>>> = Arc::default();
    let host = Arc::new(Host::new(HostConfig {
        sink_for: Box::new({
            let events = events.clone();
            move |_| {
                let events = events.clone();
                Arc::new(move |e: IdeEvent| events.lock().unwrap().push(e))
            }
        }),
        ..common::host_config(app)
    }));
    host.trust.decide(root, true, false).unwrap();
    host.open_project(WINDOW, root).unwrap();
    (host, events)
}

async fn offset(host: &Host, root: &Path, file: &str, line_has: &str, word: &str) -> (DocId, Pos) {
    let info = ops::doc::doc_open(host, WINDOW, root.join(file)).await.unwrap();
    let text = ops::doc::doc_snapshot(host, WINDOW, info.id).await.unwrap().text;
    let (line, content) = text.lines().enumerate().find(|(_, l)| l.contains(line_has)).unwrap();
    let col = content.find(word).unwrap();
    (DocId(info.id.0), Pos::new(line as u32, content[..col].encode_utf16().count() as u32))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn java_usages_and_super_method_reach_kotlin() {
    let Fixture { root, host, events, _tmp, .. } = start().await;
    let java = "data/impl/src/main/java/shop/data/impl/LedgerPaymentGateway.java";
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let bootstrap = "app/src/main/kotlin/shop/app/Bootstrap.kt";
    let _ =
        std::fs::write(root.join("feature/billing/src/main/kotlin/shop/billing/Broken.kt"), "package shop.billing\n");
    let deadline = Instant::now() + Duration::from_secs(420);
    while Instant::now() < deadline {
        if goto(&host, &root, kotlin, "Money(", "Money").await.iter().any(|p| p.ends_with("Money.kt")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    let _ = ops::doc::doc_open(&host, WINDOW, root.join(bootstrap)).await.unwrap();
    let configs = ops::run::run_configs(&host, WINDOW).await.unwrap();
    let build =
        configs.iter().find(|c| c.kind == "gradle" && c.args.first().is_some_and(|a| a == "build")).unwrap().clone();
    ops::run::run_start(&host, WINDOW, build, ops::Channel::new(|_: ide_run::OutputChunk| {}), None).await.unwrap();
    while Instant::now() < deadline && !events.lock().unwrap().iter().any(|e| matches!(e, IdeEvent::RunExited { .. })) {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    let mut usages = Vec::new();
    let mut supers = Vec::new();
    while Instant::now() < deadline {
        let (doc, at) = offset(&host, &root, java, "class LedgerPaymentGateway", "LedgerPaymentGateway").await;
        usages = ops::lsp::lsp_references(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            doc,
            at,
            false,
            true,
            false,
            ops::Channel::new(|_: ide_lsp::types::References| {}),
        )
        .await
        .map(|r| r.locations.iter().map(|l| format!("{}:{}", l.path.display(), l.range.start.line + 1)).collect())
        .unwrap_or_default();
        supers = ops::lsp::lsp_type_hierarchy(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            doc,
            at,
            ide_lsp::types::HierarchyDirection::Incoming,
        )
        .await
        .map(|v| v.iter().map(|i| format!("{} uri={:?}", i.path.display(), i.uri)).collect())
        .unwrap_or_default();
        println!("usages {usages:?}\nsupers {supers:?}");
        if usages.iter().any(|u: &String| u.ends_with("Bootstrap.kt:6"))
            && supers.iter().any(|s: &String| s.contains("PaymentGateway.kt"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    assert!(
        usages.iter().any(|u| u.ends_with("Bootstrap.kt:6")) && usages.iter().any(|u| u.ends_with("Bootstrap.kt:13")),
        "{usages:?}"
    );
    assert!(supers.iter().any(|s| s.contains("PaymentGateway.kt") && s.ends_with("uri=None")), "{supers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn kotlin_completion_carries_its_edit_and_import() {
    let Fixture { root, host, _tmp, .. } = start().await;
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let file = "feature/orders/src/main/kotlin/shop/orders/OrderService.kt";
    let path = root.join(file);
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "    fun summaries(): List<OrderSummary> = repo.all().map(::summarize)",
        "    fun summaries(): List<OrderSummary> = repo.all().map(::summarize)\n    fun a() = repo.al\n    fun b(x: BigDecim) = 1\n    fun c(x: LocalDa) = 1\n    fun d(o: Order) = repo.sav",
    );
    std::fs::write(&path, &text).unwrap();
    let deadline = Instant::now() + Duration::from_secs(420);
    while Instant::now() < deadline {
        if goto(&host, &root, kotlin, "Money(", "Money").await.iter().any(|p| p.ends_with("Money.kt")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    let mut all = Vec::new();
    for (line_has, word, label) in [
        ("fun a()", "repo.al", "all"),
        ("fun b(", "BigDecim", "BigDecimal"),
        ("fun c(", "LocalDa", "LocalDate"),
        ("fun d(", "repo.sav", "save"),
    ] {
        let (doc, at) = offset(&host, &root, file, line_has, word).await;
        let at = Pos::new(at.line, at.col + word.encode_utf16().count() as u32);
        let mut found = None;
        while Instant::now() < deadline && found.is_none() {
            let list = ops::lsp::lsp_completion(
                &host,
                WINDOW,
                ide_core::RequestId::next(),
                doc,
                at,
                None,
                ops::Channel::new(|_| {}),
            )
            .await
            .unwrap();
            found = list.items.into_iter().find(|i| i.label == label || i.label.starts_with(&format!("{label} ")));
            if found.is_none() {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
        let item = found.unwrap_or_else(|| panic!("no {label}"));
        println!(
            "ITEM {label}: detail={:?} label_detail={:?} description={:?}",
            item.detail, item.label_detail, item.label_description
        );
        let command = item.command.clone().expect("the item's command");
        assert!(item.insert_text.is_empty(), "{item:?}");
        ops::lsp::lsp_execute_command(&host, WINDOW, doc, command).await.unwrap();
        let before = ops::doc::doc_snapshot(&host, WINDOW, DocId(doc.0)).await.unwrap().text;
        let mut now = before.clone();
        for _ in 0..50 {
            now = ops::doc::doc_snapshot(&host, WINDOW, DocId(doc.0)).await.unwrap().text;
            if now != before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        println!("AFTER {label}: {now}");
        all.push(now);
    }
    let last = all.last().unwrap();
    assert!(last.contains("repo.save("), "{last}");
    assert!(last.contains("repo.all()"), "{last}");
    assert!(last.contains("x: BigDecimal)") && last.contains("import java.math.BigDecimal"), "{last}");
    assert!(last.contains("x: LocalDate)") && last.contains("import java.time.LocalDate"), "{last}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn library_targets_open_as_virtual_documents() {
    let Fixture { root, host, _tmp, .. } = start().await;
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let deadline = Instant::now() + Duration::from_secs(420);
    while Instant::now() < deadline {
        if goto(&host, &root, kotlin, "Money(", "Money").await.iter().any(|p| p.ends_with("Money.kt")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    for (file, line_has, word, expect) in [
        ("data/impl/src/main/java/shop/data/impl/TaxCalculator.java", "Math.round", "round", "round("),
        ("app/src/main/kotlin/shop/app/Main.kt", "listOf(", "listOf", "listOf"),
    ] {
        let (doc, at) = offset(&host, &root, file, line_has, word).await;
        let mut virtuals = Vec::new();
        while Instant::now() < deadline && virtuals.is_empty() {
            let found = ops::lsp::lsp_goto(&host, WINDOW, doc, at, GotoKind::Definition).await.unwrap_or_default();
            virtuals = found.into_iter().filter(|l| l.uri.is_some()).collect();
            if virtuals.is_empty() {
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
        let target = virtuals.first().unwrap_or_else(|| panic!("{word}: no library target"));
        let uri = target.path.display().to_string();
        let opened = ops::doc::doc_open_virtual(&host, WINDOW, uri.clone()).await.unwrap();
        let shown = ops::lsp::lsp_virtual_document(&host, WINDOW, uri.clone()).await.unwrap();
        println!(
            "LIB {word}: {uri} read_only={} decompiled={} title={} len={}",
            opened.read_only,
            shown.decompiled,
            shown.title,
            shown.text.len()
        );
        assert!(
            opened.read_only && opened.text.contains(expect),
            "{word}: {}",
            &opened.text[..opened.text.len().min(300)]
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn pull_up_moves_a_method_to_the_superclass() {
    let Fixture { root, host, _tmp, .. } = start().await;
    let dir = "data/impl/src/main/java/shop/data/impl";
    std::fs::write(root.join(dir).join("Base.java"), "package shop.data.impl;\n\npublic abstract class Base {\n}\n")
        .unwrap();
    let child = "package shop.data.impl;\n\npublic class Child extends Base {\n    int count() {\n        return 1;\n    }\n}\n";
    std::fs::write(root.join(dir).join("Child.java"), child).unwrap();
    ops::doc::doc_open(&host, WINDOW, root.join(dir).join("Base.java")).await.unwrap();
    let file = format!("{dir}/Child.java");
    let deadline = Instant::now() + Duration::from_secs(420);
    let mut found = None;
    while Instant::now() < deadline && found.is_none() {
        let (doc, at) = offset(&host, &root, &file, "class Child", "Child").await;
        let result = ops::lsp::lsp_hierarchy_members(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            doc,
            at,
            ide_lsp::types::HierarchyRefactoring::PullUp,
        )
        .await;
        match result {
            Ok(info) if info.members.iter().any(|m| m.label.contains("count")) && !info.targets.is_empty() => {
                found = Some((doc, at, info))
            }
            other => {
                println!("not yet: {other:?}");
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }
    let (doc, at, info) = found.expect("members and targets of Child");
    println!("MEMBERS {:?} TARGETS {:?}", info.members, info.targets);
    let member = info.members.iter().find(|m| m.label.contains("count")).unwrap();
    let target = info.targets.iter().find(|t| t.name == "Base").expect("Base is a destination");
    let refactored = ops::lsp::lsp_hierarchy_refactor(
        &host,
        WINDOW,
        ide_core::RequestId::next(),
        doc,
        at,
        ide_lsp::types::HierarchyRefactoring::PullUp,
        Some(target.id.clone()),
        vec![ide_lsp::types::HierarchyChoice { id: member.id.clone(), make_abstract: false }],
    )
    .await
    .unwrap();
    println!("PROBLEMS {:?}", refactored.problems);
    let edit = refactored.edit.expect("an edit");
    ops::lsp::apply_workspace_edit(&host, WINDOW, edit).await.unwrap();
    let base = std::fs::read_to_string(root.join(dir).join("Base.java")).unwrap();
    let moved = ops::doc::doc_open(&host, WINDOW, root.join(dir).join("Child.java")).await.unwrap();
    let child_now = ops::doc::doc_snapshot(&host, WINDOW, moved.id).await.unwrap().text;
    let base_doc = ops::doc::doc_open(&host, WINDOW, root.join(dir).join("Base.java")).await.unwrap();
    let base_now = ops::doc::doc_snapshot(&host, WINDOW, base_doc.id).await.unwrap().text;
    println!("BASE {base}\nBASE DOC {base_now}\nCHILD {child_now}");
    assert!(base_now.contains("count()"), "{base_now}");
    assert!(!child_now.contains("count()"), "{child_now}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn change_signature_renames_a_method_and_its_call() {
    let Fixture { root, host, _tmp, .. } = start().await;
    wait_for_kotlin(&host, &root, Instant::now() + Duration::from_secs(420)).await;
    let dir = "data/impl/src/main/java/shop/data/impl";
    let text = "package shop.data.impl;\n\npublic class Counter {\n    int count(int step) {\n        return step;\n    }\n\n    int twice() {\n        return count(1) * 2;\n    }\n}\n";
    std::fs::write(root.join(dir).join("Counter.java"), text).unwrap();
    let file = format!("{dir}/Counter.java");
    let deadline = Instant::now() + Duration::from_secs(420);
    let mut found = None;
    while Instant::now() < deadline && found.is_none() {
        let (doc, at) = offset(&host, &root, &file, "int count(", "count").await;
        match ops::lsp::lsp_signature_info(&host, WINDOW, ide_core::RequestId::next(), doc, at).await {
            Ok(info) => found = Some((doc, at, info)),
            Err(e) => {
                println!("not yet: {e:?}");
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }
    let (doc, at, mut info) = found.expect("the signature of count");
    info.method_name = "total".into();
    let refactored =
        ops::lsp::lsp_change_signature(&host, WINDOW, ide_core::RequestId::next(), doc, at, info, false, None)
            .await
            .unwrap();
    println!("PROBLEMS {:?}", refactored.problems);
    ops::lsp::apply_workspace_edit(&host, WINDOW, refactored.edit.expect("an edit")).await.unwrap();
    let opened = ops::doc::doc_open(&host, WINDOW, root.join(&file)).await.unwrap();
    let now = ops::doc::doc_snapshot(&host, WINDOW, opened.id).await.unwrap().text;
    println!("AFTER {now}");
    assert!(now.contains("int total(int step)") && now.contains("total(1) * 2"), "{now}");
}

fn jdtls_unresolved(events: &Mutex<Vec<IdeEvent>>, path: &Path) -> Option<Vec<String>> {
    events.lock().unwrap().iter().rev().find_map(|e| match e {
        IdeEvent::Diagnostics { path: p, source, items } if **p == *path && source == "jdtls" => {
            Some(items.iter().map(|d| d.message.clone()).filter(|m| m.contains("cannot be resolved")).collect())
        }
        _ => None,
    })
}

async fn build_and_wait(host: &Arc<Host>, events: &Mutex<Vec<IdeEvent>>, deadline: Instant) {
    let configs = ops::run::run_configs(host, WINDOW).await.unwrap();
    let build =
        configs.iter().find(|c| c.kind == "gradle" && c.args.first().is_some_and(|a| a == "build")).unwrap().clone();
    ops::run::run_start(host, WINDOW, build, ops::Channel::new(|_: ide_run::OutputChunk| {}), None).await.unwrap();
    while Instant::now() < deadline && !events.lock().unwrap().iter().any(|e| matches!(e, IdeEvent::RunExited { .. })) {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

const JAVA_FILES: [&str; 3] = [
    "core/util/src/main/java/shop/core/util/Formats.java",
    "data/impl/src/main/java/shop/data/impl/LedgerPaymentGateway.java",
    "data/impl/src/main/java/shop/data/impl/TaxCalculator.java",
];

async fn wait_for_kotlin(host: &Host, root: &Path, deadline: Instant) {
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    while Instant::now() < deadline {
        if goto(host, root, kotlin, "Money(", "Money").await.iter().any(|p| p.ends_with("Money.kt")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

/// Unresolved Java names of `JAVA_FILES` and the supertypes of LedgerPaymentGateway, until both are right.
async fn java_sees_kotlin(
    host: &Host,
    root: &Path,
    events: &Mutex<Vec<IdeEvent>>,
    deadline: Instant,
) -> (Vec<String>, Vec<String>) {
    let (mut unresolved, mut supers) = (Vec::new(), Vec::new());
    while Instant::now() < deadline {
        unresolved = JAVA_FILES
            .iter()
            .filter(|f| jdtls_unresolved(events, &root.join(f)).is_none_or(|u| !u.is_empty()))
            .map(|f| f.to_string())
            .collect();
        let (doc, at) = offset(host, root, JAVA_FILES[1], "class LedgerPaymentGateway", "LedgerPaymentGateway").await;
        supers = ops::lsp::lsp_type_hierarchy(
            host,
            WINDOW,
            ide_core::RequestId::next(),
            doc,
            at,
            ide_lsp::types::HierarchyDirection::Incoming,
        )
        .await
        .map(|v| v.iter().map(|i| format!("{} uri={:?}", i.path.display(), i.uri)).collect())
        .unwrap_or_default();
        println!("unresolved {unresolved:?}\nsupers {supers:?}");
        if unresolved.is_empty() && supers.iter().any(|s| s.contains("PaymentGateway.kt") && s.ends_with("uri=None")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    (unresolved, supers)
}

/// The user's order: the project is imported while its Kotlin classes do not exist, the app is closed, Gradle
/// builds elsewhere, the app opens the project again (jdtls keeps its workspace) and a Java file is looked at.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn java_modules_see_the_kotlin_classes_built_after_their_import() {
    let Fixture { source, app, root, host, _tmp, .. } = start().await;
    let deadline = Instant::now() + Duration::from_secs(900);
    for file in JAVA_FILES {
        ops::doc::doc_open(&host, WINDOW, root.join(file)).await.unwrap();
    }
    wait_for_kotlin(&host, &root, deadline).await;
    host.shutdown().await;
    drop(host);
    let _ =
        std::fs::write(root.join("feature/billing/src/main/kotlin/shop/billing/Broken.kt"), "package shop.billing\n");
    let built = std::process::Command::new(root.join("gradlew"))
        .args(["--offline", "build", "-x", "test"])
        .arg(format!("-Porg.gradle.java.installations.paths={}/Contents/Home", jdk(&source, 17).display()))
        .env("JAVA_HOME", jdk(&source, 21).join("Contents/Home"))
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stdout));

    let (host, events) = open_host(&app, &root);
    for file in JAVA_FILES {
        ops::doc::doc_open(&host, WINDOW, root.join(file)).await.unwrap();
    }
    let (unresolved, supers) = java_sees_kotlin(&host, &root, &events, deadline).await;
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert!(supers.iter().any(|s| s.contains("PaymentGateway.kt") && s.ends_with("uri=None")), "{supers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn java_modules_see_kotlin_classes_of_a_build_that_failed_in_another_module() {
    let Fixture { root, host, events, _tmp, .. } = start().await;
    for file in JAVA_FILES {
        ops::doc::doc_open(&host, WINDOW, root.join(file)).await.unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(600);
    wait_for_kotlin(&host, &root, deadline).await;
    build_and_wait(&host, &events, deadline).await;
    let (unresolved, supers) = java_sees_kotlin(&host, &root, &events, deadline).await;
    assert!(unresolved.is_empty(), "{unresolved:?}");
    assert!(supers.iter().any(|s| s.contains("PaymentGateway.kt") && s.ends_with("uri=None")), "{supers:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn java_method_callers_and_rename_reach_kotlin_call_sites() {
    let Fixture { root, host, _tmp, .. } = start().await;
    let java = "data/impl/src/main/java/shop/data/impl/TaxCalculator.java";
    let kotlin = "data/impl/src/main/kotlin/shop/data/impl/TaxedTotals.kt";
    let deadline = Instant::now() + Duration::from_secs(600);
    ops::doc::doc_open(&host, WINDOW, root.join(kotlin)).await.unwrap();
    wait_for_kotlin(&host, &root, deadline).await;

    let mut callers: Vec<String> = Vec::new();
    while Instant::now() < deadline {
        let (doc, at) = offset(&host, &root, java, "public Money taxFor", "taxFor").await;
        callers = ops::lsp::lsp_call_hierarchy(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            doc,
            at,
            ide_lsp::types::HierarchyDirection::Incoming,
        )
        .await
        .map(|h| h.items.iter().map(|i| format!("{} {}:{:?}", i.name, i.path.display(), i.from_ranges)).collect())
        .unwrap_or_default();
        println!("callers {callers:?}");
        if callers.iter().any(|c| c.contains("TaxedTotals.kt")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    assert!(callers.iter().any(|c| c.contains("totalWithTax") && c.contains("TaxedTotals.kt")), "{callers:?}");

    let mut found = None;
    while Instant::now() < deadline && found.is_none() {
        let (doc, at) = offset(&host, &root, java, "public Money taxFor", "taxFor").await;
        match ops::lsp::lsp_signature_info(&host, WINDOW, ide_core::RequestId::next(), doc, at).await {
            Ok(info) => found = Some((doc, at, info)),
            Err(e) => {
                println!("not yet: {e:?}");
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }
    let (doc, at, mut info) = found.expect("the signature of taxFor");
    info.method_name = "taxOf".into();
    let refactored =
        ops::lsp::lsp_change_signature(&host, WINDOW, ide_core::RequestId::next(), doc, at, info, false, None)
            .await
            .unwrap();
    println!("PROBLEMS {:?}", refactored.problems);
    ops::lsp::apply_workspace_edit(&host, WINDOW, refactored.edit.expect("an edit")).await.unwrap();
    let java_now = ops::doc::doc_open(&host, WINDOW, root.join(java)).await.unwrap();
    let java_text = ops::doc::doc_snapshot(&host, WINDOW, java_now.id).await.unwrap().text;
    let kotlin_now = ops::doc::doc_open(&host, WINDOW, root.join(kotlin)).await.unwrap();
    let kotlin_text = ops::doc::doc_snapshot(&host, WINDOW, kotlin_now.id).await.unwrap().text;
    println!("JAVA {java_text}\nKOTLIN {kotlin_text}");
    assert!(java_text.contains("Money taxOf("), "{java_text}");
    assert!(kotlin_text.contains("TaxCalculator().taxOf(") && !kotlin_text.contains("taxFor"), "{kotlin_text}");
}

async fn ready_taxfor(host: &Host, root: &Path, deadline: Instant) -> (DocId, Pos) {
    let java = "data/impl/src/main/java/shop/data/impl/TaxCalculator.java";
    let kotlin = "data/impl/src/main/kotlin/shop/data/impl/TaxedTotals.kt";
    ops::doc::doc_open(host, WINDOW, root.join(kotlin)).await.unwrap();
    wait_for_kotlin(host, root, deadline).await;
    offset(host, root, java, "public Money taxFor", "taxFor").await
}

async fn text_of(host: &Host, root: &Path, file: &str) -> String {
    let opened = ops::doc::doc_open(host, WINDOW, root.join(file)).await.unwrap();
    ops::doc::doc_snapshot(host, WINDOW, opened.id).await.unwrap().text
}

const TAXED: &str = "data/impl/src/main/kotlin/shop/data/impl/TaxedTotals.kt";

/// Rename (Shift+F6) on the Java method, as the editor sends it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn plain_rename_of_a_java_method_renames_its_kotlin_calls() {
    let Fixture { root, host, _tmp, .. } = start().await;
    let deadline = Instant::now() + Duration::from_secs(600);
    let (doc, at) = ready_taxfor(&host, &root, deadline).await;
    let mut renamed = None;
    while Instant::now() < deadline && renamed.is_none() {
        match ops::lsp::lsp_rename(&host, WINDOW, ide_core::RequestId::next(), doc, at, "taxOf".into()).await {
            Ok(r)
                if r.edit.files.iter().any(
                    |f| matches!(f, ide_core::FileEdit::Edit { path, .. } if path.ends_with("TaxedTotals.kt")),
                ) =>
            {
                renamed = Some(r)
            }
            other => {
                println!("not yet: {:?}", other.map(|r| r.edit.files.len()));
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        }
    }
    let renamed = renamed.expect("a rename edit that reaches TaxedTotals.kt");
    assert!(renamed.incomplete.is_none(), "{:?}", renamed.incomplete);
    ops::lsp::apply_workspace_edit(&host, WINDOW, renamed.edit).await.unwrap();
    let kotlin_text = text_of(&host, &root, TAXED).await;
    assert!(kotlin_text.contains("TaxCalculator().taxOf(") && !kotlin_text.contains("taxFor"), "{kotlin_text}");
}

/// The Kotlin file is open with an edit that is not saved: the call is renamed at its place in the buffer.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn kotlin_buffer_with_unsaved_edits_is_renamed_where_the_text_is() {
    let Fixture { root, host, _tmp, .. } = start().await;
    let deadline = Instant::now() + Duration::from_secs(600);
    let (doc, at) = ready_taxfor(&host, &root, deadline).await;
    let opened = ops::doc::doc_open(&host, WINDOW, root.join(TAXED)).await.unwrap();
    let changes = ide_core::ChangeSet {
        changes: vec![ide_core::TextChange { from: 0, to: 0, insert: "// one\n// two\n// three\n".into() }],
    };
    ops::doc::doc_edit(&host, WINDOW, opened.id, opened.version, changes).await.unwrap();
    let mut renamed = None;
    while Instant::now() < deadline && renamed.is_none() {
        match ops::lsp::lsp_rename(&host, WINDOW, ide_core::RequestId::next(), doc, at, "taxOf".into()).await {
            Ok(r)
                if r.edit.files.iter().any(
                    |f| matches!(f, ide_core::FileEdit::Edit { path, .. } if path.ends_with("TaxedTotals.kt")),
                ) =>
            {
                renamed = Some(r)
            }
            _ => tokio::time::sleep(Duration::from_secs(10)).await,
        }
    }
    ops::lsp::apply_workspace_edit(&host, WINDOW, renamed.expect("a Kotlin edit").edit).await.unwrap();
    let kotlin_text = text_of(&host, &root, TAXED).await;
    assert!(kotlin_text.starts_with("// one\n// two\n// three\n"), "{kotlin_text}");
    assert!(kotlin_text.contains("TaxCalculator().taxOf(") && !kotlin_text.contains("taxFor"), "{kotlin_text}");
    assert_eq!(kotlin_text.matches("taxOf").count(), 1, "{kotlin_text}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn change_signature_with_other_parameters_is_refused_while_kotlin_calls_the_method() {
    let Fixture { root, host, _tmp, .. } = start().await;
    let deadline = Instant::now() + Duration::from_secs(600);
    let (doc, at) = ready_taxfor(&host, &root, deadline).await;
    let mut result = None;
    while Instant::now() < deadline && result.is_none() {
        let Ok(mut info) = ops::lsp::lsp_signature_info(&host, WINDOW, ide_core::RequestId::next(), doc, at).await
        else {
            tokio::time::sleep(Duration::from_secs(10)).await;
            continue;
        };
        info.parameters.reverse();
        let r = ops::lsp::lsp_change_signature(&host, WINDOW, ide_core::RequestId::next(), doc, at, info, false, None)
            .await
            .unwrap();
        if r.problems.iter().any(|p| p.severity == ide_lsp::types::ProblemSeverity::Fatal) {
            result = Some(r);
        } else {
            println!("not yet: {:?}", r.problems);
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }
    let r = result.expect("a refusal");
    println!("PROBLEMS {:?}", r.problems);
    assert!(r.problems.iter().any(|p| p.message.contains("Kotlin")), "{:?}", r.problems);
    assert!(r.edit.is_none_or(|e| e.files.is_empty()));
    assert!(!text_of(&host, &root, TAXED).await.contains("taxOf"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn kotlin_completion_marks_deprecated_members_and_has_kinds() {
    let Fixture { root, host, _tmp, .. } = start().await;
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let file = "feature/orders/src/main/kotlin/shop/orders/OrderService.kt";
    let path = root.join(file);
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "    fun summaries(): List<OrderSummary> = repo.all().map(::summarize)",
        "    fun summaries(): List<OrderSummary> = repo.all().map(::summarize)\n    fun e() = java.util.Date().",
    );
    std::fs::write(&path, &text).unwrap();
    let deadline = Instant::now() + Duration::from_secs(420);
    while Instant::now() < deadline {
        if goto(&host, &root, kotlin, "Money(", "Money").await.iter().any(|p| p.ends_with("Money.kt")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    let (doc, at) = offset(&host, &root, file, "fun e()", "java.util.Date().").await;
    let at = Pos::new(at.line, at.col + "java.util.Date().".encode_utf16().count() as u32);
    let mut items = Vec::new();
    while Instant::now() < deadline && !items.iter().any(|i: &ide_lsp::types::CompletionItem| i.label == "year") {
        items = ops::lsp::lsp_completion(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            doc,
            at,
            Some(".".into()),
            ops::Channel::new(|_| {}),
        )
        .await
        .unwrap()
        .items;
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    for i in &items {
        println!(
            "LIST {}: kind={:?} dep={} ld={:?} desc={:?} det={:?}",
            i.label, i.kind, i.deprecated, i.label_detail, i.label_description, i.detail
        );
    }
    let mut resolved = Vec::new();
    for label in ["year", "getYear", "time", "after"] {
        if let Some(i) = items.iter().find(|i| i.label == label || i.label.starts_with(&format!("{label} "))) {
            let r = ops::lsp::lsp_resolve_completion(&host, WINDOW, doc, i.clone()).await.unwrap();
            println!("RESOLVED {label}: kind={:?} deprecated={}", r.kind, r.deprecated);
            resolved.push((label, r));
        }
    }
    let kind = |l: &str| items.iter().find(|i| i.label == l).and_then(|i| i.kind);
    assert_eq!(kind("year"), Some(ide_lsp::types::CompletionKind::Property));
    assert_eq!(kind("after"), Some(ide_lsp::types::CompletionKind::Method));
    assert_eq!(kind("javaClass"), Some(ide_lsp::types::CompletionKind::Property));
    assert!(items.iter().take(20).all(|i| i.kind.is_some()), "a row without a kind");
}
