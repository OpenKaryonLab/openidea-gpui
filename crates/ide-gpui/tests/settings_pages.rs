//! The Settings pages act on the live IDE after Apply: inspection profiles hide squiggles, Code
//! Style indents reach Reformat Code, the soft wrap and font options reach open editors, and the
//! list editors write the records other features read.

mod common;

use gpui_kit::{AppContext as _, Entity, TestAppContext};
use ide_core::{Diagnostic, IdeEvent, Pos, Range, Severity};
use ide_gpui::backend::BackendEvent;
use ide_gpui::settings::{Draft, PageScope};
use serde_json::{Value as Json, json};
use std::path::Path;

fn open(rig: &mut common::Rig, name: &str) -> Entity<ide_gpui::editor::DocView> {
    let file = rig.project().join(name);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let (ws, path) = (rig.ws.clone(), rig.project().join(name));
    let is_it = move |w: &ide_gpui::workspace::Workspace, cx: &gpui_kit::App| {
        w.active_editor(cx).is_some_and(|v| v.read(cx).path == path)
    };
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| is_it(w, cx)));
    rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
}

fn draft(rig: &mut common::Rig) -> Entity<Draft> {
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|_, cx| cx.new(|_| Draft::new(backend)))
}

/// Sets `edits` in the user settings and applies them; waits for the write.
fn apply(rig: &mut common::Rig, edits: &[(&str, Json)]) {
    apply_in(rig, PageScope::Global, edits)
}

/// Applies what `draft` holds now; waits for the write.
fn apply_draft(rig: &mut common::Rig, draft: &Entity<Draft>) {
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    let d = draft.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&d, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
    rig.cx.run_until_parked();
}

fn apply_in(rig: &mut common::Rig, scope: PageScope, edits: &[(&str, Json)]) {
    let draft = draft(rig);
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            if scope != PageScope::Global {
                d.set_scope(ide_workspace::SettingsScope::Project, cx);
            }
            for (key, value) in edits {
                d.set(key, value.clone(), scope, cx);
            }
        })
    });
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true), "{:?}", rig.cx.update(|_, cx| draft.read(cx).error().map(str::to_owned)));
    rig.cx.run_until_parked();
}

fn diagnostic(rig: &mut common::Rig, path: &Path, source: &str, code: Option<&str>) {
    let item = Diagnostic {
        range: Range::new(Pos::new(0, 0), Pos::new(0, 3)),
        severity: Severity::Warning,
        message: format!("{source} says no"),
        source: None,
        code: code.map(str::to_owned),
        unnecessary: false,
        deprecated: false,
        server: None,
    };
    let events = rig.ws.read_with(&rig.cx, |w, _| w.backend().events.clone());
    let event = IdeEvent::Diagnostics { path: path.to_path_buf().into(), source: source.into(), items: vec![item] };
    rig.cx.update(|_, cx| events.update(cx, |_, cx| cx.emit(BackendEvent::Ide(event))));
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn disabling_an_inspection_removes_its_squiggle(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"bad code\n")]);
    let view = open(&mut rig, "a.txt");
    let file = rig.project().join("a.txt");
    diagnostic(&mut rig, &file, "rust-analyzer", Some("unused"));
    assert_eq!(view.read_with(&rig.cx, |v, cx| v.diagnostics_shown(cx)), 1);

    apply(&mut rig, &[("inspections.default", json!({ "lsp:rust-analyzer": { "enabled": false } }))]);
    rig.until("the squiggle goes", |cx| view.read_with(cx, |v, cx| v.diagnostics_shown(cx)) == 0);
    let counts = rig.ws.read_with(&rig.cx, |w, cx| w.intel().read(cx).counts());
    assert_eq!(counts, (0, 0), "Problems counts follow the profile");

    // A code's own override: the server's other diagnostics stay.
    apply(&mut rig, &[("inspections.default", json!({ "lsp:rust-analyzer:unused": { "severity": "error" } }))]);
    rig.until("the squiggle is back", |cx| view.read_with(cx, |v, cx| v.diagnostics_shown(cx)) == 1);
    let counts = rig.ws.read_with(&rig.cx, |w, cx| w.intel().read(cx).counts());
    assert_eq!(counts, (1, 0), "the severity override makes it an error");
}

#[gpui_kit::test]
fn a_language_indent_is_what_reformat_code_asks_for(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("A.kt", b"fun main() {\n}\n"), ("a.go", b"package a\n")]);
    let kotlin = open(&mut rig, "A.kt");
    assert_eq!(kotlin.read_with(&rig.cx, |v, _| v.format_indent().width()), 4);
    apply(&mut rig, &[("editor.codeStyle.languages.kotlin.indent", json!(2))]);
    rig.until("the Kotlin indent", |cx| kotlin.read_with(cx, |v, _| v.format_indent().width()) == 2);
    assert!(kotlin.read_with(&rig.cx, |v, _| v.format_indent().insert_spaces));

    let go = open(&mut rig, "a.go");
    apply_in(&mut rig, PageScope::Chosen, &[("editor.codeStyle.languages.go.tabSize", json!(2))]);
    rig.until("the Go tab size", |cx| go.read_with(cx, |v, _| v.format_indent().tab_size) == 2);
    let text = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap();
    assert!(text.contains("tabSize = 2"), "{text}");
}

#[gpui_kit::test]
fn extra_python_paths_belong_to_the_interpreter_even_when_editing_a_project(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let python = rig.project().join("interpreter");
    std::fs::write(&python, "").unwrap();
    let library = rig.dir.path().join("library");
    std::fs::create_dir(&library).unwrap();
    let key = python.to_string_lossy().into_owned();
    apply_in(
        &mut rig,
        PageScope::Chosen,
        &[
            ("languages.python.interpreter", json!(key)),
            ("languages.python.interpreterPaths", json!({(key): [library]})),
            ("languages.python.hiddenInterpreters", json!(["other"])),
        ],
    );
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let settings = ide_host::ops::project::settings_get(&backend.host, &backend.window);
    assert_eq!(ide_sdk::apply::interpreter_user_paths(&python, &settings), [library]);
    assert_eq!(settings.languages.python.hidden_interpreters, ["other"]);
    let local = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap();
    assert!(local.contains("interpreter = "), "{local}");
    assert!(!local.contains("interpreterPaths") && !local.contains("hiddenInterpreters"), "{local}");
}

#[gpui_kit::test]
#[ignore = "needs python3 and basedpyright-langserver"]
fn applying_an_interpreter_path_resolves_an_import_in_the_open_editor(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(
        cx,
        &[
            ("pyproject.toml", b"[project]\nname = \"demo\"\nversion = \"0\"\n"),
            ("main.py", b"import fancylib\n\nvalue: int = fancylib.greet()\n"),
        ],
    );
    rig.trust();
    let output =
        std::process::Command::new("python3").args(["-c", "import sys; print(sys.executable)"]).output().unwrap();
    assert!(output.status.success());
    let python = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    let library = rig.dir.path().join("library");
    std::fs::create_dir(&library).unwrap();
    std::fs::write(library.join("fancylib.py"), "def greet() -> str:\n    return 'hello'\n").unwrap();
    apply_in(&mut rig, PageScope::Chosen, &[("languages.python.interpreter", json!(python))]);
    open(&mut rig, "main.py");
    let file = rig.project().join("main.py");
    let ws = rig.ws.clone();
    rig.until("the missing import", |cx| {
        ws.read_with(cx, |w, cx| {
            w.intel().read(cx).diagnostics_for(&file).iter().any(|d| d.message.contains("fancylib"))
        })
    });
    apply_in(&mut rig, PageScope::Chosen, &[("languages.python.interpreterPaths", json!({(python): [library]}))]);
    // A fresh type error proves the new server analysed the library, even if diagnostics momentarily clear.
    rig.until("basedpyright infers the return type from the added folder", |cx| {
        ws.read_with(cx, |w, cx| {
            let issues = w.intel().read(cx).diagnostics_for(&file);
            issues.iter().any(|d| d.message.contains("str") && d.message.contains("int"))
                && !issues.iter().any(|d| d.message.contains("fancylib"))
        })
    });
}

#[gpui_kit::test]
fn an_unset_override_is_removed_not_stored_as_zero(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    apply(&mut rig, &[("editor.codeStyle.languages.kotlin.indent", json!(2))]);
    apply(&mut rig, &[("editor.codeStyle.languages.kotlin.indent", Json::Null)]);
    let text = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(!text.contains("indent"), "{text}");
}

#[gpui_kit::test]
fn soft_wrap_and_the_editor_font_reach_open_editors(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let view = open(&mut rig, "a.txt");
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let wraps = |rig: &mut common::Rig| rig.cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx)[0]);
    assert!(wraps(&mut rig));
    apply(&mut rig, &[("editor.softWrap", json!(false))]);
    rig.until("no soft wrap", |cx| !cx.update(|_, cx| ide_gpui::viewopts::shown(&state, cx)[0]));

    apply(&mut rig, &[("editor.fontFamily", json!("DejaVu Sans Mono")), ("editor.fontSize", json!(17.0))]);
    rig.until("the code font", |_| {
        let (family, size) = ide_gpui::theme::code_font();
        family.as_ref() == "DejaVu Sans Mono" && size == 17.0
    });
    let text = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(text.contains("fontSize = 17"), "{text}");
}

#[gpui_kit::test]
fn the_parameter_info_delay_is_read_when_the_popup_is_due(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    apply(&mut rig, &[("editor.completion.parameterInfoDelay", json!(250))]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let settings = ide_host::ops::project::settings_get(&backend.host, &backend.window);
    assert_eq!(settings.editor.completion.parameter_info_delay, 250);
}

#[gpui_kit::test]
fn the_rows_editor_writes_scopes_and_file_type_patterns(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::files::{FILE_TYPE_COLUMNS, FILE_TYPES};
    use ide_gpui::settings::rows::{RECORDS, RowsView};
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    // A field the rows do not show, which the file type codec has to keep.
    apply(&mut rig, &[("files.fileTypes", json!({ "rust": { "hashbangs": ["rust-script"] } }))]);
    let draft = draft(&mut rig);
    let rows = |rig: &mut common::Rig, key, columns, codec| {
        let d = draft.clone();
        rig.cx.update(|window, cx| cx.new(|cx| RowsView::new(d, key, columns, codec, PageScope::Global, window, cx)))
    };
    let scopes = rows(&mut rig, "scopes", &[("name", "Name"), ("pattern", "Pattern")], RECORDS);
    let types = rows(&mut rig, "files.fileTypes", FILE_TYPE_COLUMNS, FILE_TYPES);
    rig.cx.update(|window, cx| {
        scopes.update(cx, |v, cx| {
            v.fill(&["Generated", "file:gen//*"], window, cx);
            v.add(window, cx);
            v.fill(&["Other", "file:other//*"], window, cx);
            v.add(window, cx);
            v.remove(1, cx);
        });
        types.update(cx, |v, cx| {
            v.fill(&["rust", "*.foo"], window, cx);
            v.add(window, cx);
            v.fill(&["toml", "*.lock"], window, cx);
            v.add(window, cx);
            v.remove(1, cx);
        });
    });
    let shown = rig.cx.update(|_, cx| (scopes.read(cx).items(cx), types.read(cx).items(cx)));
    assert_eq!(shown.0, [["Generated", "file:gen//*"]]);
    assert_eq!(shown.1, [["rust", "*.foo"]]);
    apply_draft(&mut rig, &draft);

    let settings = rig.cx.update(|_, cx| ide_gpui::backend::Backend::settings(cx)).unwrap();
    assert_eq!(settings.scopes.len(), 1);
    assert_eq!((settings.scopes[0].name.as_str(), settings.scopes[0].pattern.as_str()), ("Generated", "file:gen//*"));
    let rust = &settings.files.file_types["rust"];
    assert_eq!(rust.patterns, ["*.foo"]);
    assert_eq!(rust.hashbangs, ["rust-script"], "the codec keeps what the rows do not show");
    assert!(!settings.files.file_types.contains_key("toml"));
}

#[gpui_kit::test]
fn a_project_map_edit_does_not_copy_the_user_entries_into_the_project_file(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    apply(&mut rig, &[("terminal.env", json!({"TOKEN": "secret", "SHARED": "1"}))]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let own = json!({"SHARED": "1"}).to_string();
    ide_host::ops::project::settings_set(
        &backend.host,
        &backend.window,
        ide_workspace::SettingsScope::Project,
        "terminal.env".into(),
        own,
    )
    .unwrap();
    let draft = draft(&mut rig);
    let shown = rig.cx.update(|_, cx| draft.read(cx).get("terminal.env", PageScope::Chosen));
    assert_eq!(shown, json!({"TOKEN": "secret", "SHARED": "1"}));
    let edit = json!({"TOKEN": "secret", "SHARED": "1", "EXTRA": "1"});
    apply_in(&mut rig, PageScope::Chosen, &[("terminal.env", edit)]);
    let text = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap();
    assert!(text.contains("EXTRA") && text.contains("SHARED") && !text.contains("secret"), "{text}");
}

#[gpui_kit::test]
fn project_dictionary_and_profile_choice_go_to_the_project_file(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    apply(
        &mut rig,
        &[
            ("spelling.projectWords", json!(["zork"])),
            ("spelling.ideWords", json!(["quux"])),
            ("inspections.profile", json!("project")),
        ],
    );
    let project = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap();
    let global = std::fs::read_to_string(rig.dir.path().join("config/settings.toml")).unwrap();
    assert!(project.contains("zork") && project.contains("profile") && !project.contains("quux"), "{project}");
    assert!(global.contains("quux") && !global.contains("zork") && !global.contains("profile"), "{global}");
}

#[gpui_kit::test]
fn the_color_scheme_and_its_attribute_overrides_recolor_the_editor(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let keyword = |rig: &mut common::Rig| {
        rig.cx.update(|_, cx| ide_gpui::theme::highlight(cx).style.syntax.style("keyword").and_then(|s| s.color))
    };
    let background = |rig: &mut common::Rig| rig.cx.update(|_, cx| ide_gpui::theme::code_background(cx));
    let light = (keyword(&mut rig), background(&mut rig));

    apply(&mut rig, &[("editor.colorScheme", json!("solarized-dark"))]);
    rig.until("the Solarized keyword colour", |cx| {
        cx.update(|_, cx| ide_gpui::theme::highlight(cx).style.syntax.style("keyword").and_then(|s| s.color)) != light.0
    });
    assert_ne!(background(&mut rig), light.1, "the scheme brings its editor background");

    let overrides = json!({ "solarized-dark": { "keyword": { "foreground": "#ff0000", "bold": true } } });
    apply(&mut rig, &[("editor.colorOverrides", overrides)]);
    let red = ide_gpui::theme::css_color("#ff0000");
    rig.until("the overridden keyword", |cx| {
        cx.update(|_, cx| ide_gpui::theme::highlight(cx).style.syntax.style("keyword").and_then(|s| s.color)) == red
    });
    let bold =
        rig.cx.update(|_, cx| ide_gpui::theme::highlight(cx).style.syntax.style("keyword").and_then(|s| s.font_weight));
    assert_eq!(bold, Some(gpui_kit::FontWeight::BOLD));

    apply(&mut rig, &[("editor.colorScheme", json!("theme-default"))]);
    rig.until("the theme's own scheme", |cx| {
        cx.update(|_, cx| ide_gpui::theme::highlight(cx).style.syntax.style("keyword").and_then(|s| s.color)) == light.0
    });
}

#[gpui_kit::test]
fn the_hard_wrap_guide_follows_the_project_code_style(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.rs", b"fn main() {}\n")]);
    let view = open(&mut rig, "a.rs");
    assert_eq!(view.read_with(&rig.cx, |v, _| v.margin_column), 120);
    apply_in(&mut rig, PageScope::Chosen, &[("editor.codeStyle.languages.rust.hardWrapAt", json!(80))]);
    rig.until("the project margin", |cx| view.read_with(cx, |v, _| v.margin_column) == 80);
}

#[gpui_kit::test]
fn a_go_inlay_hint_toggle_writes_its_category_and_keeps_the_others(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.go", b"package a\n")]);
    apply_in(&mut rig, PageScope::Chosen, &[("languages.go.inlayHints.rangeVariableTypes", json!(true))]);
    let text = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap();
    assert!(text.contains("rangeVariableTypes = true"), "{text}");
    let saved: ide_core::settings::Settings = toml::from_str(&text).unwrap();
    let hints = saved.languages.go.inlay_hints;
    assert!(hints.range_variable_types && hints.constant_values && !hints.parameter_names);
}

#[gpui_kit::test]
fn a_file_type_pattern_changes_the_language_of_an_open_editor(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.foo", b"fn main() {\n    let x = 1;\n}\n")]);
    let view = open(&mut rig, "a.foo");
    assert_ne!(view.read_with(&rig.cx, |v, _| v.language.clone()), "rust");
    apply(&mut rig, &[("files.fileTypes", json!({ "rust": { "patterns": ["*.foo"] } }))]);
    rig.until("the Rust editor", |cx| view.read_with(cx, |v, _| v.language == "rust"));
    let grammar = view.read_with(&rig.cx, |v, cx| v.state.read(cx).language_name().to_string());
    assert_eq!(grammar, "rust", "the open view highlights it as Rust");
    assert_eq!(
        view.read_with(&rig.cx, |v, cx| v.state.read(cx).text().to_string()),
        "fn main() {\n    let x = 1;\n}\n"
    );
}

#[gpui_kit::test]
fn this_project_only_gives_the_project_its_own_background_image(cx: &mut TestAppContext) {
    const PATH: &str = "appearance.backgroundImage.path";
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    apply(&mut rig, &[(PATH, json!("/all.png")), ("appearance.backgroundImage.opacity", json!(30))]);
    let shown = |rig: &mut common::Rig| rig.cx.update(|_, cx| rig.ws.read(cx).background_image(cx).path);
    assert_eq!(shown(&mut rig), "/all.png");
    let draft = draft(&mut rig);
    rig.cx.update(|_, cx| draft.update(cx, |d, cx| d.set_background_here(true, cx)));
    apply_draft(&mut rig, &draft);
    let file = rig.project().join(".openidea/settings.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("/all.png") && text.contains("opacity = 30"), "starts as the user's: {text}");

    rig.cx.update(|_, cx| draft.update(cx, |d, cx| d.set(PATH, json!("/own.png"), PageScope::Global, cx)));
    apply_draft(&mut rig, &draft);
    rig.cx.run_until_parked();
    assert_eq!(shown(&mut rig), "/own.png");
    let user = rig.cx.update(|_, cx| ide_gpui::backend::Backend::settings(cx)).unwrap();
    assert_eq!(user.appearance.background_image.path, "/all.png", "other projects keep the user's");

    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| {
            d.set_background_here(false, cx);
            assert_eq!(d.get(PATH, PageScope::Global), json!("/all.png"));
        })
    });
    apply_draft(&mut rig, &draft);
    rig.cx.run_until_parked();
    assert_eq!(shown(&mut rig), "/all.png");
    assert!(!std::fs::read_to_string(&file).unwrap_or_default().contains("backgroundImage"));
}

#[gpui_kit::test]
fn a_file_type_of_ones_own_colours_its_open_files(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::files::{CUSTOM_TYPE_COLUMNS, CUSTOM_TYPES};
    use ide_gpui::settings::rows::RowsView;
    let mut rig = common::rig_with(cx, &[("a.acme", b"rule x ;; note\n(* a *) 12\n")]);
    let view = open(&mut rig, "a.acme");
    let draft = draft(&mut rig);
    let types = rig.cx.update(|window, cx| {
        let (draft, key) = (draft.clone(), "files.customFileTypes");
        let types =
            cx.new(|cx| RowsView::new(draft, key, CUSTOM_TYPE_COLUMNS, CUSTOM_TYPES, PageScope::Global, window, cx));
        types.update(cx, |v, cx| {
            for name in ["Acme", "Gone", "Acme"] {
                v.fill(&[name, ";;", "(* *)", "rule, end rule | on", "yes"], window, cx);
                v.add(window, cx);
            }
        });
        types
    });
    let ids = |rig: &mut common::Rig| {
        rig.cx.update(|_, cx| types.read(cx).items(cx).into_iter().map(|r| r[5].clone()).collect::<Vec<_>>())
    };
    assert_eq!(ids(&mut rig), ["custom-acme", "custom-acme-2", "custom-gone"]);
    rig.cx.update(|_, cx| types.update(cx, |v, cx| v.remove(2, cx)));
    assert_eq!(ids(&mut rig), ["custom-acme", "custom-acme-2"]);
    apply_draft(&mut rig, &draft);
    let settings = rig.cx.update(|_, cx| ide_gpui::backend::Backend::settings(cx)).unwrap();
    let acme = &settings.files.custom_file_types["custom-acme"];
    assert_eq!(acme.keywords, [vec!["rule", "end rule"], vec!["on"]]);
    assert!(acme.ignore_case);

    apply(&mut rig, &[("files.fileTypes", json!({ "custom-acme": { "patterns": ["*.acme"] } }))]);
    rig.until("the type", |cx| view.read_with(cx, |v, _| v.language == "custom-acme"));
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let coloured = |cx: &gpui_kit::VisualTestContext| -> Vec<(u32, u32, u32)> {
        state.read_with(cx, |s, _| {
            let tokens = s.lsp().semantic_tokens_cache().iter();
            tokens.map(|(r, _)| (r.start.line, r.start.character, r.end.character)).collect()
        })
    };
    rig.until_clocked("its colours", |cx| coloured(cx).len() == 4);
    assert_eq!(coloured(&rig.cx), [(0, 0, 4), (0, 7, 14), (1, 0, 7), (1, 8, 10)]);
}

#[gpui_kit::test]
fn a_todo_pattern_of_the_settings_shows_its_matches_in_the_todo_window(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.rs", b"// TODO: one\n// NOTE: two\n")]);
    let (backend, editors) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.editors().clone()));
    let panel = rig.cx.update(|window, cx| cx.new(|cx| ide_gpui::todo::TodoPanel::new(backend, editors, window, cx)));
    let scan_keywords = |rig: &mut common::Rig| {
        rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.refresh(cx)));
        let p = panel.clone();
        rig.until("the scan", move |cx| p.read_with(cx, |p, _| !p.running()));
        let shown = panel.read_with(&rig.cx, |p, cx| p.shown(cx));
        shown.into_iter().flat_map(|(_, items)| items.into_iter().map(|i| i.1)).collect::<Vec<_>>()
    };
    assert_eq!(scan_keywords(&mut rig), vec!["TODO"]);
    apply(&mut rig, &[("todo.patterns", json!([{ "pattern": "\\bNOTE\\b", "icon": "info" }]))]);
    assert_eq!(scan_keywords(&mut rig), vec!["NOTE"]);
}

#[gpui_kit::test]
fn an_edited_live_template_expands_with_its_new_text_after_apply(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::templates::LiveTemplatesView;
    use ide_gpui::templates as t;
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let draft = draft(&mut rig);
    let view = rig.cx.update(|window, cx| cx.new(|cx| LiveTemplatesView::new(draft.clone(), window, cx)));
    let main = view.read_with(&rig.cx, |v, cx| v.templates(cx)).into_iter().find(|t| t.id == "rust.main").unwrap();
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.select(&main, window, cx);
            v.set_body("fn main() {\n    println!(\"edited\");$END$\n}", window, cx);
            v.save(cx);
        })
    });
    assert!(rig.cx.update(|_, cx| draft.read(cx).modified()), "the edit waits for Apply");
    let config = rig.dir.path().join("config");
    assert!(!config.join(t::LIVE_FILE).exists());

    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
    let user = t::User::load(&config);
    let main = t::applicable(&user, "rust", std::path::Path::new("main.rs"), true, None)
        .into_iter()
        .find(|t| t.abbrev == "main")
        .unwrap();
    assert!(main.body.contains("edited"), "{}", main.body);
    assert!(!rig.cx.update(|_, cx| draft.read(cx).modified()));
}

#[gpui_kit::test]
fn a_postfix_template_of_the_user_is_added_edited_and_deleted(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::postfix::PostfixView;
    use ide_gpui::templates::CustomPostfix;
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let draft = draft(&mut rig);
    let view = rig.cx.update(|window, cx| cx.new(|cx| PostfixView::new(draft.clone(), window, cx)));
    let own = CustomPostfix { key: "tap".into(), body: "tap($EXPR$)$END$".into(), ..Default::default() };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.show_group("rust", window, cx);
            v.fill(&CustomPostfix { key: "not a key".into(), ..own.clone() }, window, cx);
            v.store(true, cx);
            assert!(v.options(cx).custom.is_empty(), "a key with spaces cannot be typed after a dot");
            v.fill(&own, window, cx);
            v.store(true, cx);
        })
    });
    let custom = |rig: &common::Rig| view.read_with(&rig.cx, |v, cx| v.options(cx).custom);
    let [added] = custom(&rig).try_into().unwrap();
    assert_eq!((added.group.as_str(), added.key.as_str()), ("rust", "tap"));
    assert!(rig.cx.update(|_, cx| draft.read(cx).modified()), "the edit waits for Apply");
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.fill(&CustomPostfix { key: "tap2".into(), statement: true, ..added.clone() }, window, cx);
            v.store(false, cx);
        })
    });
    assert_eq!(custom(&rig), [CustomPostfix { key: "tap2".into(), statement: true, ..added }]);
    rig.cx.update(|window, cx| view.update(cx, |v, cx| v.delete(window, cx)));
    assert!(custom(&rig).is_empty());
}

#[gpui_kit::test]
fn a_built_in_postfix_template_is_edited_copied_and_restored(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::postfix::{PostfixView, builtin};
    use ide_gpui::templates::CustomPostfix;
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let draft = draft(&mut rig);
    let view = rig.cx.update(|window, cx| cx.new(|cx| PostfixView::new(draft.clone(), window, cx)));
    let original = builtin("go.rr").unwrap();
    let edited = CustomPostfix { key: "chk".into(), expression_types: vec!["call".into()], ..original.clone() };
    rig.cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.show_group("go", window, cx);
            v.fill(&edited, window, cx);
            v.store(false, cx);
            let options = v.options(cx);
            let kept = &options.overrides["go.rr"];
            assert_eq!((kept.key.as_str(), kept.expression_types.as_slice()), ("chk", &["call".to_owned()][..]));
            assert!(options.custom.is_empty());

            v.store(true, cx);
            let [copy] = v.options(cx).custom.try_into().unwrap();
            assert_eq!((copy.source_id.as_str(), copy.key.as_str()), ("go.rr", "chk"));
            assert!(copy.id.starts_with("custom.go."));

            v.fill(&edited, window, cx);
            v.delete(window, cx);
            assert!(v.options(cx).overrides.is_empty() && v.options(cx).custom.len() == 1);
            v.store(false, cx);
            assert_eq!(v.options(cx).overrides["go.rr"].key, original.key, "the fields show the built-in again");
        })
    });
}

#[gpui_kit::test]
fn a_folded_live_template_group_hides_its_rows_until_a_template_is_saved_into_it(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::templates::LiveTemplatesView;
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n")]);
    let draft = draft(&mut rig);
    let (view, window) = {
        let draft = draft.clone();
        rig.cx.update(|_, cx| {
            let mut made = None;
            let handle = gpui_kit::open_window(gpui_kit::WindowOptions::default(), cx, |window, cx| {
                let view = cx.new(|cx| LiveTemplatesView::new(draft, window, cx));
                made = Some(view.clone());
                view
            });
            (made.unwrap(), handle.unwrap())
        })
    };
    let mut cx = gpui_kit::VisualTestContext::from_window(window.0, &rig.cx);
    let first = view.read_with(&cx, |v, cx| v.templates(cx)).remove(0);
    let row = |cx: &mut gpui_kit::VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("live-template-0").is_some()
    };
    assert!(row(&mut cx));
    view.update(&mut cx, |v, cx| v.toggle_group(&first.group, cx));
    assert!(!row(&mut cx), "the rows of the folded group are gone");
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.select(&first, window, cx);
            v.save(cx);
        })
    });
    assert!(row(&mut cx), "saving a template into the group opens it");
}

#[gpui_kit::test]
fn switching_tabs_saves_the_edited_file_only_with_save_on_tab_switch(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[("a.txt", b"a\n"), ("b.txt", b"b\n"), ("c.txt", b"c\n")]);
    let edit = |rig: &mut common::Rig, view: &Entity<ide_gpui::editor::DocView>| {
        let state = view.read_with(&rig.cx, |v, _| v.state.clone());
        rig.cx.update(|window, cx| state.update(cx, |s, cx| s.insert("x".to_owned(), window, cx)));
        rig.until("the edit", |cx| view.read_with(cx, |v, _| v.is_dirty()));
    };
    let a = open(&mut rig, "a.txt");
    edit(&mut rig, &a);
    open(&mut rig, "b.txt");
    let file = rig.project().join("a.txt");
    rig.until("a.txt saved", |_| std::fs::read_to_string(&file).unwrap().starts_with('x'));

    apply(&mut rig, &[("files.autoSave", json!(false))]);
    let c = open(&mut rig, "c.txt");
    edit(&mut rig, &c);
    open(&mut rig, "b.txt");
    rig.cx.run_until_parked();
    assert!(c.read_with(&rig.cx, |v, _| v.is_dirty()), "c.txt keeps its edit unsaved");
    assert_eq!(std::fs::read_to_string(rig.project().join("c.txt")).unwrap(), "c\n");
}

#[gpui_kit::test]
fn shell_integration_is_opt_in_for_new_terminal_tabs(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let root = rig.project();
    let tab = || ide_gpui::term::tab_options(&backend.effective().terminal, &root, None, None, 80, 24);
    let config = rig.dir.path().join("config");
    let persisted = || ide_workspace::SettingsStore::load(&config, Some(&root)).effective().terminal.shell_integration;
    let first = tab();
    assert!(!first.shell_integration && !persisted());
    apply(&mut rig, &[("terminal.shellIntegration", json!(true))]);
    assert!(tab().shell_integration && persisted());
    assert!(!first.shell_integration);
    apply(&mut rig, &[("terminal.shellIntegration", json!(false))]);
    assert!(!tab().shell_integration && !persisted());
}

#[gpui_kit::test]
fn the_actions_on_save_page_writes_the_options_the_save_reads(cx: &mut TestAppContext) {
    let mut rig = common::rig_with(cx, &[]);
    let pages = rig.cx.update(|_, cx| ide_gpui::settings::pages(cx));
    let page = pages.iter().find(|page| page.id == "tools.actionsOnSave").unwrap();
    let keys =
        ["editor.formatOnSave", "actionsOnSave.optimizeImports", "actionsOnSave.rearrange", "actionsOnSave.cleanup"];
    assert!(keys.iter().all(|key| page.keys().iter().any(|k| k == key)));
    let config = rig.dir.path().join("config");
    let root = rig.project();
    let persisted = || {
        let s = ide_workspace::SettingsStore::load(&config, Some(&root)).effective();
        (
            s.editor.format_on_save,
            s.actions_on_save.optimize_imports,
            s.actions_on_save.rearrange,
            s.actions_on_save.cleanup,
        )
    };
    assert_eq!(persisted(), (false, false, false, false));
    apply(&mut rig, &[("actionsOnSave.rearrange", json!(true))]);
    assert_eq!(persisted(), (false, false, true, false));
    let all: Vec<_> = keys.iter().map(|k| (*k, json!(true))).collect();
    apply(&mut rig, &all);
    assert_eq!(persisted(), (true, true, true, true));
}

#[gpui_kit::test]
fn choosing_xcode_restarts_sourcekit_and_sets_the_project_developer_dir(cx: &mut TestAppContext) {
    // The same protocol as the real server, without requiring a particular Xcode installation.
    let (mut rig, log) = common::rig_fake_with(cx, &[("main.fk", b"let x = 0\n")], |root| {
        let language = root.parent().unwrap().join("config/languages/fake.toml");
        let config = std::fs::read_to_string(&language).unwrap().replace("fake-ls", "sourcekit-lsp");
        std::fs::write(language, config).unwrap();
    });
    let pages = rig.cx.update(|_, cx| ide_gpui::settings::pages(cx));
    let swift = pages.iter().find(|page| page.id == "languages.swift").unwrap();
    let key = "languages.swift.xcode";
    assert!(swift.keys().iter().any(|k| k == key));
    open(&mut rig, "main.fk");
    let opens = || {
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| line.starts_with("textDocument/didOpen "))
            .count()
    };
    rig.until("sourcekit-lsp opened the document", |_| opens() == 1);
    let app = "/Applications/Xcode-Beta.app";
    apply_in(&mut rig, PageScope::Chosen, &[(key, json!(app))]);
    rig.until("sourcekit-lsp reopened the document", |_| opens() >= 2);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let project = backend.host.project(&backend.window).unwrap();
    assert_eq!(project.settings.effective().languages.swift.xcode, app);
    let developer_dir = || {
        ide_core::project_env::for_dir(&project.root)
            .iter()
            .find(|(k, _)| k == "DEVELOPER_DIR")
            .and_then(|(_, v)| v.clone())
    };
    assert_eq!(developer_dir(), Some(Path::new(app).join("Contents/Developer").into_os_string()));
    apply_in(&mut rig, PageScope::Chosen, &[(key, json!(""))]);
    rig.until("the default Xcode", |_| opens() >= 3 && developer_dir().is_none());
}

fn debugger_launches(cx: &mut TestAppContext) -> Vec<Json> {
    let mut launches = Vec::new();
    let mut rig = common::rig(cx);
    for enabled in [false, true] {
        apply_in(
            &mut rig,
            PageScope::Global,
            &[
                ("debugger.stepping.skipClassesEnabled", json!(enabled)),
                ("debugger.stepping.skipClasses", json!(["Worker"])),
            ],
        );
        let settings = rig.ws.read_with(&rig.cx, |w, _| w.backend().effective());
        let mut launch = ide_dap::LaunchConfig {
            name: "Example".into(),
            adapter: "java-debug".into(),
            request: "launch".into(),
            program: None,
            args: Vec::new(),
            cwd: None,
            env: Default::default(),
            extra_json: None,
        };
        ide_gpui::python::apply_debugger_settings(&mut launch, &settings.debugger);
        let args: Json = serde_json::from_str(launch.extra_json.as_deref().unwrap()).unwrap();
        assert_eq!(args["stepFilters"]["skipClasses"], if enabled { json!(["Worker"]) } else { json!([]) });
        launches.push(args);
    }
    launches
}

#[gpui_kit::test]
fn debugger_filters_applied_on_the_settings_page_reach_the_next_java_launch(cx: &mut TestAppContext) {
    assert_eq!(debugger_launches(cx).len(), 2);
}

#[gpui_kit::test]
#[ignore = "requires python3, a JDK, OPENIDEA_TEST_JDTLS and OPENIDEA_TEST_JAVA_DEBUG"]
fn java_step_into_skips_only_the_class_filtered_on_the_settings_page(cx: &mut TestAppContext) {
    let launches = debugger_launches(cx);
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/java_step_filters.py");
    let result = std::process::Command::new("python3")
        .arg("-I")
        .arg(fixture)
        .arg(std::env::var_os("OPENIDEA_TEST_JDTLS").expect("JDT LS home"))
        .arg(std::env::var_os("OPENIDEA_TEST_JAVA_DEBUG").expect("java-debug bundle"))
        .arg(serde_json::to_string(&launches).unwrap())
        .status()
        .unwrap();
    assert!(result.success());
}

#[gpui_kit::test]
fn adding_jdk_homes_in_a_project_updates_the_global_sdk_registry(cx: &mut TestAppContext) {
    let mut rig = common::rig(cx);
    let home = rig.dir.path().join("local jdk");
    std::fs::create_dir(&home).unwrap();
    let value = json!([home]);
    apply_in(&mut rig, PageScope::Chosen, &[("languages.java.addedJdks", value)]);
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let global = ide_host::ops::project::settings_get_global(&backend.host);
    assert_eq!(global.languages.java.added_jdks, [home.to_string_lossy().into_owned()]);
    let local = std::fs::read_to_string(rig.project().join(".openidea/settings.toml")).unwrap_or_default();
    assert!(!local.contains("addedJdks"));
}

/// Settings › Android shows the SDK the project resolves to and what it lacks, and follows a
/// `local.properties` written while the page is open once the backend says the SDK changed.
#[gpui_kit::test]
fn the_android_page_shows_the_sdk_and_follows_its_changes(cx: &mut TestAppContext) {
    use ide_gpui::settings::pages::{android::SdkView, cmake::current};
    let mut rig = common::rig_with(cx, &[("settings.gradle", b"")]);
    let root = rig.project();
    let (first, second) = (root.join("sdk-a"), root.join("sdk-b"));
    for sdk in [&first, &second] {
        std::fs::create_dir_all(sdk.join("platforms")).unwrap();
    }
    std::fs::create_dir_all(second.join("platform-tools")).unwrap();
    std::fs::write(second.join("platform-tools/adb").with_extension(std::env::consts::EXE_EXTENSION), "").unwrap();
    // A backslash is an escape in a properties file.
    let properties = |sdk: &Path| {
        let dir = sdk.to_string_lossy().replace('\\', r"\\");
        std::fs::write(root.join("local.properties"), format!("sdk.dir={dir}\n"))
    };
    properties(&first).unwrap();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let b = backend.clone();
    rig.cx.update(|window, cx| ide_gpui::settings::open(b, Some("languages.android"), window, cx));
    let shown = |cx: &mut gpui_kit::VisualTestContext| {
        cx.update(|window, cx| {
            window.refresh();
            let view = current::<SdkView>(cx)?;
            view.read(cx).shown(cx)
        })
    };
    rig.until("the first SDK", |cx| shown(cx).is_some());
    let (sdk, source, problems) = shown(&mut rig.cx).unwrap();
    assert_eq!(sdk.as_deref(), Some(&*first.to_string_lossy()));
    assert!(source.unwrap().starts_with("sdk.dir in local.properties"));
    assert!(problems[0].contains("platform-tools"), "{problems:?}");
    assert!(rig.cx.debug_bounds("android-sdk").is_some());

    properties(&second).unwrap();
    backend.emit(IdeEvent::AndroidSdkChanged { root: root.clone().into() });
    let second = second.to_string_lossy().into_owned();
    rig.until("the second SDK", |cx| shown(cx).is_some_and(|s| s.0.as_ref() == Some(&second)));
    assert!(!shown(&mut rig.cx).unwrap().2.iter().any(|p| p.contains("platform-tools")));
}

/// Clicks the element `selector`.
fn click(rig: &mut common::Rig, selector: &'static str) {
    rig.cx.update(|window, _| window.refresh());
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is on screen")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::default());
    rig.cx.run_until_parked();
}

/// Opens the menu of the button `selector` and chooses its entry `n`, counted from one, with the keyboard.
fn choose(rig: &mut common::Rig, selector: &'static str, n: usize) {
    click(rig, selector);
    for _ in 0..n {
        rig.cx.simulate_keystrokes("down");
    }
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
}

/// Editor › Inspections: a profile is imported, exported, filtered, copied, emptied and deleted, all of it staged.
#[gpui_kit::test]
fn inspection_profiles_are_managed_on_their_page(cx: &mut TestAppContext) {
    const GEAR: &str = "inspection-profile-actions";
    let mut rig = common::rig_with(cx, &[("a.py", b"x = 1\n")]);
    rig.cx.update(|_, cx| ide_gpui::keymap::bind(cx));
    rig.trust();
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    rig.cx.update(|window, cx| ide_gpui::settings::open(backend, Some("editor.inspections"), window, cx));
    rig.until("the page", |cx| {
        cx.update(|window, _| window.refresh());
        cx.debug_bounds(GEAR).is_some()
    });
    let view = rig.cx.update(|_, cx| ide_gpui::settings::dialog_view(cx)).expect("Settings is open");
    let draft = view.read_with(&rig.cx, |v, _| v.draft.clone());
    let staged = |rig: &common::Rig, key: &str, scope| {
        draft.read_with(&rig.cx, |d, _| d.get(&format!("inspections.{key}"), scope))
    };

    // Import: the file becomes the IDE's profile, selected.
    let file = rig.project().join("strict.json");
    let strict = json!({
        "format": "openidea.inspection-profile", "version": 1, "name": "Strict", "description": "Team rules",
        "overrides": { "lsp:ruff": { "severity": "error" } },
    });
    std::fs::write(&file, strict.to_string()).unwrap();
    // The entry follows Delete, which a built-in profile skips.
    let import = |rig: &mut common::Rig, entry: usize| {
        choose(rig, GEAR, entry);
        let chosen = file.clone();
        rig.cx.simulate_path_prompt_response(move |_| Some(vec![chosen]));
        rig.cx.run_until_parked();
    };
    import(&mut rig, 3);
    assert_eq!(staged(&rig, "profile", PageScope::Project), "ide:strict");
    let profiles = staged(&rig, "ideProfiles", PageScope::Global);
    assert_eq!(profiles["strict"]["description"], "Team rules");
    assert_eq!(profiles["strict"]["overrides"], json!({ "lsp:ruff": { "severity": "error" } }));

    // A second one of the name asks; Keep Both numbers it.
    import(&mut rig, 4);
    click(&mut rig, "profile-keep-both");
    assert_eq!(staged(&rig, "profile", PageScope::Project), "ide:strict-2");
    assert_eq!(staged(&rig, "ideProfiles", PageScope::Global)["strict-2"]["name"], "Strict 2");
    import(&mut rig, 4);
    click(&mut rig, "profile-overwrite");
    assert_eq!(staged(&rig, "profile", PageScope::Project), "ide:strict");
    assert_eq!(staged(&rig, "ideProfiles", PageScope::Global).as_object().unwrap().len(), 2);

    // Export writes what is staged.
    choose(&mut rig, GEAR, 5);
    let target = rig.project().join("out.json");
    let out = target.clone();
    rig.cx.simulate_new_path_selection(move |_| Some(out));
    rig.cx.run_until_parked();
    rig.until("the file", |_| target.exists());
    assert_eq!(serde_json::from_str::<Json>(&std::fs::read_to_string(&target).unwrap()).unwrap(), strict);

    // The severity menu: All severities, then Error.
    let shown = |rig: &mut common::Rig, row: &'static str| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.debug_bounds(row).is_some()
    };
    assert!(shown(&mut rig, "inspection-lsp:ruff") && shown(&mut rig, "inspection-builtin:spelling"));
    choose(&mut rig, "inspection-severity-filter", 2);
    assert!(shown(&mut rig, "inspection-lsp:ruff") && !shown(&mut rig, "inspection-builtin:spelling"));
    choose(&mut rig, "inspection-severity-filter", 1);

    // Reset to Empty, then Copy to Project.
    choose(&mut rig, GEAR, 7);
    let empty = staged(&rig, "ideProfiles", PageScope::Global)["strict"]["overrides"].clone();
    assert_eq!(empty["lsp:ruff"], json!({ "enabled": false }));
    assert_eq!(empty["builtin:spelling"], json!({ "enabled": false }));
    choose(&mut rig, GEAR, 2);
    assert_eq!(staged(&rig, "profile", PageScope::Project), "project:strict");
    assert_eq!(staged(&rig, "projectProfiles", PageScope::Project)["strict"]["overrides"], empty);

    // Delete asks first and falls back to the level's default.
    choose(&mut rig, GEAR, 3);
    assert_eq!(staged(&rig, "profile", PageScope::Project), "project:strict");
    rig.cx.simulate_keystrokes("enter");
    rig.cx.run_until_parked();
    assert_eq!(staged(&rig, "profile", PageScope::Project), "project");

    // Nothing was written until Apply.
    let settings = rig.ws.read_with(&rig.cx, |w, _| w.backend().effective());
    assert!(settings.inspections.ide_profiles.is_empty());
    apply_draft(&mut rig, &draft);
    let settings = rig.ws.read_with(&rig.cx, |w, _| w.backend().effective());
    assert_eq!(settings.inspections.ide_profiles.len(), 2);
    assert_eq!(settings.inspections.profile, "project");
}
