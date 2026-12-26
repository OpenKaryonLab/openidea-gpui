//! Languages & Frameworks › Android: the SDK the project's builds and terminals get as `ANDROID_HOME`.

use crate::settings::{Opt, PageSpec, Section, groups};

pub(super) fn page() -> PageSpec {
    PageSpec::new("languages.android", groups::LANGUAGES, "Android")
        .order(56)
        .keywords(&["android_home", "android_sdk_root", "adb", "platform-tools", "sdkmanager", "gradle"])
        .project_scope()
        .section(Section::new(
            "Android SDK",
            vec![Opt::text("languages.android.sdk", "Android SDK location").hint(
                "Gradle, runs and new terminals of an Android project get this folder as ANDROID_HOME, with its platform-tools on PATH. Leave empty to use sdk.dir of local.properties, else ANDROID_HOME, else the default folder.",
            )],
        ))
}
