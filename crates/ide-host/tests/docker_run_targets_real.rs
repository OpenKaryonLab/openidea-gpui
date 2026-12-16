//! Docker and Compose run targets against a real daemon. Ignored by default:
//! `OPENIDEA_DOCKER_TEST_DIR` names an empty folder the daemon can bind-mount
//! (on this machine, or at the same path in a VM such as OrbStack's), and
//! `docker` with the Compose plugin must be on `PATH`.
#![cfg(unix)]

mod common;

use ide_host::{Host, ops};
use ide_run::{OutputChunk, RunConfig};
use parking_lot::Mutex;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

fn host(base: &Path) -> Arc<Host> {
    Arc::new(Host::new(common::host_config(base)))
}

fn config(id: &str, target: &str, root: &Path, args: &[&str]) -> RunConfig {
    RunConfig {
        id: id.into(),
        name: id.into(),
        kind: "python".into(),
        command: root.join(".venv/bin/python").to_string_lossy().into_owned(),
        args: args.iter().map(|a| a.to_string()).collect(),
        cwd: None,
        env: BTreeMap::from([("GREETING".to_owned(), "hello".to_owned())]),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: ide_run::RunExtras { target: Some(target.into()), ..Default::default() },
    }
}

type Output = Arc<Mutex<String>>;

async fn start(host: &Host, config: RunConfig) -> (ide_core::RunId, Output) {
    let out: Output = Arc::default();
    let sink = out.clone();
    let info = ops::run::run_start(
        host,
        "main",
        config,
        ide_host::ops::Channel::new(move |chunk| match chunk {
            OutputChunk::Stdout { text } | OutputChunk::Stderr { text } | OutputChunk::System { text } => {
                sink.lock().push_str(&text)
            }
        }),
        None,
    )
    .await
    .unwrap();
    (info.id, out)
}

async fn finished(out: &Output, secs: u64) -> String {
    for _ in 0..secs * 10 {
        if out.lock().contains("Process finished") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    out.lock().clone()
}

fn containers(label: &str) -> String {
    let out = Command::new("docker").args(["ps", "--all", "--quiet", "--filter", label]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker daemon and OPENIDEA_DOCKER_TEST_DIR"]
async fn runs_in_docker_and_compose_containers() {
    let root = PathBuf::from(std::env::var("OPENIDEA_DOCKER_TEST_DIR").expect("OPENIDEA_DOCKER_TEST_DIR"));
    let root = dunce::canonicalize(root).unwrap();
    let name = root.file_name().unwrap().to_string_lossy().into_owned();
    std::fs::write(
        root.join("main.py"),
        "import os\nprint('cwd=' + os.getcwd())\nprint('GREETING=' + os.environ['GREETING'])\n\
         open('out.txt', 'w').write('ok')\n",
    )
    .unwrap();
    std::fs::write(
        root.join("compose.yaml"),
        "services:\n  app:\n    image: python:3.12-alpine\n    volumes:\n      - .:/app\n",
    )
    .unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = host(state.path());
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    let targets = serde_json::json!([
        { "kind": "docker", "id": "py", "name": "Python", "image": "python:3.12-alpine" },
        { "kind": "compose", "id": "app", "name": "Compose", "service": "app" },
    ]);
    ops::project::set_settings(
        &host,
        "main",
        ide_workspace::settings::SettingsScope::Project,
        "runTargets",
        &targets.to_string(),
    )
    .unwrap();

    let (_, out) = start(&host, config("docker-main", "py", &root, &[&root.join("main.py").to_string_lossy()])).await;
    let out = finished(&out, 120).await;
    assert!(out.contains(&format!("cwd=/workspaces/{name}")), "{out}");
    assert!(out.contains("GREETING=hello") && out.contains("exit code 0"), "{out}");
    let written = root.join("out.txt");
    assert_eq!(std::fs::read_to_string(&written).unwrap(), "ok");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let (file, folder) = (std::fs::metadata(&written).unwrap(), std::fs::metadata(&root).unwrap());
        assert_eq!((file.uid(), file.gid()), (folder.uid(), folder.gid()), "written as the folder's owner");
    }
    std::fs::remove_file(&written).unwrap();
    assert_eq!(containers("label=openidea.run=docker-main"), "", "removed when the run ends");

    let (_, out) = start(&host, config("compose-main", "app", &root, &["main.py"])).await;
    let out = finished(&out, 120).await;
    assert!(out.contains("cwd=/app") && out.contains("GREETING=hello") && out.contains("exit code 0"), "{out}");
    std::fs::remove_file(&written).unwrap();

    // Stop: `docker stop` ends the container; `--rm` removes it.
    let (id, out) =
        start(&host, config("sleep", "py", &root, &["-c", "print('up', flush=True); import time; time.sleep(600)"]))
            .await;
    for _ in 0..600 {
        if out.lock().contains("up\n") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_ne!(containers("label=openidea.run=sleep"), "", "{}", out.lock());
    ops::run::run_stop(&host, "main", id).unwrap();
    let out = finished(&out, 30).await;
    assert!(out.contains(" stop openidea-sleep-"), "{out}");
    for _ in 0..100 {
        if containers("label=openidea.run=sleep").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(containers("label=openidea.run=sleep"), "", "{out}");
    Command::new("docker").args(["compose", "down"]).current_dir(&root).status().unwrap();
}

/// A debug adapter connection: just enough DAP to drive debugpy.
struct Dap {
    reader: std::io::BufReader<std::net::TcpStream>,
    writer: std::net::TcpStream,
    seq: i64,
}

impl Dap {
    fn connect(address: &str) -> Self {
        let stream = std::net::TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        Self { reader: std::io::BufReader::new(stream.try_clone().unwrap()), writer: stream, seq: 0 }
    }

    fn send(&mut self, command: &str, arguments: serde_json::Value) {
        use std::io::Write;
        self.seq += 1;
        let body = serde_json::json!({"seq": self.seq, "type": "request", "command": command, "arguments": arguments})
            .to_string();
        write!(self.writer, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    fn read(&mut self) -> serde_json::Value {
        use std::io::{BufRead, Read};
        let mut length = 0;
        loop {
            let mut line = String::new();
            assert!(self.reader.read_line(&mut line).unwrap() > 0, "the adapter closed the connection");
            let line = line.trim();
            if line.is_empty() {
                break;
            }
            if let Some(n) = line.strip_prefix("Content-Length:") {
                length = n.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        self.reader.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// Reads until a message of `kind` (`"response"` / `"event"`) named `name`.
    fn wait(&mut self, kind: &str, name: &str) -> serde_json::Value {
        loop {
            let m = self.read();
            let key = if kind == "event" { "event" } else { "command" };
            if m["type"] == kind && m[key] == name {
                return m;
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker daemon, OPENIDEA_DOCKER_TEST_DIR, and pip to fetch debugpy"]
async fn debugs_python_in_a_container() {
    let root = PathBuf::from(std::env::var("OPENIDEA_DOCKER_TEST_DIR").expect("OPENIDEA_DOCKER_TEST_DIR"));
    // A project of its own: the other test may run at the same time.
    let root = dunce::canonicalize(root).unwrap().join("debug");
    std::fs::create_dir_all(&root).unwrap();
    let name = "debug";
    let main = root.join("main.py");
    std::fs::write(&main, "import os\nvalue = os.environ['GREETING']\nprint('value=' + value)\n").unwrap();
    // The IDE's state must be where the daemon can mount it (the bootstrap, the debugpy copy).
    let state = root.join(".state");
    let host = host(&state);
    // The IDE's copy, installed like the Tools page does (`ide_tools` `PipTarget`): the image has no debugpy.
    let lib = host.data_dir.join("tools/debugpy/lib");
    let pip = Command::new("python3")
        .args(["-m", "pip", "install", "--quiet", "--no-deps", "--target"])
        .arg(&lib)
        .args(["--only-binary=:all:", "--platform", "any", "--implementation", "py", "debugpy"])
        .status()
        .unwrap();
    assert!(pip.success());
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    let targets =
        serde_json::json!([{ "kind": "docker", "id": "py", "name": "Python", "image": "python:3.12-alpine" }]);
    ops::project::set_settings(
        &host,
        "main",
        ide_workspace::settings::SettingsScope::Project,
        "runTargets",
        &targets.to_string(),
    )
    .unwrap();

    let mut debug = config("debug-main", "py", &root, &[&main.to_string_lossy()]);
    debug.debug_adapter = Some("debugpy".into());
    debug.extras.params.insert("targetDebug".into(), "true".into());
    let (_, out) = start(&host, debug).await;
    let mut ready = None;
    for _ in 0..1200 {
        ready = out
            .lock()
            .lines()
            .find_map(|l| l.trim().strip_prefix(ide_remote::docker::DEBUG_READY).map(|rest| rest.to_owned()));
        if ready.is_some() || out.lock().contains("Process finished") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let ready = ready.unwrap_or_else(|| panic!("{}", out.lock()));
    let (port, folder) = ready.split_once(", project folder ").unwrap();
    assert_eq!(folder, format!("/workspaces/{name}"));
    let address = format!("{}:{port}", std::env::var("OPENIDEA_DOCKER_TEST_HOST").unwrap_or("127.0.0.1".into()));

    // Attach with the project mapped, stop at a breakpoint set on the local file, continue.
    let local = main.to_string_lossy().into_owned();
    let root_str = root.to_string_lossy().into_owned();
    let folder = folder.to_owned();
    let stopped_at = tokio::task::spawn_blocking(move || {
        let mut dap = Dap::connect(&address);
        dap.send(
            "initialize",
            serde_json::json!({"adapterID": "debugpy", "pathFormat": "path", "linesStartAt1": true}),
        );
        dap.wait("response", "initialize");
        dap.send(
            "attach",
            serde_json::json!({"justMyCode": true, "pathMappings": [{"localRoot": root_str, "remoteRoot": folder}]}),
        );
        dap.wait("event", "initialized");
        dap.send("setBreakpoints", serde_json::json!({"source": {"path": local}, "breakpoints": [{"line": 3}]}));
        let set = dap.wait("response", "setBreakpoints");
        assert_eq!(set["body"]["breakpoints"][0]["verified"], true, "{set}");
        dap.send("configurationDone", serde_json::json!({}));
        let stopped = dap.wait("event", "stopped");
        let thread = stopped["body"]["threadId"].clone();
        dap.send("stackTrace", serde_json::json!({"threadId": thread}));
        let frame = dap.wait("response", "stackTrace")["body"]["stackFrames"][0].clone();
        dap.send("continue", serde_json::json!({"threadId": thread}));
        dap.wait("response", "continue");
        (stopped["body"]["reason"].clone(), frame["source"]["path"].clone(), frame["line"].clone())
    })
    .await
    .unwrap();
    assert_eq!(stopped_at.0, "breakpoint");
    assert_eq!(stopped_at.1, main.to_string_lossy().as_ref(), "the container's path maps back to the project");
    assert_eq!(stopped_at.2, 3);
    let out = finished(&out, 60).await;
    assert!(out.contains("value=hello") && out.contains("exit code 0"), "{out}");
    assert_eq!(containers("label=openidea.run=debug-main"), "", "removed when the run ends");
    std::fs::remove_dir_all(&root).unwrap();
}

const GO_MAIN: &str = "package main\n\nimport (\n\t\"fmt\"\n\t\"os\"\n\t\"time\"\n)\n\n\
    func work(args []string) string {\n\tmsg := fmt.Sprintf(\"mode=%s args=%v env=%s\", mode, args, os.Getenv(\"FOO\"))\n\
    \treturn msg\n}\n\nfunc main() {\n\tout := work(os.Args[1:])\n\tfmt.Println(out)\n\ttime.Sleep(600 * time.Second)\n}\n";
const GO_TEST: &str = "package main\n\nimport \"testing\"\n\nfunc TestOrders(t *testing.T) {\n\
    \tif work([]string{\"x\"}) == \"\" {\n\t\tt.Fatal(\"empty\")\n\t}\n}\n\n\
    func TestOther(t *testing.T) { t.Fatal(\"must not run\") }\n";
/// The line of `GO_MAIN` that returns `msg`.
const GO_BREAK: u32 = 10;
/// The line of `GO_TEST` that calls `work`.
const GO_TEST_BREAK: u32 = 6;

/// A Go module one folder below the project root, whose name has a space; `mode` depends on the `dbg` tag.
fn write_go_project(root: &Path) {
    let svc = root.join("svc");
    std::fs::create_dir_all(&svc).unwrap();
    std::fs::write(svc.join("go.mod"), "module example.com/svc\n\ngo 1.22\n").unwrap();
    std::fs::write(svc.join("main.go"), GO_MAIN).unwrap();
    std::fs::write(svc.join("main_test.go"), GO_TEST).unwrap();
    std::fs::write(svc.join("tagged.go"), "//go:build dbg\n\npackage main\n\nconst mode = \"dbg\"\n").unwrap();
    std::fs::write(svc.join("untagged.go"), "//go:build !dbg\n\npackage main\n\nconst mode = \"plain\"\n").unwrap();
}

fn go_config(id: &str, target: &str, root: &Path, args: &[&str]) -> RunConfig {
    RunConfig {
        kind: "go".into(),
        command: "go".into(),
        cwd: Some(root.join("svc").into()),
        env: BTreeMap::from([("FOO".to_owned(), "bar".to_owned())]),
        debug_adapter: Some("delve".into()),
        extras: ide_run::RunExtras {
            target: Some(target.into()),
            params: BTreeMap::from([("targetDebug".to_owned(), "true".to_owned())]),
            ..Default::default()
        },
        ..config(id, target, root, args)
    }
}

/// Waits for the project folder and Delve's port in the run's output, as the IDE does.
async fn delve_address(out: &Output) -> (String, u16) {
    for _ in 0..1200 {
        let text = out.lock().clone();
        let folder =
            text.lines().find_map(|l| l.strip_prefix(ide_remote::delve::GO_DEBUG_FOLDER)).map(|f| f.trim().to_owned());
        let port = text
            .lines()
            .find_map(|l| l.split_once("API server listening at: "))
            .and_then(|(_, a)| a.rsplit(':').next()?.trim().parse().ok());
        if let (Some(folder), Some(port)) = (folder, port) {
            return (folder, port);
        }
        if text.contains("Process finished") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("Delve did not start: {}", out.lock());
}

/// Attaches as the IDE does (`mode: remote`, the local root mapped to the project folder on the target), sets a
/// breakpoint on the local `main.go` and waits for it. The top frame and the arguments the program got are returned
/// with the connection, which stays open.
async fn debug_stop(out: &Output, root: &Path, file: &str, line: u32) -> (Dap, serde_json::Value, String) {
    let (folder, port) = delve_address(out).await;
    let main = root.join(file).to_string_lossy().into_owned();
    let local = root.to_string_lossy().into_owned();
    tokio::task::spawn_blocking(move || {
        let mut dap = Dap::connect(&format!("127.0.0.1:{port}"));
        dap.send("initialize", serde_json::json!({"adapterID": "go", "pathFormat": "path", "linesStartAt1": true}));
        dap.wait("response", "initialize");
        dap.send("attach", serde_json::json!({"mode": "remote", "substitutePath": [{"from": local, "to": folder}]}));
        dap.wait("event", "initialized");
        dap.send("setBreakpoints", serde_json::json!({"source": {"path": main}, "breakpoints": [{"line": line}]}));
        let set = dap.wait("response", "setBreakpoints");
        assert_eq!(set["body"]["breakpoints"][0]["verified"], true, "{set}");
        dap.send("configurationDone", serde_json::json!({}));
        let stopped = dap.wait("event", "stopped");
        dap.send("stackTrace", serde_json::json!({"threadId": stopped["body"]["threadId"], "levels": 4}));
        let frames = dap.wait("response", "stackTrace")["body"]["stackFrames"].clone();
        dap.send("scopes", serde_json::json!({"frameId": frames[0]["id"]}));
        let scopes = dap.wait("response", "scopes");
        dap.send(
            "variables",
            serde_json::json!({"variablesReference": scopes["body"]["scopes"][0]["variablesReference"]}),
        );
        let variables = dap.wait("response", "variables")["body"]["variables"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["value"].as_str().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
            .join(" ");
        (dap, frames, variables)
    })
    .await
    .unwrap()
}

async fn gone(label: &str, out: &Output) {
    for _ in 0..300 {
        if containers(label).is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the container of {label} is still there: {}", out.lock());
}

fn running(name: &str) -> bool {
    let out = Command::new("docker").args(["inspect", "--format", "{{.State.Running}}", name]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim() == "true"
}

/// Debug starts a Go package and one test under Delve in a new container of a Docker or Compose target; the
/// breakpoint set in the local file is hit and the frames and variables are read. Stop removes this container only.
/// The image (`OPENIDEA_GO_DEBUG_IMAGE`) has Go and `dlv`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires a Docker daemon, OPENIDEA_DOCKER_TEST_DIR and OPENIDEA_GO_DEBUG_IMAGE (an image with Go and dlv)"]
async fn debugs_go_in_docker_and_compose_containers() {
    let image = std::env::var("OPENIDEA_GO_DEBUG_IMAGE").expect("OPENIDEA_GO_DEBUG_IMAGE");
    let base = PathBuf::from(std::env::var("OPENIDEA_DOCKER_TEST_DIR").expect("OPENIDEA_DOCKER_TEST_DIR"));
    let root = dunce::canonicalize(base).unwrap().join("lane-go-466 project");
    write_go_project(&root);
    std::fs::write(
        root.join("compose.yaml"),
        "services:\n  app:\n    image: ${OPENIDEA_GO_DEBUG_IMAGE}\n    volumes:\n      - .:/app\n",
    )
    .unwrap();
    let state = root.join(".state");
    let host = host(&state);
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    let targets = serde_json::json!([
        { "kind": "docker", "id": "docker", "name": "Go image", "image": image },
        { "kind": "compose", "id": "compose", "name": "Go service", "service": "app" },
    ]);
    ops::project::set_settings(
        &host,
        "main",
        ide_workspace::settings::SettingsScope::Project,
        "runTargets",
        &targets.to_string(),
    )
    .unwrap();
    let project = root.file_name().unwrap().to_string_lossy().to_lowercase().replace(' ', "");
    let sibling = "lane-go-466-keeper";

    for (target, id) in [("docker", "go-docker"), ("compose", "go-compose")] {
        let keeper = target == "compose";
        if keeper {
            // Another container of the same Compose project: it must survive the stop of the debug run.
            let status = Command::new("docker")
                .args(["compose", "-p", &project, "run", "-d", "--no-deps", "--name", sibling, "app", "sleep", "600"])
                .current_dir(&root)
                .status()
                .unwrap();
            assert!(status.success());
        }
        let label = format!("label=openidea.run={id}");

        // The package, built with a tag, with a program argument.
        let (run, out) = start(&host, go_config(id, target, &root, &["run", "-tags", "dbg", ".", "--", "-x"])).await;
        let (dap, frames, variables) = debug_stop(&out, &root, "svc/main.go", GO_BREAK).await;
        assert_eq!(frames[0]["source"]["path"], root.join("svc/main.go").to_string_lossy().as_ref(), "{frames}");
        assert_eq!(frames[0]["line"], GO_BREAK);
        assert!(variables.contains("\"-x\""), "{variables}");
        ops::run::run_stop(&host, "main", run).unwrap();
        finished(&out, 60).await;
        gone(&label, &out).await;
        drop(dap);
        assert_eq!(keeper, running(sibling), "the other container of the project keeps running");

        // One named test of the package.
        let (run, out) =
            start(&host, go_config(id, target, &root, &["test", "-tags", "dbg", "-run", "^TestOrders$", "."])).await;
        let (dap, frames, variables) = debug_stop(&out, &root, "svc/main_test.go", GO_TEST_BREAK).await;
        assert_eq!(frames[0]["source"]["path"], root.join("svc/main_test.go").to_string_lossy().as_ref(), "{frames}");
        assert_eq!(frames[0]["line"], GO_TEST_BREAK);
        assert!(frames[0]["name"].as_str().unwrap().contains("TestOrders"), "{frames}");
        assert!(variables.contains("testing.T"), "{variables}");
        ops::run::run_stop(&host, "main", run).unwrap();
        finished(&out, 60).await;
        gone(&label, &out).await;
        drop(dap);
        assert_eq!(keeper, running(sibling), "the other container of the project keeps running");
        if keeper {
            assert!(running(sibling));
            Command::new("docker").args(["rm", "--force", sibling]).status().unwrap();
        }
    }
    Command::new("docker").args(["compose", "-p", &project, "down"]).current_dir(&root).status().ok();
    std::fs::remove_dir_all(&root).unwrap();
}

/// The same through the project's own SSH client, against an sshd that has Go, `dlv` and TCP forwarding:
/// `OPENIDEA_GO_SSH_PORT` (on 127.0.0.1), `OPENIDEA_GO_SSH_USER`, `OPENIDEA_GO_SSH_KEY` (a private key file it accepts),
/// `OPENIDEA_GO_SSH_ROOT` (a folder it may write, whose name has a space) and `OPENIDEA_GO_SSH_CONTAINER`, the
/// name of the sshd's container, to look for processes left behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires an sshd with Go and dlv: OPENIDEA_GO_SSH_PORT, _USER, _KEY, _ROOT and _CONTAINER"]
async fn debugs_go_over_ssh() {
    let var = |name: &str| std::env::var(format!("OPENIDEA_GO_SSH_{name}")).unwrap_or_else(|_| panic!("{name}"));
    let (port, user, key, remote_root, container) =
        (var("PORT"), var("USER"), var("KEY"), var("ROOT"), var("CONTAINER"));
    let tmp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(tmp.path()).unwrap().join("local project");
    write_go_project(&root);
    let ssh = Arc::new(ide_ssh::SshManager::with_files(
        tmp.path().join("secrets.json"),
        ide_ssh::SshFiles { known_hosts: tmp.path().join("known_hosts"), config: None },
    ));
    ssh.set_configs(vec![ide_core::remote_settings::SshConfiguration {
        id: "box".into(),
        name: "Go box".into(),
        host: "127.0.0.1".into(),
        port: Some(port.parse().unwrap()),
        user,
        auth: ide_core::remote_settings::SshAuth::KeyPair,
        key_file: key,
        ..Default::default()
    }]);
    let _ = ssh.session("box").await;
    ssh.trust_host("box").await.unwrap();
    let mut host = Host::new(common::host_config(&tmp.path().join("app")));
    host.ssh = ssh.clone();
    host.remote = Arc::new(ide_remote::RemoteService::new(ssh, tmp.path().join("remote")));
    let host = Arc::new(host);
    host.trust.decide(&root, true, false).unwrap();
    host.open_project("main", &root).unwrap();
    let targets = serde_json::json!([
        { "kind": "ssh", "id": "box", "name": "Go box", "sshConfig": "box", "projectRoot": remote_root, "syncBeforeRun": true },
    ]);
    ops::project::set_settings(
        &host,
        "main",
        ide_workspace::settings::SettingsScope::Project,
        "runTargets",
        &targets.to_string(),
    )
    .unwrap();
    let left = || Command::new("docker").args(["exec", &container, "pgrep", "-x", "dlv"]).status().unwrap().success();

    for args in [&["run", "-tags", "dbg", ".", "--", "-x"][..], &["test", "-tags", "dbg", "-run", "^TestOrders$", "."]]
    {
        let (run, out) = start(&host, go_config("go-ssh", "box", &root, args)).await;
        let (dap, frames, variables) = debug_stop(&out, &root, "svc/main.go", GO_BREAK).await;
        assert_eq!(frames[0]["source"]["path"], root.join("svc/main.go").to_string_lossy().as_ref(), "{frames}");
        assert_eq!(frames[0]["line"], GO_BREAK);
        assert!(variables.contains("\"-x\"") || variables.contains("\"x\""), "{variables}");
        ops::run::run_stop(&host, "main", run).unwrap();
        finished(&out, 60).await;
        drop(dap);
        for _ in 0..100 {
            if !left() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert!(!left(), "Delve is still running on the host: {}", out.lock());
    }
}
