//! Pull Members Up: the card over the editor lists the members and the destinations; clicks choose them, and Refactor
//! asks the host (the real jdtls run is `mixed_usages_e2e pull_up_moves_a_method_to_the_superclass`).

mod common;

use common::rig_fake;
use gpui_kit::{Modifiers, TestAppContext};
use ide_gpui::pullup::Dialog;
use ide_lsp::types::{HierarchyClass, HierarchyMember, HierarchyMemberKind, HierarchyMembers, HierarchyRefactoring};

fn member(id: &str, kind: HierarchyMemberKind, selected: bool) -> HierarchyMember {
    HierarchyMember { id: id.into(), label: format!("{id}()"), kind, selected, abstractable: true }
}

fn target(id: &str, interface: bool) -> HierarchyClass {
    HierarchyClass { id: id.into(), name: id.into(), qualified_name: format!("p.{id}"), interface }
}

#[gpui_kit::test]
fn the_pull_up_card_collects_the_members_and_the_destination_from_clicks(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n")]);
    let file = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let info = HierarchyMembers {
        class_name: "Child".into(),
        targets: vec![target("Base", false), target("Api", true)],
        members: vec![
            member("count", HierarchyMemberKind::Method, true),
            member("size", HierarchyMemberKind::Method, false),
        ],
    };
    view.update(&mut rig.cx, |v, cx| {
        v.hier = Some(Dialog::new(HierarchyRefactoring::PullUp, info, 0));
        cx.notify();
    });
    let click = |rig: &mut common::Rig, name: &'static str| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        let at = rig.cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is drawn"));
        rig.cx.simulate_click(at.center(), Modifiers::none());
        rig.cx.run_until_parked();
    };
    let choices = |rig: &common::Rig| {
        view.read_with(&rig.cx, |v, _| {
            v.hier.as_ref().unwrap().choices().into_iter().map(|c| (c.id, c.make_abstract)).collect::<Vec<_>>()
        })
    };
    assert_eq!(choices(&rig), [("count".to_owned(), false)], "the member at the caret is chosen at first");
    click(&mut rig, "hier-member-1");
    click(&mut rig, "hier-abstract-1");
    assert_eq!(choices(&rig), [("count".to_owned(), false), ("size".to_owned(), true)]);
    click(&mut rig, "hier-target-1");
    assert_eq!(
        choices(&rig),
        [("count".to_owned(), true), ("size".to_owned(), true)],
        "methods pulled up to an interface are only declared there"
    );
    click(&mut rig, "hier-ok");
    // The host answers on a real worker. Advancing only the test clock can exhaust
    // the entire wait before that worker gets scheduled.
    rig.until("Refactor to report that the host has no Java server", |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(50));
        view.read_with(cx, |v, _| v.hier.as_ref().is_some_and(|d| d.error.is_some()))
    });
    click(&mut rig, "hier-cancel");
    assert!(view.read_with(&rig.cx, |v, _| v.hier.is_none()));
}
