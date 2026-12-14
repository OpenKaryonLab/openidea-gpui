//! Go generators with the real gopls: Declare missing methods on `var _ Iface = &T{}`, Fill struct, Add struct
//! tags and Add test for a function, each applied through the code action path Alt+Enter and Generate use.
//! Runs on request, with gopls on `PATH` or in `~/go/bin`:
//! `cargo test -p ide-gpui --test gopls_generate -- --ignored --nocapture --test-threads=1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::TestAppContext;
use ide_core::{DocId, IdeResult, Pos, Range};
use ide_lsp::types::CodeAction;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MAIN: &str = "package main

type Shape interface {
	Area() float64
	Name() string
}

type Square struct {
	Side  float64
	Label string
}

var _ Shape = &Square{}

func Add(a, b int) int {
	return a + b
}

func main() {
	s := Square{}
	_ = s
}
";

fn gopls_dir() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).chain(dirs::home_dir().map(|h| h.join("go/bin"))).find(|d| d.join("gopls").is_file())
}

fn call<T: Send + 'static>(
    rig: &mut Rig,
    f: impl FnOnce(
        std::sync::Arc<ide_host::Host>,
        std::sync::Arc<str>,
    ) -> std::pin::Pin<Box<dyn Future<Output = IdeResult<T>> + Send>>
    + Send
    + 'static,
) -> IdeResult<T> {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    let sink = answer.clone();
    rig.cx.update(|_, cx| {
        let task = backend.call_trusted(cx, f);
        cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
    });
    rig.until("the host", |_| answer.borrow().is_some());
    answer.borrow_mut().take().unwrap()
}

fn actions(rig: &mut Rig, doc: DocId, at: Pos) -> Vec<CodeAction> {
    call(rig, move |host, w| {
        Box::pin(
            async move { ide_host::ops::lsp::lsp_code_actions(&host, &w, doc, Range::new(at, at), Vec::new()).await },
        )
    })
    .unwrap_or_default()
}

/// Asks at `at` until gopls offers an action starting with `title` (it loads the package first), then applies it.
fn apply(rig: &mut Rig, doc: DocId, at: Pos, title: &str) {
    let end = Instant::now() + Duration::from_secs(90);
    let action = loop {
        let found = actions(rig, doc, at);
        if let Some(a) = found.iter().find(|a| a.title.starts_with(title)) {
            break a.clone();
        }
        let titles: Vec<&str> = found.iter().map(|a| a.title.as_str()).collect();
        assert!(Instant::now() < end, "no '{title}' at {at:?}: {titles:?}");
        std::thread::sleep(Duration::from_millis(500));
    };
    call(rig, move |host, w| {
        Box::pin(async move { ide_host::ops::lsp::lsp_apply_code_action(&host, &w, doc, action).await })
    })
    .unwrap();
    rig.cx.run_until_parked();
}

fn text(rig: &mut Rig, doc: DocId) -> String {
    call(rig, move |host, w| Box::pin(async move { ide_host::ops::doc::doc_snapshot(&host, &w, doc).await }))
        .unwrap()
        .text
}

fn pos_of(text: &str, needle: &str, offset: u32) -> Pos {
    let (row, line) = text.lines().enumerate().find(|(_, l)| l.contains(needle)).unwrap();
    Pos::new(row as u32, line.find(needle).unwrap() as u32 + offset)
}

#[gpui_kit::test]
#[ignore = "needs gopls"]
fn gopls_generators_insert_methods_fields_tags_and_tests(cx: &mut TestAppContext) {
    let Some(gopls) = gopls_dir() else { return eprintln!("skipped: no gopls") };
    let mut rig =
        rig_prepared(cx, &[("go.mod", b"module demo\n\ngo 1.21\n"), ("main.go", MAIN.as_bytes())], false, |_| {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let all = std::env::join_paths(std::iter::once(gopls).chain(std::env::split_paths(&path))).unwrap();
            // SAFETY: set before the project opens; the only test of this binary.
            unsafe { std::env::set_var("PATH", all) };
        });
    rig.trust();
    let file = rig.project().join("main.go");
    let target = file.clone();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(target, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let doc = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap().read_with(&rig.cx, |v, _| v.doc);

    // Implement missing methods (gopls: Declare missing methods of Shape).
    let now = text(&mut rig, doc);
    apply(&mut rig, doc, pos_of(&now, "&Square{}", 1), "Declare missing methods of Shape");
    let now = text(&mut rig, doc);
    assert!(now.contains("func (s *Square) Area() float64 {"), "{now}");
    assert!(now.contains("func (s *Square) Name() string {"), "{now}");

    // Fill struct.
    apply(&mut rig, doc, pos_of(&now, "s := Square{}", 7), "Fill Square");
    let now = text(&mut rig, doc);
    assert!(now.contains("s := Square{\n\t\tSide:  0,\n\t\tLabel: \"\",\n\t}"), "{now}");

    // Add struct tags: JSON tags on each field.
    apply(&mut rig, doc, pos_of(&now, "Side  float64", 1), "Add struct tags");
    let now = text(&mut rig, doc);
    assert!(now.contains("`json:\"side\"`") && now.contains("`json:\"label\"`"), "{now}");

    // Generate Tests: a table-driven test for Add in main_test.go.
    apply(&mut rig, doc, pos_of(&now, "func Add", 6), "Add test for Add");
    let test = rig.project().join("main_test.go");
    let end = Instant::now() + Duration::from_secs(30);
    while !test.exists() && Instant::now() < end {
        rig.cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(100));
    }
    let written = std::fs::read_to_string(&test).unwrap_or_default();
    let open: Vec<PathBuf> = rig
        .ws
        .read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().iter().map(|v| v.read(cx).path.clone()).collect());
    let shown = if written.is_empty() {
        // Not saved yet: the edit is in an open, unsaved tab.
        let view = rig
            .ws
            .read_with(&rig.cx, |w, cx| w.editors().read(cx).tabs().iter().find(|v| v.read(cx).path == test).cloned());
        view.map(|v| v.read_with(&rig.cx, |v, cx| v.text(cx))).unwrap_or_default()
    } else {
        written
    };
    eprintln!("{open:?}\n{shown}");
    assert!(shown.contains("func TestAdd(t *testing.T) {"), "{shown}");
    assert!(shown.contains("tests := []struct"), "table-driven: {shown}");
}
