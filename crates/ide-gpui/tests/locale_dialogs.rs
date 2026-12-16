mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::prompt::{Choice, Prompt};
use std::{cell::Cell, rc::Rc};

#[gpui_kit::test]
fn a_prompt_in_russian_is_chosen_by_its_english_label(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let hit = Rc::new(Cell::new(false));
    let seen = hit.clone();
    ide_gpui::locale::set("ru");
    rig.cx.update(|window, cx| {
        let prompt = Prompt {
            title: ide_gpui::locale::message("Delete {name}?", "name", "{name}"),
            body: String::new(),
            input: None,
            choices: vec![Choice::new("Delete", move |_, _, _| seen.set(true)), Choice::cancel()],
        };
        overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        assert_eq!(overlay.read(cx).title(), Some("Удалить {name}?"));
        overlay.update(cx, |o, cx| o.choose("Delete", window, cx));
    });
    rig.cx.run_until_parked();
    ide_gpui::locale::set("en");
    assert!(hit.get());
}
