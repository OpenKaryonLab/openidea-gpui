//! Keys that know the language: linked tags, Enter in YAML and in JavaScript chains, Tab in the completion list, the
//! lists of `.editorconfig`, the cron hints and `uses:` in GitHub workflows.

mod common;

use common::{Rig, rig_fake, rig_with};
use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, TestAppContext};

/// `marked` (the caret at `¦`) in an editor on `name`, the focus in it.
fn open_in(rig: &mut Rig, name: &str, caret: usize) -> Entity<EditorState> {
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    rig.cx.run_until_parked();
    state
}

fn open(cx: &mut TestAppContext, name: &str, marked: &str) -> (Rig, Entity<EditorState>) {
    let caret = marked.find('¦').expect("a caret");
    let mut rig = rig_with(cx, &[(name, marked.replacen('¦', "", 1).as_bytes())]);
    let state = open_in(&mut rig, name, caret);
    (rig, state)
}

fn marked(rig: &Rig, state: &Entity<EditorState>) -> String {
    state.read_with(&rig.cx, |s, _| {
        let mut text = s.text().to_string();
        text.insert(s.cursor(), '¦');
        text
    })
}

fn labels(state: &Entity<EditorState>, cx: &gpui_kit::VisualTestContext) -> Vec<String> {
    state.read_with(cx, |s, _| {
        let menu = s.completion_menu_state();
        menu.items.iter().filter(|_| menu.open).map(|i| i.label.clone()).collect()
    })
}

#[gpui_kit::test]
fn the_other_tag_of_a_pair_is_renamed_in_html(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.html", "<div><b>x</b></di¦v>\n");
    rig.cx.simulate_input("r");
    rig.cx.run_until_parked();
    assert_eq!(marked(&rig, &state), "<dirv><b>x</b></dir¦v>\n");
}

#[gpui_kit::test]
fn enter_after_a_yaml_key_indents(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.yaml", "jobs:\n  build:¦\n");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(marked(&rig, &state), "jobs:\n  build:\n    ¦\n");
}

#[gpui_kit::test]
fn a_dot_on_its_own_line_indents_the_chain(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, "a.js", "const a = b\n¦\n");
    rig.cx.simulate_input(".");
    rig.cx.run_until_parked();
    assert_eq!(marked(&rig, &state), "const a = b\n  .¦\n");
}

/// Tab accepts the item only through its action, so taking the shortcut away leaves the list to Enter.
#[gpui_kit::test]
fn tab_accepts_the_item_until_its_shortcut_is_removed(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"")]);
    let state = open_in(&mut rig, "a.fk", 0);
    rig.cx.simulate_keystrokes(".");
    rig.until_clocked("the menu", |cx| labels(&state, cx).len() == 2);
    rig.cx.simulate_keystrokes("tab");
    rig.cx.run_until_parked();
    let accepted = state.read_with(&rig.cx, |s, _| s.text().to_string());
    assert!(accepted.contains("alpha"), "{accepted}");

    rig.cx.update(|_, cx| {
        let action = gpui_kit::Action::name(&ide_gpui::lsp::ChooseLookupItemReplace).into();
        cx.bind_keys([gpui_kit::KeyBinding::new("tab", gpui_kit::Unbind(action), Some("Input && mode == editor"))]);
        state.update(cx, |_, cx| cx.notify());
    });
    state.update_in(&mut rig.cx, |s, window, cx| s.set_value("", window, cx));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes(".");
    rig.until_clocked("the menu again", |cx| labels(&state, cx).len() == 2);
    rig.cx.simulate_keystrokes("tab");
    rig.cx.run_until_parked();
    let kept = state.read_with(&rig.cx, |s, _| s.text().to_string());
    assert!(!kept.contains("alpha"), "{kept}");
}

#[gpui_kit::test]
fn editorconfig_completes_names_and_values(cx: &mut TestAppContext) {
    let (mut rig, state) = open(cx, ".editorconfig", "[*]\n¦\n");
    rig.trust();
    rig.cx.simulate_input("e");
    rig.until_clocked("the names", |cx| labels(&state, cx).iter().any(|l| l == "end_of_line"));
    rig.cx.simulate_input("nd");
    rig.until_clocked("the name typed", |cx| labels(&state, cx) == ["end_of_line"]);
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(marked(&rig, &state), "[*]\nend_of_line = ¦\n");
    rig.cx.simulate_input("c");
    rig.until_clocked("the values", |cx| labels(&state, cx) == ["crlf", "cr"] || labels(&state, cx) == ["cr", "crlf"]);
}

#[gpui_kit::test]
fn a_cron_expression_is_followed_by_its_meaning(cx: &mut TestAppContext) {
    let source = "import org.springframework.scheduling.annotation.Scheduled;\nclass A {\n    @Scheduled(cron = \"0 0 9 * * MON-FRI\"¦)\n    void a() {}\n}\n";
    let (mut rig, state) = open(cx, "A.java", source);
    let at = source.find('¦').unwrap();
    let shown = |rig: &Rig| {
        state.read_with(&rig.cx, |s, _| {
            s.inlay_hints().iter().map(|h| (h.offset, h.label.trim().to_owned())).collect::<Vec<_>>()
        })
    };
    assert_eq!(shown(&rig), [(at, "At 09:00, Monday–Friday".to_owned())]);
    rig.cx.simulate_keystrokes("left backspace");
    rig.cx.run_until_parked();
    assert_eq!(shown(&rig), [], "an incomplete expression has no words");
}

#[gpui_kit::test]
fn uses_leads_to_the_action_in_the_repository_or_on_github(cx: &mut TestAppContext) {
    let text = "jobs:\n  a:\n    steps:\n      - uses: ./tools/setup\n      - uses: actions/checkout@v4\n";
    let ci = ".github/workflows/ci.yml";
    let mut rig = rig_with(cx, &[(ci, text.as_bytes()), ("tools/setup/action.yml", b"name: Setup\n")]);
    let state = open_in(&mut rig, ci, 0);
    let target = |rig: &mut Rig, at: &str| {
        let provider = state.read_with(&rig.cx, |s, _| s.lsp().definition_provider.clone()).unwrap();
        let rope = state.read_with(&rig.cx, |s, _| s.text().clone());
        let found = rig.cx.update(|window, cx| provider.definitions(&rope, text.find(at).unwrap(), window, cx));
        futures::executor::block_on(found).unwrap()[0].target_uri.to_string()
    };
    assert!(target(&mut rig, "tools").ends_with("/tools/setup/action.yml"));
    assert_eq!(target(&mut rig, "checkout"), "https://github.com/actions/checkout/tree/v4");
}
