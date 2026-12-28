//! Smart keys and the context actions that only read the text, in a real window.

mod common;

use common::*;
use gpui_kit::component::input::{EditorState, Paste};
use gpui_kit::{ClipboardItem, Entity, TestAppContext, VisualTestContext};

/// A window with `name` open: `|` is the caret.
struct Open {
    rig: Rig,
    state: Entity<EditorState>,
}

impl Open {
    fn new(cx: &mut TestAppContext, name: &str, marked: &str) -> Self {
        let caret = marked.find('|').expect("a caret");
        let text = marked.replacen('|', "", 1);
        let mut rig = rig_with(cx, &[(name, text.as_bytes())]);
        rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
        rig.trust();
        let file = dunce::canonicalize(rig.project()).unwrap().join(name);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
        let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.set_selected_range(caret..caret, cx);
            s.focus(window, cx);
        });
        rig.cx.run_until_parked();
        Self { rig, state }
    }

    /// The text with `|` at the caret.
    fn marked(&mut self) -> String {
        self.rig.cx.run_until_parked();
        self.state.read_with(&self.rig.cx, |s, _| {
            let mut text = s.text().to_string();
            text.insert(s.cursor(), '|');
            text
        })
    }

    fn set(&mut self, marked: &str) {
        let caret = marked.find('|').expect("a caret");
        let text = marked.replacen('|', "", 1);
        self.state.update_in(&mut self.rig.cx, |s, window, cx| {
            let all = 0..s.text().len();
            s.edit_atomic(&[(all, text)], &[(caret..caret, false)], window, cx);
        });
        self.rig.cx.run_until_parked();
    }

    fn typed(&mut self, text: &str) -> String {
        self.rig.cx.simulate_input(text);
        self.marked()
    }

    fn keys(&mut self, keys: &str) -> String {
        self.rig.cx.simulate_keystrokes(keys);
        self.marked()
    }

    fn act_on(&mut self, action: impl gpui_kit::Action) -> String {
        self.rig.cx.dispatch_action(action);
        self.marked()
    }

    fn setting(&mut self, key: &str, value: serde_json::Value) {
        let backend = self.rig.ws.read_with(&self.rig.cx, |w, _| w.backend().clone());
        let global = ide_workspace::SettingsScope::Global;
        ide_host::ops::project::settings_set(&backend.host, &backend.window, global, key.into(), value.to_string())
            .unwrap();
        self.rig.cx.run_until_parked();
    }

    /// The selected text and where it starts.
    fn selected(&mut self) -> (usize, String) {
        self.rig.cx.run_until_parked();
        self.state.read_with(&self.rig.cx, |s, _| {
            let range = s.selected_range();
            (range.start, s.text().to_string()[range].to_owned())
        })
    }

    /// Alt+Enter, then the action `title`.
    fn act(&mut self, title: &str) -> String {
        self.rig.cx.simulate_keystrokes("alt-enter");
        let titles = |s: &EditorState| -> Vec<String> {
            s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect()
        };
        let state = self.state.clone();
        self.rig.until_clocked(title, |cx| state.read_with(cx, |s, _| titles(s).iter().any(|t| t == title)));
        let at = self.state.read_with(&self.rig.cx, |s, _| titles(s).iter().position(|t| t == title)).unwrap();
        for _ in 0..at {
            self.rig.cx.simulate_keystrokes("down");
        }
        self.keys("enter")
    }
}

#[gpui_kit::test]
fn actions_on_tags(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.xml", "<a>\n    <b c=\"1\">on|e two</b>\n</a>\n");
    assert_eq!(open.act("Convert text to CDATA"), "<a>\n    <b c=\"1\"><![CDATA[on|e two]]></b>\n</a>\n");
    open.set("<a><b>|</b></a>");
    assert_eq!(open.act("Collapse empty tag").replace('|', ""), "<a><b/></a>");
    assert_eq!(open.act("Expand tag").replace('|', ""), "<a><b></b></a>");
    open.set("<a><b>one| two</b></a>");
    assert_eq!(open.act("Split current tag").replace('|', ""), "<a><b>one</b><b> two</b></a>");
}

#[gpui_kit::test]
fn an_empty_component_collapses(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.tsx", "const a = <Foo b={1}>|</Foo>;\n");
    assert_eq!(open.act("Collapse empty tag").replace('|', ""), "const a = <Foo b={1} />;\n");
}

#[gpui_kit::test]
fn markdown_tables(cx: &mut TestAppContext) {
    const TABLE: &str = "| a | b |\n| --- | --- |\n| 1 | 2 |\n";
    let mut open = Open::new(cx, "a.md", "|");
    let place = |open: &mut Open, at: usize| {
        open.state.update_in(&mut open.rig.cx, |s, window, cx| {
            let all = 0..s.text().len();
            s.edit_atomic(&[(all, TABLE.to_owned())], &[(at..at, false)], window, cx);
        });
        open.rig.cx.run_until_parked();
    };
    let now = |open: &mut Open| {
        open.rig.cx.run_until_parked();
        open.state.read_with(&open.rig.cx, |s, _| (s.text().to_string(), s.selected_range().start))
    };
    place(&mut open, 3);
    open.keys("tab");
    assert_eq!(now(&mut open), (TABLE.to_owned(), 6), "Tab moves into the next cell");
    open.keys("shift-tab");
    assert_eq!(now(&mut open), (TABLE.to_owned(), 3), "the end of the cell before");
    open.act_on(ide_gpui::actions::StartNewLine);
    assert_eq!(now(&mut open).0.lines().count(), 4, "Start New Line adds a row");
    place(&mut open, 3);
    open.act("Remove column");
    assert_eq!(now(&mut open).0.replace(['|', ' ', '-'], ""), "b\n\n2\n");
}

#[gpui_kit::test]
fn copies_a_property(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.properties", "list = one,\\\n    t|wo\\u0021\n");
    let before = open.marked();
    assert_eq!(open.act("Copy property value to the clipboard"), before);
    let copied = open.rig.cx.read_from_clipboard().and_then(|c| c.text());
    assert_eq!(copied.as_deref(), Some("one,two!"));
}

#[gpui_kit::test]
fn smart_keys_in_yaml(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.yaml", "a:\n  - b: 1\n  - c: 2|\n");
    assert_eq!(open.act_on(ide_gpui::actions::MoveStatementUp), "a:\n  - c: 2|\n  - b: 1\n");
    open.set("a: 1\n|\n");
    open.rig.cx.write_to_clipboard(ClipboardItem::new_string("spring.mvc.path".into()));
    let pasted = open.act_on(Paste);
    assert_eq!(pasted.replace('|', ""), "a: 1\nspring:\n  mvc:\n    path:\n");
}

#[gpui_kit::test]
fn smart_keys_in_json(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.json", "{\n  name|\n}\n");
    assert_eq!(open.typed(":"), "{\n  \"name\":|\n}\n");
    open.set("{\n  \"a\": 1|\n  \"b\": 2\n}\n");
    assert_eq!(open.keys("enter"), "{\n  \"a\": 1,\n  |\n  \"b\": 2\n}\n");
}

#[gpui_kit::test]
fn smart_keys_in_python(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.py", "class A:\n    def f|\n");
    assert_eq!(open.typed("("), "class A:\n    def f(self|)\n");
    open.keys("escape");
    open.set("class A:\n    def f|\n");
    assert_eq!(open.typed("(x"), "class A:\n    def f(x|)\n", "a name typed right after replaces it");
    open.set("x = first + |second\n");
    assert_eq!(open.keys("enter"), "x = (first +\n     |second)\n");
}

#[gpui_kit::test]
fn a_string_becomes_a_template(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.ts", "const a = \"b $| c\";\n");
    assert_eq!(open.typed("{"), "const a = `b ${|} c`;\n");
}

#[gpui_kit::test]
fn quotes_after_an_attributes_equals_sign(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.html", "<p>\n<a href|></a>\n</p>\n");
    assert_eq!(open.typed("="), "<p>\n<a href=\"|\"></a>\n</p>\n");
    assert_eq!(open.typed("\""), "<p>\n<a href=\"|\"></a>\n</p>\n", "the opening quote typed out of habit");
    open.set("<p>\n<a href|></a>\n</p>\n");
    assert_eq!(open.typed("='"), "<p>\n<a href='|'></a>\n</p>\n");
    assert_eq!(open.typed("x'"), "<p>\n<a href='x'|></a>\n</p>\n");
}

#[gpui_kit::test]
fn a_javadoc_tag_is_closed(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "A.java", "/**\n * <code|\n */\nclass A {}\n");
    assert_eq!(open.typed(">"), "/**\n * <code>|</code>\n */\nclass A {}\n");
}

#[gpui_kit::test]
fn a_ruby_statement_stays_in_its_branch(cx: &mut TestAppContext) {
    let text = "begin\n  a\n  b|\nrescue E\n  c\nend\n";
    let mut open = Open::new(cx, "a.rb", text);
    assert_eq!(open.act_on(ide_gpui::actions::MoveStatementDown), text);
    assert_eq!(open.act_on(ide_gpui::actions::MoveStatementUp), "begin\n  b|\n  a\nrescue E\n  c\nend\n");
}

#[gpui_kit::test]
fn find_usages_in_file_selects_the_usages(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.txt", "one two\nt|wo twos\ntwo\n");
    open.keys("ctrl-f7");
    let state = open.state.clone();
    open.rig.until("the usage at the caret", |cx| state.read_with(cx, |s, _| s.selected_range() == (8..11)));
    open.act_on(ide_gpui::actions::FindNext);
    assert_eq!(open.selected(), (17, "two".into()), "not the word `twos`");
    open.act_on(ide_gpui::actions::FindNext);
    assert_eq!(open.selected(), (4, "two".into()), "around the end");
    open.act_on(ide_gpui::actions::FindPrevious);
    assert_eq!(open.selected(), (17, "two".into()));
}

#[gpui_kit::test]
fn end_on_a_blank_line_and_word_moves_follow_their_settings(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.java", "class A {\n    void f() {\n|\n    }\n}\n");
    assert_eq!(open.keys("end"), "class A {\n    void f() {\n|\n    }\n}\n", "off by default");
    open.setting("editor.smartKeys.endOnBlankLine", true.into());
    assert_eq!(open.keys("end"), "class A {\n    void f() {\n        |\n    }\n}\n");
    open.set("one|  two three\n");
    open.setting("editor.general.wordMoveStops", "neighbor".into());
    assert_eq!(open.act_on(gpui_kit::component::input::MoveToNextWord), "one  |two three\n");
    open.setting("editor.general.wordMoveStops", "end".into());
    assert_eq!(open.act_on(gpui_kit::component::input::MoveToNextWord), "one  two| three\n");
}

#[gpui_kit::test]
fn humps_are_words_when_the_setting_or_the_action_says_so(cx: &mut TestAppContext) {
    use gpui_kit::base::input::{DeleteToNextWordEnd, DeleteToPreviousWordStart};
    use gpui_kit::component::input::MoveToNextWord;
    use ide_gpui::actions::{
        CycleCase, DeleteToWordEndInDifferentHumpsMode, NextWordInDifferentHumpsMode,
        PreviousWordInDifferentHumpsModeWithSelection,
    };
    let mut open = Open::new(cx, "a.txt", "|fooBar baz\n");
    assert_eq!(open.act_on(NextWordInDifferentHumpsMode), "foo|Bar baz\n");
    assert_eq!(open.act_on(MoveToNextWord), "fooBar| baz\n", "whole words by default");
    open.act_on(PreviousWordInDifferentHumpsModeWithSelection);
    assert_eq!(open.selected(), (3, "Bar".into()));
    open.set("|fooBar baz\n");
    assert_eq!(open.act_on(DeleteToNextWordEnd), "| baz\n");
    open.setting("editor.smartKeys.camelHumps", true.into());
    open.set("|fooBar baz\n");
    assert_eq!(open.act_on(MoveToNextWord), "foo|Bar baz\n");
    assert_eq!(open.act_on(DeleteToNextWordEnd), "foo| baz\n");
    open.set("fooBar| baz\n");
    assert_eq!(open.act_on(DeleteToPreviousWordStart), "foo| baz\n");
    open.set("|fooBar baz\n");
    assert_eq!(open.act_on(NextWordInDifferentHumpsMode), "fooBar| baz\n");
    open.set("|fooBar baz\n");
    assert_eq!(open.act_on(DeleteToWordEndInDifferentHumpsMode), "| baz\n");
    open.set("foo|Bar baz\n");
    open.keys("alt-shift-u");
    assert_eq!(open.selected(), (0, "FooBar".into()));
    open.setting("editor.smartKeys.cycleCase.snake", false.into());
    open.act_on(CycleCase);
    assert_eq!(open.selected(), (0, "FOO_BAR".into()));
}

#[gpui_kit::test]
fn markdown_styles_go_on_and_off(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.md", "one tw|o\n");
    let state = open.state.clone();
    let select = |open: &mut Open, range: std::ops::Range<usize>| {
        state.update(&mut open.rig.cx, |s, cx| s.set_selected_range(range, cx));
    };
    select(&mut open, 4..7);
    assert_eq!(open.keys("ctrl-b").replace('|', ""), "one **two**\n");
    assert_eq!(open.selected().1, "two");
    assert_eq!(open.keys("ctrl-b").replace('|', ""), "one two\n");
    assert_eq!(open.keys("ctrl-i").replace('|', ""), "one *two*\n");
}

#[gpui_kit::test]
fn a_split_java_documentation_line_stays_documentation(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "A.java", "/// one| two\nclass A {}\n");
    assert_eq!(open.keys("enter"), "/// one\n/// |two\nclass A {}\n");
}

#[gpui_kit::test]
fn enter_starts_java_documentation_with_the_tags_of_the_declaration(cx: &mut TestAppContext) {
    let method = "    int total(int price, int tax);\n}\n";
    let mut open = Open::new(cx, "Prices.java", &format!("interface Prices {{\n    ///|\n{method}"));
    open.keys("enter");
    open.typed("Adds the tax.");
    assert_eq!(
        open.keys("enter"),
        format!(
            "interface Prices {{\n    /// Adds the tax.\n    /// |\n    /// @param price\n    /// @param tax\n    /// \
             @return\n{method}"
        )
    );
    open.set(&format!("interface Prices {{\n    /**|\n{method}"));
    assert_eq!(
        open.keys("enter"),
        format!(
            "interface Prices {{\n    /**\n     * |\n     * @param price\n     * @param tax\n     * @return\n     \
             */\n{method}"
        )
    );
    open.typed("Adds.");
    assert!(open.keys("enter").contains("     * Adds.\n     * |\n     * @param price"));
    open.setting("editor.smartKeys.insertDocStub", false.into());
    open.set(&format!("interface Prices {{\n    ///|\n{method}"));
    assert_eq!(open.keys("enter"), format!("interface Prices {{\n    ///\n    /// |\n{method}"));
}

#[gpui_kit::test]
fn a_string_leads_to_the_property_of_its_name(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.ts", "const a = { first: 1, second: 2 };\nconst k = ['sec|ond'];\n");
    let state = open.state.clone();
    open.rig.until("the property", |cx| {
        cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
        std::thread::sleep(std::time::Duration::from_millis(100));
        state.read_with(cx, |s, _| s.cursor() == 22)
    });
}

#[gpui_kit::test]
fn a_needed_job_that_does_not_exist_is_reported(cx: &mut TestAppContext) {
    let name = ".github/workflows/ci.yml";
    let mut open = Open::new(cx, name, "on: push\njobs:\n  a:\n    needs: b|\n    runs-on: x\n");
    let ws = open.rig.ws.clone();
    let reported = move |cx: &mut VisualTestContext| -> Vec<String> {
        ws.read_with(cx, |w, cx| {
            let file = w.active_editor(cx).unwrap().read(cx).path.clone();
            w.intel().read(cx).diagnostics_for(&file).iter().map(|d| d.message.clone()).collect()
        })
    };
    let r = reported.clone();
    open.rig.until("the missing job", move |cx| r(cx) == ["The workflow has no job 'b'"]);
    open.set("on: push\njobs:\n  a:\n    needs: a|\n    runs-on: x\n");
    open.rig.until_clocked("the cycle", move |cx| reported(cx) == ["Cyclic job dependency: a → a"]);
}

#[gpui_kit::test]
fn the_caret_keeps_the_vertical_scroll_offset(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.txt", &format!("|{}", "line\n".repeat(300)));
    let state = open.state.clone();
    let top = |open: &mut Open| {
        open.rig.cx.run_until_parked();
        state.read_with(&open.rig.cx, |s, _| s.range_to_bounds(&(s.cursor()..s.cursor())).unwrap().top())
    };
    let down = ["down"; 100].join(" ");
    open.keys(&down);
    let near_the_end = top(&mut open);
    open.setting("editor.general.verticalScrollOffset", 10.into());
    open.keys("down down");
    let kept = top(&mut open);
    assert!(near_the_end - kept > gpui_kit::px(80.), "{near_the_end:?} {kept:?}");
}

#[gpui_kit::test]
fn an_element_of_a_list_moves_with_the_caret(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.ts", "f(new Map<string, number>(), |x)");
    let (left, right) = if cfg!(target_os = "macos") {
        ("cmd-alt-shift-left", "cmd-alt-shift-right")
    } else {
        ("ctrl-alt-shift-left", "ctrl-alt-shift-right")
    };
    assert_eq!(open.keys(left), "f(|x, new Map<string, number>())");
    assert_eq!(open.keys(left), "f(|x, new Map<string, number>())");
    assert_eq!(open.keys(right), "f(new Map<string, number>(), |x)");
}

#[gpui_kit::test]
fn fill_paragraph_wraps_a_comment_at_the_hard_wrap_column(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.rs", "// one two\n// three| four\nfn f() {}\n");
    assert_eq!(open.act_on(ide_gpui::actions::FillParagraph), "// one two three| four\nfn f() {}\n");
    open.setting("editor.codeStyle.hardWrapAt", 12.into());
    assert_eq!(open.act_on(ide_gpui::actions::FillParagraph), "// one two\n// three|\n// four\nfn f() {}\n");
}

#[gpui_kit::test]
fn the_caret_goes_from_one_emmet_edit_point_to_the_next(cx: &mut TestAppContext) {
    use ide_gpui::actions::{NextEditPoint, PreviousEditPoint};
    let mut open = Open::new(cx, "a.html", "|<ul class=\"\">\n  <li></li>\n</ul>\n");
    assert_eq!(open.act_on(NextEditPoint), "<ul class=\"|\">\n  <li></li>\n</ul>\n");
    assert_eq!(open.act_on(NextEditPoint), "<ul class=\"\">\n  <li>|</li>\n</ul>\n");
    assert_eq!(open.act_on(PreviousEditPoint), "<ul class=\"|\">\n  <li></li>\n</ul>\n");
}

#[gpui_kit::test]
fn unwrap_removes_the_statement_around_the_caret_or_asks_which(cx: &mut TestAppContext) {
    use ide_gpui::actions::Unwrap;
    let mut open = Open::new(cx, "a.js", "if (a) {\n    b|();\n}\n");
    assert_eq!(open.act_on(Unwrap), "b|();\n");
    open.set("for (;;) {\n    if (a) {\n        b|();\n    }\n}\n");
    open.rig.cx.dispatch_action(Unwrap);
    open.rig.cx.run_until_parked();
    let ws = open.rig.ws.clone();
    let chooser = ws.read_with(&open.rig.cx, |w, _| w.chooser().clone());
    assert_eq!(chooser.read_with(&open.rig.cx, |c, _| c.labels()), ["Unwrap 'if'", "Unwrap 'for'"]);
    let view = ws.read_with(&open.rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let marks = |cx: &VisualTestContext| view.read_with(cx, |v, cx| v.decor.unwrap.get_ranges(cx));
    // The head of the `if`, its body and its brace; then those of the loop.
    assert_eq!(marks(&open.rig.cx), [15..32, 32..36, 36..42]);
    open.rig.cx.simulate_keystrokes("down");
    assert_eq!(marks(&open.rig.cx), [0..15, 15..42, 42..44]);
    open.rig.cx.simulate_keystrokes("enter");
    assert_eq!(open.marked(), "if (a) {\n    b|();\n}\n");
    assert!(marks(&open.rig.cx).is_empty());
}

#[gpui_kit::test]
fn complete_current_statement_closes_the_call_and_goes_to_the_next_line(cx: &mut TestAppContext) {
    use ide_gpui::actions::CompleteStatement;
    let mut open = Open::new(cx, "a.js", "function f() {\n    g(a, h(|1\n}\n");
    assert_eq!(open.act_on(CompleteStatement), "function f() {\n    g(a, h(1));\n    |\n}\n");
    open.set("if (|a)\n");
    let key = if cfg!(target_os = "macos") { "cmd-shift-enter" } else { "ctrl-shift-enter" };
    open.rig.cx.simulate_keystrokes(key);
    assert_eq!(open.marked(), "if (a) {\n    |\n}\n");
}

/// Enter belongs to the open Alt+Enter list, also where the language breaks lines in its own way.
#[gpui_kit::test]
fn enter_takes_the_selected_action_and_breaks_no_line(cx: &mut TestAppContext) {
    let mut open = Open::new(cx, "a.py", "x = |[1, 2]\n");
    assert_eq!(open.act("Convert list to tuple").replace('|', ""), "x = (1, 2)\n");
    open.set("x = |[1, 2]\n");
    assert_eq!(open.keys("enter"), "x = \\\n    |[1, 2]\n", "with the list closed it breaks the line");
}

/// As above for the languages whose Enter is not a smart key: the list is the editor's own here.
#[gpui_kit::test]
fn enter_leaves_the_text_alone_while_the_action_list_is_open(cx: &mut TestAppContext) {
    for (name, marked) in
        [("a.yaml", "a:|\n"), ("a.json", "{\"a\": 1|}\n"), ("a.js", "foo.bar()|\n"), ("a.cpp", "/*|\n")]
    {
        let mut open = Open::new(cx, name, marked);
        let action = lsp_types::CodeAction { title: "Nothing".into(), ..Default::default() };
        let items = vec![gpui_kit::component::input::CodeActionItem { provider_id: "none".into(), action }];
        open.state.update(&mut open.rig.cx, |s, cx| s.present_code_actions(items, cx));
        open.rig.cx.run_until_parked();
        assert_eq!(open.keys("enter"), marked, "{name}");
        assert!(!open.state.read_with(&open.rig.cx, |s, _| s.code_action_menu_state().open), "{name}");
        assert_ne!(open.keys("enter"), marked, "{name}: the closed list leaves Enter to the editor");
    }
}
