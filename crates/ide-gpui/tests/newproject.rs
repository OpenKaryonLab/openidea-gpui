//! File › New Project: a generator creates the project, which opens; a generator whose program is missing says so
//! and cannot create.

mod common;

use common::rig_with;
use gpui_kit::{Modifiers, TestAppContext};

fn click(rig: &mut common::Rig, selector: String) {
    let selector: &'static str = Box::leak(selector.into_boxed_str());
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_generator_creates_and_opens_the_project_and_missing_programs_are_listed(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.new_project(window, cx)));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().cloned()).expect("the dialog");

    // A generator that needs a program this machine lacks lists it and cannot create.
    let ids: Vec<String> = dialog.read_with(&rig.cx, |d, _| d.generators.iter().map(|g| g.id.clone()).collect());
    let candidates: Vec<String> = ids
        .iter()
        .filter(|id| {
            ide_scaffold::requirements(id, &Default::default()).is_ok_and(|reqs| reqs.iter().any(|r| !r.satisfied))
        })
        .cloned()
        .collect();
    let mut listed = candidates.is_empty();
    for id in candidates {
        // The list scrolls, so a generator below its fold is selected without a click.
        rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select_id(&id, window, cx)));
        let d = dialog.clone();
        rig.until("the requirements", |cx| d.read_with(cx, |d, _| d.requirements.is_some()));
        let Some(program) = dialog.read_with(&rig.cx, |d, _| d.missing().first().map(|r| r.program.clone())) else {
            continue;
        };
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let selector: &'static str = Box::leak(format!("np-req-{program}").into_boxed_str());
        assert!(rig.cx.debug_bounds(selector).is_some(), "{program} is listed");
        listed = true;
        break;
    }
    assert!(listed, "a generator whose program is missing says so");

    // Empty Project: name and location, Create, and the window opens it.
    click(&mut rig, "np-gen-empty".into());
    let location = rig.dir.path().join("made");
    std::fs::create_dir_all(&location).unwrap();
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_name("demo", window, cx);
            d.set_location(&location.display().to_string(), window, cx);
        })
    });
    click(&mut rig, "np-create".into());
    let ws = rig.ws.clone();
    let want = location.join("demo");
    rig.until("the new project", |cx| {
        ws.read_with(cx, |w, _| {
            w.new_project_dialog().is_none() && w.project().is_some_and(|p| p.root.ends_with("made/demo"))
        })
    });
    assert!(want.is_dir());
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.project().is_some_and(|p| p.trusted)), "a created project is trusted");
}

#[gpui_kit::test]
fn the_welcome_screen_shows_the_new_project_dialog(cx: &mut TestAppContext) {
    use gpui_kit::{AppContext as _, VisualTestContext, WindowOptions};
    use ide_gpui::backend::{Backend, Dirs};
    use ide_gpui::workspace::Workspace;
    cx.executor().allow_parking();
    let dir = tempfile::Builder::new().prefix("gpui-test-").tempdir().unwrap();
    let base = dir.path().to_path_buf();
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Workspace::new(None, window, cx)))
            .unwrap()
    });
    let mut rig = common::Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) };
    click(&mut rig, "welcome-new-project".into());
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().is_some()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("np-gen-empty").is_some(), "the generator list is on screen");
}

#[gpui_kit::test]
fn spring_initializr_options_reach_the_creation_request_and_reset_on_switch(cx: &mut TestAppContext) {
    use std::io::{Read as _, Write as _};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut request = [0_u8; 4096];
        assert!(socket.read(&mut request).unwrap() > 0);
        let body = r#"{
          "bootVersion":{"default":"3.4","values":[{"id":"3.4","name":"3.4"},{"id":"3.5","name":"3.5"}]},
          "dependencies":{"values":[{"name":"Testing","values":[{"id":"web","name":"Web"},{"id":"data","name":"Data"}]}]}
        }"#;
        write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    });

    let mut rig = rig_with(cx, &[]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.new_project(window, cx)));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().cloned()).unwrap();
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            let spring = d.generators.iter_mut().find(|g| g.id == "spring-boot").unwrap();
            // Keep the options inside the test window and serve metadata entirely offline.
            spring.fields.retain(|f| matches!(f.id.as_str(), "server" | "jdk"));
            spring.fields.iter_mut().find(|f| f.id == "server").unwrap().default = url;
            d.select_id("spring-boot", window, cx);
        })
    });
    rig.until("the Spring Boot choices", |cx| {
        dialog.read_with(cx, |d, _| {
            assert!(d.options_error.is_none(), "{:?}", d.options_error);
            d.values.contains_key("bootVersion")
        })
    });
    server.join().unwrap();
    click(&mut rig, "np-choice-bootVersion-3.5".into());
    assert!(rig.cx.debug_bounds("np-sdk-jdk").is_some());
    click(&mut rig, "np-dependency-web".into());
    click(&mut rig, "np-dependency-data".into());
    let values = dialog.read_with(&rig.cx, |d, cx| d.collect(cx));
    assert_eq!(values["bootVersion"], "3.5");
    assert_eq!(values["dependencies"], "web,data");
    click(&mut rig, "np-dependency-web".into());
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.collect(cx))["dependencies"], "data");

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select_id("empty", window, cx)));
    let values = dialog.read_with(&rig.cx, |d, cx| d.collect(cx));
    assert!(!values.contains_key("dependencies") && !values.contains_key("bootVersion"));
}

fn choice(id: &str, options: &[&str], visible: &[(&str, &[&str])]) -> ide_scaffold::Field {
    ide_scaffold::Field {
        id: id.into(),
        label: format!("{id}:"),
        kind: ide_scaffold::FieldKind::Choice {
            options: options
                .iter()
                .map(|o| ide_scaffold::ChoiceOption { value: o.to_string(), label: o.to_string() })
                .collect(),
            segmented: false,
        },
        default: options.first().copied().unwrap_or_default().into(),
        visible: visible
            .iter()
            .map(|(k, v)| (k.to_string(), v.iter().map(|v| v.to_string()).collect::<Vec<_>>()))
            .collect(),
        hint: String::new(),
        remember: false,
    }
}

/// The templates `dotnet new` reports take the place of the fixed list, and only the chosen one's options are sent.
#[gpui_kit::test]
fn installed_dotnet_templates_replace_the_fixed_ones(cx: &mut TestAppContext) {
    use ide_scaffold::FieldKind;
    let mut rig = rig_with(cx, &[]);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.new_project(window, cx)));
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().cloned()).unwrap();
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            // The service answers from this test, not from an installed `dotnet`.
            d.generators.iter_mut().find(|g| g.id == "dotnet").unwrap().dynamic = false;
            d.select_id("dotnet", window, cx);
            d.choose("template", "classlib", cx);
            let mut templates: Vec<String> = (0..20).map(|i| format!("t{i}")).collect();
            templates.extend(["console".into(), "classlib".into()]);
            let templates: Vec<&str> = templates.iter().map(String::as_str).collect();
            let mut text = choice("opt:console:framework", &[], &[("template", &["console"])]);
            text.kind = FieldKind::Text { pattern: None, placeholder: String::new(), readonly: false };
            text.default = "net10.0".into();
            d.set_provider_fields(
                vec![
                    choice("template", &templates, &[]),
                    choice("lang", &[], &[("template", &[""])]),
                    choice("opt:console:language", &["C#", "F#"], &[("template", &["console"])]),
                    text,
                ],
                window,
                cx,
            );
        })
    });
    let sent = |rig: &common::Rig| dialog.read_with(&rig.cx, |d, cx| d.collect_shown(cx));
    let ids: Vec<String> = dialog.read_with(&rig.cx, |d, _| d.fields().iter().map(|f| f.id.clone()).collect());
    assert_eq!(ids.iter().filter(|id| *id == "template").count(), 1, "{ids:?}");
    // What was chosen before the list arrived stays; another template's options are not sent.
    let values = sent(&rig);
    assert_eq!(values["template"], "classlib");
    assert!(!values.keys().any(|k| k == "lang" || k.starts_with("opt:")), "{values:?}");

    // Twenty templates are a menu, not a wall of buttons.
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("np-choice-template-t0").is_none());
    click(&mut rig, "np-menu-template".into());
    rig.cx.simulate_keystrokes("up up enter");
    rig.cx.run_until_parked();
    assert_eq!(sent(&rig)["template"], "console");
    click(&mut rig, "np-choice-opt:console:language-F#".into());
    let values = sent(&rig);
    assert_eq!(values["opt:console:language"], "F#");
    assert_eq!(values["opt:console:framework"], "net10.0");

    // Another generator starts clean.
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select_id("empty", window, cx)));
    assert!(!sent(&rig).keys().any(|k| k.starts_with("opt:")));
}
