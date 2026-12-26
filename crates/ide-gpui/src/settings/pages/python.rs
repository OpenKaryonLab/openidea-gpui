//! Languages & Frameworks › Python and its Interpreters, Testing, Profiler and Docstrings pages, and Tools › Ruff and
//! Black (web: `PythonInterpreterPage.tsx`, `PythonInterpretersPage.tsx`, `InterpreterPathsDialog.tsx`,
//! `PythonTestingPage.tsx`, `PythonProfilerPage.tsx`, `DocstringsPage.tsx`, `FormatterPage.tsx`). Writing
//! `languages.python.interpreter` or an interpreter's paths restarts the Python language servers on the new
//! interpreter; the status bar item follows the setting.

use super::sdk_picker;
use crate::locale::Note;
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops;
use ide_sdk::SdkKind;
use ide_sdk::python::PythonPackage;
use serde_json::Value as Json;
use std::path::PathBuf;

const INTERPRETER: &str = "languages.python.interpreter";
const PATHS: &str = "languages.python.interpreterPaths";

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.python", groups::LANGUAGES, "Python")
            .order(60)
            .keywords(&[
                "interpreter",
                "virtualenv",
                "venv",
                "packages",
                "pip",
                "pyright",
                "conda",
                "ty",
                "lightweight",
            ])
            .project_scope()
            .section(Section::new(
                "Python Interpreter",
                vec![
                    sdk_picker(
                        "Python interpreter",
                        SdkKind::Python,
                        INTERPRETER,
                        "Auto (project virtualenv, else python3)",
                    ),
                    Opt::text(INTERPRETER, "Interpreter path")
                        .hint("Runs, tests, the console and the Python language servers use this interpreter."),
                    Opt::toggle("languages.python.lightweightAnalysis", "Prefer ty for lightweight analysis").hint(
                        "Falls back to the available type checker. Disable for BasedPyright and Rope integration.",
                    ),
                    Opt::toggle("languages.python.activateVirtualenv", "Activate virtualenv in new terminals"),
                    Opt::toggle("languages.python.showPlotsInToolWindow", "Show plots in the Plots tool window"),
                ],
            ))
            .section(Section::new("Packages", vec![Opt::custom("Installed packages", &["pip list"], packages)])),
        PageSpec::new("languages.python.interpreters", groups::LANGUAGES, "Python › All Interpreters")
            .order(61)
            .keywords(&["interpreter paths", "sys.path", "hide interpreter", "add interpreter"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::list("languages.python.hiddenInterpreters", "Hidden interpreters")
                    .hint("Detected interpreters that are not listed."),
            ]))
            .section(Section::new(
                "Interpreter Paths",
                vec![Opt::custom("Extra folders on sys.path", &["sys.path", "interpreter paths"], interpreter_paths)],
            )),
        PageSpec::new("languages.python.testing", groups::LANGUAGES, "Python › Testing")
            .order(62)
            .keywords(&["pytest", "unittest", "test runner"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::select(
                    "languages.python.testRunner",
                    "Default test runner",
                    &[("auto", "Autodetect"), ("pytest", "pytest"), ("unittest", "Unittests")],
                )
                .hint("The gutter runs tests and Create Test writes them with this runner."),
            ])),
        PageSpec::new("languages.python.profiler", groups::LANGUAGES, "Python › Profiler")
            .order(63)
            .keywords(&["cprofile", "py-spy", "yappi", "profile"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::select(
                    "languages.python.profiler",
                    "Profiler",
                    &[("auto", "Auto"), ("cprofile", "cProfile"), ("py-spy", "py-spy"), ("yappi", "yappi")],
                )
                .hint("Auto: py-spy where it is installed and samples without root, else cProfile. yappi tells threads and asyncio tasks apart."),
            ])),
        PageSpec::new("languages.python.docstrings", groups::LANGUAGES, "Python › Docstrings")
            .order(64)
            .keywords(&["docstring format", "rest", "google", "numpy", "epytext"])
            .section(Section::plain(vec![Opt::select(
                "editor.docstringFormat",
                "Docstring format",
                &[
                    ("plain", "Plain"),
                    ("rest", "reStructuredText"),
                    ("epytext", "Epytext"),
                    ("google", "Google"),
                    ("numpy", "NumPy"),
                ],
            )])),
        PageSpec::new("languages.python.externalDocs", groups::LANGUAGES, "Python › External Documentation")
            .order(64)
            .keywords(&["documentation urls", "external docs", "sphinx"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::pairs("languages.python.externalDocs", "Documentation URLs").hint(
                    "acme.shop=https://docs.acme.dev/{module}.html#{qname}; {name} is what follows the prefix. They come before the known pages of the standard library and common packages.",
                ),
            ])),
        formatter("ruff", "Ruff", 65, true),
        formatter("black", "Black", 66, false),
    ]
}

fn formatter(id: &'static str, name: &'static str, order: i32, ruff: bool) -> PageSpec {
    let key = |k: &str| format!("languages.{id}.{k}");
    let mut options = vec![
        Opt::text(key("path"), format!("{name} executable"))
            .hint("Empty: the project interpreter's environment, then PATH."),
        Opt::toggle(key("runOnSave"), "Run on save"),
        Opt::toggle(key("prefer"), "Use instead of the language server's formatting"),
    ];
    if ruff {
        options.insert(
            1,
            Opt::text(key("configurationDirectory"), "Configuration").hint(
                "A folder holding ruff.toml or pyproject.toml, or the configuration file; empty: Ruff's own lookup.",
            ),
        );
        options.push(Opt::toggle(key("fixOnSave"), "Apply safe fixes on save (ruff check --fix-only)"));
    }
    PageSpec::new(format!("languages.python.{id}"), groups::LANGUAGES, format!("Python › {name}"))
        .order(order)
        .keywords(&["formatter", "reformat", "python formatter"])
        .project_scope()
        .section(Section::plain(options))
}

/// What the page last loaded: the interpreter's packages, or why there are none.
struct Packages {
    interpreter: Option<String>,
    loading: bool,
    list: Result<Vec<PythonPackage>, Note>,
}

impl Default for Packages {
    fn default() -> Self {
        Self { interpreter: None, loading: false, list: Ok(Vec::new()) }
    }
}

impl Global for Packages {}

/// The packages of the interpreter the page shows (as typed, else the effective one), loaded off the UI thread.
fn packages(draft: &Entity<Draft>, scope: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let chosen = draft.read(cx).get(INTERPRETER, scope).as_str().unwrap_or_default().trim().to_owned();
    let theme = cx.theme();
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let state = cx.default_global::<Packages>();
    if state.interpreter.as_deref() != Some(chosen.as_str()) {
        state.interpreter = Some(chosen.clone());
        state.loading = true;
        state.list = Ok(Vec::new());
        let wanted = state.interpreter.clone();
        let backend = draft.read(cx).backend().clone();
        let task = backend.call(cx, move |host, w| async move {
            let python = match chosen.as_str() {
                "" => ops::sdk::sdk_python_effective(&host, &w, None).await?.map(|p| p.into_path_buf()),
                path => Some(PathBuf::from(path)),
            };
            let Some(python) = python else { return Ok(None) };
            ops::sdk::sdk_python_packages(&host, &w, python, false, RequestId::next()).await.map(Some)
        });
        cx.spawn(async move |cx| {
            let result = task.await;
            cx.update(|cx| {
                let state = cx.default_global::<Packages>();
                if state.interpreter == wanted {
                    state.loading = false;
                    state.list = match result {
                        Ok(Some(list)) => Ok(list),
                        Ok(None) => Err(Note::Fixed("No interpreter found.")),
                        Err(e) => Err(Note::Error(e.message)),
                    };
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }
    let state = cx.default_global::<Packages>();
    match (&state.list, state.loading) {
        (_, true) => div().text_color(muted).child(crate::locale::text("Loading packages…")).into_any_element(),
        (Err(e), _) => div().text_color(danger).child(e.show()).into_any_element(),
        (Ok(list), _) if list.is_empty() => {
            div().text_color(muted).child(crate::locale::text("No packages installed.")).into_any_element()
        }
        (Ok(list), _) => div()
            .id("python-packages")
            .max_h(px(220.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(list.iter().map(|p| {
                div()
                    .flex()
                    .gap_4()
                    .child(div().w(px(220.)).truncate().child(p.name.clone()))
                    .child(div().text_color(muted).child(p.version.clone()))
            }))
            .into_any_element(),
    }
}

/// The interpreter whose extra paths the page edits: the one typed on the Python page, else the first added one.
fn paths_owner(draft: &Draft, scope: PageScope) -> Option<String> {
    let chosen = draft.get(INTERPRETER, scope).as_str().unwrap_or_default().trim().to_owned();
    (!chosen.is_empty() && !chosen.starts_with("target:")).then_some(chosen)
}

/// The extra `sys.path` folders of `owner` in `paths` (`{interpreter: [folders]}`).
pub fn folders_of(paths: &Json, owner: &str) -> Vec<String> {
    paths
        .get(owner)
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

/// `paths` with the folders of `owner` replaced (an interpreter without folders is dropped).
pub fn with_folders(paths: &Json, owner: &str, folders: Vec<String>) -> Json {
    let mut map = paths.as_object().cloned().unwrap_or_default();
    if folders.is_empty() {
        map.remove(owner);
    } else {
        map.insert(owner.to_owned(), Json::Array(folders.into_iter().map(Json::String).collect()));
    }
    Json::Object(map)
}

/// Problems of typed folders (missing, not a folder), checked like the host checks them before use.
#[derive(Default)]
struct PathProblems(Vec<(String, Option<Note>)>);

impl Global for PathProblems {}

fn interpreter_paths(draft: &Entity<Draft>, scope: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let danger = cx.theme().danger;
    let Some(owner) = paths_owner(draft.read(cx), scope) else {
        return div()
            .text_color(muted)
            .child(crate::locale::text("Choose an interpreter on the Python page to give it extra folders."))
            .into_any_element();
    };
    let all = draft.read(cx).get(PATHS, scope);
    let folders = folders_of(&all, &owner);
    let unchecked: Vec<String> = {
        let known = &cx.default_global::<PathProblems>().0;
        folders.iter().filter(|f| !known.iter().any(|(k, _)| k == *f)).cloned().collect()
    };
    if !unchecked.is_empty() {
        let backend = draft.read(cx).backend().clone();
        let asked = unchecked.clone();
        let task = backend
            .call(cx, move |host, w| async move { ops::sdk::sdk_python_user_path_problems(&host, &w, asked).await });
        cx.default_global::<PathProblems>().0.extend(unchecked.iter().map(|f| (f.clone(), None)));
        cx.spawn(async move |cx| {
            let Ok(problems) = task.await else { return };
            cx.update(|cx| {
                let known = &mut cx.default_global::<PathProblems>().0;
                for (folder, problem) in unchecked.into_iter().zip(problems) {
                    if let Some(entry) = known.iter_mut().find(|(k, _)| *k == folder) {
                        entry.1 = problem.map(|p| match p {
                            ide_sdk::apply::UserPathProblem::Missing => Note::Fixed("Not an existing folder"),
                            ide_sdk::apply::UserPathProblem::Invalid => Note::Fixed("Not an absolute path"),
                        });
                    }
                }
                cx.refresh_windows();
            });
        })
        .detach();
    }
    let problems = cx.default_global::<PathProblems>().0.clone();
    let rows = folders.iter().enumerate().map(|(i, folder)| {
        let problem = problems.iter().find(|(k, _)| k == folder).and_then(|(_, p)| p.clone());
        let (draft, owner, all, folders) = (draft.clone(), owner.clone(), all.clone(), folders.clone());
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().truncate().child(folder.clone()))
            .children(problem.map(|p| div().text_color(danger).child(p.show())))
            .child(
                Button::new(("python-path-remove", i)).label(crate::locale::text("Remove")).small().ghost().on_click(
                    move |_, _, cx| {
                        let mut rest = folders.clone();
                        rest.remove(i);
                        let value = with_folders(&all, &owner, rest);
                        draft.update(cx, |d, cx| d.set(PATHS, value, scope, cx));
                    },
                ),
            )
    });
    let add = {
        let (draft, owner, all, folders) = (draft.clone(), owner.clone(), all.clone(), folders.clone());
        Button::new("python-path-add").label(crate::locale::text("Add Folder…")).small().on_click(move |_, _, cx| {
            let chosen = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(crate::locale::text("Add")),
            });
            let (draft, owner, all, folders) = (draft.clone(), owner.clone(), all.clone(), folders.clone());
            cx.spawn(async move |cx| {
                let Ok(Ok(Some(paths))) = chosen.await else { return };
                let Some(dir) = paths.into_iter().next() else { return };
                let mut next = folders;
                let dir = dir.to_string_lossy().into_owned();
                if !next.contains(&dir) {
                    next.push(dir);
                }
                let value = with_folders(&all, &owner, next);
                cx.update(|cx| draft.update(cx, |d, cx| d.set(PATHS, value, scope, cx)));
            })
            .detach();
        })
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(muted).child(crate::locale::message(
            "Added to sys.path of {interpreter}",
            "interpreter",
            &owner,
        )))
        .children(rows)
        .child(div().flex().child(add))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn extra_folders_are_kept_per_interpreter() {
        let all = serde_json::json!({ "/a/python": ["/x"], "/b/python": ["/y"] });
        assert_eq!(folders_of(&all, "/a/python"), ["/x"]);
        let more = with_folders(&all, "/a/python", vec!["/x".into(), "/z".into()]);
        assert_eq!(more, serde_json::json!({ "/a/python": ["/x", "/z"], "/b/python": ["/y"] }));
        assert_eq!(with_folders(&more, "/b/python", vec![]), serde_json::json!({ "/a/python": ["/x", "/z"] }));
        assert_eq!(folders_of(&Json::Null, "/a/python"), Vec::<String>::new());
    }
}
