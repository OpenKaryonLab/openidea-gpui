//! Languages & Frameworks › TypeScript (web: `LanguagePages.tsx` `TypeScriptPage`). Writing a `languages.*` key
//! reconfigures the project's language servers: vtsls restarts with the chosen TypeScript, memory limit and log.

use crate::settings::{Opt, PageSpec, Section, groups};

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.typescript", groups::LANGUAGES, "TypeScript")
            .order(60)
            .keywords(&["vtsls", "tsserver", "tsdk", "tsconfig", "javascript", "tsc"])
            .project_scope()
            .section(Section::new(
                "TypeScript Language Service",
                vec![
                    Opt::text("languages.typescript.version", "TypeScript")
                        .hint("auto: the project's node_modules/typescript when the project is trusted, else the server's own; bundled: always the server's own; workspace: always the project's; or the path of a TypeScript lib folder."),
                    Opt::int("languages.typescript.tsserverMaxMemory", "Max tsserver memory (MB)", 0, 65536)
                        .hint("0: automatic."),
                    Opt::select(
                        "languages.typescript.tsserverLog",
                        "tsserver log",
                        &[
                            ("off", "Off"),
                            ("terse", "Terse"),
                            ("normal", "Normal"),
                            ("requestTime", "Request time"),
                            ("verbose", "Verbose"),
                        ],
                    )
                    .hint("TypeScript Server Log opens it."),
                ],
            ))
            .section(Section::new(
                "Project Errors",
                vec![
                    Opt::toggle("languages.typescript.watchProblems", "Show project errors in Problems (tsc --watch)")
                        .hint("Errors of the files that are not open, from the project's own tsc."),
                ],
            ))
            .section(Section::new(
                "Typing",
                vec![
                    Opt::toggle("languages.typescript.formatOnType", "Format statements and blocks as you type")
                        .hint("Formats the statement when you type ; and the block when you type }, with the TypeScript service."),
                ],
            )),
    ]
}
