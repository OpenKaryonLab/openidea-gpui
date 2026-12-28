//! Languages & Frameworks › Markdown: the run icons of the commands in code blocks.

use crate::settings::{Opt, PageSpec, Section, groups};

pub(super) fn page() -> PageSpec {
    PageSpec::new("languages.markdown", groups::LANGUAGES, "Markdown")
        .order(80)
        .keywords(&["md", "code block", "fence", "shell", "terminal", "gutter"])
        .section(Section::new(
            "Commands",
            vec![
                Opt::toggle(
                    "languages.markdown.runCommands",
                    "Detect commands that can be run right from Markdown files",
                ),
                Opt::select(
                    "languages.markdown.commandDirectory",
                    "Run commands from",
                    &[
                        ("", "Ask when the folders differ"),
                        ("project", "Project directory"),
                        ("file", "Markdown file parent directory"),
                    ],
                ),
            ],
        ))
}
