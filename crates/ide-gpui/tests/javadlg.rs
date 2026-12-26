//! Change Signature, Extract Interface, Kotlin Extract Superclass and Kotlin Introduce cards: real clicks edit them and the checks and the host
//! answer in the card
//! (the real jdtls run of the edit itself is `mixed_usages_e2e pull_up_moves_a_method_to_the_superclass` for the shared path).

mod common;

use common::{Rig, rig_fake};
use gpui_kit::{Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, TestAppContext};
use ide_core::{FileEdit, IpcPath, Pos, Range, TextEdit, WorkspaceEdit};
use ide_gpui::editor::DocView;
use ide_gpui::javadlg::{InterfaceCard, IntroduceCard, SignatureCard};
use ide_gpui::pullup::Dialog;
use ide_lsp::types::{
    ExtractInterfaceInfo, HierarchyChoice, HierarchyClass, HierarchyMember, HierarchyMemberKind, HierarchyMembers,
    HierarchyRefactoring, InterfaceMember, KotlinIntroduceInfo, MethodSignature, ProblemSeverity, RefactoringProblem,
    ServerRefactored, SignatureParameter,
};

fn view(cx: &mut TestAppContext) -> (Rig, Entity<DocView>) {
    view_of(cx, "a.fk", b"let value = 1;\n")
}

fn view_of(cx: &mut TestAppContext, name: &'static str, text: &'static [u8]) -> (Rig, Entity<DocView>) {
    let (mut rig, _) = rig_fake(cx, &[(name, text)]);
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    (rig, view)
}

fn click(rig: &mut Rig, name: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} is drawn"));
    rig.cx.simulate_click(at.center(), Modifiers::none());
    rig.cx.run_until_parked();
}

fn error(rig: &mut Rig, view: &Entity<DocView>, of: fn(&DocView) -> Option<String>) -> Option<String> {
    let mut found = None;
    for _ in 0..200 {
        rig.cx.executor().advance_clock(std::time::Duration::from_millis(50));
        std::thread::sleep(std::time::Duration::from_millis(5));
        rig.cx.run_until_parked();
        found = view.read_with(&rig.cx, |v, _| of(v));
        if found.is_some() {
            break;
        }
    }
    found
}

#[gpui_kit::test]
fn the_signature_card_removes_and_adds_parameters_and_checks_them(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let param = |name: &str, index| SignatureParameter {
        type_name: "int".into(),
        name: name.into(),
        default_value: String::new(),
        original_index: index,
    };
    let info = MethodSignature {
        method_identifier: "m".into(),
        modifier: "public".into(),
        return_type: "void".into(),
        method_name: "run".into(),
        parameters: vec![param("a", 0), param("b", 1)],
        exceptions: Vec::new(),
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(info, 0, window, cx));
            cx.notify();
        })
    });
    click(&mut rig, "sig-remove-0");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.sig.as_ref().unwrap().params.len()), 1);
    click(&mut rig, "sig-add");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.sig.as_ref().unwrap().params.len()), 2);
    click(&mut rig, "sig-ok");
    let e = error(&mut rig, &view, |v| v.sig.as_ref().and_then(|c| c.error.clone()));
    assert_eq!(e.as_deref(), Some("Parameter type is not specified"), "the new row is empty");
    click(&mut rig, "sig-cancel");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()));
}

#[gpui_kit::test]
fn the_interface_card_needs_members_and_sends_them_to_the_host(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let info = ExtractInterfaceInfo {
        class_name: "Shop".into(),
        members: vec![InterfaceMember {
            name: "open".into(),
            type_name: "void".into(),
            parameters: Some(Vec::new()),
            handle_identifier: "h1".into(),
        }],
        packages: vec!["{\"name\":\"shop\"}".into()],
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.iface = Some(InterfaceCard::new(info, 0, false, window, cx));
            cx.notify();
        })
    });
    click(&mut rig, "iface-member-0");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.iface.as_ref().unwrap().checked.clone()), [true]);
    click(&mut rig, "iface-ok");
    let e = error(&mut rig, &view, |v| v.iface.as_ref().and_then(|c| c.error.clone()));
    assert!(e.is_some(), "the host was asked and has no Java server here");
}

/// Enter in a field refactors, Space ticks a member and Escape closes the card; the editor then has the keyboard.
#[gpui_kit::test]
fn the_cards_work_from_the_keyboard(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let typed = |rig: &mut Rig, keys: &str| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.simulate_keystrokes(keys);
        rig.cx.run_until_parked();
    };
    let editing = |rig: &mut Rig| {
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        rig.cx.update(|window, cx| gpui_kit::Focusable::focus_handle(state.read(cx), cx).is_focused(window))
    };

    let signature = MethodSignature {
        method_identifier: "m".into(),
        modifier: "public".into(),
        return_type: "void".into(),
        method_name: String::new(),
        parameters: Vec::new(),
        exceptions: Vec::new(),
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(signature, 0, window, cx));
            cx.notify();
        })
    });
    typed(&mut rig, "enter");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.as_ref().unwrap().error.is_some()), "a method needs a name");
    typed(&mut rig, "escape");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()) && editing(&mut rig));

    let info = ExtractInterfaceInfo {
        class_name: "Shop".into(),
        members: vec![InterfaceMember {
            name: "open".into(),
            type_name: "void".into(),
            parameters: Some(Vec::new()),
            handle_identifier: "h1".into(),
        }],
        packages: vec!["{\"name\":\"shop\"}".into()],
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.iface = Some(InterfaceCard::new(info, 0, false, window, cx));
            cx.notify();
        })
    });
    typed(&mut rig, "enter");
    let e = view.read_with(&rig.cx, |v, _| v.iface.as_ref().unwrap().error.clone());
    assert_eq!(e.as_deref(), Some("Choose an interface name and at least one member"));
    typed(&mut rig, "tab space");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.iface.as_ref().unwrap().checked.clone()), [true]);
    typed(&mut rig, "enter");
    let now = view.read_with(&rig.cx, |v, _| v.iface.as_ref().unwrap().error.clone());
    assert_ne!(now, e, "Enter on a member asks the server");
    typed(&mut rig, "escape");
    assert!(view.read_with(&rig.cx, |v, _| v.iface.is_none()) && editing(&mut rig));

    let class = |id: &str| HierarchyClass {
        id: id.into(),
        name: id.into(),
        qualified_name: format!("shop.{id}"),
        interface: false,
    };
    let members = HierarchyMembers {
        class_name: "Shop".into(),
        targets: vec![class("Base"), class("Root")],
        members: vec![HierarchyMember {
            id: "open".into(),
            label: "open()".into(),
            kind: HierarchyMemberKind::Method,
            selected: false,
            abstractable: true,
        }],
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.hier = Some(Dialog::new(HierarchyRefactoring::PullUp, members, 0, window, cx));
            cx.notify();
        })
    });
    typed(&mut rig, "enter down");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.hier.as_ref().unwrap().target), Some(1));
    typed(&mut rig, "tab space tab space");
    let choices = view.read_with(&rig.cx, |v, _| v.hier.as_ref().unwrap().choices());
    assert!(matches!(&choices[..], [HierarchyChoice { make_abstract: true, .. }]), "{choices:?}");
    typed(&mut rig, "enter");
    let asked = view.read_with(&rig.cx, |v, _| v.hier.as_ref().is_some_and(|d| d.busy || d.error.is_some()));
    assert!(asked, "Enter on a member asks the server");
    typed(&mut rig, "escape");
    assert!(view.read_with(&rig.cx, |v, _| v.hier.is_none()) && editing(&mut rig));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "let value = 1;\n");
}

#[gpui_kit::test]
fn an_edit_of_the_document_closes_the_cards_asked_before_it(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let info = ExtractInterfaceInfo { class_name: "Shop".into(), members: Vec::new(), packages: Vec::new() };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.iface = Some(InterfaceCard::new(info, 0, false, window, cx));
            cx.notify();
        })
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x".to_owned(), window, cx)));
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.iface.is_none()));
}

#[gpui_kit::test]
fn the_kotlin_signature_card_reorders_parameters_and_shows_the_declaration(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let param = |name: &str, default: &str, index| SignatureParameter {
        type_name: "Int".into(),
        name: name.into(),
        default_value: default.into(),
        original_index: index,
    };
    let info = MethodSignature {
        method_identifier: "kotlin".into(),
        modifier: String::new(),
        return_type: "Int".into(),
        method_name: "total".into(),
        parameters: vec![param("price", "", 0), param("qty", "1", 1)],
        exceptions: Vec::new(),
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(info, 0, window, cx));
            cx.notify();
        })
    });
    let preview = |rig: &mut Rig| view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().preview(cx));
    assert_eq!(preview(&mut rig), "fun total(price: Int, qty: Int = 1): Int");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("sig-delegate").is_none(), "Kotlin has default values, not delegates");
    click(&mut rig, "sig-up-1");
    assert_eq!(preview(&mut rig), "fun total(qty: Int = 1, price: Int): Int");
    click(&mut rig, "sig-up-0");
    assert_eq!(preview(&mut rig), "fun total(qty: Int = 1, price: Int): Int", "the first row stays first");
    click(&mut rig, "sig-down-0");
    assert_eq!(preview(&mut rig), "fun total(price: Int, qty: Int = 1): Int");
    let order = view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().signature(cx).unwrap().parameters);
    assert_eq!(order.iter().map(|p| p.original_index).collect::<Vec<_>>(), [0, 1]);
}

#[gpui_kit::test]
fn the_reorder_arrows_work_from_the_keyboard_and_keep_the_focus(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let param = |name: &str, index| SignatureParameter {
        type_name: "Int".into(),
        name: name.into(),
        default_value: String::new(),
        original_index: index,
    };
    let info = MethodSignature {
        method_identifier: "kotlin".into(),
        modifier: String::new(),
        return_type: "Int".into(),
        method_name: "total".into(),
        parameters: vec![param("a", 0), param("b", 1), param("c", 2)],
        exceptions: Vec::new(),
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(info, 0, window, cx));
            cx.notify();
        })
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let focused = |rig: &mut Rig, row: usize, down: bool| {
        let handle = view.read_with(&rig.cx, |v, _| {
            let r = &v.sig.as_ref().unwrap().params[row];
            if down { r.down.clone() } else { r.up.clone() }
        });
        rig.cx.update(|window, _| handle.is_focused(window))
    };
    let preview = |rig: &mut Rig| view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().preview(cx));
    let press = |rig: &mut Rig, key: &'static str| {
        let keystroke = Keystroke::parse(key).unwrap();
        rig.cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        rig.cx.simulate_event(KeyUpEvent { keystroke });
    };
    for _ in 0..20 {
        if focused(&mut rig, 2, false) {
            break;
        }
        rig.cx.simulate_keystrokes("tab");
    }
    assert!(focused(&mut rig, 2, false), "Tab from the card's opening focus reaches the last row's Move Up arrow");
    press(&mut rig, "enter");
    assert_eq!(preview(&mut rig), "fun total(a: Int, c: Int, b: Int): Int");
    assert!(focused(&mut rig, 1, false), "the focus follows the parameter");
    press(&mut rig, "space");
    assert_eq!(preview(&mut rig), "fun total(c: Int, a: Int, b: Int): Int");
    assert!(focused(&mut rig, 0, true), "at the top the focus moves to the other arrow");
    press(&mut rig, "enter");
    assert_eq!(preview(&mut rig), "fun total(a: Int, c: Int, b: Int): Int");
    assert!(focused(&mut rig, 1, true));
}

#[gpui_kit::test]
fn the_introduce_card_says_why_an_expression_cannot_move(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let info = KotlinIntroduceInfo {
        expression: "price * qty".into(),
        type_name: Some("Int".into()),
        function_name: "total".into(),
        suggested_name: "qty".into(),
        parameter_error: None,
        property_error: Some("The expression reads `price`, which a property can't see".into()),
    };
    let range = ide_core::Range { start: ide_core::Pos::new(0, 0), end: ide_core::Pos::new(0, 3) };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.intro = Some(IntroduceCard::new(info.clone(), true, range, window, cx));
            cx.notify();
        })
    });
    click(&mut rig, "intro-ok");
    let refused = view.read_with(&rig.cx, |v, _| v.intro.as_ref().unwrap().refused().map(str::to_owned));
    assert_eq!(refused.as_deref(), info.property_error.as_deref());
    assert!(view.read_with(&rig.cx, |v, _| !v.intro.as_ref().unwrap().busy), "a refused card is not sent");
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.intro = Some(IntroduceCard::new(info, false, range, window, cx));
            cx.notify();
        })
    });
    let name = view.read_with(&rig.cx, |v, _| v.intro.as_ref().unwrap().name.clone());
    rig.cx.update(|window, cx| name.update(cx, |s, cx| s.set_value("1x", window, cx)));
    click(&mut rig, "intro-ok");
    let e = error(&mut rig, &view, |v| v.intro.as_ref().and_then(|c| c.error.clone()));
    assert_eq!(e.as_deref(), Some("The name is not a valid identifier"));
    rig.cx.update(|window, cx| name.update(cx, |s, cx| s.set_value("amount", window, cx)));
    click(&mut rig, "intro-ok");
    let e = error(&mut rig, &view, |v| {
        v.intro.as_ref().and_then(|c| c.error.clone()).filter(|e| !e.contains("valid identifier"))
    });
    assert!(e.is_some(), "the host was asked and the open file is not Kotlin");
    click(&mut rig, "intro-cancel");
    assert!(view.read_with(&rig.cx, |v, _| v.intro.is_none()));
}

/// Refactor › Extract Superclass on a Kotlin class: the card lists its members, private ones too, and the chosen ones
/// move to the new class next to it.
#[gpui_kit::test]
fn the_kotlin_superclass_card_moves_the_chosen_members_to_a_new_class(cx: &mut TestAppContext) {
    let shop = "package shop\n\nclass Shop {\n    private val items = mutableListOf<String>()\n\n    fun add(item: String) {\n        items += item\n    }\n\n    fun count() = items.size\n}\n";
    let (mut rig, _) = rig_fake(cx, &[("Shop.kt", shop.as_bytes())]);
    let file = rig.project().join("Shop.kt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = shop.find("fun add").unwrap();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx);
    });
    rig.cx.dispatch_action(ide_gpui::lsp::RefactorSuperclass);
    let card = |rig: &Rig| {
        view.read_with(&rig.cx, |v, cx| {
            v.iface.as_ref().map(|c| {
                let names: Vec<String> = c.info.members.iter().map(|m| m.name.clone()).collect();
                (c.superclass, c.name.read(cx).value().to_string(), names)
            })
        })
    };
    let v = view.clone();
    rig.until_clocked("the Extract Superclass card", |cx| v.read_with(cx, |v, _| v.iface.is_some()));
    let (superclass, name, members) = card(&rig).unwrap();
    assert!(superclass);
    assert_eq!(name, "AbstractShop");
    assert_eq!(members, ["val items", "fun add(item: String)", "fun count()"]);
    click(&mut rig, "iface-member-0");
    click(&mut rig, "iface-member-1");
    click(&mut rig, "iface-ok");
    let base = rig.project().join("AbstractShop.kt");
    // The host writes the new class off the UI thread: wait for it in real time, as `Rig::until` does.
    let (executor, v) = (rig.cx.executor(), view.clone());
    rig.until("the members moved to AbstractShop", move |cx| {
        executor.advance_clock(std::time::Duration::from_millis(50));
        v.read_with(cx, |v, cx| v.text(cx)).contains("class Shop : AbstractShop() {")
    });
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert_eq!(text, "package shop\n\nclass Shop : AbstractShop() {\n    fun count() = items.size\n}\n");
    assert!(view.read_with(&rig.cx, |v, _| v.iface.is_none()), "the card closes");
    let opened = rig.ws.read_with(&rig.cx, |w, cx| {
        w.editors().read(cx).tabs().iter().find(|v| v.read(cx).path == base).map(|v| v.read(cx).text(cx))
    });
    // A new file gets the system line separator: CRLF on Windows.
    let written = opened.unwrap_or_else(|| std::fs::read_to_string(&base).unwrap_or_default()).replace("\r\n", "\n");
    assert!(written.contains("open class AbstractShop {\n    protected val items"), "{written}");
}

#[gpui_kit::test]
fn pasting_a_one_line_java_method_into_kotlin_offers_conversion(cx: &mut TestAppContext) {
    use gpui_kit::ClipboardItem;
    use gpui_kit::component::input::{Paste, Position};

    let mut rig = common::rig_with(cx, &[("Box.kt", b"class Box {\n    \n}\n")]);
    let file = rig.project().join("Box.kt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the Kotlin editor", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let overlay = ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let java = "public int twice(int x) { return x * 2; }";
    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_cursor_position(Position::new(1, 4), window, cx);
            s.focus(window, cx);
        });
        cx.write_to_clipboard(ClipboardItem::new_string(java.into()));
    });
    rig.cx.run_until_parked();
    rig.cx.dispatch_action(Paste);
    rig.until("the conversion offer", |cx| overlay.read_with(cx, |o, _| o.title() == Some("Convert Code from Java")));
    assert!(view.read_with(&rig.cx, |v, cx| v.text(cx).contains(java)));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Convert", window, cx)));
    let kotlin = view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert_eq!(kotlin, "class Box {\n    fun twice(x: Int): Int {\n        return x * 2\n    }\n}\n");
}

/// gopls only reorders and removes parameters: the card offers nothing else, and works from the keyboard.
#[gpui_kit::test]
fn go_parameters_move_and_go_but_are_not_typed(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let row = |name: &str, ty: &str, index| SignatureParameter {
        type_name: ty.into(),
        name: name.into(),
        default_value: String::new(),
        original_index: index,
    };
    let info = MethodSignature {
        method_identifier: "go".into(),
        modifier: String::new(),
        return_type: "(string, error)".into(),
        method_name: "Load".into(),
        parameters: vec![row("path", "string", 0), row("mode", "string", 1), row("limit", "int", 2)],
        exceptions: Vec::new(),
    };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(info, 0, window, cx));
            cx.notify();
        })
    });
    let preview = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().preview(cx));
    assert_eq!(preview(&rig), "func Load(path string, mode string, limit int) (string, error)");
    click(&mut rig, "sig-remove-1");
    click(&mut rig, "sig-up-1");
    assert_eq!(preview(&rig), "func Load(limit int, path string) (string, error)");
    assert!(rig.cx.debug_bounds("sig-add").is_none(), "gopls adds no parameters");
    let sent = view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().signature(cx).unwrap());
    assert_eq!(sent.parameters.iter().map(|p| p.original_index).collect::<Vec<_>>(), [2, 0]);
    rig.cx.simulate_keystrokes("escape");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()));
}

fn python_info() -> MethodSignature {
    let row = |name: &str, default: &str, annotation: &str, index| SignatureParameter {
        type_name: annotation.into(),
        name: name.into(),
        default_value: default.into(),
        original_index: index,
    };
    MethodSignature {
        method_identifier: "python".into(),
        modifier: String::new(),
        return_type: "None".into(),
        method_name: "m".into(),
        parameters: vec![
            row("self", "", "", 0),
            row("a", "", "", 1),
            row("/", "", "", 2),
            row("*", "", "", 3),
            row("key", "3", "int", 4),
        ],
        exceptions: Vec::new(),
    }
}

#[gpui_kit::test]
fn the_python_card_has_name_and_default_rows_and_a_preview_button(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(python_info(), 0, window, cx));
            cx.notify();
        })
    });
    let preview = |rig: &mut Rig| view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().preview(cx));
    assert_eq!(preview(&mut rig), "def m(self, a, /, *, key: int = 3) -> None:");
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("sig-delegate").is_none(), "Python has no delegate");
    assert!(rig.cx.debug_bounds("sig-ok").is_some() && rig.cx.debug_bounds("py-apply").is_none());
    click(&mut rig, "sig-up-4");
    assert_eq!(preview(&mut rig), "def m(self, a, /, key: int = 3, *) -> None:");
    let sent = view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().signature(cx).unwrap());
    let names: Vec<_> = sent.parameters.iter().map(|p| (p.name.as_str(), p.original_index)).collect();
    assert_eq!(names, [("self", 0), ("a", 1), ("/", 2), ("key", 4), ("*", 3)], "markers are rows");
    click(&mut rig, "sig-add");
    click(&mut rig, "sig-ok");
    let e = error(&mut rig, &view, |v| v.sig.as_ref().and_then(|c| c.error.clone()));
    assert_eq!(e.as_deref(), Some("Parameter name is not specified"), "the new row is empty");
}

#[gpui_kit::test]
fn the_python_rows_reorder_from_the_keyboard_and_the_preview_shows_the_new_order(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let value = 2;\n")]);
    let a = rig.project().join("a.fk");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.sig = Some(SignatureCard::new(python_info(), 0, window, cx));
            cx.notify();
        })
    });
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let up_focused = |rig: &mut Rig, row: usize| {
        let handle = view.read_with(&rig.cx, |v, _| v.sig.as_ref().unwrap().params[row].up.clone());
        rig.cx.update(|window, _| handle.is_focused(window))
    };
    for _ in 0..40 {
        if up_focused(&mut rig, 4) {
            break;
        }
        rig.cx.simulate_keystrokes("tab");
    }
    assert!(up_focused(&mut rig, 4), "Tab reaches the Move Up arrow of the last row");
    let keystroke = Keystroke::parse("enter").unwrap();
    rig.cx.simulate_event(KeyDownEvent { keystroke: keystroke.clone(), is_held: false, prefer_character_input: false });
    rig.cx.simulate_event(KeyUpEvent { keystroke });
    let declaration = |rig: &mut Rig| view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().preview(cx));
    assert_eq!(declaration(&mut rig), "def m(self, a, /, key: int = 3, *) -> None:");
    assert!(up_focused(&mut rig, 3), "the focus follows the parameter");

    show_preview(&mut rig, &view, rename_edit(&[(a.as_path(), "total")]), &[]);
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("sig-up-3").is_none(), "no reordering while the preview step is shown");
    assert!(rig.cx.debug_bounds("py-file-0").is_some());
    let sent = view.read_with(&rig.cx, |v, cx| v.sig.as_ref().unwrap().signature(cx).unwrap());
    assert_eq!(sent.parameters.iter().map(|p| p.original_index).collect::<Vec<_>>(), [0, 1, 2, 4, 3]);
}

fn warning(message: &str) -> RefactoringProblem {
    RefactoringProblem { severity: ProblemSeverity::Warning, message: message.into() }
}

fn rename_edit(files: &[(&std::path::Path, &str)]) -> WorkspaceEdit {
    WorkspaceEdit {
        files: files
            .iter()
            .map(|(path, text)| FileEdit::Edit {
                path: IpcPath(path.to_path_buf()),
                edits: vec![TextEdit {
                    range: Range { start: Pos::new(0, 4), end: Pos::new(0, 9) },
                    new_text: (*text).into(),
                }],
                version: None,
            })
            .collect(),
        ..Default::default()
    }
}

/// Fills the preview of the Python card from an edit prepared by the host, as its answer to Preview would.
fn show_preview(rig: &mut Rig, view: &Entity<DocView>, edit: WorkspaceEdit, notes: &[&str]) {
    let (host, window) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    let mut edit = edit;
    host.project(&window).unwrap().documents.prepare_workspace_edit(&mut edit).unwrap();
    let answer =
        ServerRefactored { problems: notes.iter().map(|n| warning(n)).collect(), edit: Some(edit), confirmation: None };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            if v.sig.is_none() {
                v.sig = Some(SignatureCard::new(python_info(), 0, window, cx));
            }
            v.sig.as_mut().unwrap().busy = true;
            v.signature_answer(Ok(answer), window, cx);
        })
    });
    let v = view.clone();
    rig.until("the preview", move |cx| v.read_with(cx, |v, _| v.sig.as_ref().is_some_and(|c| c.preview.is_some())));
}

#[gpui_kit::test]
fn the_python_preview_lists_changes_and_what_is_left_and_cancel_writes_nothing(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let value = 2;\n")]);
    let (a, b) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();

    let edit = rename_edit(&[(a.as_path(), "total"), (b.as_path(), "total")]);
    show_preview(&mut rig, &view, edit, &["use.py:8: thing.run(3, 4)"]);
    let shown = view.read_with(&rig.cx, |v, _| {
        let p = v.sig.as_ref().unwrap().preview.as_ref().unwrap();
        let files: Vec<_> = p
            .files
            .iter()
            .map(|f| (f.path.clone(), f.lines.iter().map(|l| (l.old.clone(), l.new.clone())).collect::<Vec<_>>()))
            .collect();
        (files, p.notes.clone(), v.sig.as_ref().unwrap().busy)
    });
    assert_eq!(
        shown,
        (
            vec![
                ("a.fk".to_owned(), vec![("let value = 1;".to_owned(), "let total = 1;".to_owned())]),
                ("b.fk".to_owned(), vec![("let value = 2;".to_owned(), "let total = 2;".to_owned())]),
            ],
            vec!["use.py:8: thing.run(3, 4)".to_owned()],
            false
        )
    );
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    for selector in ["py-preview", "py-file-0", "py-file-1", "py-notes", "py-apply", "py-back"] {
        assert!(rig.cx.debug_bounds(selector).is_some(), "{selector} is drawn");
    }
    click(&mut rig, "py-back");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.as_ref().is_some_and(|c| c.preview.is_none())), "back is the form");
    show_preview(&mut rig, &view, rename_edit(&[(a.as_path(), "total"), (b.as_path(), "total")]), &[]);
    click(&mut rig, "sig-cancel");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()));
    assert_eq!(std::fs::read_to_string(&a).unwrap(), "let value = 1;\n");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "let value = 2;\n");
}

#[gpui_kit::test]
fn a_python_preview_of_a_changed_file_is_refused_then_apply_and_one_undo_restore_both_files(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let value = 2;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (a, b) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let edit = || rename_edit(&[(a.as_path(), "total"), (b.as_path(), "total")]);

    show_preview(&mut rig, &view, edit(), &[]);
    std::fs::write(&b, "let value = 3;\n").unwrap();
    click(&mut rig, "py-apply");
    let refused = error(&mut rig, &view, |v| v.sig.as_ref().and_then(|c| c.error.clone()));
    assert!(refused.is_some(), "the host refuses an edit computed from an older file");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.as_ref().unwrap().preview.is_none()), "back to the form");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "let value = 1;\n");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "let value = 3;\n");

    show_preview(&mut rig, &view, edit(), &[]);
    click(&mut rig, "py-apply");
    let v = view.clone();
    rig.until("the rename", move |cx| v.read_with(cx, |v, cx| v.text(cx)) == "let total = 1;\n");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()), "the card closes");
    let written = b.clone();
    rig.until("the closed file written", move |_| {
        std::fs::read_to_string(&written).is_ok_and(|t| t == "let total = 3;\n")
    });

    let announced = view.clone();
    rig.until("the host to announce it", move |cx| announced.read_with(cx, |v, _| v.refactoring()));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.simulate_keystrokes(common::UNDO);
    let v = view.clone();
    rig.until("the undo", move |cx| v.read_with(cx, |v, cx| v.text(cx)) == "let value = 1;\n");
    let closed = b.clone();
    rig.until("the closed file restored too", move |_| {
        std::fs::read_to_string(&closed).is_ok_and(|t| t == "let value = 3;\n")
    });
}

#[gpui_kit::test]
fn enter_applies_the_python_preview_and_escape_closes_it_and_a_late_answer_is_ignored(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let value = 2;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (a, b) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let edit = || rename_edit(&[(a.as_path(), "total"), (b.as_path(), "total")]);
    let focused = |rig: &mut Rig| {
        rig.cx.update(|window, cx| view.read(cx).sig.as_ref().is_some_and(|c| c.focus.is_focused(window)))
    };

    show_preview(&mut rig, &view, edit(), &[]);
    rig.cx.run_until_parked();
    assert!(focused(&mut rig), "the preview has the keyboard");
    rig.cx.simulate_keystrokes("escape");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()), "escape closes it");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "let value = 2;\n");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.text(cx)), "let value = 1;\n");

    // An answer that arrives after Cancel opens nothing.
    let late = ServerRefactored { problems: Vec::new(), edit: Some(edit()), confirmation: None };
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.signature_answer(Ok(late), window, cx)));
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()));

    show_preview(&mut rig, &view, edit(), &[]);
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    let v = view.clone();
    rig.until("the rename", move |cx| v.read_with(cx, |v, cx| v.text(cx)) == "let total = 1;\n");
    let written = b.clone();
    rig.until("the closed file written", move |_| {
        std::fs::read_to_string(&written).is_ok_and(|t| t == "let total = 2;\n")
    });
}

#[gpui_kit::test]
fn after_back_and_after_a_refused_edit_enter_stays_out_of_the_source_file(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let value = 2;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (a, b) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let edit = || rename_edit(&[(a.as_path(), "total"), (b.as_path(), "total")]);
    let source = |rig: &Rig| view.read_with(&rig.cx, |v, cx| v.text(cx));

    show_preview(&mut rig, &view, edit(), &[]);
    click(&mut rig, "py-back");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(source(&rig), "let value = 1;\n", "enter did not reach the source");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.as_ref().is_some_and(|c| c.preview.is_none())));

    show_preview(&mut rig, &view, edit(), &[]);
    std::fs::write(&b, "let value = 3;\n").unwrap();
    click(&mut rig, "py-apply");
    let refused = error(&mut rig, &view, |v| v.sig.as_ref().and_then(|c| c.error.clone()));
    assert!(refused.is_some());
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(source(&rig), "let value = 1;\n", "enter did not reach the source");
}

#[gpui_kit::test]
fn enter_on_a_focused_preview_button_does_not_apply_the_edit(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let value = 2;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (a, b) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();

    show_preview(&mut rig, &view, rename_edit(&[(a.as_path(), "total"), (b.as_path(), "total")]), &[]);
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("tab");
    let own = rig.cx.update(|window, cx| view.read(cx).sig.as_ref().is_some_and(|c| c.focus.is_focused(window)));
    assert!(!own, "tab moved the focus to a button");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    let (busy, preview) = view.read_with(&rig.cx, |v, _| {
        let card = v.sig.as_ref().unwrap();
        (card.busy, card.preview.is_some())
    });
    assert!(!busy && preview, "enter on a button did not start the apply");
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "let value = 2;\n");
}

#[gpui_kit::test]
fn a_failed_apply_gives_the_card_back_to_the_user(cx: &mut TestAppContext) {
    let (mut rig, _) = rig_fake(cx, &[("a.fk", b"let value = 1;\n"), ("b.fk", b"let value = 2;\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (a, b) = (rig.project().join("a.fk"), rig.project().join("b.fk"));
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(a.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();

    show_preview(&mut rig, &view, rename_edit(&[(a.as_path(), "total"), (b.as_path(), "total")]), &[]);
    let (backend, root) = (rig.ws.read_with(&rig.cx, |w, _| w.backend().clone()), rig.project());
    let revoked = rig.cx.update(|_, cx| {
        backend.call(cx, move |host, _| async move {
            ide_host::ops::project::project_trust_set(&host, root, false, false).await
        })
    });
    rig.cx.update(|_, cx| cx.spawn(async move |_| drop(revoked.await)).detach());
    let (host, window) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().host.clone(), w.backend().window.clone()));
    rig.until("trust revoked", move |_| host.project(&window).is_ok_and(|p| !p.is_trusted()));
    click(&mut rig, "py-apply");
    let v = view.clone();
    rig.until("the card to be free", move |cx| v.read_with(cx, |v, _| v.sig.as_ref().is_some_and(|c| !c.busy)));
    assert_eq!(std::fs::read_to_string(&b).unwrap(), "let value = 2;\n");
    rig.cx.simulate_keystrokes("escape");
    assert!(view.read_with(&rig.cx, |v, _| v.sig.is_none()), "escape closes the card");
}

/// Waits for the notification `text`; one about a missing language server may come before or after it.
fn told(rig: &mut Rig, text: &str) {
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let executor = rig.cx.executor();
    rig.until(text, |cx| {
        executor.advance_clock(std::time::Duration::from_millis(50));
        overlay.read_with(cx, |o, _| o.log().iter().any(|n| n.text == text))
    });
}

/// What the host answers is told in its own words, without the kind of the error.
#[gpui_kit::test]
fn a_refused_refactoring_tells_only_the_reason(cx: &mut TestAppContext) {
    let (mut rig, view) = view_of(cx, "a.kt", b"val size = 1\n");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(0..3, cx)));
    rig.cx.dispatch_action(ide_gpui::lsp::RefactorParameter);
    told(&mut rig, "Select an expression inside a function");
}

#[gpui_kit::test]
fn a_refactoring_the_server_does_not_offer_says_so(cx: &mut TestAppContext) {
    let (mut rig, view) = view(cx);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.dispatch_action(ide_gpui::lsp::RefactorTypeAlias);
    told(&mut rig, "Cannot perform refactoring. The language server does not offer it here");
}

/// With gopls the card opens; without it the message is about gopls, not that nothing is offered.
#[gpui_kit::test]
fn change_signature_asks_for_the_go_function(cx: &mut TestAppContext) {
    let (mut rig, view) = view_of(cx, "a.go", b"package a\n\nfunc Load(path string, limit int) {}\n");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.update(|window, cx| state.update(cx, |s, cx| s.focus(window, cx)));
    rig.cx.update(|_, cx| state.update(cx, |s, cx| s.set_selected_range(17..17, cx)));
    rig.cx.dispatch_action(ide_gpui::lsp::RefactorSignature);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let executor = rig.cx.executor();
    let says = |cx: &gpui_kit::VisualTestContext, what: &str| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|n| n.text.contains(what)))
    };
    let not_offered = "The language server does not offer it here";
    rig.until("the card or its error", |cx| {
        executor.advance_clock(std::time::Duration::from_millis(50));
        view.read_with(cx, |v, _| v.sig.is_some()) || says(cx, "requires gopls 0.17") || says(cx, not_offered)
    });
    assert!(!says(&rig.cx, not_offered));
}
