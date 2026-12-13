//! The debug of a `gradle run` of gshop with a breakpoint in Kotlin (Main.kt) and in Java (LedgerPaymentGateway.java),
//! the way the title bar's Debug does it: Gradle starts the JVM with a waiting agent, the debugger is chosen and
//! attaches. Also the classpath build of a gutter Run of the Kotlin `main` (toolchain 17 of the build).
//! Real jdtls, kotlin-lsp and java-debug from a copy of `GPUI_CHECK_DATA` (default `/private/tmp/gpui-check/data`).
//!
//! `cargo test -p ide-gpui --test gradle_debug_e2e -- --ignored --nocapture`; `GPUI_KOTLIN_BP=0` sets no Kotlin breakpoint (java-debug), `GPUI_SETTLE=<s>` waits before the debug.

mod common;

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
    common::dir_link(&source.join("tools/kotlin-lsp"), &data.join("tools/kotlin-lsp"));
    common::dir_link(&source.join("language-server-runtimes"), &data.join("language-server-runtimes"));
    let jdks = data.join("tools/jdks");
    common::dir_link(&jdk(&source, 21), &jdks.join("temurin-21"));
    common::dir_link(&jdk(&source, 17), &jdks.join("temurin-17"));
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

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp, java-debug and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn debug_of_gradle_run_with_kotlin_and_java_breakpoints() {
    let Env { _tmp, root, host, events } = setup().await;

    // The servers import (both in the background); the Gradle build below is the first Gradle run of the copy.
    let configs = ops::run::run_configs(&host, WINDOW).await.unwrap();
    let build = configs
        .iter()
        .find(|c| c.kind == "gradle" && c.args.first().is_some_and(|a| a == "build"))
        .unwrap_or_else(|| {
            panic!("no gradle build config in {:?}", configs.iter().map(|c| &c.name).collect::<Vec<_>>())
        })
        .clone();
    let (code, output) = run_to_end(&host, build.clone(), &events).await;
    println!("gradle build exit {code:?}");
    assert_eq!(code, Some(0), "{output}");

    // #6: the gutter Run of MoneyTest runs a module task; the log names no test, the module's XML reports do.
    let mut test = build.clone();
    test.args = vec![":core:model:test".into(), "--tests".into(), "shop.core.model.MoneyTest".into()];
    test.is_test = true;
    let since = std::time::SystemTime::now();
    let (code, log) = run_to_end(&host, test.clone(), &events).await;
    assert_eq!(code, Some(0), "{log}");
    let (feed, _wake) = ide_gpui::testtree::Shared::new(&test);
    feed.lock().unwrap().push(&log);
    feed.lock().unwrap().finish(code);
    println!("test tree from the log: {:?}", feed.lock().unwrap().results.counts());
    let modules = ide_gpui::testtree::gradle_test_modules(&test, "");
    let since_ms = since.duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as f64 - 2000.0;
    let mut cases = Vec::new();
    for module in &modules {
        cases.extend(ops::run::run_test_reports(&host, WINDOW, Some(module.into()), since_ms, None).await.unwrap());
    }
    println!("XML reports of {modules:?}: {} cases", cases.len());
    feed.lock().unwrap().add_reports(cases);
    let counts = feed.lock().unwrap().results.counts();
    println!("test tree after the reports: {counts:?}");
    assert_eq!((counts.passed, counts.failed), (3, 0));

    // #2: the gutter Run of the Kotlin main resolves its classpath with a Gradle build of the app.
    let main_config: ide_run::RunConfig = {
        let mut c = build.clone();
        c.kind = "application".into();
        c.name = "main".into();
        c.command = "java".into();
        c.args = vec!["-cp".into(), "${classpath}".into(), "shop.app.MainKt".into()];
        c.cwd = Some(PathBuf::from("app").into());
        c.extras.module = Some("app".into());
        c
    };
    let resolved = ide_gpui::javarun::resolve(&host, WINDOW, &root, main_config, true).await;
    let resolved = resolved.map(|r| r.map(|r| r.info.class_paths.len()));
    println!("classpath of the Kotlin main: {resolved:?}");
    assert!(matches!(resolved, Ok(Ok(_))), "{resolved:?}");

    // Both servers have imported the build (a debug right after the start is a different case: see the notice).
    let java = "data/impl/src/main/java/shop/data/impl/TaxCalculator.java";
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let started = Instant::now();
    loop {
        let k = goto(&host, &root, kotlin, "Money(", "Money").await;
        let j = goto(&host, &root, java, "Money", "Money").await;
        if !k.is_empty() && !j.is_empty() {
            println!("servers ready after {} s: {k:?} {j:?}", started.elapsed().as_secs());
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(600), "servers not ready: {k:?} {j:?}");
        tokio::time::sleep(Duration::from_secs(10)).await;
    }

    tokio::time::sleep(Duration::from_secs(
        std::env::var("GPUI_SETTLE").ok().and_then(|v| v.parse().ok()).unwrap_or(0),
    ))
    .await;

    // #3: Debug of `gradle run`.
    let mut run = build.clone();
    run.name = "gradle run".into();
    run.args = vec!["run".into()];
    run.is_test = false;
    let script = ops::run::run_gradle_init_script(jvmagent::GRADLE_SCRIPT_NAME.into(), jvmagent::GRADLE_SCRIPT.into())
        .await
        .unwrap();
    let launch = jvmagent::launch(&run, None, Some(&script)).unwrap();
    let ports: Arc<Mutex<Vec<u16>>> = Arc::default();
    let watch = Arc::new(Mutex::new(jvmagent::PortWatch::new(None)));
    let output = Arc::new(Mutex::new(String::new()));
    let channel = ops::Channel::new({
        let (ports, watch, output) = (ports.clone(), watch.clone(), output.clone());
        move |chunk: ide_run::OutputChunk| {
            if let ide_run::OutputChunk::Stdout { text } | ide_run::OutputChunk::Stderr { text } = chunk {
                output.lock().unwrap().push_str(&text);
                ports.lock().unwrap().extend(watch.lock().unwrap().push(&text));
            }
        }
    });
    ops::run::run_start(&host, WINDOW, launch, channel, None).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(300);
    let port = loop {
        if let Some(p) = ports.lock().unwrap().first().copied() {
            break p;
        }
        assert!(Instant::now() < deadline, "no debug port: {}", output.lock().unwrap());
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    println!("JVM waits on {port}");

    let main_kt = root.join("app/src/main/kotlin/shop/app/Main.kt");
    let ledger = root.join("data/impl/src/main/java/shop/data/impl/LedgerPaymentGateway.java");
    let mut files = BTreeMap::from([(ledger.clone(), vec![bp(12)])]);
    let kotlin_bp = std::env::var("GPUI_KOTLIN_BP").map_or(true, |v| v != "0");
    if kotlin_bp {
        files.insert(main_kt.clone(), vec![bp(8)]);
    }
    let (attach, _) =
        javadebug::attach_launch(&host, WINDOW, &root, &run, port, javadebug::has_kotlin_breakpoint(&files))
            .await
            .unwrap();
    println!(
        "debugger: {} ({})",
        attach.adapter,
        attach.extra_json.as_deref().unwrap_or("").chars().take(200).collect::<String>()
    );
    let adapter = attach.adapter.clone();
    for e in events.lock().unwrap().iter() {
        if let IdeEvent::Notify { title, body, .. } = e
            && title.contains("Kotlin")
        {
            println!("  notice: {title}: {body:?}");
        }
    }
    ops::debug::debug_replace_breakpoints(&host, WINDOW, files).await.unwrap();
    let session = ops::debug::debug_start(&host, WINDOW, attach).await.unwrap();

    let mut stops = Vec::new();
    for round in 0..2 {
        let deadline = Instant::now() + Duration::from_secs(90);
        let thread = loop {
            let stopped = events
                .lock()
                .unwrap()
                .iter()
                .filter_map(|e| match e {
                    IdeEvent::Debug { event: ide_core::event::DebugEvent::Stopped { thread_id, .. }, .. } => {
                        Some(*thread_id)
                    }
                    _ => None,
                })
                .nth(round);
            if let Some(t) = stopped {
                break Some(t);
            }
            if Instant::now() > deadline {
                break None;
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        };
        let Some(thread) = thread else {
            println!("round {round}: no stop within 90 s");
            println!("  sessions: {:?}", ops::debug::debug_sessions(&host, WINDOW).map(|s| s.len()));
            for f in [&ledger, &main_kt] {
                println!("  breakpoints {}: {:?}", f.display(), ops::debug::debug_breakpoint_states(&host, f.clone()));
            }
            for e in events.lock().unwrap().iter() {
                if let IdeEvent::Debug { event, .. } = e {
                    println!("  debug event: {}", format!("{event:?}").chars().take(300).collect::<String>());
                }
            }
            println!(
                "  run output tail:\n{}",
                output.lock().unwrap().lines().rev().take(12).collect::<Vec<_>>().join("\n")
            );
            break;
        };
        let frames = ops::debug::debug_stack_trace(&host, session, thread, None).await.unwrap();
        let top = &frames[0];
        // host lines are 0-based: Main.kt:8 and LedgerPaymentGateway.java:12 are lines 9 and 13 in an editor
        let at = format!("{}:{}", top.path.as_ref().map(|p| p.0.display().to_string()).unwrap_or_default(), top.line);
        println!("round {round}: stopped at {at} frame {}", top.name);
        stops.push(at.clone());
        if at.ends_with("LedgerPaymentGateway.java:12") {
            for expr in ["amount.getCents() * 2", "amount.getCents()", "orderId"] {
                let r = ops::debug::debug_evaluate(&host, session, Some(top.id), expr.into()).await;
                println!("  evaluate `{expr}` -> {:?}", r.map(|v| v.value).map_err(|e| e.message));
            }
        }
        ops::debug::debug_resume(&host, session, thread).await.unwrap();
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    println!("stops: {stops:?}");
    let _ = ops::debug::debug_stop(&host, session).await;
    assert!(stops.iter().any(|s| s.ends_with("LedgerPaymentGateway.java:12")), "{stops:?}");
    if kotlin_bp && adapter == "kotlin-lsp" {
        assert!(stops.iter().any(|s| s.ends_with("Main.kt:8")), "{stops:?}");
    }
}

/// The gutter Run of the Kotlin `main` on a copy that was never built: the Gradle build of the run decides (not jdtls'
/// stale errors on Kotlin types), and the program runs from each module's Gradle output.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn gutter_run_of_the_kotlin_main_before_any_build() {
    let Env { _tmp, root, host, events } = setup().await;
    let configs = ops::run::run_configs(&host, WINDOW).await.unwrap();
    let mut main_config = configs.iter().find(|c| c.kind == "gradle").unwrap().clone();
    main_config.kind = "application".into();
    main_config.name = "main".into();
    main_config.command = "java".into();
    main_config.args = vec!["-cp".into(), "${classpath}".into(), "shop.app.MainKt".into()];
    main_config.cwd = Some(PathBuf::from("app").into());
    main_config.is_test = false;
    main_config.extras.module = Some("app".into());
    let resolved = ide_gpui::javarun::resolve(&host, WINDOW, &root, main_config, false).await.unwrap();
    let resolved = resolved.unwrap_or_else(|why| panic!("refused: {why}"));
    let args = resolved.config.args.join(" ");
    println!("java {args}");
    assert!(!args.contains("build/eclipse/"), "{args}");
    assert!(args.contains("feature/orders/build/classes/kotlin/main"), "{args}");
    let (code, output) = run_to_end(&host, resolved.config, &events).await;
    println!("exit {code:?}\n{output}");
    assert_eq!(code, Some(0), "{output}");
    assert!(output.contains("o-1001"), "{output}");
}

/// B36: the calls behind alt-F7 and cmd-U on a Java class that Kotlin uses and implements, as the editor makes them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn java_usages_and_super_method_as_the_editor_asks() {
    let Env { _tmp, root, host, events } = setup().await;
    let java = "data/impl/src/main/java/shop/data/impl/LedgerPaymentGateway.java";
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let deadline = Instant::now() + Duration::from_secs(420);
    while Instant::now() < deadline {
        if goto(&host, &root, kotlin, "Money(", "Money").await.iter().any(|p| p.ends_with("Money.kt")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    let configs = ops::run::run_configs(&host, WINDOW).await.unwrap();
    let build =
        configs.iter().find(|c| c.kind == "gradle" && c.args.first().is_some_and(|a| a == "build")).unwrap().clone();
    let (code, output) = run_to_end(&host, build, &events).await;
    assert_eq!(code, Some(0), "{output}");

    let info = ops::doc::doc_open(&host, WINDOW, root.join(java)).await.unwrap();
    let text = ops::doc::doc_snapshot(&host, WINDOW, info.id).await.unwrap().text;
    let at = |needle: &str, word: &str| {
        let (line, content) = text.lines().enumerate().find(|(_, l)| l.contains(needle)).unwrap();
        Pos::new(line as u32, content[..content.find(word).unwrap()].encode_utf16().count() as u32)
    };
    let doc = DocId(info.id.0);
    let (class_at, mut usages, mut supers) = (at("class LedgerPaymentGateway", "LedgerPaymentGateway"), vec![], vec![]);
    while Instant::now() < deadline {
        usages = ide_gpui::hints::references(&host, WINDOW, ide_core::RequestId::next(), doc, class_at, false)
            .await
            .map(|r| r.locations.iter().map(|l| format!("{}:{}", l.path.display(), l.range.start.line + 1)).collect())
            .unwrap_or_default();
        supers = ide_gpui::hints::super_methods(&host, WINDOW, doc, class_at, "charge")
            .await
            .map(|v| v.iter().map(|(label, ..)| label.clone()).collect())
            .unwrap_or_default();
        println!("usages {usages:?}\nsupers {supers:?}");
        if usages.iter().any(|u: &String| u.ends_with("Bootstrap.kt:6"))
            && supers.iter().any(|s: &String| s.contains("PaymentGateway.kt"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    assert!(usages.iter().any(|u| u.ends_with("Bootstrap.kt:6")), "{usages:?}");
    assert!(supers.iter().any(|s| s.contains("PaymentGateway.kt")), "{supers:?}");
}
