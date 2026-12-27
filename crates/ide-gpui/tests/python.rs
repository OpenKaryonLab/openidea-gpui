//! Python with the real tools: the project interpreter of the status bar against basedpyright, and
//! gutter run targets through pytest and unittest, the test trees of pytest, unittest and doctest,
//! debug sessions through debugpy, the editor's code intelligence through basedpyright and Ruff, run
//! configurations on the project interpreter, new environments made with venv and uv, the Python
//! Packages tool window installing through pip and uv, the Python Console, stub markers and the type hierarchy,
//! the Plots tool window and New Python Project.
//!
//! Needs `python3` (with `venv`, `pytest` and `debugpy`), `uv`, and `basedpyright-langserver` on PATH; the tests that use them are ignored by default:
//! `cargo test -p ide-gpui --test python -- --ignored --test-threads 1`.

mod common;

use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use common::{Rig, rig_prepared};
use gpui_kit::{Entity, Focusable as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use ide_gpui::debug::Debugger;
use ide_gpui::editor::DocView;
use ide_gpui::python::Interpreters;
use ide_gpui::run::Run;
use ide_gpui::targets::{self, Kind};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;

/// A virtualenv at `dir` without pip (fast); `module` is installed into its site-packages when given.
fn venv(dir: &Path, module: Option<&str>) -> PathBuf {
    venv_with(dir, module, false)
}

/// `venv`, seeing the system's packages (pytest) when `system` is set.
fn venv_with(dir: &Path, module: Option<&str>, system: bool) -> PathBuf {
    let mut command = Command::new("python3");
    command.args(["-m", "venv", "--without-pip"]);
    if system {
        command.arg("--system-site-packages");
    }
    let ok = command.arg(dir).status().unwrap().success();
    assert!(ok, "python3 -m venv {}", dir.display());
    if let Some(module) = module {
        let lib = std::fs::read_dir(dir.join("lib")).unwrap().next().unwrap().unwrap().path();
        let package = lib.join("site-packages").join(module);
        std::fs::create_dir_all(&package).unwrap();
        std::fs::write(package.join("__init__.py"), "def greet() -> str:\n    return 'hi'\n").unwrap();
    }
    dir.join("bin/python")
}

fn interpreters(rig: &Rig) -> Entity<Interpreters> {
    rig.ws.read_with(&rig.cx, |w, cx| w.status_bar().read(cx).interpreters().clone())
}

fn label(rig: &Rig, python: &Entity<Interpreters>) -> Option<String> {
    python.read_with(&rig.cx, |p, _| p.status().map(|s| s.label(&p.hidden())))
}

fn unresolved(rig: &Rig, file: &Path) -> bool {
    rig.ws.read_with(&rig.cx, |w, cx| {
        w.intel().read(cx).diagnostics_for(file).iter().any(|d| d.message.contains("\"fancylib\""))
    })
}

fn settle(rig: &mut Rig, python: &Entity<Interpreters>) {
    let p = python.clone();
    // A file event puts the request off by a timer, which fires only while the test clock runs.
    rig.until_clocked("the interpreter status", move |cx| p.read_with(cx, |p, _| !p.busy() && p.status().is_some()));
}

#[gpui_kit::test]
#[ignore = "needs python3 and basedpyright-langserver"]
fn the_chosen_interpreter_reaches_basedpyright_and_a_vanished_one_is_invalid(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"demo\"\nversion = \"0\"\n"),
        ("main.py", b"import fancylib\n\nfancylib.greet()\ncount: int = \"three\"\n"),
    ];
    let mut other = None;
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv(&project.join(".venv"), None);
        other = Some(venv(&project.join("envs/with-lib"), Some("fancylib")));
    });
    let other = other.unwrap();
    rig.trust();
    let python = interpreters(&rig);
    let root = rig.project();
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.sync(Some(&root), true, cx)));
    settle(&mut rig, &python);
    let first = label(&rig, &python).unwrap();
    assert!(first.starts_with("Python 3"), "the project venv is detected: {first}");
    let current = python.read_with(&rig.cx, |p, _| p.status().unwrap().python.clone()).unwrap();
    assert_eq!(current, root.join(".venv/bin/python"));

    let main = root.join("main.py");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(main.clone(), None, window, cx)));
    let m = main.clone();
    let ws = rig.ws.clone();
    rig.until("the unresolved import and the type error", move |cx| {
        ws.read_with(cx, |w, cx| {
            let list = w.intel().read(cx).diagnostics_for(&m);
            list.iter().any(|d| d.message.contains("\"fancylib\"")) && list.len() >= 2
        })
    });
    let before = rig.ws.read_with(&rig.cx, |w, cx| w.intel().read(cx).diagnostics_for(&main));
    eprintln!("diagnostics on .venv: {:?}", before.iter().map(|d| &d.message).collect::<Vec<_>>());

    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.select(other.clone(), cx)));
    let settings = root.join(".openidea/settings.toml");
    rig.until("the setting", |_| {
        std::fs::read_to_string(&settings).is_ok_and(|s| s.contains("envs/with-lib/bin/python"))
    });
    let p = python.clone();
    rig.until("the label follows", move |cx| {
        p.read_with(cx, |p, _| p.status().and_then(|s| s.python.clone()))
            .is_some_and(|py| py.ends_with("envs/with-lib/bin/python"))
    });
    let m = main.clone();
    let ws = rig.ws.clone();
    // The type error stays: the new server has analysed the file, and only the import is gone.
    rig.until("the import resolves on the new interpreter", move |cx| {
        ws.read_with(cx, |w, cx| {
            let list = w.intel().read(cx).diagnostics_for(&m);
            list.iter().any(|d| d.message.contains("\"Literal['three']\"") || d.message.contains("\"str\""))
                && !list.iter().any(|d| d.message.contains("\"fancylib\""))
        })
    });
    assert!(!unresolved(&rig, &main));

    // The chosen interpreter is uninstalled: the item says so instead of naming another one.
    std::fs::remove_dir_all(root.join("envs")).unwrap();
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.refresh(cx)));
    let p = python.clone();
    rig.until("the invalid interpreter", move |cx| {
        p.read_with(cx, |p, _| !p.busy() && p.status().is_some_and(|s| s.invalid()))
    });
    assert_eq!(label(&rig, &python).as_deref(), Some("Invalid interpreter"));
}

fn run(rig: &Rig) -> Entity<Run> {
    rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone())
}

/// Runs the gutter configuration of the target named `name` in `rel` and returns the console text once it exits.
fn run_target(rig: &mut Rig, rel: &str, name: &str, tab: usize) -> (ide_run::RunConfig, String) {
    let file = rig.project().join(rel);
    let text = std::fs::read_to_string(&file).unwrap();
    let found = targets::find(rel, &text);
    let target = found.iter().find(|t| t.name == name).unwrap_or_else(|| panic!("no target {name} in {found:?}"));
    let config = targets::config(target, &file, rel).unwrap();
    let run = run(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    let r = run.clone();
    rig.until("the run to end", move |cx| r.read_with(cx, |r, _| r.exit_code(tab).is_some()));
    let out = run.read_with(&rig.cx, |r, cx| r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default());
    (config, out)
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest"]
fn gutter_targets_run_exactly_one_test_on_the_project_interpreter(cx: &mut TestAppContext) {
    let pytest = b"class TestCalc:\n    def test_add(self):\n        assert 1 + 1 == 2\n\n    def test_add_negative(self):\n        assert -1 + -1 == -2\n\n\ndef test_add():\n    assert True\n";
    let unittest = b"import unittest\n\n\nclass StockTest(unittest.TestCase):\n    def test_take(self):\n        self.assertEqual(2, 2)\n\n    def test_take_more(self):\n        self.assertEqual(3, 3)\n";
    let conftest =
        b"import sys\n\n\ndef pytest_report_header():\n    return 'in-venv=' + str(sys.prefix.endswith('.venv'))\n";
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("tests/__init__.py", b""),
        ("tests/conftest.py", conftest),
        ("tests/test_calc.py", pytest),
        ("tests/test_stock.py", unittest),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();

    let (config, out) = run_target(&mut rig, "tests/test_calc.py", "TestCalc.test_add", 0);
    assert_eq!(config.args, ["-m", "pytest", "tests/test_calc.py::TestCalc::test_add"]);
    assert!(out.contains("1 passed"), "one test, not `-k test_add`'s three: {out}");
    assert!(out.contains("in-venv=True"), "the project interpreter runs it: {out}");

    let (_, out) = run_target(&mut rig, "tests/test_calc.py", "test_add", 1);
    assert!(out.contains("1 passed"), "the top-level test alone: {out}");

    let (config, out) = run_target(&mut rig, "tests/test_stock.py", "StockTest.test_take", 2);
    assert_eq!((config.kind.as_str(), config.args[2].as_str()), ("unittest", "tests.test_stock.StockTest.test_take"));
    assert!(out.contains("Ran 1 test") && out.contains("OK"), "{out}");

    let suite = targets::find("tests/test_calc.py", std::str::from_utf8(pytest).unwrap());
    assert_eq!(suite.iter().filter(|t| t.kind == Kind::Suite).count(), 1);
}

const APP: &str = "import sys


def total(n):
    acc = 0
    for i in range(n):
        acc += i * 2
    return acc


def risky():
    try:
        raise ValueError(\"caught here\")
    except ValueError:
        return \"recovered\"


if __name__ == \"__main__\":
    print(\"total=\" + str(total(5)))
    print(risky())
    sys.exit(7)
";

/// 0-based lines of `APP`.
const ACC_LINE: u32 = 6;
const RAISE_LINE: u32 = 12;
const EXIT_LINE: u32 = 20;

fn debugger(rig: &Rig) -> Entity<Debugger> {
    rig.ws.read_with(&rig.cx, |w, _| w.debugger().clone())
}

fn breakpoint(rig: &mut Rig, file: &Path, line: u32, condition: Option<&str>) {
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    let condition = condition.map(str::to_owned);
    rig.cx.update(|_, cx| {
        bps.update(cx, |b, cx| {
            b.toggle(file, line, cx);
            if condition.is_some() {
                b.update(file, line, |bp| bp.condition = condition.clone(), cx);
            }
        })
    });
}

fn value(d: &Debugger, name: &str) -> Option<String> {
    d.variable_rows().into_iter().find(|v| v.1 == name).map(|v| v.2)
}

/// Waits for a stop with `name` among the variables, or fails with the debugger's message.
fn wait_stop(rig: &mut Rig, dbg: &Entity<Debugger>, what: &str, name: &'static str) {
    let d = dbg.clone();
    rig.until(what, move |cx| {
        d.read_with(cx, |d, _| {
            assert!(d.message().is_none() && d.missing().is_none(), "{:?} {:?}", d.message(), d.missing());
            d.is_stopped() && value(d, name).is_some()
        })
    });
}

fn python_debug(args: &[&str]) -> ide_run::RunConfig {
    ide_run::RunConfig {
        id: "test:app".into(),
        name: "app".into(),
        kind: "python".into(),
        command: "python3".into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: None,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: Some("debugpy".into()),
        allow_parallel: false,
        extras: Default::default(),
    }
}

#[gpui_kit::test]
#[ignore = "needs python3 with debugpy"]
fn a_debugpy_session_stops_evaluates_steps_breaks_on_a_raised_exception_and_ends(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"app\"\nversion = \"0\"\n")];
    let mut rig = rig_prepared(cx, files, false, |project| {
        std::fs::write(project.join("app.py"), APP).unwrap();
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let file = root.join("app.py");
    breakpoint(&mut rig, &file, ACC_LINE, Some("i == 3"));
    let dbg = debugger(&rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.set_exception_choice("raised", true, cx)));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(python_debug(&["app.py"])), cx)));

    // The conditional breakpoint stops on the iteration it names, in the project's venv.
    wait_stop(&mut rig, &dbg, "the conditional breakpoint", "acc");
    let (location, frames, i, acc) =
        dbg.read_with(&rig.cx, |d, _| (d.location(), d.frames(), value(d, "i"), value(d, "acc")));
    assert_eq!(location, Some((file.clone(), ACC_LINE)), "{frames:?}");
    assert_eq!(frames[0].0, "total");
    assert_eq!((i.as_deref(), acc.as_deref()), (Some("3"), Some("6")));
    rig.cx.update(|_, cx| {
        dbg.update(cx, |d, cx| {
            d.evaluate("acc + 1".into(), cx);
            d.evaluate("sys.prefix".into(), cx);
        })
    });
    let d = dbg.clone();
    rig.until("the evaluations", move |cx| {
        d.read_with(cx, |d, _| {
            let text = d.console_text();
            text.lines().any(|l| l.trim() == "7") && text.contains(".venv")
        })
    });

    // Step over moves to the loop header with the new total.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.step(ide_dap::StepKind::Over, cx)));
    let d = dbg.clone();
    rig.until("the step", move |cx| {
        d.read_with(cx, |d, _| {
            d.is_stopped() && d.location().is_some_and(|l| l.1 != ACC_LINE) && value(d, "acc").is_some()
        })
    });
    let (location, acc) = dbg.read_with(&rig.cx, |d, _| (d.location(), value(d, "acc")));
    assert_eq!(location, Some((file.clone(), ACC_LINE - 1)));
    assert_eq!(acc.as_deref(), Some("12"));

    // Without the breakpoint, "On raised" stops where the caught ValueError is raised.
    let bps = rig.ws.read_with(&rig.cx, |w, _| w.breakpoints().clone());
    rig.cx.update(|_, cx| bps.update(cx, |b, cx| b.remove(&file, ACC_LINE, cx)));
    let host = rig.ws.read_with(&rig.cx, |w, _| w.backend().host.clone());
    let at = file.clone();
    rig.until("the removal to reach the host", move |_| {
        ide_host::ops::debug::debug_breakpoint_states(&host, at.clone()).is_ok_and(|s| s.is_empty())
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the exception stop", move |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location().is_some_and(|l| l.1 == RAISE_LINE))
    });
    assert_eq!(dbg.read_with(&rig.cx, |d, _| d.frames()[0].0.clone()), "risky");

    // "Uncaught" (on by default, as in the adapter) stops at the SystemExit of `sys.exit(7)`; then the
    // session ends with the program.
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.set_exception_choice("raised", false, cx)));
    rig.cx.run_until_parked();
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the uncaught SystemExit", move |cx| {
        d.read_with(cx, |d, _| d.is_stopped() && d.location().is_some_and(|l| l.1 == EXIT_LINE))
    });
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the end", move |cx| d.read_with(cx, |d, _| !d.is_live() && d.finished().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        let finished = d.finished().unwrap();
        let out: Vec<_> = finished.console.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(finished.code, Some(7), "{out:?}");
        assert!(out.iter().any(|l| l.contains("total=20")) && out.iter().any(|l| l.contains("recovered")), "{out:?}");
    });
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest and debugpy"]
fn the_gutter_debugs_a_pytest_test_and_stops_in_it(cx: &mut TestAppContext) {
    let test = b"def double(n):\n    return n * 2\n\n\nclass TestCalc:\n    def test_double(self):\n        result = double(21)\n        assert result == 42\n\n    def test_other(self):\n        assert True\n";
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"calc\"\nversion = \"0\"\n"),
        ("tests/__init__.py", b""),
        ("tests/test_calc.py", test),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let file = root.join("tests/test_calc.py");
    breakpoint(&mut rig, &file, 7, None);
    let text = std::fs::read_to_string(&file).unwrap();
    let found = targets::find("tests/test_calc.py", &text);
    let target = found.iter().find(|t| t.name == "TestCalc.test_double").unwrap();
    let config = targets::config(target, &file, "tests/test_calc.py").unwrap();
    let dbg = debugger(&rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    wait_stop(&mut rig, &dbg, "the stop in the test", "result");
    let (location, frames, result) = dbg.read_with(&rig.cx, |d, _| (d.location(), d.frames(), value(d, "result")));
    assert_eq!(location, Some((file.clone(), 7)), "{frames:?}");
    assert_eq!(frames[0].0, "test_double");
    assert_eq!(result.as_deref(), Some("42"));
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.resume(cx)));
    let d = dbg.clone();
    rig.until("the end", move |cx| d.read_with(cx, |d, _| !d.is_live() && d.finished().is_some()));
    dbg.read_with(&rig.cx, |d, _| {
        let finished = d.finished().unwrap();
        let out: Vec<_> = finished.console.iter().map(|l| l.text.as_str()).collect();
        assert!(out.iter().any(|l| l.contains("1 passed")), "only the chosen test runs: {out:?}");
    });
}

/// The tool list asks the project interpreter, which has debugpy here; the configuration's own
/// interpreter does not, and the host refuses it: the install of OpenIDEA's copy is offered.
#[gpui_kit::test]
#[ignore = "needs python3 with debugpy"]
fn an_interpreter_without_debugpy_offers_the_install(cx: &mut TestAppContext) {
    if ide_dap::adapter::tools_root().is_some_and(|r| r.join("debugpy/lib/debugpy/__init__.py").is_file()) {
        println!("SKIPPED: OpenIDEA's own debugpy is installed on this machine");
        return;
    }
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"app\"\nversion = \"0\"\n")];
    let mut bare = None;
    let mut rig = rig_prepared(cx, files, false, |project| {
        std::fs::write(project.join("app.py"), APP).unwrap();
        venv_with(&project.join(".venv"), None, true);
        bare = Some(venv(&project.join("envs/bare"), None));
    });
    rig.trust();
    let mut config = python_debug(&["app.py"]);
    config.command = bare.unwrap().to_string_lossy().into_owned();
    let dbg = debugger(&rig);
    rig.cx.update(|_, cx| dbg.update(cx, |d, cx| d.start_with(Some(config), cx)));
    let d = dbg.clone();
    rig.until("the outcome", move |cx| {
        d.read_with(cx, |d, _| d.missing().is_some() || d.message().is_some() || d.is_live())
    });
    dbg.read_with(&rig.cx, |d, _| {
        let missing = d.missing().unwrap_or_else(|| panic!("the install offer, not {:?}", d.message()));
        assert_eq!(missing.tool, "debugpy", "{missing:?}");
        assert!(missing.can_install, "{missing:?}");
        assert!(!d.is_live() && d.sessions().is_empty());
    });
}

const MIX: &str = "import pytest


@pytest.fixture
def broken():
    raise RuntimeError(\"fixture failed\")


@pytest.mark.parametrize(\"value\", [\"a/b\", \"x::y\", \"with space\", \"br[0]\"])
def test_ids(value):
    assert value


class TestMath:
    def test_add(self):
        assert 1 + 1 == 2

    def test_wrong(self):
        expected = 3
        assert 1 + 1 == expected


def test_uses_broken(broken):
    pass


@pytest.mark.skip(reason=\"later\")
def test_skipped():
    pass


@pytest.mark.xfail
def test_known_bug():
    assert False
";

fn double_click(rig: &mut Rig, selector: String) {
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

/// The 1-based line of the caret once the active editor shows `file`.
fn caret_line_in(rig: &mut Rig, file: &Path) -> u32 {
    let (ws, want) = (rig.ws.clone(), file.to_path_buf());
    rig.until("the file", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path == want))
    });
    rig.ws.read_with(&rig.cx, |w, cx| {
        let v = w.editors().read(cx).active().unwrap().read(cx);
        let s = v.state.read(cx);
        ide_gpui::lsp::pos_at(s.text(), s.cursor()).line + 1
    })
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest"]
fn a_pytest_run_fills_the_tree_jumps_to_tests_and_reruns_exactly_the_failed_ones(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"mix\"\nversion = \"0\"\n"),
        ("tests/__init__.py", b""),
        ("tests/test_mix.py", MIX.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let mut config = ide_run::RunConfig {
        id: "test:pytest".into(),
        name: "pytest".into(),
        kind: "pytest".into(),
        command: "python3".into(),
        args: vec!["-m".into(), "pytest".into(), "tests".into()],
        cwd: Some(root.clone().into()),
        env: Default::default(),
        detected: true,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let run = run(&rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx)));
    let r = run.clone();
    rig.until("the run to end", move |cx| r.read_with(cx, |r, _| r.exit_code(0).is_some()));
    let out = run.read_with(&rig.cx, |r, cx| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default());
    assert!(out.contains("-v") || out.contains("PASSED"), "the run is verbose: {out}");
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 2));

    let file = "tests/test_mix.py".to_owned();
    let path =
        |names: &[&str]| std::iter::once(file.clone()).chain(names.iter().map(|n| (*n).to_owned())).collect::<Vec<_>>();
    let state = |names: &[&str]| panel.read_with(&rig.cx, |p, _| p.state_of(&path(names)));
    use ide_gpui::testtree::Status::{Failed, Passed};
    for case in ["[a/b]", "[x::y]", "[with space]", "[br[0]]"] {
        assert_eq!(state(&["test_ids", case]), Some(Passed), "{case}: {out}");
    }
    assert_eq!(state(&["test_ids"]), Some(Passed));
    assert_eq!(state(&["TestMath", "test_add"]), Some(Passed));
    assert_eq!(state(&["TestMath", "test_wrong"]), Some(Failed));
    assert_eq!(state(&["TestMath"]), Some(Failed));
    assert_eq!(state(&["test_uses_broken"]), Some(Failed), "an erroring fixture fails its test");
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed, counts.skipped), (6, 2, 1), "{out}");
    assert_eq!(state(&["test_known_bug"]), Some(Passed), "an expected failure is not a failure");
    // The gutter marks of a parametrized test and of a class take their tests' results.
    let gutter = |names: &[&str]| {
        let names: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
        run.read_with(&rig.cx, |r, cx| r.test_state(&names, cx))
    };
    assert_eq!((gutter(&["test_ids"]), gutter(&["TestMath"])), (Some(Passed), Some(Failed)));
    let mut failed = panel.read_with(&rig.cx, |p, _| p.failed());
    failed.sort();
    assert_eq!(failed, [path(&["TestMath", "test_wrong"]), path(&["test_uses_broken"])]);

    // A failure opens its assertion; a passed test its `def`.
    let mix = root.join("tests/test_mix.py");
    double_click(&mut rig, "test-row-test_wrong".into());
    assert_eq!(caret_line_in(&mut rig, &mix), 20);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.set_filters(true, true, cx)));
    rig.cx.run_until_parked();
    let declared = ide_gpui::python::pytest_declaration(&path(&["TestMath", "test_add"]), &root.to_string_lossy());
    assert_eq!(declared.and_then(|t| t.line), Some(15));
    double_click(&mut rig, "test-row-[x::y]".into());
    let ws = rig.ws.clone();
    rig.until("the parametrized test's def (a double-click on a passed case)", move |cx| {
        ws.read_with(cx, |w, cx| {
            let v = w.editors().read(cx).active().unwrap().read(cx);
            let s = v.state.read(cx);
            ide_gpui::lsp::pos_at(s.text(), s.cursor()).line + 1 == 10
        })
    });

    // Rerun failed runs exactly the two node ids.
    config = ide_gpui::testtree::rerun_failed(&ide_gpui::testtree::with_reporting(config), &failed).unwrap();
    let ids = ["tests/test_mix.py::TestMath::test_wrong", "tests/test_mix.py::test_uses_broken"];
    assert!(ids.iter().all(|id| config.args.iter().any(|a| a == id)), "{:?}", config.args);
    assert!(!config.args.iter().any(|a| a == "tests"), "{:?}", config.args);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config.clone(), cx)));
    let r = run.clone();
    rig.until("the rerun to end", move |cx| {
        r.read_with(cx, |r, cx| {
            r.exit_code(0).is_some() && r.view(0).is_some_and(|v| v.read(cx).text().contains("1 failed"))
        })
    });
    let out = run.read_with(&rig.cx, |r, cx| r.view(0).map(|v| v.read(cx).text()).unwrap_or_default());
    assert!(out.contains("1 failed, 1 error"), "only the failed tests ran again: {out}");
    assert!(!out.contains("passed"), "{out}");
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

fn python_test(kind: &str, args: &[&str], cwd: &Path) -> ide_run::RunConfig {
    ide_run::RunConfig {
        id: format!("test:{kind}"),
        name: kind.into(),
        kind: kind.into(),
        command: "python3".into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: Some(cwd.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: true,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// Starts `config` in a fresh tab 0 (or the finished one it replaces) and waits for its end.
fn run_to_end(rig: &mut Rig, config: ide_run::RunConfig) -> String {
    run_ended(rig, config).1
}

/// Starts `config` and waits for its end in whichever tab it opens: its exit code and console text.
fn run_ended(rig: &mut Rig, config: ide_run::RunConfig) -> (Option<i32>, String) {
    let run = run(rig);
    let ids = |r: &Run| (0..r.tab_count()).filter_map(|t| r.run_id(t)).collect::<Vec<_>>();
    let before = run.read_with(&rig.cx, |r, _| ids(r));
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.start(config, cx)));
    let r = run.clone();
    let tab = std::rc::Rc::new(std::cell::Cell::new(0));
    let found = tab.clone();
    rig.until("the run to end", move |cx| {
        r.read_with(cx, |r, _| {
            let new = (0..r.tab_count())
                .find(|&t| r.run_id(t).is_some_and(|id| !before.contains(&id)) && r.exit_code(t).is_some());
            new.inspect(|&t| found.set(t)).is_some()
        })
    });
    let tab = tab.get();
    run.read_with(&rig.cx, |r, cx| {
        (r.exit_code(tab).flatten(), r.view(tab).map(|v| v.read(cx).text()).unwrap_or_default())
    })
}

#[gpui_kit::test]
#[ignore = "needs python3"]
fn a_unittest_run_fills_the_tree_and_reruns_only_the_failed_method(cx: &mut TestAppContext) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/unittest-app");
    let mut rig = rig_prepared(cx, &[], false, |project| copy_dir(&fixture, project));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let mut config = python_test("unittest", &["-m", "unittest", "discover", "-s", "tests", "-t", "."], &root);
    config.env.insert("OPENIDEA_FAIL".into(), "1".into());
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Run, cx)));
    let out = run_to_end(&mut rig, config.clone());
    assert!(out.contains("Ran 9 tests") && !out.contains(ide_gpui::python::RECORD_MARK), "{out}");

    let run = run(&rig);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!(
        (counts.passed, counts.failed, counts.skipped),
        (9, 1, 1),
        "methods, with subtests in place of theirs: {out}"
    );
    let path = |p: &[&str]| p.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    use ide_gpui::testtree::Status::Passed;
    let state = |p: &[&str]| panel.read_with(&rig.cx, |panel, _| panel.state_of(&path(p)));
    assert_eq!(state(&["tests.test_stock", "StockTests", "test_add"]), Some(Passed));
    assert_eq!(
        state(&["tests.test_stock", "StockTests", "test_rejects_bad_quantities", "(quantity=-1)"]),
        Some(Passed)
    );
    assert_eq!(state(&["tests.test_total", "TotalTests", "test_empty"]), Some(Passed));
    let failed = panel.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed, [path(&["tests.test_stock", "StockTests", "test_failing"])]);
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.select_name("test_failing", cx)));
    let output = panel.read_with(&rig.cx, |p, _| p.selected_output()).unwrap_or_default();
    assert!(output.iter().any(|l| l.contains("AssertionError: 3 != 4")), "the traceback: {output:?}");

    // A double-click opens the failing line.
    double_click(&mut rig, "test-row-test_failing".into());
    assert_eq!(caret_line_in(&mut rig, &root.join("tests/test_stock.py")), 40);

    // Rerun failed runs that method alone, and the tree is replaced.
    let rerun = ide_gpui::testtree::rerun_failed(&ide_gpui::testtree::with_reporting(config), &failed).unwrap();
    let out = run_to_end(&mut rig, rerun);
    assert!(out.contains("Ran 1 test"), "{out}");
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the new tree", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.counts().passed), 0, "only the failed method ran");
}

const CALC: &str = "\"\"\"Arithmetic.

>>> 1 + 1
2
\"\"\"


def double(n):
    \"\"\"Twice n.

    >>> double(2)
    4
    >>> double(3)
    7
    \"\"\"
    return n * 2


def half(n):
    \"\"\"Half of n.

    >>> half(4)
    2.0
    \"\"\"
    return n / 2
";

#[gpui_kit::test]
#[ignore = "needs python3"]
fn a_doctest_run_reports_each_example_and_reruns_the_failed_object(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("calc.py", CALC.as_bytes())];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let config = python_test("doctest", &["-m", "doctest", "calc.py"], &root);
    let out = run_to_end(&mut rig, config.clone());
    assert!(!out.contains(ide_gpui::python::RECORD_MARK), "{out}");
    let run = run(&rig);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the results", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    let failed = panel.read_with(&rig.cx, |p, _| p.failed());
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert_eq!(failed[0], ["calc.py", "double", "double(3)"]);
    let counts = panel.read_with(&rig.cx, |p, _| p.counts());
    assert_eq!((counts.passed, counts.failed), (3, 1), "{out}");

    let rerun = ide_gpui::testtree::rerun_failed(&ide_gpui::testtree::with_reporting(config), &failed).unwrap();
    assert_eq!(rerun.args.last().map(String::as_str), Some("calc.py::double"), "{:?}", rerun.args);
    run_to_end(&mut rig, rerun);
    let panel = run.read_with(&rig.cx, |r, _| r.tests(0).cloned().expect("a test tree"));
    let p = panel.clone();
    rig.until("the new tree", move |cx| p.read_with(cx, |p, _| p.counts().failed == 1));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.counts().passed), 1, "double's two examples only");
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest"]
fn the_default_test_runner_setting_runs_a_unittest_method_with_pytest(cx: &mut TestAppContext) {
    let unittest = b"import unittest\n\n\nclass StockTest(unittest.TestCase):\n    def test_take(self):\n        self.assertEqual(2, 2)\n\n    def test_take_more(self):\n        self.assertEqual(3, 3)\n";
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"calc\"\nversion = \"0\"\n"),
        (".openidea/settings.toml", b"[languages.python]\ntestRunner = \"pytest\"\n"),
        ("tests/__init__.py", b""),
        ("tests/test_stock.py", unittest),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();
    let (config, out) = run_target(&mut rig, "tests/test_stock.py", "StockTest.test_take", 0);
    assert_eq!(config.kind, "unittest", "the file alone asks for unittest");
    assert!(out.contains("tests/test_stock.py::StockTest::test_take PASSED") && out.contains("1 passed"), "{out}");
}

const INTEL_MAIN: &str = "import sys
import json
import os
from shapes import Point


def main() -> None:
    p = Point(1)
    print(p.al)
    print(json.dumps(sys.argv))
x=1
";
const INTEL_SHAPES: &str = "class Point:
    \"\"\"A point on a line.\"\"\"

    def __init__(self, alpha: int) -> None:
        self.alpha = alpha
";

fn active_text(rig: &Rig) -> String {
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).map(|v| v.read(cx).text(cx)).unwrap_or_default())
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
    rig.until("the host's answer", |_| answer.borrow().is_some());
    answer.borrow_mut().take().unwrap()
}

#[gpui_kit::test]
#[ignore = "needs basedpyright-langserver and ruff"]
fn basedpyright_and_ruff_complete_hover_navigate_fix_organize_and_format(cx: &mut TestAppContext) {
    use gpui_kit::component::input::{GoToDefinition, Position};
    use ide_core::{Pos, RequestId};
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"intel\"\nversion = \"0\"\n\n[tool.ruff]\nline-length = 100\n"),
        ("main.py", INTEL_MAIN.as_bytes()),
        ("shapes.py", INTEL_SHAPES.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let main = root.join("main.py");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(main.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", move |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());

    // Both servers report: Ruff the unused import, basedpyright the unknown attribute.
    let (ws, m) = (rig.ws.clone(), main.clone());
    rig.until("Ruff's and basedpyright's problems", move |cx| {
        ws.read_with(cx, |w, cx| {
            let list = w.intel().read(cx).diagnostics_for(&m);
            list.iter().any(|d| d.message.contains("`os` imported but unused"))
                && list.iter().any(|d| d.message.contains("\"al\""))
        })
    });
    let status = rig.ws.read_with(&rig.cx, |w, cx| w.intel().read(cx).status_text());
    eprintln!("servers: {status}");

    // Completion of `p.al` offers `alpha`.
    let end = state.read_with(&rig.cx, |s, _| s.text().to_string().find("p.al").unwrap() + 4);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(end..end, cx);
        s.focus(window, cx);
    });
    let s = state.clone();
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    rig.until("the completion", move |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(5) {
            s.update_in(cx, |s, window, cx| {
                s.dismiss_lsp_overlays(cx);
                s.show_completions(window, cx)
            });
            asked = std::time::Instant::now();
        }
        s.read_with(cx, |s, _| s.completion_menu_state().items.iter().any(|i| i.label == "alpha"))
    });
    let item = state.read_with(&rig.cx, |s, _| {
        s.completion_menu_state().items.iter().find(|i| i.label == "alpha").cloned().unwrap()
    });
    state.update_in(&mut rig.cx, |s, window, cx| s.insert_completion(&item, end..end, window, cx));
    rig.cx.run_until_parked();
    assert!(active_text(&rig).contains("print(p.alpha)\n"), "{}", active_text(&rig));

    // Hover on `Point` shows the class and its docstring.
    let doc = view.read_with(&rig.cx, |v, _| v.doc);
    let hover = ask(&mut rig, move |host, w| async move {
        ide_host::ops::lsp::lsp_hover(&host, &w, RequestId::next(), doc, Pos::new(7, 9)).await
    });
    let hover = format!("{:?}", hover.unwrap().expect("a hover"));
    assert!(hover.contains("class Point") && hover.contains("A point on a line"), "{hover}");

    // Go to definition of `Point` opens shapes.py.
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_cursor_position(Position::new(3, 20), window, cx);
        s.focus(window, cx);
    });
    let (ws, want) = (rig.ws.clone(), root.join("shapes.py"));
    rig.until("the definition", move |cx| {
        cx.dispatch_action(GoToDefinition);
        std::thread::sleep(std::time::Duration::from_millis(200));
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(main.clone(), None, window, cx)));
    let (ws, m) = (rig.ws.clone(), main.clone());
    rig.until("main.py again", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == m))
    });

    // Show Quick Fixes on Ruff's problem lists "Remove unused import", which removes it.
    let (backend, intel, editors) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.intel().clone(), w.editors().clone()));
    let panel = rig.cx.update(|_, cx| {
        gpui_kit::AppContext::new(cx, |cx| ide_gpui::problems::ProblemsPanel::new(backend, intel, editors, cx))
    });
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.show_quick_fixes(main.clone(), Pos::new(2, 7), cx)));
    let s = state.clone();
    rig.until("the fixes", move |cx| s.read_with(cx, |s, _| s.code_action_menu_state().open));
    let titles: Vec<String> = state
        .read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect());
    let at = titles.iter().position(|t| t.contains("Remove unused import")).unwrap_or_else(|| panic!("{titles:?}"));
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.until("the fix", |cx| !rig_text(cx, &view).contains("import os\n"));

    // Optimize Imports sorts them; Reformat Code runs `ruff format`.
    rig.cx.simulate_keystrokes("ctrl-alt-o");
    rig.until("the sorted imports", |cx| rig_text(cx, &view).starts_with("import json\nimport sys\n"));
    rig.cx.simulate_keystrokes("cmd-alt-l");
    rig.until("the formatted file", |cx| rig_text(cx, &view).ends_with("\nx = 1\n"));
    let text = active_text(&rig);
    assert!(text.contains("from shapes import Point\n\n\ndef main()"), "{text}");

    // Refactor This on a selected expression lists pylsp-rope's extractions.
    let start = text.find("json.dumps(sys.argv)").unwrap();
    let end = start + "json.dumps(sys.argv)".len();
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.dismiss_lsp_overlays(cx);
        s.set_selected_range(start..end, cx);
        s.focus(window, cx);
    });
    let s = state.clone();
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    rig.until("pylsp-rope's refactorings", move |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(5) {
            cx.dispatch_action(ide_gpui::lsp::RefactorThis);
            asked = std::time::Instant::now();
        }
        s.read_with(cx, |s, _| {
            let titles: Vec<String> =
                s.code_action_menu_state().items.iter().map(|i| i.action.title.to_lowercase()).collect();
            titles.iter().any(|t| t.contains("extract method")) && titles.iter().any(|t| t.contains("extract variable"))
        })
    });
}

fn rig_text(cx: &mut gpui_kit::VisualTestContext, view: &Entity<ide_gpui::editor::DocView>) -> String {
    view.read_with(cx, |v, cx| v.text(cx))
}

fn applied(rig: &mut Rig, config: ide_run::RunConfig) -> ide_run::RunConfig {
    ask(rig, move |host, w| async move { Ok(ide_gpui::python::with_project_interpreter(&host, &w, config).await) })
        .unwrap()
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest"]
fn detected_configurations_run_on_the_project_venv(cx: &mut TestAppContext) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/python-app");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        venv_with(&project.join(".venv"), None, true);
    });
    rig.trust();
    let venv_python = rig.project().join(".venv/bin/python");
    let run = run(&rig);
    let r = run.clone();
    rig.until("the detected configurations", move |cx| {
        r.read_with(cx, |r, _| {
            let ids: Vec<&str> = r.configs().iter().map(|c| c.id.as_str()).collect();
            ids.contains(&"python:script:tasks") && ids.contains(&"pytest")
        })
    });
    let detected = |id: &str| run.read_with(&rig.cx, |r, _| r.configs().iter().find(|c| c.id == id).unwrap().clone());
    let (tasks, pytest) = (detected("python:script:tasks"), detected("pytest"));

    assert_eq!(applied(&mut rig, tasks.clone()).command, venv_python.display().to_string());
    let (code, out) = run_ended(&mut rig, tasks);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("Write release notes"), "{out}");

    let on_venv = applied(&mut rig, pytest.clone());
    assert_eq!(on_venv.command, venv_python.display().to_string(), "{on_venv:?}");
    let (code, out) = run_ended(&mut rig, pytest);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("9 passed"), "{out}");
}

const WHO: &[u8] = b"import sys\n\nprint('prefix=' + sys.prefix)\nprint('dev=' + str(sys.flags.dev_mode))\n";

/// A Python configuration made in the run form, its interpreter chosen with the field's chip of `choice`.
fn python_form(rig: &mut Rig, name: &str, choice: impl Fn(&str) -> bool) -> ide_run::RunConfig {
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.run_bar().clone());
    rig.cx.update(|window, cx| bar.update(cx, |b, cx| b.edit(true, window, cx)));
    rig.cx.run_until_parked();
    let form = bar.read_with(&rig.cx, |b, _| b.form().unwrap().clone());
    rig.cx.update(|window, cx| {
        form.update(cx, |f, cx| {
            f.set_kind("python", window, cx);
            f.set_param("script", "who.py", window, cx);
            f.set_param("interpreterOptions", "-X dev", window, cx);
            f.name.update(cx, |s, cx| s.set_value(name.to_owned(), window, cx));
        })
    });
    let f = form.clone();
    rig.until("the interpreters", move |cx| f.read_with(cx, |f, _| !f.loading_interpreters()));
    let options = form.read_with(&rig.cx, |f, _| f.interpreters.clone());
    let at = std::iter::once(String::new()).chain(options.iter().map(|(p, _)| p.clone())).position(|p| choice(&p));
    let at = at.unwrap_or_else(|| panic!("no such interpreter in {options:?}"));
    let selector = format!("cfg-p-interpreter-{at}");
    let chip =
        rig.cx.debug_bounds(Box::leak(selector.clone().into_boxed_str())).unwrap_or_else(|| panic!("no {selector}"));
    let (position, button, modifiers) = (chip.center(), MouseButton::Left, Modifiers::default());
    rig.cx.simulate_event(MouseDownEvent { position, button, modifiers, click_count: 1, first_mouse: false });
    rig.cx.simulate_event(MouseUpEvent { position, button, modifiers, click_count: 1 });
    rig.cx.run_until_parked();
    let config = form.read_with(&rig.cx, |f, cx| f.config(cx));
    rig.cx.update(gpui_kit::component::WindowExt::close_dialog);
    // Saved and read back, as the run list keeps it.
    let run = run(rig);
    rig.cx.update(|_, cx| run.update(cx, |r, cx| r.save(config.clone(), cx)));
    let (r, id) = (run.clone(), config.id.clone());
    rig.until("the saved configuration", move |cx| {
        r.read_with(cx, |r, _| r.configs().iter().any(|c| c.id == id && !c.detected))
    });
    run.read_with(&rig.cx, |r, _| r.configs().iter().find(|c| c.id == config.id).unwrap().clone())
}

/// Runs the listed configuration named `name` as the Run list does, and returns its console text.
fn run_listed(rig: &mut Rig, name: &str) -> String {
    let listed = run(rig).read_with(&rig.cx, |r, _| r.configs().iter().find(|c| c.name == name).cloned());
    run_to_end(rig, listed.unwrap_or_else(|| panic!("no {name} in the list")))
}

#[gpui_kit::test]
#[ignore = "needs python3"]
fn project_default_follows_the_project_interpreter_and_a_chosen_one_stays(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] =
        &[("pyproject.toml", b"[project]\nname = \"who\"\nversion = \"0\"\n"), ("who.py", WHO)];
    let mut other = None;
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv(&project.join(".venv"), None);
        other = Some(venv(&project.join("envs/other"), None));
    });
    let other = other.unwrap();
    rig.trust();
    let root = rig.project();

    let default = python_form(&mut rig, "who default", str::is_empty);
    assert_eq!(default.extras.params.get("command").map(String::as_str), Some("python3"));
    assert!(!default.extras.params.contains_key("interpreter"));
    let chosen = python_form(&mut rig, "who on .venv", |p| p.ends_with(".venv/bin/python"));
    let explicit = chosen.extras.params.get("interpreter").cloned().unwrap_or_default();
    assert!(explicit.ends_with(".venv/bin/python"), "{chosen:?}");
    assert_eq!(chosen.extras.params.get("command"), Some(&explicit));

    let prefix = |out: &str| out.lines().find_map(|l| l.strip_prefix("prefix=")).map(str::to_owned);
    let out = run_listed(&mut rig, "who default");
    assert!(prefix(&out).is_some_and(|p| p.ends_with(".venv")) && out.contains("dev=True"), "{out}");

    let python = interpreters(&rig);
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.sync(Some(&root), true, cx)));
    settle(&mut rig, &python);
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.select(other.clone(), cx)));
    let p = python.clone();
    rig.until("the new project interpreter", move |cx| {
        p.read_with(cx, |p, _| p.status().and_then(|s| s.python.clone()))
            .is_some_and(|py| py.ends_with("envs/other/bin/python"))
    });

    let r = run(&rig);
    rig.until("the list on the new interpreter", move |cx| {
        r.read_with(cx, |r, _| {
            r.configs().iter().any(|c| c.name == "who default" && c.command.ends_with("envs/other/bin/python"))
        })
    });
    let out = run_listed(&mut rig, "who default");
    assert!(prefix(&out).is_some_and(|p| p.ends_with("envs/other")), "Project default follows: {out}");
    let out = run_listed(&mut rig, "who on .venv");
    assert!(prefix(&out).is_some_and(|p| p.ends_with(".venv")), "the chosen interpreter stays: {out}");
}

/// Opens Create Virtual Environment from the interpreter popup's action and waits for what it offers.
fn venv_dialog(rig: &mut Rig) -> Entity<ide_gpui::venv::VenvDialog> {
    let python = interpreters(rig);
    let root = rig.project();
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.sync(Some(&root), true, cx)));
    settle(rig, &python);
    rig.cx.dispatch_action(ide_gpui::venv::CreateVirtualEnvironment);
    rig.cx.run_until_parked();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    let dialog = bar.read_with(&rig.cx, |b, _| b.venv_dialog().cloned()).expect("the dialog");
    let d = dialog.clone();
    rig.until("the tools and interpreters", move |cx| d.read_with(cx, |d, _| !d.loading()));
    dialog
}

/// Creates the environment and waits until the dialog has closed on it and it is the project interpreter.
fn create_and_select(rig: &mut Rig, dialog: &Entity<ide_gpui::venv::VenvDialog>, python: &Path) {
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.create(cx)));
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    let d = dialog.clone();
    rig.until("the environment", move |cx| {
        let error = d.read_with(cx, |d, _| d.error.clone());
        assert!(error.is_none(), "{error:?}");
        bar.read_with(cx, |b, _| b.venv_dialog().is_none())
    });
    let p = interpreters(rig);
    let want = python.to_path_buf();
    rig.until("the new project interpreter", move |cx| {
        p.read_with(cx, |p, _| p.status().and_then(|s| s.python.clone())).is_some_and(|py| py == want)
    });
}

#[gpui_kit::test]
#[ignore = "needs python3 with venv"]
fn create_virtual_environment_with_venv_inheriting_packages_selects_it(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"fresh\"\nversion = \"0\"\n")];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    let root = rig.project();
    let dialog = venv_dialog(&mut rig);
    let (tool, location) = dialog.read_with(&rig.cx, |d, cx| (d.tool, d.location.read(cx).value().to_string()));
    assert_eq!(tool, ide_sdk::python::VenvTool::Venv, "no lock file asks for another tool");
    assert_eq!(location, root.join(".venv").display().to_string());
    assert!(dialog.read_with(&rig.cx, |d, _| d.base.is_some()), "a system Python is offered");
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.set_inherit(true, cx)));
    create_and_select(&mut rig, &dialog, &root.join(".venv/bin/python"));
    let cfg = std::fs::read_to_string(root.join(".venv/pyvenv.cfg")).unwrap();
    assert!(cfg.contains("include-system-site-packages = true"), "{cfg}");
    let settings = std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap();
    assert!(settings.contains(".venv/bin/python"), "{settings}");
}

#[gpui_kit::test]
#[ignore = "needs uv"]
fn create_virtual_environment_with_uv_is_suggested_by_uv_lock_and_selected(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] =
        &[("pyproject.toml", b"[project]\nname = \"fresh\"\nversion = \"0\"\n"), ("uv.lock", b"version = 1\n")];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    let root = rig.project();
    let dialog = venv_dialog(&mut rig);
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.tool), ide_sdk::python::VenvTool::Uv, "uv.lock suggests uv");
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| d.location.update(cx, |s, cx| s.set_value("envs/uv-env", window, cx)))
    });
    create_and_select(&mut rig, &dialog, &root.join("envs/uv-env/bin/python"));
    let cfg = std::fs::read_to_string(root.join("envs/uv-env/pyvenv.cfg")).unwrap();
    assert!(cfg.contains("uv = "), "made by uv: {cfg}");
    let settings = std::fs::read_to_string(root.join(".openidea/settings.toml")).unwrap();
    assert!(settings.contains("envs/uv-env/bin/python"), "{settings}");
}

#[cfg(unix)]
#[gpui_kit::test]
#[ignore = "needs python3"]
fn a_failing_creation_shows_the_tools_error_and_keeps_the_interpreter(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"fresh\"\nversion = \"0\"\n")];
    let mut bad = None;
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv(&project.join(".venv"), None);
        let python = project.join("broken/bin/python");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, "#!/bin/sh\necho 'Error: No module named venv' >&2\nexit 3\n").unwrap();
        ide_core::script::make_executable(&python);
        bad = Some(python);
    });
    rig.trust();
    let root = rig.project();
    let dialog = venv_dialog(&mut rig);
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_base(bad.clone().unwrap(), cx);
            d.location.update(cx, |s, cx| s.set_value("other-env", window, cx));
            d.create(cx);
        })
    });
    let d = dialog.clone();
    rig.until("the failure", move |cx| d.read_with(cx, |d, _| !d.busy() && d.error.is_some()));
    let (error, log) = dialog.read_with(&rig.cx, |d, _| (d.error.clone().unwrap(), d.log.join("\n")));
    assert!(format!("{error}\n{log}").contains("No module named venv"), "the tool's own words: {error} / {log}");
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    assert!(bar.read_with(&rig.cx, |b, _| b.venv_dialog().is_some()), "the dialog stays open");
    assert!(!root.join(".openidea/settings.toml").exists(), "no interpreter was chosen");
    let p = interpreters(&rig);
    assert_eq!(
        p.read_with(&rig.cx, |p, _| p.status().and_then(|s| s.python.clone())),
        Some(root.join(".venv/bin/python"))
    );
}

/// Opens File › New Python Project and waits for the environments and interpreters it offers.
fn new_project_dialog(rig: &mut Rig) -> Entity<ide_gpui::newpyproject::NewPythonProjectDialog> {
    rig.cx.dispatch_action(ide_gpui::newpyproject::NewPythonProject);
    rig.cx.run_until_parked();
    let dialog = rig.ws.read_with(&rig.cx, |w, _| w.python_project_dialog().cloned()).expect("the dialog");
    let d = dialog.clone();
    rig.until("the environments and interpreters", move |cx| d.read_with(cx, |d, _| !d.loading()));
    dialog
}

#[gpui_kit::test]
fn new_python_project_dialog_loads_its_offer_with_no_project_open(cx: &mut TestAppContext) {
    use gpui_kit::{AppContext as _, VisualTestContext, WindowOptions};
    use ide_gpui::backend::{Backend, Dirs};
    use ide_gpui::workspace::Workspace;
    cx.executor().allow_parking();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().to_path_buf();
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| cx.new(|cx| Workspace::new(None, window, cx)))
            .unwrap()
    });
    let mut rig = Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) };
    let dialog = new_project_dialog(&mut rig);
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.error.clone()), None);
}

#[gpui_kit::test]
fn a_name_typed_while_interpreters_load_stays(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("main.py", b"print(1)\n")]);
    rig.trust();
    let ws = rig.ws.clone();
    let dialog = rig.cx.update(|window, cx| {
        let dialog = ws.update(cx, |w, cx| {
            w.new_python_project(window, cx);
            w.python_project_dialog().cloned().expect("the dialog")
        });
        dialog.update(cx, |d, cx| d.name.update(cx, |s, cx| s.set_value("billing", window, cx)));
        dialog
    });
    let d = dialog.clone();
    rig.until("the environments and interpreters", move |cx| d.read_with(cx, |d, _| !d.loading()));
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.error.clone()), None);
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.name.read(cx).value().to_string()), "billing");
}

/// Names the project and its folder, creates it, and waits until it is the open project.
fn create_project(
    rig: &mut Rig,
    dialog: &Entity<ide_gpui::newpyproject::NewPythonProjectDialog>,
    location: &Path,
    name: &str,
) -> PathBuf {
    let (location_text, name_text) = (location.display().to_string(), name.to_owned());
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.location.update(cx, |s, cx| s.set_value(location_text.clone(), window, cx));
            d.name.update(cx, |s, cx| s.set_value(name_text.clone(), window, cx));
            d.create(cx);
        })
    });
    let root = location.join(name);
    let (d, ws, want) = (dialog.clone(), rig.ws.clone(), root.clone());
    rig.until("the new project", move |cx| {
        let error = d.read_with(cx, |d, _| d.error.clone());
        assert!(error.is_none(), "{error:?}");
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root == want))
    });
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.python_project_dialog().is_none()), "the dialog closed");
    root
}

/// What `argv` prints in `dir`.
fn printed(dir: &Path, argv: &[&str]) -> String {
    let out = Command::new(argv[0]).args(&argv[1..]).current_dir(dir).output().unwrap();
    assert!(out.status.success(), "`{}`: {}", argv.join(" "), String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[gpui_kit::test]
#[ignore = "needs uv and python3 with venv"]
fn new_python_project_creates_a_uv_or_venv_project_that_opens_with_its_environment(cx: &mut TestAppContext) {
    use ide_gpui::newpyproject::Environment;
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"start\"\nversion = \"0\"\n")];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    let location = rig.dir.path().join("projects");

    let dialog = new_project_dialog(&mut rig);
    let (environments, environment, git, name, at) = dialog.read_with(&rig.cx, |d, cx| {
        (
            d.environments.clone(),
            d.environment,
            d.git,
            d.name.read(cx).value().to_string(),
            d.location.read(cx).value().to_string(),
        )
    });
    assert!(environments.contains(&Environment::Uv) && environments.contains(&Environment::Venv), "{environments:?}");
    assert!(environments.contains(&Environment::None));
    assert_eq!(environment, Environment::Uv, "uv when it is installed, as the generator's default");
    assert!(git, "Create Git repository is on, as in the web version");
    assert_eq!(name, "untitled", "the first free untitled name");
    assert_eq!(Path::new(&at), rig.dir.path(), "next to the open project");

    let root = create_project(&mut rig, &dialog, &location, "Hello App");
    assert!(root.join(".git").is_dir() && root.join("uv.lock").is_file());
    assert_eq!(printed(&root, &["uv", "run", "main.py"]), "Hello from hello-app!\n");
    let python = interpreters(&rig);
    let want = root.join(".venv/bin/python");
    rig.until("the project's environment as its interpreter", move |cx| {
        python.read_with(cx, |p, _| p.status().and_then(|s| s.python.clone())).is_some_and(|p| p == want)
    });
    let (ws, main) = (rig.ws.clone(), root.join("main.py"));
    rig.until("main.py in the editor", move |cx| {
        ws.read_with(cx, |w, cx| w.editors().read(cx).active().is_some_and(|v| v.read(cx).path == main))
    });

    let dialog = new_project_dialog(&mut rig);
    assert_eq!(
        dialog.read_with(&rig.cx, |d, cx| d.location.read(cx).value().to_string()),
        location.display().to_string(),
        "next to the open project"
    );
    // A name that is taken is refused and the dialog stays.
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.name.update(cx, |s, cx| s.set_value("Hello App", window, cx));
            d.create(cx);
        })
    });
    let d = dialog.clone();
    rig.until("the refusal", move |cx| d.read_with(cx, |d, _| !d.busy() && d.error.is_some()));
    let error = dialog.read_with(&rig.cx, |d, _| d.error.clone().unwrap());
    assert!(error.contains("already exists"), "{error}");
    assert!(rig.ws.read_with(&rig.cx, |w, _| w.python_project_dialog().is_some()), "the dialog stays open");

    rig.cx.update(|_, cx| {
        dialog.update(cx, |d, cx| {
            d.set_environment(Environment::Venv, cx);
            d.set_git(false, cx);
        })
    });
    assert!(dialog.read_with(&rig.cx, |d, _| d.base.is_some()), "a system Python is offered as the base");
    let root = create_project(&mut rig, &dialog, &location, "plain");
    assert!(!root.join(".git").exists(), "no repository");
    let venv_python = root.join(".venv/bin/python");
    assert_eq!(printed(&root, &[venv_python.to_str().unwrap(), "main.py"]), "Hello from plain!\n");
    let activate = std::fs::read_to_string(root.join(".venv/bin/activate")).unwrap();
    assert!(activate.contains(root.join(".venv").to_str().unwrap()), "the environment knows its folder");
    let python = interpreters(&rig);
    rig.until("the venv as the interpreter", move |cx| {
        python.read_with(cx, |p, _| p.status().and_then(|s| s.python.clone())).is_some_and(|p| p == venv_python)
    });
}

/// Records the distribution `name` `version` in the site-packages of the venv at `dir`, as an installer leaves it.
fn installed(dir: &Path, name: &str, version: &str) {
    let lib = std::fs::read_dir(dir.join("lib")).unwrap().next().unwrap().unwrap().path();
    let info = lib.join("site-packages").join(format!("{name}-{version}.dist-info"));
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(info.join("METADATA"), format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n"))
        .unwrap();
    std::fs::write(info.join("RECORD"), "").unwrap();
}

/// A wheel of `name` 1.0 in `dir`, and the venv at `venv` set to install offline from there (`pip.conf`).
fn offline_wheel(dir: &Path, name: &str, venv: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let script = r#"
import sys, zipfile
dir, name = sys.argv[1], sys.argv[2]
info = f"{name}-1.0.dist-info"
files = {
    f"{name}/__init__.py": "VALUE = 1\n",
    f"{info}/METADATA": f"Metadata-Version: 2.1\nName: {name}\nVersion: 1.0\n",
    f"{info}/WHEEL": "Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
}
record = "".join(f"{p},,\n" for p in files) + f"{info}/RECORD,,\n"
with zipfile.ZipFile(f"{dir}/{name}-1.0-py3-none-any.whl", "w") as z:
    for p, text in files.items():
        z.writestr(p, text)
    z.writestr(f"{info}/RECORD", record)
"#;
    let ok = Command::new("python3").arg("-c").arg(script).arg(dir).arg(name).status().unwrap().success();
    assert!(ok, "the wheel of {name}");
    let conf = format!("[global]\nno-index = true\nfind-links = {}\n", dir.display());
    std::fs::write(venv.join("pip.conf"), conf).unwrap();
}

/// The requirement warnings of `file`, as `(line, message)`.
fn requirement_warnings(
    cx: &mut gpui_kit::VisualTestContext,
    ws: &Entity<ide_gpui::workspace::Workspace>,
    file: &Path,
) -> Vec<(u32, String)> {
    ws.read_with(cx, |w, cx| {
        w.intel()
            .read(cx)
            .diagnostics_for(file)
            .iter()
            .filter(|d| d.source.as_deref() == Some("Python"))
            .map(|d| (d.range.start.line, d.message.clone()))
            .collect()
    })
}

/// A project whose `.venv` has `present` 1.5 and `old` 1.0, can install `tinypkg` offline, and whose
/// `requirements.txt` is open.
fn requirements_project(cx: &mut TestAppContext) -> (Rig, PathBuf, Entity<ide_gpui::editor::DocView>) {
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"reqs\"\nversion = \"0\"\n"),
        ("requirements.txt", b"# runtime\npresent>=1.0\ntinypkg==1.0\nold>=2\n"),
    ];
    let mut rig = rig_prepared(cx, files, false, |project| {
        let env = project.join(".venv");
        venv_with(&env, None, true);
        installed(&env, "present", "1.5");
        installed(&env, "old", "1.0");
        offline_wheel(&project.join("wheels"), "tinypkg", &env);
    });
    rig.trust();
    let root = rig.project();
    let python = interpreters(&rig);
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.sync(Some(&root), true, cx)));
    settle(&mut rig, &python);
    let file = root.join("requirements.txt");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), file.clone());
    rig.until("the manifest", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    (rig, file, view)
}

#[gpui_kit::test]
#[ignore = "needs python3 with venv and pip"]
fn unsatisfied_requirements_are_warned_on_their_lines_and_their_quick_fix_installs_them(cx: &mut TestAppContext) {
    let (mut rig, file, view) = requirements_project(cx);
    let (ws, f) = (rig.ws.clone(), file.clone());
    rig.until("the requirement warnings", move |cx| requirement_warnings(cx, &ws, &f).len() == 2);
    let warnings = requirement_warnings(&mut rig.cx, &rig.ws, &file);
    assert_eq!(
        warnings,
        vec![
            (2, "Package tinypkg is not installed".to_owned()),
            (3, "Requirement old>=2 is not satisfied: 1.0 is installed".to_owned()),
        ],
        "an installed requirement has none"
    );
    let r = view.read_with(&rig.cx, |v, _| v.requirements.clone()).expect("a manifest checks its requirements");
    assert!(r.read_with(&rig.cx, |r, _| r.banner(&file).is_some()), "the banner offers the install");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("requirements-banner").is_some(), "the banner shows above the editor");

    // The quick fix on the line of tinypkg installs that requirement only.
    let fixes = ide_gpui::requirements::Fixes { requirements: r.clone(), path: file.clone(), view: view.downgrade() };
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = "# runtime\npresent>=1.0\ntiny".len();
    let actions = rig.cx.update(|window, cx| {
        use gpui_kit::component::input::CodeActionProvider as _;
        fixes.code_actions(state.clone(), at..at, window, cx)
    });
    let actions = futures::executor::block_on(actions).unwrap();
    let titles: Vec<&str> = actions.iter().map(|a| a.title.as_str()).collect();
    assert_eq!(titles, ["Install requirement tinypkg==1.0", "Install all missing requirements"]);
    let install = actions[0].clone();
    rig.cx.update(|window, cx| {
        use gpui_kit::component::input::CodeActionProvider as _;
        fixes.perform_code_action(state.clone(), install, false, window, cx).detach();
    });
    let (ws, f) = (rig.ws.clone(), file.clone());
    rig.until("the warning of tinypkg goes", move |cx| {
        requirement_warnings(cx, &ws, &f) == [(3, "Requirement old>=2 is not satisfied: 1.0 is installed".to_owned())]
    });
    let site = std::fs::read_dir(rig.project().join(".venv/lib")).unwrap().next().unwrap().unwrap().path();
    assert!(site.join("site-packages/tinypkg/__init__.py").is_file(), "pip installed the wheel into .venv");
    assert!(!r.read_with(&rig.cx, |r, _| r.installing()));
}

#[gpui_kit::test]
#[ignore = "needs python3 with venv and pip"]
fn a_failed_install_is_reported_and_ignore_hides_the_banner(cx: &mut TestAppContext) {
    let (mut rig, file, view) = requirements_project(cx);
    let (ws, f) = (rig.ws.clone(), file.clone());
    rig.until("the requirement warnings", move |cx| requirement_warnings(cx, &ws, &f).len() == 2);
    // `old>=2` has no wheel: Install all installs tinypkg and reports old.
    let python = rig.project().join(".venv/bin/python");
    let wanted = vec!["tinypkg==1.0".to_owned(), "old>=2".to_owned()];
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.install_requirements(python.clone(), wanted.clone(), cx)));
    let (ws, f) = (rig.ws.clone(), file.clone());
    rig.until("the warning of old stays alone", move |cx| requirement_warnings(cx, &ws, &f).len() == 1);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the failure is reported", move |cx| {
        o.read_with(cx, |o, _| o.log().iter().any(|n| n.text.starts_with("Cannot install package requirements:")))
    });
    let note = overlay.read_with(&rig.cx, |o, _| o.log().iter().map(|n| n.text.clone()).collect::<Vec<_>>());
    assert!(note.iter().any(|n| n.contains("old>=2") && !n.contains("tinypkg")), "only old failed: {note:?}");
    let r = view.read_with(&rig.cx, |v, _| v.requirements.clone()).unwrap();
    assert!(r.read_with(&rig.cx, |r, _| r.banner(&file).is_some()));
    rig.cx.update(|_, cx| r.update(cx, |r, cx| r.ignore(cx)));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("requirements-banner").is_none(), "Ignore hides the banner");
    assert_eq!(requirement_warnings(&mut rig.cx, &rig.ws, &file).len(), 1, "the warning itself stays");
}

/// `fixtures/python-app` with pytest in its `.venv` (linked from `python3`'s), trusted, with `rel` open and focused.
fn fixtures_project(cx: &mut TestAppContext, rel: &str) -> (Rig, PathBuf, Entity<ide_gpui::editor::DocView>) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/python-app");
    let mut rig = rig_prepared(cx, &[], false, |project| {
        copy_dir(&fixture, project);
        let env = project.join(".venv");
        venv_with(&env, None, true);
        let out = Command::new("python3")
            .args(["-c", "import _pytest, os; print(os.path.dirname(os.path.dirname(_pytest.__file__)))"])
            .output()
            .unwrap();
        let installed = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
        let lib = std::fs::read_dir(env.join("lib")).unwrap().next().unwrap().unwrap().path();
        for package in ["_pytest", "pytest"] {
            let (from, to) = (installed.join(package), lib.join("site-packages").join(package));
            #[cfg(unix)]
            std::os::unix::fs::symlink(from, to).unwrap();
            #[cfg(windows)]
            std::os::windows::fs::symlink_dir(from, to).unwrap();
        }
    });
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let view = open_focused(&mut rig, &root.join(rel));
    (rig, root, view)
}

fn open_focused(rig: &mut Rig, file: &Path) -> Entity<ide_gpui::editor::DocView> {
    let f = file.to_path_buf();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(f.clone(), None, window, cx)));
    let (ws, want) = (rig.ws.clone(), file.to_path_buf());
    rig.until("the file", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| s.focus(window, cx));
    view
}

/// Puts the caret `into` bytes after the first `text` in `view`.
fn caret_in(rig: &mut Rig, view: &Entity<ide_gpui::editor::DocView>, text: &str, into: usize) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at =
        state.read_with(&rig.cx, |s, _| s.text().to_string().find(text).unwrap_or_else(|| panic!("{text}")) + into);
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.dismiss_lsp_overlays(cx);
        s.set_selected_range(at..at, cx);
        s.focus(window, cx);
    });
}

/// Go to Declaration from `view`, which must open `file` with the caret on the 1-based `line`.
fn declaration(
    rig: &mut Rig,
    view: &Entity<ide_gpui::editor::DocView>,
    text: &str,
    into: usize,
    file: &Path,
    line: u32,
) {
    caret_in(rig, view, text, into);
    let (ws, want) = (rig.ws.clone(), file.to_path_buf());
    let from = view.read_with(&rig.cx, |v, _| v.path.clone());
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    rig.until("the declaration", move |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(3) {
            cx.dispatch_action(gpui_kit::component::input::GoToDefinition);
            asked = std::time::Instant::now();
        }
        ws.read_with(cx, |w, cx| {
            w.active_editor(cx).is_some_and(|v| {
                let v = v.read(cx);
                let s = v.state.read(cx);
                v.path == want && (want != from || ide_gpui::lsp::pos_at(s.text(), s.cursor()).line + 1 == line)
            })
        })
    });
    assert_eq!(caret_line_in(rig, file), line, "{text}");
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest, and basedpyright-langserver"]
fn go_to_declaration_on_a_fixture_opens_the_fixture_pytest_uses_and_completion_offers_them(cx: &mut TestAppContext) {
    let (mut rig, root, view) = fixtures_project(cx, "tests/test_fixtures.py");
    let (tests, conftest) = (root.join("tests/test_fixtures.py"), root.join("tests/conftest.py"));
    // A parameter naming a fixture with `name=`: the string in conftest.py.
    declaration(&mut rig, &view, "def test_sample_is_sorted(sample", 27, &conftest, 11);
    let view = open_focused(&mut rig, &tests);
    // A `getfixturevalue` string: the conftest.py fixture, as the test is outside the class.
    declaration(&mut rig, &view, "getfixturevalue(\"tasks", 18, &conftest, 7);
    let view = open_focused(&mut rig, &tests);
    // In the class, the class's own fixture overrides the conftest.py one.
    declaration(&mut rig, &view, "test_counts_the_extra_task(self, tasks", 35, &tests, 8);

    // Completion in a new test's parameters lists the fixtures in scope, the project's first.
    let view = open_focused(&mut rig, &tests);
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let end = state.read_with(&rig.cx, |s, _| s.text().len());
    let added = "\n\ndef test_more():\n    pass\n";
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.set_selected_range(end..end, cx);
        s.insert(added, window, cx);
        let inside = end + added.find("()").unwrap() + 1;
        s.set_selected_range(inside..inside, cx);
    });
    rig.cx.run_until_parked();
    let s = state.clone();
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    rig.until("the fixtures in the completion", move |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(3) {
            s.update_in(cx, |s, window, cx| {
                s.dismiss_lsp_overlays(cx);
                s.show_completions(window, cx)
            });
            asked = std::time::Instant::now();
        }
        s.read_with(cx, |s, _| {
            let items = &s.completion_menu_state().items;
            items.iter().any(|i| i.label == "tmp_path") && items.iter().any(|i| i.label == "sample")
        })
    });
    let labels: Vec<String> =
        state.read_with(&rig.cx, |s, _| s.completion_menu_state().items.iter().map(|i| i.label.clone()).collect());
    let at = |name: &str| labels.iter().position(|l| l == name).unwrap_or_else(|| panic!("{name} in {labels:?}"));
    assert!(at("sample") < at("tmp_path") && at("tasks") < at("tmp_path"), "{labels:?}");
}

#[gpui_kit::test]
#[ignore = "needs python3 with pytest, and basedpyright-langserver"]
fn find_usages_and_rename_of_a_fixture_cover_the_places_that_get_it_only(cx: &mut TestAppContext) {
    use ide_gpui::lsp::IntelEvent;
    let (mut rig, root, view) = fixtures_project(cx, "tests/conftest.py");
    let (tests, conftest) = (root.join("tests/test_fixtures.py"), root.join("tests/conftest.py"));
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
    caret_in(&mut rig, &view, "def tasks", 5);
    let f = found.clone();
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    rig.until("the usages", move |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(3) {
            cx.dispatch_action(ide_gpui::lsp::FindReferences);
            asked = std::time::Instant::now();
        }
        f.borrow().is_some()
    });
    let mut places: Vec<(PathBuf, u32)> =
        found.borrow().clone().unwrap().into_iter().map(|(p, r)| (p, r.start.line + 1)).collect();
    places.sort();
    // The class's `tasks` fixture asks for this one; its test gets the class's own.
    assert_eq!(places, vec![(conftest.clone(), 12), (tests.clone(), 8), (tests.clone(), 20)]);

    // Rename in place: every place that gets it and the reads of those parameters follow.
    caret_in(&mut rig, &view, "def tasks", 5);
    let v = view.clone();
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    rig.until("the rename session", move |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(3) {
            cx.dispatch_action(ide_gpui::lsp::RenameSymbol);
            asked = std::time::Instant::now();
        }
        v.read_with(cx, |v, _| v.rename_active())
    });
    rig.cx.simulate_input("task_list");
    // The completion list typing may open would take the Enter.
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, _, cx| s.dismiss_lsp_overlays(cx));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.rename_active()), "typing keeps the session");
    rig.cx.simulate_keystrokes("enter");
    let (c, t) = (conftest.clone(), tests.clone());
    rig.until("the renamed files", move |cx| {
        // The rename waits on a timer for the host to have the restored text.
        cx.executor().advance_clock(std::time::Duration::from_millis(100));
        std::fs::read_to_string(&c).is_ok_and(|s| s.contains("def task_list():"))
            && std::fs::read_to_string(&t).is_ok_and(|s| s.contains("getfixturevalue(\"task_list\")"))
    });
    let conf = std::fs::read_to_string(&conftest).unwrap();
    assert!(conf.contains("def sample_tasks(task_list):\n    task_list.add(\"write docs\""), "{conf}");
    assert!(conf.contains("    return task_list\n") && !conf.contains("tasks.add"), "{conf}");
    let test = std::fs::read_to_string(&tests).unwrap();
    // The class's fixture keeps its name, and so does what its test asks for.
    assert!(test.contains("    def tasks(self, task_list):\n"), "{test}");
    assert!(test.contains("        task_list.add(\"review\", Priority.NORMAL)\n        return task_list\n"), "{test}");
    assert!(
        test.contains("def test_counts_the_extra_task(self, tasks):\n        assert len(tasks.pending())"),
        "{test}"
    );

    // A fixture of pytest itself is not renamed.
    let view = open_focused(&mut rig, &tests);
    caret_in(&mut rig, &view, "tmp_path):", 2);
    rig.cx.dispatch_action(ide_gpui::lsp::RenameSymbol);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let o = overlay.clone();
    rig.until("the refusal", move |cx| {
        o.read_with(cx, |o, _| o.log().iter().any(|n| n.text == "The fixture is defined outside the project"))
    });
    assert!(!view.read_with(&rig.cx, |v, _| v.rename_active()));
}

/// Opens Python Packages and waits for the list of `python`'s packages.
fn packages_panel(rig: &mut Rig, python: &Path) -> Entity<ide_gpui::pypackages::PackagesPanel> {
    rig.cx.dispatch_action(ide_gpui::pypackages::ShowPythonPackages);
    rig.cx.update(|window, _| window.refresh());
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.python_packages());
    let (p, want) = (panel.clone(), python.to_path_buf());
    rig.until("the package list", move |cx| {
        cx.update(|window, _| window.refresh());
        p.read_with(cx, |p, _| p.python.as_deref() == Some(want.as_path()) && !p.loading() && p.packages.is_some())
    });
    panel
}

fn version_of(rig: &Rig, panel: &Entity<ide_gpui::pypackages::PackagesPanel>, name: &str) -> Option<String> {
    panel.read_with(&rig.cx, |p, _| {
        p.packages.as_ref().and_then(|list| list.iter().find(|q| q.name == name).map(|q| q.version.clone()))
    })
}

/// Runs `op` on `requirement` in the panel and waits for the list after it.
fn package_job(
    rig: &mut Rig,
    panel: &Entity<ide_gpui::pypackages::PackagesPanel>,
    op: ide_gpui::pypackages::Op,
    requirement: &str,
) {
    let requirement = requirement.to_owned();
    panel.update_in(&mut rig.cx, |p, _, cx| p.run(op, requirement, false, cx));
    assert!(panel.read_with(&rig.cx, |p, _| p.job.is_some()), "the job starts");
    let p = panel.clone();
    rig.until("the job and the list after it", move |cx| {
        p.read_with(cx, |p, _| p.job.is_none() && !p.loading() && p.packages.is_some())
    });
    let error = panel.read_with(&rig.cx, |p, _| p.job_error.clone());
    assert_eq!(error, None, "log: {:?}", panel.read_with(&rig.cx, |p, _| p.log.clone()));
}

fn imports(python: &Path, module: &str) -> bool {
    let check =
        Command::new(python).args(["-c", &format!("import {module}")]).stderr(std::process::Stdio::null()).status();
    check.unwrap().success()
}

#[gpui_kit::test]
#[ignore = "needs python3 with venv and pip"]
fn python_packages_lists_installs_and_uninstalls_with_pip(cx: &mut TestAppContext) {
    use ide_gpui::pypackages::{Op, Row};
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"pkgs\"\nversion = \"0\"\n")];
    let mut rig = rig_prepared(cx, files, false, |project| {
        let env = project.join(".venv");
        venv_with(&env, None, true);
        offline_wheel(&project.join("wheels"), "tinypkg", &env);
    });
    rig.trust();
    let python = rig.project().join(".venv/bin/python");
    let panel = packages_panel(&mut rig, &python);

    // pip comes with the interpreter: listed with the version `pip --version` gives.
    let out = Command::new(&python).args(["-m", "pip", "--version"]).output().unwrap();
    let pip = String::from_utf8(out.stdout).unwrap().split_whitespace().nth(1).unwrap().to_owned();
    assert_eq!(version_of(&rig, &panel, "pip"), Some(pip));
    assert_eq!(version_of(&rig, &panel, "tinypkg"), None);

    package_job(&mut rig, &panel, Op::Install, "tinypkg");
    assert_eq!(version_of(&rig, &panel, "tinypkg"), Some("1.0".into()));
    assert!(imports(&python, "tinypkg"), "installed into the project's venv");
    assert!(panel.read_with(&rig.cx, |p, _| !p.log.is_empty()), "pip's output is shown");

    // Searching finds it among the installed packages.
    let query = panel.read_with(&rig.cx, |p, _| p.query.clone());
    query.update_in(&mut rig.cx, |s, window, cx| s.set_value("Tiny", window, cx));
    let (installed, _) = panel.read_with(&rig.cx, |p, cx| p.rows(cx));
    assert!(matches!(installed.as_slice(), [Row::Installed { name, .. }] if name == "tinypkg"), "{installed:?}");

    package_job(&mut rig, &panel, Op::Uninstall, "tinypkg");
    assert_eq!(version_of(&rig, &panel, "tinypkg"), None);
    assert!(!imports(&python, "tinypkg"), "removed from the project's venv");
}

#[gpui_kit::test]
#[ignore = "needs uv and python3"]
fn python_packages_installs_through_uv_into_an_environment_without_pip(cx: &mut TestAppContext) {
    use ide_gpui::pypackages::Op;
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"pkgs\"\nversion = \"0\"\n")];
    let mut rig = rig_prepared(cx, files, false, |project| {
        let ok = Command::new("uv").args(["venv", "--quiet"]).arg(project.join(".venv")).status().unwrap().success();
        assert!(ok, "uv venv");
        offline_wheel(&project.join("wheels"), "tinypkg", &project.join(".venv"));
    });
    rig.trust();
    let root = rig.project();
    let python = root.join(".venv/bin/python");
    assert!(!imports(&python, "pip"), "uv makes environments without pip");
    let panel = packages_panel(&mut rig, &python);
    assert_eq!(version_of(&rig, &panel, "tinypkg"), None);

    let wheel = root.join("wheels/tinypkg-1.0-py3-none-any.whl");
    package_job(&mut rig, &panel, Op::Install, &wheel.to_string_lossy());
    assert_eq!(version_of(&rig, &panel, "tinypkg"), Some("1.0".into()));
    assert!(imports(&python, "tinypkg"), "installed into the project's venv");

    package_job(&mut rig, &panel, Op::Uninstall, "tinypkg");
    assert_eq!(version_of(&rig, &panel, "tinypkg"), None);
}

/// A right click on a package offers its actions; one runs like the button of the details.
#[gpui_kit::test]
#[ignore = "needs python3 with venv and pip"]
fn a_package_uninstalls_from_its_context_menu(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"pkgs\"\nversion = \"0\"\n")];
    let mut rig = rig_prepared(cx, files, false, |project| {
        let env = project.join(".venv");
        venv_with(&env, None, true);
        offline_wheel(&project.join("wheels"), "tinypkg", &env);
    });
    rig.trust();
    let python = rig.project().join(".venv/bin/python");
    let panel = packages_panel(&mut rig, &python);
    package_job(&mut rig, &panel, ide_gpui::pypackages::Op::Install, "tinypkg");
    let query = panel.read_with(&rig.cx, |p, _| p.query.clone());
    query.update_in(&mut rig.cx, |s, window, cx| s.set_value("tiny", window, cx));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds("package-installed-0").expect("the row").center();
    rig.cx.simulate_mouse_down(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    rig.cx.simulate_mouse_up(at, gpui_kit::MouseButton::Right, gpui_kit::Modifiers::none());
    let item = rig.cx.debug_bounds("package-menu-0").expect("Uninstall alone: no newer release is known").center();
    assert!(rig.cx.debug_bounds("package-menu-1").is_none());
    rig.cx.simulate_click(item, gpui_kit::Modifiers::none());
    assert!(panel.read_with(&rig.cx, |p, _| p.job.is_some()), "the job starts");
    let p = panel.clone();
    rig.until("the uninstall", move |cx| p.read_with(cx, |p, _| p.job.is_none() && !p.loading()));
    assert_eq!(version_of(&rig, &panel, "tinypkg"), None);
}

fn console_idle(rig: &mut Rig, console: &Entity<ide_gpui::pyconsole::ConsolePanel>, what: &str) {
    let c = console.clone();
    rig.until(what, move |cx| {
        c.read_with(cx, |c, _| c.status == ide_gpui::pyconsole::Status::Idle && c.header.is_some())
    });
}

fn console_shows(rig: &mut Rig, console: &Entity<ide_gpui::pyconsole::ConsolePanel>, text: &'static str) {
    let c = console.clone();
    rig.until(text, move |cx| {
        c.read_with(cx, |c, cx| c.output_text(cx).contains(text) && c.status == ide_gpui::pyconsole::Status::Idle)
    });
}

/// Types `text` into the console's input and presses Enter.
fn console_enter(rig: &mut Rig, console: &Entity<ide_gpui::pyconsole::ConsolePanel>, text: &str) {
    let focus = console.read_with(&rig.cx, gpui_kit::Focusable::focus_handle);
    rig.cx.update(|window, cx| window.focus(&focus, cx));
    if !text.is_empty() {
        rig.cx.simulate_input(text);
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

fn console_input(rig: &Rig, console: &Entity<ide_gpui::pyconsole::ConsolePanel>) -> String {
    console.read_with(&rig.cx, |c, cx| c.input.read(cx).text().to_string())
}

/// The foreground of the first output row that starts with `word`.
fn console_color(rig: &Rig, console: &Entity<ide_gpui::pyconsole::ConsolePanel>, word: &str) -> Option<Color> {
    use alacritty_terminal::grid::Dimensions as _;
    console.read_with(&rig.cx, |c, cx| {
        let view = c.output.read(cx);
        let grid = view.grid();
        (grid.topmost_line().0..=grid.bottommost_line().0)
            .find(|&l| word.chars().enumerate().all(|(i, ch)| grid[Point::new(Line(l), Column(i))].c == ch))
            .map(|l| grid[Point::new(Line(l), Column(0))].fg)
    })
}

#[gpui_kit::test]
#[ignore = "needs python3"]
fn the_python_console_runs_statements_and_blocks_lists_variables_and_survives_a_traceback(cx: &mut TestAppContext) {
    use ide_gpui::pyconsole::{Status, Variable};
    let files: &[(&str, &[u8])] = &[("pyproject.toml", b"[project]\nname = \"repl\"\nversion = \"0\"\n")];
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv(&project.join(".venv"), Some("fancylib"));
    });
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.cx.dispatch_action(ide_gpui::pyconsole::ShowPythonConsole);
    rig.cx.update(|window, _| window.refresh());
    let console = rig.ws.read_with(&rig.cx, |w, _| w.python_console());
    console_idle(&mut rig, &console, "the driver");
    let header = console.read_with(&rig.cx, |c, _| c.header.clone().unwrap());
    assert!(header.starts_with("Python 3."), "{header}");

    console_enter(&mut rig, &console, "x = 40 + 2");
    let c = console.clone();
    let x = Variable { name: "x".into(), kind: "int".into(), value: "42".into() };
    let want = x.clone();
    rig.until("x in the variables", move |cx| c.read_with(cx, |c, _| c.variables.contains(&want)));
    assert_eq!(console_input(&rig, &console), "", "the input empties");
    console_enter(&mut rig, &console, "x");
    console_shows(&mut rig, &console, ">>> x\n42");

    // The project's interpreter runs it: the venv's own package imports.
    console_enter(&mut rig, &console, "import fancylib; fancylib.greet()");
    console_shows(&mut rig, &console, "'hi'");

    console_enter(&mut rig, &console, "1/0");
    console_shows(&mut rig, &console, "ZeroDivisionError: division by zero");
    assert_eq!(console_color(&rig, &console, "ZeroDivisionError"), Some(Color::Named(NamedColor::Red)));
    assert_eq!(console_color(&rig, &console, "42"), Some(Color::Named(NamedColor::Foreground)));
    console_enter(&mut rig, &console, "x * 2");
    console_shows(&mut rig, &console, "\n84");

    // Enter inside a block adds an indented line; Enter on the blank line after it runs the block.
    console_enter(&mut rig, &console, "def twice(n):");
    assert_eq!(console_input(&rig, &console), "def twice(n):\n    ");
    assert_eq!(console.read_with(&rig.cx, |c, _| c.status), Status::Idle, "nothing ran");
    console_enter(&mut rig, &console, "return n * 2");
    console_enter(&mut rig, &console, "");
    console_shows(&mut rig, &console, ">>> def twice(n):\n...     return n * 2");
    console_enter(&mut rig, &console, "twice(21)");
    console_shows(&mut rig, &console, ">>> twice(21)\n42");
    let names: Vec<String> = console.read_with(&rig.cx, |c, _| c.variables.iter().map(|v| v.name.clone()).collect());
    assert_eq!(names, ["twice", "x"]);

    // Up recalls the history, newest first.
    rig.cx.simulate_keystrokes("up");
    assert_eq!(console_input(&rig, &console), "twice(21)");
    rig.cx.simulate_keystrokes("up");
    assert_eq!(console_input(&rig, &console), "def twice(n):\n    return n * 2");

    // Completion of a class's attributes after `Name().`, read without running the code.
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.input.update(cx, |s, cx| s.set_value("", window, cx))));
    console_enter(&mut rig, &console, "class Tasks:\n    def add(self): pass\n    def all(self): pass\n");
    console_idle(&mut rig, &console, "the class");
    rig.cx.simulate_input("Tasks().a");
    rig.cx.simulate_keystrokes("ctrl-space");
    let c = console.clone();
    rig.until("the completions", move |cx| {
        cx.executor().advance_clock(std::time::Duration::from_millis(200));
        c.read_with(cx, |c, _| !c.completions.is_empty())
    });
    let offered: Vec<String> =
        console.read_with(&rig.cx, |c, _| c.completions.iter().map(|i| i.name.clone()).collect());
    assert_eq!(offered, ["add", "all"]);
    rig.cx.simulate_keystrokes("down enter");
    assert_eq!(console_input(&rig, &console), "Tasks().all");

    // Stop ends the process; Restart starts a fresh one with nothing defined.
    console.update_in(&mut rig.cx, |c, _, cx| c.stop(cx));
    assert_eq!(console.read_with(&rig.cx, |c, _| c.status), Status::Stopped);
    console.update_in(&mut rig.cx, |c, _, cx| c.restart(cx));
    console_idle(&mut rig, &console, "the restarted driver");
    assert!(console.read_with(&rig.cx, |c, _| c.variables.is_empty()));
    rig.cx.update(|window, cx| console.update(cx, |c, cx| c.input.update(cx, |s, cx| s.set_value("", window, cx))));
    console_enter(&mut rig, &console, "'x' in dir()");
    console_shows(&mut rig, &console, "False");
}

#[gpui_kit::test]
#[ignore = "needs python3"]
fn execute_selection_runs_the_selected_lines_as_one_block_in_the_console(cx: &mut TestAppContext) {
    let source = "a = 1\ndef g():\n    return a + 1\nprint(g() * 10)\n";
    let files: &[(&str, &[u8])] =
        &[("pyproject.toml", b"[project]\nname = \"sel\"\nversion = \"0\"\n"), ("main.py", source.as_bytes())];
    let mut rig = rig_prepared(cx, files, false, |project| {
        venv(&project.join(".venv"), None);
    });
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let file = rig.project().join("main.py");
    let view = open_focused(&mut rig, &file);
    let end = source.find("print").unwrap();
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(0..end, cx))));
    rig.cx.simulate_keystrokes("alt-shift-e");
    rig.cx.run_until_parked();
    let console = rig.ws.read_with(&rig.cx, |w, _| w.python_console());
    // The console showed and started for it.
    console_shows(&mut rig, &console, ">>> a = 1\n... def g():\n...     return a + 1");
    let history = console.read_with(&rig.cx, |c, _| c.history.clone());
    assert_eq!(history, ["a = 1\ndef g():\n    return a + 1\n"], "one block");
    let names: Vec<String> = console.read_with(&rig.cx, |c, _| c.variables.iter().map(|v| v.name.clone()).collect());
    assert_eq!(names, ["a", "g"]);
    let focused = view.read_with(&rig.cx, |v, cx| gpui_kit::Focusable::focus_handle(v.state.read(cx), cx));
    assert!(rig.cx.update(|window, _| focused.is_focused(window)), "the editor keeps the focus");

    // No selection: the caret's line.
    rig.cx.update(|_, cx| view.update(cx, |v, cx| v.state.update(cx, |s, cx| s.set_selected_range(end..end, cx))));
    rig.cx.simulate_keystrokes("alt-shift-e");
    console_shows(&mut rig, &console, ">>> print(g() * 10)\n20");
}

const STUB_MODULE: &str =
    "def greet(name):\n    return \"hi \" + name\n\n\nclass Shape:\n    def area(self):\n        return 0\n";
const STUB: &str = "def greet(name: str) -> str: ...\n\nclass Shape:\n    def area(self) -> float: ...\n";

/// The stub markers of `view`: row, title, and where the marker leads.
fn stub_marks(rig: &Rig, view: &Entity<ide_gpui::editor::DocView>) -> Vec<(u32, String, PathBuf, u32)> {
    view.read_with(&rig.cx, |v, _| {
        let mut out = Vec::new();
        v.decor.marks.for_rows(0..usize::MAX, |m| {
            if let ide_gpui::decor::MarkKind::Stub { path, at, title } = &m.kind {
                out.push((m.row, title.clone(), path.file_name().map(PathBuf::from).unwrap_or_default(), at.line));
            }
        });
        out
    })
}

fn wait_marks(rig: &mut Rig, view: &Entity<ide_gpui::editor::DocView>, what: &str, count: usize) {
    let executor = rig.cx.executor();
    let v = view.clone();
    rig.until(what, move |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        v.read_with(cx, |v, _| {
            let mut n = 0;
            v.decor
                .marks
                .for_rows(0..usize::MAX, |m| n += matches!(m.kind, ide_gpui::decor::MarkKind::Stub { .. }) as usize);
            n == count
        })
    });
}

#[gpui_kit::test]
fn a_module_and_its_stub_mark_each_others_declarations_and_the_marker_opens_the_other_side(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] =
        &[("pyproject.toml", b"[project]\nname = \"stubs\"\nversion = \"0\"\n"), ("m.py", STUB_MODULE.as_bytes())];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.trust();
    let root = dunce::canonicalize(rig.project()).unwrap();
    let module = open_focused(&mut rig, &root.join("m.py"));
    rig.cx.executor().advance_clock(std::time::Duration::from_secs(1));
    rig.cx.run_until_parked();
    assert!(stub_marks(&rig, &module).is_empty(), "no stub yet");

    // The stub written next to the module marks the module's declarations.
    std::fs::write(root.join("m.pyi"), STUB).unwrap();
    wait_marks(&mut rig, &module, "the markers of the new stub", 3);
    let marks = stub_marks(&rig, &module);
    let p = PathBuf::from("m.pyi");
    assert_eq!(
        marks,
        [
            (0, "Stub of greet in m.pyi".to_owned(), p.clone(), 0),
            (4, "Stub of Shape in m.pyi".to_owned(), p.clone(), 2),
            (5, "Stub of Shape.area in m.pyi".to_owned(), p, 3),
        ]
    );

    // The marker opens the stub at the declaration, and the stub marks the implementation.
    rig.cx.update(|_, cx| module.update(cx, |v, cx| ide_gpui::decor::icon_click(v, 4, 0, cx)));
    let stub = root.join("m.pyi");
    let (ws, want) = (rig.ws.clone(), stub.clone());
    rig.until("the stub", move |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    rig.until("the caret on Shape", {
        let v = view.clone();
        move |cx| v.read_with(cx, |v, cx| v.cursor(cx).line == 2)
    });
    wait_marks(&mut rig, &view, "the stub's markers", 3);
    let p = PathBuf::from("m.py");
    assert_eq!(
        stub_marks(&rig, &view),
        [
            (0, "Implementation of greet in m.py".to_owned(), p.clone(), 0),
            (2, "Implementation of Shape in m.py".to_owned(), p.clone(), 4),
            (3, "Implementation of Shape.area in m.py".to_owned(), p, 5),
        ]
    );
}

const SHAPES: &str = "class Shape:\n    pass\n\n\nclass Polygon(Shape):\n    pass\n\n\nclass Square(Polygon):\n    def side(self):\n        return 1\n";
const ROUND: &str = "from shapes import Shape\n\n\nclass Circle(Shape):\n    pass\n";

#[gpui_kit::test]
#[ignore = "needs basedpyright-langserver"]
fn ctrl_h_in_python_lists_subtypes_and_supertypes_from_the_project_classes(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position;
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"types\"\nversion = \"0\"\n"),
        ("shapes.py", SHAPES.as_bytes()),
        ("round.py", ROUND.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let view = open_focused(&mut rig, &root.join("shapes.py"));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let at = |rig: &mut Rig, row: u32, col: u32| {
        state.update_in(&mut rig.cx, |s, window, cx| {
            s.focus(window, cx);
            s.set_cursor_position(Position::new(row, col), window, cx);
        });
        rig.cx.run_until_parked();
    };
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.hierarchy());
    let rows = |rig: &mut Rig| rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.rows(cx)));

    // On the base class: its subclasses in both files.
    at(&mut rig, 0, 7);
    rig.cx.simulate_keystrokes("ctrl-h");
    let p = panel.clone();
    rig.until("the subtypes of Shape", move |cx| cx.update(|_, cx| p.update(cx, |p, cx| p.rows(cx).len() == 3)));
    let mut found = rows(&mut rig);
    found[1..].sort();
    assert_eq!(found, ["Shape", "Circle", "Polygon"]);

    // Inside a method of the subclass: the enclosing class's supertypes, the whole chain.
    at(&mut rig, 10, 8);
    click(&mut rig, "hierarchy-up");
    let p = panel.clone();
    rig.until("the supertypes of Square", move |cx| {
        cx.update(|_, cx| {
            p.update(cx, |p, cx| p.rows(cx).first().is_some_and(|r| r == "Square") && p.rows(cx).len() == 3)
        })
    });
    assert_eq!(rows(&mut rig), ["Square", "Polygon", "Shape"]);

    // A leaf class has no subtypes; a row opens the class where it is declared.
    click(&mut rig, "hierarchy-down");
    let p = panel.clone();
    rig.until("the subtypes of Square", move |cx| cx.update(|_, cx| p.update(cx, |p, cx| p.rows(cx) == ["Square"])));
    click(&mut rig, "hierarchy-up");
    let p = panel.clone();
    rig.until("the supertypes again", move |cx| cx.update(|_, cx| p.update(cx, |p, cx| p.rows(cx).len() == 3)));
    at(&mut rig, 0, 0);
    click(&mut rig, "hierarchy-row-Polygon");
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.cursor(cx).line), 4, "Polygon opens");
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector}")).center();
    rig.cx.simulate_click(at, Modifiers::default());
    rig.cx.run_until_parked();
}

const INTENT_TASKS: &str = "class Task:\n    def __init__(self, title, priority):\n        self.title = title\n        self.priority = priority\n\n\nclass Tasks:\n    def add(self, title: str, priority: int = 1) -> Task:\n        return Task(title, priority)\n\n\ndef main(tasks, limit=10):\n    print(build_report(tasks))\n";

/// Alt+Enter at `caret`, then the item titled `title` once it is listed.
fn context_action(rig: &mut Rig, view: &Entity<ide_gpui::editor::DocView>, caret: usize, title: &str) {
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    state.update_in(&mut rig.cx, |s, window, cx| {
        s.dismiss_lsp_overlays(cx);
        s.set_selected_range(caret..caret, cx);
        s.focus(window, cx);
    });
    let s = state.clone();
    let want = title.to_owned();
    let mut asked = std::time::Instant::now() - std::time::Duration::from_secs(60);
    rig.until(title, move |cx| {
        if asked.elapsed() > std::time::Duration::from_secs(3) {
            cx.simulate_keystrokes("escape alt-enter");
            asked = std::time::Instant::now();
        }
        s.read_with(cx, |s, _| s.code_action_menu_state().items.iter().any(|i| i.action.title == want))
    });
    let titles: Vec<String> = state
        .read_with(&rig.cx, |s, _| s.code_action_menu_state().items.iter().map(|i| i.action.title.clone()).collect());
    eprintln!("Alt+Enter at {caret}: {titles:?}");
    let at = titles.iter().position(|t| t == title).unwrap();
    assert!(
        titles.iter().take_while(|t| *t != title).all(|t| !t.starts_with("Extract")),
        "ahead of the refactorings: {titles:?}"
    );
    for _ in 0..at {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
#[ignore = "needs basedpyright-langserver"]
fn alt_enter_offers_the_docstring_stub_create_function_from_usage_and_type_hints(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[
        ("pyproject.toml", b"[project]\nname = \"intent\"\nversion = \"0\"\n"),
        (".openidea/settings.toml", b"[editor]\ndocstringFormat = \"google\"\n"),
        ("tasks.py", INTENT_TASKS.as_bytes()),
    ];
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let root = rig.project().canonicalize().unwrap();
    let file = root.join("tasks.py");
    let view = open_focused(&mut rig, &file);
    let (ws, f) = (rig.ws.clone(), file.clone());
    rig.until("basedpyright's undefined build_report", move |cx| {
        ws.read_with(cx, |w, cx| {
            w.intel().read(cx).diagnostics_for(&f).iter().any(|d| d.message.contains("\"build_report\" is not defined"))
        })
    });

    // On the method's name: the docstring stub in the configured Google format.
    let add = INTENT_TASKS.find("def add").unwrap() + 5;
    context_action(&mut rig, &view, add, "Insert a documentation string stub");
    let text = rig_text(&mut rig.cx, &view);
    assert!(
        text.contains(
            "    def add(self, title: str, priority: int = 1) -> Task:\n        \"\"\"\n        \n\n        Args:\n            title:\n            priority:\n\n        Returns:\n\n        \"\"\"\n        return Task(title, priority)\n"
        ),
        "{text}"
    );
    let caret = view.read_with(&rig.cx, |v, cx| v.cursor(cx));
    assert_eq!((caret.line, caret.character), (9, 8), "the caret on the summary line");

    // On the undefined call: the function goes above the statement that calls it.
    let call = text.find("build_report").unwrap() + 3;
    context_action(&mut rig, &view, call, "Create function 'build_report'");
    let text = rig_text(&mut rig.cx, &view);
    assert!(text.contains("\n\n\ndef build_report(tasks):\n    pass\n\n\ndef main(tasks, limit=10):\n"), "{text}");
    let (ws, f) = (rig.ws.clone(), file.clone());
    rig.until("basedpyright resolves build_report", move |cx| {
        ws.read_with(cx, |w, cx| {
            !w.intel().read(cx).diagnostics_for(&f).iter().any(|d| d.message.contains("\"build_report\""))
        })
    });

    // On the function header: the defaulted parameter gets the type of its default.
    let main = text.find("def main").unwrap() + 5;
    context_action(&mut rig, &view, main, "Add type hints for function 'main'");
    assert!(rig_text(&mut rig.cx, &view).contains("def main(tasks, limit: int = 10):\n"));

    // One undo step each.
    rig.cx.dispatch_action(gpui_kit::component::input::Undo);
    rig.cx.run_until_parked();
    assert!(rig_text(&mut rig.cx, &view).contains("def main(tasks, limit=10):\n"));
}

/// A virtualenv made by `uv venv` at `dir` with `packages` installed by uv (from its cache or the index).
fn uv_venv(dir: &Path, packages: &[&str]) -> PathBuf {
    let ok = Command::new("uv").args(["venv", "-q"]).arg(dir).status().unwrap().success();
    assert!(ok, "uv venv {}", dir.display());
    let python = dir.join("bin/python");
    let ok = Command::new("uv").args(["pip", "install", "-q", "--python"]).arg(&python).args(packages).status();
    assert!(ok.unwrap().success(), "uv pip install {packages:?}");
    python
}

const PLOT: &str = "import matplotlib.pyplot as plt\n\nplt.plot([1, 2, 3], [1, 4, 9])\nplt.show()\nplt.figure()\nplt.bar([\"a\", \"b\"], [3, 5])\nplt.show()\nprint(\"shown\")\n";

#[gpui_kit::test]
#[ignore = "needs uv and matplotlib (from uv's cache or PyPI)"]
fn matplotlib_figures_of_a_run_and_the_console_land_in_the_plots_tool_window(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] =
        &[("pyproject.toml", b"[project]\nname = \"plots\"\nversion = \"0\"\n"), ("plot.py", PLOT.as_bytes())];
    let mut python = None;
    let mut rig = rig_prepared(cx, files, false, |project| {
        python = Some(uv_venv(&project.join(".venv"), &["matplotlib"]));
    });
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let root = rig.project().canonicalize().unwrap();
    let plots = rig.ws.read_with(&rig.cx, |w, _| w.plots());
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("stripe-Plots").is_none(), "no stripe button before the first figure");

    // A run's two plt.show() calls: two figures, the window up with the newest selected.
    let mut config = python_test("python", &["plot.py"], &root);
    config.is_test = false;
    config.command = python.unwrap().to_string_lossy().into_owned();
    let (code, text) = run_ended(&mut rig, config);
    assert_eq!(code, Some(0), "{text}");
    assert!(text.contains("shown"), "plt.show() returns at once: {text}");
    let p = plots.clone();
    rig.until("two figures", move |cx| p.read_with(cx, |p, _| p.plots.len() == 2));
    let (listed, selected) = plots.read_with(&rig.cx, |p, _| (p.plots.clone(), p.selected.clone()));
    assert_eq!(selected.as_ref(), listed.last(), "the newest figure is selected");
    for figure in &listed {
        let bytes = std::fs::read(figure).unwrap();
        assert!(bytes.starts_with(b"\x89PNG"), "{} is a PNG", figure.display());
    }
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("stripe-Plots").is_some(), "the right stripe shows the button");
    assert!(rig.cx.debug_bounds("plots-thumbnail-1").is_some(), "the window is shown");

    // A thumbnail selects its figure; Delete Plot removes it from the list and the disk.
    click(&mut rig, "plots-thumbnail-0");
    assert_eq!(plots.read_with(&rig.cx, |p, _| p.selected.clone()).as_ref(), listed.first());
    click(&mut rig, "plots-delete");
    assert_eq!(
        plots.read_with(&rig.cx, |p, _| (p.plots.clone(), p.selected.clone())),
        (vec![listed[1].clone()], Some(listed[1].clone()))
    );
    let gone = listed[0].clone();
    rig.until("the deleted figure's file", move |_| !gone.exists());

    // The Python Console's figures come the same way.
    rig.cx.dispatch_action(ide_gpui::pyconsole::ShowPythonConsole);
    rig.cx.update(|window, _| window.refresh());
    let console = rig.ws.read_with(&rig.cx, |w, _| w.python_console());
    console_idle(&mut rig, &console, "the console");
    console_enter(&mut rig, &console, "import matplotlib.pyplot as plt; plt.plot([3, 1]); plt.show()");
    let p = plots.clone();
    rig.until("the console's figure", move |cx| p.read_with(cx, |p, _| p.plots.len() == 2));

    // From the keyboard: Down selects the next figure, Delete removes it.
    click(&mut rig, "plots-thumbnail-0");
    rig.cx.simulate_keystrokes("down");
    let newest = plots.read_with(&rig.cx, |p, _| p.plots[1].clone());
    assert_eq!(plots.read_with(&rig.cx, |p, _| p.selected.clone()), Some(newest.clone()));
    rig.cx.simulate_keystrokes("delete");
    assert_eq!(plots.read_with(&rig.cx, |p, _| p.plots.clone()), [listed[1].clone()]);

    // Delete All Plots empties the window.
    click(&mut rig, "plots-delete-all");
    assert!(plots.read_with(&rig.cx, |p, _| p.plots.is_empty() && p.selected.is_none()));
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("plots-empty").is_some(), "the empty window explains itself");
    let last = listed[1].clone();
    rig.until("every figure's file", move |_| !last.exists() && !newest.exists());
}

#[gpui_kit::test]
fn another_project_in_the_window_shows_neither_the_last_ones_plots_nor_its_ignored_banner(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("main.py", b"print(1)\n")]);
    let plots = rig.ws.read_with(&rig.cx, |w, _| w.plots());
    let figure = rig.project().join(".cache/plots/1-1-0.png");
    rig.cx.update(|_, cx| plots.update(cx, |p, cx| p.add(figure.clone(), cx)));
    let requirements = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).requirements().clone());
    rig.cx.update(|_, cx| requirements.update(cx, |r, cx| r.ignore(cx)));
    let other = rig.dir.path().join("other");
    std::fs::create_dir(&other).unwrap();
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.load_project(other.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the other project", |cx| {
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root.ends_with("other")))
    });
    rig.cx.run_until_parked();
    plots.read_with(&rig.cx, |p, _| assert!(p.plots.is_empty() && p.selected.is_none(), "{:?}", p.plots));
    assert!(!requirements.read_with(&rig.cx, |r, _| r.ignored), "Ignore applied to the last project only");
}

#[gpui_kit::test]
fn the_python_console_clears_by_action_and_hides_its_variables(cx: &mut TestAppContext) {
    use ide_gpui::pyconsole::{ClearPythonConsole, ShowVariables, Status};
    let mut rig = common::rig(cx);
    rig.cx.dispatch_action(ide_gpui::pyconsole::ShowPythonConsole);
    rig.cx.run_until_parked();
    let console = rig.ws.read_with(&rig.cx, |w, _| w.python_console());
    let output = console.update(&mut rig.cx, |c, cx| {
        (c.status, c.no_interpreter) = (Status::Idle, false);
        cx.notify();
        c.output.clone()
    });
    output.update(&mut rig.cx, |t, cx| t.process("printed\r\n", cx));
    let c = console.clone();
    rig.until("the output", move |cx| c.read_with(cx, |c, cx| c.output_text(cx).contains("printed")));
    let focus = console.read_with(&rig.cx, gpui_kit::Focusable::focus_handle);
    rig.cx.update(|window, cx| window.focus(&focus, cx));
    rig.cx.run_until_parked();

    rig.cx.dispatch_action(ClearPythonConsole);
    assert!(!console.read_with(&rig.cx, |c, cx| c.output_text(cx).contains("printed")));

    let pane = "python-console-variables";
    assert!(rig.cx.debug_bounds(pane).is_some(), "shown by default");
    rig.cx.dispatch_action(ShowVariables);
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds(pane).is_none());
    let button = rig.cx.debug_bounds("console-show-variables").unwrap().center();
    rig.cx.simulate_click(button, Modifiers::default());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds(pane).is_some());
}

#[gpui_kit::test]
#[ignore = "needs python3 with venv and pip"]
fn an_unresolved_import_offers_to_install_its_package(cx: &mut TestAppContext) {
    let files: &[(&str, &[u8])] = &[("app.py", b"import tinypkg\nimport helpers\n"), ("src/helpers.py", b"")];
    let mut rig = rig_prepared(cx, files, false, |project| {
        let env = project.join(".venv");
        venv_with(&env, None, true);
        offline_wheel(&project.join("wheels"), "tinypkg", &env);
    });
    rig.trust();
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    let root = rig.project();
    let python = interpreters(&rig);
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.sync(Some(&root), true, cx)));
    settle(&mut rig, &python);
    let file = root.join("app.py");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx).unwrap());
    let missing = |line: u32, name: &str| ide_core::Diagnostic {
        range: ide_core::Range::new(ide_core::Pos::new(line, 7), ide_core::Pos::new(line, 14)),
        severity: ide_core::Severity::Error,
        message: format!("Import \"{name}\" could not be resolved"),
        source: Some("basedpyright".into()),
        code: Some("reportMissingImports".into()),
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let intel = rig.ws.read_with(&rig.cx, |w, _| w.intel().clone());
    let found = vec![missing(0, "tinypkg"), missing(1, "helpers")];
    rig.cx.update(|_, cx| intel.update(cx, |i, cx| i.publish(file.clone(), "test", found, cx)));

    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let offered = |rig: &mut Rig, range: std::ops::Range<usize>| {
        let state = state.clone();
        let tasks: Vec<_> = rig.cx.update(|window, cx| {
            let providers = state.read(cx).lsp().code_action_providers.clone();
            let own = providers.into_iter().filter(|p| p.id() == "python-install-package");
            own.map(|p| p.code_actions(state.clone(), range.clone(), window, cx)).collect()
        });
        let titles = Rc::new(RefCell::new(None));
        let out = titles.clone();
        rig.cx.update(|_, cx| {
            cx.spawn(async move |_| {
                let mut all = Vec::new();
                for t in tasks {
                    all.extend(t.await.unwrap().into_iter().map(|a| a.title));
                }
                *out.borrow_mut() = Some(all);
            })
            .detach()
        });
        rig.until("the fixes", |_| titles.borrow().is_some());
        titles.take().unwrap()
    };
    // `helpers` is the project's own module in `src/`.
    assert_eq!(offered(&mut rig, 20..20), Vec::<String>::new());
    assert_eq!(offered(&mut rig, 8..8), ["Install package tinypkg"]);

    rig.cx.update(|window, cx| {
        state.update(cx, |s, cx| s.set_selected_range(8..8, cx));
        let handle = state.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    });
    rig.cx.simulate_keystrokes("alt-shift-enter");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the package", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.contains("Package tinypkg installed")))
    });
    let probe = Command::new(root.join(".venv/bin/python")).args(["-c", "import tinypkg"]).status().unwrap();
    assert!(probe.success(), "the package is in the project's environment");
}

#[gpui_kit::test]
fn a_python_file_without_a_valid_interpreter_offers_to_choose_one(cx: &mut TestAppContext) {
    let gone: &[u8] = b"[languages.python]\ninterpreter = \"/gone/bin/python\"\n";
    let mut rig = rig_prepared(cx, &[("app.py", b"x = 1\n"), (".openidea/settings.toml", gone)], false, |_| {});
    rig.trust();
    let (python, root) = (interpreters(&rig), rig.project());
    let file = root.join("app.py");
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.update(|_, cx| python.update(cx, |p, cx| p.sync(Some(&root), true, cx)));
    // A settings change while the interpreters are being detected starts over after a pause.
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let changed = ide_core::IdeEvent::SettingsChanged { key: "languages".into() };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(ide_gpui::backend::BackendEvent::Ide(changed))));
    settle(&mut rig, &python);
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("python-interpreter-banner").is_some());
    let at = rig.cx.debug_bounds("python-interpreter-configure").unwrap().center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
    let bar = rig.ws.read_with(&rig.cx, |w, _| w.status_bar().clone());
    assert_eq!(bar.read_with(&rig.cx, |b, _| b.open_item()), Some(ide_gpui::statusbar::Item::Interpreter));
}

#[gpui_kit::test]
fn the_interpreter_settings_action_opens_the_project_file(cx: &mut TestAppContext) {
    let settings = ".openidea/settings.toml";
    let gone: &[u8] = b"[languages.python]\ninterpreter = \"/gone/bin/python\"\n";
    let (mut rig, _) = python_file(cx, &[("app.py", b"x = 1\n"), (settings, gone)], "x");
    let want = rig.project().join(settings);
    let ws = rig.ws.clone();
    rig.cx.dispatch_action(ide_gpui::python::PythonInterpreterSettings);
    rig.until("the interpreter settings file", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == want))
    });
}

/// A Python file open at `caret`, as F6 finds it.
fn python_file(cx: &mut TestAppContext, files: &[(&str, &[u8])], caret: &str) -> (Rig, Entity<DocView>) {
    let mut rig = rig_prepared(cx, files, false, |_| {});
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let file = rig.project().join(files[0].0);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the file", |cx| ws.read_with(cx, |w, cx| w.active_editor(cx).is_some()));
    rig.cx.run_until_parked();
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let text = std::str::from_utf8(files[0].1).unwrap();
    let row = text[..text.find(caret).unwrap()].matches('\n').count() as u32;
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.state.update(cx, |s, cx| {
                s.focus(window, cx);
                s.set_cursor_position(gpui_kit::component::input::Position::new(row, 0), window, cx)
            })
        })
    });
    rig.cx.run_until_parked();
    (rig, view)
}

const PRICES: &[u8] =
    b"import math\n\nRATE = 2\n\n\ndef total(n):\n    return math.ceil(n * RATE)\n\n\ndef other():\n    return 1\n";

#[gpui_kit::test]
#[ignore = "needs python3"]
fn f6_moves_the_function_at_the_caret_to_a_new_module_and_its_importers_follow(cx: &mut TestAppContext) {
    let app = b"from prices import other, total\n\nprint(total(3), other())\n";
    let (mut rig, view) = python_file(cx, &[("prices.py", PRICES), ("app.py", app)], "total");
    rig.cx.simulate_keystrokes("f6");
    let v = view.clone();
    rig.until("the card", |cx| v.read_with(cx, |v, _| v.moving.is_some()));
    let names = view.read_with(&rig.cx, |v, _| {
        v.moving.as_ref().unwrap().symbols.iter().map(|s| (s.name.clone(), s.selected)).collect::<Vec<_>>()
    });
    assert_eq!(names, [("RATE".into(), false), ("total".into(), true), ("other".into(), false)]);

    // The other function goes along: its box is clicked.
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds("move-element-2").unwrap();
    rig.cx.simulate_click(at.left_center() + gpui_kit::point(gpui_kit::px(8.), gpui_kit::px(0.)), Modifiers::none());
    let target = view.read_with(&rig.cx, |v, _| v.moving.as_ref().unwrap().target.clone());
    rig.cx.update(|window, cx| target.update(cx, |s, cx| s.set_value("lib/money.py", window, cx)));
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds("move-preview").unwrap().center();
    rig.cx.simulate_click(at, Modifiers::none());
    let v = view.clone();
    rig.until("the preview or a question", |cx| {
        v.read_with(cx, |v, _| v.moving.as_ref().is_some_and(|c| c.preview.is_some() || c.error.is_some()))
    });
    let root = rig.project();
    view.read_with(&rig.cx, |v, _| {
        let card = v.moving.as_ref().unwrap();
        assert_eq!(card.error, None);
        let files: Vec<_> = card.preview.as_ref().unwrap().files.iter().map(|f| f.path.as_str()).collect();
        assert!(files.contains(&"app.py") && files.contains(&"prices.py"), "{files:?}");
    });
    assert!(!root.join("lib/money.py").exists(), "a preview writes nothing");
    rig.cx.simulate_keystrokes("enter");
    let v = view.clone();
    rig.until("the move", |cx| v.read_with(cx, |v, _| v.moving.is_none()));
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let project = backend.host.project(&backend.window).unwrap();
    let text = |name: &str| ide_workspace::file_moves::read_text(&project.documents, &root.join(name)).unwrap();
    assert!(text("app.py").contains("from lib.money import"), "{}", text("app.py"));
    assert!(text("lib/money.py").contains("def total(n):") && text("lib/money.py").contains("def other"));
    assert!(text("lib/money.py").contains("from prices import RATE"), "{}", text("lib/money.py"));
    assert!(!text("prices.py").contains("def "), "{}", text("prices.py"));
}

#[gpui_kit::test]
#[ignore = "needs python3"]
fn a_refused_python_move_says_why_and_escape_returns_to_the_editor(cx: &mut TestAppContext) {
    let (mut rig, view) = python_file(cx, &[("prices.py", PRICES), ("taken.py", b"def total():\n    pass\n")], "total");
    rig.cx.simulate_keystrokes("f6");
    let v = view.clone();
    rig.until("the card", |cx| v.read_with(cx, |v, _| v.moving.is_some()));
    let target = view.read_with(&rig.cx, |v, _| v.moving.as_ref().unwrap().target.clone());
    rig.cx.update(|window, cx| target.update(cx, |s, cx| s.set_value("taken.py", window, cx)));
    rig.cx.run_until_parked();
    rig.cx.simulate_keystrokes("enter");
    let v = view.clone();
    rig.until("the refusal", |cx| v.read_with(cx, |v, _| v.moving.as_ref().is_some_and(|c| c.error.is_some())));
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("move-error").is_some());
    rig.cx.simulate_keystrokes("escape");
    rig.cx.run_until_parked();
    assert!(view.read_with(&rig.cx, |v, _| v.moving.is_none()));
    let focused = rig.cx.update(|window, cx| view.read(cx).state.read(cx).focus_handle(cx).is_focused(window));
    assert!(focused);
}
