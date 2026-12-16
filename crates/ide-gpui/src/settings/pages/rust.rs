//! Languages & Frameworks › Rust (web: `settings/languages/LanguagePages.tsx` `RustPage`). Writing a
//! `languages.*` key reconfigures the project's language servers (`ide_host::ops::project::
//! set_settings`): rust-analyzer restarts with the new check command, on-save check and rustfmt
//! arguments.

use super::sdk_picker;
use crate::settings::{Opt, PageSpec, Section, groups};
use ide_sdk::SdkKind;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.rust", groups::LANGUAGES, "Rust")
            .order(50)
            .keywords(&["rust-analyzer", "cargo", "clippy", "rustfmt", "toolchain"])
            .project_scope()
            .section(Section::new(
                "Toolchain",
                vec![
                    sdk_picker(
                        "Toolchain",
                        SdkKind::Rust,
                        "languages.rust.toolchain",
                        "Default (rustup default / PATH)",
                    ),
                    Opt::text("languages.rust.toolchain", "Toolchain location").hint(
                        "cargo run configurations and rust-analyzer use this toolchain (PATH, RUSTUP_TOOLCHAIN).",
                    ),
                    Opt::text("languages.rust.stdlib", "Standard library").hint(
                        "Sources of std for navigation and completion (RUST_SRC_PATH); empty: from the toolchain.",
                    ),
                ],
            ))
            .section(Section::new(
                "External Linters",
                vec![
                    Opt::select(
                        "languages.rust.checkCommand",
                        "External tool",
                        &[("check", "Cargo Check"), ("clippy", "Clippy")],
                    ),
                    Opt::toggle("languages.rust.checkOnSave", "Run external linter on save")
                        .hint("rust-analyzer runs the tool after each save and reports its diagnostics."),
                    Opt::toggle("languages.rust.checkOnTheFly", "Run external linter on the fly").hint(
                        "Saves the edited Rust file a moment after you stop typing, so the tool checks the code as you edit it. This save skips formatting and the other actions on save; they run with your next explicit save. Needs \"Run external linter on save\".",
                    ),
                ],
            ))
            .section(Section::new(
                "Rustfmt",
                vec![
                    Opt::text("languages.rust.rustfmtArgs", "Additional arguments")
                        .hint("Passed to rustfmt when reformatting, e.g. --edition 2024"),
                ],
            )),
    ]
}
