//! Languages & Frameworks › Swift. The host applies the selected Xcode to trusted projects and
//! restarts sourcekit-lsp when the developer directory changes.

use super::sdk_picker;
use crate::settings::{Opt, PageSpec, Section, groups};
use ide_sdk::SdkKind;

pub(super) fn page() -> PageSpec {
    const XCODE: &str = "languages.swift.xcode";
    PageSpec::new("languages.swift", groups::LANGUAGES, "Swift")
        .order(55)
        .keywords(&["xcode-select", "developer_dir", "sourcekit-lsp", "xcodebuild"])
        .project_scope()
        .section(Section::new(
            "Xcode",
            vec![
                sdk_picker("Xcode", SdkKind::Xcode, XCODE, "Default (xcode-select)"),
                Opt::text(XCODE, "Xcode location").hint(
                    "Builds, debugging, sourcekit-lsp and new terminals use this Xcode through DEVELOPER_DIR. Leave empty to follow xcode-select.",
                ),
                Opt::toggle("build.xcodeIndexBuild", "Build the index when opening an Xcode project")
                    .hint("Run a background build for cross-file navigation in sourcekit-lsp."),
            ],
        ))
}
