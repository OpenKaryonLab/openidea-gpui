//! The debug of a `gradle run` of gshop with a breakpoint in Kotlin (Main.kt) and in Java (LedgerPaymentGateway.java),
//! the way the title bar's Debug does it: Gradle starts the JVM with a waiting agent, the debugger is chosen and
//! attaches. Also the classpath build of a gutter Run of the Kotlin `main` (toolchain 17 of the build).
//! Real jdtls, kotlin-lsp and java-debug from a copy of `GPUI_CHECK_DATA` (default `/private/tmp/gpui-check/data`).
//!
//! `cargo test -p ide-gpui --test gradle_debug_e2e -- --ignored --nocapture`; `GPUI_KOTLIN_BP=0` sets no Kotlin breakpoint (java-debug), `GPUI_SETTLE=<s>` waits before the debug.

use ide_core::{DocId, IdeEvent, Pos};
use ide_dap::Breakpoint;
use ide_gpui::{javadebug, jvmagent};
use ide_host::{Host, HostConfig, ops};
use ide_lsp::types::GotoKind;
use std::collections::BTreeMap;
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
            std::os::unix::fs::symlink(std::fs::read_link(entry.path()).unwrap(), target).unwrap();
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

fn bp(line: u32) -> Breakpoint {
    Breakpoint { line, condition: None, hit_condition: None, log_message: None, enabled: true }
}

async fn run_to_end(
    host: &Host,
    config: ide_run::RunConfig,
    events: &Arc<Mutex<Vec<IdeEvent>>>,
) -> (Option<i32>, String) {
    let out = Arc::new(Mutex::new(String::new()));
    let sink = out.clone();
    let before = events.lock().unwrap().len();
    let channel = ops::Channel::new(move |chunk: ide_run::OutputChunk| {
        if let ide_run::OutputChunk::Stdout { text } | ide_run::OutputChunk::Stderr { text } = chunk {
            sink.lock().unwrap().push_str(&text);
        }
    });
    ops::run::run_start(host, WINDOW, config, channel, None).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(420);
    loop {
        let exit = events.lock().unwrap()[before..].iter().find_map(|e| match e {
            IdeEvent::RunExited { code, .. } => Some(*code),
            _ => None,
        });
        if let Some(code) = exit {
            return (code, out.lock().unwrap().clone());
        }
        assert!(Instant::now() < deadline, "the run did not end: {}", out.lock().unwrap());
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

struct Env {
    _tmp: Option<tempfile::TempDir>,
    root: PathBuf,
    host: Arc<Host>,
    events: Arc<Mutex<Vec<IdeEvent>>>,
}

async fn setup() -> Env {
    if std::env::var_os("RUST_LOG").is_some() {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_writer(std::io::stderr)
            .init();
    }
    let source = PathBuf::from(std::env::var("GPUI_CHECK_DATA").unwrap_or("/private/tmp/gpui-check/data".into()));
    let project = PathBuf::from(
        std::env::var("GPUI_CHECK_PROJECT").unwrap_or("/private/tmp/gpui-check/projects.orig/gshop".into()),
    );
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    println!("temp dir {}", base.display());
    let data = base.join("app/data");
    std::fs::create_dir_all(data.join("tools/jdks")).unwrap();
    for tool in ["jdtls", "java-debug", "lombok"] {
        copy_dir(&source.join("tools").join(tool), &data.join("tools").join(tool));
    }
    for jar in
        std::fs::read_dir(&source).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "jar"))
    {
        std::fs::copy(jar.path(), data.join(jar.file_name())).unwrap();
    }
    std::os::unix::fs::symlink(source.join("tools/kotlin-lsp"), data.join("tools/kotlin-lsp")).unwrap();
    std::os::unix::fs::symlink(source.join("language-server-runtimes"), data.join("language-server-runtimes")).unwrap();
    let jdks = data.join("tools/jdks");
    std::os::unix::fs::symlink(jdk(&source, 21), jdks.join("temurin-21")).unwrap();
    std::os::unix::fs::symlink(jdk(&source, 17), jdks.join("temurin-17")).unwrap();
    let root = base.join("gshop");
    copy_dir(&project, &root);
    std::fs::write(root.join("feature/billing/src/main/kotlin/shop/billing/Broken.kt"), "package shop.billing\n")
        .unwrap();

    let home = base.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let gradle_home =
        std::env::var("GRADLE_USER_HOME").unwrap_or_else(|_| format!("{}/.gradle", std::env::var("HOME").unwrap()));
    unsafe {
        std::env::remove_var("JAVA_HOME");
        std::env::set_var("PATH", ide_tools::path_with_tools(&data, "/usr/bin:/bin:/usr/sbin:/sbin".as_ref()));
        std::env::set_var("GRADLE_USER_HOME", &gradle_home);
        std::env::set_var("JAVA_TOOL_OPTIONS", format!("-Duser.home={}", home.display()));
    }
    ide_sdk::java::add_jdk_root(&jdks);
    println!("JDKs visible: {:?}", ide_sdk::java::rescan_jdks().iter().map(|j| j.major).collect::<Vec<_>>());

    let events: Arc<Mutex<Vec<IdeEvent>>> = Arc::default();
    let host = Arc::new(Host::new(HostConfig {
        config_dir: base.join("app/config"),
        data_dir: data.clone(),
        local_data_dir: data.clone(),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new({
            let events = events.clone();
            move |_| {
                let events = events.clone();
                Arc::new(move |e: IdeEvent| events.lock().unwrap().push(e))
            }
        }),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    }));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project(WINDOW, &root).unwrap();
    let keep = std::env::var_os("GPUI_KEEP_TEMP").is_none().then_some(tmp);
    Env { _tmp: keep, root, host, events }
}

/// Go To > Super Method on `charge` of the Java LedgerPaymentGateway, which implements a Kotlin interface: the
/// editor's own steps (outline chain at the caret, supertypes of the owner, the method in each supertype's file).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn super_method_of_a_java_override_of_a_kotlin_interface() {
    let Env { _tmp, root, host, events } = setup().await;
    let java = "data/impl/src/main/java/shop/data/impl/LedgerPaymentGateway.java";
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let deadline = Instant::now() + Duration::from_secs(600);
    let doc = ops::doc::doc_open(&host, WINDOW, root.join(java)).await.unwrap();
    let text = ops::doc::doc_snapshot(&host, WINDOW, doc.id).await.unwrap().text;
    let row = text.lines().position(|l| l.contains("PaymentResult charge(")).unwrap() as u32;
    while Instant::now() < deadline
        && !goto(&host, &root, kotlin, "Money(", "Money").await.iter().any(|p| p.ends_with("Money.kt"))
    {
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    if std::env::var_os("GPUI_SKIP_BUILD").is_some() {
        return super_methods_of(&host, &root, doc.id, row, deadline).await;
    }
    let configs = ops::run::run_configs(&host, WINDOW).await.unwrap();
    let build =
        configs.iter().find(|c| c.kind == "gradle" && c.args.first().is_some_and(|a| a == "build")).unwrap().clone();
    ops::run::run_start(&host, WINDOW, build, ops::Channel::new(|_: ide_run::OutputChunk| {}), None).await.unwrap();
    while Instant::now() < deadline && !events.lock().unwrap().iter().any(|e| matches!(e, IdeEvent::RunExited { .. })) {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    super_methods_of(&host, &root, doc.id, row, deadline).await;
}

async fn super_methods_of(host: &Host, root: &Path, id: ide_core::DocId, row: u32, deadline: Instant) {
    let _ = root;
    let mut found = Vec::new();
    while Instant::now() < deadline && found.is_empty() {
        let items = ops::doc::doc_outline(host, WINDOW, id).await.unwrap();
        let outline = ide_gpui::outline::Outline::new(&items);
        let chain = outline.chain(row);
        println!("chain {:?}", chain.iter().map(|i| outline.node(*i).name.clone()).collect::<Vec<_>>());
        if let [.., owner, method] = chain.as_slice() {
            let at = outline.node(*owner).at;
            let name = outline.node(*method).name.clone();
            println!("owner at {at:?} method {name}");
            let raw = ops::lsp::lsp_type_hierarchy(
                host,
                WINDOW,
                DocId(id.0),
                Pos::new(at.0, at.1),
                ide_lsp::types::HierarchyDirection::Incoming,
            )
            .await;
            println!(
                "raw {:?}",
                raw.map(|v| v
                    .iter()
                    .map(|i| format!(
                        "{} {} uri={:?} range={:?} sel={:?}",
                        i.name,
                        i.path.display(),
                        i.uri,
                        i.range,
                        i.selection_range
                    ))
                    .collect::<Vec<_>>())
            );
            found = ide_gpui::hints::super_methods(host, WINDOW, DocId(id.0), Pos::new(at.0, at.1), &name)
                .await
                .unwrap_or_default();
        }
        println!("super methods {found:?}");
        if found.is_empty() {
            tokio::time::sleep(Duration::from_secs(10)).await;
        }
    }
    assert!(found.iter().any(|(_, path, _)| path.ends_with("PaymentGateway.kt")), "{found:?}");
}
