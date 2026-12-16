//! Rearrange Code in the editor: the action on TypeScript, TSX, JavaScript, JSX and Python files as one undo step,
//! and the Actions on Save option.

mod common;

use common::{Rig, UNDO, rig_prepared};
use gpui_kit::TestAppContext;
use std::time::{Duration, Instant};

const SAMPLES: [(&str, &str, &str); 5] = [
    (
        "a.ts",
        "class A {\n  b(): void {}\n  private c() {}\n  constructor() {}\n}\n",
        "class A {\n  constructor() {}\n  b(): void {}\n  private c() {}\n}\n",
    ),
    (
        "a.tsx",
        "class A {\n  render() { return <div />; }\n  constructor() {}\n}\n",
        "class A {\n  constructor() {}\n  render() { return <div />; }\n}\n",
    ),
    (
        "a.js",
        "class A {\n  #p() {}\n  b() {}\n  static s() {}\n}\n",
        "class A {\n  static s() {}\n  b() {}\n  #p() {}\n}\n",
    ),
    (
        "a.jsx",
        "class A {\n  render() { return <div />; }\n  constructor() {}\n}\n",
        "class A {\n  constructor() {}\n  render() { return <div />; }\n}\n",
    ),
    (
        "a.py",
        "class A:\n    def b(self): ...\n    def __init__(self): ...\n",
        "class A:\n    def __init__(self): ...\n    def b(self): ...\n",
    ),
];

fn rig_with_samples(cx: &mut TestAppContext, settings: Option<&'static str>) -> Rig {
    let files: Vec<(&str, &[u8])> = SAMPLES.iter().map(|(name, text, _)| (*name, text.as_bytes())).collect();
    let mut rig = rig_prepared(cx, &files, false, |project| {
        if let Some(settings) = settings {
            let config = project.parent().unwrap().join("config");
            std::fs::create_dir_all(&config).unwrap();
            std::fs::write(config.join("settings.toml"), settings).unwrap();
        }
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig
}

fn open(rig: &mut Rig, name: &str, text: &str) -> gpui_kit::Entity<ide_gpui::editor::DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the editor", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path.ends_with(name)))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let v = view.clone();
    rig.until("the text", |cx| v.read_with(cx, |v, cx| v.text(cx)) == text);
    view
}

fn text(rig: &mut Rig, view: &gpui_kit::Entity<ide_gpui::editor::DocView>) -> String {
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

#[gpui_kit::test]
fn rearrange_code_reorders_scripts_and_python_and_one_undo_restores_the_text(cx: &mut TestAppContext) {
    let mut rig = rig_with_samples(cx, None);
    rig.trust();
    for (name, original, expected) in SAMPLES {
        let view = open(&mut rig, name, original);
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
        rig.cx.dispatch_action(ide_gpui::actions::RearrangeCode);
        let v = view.clone();
        rig.until(&format!("the rearranged text of {name}"), |cx| v.read_with(cx, |v, cx| v.text(cx)) == expected);
        rig.cx.simulate_keystrokes(UNDO);
        let v = view.clone();
        rig.until(&format!("the undo of {name}"), |cx| v.read_with(cx, |v, cx| v.text(cx)) == original);
        assert_eq!(text(&mut rig, &view), original, "{name}");
    }
}

/// A name inside the method a caret test puts the caret in.
fn probe(text: &str) -> &'static str {
    if text.contains("render(") { "render(" } else { "b(" }
}

type View = gpui_kit::Entity<ide_gpui::editor::DocView>;

fn set_caret(rig: &mut Rig, view: &View, at: usize) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selections(&[(at..at, false)], cx)));
}

fn caret(rig: &Rig, view: &View) -> std::ops::Range<usize> {
    view.read_with(&rig.cx, |v, cx| v.state.read(cx).selections()[0].0.clone())
}

fn wait_for_disk(rig: &mut Rig, name: &str, wanted: &str) -> String {
    let file = rig.project().join(name);
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(20));
        let written = std::fs::read_to_string(&file).unwrap();
        if written == wanted || Instant::now() > end {
            return written;
        }
    }
}

#[gpui_kit::test]
fn the_caret_follows_the_method_it_is_in_when_it_moves(cx: &mut TestAppContext) {
    let mut rig = rig_with_samples(cx, None);
    rig.trust();
    for (name, original, expected) in SAMPLES {
        let view = open(&mut rig, name, original);
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
        let word = original.find(probe(original)).unwrap() + 1;
        set_caret(&mut rig, &view, word);
        rig.cx.dispatch_action(ide_gpui::actions::RearrangeCode);
        let v = view.clone();
        rig.until(&format!("the rearranged text of {name}"), |cx| v.read_with(cx, |v, cx| v.text(cx)) == expected);
        assert_eq!(
            caret(&rig, &view),
            {
                let at = expected.find(probe(expected)).unwrap() + 1;
                at..at
            },
            "{name}"
        );
    }
}

#[gpui_kit::test]
fn saving_leaves_the_order_alone_unless_rearrange_on_save_is_on(cx: &mut TestAppContext) {
    let mut rig = rig_with_samples(cx, Some("[actionsOnSave]\noptimizeImports = true\n"));
    let (name, original, _) = SAMPLES[0];
    let view = open(&mut rig, name, original);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    set_caret(&mut rig, &view, original.len());
    rig.cx.simulate_input("//");
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
    let edited = format!("{original}//");
    assert_eq!(wait_for_disk(&mut rig, name, &edited), edited);
}

#[gpui_kit::test]
fn saving_with_rearrange_on_save_writes_the_rearranged_text_and_keeps_the_caret(cx: &mut TestAppContext) {
    let mut rig = rig_with_samples(cx, Some("[actionsOnSave]\nrearrange = true\n"));
    for (name, original, expected) in SAMPLES {
        let view = open(&mut rig, name, original);
        let at = original.find(probe(original)).unwrap() + 1;
        set_caret(&mut rig, &view, at);
        rig.cx.update(|_, cx| view.update(cx, |v, cx| v.save(cx)));
        assert_eq!(wait_for_disk(&mut rig, name, expected), expected, "{name}");
        assert_eq!(
            caret(&rig, &view),
            {
                let at = expected.find(probe(expected)).unwrap() + 1;
                at..at
            },
            "{name}"
        );
    }
}
