//! Rainbow brackets, rainbow indent guides and method separators: off by default, toggled from the View menu.

mod common;

use common::{Rig, rig_with};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::editor::DocView;
use ide_gpui::rainbow;
use ide_gpui::theme;

const RUST: &str =
    "fn one() {\n    let v = f(g(h(1)));\n}\n\nfn two() {\n    // (not a bracket\n    let s = \"(\";\n}\n";

fn wait(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    let executor = rig.cx.executor();
    rig.until(what, |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        done(cx)
    });
}

fn setup(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    let mut rig = rig_with(cx, &[("main.rs", RUST.as_bytes())]);
    let file = rig.project().join("main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    wait(&mut rig, "the outline", |cx| view.read_with(cx, |v, _| !v.decor.outline.is_empty()));
    (rig, view)
}

/// Toggles option `which` and waits until it is stored: a toggle's settings event that lands after the next
/// toggle would bring the older value back.
fn toggle(rig: &mut Rig, which: usize) {
    let pick = move |l: rainbow::Look| [l.brackets, l.guides, l.separators][which];
    let on = !pick(rainbow::look());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.toggle_editor_look(which, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the stored option", |cx| {
        let stored = ws.read_with(cx, |w, _| ide_host::ops::project::settings_get_global(&w.backend().host));
        pick(rainbow::Look::of(&stored)) == on && pick(rainbow::look()) == on
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn rainbow_brackets_colour_nested_parentheses_by_depth(cx: &mut TestAppContext) {
    let (mut rig, view) = setup(cx);
    assert!(view.read_with(&rig.cx, rainbow::coloured).is_empty(), "off by default");
    toggle(&mut rig, 0);
    let colours = view.read_with(&rig.cx, rainbow::coloured);
    let brackets = rig.cx.read(|cx| theme::palette(cx).brackets());
    let at = |needle: &str| RUST.find(needle).unwrap();
    let colour_of = |offset: usize| colours.iter().find(|(r, _)| r.start == offset).map(|(_, c)| *c);
    // `f(` depth 1 inside the function's `()` and `{}`; `g(` depth 2; `h(` depth 3 (cycling through 3 colours).
    assert_eq!(colour_of(at("f(") + 1), Some(brackets[1]));
    assert_eq!(colour_of(at("g(") + 1), Some(brackets[2]));
    assert_eq!(colour_of(at("h(") + 1), Some(brackets[0]));
    assert_ne!(colour_of(at("f(") + 1), colour_of(at("g(") + 1));
    // The bracket in the comment and in the string is not coloured.
    assert_eq!(colour_of(at("// (") + 3), None);
    assert_eq!(colour_of(at("\"(\"") + 1), None);
    let ws = rig.ws.clone();
    rig.until("the stored setting", |cx| {
        ws.read_with(cx, |w, _| ide_host::ops::project::settings_get_global(&w.backend().host).editor.rainbow_brackets)
    });
    toggle(&mut rig, 0);
    assert!(view.read_with(&rig.cx, rainbow::coloured).is_empty(), "turned off again");
}

#[gpui_kit::test]
fn rainbow_indent_guides_take_one_colour_per_level(cx: &mut TestAppContext) {
    let (mut rig, view) = setup(cx);
    let guides = |rig: &mut Rig| view.read_with(&rig.cx, |v, cx| v.state.read(cx).indent_guide_colors().to_vec());
    assert!(guides(&mut rig).is_empty());
    toggle(&mut rig, 1);
    let rainbow = rig.cx.read(|cx| theme::palette(cx).rainbow());
    assert_eq!(guides(&mut rig), rainbow.to_vec());
    toggle(&mut rig, 1);
    assert!(guides(&mut rig).is_empty());
}

#[gpui_kit::test]
fn method_separators_draw_a_line_between_functions(cx: &mut TestAppContext) {
    let (mut rig, view) = setup(cx);
    assert!(view.read_with(&rig.cx, rainbow::separator_rows).is_empty());
    toggle(&mut rig, 2);
    assert_eq!(view.read_with(&rig.cx, rainbow::separator_rows), vec![4]);
    toggle(&mut rig, 2);
    assert!(view.read_with(&rig.cx, rainbow::separator_rows).is_empty(), "turning it off removes them");
}

#[gpui_kit::test]
fn an_editor_keeps_its_projects_rainbow_options_when_another_project_loads_its_own(cx: &mut TestAppContext) {
    let (mut rig, view) = setup(cx);
    toggle(&mut rig, 0);
    assert!(!view.read_with(&rig.cx, rainbow::coloured).is_empty());
    // An editor of another project, whose settings have rainbow brackets off, loads them.
    rig.cx.update(|_, cx| rainbow::set_look(rainbow::Look::OFF, cx));
    view.update(&mut rig.cx, |_, cx| cx.notify());
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(!view.read_with(&rig.cx, rainbow::coloured).is_empty(), "this project's brackets stay coloured");
}

#[gpui_kit::test]
fn angle_brackets_of_generics_are_coloured_and_comparisons_are_not(cx: &mut TestAppContext) {
    const TEXT: &str = "fn f(v: Vec<Vec<u8>>) -> bool {\n    1 < 2\n}\n";
    let mut rig = rig_with(cx, &[("main.rs", TEXT.as_bytes())]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    for (key, value) in [("editor.rainbowBrackets", "true"), ("editor.rainbowBracketKinds.angle", "true")] {
        let scope = ide_workspace::SettingsScope::Global;
        ide_host::ops::project::settings_set(&backend.host, &backend.window, scope, key.into(), value.into()).unwrap();
    }
    let file = rig.project().join("main.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let outer = TEXT.find("Vec<").unwrap() + 3;
    wait(&mut rig, "the coloured generics", |cx| {
        view.read_with(cx, |v, cx| rainbow::coloured(v, cx).iter().any(|(r, _)| r.start == outer))
    });
    let coloured: Vec<usize> =
        view.read_with(&rig.cx, |v, cx| rainbow::coloured(v, cx).into_iter().map(|(r, _)| r.start).collect());
    let inner = TEXT[outer + 1..].find('<').unwrap() + outer + 1;
    let closing = TEXT.find(">>").unwrap();
    for at in [outer, inner, closing, closing + 1] {
        assert!(coloured.contains(&at), "{at} in {coloured:?}");
    }
    assert!(!coloured.contains(&TEXT.find("->").map(|a| a + 1).unwrap()), "the arrow is not a bracket");
    assert!(!coloured.contains(&TEXT.find(" < ").map(|a| a + 1).unwrap()), "a comparison is not a bracket");
}

#[gpui_kit::test]
fn the_indent_levels_are_filled_only_with_the_rainbow_guides(cx: &mut TestAppContext) {
    let (mut rig, view) = setup(cx);
    let fills = |rig: &mut Rig| view.read_with(&rig.cx, |v, cx| v.state.read(cx).indent_level_fills().len());
    let look = rainbow::Look { fill: true, ..rainbow::Look::OFF };
    let show = |rig: &mut Rig, look| {
        view.update(&mut rig.cx, |v, cx| {
            v.decor.look = look;
            rainbow::tick(v, cx);
        });
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
    };
    show(&mut rig, look);
    assert_eq!(fills(&mut rig), 0, "the guides are off");
    show(&mut rig, rainbow::Look { guides: true, ..look });
    let colours = rig.cx.read(|cx| theme::palette(cx).rainbow().len());
    assert_eq!(fills(&mut rig), colours);
}
