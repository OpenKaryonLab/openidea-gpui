//! Remote Host and Deployment Configuration with servers that are local folders: no server is picked without a
//! default, groups are headings, links are marked, and the context menu compares and syncs with the project.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, Modifiers, MouseButton, TestAppContext};
use ide_core::remote_settings::{DeploymentGroup, DeploymentMapping, DeploymentServer, DeploymentType};
use ide_gpui::deploy::{ConfigDialog, RemoteHostPanel, SyncDialog};
use ide_gpui::workspace::ToolId;
use std::path::Path;

fn set(rig: &mut Rig, key: &str, value: impl serde::Serialize) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let scope = ide_workspace::settings::SettingsScope::Global;
    let json = serde_json::to_string(&value).unwrap();
    ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), json).unwrap();
}

fn server(id: &str, root: &Path) -> DeploymentServer {
    DeploymentServer {
        kind: DeploymentType::Local,
        id: id.into(),
        name: id.to_uppercase(),
        root_path: root.to_string_lossy().into_owned(),
        mappings: vec![DeploymentMapping { local: String::new(), deployment: "/".into(), web: String::new() }],
        ..Default::default()
    }
}

fn at(rig: &mut Rig, selector: &str) -> gpui_kit::Point<gpui_kit::Pixels> {
    let selector: &'static str = Box::leak(selector.to_owned().into_boxed_str());
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is not on screen")).center()
}

fn shows(rig: &mut Rig, selector: &'static str) -> bool {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.debug_bounds(selector).is_some()
}

fn click(rig: &mut Rig, selector: &str) {
    let at = at(rig, selector);
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

fn right_click(rig: &mut Rig, selector: &str) {
    let at = at(rig, selector);
    rig.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    rig.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    rig.cx.run_until_parked();
}

fn remote_host(rig: &mut Rig) -> Entity<RemoteHostPanel> {
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::RemoteHost, window, cx)));
    let panel = ws.read_with(&rig.cx, |w, _| w.remote_host_panel());
    let p = panel.clone();
    rig.until("the servers", |cx| p.read_with(cx, |p, _| !p.targets.is_empty()));
    panel
}

fn log(rig: &Rig) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect())
}

#[gpui_kit::test]
fn without_a_default_a_server_is_chosen_and_its_files_compare_with_the_project(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("css/site.css", b"body { color: red }\n"), ("index.html", b"<p>\n")]);
    rig.trust();
    let deployed = rig.dir.path().join("deployed");
    std::fs::create_dir_all(deployed.join("css")).unwrap();
    std::fs::write(deployed.join("css/site.css"), "body {}\n").unwrap();
    std::fs::write(deployed.join("index.html"), "<p>\n").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("index.html", deployed.join("current.html")).unwrap();
    set(&mut rig, "deployment.servers", [server("web", &deployed)]);

    // The only server is not picked, and nothing is uploaded to it.
    let panel = remote_host(&mut rig);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.server.clone()), None);
    assert!(shows(&mut rig, "rh-choose"));
    let ws = rig.ws.clone();
    let file = rig.project().join("index.html");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.dispatch_action(ide_gpui::deploy::UploadToDefaultServer);
    rig.cx.run_until_parked();
    assert!(log(&rig).iter().any(|m| m.starts_with("Choose the default deployment server")), "{:?}", log(&rig));

    // A click connects.
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.choose(Some("web".into()), cx)));
    let root = panel.clone();
    rig.until("the listing", |cx| root.read_with(cx, |p, _| p.root.is_some()));
    let root = panel.read_with(&rig.cx, |p, _| p.root.clone()).unwrap();
    assert!(!shows(&mut rig, "rh-choose"));
    #[cfg(unix)]
    {
        at(&mut rig, &format!("rh-link-{root}/current.html"));
        let plain: &'static str = format!("rh-link-{root}/index.html").leak();
        assert!(!shows(&mut rig, plain), "a file is no link");
    }

    // Compare with Local Version of a file in a folder.
    click(&mut rig, &format!("rh-{root}/css"));
    let (p, css) = (panel.clone(), format!("{root}/css/site.css"));
    rig.until("the folder", |cx| p.read_with(cx, |p, _| p.entry(&css).is_some()));
    right_click(&mut rig, &format!("rh-{root}/css/site.css"));
    click(&mut rig, "rh-menu-1");
    let w = ws.clone();
    rig.until("the diff", |cx| w.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some()));
    let tab = ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().unwrap().0);
    let sides = tab.read_with(&rig.cx, |t, _| t.sides().cloned());
    assert_eq!(sides, Some(("body { color: red }\n".into(), "body {}\n".into())));

    // Sync with Local lists that folder only.
    std::fs::write(rig.project().join("index.html"), "<p>changed\n").unwrap();
    right_click(&mut rig, &format!("rh-{root}/css"));
    click(&mut rig, "rh-menu-2");
    let w = ws.clone();
    rig.until("the comparison", |cx| w.read_with(cx, |w, _| w.deploy_dialog::<SyncDialog>().is_some()));
    let sync: Entity<SyncDialog> = ws.read_with(&rig.cx, |w, _| w.deploy_dialog()).unwrap();
    let listed: Vec<String> = sync.read_with(&rig.cx, |s, _| s.entries.iter().map(|e| e.path.clone()).collect());
    assert_eq!(listed, ["css/site.css"]);
}

#[gpui_kit::test]
fn compare_with_deployed_version_shows_the_editor_text(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("index.html", b"<p>\n")]);
    rig.trust();
    let deployed = rig.dir.path().join("deployed");
    std::fs::create_dir_all(&deployed).unwrap();
    std::fs::write(deployed.join("index.html"), "<p>old\n").unwrap();
    set(&mut rig, "deployment.servers", [server("web", &deployed)]);
    set(&mut rig, "deployment.defaultServer", "web");
    let ws = rig.ws.clone();
    let file = rig.project().join("index.html");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.simulate_input("unsaved ");
    rig.cx.dispatch_action(ide_gpui::deploy::CompareWithDeployed);
    let w = ws.clone();
    rig.until("the diff", |cx| w.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some()));
    let tab = ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().unwrap().0);
    let sides = tab.read_with(&rig.cx, |t, _| t.sides().cloned());
    assert_eq!(sides, Some(("unsaved <p>\n".into(), "<p>old\n".into())));
}

#[gpui_kit::test]
fn groups_and_the_default_are_edited_and_head_the_servers(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.trust();
    let (one, two) = (rig.dir.path().join("one"), rig.dir.path().join("two"));
    std::fs::create_dir_all(&one).unwrap();
    std::fs::create_dir_all(&two).unwrap();
    set(&mut rig, "deployment.servers", [server("web", &one), server("db", &two)]);
    set(&mut rig, "deployment.defaultServer", "web");
    let panel = remote_host(&mut rig);
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.server.clone()).as_deref(), Some("web"));
    assert!(!shows(&mut rig, "rh-group-0"), "no headings without groups");

    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.deployment_configuration(window, cx)));
    let config: Entity<ConfigDialog> = ws.read_with(&rig.cx, |w, _| w.deploy_dialog()).expect("the dialog");
    rig.cx.update(|window, cx| {
        config.update(cx, |c, cx| {
            c.group_name.update(cx, |i, cx| i.set_value("Production", window, cx));
            c.add_group(window, cx);
        })
    });
    rig.cx.run_until_parked();
    click(&mut rig, "deploy-member-db-group-production");
    // The default server's button clears it.
    click(&mut rig, "deploy-default-web");
    let settings = ws.read_with(&rig.cx, |w, _| w.deployment_settings());
    let group =
        DeploymentGroup { id: "group-production".into(), name: "Production".into(), servers: vec!["db".into()] };
    assert_eq!(settings.groups, [group]);
    assert_eq!(settings.default_server, "");
    click(&mut rig, "deploy-config-close");
    assert!(shows(&mut rig, "rh-group-0") && shows(&mut rig, "rh-group-1"), "the group and the other servers");
    assert_eq!(
        panel.read_with(&rig.cx, |p, _| p.server.clone()).as_deref(),
        Some("web"),
        "clearing the default keeps the server shown"
    );
}

#[gpui_kit::test]
fn many_servers_are_filtered_by_name_or_group(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    rig.trust();
    let root = rig.dir.path().to_path_buf();
    let servers = ["web", "db", "cache", "mail", "queue", "search"].map(|id| server(id, &root));
    set(&mut rig, "deployment.servers", &servers[..5]);
    let panel = remote_host(&mut rig);
    assert!(!shows(&mut rig, "rh-filter"), "a short list needs no filter");

    let group = DeploymentGroup { id: "g".into(), name: "Production".into(), servers: vec!["db".into()] };
    set(&mut rig, "deployment.servers", servers);
    set(&mut rig, "deployment.groups", [group]);
    let p = panel.clone();
    rig.until("the new server", |cx| p.read_with(cx, |p, _| p.targets.len() == 6 && p.groups.len() == 1));
    click(&mut rig, "rh-filter");
    rig.cx.simulate_input("SEA");
    assert!(shows(&mut rig, "rh-server-search"));
    assert!(!shows(&mut rig, "rh-server-web") && !shows(&mut rig, "rh-group-1"));
    rig.cx.simulate_keystrokes("escape");
    assert!(shows(&mut rig, "rh-server-web"));
    click(&mut rig, "rh-filter");
    rig.cx.simulate_input("prod");
    assert!(shows(&mut rig, "rh-server-db") && !shows(&mut rig, "rh-server-web"), "a group's name finds its servers");
}
