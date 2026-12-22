//! Start SSH Session against an in-process SSH server: the host key is trusted, and a Terminal tab runs the login
//! shell in the configuration's start directory. Its own test binary: it moves the home folder.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_core::remote_settings::{SshAuth, SshConfiguration};
use std::sync::Arc;

#[gpui_kit::test]
fn a_session_opens_in_the_start_directory_of_its_configuration(cx: &mut TestAppContext) {
    let home = tempfile::tempdir().unwrap();
    // SAFETY: the only test of this binary; nothing else reads the environment yet.
    unsafe { std::env::set_var("HOME", home.path()) };
    ide_ssh::secrets::testing::use_memory_store();
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let exec: ide_ssh::testing::ExecFn = Arc::new(|cmd| (format!("ran: {cmd}\n"), 0));
    let port = backend.host.runtime.block_on(ide_ssh::testing::sshd(home.path().join("server"), exec));
    let config = SshConfiguration {
        id: "box".into(),
        name: "Build box".into(),
        host: "127.0.0.1".into(),
        port: Some(port),
        user: "dev".into(),
        auth: SshAuth::Password,
        start_directory: "/srv/app".into(),
        ..Default::default()
    };
    let json = serde_json::to_string(&[config]).unwrap();
    let scope = ide_workspace::settings::SettingsScope::Global;
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, "ssh.configs".into(), json).unwrap();
    let secret = ide_host::ops::ssh::ssh_set_secret(&backend.host, "main", "box".into(), Some("secret".into()), false);
    backend.host.runtime.block_on(secret);

    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.dispatch_action(ide_gpui::deploy::StartSshSession);
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the host key question", |cx| overlay.read_with(cx, |o, _| o.is_open()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Trust and Connect", window, cx)));
    let term = ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    rig.until_clocked("the shell in its folder", |cx| {
        cx.update(|window, _| window.refresh());
        term.read_with(cx, |t, cx| {
            t.tab_count() == 1
                && t.tab_title(0) == Some("Build box")
                && t.active_view().is_some_and(|v| v.read(cx).text().replace('\n', "").contains("cd -- /srv/app"))
        })
    });
}
