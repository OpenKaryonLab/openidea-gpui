//! The Maven tool window over the POMs of a project, and the banner that offers to load a changed build file.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::loadchanges::LoadTool;
use ide_gpui::workspace::ToolId;
use std::time::Duration;

const FILES: &[(&str, &[u8])] = &[
    (
        "pom.xml",
        b"<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId><artifactId>shop</artifactId>
<version>1</version><packaging>pom</packaging><modules><module>app</module></modules>
<profiles><profile><id>prod</id></profile></profiles></project>\n",
    ),
    (
        "app/pom.xml",
        b"<project><modelVersion>4.0.0</modelVersion>
<parent><groupId>demo</groupId><artifactId>shop</artifactId><version>1</version></parent>
<artifactId>app</artifactId>
<dependencies>
<dependency><groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version><scope>test</scope></dependency>
</dependencies></project>\n",
    ),
];

fn rig_maven(cx: &mut TestAppContext) -> (common::Rig, gpui_kit::Entity<ide_gpui::maven::MavenPanel>) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Maven, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    rig.until("the POMs", |cx| panel.read_with(cx, |p, _| p.model().is_some_and(|m| m.projects.len() == 2)));
    (rig, panel)
}

fn key_of(rig: &common::Rig, panel: &gpui_kit::Entity<ide_gpui::maven::MavenPanel>, label: &str, nth: usize) -> String {
    let rows = panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    rows.into_iter().filter(|r| r.label == label).nth(nth).unwrap_or_else(|| panic!("no row {label}")).key
}

#[gpui_kit::test]
fn the_window_lists_the_modules_and_makes_runs_of_their_phases(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.pinned(ToolId::Maven)), "a Maven project shows the button");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let rows = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    for row in ["Profiles", "  prod", "shop", "  app", "    Dependencies", "      junit:junit:4.13.2"] {
        assert!(rows.iter().any(|r| r == row), "{row:?} in {rows:#?}");
    }
    let test = key_of(&rig, &panel, "test", 1);
    let config = panel.read_with(&rig.cx, |p, cx| p.config(&test, cx)).unwrap();
    assert_eq!((config.kind.as_str(), config.args.as_slice()), ("maven", ["test".to_owned()].as_slice()));
    assert_eq!(config.cwd.unwrap().0, rig.project().join("app"));

    // Every phase, once Show Basic Phases Only is off; the choice is kept.
    assert!(!rows.iter().any(|r| r.trim() == "generate-sources"));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_basic_phases(false, cx)));
    let rows = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    assert!(rows.iter().any(|r| r.trim() == "generate-sources"));
    let root = rig.project();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.project_opened(root, cx)));
    assert!(!panel.read_with(&rig.cx, |p, _| p.options().basic_phases));
}

#[gpui_kit::test]
fn a_click_on_a_profile_reaches_the_next_run(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let test = key_of(&rig, &panel, "test", 0);
    let args = |rig: &common::Rig| panel.read_with(&rig.cx, |p, cx| p.config(&test, cx)).unwrap().args;
    assert_eq!(args(&rig), ["test"]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle_profile("prod", cx)));
    assert_eq!(args(&rig), ["test", "-Pprod"]);
}

#[gpui_kit::test]
fn jump_to_source_opens_the_declaration_of_a_dependency(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let dependency = key_of(&rig, &panel, "junit:junit:4.13.2", 0);
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.jump_to_dependency(&dependency, window, cx)));
    let pom = rig.project().join("app/pom.xml");
    let ws = rig.ws.clone();
    rig.until("the declaration", |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path == pom && v.state.read(cx).cursor_position().line == 4
            })
        })
    });
}

#[gpui_kit::test]
fn a_changed_pom_offers_to_load_the_changes(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_maven(cx);
    let pom = rig.project().join("pom.xml");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(pom.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == pom)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("load-changes-banner").is_none(), "nothing changed");

    let changes = rig.ws.read_with(&rig.cx, |w, _| w.load_changes().clone());
    let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let seen = asked.clone();
    let _events = rig.cx.update(|_, cx| {
        cx.subscribe(&changes, move |_, e: &ide_gpui::loadchanges::LoadRequested, _| seen.borrow_mut().push(e.0))
    });
    changes.update(&mut rig.cx, |c, cx| c.set(LoadTool::Maven, [(pom, None)].into(), cx));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("load-changes-banner").is_some());
    let button = rig.cx.debug_bounds("load-changes").expect("Load Maven Changes").center();
    rig.cx.simulate_click(button, Default::default());
    rig.cx.run_until_parked();
    assert_eq!(*asked.borrow(), [LoadTool::Maven]);
}

#[gpui_kit::test]
fn a_module_entry_leads_to_the_pom_of_the_module(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_maven(cx);
    let root = rig.project();
    let pom = root.join("pom.xml");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(pom.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    let open = |cx: &gpui_kit::VisualTestContext, path: &std::path::Path| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
    };
    rig.until("the tab", |cx| open(cx, &pom));
    let editor = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let state = editor.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| {
        ide_gpui::keymap::bind(cx);
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            let at = s.text().to_string().find("app</module>").unwrap() + 1;
            let pos = ide_gpui::lsp::pos_at(s.text(), at);
            s.set_cursor_position(gpui_kit::component::input::Position::new(pos.line, pos.col), window, cx);
        })
    });
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    rig.until("the module's POM", |cx| open(cx, &root.join("app/pom.xml")));
}

/// `cargo test -p ide-gpui --test maven_window -- --ignored` (needs `mvn`, a JDK and Maven Central).
#[gpui_kit::test]
#[ignore = "runs a real Maven"]
fn a_reload_reads_the_build_and_an_edit_makes_it_stale(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    panel.read_with(&rig.cx, |p, _| {
        assert_eq!(p.error(), None);
        assert!(p.model().unwrap().synced_at.is_some());
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.expand_all(cx)));
    let changes = rig.ws.read_with(&rig.cx, |w, _| w.load_changes().clone());
    let pom = rig.project().join("app/pom.xml");
    assert!(changes.read_with(&rig.cx, |c, _| c.of(&pom)).is_none());
    let text = std::fs::read_to_string(&pom).unwrap().replace("4.13.2", "4.13.1");
    std::fs::write(&pom, text).unwrap();
    rig.until("the change", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        changes.read_with(cx, |c, _| c.of(&pom).is_some())
    });
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_reload_shows_what_maven_printed(cx: &mut TestAppContext) {
    let (mut rig, panel) = rig_maven(cx);
    let wrapper = rig.project().join("mvnw");
    let script = "#!/bin/sh\necho '[INFO] Scanning for projects...'\necho '[ERROR] no such parent'\nexit 1\n";
    std::fs::write(&wrapper, script).unwrap();
    ide_core::script::make_executable(&wrapper);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(cx)));
    rig.until("the reload", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    let output = panel.read_with(&rig.cx, |p, _| p.output().clone());
    rig.until("the output", |cx| output.read_with(cx, |o, _| o.lines().iter().any(|l| l == "[ERROR] no such parent")));
    assert!(output.read_with(&rig.cx, |o, _| o.lines()[0].contains("mvnw")), "the command line comes first");
    assert!(panel.read_with(&rig.cx, |p, _| p.error().is_some()));

    assert!(rig.cx.debug_bounds("sync-output").is_none());
    let button = rig.cx.debug_bounds("maven-output").expect("the button").center();
    rig.cx.simulate_click(button, Default::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("sync-output").is_some());
}

#[gpui_kit::test]
fn a_separate_pom_is_added_from_the_tree_and_unlinked_again(cx: &mut TestAppContext) {
    let tool: &[u8] = b"<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId>
<artifactId>tool</artifactId><version>1</version></project>\n";
    let mut files = FILES.to_vec();
    files.push(("a/b/c/d/e/tool/pom.xml", tool));
    let mut rig = rig_with(cx, &files);
    rig.trust();
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    let count = |rig: &mut common::Rig, n: usize| {
        let panel = panel.clone();
        rig.until("the model", move |cx| panel.read_with(cx, |p, _| p.model().is_some_and(|m| m.projects.len() == n)));
    };
    count(&mut rig, 2);
    let root = dunce::canonicalize(rig.project()).unwrap();
    let (folder, pom) = (root.join("a/b/c/d/e/tool"), root.join("a/b/c/d/e/tool/pom.xml"));
    let addable = |rig: &common::Rig, path: &std::path::Path| panel.read_with(&rig.cx, |p, _| p.addable(path));
    assert_eq!(addable(&rig, &folder), Some(pom.clone()));
    assert_eq!(addable(&rig, &root.join("app")), None, "already a module");
    assert_eq!(addable(&rig, &root.join("a")), None, "no pom.xml in it");

    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    tree.update_in(&mut rig.cx, |t, window, cx| {
        t.select(folder.clone(), cx);
        t.run_command(ide_gpui::tree::cmd::ADD_MAVEN, window, cx);
    });
    count(&mut rig, 3);
    assert_eq!(addable(&rig, &folder), None);
    // Unlinking what was added only takes the link back; a module of the project's own build is remembered as unlinked.
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_linked(&pom, false, cx)));
    count(&mut rig, 2);
    let app = root.join("app/pom.xml");
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_linked(&app, false, cx)));
    count(&mut rig, 1);
    let settings = |rig: &common::Rig| {
        let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
        let maven = backend.host.project(&backend.window).unwrap().settings.effective().languages.java.maven;
        (maven.linked_projects, maven.unlinked_projects)
    };
    assert_eq!(settings(&rig), (vec![], vec!["app/pom.xml".to_owned()]));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_linked(&app, true, cx)));
    count(&mut rig, 2);
    assert_eq!(settings(&rig), (vec![], vec![]));

    // An alternate POM next to the pom.xml of the same folder.
    let dev = root.join("pom-dev.xml");
    std::fs::write(&dev, tool).unwrap();
    assert_eq!(addable(&rig, &dev), Some(dev.clone()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_linked(&dev, true, cx)));
    count(&mut rig, 3);
    let shown = panel.read_with(&rig.cx, |p, cx| p.visible_rows(cx));
    assert!(shown.iter().any(|r| r == "pom-dev.xml (tool)"), "{shown:#?}");
}

#[gpui_kit::test]
fn trusting_in_the_first_open_question_fills_the_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, FILES);
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    rig.until("the refusal", |cx| panel.read_with(cx, |p, _| p.error().is_some()));
    let root = rig.ws.read_with(&rig.cx, |w, _| w.project().unwrap().root.clone());
    let trust = ide_gpui::trust::Decision::TrustProject;
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.decide_trust(root, trust, cx)));
    rig.until("the POMs", |cx| {
        panel.read_with(cx, |p, _| p.error().is_none() && p.model().is_some_and(|m| m.projects.len() == 2))
    });
}
