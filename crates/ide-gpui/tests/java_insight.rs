//! Java editing help beside the language server, which is the fake one here.

mod common;

use common::Rig;
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::decor::MarkKind;
use std::time::Duration;

/// A trusted project whose Java files the fake server answers for.
fn rig_java(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    let (mut rig, _) = common::rig_fake_with(cx, files, |project| {
        let languages = project.parent().unwrap().join("config/languages");
        let fake = std::fs::read_to_string(languages.join("fake.toml")).unwrap();
        let java = fake.replace("id = \"fake\"", "id = \"java\"").replace("[\"fk\"]", "[\"java\"]");
        std::fs::write(languages.join("java.toml"), java.replace("\n\n", "\ntree-sitter = \"java\"\n\n")).unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig
}

/// Opens `name` and puts the caret after `before`.
fn open_at(rig: &mut Rig, name: &str, before: &str) -> Entity<ide_gpui::editor::DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = view.read_with(&rig.cx, |v, cx| v.text(cx)).find(before).unwrap() + before.len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx)
    });
    view
}

/// Go to Declaration leads to `line` of `target`.
fn leads_to(rig: &mut Rig, target: &str, line: u32) {
    let target = rig.project().join(target);
    rig.cx.simulate_keystrokes("cmd-b");
    let ws = rig.ws.clone();
    rig.until("the declaration", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path == target && v.state.read(cx).cursor_position().line == line
            })
        })
    });
}

#[gpui_kit::test]
fn a_call_that_reaches_its_own_method_gets_the_recursion_icon(cx: &mut TestAppContext) {
    let text = "class Calc {
  int fact(int n) {
    return fact(n - 1); //def 1:6
  }
  int sum(int n) {
    return sum(n, 0); //def 7:6
  }
  int sum(int n, int acc) { return acc; }
}
";
    let mut rig = rig_java(cx, &[("Calc.java", text.as_bytes())]);
    let view = open_at(&mut rig, "Calc.java", "class ");
    let recursive = |v: &ide_gpui::editor::DocView, row| {
        (0..3).any(|n| v.decor.marks.nth(row, n).is_some_and(|m| matches!(m.kind, MarkKind::Recursive)))
    };
    rig.until("the icon", |cx| {
        cx.executor().advance_clock(Duration::from_millis(500));
        view.read_with(cx, |v, _| recursive(v, 2))
    });
    view.read_with(&rig.cx, |v, _| assert!(!recursive(v, 5), "a call of the other overload"));
}

#[gpui_kit::test]
fn go_to_declaration_of_a_property_key_opens_the_configuration_file(cx: &mut TestAppContext) {
    let java = b"class A {\n  @Value(\"${app.mail.host}\") String a; //nodef\n  String b = env.getProperty(\"app.name\"); //nodef\n}\n";
    let mut rig = rig_java(
        cx,
        &[
            ("src/main/java/A.java", java),
            ("src/main/resources/application.yml", b"app:\n  mail:\n    port: 1\n    host: x\n"),
            ("src/main/resources/application.properties", b"# names\napp.name=Demo\n"),
        ],
    );
    open_at(&mut rig, "src/main/java/A.java", "app.mail.h");
    leads_to(&mut rig, "src/main/resources/application.yml", 3);
    open_at(&mut rig, "src/main/java/A.java", "\"app.na");
    leads_to(&mut rig, "src/main/resources/application.properties", 1);
}

#[gpui_kit::test]
fn go_to_declaration_of_a_package_segment_selects_its_folder(cx: &mut TestAppContext) {
    let java = b"package com.acme.app;\n\nimport com.acme.util.Text; //nodef\n\nclass A {}\n";
    let mut rig = rig_java(
        cx,
        &[
            ("src/main/java/com/acme/app/A.java", java),
            ("src/main/java/com/acme/util/Text.java", b"package com.acme.util;\nclass Text {}\n"),
        ],
    );
    open_at(&mut rig, "src/main/java/com/acme/app/A.java", "import com.acme.ut");
    rig.cx.simulate_keystrokes("cmd-b");
    let folder = rig.project().join("src/main/java/com/acme/util");
    let ws = rig.ws.clone();
    rig.until("the folder", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        ws.read_with(cx, |w, cx| w.tree().read(cx).selection().contains(&folder))
    });
}

#[gpui_kit::test]
fn the_text_of_a_concatenation_is_copied_from_the_context_actions(cx: &mut TestAppContext) {
    let java = b"class A {\n  String a = \"select \" + n + \" rows\";\n}\n";
    let mut rig = rig_java(cx, &[("A.java", java)]);
    let view = open_at(&mut rig, "A.java", "\"sel");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.simulate_keystrokes("alt-enter");
    let title = "Copy string concatenation text to the clipboard";
    let s = state.clone();
    rig.until("the action", |cx| {
        s.read_with(cx, |s, _| s.code_action_menu_state().items.iter().any(|i| i.action.title == title))
    });
    let index = state
        .read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().position(|i| i.action.title == title))
        .unwrap();
    for _ in 0..index {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let copied = rig.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("select ? rows"));
}

#[gpui_kit::test]
fn the_sql_of_a_mybatis_annotation_is_coloured_as_sql(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[]);
    let lines: Vec<String> = [
        "interface M {",
        "  @Select(\"select id from users\") int a();",
        "  @Update({\"update users\", \"set id = 1\"}) int b();",
        "  @Delete(\"delete from \" + \"users\") int c();",
        "  @Named(\"select id from users\") int d();",
        "}",
    ]
    .map(String::from)
    .to_vec();
    let styles = rig.cx.update(|_, cx| ide_gpui::syntax::line_styles("java", &lines, cx));
    let colour = |line: usize, word: &str| {
        let at = lines[line].find(word).unwrap();
        styles[line].iter().rev().find(|(r, _)| r.contains(&at)).and_then(|(_, s)| s.color)
    };
    let string = colour(4, "select");
    let keyword = colour(1, "select");
    assert_ne!(keyword, string);
    for (line, word) in [(1, "from"), (2, "update"), (2, "set"), (3, "delete"), (3, "from")] {
        assert_eq!(colour(line, word), keyword, "{word} on line {line}");
    }
}

#[gpui_kit::test]
fn hovering_a_catalog_accessor_shows_its_coordinates(cx: &mut TestAppContext) {
    let toml = "[versions]\nktor = \"2.3.4\"\n\n[libraries]\nktor-client = { module = \"io.ktor:client\", version.ref = \"ktor\" }\n";
    let script = "dependencies {\n  implementation(libs.ktor.client)\n}\n";
    let mut rig = rig_java(
        cx,
        &[("gradle/libs.versions.toml", toml.as_bytes()), ("build.gradle", script.as_bytes()), ("A.java", b"")],
    );
    let view = open_at(&mut rig, "build.gradle", "libs.kt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let provider = state.read_with(&rig.cx, |s, _| s.lsp().hover_provider.clone()).expect("a hover provider");
    let text = state.read_with(&rig.cx, |s, _| s.text().clone());
    let hover = |rig: &mut Rig, at: usize| {
        let task = rig.cx.update(|window, cx| provider.hover(&text, at, window, cx));
        let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
        let to = answer.clone();
        rig.cx.update(|_, cx| cx.spawn(async move |_| *to.borrow_mut() = Some(task.await)).detach());
        rig.until("the hover", |_| answer.borrow().is_some());
        format!("{:?}", answer.borrow_mut().take())
    };
    let on = hover(&mut rig, script.find("ktor").unwrap() + 1);
    assert!(on.contains("io.ktor:client:2.3.4") && on.contains("libs.versions.toml"), "{on}");
    let off = hover(&mut rig, script.find("implementation").unwrap() + 1);
    assert!(!off.contains("io.ktor"), "{off}");
}
