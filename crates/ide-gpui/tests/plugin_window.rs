//! What a plugin asks of its window, with the `window-ui` fixture (a real WebAssembly plugin): prompts, menus and
//! status items, runs and configurations, terminals, content tabs and diffs, tasks, other commands, and the events
//! it hears.

#![allow(clippy::single_range_in_vec_init)]

mod common;

use common::{Rig, rig_with};
use gpui_kit::{AppContext as _, ClipboardItem, Focusable as _, Modifiers, MouseButton, TestAppContext, px};
use ide_gpui::plugins::ui::RunCommand;
use ide_gpui::prompt::Level;
use ide_gpui::workspace::ToolId;
use std::ops::Range;
use std::path::PathBuf;

const PLUGIN: &str = "test.window-ui";

fn installed(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    let mut rig = with_plugin(cx, files, "window-ui");
    let ws = rig.ws.clone();
    rig.until("its status item", |cx| answer(&ws, cx).is_some());
    rig
}

fn with_plugin(cx: &mut TestAppContext, files: &[(&str, &[u8])], fixture: &str) -> Rig {
    let mut rig = rig_with(cx, files);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let ws = rig.ws.clone();
    // These have no commands.
    let commands = !["syntax-decorations", "settings-controls", "settings-long", "change-review"]
        .iter()
        .any(|f| fixture.ends_with(f));
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures").join(fixture);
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
    if commands {
        rig.until("its commands", |cx| cx.read(|cx| !ide_gpui::plugins::commands(cx).is_empty()));
    }
    rig
}

/// Balloons cover what is at the bottom right of the window.
fn hide_balloons(rig: &mut Rig) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|_, cx| {
        overlay.update(cx, |o, cx| {
            let ids: Vec<u64> = o.log().iter().map(|e| e.id).collect();
            ids.into_iter().for_each(|id| o.dismiss_balloon(id, cx));
        })
    });
    rig.cx.run_until_parked();
}

fn grant(rig: &mut Rig, plugin: &str, capability: &str, on: bool) {
    let ws = rig.ws.clone();
    let plugins = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    plugins.set_capability(plugin, capability, on).unwrap();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.refresh_plugins(cx)));
    rig.cx.run_until_parked();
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
fn a_plugin_adds_to_its_list_page_by_page_as_the_user_types(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    run(&mut rig, "pick-search", None);
    let list = wait_for_list(&mut rig, "Reviewers");
    let labels = |cx: &gpui_kit::VisualTestContext| list.read_with(cx, |c, _| c.labels());
    assert_eq!(labels(&rig.cx), ["Alpha"]);
    rig.cx.simulate_keystrokes("tab");

    // Rows the plugin finds show even when the text is not in them; Down on the last one loads the next page.
    rig.cx.simulate_input("bo");
    rig.until_clocked("the first page", |cx| labels(cx) == ["User bo"]);
    rig.cx.simulate_keystrokes("down");
    rig.until("the second page", |cx| labels(cx) == ["User bo", "User bo-2"]);
    rig.cx.simulate_keystrokes("down tab");

    rig.cx.update(|window, cx| list.update(cx, |c, cx| c.set_query("fail", window, cx)));
    rig.until_clocked("the failure", |cx| list.read_with(cx, |c, _| c.error() == Some("Try again")));
    refresh(&mut rig);
    click(&mut rig, "chooser-more");
    rig.until_clocked("the retry", |cx| labels(cx) == ["User fail"]);

    // What was ticked before a search stays ticked.
    rig.cx.simulate_keystrokes("enter");
    expect(&mut rig, "a+bo-2");

    run(&mut rig, "pick-search", None);
    wait_for_list(&mut rig, "Reviewers");
    rig.cx.simulate_keystrokes("escape");
    expect(&mut rig, "none");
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
            let entries = ide_gpui::plugins::ui::menu("editor.context", &facts, &[], &backend.window, cx);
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
    // By the clock: on a slow machine `settle` moves it by less than its span.
    for _ in 0..10 {
        rig.settle(std::time::Duration::from_millis(50));
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(100));
    }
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
    for n in 0..40 {
        rig.settle(std::time::Duration::from_millis(300));
        // Its answer replaces a mark, so that a late one is waited for and not lost to the next.
        let mark = format!("about: {n}");
        run(&mut rig, "about", Some(&n.to_string()));
        expect(&mut rig, &mark);
        run(&mut rig, "drain", None);
        rig.until_clocked("the events", |cx| answer(&ws, cx).as_ref() != Some(&mark));
        heard.push_str(&answer(&ws, &rig.cx).unwrap_or_default());
        if wanted.iter().all(|w| heard.contains(w)) {
            return;
        }
    }
    panic!("missing {:?} in {heard}", wanted.iter().filter(|w| !heard.contains(**w)).collect::<Vec<_>>());
}

fn press(rig: &mut Rig, selector: &str, button: MouseButton) {
    let selector: &'static str = selector.to_owned().leak();
    let at = common::settled(&mut rig.cx, selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_mouse_move(at, None, Modifiers::none());
    common::press(&mut rig.cx, selector, button, Modifiers::none(), 1);
    rig.cx.run_until_parked();
}

fn click(rig: &mut Rig, selector: &str) {
    press(rig, selector, MouseButton::Left)
}

#[cfg(unix)]
fn sh(id: &str, args: &[&str]) -> ide_run::RunConfig {
    serde_json::from_value(serde_json::json!({
        "id": id, "name": id, "kind": "shell", "command": "sh", "args": args, "cwd": null, "env": {},
        "detected": false, "isTest": false, "debugAdapter": null,
    }))
    .unwrap()
}

#[cfg(unix)]
fn printed(rig: &mut Rig, runs: &gpui_kit::Entity<ide_gpui::run::Run>, start: &str) -> usize {
    let line = |r: &ide_gpui::run::Run, cx: &gpui_kit::App| {
        r.view(0).and_then(|v| v.read(cx).text().lines().position(|l| l.starts_with(start)))
    };
    rig.until_clocked(start, |cx| runs.read_with(cx, |r, cx| line(r, cx).is_some()));
    runs.read_with(&rig.cx, line).unwrap()
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_plugin_colours_and_links_a_run_console_and_adds_a_button(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    let ws = rig.ws.clone();
    let runs = ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    run(&mut rig, "rules", None);
    expect(&mut rig, "coloured");
    let config = sh("noisy", &["-c", "echo 'see T-42 danger'; sleep 60"]);
    rig.cx.update(|window, cx| {
        ws.update(cx, |w, cx| w.open_tool(ToolId::Run, window, cx));
        runs.update(cx, |r, cx| r.start(config, cx));
    });
    let row = printed(&mut rig, &runs, "see T-42");
    rig.cx.run_until_parked();
    let view = runs.read_with(&rig.cx, |r, _| r.view(0).unwrap().clone());
    let looks = view.read_with(&rig.cx, |v, cx| v.plugin_looks(cx));
    let red = looks.values().filter(|l| l.bold && l.fg == Some(alacritty_terminal::vte::ansi::NamedColor::Red));
    assert_eq!(red.count(), "danger".len());
    let at = view.read_with(&rig.cx, |v, _| v.position_of(row, 5));
    rig.cx.simulate_click(at, Modifiers::none());
    expect(&mut rig, "T-42 ticket");

    click(&mut rig, "plugin-tool-test.window-ui-where");
    expect(&mut rig, "noisy true");
    rig.cx.update(|_, cx| runs.update(cx, |r, cx| r.stop(0, cx)));
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_run_starts_on_the_device_a_plugin_lists(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    let runs = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let config = sh("boards", &["-c", "echo \"on $BOARD as $1\"", "on-board"]);
    let saved = config.clone();
    rig.cx.update(|_, cx| runs.update(cx, |r, cx| r.save(saved, cx)));
    let r = runs.clone();
    rig.until("the configuration", |cx| r.read_with(cx, |r, _| r.configs().iter().any(|c| c.id == "boards")));
    rig.cx.update(|_, cx| runs.update(cx, |r, cx| r.select("boards", cx)));
    let r = runs.clone();
    rig.until("the running device", |cx| {
        r.read_with(cx, |r, _| r.chosen_device(&config).is_some_and(|(_, d)| d.name == "Board B"))
    });

    click(&mut rig, "run-devices");
    click(&mut rig, "run-device-a");
    let config = runs.read_with(&rig.cx, |r, _| r.selected_config().cloned().unwrap());
    rig.cx.update(|_, cx| runs.update(cx, |r, cx| r.start(config.clone(), cx)));
    printed(&mut rig, &runs, "on Board A as ready-a");
    let kept = runs.read_with(&rig.cx, |r, _| r.selected_config().cloned().unwrap());
    assert_eq!(kept.args, config.args, "the configuration itself has no device");

    let again = sh("plain", &["-c", "echo \"on $BOARD.\""]);
    let r = runs.clone();
    assert!(r.read_with(&rig.cx, |r, _| r.chosen_device(&again).is_none()));
}

#[gpui_kit::test]
fn the_database_tree_has_a_menu_with_the_plugins_entries(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    let file = rig.project().join("app.db");
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_tool(ToolId::Database, window, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.database_panel());
    std::fs::write(&file, b"").unwrap();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.add_sqlite(file, cx)));
    let p = panel.clone();
    rig.until("the connection", |cx| p.read_with(cx, |p, _| !p.connected.is_empty()));
    let source = panel.read_with(&rig.cx, |p, _| p.sources[0].id.clone());
    click(&mut rig, "db-console");
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    let key = ide_gpui::db::console_key(&source);
    let tab = editors.read_with(&rig.cx, |e, _| e.extra(&key)).expect("the console");
    let console = tab.downcast::<ide_gpui::db::Console>().unwrap_or_else(|_| panic!("a console"));
    rig.cx.update(|window, cx| {
        console.update(cx, |c, cx| {
            c.set_text("create table people(id integer primary key, name text)", window, cx);
            c.execute(cx);
        })
    });
    let c = console.clone();
    rig.until("the statement", |cx| c.read_with(cx, |c, _| !c.running));
    press(&mut rig, "db-node-app.db/main", MouseButton::Right);
    click(&mut rig, "db-menu-3");
    let p = panel.clone();
    rig.until("the new table", |cx| p.read_with(cx, |p, _| p.tables(&source, "main").is_some_and(|t| !t.is_empty())));
    let id = panel.read_with(&rig.cx, |p, _| p.sources[0].id.clone());
    let table = ide_gpui::db::Node::Table(id, "main".into(), "people".into());
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.toggle(table, cx)));
    let found = |rig: &mut Rig| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.debug_bounds("db-node-app.db/main/people/id").is_some()
    };
    for _ in 0..100 {
        if found(&mut rig) {
            break;
        }
        rig.settle(std::time::Duration::from_millis(50));
    }
    for (node, wanted) in [
        ("app.db", "app.db sqlite false"),
        ("app.db/main", "main schema"),
        ("app.db/main/people", "main people table"),
        ("app.db/main/people/id", "people id INTEGER true"),
    ] {
        press(&mut rig, &format!("db-node-{node}"), MouseButton::Right);
        click(&mut rig, "db-menu-100");
        expect(&mut rig, wanted);
    }
}

#[gpui_kit::test]
fn a_plugin_adds_to_the_branches_popup_and_compares_revisions(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[("a.txt", b"one\n")]);
    let dir = rig.project();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    let commit = |text: &str, subject: &str| {
        std::fs::write(dir.join("a.txt"), text).unwrap();
        common::git_cli(&dir, &["add", "a.txt"]);
        let who = ["-c", "user.name=T", "-c", "user.email=t@example.com", "-c", "commit.gpgsign=false"];
        common::git_cli(&dir, &[&who[..], &["commit", "-m", subject]].concat());
        common::git_cli(&dir, &["rev-parse", "HEAD"]).trim().to_owned()
    };
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.init_repository(cx)));
    let g = git.clone();
    rig.until("init", |cx| g.read_with(cx, |g, _| g.busy.is_none() && g.repo == ide_gpui::git::RepoState::Repo));
    let (old, new) = (commit("one\n", "first"), commit("two\n", "second"));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    let g = git.clone();
    rig.until("the branch", |cx| {
        g.read_with(cx, |g, _| g.busy.is_none() && g.branch_name().is_some() && !g.branches.is_empty())
    });
    let name = git.read_with(&rig.cx, |g, _| g.branch_name().unwrap().to_owned());

    let bar = rig.ws.read_with(&rig.cx, |w, _| w.git_bar().clone());
    rig.cx.update(|_, cx| bar.update(cx, |b, cx| b.toggle(cx)));
    click(&mut rig, "git-plugin-test.window-ui-git");
    expect(&mut rig, "1 none");
    rig.cx.update(|_, cx| bar.update(cx, |b, cx| b.toggle(cx)));
    press(&mut rig, &format!("git-branch-row-{name}"), MouseButton::Right);
    click(&mut rig, "git-popup-branch-menu-100");
    expect(&mut rig, &format!("1 refs/heads/{name}"));

    // The menu of commits: the clicked one alone, or all picked ones with the newest first.
    rig.cx.update(|_, cx| {
        rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Git, cx));
        git.update(cx, |g, cx| g.load_log(true, cx));
    });
    let g = git.clone();
    rig.until("the log", |cx| g.read_with(cx, |g, _| g.log.len() == 2));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.log_panel());
    let labels = panel.read_with(&rig.cx, |p, cx| p.commit_menu_labels(&old, cx));
    assert_eq!(labels.last().map(String::as_str), Some("Tell Commits"), "{labels:?}");
    let tell = |rig: &mut Rig| {
        rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.run_commit(old.clone(), 1_000_000, window, cx)));
    };
    tell(&mut rig);
    expect(&mut rig, "first");
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| p.pick(old.clone(), false, false, cx));
        panel.update(cx, |p, cx| p.pick(new.clone(), false, true, cx));
    });
    tell(&mut rig);
    expect(&mut rig, "second+first");

    // The menus of changed files, of a commit and of the working tree.
    rig.until("its files", |cx| g.read_with(cx, |g, _| !g.commit_files.is_empty()));
    hide_balloons(&mut rig);
    press(&mut rig, "git-details-file-0", MouseButton::Right);
    click(&mut rig, "git-files-menu-0");
    expect(&mut rig, "a.txt");
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
    let g = git.clone();
    rig.until("the new file", |cx| g.read_with(cx, |g, _| g.busy.is_none() && !g.changes.is_empty()));
    let commit = rig.ws.read_with(&rig.cx, |w, _| w.commit_panel());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Commit, cx)));
    let row = |rows: Vec<(String, usize, bool)>| rows.into_iter().map(|r| r.0).find(|k| k.contains("b.txt"));
    rig.until("its row", |cx| commit.read_with(cx, |c, _| row(c.visible()).is_some()));
    rig.cx.update(|window, cx| {
        let key = row(commit.read(cx).visible()).unwrap();
        commit.update(cx, |p, cx| {
            p.open_menu(&key, window.mouse_position(), cx);
            p.run_command(1_000_000, window, cx)
        });
    });
    expect(&mut rig, "b.txt");

    run(&mut rig, "compare", Some(&format!("{}|{old}|{new}", dir.display())));
    expect(&mut rig, "compared");
    let editors = rig.ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.until("the comparison", |cx| editors.read_with(cx, |e, _| e.diff_tab().is_some()));
}

#[gpui_kit::test]
fn a_pane_of_a_plugin_groups_the_project_view(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 4] = [("mod_a.go", b""), ("mod_b.go", b""), ("other.go", b""), ("sub/mod_c.go", b"")];
    let mut rig = with_plugin(cx, &files, "project-view");
    let ws = rig.ws.clone();
    let tree = ws.read_with(&rig.cx, |w, _| w.tree().clone());
    let names = |rig: &Rig| tree.read_with(&rig.cx, |t, _| t.visible());
    let wait = |rig: &mut Rig, wanted: &[&str]| {
        for _ in 0..100 {
            if names(rig) == wanted {
                return;
            }
            rig.settle(std::time::Duration::from_millis(50));
        }
        panic!("wanted {wanted:?}, got {:?}", names(rig));
    };
    let command = |rig: &mut Rig, command: &str, arg: Option<String>| {
        let run =
            RunCommand { plugin: "test.project-view".into(), command: command.into(), arg, ..RunCommand::default() };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    };
    wait(&mut rig, &["sub", "mod_a.go", "mod_b.go", "other.go"]);

    // The options menu of the Project view has the pane, after the built-in one.
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.open_options(window.mouse_position(), cx)));
    click(&mut rig, &format!("tree-options-{}", ide_gpui::tree::cmd::PANE + 1));
    wait(&mut rig, &["mod", "sub", "other.go"]);
    click(&mut rig, "tree-row-0");
    wait(&mut rig, &["mod", "mod_a.go", "mod_b.go", "sub", "other.go"]);

    // A virtual folder is no file: no path to act on, only entries that ask for the pane.
    assert_eq!(tree.read_with(&rig.cx, |t, _| t.selection()), Vec::<PathBuf>::new());
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.run_command(ide_gpui::tree::cmd::DELETE, window, cx)));
    assert!(rig.project().join("mod_a.go").exists());
    press(&mut rig, "tree-row-0", MouseButton::Right);
    assert!(rig.cx.debug_bounds("tree-menu-0").is_none(), "no New");
    click(&mut rig, &format!("tree-menu-{}", ide_gpui::tree::cmd::PLUGIN));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let wanted = serde_json::json!({
        "viewId": "plugin:test.project-view:grouped", "nodes": [{"id": "mod", "kind": "virtualFolder"}],
    });
    let mut told = None;
    for _ in 0..100 {
        told = overlay.read_with(&rig.cx, |o, _| o.notice().map(|(_, text)| text.clone()));
        if told.as_ref().is_some_and(|t| t.starts_with("Where")) {
            break;
        }
        rig.settle(std::time::Duration::from_millis(50));
    }
    let told = told.unwrap_or_default();
    let told: serde_json::Value = serde_json::from_str(told.trim_start_matches("Where: ")).expect(&told);
    assert_eq!(told, wanted);

    // The plugin's rules change, and it selects a file inside a closed group.
    command(&mut rig, "regroup", None);
    wait(&mut rig, &["mod", "sub", "mod_a.go", "mod_b.go", "other.go"]);
    click(&mut rig, "tree-row-0");
    wait(&mut rig, &["mod"]);
    let file = rig.project().join("sub").join("mod_c.go");
    command(&mut rig, "locate", Some(file.to_string_lossy().into_owned()));
    wait(&mut rig, &["mod", "sub", "mod", "mod_c.go", "mod_a.go", "mod_b.go", "other.go"]);
    assert_eq!(tree.read_with(&rig.cx, |t, _| t.selected().map(Into::into)), Some(file));

    // Back to the built-in pane.
    rig.cx.update(|_, cx| tree.update(cx, |t, cx| t.choose_pane(None, cx)));
    wait(&mut rig, &["sub", "mod_c.go", "mod_a.go", "mod_b.go", "other.go"]);
}

fn view_panel(rig: &Rig, key: &str) -> gpui_kit::Entity<ide_gpui::plugins::view::PluginViewPanel> {
    let ws = rig.ws.clone();
    ws.read_with(&rig.cx, |w, _| w.plugin_panel(key).cloned()).expect("the plugin's tool window")
}

#[gpui_kit::test]
fn a_view_of_a_plugin_is_a_tool_window(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[("a.txt", b"one"), ("b.rs", b"fn b() {}")]);
    let ws = rig.ws.clone();
    let stripe = |rig: &mut Rig, key: &str| {
        let selector: &'static str = Box::leak(format!("stripe-plugin.test.window-ui.{key}").into_boxed_str());
        rig.cx.debug_bounds(selector).is_some()
    };
    assert!(stripe(&mut rig, "outline") && stripe(&mut rig, "group:data"));
    assert!(!stripe(&mut rig, "rust-only"), "its `when` does not hold");

    click(&mut rig, "stripe-plugin.test.window-ui.outline");
    let outline = view_panel(&rig, "plugin.test.window-ui.outline");
    let panel = outline.clone();
    rig.until("the tree", |cx| panel.read_with(cx, |p, _| p.labels() == ["Group", "Other"]));
    // The arrow asks the plugin, which gives the children.
    click(&mut rig, "plugin-view-fold-group:1");
    rig.until("the children", |cx| panel.read_with(cx, |p, _| p.labels() == ["Group", "  Leaf", "Other"]));
    click(&mut rig, "plugin-view-row-leaf:1");
    expect(&mut rig, r#"outline Select("leaf:1")"#);
    // The keyboard: Left goes to the parent, then closes it.
    rig.cx.simulate_keystrokes("left");
    expect(&mut rig, r#"outline Select("group:1")"#);
    rig.cx.simulate_keystrokes("left");
    expect(&mut rig, r#"outline Collapse("group:1")"#);
    rig.until("the closed tree", |cx| panel.read_with(cx, |p, _| p.labels() == ["Group", "Other"]));
    rig.cx.simulate_keystrokes("down enter");
    expect(&mut rig, r#"outline Activate("leaf:2")"#);
    // The menu of an item has the entries declared for its kind, told its key.
    press(&mut rig, "plugin-view-row-group:1", MouseButton::Right);
    assert!(rig.cx.debug_bounds("plugin-view-menu-100").is_none(), "nothing for a group");
    press(&mut rig, "plugin-view-row-leaf:2", MouseButton::Right);
    // The view tells what is selected on its own: a command run at once can be answered before it.
    expect(&mut rig, r#"outline Select("leaf:2")"#);
    click(&mut rig, "plugin-view-menu-100");
    expect(&mut rig, "about: leaf:2");
    click(&mut rig, "plugin-view-button-reset");
    expect(&mut rig, r#"outline Button("reset")"#);

    // Without its plugin the window is gone; it opens again with it.
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).expect("the plugin host");
    let open = |rig: &Rig| ws.read_with(&rig.cx, |w, _| w.open_right().map(|t| t.name()));
    for (on, wanted) in [(false, None), (true, Some("plugin.test.window-ui.outline"))] {
        host.set_enabled(PLUGIN, on).unwrap();
        for _ in 0..100 {
            if open(&rig) == wanted {
                break;
            }
            rig.settle(std::time::Duration::from_millis(50));
        }
        assert_eq!(open(&rig), wanted);
    }

    // A `when` that starts to hold brings its view.
    let file = rig.project().join("b.rs");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    for _ in 0..100 {
        if stripe(&mut rig, "rust-only") {
            break;
        }
        rig.settle(std::time::Duration::from_millis(50));
    }
    assert!(stripe(&mut rig, "rust-only"));
}

#[gpui_kit::test]
fn grouped_views_are_tabs_with_a_badge_a_form_and_a_table(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[("a.txt", b"one")]);
    let ws = rig.ws.clone();
    let key = "plugin.test.window-ui.group:data";
    let tool = ws.read_with(&rig.cx, |w, _| w.tools().into_iter().find(|t| t.name() == key)).expect("the group");
    // A badge shows without the window having been opened.
    run(&mut rig, "badge", Some("form=3"));
    run(&mut rig, "badge", Some("numbers=4"));
    rig.until("the sum", |cx| ws.read_with(cx, |w, cx| w.badge(tool, cx).as_deref() == Some("7")));

    click(&mut rig, "stripe-plugin.test.window-ui.group:data");
    let panel = view_panel(&rig, key);
    let form = |p: &ide_gpui::plugins::view::PluginViewPanel, name: &str| match p.content().map(|c| &c.body) {
        Some(ide_plugin::ViewBody::Form(f)) => f[0].value == ide_plugin::FieldValue::Text(name.into()),
        _ => false,
    };
    rig.until("the form", |cx| panel.read_with(cx, |p, _| form(p, "")));
    click(&mut rig, "plugin-field-name");
    rig.cx.simulate_input("Ada");
    rig.cx.simulate_keystrokes("enter");
    expect(&mut rig, r#"form Field("name", "Ada")"#);
    rig.until("the kept name", |cx| panel.read_with(cx, |p, _| form(p, "Ada")));
    click(&mut rig, "plugin-field-on");
    expect(&mut rig, r#"form Field("on", "true")"#);

    // The plugin brings up the other tab: a table read as it scrolls, sorted by its headers, edited in place.
    run(&mut rig, "reveal", Some("numbers"));
    let rows = |p: &ide_gpui::plugins::view::PluginViewPanel| match p.content().map(|c| &c.body) {
        Some(ide_plugin::ViewBody::Table(t)) => Some((t.total_rows, t.rows.len(), t.sort.map(|s| s.descending))),
        _ => None,
    };
    rig.until("the table", |cx| panel.read_with(cx, |p, _| rows(p).is_some_and(|r| r.0 == 1000)));
    click(&mut rig, "plugin-column-0");
    rig.until("the other order", |cx| panel.read_with(cx, |p, _| rows(p).is_some_and(|r| r.2 == Some(true))));
    let at = rig.cx.debug_bounds("plugin-cell-1-1").expect("a cell").center();
    for click_count in [1, 2] {
        let (position, modifiers, button) = (at, Modifiers::none(), MouseButton::Left);
        rig.cx.simulate_event(gpui_kit::MouseDownEvent {
            position,
            modifiers,
            button,
            click_count,
            first_mouse: false,
        });
        rig.cx.simulate_event(gpui_kit::MouseUpEvent { position, modifiers, button, click_count });
    }
    rig.cx.simulate_input("9");
    rig.cx.simulate_keystrokes("enter");
    expect(&mut rig, r#"numbers Cell { row: 1, column: 1, value: "9" }"#);
    press(&mut rig, "plugin-table-row-2", MouseButton::Right);
    click(&mut rig, "plugin-view-menu-2");
    expect(&mut rig, "numbers DeleteRows([2])");

    // Hidden stays hidden, and closing keeps the button.
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.toggle_tool(tool, cx)));
    assert!(ws.read_with(&rig.cx, |w, _| w.pinned(tool) && w.open_tools().1 != Some(tool)));
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.hide_stripe_button(tool, cx)));
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.refresh_plugins(cx)));
    rig.settle(std::time::Duration::from_millis(100));
    assert!(!ws.read_with(&rig.cx, |w, _| w.pinned(tool)));
}

#[gpui_kit::test]
fn a_plugin_marks_text_and_its_card_has_buttons(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"let value = 1;\nnext\n")], "decorations");
    let ws = rig.ws.clone();
    let path = rig.project().join("a.txt");
    let command = |rig: &mut Rig, command: &str| {
        let run = RunCommand {
            plugin: "decorations".into(),
            command: command.into(),
            arg: Some(path.to_string_lossy().into_owned()),
            ..RunCommand::default()
        };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    };
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let messages = |cx: &gpui_kit::VisualTestContext| {
        state.read_with(cx, |s, _| {
            s.inlay_hints().iter().map(|h| (h.offset, h.label.to_string(), h.color.is_some())).collect::<Vec<_>>()
        })
    };
    command(&mut rig, "thread");
    rig.until("the message", |cx| messages(cx) == [(14, "1 comment".to_owned(), true)]);
    assert_eq!(view.read_with(&rig.cx, |v, _| v.plugin_marked()), [Range { start: 4, end: 9 }]);

    // The mark follows the text; what is typed at the end of the line goes before the message, a new line under it.
    let caret = |rig: &mut Rig, column| {
        rig.cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.focus(window, cx);
                s.set_cursor_position(gpui_kit::component::input::Position::new(0, column), window, cx);
            })
        });
    };
    caret(&mut rig, 0);
    rig.cx.simulate_input("  ");
    caret(&mut rig, 16);
    rig.cx.simulate_input("x\n");
    rig.cx.run_until_parked();
    assert_eq!(view.read_with(&rig.cx, |v, _| v.plugin_marked()), [Range { start: 6, end: 11 }]);
    assert_eq!(messages(&rig.cx), [(17, "1 comment".to_owned(), true)]);

    let card = |cx: &gpui_kit::VisualTestContext| {
        state.read_with(cx, |s, _| {
            s.hover_popover().map(|h| match &h.hover.contents {
                lsp_types::HoverContents::Markup(m) => m.value.clone(),
                _ => String::new(),
            })
        })
    };
    let point_at = |rig: &mut Rig, at: gpui_kit::Point<gpui_kit::Pixels>| {
        rig.cx.simulate_mouse_move(at, None, Modifiers::none());
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(600));
        rig.cx.run_until_parked();
    };
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let bounds = |rig: &Rig, r: std::ops::Range<usize>| state.read_with(&rig.cx, |s, _| s.range_to_bounds(&r).unwrap());
    // Beside the message there is no card, on it there is.
    let end = bounds(&rig, 17..17);
    let row = end.top() + px(8.);
    point_at(&mut rig, gpui_kit::point(end.right() + px(60.), row));
    assert_eq!(card(&rig.cx), None);
    point_at(&mut rig, gpui_kit::point(end.right() - px(12.), row));
    assert_eq!(card(&rig.cx).as_deref(), Some("**Rename this**"));
    // The card holds while the pointer rests, and shows what the plugin publishes meanwhile.
    command(&mut rig, "reply");
    rig.until("the new text", |cx| card(cx).as_deref() == Some("**Fixed**"));
    command(&mut rig, "thread");
    rig.until("the old text", |cx| card(cx).as_deref() == Some("**Rename this**"));

    let word = bounds(&rig, 4..9).center();
    point_at(&mut rig, word);
    assert_eq!(card(&rig.cx).as_deref(), Some("**Rename this**"));
    click(&mut rig, "plugin-card-action-0");
    assert_eq!(card(&rig.cx), None, "a button closes the card");
    rig.until("the reply", |cx| messages(cx).iter().any(|m| m.1 == "2 comments"));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("tree-badge-0").is_some(), "the file has the plugin's badge");

    // A card with more than four actions keeps three buttons; the others are in a menu, which Escape closes.
    command(&mut rig, "long-thread");
    rig.until("the comment", |cx| messages(cx).iter().any(|m| m.1 == "1 comment"));
    let open_more = |rig: &mut Rig| {
        point_at(rig, gpui_kit::point(word.x, word.y + px(60.)));
        point_at(rig, word);
        assert!(rig.cx.debug_bounds("plugin-card-action-2").is_some());
        assert!(rig.cx.debug_bounds("plugin-card-action-3").is_none());
        click(rig, "plugin-card-more");
        refresh(rig);
        assert!(rig.cx.debug_bounds("plugin-card-menu-2").is_some());
        assert!(rig.cx.debug_bounds("plugin-card-menu-3").is_none());
    };
    open_more(&mut rig);
    rig.cx.simulate_keystrokes("escape");
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("plugin-card-menu-0").is_none());
    open_more(&mut rig);
    click(&mut rig, "plugin-card-menu-2");
    rig.until("the reply from the menu", |cx| messages(cx).iter().any(|m| m.1 == "2 comments"));
}

#[gpui_kit::test]
fn a_plugin_colours_text_from_the_syntax_tree(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 2] = [("a.js", b"const a = 1;\n"), ("a.py", b"a = 1\n")];
    let mut rig = with_plugin(cx, &files, "syntax-decorations");
    let ws = rig.ws.clone();
    let open = |rig: &mut Rig, name: &str| {
        let path = rig.project().join(name);
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
        rig.until("the editor", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
        });
        ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
    };
    let view = open(&mut rig, "a.js");
    let coloured = |cx: &gpui_kit::VisualTestContext| view.read_with(cx, |v, cx| v.plugin_coloured(cx));
    // The fixture colours the first node inside another, the `const` keyword, once the text was edited.
    rig.cx.update(|window, cx| {
        view.read(cx).state.clone().update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
        })
    });
    rig.cx.simulate_input("  ");
    rig.until_clocked("the colour", |cx| coloured(cx) == [Range { start: 2, end: 7 }]);
    rig.cx.simulate_input("/**/ ");
    rig.until_clocked("the colour of the new tree", |cx| coloured(cx) == [Range { start: 2, end: 6 }]);

    let other = open(&mut rig, "a.py");
    rig.settle(std::time::Duration::from_millis(300));
    assert!(other.read_with(&rig.cx, |v, cx| v.plugin_coloured(cx)).is_empty(), "not a language of the plugin");
}

fn settings_view(rig: &mut Rig) -> gpui_kit::Entity<ide_gpui::settings::SettingsView> {
    let mut found = None;
    rig.until("the Settings window", |cx| {
        found = cx.update(|_, cx| ide_gpui::settings::dialog_view(cx));
        found.is_some()
    });
    refresh(rig);
    found.unwrap()
}

fn refresh(rig: &mut Rig) {
    for _ in 0..2 {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
    }
    rig.cx.run_until_parked();
}

fn choose(rig: &mut Rig, selector: &'static str) {
    rig.until(selector, |cx| {
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds(selector).is_some()
    });
    let at = rig.cx.debug_bounds(selector).unwrap();
    // Checkboxes and radios answer on their mark and label, at the start of the row.
    rig.cx.simulate_click(at.origin + gpui_kit::point(px(8.), px(8.)), Modifiers::default());
    refresh(rig);
}

fn plugin_page(rig: &mut Rig, plugin: &str) -> gpui_kit::Entity<ide_gpui::settings::SettingsView> {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let mut page = None;
    rig.until("the plugin's page", |cx| {
        page = cx.update(|_, cx| ide_gpui::plugins::settings::page_id(plugin, None, false, cx));
        page.is_some()
    });
    rig.cx.update(|window, cx| ide_gpui::settings::open(backend, page.as_deref(), window, cx));
    settings_view(rig)
}

fn apply_settings(rig: &mut Rig, view: &gpui_kit::Entity<ide_gpui::settings::SettingsView>) {
    let draft = view.read_with(&rig.cx, |v, _| v.draft.clone());
    rig.cx.update(|window, cx| ide_gpui::plugins::settings::apply(&draft, false, window, cx).detach());
    rig.cx.run_until_parked();
}

fn stored(rig: &Rig, plugin: &str) -> serde_json::Value {
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    serde_json::json!(host.global_settings.effective().plugins.get(plugin))
}

#[gpui_kit::test]
fn a_plugin_page_shows_the_controls_its_settings_ask_for(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"a\n")], "settings-controls");
    let view = plugin_page(&mut rig, "settings-controls");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.selected(cx)).as_deref(), Some("plugins.settings-controls"));
    assert!(rig.cx.debug_bounds("plugin-setting-density").is_some());
    assert!(rig.cx.debug_bounds("plugin-setting-rowHeight").is_none(), "its condition does not hold");
    assert!(rig.cx.debug_bounds("plugin-setting-folderColor").is_some());

    choose(&mut rig, "plugin-setting-density-custom");
    let slider = rig.cx.debug_bounds("plugin-setting-rowHeight").expect("shown for the custom density");
    // The control is at the right of the row: its left end is the smallest height.
    rig.cx.simulate_click(gpui_kit::point(slider.right() - px(255.), slider.center().y), Modifiers::default());
    choose(&mut rig, "plugin-setting-folders-none");
    assert!(rig.cx.debug_bounds("plugin-setting-folderColor").is_none(), "no folders, no colour");
    choose(&mut rig, "plugin-setting-packs-react");
    assert_eq!(stored(&rig, "settings-controls"), serde_json::Value::Null, "nothing is written before Apply");

    apply_settings(&mut rig, &view);
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    // The settings are written one after the other.
    let want =
        serde_json::json!({ "density": "custom", "folders": "none", "packs": ["react", "rust"], "rowHeight": 16 });
    rig.until("the write", |_| {
        serde_json::json!(host.global_settings.effective().plugins.get("settings-controls")) == want
    });
    rig.settle(std::time::Duration::from_millis(200));
    assert_eq!(stored(&rig, "settings-controls"), want);
    // Back to the default is a choice too, and is kept.
    choose(&mut rig, "plugin-setting-density-comfortable");
    apply_settings(&mut rig, &view);
    rig.until("the second write", |_| {
        host.global_settings.effective().plugins["settings-controls"]["density"] == "comfortable"
    });
}

#[gpui_kit::test]
fn a_plugin_opens_its_page_and_an_action_there_applies_the_settings_first(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"a\n")], "settings-pages");
    let ws = rig.ws.clone();
    let command = |command: &str, arg: Option<&str>| RunCommand {
        plugin: "settings-pages".into(),
        command: command.into(),
        arg: arg.map(Into::into),
        ..RunCommand::default()
    };
    let run = command("open-settings", Some("llm"));
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    let view = settings_view(&mut rig);
    let page = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.selected(cx)).unwrap().to_string();
    assert_eq!(page(&rig), "plugins.settings-pages.settings:llm");

    choose(&mut rig, "plugin-setting-profiles-add");
    choose(&mut rig, "plugin-setting-profiles-add");
    choose(&mut rig, "plugin-setting-profiles-remove-1");
    let draft = view.read_with(&rig.cx, |v, _| v.draft.clone());
    let key = ide_workspace::settings::plugin_setting("settings-pages", "profiles");
    let limit = |rig: &Rig| {
        draft.read_with(&rig.cx, |d, _| d.get(&key, ide_gpui::settings::PageScope::Chosen)[0]["limit"].clone())
    };
    // Text that is no number is refused, and Apply says so instead of dropping it.
    choose(&mut rig, "plugin-setting-profiles-0-limit");
    rig.cx.simulate_input("x");
    apply_settings(&mut rig, &view);
    assert_eq!(limit(&rig), 2048);
    let error = draft.read_with(&rig.cx, |d, _| d.error().map(str::to_owned));
    assert_eq!(error.as_deref(), Some("The value exceeds this setting's limits."));
    rig.cx.simulate_keystrokes("backspace 1");
    assert_eq!(limit(&rig), 12048);

    choose(&mut rig, "plugin-settings-action-0");
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the plugin's answer", |cx| {
        overlay.read_with(cx, |o, _| o.notice().is_some_and(|(_, text)| text.contains("Read 1 saved profile(s)")))
    });
    assert_eq!(stored(&rig, "settings-pages")["profiles"][0]["limit"], 12048);

    let run = command("open-permissions", None);
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    let shown = view.clone();
    rig.until("the permissions", |cx| {
        shown.read_with(cx, |v, cx| v.selected(cx)).as_deref() == Some("plugins.settings-pages.permissions")
    });
}

#[gpui_kit::test]
fn a_host_a_setting_names_is_asked_about_when_it_is_applied(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"a\n")], "net-setting");
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let info = move || plugins.list(None).plugins.into_iter().find(|p| p.id == "netsetting").unwrap();
    let view = plugin_page(&mut rig, "netsetting");
    choose(&mut rig, "plugin-permission-net:setting:server");
    let granted = info.clone();
    rig.until("the permission", |_| granted().capabilities.iter().any(|c| c.id == "net:setting:server" && c.granted));
    refresh(&mut rig);
    let field = rig.cx.debug_bounds("plugin-setting-server").unwrap();
    rig.cx.simulate_click(gpui_kit::point(field.right() - px(100.), field.center().y), Modifiers::default());
    rig.cx.simulate_input("https://api.example.com/v1");
    apply_settings(&mut rig, &view);
    choose(&mut rig, "plugin-host-allow");
    rig.until("the approval", |_| {
        info().net_settings.iter().any(|n| !n.http && n.host.as_deref() == Some("api.example.com"))
    });
}

#[gpui_kit::test]
fn a_plugins_secret_is_typed_on_its_page_and_never_shown(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"a\n")], "api14");
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let view = plugin_page(&mut rig, "api14");
    choose(&mut rig, "plugin-secret-token");
    rig.cx.simulate_input("s3cret");
    rig.cx.simulate_keystrokes("enter");
    rig.until("the secret", |_| plugins.secrets("api14").unwrap() == [("token".to_owned(), true)]);
    assert!(!view.read_with(&rig.cx, |v, cx| v.draft.read(cx).modified()), "a secret is no setting");
    choose(&mut rig, "plugin-secret-clear-token");
    rig.until("no secret", |_| plugins.secrets("api14").unwrap() == [("token".to_owned(), false)]);
}

#[gpui_kit::test]
fn secrets_a_plugin_stores_while_it_runs_are_listed_and_removed_one_by_one(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    run(&mut rig, "save-passwords", None);
    expect(&mut rig, "saved");
    plugin_page(&mut rig, PLUGIN);
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("plugin-secret-remove-connection/db.one").is_some());
    choose(&mut rig, "plugin-secret-remove-connection/db-two");
    rig.until("one secret", |_| plugins.secrets(PLUGIN).unwrap() == [("connection/db.one".to_owned(), true)]);
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("plugin-secret-remove-connection/db-two").is_none());
    assert!(rig.cx.debug_bounds("plugin-secret-remove-connection/db.one").is_some());
}

#[gpui_kit::test]
fn a_linked_plugin_waits_until_the_user_allows_it(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n")]);
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/settings-pages");
    plugins.link(&fixture).unwrap();
    let ws = rig.ws.clone();
    let page = rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_plugins(window, cx)));
    page.update(&mut rig.cx, |p, cx| p.refresh(cx));
    choose(&mut rig, "plugin-review-settings-pages");
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert_eq!(
        overlay.read_with(&rig.cx, |o, _| o.title().map(str::to_owned)).as_deref(),
        Some("Allow Model Profiles to run?")
    );
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Allow", window, cx)));
    rig.until("its commands", |cx| cx.read(|cx| !ide_gpui::plugins::commands(cx).is_empty()));
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("plugin-review-settings-pages").is_none());
    assert!(rig.cx.debug_bounds("plugin-settings-settings-pages").is_some(), "and its settings are a click away");
}

/// Runs `command` of the `maven-build` fixture and waits for its notification.
#[cfg(unix)]
fn maven_says(rig: &mut Rig, command: &str, arg: Option<&str>, wanted: &str) {
    let run = RunCommand {
        plugin: "maven-build".into(),
        command: command.into(),
        arg: arg.map(Into::into),
        ..RunCommand::default()
    };
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until_clocked(wanted, |cx| overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text == wanted)));
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_plugin_reads_reloads_and_runs_the_maven_build(cx: &mut TestAppContext) {
    const POM: &[u8] =
        b"<project><modelVersion>4.0.0</modelVersion><groupId>demo</groupId><artifactId>shop</artifactId>
<version>1</version><packaging>pom</packaging><modules><module>app</module></modules></project>\n";
    const APP: &[u8] = b"<project><modelVersion>4.0.0</modelVersion>
<parent><groupId>demo</groupId><artifactId>shop</artifactId><version>1</version></parent><artifactId>app</artifactId>
<dependencies><dependency><groupId>junit</groupId><artifactId>junit</artifactId><version>4.13.2</version>
<scope>test</scope></dependency></dependencies></project>\n";
    // The wrapper stands in for Maven: a goal prints its arguments, and the reload of the build fails.
    const WRAPPER: &[u8] = b"#!/bin/sh\necho \"wrapper $*\"\n[ \"$1\" = validate ]\n";
    let files: &[(&str, &[u8])] = &[("pom.xml", POM), ("app/pom.xml", APP), ("mvnw", WRAPPER)];
    let mut rig = with_plugin(cx, files, "maven-build");
    common::make_executable(&rig.project().join("mvnw"));
    let maven = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    let m = maven.clone();
    rig.until("the POMs", |cx| m.read_with(cx, |m, _| m.model().is_some_and(|m| m.projects.len() == 2)));

    maven_says(&mut rig, "modules", None, "modules pom.xml app/pom.xml needs app: junit:test");
    maven_says(&mut rig, "run", Some("none/pom.xml"), "Maven module not found: none/pom.xml");

    let runs = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    maven_says(&mut rig, "save", Some("app/pom.xml"), "saved");
    // The window hears of the saved configuration on its own.
    let mut saved = None;
    rig.until("the configuration", |cx| {
        saved = runs.read_with(cx, |r, _| {
            r.configs().iter().find(|c| !c.detected && c.name == "Validate from the plugin").cloned()
        });
        saved.is_some()
    });
    let saved = saved.unwrap();
    assert_eq!((saved.kind.as_str(), saved.args.as_slice()), ("maven", ["validate".to_owned()].as_slice()));
    assert_eq!(saved.cwd.unwrap().0, rig.project().join("app"));

    maven_says(&mut rig, "reload", None, "build-synced {\"tool\":\"maven\",\"ok\":false}");

    let run = RunCommand {
        plugin: "maven-build".into(),
        command: "run".into(),
        arg: Some("app/pom.xml".into()),
        ..RunCommand::default()
    };
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    printed(&mut rig, &runs, "wrapper validate");
}

#[gpui_kit::test]
fn a_message_of_a_plugin_has_one_button_and_the_icon_of_its_level(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[], "message");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    // The next one shows only after the last was answered: by Enter, and by Escape.
    for (command, title, level, key) in [
        ("message-info", "Run complete", Level::Info, "enter"),
        ("message-warning", "Check the result", Level::Warning, "escape"),
        ("message-error", "Run failed", Level::Error, "enter"),
    ] {
        let run = RunCommand { plugin: "test.message".into(), command: command.into(), ..RunCommand::default() };
        let ws = rig.ws.clone();
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
        let o = overlay.clone();
        rig.until("the message", |cx| o.read_with(cx, |o, _| o.title() == Some(title)));
        let shown = overlay.read_with(&rig.cx, |o, _| (o.labels(), o.level()));
        assert_eq!(shown, (vec!["OK"], Some(level)));
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.simulate_keystrokes(key);
        assert!(!overlay.read_with(&rig.cx, |o, _| o.is_open()), "{key} closes it");
    }
}

/// A declared shortcut runs its command, one the IDE has is left alone, Escape in the editor runs what is bound to it
/// where its `when` holds, and Settings › Keymap knows the command.
#[gpui_kit::test]
fn a_plugin_shortcut_runs_its_command_and_never_takes_a_key_of_the_ide(cx: &mut TestAppContext) {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/window-ui");
    let copy = tempfile::tempdir().unwrap();
    let dir = copy.path().join("window-ui");
    std::fs::create_dir_all(dir.join("dist")).unwrap();
    std::fs::create_dir_all(dir.join("web")).unwrap();
    for file in ["dist/plugin.wasm", "web/index.html"] {
        std::fs::copy(source.join(file), dir.join(file)).unwrap();
    }
    let keys = [
        ("about", "Ctrl+Alt+Backslash", ""),
        ("secret", "F1", ""),
        ("drain", "Escape", "when = \"editorLangId == rust\"\n"),
    ];
    let mut manifest = std::fs::read_to_string(source.join("plugin.toml")).unwrap();
    for (command, key, when) in keys {
        manifest += &format!("\n[[contributes.keymaps]]\ncommand = \"{command}\"\nkey = \"{key}\"\n{when}");
    }
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();

    let mut rig = with_plugin(cx, &[("main.rs", b"fn main() {}\n")], dir.to_str().unwrap());
    let ws = rig.ws.clone();
    rig.until("its status item", |cx| answer(&ws, cx).is_some());
    let path = rig.project().join("main.rs");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();

    let bound = |rig: &mut Rig, command: &str| {
        let run = RunCommand { plugin: PLUGIN.into(), command: command.into(), ..RunCommand::default() };
        rig.cx.update(|_, cx| cx.key_bindings().borrow().bindings_for_action(&run).count())
    };
    assert_eq!(bound(&mut rig, "about"), 1);
    assert_eq!(bound(&mut rig, "secret"), 0, "F1 is the IDE's");
    rig.cx.simulate_keystrokes("ctrl-alt-\\");
    expect(&mut rig, "about: nothing");
    // From the Project view it is about what is selected there, as in its menu.
    let (tree, file) = (ws.read_with(&rig.cx, |w, _| w.tree().clone()), rig.project().join("main.rs"));
    rig.cx.update(|window, cx| {
        tree.update(cx, |t, cx| t.select(file.clone(), cx));
        window.focus(&tree.focus_handle(cx), cx);
    });
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("ctrl-alt-\\");
    expect(&mut rig, &format!("about: {}", file.display()));
    let editor = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| window.focus(&editor.read(cx).state.read(cx).focus_handle(cx), cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("escape");
    rig.until("Escape ran the command", |cx| answer(&ws, cx).is_some_and(|a| !a.starts_with("about: ")));

    let view = {
        let backend = ws.read_with(&rig.cx, |w, _| w.backend().clone());
        rig.cx.update(|window, cx| {
            let draft = cx.new(|_| ide_gpui::settings::Draft::new(backend));
            cx.new(|cx| ide_gpui::settings::keymap::KeymapView::new(draft, window, cx))
        })
    };
    let keys = view.read_with(&rig.cx, |v, cx| v.keys("plugin.test.window-ui.about", cx));
    assert_eq!(keys, ["Ctrl+Alt+\\"]);

    // Without the plugin the key does nothing.
    let plugins = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    plugins.set_enabled(PLUGIN, false).unwrap();
    rig.until("no commands", |cx| cx.read(|cx| ide_gpui::plugins::commands(cx).is_empty()));
    rig.cx.run_until_parked();
    assert_eq!(bound(&mut rig, "about"), 0);
}

/// A plugin points at one setting far down its page: Settings opens there, scrolls to it and focuses its field.
#[gpui_kit::test]
fn a_plugin_opens_settings_at_one_of_its_settings(cx: &mut TestAppContext) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("settings-long");
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = "id = \"long\"\nname = \"Long\"\nversion = \"1.0.0\"\nengines.openidea = \"^1.0\"\n\n[contributes.settings]\ntitle = \"Long\"\nschema = \"settings.json\"\n";
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    let properties: serde_json::Map<_, _> = (10..70)
        .map(|n| {
            (format!("path{n}"), serde_json::json!({"type": "string", "default": "", "title": format!("Path {n}")}))
        })
        .collect();
    std::fs::write(dir.join("settings.json"), serde_json::json!({ "properties": properties }).to_string()).unwrap();

    let mut rig = with_plugin(cx, &[("a.txt", b"a\n")], dir.to_str().unwrap());
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.until("its page", |cx| {
        cx.update(|_, cx| ide_gpui::plugins::settings::page_id("long", None, false, cx)).is_some()
    });
    let open = |rig: &mut Rig, page: &str| {
        let shown = rig.cx.update(|window, cx| {
            ide_gpui::plugins::settings::open_page(&backend, "long", Some(page), false, window, cx)
        });
        assert_eq!(shown, Some(()));
        for _ in 0..4 {
            refresh(rig);
        }
        rig.cx.debug_bounds("plugin-setting-marked").expect("the setting is marked")
    };
    let height = rig.cx.update(|window, _| window.viewport_size().height);
    let marked = open(&mut rig, "#path68");
    assert!(marked.top() > px(0.) && marked.bottom() < height, "{marked:?} in {height:?}");
    rig.cx.simulate_input("/opt");
    refresh(&mut rig);
    let view = settings_view(&mut rig);
    let value = |rig: &Rig, key: &str| {
        let draft = view.read_with(&rig.cx, |v, _| v.draft.clone());
        let key = ide_workspace::settings::plugin_setting("long", key);
        draft.read_with(&rig.cx, |d, _| d.get(&key, ide_gpui::settings::PageScope::Global))
    };
    assert_eq!(value(&rig, "path68"), "/opt");
    // Again while the page is open.
    let marked = open(&mut rig, "#path11");
    assert!(marked.top() > px(0.) && marked.bottom() < height, "{marked:?} in {height:?}");
    rig.cx.simulate_input("x");
    assert_eq!(value(&rig, "path11"), "x");
}

/// The window-ui fixture with more in its manifest, in `dir`: a path [`with_plugin`] takes for a fixture's.
fn extended_window_ui(dir: &std::path::Path, more: &str) -> PathBuf {
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/window-ui");
    let copy = dir.join("window-ui");
    for file in ["dist/plugin.wasm", "web/index.html"] {
        std::fs::create_dir_all(copy.join(file).parent().unwrap()).unwrap();
        std::fs::copy(fixture.join(file), copy.join(file)).unwrap();
    }
    let manifest = std::fs::read_to_string(fixture.join("plugin.toml")).unwrap();
    let at = manifest.find("engines.openidea").unwrap();
    let end = at + manifest[at..].find('\n').unwrap();
    let manifest = format!("{}engines.openidea = \"^1.26\"{}{more}", &manifest[..at], &manifest[end..]);
    std::fs::write(copy.join("plugin.toml"), manifest).unwrap();
    copy
}

fn tools_rows() -> Vec<(String, Vec<String>)> {
    use gpui_kit::MenuItem::{Action, Submenu};
    let title = |item: &gpui_kit::MenuItem| match item {
        Action { name, .. } => name.to_string(),
        _ => String::new(),
    };
    let rows = ide_gpui::plugins::ui::tools_menu();
    let row = |item: &gpui_kit::MenuItem| match item {
        Submenu(menu) => (menu.name.to_string(), menu.items.iter().map(title).collect()),
        item => (title(item), Vec::new()),
    };
    rows.iter().skip(1).map(row).collect()
}

/// The commands a plugin puts into Tools: those that apply to the open file, one with its own commands under it.
#[gpui_kit::test]
fn the_tools_menu_has_the_plugins_commands(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let plugin = extended_window_ui(
        dir.path(),
        r#"
[[contributes.menus]]
menu = "tools"
command = "where"

[[contributes.menus]]
menu = "tools"
command = "drain"
when = "editorLangId == rust"

[[contributes.toolsSubmenus]]
command = "where"
commands = ["pick", "about"]
"#,
    );
    let files: &[(&str, &[u8])] = &[("main.rs", b"fn main() {}\n"), ("a.txt", b"text\n")];
    let mut rig = with_plugin(cx, files, plugin.to_str().unwrap());
    let ws = rig.ws.clone();
    let sub = ("Tell Where".to_owned(), vec!["Pick One".to_owned(), "Tell About".to_owned()]);
    for (file, wanted) in [("a.txt", vec![sub.clone()]), ("main.rs", vec![("Drain Events".to_owned(), vec![]), sub])] {
        let path = rig.project().join(file);
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
        rig.until("the entries", |_| tools_rows() == wanted);
    }
}

/// A project type of a plugin is offered with its own icon and its fields.
#[gpui_kit::test]
fn a_plugins_project_type_is_in_new_project(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let plugin =
        extended_window_ui(dir.path(), "\n[[contributes.projectGenerators]]\npath = \"generators/blade.toml\"\n");
    std::fs::create_dir(plugin.join("generators")).unwrap();
    let generator = r#"
id = "window-ui-blade"
name = "Blade Workspace"
group = "Java"
icon = "blade.svg"
[[fields]]
id = "product"
label = "Product:"
type = "text"
default = "portal"
[[files]]
path = "blade.txt"
content = "{{name}} {{product}}"
"#;
    std::fs::write(plugin.join("generators/blade.toml"), generator).unwrap();
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 16 16\"><rect width=\"8\" height=\"8\"/></svg>";
    std::fs::write(plugin.join("blade.svg"), svg).unwrap();
    let mut rig = with_plugin(cx, &[("a.txt", b"text\n")], plugin.to_str().unwrap());

    rig.cx.dispatch_action(ide_gpui::newproject::NewProject);
    rig.cx.run_until_parked();
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.new_project_dialog().unwrap().clone());
    dialog.read_with(&rig.cx, |d, _| {
        let own = d.generators.iter().find(|g| g.id == "window-ui-blade").expect("the plugin's project type");
        assert!(own.icon_svg.as_ref().is_some_and(|svg| svg.contains("<rect")));
    });
    let home = tempfile::tempdir().unwrap();
    let ws = rig.ws.clone();
    let made = home.path().join("shop");
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.select_id("window-ui-blade", window, cx);
            d.set_name("shop", window, cx);
            d.set_location(&home.path().display().to_string(), window, cx);
        })
    });
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.create(cx)));
    rig.until("the project", |cx| ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("shop"))));
    assert_eq!(std::fs::read_to_string(made.join("blade.txt")).unwrap(), "shop portal");
}

fn review(rig: &mut Rig) -> gpui_kit::Entity<ide_gpui::plugins::change_review::ChangeReview> {
    click(rig, "stripe-plugin.change-review.changes");
    let panel = view_panel(rig, "plugin.change-review.changes");
    let p = panel.clone();
    rig.until("the changed files", |cx| {
        p.read_with(cx, |p, cx| p.review().is_some_and(|r| r.read(cx).model().is_some()))
    });
    panel.read_with(&rig.cx, |p, _| p.review().cloned()).unwrap()
}

fn diff_sides(tab: &gpui_kit::Entity<ide_gpui::difftab::DiffTab>, cx: &gpui_kit::App) -> Option<(String, String)> {
    tab.read(cx).sides().cloned()
}

fn editor_diff(rig: &Rig) -> Option<gpui_kit::Entity<ide_gpui::difftab::DiffTab>> {
    rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().filter(|(_, front)| *front).map(|(t, _)| t))
}

#[gpui_kit::test]
fn a_plugins_changed_files_have_a_preview_and_open_as_diffs(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"one")], "change-review");
    let review = review(&mut rig);
    let r = review.clone();
    let labels = |cx: &gpui_kit::VisualTestContext| r.read_with(cx, |r, _| r.labels());
    assert_eq!(labels(&rig.cx), ["src", "  config.toml", "  notes.md"]);
    let previews = |rig: &mut Rig, old: &'static str, new: &'static str| {
        let r = review.clone();
        rig.until(new, |cx| {
            r.read_with(cx, |r, cx| {
                r.preview().and_then(|t| diff_sides(t, cx)) == Some((old.to_owned(), new.to_owned()))
            })
        });
    };
    // Selecting shows the diff beneath, with the mouse and the keyboard.
    click(&mut rig, "change-review-row-config");
    previews(&mut rig, "timeout = 10\n", "timeout = 20\n");
    rig.cx.simulate_keystrokes("down");
    previews(&mut rig, "", "Release notes\n");
    assert!(editor_diff(&rig).is_none(), "selecting leaves the editor alone");

    // Enter opens it in the editor, a button of the plugin compares something else.
    rig.cx.simulate_keystrokes("up");
    previews(&mut rig, "timeout = 10\n", "timeout = 20\n");
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    rig.until("the diff in the editor", |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).diff_tab().is_some_and(|(t, _)| t.read(cx).sides().is_some()))
    });
    let tab = editor_diff(&rig).unwrap();
    assert_eq!(tab.read_with(&rig.cx, |t, _| t.title().to_owned()), "config.toml");
    click(&mut rig, "plugin-view-button-pair");
    previews(&mut rig, "timeout = 10\n", "timeout = 30\n");
    click(&mut rig, "plugin-view-button-pair");
    previews(&mut rig, "timeout = 10\n", "timeout = 20\n");

    // Select Opened File finds the row of the diff in front, also in a folded folder.
    click(&mut rig, "change-review-row-notes");
    click(&mut rig, "change-review-collapse-all");
    rig.until("the folded folder", |cx| labels(cx) == ["src"]);
    click(&mut rig, "change-review-locate");
    rig.until("the opened file", |cx| r.read_with(cx, |r, _| r.selected() == Some("config")));
    assert_eq!(labels(&rig.cx).len(), 3);

    // View Options: without directories, without the preview.
    click(&mut rig, "change-review-options");
    click(&mut rig, "change-review-menu-0");
    rig.until("the flat list", |cx| labels(cx) == ["config.toml", "notes.md"]);
    click(&mut rig, "change-review-options");
    click(&mut rig, "change-review-menu-1");
    assert!(!review.read_with(&rig.cx, |r, _| r.previews() || r.preview().is_some()));
}

#[gpui_kit::test]
fn a_review_in_the_editor_opens_the_diff_of_the_selected_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let copy = dir.path().join("change-review");
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/change-review");
    std::fs::create_dir_all(copy.join("dist")).unwrap();
    std::fs::copy(fixture.join("dist/plugin.wasm"), copy.join("dist/plugin.wasm")).unwrap();
    let manifest = std::fs::read_to_string(fixture.join("plugin.toml")).unwrap();
    let manifest = manifest.replace("review = true", "review = true\nreviewInEditor = true");
    std::fs::write(copy.join("plugin.toml"), manifest).unwrap();
    let mut rig = with_plugin(cx, &[("a.txt", b"one")], copy.to_str().unwrap());
    let review = review(&mut rig);
    assert!(!review.read_with(&rig.cx, |r, _| r.previews()));
    let shows = |rig: &mut Rig, new: &'static str| {
        let ws = rig.ws.clone();
        rig.until(new, |cx| {
            ws.read_with(cx, |w, cx| {
                let tab = w.editors().read(cx).diff_tab();
                tab.and_then(|(t, _)| diff_sides(&t, cx)).is_some_and(|s| s.1 == new)
            })
        });
    };
    click(&mut rig, "change-review-row-config");
    shows(&mut rig, "timeout = 20\n");
    // The keys stay in the list.
    rig.cx.simulate_keystrokes("down");
    shows(&mut rig, "Release notes\n");
    // With the preview on the editor is left alone.
    click(&mut rig, "change-review-preview");
    click(&mut rig, "change-review-row-config");
    rig.until("the preview", |cx| review.read_with(cx, |r, _| r.preview().is_some()));
    shows(&mut rig, "Release notes\n");
}

#[gpui_kit::test]
fn a_plugin_keeps_a_discussion_on_the_lines_of_its_diff(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::{DiffLinePosition, DiffSide};
    use ide_gpui::difftab::DiffTab;
    let mut rig = with_plugin(cx, &[("a.txt", b"one")], "execution");
    let ws = rig.ws.clone();
    let open = |rig: &mut Rig, threads: usize| {
        let run = RunCommand { plugin: "execution".into(), command: "review".into(), ..RunCommand::default() };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
        let find = |cx: &gpui_kit::VisualTestContext| {
            ws.read_with(cx, |w, cx| {
                let area = w.editors().read(cx);
                area.extra(&area.front_view()?).and_then(|v| v.downcast::<DiffTab>().ok())
            })
        };
        rig.until("the discussion", |cx| {
            find(cx).is_some_and(|t| {
                t.read_with(cx, |t, _| t.review().is_some_and(|r| r.threads().len() == threads) && t.has_changes())
            })
        });
        find(&rig.cx).unwrap()
    };
    let write = |rig: &mut Rig, tab: &gpui_kit::Entity<DiffTab>, thread: Option<u64>, text: &str| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let input = tab.read_with(&rig.cx, |t, _| t.review_input(thread)).expect("the field");
        rig.cx.update(|window, cx| input.update(cx, |i, cx| i.set_value(text.to_owned(), window, cx)));
    };
    let post = |rig: &mut Rig, tab: &gpui_kit::Entity<DiffTab>, thread: Option<u64>| {
        rig.cx.update(|window, cx| tab.update(cx, |t, cx| t.post_review(thread, window, cx)));
        let t = tab.clone();
        rig.until("the answer", |cx| t.read_with(cx, |t, _| !t.review().unwrap().is_posting()));
        assert_eq!(tab.read_with(&rig.cx, |t, _| t.review().unwrap().error().map(str::to_owned)), None);
    };

    let tab = open(&mut rig, 0);
    rig.cx.update(|_, cx| {
        tab.update(cx, |t, cx| {
            let at = DiffLinePosition::new(t.name().to_owned(), DiffSide::Modified, 2);
            t.start_comment_from(1, at, cx)
        })
    });
    write(&mut rig, &tab, None, "Why this?");
    post(&mut rig, &tab, None);
    let threads = tab.read_with(&rig.cx, |t, _| t.review().unwrap().threads().to_vec());
    assert_eq!(
        (threads.len(), threads[0].start, threads[0].line, threads[0].side),
        (1, Some(1), Some(2), DiffSide::Modified)
    );
    write(&mut rig, &tab, Some(0), "Because.");
    post(&mut rig, &tab, Some(0));
    let bodies = |rig: &Rig| {
        tab.read_with(&rig.cx, |t, _| {
            t.review().unwrap().threads()[0].comments.iter().map(|c| c.body.clone()).collect::<Vec<_>>()
        })
    };
    assert_eq!(bodies(&rig), ["Why this?", "Because."]);
    click(&mut rig, "review-resolve-0");
    let t = tab.clone();
    rig.until("the resolved thread", |cx| t.read_with(cx, |t, _| t.review().unwrap().threads()[0].resolved));

    // The same revision again is the same tab, what is being written in it included.
    write(&mut rig, &tab, Some(0), "Not sent");
    // From another file: with the tab in front already, `open` would not wait for the command, which then came late.
    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    rig.until("the file in front", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).front_view().is_none()));
    assert_eq!(open(&mut rig, 1), tab);
    assert!(tab.read_with(&rig.cx, |t, cx| t.has_unsent_comment(cx)));

    // Closing it asks first; then the plugin forgets the session, and a new tab shows what it stored.
    let key = ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).front_view()).unwrap();
    let close = |rig: &mut Rig| {
        let editors = ws.read_with(&rig.cx, |w, _| w.editors().clone());
        rig.cx.update(|window, cx| editors.update(cx, |a, cx| a.close_extra_asking(&key, window, cx)));
        rig.cx.run_until_parked();
    };
    close(&mut rig);
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    assert_eq!(
        overlay.read_with(&rig.cx, |o, _| o.title().map(|t| t.to_string())).as_deref(),
        Some("Discard the comment?")
    );
    assert!(ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key).is_some()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Discard", window, cx)));
    rig.cx.run_until_parked();
    assert!(ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).extra(&key).is_none()));
    let weak = tab.downgrade();
    drop((tab, t));
    rig.until("the tab to go", |_| weak.upgrade().is_none());
    // The plugin is told on its own time; asked before that, it still has the session.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        rig.settle(std::time::Duration::from_millis(300));
        drop(open(&mut rig, 1));
        if ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).front_view()).unwrap() != key {
            break;
        }
        assert!(std::time::Instant::now() < end, "the session of the closed tab is over");
        close(&mut rig);
    }
}

#[gpui_kit::test]
fn a_plugin_puts_labels_over_the_text_and_sets_its_font(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"let value = 1;\nnext\n")], "decorations");
    let ws = rig.ws.clone();
    let path = rig.project().join("a.txt");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    rig.until("the editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let command = |rig: &mut Rig, command: &str| {
        let arg = Some(path.to_string_lossy().into_owned());
        let run = RunCommand { plugin: "decorations".into(), command: command.into(), arg, ..RunCommand::default() };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    };
    let labels = |cx: &gpui_kit::VisualTestContext| view.read_with(cx, |v, _| v.drawn_plugin_labels());
    let texts = |cx: &gpui_kit::VisualTestContext| labels(cx).into_iter().map(|l| l.text).collect::<Vec<_>>();
    command(&mut rig, "label-fonts");
    rig.until("the labels", |cx| texts(cx) == ["a", "s"]);
    let drawn = labels(&rig.cx);
    let character = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(4..5)).unwrap());
    assert_eq!(drawn[1].bounds.left(), character.left());
    assert!(character.top() <= drawn[1].bounds.top() && drawn[1].bounds.bottom() <= character.bottom());
    assert!(drawn[0].bounds.size.height < drawn[1].bounds.size.height, "the first is at 80 percent");

    // A label moves with its character and goes away with it.
    let replace = |rig: &mut Rig, range: Range<usize>, with: &str| {
        rig.cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.focus(window, cx);
                s.set_selections(&[(range, false)], cx);
            })
        });
        if with.is_empty() {
            rig.cx.simulate_keystrokes("backspace")
        } else {
            rig.cx.simulate_input(with)
        }
        refresh(rig);
    };
    replace(&mut rig, 2..2, "xx");
    let character = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(6..7)).unwrap());
    assert_eq!(labels(&rig.cx)[1].bounds.left(), character.left());
    replace(&mut rig, 6..7, "");
    assert_eq!(texts(&rig.cx), ["a"]);

    command(&mut rig, "fonts");
    rig.until("the marks", |cx| view.read_with(cx, |v, _| v.plugin_marked()) == [0..1, 1..2, 2..3]);
    assert!(texts(&rig.cx).is_empty());
}

#[gpui_kit::test]
fn a_plugin_opens_its_review_diff_at_a_line(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffSide;
    use ide_gpui::difftab::DiffTab;
    let mut rig = with_plugin(cx, &[("a.txt", b"one")], "execution");
    let ws = rig.ws.clone();
    // The second one is for the tab that is open already.
    for (line, text) in [(399, "line 400"), (199, "line 200")] {
        let run = RunCommand {
            plugin: "execution".into(),
            command: "review-at".into(),
            arg: Some(line.to_string()),
            ..RunCommand::default()
        };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
        let ws = ws.clone();
        rig.until(text, |cx| {
            let tab = ws.read_with(cx, |w, cx| {
                let area = w.editors().read(cx);
                area.extra(&area.front_view()?).and_then(|v| v.downcast::<DiffTab>().ok())
            });
            let Some(state) = tab.map(|t| t.read_with(cx, |t, _| t.state().clone())) else { return false };
            state.read_with(cx, |s, _| s.painted_lines(DiffSide::Modified).iter().any(|l| l.trim_end() == text))
        });
    }
}

#[gpui_kit::test]
fn a_diff_opens_at_the_line_it_is_asked_for(cx: &mut TestAppContext) {
    use gpui_kit::component::diff::DiffSide;
    let mut rig = rig_with(cx, &[("a.txt", b"one")]);
    let old: String = (1..=600).map(|i| format!("line {i}\n")).collect();
    let new = old.replace("line 3\n", "changed\n");
    let ws = rig.ws.clone();
    let tab = rig.cx.update(|_, cx| {
        ws.update(cx, |w, cx| {
            w.open_texts_diff("a.txt".into(), (old, new), ("Before".into(), "After".into()), cx);
            let tab = w.editors().read(cx).diff_tab().unwrap().0;
            tab.update(cx, |t, cx| t.show_line(DiffSide::Modified, 400, cx));
            tab
        })
    });
    // The line is in a folded part, far below the first change.
    let shows = |rig: &mut Rig, line: &'static str| {
        rig.until(line, |cx| {
            let state = tab.read_with(cx, |t, _| t.state().clone());
            state.read_with(cx, |s, _| s.painted_lines(DiffSide::Modified).iter().any(|l| l.trim_end() == line))
        });
    };
    shows(&mut rig, "line 400");
    // Past the end is the last line.
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.show_line(DiffSide::Original, 9000, cx)));
    shows(&mut rig, "line 600");
}

/// A plugin's balloon has the buttons it asks for, and each runs its command with its argument.
#[gpui_kit::test]
fn the_buttons_of_a_plugins_notification_run_its_commands(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"one")], "jobs");
    let ws = rig.ws.clone();
    let run = RunCommand { plugin: "jobs".into(), command: "notify-actions".into(), ..RunCommand::default() };
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    let of = |o: &ide_gpui::prompt::Overlay| {
        let entry = o.log().iter().find(|e| e.text.starts_with("Choose an action"))?;
        Some((entry.id, entry.actions.iter().map(|a| a.0).collect::<Vec<_>>()))
    };
    rig.until("the balloon", |cx| o.read_with(cx, |o, _| of(o).is_some()));
    let (id, labels) = overlay.read_with(&rig.cx, |o, _| of(o)).unwrap();
    assert_eq!(labels, ["Action 1", "Action 2", "Action 3"]);
    let press = rig.cx.update(|_, cx| overlay.update(cx, |o, _| o.take_action(id, 1))).unwrap();
    rig.cx.update(|window, cx| press(window, cx));
    rig.until("what the command sets", |cx| {
        cx.read(|cx| {
            let facts = ide_gpui::plugins::ui::facts(ws.read(cx).backend(), cx);
            facts.iter().any(|(k, v)| k.ends_with("notification-action") && v.to_string().contains('2'))
        })
    });
}

#[gpui_kit::test]
fn an_entry_of_the_editor_menu_can_ask_for_a_kind_of_file(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let menu =
        "\n[[contributes.menus]]\nmenu = \"editor.context\"\ncommand = \"where\"\nwhen = \"resourceExtname == .txt\"\n";
    let plugin = extended_window_ui(dir.path(), menu);
    let mut rig = with_plugin(cx, &[("a.txt", b"one"), ("b.md", b"two")], plugin.to_str().unwrap());
    let ws = rig.ws.clone();
    // One entry of the plugin is in every file.
    for (file, wanted) in [("a.txt", 2), ("b.md", 1)] {
        let path = rig.project().join(file);
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
        rig.until("the editor", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
        });
        let mut actions = Vec::new();
        rig.cx.read(|cx| {
            let view = ws.read(cx).active_editor(cx).unwrap();
            ide_gpui::ctxmenu::plugin_rows(view.read(cx), false, &mut actions, cx);
        });
        assert_eq!(actions.len(), wanted, "{file}");
    }
}

/// Settings covers the window, and an action of a page there asks and tells above it.
#[gpui_kit::test]
fn an_action_of_a_settings_page_asks_above_the_settings(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    let dir = tempfile::tempdir().unwrap();
    let plugin = extended_window_ui(
        dir.path(),
        r#"
[contributes.settings]
title = "Window UI"

[[contributes.settings.pages]]
id = "ask"
title = "Ask"
schema = "ask.json"

[[contributes.settings.pages.actions]]
title = "Pick"
command = "pick"

[[contributes.settings.pages.actions]]
title = "Confirm"
command = "confirm"
"#,
    );
    let schema = r#"{"type":"object","properties":{"name":{"type":"string","title":"Name","default":""}}}"#;
    std::fs::write(plugin.join("ask.json"), schema).unwrap();
    let mut rig = with_plugin(cx, &[("a.txt", b"a\n")], plugin.to_str().unwrap());
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let mut page = None;
    rig.until("the page", |cx| {
        page = cx.update(|_, cx| ide_gpui::plugins::settings::page_id(PLUGIN, Some("ask"), false, cx));
        page.is_some()
    });
    rig.cx.update(|window, cx| ide_gpui::settings::open(backend, page.as_deref(), window, cx));
    settings_view(&mut rig);
    let open = |rig: &mut Rig| rig.cx.update(|window, cx| window.has_active_dialog(cx));

    choose(&mut rig, "plugin-settings-action-0");
    choose(&mut rig, "chooser-row-1");
    expect(&mut rig, "b");
    assert!(open(&mut rig), "the Settings window stays");
    choose(&mut rig, "plugin-settings-action-1");
    choose(&mut rig, "prompt-choice-0");
    expect(&mut rig, "yes");
    assert!(open(&mut rig));
}

/// A channel a plugin writes to opens as a read-only tab and goes on with what is written later.
#[gpui_kit::test]
fn a_plugins_output_channel_opens_in_a_tab_and_follows_it(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"one")], "api14");
    let ws = rig.ws.clone();
    let shown_by = ws.clone();
    let say = |rig: &mut Rig, text: String, wanted: String| {
        let ws = &shown_by;
        let run =
            RunCommand { plugin: "api14".into(), command: "output".into(), arg: Some(text), ..RunCommand::default() };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
        rig.until("the output", |cx| {
            let shown = ws.read_with(cx, |w, cx| {
                let key = w.editors().read(cx).extra_keys().into_iter().find(|k| k.contains("output/test"))?;
                w.plugin_content(&key, cx)
            });
            shown.is_some_and(|v| v.read_with(cx, |v, cx| v.editor().read(cx).text() == wanted.as_str()))
        });
    };
    let long: String = (0..200).map(|i| format!("line {i}\n")).collect();
    say(&mut rig, long.clone(), long.clone());
    say(&mut rig, "the end".into(), long.clone() + "the end");
    refresh(&mut rig);
    let end = ws.read_with(&rig.cx, |w, cx| {
        let key = w.editors().read(cx).extra_keys().into_iter().find(|k| k.contains("output/test")).unwrap();
        let view = w.plugin_content(&key, cx).unwrap();
        let editor = view.read(cx).editor().read(cx);
        assert!(!view.read(cx).is_dirty(cx));
        editor.visible_row_range().unwrap().end
    });
    assert!(end >= 200, "the end is on screen, not row {end}");

    // Text selected further up stays selected and in view while more is written.
    let editor = ws.read_with(&rig.cx, |w, cx| {
        let key = w.editors().read(cx).extra_keys().into_iter().find(|k| k.contains("output/test")).unwrap();
        w.plugin_content(&key, cx).unwrap().read(cx).editor().clone()
    });
    editor.update(&mut rig.cx, |e, cx| e.set_selections(&[(7..13, false)], cx));
    refresh(&mut rig);
    say(&mut rig, "\nmore".into(), long + "the end\nmore");
    refresh(&mut rig);
    editor.read_with(&rig.cx, |e, _| {
        assert_eq!(e.selections(), [(7..13, false)]);
        assert!(e.visible_row_range().unwrap().contains(&1), "{:?}", e.visible_row_range());
    });
}

/// The HTTP Client's environment is the plugins' too: each side sees what the other chose.
#[gpui_kit::test]
fn a_plugin_reads_the_language_and_the_appearance_of_the_window(cx: &mut TestAppContext) {
    use ide_gpui::theme::{Setting, set_setting};
    let mut rig = installed(cx, &[("a.txt", b"one")]);
    for (theme, shown) in [("dark", "en Dark"), ("light", "en Light")] {
        rig.cx.update(|_, cx| set_setting(Setting { theme: theme.into(), ..Setting::default() }, false, cx));
        rig.cx.run_until_parked();
        run(&mut rig, "look", None);
        expect(&mut rig, shown);
    }
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let scope = ide_workspace::settings::SettingsScope::Global;
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        scope,
        "appearance.locale".into(),
        "\"ru\"".into(),
    )
    .unwrap();
    backend.emit(ide_core::IdeEvent::SettingsChanged { key: "settings.toml".into() });
    let plugins = backend.plugins().unwrap();
    rig.until("the language", |_| plugins.ui_locale() == "ru");
    run(&mut rig, "look", None);
    expect(&mut rig, "ru Light");
    ide_gpui::locale::set("en");
}

#[gpui_kit::test]
fn a_plugin_reads_and_chooses_the_http_environment(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[("a.txt", b"one")]);
    let ws = rig.ws.clone();
    let shown = |rig: &Rig| ws.read_with(&rig.cx, |w, _| w.http_env().map(str::to_owned));
    run(&mut rig, "http-env", Some("staging"));
    expect(&mut rig, "none");
    rig.until("the environment", |cx| ws.read_with(cx, |w, _| w.http_env() == Some("staging")));
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.set_http_env(Some("prod".into()), cx)));
    run(&mut rig, "http-env", None);
    expect(&mut rig, "prod");
    assert_eq!(shown(&rig).as_deref(), Some("prod"));
    // Choosing one is told.
    rig.settle(std::time::Duration::from_secs(1));
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.set_http_env(None, cx)));
    rig.settle(std::time::Duration::from_secs(1));
    run(&mut rig, "drain", None);
    rig.settle(std::time::Duration::from_secs(1));
    let heard = answer(&rig.ws, &rig.cx).unwrap_or_default();
    assert!(heard.contains("http-environment-changed"), "{heard}");
}

#[gpui_kit::test]
fn a_plugin_hears_which_files_changed_their_problems(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n")], "decorations");
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let command = |id: &str| plugins.run_command("decorations", id, None, Default::default()).unwrap();
    command("subscribe-problems-paths");
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let (a, b) = (rig.project().join("a.txt"), rig.project().join("b.txt"));
    let mut told = String::new();
    // The window learns of the subscription in its own time.
    for _ in 0..100 {
        rig.cx.update(|_, cx| {
            intel.update(cx, |i, cx| {
                for path in [&a, &b, &a] {
                    i.publish(path.clone(), "test", Vec::new(), cx);
                }
            })
        });
        rig.settle(std::time::Duration::from_millis(100));
        told = command("drain-problems").unwrap_or_default();
        if !told.is_empty() {
            break;
        }
    }
    assert_eq!(told.lines().next(), Some(&*format!("paths:false:{},{}", a.display(), b.display())), "{told}");
}

#[gpui_kit::test]
fn a_declared_status_item_shows_only_while_its_condition_holds(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[("a.rs", b"\n"), ("b.txt", b"\n")]);
    let ws = rig.ws.clone();
    for (file, wanted) in [("a.rs", true), ("b.txt", false), ("a.rs", true)] {
        let path = rig.project().join(file);
        rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
        rig.until("the editor", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
        });
        // The frame after the one that drew the editor tells the menus and the status bar.
        for _ in 0..3 {
            refresh(&mut rig);
        }
        assert!(rig.cx.debug_bounds("status-plugin-test.window-ui-answer").is_some());
        let shown = rig.cx.debug_bounds("status-plugin-test.window-ui-rust-only").is_some();
        assert_eq!(shown, wanted, "{file}");
    }
}

#[gpui_kit::test]
fn a_clicked_link_opens_in_the_plugin_that_takes_it_and_else_in_the_browser(cx: &mut TestAppContext) {
    let mut rig = installed(cx, &[]);
    // What the user has not allowed yet.
    grant(&mut rig, PLUGIN, "url.handle:*.chat.example", true);
    let ws = rig.ws.downgrade();
    let open = |rig: &mut Rig, url: &str| {
        rig.cx.update(|_, cx| ide_gpui::plugins::links::open(url, Some(&ws), cx));
    };
    open(&mut rig, "https://team.chat.example/room/1");
    expect(&mut rig, "link https://team.chat.example/room/1");
    assert_eq!(rig.cx.opened_url(), None);

    open(&mut rig, "https://chat.example/room/1");
    assert_eq!(rig.cx.opened_url().as_deref(), Some("https://chat.example/room/1"), "not one of its hosts");
    let declined = "https://team.chat.example/other";
    open(&mut rig, declined);
    rig.until("the browser", |cx| cx.opened_url().as_deref() == Some(declined));

    // Without the permission every link goes to the browser.
    grant(&mut rig, PLUGIN, "url.handle:*.chat.example", false);
    let url = "https://team.chat.example/room/2";
    open(&mut rig, url);
    rig.until("the browser", |cx| cx.opened_url().as_deref() == Some(url));
}

#[gpui_kit::test]
fn a_plugin_adds_to_the_maven_and_gradle_windows(cx: &mut TestAppContext) {
    let pom = |body: &str| format!("<project><modelVersion>4.0.0</modelVersion>{body}</project>");
    let shop =
        pom("<groupId>demo</groupId><artifactId>shop</artifactId><version>1</version><packaging>pom</packaging>\
         <modules><module>core</module></modules>");
    let core = pom("<parent><groupId>demo</groupId><artifactId>shop</artifactId><version>1</version></parent>\
         <artifactId>core</artifactId>");
    let files: [(&str, &[u8]); 5] = [
        ("pom.xml", shop.as_bytes()),
        ("core/pom.xml", core.as_bytes()),
        ("settings.gradle", b"rootProject.name = 'demo'\ninclude 'app'\n"),
        ("build.gradle", b""),
        ("app/build.gradle", b"plugins { id 'java' }\n"),
    ];
    let mut rig = installed(cx, &files);
    let root = rig.project();
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let mut heard = 0;
    let mut told = |rig: &mut Rig| -> serde_json::Value {
        let next = |cx: &gpui_kit::VisualTestContext| {
            let json = |e: &ide_gpui::prompt::Entry| e.text.find('{').map(|at| e.text[at..].to_owned());
            overlay.read_with(cx, |o, _| o.log().iter().filter_map(json).nth(heard))
        };
        rig.until("the nodes", |cx| next(cx).is_some());
        let node = next(&rig.cx).unwrap();
        heard += 1;
        hide_balloons(rig);
        serde_json::from_str(&node).unwrap()
    };

    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Maven, cx)));
    let maven = rig.ws.read_with(&rig.cx, |w, _| w.maven().clone());
    rig.until("the POMs", |cx| maven.read_with(cx, |p, _| p.model().is_some_and(|m| m.projects.len() == 2)));
    rig.cx.update(|_, cx| maven.update(cx, |p, cx| p.expand_all(cx)));
    click(&mut rig, "plugin-tool-test.window-ui-node");
    assert_eq!(told(&mut rig), serde_json::json!({ "nodes": [] }), "nothing is selected");
    press(&mut rig, "maven-row-core", MouseButton::Right);
    click(&mut rig, "maven-menu-1000");
    let node = serde_json::json!({
        "tool": "maven", "kind": "project", "name": "core", "projectPath": null,
        "projectDir": root.join("core"), "projectFile": root.join("core/pom.xml"),
    });
    assert_eq!(told(&mut rig), serde_json::json!({ "nodes": [node] }));
    // The toolbar is about the selected row, which has no entry of its own.
    let phase = maven.read_with(&rig.cx, |p, cx| p.rows(cx)).into_iter().find(|r| r.label == "install").unwrap();
    let phase = maven.read_with(&rig.cx, |p, cx| p.build_node(&phase.key, cx)).unwrap();
    assert_eq!((phase.kind, phase.name.as_str(), &phase.project_dir), ("phase", "install", &root));

    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Gradle, cx)));
    let gradle = rig.ws.read_with(&rig.cx, |w, _| w.gradle().clone());
    rig.until("the builds", |cx| gradle.read_with(cx, |p, cx| p.rows(cx).iter().any(|r| r.label == "demo")));
    rig.cx.update(|_, cx| gradle.update(cx, |p, cx| p.expand_all(cx)));
    press(&mut rig, "gradle-row-demo", MouseButton::Right);
    assert!(rig.cx.debug_bounds("gradle-menu-1000").is_none(), "its condition names another project");
    rig.cx.simulate_keystrokes("escape");
    press(&mut rig, "gradle-row-app", MouseButton::Right);
    click(&mut rig, "gradle-menu-1000");
    let node = &told(&mut rig)["nodes"][0];
    assert_eq!((&node["kind"], &node["projectPath"]), (&"project".into(), &":app".into()));
    assert_eq!(node["projectFile"], serde_json::json!(root.join("app/build.gradle")));
}

#[gpui_kit::test]
fn a_plugin_starts_a_configuration_through_its_own_executor(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[]);
    rig.trust();
    let from = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/java-agent");
    let package = common::temp_dir().join("java-agent");
    std::fs::create_dir_all(package.join("agent")).unwrap();
    std::fs::copy(from.join("agent/fixture agent.jar"), package.join("agent/fixture agent.jar")).unwrap();
    let manifest = std::fs::read_to_string(from.join("plugin.toml")).unwrap().replace("^1.10", "^1.18");
    std::fs::write(package.join("plugin.toml"), manifest + "executor = \"Hot Reload\"\n").unwrap();
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(package, window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the consent question", |cx| o.read_with(cx, |o, _| o.title().is_some()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    let plugins = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    rig.until("the plugin", |_| plugins.info_of("java-agent").is_ok());

    let run = ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let config = |name: &str, kind: &str| {
        let config = serde_json::json!({
            "id": name, "name": name, "kind": kind, "command": "demo.Main", "args": [], "cwd": null, "env": {},
            "detected": false, "isTest": false, "debugAdapter": null,
        });
        serde_json::from_value::<ide_run::RunConfig>(config).unwrap()
    };
    for (name, kind) in [("app", "application"), ("script", "shell")] {
        rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config(name, kind), cx)));
        rig.until("the configuration", |cx| run.read_with(cx, |r, _| r.configs().iter().any(|c| c.id == name)));
    }
    let launch = |rig: &Rig, id: &str, arg: &str| ws.read_with(&rig.cx, |w, cx| w.executor_launch(id, Some(arg), cx));
    let refused = launch(&rig, "pluginExecutor.java-agent.run", "app").unwrap().unwrap_err();
    assert!(refused.contains("java.agent"), "{refused}");
    plugins.set_capability("java-agent", "java.agent", true).unwrap();
    let (started, debug) = launch(&rig, "pluginExecutor.java-agent.debug", "app").unwrap().unwrap();
    assert_eq!((started.id.as_str(), started.extras.executor.as_deref(), debug), ("app", Some("java-agent"), true));
    assert!(launch(&rig, "pluginExecutor.java-agent.run", "script").unwrap().is_err(), "it starts no JVM");
    assert!(launch(&rig, "pluginExecutor.java-agent.run", "gone").unwrap().is_err());
    assert!(launch(&rig, "run.run", "app").is_none());
}

/// A tool installed after the plugin: the command that needs it asks for that very file.
#[cfg(unix)]
#[gpui_kit::test]
fn a_plugin_asks_to_approve_a_program_installed_after_it(cx: &mut TestAppContext) {
    let mut rig = with_plugin(cx, &[("A.java", b"class A {}\n")], "checkstyle");
    let ws = rig.ws.clone();
    let plugins = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    if plugins.program_for("test.checkstyle", "checkstyle").is_ok() {
        return common::skipped("this machine has its own checkstyle");
    }
    let bin = common::temp_dir().join("late-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let tool = bin.join("checkstyle");
    std::fs::write(&tool, "#!/bin/sh\necho '<checkstyle></checkstyle>'\n").unwrap();
    common::make_executable(&tool);
    plugins.set_program_path(std::sync::Arc::new(move || Some(bin.clone().into_os_string())));

    let path = rig.project().join("A.java");
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path, None, window, cx)));
    let editors = ws.read_with(&rig.cx, |w, _| w.editors().clone());
    rig.until("the file", |cx| editors.read_with(cx, |e, _| e.active().is_some()));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let check = |rig: &mut Rig| {
        let run = RunCommand { plugin: "test.checkstyle".into(), command: "check".into(), ..RunCommand::default() };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
        let o = overlay.clone();
        rig.until("the question", |cx| o.read_with(cx, |o, _| o.title() == Some("Approve plugin executable")));
    };
    check(&mut rig);
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.dismiss(window, cx)));
    rig.settle(std::time::Duration::from_millis(300));
    assert!(plugins.program_for("test.checkstyle", "checkstyle").is_err(), "closing it approves nothing");
    check(&mut rig);
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Allow", window, cx)));
    let tool = dunce::canonicalize(tool).unwrap();
    rig.until("the approval", |_| plugins.program_for("test.checkstyle", "checkstyle").is_ok_and(|p| p == tool));
}
