//! A project opened over SSH in the IDE window: files, ports, a lost connection and a restarted server.
//! Unix only: the server a real host runs is started here.
#![cfg(unix)]

mod common;

use common::Rig;
use gpui_kit::{
    AnyWindowHandle, App, Entity, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::editor::DocView;
use ide_gpui::remote::{Port, State};
use ide_gpui::workspace::{ToolId, Workspace};
use ide_host::{Host, HostConfig, rpc};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const RELAY: &str = "OPENIDEA_TEST_RELAY";

/// Not a test of its own: the program the SSH server of the tests runs as `openidea-server --attach`. It joins its
/// stdin and file descriptor 3 (stdout belongs to the test harness) to the server in the test process.
#[test]
fn relay() {
    use std::os::fd::FromRawFd as _;
    let Some(socket) = std::env::var_os(RELAY) else { return };
    let mut from = std::os::unix::net::UnixStream::connect(socket).unwrap();
    let mut to = from.try_clone().unwrap();
    std::thread::spawn(move || {
        std::io::copy(&mut std::io::stdin().lock(), &mut to).ok();
        to.shutdown(std::net::Shutdown::Both).ok();
    });
    // SAFETY: the shell that started this process opened it for nothing else.
    let mut out = unsafe { std::fs::File::from_raw_fd(3) };
    let mut buffer = [0; 65536];
    while let Ok(n @ 1..) = from.read(&mut buffer) {
        out.write_all(&buffer[..n]).unwrap();
    }
    std::process::exit(0);
}

/// The other machine: an SSH server whose `openidea-server` is a host in this process, on this file system.
struct Machine {
    runtime: tokio::runtime::Runtime,
    port: u16,
    connections: Arc<Mutex<Vec<tokio::task::AbortHandle>>>,
    /// The next connection finds a server started afresh.
    restart: Arc<AtomicBool>,
    down: Arc<AtomicBool>,
}

type Server = (Arc<Host>, Arc<OnceLock<ide_jsonrpc::Peer>>);

fn server(base: &Path) -> Server {
    let slot = Arc::new(OnceLock::new());
    let sink = slot.clone();
    let host = Host::new(HostConfig {
        config_dir: base.join("config"),
        data_dir: base.join("data"),
        local_data_dir: base.join("data"),
        languages: Arc::new(ide_language::LanguageRegistry::load(None).unwrap()),
        syntax: Arc::default(),
        sink_for: Box::new(move |w| {
            let sink = sink.clone();
            let window = w.to_owned();
            Arc::new(move |event| {
                let slot = CURRENT.lock().unwrap().clone().unwrap_or_else(|| sink.clone());
                rpc::event_sink(slot, Some(window.clone())).emit(event)
            })
        }),
        owner: |w| w,
        runtime: tokio::runtime::Handle::current(),
        project_environment: false,
    });
    (Arc::new(host), slot)
}

/// Where the server's events go: the connection made last, as the daemon has it.
static CURRENT: Mutex<Option<Arc<OnceLock<ide_jsonrpc::Peer>>>> = Mutex::new(None);

impl Machine {
    fn start(base: &Path) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(3).enable_all().build().unwrap();
        let (connections, restart) = (Arc::<Mutex<Vec<_>>>::default(), Arc::new(AtomicBool::new(false)));
        let down = Arc::new(AtomicBool::new(false));
        let socket = base.join("server.sock");
        let port = runtime.block_on(async {
            let listener = tokio::net::UnixListener::bind(&socket).unwrap();
            let (base, held, again, off) = (base.to_owned(), connections.clone(), restart.clone(), down.clone());
            tokio::spawn(async move {
                let (mut host, _) = server(&base);
                while let Ok((stream, _)) = listener.accept().await {
                    if off.load(Ordering::SeqCst) {
                        continue;
                    }
                    if again.swap(false, Ordering::SeqCst) {
                        host = server(&base).0;
                    }
                    let slot = Arc::new(OnceLock::new());
                    *CURRENT.lock().unwrap() = Some(slot.clone());
                    let (r, w) = stream.into_split();
                    let serving = tokio::spawn(rpc::serve(host.clone(), rpc::Dispatcher::standard(), slot, r, w));
                    held.lock().unwrap().push(serving.abort_handle());
                }
            });
            let exe = std::env::current_exe().unwrap();
            ide_ssh::testing::sshd_with_process(base_dir(&socket), move |script| {
                let mut shell = tokio::process::Command::new("sh");
                if script.contains("--attach") {
                    shell.arg("-c").arg("exec 3>&1 >/dev/null; exec \"$0\" --exact relay --nocapture").arg(&exe);
                    shell.env(RELAY, &socket);
                } else if script.starts_with("uname") {
                    // No release exists for it: the installed server is taken.
                    shell.arg("-c").arg("echo Test box; echo /opt/openidea-server");
                } else {
                    shell.arg("-c").arg(script);
                }
                Some(shell)
            })
            .await
        });
        Self { runtime, port, connections, restart, down }
    }

    fn drop_connections(&self) {
        self.connections.lock().unwrap().drain(..).for_each(|c| c.abort());
        if let Some(peer) = CURRENT.lock().unwrap().take().and_then(|s| s.get().cloned()) {
            peer.kill();
        }
    }
}

fn base_dir(socket: &Path) -> PathBuf {
    socket.parent().unwrap().to_owned()
}

fn window_with(cx: &mut TestAppContext, what: &'static str) -> Option<VisualTestContext> {
    cx.windows().into_iter().find_map(|handle: AnyWindowHandle| {
        let mut window = VisualTestContext::from_window(handle, cx);
        window.run_until_parked();
        window.debug_bounds(what).is_some().then_some(window)
    })
}

fn wait<T>(cx: &mut TestAppContext, what: &str, mut found: impl FnMut(&mut TestAppContext) -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if let Some(found) = found(cx) {
            return found;
        }
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn click(window: &mut VisualTestContext, what: &'static str) {
    window.run_until_parked();
    let at = window.debug_bounds(what).unwrap_or_else(|| panic!("{what} is not shown")).center();
    window.simulate_click(at, Modifiers::default());
    window.run_until_parked();
}

fn fill(window: &mut VisualTestContext, field: &'static str, text: &str) {
    click(window, field);
    window.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    window.simulate_input(text);
}

/// Connects with the dialog, as a user does, and returns the window of the project.
fn connect(cx: &mut TestAppContext, dir: tempfile::TempDir, host: &str, password: Option<&str>, folder: &Path) -> Rig {
    let mut dialog = connect_dialog(cx, &dir, ide_gpui::remote::open);
    fill(&mut dialog, "remote-host", host);
    if let Some(password) = password {
        click(&mut dialog, "ssh-password");
        fill(&mut dialog, "remote-secret", password);
    }
    fill(&mut dialog, "remote-path", folder.to_str().unwrap());
    click(&mut dialog, "remote-connect");
    let mut dialog = wait(cx, "the host key question", |cx| window_with(cx, "accept-key"));
    click(&mut dialog, "accept-key");
    trusted(cx, dir)
}

/// The connect dialog of an app started afresh.
fn connect_dialog(cx: &mut TestAppContext, dir: &tempfile::TempDir, open: impl FnOnce(&mut App)) -> VisualTestContext {
    ide_core::process::restore_interrupts();
    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&dir.path().join("local"))).unwrap();
        ide_gpui::vim::set_rc_home(dir.path().join("home"), cx);
        ide_gpui::theme::init(cx);
        open(cx);
    });
    window_with(cx, "remote-connect").expect("the connect dialog")
}

/// Trusts the project the dialog asks about and returns its window.
fn trusted(cx: &mut TestAppContext, dir: tempfile::TempDir) -> Rig {
    let mut dialog = wait(cx, "the trust question", |cx| window_with(cx, "accept-remote"));
    click(&mut dialog, "accept-remote");
    let rig = opened(cx, dir);
    assert_eq!(rig.cx.windows().len(), 1, "the dialog closes once the project is open");
    rig
}

/// The window of the remote project, once it is open.
fn opened(cx: &mut TestAppContext, dir: tempfile::TempDir) -> Rig {
    let ws = wait(cx, "the project window", |cx| {
        let ws = cx.update(|cx| Workspace::last_opened(cx))?.upgrade()?;
        ws.read_with(cx, |w, _| w.remote().is_some() && w.project().is_some()).then_some(ws)
    });
    let handle = cx.update(|cx| Workspace::window_of(&ws.downgrade(), cx)).unwrap();
    Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) }
}

fn state(rig: &mut Rig) -> State {
    let ws = rig.ws.clone();
    ws.read_with(&rig.cx, |w, cx| w.remote().unwrap().read(cx).state().clone())
}

fn open(rig: &mut Rig, path: &Path) -> Entity<DocView> {
    let (ws, path) = (rig.ws.clone(), path.to_owned());
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    let mut found = None;
    rig.until("the file", |cx| {
        found = ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().iter().find(|t| t.read(cx).path == path).cloned());
        found.is_some()
    });
    found.unwrap()
}

fn type_at_start(rig: &mut Rig, view: &Entity<DocView>, text: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = text.to_owned();
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| s.edit_atomic(&[(0..0, text.clone())], &[(0..0, false)], window, cx))
    });
    rig.cx.run_until_parked();
}

fn save(rig: &mut Rig, view: &Entity<DocView>, file: &Path, text: &str) {
    view.update(&mut rig.cx, |v, cx| v.save(cx));
    rig.until_clocked("the save", |cx| {
        !view.read_with(cx, |v, _| v.is_dirty()) && std::fs::read_to_string(file).is_ok_and(|t| t == text)
    });
}

/// A file is edited on the other machine, a port is forwarded, and the window comes back after `drop` cut the
/// connection, with the text typed meanwhile.
///
/// `project` is the folder's name on the other machine, `here` where this one finds it.
fn walk(rig: &mut Rig, project: &Path, here: &Path, mut drop: impl FnMut(), shell: bool) {
    let ws = rig.ws.clone();
    ws.read_with(&rig.cx, |w, _| {
        let info = w.project().unwrap();
        assert_eq!(info.root, project);
        assert!(info.trusted, "the trust given to the location holds in the window");
    });
    let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let tint = |rig: &mut Rig, name: &str| {
        let colors = rig.cx.update(|_, cx| ide_gpui::filecolor::resolver(&backend, cx));
        colors.color_name(&project.join(name), ide_gpui::filecolor::Place::ProjectView).map(str::to_owned)
    };
    assert_eq!(tint(rig, "note.txt"), None, "a file of the project is not coloured as one from elsewhere");
    let file = project.join("note.txt");
    let view = open(rig, &file);
    let file = here.join("note.txt");
    type_at_start(rig, &view, "one ");
    save(rig, &view, &file, "one text\n");

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            stream.write_all(b"from over there").ok();
        }
    });
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.show_tool(ToolId::Ports, cx)));
    let session = ws.read_with(&rig.cx, |w, _| w.remote().unwrap().clone());
    let listed = session.clone();
    rig.until_clocked("the port in the list", |cx| {
        listed.read_with(cx, |s, _| s.ports().iter().any(|p| p.port.1 == port && p.listening))
    });
    let there = session.read_with(&rig.cx, |s, _| s.ports().into_iter().find(|p| p.port.1 == port).unwrap().port);
    let forward: &'static str = Box::leak(format!("port-forward-{}", there.label()).into_boxed_str());
    // Whatever else listens on this machine may put the row below the visible part of the list.
    rig.until("the row in view", |cx| {
        let (Some(rows), Some(button)) = (cx.debug_bounds("ports-rows"), cx.debug_bounds(forward)) else {
            return false;
        };
        let below = button.bottom() - rows.bottom();
        if below > px(0.) {
            cx.simulate_event(ScrollEvent {
                position: rows.center(),
                delta: ScrollDelta::Pixels(point(px(0.), -below)),
                ..Default::default()
            });
            return false;
        }
        true
    });
    click(&mut rig.cx, forward);
    let local = |rig: &Rig, port: &Port| {
        session.read_with(&rig.cx, |s, _| s.ports().into_iter().find(|p| p.port == *port).and_then(|p| p.local))
    };
    rig.until("the tunnel", |cx| {
        session.read_with(cx, |s, _| s.ports().iter().any(|p| p.port == there && p.local.is_some()))
    });
    let read = |port: u16| {
        let mut text = String::new();
        std::net::TcpStream::connect(("127.0.0.1", port)).unwrap().read_to_string(&mut text).unwrap();
        text
    };
    assert_eq!(read(local(rig, &there).unwrap()), "from over there");

    let term = ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    if shell {
        rig.cx.update(|window, cx| {
            ws.update(cx, |w, cx| w.show_tool(ToolId::Terminal, cx));
            term.update(cx, |t, cx| t.new_tab(None, window, cx));
        });
        rig.until("the shell", |cx| term.read_with(cx, |t, _| t.terminal_id(0).is_some()));
    }

    drop();
    rig.until("the notice", |cx| session.read_with(cx, |s, _| matches!(s.state(), State::Waiting(_))));
    type_at_start(rig, &view, "two ");
    view.read_with(&rig.cx, |v, cx| assert_eq!(v.text(cx), "two one text\n"));
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::workspace::SaveAll), cx));
    let log =
        ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect::<Vec<_>>());
    assert!(log.iter().any(|t| t.starts_with("Not saved: not connected")), "{log:?}");
    assert!(rig.cx.debug_bounds("remote-lost").is_some(), "the window says that the connection is lost");
    click(&mut rig.cx, "remote-reconnect");
    rig.until("the reconnect", |cx| session.read_with(cx, |s, _| s.is_connected()));
    assert!(rig.cx.debug_bounds("remote-lost").is_none());
    save(rig, &view, &file, "two one text\n");
    assert_eq!(read(local(rig, &there).unwrap()), "from over there", "the port is forwarded again");
    if shell {
        rig.settle(Duration::from_millis(500));
        term.read_with(&rig.cx, |t, _| assert_eq!(t.exit_code(0), None, "the shell went on"));
    }
}

fn project(dir: &Path) -> PathBuf {
    let project = dir.join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("note.txt"), "text\n").unwrap();
    project.canonicalize().unwrap()
}

/// A folder with a home of its own: the SSH client reads and writes `~/.ssh`.
fn temp() -> tempfile::TempDir {
    let dir = tempfile::Builder::new().prefix("remote-").tempdir().unwrap();
    let home = dir.path().join("local/home");
    std::fs::create_dir_all(&home).unwrap();
    // SAFETY: the tests take turns, and this comes before any thread of a test reads the environment.
    unsafe { std::env::set_var("HOME", home) };
    dir
}

/// The tests of this file change the environment, and the event route of the stand-in server is one per process.
static ALONE: Mutex<()> = Mutex::new(());

/// One test for both: the event route of the stand-in server is one per process.
#[gpui_kit::test]
fn a_project_over_ssh_is_edited_and_survives_lost_connections(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let folder = project(dir.path());
    let machine = Machine::start(dir.path());
    let host = format!("dev@127.0.0.1:{}", machine.port);
    let mut rig = connect(cx, dir, &host, Some("secret"), &folder);
    walk(&mut rig, &folder, &folder, || machine.drop_connections(), true);

    // The server itself was started again: it knows neither the document nor what was typed into it.
    let file = folder.join("note.txt");
    let view = open(&mut rig, &file);
    type_at_start(&mut rig, &view, "kept ");
    let (seen, ws) = (view.clone(), rig.ws.clone());
    rig.until("the edit to arrive", |cx| seen.read_with(cx, |v, _| v.is_dirty() && !v.is_unsent()));
    machine.restart.store(true, Ordering::SeqCst);
    machine.down.store(true, Ordering::SeqCst);
    machine.drop_connections();
    rig.until("the notice", |cx| {
        ws.read_with(cx, |w, cx| matches!(w.remote().unwrap().read(cx).state(), State::Waiting(_)))
    });
    machine.down.store(false, Ordering::SeqCst);
    rig.until_clocked("the reconnect without a click", |cx| {
        ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected())
    });
    save(&mut rig, &view, &file, "kept two one text\n");

    // Someone else opens the project: this window stays away until asked.
    let peer = CURRENT.lock().unwrap().clone().unwrap().get().cloned().unwrap();
    machine.runtime.spawn(async move {
        peer.request::<_, serde_json::Value>(rpc::SESSION_REPLACED, serde_json::Value::Null, None).await.ok()
    });
    rig.until("the takeover", |cx| ws.read_with(cx, |w, cx| *w.remote().unwrap().read(cx).state() == State::TakenOver));
    rig.settle(Duration::from_millis(500));
    assert_eq!(state(&mut rig), State::TakenOver, "it does not take the project back by itself");
    click(&mut rig.cx, "remote-reconnect");
    rig.until("the project back", |cx| ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected()));

    // Closing asks what becomes of the server, and remembers the answer when told to.
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let close = |rig: &mut Rig| {
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.close_window(window, cx)));
        rig.cx.run_until_parked();
    };
    let choose = |rig: &mut Rig, label: &str| {
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        rig.cx.run_until_parked();
    };
    close(&mut rig);
    overlay.read_with(&rig.cx, |o, _| {
        assert_eq!(o.title(), Some("Close Remote Development Window"));
        assert_eq!(o.labels(), ["Keep Backend Running", "Stop Backend", "Cancel"]);
    });
    choose(&mut rig, "Cancel");
    let config = rig.dir.path().join("local/config/settings.toml");
    let remembered = || std::fs::read_to_string(&config).unwrap_or_default().contains("closeRemoteWindow = \"stop\"");
    close(&mut rig);
    click(&mut rig.cx, "prompt-check");
    assert!(!remembered());
    choose(&mut rig, "Stop Backend");
    wait(cx, "the closed window", |cx| cx.windows().is_empty().then_some(()));
    assert!(remembered());
    assert!(machine.connections.lock().unwrap().last().unwrap().is_finished(), "the server let go");
    machine.runtime.shutdown_background();
}

/// Puts a `wsl.exe` on the `PATH` that runs the commands for the distribution `Test-1.0` on this machine, after a
/// notice in UTF-16 as the real one prints it. `special` is a shell script that sees the command first.
fn stand_in_for_wsl(dir: &Path, special: &str) {
    let bin = dir.join("bin");
    std::fs::create_dir(&bin).unwrap();
    let script = format!(
        r#"#!/bin/sh
[ "$1 $2 $3" = "-d Test-1.0 --exec" ] || {{ echo "unexpected arguments: $*" >&2; exit 2; }}
shift 3
printf 'w\000s\000l\000\r\000\n\000'
{special}
exec "$@"
"#
    );
    ide_core::script::write_executable_script(&bin.join("wsl.exe"), script);
    let path = std::env::join_paths(
        std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())),
    );
    // SAFETY: see `temp`.
    unsafe { std::env::set_var("PATH", path.unwrap()) };
}

fn open_in_wsl(cx: &mut TestAppContext, dir: tempfile::TempDir, folder: &Path) -> Rig {
    let mut dialog = connect_dialog(cx, &dir, |cx| ide_gpui::remote::open_with_distros(vec!["Test-1.0".into()], cx));
    let through = dialog.debug_bounds("remote-through").unwrap();
    assert!(dialog.debug_bounds("remote-host").is_some(), "SSH comes first");
    dialog.simulate_click(point(through.left() + px(65.), through.center().y), Modifiers::default());
    dialog.run_until_parked();
    assert!(dialog.debug_bounds("remote-host").is_none() && dialog.debug_bounds("remote-distro").is_some());
    fill(&mut dialog, "remote-path", folder.parent().unwrap().to_str().unwrap());
    click(&mut dialog, "remote-browse");
    let mut dialog = wait(cx, "the folders", |cx| window_with(cx, "remote-folders"));
    fill(&mut dialog, "remote-path", folder.to_str().unwrap());
    click(&mut dialog, "remote-connect");
    trusted(cx, dir)
}

#[gpui_kit::test]
fn a_folder_in_a_wsl_distribution_is_edited_and_survives_lost_connections(cx: &mut TestAppContext) {
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let folder = project(dir.path());
    let machine = Machine::start(dir.path());
    let special = format!(
        r#"case "$*" in
  *--attach*) export {RELAY}='{}'; exec 3>&1 >/dev/null; exec '{}' --exact relay --nocapture ;;
  *"uname -sm"*) echo openidea-answer:; echo Test box; echo /opt/openidea-server; exit ;;
esac"#,
        dir.path().join("server.sock").display(),
        std::env::current_exe().unwrap().display(),
    );
    stand_in_for_wsl(dir.path(), &special);
    let mut rig = open_in_wsl(cx, dir, &folder);
    let label = rig.ws.read_with(&rig.cx, |w, cx| w.remote().unwrap().read(cx).label());
    assert_eq!(label, "WSL: Test-1.0");
    walk(&mut rig, &folder, &folder, || machine.drop_connections(), true);
    machine.runtime.shutdown_background();
}

/// The same with a built `openidea-server`, which it installs in the "distribution".
#[gpui_kit::test]
#[ignore = "needs OPENIDEA_SERVER_BINARY"]
fn a_real_server_in_a_wsl_distribution(cx: &mut TestAppContext) {
    assert!(std::env::var_os("OPENIDEA_SERVER_BINARY").is_some(), "OPENIDEA_SERVER_BINARY is not set");
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let folder = project(dir.path());
    let home = dir.path().join("server-home");
    std::fs::create_dir(&home).unwrap();
    let special = format!("export HOME='{}' OPENIDEA_SERVER_IDLE_TIMEOUT_SECONDS=5", home.display());
    stand_in_for_wsl(dir.path(), &special);
    let mut rig = open_in_wsl(cx, dir, &folder);
    let _server = Daemon(home);
    let cut = || {
        let list = std::process::Command::new("ps").args(["-eo", "pid=,args="]).output().unwrap().stdout;
        let list = String::from_utf8_lossy(&list).into_owned();
        let relays = list.lines().filter(|l| l.contains("--attach") && l.contains(folder.to_str().unwrap()));
        for pid in relays.map(|l| l.split_whitespace().next().unwrap().parse().unwrap()) {
            // SAFETY: a process of this test: its folder is in the arguments.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    };
    walk(&mut rig, &folder, &folder, cut, true);
}

/// The same against the system's sshd and a built `openidea-server`, which it installs on the host.
#[gpui_kit::test]
#[ignore = "needs /usr/sbin/sshd and OPENIDEA_SERVER_BINARY"]
fn a_project_on_a_real_ssh_host(cx: &mut TestAppContext) {
    assert!(std::env::var_os("OPENIDEA_SERVER_BINARY").is_some(), "OPENIDEA_SERVER_BINARY is not set");
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let dir = temp();
    let folder = project(dir.path());
    let ssh = dir.path().join("local/home/.ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    let at = dir.path();
    let key = |path: &Path| {
        let mut keygen = std::process::Command::new("ssh-keygen");
        assert!(keygen.args(["-q", "-t", "ed25519", "-N", "", "-f"]).arg(path).status().unwrap().success());
    };
    key(&at.join("host_key"));
    key(&ssh.join("id"));
    std::fs::copy(ssh.join("id.pub"), at.join("authorized_keys")).unwrap();
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let user = String::from_utf8(std::process::Command::new("id").arg("-un").output().unwrap().stdout).unwrap();
    std::fs::write(
        ssh.join("config"),
        format!(
            "Host box\n  HostName 127.0.0.1\n  Port {port}\n  User {}\n  IdentityFile {}\n",
            user.trim(),
            ssh.join("id").display()
        ),
    )
    .unwrap();
    let home = at.join("server-home");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(
        at.join("sshd_config"),
        format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {0}/host_key\nAuthorizedKeysFile {0}/authorized_keys\n\
             PidFile none\nStrictModes no\nUsePAM no\nPermitRootLogin yes\nSubsystem sftp internal-sftp\n\
             SetEnv HOME={0}/server-home OPENIDEA_SERVER_IDLE_TIMEOUT_SECONDS=5\n",
            at.display()
        ),
    )
    .unwrap();
    struct Sshd(std::process::Child);
    impl Sshd {
        /// Ends the sessions of the connections, not the listening server.
        fn cut(&self) {
            let list = std::process::Command::new("ps").args(["-eo", "pid=,ppid="]).output().unwrap().stdout;
            for line in String::from_utf8(list).unwrap().lines() {
                let ids: Vec<i32> = line.split_whitespace().filter_map(|n| n.parse().ok()).collect();
                if ids[1] == self.0.id() as i32 {
                    // SAFETY: a child of the sshd this test started.
                    unsafe { libc::kill(ids[0], libc::SIGKILL) };
                }
            }
        }
    }
    impl Drop for Sshd {
        fn drop(&mut self) {
            self.cut();
            self.0.kill().ok();
            self.0.wait().ok();
        }
    }
    let log = std::fs::File::create(at.join("sshd.log")).unwrap();
    let sshd = std::process::Command::new("/usr/sbin/sshd")
        .args(["-D", "-e", "-f"])
        .arg(at.join("sshd_config"))
        .stderr(log)
        .spawn()
        .unwrap();
    let sshd = Sshd(sshd);
    let end = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < end, "sshd: {}", std::fs::read_to_string(at.join("sshd.log")).unwrap());
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut rig = connect(cx, dir, "box", None, &folder);
    let server = Daemon(rig.dir.path().join("server-home"));
    walk(&mut rig, &folder, &folder, || sshd.cut(), true);

    // A server started again gives out the ids of its documents anew.
    let file = folder.join("note.txt");
    let view = open(&mut rig, &file);
    type_at_start(&mut rig, &view, "kept ");
    server.stop();
    let (ws, term) = (rig.ws.clone(), rig.ws.read_with(&rig.cx, |w, _| w.terminal().clone()));
    rig.until("the notice", |cx| ws.read_with(cx, |w, cx| !w.remote().unwrap().read(cx).is_connected()));
    rig.until_clocked("the new server", |cx| ws.read_with(cx, |w, cx| w.remote().unwrap().read(cx).is_connected()));
    save(&mut rig, &view, &file, "kept two one text\n");
    rig.until("the end of the shell", |cx| term.read_with(cx, |t, _| t.exit_code(0).is_some()));
    let settings = ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let scope = ide_workspace::SettingsScope::Global;
    settings.global_settings.set(scope, "general.closeRemoteWindow", "stop".into()).unwrap();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.close_window(window, cx)));
    wait(cx, "the end of the server", |cx| (cx.windows().is_empty() && !server.running()).then_some(()));
    drop(sshd);
}

/// The `openidea-server` daemon with this home. It goes on while a shell runs in it.
struct Daemon(PathBuf);

impl Daemon {
    fn running(&self) -> bool {
        !self.pids().is_empty()
    }

    fn pids(&self) -> Vec<i32> {
        let list = std::process::Command::new("ps").args(["-eo", "pid=,args="]).output().unwrap().stdout;
        let home = self.0.to_str().unwrap();
        let list = String::from_utf8_lossy(&list);
        let daemons = list.lines().filter(|l| l.contains("--daemon") && l.contains(home));
        daemons.map(|l| l.split_whitespace().next().unwrap().parse().unwrap()).collect()
    }

    fn stop(&self) {
        for pid in self.pids() {
            // SAFETY: a process of this test: its folder is in the arguments.
            unsafe { libc::kill(pid, libc::SIGKILL) };
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reopen in Container on a real Docker daemon. `OPENIDEA_TEST_IMAGE` is an image of this machine's architecture and
/// a compatible libc; `devcontainer` is on the PATH.
#[gpui_kit::test]
#[ignore = "needs Docker, the Dev Containers CLI, OPENIDEA_TEST_IMAGE and OPENIDEA_SERVER_BINARY"]
fn a_project_reopened_in_its_container(cx: &mut TestAppContext) {
    let image = std::env::var("OPENIDEA_TEST_IMAGE").unwrap();
    let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
    let home = temp();
    let config = format!(r#"{{"image": "{image}", "runArgs": ["--network=host", "--init"], "remoteUser": "root"}}"#);
    let files: &[(&str, &[u8])] = &[("note.txt", b"text\n"), (".devcontainer/devcontainer.json", config.as_bytes())];
    let mut local = common::rig_with(cx, files);
    local.trust();
    let folder = local.project().canonicalize().unwrap();
    struct Container(PathBuf);
    impl Container {
        fn ids(&self) -> Vec<String> {
            let label = format!("label=devcontainer.local_folder={}", self.0.display());
            let out = std::process::Command::new("docker").args(["ps", "-aq", "--filter", &label]).output().unwrap();
            String::from_utf8(out.stdout).unwrap().lines().map(str::to_owned).collect()
        }
        fn run(&self, args: &[&str]) {
            assert!(std::process::Command::new("docker").args(args).args(self.ids()).status().unwrap().success());
        }
    }
    impl Drop for Container {
        fn drop(&mut self) {
            for id in self.ids() {
                std::process::Command::new("docker").args(["rm", "-f", &id]).output().ok();
            }
        }
    }
    let container = Container(folder.clone());
    local.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::ReopenInContainer), cx));
    let mut dialog = wait(cx, "the trust question", |cx| window_with(cx, "accept-remote"));
    click(&mut dialog, "accept-remote");
    let mut rig = opened(cx, home);
    let inside = Path::new("/workspaces").join(folder.file_name().unwrap());
    walk(&mut rig, &inside, &folder, || container.run(&["restart", "-t", "0"]), false);
}
