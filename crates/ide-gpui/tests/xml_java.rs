//! Go to Declaration on Java names in Spring bean XML: a class segment opens the class, a package segment its folder.

mod common;

use gpui_kit::TestAppContext;
use gpui_kit::component::input::{GoToDefinition, Position};

const BEANS: &str = "<beans>\n  <bean class=\"com.acme.Outer$Inner\"/>\n</beans>\n";
const OUTER: &str = "package com.acme;\n\npublic class Outer {\n    public static class Inner {}\n}\n";

#[gpui_kit::test]
fn a_bean_class_leads_to_the_class_and_its_package_to_the_folder(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(
        cx,
        &[
            ("src/main/resources/beans.xml", BEANS.as_bytes()),
            ("src/main/java/com/acme/Outer.java", OUTER.as_bytes()),
            ("src/main/java/com/other/Inner.java", b"package com.other;\n\npublic class Inner {}\n"),
            ("pom.xml", b"<project><modelVersion>4.0.0</modelVersion></project>\n"),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let ws = rig.ws.clone();
    let beans = rig.project().join("src/main/resources/beans.xml");
    let outer = rig.project().join("src/main/java/com/acme/Outer.java");
    for (column, line) in [(30, 3), (24, 2)] {
        let beans = beans.clone();
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(beans.clone(), None, window, cx)));
        rig.until("the XML", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == beans))
        });
        let state = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
        let (w, outer) = (ws.clone(), outer.clone());
        // The index may still be filling when it is asked first.
        rig.until_clocked("the class", move |cx| {
            let there = w.read_with(cx, |w, cx| {
                w.active_editor(cx).is_some_and(|v| {
                    let v = v.read(cx);
                    let s = v.state.read(cx);
                    v.path == outer && ide_gpui::lsp::pos_at(s.text(), s.cursor()).line == line
                })
            });
            let in_xml = w.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path != outer));
            if in_xml {
                state.update_in(cx, |s, window, cx| s.set_cursor_position(Position::new(1, column), window, cx));
                cx.dispatch_action(GoToDefinition);
            }
            there
        });
    }

    let b = beans.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(b, None, window, cx)));
    let state = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.set_cursor_position(Position::new(1, 20), window, cx));
    rig.cx.dispatch_action(GoToDefinition);
    let tree = ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let folder = rig.project().join("src/main/java/com/acme");
    rig.until_clocked("the package's folder", |cx| tree.read_with(cx, |t, _| t.selected() == Some(folder.as_path())));
}

#[gpui_kit::test]
fn a_dtd_is_generated_for_a_writable_xml_file_only(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.xml", b"<r><a/></r>\n".as_slice()), ("b.txt", b"<r/>\n")]);
    let ws = rig.ws.clone();
    let open = |rig: &mut common::Rig, name: &str| {
        let path = rig.project().join(name);
        let file = path.clone();
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        rig.until("the file", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
        });
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.dispatch_action(ide_gpui::xmldtd::GenerateDtd);
        rig.cx.run_until_parked();
        ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap().read(cx).text(cx))
    };
    let text = open(&mut rig, "a.xml");
    assert!(text.starts_with("<!DOCTYPE r [\n") && text.ends_with("<!ELEMENT a EMPTY>\n]>\n<r><a/></r>\n"), "{text}");
    assert_eq!(open(&mut rig, "b.txt"), "<r/>\n");
}
