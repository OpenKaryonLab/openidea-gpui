//! C and C++ with the real tools: CMake projects that configure and reload by themselves, builds of the
//! selected target with their problems, and clangd's code intelligence on `fixtures/cpp-cmake`.
//!
//! Needs `cmake`, a C++ compiler and `clangd` on PATH; the tests that use them are ignored by default:
//! `cargo test -p ide-gpui --test cpp -- --ignored --test-threads 1`.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_build::compile::BuildKind;
use ide_gpui::build::BuildPanel;
use ide_gpui::editor::DocView;
use ide_gpui::run::Run;
use ide_run::RunConfig;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const CMAKE: &[u8] = b"cmake_minimum_required(VERSION 3.16)\nproject(demo CXX)\nadd_executable(app main.cpp)\n";
const MAIN: &[u8] = b"#include <cstdio>\n\nint main() {\n    std::puts(\"hello from app\");\n    return 0;\n}\n";

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

fn configs(rig: &Rig) -> Vec<RunConfig> {
    run(rig).read_with(&rig.cx, |r, _| r.configs().to_vec())
}

/// `Rig::until` that lets the IDE's debounce timers fire (the test clock only moves when told to).
fn until(rig: &mut Rig, what: &str, mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool) {
    rig.until(what, |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        done(cx)
    });
}

fn wait_config(rig: &mut Rig, kind: &str, name: &str) -> RunConfig {
    let run = run(rig);
    let what = format!("the {kind} configuration '{name}'");
    until(rig, &what, |cx| run.read_with(cx, |r, _| r.configs().iter().any(|c| c.kind == kind && c.name == name)));
    configs(rig).into_iter().find(|c| c.kind == kind && c.name == name).unwrap()
}

fn cmake_project(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    rig
}

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler"]
fn a_cmake_project_configures_itself_and_follows_its_cmakelists(cx: &mut TestAppContext) {
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", CMAKE), ("main.cpp", MAIN)]);
    let root = rig.project();
    let app = wait_config(&mut rig, "cmake-application", "app");
    assert!(app.command.ends_with("build/app"), "the target's binary: {}", app.command);
    assert!(root.join("build/CMakeCache.txt").is_file(), "configured into build/");
    assert!(root.join("build/compile_commands.json").is_file(), "with a compilation database for clangd");
    let run = run(&rig);
    assert_eq!(run.read_with(&rig.cx, |r, _| r.tab_name(0).map(str::to_owned)).as_deref(), Some("CMake Configure"));

    std::fs::write(root.join("second.cpp"), MAIN).unwrap();
    let cmake = [CMAKE, b"add_executable(second second.cpp)\n".as_slice()].concat();
    std::fs::write(root.join("CMakeLists.txt"), cmake).unwrap();
    // The edit configures the project again by itself, and the new target shows up.
    wait_config(&mut rig, "cmake-application", "second");

    let cache = root.join("build/CMakeCache.txt");
    std::fs::write(root.join("build/CMakeFiles/marker"), b"").unwrap();
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.reload_cmake(true, cx)));
    let marker = root.join("build/CMakeFiles/marker");
    until(&mut rig, "the cache is reset", |_| !marker.exists());
    until(&mut rig, "the project is configured again", |_| {
        std::fs::read_to_string(&cache).is_ok_and(|c| c.contains("CMAKE_BUILD_TYPE:STRING=Debug"))
    });
    wait_config(&mut rig, "cmake-application", "second");
}

const TWO_TARGETS: &[u8] = b"cmake_minimum_required(VERSION 3.16)\nproject(demo CXX)\nadd_executable(app main.cpp)\nadd_executable(other other.cpp)\n";

fn build(rig: &Rig) -> Entity<BuildPanel> {
    rig.ws.read_with(&rig.cx, |w, _| w.build().clone())
}

fn wait_build(rig: &mut Rig) -> String {
    let b = build(rig);
    until(rig, "the build", |cx| b.read_with(cx, |b, _| !b.is_running() && b.outcome().is_some()));
    b.read_with(&rig.cx, |b, _| b.outcome().unwrap())
}

fn run_text(rig: &Rig, tab: usize) -> String {
    run(rig).read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default())
}

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler"]
fn running_a_target_builds_only_it_and_fixed_problems_go_away(cx: &mut TestAppContext) {
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", TWO_TARGETS), ("main.cpp", MAIN), ("other.cpp", MAIN)]);
    let root = rig.project();
    let app = wait_config(&mut rig, "cmake-application", "app");
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(app.clone(), cx)));
    let r = run.clone();
    until(&mut rig, "the app's output", |cx| {
        r.read_with(cx, |r, cx| {
            (0..r.tab_count()).any(|t| r.view(t).is_some_and(|v| v.read(cx).text().contains("hello from app")))
        })
    });
    assert!(root.join("build/app").is_file());
    assert!(!root.join("build/other").exists(), "only the app's target was built");
    let label = build(&rig).read_with(&rig.cx, |b, _| b.title().map(str::to_owned));
    eprintln!("build title: {label:?}");

    // Build Project with the app selected builds its target; its error reaches the Build window and the problems.
    let main = root.join("main.cpp");
    std::fs::write(&main, "int main() {\n    return missing_name;\n}\n").unwrap();
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.select(&app.id, cx)));
    let target = rig.ws.read_with(&rig.cx, |w, cx| w.selected_cmake_build(cx));
    assert!(target.as_deref().is_some_and(|t| t.ends_with(":app:build")), "the app's build: {target:?}");
    let b = build(&rig);
    rig.cx.update(|_, cx| b.update(cx, |b, cx| b.start(BuildKind::Build, target.clone(), cx)));
    let outcome = wait_build(&mut rig);
    assert!(outcome.contains("error"), "{outcome}");
    let files: Vec<_> = b.read_with(&rig.cx, |b, _| b.messages().iter().filter_map(|m| m.path.clone()).collect());
    assert!(files.iter().any(|f| f.ends_with("main.cpp")), "{files:?}");
    let ws = rig.ws.clone();
    let m = main.clone();
    until(&mut rig, "the build problem", |cx| {
        ws.read_with(cx, |w, cx| {
            w.intel().read(cx).diagnostics_for(&m).iter().any(|d| d.message.contains("missing_name"))
        })
    });
    assert!(!root.join("build/other").exists(), "Build Project built the selected target only");

    std::fs::write(&main, MAIN).unwrap();
    rig.cx.update(|_, cx| b.update(cx, |b, cx| b.start(BuildKind::Build, target.clone(), cx)));
    let outcome = wait_build(&mut rig);
    assert!(!outcome.contains("error"), "{outcome}");
    let ws = rig.ws.clone();
    until(&mut rig, "the fixed problem is gone", |cx| {
        ws.read_with(cx, |w, cx| w.intel().read(cx).diagnostics_for(&main).is_empty())
    });

    // Rebuild Project of the selected target cleans first.
    let object = root.join("build/CMakeFiles/app.dir/main.cpp.o");
    let before = std::fs::metadata(&object).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    rig.cx.update(|_, cx| b.update(cx, |b, cx| b.start(BuildKind::Rebuild, target.clone(), cx)));
    let outcome = wait_build(&mut rig);
    assert!(!outcome.contains("error"), "{outcome}");
    assert!(std::fs::metadata(&object).unwrap().modified().unwrap() > before, "recompiled");
    let _ = run_text(&rig, 0);
}

fn copy_dir(from: &Path, to: &Path) {
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let (from, to) = (entry.path(), to.join(entry.file_name()));
        if from.is_dir() {
            std::fs::create_dir_all(&to).unwrap();
            copy_dir(&from, &to);
        } else {
            std::fs::copy(&from, &to).unwrap();
        }
    }
}

/// A copy of `fixtures/cpp-cmake`, trusted, with the keymap bound.
fn fixture_project(cx: &mut TestAppContext) -> (Rig, PathBuf) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/cpp-cmake");
    let mut rig = rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    (rig, root)
}

fn open_focused(rig: &mut Rig, file: &Path) -> Entity<DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), file.to_path_buf());
    until(rig, "the file", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    view
}

fn text_of(rig: &Rig, view: &Entity<DocView>) -> String {
    view.read_with(&rig.cx, |v, cx| v.text(cx))
}

/// Selects `len` bytes `into` bytes after the first `text` in `view`.
fn select_in(rig: &mut Rig, view: &Entity<DocView>, text: &str, into: usize, len: usize) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = text_of(rig, view).find(text).unwrap_or_else(|| panic!("{text:?} not in the file")) + into;
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.dismiss_lsp_overlays(cx);
        s.set_selected_range(at..at + len, cx);
        s.focus(window, cx);
    });
}

/// Types `text` after the first line of `view` containing `after`.
fn type_line(rig: &mut Rig, view: &Entity<DocView>, after: &str, text: &str) {
    let current = text_of(rig, view);
    let start = current.find(after).unwrap_or_else(|| panic!("{after:?} not in the file"));
    let end = start + current[start..].find('\n').unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.dismiss_lsp_overlays(cx);
        s.set_selected_range(end..end, cx);
        s.insert(format!("\n{text}"), window, cx);
    });
    rig.cx.run_until_parked();
}

/// Deletes the first line of `view` that is exactly `line`.
fn delete_line(rig: &mut Rig, view: &Entity<DocView>, line: &str) {
    let current = text_of(rig, view);
    let start = current.find(&format!("\n{line}\n")).unwrap_or_else(|| panic!("{line:?} not in the file"));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(start..start + line.len() + 1, cx);
        s.replace("", window, cx);
    });
    rig.cx.run_until_parked();
}

fn diagnostics(rig: &Rig, file: &Path) -> Vec<String> {
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.intel().read(cx).diagnostics_for(file).iter().map(|d| d.message.clone()).collect()
    })
}

fn wait_diagnostic(rig: &mut Rig, file: &Path, message: &'static str) -> ide_core::Pos {
    let (ws, f) = (rig.ws.clone(), file.to_path_buf());
    until(rig, message, move |cx| {
        ws.read_with(cx, |w, cx| w.intel().read(cx).diagnostics_for(&f).iter().any(|d| d.message.contains(message)))
    });
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.intel().read(cx).diagnostics_for(file).iter().find(|d| d.message.contains(message)).unwrap().range.start
    })
}

/// Dispatches `action` every few seconds (the server may still be indexing) until `done`.
fn ask_until(
    rig: &mut Rig,
    what: &str,
    action: impl gpui_kit::Action + Clone,
    mut done: impl FnMut(&mut gpui_kit::VisualTestContext) -> bool,
) {
    let mut asked = Instant::now() - Duration::from_secs(60);
    until(rig, what, move |cx| {
        if asked.elapsed() > Duration::from_secs(3) {
            cx.dispatch_action(action.clone());
            asked = Instant::now();
        }
        done(cx)
    });
}

fn caret_line(rig: &Rig) -> Option<(PathBuf, u32)> {
    rig.ws.read_with(&rig.cx, |w, cx| {
        let v = w.active_editor(cx)?;
        let v = v.read(cx);
        let s = v.state.read(cx);
        Some((v.path.clone(), ide_gpui::lsp::pos_at(s.text(), s.cursor()).line + 1))
    })
}

/// Runs `f` on the host and waits for its answer.
fn ask<T: Send + 'static, F: std::future::Future<Output = ide_core::IdeResult<T>> + Send + 'static>(
    rig: &mut Rig,
    f: impl FnOnce(std::sync::Arc<ide_host::Host>, std::sync::Arc<str>) -> F + Send + 'static,
) -> ide_core::IdeResult<T> {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let answer = std::rc::Rc::new(std::cell::RefCell::new(None));
    let sink = answer.clone();
    rig.cx.update(|_, cx| {
        let task = backend.call_trusted(cx, f);
        cx.spawn(async move |_| *sink.borrow_mut() = Some(task.await)).detach();
    });
    until(rig, "the host's answer", |_| answer.borrow().is_some());
    answer.borrow_mut().take().unwrap()
}

#[gpui_kit::test]
#[ignore = "needs clangd, cmake and a C++ compiler"]
fn clangd_completes_navigates_reports_fixes_formats_and_refactors_a_cmake_project(cx: &mut TestAppContext) {
    use ide_core::{Pos, RequestId};
    use ide_gpui::lsp::IntelEvent;
    let (mut rig, root) = fixture_project(cx);
    let (main, header, shapes) =
        (root.join("src/main.cpp"), root.join("include/shapes/shapes.h"), root.join("src/shapes.cpp"));
    // The project configures itself: clangd reads build/compile_commands.json.
    wait_config(&mut rig, "cmake-application", "app");
    assert!(root.join("build/compile_commands.json").is_file());

    // A compile error is a problem of its file, and goes away once fixed.
    let view = open_focused(&mut rig, &main);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    type_line(&mut rig, &view, "double length = square.perimeter();", "    int broken = undefined_name;");
    wait_diagnostic(&mut rig, &main, "undeclared identifier 'undefined_name'");
    delete_line(&mut rig, &view, "    int broken = undefined_name;");
    let (ws, m) = (rig.ws.clone(), main.clone());
    until(&mut rig, "the error is gone", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.intel().read(cx).diagnostics_for(&m).iter().all(|d| !d.message.contains("undefined_name"))
        })
    });
    // clang-tidy's warning comes from `.clang-tidy`; the header is found through the compilation database.
    let at = wait_diagnostic(&mut rig, &main, "Use range-based for loop instead");
    assert!(!diagnostics(&rig, &main).iter().any(|d| d.contains("not found")), "{:?}", diagnostics(&rig, &main));

    // Show Quick Fixes on it lists clang-tidy's fix, which applies.
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| {
        gpui_kit::AppContext::new(cx, |cx| ide_gpui::problems::ProblemsPanel::new(backend, intel, editors, cx))
    });
    let m = main.clone();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.show_quick_fixes(m, at, cx)));
    let st = state.clone();
    until(&mut rig, "the fixes", move |cx| st.read_with(cx, |s, _| s.code_action_menu_state().open));
    let titles: Vec<String> = state
        .read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect());
    let at = titles.iter().position(|t| t.contains("range-based for loop")).unwrap_or_else(|| panic!("{titles:?}"));
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    let v = view.clone();
    until(&mut rig, "the fix", move |cx| v.read_with(cx, |v, cx| v.text(cx).contains(" : corners) {")));
    let (ws, m) = (rig.ws.clone(), main.clone());
    until(&mut rig, "the fixed warning is gone", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.intel().read(cx).diagnostics_for(&m).iter().all(|d| !d.message.contains("range-based"))
        })
    });

    let shapes_view = open_focused(&mut rig, &shapes);
    let shapes_state = shapes_view.read_with(&rig.cx, |v, _| v.state.clone());
    // Refactor This on a selected expression lists clangd's Extract Variable.
    select_in(&mut rig, &shapes_view, "a.x - b.x", 0, "a.x - b.x".len());
    let st = shapes_state.clone();
    ask_until(&mut rig, "clangd's refactorings", ide_gpui::lsp::RefactorThis, move |cx| {
        st.read_with(cx, |s, _| {
            s.code_action_menu_state().items.iter().any(|i| i.action.title == "Extract subexpression to variable")
        })
    });

    // Completion of a member of a class from the header.
    let view = open_focused(&mut rig, &main);
    type_line(&mut rig, &view, "double length = square.perimeter();", "    square.si");
    let end = text_of(&rig, &view).find("square.si").unwrap() + "square.si".len();
    state.update_in(&mut rig.cx, |s, _, cx| s.set_selected_range(end..end, cx));
    let s = state.clone();
    let mut asked = Instant::now() - Duration::from_secs(60);
    until(&mut rig, "the completion", move |cx| {
        if asked.elapsed() > Duration::from_secs(3) {
            s.update_in(cx, |s, window, cx| {
                s.dismiss_lsp_overlays(cx);
                s.show_completions(window, cx)
            });
            asked = Instant::now();
        }
        s.read_with(cx, |s, _| s.completion_menu_state().items.iter().any(|i| i.label.contains("size")))
    });
    let item = state.read_with(&rig.cx, |s, _| {
        s.completion_menu_state().items.iter().find(|i| i.label.contains("size")).cloned().unwrap()
    });
    let start = end - "si".len();
    state.update_in(&mut rig.cx, |s, window, cx| s.insert_completion(&item, start..end, window, cx));
    rig.cx.run_until_parked();
    let text = text_of(&rig, &view);
    assert!(text.contains("    square.size()"), "{text}");
    let line = text.lines().find(|l| l.contains("square.size(")).unwrap().to_owned();
    delete_line(&mut rig, &view, &line);

    // Hover shows the member's declaration.
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let text = text_of(&rig, &view);
    let line = text.lines().position(|l| l.contains("double length = square.perimeter();")).unwrap() as u32;
    let col = text.lines().nth(line as usize).unwrap().find("perimeter").unwrap() as u32;
    let hover = ask(&mut rig, move |host, w| async move {
        ide_host::ops::lsp::lsp_hover(&host, &w, RequestId::next(), doc, Pos::new(line, col)).await
    });
    let hover = format!("{:?}", hover.unwrap().expect("a hover"));
    assert!(hover.contains("double perimeter() const"), "{hover}");

    // Go to Declaration: into the project's header, and into the standard library's `<vector>`.
    select_in(&mut rig, &view, "shapes::Polygon square;", "shapes::".len(), 0);
    let (ws, h) = (rig.ws.clone(), header.clone());
    ask_until(&mut rig, "the header", gpui_kit::component::input::GoToDefinition, move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == h))
    });
    assert_eq!(caret_line(&rig), Some((header.clone(), 16)), "class Polygon");
    let header_view = open_focused(&mut rig, &header);
    select_in(&mut rig, &header_view, "std::vector<Point>", "std::".len(), 0);
    let ws = rig.ws.clone();
    ask_until(&mut rig, "<vector>", gpui_kit::component::input::GoToDefinition, move |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let p = v.read(cx).path.to_string_lossy().into_owned();
                p.contains("vector") && !p.ends_with("shapes.h")
            })
        })
    });

    // Reformat Code follows the project's `.clang-format`.
    let view = open_focused(&mut rig, &main);
    type_line(&mut rig, &view, "double length = square.perimeter();", "    double  doubled=length*2;");
    rig.cx.dispatch_action(ide_gpui::lsp::FormatDocument);
    let v = view.clone();
    until(&mut rig, "the formatted line", move |cx| {
        v.read_with(cx, |v, cx| v.text(cx).contains("\n    double doubled = length * 2;\n"))
    });
    assert!(text_of(&rig, &view).contains("\n    shapes::Polygon square;\n"), "four-space indents kept");
    delete_line(&mut rig, &view, "    double doubled = length * 2;");

    // Find Usages of a method declared in the header lists its calls in the other files.
    let found = std::rc::Rc::new(std::cell::RefCell::new(None));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let sink = found.clone();
    let _listen = rig.cx.update(|_, cx| {
        cx.subscribe(&intel, move |_, e: &IntelEvent, _| {
            if let IntelEvent::References(_, places, ..) = e {
                *sink.borrow_mut() = Some(places.clone());
            }
        })
    });
    let header_view = open_focused(&mut rig, &header);
    select_in(&mut rig, &header_view, "void add(Point point);", "void ".len(), 0);
    let test = root.join("tests/shapes_test.cpp");
    let (f, m, t) = (found.clone(), main.clone(), test.clone());
    ask_until(&mut rig, "the usages", ide_gpui::lsp::FindReferences, move |_| {
        f.borrow().as_ref().is_some_and(|p: &Vec<(PathBuf, ide_core::Range)>| {
            [&m, &t].iter().all(|file| p.iter().any(|(path, _)| path == *file))
        })
    });
    let mut files: Vec<PathBuf> = found.borrow().clone().unwrap().into_iter().map(|(p, _)| p).collect();
    files.sort();
    files.dedup();
    // Usages, as in CLion: the declaration and the definition are not among them.
    assert_eq!(files, vec![main.clone(), test.clone()]);

    // Rename in the header renames the definition and the call too.
    select_in(&mut rig, &header_view, "double perimeter() const;", "double ".len(), 0);
    let v = header_view.clone();
    ask_until(&mut rig, "the rename session", ide_gpui::lsp::RenameSymbol, move |cx| {
        v.read_with(cx, |v, _| v.rename_active())
    });
    let header_state = header_view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.cx.simulate_input("circumference");
    header_state.update_in(&mut rig.cx, |s, _, cx| s.dismiss_lsp_overlays(cx));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    let files = [header.clone(), main.clone(), shapes.clone()];
    until(&mut rig, "the renamed files", move |cx| {
        // The rename waits on a timer for the host to have the restored text.
        cx.executor().advance_clock(Duration::from_millis(100));
        files.iter().all(|f| {
            std::fs::read_to_string(f).is_ok_and(|t| t.contains("circumference()") && !t.contains("perimeter()"))
        })
    });
}

/// F10 in the active editor, until `want` is the active file.
fn switch_to(rig: &mut Rig, want: &Path) {
    let (ws, want) = (rig.ws.clone(), want.to_path_buf());
    ask_until(rig, "the counterpart", ide_gpui::lsp::SwitchHeaderSource, move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
}

#[gpui_kit::test]
#[ignore = "needs clangd, cmake and a C++ compiler"]
fn switch_header_source_asks_clangd(cx: &mut TestAppContext) {
    let (mut rig, root) = fixture_project(cx);
    let (header, shapes) = (root.join("include/shapes/shapes.h"), root.join("src/shapes.cpp"));
    wait_config(&mut rig, "cmake-application", "app");
    // In another folder: clangd's answer.
    let view = open_focused(&mut rig, &shapes);
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let mut answer = None;
    for _ in 0..100 {
        answer = ask(&mut rig, move |host, w| async move {
            ide_host::ops::lsp::lsp_switch_source_header(&host, &w, ide_core::RequestId::next(), doc).await
        })
        .ok()
        .flatten();
        if answer.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(answer.map(PathBuf::from), Some(header.clone()), "clangd pairs them");
    rig.cx.simulate_keystrokes("f10");
    let (ws, h) = (rig.ws.clone(), header.clone());
    until(&mut rig, "the header", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == h))
    });
    switch_to(&mut rig, &shapes);
}

#[gpui_kit::test]
fn without_clangd_switch_header_source_and_related_symbol_find_files_of_the_same_name(cx: &mut TestAppContext) {
    use ide_gpui::lsp::IntelEvent;
    let files: &[(&str, &[u8])] = &[
        (".openidea/settings.toml", b"[languageServers.clangd]\nenabled = false\n"),
        ("src/lib.cpp", b"#include \"lib.h\"\n\nint answer() { return 42; }\n"),
        ("include/lib.h", b"#pragma once\n\nint answer();\n"),
        ("legacy/lib.hpp", b"#pragma once\n"),
        ("src/main.rs", b"fn main() {}\n"),
    ];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    let (source, header) = (root.join("src/lib.cpp"), root.join("include/lib.h"));
    open_focused(&mut rig, &source);
    switch_to(&mut rig, &header);
    switch_to(&mut rig, &source);

    // Related Symbol lists both headers of that name.
    let picked = std::rc::Rc::new(std::cell::RefCell::new(None));
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let sink = picked.clone();
    let _listen = rig.cx.update(|_, cx| {
        cx.subscribe(&intel, move |_, e: &IntelEvent, _| {
            if let IntelEvent::Pick(title, items) = e {
                *sink.borrow_mut() = Some((title.clone(), items.iter().map(|i| i.1.clone()).collect::<Vec<_>>()));
            }
        })
    });
    let p = picked.clone();
    ask_until(&mut rig, "the related files", ide_gpui::lsp::GotoRelated, move |_| p.borrow().is_some());
    let (title, mut paths) = picked.borrow().clone().unwrap();
    paths.sort();
    assert_eq!(title, "Related Symbol");
    assert_eq!(paths, vec![header.clone(), root.join("legacy/lib.hpp")]);

    // Not a C-family file: nothing to switch to.
    open_focused(&mut rig, &root.join("src/main.rs"));
    rig.cx.dispatch_action(ide_gpui::lsp::SwitchHeaderSource);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    until(&mut rig, "the message", move |cx| {
        o.read_with(cx, |o, _| o.log().iter().any(|n| n.text == "No header or source file found"))
    });
}

const TESTS_CMAKE: &[u8] = b"cmake_minimum_required(VERSION 3.16)
project(checks CXX)
set(CMAKE_CXX_STANDARD 17)
enable_testing()
find_package(GTest REQUIRED)
find_package(Catch2 3 REQUIRED)
add_executable(gt gt.cpp)
target_link_libraries(gt GTest::gtest_main)
include(GoogleTest)
gtest_discover_tests(gt)
add_executable(ct ct.cpp)
target_link_libraries(ct Catch2::Catch2WithMain)
include(Catch)
catch_discover_tests(ct)
";

const GT: &[u8] = b"#include <gtest/gtest.h>

TEST(Math, Adds) { EXPECT_EQ(1 + 1, 2); }

TEST(Math, Fails) {
    std::puts(\"printed by the test\");
    EXPECT_EQ(1 + 1, 3);
}

TEST(Math, Skips) { GTEST_SKIP() << \"later\"; }
";

const CT: &[u8] = b"#include <catch2/catch_test_macros.hpp>

TEST_CASE(\"adds, with [brackets]\") { REQUIRE(1 + 1 == 2); }

TEST_CASE(\"fails\") {
    int x = 1;
    CHECK(x == 2);
}
";

fn double_click(rig: &mut Rig, selector: String) {
    use gpui_kit::{Modifiers, MouseButton, MouseDownEvent, MouseUpEvent};
    let at =
        rig.cx.debug_bounds(Box::leak(selector.clone().into_boxed_str())).unwrap_or_else(|| panic!("no {selector}"));
    for click_count in [1, 2] {
        let position = at.center();
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        rig.cx.simulate_event(MouseDownEvent { position, button, modifiers, click_count, first_mouse: false });
        rig.cx.simulate_event(MouseUpEvent { position, button, modifiers, click_count });
    }
    rig.cx.run_until_parked();
}

/// Starts `config` and waits for its run to end; the tab it ran in (the one whose command line has its arguments).
fn run_to_end(rig: &mut Rig, config: RunConfig) -> usize {
    let run = run(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    let (r, name) = (run.clone(), config.name.clone());
    let mut tab = None;
    until(rig, &format!("{name} to end"), |cx| {
        r.read_with(cx, |r, cx| {
            tab = (0..r.tab_count()).rev().find(|&t| {
                let first = r.view(t).map(|v| v.read(cx).text()).unwrap_or_default();
                let first = first.lines().next().unwrap_or_default().to_owned();
                r.tab_name(t) == Some(name.as_str()) && config.args.iter().all(|a| first.contains(a.as_str()))
            });
            tab.is_some_and(|t| r.exit_code(t).is_some())
        })
    });
    tab.unwrap()
}

fn panel_of(rig: &Rig, tab: usize) -> Entity<ide_gpui::testtree::TestPanel> {
    run(rig).read_with(&rig.cx, |r, _| r.tests(tab).cloned().expect("a test tree"))
}

fn path(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| (*n).to_owned()).collect()
}

#[gpui_kit::test]
#[ignore = "needs cmake, a C++ compiler, GoogleTest and Catch2"]
fn googletest_catch2_and_ctest_runs_fill_the_test_tree_and_rerun_the_failed_test(cx: &mut TestAppContext) {
    use ide_gpui::testtree::Status::{Failed, Passed};
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", TESTS_CMAKE), ("gt.cpp", GT), ("ct.cpp", CT)]);
    let root = dunce::canonicalize(rig.project()).unwrap();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx)));
    let gt = wait_config(&mut rig, "cmake-application", "gt");
    assert_eq!(gt.extras.test_runner.as_deref(), Some("gtest"));

    // GoogleTest: suites and tests with their states, and the failure's output.
    let tab = run_to_end(&mut rig, gt.clone());
    let panel = panel_of(&rig, tab);
    let p = panel.clone();
    until(&mut rig, "the GoogleTest results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let state = |rig: &Rig, panel: &Entity<ide_gpui::testtree::TestPanel>, names: &[&str]| {
        panel.read_with(&rig.cx, |p, _| p.state_of(&path(names)))
    };
    assert_eq!(state(&rig, &panel, &["Math", "Adds"]), Some(Passed));
    assert_eq!(state(&rig, &panel, &["Math", "Fails"]), Some(Failed));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (1, 1, 1));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select_name("Fails", cx)));
    let output = panel.read_with(&rig.cx, |p, _| p.selected_output()).unwrap_or_default();
    assert!(output.iter().any(|l| l == "printed by the test"), "{output:?}");

    // The failed test opens its assertion.
    rig.cx.run_until_parked();
    double_click(&mut rig, "test-row-Fails".into());
    let file = root.join("gt.cpp");
    let (ws, f) = (rig.ws.clone(), file.clone());
    until(&mut rig, "the assertion", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == f))
    });
    assert_eq!(caret_line(&rig), Some((file, 7)));

    // Rerun Failed Tests runs that test only.
    let failed = panel.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [path(&["Math", "Fails"])]);
    let again = ide_gpui::testtree::rerun_failed(&ide_gpui::testtree::with_reporting(gt.clone()), &failed).unwrap();
    assert!(again.args.iter().any(|a| a == "--gtest_filter=Math.Fails"), "{:?}", again.args);
    let tab = run_to_end(&mut rig, again);
    let text = run_text(&rig, tab);
    assert!(text.contains("[ RUN      ] Math.Fails") && !text.contains("Math.Adds"), "{text}");
    let panel = panel_of(&rig, tab);
    let p = panel.clone();
    until(&mut rig, "the rerun's result", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.counts().passed), 0);

    // Catch2, through its TeamCity reporter.
    let ct = wait_config(&mut rig, "cmake-application", "ct");
    assert_eq!(ct.extras.test_runner.as_deref(), Some("catch2"));
    let tab = run_to_end(&mut rig, ct);
    let panel = panel_of(&rig, tab);
    let p = panel.clone();
    until(&mut rig, "the Catch2 results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    assert_eq!(state(&rig, &panel, &["adds, with [brackets]"]), Some(Passed));
    assert_eq!(state(&rig, &panel, &["fails"]), Some(Failed));
    assert!(!run_text(&rig, tab).is_empty());

    // CTest: a leaf per registered test.
    let ctest = wait_config(&mut rig, "cmake", "CTest");
    let tab = run_to_end(&mut rig, ctest);
    let panel = panel_of(&rig, tab);
    let p = panel.clone();
    until(&mut rig, "the CTest results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 2));
    for (names, want) in [
        (&["Math.Adds"][..], Passed),
        (&["Math.Fails"], Failed),
        (&["adds, with [brackets]"], Passed),
        (&["fails"], Failed),
    ] {
        assert_eq!(state(&rig, &panel, names), Some(want), "{names:?}");
    }
    let skipped = panel.read_with(&rig.cx, |p, _| p.counts().skipped);
    assert_eq!(skipped, 1, "Math.Skips");
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, cx| _ = window.draw(cx));
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}"));
    rig.cx.simulate_click(at.center(), gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

fn wait_icon(rig: &mut Rig, view: &Entity<DocView>, row: u32) {
    let v = view.clone();
    until(rig, &format!("the play icon of line {}", row + 1), move |cx| {
        cx.update(|window, _| window.refresh());
        v.read_with(cx, |v, _| v.decor.marks.nth(row, 0).is_some())
    });
}

const APP_CMAKE: &[u8] = b"add_executable(app main.cpp)\n";
const OTHER: &[u8] = b"#include <cstdio>\n\nint main() { return 0; }\n";

#[gpui_kit::test]
#[ignore = "needs cmake, a C++ compiler, GoogleTest and Catch2"]
fn the_play_icon_of_one_test_runs_only_it_through_its_cmake_target_and_turns_green(cx: &mut TestAppContext) {
    let cmake = [TESTS_CMAKE, APP_CMAKE].concat();
    let files: &[(&str, &[u8])] =
        &[("CMakeLists.txt", &cmake), ("gt.cpp", GT), ("ct.cpp", CT), ("main.cpp", MAIN), ("other.cpp", OTHER)];
    let mut rig = cmake_project(cx, files);
    let root = dunce::canonicalize(rig.project()).unwrap();
    let app = wait_config(&mut rig, "cmake-application", "app");
    wait_config(&mut rig, "cmake-application", "gt");

    // A TEST runs its executable with the filter of that test only, and its icon turns green.
    let view = open_focused(&mut rig, &root.join("gt.cpp"));
    wait_icon(&mut rig, &view, 2);
    let look = |rig: &Rig, row| rig.cx.read(|cx| view.read(cx).decor.marks.run_look(row, cx).0);
    assert_eq!(look(&rig, 2), ide_gpui::icons::GUTTER_RUN);
    assert!(view.read_with(&rig.cx, |v, _| v.decor.marks.nth(4, 0).is_some() && v.decor.marks.nth(9, 0).is_some()));
    rig.cx.update(|_, cx| view.update(cx, |v, cx| ide_gpui::decor::icon_click(v, 2, 0, cx)));
    click(&mut rig, "run-item");
    let run = run(&rig);
    let r = run.clone();
    until(&mut rig, "Math.Adds to end", move |cx| {
        r.read_with(cx, |r, _| {
            (0..r.tab_count()).any(|t| r.tab_name(t) == Some("Math.Adds") && r.exit_code(t).is_some())
        })
    });
    let tab = run.read_with(&rig.cx, |r, _| (0..r.tab_count()).find(|&t| r.tab_name(t) == Some("Math.Adds"))).unwrap();
    let text = run_text(&rig, tab);
    assert!(text.contains("--gtest_filter=Math.Adds"), "{text}");
    assert!(text.contains("[ RUN      ] Math.Adds") && !text.contains("Math.Fails"), "{text}");
    let v = view.clone();
    until(&mut rig, "the green icon", move |cx| {
        v.read_with(cx, |v, cx| v.decor.marks.run_look(2, cx).0 == ide_gpui::icons::GUTTER_RUN_PASSED)
    });
    assert_eq!(look(&rig, 4), ide_gpui::icons::GUTTER_RUN, "the other tests did not run");

    // Catch2: the test's escaped spec.
    let view = open_focused(&mut rig, &root.join("ct.cpp"));
    wait_icon(&mut rig, &view, 2);
    let config = rig.cx.read(|cx| {
        let v = view.read(cx);
        let Some(ide_gpui::decor::MarkKind::Run(target)) = v.decor.marks.nth(2, 0).map(|m| m.kind) else { panic!() };
        ide_gpui::decor::target_config(v, 2, &target, cx).unwrap()
    });
    assert_eq!(config.args.last().map(String::as_str), Some("adds\\, with \\[brackets\\]"));

    // main runs its CMake application; a file no target builds has no icon.
    let view = open_focused(&mut rig, &root.join("main.cpp"));
    wait_icon(&mut rig, &view, 2);
    let config = rig.cx.read(|cx| {
        let v = view.read(cx);
        let Some(ide_gpui::decor::MarkKind::Run(target)) = v.decor.marks.nth(2, 0).map(|m| m.kind) else { panic!() };
        ide_gpui::decor::target_config(v, 2, &target, cx).unwrap()
    });
    assert_eq!(config, app);
    // A file no target builds runs alone.
    let view = open_focused(&mut rig, &root.join("other.cpp"));
    wait_icon(&mut rig, &view, 2);
    let config = rig.cx.read(|cx| {
        let v = view.read(cx);
        let Some(ide_gpui::decor::MarkKind::Run(target)) = v.decor.marks.nth(2, 0).map(|m| m.kind) else { panic!() };
        ide_gpui::decor::target_config(v, 2, &target, cx).unwrap()
    });
    assert_eq!((config.kind.as_str(), config.name.as_str()), ("cc", "other.cpp"));
}

const DEBUG_CMAKE: &[u8] = b"cmake_minimum_required(VERSION 3.16)
project(dbg CXX)
add_library(geo geo.cpp)
add_executable(app main.cpp)
target_link_libraries(app geo)
";
const GEO_H: &[u8] = b"#pragma once
#include <vector>

struct Point {
    int x;
    int y;
};

int perimeter(const std::vector<Point>& pts);
";
const GEO_CPP: &[u8] = b"#include \"geo.h\"
#include <cstdlib>

int perimeter(const std::vector<Point>& pts) {
    int total = 0;
    for (const Point& p : pts) {
        total += std::abs(p.x) + std::abs(p.y);
    }
    return total;
}
";
const DEBUG_MAIN: &[u8] = b"#include \"geo.h\"
#include <cstdio>

int main() {
    std::vector<Point> pts = {{1, 2}, {3, 4}, {5, 6}};
    Point origin{7, 8};
    int length = perimeter(pts);
    std::printf(\"length=%d\\n\", length + origin.x);
    return length == 21 ? 3 : 4;
}
";

/// Debug of a CMake target that was never built, under lldb-dap or (through the profile's `debugger`) GDB: the
/// before launch build runs first, then a breakpoint, locals, Evaluate, step into the library, a breakpoint there, a
/// watch, and the exit.
fn debug_a_cmake_target(cx: &mut TestAppContext, gdb: Option<&str>) {
    use ide_gpui::debug::Debugger;
    let files: &[(&str, &[u8])] =
        &[("CMakeLists.txt", DEBUG_CMAKE), ("geo.h", GEO_H), ("geo.cpp", GEO_CPP), ("main.cpp", DEBUG_MAIN)];
    let mut rig = cmake_project(cx, files);
    let root = dunce::canonicalize(rig.project()).unwrap();
    let mut app = wait_config(&mut rig, "cmake-application", "app");
    assert!(!Path::new(&app.command).exists(), "not built yet");
    if let Some(gdb) = gdb {
        app.extras.params.insert("debugger".into(), gdb.into());
    }
    let (main, geo) = (root.join("main.cpp"), root.join("geo.cpp"));
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&main, 6, cx)));
    let dbg: Entity<Debugger> = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(app.clone()), cx)));

    let has_var = |d: &Debugger, name: &str| d.variable_rows().iter().any(|v| v.1 == name);
    let d = dbg.clone();
    until(&mut rig, "the stop in main", move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none(), "{:?}", d.message());
            d.is_stopped() && has_var(d, "origin")
        })
    });
    assert!(Path::new(&app.command).is_file(), "the before launch step built the target");
    let (location, vars) = dbg.read_with(&rig.cx, |d, _| (d.location(), d.variable_rows()));
    assert_eq!(location, Some((main.clone(), 6)));
    let pts = vars.iter().find(|v| v.1 == "pts").map(|v| v.2.clone()).unwrap_or_default();
    assert!(pts.contains('3'), "the vector's size: {pts} in {vars:?}");

    // Evaluate Expression (GDB answers it in the `watch` context).
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.evaluate_tree("origin.x * 10 + origin.y".into(), cx)));
    let d = dbg.clone();
    until(&mut rig, "the evaluation", move |cx| {
        d.read_with(cx, |d, _| d.eval_rows().first().is_some_and(|r| r.3.contains("78")))
    });

    // Step into the library, then on to its breakpoint, with a watch.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.step(ide_dap::StepKind::Into, cx)));
    let (d, g) = (dbg.clone(), geo.clone());
    until(&mut rig, "the step into perimeter", move |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location().is_some_and(|l| l.0 == g))
    });
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| b.toggle(&geo, 6, cx));
        dbg.update(cx, |d, cx| d.add_watch("p.x * 100 + p.y".into(), cx));
    });
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = geo.clone();
    until(&mut rig, "the breakpoint to reach the host", move |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone()).is_ok_and(|s| !s.is_empty())
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let (d, g) = (dbg.clone(), geo.clone());
    until(&mut rig, "the breakpoint in the library", move |cx| {
        d.read_with(cx, |d, _| {
            d.location() == Some((g.clone(), 6)) && d.watch_rows().iter().any(|w| w.1.contains("102"))
        })
    });
    let (d, started) = (dbg.clone(), Instant::now());
    until(&mut rig, "the library's locals", move |cx| {
        d.read_with(cx, |d, _| {
            let rows = d.variable_rows();
            assert!(started.elapsed() < Duration::from_secs(20), "{rows:?}");
            rows.iter().any(|v| v.1 == "total") && rows.iter().any(|v| v.1 == "p")
        })
    });

    // Without breakpoints it runs to its end.
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.remove(&geo, 6, cx);
            b.remove(&main, 6, cx);
        })
    });
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = geo.clone();
    until(&mut rig, "the removal to reach the host", move |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone()).is_ok_and(|s| s.is_empty())
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    until(&mut rig, "the end", move |cx| d.read_with(cx, |d, _| !d.is_live() && d.finished().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        let finished = d.finished().unwrap();
        assert_eq!(finished.code, Some(3));
        let out: Vec<_> = finished.console.iter().map(|l| l.text.as_str()).collect();
        assert!(out.iter().any(|l| l.contains("length=28")), "{out:?}");
    });
}

#[gpui_kit::test]
#[ignore = "needs cmake, a C++ compiler and lldb-dap"]
fn debug_builds_a_cmake_target_first_and_debugs_it_with_lldb_dap(cx: &mut TestAppContext) {
    debug_a_cmake_target(cx, None);
}

#[gpui_kit::test]
#[ignore = "needs cmake, a C++ compiler and GDB 14 or later"]
fn the_toolchains_gdb_debugs_a_cmake_target_and_evaluates_in_the_watch_context(cx: &mut TestAppContext) {
    let gdb = ide_dap::adapter::resolve_binary("gdb", Path::new("/")).expect("gdb");
    debug_a_cmake_target(cx, Some(&gdb.to_string_lossy()));
}

const PROFILES: &[u8] = b"[cmake]
activeProfile = \"Debug\"

[[cmake.profiles]]
name = \"Debug\"
buildType = \"Debug\"
buildDir = \"cmake-build-debug\"

[[cmake.profiles]]
name = \"Release\"
buildType = \"Release\"
buildDir = \"cmake-build-release\"
";
const PROFILES_CMAKE: &[u8] = b"cmake_minimum_required(VERSION 3.16)
project(demo CXX)
add_executable(app main.cpp)
target_compile_definitions(app PRIVATE APP_FLAG=1)
";
/// Which compilation database clangd reads shows in its diagnostics.
const PROFILES_MAIN: &[u8] = b"#ifndef APP_FLAG
#error no database
#endif
#ifdef NDEBUG
#error release database
#endif

int main() {
    int value = \"x\";
    return value;
}
";

/// The command line of this window's clangd.
fn clangd_command(rig: &mut Rig) -> String {
    let servers = ask(rig, |host, w| async move { ide_host::ops::lsp::lsp_servers(&host, &w) }).unwrap();
    let pid = servers.iter().find(|s| s.name == "clangd").and_then(|s| s.pid);
    let line = pid.and_then(|pid| std::fs::read(format!("/proc/{pid}/cmdline")).ok()).unwrap_or_default();
    String::from_utf8_lossy(&line).replace('\0', " ")
}

#[gpui_kit::test]
#[ignore = "needs clangd, cmake and a C++ compiler"]
fn the_cmake_profile_switcher_moves_the_build_directory_and_clangd_follows_it(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] =
        &[(".openidea/settings.toml", PROFILES), ("CMakeLists.txt", PROFILES_CMAKE), ("main.cpp", PROFILES_MAIN)];
    let mut rig = cmake_project(cx, files);
    let root = dunce::canonicalize(rig.project()).unwrap();
    let main = root.join("main.cpp");
    // clangd starts before the first configure has written a compilation database.
    open_focused(&mut rig, &main);
    let app = wait_config(&mut rig, "cmake-application", "app");
    assert!(app.command.contains("/cmake-build-debug/"), "{}", app.command);
    let run = run(&rig);
    assert_eq!(run.read_with(&rig.cx, |r, _| r.cmake_profile().map(str::to_owned)).as_deref(), Some("Debug"));

    // Once configured, clangd reads the profile's database without the project being reopened.
    let file = main.clone();
    let ws = rig.ws.clone();
    let asked = Instant::now();
    until(&mut rig, "clangd on the Debug database", move |cx| {
        let messages: Vec<String> = ws.read_with(cx, |w, cx| {
            w.intel().read(cx).diagnostics_for(&file).iter().map(|d| d.message.clone()).collect()
        });
        assert!(asked.elapsed() < Duration::from_secs(60), "{messages:?}");
        messages.iter().any(|m| m.contains("Cannot initialize")) && !messages.iter().any(|m| m.contains("database"))
    });
    let command = clangd_command(&mut rig);
    assert!(
        command.contains(&format!("--compile-commands-dir={}", root.join("cmake-build-debug").display())),
        "{command}"
    );

    // The switcher lists both profiles; Release moves the targets to its directory and clangd to its database.
    click(&mut rig, "cmake-profile");
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    let b = bar.clone();
    until(&mut rig, "the profiles", move |cx| b.read_with(cx, |b, _| b.profile_names().is_some()));
    let names = bar.read_with(&rig.cx, |b, _| b.profile_names().unwrap().to_vec());
    assert_eq!(names, ["Debug", "Release"]);
    click(&mut rig, "cmake-profile-1");
    let r = run.clone();
    until(&mut rig, "the Release targets", move |cx| {
        r.read_with(cx, |r, _| {
            r.configs().iter().any(|c| c.name == "app" && c.command.contains("/cmake-build-release/"))
        })
    });
    assert_eq!(run.read_with(&rig.cx, |r, _| r.cmake_profile().map(str::to_owned)).as_deref(), Some("Release"));
    let settings = std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap();
    assert!(settings.contains("activeProfile = \"Release\""), "{settings}");
    // clangd capitalises the `#error` text.
    wait_diagnostic(&mut rig, &main, "Release database");
    let command = clangd_command(&mut rig);
    let release = root.join("cmake-build-release");
    assert!(command.contains(&format!("--compile-commands-dir={}", release.display())), "{command}");
    assert!(run.read_with(&rig.cx, |r, _| r.clangd_restarts()) >= 1);
}

const LOOP_C: &str = "int main(void) {\n    volatile unsigned long n = 0;\n    for (;;) {\n        n++;\n    }\n}\n";

/// The state letter of `/proc/<pid>/stat` and the pid of its tracer.
fn proc_state(pid: u32) -> (String, String) {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let state = stat.rsplit_once(") ").unwrap().1.split(' ').next().unwrap().to_owned();
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let tracer = status.lines().find_map(|l| l.strip_prefix("TracerPid:")).unwrap().trim().to_owned();
    (state, tracer)
}

#[gpui_kit::test]
#[ignore = "needs a C compiler and lldb-dap (or gdb)"]
fn attach_to_process_pauses_a_running_program_in_its_source_and_stop_detaches(cx: &mut TestAppContext) {
    let mut rig = cmake_project(cx, &[("loop.c", LOOP_C.as_bytes())]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let exe = dir.join("spinner");
    let built = std::process::Command::new("cc").args(["-g", "-O0", "-o"]).arg(&exe).arg(dir.join("loop.c")).status();
    assert!(built.unwrap().success());
    let mut child = std::process::Command::new(&exe).spawn().unwrap();
    let pid = child.id();

    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    let dialog = rig.cx.update(|window, cx| ide_gpui::attachdlg::open(dbg.clone(), window, cx));
    rig.cx.simulate_input(&pid.to_string());
    let d = dialog.clone();
    until(&mut rig, "the process listed", move |cx| {
        cx.executor().advance_clock(Duration::from_secs(2));
        d.read_with(cx, |d, cx| d.rows(cx).iter().any(|p| p.pid == pid))
    });
    let row = dialog.read_with(&rig.cx, |d, cx| d.rows(cx).iter().position(|p| p.pid == pid).unwrap());
    let process = dialog.read_with(&rig.cx, |d, cx| d.rows(cx).remove(row));
    assert_eq!(process.kind, ide_dap::attach::AttachKind::Native);
    for _ in 0..row {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");

    let d = dbg.clone();
    until(&mut rig, "the attached session", move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none(), "{:?}", d.message());
            d.is_live()
        })
    });
    let names: Vec<String> = dbg.read_with(&rig.cx, |d, _| d.sessions().into_iter().map(|s| s.1).collect());
    assert_eq!(names, [format!("spinner ({pid})")]);
    // The session is listed before the adapter has attached: its threads tell when it has.
    let id = dbg.read_with(&rig.cx, |d, _| d.active().unwrap());
    let start = Instant::now();
    while ask(&mut rig, move |host, _| async move { ide_host::ops::debug::debug_threads(&host, id).await })
        .unwrap_or_default()
        .is_empty()
    {
        assert!(start.elapsed() < Duration::from_secs(60), "the attached process's threads");
    }
    // The debug actions are registered by the frame drawn while the session is live.
    rig.cx.update(|window, cx| _ = window.draw(cx));
    rig.cx.dispatch_action(ide_gpui::debug::PauseDebug);
    let d = dbg.clone();
    until(&mut rig, "the pause in loop.c", move |cx| {
        d.read_with(cx, |d, _| d.location().is_some_and(|(path, _)| path.ends_with("loop.c")))
    });
    let line = dbg.read_with(&rig.cx, |d, _| d.location().unwrap().1);
    assert!((1..=3).contains(&line), "paused in the loop, not on line {line}");
    assert!(dbg.read_with(&rig.cx, |d, _| d.frames()[0].0.contains("main")));

    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    until(&mut rig, "the detach", move |cx| d.read_with(cx, |d, _| !d.is_live()));
    let start = Instant::now();
    while proc_state(pid).1 != "0" && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(200));
    assert!(child.try_wait().unwrap().is_none(), "Stop detached: the program still runs");
    assert_eq!(proc_state(pid), ("R".to_owned(), "0".to_owned()), "running and no longer traced");
    child.kill().unwrap();
    child.wait().unwrap();
}

const SANITIZED_CMAKE: &[u8] = b"cmake_minimum_required(VERSION 3.16)
project(demo CXX)
add_executable(app main.cpp)
target_compile_options(app PRIVATE -g -O0 -fno-omit-frame-pointer -fsanitize=address,undefined)
target_link_options(app PRIVATE -fsanitize=address,undefined)
";

const USE_AFTER_FREE: &[u8] = b"#include <cstdio>

int* make() { return new int[4]; }

int main() {
    int* p = make();
    delete[] p;
    std::printf(\"%d\\n\", p[1]);
    return 0;
}
";

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler with AddressSanitizer"]
fn a_use_after_free_shows_one_address_sanitizer_report_whose_frames_open_their_lines(cx: &mut TestAppContext) {
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", SANITIZED_CMAKE), ("main.cpp", USE_AFTER_FREE)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let main = dunce::canonicalize(rig.project()).unwrap().join("main.cpp");
    let app = wait_config(&mut rig, "cmake-application", "app");
    let tab = run_to_end(&mut rig, app);
    let run = run(&rig);
    let panel = run.read_with(&rig.cx, |r, _| r.sanitizers(tab).unwrap().clone());
    let reports = panel.read_with(&rig.cx, |p, _| p.reports());
    assert_eq!(reports.len(), 1, "{reports:#?}\n{}", run_text(&rig, tab));
    let report = &reports[0];
    assert_eq!(report.sanitizer, ide_gpui::sanitizers::Sanitizer::Address);
    assert!(report.title.starts_with("heap-use-after-free"), "{}", report.title);
    let titles: Vec<&str> = report.traces.iter().map(|t| t.title.as_str()).collect();
    assert!(titles[0].starts_with("READ of size 4"), "{titles:?}");
    assert!(titles[1].starts_with("freed by thread T0"), "{titles:?}");
    assert!(titles[2].starts_with("previously allocated by thread T0"), "{titles:?}");
    let top = report.top_frame().unwrap();
    assert_eq!((top.function.as_str(), top.line), ("main", Some(8)));
    assert!(report.traces[0].frames.iter().any(|f| !f.project), "the runtime's frames are not the project's");

    // The tab is marked, and its Sanitizers view replaces the console.
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx)));
    rig.cx.update(|window, cx| _ = window.draw(cx));
    assert!(rig.cx.debug_bounds(Box::leak(format!("run-tab-sanitizers-{tab}").into_boxed_str())).is_some());
    click(&mut rig, "run-pane-sanitizers");
    assert!(run.read_with(&rig.cx, |r, _| r.shows_sanitizers(tab)));
    rig.cx.update(|window, cx| _ = window.draw(cx));
    double_click(&mut rig, "san-report-0".into());
    let (ws, m) = (rig.ws.clone(), main.clone());
    until(&mut rig, "the use of freed memory", move |cx| caret_in(&ws, cx) == Some((m.clone(), 8)));
    // The keyboard: down the report to the free's frame in main, Enter opens it.
    use ide_gpui::sanitizers::Row;
    rig.cx.update(|window, cx| _ = window.draw(cx));
    click(&mut rig, "san-report-0");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected()), Some(Row::Report(0)));
    rig.cx.simulate_keystrokes("left");
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.rows()), [Row::Report(0)], "Left collapses the report");
    rig.cx.simulate_keystrokes("right");
    for _ in 0..20 {
        if panel.read_with(&rig.cx, |p, _| p.selected()) == Some(Row::Frame(0, 1, 1)) {
            break;
        }
        rig.cx.simulate_keystrokes("down");
    }
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.selected()), Some(Row::Frame(0, 1, 1)));
    rig.cx.simulate_keystrokes("enter");
    let ws = rig.ws.clone();
    until(&mut rig, "the delete", move |cx| caret_in(&ws, cx) == Some((main.clone(), 7)));
}

/// The file and 1-based line of the caret.
fn caret_in(
    ws: &Entity<ide_gpui::workspace::Workspace>,
    cx: &mut gpui_kit::VisualTestContext,
) -> Option<(PathBuf, u32)> {
    ws.read_with(cx, |w, cx| {
        let v = w.active_editor(cx)?;
        let v = v.read(cx);
        let s = v.state.read(cx);
        Some((v.path.clone(), ide_gpui::lsp::pos_at(s.text(), s.cursor()).line + 1))
    })
}

const HELLO_C: &[u8] = b"#include <stdio.h>

int main(void) {
    int answer = 42;
    printf(\"hello from c %d\\n\", answer);
    return 0;
}
";

#[gpui_kit::test]
#[ignore = "needs a C compiler and lldb-dap (or gdb)"]
fn a_lone_c_file_runs_from_its_play_icon_and_debugs_with_a_breakpoint(cx: &mut TestAppContext) {
    let mut rig = cmake_project(cx, &[("hello.c", HELLO_C)]);
    let file = dunce::canonicalize(rig.project()).unwrap().join("hello.c");
    let view = open_focused(&mut rig, &file);
    wait_icon(&mut rig, &view, 2);
    let config = rig.cx.read(|cx| {
        let v = view.read(cx);
        let Some(ide_gpui::decor::MarkKind::Run(target)) = v.decor.marks.nth(2, 0).map(|m| m.kind) else { panic!() };
        ide_gpui::decor::target_config(v, 2, &target, cx).unwrap()
    });
    assert_eq!((config.kind.as_str(), config.name.as_str()), ("cc", "hello.c"));
    assert_eq!(config.command, ide_gpui::runtypes::cc_output(&file.to_string_lossy()));
    let _ = std::fs::remove_file(&config.command);

    let tab = run_to_end(&mut rig, config.clone());
    let text = run_text(&rig, tab);
    assert!(text.contains("hello from c 42"), "{text}");
    assert_eq!(run(&rig).read_with(&rig.cx, |r, _| r.exit_code(tab)), Some(Some(0)), "{text}");

    // Debug compiles the same binary and stops at the breakpoint on the printf.
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&file, 4, cx)));
    let dbg = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    until(&mut rig, "the breakpoint", move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none(), "{:?}", d.message());
            d.location().is_some_and(|l| l.1 == 4)
        })
    });
    assert!(dbg.read_with(&rig.cx, |d, _| d.location().unwrap().0.ends_with("hello.c")));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
}

const MACROS_CMAKE: &[u8] =
    b"cmake_minimum_required(VERSION 3.16)\nproject(macros CXX)\nadd_executable(app main.cpp)\n";
const LIB_H: &[u8] = b"#pragma once\n\ninline int twice(int x) { return 2 * x; }\n";
const MACROS_MAIN: &[u8] = b"#include \"lib.h\"

#define SQUARE(x) ((x) * (x))

int main() {
    int nine = SQUARE(3);
#ifdef NOT_DEFINED
    nine = twice(nine);
#endif
    return nine == 9 ? 0 : 1;
}
";

#[gpui_kit::test]
#[ignore = "needs clangd, cmake and a C++ compiler"]
fn an_include_opens_on_click_a_macro_shows_its_expansion_and_inactive_code_is_greyed(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton};
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", MACROS_CMAKE), ("main.cpp", MACROS_MAIN), ("lib.h", LIB_H)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let root = dunce::canonicalize(rig.project()).unwrap();
    let (main, lib) = (root.join("main.cpp"), root.join("lib.h"));
    wait_config(&mut rig, "cmake-application", "app");

    // clangd marks the #ifdef block as inactive code: a comment token in C-family files is drawn greyed out.
    let view = open_focused(&mut rig, &main);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let s = state.clone();
    until(&mut rig, "the inactive region", move |cx| {
        cx.executor().advance_clock(Duration::from_millis(700));
        s.read_with(cx, |s, _| {
            s.lsp().semantic_tokens_cache().iter().any(|(r, t)| r.start.line == 7 && t.as_ref() == "comment.inactive")
        })
    });
    let inactive: Vec<u32> = state.read_with(&rig.cx, |s, _| {
        let tokens = s.lsp().semantic_tokens_cache().iter();
        tokens.filter(|(_, t)| t.as_ref() == "comment.inactive").map(|(r, _)| r.start.line).collect()
    });
    assert!(inactive.iter().all(|l| (6..=8).contains(l)), "only the #ifdef block: {inactive:?}");

    // Show Macro Expansion on the use of SQUARE shows clangd's expansion.
    select_in(&mut rig, &view, "SQUARE(3)", 2, 0);
    let v = view.clone();
    ask_until(&mut rig, "the expansion", ide_gpui::lsp::ShowMacroExpansion, move |cx| {
        v.read_with(cx, |v, _| v.quick_doc().is_some_and(|(_, t)| t.contains("((3) * (3))")))
    });

    // Ctrl+click (Cmd+click on macOS) anywhere on the include's path opens the header.
    let at = text_of(&rig, &view).find("lib.h").unwrap() + 3;
    let modifiers = rig.cx.update(|_, cx| Modifiers::secondary_key(cx));
    let (ws, want) = (rig.ws.clone(), lib.clone());
    let mut clicked = Instant::now() - Duration::from_secs(60);
    until(&mut rig, "the header", move |cx| {
        if clicked.elapsed() > Duration::from_secs(3) {
            let point = state.read_with(cx, |s, _| s.range_to_bounds(&(at..at)).unwrap().center());
            cx.simulate_mouse_down(point, MouseButton::Left, modifiers);
            cx.simulate_mouse_up(point, MouseButton::Left, modifiers);
            clicked = Instant::now();
        }
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
}

const GEO_CMAKE: &[u8] =
    b"cmake_minimum_required(VERSION 3.16)\nproject(geo CXX)\nadd_executable(app main.cpp geo.cpp)\n";
const BOX_H: &[u8] = b"#pragma once

namespace geo {

class Box {
public:
    double area() const;
    double width() const;

private:
    double w_ = 1;
    double h_ = 2;
};

} // namespace geo
";
const BOX_CPP: &[u8] = b"#include \"geo.h\"\n\ndouble geo::Box::area() const { return w_ * h_; }\n";
const BOX_MAIN: &[u8] = b"#include \"geo.h\"\n\nint main() { return geo::Box().area() > 0 ? 0 : 1; }\n";

/// The rows of the open code action list.
fn action_titles(state: &Entity<gpui_kit::component::input::EditorState>, rig: &Rig) -> Vec<String> {
    state.read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect())
}

fn choose_action(rig: &mut Rig, state: &Entity<gpui_kit::component::input::EditorState>, title: &str) {
    let st = state.clone();
    until(rig, "the action list", move |cx| st.read_with(cx, |s, _| s.code_action_menu_state().open));
    let titles = action_titles(state, rig);
    let at = titles.iter().position(|t| t == title).unwrap_or_else(|| panic!("{title} not in {titles:?}"));
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
}

#[gpui_kit::test]
#[ignore = "needs clangd, cmake and a C++ compiler"]
fn create_definition_writes_the_missing_function_into_the_source_file_and_generate_writes_getters(
    cx: &mut TestAppContext,
) {
    let mut rig = cmake_project(
        cx,
        &[("CMakeLists.txt", GEO_CMAKE), ("geo.h", BOX_H), ("geo.cpp", BOX_CPP), ("main.cpp", BOX_MAIN)],
    );
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let root = dunce::canonicalize(rig.project()).unwrap();
    let (header, source) = (root.join("geo.h"), root.join("geo.cpp"));
    wait_config(&mut rig, "cmake-application", "app");

    // `width` is declared and defined nowhere; `area` is defined in geo.cpp.
    let view = open_focused(&mut rig, &header);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = wait_diagnostic(&mut rig, &header, "Function 'width' is declared but never defined");
    assert!(!diagnostics(&rig, &header).iter().any(|d| d.contains("'area'")), "{:?}", diagnostics(&rig, &header));

    // Its quick fixes: Create Definition writes it at the end of geo.cpp and puts the caret in its body.
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| {
        gpui_kit::AppContext::new(cx, |cx| ide_gpui::problems::ProblemsPanel::new(backend, intel, editors, cx))
    });
    let h = header.clone();
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.show_quick_fixes(h, at, cx)));
    let st = state.clone();
    until(&mut rig, "the fixes", move |cx| st.read_with(cx, |s, _| s.code_action_menu_state().open));
    let titles = action_titles(&state, &rig);
    assert_eq!(titles[..2], ["Create Definition", "Implement Inline"], "{titles:?}");
    choose_action(&mut rig, &state, "Create Definition");
    let ws = rig.ws.clone();
    let s = source.clone();
    until(&mut rig, "the definition", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| v.read(cx).path == s && v.read(cx).text(cx).contains("width"))
        })
    });
    let cpp = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    assert_eq!(
        text_of(&rig, &cpp),
        "#include \"geo.h\"\n\ndouble geo::Box::area() const { return w_ * h_; }\n\ndouble geo::Box::width() const {\n}\n"
    );
    assert_eq!(caret_line(&rig), Some((source.clone(), 6)), "the caret is in the new body");
    let (ws, h) = (rig.ws.clone(), header.clone());
    until(&mut rig, "the problem is gone", move |cx| {
        ws.read_with(cx, |w, cx| w.intel().read(cx).diagnostics_for(&h).iter().all(|d| !d.message.contains("'width'")))
    });

    // Generate › Getter… in the class: the chooser offers both fields, Space leaves one out, Enter writes the other.
    let view = open_focused(&mut rig, &header);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    select_in(&mut rig, &view, "double h_ = 2;", 14, 0);
    rig.cx.dispatch_action(ide_gpui::lsp::GenerateCode);
    choose_action(&mut rig, &state, "Getter\u{2026}");
    let v = view.clone();
    until(&mut rig, "the chooser", move |cx| v.read_with(cx, |v, _| v.offered_fields().is_some()));
    assert_eq!(
        view.read_with(&rig.cx, |v, _| v.offered_fields()),
        Some(vec![("w_".to_owned(), true), ("h_".to_owned(), true)])
    );
    rig.cx.simulate_keystrokes("down space enter");
    let text = text_of(&rig, &view);
    assert!(
        text.contains("    double h_ = 2;\n\npublic:\n    double getW() const {\n        return w_;\n    }\n};"),
        "{text}"
    );
    assert!(!text.contains("getH"), "{text}");
}

/// The text of `view` with `|` at the caret.
fn with_caret(rig: &Rig, view: &Entity<DocView>) -> String {
    view.read_with(&rig.cx, |v, cx| {
        let s = v.state.read(cx);
        let mut text = s.text().to_string();
        text.insert(s.cursor(), '|');
        text
    })
}

#[gpui_kit::test]
fn enter_after_a_doc_comment_opener_writes_the_functions_doxygen_stub(cx: &mut TestAppContext) {
    let header = b"#pragma once\n\n/**\nint add(int a, int b = 2);\n";
    let mut rig = rig_prepared(cx, &[("add.h", header)], false, |_| {});
    let file = rig.project().join("add.h");
    let view = open_focused(&mut rig, &file);
    select_in(&mut rig, &view, "/**", 3, 0);
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(
        with_caret(&rig, &view),
        "#pragma once\n\n/**\n * |\n * @param a\n * @param b\n * @return\n */\nint add(int a, int b = 2);\n"
    );
    rig.cx.simulate_input("Adds two numbers.");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(
        with_caret(&rig, &view),
        "#pragma once\n\n/**\n * Adds two numbers.\n * |\n * @param a\n * @param b\n * @return\n */\nint add(int a, int b = 2);\n",
        "Enter inside the comment continues its asterisks"
    );
}

/// Opens Settings at `page` and waits for the page's view `V`.
fn open_settings<V: 'static>(rig: &mut Rig, page: &str) -> Entity<V> {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| ide_gpui::settings::open(backend, Some(page), window, cx));
    until(rig, "the settings page", |cx| {
        cx.update(|window, cx| {
            window.refresh();
            ide_gpui::settings::pages::cmake::current::<V>(cx).is_some()
        })
    });
    rig.cx.update(|_, cx| ide_gpui::settings::pages::cmake::current::<V>(cx)).unwrap()
}

/// Settings › Apply, waiting until every edit is written.
fn apply_settings(rig: &mut Rig) {
    let view = rig.cx.update(|_, cx| ide_gpui::settings::dialog_view(cx)).expect("Settings is open");
    let draft = view.read_with(&rig.cx, |v, _| v.draft.clone());
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = ide_gpui::settings::Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the settings written", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true), "Apply wrote every edit");
}

fn redraw(rig: &mut Rig) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler"]
fn a_release_profile_added_in_settings_is_offered_by_the_switcher_and_configures_its_directory(
    cx: &mut TestAppContext,
) {
    use ide_gpui::settings::pages::cmake::{Edit, ProfilesView};
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", CMAKE), ("main.cpp", MAIN)]);
    let root = rig.project();
    wait_config(&mut rig, "cmake-application", "app");
    let page = open_settings::<ProfilesView>(&mut rig, "build.cmake");
    assert_eq!(rig.cx.update(|_, cx| page.read(cx).names(cx)), ["Debug"], "CLion's implicit profile");
    page.update_in(&mut rig.cx, |v, window, cx| v.act(Edit::Add, window, cx));
    redraw(&mut rig);
    page.update_in(&mut rig.cx, |v, window, cx| {
        v.type_field("name", "Release", window, cx);
        v.type_field("buildType", "Release", window, cx);
    });
    redraw(&mut rig);
    assert_eq!(rig.cx.update(|_, cx| page.read(cx).field("buildDir", cx)), "");
    apply_settings(&mut rig);
    let settings = std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap();
    assert!(settings.contains("name = \"Release\"") && settings.contains("buildType = \"Release\""), "{settings}");

    rig.cx.update(|window, cx| {
        use gpui_kit::component::WindowExt as _;
        window.close_dialog(cx)
    });
    rig.cx.run_until_parked();

    // The saved Debug profile is the active one now: its own directory is configured.
    let run = run(&rig);
    let r = run.clone();
    until(&mut rig, "the Debug targets", move |cx| {
        r.read_with(cx, |r, _| r.configs().iter().any(|c| c.name == "app" && c.command.contains("/cmake-build-debug/")))
    });
    click(&mut rig, "cmake-profile");
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    let b = bar.clone();
    until(&mut rig, "the profiles", move |cx| b.read_with(cx, |b, _| b.profile_names().is_some()));
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.profile_names().unwrap().to_vec()), ["Debug", "Release"]);
    click(&mut rig, "cmake-profile-1");
    let cache = root.join("cmake-build-release/CMakeCache.txt");
    until(&mut rig, "the Release configure", move |_| cache.is_file());
    let r = run.clone();
    until(&mut rig, "the Release targets", move |cx| {
        r.read_with(cx, |r, _| {
            r.configs().iter().any(|c| c.name == "app" && c.command.contains("/cmake-build-release/"))
        })
    });
    let text = std::fs::read_to_string(root.join("cmake-build-release/CMakeCache.txt")).unwrap();
    assert!(text.contains("CMAKE_BUILD_TYPE:STRING=Release"), "configured as Release");

    // A changed option of the active profile configures it again.
    let page = open_settings::<ProfilesView>(&mut rig, "build.cmake");
    page.update(&mut rig.cx, |v, cx| v.select(1, cx));
    redraw(&mut rig);
    page.update_in(&mut rig.cx, |v, window, cx| v.type_field("cmakeArgs", "-DEXTRA_FLAG=ON", window, cx));
    apply_settings(&mut rig);
    let cache = root.join("cmake-build-release/CMakeCache.txt");
    until(&mut rig, "the Release configure with the new option", move |_| {
        std::fs::read_to_string(&cache).is_ok_and(|t| t.contains("EXTRA_FLAG:UNINITIALIZED=ON"))
    });
}

#[gpui_kit::test]
fn a_profile_written_by_the_web_app_is_shown_and_kept_when_another_field_is_edited(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::cmake::ProfilesView;
    let web = b"[cmake]\nactiveProfile = \"Opt\"\n\n[[cmake.profiles]]\nname = \"Opt\"\nbuildType = \"RelWithDebInfo\"\n\
generator = \"Ninja\"\ncmakeArgs = [\"-DFOO=1\", \"-DNAME=a b\"]\nbuildDir = \"out/opt\"\nbuildArgs = []\nenabled = true\n\
toolchain = \"clang\"\n\n[cmake.profiles.env]\nCC = \"clang\"\n";
    let mut rig = rig_prepared(cx, &[("CMakeLists.txt", CMAKE), (".openidea/settings.toml", web)], false, |_| {});
    let root = rig.project();
    let before = std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap();
    let read = |root: &Path| -> toml::Value {
        toml::from_str(&std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap()).unwrap()
    };
    let page = open_settings::<ProfilesView>(&mut rig, "build.cmake");
    redraw(&mut rig);
    let field = |rig: &Rig, key: &str| page.read_with(&rig.cx, |v, cx| v.field(key, cx));
    assert_eq!(field(&rig, "name"), "Opt");
    assert_eq!(field(&rig, "generator"), "Ninja");
    assert_eq!(field(&rig, "cmakeArgs"), "-DFOO=1 \"-DNAME=a b\"");
    assert_eq!(field(&rig, "buildDir"), "out/opt");
    assert_eq!(field(&rig, "env"), "CC=clang");
    assert_eq!(
        std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap(),
        before,
        "reading writes nothing"
    );
    page.update_in(&mut rig.cx, |v, window, cx| v.type_field("buildArgs", "-j 4", window, cx));
    apply_settings(&mut rig);
    let mut want = read(&root);
    let profile = &mut want["cmake"]["profiles"][0];
    assert_eq!(profile["buildArgs"], toml::Value::Array(vec!["-j".into(), "4".into()]));
    profile.as_table_mut().unwrap().insert("buildArgs".into(), toml::Value::Array(vec![]));
    let was: toml::Value = toml::from_str(&before).unwrap();
    assert_eq!(want["cmake"]["profiles"], was["cmake"]["profiles"], "only the edited field changed");
    assert_eq!(want["cmake"]["activeProfile"], was["cmake"]["activeProfile"]);
}

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler"]
fn the_toolchains_page_shows_each_tools_executable_and_saves_a_new_toolchain_for_the_ide(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::cmake::{Edit, ToolchainsView};
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", CMAKE), ("main.cpp", MAIN)]);
    let page = open_settings::<ToolchainsView>(&mut rig, "build.toolchains");
    let p = page.clone();
    until(&mut rig, "the tools checked", move |cx| {
        cx.update(|window, _| window.refresh());
        p.read_with(cx, |v, _| v.checked().is_some())
    });
    let checked = page.read_with(&rig.cx, |v, _| v.checked().cloned().unwrap());
    let cmake = &checked["cmake"];
    assert!(
        cmake.problem.is_none() && cmake.version.as_deref().unwrap_or_default().contains("cmake version"),
        "{cmake:?}"
    );
    assert!(checked["cxxCompiler"].path.is_some(), "{checked:?}");
    page.update_in(&mut rig.cx, |v, window, cx| v.act(Edit::Add, window, cx));
    redraw(&mut rig);
    apply_settings(&mut rig);
    let global = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(global.contains("name = \"Default\"") && global.contains("name = \"Default 2\""), "{global}");
    assert!(!rig.project().join(".openidea/settings.toml").exists(), "toolchains belong to the IDE, not the project");
}

/// A Docker toolchain has an image and `docker run` options, and no debugger.
#[gpui_kit::test]
fn a_docker_toolchain_is_set_up_with_its_image(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::cmake::ToolchainsView;
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", CMAKE), ("main.cpp", MAIN)]);
    let page = open_settings::<ToolchainsView>(&mut rig, "build.toolchains");
    assert!(rig.cx.debug_bounds("toolchain-debugger").is_some() && rig.cx.debug_bounds("toolchain-image").is_none());
    page.update(&mut rig.cx, |v, cx| v.update_toolchain(|t| t["kind"] = "docker".into(), cx));
    redraw(&mut rig);
    assert!(rig.cx.debug_bounds("toolchain-debugger").is_none());
    let p = page.clone();
    until(&mut rig, "the toolchain without an image", move |cx| {
        cx.update(|window, _| window.refresh());
        p.read_with(cx, |v, _| {
            let problem = v.checked().and_then(|c| c["cmake"].problem.clone());
            problem.is_some_and(|p| p.contains("has no Docker image"))
        })
    });
    let image = rig.cx.debug_bounds("toolchain-image").expect("the image field").center();
    rig.cx.simulate_click(image, gpui_kit::Modifiers::none());
    rig.cx.simulate_input("gcc:14");
    redraw(&mut rig);
    apply_settings(&mut rig);
    let global = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(global.contains("kind = \"docker\"") && global.contains("image = \"gcc:14\""), "{global}");
}

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler"]
fn new_cpp_class_writes_a_header_and_a_source_that_compiles(cx: &mut TestAppContext) {
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", CMAKE), ("main.cpp", MAIN)]);
    let root = rig.project();
    let cpp = ide_gpui::newfile::TEMPLATES.iter().position(|t| t.name == "C/C++ File").unwrap();
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.cx.update(|window, cx| tree.update(cx, |t, cx| t.new_from_template(cpp, 0, window, cx)));
    let input = tree.read_with(&rig.cx, |t, _| t.inline_input()).expect("the name editor");
    rig.cx.update(|window, cx| input.update(cx, |s, cx| s.set_value("Point".to_owned(), window, cx)));
    rig.cx.simulate_keystrokes("enter");
    let source = root.join("Point.cpp");
    until(&mut rig, "the class files", |_| source.is_file());
    let header = std::fs::read_to_string(root.join("Point.h")).unwrap();
    assert_eq!(header, "#pragma once\n\nclass Point {\n\n};\n");
    assert_eq!(std::fs::read_to_string(&source).unwrap(), "#include \"Point.h\"\n");
    let status = std::process::Command::new("c++")
        .args(["-c", "Point.cpp", "-o", "Point.o"])
        .current_dir(&root)
        .status()
        .expect("c++ on PATH");
    assert!(status.success(), "Point.cpp compiles");
}

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler"]
fn a_cpp_executable_from_the_new_project_generator_opens_configured_and_prints_hello_world(cx: &mut TestAppContext) {
    let made = tempfile::tempdir().unwrap();
    let request = ide_scaffold::CreateRequest {
        generator: "cpp".into(),
        location: made.path().to_path_buf().into(),
        name: "hello".into(),
        git: false,
        values: [("lang", "cpp"), ("kind", "executable"), ("cxx", "20")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        tool_dirs: Vec::new(),
    };
    let dir = ide_scaffold::create(&request, &ide_core::CancellationToken::new(), &|_| {}).expect("the project");
    let files: Vec<(String, Vec<u8>)> = ["CMakeLists.txt", "src/main.cpp", ".gitignore"]
        .into_iter()
        .map(|f| (f.to_owned(), std::fs::read(dir.join(f)).unwrap_or_else(|e| panic!("{f}: {e}"))))
        .collect();
    let files: Vec<(&str, &[u8])> = files.iter().map(|(f, b)| (f.as_str(), b.as_slice())).collect();
    let mut rig = cmake_project(cx, &files);
    let hello = wait_config(&mut rig, "cmake-application", "hello");
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(hello.clone(), cx)));
    let r = run.clone();
    until(&mut rig, "Hello, World!", |cx| {
        r.read_with(cx, |r, cx| {
            (0..r.tab_count()).any(|t| r.view(t).is_some_and(|v| v.read(cx).text().contains("Hello, World!")))
        })
    });
}

#[gpui_kit::test]
#[ignore = "needs make and a C compiler"]
fn build_project_on_a_makefile_project_shows_its_error_and_generates_a_compilation_database(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("Makefile", b"all:\n\t$(MAKE) -C lib\n"),
        ("lib/Makefile", b"CFLAGS = -I../include\nutil.o: util.c\n\t$(CC) $(CFLAGS) -c util.c\n"),
        ("include/util.h", b"int twice(int x);\n"),
        ("lib/util.c", b"#include \"util.h\"\nint twice(int x) {\n    return 2 * x\n}\n"),
    ];
    let mut rig = cmake_project(cx, files);
    let root = rig.project();
    wait_config(&mut rig, "make", "make all");

    // Build Project runs make; the error of the make it recursed into points at lib/util.c.
    rig.cx.dispatch_action(ide_gpui::menus::BuildProject);
    let outcome = wait_build(&mut rig);
    assert!(outcome.contains("error"), "{outcome}");
    let b = build(&rig);
    let files: Vec<_> = b.read_with(&rig.cx, |b, _| b.messages().iter().filter_map(|m| m.path.clone()).collect());
    let util = root.join("lib/util.c").canonicalize().unwrap();
    assert!(files.iter().any(|f| f.0.canonicalize().is_ok_and(|f| f == util)), "{files:?}");

    // Build › Generate Compilation Database records the compilation for clangd, building nothing.
    rig.cx.dispatch_action(ide_gpui::menus::GenerateCompilationDatabase);
    let database = root.join("compile_commands.json");
    until(&mut rig, "the compilation database", |_| database.is_file());
    let text = std::fs::read_to_string(&database).unwrap();
    assert!(text.contains("util.c") && text.contains("-I../include"), "{text}");
    assert!(!root.join("lib/util.o").exists());
}

const MESON: &[u8] = b"project('hello', 'c')\nexe = executable('hello', 'main.c')\ntest('passes', exe)\n\
test('fails', executable('check', 'check.c'))\n";

#[gpui_kit::test]
#[ignore = "needs meson, ninja and a C compiler"]
fn a_meson_project_sets_itself_up_and_its_executable_runs_and_its_tests_fill_the_tree(cx: &mut TestAppContext) {
    use ide_gpui::testtree::Status::{Failed, Passed};
    let files: &[(&str, &[u8])] = &[
        ("meson.build", MESON),
        ("main.c", b"#include <stdio.h>\nint main(void) { puts(\"hello from meson\"); return 0; }\n"),
        ("check.c", b"#include <stdio.h>\nint main(void) { fputs(\"check.c:2: expected 2\\n\", stderr); return 1; }\n"),
    ];
    let mut rig = cmake_project(cx, files);
    let root = rig.project();
    // Opening the project runs `meson setup build` by itself; the executables show up when it is done.
    let app = wait_config(&mut rig, "meson-application", "hello");
    assert!(root.join("build/compile_commands.json").is_file(), "meson wrote the database clangd reads");
    assert_eq!(app.debug_adapter.as_deref(), Some("lldb-dap"));
    let tab = run_to_end(&mut rig, app);
    assert!(run_text(&rig, tab).contains("hello from meson"), "{}", run_text(&rig, tab));

    let test = wait_config(&mut rig, "meson", "Meson Test");
    let tab = run_to_end(&mut rig, test);
    let panel = panel_of(&rig, tab);
    let p = panel.clone();
    until(&mut rig, "the meson test results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let state = |names: &[&str]| panel.read_with(&rig.cx, |p, _| p.state_of(&path(names)));
    assert_eq!(state(&["hello", "passes"]), Some(Passed));
    assert_eq!(state(&["hello", "fails"]), Some(Failed));
}

const LOW_CMAKE: &[u8] = b"cmake_minimum_required(VERSION 3.16)\nproject(low CXX)\nadd_executable(app main.cpp)\n";
const LOW_MAIN: &[u8] = b"#include <cstdio>
#include <cstring>

static unsigned hash(const char *s) {
    unsigned h = 5381;
    while (*s) h = h * 33 + (unsigned char)*s++;
    return h;
}

int main() {
    char buf[32] = \"hello memory\";
    volatile int counter = 0;
    std::strcpy(buf, \"HELLO\");
    counter = 7;
    unsigned h = hash(buf);
    std::printf(\"%s %d %u\\n\", buf, counter, h);
    return 0;
}
";

/// The Memory and Disassembly tabs, Step Over Instruction, a function (symbolic) breakpoint and, where the adapter
/// has data breakpoints, a write watchpoint, on a C++ program under lldb-dap or GDB.
fn low_level_debugging(cx: &mut TestAppContext, gdb: Option<&str>) {
    use ide_gpui::debug::{DebugTab, Debugger};
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", LOW_CMAKE), ("main.cpp", LOW_MAIN)]);
    let main = dunce::canonicalize(rig.project()).unwrap().join("main.cpp");
    let mut app = wait_config(&mut rig, "cmake-application", "app");
    if let Some(gdb) = gdb {
        app.extras.params.insert("debugger".into(), gdb.into());
    }
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.toggle(&main, 12, cx);
            b.add_function("hash", cx);
        })
    });
    let dbg: Entity<Debugger> = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(app), cx)));
    let d = dbg.clone();
    until(&mut rig, "the stop before the copy", move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none(), "{:?}", d.message());
            d.is_stopped() && d.variable_rows().iter().any(|v| v.1 == "counter")
        })
    });
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.location()), Some((main.clone(), 12)));
    let caps = dbg.read_with(&rig.cx, |d, _| d.caps());
    println!("capabilities: {caps:?}");
    assert!(caps.read_memory && caps.disassemble && caps.instruction_stepping && caps.function_breakpoints);

    // Memory: the buffer from its first element's address (GDB gives references to pointers only), read again at
    // the next stop with the bytes the copy wrote.
    let starts = |d: &Debugger, bytes: &[u8]| d.memory.block.as_ref().is_some_and(|b| b.data.starts_with(bytes));
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.show_tab(DebugTab::Memory, cx);
            d.show_memory_at("&buf[0]".into(), cx);
        })
    });
    let d = dbg.clone();
    until(&mut rig, "the bytes of buf", move |cx| d.read_with(cx, |d, _| starts(d, b"hello memory")));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.step(ide_dap::StepKind::Over, cx)));
    let d = dbg.clone();
    until(&mut rig, "the copied bytes", move |cx| {
        d.read_with(cx, |d, _| d.location().is_some_and(|l| l.1 == 13) && starts(d, b"HELLO\0memory"))
    });

    // A write watchpoint on `counter` stops right after the assignment.
    if caps.data_breakpoints {
        let path =
            dbg.read_with(&rig.cx, |d, _| d.current_rows().into_iter().find(|r| r.name == "counter").unwrap().path);
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.add_watchpoint(path, "write", cx)));
        let b = bps.clone();
        until(&mut rig, "the watchpoint", move |cx| b.read_with(cx, |b, _| !b.watchpoints().is_empty()));
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
        let d = dbg.clone();
        until(&mut rig, "the stop after the write", move |cx| {
            d.read_with(cx, |d, _| {
                d.is_stopped()
                    && d.location().is_some_and(|l| (13..=14).contains(&l.1))
                    && d.variable_rows().iter().any(|v| v.1 == "counter" && v.2 == "7")
            })
        });
        rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.remove_watchpoint(0, cx)));
    } else {
        println!("no data breakpoints: the watchpoint is not offered");
    }

    // The function breakpoint stops in `hash`.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    until(&mut rig, "the stop in hash", move |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.frames().first().is_some_and(|f| f.0.contains("hash")))
    });
    let line = dbg.read_with(&rig.cx, |d, _| d.location().unwrap().1);
    assert!((3..=5).contains(&line), "stopped at the start of hash, not on line {line}");

    // Disassembly: the pc's row, and Step Over Instruction moves the pc by one instruction.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.show_tab(DebugTab::Disassembly, cx)));
    let d = dbg.clone();
    until(&mut rig, "the instructions", move |cx| d.read_with(cx, |d, _| d.disassembly.pc_row().is_some()));
    let (row, pc) = dbg.read_with(&rig.cx, |d, _| (d.disassembly.pc_row().unwrap(), d.disassembly.pc.clone()));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.step_instruction(ide_dap::StepKind::Over, cx)));
    let (d, before) = (dbg.clone(), pc.clone());
    until(&mut rig, "the next instruction", move |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.disassembly.pc != before && d.disassembly.pc_row().is_some())
    });
    let next = dbg.read_with(&rig.cx, |d, _| d.disassembly.pc_row().unwrap());
    println!("pc {pc:?}: row {row} -> {next}");
    assert!(next > row, "the pc moved down the listing");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    until(&mut rig, "the end", move |cx| d.read_with(cx, |d, _| !d.is_live()));
}

#[gpui_kit::test]
#[ignore = "needs cmake, a C++ compiler and lldb-dap"]
fn memory_disassembly_and_symbolic_breakpoints_work_with_lldb_dap(cx: &mut TestAppContext) {
    low_level_debugging(cx, None);
}

#[gpui_kit::test]
#[ignore = "needs cmake, a C++ compiler and GDB 14 or later"]
fn memory_disassembly_and_symbolic_breakpoints_work_with_gdb(cx: &mut TestAppContext) {
    let gdb = ide_dap::adapter::resolve_binary("gdb", Path::new("/")).expect("gdb");
    low_level_debugging(cx, Some(&gdb.to_string_lossy()));
}

const LEAK_MAIN: &[u8] = b"#include <cstdlib>
#include <cstdio>

static int *leak() {
    int *block = static_cast<int *>(std::malloc(4 * sizeof(int)));
    block[0] = 1;
    return block;
}

int main() {
    int *kept = leak();
    std::printf(\"%d\\n\", kept[0]);
    return 0;
}
";

#[gpui_kit::test]
#[ignore = "needs cmake, a C++ compiler and valgrind"]
fn run_with_valgrind_memcheck_lists_a_definite_leak_whose_frame_opens_the_malloc_line(cx: &mut TestAppContext) {
    use ide_gpui::sanitizers::Sanitizer;
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", LOW_CMAKE), ("main.cpp", LEAK_MAIN)]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let main = dunce::canonicalize(rig.project()).unwrap().join("main.cpp");
    let app = wait_config(&mut rig, "cmake-application", "app");
    let run = run(&rig);
    rig.cx.update(|_, cx| {
        run.update(cx, |r, cx| {
            r.select(&app.id, cx);
            r.run_with_valgrind(cx);
        })
    });
    let r = run.clone();
    let mut tab = None;
    until(&mut rig, "the run under Memcheck to end", |cx| {
        r.read_with(cx, |r, _| {
            tab = (0..r.tab_count()).find(|&t| r.tab_name(t) == Some("app (Valgrind Memcheck)"));
            tab.is_some_and(|t| r.exit_code(t).is_some())
        })
    });
    let tab = tab.unwrap();
    let text = run_text(&rig, tab);
    assert!(text.contains("valgrind") && text.contains("--xml=yes"), "{text}");
    let panel = run.read_with(&rig.cx, |r, _| r.sanitizers(tab).unwrap().clone());
    let reports = panel.read_with(&rig.cx, |p, _| p.reports());
    let leak =
        reports.iter().position(|r| r.title.contains("definitely lost")).unwrap_or_else(|| panic!("{reports:#?}"));
    assert!(reports.iter().all(|r| r.sanitizer == Sanitizer::Valgrind));
    assert_eq!(reports[leak].summary.as_deref(), Some("Leak_DefinitelyLost"));
    let top = reports[leak].top_frame().unwrap();
    assert_eq!((top.function.as_str(), top.line), ("leak()", Some(5)), "{:#?}", reports[leak]);
    assert!(run.read_with(&rig.cx, |r, _| r.shows_sanitizers(tab)), "the report shows by itself");

    // The pane is Memcheck's, and a double click on the leak opens the malloc line.
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx)));
    rig.cx.update(|window, cx| _ = window.draw(cx));
    assert!(rig.cx.debug_bounds("run-pane-sanitizers").is_some());
    double_click(&mut rig, format!("san-report-{leak}"));
    let (ws, m) = (rig.ws.clone(), main.clone());
    until(&mut rig, "the malloc line", move |cx| caret_in(&ws, cx) == Some((m.clone(), 5)));
}

const CRASH_C: &str = "#include <stdio.h>
static int divide(int a, int b) {
    int *p = 0;
    if (b == 0) *p = a;
    return a / b;
}
int main(void) {
    int value = 42;
    printf(\"%d\\n\", divide(value, 0));
    return 0;
}
";

/// A typed configuration of `kind` with `params`, as the Run/Debug Configurations form saves it.
fn typed(kind: &str, params: &[(&str, &str)]) -> RunConfig {
    let ty = ide_gpui::runtypes::type_for(kind).unwrap();
    let mut q = ty.new_params();
    q.extend(params.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
    let blank = RunConfig {
        id: format!("user:{kind}"),
        name: kind.into(),
        kind: kind.into(),
        command: String::new(),
        args: Vec::new(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    ty.apply(blank, q)
}

#[gpui_kit::test]
#[ignore = "needs a C compiler, gdb (to write the dump) and lldb-dap"]
fn a_core_dump_opens_stopped_at_the_crash_with_its_locals(cx: &mut TestAppContext) {
    use ide_gpui::debug::Debugger;
    let mut rig = cmake_project(cx, &[("crash.c", CRASH_C.as_bytes())]);
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let built =
        std::process::Command::new("cc").args(["-g", "-O0", "-o", "crash", "crash.c"]).current_dir(&dir).status();
    assert!(built.unwrap().success());
    // GDB writes the dump whatever the machine's core_pattern says.
    let dumped = std::process::Command::new("gdb")
        .args(["-batch", "-ex", "run", "-ex", "generate-core-file crash.core", "./crash"])
        .current_dir(&dir)
        .output()
        .unwrap();
    assert!(dir.join("crash.core").is_file(), "{}", String::from_utf8_lossy(&dumped.stdout));

    let config = typed("core-dump", &[("coreFile", "crash.core"), ("program", "crash")]);
    let dbg: Entity<Debugger> = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    until(&mut rig, "the crash", move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none(), "{:?}", d.message());
            d.is_stopped() && d.variable_rows().iter().any(|v| v.1 == "b")
        })
    });
    let (location, frames, vars) = dbg.read_with(&rig.cx, |d, _| (d.location(), d.frames(), d.variable_rows()));
    assert_eq!(location, Some((dir.join("crash.c"), 3)), "the faulting line of divide");
    assert!(frames[0].0.contains("divide") && frames.iter().any(|f| f.0.contains("main")), "{frames:?}");
    let value = |name: &str| vars.iter().find(|v| v.1 == name).map(|v| v.2.clone());
    assert_eq!((value("a").as_deref(), value("b").as_deref()), (Some("42"), Some("0")), "{vars:?}");
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    until(&mut rig, "the end", move |cx| d.read_with(cx, |d, _| !d.is_live()));
}

const REMOTE_C: &str = "#include <stdio.h>
int work(int n) {
    int total = 0;
    for (int i = 0; i < n; i++) total += i;
    return total;
}
int main(void) {
    printf(\"%d\\n\", work(10));
    return 0;
}
";

/// Remote Debug of a program a gdbserver (`server`: its command before the address) runs, with `debugger`.
fn remote_debug(cx: &mut TestAppContext, server: &[&str], debugger: &str) {
    use ide_gpui::debug::Debugger;
    let mut rig = cmake_project(cx, &[("remote.c", REMOTE_C.as_bytes())]);
    let dir = dunce::canonicalize(rig.project()).unwrap();
    let built =
        std::process::Command::new("cc").args(["-g", "-O0", "-o", "remote", "remote.c"]).current_dir(&dir).status();
    assert!(built.unwrap().success());
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let mut gdbserver = std::process::Command::new(server[0])
        .args(&server[1..])
        .arg(format!("127.0.0.1:{port}"))
        .arg("./remote")
        .current_dir(&dir)
        .spawn()
        .unwrap();
    let start = Instant::now();
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(start.elapsed() < Duration::from_secs(10), "the server listens");
        std::thread::sleep(Duration::from_millis(50));
    }
    // The probe connection ended lldb-server's wait; gdbserver keeps listening. Start lldb-server again.
    if server[0].contains("lldb-server") {
        gdbserver.kill().ok();
        gdbserver.wait().ok();
        gdbserver = std::process::Command::new(server[0])
            .args(&server[1..])
            .arg(format!("127.0.0.1:{port}"))
            .arg("./remote")
            .current_dir(&dir)
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
    }

    let source = dir.join("remote.c");
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.toggle(&source, 3, cx)));
    let target = format!("127.0.0.1:{port}");
    let config = typed("remote-debug", &[("debugger", debugger), ("target", &target), ("program", "remote")]);
    assert_eq!(config.debug_adapter.as_deref(), Some(debugger));
    let dbg: Entity<Debugger> = rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone());
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    // GDB stops once it has connected; LLDB goes on to the breakpoint.
    let at_breakpoint = |d: &Debugger| d.location().is_some_and(|l| l.1 == 3);
    let d = dbg.clone();
    until(&mut rig, "the connection", move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none(), "{:?}", d.message());
            d.is_stopped() && !d.frames().is_empty()
        })
    });
    if !dbg.read_with(&rig.cx, |d, _| at_breakpoint(d)) {
        rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    }
    let d = dbg.clone();
    until(&mut rig, "the breakpoint in work", move |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && at_breakpoint(d) && d.variable_rows().iter().any(|v| v.1 == "total"))
    });
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.location()), Some((source.clone(), 3)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.stop(cx)));
    let d = dbg.clone();
    until(&mut rig, "the end", move |cx| d.read_with(cx, |d, _| !d.is_live()));
    gdbserver.kill().ok();
    gdbserver.wait().ok();
}

#[gpui_kit::test]
#[ignore = "needs a C compiler, gdbserver and gdb 14 or later"]
fn remote_debug_with_gdb_stops_at_a_breakpoint_of_the_program_gdbserver_runs(cx: &mut TestAppContext) {
    remote_debug(cx, &["gdbserver"], "gdb");
}

#[gpui_kit::test]
#[ignore = "needs a C compiler, lldb-server and lldb-dap"]
fn remote_debug_with_lldb_stops_at_a_breakpoint_of_the_program_lldb_server_runs(cx: &mut TestAppContext) {
    let server = ["lldb-server", "lldb-server-20"]
        .into_iter()
        .find(|s| ide_dap::adapter::resolve_binary(s, Path::new("/")).is_some());
    remote_debug(cx, &[server.expect("lldb-server"), "gdbserver"], "lldb-dap");
}

#[gpui_kit::test]
#[ignore = "needs cmake and a C++ compiler"]
fn cmake_install_preview_preserves_a_prefix_with_spaces(cx: &mut TestAppContext) {
    let source = b"cmake_minimum_required(VERSION 3.16)\nproject(demo CXX)\nadd_executable(app main.cpp)\ninstall(FILES main.cpp DESTINATION share)\n";
    let mut rig = cmake_project(cx, &[("CMakeLists.txt", source), ("main.cpp", MAIN)]);
    wait_config(&mut rig, "cmake-application", "app");
    wait_config(&mut rig, "cmake", "CMake Install");
    let prefix = rig.dir.path().join("prefix with spaces");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.run_until_parked();
    rig.cx.update(|window, cx| window.dispatch_action(Box::new(ide_gpui::menus::InstallCMake), cx));
    until(&mut rig, "CMake Install", |cx| overlay.read_with(cx, |o, _| o.title() == Some("CMake Install")));
    let input = overlay.read_with(&rig.cx, |o, _| o.input().cloned().unwrap());
    rig.cx.update(|window, cx| {
        input.update(cx, |f, cx| f.set_value(prefix.display().to_string(), window, cx));
        overlay.update(cx, |o, cx| o.choose("Save and Install", window, cx));
    });
    let artifact = prefix.join("share/main.cpp");
    until(&mut rig, "the installed source", |_| artifact.is_file());
    assert_eq!(std::fs::read(artifact).unwrap(), MAIN);
    let run = run(&rig);
    until(&mut rig, "a saved prefix argument", |cx| {
        run.read_with(cx, |r, _| {
            r.configs()
                .iter()
                .any(|c| !c.detected && c.args.windows(2).any(|p| p[0] == "--prefix" && Path::new(&p[1]) == prefix))
        })
    });
}
