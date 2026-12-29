//! Deployment against a real SFTP server (an OpenSSH container): Deployment Configuration adds the server, Upload
//! trusts its host key and puts the file there, Remote Host lists it, Sync with Deployed uploads the changed files,
//! and a wrong password asks again, shows the error and uploads nothing. Skipped without a Docker daemon.

mod common;

use common::rig_with;
use gpui_kit::{Entity, Modifiers, TestAppContext};
use ide_gpui::deploy::{ConfigDialog, PasswordPrompt, RemoteHostPanel, ServerForm, SyncDialog};
use ide_gpui::workspace::ToolId;
use std::io::Read as _;
use std::process::Command;
use std::time::{Duration, Instant};

const NAME: &str = "openidea-deploy-test-sftp";

struct Container;

impl Drop for Container {
    fn drop(&mut self) {
        Command::new("docker").args(["rm", "-f", NAME]).output().ok();
    }
}

fn docker(args: &[&str]) -> Option<String> {
    let out = Command::new("docker").args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// An OpenSSH server with user `deploy` / `secret`, on a free local port; `None` without Docker.
fn sftp() -> Option<(Container, u16)> {
    docker(&["info", "--format", "{{.ServerVersion}}"])?;
    docker(&["rm", "-f", NAME]);
    let image = "linuxserver/openssh-server";
    if docker(&["image", "inspect", image]).is_none() {
        docker(&["pull", "-q", image])?;
    }
    docker(&[
        "run",
        "-d",
        "--name",
        NAME,
        "-p",
        "127.0.0.1::2222",
        "-e",
        "PASSWORD_ACCESS=true",
        "-e",
        "USER_NAME=deploy",
        "-e",
        "USER_PASSWORD=secret",
        image,
    ])?;
    let guard = Container;
    let port: u16 = docker(&["port", NAME, "2222"])?.lines().next()?.rsplit(':').next()?.parse().ok()?;
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        assert!(Instant::now() < end, "the SSH server did not start");
        if let Ok(mut s) = std::net::TcpStream::connect(("127.0.0.1", port)) {
            s.set_read_timeout(Some(Duration::from_secs(2))).ok();
            let mut banner = [0u8; 4];
            if s.read_exact(&mut banner).is_ok() && &banner == b"SSH-" {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    // The user's home is /config; the site goes under it.
    while docker(&["exec", NAME, "sh", "-c", "id deploy"]).is_none() {
        assert!(Instant::now() < end, "the user did not appear");
        std::thread::sleep(Duration::from_millis(300));
    }
    docker(&["exec", NAME, "sh", "-c", "mkdir -p /config/site && chown deploy /config/site"])?;
    Some((guard, port))
}

fn remote(path: &str) -> Option<String> {
    docker(&["exec", NAME, "cat", path])
}

fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

fn on_screen(rig: &mut common::Rig, selector: &'static str) -> bool {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).is_some()
}

fn open(rig: &mut common::Rig, rel: &str) {
    let path = rig.project().join(rel);
    let ws = rig.ws.clone();
    let want = path.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    rig.until("the editor", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
}

fn messages(rig: &mut common::Rig) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect())
}

/// Waits for the background work, answering the host key question when it comes.
fn until_remote(rig: &mut common::Rig, path: &str, want: &str) {
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        if remote(path).as_deref() == Some(want) {
            return;
        }
        assert!(Instant::now() < end, "{path} never held {want:?}; messages: {:?}", messages(rig));
        let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
        if overlay.read_with(&rig.cx, |o, _| o.is_open()) {
            rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Trust and Connect", window, cx)));
        }
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[gpui_kit::test]
fn upload_sync_and_a_wrong_password_against_a_real_sftp_server(cx: &mut TestAppContext) {
    let Some((_container, port)) = sftp() else {
        eprintln!("skipped: no Docker daemon");
        return;
    };
    let mut rig = rig_with(cx, &[("index.html", b"<h1>hi</h1>\n"), ("css/site.css", b"body {}\n")]);
    rig.trust();
    let ws = rig.ws.clone();

    // Tools › Deployment › Configuration… adds the server.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.deployment_configuration(window, cx)));
    let config: Entity<ConfigDialog> = rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog()).expect("the dialog");
    let form = ServerForm {
        name: "web".into(),
        host: "127.0.0.1".into(),
        port: Some(port),
        user: "deploy".into(),
        password: "secret".into(),
        save_password: false,
        root: "/config/site".into(),
    };
    rig.cx.update(|window, cx| config.update(cx, |c, cx| c.fill(&form, window, cx)));
    click(&mut rig, "deploy-add");
    let c = config.clone();
    rig.until("the server", |cx| c.read_with(cx, |c, _| c.servers.len() == 1));
    click(&mut rig, "deploy-config-close");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<ConfigDialog>().is_none()));

    // Upload to the default server: the unknown host key is trusted, the file arrives.
    open(&mut rig, "index.html");
    rig.cx.dispatch_action(ide_gpui::deploy::UploadToDefaultServer);
    until_remote(&mut rig, "/config/site/index.html", "<h1>hi</h1>");
    rig.until("the report", |cx| {
        ws.read_with(cx, |w, cx| {
            w.overlay().read(cx).log().iter().any(|e| e.text.starts_with("1 file uploaded to web"))
        })
    });

    // Remote Host shows it.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::RemoteHost, window, cx)));
    let panel: Entity<RemoteHostPanel> = rig.ws.read_with(&rig.cx, |w, _| w.remote_host_panel());
    let p = panel.clone();
    rig.until("the listing", |cx| p.read_with(cx, |p, _| p.entry("/config/site/index.html").is_some()));
    assert!(on_screen(&mut rig, "rh-/config/site/index.html"));

    // Sync with Deployed lists what differs and uploads it.
    std::fs::write(rig.project().join("index.html"), "<h1>hello</h1>\n").unwrap();
    let later = std::time::SystemTime::now() + Duration::from_secs(60);
    std::fs::File::options().write(true).open(rig.project().join("index.html")).unwrap().set_modified(later).unwrap();
    rig.cx.dispatch_action(ide_gpui::deploy::SyncWithDeployed);
    rig.until("the comparison", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<SyncDialog>().is_some()));
    let sync: Entity<SyncDialog> = rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog()).unwrap();
    let listed: Vec<String> = sync.read_with(&rig.cx, |s, _| s.entries.iter().map(|e| e.path.clone()).collect());
    assert_eq!(listed, ["css/site.css", "index.html"]);
    assert!(on_screen(&mut rig, "sync-row-css/site.css"));
    click(&mut rig, "sync-run");
    until_remote(&mut rig, "/config/site/css/site.css", "body {}");
    assert_eq!(remote("/config/site/index.html").as_deref(), Some("<h1>hello</h1>"));
    rig.until("the dialog to close", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<SyncDialog>().is_none()));

    // A wrong password asks again with the error; cancelling uploads nothing.
    let ssh = rig.ws.read_with(&rig.cx, |w, _| w.deployment_settings().servers[0].ssh_config.clone());
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    ide_host::ops::ssh::ssh_disconnect(&host, ssh.clone());
    host.ssh.set_secret(&ssh, Some("wrong".into()), false).unwrap();
    std::fs::write(rig.project().join("new.txt"), "new\n").unwrap();
    open(&mut rig, "new.txt");
    rig.cx.dispatch_action(ide_gpui::deploy::UploadToDefaultServer);
    rig.until("the password question", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<PasswordPrompt>().is_some()));
    let prompt: Entity<PasswordPrompt> = rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog()).unwrap();
    let error = prompt.read_with(&rig.cx, |p, _| p.error.clone()).unwrap_or_default();
    assert!(error.contains("authentication failed"), "{error}");
    assert!(on_screen(&mut rig, "deploy-password-error"));
    click(&mut rig, "deploy-password-cancel");
    rig.until("the failure", |cx| {
        ws.read_with(cx, |w, cx| w.overlay().read(cx).log().iter().any(|e| e.text.starts_with("Upload to web failed")))
    });
    assert_eq!(remote("/config/site/new.txt"), None, "nothing was uploaded");
}

/// The password of an added server is known by the time the server is listed, so connecting does not ask for it.
#[gpui_kit::test]
fn an_added_server_keeps_the_password_of_its_form(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("index.html", b"<h1>hi</h1>\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.deployment_configuration(window, cx)));
    let config: Entity<ConfigDialog> = rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog()).expect("the dialog");
    let form = ServerForm {
        name: "web".into(),
        host: "127.0.0.1".into(),
        port: Some(9),
        user: "deploy".into(),
        password: "secret".into(),
        save_password: false,
        root: "/site".into(),
    };
    rig.cx.update(|window, cx| config.update(cx, |c, cx| c.fill(&form, window, cx)));
    click(&mut rig, "deploy-add");
    rig.until("the server", |cx| config.read_with(cx, |c, _| c.servers.len() == 1));
    let ssh = rig.ws.read_with(&rig.cx, |w, _| w.deployment_settings().servers[0].ssh_config.clone());
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let known = host.ssh.config(&ssh).unwrap();
    assert!(!host.ssh.needs_secret(&known));
}

/// Remote Host shows a host of Tools › SSH Configurations without a deployment server: its home, another folder,
/// the one above, and a file in the editor.
#[gpui_kit::test]
fn remote_host_browses_an_ssh_configuration(cx: &mut TestAppContext) {
    let machine = tempfile::tempdir().unwrap();
    for (path, text) in [("home/dev/notes.txt", "at home\n"), ("srv/app/main.conf", "port = 1\n")] {
        let path = machine.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let exec: ide_ssh::testing::ExecFn = std::sync::Arc::new(|_| (String::new(), 1));
    let port = runtime.block_on(ide_ssh::testing::sshd(machine.path().to_owned(), exec));

    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    let host = ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    // Remote Host is open and empty: a configuration added in Settings appears in it.
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::RemoteHost, window, cx)));
    let panel: Entity<RemoteHostPanel> = ws.read_with(&rig.cx, |w, _| w.remote_host_panel());
    assert!(!on_screen(&mut rig, "rh-server-ssh:box"));
    runtime.block_on(ide_host::ops::ssh::ssh_set_secret(&host, "main", "box".into(), Some("secret".into()), false));
    let configs = serde_json::json!([
        { "id": "box", "name": "Box", "host": "127.0.0.1", "port": port, "user": "dev", "auth": "password" }
    ]);
    ide_host::ops::project::settings_set(
        &host,
        "main",
        ide_workspace::SettingsScope::Global,
        "ssh.configs".into(),
        configs.to_string(),
    )
    .unwrap();

    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the host key question", |cx| overlay.read_with(cx, |o, _| o.is_open()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Trust and Connect", window, cx)));
    let listed = |rig: &mut common::Rig, path: &str| {
        rig.until(path, |cx| panel.read_with(cx, |p, _| p.entry(path).is_some()));
    };
    listed(&mut rig, "/home/dev/notes.txt");
    assert!(on_screen(&mut rig, "rh-server-ssh:box"));

    click(&mut rig, "rh-path");
    rig.cx.simulate_keystrokes(if cfg!(target_os = "macos") { "cmd-a" } else { "ctrl-a" });
    rig.cx.simulate_input("/srv/app");
    rig.cx.simulate_keystrokes("enter");
    listed(&mut rig, "/srv/app/main.conf");
    let at = rig.cx.debug_bounds("rh-/srv/app/main.conf").unwrap().center();
    rig.cx.simulate_event(gpui_kit::MouseDownEvent {
        position: at,
        modifiers: Modifiers::default(),
        button: gpui_kit::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    rig.cx.simulate_event(gpui_kit::MouseUpEvent {
        position: at,
        modifiers: Modifiers::default(),
        button: gpui_kit::MouseButton::Left,
        click_count: 2,
    });
    rig.until("the file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).text(cx) == "port = 1\n"))
    });

    click(&mut rig, "rh-parent");
    listed(&mut rig, "/srv/app");
    click(&mut rig, "rh-home");
    listed(&mut rig, "/home/dev/notes.txt");

    // A folder that does not exist says so and leaves the field to correct it.
    panel.update(&mut rig.cx, |p, cx| p.go("/missing".into(), cx));
    rig.until("the error", |cx| panel.read_with(cx, |p, _| p.error.is_some()));
    assert!(on_screen(&mut rig, "rh-path"));
}

#[gpui_kit::test]
fn overwrite_warning_is_a_project_setting(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("file.txt", b"v1")]);
    rig.trust();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.deployment_configuration(window, cx)));
    let config: Entity<ConfigDialog> = rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog()).unwrap();
    assert!(!config.read_with(&rig.cx, |c, _| c.warn_on_overwrite));
    rig.cx.update(|_, cx| config.update(cx, |_, cx| cx.emit(ide_gpui::deploy::ConfigEvent::WarnOnOverwrite(true))));
    rig.until("overwrite warning", |cx| ws.read_with(cx, |w, _| w.deployment_settings().warn_on_overwrite));
    assert!(config.read_with(&rig.cx, |c, _| c.warn_on_overwrite));
}
