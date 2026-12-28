//! Languages & Frameworks › Java and Build Tools › Gradle (web: `LanguagePages.tsx` `JavaPage`,
//! `GradlePage.tsx`). The JDK pickers list the SDKs page's registry (detected and added JDKs); the
//! next Gradle sync and jdtls start use the choice.

use super::sdk_picker;
use crate::settings::{Opt, PageSpec, Section, groups};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::*;
use ide_sdk::SdkKind;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.java", groups::LANGUAGES, "Java")
            .order(45)
            .keywords(&["jdk", "jdtls", "language level", "project sdk"])
            .project_scope()
            .section(Section::new(
                "Project JDK",
                vec![
                    sdk_picker(
                        "SDK",
                        SdkKind::Jdk,
                        "languages.java.jdk",
                        "Auto (per module, the JDK of its Java version)",
                    ),
                    Opt::text("languages.java.jdk", "JDK home"),
                    Opt::select(
                        "languages.java.languageLevel",
                        "Language level",
                        &[("", "SDK default"), ("8", "8"), ("11", "11"), ("17", "17"), ("21", "21"), ("25", "25")],
                    ),
                ],
            ))
            .section(Section::new(
                "Java Language Server",
                vec![
                    Opt::text("languages.java.jdtlsVmArgs", "JVM options")
                        .hint("Extra JVM options for jdtls, space-separated, e.g. -Xmx4G"),
                    Opt::toggle("languages.java.jdtlsShared", "Share one language server across builds"),
                ],
            )),
        PageSpec::new("build.maven", groups::BUILD, "Build Tools › Maven")
            .order(19)
            .keywords(&["mvn", "mvnw", "settings.xml", "local repository", "pom", "threads"])
            .project_scope()
            .section(Section::new(
                "Maven",
                vec![
                    Opt::text("languages.java.maven.home", "Maven home path")
                        .hint("Empty: the project's Maven wrapper, else mvn on PATH."),
                    Opt::text("languages.java.maven.userSettings", "User settings file")
                        .hint("Empty: ~/.m2/settings.xml."),
                    Opt::text("languages.java.maven.localRepository", "Local repository")
                        .hint("Empty: the one of settings.xml."),
                    Opt::text("languages.java.maven.threads", "Thread count")
                        .hint("Passed as -T: a number (4) or a multiple of the cores (2C)."),
                    sdk_picker("JRE", SdkKind::Jdk, "languages.java.maven.runnerJre", "Project JDK"),
                ],
            )),
        PageSpec::new("build.gradle", groups::BUILD, "Build Tools › Gradle")
            .order(20)
            .keywords(&["gradle jvm", "wrapper", "gradle home", "kotlin"])
            .project_scope()
            .section(Section::new(
                "Gradle",
                vec![
                    Opt::select(
                        "languages.java.gradle.distribution",
                        "Distribution",
                        &[("wrapper", "Wrapper"), ("local", "Local installation")],
                    ),
                    Opt::text("languages.java.gradle.home", "Gradle home").hint("Used only for a local installation."),
                    Opt::text("languages.java.gradle.userHome", "Gradle user home")
                        .hint("Empty: Gradle's default (~/.gradle)."),
                    missing_jdk_banner(),
                    sdk_picker("Gradle JVM", SdkKind::Jdk, "languages.java.gradle.jvm", "Project JDK"),
                    Opt::select(
                        "languages.java.gradle.runUsing",
                        "Build and run using",
                        &[("gradle", "Gradle"), ("ide", "KaryoForge")],
                    ),
                    Opt::toggle("languages.java.gradle.offline", "Offline work").hint(
                        "Every Gradle run uses cached dependencies only (--offline). Also in the Gradle tool window.",
                    ),
                    Opt::toggle("languages.java.gradle.parallel", "Build projects in parallel")
                        .hint("Decoupled projects build at the same time (--parallel)."),
                ],
            )),
        PageSpec::new("build.sbt", groups::BUILD, "Build Tools › sbt")
            .order(21)
            .keywords(&["sbt home", "sbt launcher", "scala", "build.sbt"])
            .project_scope()
            .section(Section::plain(vec![Opt::text("languages.sbt.home", "sbt home").hint(
                "The sbt installation, or its sbt script, used for Reload, builds and run configurations. \
                 Empty: the build's own sbt script, else sbt on PATH.",
            )])),
        PageSpec::new("build.javaCompiler", groups::BUILD, "Compiler › Java Compiler")
            .order(24)
            .keywords(&["javac", "jvm", "xmx", "jvm.config", "heap", "lint", "parameters"])
            .project_scope()
            .section(Section::new(
                "Java Compiler",
                vec![
                    Opt::int("build.javacHeapMb", "Java build process heap size (MB)", 0, 1_048_576).hint(
                        "Of the IDE's own javac process. 0: the limit in .mvn/jvm.config, else the JVM's default.",
                    ),
                    Opt::text("build.javacVmOptions", "Java build process VM options").hint(
                        "Added to the ones in .mvn/jvm.config when the IDE's javac process starts. \
                         -XX:ActiveProcessorCount=4 limits how many CPU cores it uses.",
                    ),
                    Opt::text("build.javacOptions", "Additional command line parameters").hint(
                        "Passed to javac for a project without Maven or Gradle, e.g. -Xlint:unchecked -parameters.",
                    ),
                ],
            )),
        PageSpec::new("build.kotlinCompiler", groups::BUILD, "Compiler › Kotlin Compiler")
            .order(25)
            .keywords(&["kotlin", "language version", "api version", "jvm target", "werror", "warnings"])
            .project_scope()
            .section(Section::new(
                "Kotlin Compiler",
                vec![
                    Opt::select("languages.kotlin.languageVersion", "Language version", KOTLIN_VERSIONS)
                        .hint("Applied to the Kotlin compile tasks of Gradle builds, over the build script's value."),
                    Opt::select("languages.kotlin.apiVersion", "API version", KOTLIN_VERSIONS),
                    Opt::select(
                        "languages.kotlin.jvmTarget",
                        "Target JVM version",
                        &[
                            ("", "Build default"),
                            ("1.8", "1.8"),
                            ("11", "11"),
                            ("17", "17"),
                            ("21", "21"),
                            ("25", "25"),
                        ],
                    )
                    .hint("Must match the Java target of the module, or Gradle refuses the build."),
                    Opt::toggle("languages.kotlin.warningsAsErrors", "Report compiler warnings as errors"),
                ],
            )),
        PageSpec::new("languages.detekt", groups::LANGUAGES, "Detekt")
            .order(46)
            .keywords(&["kotlin", "detekt", "baseline", "static analysis", "lint"])
            .project_scope()
            .section(Section::new(
                "Detekt",
                vec![
                    Opt::toggle("languages.detekt.checkOnSave", "Check a Kotlin file when it is saved"),
                    Opt::text("languages.detekt.executable", "Detekt executable")
                        .hint("Empty: detekt on the PATH (brew install detekt)."),
                    Opt::text("languages.detekt.config", "Configuration file").hint(
                        "Empty: detekt.yml, .detekt.yml, config/detekt/detekt.yml or config/detekt.yml in the project.",
                    ),
                    Opt::text("languages.detekt.baseline", "Baseline file").hint(
                        "Empty: detekt-baseline.xml, config/detekt/baseline.xml or config/detekt/detekt-baseline.xml.",
                    ),
                ],
            )),
    ]
}

const KOTLIN_VERSIONS: &[(&str, &str)] = &[
    ("", "Build default"),
    ("1.8", "1.8"),
    ("1.9", "1.9"),
    ("2.0", "2.0"),
    ("2.1", "2.1"),
    ("2.2", "2.2"),
    ("2.3", "2.3"),
];

/// Runtime discovery also serves language servers and can return a JRE without a compiler.
pub(super) fn has_compiler(home: &std::path::Path) -> bool {
    home.join("bin").join(format!("javac{}", std::env::consts::EXE_SUFFIX)).is_file()
}

/// Shown above the Gradle JVM picker when no JDK was found on this machine and none is chosen: Gradle cannot
/// start. Choose JDK opens the SDKs page, where a JDK is added from disk.
fn missing_jdk_banner() -> Opt {
    Opt::custom("", &["No JDK found", "missing jdk", "java home"], |draft, scope, _, cx| {
        let chosen = draft.read(cx).get("languages.java.gradle.jvm", scope);
        let chosen = chosen.as_str().is_some_and(|s| !s.trim().is_empty());
        let backend = draft.read(cx).backend().clone();
        let root = backend.host.project(&backend.window).ok().map(|p| p.root.clone());
        let found = super::detected(SdkKind::Jdk, root, cx);
        // Detection already checks JAVA_HOME first. A stale environment variable is not a JDK.
        if !missing_jdk(found.as_deref(), chosen) {
            return div().into_any_element();
        }
        let theme = cx.theme();
        div()
            .debug_selector(|| "gradle-missing-jdk".into())
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme.warning)
            .child(
                div()
                    .flex_1()
                    .child(crate::locale::text("No JDK found. Gradle needs a JDK to run: add one or choose its home.")),
            )
            .child(
                Button::new("gradle-choose-jdk")
                    .debug_selector(|| "gradle-choose-jdk".into())
                    .label(crate::locale::text("Choose JDK\u{2026}"))
                    .small()
                    .on_click(|_, window, cx| {
                        if let Some(view) = crate::settings::dialog_view(cx) {
                            view.update(cx, |v, cx| {
                                // A settings search such as "gradle jvm" would otherwise hide the SDKs page.
                                v.search("", window, cx);
                                v.select("build.sdks", cx);
                            });
                        }
                    }),
            )
            .into_any_element()
    })
}

/// A manually selected Gradle JVM can be outside the directories scanned by SDK detection.
fn missing_jdk(found: Option<&[ide_sdk::Sdk]>, chosen: bool) -> bool {
    found.is_some_and(<[_]>::is_empty) && !chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_runtime_without_javac_does_not_hide_the_jdk_warning() {
        assert!(missing_jdk_banner().label().is_empty());
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let suffix = std::env::consts::EXE_SUFFIX;
        std::fs::write(bin.join(format!("java{suffix}")), b"").unwrap();
        assert!(!has_compiler(home.path()));
        std::fs::write(bin.join(format!("javac{suffix}")), b"").unwrap();
        assert!(has_compiler(home.path()));
    }

    #[test]
    fn the_banner_waits_for_detection_and_needs_no_jdk_anywhere() {
        assert!(!missing_jdk(None, false), "still detecting");
        assert!(missing_jdk(Some(&[]), false), "no valid JDK detected, including via JAVA_HOME");
        assert!(!missing_jdk(Some(&[]), true), "a Gradle JVM is chosen");
        let jdk = ide_sdk::Sdk {
            path: std::path::PathBuf::from("/jdk").into(),
            name: "JDK".into(),
            version: Some("21".into()),
            source: "system".into(),
            home: None,
            extra: None,
        };
        assert!(!missing_jdk(Some(&[jdk]), false));
    }

    #[test]
    fn the_kotlin_compiler_page_edits_the_kotlin_settings() {
        let page = pages().into_iter().find(|p| p.id == "build.kotlinCompiler").unwrap();
        let keys = page.keys();
        for key in ["languageVersion", "apiVersion", "jvmTarget", "warningsAsErrors"] {
            assert!(keys.iter().any(|k| *k == format!("languages.kotlin.{key}")), "{key}");
        }
        let detekt = pages().into_iter().find(|p| p.id == "languages.detekt").unwrap();
        for key in ["checkOnSave", "executable", "config", "baseline"] {
            assert!(detekt.keys().iter().any(|k| *k == format!("languages.detekt.{key}")), "{key}");
            assert!(!keys.iter().any(|k| *k == format!("languages.detekt.{key}")), "{key} is not a compiler key");
        }
        let sbt = pages().into_iter().find(|p| p.id == "build.sbt").unwrap();
        assert_eq!(sbt.keys(), ["languages.sbt.home"]);
        let gradle = pages().into_iter().find(|p| p.id == "build.gradle").unwrap();
        assert!(gradle.keys().iter().any(|k| k == "languages.java.gradle.parallel"));
        assert!(gradle.search_texts().iter().any(|t| t == "No JDK found"));
    }
}
