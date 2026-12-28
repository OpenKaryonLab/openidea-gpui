//! Editor › General, Code Completion, Font, Color Scheme, Inlay Hints and Natural Languages › Spelling
//! (web: `pages/editor/general.tsx`, `font.tsx`, `colorScheme.tsx`, `InlayHintsPanel.tsx`, `spelling.tsx`).

use crate::settings::rows::{Codec, Column, rows_with};
use crate::settings::{Opt, PageSpec, Section, groups};
use crate::viewopts::MAX_SCROLL_OFFSET;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::{App, IntoElement as _, ParentElement as _, Styled as _, div};
use serde_json::{Map, Value as Json};

const OVERRIDE_COLUMNS: &[Column] = &[
    ("scheme", "Scheme: light, dark, dark-hc, solarized-light, solarized-dark"),
    ("attribute", "Attribute, e.g. keyword"),
    ("foreground", "Foreground, e.g. #cc7832"),
    ("style", "Style: bold, italic, bold italic or plain"),
];

/// `editor.colorOverrides` (scheme → attribute → override) as one row per attribute.
const OVERRIDES: Codec = Codec { read: read_overrides, write: write_overrides };

fn read_overrides(value: &Json, _: &[Column]) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    for (scheme, attributes) in value.as_object().into_iter().flatten() {
        for (attribute, o) in attributes.as_object().into_iter().flatten() {
            let flag = |k: &str| o.get(k).and_then(Json::as_bool);
            let style = match (flag("bold"), flag("italic")) {
                (Some(true), Some(true)) => "bold italic",
                (Some(true), _) => "bold",
                (_, Some(true)) => "italic",
                (Some(false), _) | (_, Some(false)) => "plain",
                _ => "",
            };
            let fg = o.get("foreground").and_then(Json::as_str).unwrap_or_default();
            rows.push(vec![scheme.clone(), attribute.clone(), fg.to_owned(), style.to_owned()]);
        }
    }
    rows
}

fn write_overrides(rows: Vec<Vec<String>>, _: &[Column], current: &Json) -> Json {
    let mut out: Map<String, Json> = Map::new();
    for row in rows {
        let [scheme, attribute, fg, style] = [0, 1, 2, 3].map(|i| row.get(i).map_or("", |c| c.trim()).to_owned());
        if scheme.is_empty() || attribute.is_empty() {
            continue;
        }
        // Background, effects and stripe colours the table does not show stay as they were.
        let mut o =
            current.get(&scheme).and_then(|a| a.get(&attribute)).and_then(Json::as_object).cloned().unwrap_or_default();
        o.remove("foreground");
        o.remove("bold");
        o.remove("italic");
        if !fg.is_empty() {
            o.insert("foreground".into(), Json::String(fg));
        }
        let style = style.to_lowercase();
        let (bold, italic) = (style.contains("bold"), style.contains("italic"));
        if bold || italic || style == "plain" {
            o.insert("bold".into(), Json::Bool(bold));
            o.insert("italic".into(), Json::Bool(italic));
        }
        let attributes = out.entry(scheme).or_insert_with(|| Json::Object(Map::new()));
        if let Some(attributes) = attributes.as_object_mut() {
            attributes.insert(attribute, Json::Object(o));
        }
    }
    Json::Object(out)
}

/// A checkbox for one group of `editor.gutterIconsDisabled`, the list of the groups turned off.
fn gutter_icon(group: &'static str, label: &'static str) -> Opt {
    const KEY: &str = "editor.gutterIconsDisabled";
    let off = |value: Json| -> Vec<Json> { value.as_array().cloned().unwrap_or_default() };
    Opt::custom("Show gutter icons", &[label, "HTTP", "API"], move |draft, page, _, cx| {
        let shown = !off(draft.read(cx).get(KEY, page)).iter().any(|g| g == group);
        let draft = draft.clone();
        Checkbox::new(group)
            .label(crate::locale::text(label))
            .checked(shown)
            .on_click(move |on: &bool, _, cx| {
                draft.update(cx, |d, cx| {
                    let mut groups = off(d.get(KEY, page));
                    groups.retain(|g| g != group);
                    if !on {
                        groups.push(group.into());
                    }
                    d.set(KEY, Json::Array(groups), page, cx);
                })
            })
            .into_any_element()
    })
}

fn schemes(cx: &App) -> Vec<(gpui_kit::SharedString, gpui_kit::SharedString)> {
    let mut out = vec![(crate::theme::THEME_SCHEME.into(), "Same as the IDE theme".into())];
    out.extend(crate::theme::BUILTIN_THEMES.iter().map(|(id, label, _)| ((*id).into(), (*label).into())));
    out.extend(crate::theme::plugin_schemes(cx).into_iter().map(|(id, name)| (id.into(), name.into())));
    out
}

pub(super) fn pages(cx: &App) -> Vec<PageSpec> {
    let font = crate::backend::Backend::settings(cx).map(|s| s.editor.font_family).unwrap_or_default();
    let fonts = super::font_families(cx, &[crate::theme::CODE_FONT, &font]);
    vec![
        PageSpec::new("editor.general", groups::EDITOR, "General")
            .order(0)
            .keywords(&["editor"])
            .section(Section::new(
                "Soft Wraps",
                vec![
                    Opt::toggle("editor.softWrap", "Soft-wrap files"),
                    Opt::text("editor.general.softWrapFiles", "Soft-wrap these files")
                        .hint("Semicolon-separated patterns, e.g. *.md; *.txt; empty wraps every file."),
                    Opt::toggle("editor.general.softWrapIndent", "Indent wrapped lines like the first line"),
                ],
            ))
            .section(Section::new(
                "Caret",
                vec![
                    Opt::select(
                        "editor.general.wordMoveStops",
                        "When moving by words",
                        &[
                            ("current", "Jump to the current word boundaries"),
                            ("neighbor", "Jump to the next/previous word boundaries"),
                            ("start", "Always jump to the word start"),
                            ("end", "Always jump to the word end"),
                            ("both", "Stop at both word boundaries"),
                        ],
                    ),
                    Opt::int(
                        "editor.general.verticalScrollOffset",
                        "Vertical scroll offset",
                        0,
                        MAX_SCROLL_OFFSET.into(),
                    )
                    .hint("Lines to keep visible above and below the caret."),
                ],
            ))
            .section(Section::new(
                "Appearance",
                vec![
                    Opt::toggle("editor.showWhitespace", "Show whitespaces"),
                    Opt::toggle("editor.appearance.rainbowIndentGuides", "Rainbow indent guides"),
                    Opt::toggle("editor.appearance.rainbowIndentGuidesFill", "Fill indent levels")
                        .hint("Tints the whitespace of each level while the rainbow guides are on."),
                    Opt::toggle("editor.appearance.colorPreviewBackground", "Show CSS color preview as background"),
                    Opt::toggle("editor.folding.showBottomArrows", "Show a folding arrow at the last line of a block"),
                ],
            ))
            .section(Section::new(
                "Gutter Icons",
                vec![gutter_icon(crate::decor::SPRING_REQUESTS, "Spring request mappings")],
            ))
            .section(Section::new(
                "Smart Keys",
                vec![
                    Opt::toggle("editor.smartKeys.smartHome", "Home moves caret to first non-whitespace character"),
                    Opt::toggle("editor.smartKeys.endOnBlankLine", "End on blank line moves caret to indent position"),
                    Opt::toggle("editor.smartKeys.camelHumps", "Use \"CamelHumps\" words"),
                    Opt::toggle(
                        "editor.smartKeys.copyLineWhenNoSelection",
                        "Copy or cut the whole line when nothing is selected",
                    ),
                    Opt::toggle("editor.smartKeys.selectCopiedLine", "Select the line copied without a selection"),
                    Opt::toggle(
                        "editor.smartKeys.rubyInterpolationOnHash",
                        "Start Ruby interpolation in strings on '#'",
                    ),
                ],
            ))
            .section(Section::new(
                "Cycle Identifier Case",
                vec![
                    Opt::toggle("editor.smartKeys.cycleCase.snake", "snake_case"),
                    Opt::toggle("editor.smartKeys.cycleCase.screaming", "SCREAMING_SNAKE_CASE"),
                    Opt::toggle("editor.smartKeys.cycleCase.kebab", "kebab-case"),
                    Opt::toggle("editor.smartKeys.cycleCase.camel", "camelCase"),
                    Opt::toggle("editor.smartKeys.cycleCase.pascal", "PascalCase"),
                ],
            ))
            .section(Section::new(
                "Smart Keys by language",
                vec![
                    Opt::toggle("editor.smartKeys.closeJavadocTags", "JavaDoc: Automatically insert closing tag"),
                    Opt::toggle(
                        "editor.smartKeys.templateStringOnBrace",
                        "JavaScript: Automatically replace string literal with template string on typing '${'",
                    ),
                    Opt::toggle("editor.smartKeys.jsonCommaOnEnter", "JSON: Insert missing comma on Enter"),
                    Opt::toggle(
                        "editor.smartKeys.jsonQuoteNames",
                        "JSON: Automatically add quotes to property names when typing ':'",
                    ),
                    Opt::toggle(
                        "editor.smartKeys.markdownTableNavigation",
                        "Markdown: Use Tab/Shift+Tab to navigate table cells",
                    ),
                    Opt::toggle("editor.smartKeys.insertPythonSelf", "Python: Insert 'self' when defining a method"),
                    Opt::toggle(
                        "editor.smartKeys.parenthesizePythonOnEnter",
                        "Python: Use parentheses instead of backslashes for breaking lines",
                    ),
                    Opt::toggle("editor.smartKeys.yamlExpandKeysOnPaste", "YAML: Auto expand key sequences upon paste"),
                ],
            )),
        PageSpec::new("editor.completion", groups::EDITOR, "Code Completion")
            .order(5)
            .keywords(&["autocomplete", "parameter info", "documentation popup"])
            .section(Section::new(
                "Code Completion",
                vec![
                    Opt::toggle("editor.completion.insertParentheses", "Insert parentheses for functions"),
                    Opt::toggle("editor.completion.showDocumentation", "Show the documentation popup"),
                    Opt::int("editor.completion.documentationDelay", "Documentation popup delay (ms)", 0, 5000),
                    Opt::select(
                        "editor.autoImport.importsOnPaste",
                        "Insert imports on paste",
                        &[("ask", "Ask"), ("always", "All"), ("never", "None")],
                    ),
                ],
            ))
            .section(Section::new(
                "Parameter Info",
                vec![
                    Opt::toggle("editor.completion.parameterInfo", "Show the parameter info popup automatically"),
                    Opt::int("editor.completion.parameterInfoDelay", "Show parameter info popup in (ms)", 0, 5000),
                ],
            )),
        PageSpec::new("editor.font", groups::EDITOR, "Font")
            .order(10)
            .keywords(&["editor font", "typeface", "ligatures", "size"])
            .section(Section::plain(vec![
                Opt::select_owned("editor.fontFamily", "Font", fonts),
                Opt::float(
                    "editor.fontSize",
                    "Size",
                    f64::from(*crate::theme::CODE_FONT_SIZES.start()),
                    f64::from(*crate::theme::CODE_FONT_SIZES.end()),
                    1.,
                ),
                Opt::float("editor.lineHeight", "Line height", 8., 144., 1.),
                Opt::toggle("editor.ligatures", "Enable ligatures"),
            ])),
        PageSpec::new("editor.colorScheme", groups::EDITOR, "Color Scheme")
            .order(15)
            .keywords(&["colors", "syntax highlighting", "foreground", "bold", "italic", "rainbow brackets"])
            .section(Section::plain(vec![
                Opt::select_owned("editor.colorScheme", "Scheme", schemes(cx))
                    .hint("The editor's syntax colours and background; the IDE theme keeps its own."),
            ]))
            .section(Section::new(
                "Attributes",
                vec![
                    rows_with(
                        "Attribute colors",
                        "editor.colorOverrides",
                        OVERRIDE_COLUMNS,
                        &["token colors", "override", "attribute"],
                        OVERRIDES,
                    ),
                    Opt::custom("Attribute ids", &["keyword", "string", "comment", "number"], |_, _, _, cx| {
                        let names = crate::theme::ATTRIBUTES
                            .iter()
                            .map(|(id, name, _)| format!("{id} ({})", crate::locale::text(name)))
                            .collect::<Vec<_>>()
                            .join(", ");
                        div().text_color(cx.theme().muted_foreground).child(names).into_any_element()
                    }),
                    Opt::custom(
                        "Attribute ids of one language",
                        &["JSON", "C#", "Rust", "Java", "Kotlin", "JavaScript", "type parameter", "macro"],
                        |_, _, _, cx| {
                            let names = crate::theme::LANGUAGE_ATTRIBUTES
                                .iter()
                                .map(|(id, name, ..)| format!("{id} ({})", crate::locale::text(name)))
                                .collect::<Vec<_>>()
                                .join(", ");
                            div().text_color(cx.theme().muted_foreground).child(names).into_any_element()
                        },
                    )
                    .hint("Any other attribute applies to one language with its id in front, e.g. python.keyword."),
                ],
            ))
            .section(Section::new(
                "Language Defaults",
                vec![
                    Opt::toggle("editor.rainbowBrackets", "Rainbow brackets"),
                    Opt::toggle("editor.rainbowBracketKinds.round", "Round brackets ( )"),
                    Opt::toggle("editor.rainbowBracketKinds.square", "Square brackets [ ]"),
                    Opt::toggle("editor.rainbowBracketKinds.curly", "Curly braces { }"),
                    Opt::int("editor.rainbowBracketColors", "Number of colors", 2, 5),
                    Opt::toggle("editor.dimInactiveCode", "Dim inactive preprocessor code")
                        .hint("Grey out the #if/#ifdef branches clangd reports as inactive (C and C++)."),
                ],
            )),
        PageSpec::new("editor.inlayHints", groups::EDITOR, "Inlay Hints")
            .order(20)
            .keywords(&["inlay", "hints", "parameter names", "type hints"])
            .section(Section::plain(vec![
                Opt::toggle("editor.inlayHints", "Show inlay hints"),
                Opt::toggle("editor.inlay.types", "Types"),
                Opt::toggle("editor.inlay.jsTsTypes", "JavaScript and TypeScript: inferred types"),
                Opt::toggle("editor.inlay.parameters", "Parameter names"),
                Opt::toggle("editor.inlay.other", "Other hints"),
                Opt::toggle("editor.inlay.closingLabels", "Closing labels"),
            ]))
            .section(Section::new(
                "Code Vision",
                vec![
                    Opt::toggle("editor.inlay.codeVision", "Show code vision above declarations"),
                    Opt::toggle("editor.inlay.codeVisionUsages", "Usages"),
                    Opt::toggle("editor.inlay.codeVisionInheritors", "Inheritors"),
                    Opt::toggle("editor.inlay.codeVisionAuthor", "Code author"),
                ],
            )),
        PageSpec::new("editor.spelling", groups::EDITOR, "Spelling")
            .order(60)
            .keywords(&["natural languages", "typo", "dictionary", "proofreading"])
            .project_scope()
            .section(Section::new(
                "Accepted Words",
                vec![
                    Opt::list("spelling.ideWords", "Application-level dictionary")
                        .hint("Comma-separated words accepted in every project."),
                    Opt::list("spelling.projectWords", "Project-level dictionary")
                        .hint("Comma-separated words accepted in this project (choose This project above)."),
                ],
            ))
            .section(Section::new(
                "Custom Dictionaries",
                vec![
                    Opt::list("spelling.customDictionaries", "Dictionary files")
                        .hint("Comma-separated paths to word lists or Hunspell .dic files."),
                ],
            )),
    ]
}
