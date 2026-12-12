//! The order a user meets on a Gradle project whose toolchain JDK is not installed yet: the Java and Kotlin
//! imports fail, the JDK is installed, the servers import again without anything else done, and navigation into
//! Kotlin works from Java and from Kotlin. Real jdtls and kotlin-lsp from an app data folder (a copy of
//! `GPUI_CHECK_DATA`; the tools it holds are copied or linked, nothing is written into it).
//!
//! `cargo test -p ide-host --test gradle_toolchain_e2e -- --ignored --nocapture`, with `GPUI_CHECK_DATA`
//! (default `/private/tmp/gpui-check/data`) holding `tools/{jdtls,kotlin-lsp,java-debug,lombok}`,
//! `tools/jdks/temurin-21*` and `temurin-17*`, `language-server-runtimes` and the bundle jars, and
//! `GPUI_CHECK_PROJECT` (default `/private/tmp/gpui-check/projects.orig/gshop`).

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

struct Fixture {
    source: PathBuf,
    jdks: PathBuf,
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
    std::os::unix::fs::symlink(source.join("tools/kotlin-lsp"), data.join("tools/kotlin-lsp")).unwrap();
    std::os::unix::fs::symlink(source.join("language-server-runtimes"), data.join("language-server-runtimes")).unwrap();
    let jdks = data.join("tools/jdks");
    std::os::unix::fs::symlink(jdk(&source, 21), jdks.join("temurin-21")).unwrap();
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
    assert!(seen.contains(&21) && !seen.contains(&17), "the machine has a JDK 17 of its own: {seen:?}");

    let events: Arc<Mutex<Vec<IdeEvent>>> = Arc::default();
    let host = Arc::new(Host::new(HostConfig {
        sink_for: Box::new({
            let events = events.clone();
            move |_| {
                let events = events.clone();
                Arc::new(move |e: IdeEvent| events.lock().unwrap().push(e))
            }
        }),
        ..common::host_config(&app)
    }));
    host.trust.decide(&root, true, false).unwrap();
    host.open_project(WINDOW, &root).unwrap();
    let tmp = if keep {
        std::mem::forget(tmp);
        None
    } else {
        Some(tmp)
    };
    Fixture { source, jdks, root, host, events, _tmp: tmp }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs jdtls, kotlin-lsp and two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn the_servers_import_again_when_the_toolchain_jdk_is_installed() {
    let Fixture { source, jdks, root, host, events, .. } = start().await;
    // 1. Only JDK 21: the toolchain 17 the build asks for is missing, both imports fail.
    let java = "data/impl/src/main/java/shop/data/impl/TaxCalculator.java";
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(150) {
        let _ = goto(&host, &root, java, "Money", "Money").await;
        let _ = goto(&host, &root, kotlin, "Money(", "Money").await;
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    for e in events.lock().unwrap().iter() {
        let text = format!("{e:?}");
        if ["toolchain", "Java installation", "not a Java project", "import"].iter().any(|w| text.contains(w)) {
            println!("  event: {}", text.chars().take(400).collect::<String>());
        }
    }
    for s in ops::lsp::lsp_servers(&host, WINDOW).unwrap() {
        println!("  server {} {:?}", s.name, s.status);
    }
    let (k, j) =
        (goto(&host, &root, kotlin, "Money(", "Money").await, goto(&host, &root, java, "Money", "Money").await);
    println!("without JDK 17: Kotlin Definition {k:?}, Java Definition {j:?}");
    assert!(k.is_empty() && j.is_empty(), "navigation worked without the toolchain JDK");

    // 2. JDK 17 becomes visible the way Download JDK does it, and the servers are told.
    std::os::unix::fs::symlink(jdk(&source, 17), jdks.join("temurin-17")).unwrap();
    let seen: Vec<u32> = ide_sdk::java::rescan_jdks().iter().map(|j| j.major).collect();
    println!("JDKs visible after the install: {seen:?}");
    for project in host.projects() {
        project.lsp.reconfigure().await;
    }

    // 3. Kotlin resolves inside the module, then Gradle builds (the app's own run path) and Java sees Kotlin.
    let deadline = Instant::now() + Duration::from_secs(420);
    let mut kotlin_to = Vec::new();
    while Instant::now() < deadline {
        kotlin_to = goto(&host, &root, kotlin, "Money(", "Money").await;
        if kotlin_to.iter().any(|p| p.ends_with("Money.kt")) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    println!("kotlin-lsp Definition of Money in MoneyTest.kt: {kotlin_to:?}");
    assert!(kotlin_to.iter().any(|p| p.ends_with("Money.kt")), "{kotlin_to:?}");

    let configs = ops::run::run_configs(&host, WINDOW).await.unwrap();
    let build = configs
        .iter()
        .find(|c| c.kind == "gradle" && c.args.first().is_some_and(|a| a == "build"))
        .unwrap_or_else(|| {
            panic!("no gradle build config in {:?}", configs.iter().map(|c| &c.name).collect::<Vec<_>>())
        })
        .clone();
    let out = Arc::new(Mutex::new(String::new()));
    let sink = out.clone();
    // Broken.kt is a deliberate error of the fixture: the build runs without it, as the screen check did.
    let _ =
        std::fs::write(root.join("feature/billing/src/main/kotlin/shop/billing/Broken.kt"), "package shop.billing\n");
    let channel = ops::Channel::new(move |chunk: ide_run::OutputChunk| {
        if let ide_run::OutputChunk::Stdout { text } | ide_run::OutputChunk::Stderr { text } = chunk {
            sink.lock().unwrap().push_str(&text);
        }
    });
    ops::run::run_start(&host, WINDOW, build, channel, None).await.unwrap();
    let deadline = Instant::now() + Duration::from_secs(420);
    while Instant::now() < deadline && !events.lock().unwrap().iter().any(|e| matches!(e, IdeEvent::RunExited { .. })) {
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
    let exit = events.lock().unwrap().iter().find_map(|e| match e {
        IdeEvent::RunExited { code, .. } => Some(*code),
        _ => None,
    });
    let output = out.lock().unwrap().clone();
    println!(
        "gradle build exit {exit:?}; last lines:\n{}",
        output.lines().rev().take(6).collect::<Vec<_>>().join("\n")
    );
    assert_eq!(exit, Some(Some(0)), "{output}");

    let tax = root.join(java);
    let unresolved = || -> Option<Vec<String>> {
        events.lock().unwrap().iter().rev().find_map(|e| match e {
            IdeEvent::Diagnostics { path, source, items } if **path == *tax && source == "jdtls" => {
                Some(items.iter().map(|d| d.message.clone()).filter(|m| m.contains("cannot be resolved")).collect())
            }
            _ => None,
        })
    };
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut java_to = Vec::new();
    while Instant::now() < deadline {
        let _ = goto(&host, &root, java, "Money", "Money").await;
        java_to = goto(&host, &root, java, "Money", "Money").await;
        if unresolved().is_some_and(|u| u.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    println!(
        "jdtls Definition of Money in TaxCalculator.java: {java_to:?}; unresolved diagnostics: {:?}",
        unresolved()
    );
    assert!(unresolved().is_some_and(|u| u.is_empty()), "Java does not see the Kotlin class");
    let untracked: Vec<_> =
        std::fs::read_dir(root.join("core/model")).unwrap().flatten().map(|e| e.file_name()).collect();
    println!("core/model entries: {untracked:?}");
    assert!(!untracked.iter().any(|n| n == "bin"), "jdtls wrote bin/");
}

/// `%cpu cputime pid` of the kotlin-lsp JVMs started by this test process.
fn kotlin_cpu() -> String {
    let out = std::process::Command::new("ps").args(["-A", "-o", "pid=,ppid=,%cpu=,time=,command="]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let rows: Vec<Vec<&str>> =
        text.lines().map(|l| l.split_whitespace().collect()).filter(|r: &Vec<&str>| r.len() > 4).collect();
    let id = |r: &Vec<&str>, i: usize| r[i].parse::<u32>().unwrap_or(0);
    let mut mine = vec![std::process::id()];
    loop {
        let more: Vec<u32> =
            rows.iter().filter(|r| mine.contains(&id(r, 1)) && !mine.contains(&id(r, 0))).map(|r| id(r, 0)).collect();
        if more.is_empty() {
            break;
        }
        mine.extend(more);
    }
    rows.iter()
        .filter(|r| {
            mine.contains(&id(r, 0))
                && r[4..].iter().any(|w| w.contains("kotlin-server") || w.contains("intellij"))
                && !r[4..].iter().any(|w| w.contains("Daemon"))
        })
        .map(|r| format!("{}% {} pid {}", r[2], r[3], r[0]))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn pos_of(text: &str, line_has: &str, word: &str, extra: usize) -> Pos {
    let (line, content) = text.lines().enumerate().find(|(_, l)| l.contains(line_has)).unwrap();
    let col = content.find(word).unwrap() + extra;
    Pos::new(line as u32, content[..col].encode_utf16().count() as u32)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs kotlin-lsp, two JDKs from GPUI_CHECK_DATA, Gradle's cache and minutes"]
async fn kotlin_lsp_answers_implementations_usages_and_completion_after_the_jdk_install() {
    let Fixture { source, jdks, root, host, .. } = start().await;
    let with_jdtls = std::env::var_os("GPUI_WITH_JDTLS").is_some();
    let kotlin = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(if with_jdtls { 100 } else { 40 }) {
        let _ = goto(&host, &root, kotlin, "Money(", "Money").await;
        if with_jdtls {
            let _ =
                goto(&host, &root, "data/impl/src/main/java/shop/data/impl/TaxCalculator.java", "Money", "Money").await;
        }
        tokio::time::sleep(Duration::from_secs(10)).await;
    }
    println!("bin dirs before JDK 17 exists: {}", bin_dirs(&root));
    std::os::unix::fs::symlink(jdk(&source, 17), jdks.join("temurin-17")).unwrap();
    ide_sdk::java::rescan_jdks();
    for project in host.projects() {
        project.lsp.reconfigure().await;
    }
    let installed = Instant::now();
    let mut resolved = None;
    while installed.elapsed() < Duration::from_secs(420) {
        if goto(&host, &root, kotlin, "Money(", "Money").await.iter().any(|p| p.ends_with("Money.kt")) {
            resolved = Some(installed.elapsed());
            break;
        }
        println!("  +{:>3}s cpu {}", installed.elapsed().as_secs(), kotlin_cpu());
        if with_jdtls {
            let _ =
                goto(&host, &root, "data/impl/src/main/java/shop/data/impl/TaxCalculator.java", "Money", "Money").await;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    println!("Definition resolved {resolved:?} after the install; cpu {}", kotlin_cpu());
    assert!(resolved.is_some());

    let api = "data/api/src/main/kotlin/shop/data/api/PaymentGateway.kt";
    let info = ops::doc::doc_open(&host, WINDOW, root.join(api)).await.unwrap();
    let text = ops::doc::doc_snapshot(&host, WINDOW, info.id).await.unwrap().text;
    let at = pos_of(&text, "interface PaymentGateway", "PaymentGateway", 2);
    let main = ops::doc::doc_open(&host, WINDOW, root.join("app/src/main/kotlin/shop/app/Main.kt")).await.unwrap();
    let main_text = ops::doc::doc_snapshot(&host, WINDOW, main.id).await.unwrap().text;
    let in_main = pos_of(&main_text, "OrderLine(", "Money(", 3);

    if std::env::var_os("GPUI_LENS_LOAD").is_some() {
        lens_load(&host, &root).await;
    }
    if std::env::var_os("GPUI_GUTTER_LOAD").is_some() {
        let bulk = tokio::spawn({
            let (host, root) = (host.clone(), root.clone());
            async move { gutter_load(&host, &root).await }
        });
        tokio::time::sleep(Duration::from_secs(3)).await;
        let t = Instant::now();
        let user = ops::lsp::lsp_goto_implementation(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            DocId(info.id.0),
            at,
            ops::Channel::new(|_: Vec<ide_core::Location>| {}),
        )
        .await;
        println!(
            "user Implementations right after the gutter load: {} ms {:?}; cpu {}",
            t.elapsed().as_millis(),
            user.as_ref().map(|l| l.len()).map_err(|e| e.to_string()),
            kotlin_cpu()
        );
        let t = Instant::now();
        let refs = ops::lsp::lsp_references(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            DocId(info.id.0),
            at,
            true,
            false,
            false,
            ops::Channel::new(|_: ide_lsp::types::References| {}),
        )
        .await;
        println!(
            "user references while the gutter load runs: {} ms {:?}",
            t.elapsed().as_millis(),
            refs.map(|r| r.locations.len()).map_err(|e| e.to_string())
        );
        bulk.await.unwrap();
    }
    let settled = Instant::now();
    let mut ok = false;
    for round in 0..40 {
        let t = Instant::now();
        let impls = ops::lsp::lsp_goto_implementation(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            DocId(info.id.0),
            at,
            ops::Channel::new(|_: Vec<ide_core::Location>| {}),
        )
        .await;
        let impl_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let refs = ops::lsp::lsp_references(
            &host,
            WINDOW,
            ide_core::RequestId::next(),
            DocId(info.id.0),
            at,
            true,
            false,
            false,
            ops::Channel::new(|_: ide_lsp::types::References| {}),
        )
        .await;
        let refs_ms = t.elapsed().as_millis();
        let t = Instant::now();
        let comp =
            ops::lsp::lsp_completion(&host, WINDOW, ide_core::RequestId::next(), DocId(main.id.0), in_main, None).await;
        let comp_ms = t.elapsed().as_millis();
        let names = |l: &[ide_core::Location]| {
            l.iter().map(|l| l.path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        let impl_found = impls.as_ref().map(|l| names(l)).map_err(|e| e.to_string());
        let refs_found = refs.as_ref().map(|r| r.locations.len()).map_err(|e| e.to_string());
        let comp_found = comp
            .as_ref()
            .map(|c| (c.items.len(), c.items.iter().any(|i| i.label.starts_with("Money"))))
            .map_err(|e| e.to_string());
        println!(
            "round {round} at +{}s: implementation {impl_ms} ms {impl_found:?}; references {refs_ms} ms {refs_found:?}; completion {comp_ms} ms {comp_found:?}; cpu {}",
            installed.elapsed().as_secs(),
            kotlin_cpu()
        );
        if impl_found.as_ref().is_ok_and(|n| n.len() >= 2)
            && refs_found.as_ref().is_ok_and(|n| *n >= 4)
            && comp_found.is_ok_and(|c| c.1)
        {
            ok = true;
            break;
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    println!("answers took {} s after Definition worked; cpu {}", settled.elapsed().as_secs(), kotlin_cpu());
    for i in 0..9 {
        tokio::time::sleep(Duration::from_secs(10)).await;
        println!("idle +{}s cpu {} bin dirs {}", (i + 1) * 10, kotlin_cpu(), bin_dirs(&root));
    }
    assert!(ok);
}

/// What the editor's usage lens does: every declaration of every open Kotlin file asks for its references.
async fn lens_load(host: &Arc<Host>, root: &Path) {
    let started = Instant::now();
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if path.is_dir() && !["build", ".git", ".gradle", "bin"].contains(&name.as_str()) {
                stack.push(path);
            } else if name.ends_with(".kt") || name.ends_with(".java") {
                files.push(path);
            }
        }
    }
    let mut asked = 0;
    let mut slowest = 0;
    for path in &files {
        let info = ops::doc::doc_open(host, WINDOW, path.clone()).await.unwrap();
        let text = ops::doc::doc_snapshot(host, WINDOW, info.id).await.unwrap().text;
        let mut jobs = Vec::new();
        for (line, content) in text.lines().enumerate() {
            let t = content.trim_start();
            for kw in ["class ", "interface ", "fun ", "object "] {
                if let Some(at) = t.find(kw)
                    && at < 40
                {
                    let col = content.len() - t.len() + at + kw.len();
                    jobs.push(Pos::new(line as u32, col as u32));
                    break;
                }
            }
        }
        for chunk in jobs.chunks(4) {
            let t = Instant::now();
            let all = chunk.iter().map(|pos| {
                ops::lsp::lsp_references(
                    host,
                    WINDOW,
                    ide_core::RequestId::next(),
                    DocId(info.id.0),
                    *pos,
                    false,
                    false,
                    false,
                    ops::Channel::new(|_: ide_lsp::types::References| {}),
                )
            });
            let done = futures::future::join_all(all).await;
            asked += done.len();
            slowest = slowest.max(t.elapsed().as_millis());
        }
    }
    println!(
        "lens load: {} files, {asked} references requests in {} s, slowest chunk {slowest} ms, cpu {}",
        files.len(),
        started.elapsed().as_secs(),
        kotlin_cpu()
    );
}

/// What the implementation gutter does at open: up to 100 declarations of each open file in one batch, files side by side.
async fn gutter_load(host: &Arc<Host>, root: &Path) {
    let started = Instant::now();
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if path.is_dir() && !["build", ".git", ".gradle", "bin"].contains(&name.as_str()) {
                stack.push(path);
            } else if name.ends_with(".kt") {
                files.push(path);
            }
        }
    }
    let one = |path: PathBuf| {
        let host = host.clone();
        async move {
            let info = ops::doc::doc_open(&host, WINDOW, path).await.unwrap();
            let text = ops::doc::doc_snapshot(&host, WINDOW, info.id).await.unwrap().text;
            let mut positions = Vec::new();
            for (line, content) in text.lines().enumerate() {
                let t = content.trim_start();
                for kw in ["class ", "interface ", "fun ", "object "] {
                    if let Some(at) = t.find(kw)
                        && at < 40
                    {
                        positions.push(Pos::new(line as u32, (content.len() - t.len() + at + kw.len()) as u32));
                        break;
                    }
                }
            }
            let n = positions.len();
            let _ =
                ops::lsp::lsp_implementations(&host, WINDOW, ide_core::RequestId::next(), DocId(info.id.0), positions)
                    .await;
            n
        }
    };
    let asked: usize = futures::future::join_all(files.iter().cloned().map(one)).await.into_iter().sum();
    println!(
        "gutter load: {} files, {asked} implementation requests in {} s, cpu {}",
        files.len(),
        started.elapsed().as_secs(),
        kotlin_cpu()
    );
}

fn bin_dirs(root: &Path) -> usize {
    ["app", "core/model", "core/util", "data/api", "data/impl", "feature/billing", "build-logic"]
        .iter()
        .filter(|m| root.join(m).join("bin").exists())
        .count()
}
