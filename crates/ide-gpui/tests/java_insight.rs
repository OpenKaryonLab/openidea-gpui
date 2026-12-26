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
    rig.until_clocked("the declaration", |cx| {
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
    rig.until_clocked("the icon", |cx| view.read_with(cx, |v, _| recursive(v, 2)));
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
    rig.until_clocked("the folder", |cx| ws.read_with(cx, |w, cx| w.tree().read(cx).selection().contains(&folder)));
}

/// Runs the action called `title` from Show Context Actions at the caret of `view`.
fn context_action(rig: &mut Rig, view: &Entity<ide_gpui::editor::DocView>, title: &'static str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.simulate_keystrokes("alt-enter");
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
}

fn text_of(rig: &Rig, view: &Entity<ide_gpui::editor::DocView>) -> String {
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn a_string_is_broken_on_its_line_breaks_from_the_context_actions(cx: &mut TestAppContext) {
    let java = b"class A {\n    String a = \"usage:\\n  run\\n\";\n}\n";
    let mut rig = rig_java(cx, &[("A.java", java)]);
    let view = open_at(&mut rig, "A.java", "\"usa");
    context_action(&mut rig, &view, "Break string on '\\n'");
    assert_eq!(text_of(&rig, &view), "class A {\n    String a = \"usage:\\n\" +\n            \"  run\\n\";\n}\n");
    rig.cx.dispatch_action(gpui_kit::component::input::Undo);
    assert_eq!(text_of(&rig, &view).as_bytes(), java, "one step");
}

#[gpui_kit::test]
fn a_text_block_becomes_a_string_from_the_context_actions(cx: &mut TestAppContext) {
    let java = b"class A {\n\tString a = \"\"\"\n\t\tusage:\n\t\t  \"run\"\n\t\t\"\"\";\n}\n";
    let mut rig = rig_java(cx, &[("A.java", java)]);
    let view = open_at(&mut rig, "A.java", "usage");
    context_action(&mut rig, &view, "Replace with regular string literal");
    assert_eq!(
        text_of(&rig, &view),
        "class A {\n\tString a = \"usage:\\n\" +\n\t\t\t\"  \\\"run\\\"\\n\";\n}\n",
        "with the file's own indentation"
    );
    rig.cx.dispatch_action(gpui_kit::component::input::Undo);
    assert_eq!(text_of(&rig, &view).as_bytes(), java, "one step");
}

#[gpui_kit::test]
fn the_text_of_a_concatenation_is_copied_from_the_context_actions(cx: &mut TestAppContext) {
    let java = b"class A {\n  String a = \"select \" + n + \" rows\";\n}\n";
    let mut rig = rig_java(cx, &[("A.java", java)]);
    let view = open_at(&mut rig, "A.java", "\"sel");
    context_action(&mut rig, &view, "Copy string concatenation text to the clipboard");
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
fn the_queries_jpa_and_spring_data_name_are_coloured_as_sql(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[]);
    let lines: Vec<String> = [
        "@NamedNativeQueries({",
        "  @NamedNativeQuery(name = \"where\", query = \"delete from users\"),",
        "})",
        "@jakarta.persistence.NamedQuery(name = \"b\", query = \"select u \" + \"from Users u \" + \"where u.id = 1\")",
        "interface R {",
        "  @NativeQuery(\"select 1\") int a();",
        "  @NativeQuery(value = \"select 2\", countQuery = \"select count(*) \" + \"from users\", name = \"from\") int b();",
        "}",
    ]
    .map(String::from)
    .to_vec();
    let styles = rig.cx.update(|_, cx| ide_gpui::syntax::line_styles("java", &lines, cx));
    let colour = |line: usize, word: &str| {
        let at = lines[line].rfind(word).unwrap();
        styles[line].iter().rev().find(|(r, _)| r.contains(&at)).and_then(|(_, s)| s.color)
    };
    let (string, keyword) = (colour(1, "where"), colour(1, "delete"));
    assert_ne!(keyword, string);
    // Each literal is read on its own: one that starts in the middle of a statement stays a string.
    for (line, word) in [(1, "from"), (3, "select"), (5, "select"), (6, "select"), (6, "select 2")] {
        assert_eq!(colour(line, word), keyword, "{word} on line {line}");
    }
    assert_eq!(colour(6, "from"), string, "a query's name is no SQL");
}

#[gpui_kit::test]
fn hovering_a_catalog_accessor_shows_its_coordinates(cx: &mut TestAppContext) {
    let toml = "[versions]\nktor = \"2.3.4\"\n\n[libraries]\nktor-client = { module = \"io.ktor:client\", version.ref = \"ktor\" }\n";
    let script = "dependencies {\n  implementation(libs.ktor.client)\n  add(\"api\", libs.findLibrary(\"ktor.client\").get())\n}\n";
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
    let by_name = hover(&mut rig, script.find("ktor.client\"").unwrap() + 1);
    assert!(by_name.contains("io.ktor:client:2.3.4"), "{by_name}");
    let off = hover(&mut rig, script.find("implementation").unwrap() + 1);
    assert!(!off.contains("io.ktor"), "{off}");
}

#[gpui_kit::test]
fn a_dependency_declared_twice_is_marked_and_removed_from_the_context_actions(cx: &mut TestAppContext) {
    let dependency = |group: &str, version: &str| {
        format!(
            "    <dependency>\n      <groupId>{group}</groupId>\n      <artifactId>lombok</artifactId>\n      <version>{version}</version>\n    </dependency>\n"
        )
    };
    let (first, second) = (dependency("org.projectlombok", "1"), dependency("${lombok.group}", "2"));
    let pom = |dependencies: &str| {
        format!(
            "<project xmlns=\"http://maven.apache.org/POM/4.0.0\">\n  <artifactId>a</artifactId>\n  <properties>\n    <lombok.group>org.projectlombok</lombok.group>\n  </properties>\n  <dependencies>\n{dependencies}  </dependencies>\n</project>\n"
        )
    };
    let text = pom(&format!("{first}{second}"));
    let mut rig = rig_java(cx, &[("pom.xml", text.as_bytes()), ("A.java", b"")]);
    let view = open_at(&mut rig, "pom.xml", "<version>2");
    let (ws, path) = (rig.ws.clone(), view.read_with(&rig.cx, |v, _| v.path.clone()));
    let messages = |cx: &gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            let intel = w.intel().read(cx);
            intel.diagnostics_for(&path).iter().map(|d| d.message.clone()).collect::<Vec<_>>()
        })
    };
    rig.until("the warnings", |cx| {
        cx.executor().advance_clock(Duration::from_millis(400));
        messages(cx).len() == 2
    });
    assert_eq!(messages(&rig.cx)[1], "Duplicate dependency 'org.projectlombok:lombok' (also declared on line 7)");
    context_action(&mut rig, &view, "Remove duplicate dependency");
    assert_eq!(text_of(&rig, &view), pom(&first));
    rig.until("no warnings", |cx| {
        cx.executor().advance_clock(Duration::from_millis(400));
        messages(cx).is_empty()
    });
}

#[gpui_kit::test]
fn a_dependency_is_typed_with_completion_and_an_artifact_brings_its_group_and_version(cx: &mut TestAppContext) {
    let pom =
        |dependencies: &str| format!("<project>\n  <dependencies>\n{dependencies}  </dependencies>\n</project>\n");
    let text = pom("    \n");
    let (mut rig, _) = common::rig_fake_with(cx, &[("pom.xml", text.as_bytes())], |project| {
        let base = project.parent().unwrap();
        let repo = base.join("repository");
        let jar = repo.join("org/demo/demo-artifact/1.4/demo-artifact-1.4.jar");
        std::fs::create_dir_all(jar.parent().unwrap()).unwrap();
        std::fs::write(jar, b"").unwrap();
        let settings = format!("[languages.java.maven]\nlocalRepository = {:?}\n", repo.display().to_string());
        std::fs::write(base.join("config/settings.toml"), settings).unwrap();
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let view = open_at(&mut rig, "pom.xml", "<dependencies>\n    ");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let offered = |rig: &mut Rig, label: &'static str| {
        rig.until(label, |cx| {
            cx.executor().advance_clock(Duration::from_millis(50));
            state.read_with(cx, |s, _| {
                let menu = s.completion_menu_state();
                menu.open && menu.items.first().is_some_and(|i| i.label == label)
            })
        });
        rig.cx.simulate_keystrokes("enter");
        rig.cx.run_until_parked();
    };
    rig.cx.simulate_input("<");
    offered(&mut rig, "dependency");
    let element = "    <dependency>\n      <groupId></groupId>\n      <artifactId></artifactId>\n    </dependency>\n";
    assert_eq!(text_of(&rig, &view), pom(element));
    let caret = state.read_with(&rig.cx, |s, _| s.cursor());
    assert!(text_of(&rig, &view)[..caret].ends_with("<groupId>"), "at the first field");

    rig.cx.simulate_keystrokes("tab");
    rig.cx.simulate_input("demo-a");
    offered(&mut rig, "demo-artifact");
    let element = "    <dependency>\n      <groupId>org.demo</groupId>\n      <artifactId>demo-artifact</artifactId>\n      <version>1.4</version>\n    </dependency>\n";
    assert_eq!(text_of(&rig, &view), pom(element));
    let caret = state.read_with(&rig.cx, |s, _| s.cursor());
    assert!(text_of(&rig, &view)[..caret].ends_with("<artifactId>demo-artifact"), "behind what was chosen");
}
