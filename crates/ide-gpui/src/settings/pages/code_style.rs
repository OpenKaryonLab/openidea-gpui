//! Editor › Code Style (General, Formatter and the per-language Tabs and Indents) and Editor ›
//! Inspections (web: `pages/editor/codeStyle.tsx`, `InspectionsPanel.tsx`).

use crate::inspections::{self, BUILTINS};
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use crate::theme::metrics;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::*;
use ide_core::settings::{InspectionLevel, InspectionOverride};
use serde_json::Value as Json;
use std::collections::BTreeMap;

/// Languages with a Code Style page of their own: id, name.
const LANGUAGES: &[(&str, &str)] = &[
    ("c", "C"),
    ("cpp", "C++"),
    ("go", "Go"),
    ("java", "Java"),
    ("javascript", "JavaScript"),
    ("kotlin", "Kotlin"),
    ("python", "Python"),
    ("rust", "Rust"),
    ("typescript", "TypeScript"),
];

const LEVELS: &[(InspectionLevel, &str)] = &[
    (InspectionLevel::Error, "Error"),
    (InspectionLevel::Warning, "Warning"),
    (InspectionLevel::WeakWarning, "Weak Warning"),
    (InspectionLevel::ServerProblem, "Server Problem"),
    (InspectionLevel::Typo, "Typo"),
    (InspectionLevel::None, "No highlighting"),
];

pub(super) fn pages() -> Vec<PageSpec> {
    let mut pages = vec![
        PageSpec::new("editor.codeStyle", groups::EDITOR, "Code Style")
            .order(30)
            .keywords(&["indent", "tab size", "line separator", "hard wrap", "formatter", "editorconfig"])
            .project_scope()
            .section(Section::new(
                "General",
                vec![
                    Opt::select(
                        "editor.codeStyle.lineSeparator",
                        "Line separator",
                        &[
                            ("system", "System-dependent"),
                            ("lf", "Unix and macOS (\\n)"),
                            ("crlf", "Windows (\\r\\n)"),
                            ("cr", "Classic Mac OS (\\r)"),
                        ],
                    ),
                    Opt::int("editor.codeStyle.hardWrapAt", "Hard wrap at", 1, 1000),
                    Opt::int("editor.tabSize", "Tab size", 1, 16),
                    Opt::toggle("editor.insertSpaces", "Use spaces for indents"),
                    Opt::toggle("editor.codeStyle.detectIndents", "Detect and use existing file indents for editing"),
                    Opt::toggle("editor.codeStyle.editorconfig", "Enable EditorConfig support"),
                ],
            ))
            .section(Section::new(
                "Formatter",
                vec![
                    Opt::list("editor.codeStyle.doNotFormat", "Do not format")
                        .hint("Comma-separated globs Reformat Code skips, e.g. *.min.js, generated/**"),
                    Opt::toggle(
                        "editor.codeStyle.formatterTagsEnabled",
                        "Turn formatter on/off with markers in code comments",
                    ),
                    Opt::text("editor.codeStyle.formatterOffTag", "Formatter off"),
                    Opt::text("editor.codeStyle.formatterOnTag", "Formatter on"),
                    Opt::toggle("editor.codeStyle.formatterTagsRegexp", "Markers are regular expressions"),
                ],
            )),
        PageSpec::new("editor.inspections", groups::EDITOR, "Inspections")
            .order(40)
            .keywords(&["inspection profile", "severity", "squiggle", "highlighting level", "lint"])
            .section(Section::plain(vec![
                Opt::select(
                    "inspections.profile",
                    "Inspection profile",
                    &[("default", "Default"), ("project", "Project Default")],
                )
                .hint("Default is kept with the IDE, Project Default with the project."),
                Opt::custom("Inspections", &["disable inspection", "language server"], render_inspections),
            ])),
    ];
    for (i, (id, name)) in LANGUAGES.iter().enumerate() {
        let key = |field: &str| format!("editor.codeStyle.languages.{id}.{field}");
        let mut indents = vec![
            Opt::int(key("tabSize"), "Tab size", 0, 16),
            Opt::int(key("indent"), "Indent", 0, 16),
            Opt::int(key("hardWrapAt"), "Hard wrap at", 0, 1000),
        ];
        if *id == "java" {
            indents.push(Opt::select(
                key("formatter"),
                "Formatter",
                &[("", "Language server default"), ("intellij", "IntelliJ IDEA"), ("custom", "Eclipse XML file")],
            ));
            indents.push(Opt::text(key("formatterPath"), "Eclipse formatter file"));
        }
        pages.push(
            PageSpec::new(format!("editor.codeStyle.{id}"), groups::EDITOR, format!("Code Style › {name}"))
                .order(31 + i as i32)
                .keywords(&["code style", "indent", "tabs and indents"])
                .project_scope()
                .section(Section::new(
                    "Tabs and Indents",
                    indents.into_iter().map(|o| o.hint("0 uses the General value.")).collect(),
                )),
        );
    }
    pages
}

/// The profile the page edits, by the profile in effect: `Project Default` lives with the project.
fn profile_key(draft: &Draft) -> (&'static str, PageScope) {
    if draft.has_project() && draft.get("inspections.profile", PageScope::Project) == "project" {
        ("inspections.project", PageScope::Project)
    } else {
        ("inspections.default", PageScope::Global)
    }
}

/// Inspection ids to list: the checks the IDE runs, the project's language servers, and any the
/// profile already mentions.
fn inspection_rows(draft: &Draft, profile: &BTreeMap<String, InspectionOverride>) -> Vec<(String, String, String)> {
    let mut rows: Vec<(String, String, String)> =
        BUILTINS.iter().map(|b| (b.id.to_owned(), b.name.to_owned(), b.group.to_owned())).collect();
    let backend = draft.backend();
    let mut servers: Vec<String> = backend
        .host
        .project(&backend.window)
        .map(|p| p.lsp.servers().into_iter().map(|s| s.name).collect())
        .unwrap_or_default();
    servers.extend(profile.keys().filter_map(|k| k.strip_prefix("lsp:").map(str::to_owned)));
    servers.sort();
    servers.dedup();
    for server in servers {
        rows.push((format!("lsp:{server}"), server.clone(), "Language servers".into()));
    }
    for (id, item) in profile {
        if item.structural.is_some()
            && let Some(name) = id.strip_prefix("structural:")
        {
            rows.push((id.clone(), name.to_owned(), "Structural search".into()));
        }
    }
    rows
}

fn render_inspections(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let d = draft.read(cx);
    let (key, scope) = profile_key(d);
    let profile: BTreeMap<String, InspectionOverride> = serde_json::from_value(d.get(key, scope)).unwrap_or_default();
    let rows = inspection_rows(d, &profile);
    let theme = cx.theme();
    let (muted, border) = (theme.muted_foreground, theme.border);
    let mut list = div().flex().flex_col().w_full().border_1().border_color(border).rounded(px(6.));
    let mut group = String::new();
    for (i, (id, name, row_group)) in rows.into_iter().enumerate() {
        if row_group != group {
            group = row_group.clone();
            list = list.child(
                div()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .text_size(metrics::fs_small())
                    .text_color(muted)
                    .child(crate::locale::text(&row_group)),
            );
        }
        let own = profile.get(&id).cloned().unwrap_or_default();
        let enabled = own.enabled.unwrap_or_else(|| inspections::enabled_by_default(&id));
        let level = own
            .severity
            .or_else(|| BUILTINS.iter().find(|b| b.id == id).and_then(|b| b.level))
            .map_or("As reported", |l| LEVELS.iter().find(|(v, _)| *v == l).map_or("As reported", |(_, n)| *n));
        let toggle = {
            let (draft, id) = (draft.clone(), id.clone());
            move |checked: &bool, _: &mut Window, cx: &mut App| {
                let checked = *checked;
                edit(&draft, &id, cx, |o| o.enabled = Some(checked));
            }
        };
        let menu = {
            let (draft, id) = (draft.clone(), id.clone());
            move |mut menu: gpui_kit::component::menu::PopupMenu, _: &mut Window, _: &mut Context<_>| {
                for (value, label) in LEVELS {
                    let (draft, id, value) = (draft.clone(), id.clone(), *value);
                    menu = menu.item(PopupMenuItem::new(crate::locale::text(label)).on_click(move |_, _, cx| {
                        edit(&draft, &id, cx, |o| o.severity = Some(value));
                    }));
                }
                menu
            }
        };
        let name = if id.starts_with("builtin:") { crate::locale::text(&name).to_string() } else { name };
        let selector = format!("inspection-{id}");
        list = list.child(
            div()
                .id(("inspection-row", i))
                .debug_selector(move || selector.clone())
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .child(Checkbox::new(("inspection-on", i)).checked(enabled).on_click(toggle))
                .child(div().flex_1().min_w_0().truncate().child(name))
                .child(
                    Button::new(("inspection-level", i))
                        .label(crate::locale::text(level))
                        .small()
                        .ghost()
                        .dropdown_caret(true)
                        .dropdown_menu(menu),
                ),
        );
    }
    list.into_any_element()
}

/// Changes inspection `id` in the profile being edited; an override left empty goes away.
fn edit(draft: &Entity<Draft>, id: &str, cx: &mut App, change: impl FnOnce(&mut InspectionOverride)) {
    draft.update(cx, |d, cx| {
        let (key, scope) = profile_key(d);
        let mut profile: BTreeMap<String, InspectionOverride> =
            serde_json::from_value(d.get(key, scope)).unwrap_or_default();
        let entry = profile.entry(id.to_owned()).or_default();
        change(entry);
        if entry.enabled == Some(inspections::enabled_by_default(id)) {
            entry.enabled = None;
        }
        if *entry == InspectionOverride::default() {
            profile.remove(id);
        }
        d.set(key, without_nulls(serde_json::to_value(profile).unwrap_or_default()), scope, cx);
    });
}

/// TOML has no null: unset fields are left out.
fn without_nulls(value: Json) -> Json {
    match value {
        Json::Object(map) => {
            Json::Object(map.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, without_nulls(v))).collect())
        }
        other => other,
    }
}
