//! Tools › Actions on Save: what the editor runs before it writes a file (`editor.rs` `SaveStep`), each step on the
//! text the last one left.

use crate::settings::{Opt, PageSpec, Section, groups};

pub(super) fn page() -> PageSpec {
    PageSpec::new("tools.actionsOnSave", groups::TOOLS, "Actions on Save")
        .order(15)
        .keywords(&["save", "reformat", "optimize imports", "rearrange", "cleanup", "fix all"])
        .section(Section::plain(vec![
            Opt::toggle("editor.formatOnSave", "Reformat code"),
            Opt::toggle("actionsOnSave.optimizeImports", "Optimize imports"),
            Opt::toggle("actionsOnSave.rearrange", "Rearrange code")
                .hint("Orders the methods of classes in Python, TypeScript and JavaScript files."),
            Opt::toggle("actionsOnSave.cleanup", "Run code cleanup")
                .hint("Applies the safe fixes of the language servers (source.fixAll)."),
        ]))
}
