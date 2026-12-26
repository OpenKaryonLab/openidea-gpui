//! What plugins' providers and run configurations bring to the window. The backend asks one plugin host of the
//! process for them, so these take turns.

mod common;

use common::{Rig, rig_fake, rig_with};
use gpui_kit::{Modifiers, TestAppContext, px};
use ide_gpui::plugins::ui::RunCommand;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};

static TURN: Mutex<()> = Mutex::new(());

fn turn() -> MutexGuard<'static, ()> {
    TURN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn install(rig: &mut Rig, fixture: &str) {
    let ws = rig.ws.clone();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures").join(fixture);
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.install_plugin(fixture, window, cx)));
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the consent question", |cx| overlay.read_with(cx, |o, _| o.title().is_some()));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Install", window, cx)));
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    rig.until("the plugin", |_| !host.list(None).plugins.is_empty());
}

fn refresh(rig: &mut Rig) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

fn opened(rig: &mut Rig, file: &str) -> gpui_kit::Entity<ide_gpui::editor::DocView> {
    let (ws, path) = (rig.ws.clone(), rig.project().join(file));
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.open_file(path.clone(), None, window, cx)));
    rig.until("the editor", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == path))
    });
    ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

/// A plugin whose index is ready after the file opened asks for its line markers again: the icon comes to the gutter
/// without an edit, says what it means under the pointer, moves with its line and goes when the plugin has none.
#[gpui_kit::test]
fn a_plugins_line_markers_come_when_it_asks(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("markers.txt", b"target\nother\n")]);
    rig.trust();
    install(&mut rig, "timers");
    let ws = rig.ws.clone();
    let view = opened(&mut rig, "markers.txt");
    let command = |rig: &mut Rig, command: &str, arg: Option<&str>| {
        let arg = arg.map(Into::into);
        let run = RunCommand { plugin: "timers".into(), command: command.into(), arg, ..RunCommand::default() };
        rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    };
    let rows = |cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.decor.marks.plugins().iter().map(|m| m.row).collect::<Vec<_>>())
    };
    command(&mut rig, "schedule", Some("markers:markers.txt 300"));
    rig.until("the marker", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rows(cx) == [0]
    });
    refresh(&mut rig);

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let text = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(0..1)).unwrap());
    let icon = state.read_with(&rig.cx, |s, _| {
        let at = |x: i32| gpui_kit::point(text.left() - px(x as f32), text.center().y);
        let icons: Vec<_> = (1..120).map(at).filter(|p| s.gutter_icon_slot_at(*p) == Some(0)).collect();
        icons[icons.len() / 2]
    });
    rig.cx.simulate_mouse_move(icon, None, Modifiers::none());
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("plugin-marker-tip").is_some());
    rig.cx.simulate_mouse_move(text.center(), None, Modifiers::none());
    refresh(&mut rig);
    assert!(rig.cx.debug_bounds("plugin-marker-tip").is_none());

    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_cursor_position(gpui_kit::component::input::Position::new(0, 0), window, cx);
        })
    });
    rig.cx.simulate_input("\n");
    rig.cx.run_until_parked();
    assert_eq!(rows(&rig.cx), [1], "it follows its line until the plugin answers again");
    command(&mut rig, "refresh-markers", None);
    rig.until("no markers", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rows(cx).is_empty()
    });
}

/// A plugin's button in the gutter runs its command, not while its line may have changed under it.
#[gpui_kit::test]
fn a_plugins_gutter_button_runs_its_command(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("a.txt", b"one\ntwo\n")]);
    rig.trust();
    install(&mut rig, "language-features");
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    let view = opened(&mut rig, "a.txt");
    let ran = || {
        let at = ide_plugin::Invocation::default();
        host.run_command("test.language-features", "state", None, at).ok().flatten()
    };
    let rows = |cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.decor.marks.plugins().iter().map(|m| m.row).collect::<Vec<_>>())
    };
    let click =
        |rig: &mut Rig| rig.cx.update(|_, cx| view.update(cx, |v, cx| ide_gpui::decor::icon_click(v, 0, 0, cx)));
    rig.until("the button", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        rows(cx) == [0]
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.simulate_input("x");
    assert!(click(&mut rig));
    rig.settle(std::time::Duration::from_millis(200));
    assert_eq!(ran(), None, "the text has changed since the plugin placed it");
    rig.until("the command", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        cx.update(|_, cx| view.update(cx, |v, cx| ide_gpui::decor::icon_click(v, 0, 0, cx)));
        ran().is_some()
    });
}

/// What a plugin adds to the documentation comes under it once the hover is open.
#[gpui_kit::test]
fn a_plugin_adds_to_an_open_hover(cx: &mut TestAppContext) {
    let _turn = turn();
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"fn widget() {}\n")]);
    install(&mut rig, "hover-append");
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    host.set_capability("test.hover-append", "code.semantics", true).unwrap();
    let view = opened(&mut rig, "a.fk");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    refresh(&mut rig);
    let at = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(4..5)).unwrap().center());
    let shown = |cx: &gpui_kit::VisualTestContext| {
        state.read_with(cx, |s, _| match &s.hover_popover()?.hover.contents {
            lsp_types::HoverContents::Markup(m) => Some(m.value.clone()),
            _ => None,
        })
    };
    let mut turn = 0;
    rig.until("the documentation", |cx| {
        // A move asks anew: the answer gets its time.
        if turn % 50 == 0 {
            cx.simulate_mouse_move(at, None, Modifiers::none());
        }
        turn += 1;
        cx.executor().advance_clock(std::time::Duration::from_millis(600));
        shown(cx).is_some()
    });
    rig.until("the plugin's part", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        shown(cx)
            .is_some_and(|t| t.contains("docs of widget") && t.ends_with("\n\n---\n\nDelayed documentation fixture"))
    });
}

/// A plugin's run configurations are listed again when it says they changed.
#[cfg(unix)]
#[gpui_kit::test]
fn run_configurations_are_listed_again_when_a_plugin_asks(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("run-refresh.marker", b"")]);
    rig.trust();
    install(&mut rig, "run-refresh");
    let ws = rig.ws.clone();
    let host = ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    host.set_capability("test.run-refresh", "process:refresh-tool", true).unwrap();
    let (root, tool) = (rig.project(), rig.dir.path().join("refresh-tool"));
    std::fs::write(&tool, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&tool, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    host.choose_program("test.run-refresh", "process:refresh-tool", Some(&root), Some(&tool)).unwrap();
    let configs = |cx: &gpui_kit::VisualTestContext| {
        let run = ws.read_with(cx, |w, cx| w.run_bar().read(cx).run().clone());
        run.read_with(cx, |r, _| r.configs().iter().map(|c| c.name.clone()).collect::<Vec<_>>())
    };
    let run = RunCommand {
        plugin: "test.run-refresh".into(),
        command: "set-targets".into(),
        arg: Some("one, two".into()),
        ..RunCommand::default()
    };
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(run, cx)));
    rig.until("the new list", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        configs(cx).iter().any(|n| n == "Target two")
    });
}

/// A plugin's index of the project: found when it is installed, kept up by edits and by changes on disk. It puts icons
/// into the gutter and answers Go to Declaration.
#[gpui_kit::test]
fn a_plugins_index_leads_from_a_reference_to_its_definition(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("a.idx", b"ref one\nref two\n"), ("b.idx", b"def one\n"), ("BUILD", b"def two\n")]);
    rig.trust();
    let dir = tempfile::tempdir().unwrap();
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/indexer");
    let copy = dir.path().join("indexer");
    std::fs::create_dir_all(copy.join("dist")).unwrap();
    std::fs::copy(fixture.join("dist/plugin.wasm"), copy.join("dist/plugin.wasm")).unwrap();
    let manifest = std::fs::read_to_string(fixture.join("plugin.toml")).unwrap();
    let manifest = manifest
        .replace("engines.openidea = \"^1.2\"", "engines.openidea = \"^1.24\"")
        .replace("extensions = [\"idx\"]", "extensions = [\"idx\"]\nfilenames = [\"BUILD\"]");
    std::fs::write(copy.join("plugin.toml"), manifest).unwrap();

    let view = opened(&mut rig, "a.idx");
    install(&mut rig, copy.to_str().unwrap());
    let rows = |cx: &gpui_kit::VisualTestContext| {
        view.read_with(cx, |v, _| v.decor.marks.plugins().iter().map(|m| m.row).collect::<Vec<_>>())
    };
    let wait = |rig: &mut Rig, want: &[u32]| {
        rig.until("the icons", |cx| {
            cx.executor().advance_clock(std::time::Duration::from_millis(50));
            rows(cx) == want
        });
    };
    wait(&mut rig, &[0, 1]);

    // An edit is indexed too, unsaved: the third line refers to something defined.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let caret = |rig: &mut Rig, row: u32, column: u32| {
        rig.cx.update(|window, cx| {
            state.update(cx, |s, cx| {
                s.focus(window, cx);
                s.set_cursor_position(gpui_kit::component::input::Position::new(row, column), window, cx);
            })
        });
    };
    caret(&mut rig, 2, 0);
    rig.cx.simulate_input("ref one");
    wait(&mut rig, &[0, 1, 2]);

    refresh(&mut rig);
    caret(&mut rig, 1, 5);
    rig.cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
    let ws = rig.ws.clone();
    rig.until("the definition", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with("BUILD")))
    });

    std::fs::write(rig.project().join("b.idx"), "def other\n").unwrap();
    wait(&mut rig, &[1]);
}

#[gpui_kit::test]
fn a_plugin_names_the_tabs_of_its_files(cx: &mut TestAppContext) {
    let _turn = turn();
    let mut rig = rig_with(cx, &[("module.yaml", b"a: 1\n"), ("notes.txt", b"hi\n")]);
    rig.trust();
    install(&mut rig, "editor-tab-title");
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).unwrap();
    plugins.set_capability("test.editor-tab-title", "project.read", true).unwrap();
    let (module, notes) = (opened(&mut rig, "module.yaml"), opened(&mut rig, "notes.txt"));
    let named = |rig: &mut Rig, wanted: &str| {
        let module = module.clone();
        rig.until(wanted, |cx| module.read_with(cx, |v, _| v.tab_name() == wanted));
    };
    named(&mut rig, "module: app");
    assert_eq!(notes.read_with(&rig.cx, |v, _| v.tab_name()), "notes.txt");
    assert_eq!(module.read_with(&rig.cx, |v, _| v.name()), "module.yaml", "it stays the same file");

    let refresh =
        RunCommand { plugin: "test.editor-tab-title".into(), command: "refresh".into(), ..RunCommand::default() };
    let ws = rig.ws.clone();
    rig.cx.update(|_, cx| ws.update(cx, |w, cx| w.run_plugin(refresh, cx)));
    named(&mut rig, "module: refreshed");

    // Without the permission to read the project the file's own name is back.
    plugins.set_capability("test.editor-tab-title", "project.read", false).unwrap();
    named(&mut rig, "module.yaml");
}
