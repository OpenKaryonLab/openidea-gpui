//! Editor › Code Style (General, Formatter and the per-language Tabs and Indents; web: `pages/editor/codeStyle.tsx`).

use crate::settings::{Opt, PageSpec, Section, groups};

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
        super::inspections::page(),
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
