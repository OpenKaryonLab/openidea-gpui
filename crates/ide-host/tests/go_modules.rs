//! Add Go Module on the host: the pkg.go.dev search against a local server that counts what it is asked, and the
//! versions `go list` finds in a `file://` proxy. The tests of this binary share one process environment.

mod common;

use ide_core::RequestId;
use ide_host::ops::go_modules::{go_module_search, go_module_versions};
use ide_host::{Host, HostConfig};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn go_available() -> bool {
    std::process::Command::new("go").arg("version").output().is_ok_and(|o| o.status.success())
}

fn answer(target: &str) -> (&'static str, String) {
    let url = url::Url::parse(&format!("http://local{target}")).unwrap();
    let query = url.query_pairs().find(|(k, _)| k == "q").map(|(_, v)| v.into_owned()).unwrap_or_default();
    ASKED.lock().unwrap().push(query.clone());
    match query.as_str() {
        "boom" => ("403 Forbidden", "no".into()),
        "yaml" => (
            "200 OK",
            r#"{"items":[
                {"packagePath":"gopkg.in/yaml.v3","modulePath":"gopkg.in/yaml.v3","version":"v3.0.1","synopsis":"Package yaml"},
                {"packagePath":"gopkg.in/yaml.v3/internal","modulePath":"gopkg.in/yaml.v3","version":"v3.0.1"},
                {"packagePath":"github.com/goccy/go-yaml","modulePath":"github.com/goccy/go-yaml","version":"v1.9.0"}],
                "total":3}"#
                .into(),
        ),
        _ => ("200 OK", r#"{"items":[]}"#.into()),
    }
}

fn serve() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buffer = [0u8; 4096];
            let n = stream.read(&mut buffer).unwrap_or(0);
            let request = String::from_utf8_lossy(&buffer[..n]).into_owned();
            let target = request.split_whitespace().nth(1).unwrap_or_default().to_owned();
            let (status, body) = answer(&target);
            let reply = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(reply.as_bytes()).ok();
        }
    });
    url
}

fn proxy(dir: &Path) {
    let versions = ["v1.0.0", "v1.1.0", "v1.2.0-rc.1"];
    let at = dir.join("example.com/lib/@v");
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join("list"), versions.join("\n") + "\n").unwrap();
    for v in versions {
        std::fs::write(at.join(format!("{v}.info")), format!(r#"{{"Version":"{v}","Time":"2024-01-01T00:00:00Z"}}"#))
            .unwrap();
        std::fs::write(at.join(format!("{v}.mod")), "module example.com/lib\n\ngo 1.21\n").unwrap();
    }
}

/// The `file://` URL of a folder: `file:///C:/…` on Windows.
fn file_url(folder: &Path) -> String {
    url::Url::from_directory_path(folder).unwrap().as_str().trim_end_matches('/').to_owned()
}

/// The process environment every test relies on, set once: the search server, a `file://` proxy and a private `go`
/// configuration of its own.
fn environment() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let base = tempfile::tempdir().unwrap();
        let root = base.path().to_owned();
        std::mem::forget(base);
        proxy(&root.join("proxy"));
        let url = serve();
        // SAFETY: set before any test of this binary starts a project; nothing else reads these variables meanwhile.
        unsafe {
            std::env::set_var("OPENIDEA_GO_SEARCH_URL", url);
            std::env::set_var("OPENIDEA_SKIP_SHELL_ENV", "1");
            std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
            std::env::set_var("no_proxy", "127.0.0.1,localhost");
            std::env::set_var("GOPROXY", file_url(&root.join("proxy")));
            std::env::set_var("GOSUMDB", "off");
            std::env::set_var("GOFLAGS", "");
            std::env::set_var("GOENV", "off");
            std::env::set_var("GOTOOLCHAIN", "local");
            std::env::set_var("GOMODCACHE", root.join("mod"));
            std::env::set_var("GOPATH", root.join("gopath"));
            std::env::set_var("GOPRIVATE", "corp.example/*");
            std::env::remove_var("GONOPROXY");
            std::env::remove_var("GOWORK");
        }
    });
}

fn asked(query: &str) -> usize {
    ASKED.lock().unwrap().iter().filter(|q| *q == query).count()
}

struct Opened {
    host: Arc<Host>,
    go_mod: PathBuf,
    _dir: tempfile::TempDir,
}

/// A project of one module whose Go settings add `env`, trusted or not.
async fn open(env: &[(&str, &str)], trusted: bool) -> Opened {
    let dir = tempfile::tempdir().unwrap();
    let base = dunce::canonicalize(dir.path()).unwrap();
    let root = base.join("project");
    std::fs::create_dir_all(root.join(".openidea")).unwrap();
    std::fs::write(root.join("go.mod"), "module demo\n\ngo 1.21\n").unwrap();
    if !env.is_empty() {
        let lines: Vec<String> = env.iter().map(|(k, v)| format!("{k} = \"{v}\"")).collect();
        std::fs::write(
            root.join(".openidea/settings.toml"),
            format!("[languages.go.modules.env]\n{}\n", lines.join("\n")),
        )
        .unwrap();
    }
    let host = Arc::new(Host::new(HostConfig { local_data_dir: base.join("local"), ..common::host_config(&base) }));
    host.open_project("main", &root).unwrap();
    ide_host::ops::project::project_trust_set(&host, root.clone(), trusted, false).await.unwrap();
    Opened { host, go_mod: root.join("go.mod"), _dir: dir }
}

async fn search(project: &Opened, query: &str) -> ide_core::IdeResult<ide_host::ops::go_modules::GoModuleSearch> {
    go_module_search(&project.host, "main", query.into(), RequestId::next()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_row_per_module_and_a_failed_request_is_an_error() {
    if !go_available() {
        return;
    }
    environment();
    let project = open(&[], true).await;
    let found = search(&project, "yaml").await.unwrap();
    assert_eq!(found.refused, None);
    let modules: Vec<_> = found.hits.iter().map(|h| (h.module.as_str(), h.version.as_str(), h.private)).collect();
    assert_eq!(modules, [("gopkg.in/yaml.v3", "v3.0.1", false), ("github.com/goccy/go-yaml", "v1.9.0", false)]);
    assert_eq!(asked("yaml"), 1);
    let error = search(&project, "boom").await.unwrap_err();
    assert!(error.message.contains("403"), "{}", error.message);
    assert_eq!(search(&project, "yaml").await.unwrap().hits.len(), 2, "the next search works");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_queries_send_nothing_and_a_public_one_beside_them_does() {
    if !go_available() {
        return;
    }
    environment();
    // GOPRIVATE of the process environment.
    let project = open(&[], true).await;
    let found = search(&project, "corp.example/secret").await.unwrap();
    assert_eq!(found.refused, None);
    assert_eq!(found.hits.len(), 1);
    assert!(found.hits[0].private && found.hits[0].module == "corp.example/secret");
    let found = search(&project, "corp.example/a corp.example/b").await.unwrap();
    assert!(found.hits.is_empty() && found.refused.is_some());
    assert_eq!(asked("corp.example/secret"), 0);
    assert_eq!(asked("corp.example/a corp.example/b"), 0);

    // GOPRIVATE of the project's settings replaces it: another module of github.com is public.
    let project = open(&[("GOPRIVATE", "github.com/acme/*")], true).await;
    let found = search(&project, "github.com/spf13/cobra").await.unwrap();
    assert_eq!(found.refused, None);
    assert_eq!(asked("github.com/spf13/cobra"), 1);
    for query in ["github.com/acme/tool x", "github.com"] {
        let found = search(&project, query).await.unwrap();
        assert!(found.refused.is_some(), "{query}");
    }
    assert_eq!(asked("github.com"), 0);
    assert_eq!(asked("github.com/acme/tool x"), 0);

    let project = open(&[("GONOPROXY", "nop.example/x")], true).await;
    assert!(search(&project, "nop.example/x/y z").await.unwrap().refused.is_some());
    assert_eq!(asked("nop.example/x/y z"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn private_spellings_send_nothing_and_a_public_one_goes_out_normalised() {
    if !go_available() {
        return;
    }
    environment();
    let project = open(&[("GOPRIVATE", "github.com/acme/*")], true).await;
    for query in [
        "git@github.com:acme/secret.git",
        "ssh://git@github.com/acme/secret",
        "https://tok:x@github.com/acme/secret",
        "\"github.com/acme/secret\"",
        "github.com//acme/secret",
        "GitHub.com/acme/secret",
        "https://pkg.go.dev/github.com/acme/secret",
        "yaml github.com/acme/secret.git",
        "vendor/github.com/acme/secret",
        "~/go/pkg/mod/github.com/acme/secret@v1.2.3",
        "https://proxy.golang.org/github.com/acme/secret",
    ] {
        search(&project, query).await.unwrap();
    }
    let found = search(&project, "HTTPS://GitHub.com/spf13/Cobra.git@v1.8.0/").await.unwrap();
    assert_eq!(found.refused, None);
    let log = ASKED.lock().unwrap().clone();
    assert!(log.iter().all(|q| !q.to_lowercase().contains("secret") && !q.contains("tok")), "{log:?}");
    assert_eq!(asked("GitHub.com/spf13/Cobra"), 1, "{log:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_environment_of_the_project_decides_what_is_private() {
    if !go_available() {
        return;
    }
    environment();
    let project = open(&[], true).await;
    let root = project.go_mod.parent().unwrap().to_owned();
    ide_core::project_env::set(&root, vec![("GOPRIVATE".into(), Some("envrc.example/*".into()))]);
    let found = search(&project, "envrc.example/x y").await.unwrap();
    ide_core::project_env::remove(&root);
    assert!(found.refused.is_some(), "GOPRIVATE of .envrc applies");
    assert_eq!(asked("envrc.example/x y"), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn nothing_is_sent_when_go_cannot_say_or_forbids_it() {
    if !go_available() {
        return;
    }
    environment();
    let off = open(&[("GOPROXY", "off")], true).await;
    let found = search(&off, "offline-query").await.unwrap();
    assert!(found.refused.unwrap().contains("GOPROXY"));
    let blind = open(&[("PATH", "/nonexistent")], true).await;
    let found = search(&blind, "blind-query").await.unwrap();
    assert!(found.refused.unwrap().contains("Go environment"));
    let restricted = open(&[], false).await;
    assert!(search(&restricted, "restricted-query").await.is_err());
    let registries = open(&[], true).await;
    ide_host::ops::project::settings_set(
        &registries.host,
        "main",
        ide_workspace::SettingsScope::Global,
        "toolDownloads.configuredRegistriesOnly".into(),
        "true".into(),
    )
    .unwrap();
    assert!(search(&registries, "registry-query").await.unwrap().refused.is_some());
    for query in ["offline-query", "blind-query", "restricted-query", "registry-query"] {
        assert_eq!(asked(query), 0, "{query}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn versions_come_newest_first_and_a_pre_release_is_not_preselected() {
    if !go_available() {
        return;
    }
    environment();
    let project = open(&[], true).await;
    let found =
        go_module_versions(&project.host, "main", "example.com/lib".into(), project.go_mod.clone(), RequestId::next())
            .await
            .unwrap();
    assert_eq!(found.versions, ["v1.2.0-rc.1", "v1.1.0", "v1.0.0"]);
    assert_eq!(found.preselected.as_deref(), Some("v1.1.0"));
    for module in ["-u", "a b", "a@v1.0.0"] {
        let bad = go_module_versions(&project.host, "main", module.into(), project.go_mod.clone(), RequestId::next());
        assert!(bad.await.is_err(), "{module}");
    }
    let elsewhere = project.go_mod.with_file_name("go.work");
    let bad = go_module_versions(&project.host, "main", "example.com/lib".into(), elsewhere, RequestId::next());
    assert!(bad.await.is_err());
    let restricted = open(&[], false).await;
    let refused = go_module_versions(
        &restricted.host,
        "main",
        "example.com/lib".into(),
        restricted.go_mod.clone(),
        RequestId::next(),
    );
    assert!(refused.await.is_err());
}
