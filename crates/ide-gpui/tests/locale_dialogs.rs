mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::git::RepoState;
use ide_gpui::prompt::{Choice, Prompt};
use ide_gpui::workspace::ToolId;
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

#[gpui_kit::test]
fn the_russian_commit_buttons_fit_the_default_commit_window(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x\n")]);
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    let g = git.clone();
    rig.until("no repository", move |cx| g.read_with(cx, |g, _| g.repo == RepoState::NotRepo));
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.init_repository(cx)));
    rig.until("the repository", move |cx| git.read_with(cx, |g, _| g.busy.is_none() && g.repo == RepoState::Repo));
    ide_gpui::locale::set("ru");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Commit, cx)));
    let mut bounds = |selector: &'static str| {
        rig.cx.run_until_parked();
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no element {selector}"))
    };
    let window = bounds("island-Commit");
    for button in ["commit-history-button", "commit-options-button", "commit-button", "commit-push-button"] {
        let b = bounds(button);
        assert!(b.right() <= window.right(), "{button} ends at {:?}, the window at {:?}", b.right(), window.right());
    }
    ide_gpui::locale::set("en");
}
