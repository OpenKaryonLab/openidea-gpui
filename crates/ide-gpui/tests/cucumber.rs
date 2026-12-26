//! Cucumber steps in `.feature` files and their definitions in scripts.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;
use std::time::Duration;

const FEATURE: &[u8] = b"Feature: Cart
  Scenario: Add
    Given an empty cart
    When I add 2 apples
    Then I pay 5 EUR
";
const STEPS: &[u8] = b"const { Given, When } = require('@cucumber/cucumber');

Given('an empty cart', function () {});
When(/^I add (\\d+) apples$/, function (n) {});
";

fn rig_cart(cx: &mut TestAppContext) -> Rig {
    let mut rig = rig_with(cx, &[("features/cart.feature", FEATURE), ("features/steps/cart.steps.js", STEPS)]);
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig
}

fn open_at(rig: &mut Rig, name: &str, before: &str) -> Entity<DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let view = arrived(rig, name, None);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = view.read_with(&rig.cx, |v, cx| v.text(cx)).find(before).unwrap() + before.len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx)
    });
    view
}

/// The editor of `name` once it is in front, with the caret in `line`.
fn arrived(rig: &mut Rig, name: &str, line: Option<u32>) -> Entity<DocView> {
    let file = rig.project().join(name);
    let ws = rig.ws.clone();
    rig.until("the editor", |cx| {
        cx.executor().advance_clock(Duration::from_millis(200));
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                v.path == file && line.is_none_or(|l| v.state.read(cx).cursor_position().line == l)
            })
        })
    });
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

#[gpui_kit::test]
fn a_step_leads_to_its_definition_and_back(cx: &mut TestAppContext) {
    let mut rig = rig_cart(cx);
    open_at(&mut rig, "features/cart.feature", "When I add");
    rig.cx.simulate_keystrokes("cmd-b");
    arrived(&mut rig, "features/steps/cart.steps.js", Some(3));
    open_at(&mut rig, "features/steps/cart.steps.js", "Given('an emp");
    rig.cx.simulate_keystrokes("cmd-b");
    arrived(&mut rig, "features/cart.feature", Some(2));
}

#[gpui_kit::test]
fn an_undefined_step_is_marked_and_its_definition_created(cx: &mut TestAppContext) {
    let mut rig = rig_cart(cx);
    let view = open_at(&mut rig, "features/cart.feature", "Then I pay");
    let (ws, path) = (rig.ws.clone(), view.read_with(&rig.cx, |v, _| v.path.clone()));
    let messages = |cx: &gpui_kit::VisualTestContext| {
        ws.read_with(cx, |w, cx| {
            let intel = w.intel().read(cx);
            intel.diagnostics_for(&path).iter().map(|d| d.message.clone()).collect::<Vec<_>>()
        })
    };
    rig.until("the warning", |cx| {
        cx.executor().advance_clock(Duration::from_millis(400));
        !messages(cx).is_empty()
    });
    assert_eq!(messages(&rig.cx), ["Undefined step reference: I pay 5 EUR"]);
    context_action(&mut rig, &view, "Create step definition 'I pay 5 EUR'");
    let steps = arrived(&mut rig, "features/steps/cart.steps.js", Some(7));
    let text = steps.read_with(&rig.cx, |v, cx| v.text(cx));
    assert!(text.ends_with(
        "\n\nThen('I pay {int} EUR', async function (int) {\n  // Write code here that turns the phrase above into concrete actions\n  return 'pending';\n});\n"
    ), "{text}");
    rig.cx.simulate_keystrokes("cmd-s");
    rig.until("no warning", |cx| {
        cx.executor().advance_clock(Duration::from_millis(400));
        messages(cx).is_empty()
    });
}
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
