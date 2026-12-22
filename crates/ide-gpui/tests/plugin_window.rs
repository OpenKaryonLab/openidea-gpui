//! What a plugin asks of its window, with the `window-ui` fixture (a real WebAssembly plugin): prompts, menus and
//! status items, runs and configurations, terminals, content tabs and diffs, tasks, other commands, and the events
//! it hears.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{ClipboardItem, TestAppContext};
use ide_gpui::plugins::ui::RunCommand;
use ide_gpui::prompt::Level;
use ide_gpui::workspace::ToolId;
use std::path::PathBuf;

const PLUGIN: &str = "test.window-ui";

fn installed(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    let mut rig = rig_with(cx, files);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let ws = rig.ws.clone();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/window-ui");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(fixture, window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the consent question", |cx| {
        o.read_with(cx, |o, _| {
            assert!(!o.notice().is_some_and(|(level, _)| *level == Level::Error), "{:?}", o.notice());
            o.title().is_some()
        })
    });
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    rig.until("its commands", |cx| cx.read(|cx| !ide_gpui::plugins::commands(cx).is_empty()));
    rig.until("its status item", |cx| answer(&ws, cx).is_some());
    rig
}

/// The text of the plugin's status bar item: each command leaves its outcome there.
fn answer(ws: &gpui_kit::Entity<ide_gpui::workspace::Workspace>, cx: &gpui_kit::VisualTestContext) -> Option<String> {
    let bar = ws.read_with(cx, |w, _| w.status_bar().clone());
    bar.read_with(cx, |b, _| b.plugin_list().iter().find(|i| i.id == "answer").map(|i| i.item.text.clone()))
}

fn run(rig: &mut Rig, command: &str, arg: Option<&str>) {
    let run = RunCommand {
        plugin: PLUGIN.into(),
        command: command.into(),
        arg: arg.map(Into::into),
        ..RunCommand::default()
    };
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
}

fn expect(rig: &mut Rig, wanted: &str) {
    for _ in 0..200 {
        if answer(&rig.ws, &rig.cx).as_deref() == Some(wanted) {
            return;
        }
        rig.settle(std::time::Duration::from_millis(100));
    }
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let notice = overlay.read_with(&rig.cx, |o, _| o.notice().cloned());
    panic!("wanted {wanted:?}, got {:?} ({notice:?})", answer(&rig.ws, &rig.cx));
}

fn wait_for_list(rig: &mut Rig, title: &str) -> gpui_kit::Entity<ide_gpui::chooser::Chooser> {
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    let c = chooser.clone();
    rig.until("the list", |cx| c.read_with(cx, |c, _| c.is_open() && c.title() == title));
    // The keys go to what the last frame focused.
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    chooser
}

#[gpui_kit::test]
fn a_plugin_asks_with_lists_and_hears_the_choice(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    run(&mut rig, "pick", None);
    let list = wait_for_list(&mut rig, "Choose a letter");
    assert_eq!(list.read_with(&rig.cx, |c, _| c.labels()), ["Alpha", "Beta", "Gamma"]);
    rig.cx.simulate_input("bet");
    rig.cx.simulate_keystrokes("enter");
    expect(&mut rig, "b");

    run(&mut rig, "pick", None);
    wait_for_list(&mut rig, "Choose a letter");
    rig.cx.simulate_keystrokes("escape");
    expect(&mut rig, "none");

    run(&mut rig, "pick-many", None);
    wait_for_list(&mut rig, "Choose letters");
    rig.cx.simulate_keystrokes("tab down down tab enter");
    expect(&mut rig, "a+c");
}

#[gpui_kit::test]
fn questions_of_one_command_come_one_after_the_other(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    run(&mut rig, "ask-twice", None);
    wait_for_list(&mut rig, "First");
    rig.cx.simulate_keystrokes("enter");
    wait_for_list(&mut rig, "Second");
    rig.cx.simulate_keystrokes("down enter");
    expect(&mut rig, "ab");

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    run(&mut rig, "confirm", None);
    let o = overlay.clone();
    rig.until("the question", |cx| o.read_with(cx, |o, _| o.title() == Some("Deploy now?")));
    assert_eq!(overlay.read_with(&rig.cx, |o, _| o.body().map(str::to_owned)).as_deref(), Some("The site restarts."));
    rig.cx.simulate_keystrokes("escape");
    expect(&mut rig, "no");

    run(&mut rig, "input", None);
    let o = overlay.clone();
    rig.until("the field", |cx| o.read_with(cx, |o, _| o.input().is_some()));
    rig.cx.simulate_input("release");
    rig.cx.simulate_keystrokes("enter");
    expect(&mut rig, "release");
}

#[gpui_kit::test]
fn a_menu_entry_shows_where_it_applies_and_runs_about_the_file(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[("main.rs", b"fn main() {}\n"), ("a.txt", b"text\n")]);
    let ws = rig.ws.clone();
    for (file, wanted) in [("a.txt", vec!["Pick One"]), ("main.rs", vec!["Pick One", "Drain Events"])] {
        let path = rig.project().join(file);
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
        rig.until("the editor", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
        });
        rig.cx.run_until_parked();
        let labels = rig.cx.read(|cx| {
            let backend = ws.read(cx).backend().clone();
            let facts = ide_gpui::plugins::ui::facts(&backend, cx);
            let entries = ide_gpui::plugins::ui::menu("editor.context", &facts, &[], cx);
            entries.into_iter().map(|e| e.title).collect::<Vec<_>>()
        });
        assert_eq!(labels, wanted, "{file}");
        let there = rig.cx.read(|cx| {
            let facts = ide_gpui::plugins::ui::facts(ws.read(cx).backend(), cx);
            ide_gpui::plugins::when::holds(Some("editorFocus && workspaceContains:a.txt"), &facts)
        });
        assert!(there);
    }

    let tree = ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let path = rig.project().join("a.txt");
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| {
            t.select(path.clone(), cx);
            t.run_command(ide_gpui::tree::cmd::PLUGIN, window, cx);
        })
    });
    expect(&mut rig, &format!("about: {}", path.display()));
}

#[gpui_kit::test]
fn a_hidden_command_is_not_in_find_action(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    rig.cx.update(|window, cx| {
        rig.ws.update(cx, |w, cx| w.search_everywhere(ide_gpui::everywhere::Tab::Actions, window, cx))
    });
    rig.cx.run_until_parked();
    let e = rig.ws.read_with(&rig.cx, |w, _| w.everywhere().clone());
    let mut labels = |query: &str| {
        rig.cx.simulate_input(query);
        rig.cx.run_until_parked();
        e.read_with(&rig.cx, |e, _| {
            e.entries(ide_gpui::everywhere::Sec::Actions).iter().map(|a| a.label.clone()).collect::<Vec<_>>()
        })
    };
    assert!(labels("Internal Step").iter().all(|l| !l.contains("Internal Step")));
}

#[gpui_kit::test]
fn a_plugin_runs_an_action_of_the_ide(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    let shown = |rig: &Rig| rig.ws.read_with(&rig.cx, |w, _| w.tool_shown(ToolId::Bookmarks));
    assert!(!shown(&rig));
    run(&mut rig, "execute", None);
    expect(&mut rig, "executed");
    assert!(shown(&rig));
    run(&mut rig, "execute", Some("no.such.action"));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until_clocked("the refusal", |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|(level, _)| *level == Level::Error))
    });
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_plugin_starts_and_stops_its_run(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[("window-ui.marker", b"\n")]);
    let ws = rig.ws.clone();
    let runs = ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    run(&mut rig, "run", None);
    let r = runs.clone();
    rig.until_clocked("the process", |cx| r.read_with(cx, |r, _| r.run_id(0).is_some()));
    expect(&mut rig, "running");
    run(&mut rig, "stop", None);
    let r = runs.clone();
    rig.until_clocked("the exit", |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
}

#[gpui_kit::test]
fn a_plugin_saves_a_configuration_of_its_type(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    let ws = rig.ws.clone();
    let runs = ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let saved = |rig: &Rig| {
        runs.read_with(&rig.cx, |r, _| {
            let mine = r.configs().iter().filter(|c| c.kind == "plugin:test.window-ui:deploy");
            mine.map(|c| (c.id.clone(), c.name.clone())).collect::<Vec<_>>()
        })
    };
    run(&mut rig, "configure", None);
    let w = ws.clone();
    rig.until_clocked("its id", |cx| answer(&w, cx).is_some_and(|a| a.starts_with("plugin:test.window-ui:deploy:")));
    let id = answer(&ws, &rig.cx).unwrap();
    let r = runs.clone();
    rig.until("the list", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.id == id)));
    assert_eq!(saved(&rig), [(id.clone(), "Deploy once".to_owned())]);
    run(&mut rig, "configure", Some(&id));
    let r = runs.clone();
    rig.until("the change", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.name == "Deploy twice")));
    assert_eq!(saved(&rig), [(id, "Deploy twice".to_owned())], "the same configuration, not a second one");
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_plugin_terminal_keeps_its_tab(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    let term = rig.ws.read_with(&rig.cx, |w, _| w.terminal().clone());
    let shells = |rig: &Rig| {
        term.read_with(&rig.cx, |t, _| (0..t.tab_count()).filter(|i| t.tab_title(*i) == Some("Plugin Shell")).count())
    };
    run(&mut rig, "terminal", None);
    let t = term.clone();
    rig.until_clocked("its output", |cx| {
        t.read_with(cx, |t, cx| t.active_view().is_some_and(|v| v.read(cx).text().contains("plugin-shell")))
    });
    expect(&mut rig, "terminal");
    run(&mut rig, "about", None);
    expect(&mut rig, "about: nothing");
    run(&mut rig, "terminal", None);
    expect(&mut rig, "terminal");
    assert_eq!(shells(&rig), 1, "the running tab is reused");
}

#[gpui_kit::test]
fn a_content_tab_hands_its_text_back(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    run(&mut rig, "content", None);
    let ws = rig.ws.clone();
    let key = ide_gpui::plugins::content::tab_key(PLUGIN, "notes");
    let w = ws.clone();
    rig.until("the tab", |cx| w.read_with(cx, |w, cx| w.plugin_content(&key, cx).is_some()));
    expect(&mut rig, "content");
    let view = ws.read_with(&rig.cx, |w, cx| w.plugin_content(&key, cx)).unwrap();
    let editor = view.read_with(&rig.cx, |v, _| v.editor().clone());
    rig.cx.update(|window, cx| editor.update(cx, |e, cx| e.insert("Hi ", window, cx)));
    assert!(view.read_with(&rig.cx, |v, cx| v.is_dirty(cx)));
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.run("save", cx)));
    let v = view.clone();
    rig.until_clocked("the reply", |cx| v.read_with(cx, |v, _| v.status() == "Saved 11 bytes"));
    assert!(!view.read_with(&rig.cx, |v, cx| v.is_dirty(cx)));

    run(&mut rig, "diff", None);
    rig.until("the diff", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some()));
}

#[gpui_kit::test]
fn a_plugin_reads_the_clipboard_and_its_task_can_be_cancelled(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    rig.cx.update(|_, cx| cx.write_to_clipboard(ClipboardItem::new_string("copied".into())));
    run(&mut rig, "clipboard", None);
    expect(&mut rig, "copied");

    run(&mut rig, "task", None);
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    let b = bar.clone();
    rig.until_clocked("the task", |cx| b.read_with(cx, |b, _| b.tasks().iter().any(|(t, _)| t.contains("Long work"))));
    rig.cx.update(|_, cx| bar.update(cx, |b, _| b.cancel_first_task()));
    expect(&mut rig, "cancelled");
    let b = bar.clone();
    rig.until_clocked("no task", |cx| b.read_with(cx, |b, _| b.tasks().is_empty()));
}

#[gpui_kit::test]
fn a_plugin_hears_what_happens_in_the_window(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[("a.txt", b"one\ntwo\n"), ("src/b.txt", b"b\n")]);
    run(&mut rig, "subscribe", None);
    expect(&mut rig, "subscribed");
    let (ws, path) = (rig.ws.clone(), rig.project().join("a.txt"));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let w = ws.clone();
    rig.until("the editor", |cx| w.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selections(&[(5..5, false)], cx)));
    rig.settle(std::time::Duration::from_millis(900));
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x", window, cx)));
    rig.settle(std::time::Duration::from_millis(300));
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    rig.settle(std::time::Duration::from_millis(900));
    let tree = ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let folder = rig.project().join("src");
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.open_folder(&folder, window, cx)));
    let file = rig.project().join("a.txt");
    let event = ide_core::IdeEvent::Diagnostics { path: file.into(), source: "test".into(), items: Vec::new() };
    ws.read_with(&rig.cx, |w, _| w.backend().clone()).emit(event);
    let mut heard = String::new();
    let wanted = [
        "opened:a.txt",
        "changed:a.txt",
        "saved:a.txt",
        "caret:1:1",
        "settled:1:1",
        "project-tree-expanded",
        "problems-changed",
    ];
    for _ in 0..40 {
        rig.settle(std::time::Duration::from_millis(300));
        run(&mut rig, "drain", None);
        rig.settle(std::time::Duration::from_millis(100));
        heard.push_str(&answer(&ws, &rig.cx).unwrap_or_default());
        if wanted.iter().all(|w| heard.contains(w)) {
            return;
        }
    }
    panic!("missing {:?} in {heard}", wanted.iter().filter(|w| !heard.contains(**w)).collect::<Vec<_>>());
}
