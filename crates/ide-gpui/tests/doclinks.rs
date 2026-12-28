//! Go to Declaration without a language server: addresses and paths written in the text, then the syntax tree and the
//! project index.

mod common;

use common::{Rig, rig_with};
use gpui_kit::TestAppContext;
use ide_gpui::editor::DocView;

const NOTES: &str = "\
See [setup](docs/guide.md#build_flags), [same](#план), [top](docs/guide.md),
[page](site/index.html#main) or [line](docs/guide.md#L3).
Also https://example.com/Foo_(bar) and docs in [docs](docs/api/).

[old](docs/missing.md)

## План
";
const GUIDE: &str = "# Guide\n\n## Build flags\n\ntext\n\n## build_flags\n";
const PAGE: &str = "<meta name=\"main\">\n<body>\n<div id=\"main\"></div>\n</body>\n";

fn open_at(rig: &mut Rig, name: &str, before: &str) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let view = arrived(rig, name, None);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = view.read_with(&rig.cx, |v, cx| v.text(cx)).find(before).unwrap() + before.len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.focus(window, cx);
        s.set_selected_range(at..at, cx)
    });
}

/// The editor of `name` once it is in front, with the caret in `line`.
fn arrived(rig: &mut Rig, name: &str, line: Option<u32>) -> gpui_kit::Entity<DocView> {
    let (file, ws) = (rig.project().join(name), rig.ws.clone());
    rig.until_clocked(&format!("{name} at {line:?}"), |cx| {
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
fn a_link_opens_at_the_place_its_fragment_names(cx: &mut TestAppContext) {
    let files: [(&str, &[u8]); 4] = [
        ("notes.md", NOTES.as_bytes()),
        ("docs/guide.md", GUIDE.as_bytes()),
        ("docs/api/a.md", b"a\n"),
        ("site/index.html", PAGE.as_bytes()),
    ];
    let mut rig = rig_with(cx, &files);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    for (before, name, line) in [
        ("[setup](docs/gui", "docs/guide.md", 6),
        ("[line](docs/gui", "docs/guide.md", 2),
        // Without a fragment the caret of the open editor stays.
        ("[top](docs/gui", "docs/guide.md", 2),
        ("[page](site/ind", "site/index.html", 2),
        ("[same](#пл", "notes.md", 6),
    ] {
        open_at(&mut rig, "notes.md", before);
        rig.cx.simulate_keystrokes("cmd-b");
        arrived(&mut rig, name, Some(line));
    }
}

#[gpui_kit::test]
fn a_web_address_opens_in_the_browser_from_the_keyboard_and_with_a_click(cx: &mut TestAppContext) {
    let text = "Also https://example.com/Foo_(bar),\nhttps://example.com/b here\n";
    let mut rig = rig_with(cx, &[("a.txt", text.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open_at(&mut rig, "a.txt", "https://exa");
    rig.cx.simulate_keystrokes("cmd-b");
    rig.until_clocked("the browser", |cx| cx.opened_url().is_some());
    assert_eq!(rig.cx.opened_url().as_deref(), Some("https://example.com/Foo_(bar)"));

    // On the slash between two words.
    let view = arrived(&mut rig, "a.txt", None);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let slash = text.find("/b here").unwrap();
    rig.cx.run_until_parked();
    let at = state.read_with(&rig.cx, |s, _| s.range_to_bounds(&(slash..slash + 1))).unwrap().center();
    let secondary = rig.cx.update(|_, cx| gpui_kit::Modifiers::secondary_key(cx));
    rig.cx.simulate_click(at, secondary);
    rig.until_clocked("the second page", |cx| cx.opened_url().as_deref() == Some("https://example.com/b"));
}

/// A Kotlin import that renames a class leads to that class, from its use and from the import; a local variable to where
/// it is declared.
#[gpui_kit::test]
fn a_name_leads_to_what_the_file_imports_under_it(cx: &mut TestAppContext) {
    let demo = "package com.example\n\nimport com.example.a.User\nimport com.example.b.User as Person\n\nfun f(person: Person, user: User) {\n    println(person)\n}\n";
    let files: [(&str, &[u8]); 3] = [
        ("src/Demo.kt", demo.as_bytes()),
        ("src/a/User.kt", b"package com.example.a\n\nclass User\n"),
        ("src/b/User.kt", b"package com.example.b\n\n// The other one.\nclass User\n"),
    ];
    let mut rig = rig_with(cx, &files);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let (ws, window) = (rig.ws.clone(), rig.ws.read_with(&rig.cx, |w, _| w.backend().window.clone()));
    rig.until_clocked("the index", |cx| {
        let host = ws.read_with(cx, |w, _| w.backend().host.clone());
        host.project(&window).is_ok_and(|p| p.index.symbols_named("User", None, 9).len() == 2)
    });
    for (before, name, line) in [
        ("fun f(person: Per", "src/b/User.kt", 3),
        ("user: Us", "src/a/User.kt", 2),
        ("as Per", "src/b/User.kt", 3),
        ("example.b.Us", "src/b/User.kt", 3),
        ("println(per", "src/Demo.kt", 5),
    ] {
        open_at(&mut rig, "src/Demo.kt", before);
        rig.cx.simulate_keystrokes("cmd-b");
        arrived(&mut rig, name, Some(line));
    }
    let said = rig
        .ws
        .read_with(&rig.cx, |w, cx| w.overlay().read(cx).log().iter().map(|e| e.text.clone()).collect::<Vec<_>>());
    assert!(said.iter().any(|s| s == "Based on syntax (language server not ready)"), "{said:?}");
}
