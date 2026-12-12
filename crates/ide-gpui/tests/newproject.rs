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
