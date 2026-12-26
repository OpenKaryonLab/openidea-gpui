//! Completion with a plugin and a slow language server: the plugin's items do not wait for the server's.

mod common;

use gpui_kit::component::input::Position;
use gpui_kit::{Entity, TestAppContext};
use std::path::Path;

#[gpui_kit::test]
fn plugin_items_show_first_and_the_servers_join_the_open_list(cx: &mut TestAppContext) {
    let (mut rig, log) = common::rig_fake_with(cx, &[("a.txt", b"Book.findByTitleAn")], |project| {
        let languages = project.parent().unwrap().join("config/languages");
        let fake = std::fs::read_to_string(languages.join("fake.toml")).unwrap();
        let text = fake.replace("id = \"fake\"", "id = \"plaintext\"").replace("[\"fk\"]", "[\"txt\"]");
        std::fs::write(languages.join("plaintext.toml"), text).unwrap();
    });
    let plugins = rig.ws.read_with(&rig.cx, |w, _| w.backend().plugins()).expect("a plugin host");
    let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../ide-plugin/tests/fixtures/completion-list");
    plugins.install_from_dir(&plugin, &ide_host::plugins::Consent::all()).unwrap();

    let file = rig.project().join("a.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the server", |_| common::asked_in(&log, "initialize") == 1);
    let hold = log.with_file_name("fake_ls.log.hold_completion");
    std::fs::write(&hold, "").unwrap();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_cursor_position(Position::new(0, 18), window, cx);
    });
    rig.cx.simulate_input("d");

    let labels = |state: &Entity<gpui_kit::component::input::EditorState>, cx: &mut gpui_kit::VisualTestContext| {
        state.read_with(cx, |s, _| {
            let menu = s.completion_menu_state();
            let mut labels: Vec<String> = menu.items.iter().map(|i| i.label.clone()).collect();
            labels.sort();
            if menu.open { labels } else { Vec::new() }
        })
    };
    let s = state.clone();
    rig.until_clocked("the plugin's items", move |cx| {
        labels(&s, cx) == ["findByTitleAndAuthor", "findByTitleAndTitle"]
    });
    std::fs::remove_file(&hold).unwrap();
    rig.until_clocked("the server's items", move |cx| {
        labels(&state, cx) == ["findByTitleAndAuthor", "findByTitleAndServer", "findByTitleAndTitle"]
    });
}
