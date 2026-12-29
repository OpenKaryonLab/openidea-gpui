//! Navigate › Test (⇧⌘T) and Create Test: Kotlin class to its test and back, Go Create Test, the Rust test module,
//! Python and Ruby both ways with their Create Test, and Reopen Closed Tab on its new key.

mod common;

use common::{Rig, rig_prepared, rig_with};
use gpui_kit::TestAppContext;
use std::path::{Path, PathBuf};

fn active(rig: &Rig) -> Option<PathBuf> {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).path.clone()))
}

fn open(rig: &mut Rig, name: &str) {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file)));
    rig.cx.run_until_parked();
}

fn wait_active(rig: &mut Rig, file: &PathBuf) {
    let ws = rig.ws.clone();
    let what = format!("{} in front", file.display());
    rig.until(&what, |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == *file)));
}

fn wait_indexed(rig: &mut Rig, name: &str) {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.until(&format!("{name} in the file index"), |_| {
        backend.host.project(&backend.window).is_ok_and(|p| !p.index.files_named(name).is_empty())
    });
}

fn quick_items(rig: &Rig) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).items().iter().map(|i| i.label.clone()).collect())
}

const SERVICE: &[u8] = b"package shop.orders\n\nclass OrderService {\n    fun total() = 1\n}\n";
const SERVICE_TEST: &[u8] = b"package shop.orders\n\nclass OrderServiceTest\n";

#[gpui_kit::test]
fn cmd_shift_t_goes_from_a_kotlin_class_to_its_test_and_back(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
            ("src/main/kotlin/shop/orders/OrderService.kt", SERVICE),
            ("src/test/kotlin/shop/orders/OrderServiceTest.kt", SERVICE_TEST),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "src/main/kotlin/shop/orders/OrderService.kt");

    rig.cx.simulate_keystrokes("cmd-shift-t");
    let test = rig.project().join("src/test/kotlin/shop/orders/OrderServiceTest.kt");
    wait_active(&mut rig, &test);

    rig.cx.simulate_keystrokes("cmd-shift-t");
    let subject = rig.project().join("src/main/kotlin/shop/orders/OrderService.kt");
    wait_active(&mut rig, &subject);
}

#[gpui_kit::test]
fn create_test_in_a_go_file_writes_its_test_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("go.mod", b"module shop\n\ngo 1.22\n"),
            ("cart/cart.go", b"package cart\n\nfunc Total() int { return 1 }\n"),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "cart/cart.go");

    // No test yet: the chooser holds Create New Test… alone.
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let ws = rig.ws.clone();
    rig.until("the chooser", |cx| ws.read_with(cx, |w, cx| w.quick().read(cx).is_open()));
    assert_eq!(quick_items(&rig), vec!["Create New Test\u{2026}".to_owned()]);
    assert!(rig.ws.read_with(&rig.cx, |w, cx| w.quick().read(cx).items().iter().all(|i| i.pinned)));
    rig.cx.update(|window, cx| rig.ws.read(cx).quick().clone().update(cx, |q, cx| q.choose(0, window, cx)));

    let made = rig.project().join("cart/cart_test.go");
    wait_active(&mut rig, &made);
    let text = std::fs::read_to_string(&made).unwrap();
    assert!(text.starts_with("package cart\n"), "{text}");
    assert!(text.contains("func Test"), "a test function: {text}");
    assert!(text.contains("\"testing\""), "{text}");

    // With the test there, the key jumps straight to it from the subject.
    open(&mut rig, "cart/cart.go");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    wait_active(&mut rig, &made);
}

#[gpui_kit::test]
fn in_rust_the_key_reaches_the_tests_module_and_the_tests_folder(cx: &mut TestAppContext) {
    let lib = "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n#[cfg(test)]\nmod tests {\n    use super::*;\n}\n";
    let mut rig = rig_with(
        cx,
        &[
            ("Cargo.toml", b"[package]\nname = \"calc\"\nversion = \"0.1.0\"\nedition = \"2021\"\n"),
            ("src/lib.rs", lib.as_bytes()),
            ("src/parse.rs", b"pub fn parse() {}\n"),
            ("tests/parse.rs", b"#[test]\nfn parses() {}\n"),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));

    // The file's own module: the caret lands on `#[cfg(test)]`.
    open(&mut rig, "src/lib.rs");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the module line", |cx| state.read_with(cx, |s, _| s.cursor_position().line == 4));

    // An integration test in `tests/` named after the file: the only test, so it opens without a chooser.
    let test = rig.project().join("tests").join("parse.rs");
    let (backend, indexed) = (rig.ws.read_with(&rig.cx, |w, _| w.backend().clone()), test.clone());
    rig.until("the test in the file index", |_| {
        backend.host.project(&backend.window).is_ok_and(|p| p.index.files_named("parse.rs").contains(&indexed))
    });
    open(&mut rig, "src/parse.rs");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    wait_active(&mut rig, &test);

    // Create New Test… on a file without a module appends one to the buffer.
    open(&mut rig, "src/parse.rs");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| ide_gpui::gototest::run(w, true, window, cx)));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.until("the module", |cx| view.read_with(cx, |v, cx| v.text(cx).contains("#[cfg(test)]\nmod tests {")));
    let text = view.read_with(&rig.cx, |v, cx| v.text(cx));
    assert!(text.starts_with("pub fn parse() {}\n\n#[cfg(test)]"), "{text}");
}

#[gpui_kit::test]
fn reopen_closed_tab_moves_to_its_own_key(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    open(&mut rig, "a.txt");
    open(&mut rig, "b.txt");
    rig.cx.simulate_keystrokes("cmd-w");
    let a = rig.project().join("a.txt");
    wait_active(&mut rig, &a);
    rig.cx.simulate_keystrokes("cmd-alt-shift-t");
    let b = rig.project().join("b.txt");
    wait_active(&mut rig, &b);
    assert_eq!(active(&rig), Some(b));
}

#[gpui_kit::test]
fn create_test_writes_nothing_through_a_test_root_that_leads_out_of_the_project(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("src/main/kotlin/shop/Foo.kt", b"package shop\n\nclass Foo\n")]);
    let outside = rig.dir.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(rig.project().join("src/test")).unwrap();
    common::dir_link(&outside, &rig.project().join("src/test/kotlin"));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    open(&mut rig, "src/main/kotlin/shop/Foo.kt");

    let before = overlay.read_with(&rig.cx, |o, _| o.log().len());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| ide_gpui::gototest::run(w, true, window, cx)));
    // Other notifications, such as a missing language server, may come in between.
    rig.until("the refusal", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().skip(before).any(|n| n.text.starts_with("Cannot create the test")))
    });
    assert!(!outside.join("shop").exists(), "nothing is written outside the project");
}

const MODELS: &[u8] = b"class TaskList:\n    def add(self, title):\n        return title\n\n    def pending(self):\n        return []\n\n\ndef helper():\n    pass\n";
const TEST_MODELS: &[u8] =
    b"from tasks.models import TaskList\n\n\ndef test_add():\n    assert TaskList().add(\"a\") == \"a\"\n";

/// Python: the module's only test opens without a chooser and the key goes back; Create Test adds the chosen
/// methods to the existing test file, importing their class once.
#[gpui_kit::test]
fn python_goes_to_its_test_and_back_and_create_test_extends_the_test_file(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("pyproject.toml", b"[project]\nname = \"tasks\"\n\n[tool.pytest.ini_options]\n"),
            ("src/tasks/__init__.py", b""),
            ("src/tasks/models.py", MODELS),
            ("tests/test_models.py", TEST_MODELS),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    wait_indexed(&mut rig, "models.py");
    wait_indexed(&mut rig, "test_models.py");
    open(&mut rig, "src/tasks/models.py");

    rig.cx.simulate_keystrokes("cmd-shift-t");
    let test = rig.project().join("tests/test_models.py");
    wait_active(&mut rig, &test);

    rig.cx.simulate_keystrokes("cmd-shift-t");
    let subject = rig.project().join("src/tasks/models.py");
    wait_active(&mut rig, &subject);

    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| ide_gpui::gototest::run(w, true, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the Create Test dialog", |cx| {
        ws.read_with(cx, |w, _| w.deploy_dialog::<ide_gpui::testcreate::CreateTestDialog>().is_some())
    });
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<ide_gpui::testcreate::CreateTestDialog>());
    let dialog = dialog.expect("the Create Test dialog");
    let labels: Vec<String> = dialog.read_with(&rig.cx, |d, _| d.members.iter().map(|m| m.label()).collect());
    assert_eq!(labels, ["TaskList.add", "TaskList.pending", "helper"]);
    rig.cx.update(|_, cx| {
        dialog.update(cx, |d, cx| {
            d.toggle(1, cx);
            d.toggle(2, cx);
            d.submit(cx);
        })
    });
    wait_active(&mut rig, &test);
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let v = view.clone();
    rig.until("the new tests", |cx| v.read_with(cx, |v, cx| v.text(cx).contains("def test_helper")));
    let text = rig.cx.update(|_, cx| view.read(cx).text(cx));
    assert!(text.starts_with("from tasks.models import TaskList, helper\n"), "{text}");
    assert!(text.contains("def test_add():\n"), "the test there stays: {text}");
    assert!(text.contains("class TestTaskList:\n    def test_pending(self):\n"), "{text}");
    assert!(text.contains("\ndef test_helper():\n"), "{text}");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<ide_gpui::testcreate::CreateTestDialog>().is_none()));
}

/// The dialog's fields choose where the test goes and how it is written; a class of that name that is no TestCase stays
/// as it is.
#[gpui_kit::test]
fn create_test_writes_the_chosen_file_and_unittest_class(cx: &mut TestAppContext) {
    use ide_gpui::testcreate::{CreateTestDialog, PyRunner};
    let mut rig = rig_with(cx, &[("pyproject.toml", b"[project]\n"), ("models.py", MODELS)]);
    rig.trust();
    wait_indexed(&mut rig, "models.py");
    let create = |rig: &mut Rig, class: &str| {
        open(rig, "models.py");
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| ide_gpui::gototest::run(w, true, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the dialog", |cx| ws.read_with(cx, |w, _| w.deploy_dialog::<CreateTestDialog>().is_some()));
        let dialog = rig.ws.read_with(&rig.cx, |w, _| w.deploy_dialog::<CreateTestDialog>()).unwrap();
        let directory = rig.project().join("checks").display().to_string();
        rig.cx.update(|window, cx| {
            dialog.update(cx, |d, cx| {
                d.set_runner(PyRunner::Unittest, cx);
                d.toggle(0, cx);
                d.file.update(cx, |s, cx| s.set_value("test_shop", window, cx));
                assert_eq!(d.problem(cx), Some("The test file name must end with .py"));
                d.file.update(cx, |s, cx| s.set_value("test_shop.py", window, cx));
                d.directory.update(cx, |s, cx| s.set_value(directory, window, cx));
                d.class.update(cx, |s, cx| s.set_value(class.to_owned(), window, cx));
                assert_eq!(d.problem(cx), None);
                d.submit(cx);
            })
        });
    };
    create(&mut rig, "ShopTest");
    let test = rig.project().join("checks/test_shop.py");
    wait_active(&mut rig, &test);
    let text = std::fs::read_to_string(&test).unwrap();
    assert!(text.contains("class ShopTest(unittest.TestCase):\n    def test_add(self):\n"), "{text}");

    std::fs::write(&test, "class Plain:\n    pass\n").unwrap();
    let ws = rig.ws.clone();
    rig.until("the open tab to read the changed file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).text(cx).starts_with("class Plain")))
    });
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    create(&mut rig, "Plain");
    rig.until("the refusal", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|n| n.text.contains("Plain already exists")))
    });
    assert_eq!(std::fs::read_to_string(&test).unwrap(), "class Plain:\n    pass\n");
}

/// Ruby: a class goes to its spec and a Minitest test back to its class under `lib/`; Create Test writes the test
/// the project's framework expects.
#[gpui_kit::test]
fn ruby_goes_between_classes_and_tests_and_create_test_writes_a_minitest_test(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("Gemfile", b"source \"https://rubygems.org\"\ngem \"minitest\"\n"),
            ("lib/shelf/library.rb", b"module Shelf\n  class Library\n  end\nend\n"),
            ("lib/shelf/cart.rb", b"module Shelf\n  class Cart\n  end\nend\n"),
            ("test/test_helper.rb", b"require \"minitest/autorun\"\n"),
            ("test/shelf/library_test.rb", b"require \"test_helper\"\n\nclass LibraryTest < Minitest::Test\nend\n"),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    wait_indexed(&mut rig, "library.rb");
    wait_indexed(&mut rig, "library_test.rb");
    open(&mut rig, "lib/shelf/library.rb");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let test = rig.project().join("test/shelf/library_test.rb");
    wait_active(&mut rig, &test);
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let library = rig.project().join("lib/shelf/library.rb");
    wait_active(&mut rig, &library);

    open(&mut rig, "lib/shelf/cart.rb");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let ws = rig.ws.clone();
    rig.until("the chooser", |cx| ws.read_with(cx, |w, cx| w.quick().read(cx).is_open()));
    assert_eq!(quick_items(&rig), vec!["Create New Test\u{2026}".to_owned()]);
    rig.cx.update(|window, cx| rig.ws.read(cx).quick().clone().update(cx, |q, cx| q.choose(0, window, cx)));
    let made = rig.project().join("test/shelf/cart_test.rb");
    wait_active(&mut rig, &made);
    let text = std::fs::read_to_string(&made).unwrap();
    assert!(text.contains("require \"test_helper\"\n"), "{text}");
    assert!(text.contains("class CartTest < Minitest::Test"), "{text}");
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// `fixtures/ruby-app`: the flat `spec/book_spec.rb` (its mirrored `spec/shelf/book_spec.rb` does not exist) is the one
/// test of `book.rb` and opens at once; the Minitest test goes straight back to its class.
#[gpui_kit::test]
fn ruby_fixture_opens_its_only_spec_and_goes_back_from_its_minitest_test(cx: &mut TestAppContext) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/ruby-app");
    let mut rig = rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));

    wait_indexed(&mut rig, "book_spec.rb");
    wait_indexed(&mut rig, "library.rb");
    open(&mut rig, "lib/shelf/book.rb");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let spec = rig.project().join("spec/book_spec.rb");
    wait_active(&mut rig, &spec);

    open(&mut rig, "test/library_test.rb");
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let library = rig.project().join("lib/shelf/library.rb");
    wait_active(&mut rig, &library);
}

#[gpui_kit::test]
fn a_go_to_chooser_shows_the_file_color_of_tests(cx: &mut TestAppContext) {
    use ide_gpui::quick::Item;
    let mut rig = common::rig_with(cx, &[("src/a.go", b"package a\n"), ("src/a_test.go", b"package a\n")]);
    let item = |name: &str| Item {
        label: name.into(),
        detail: String::new(),
        path: rig.project().join(name),
        pos: Some(ide_core::Pos::new(0, 0)),
        find: None,
        run: None,
        pinned: false,
    };
    let items = vec![item("src/a.go"), item("src/a_test.go")];
    let quick = rig.ws.read_with(&rig.cx, |w, _| w.quick().clone());
    rig.cx.update(|window, cx| quick.update(cx, |q, cx| q.pick("Choose Implementation".into(), items, window, cx)));
    rig.cx.run_until_parked();
    let tints = rig.cx.update(|_, cx| quick.update(cx, |q, cx| q.row_tints(cx)));
    assert!(tints[0].is_none() && tints[1].is_some(), "{tints:?}");
}

/// From a method to its own test, and from the test back to the method.
#[gpui_kit::test]
fn python_goes_from_a_method_to_the_test_named_after_it(cx: &mut TestAppContext) {
    let tests: &[u8] =
        b"from tasks.models import TaskList\n\n\ndef test_other():\n    pass\n\n\ndef test_pending():\n    pass\n";
    let mut rig = rig_with(
        cx,
        &[
            ("pyproject.toml", b"[project]\nname = \"tasks\"\n\n[tool.pytest.ini_options]\n"),
            ("src/tasks/__init__.py", b""),
            ("src/tasks/models.py", MODELS),
            ("tests/test_models.py", tests),
        ],
    );
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    wait_indexed(&mut rig, "models.py");
    wait_indexed(&mut rig, "test_models.py");
    open(&mut rig, "src/tasks/models.py");
    let models = std::str::from_utf8(MODELS).unwrap();
    let row = models.lines().position(|l| l.contains("def pending")).unwrap() as u32;
    let editor = |rig: &Rig| rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let view = editor(&rig);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.goto(ide_core::Pos::new(row, 9), window, cx)));
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let test = rig.project().join("tests/test_models.py");
    wait_active(&mut rig, &test);
    rig.cx.run_until_parked();
    assert_eq!(editor(&rig).read_with(&rig.cx, |v, cx| v.cursor(cx).line), 7);
    rig.cx.simulate_keystrokes("cmd-shift-t");
    let subject = rig.project().join("src/tasks/models.py");
    wait_active(&mut rig, &subject);
    rig.cx.run_until_parked();
    assert_eq!(editor(&rig).read_with(&rig.cx, |v, cx| v.cursor(cx).line), row);
}
