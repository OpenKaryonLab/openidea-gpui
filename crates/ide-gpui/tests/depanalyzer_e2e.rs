//! The Dependency Analyzer against a real Gradle (the `gradle` on `PATH`, 8.x) and Maven Central: `:app` asks for
//! slf4j-api 2.0.13 while `:core` brings 1.7.36, so the tree marks the conflict; Show Conflicts Only and the search
//! narrow it; a node opens the build script at its declaration, a catalog library at its `libs.` accessor.
//!
//! `cargo test -p ide-gpui --test depanalyzer_e2e -- --ignored --nocapture` (needs `gradle`, a JDK and Maven Central).

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::depanalyzer::DepAnalyzer;
use ide_gpui::workspace::ToolId;

const CATALOG: &[u8] = b"[versions]\ncommons = \"3.14.0\"\n\n[libraries]\ncommons-lang = { module = \"org.apache.commons:commons-lang3\", version.ref = \"commons\" }\n";

const FILES: &[(&str, &[u8])] = &[
    ("settings.gradle.kts", b"rootProject.name = \"shop\"\ninclude(\":app\", \":core\")\n"),
    ("build.gradle.kts", b""),
    ("gradle/libs.versions.toml", CATALOG),
    (
        "core/build.gradle.kts",
        b"plugins { `java-library` }\nrepositories { mavenCentral() }\ndependencies {\n    api(\"org.slf4j:slf4j-api:1.7.36\")\n}\n",
    ),
    (
        "app/build.gradle.kts",
        b"plugins { java }\nrepositories { mavenCentral() }\ndependencies {\n    implementation(project(\":core\"))\n    implementation(\"org.slf4j:slf4j-api:2.0.13\")\n    implementation(libs.commons.lang)\n}\n",
    ),
];

#[gpui_kit::test]
#[ignore = "runs a real Gradle"]
fn the_analyzer_shows_a_version_conflict_and_opens_the_declaration(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, FILES);
    rig.trust();
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ToolId::Gradle, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.gradle().clone());
    rig.until("the static model", |cx| panel.read_with(cx, |p, _| !p.models().is_empty()));
    rig.cx.update(|_, cx| panel.update(cx, |p, cx| p.reload(None, cx)));
    rig.until("the sync", |cx| panel.read_with(cx, |p, _| !p.is_syncing()));
    assert_eq!(panel.read_with(&rig.cx, |p, _| p.error().map(str::to_owned)), None);

    // Analyze Dependencies on `:app`: an editor tab with the analyzer.
    rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.analyze_path(":app", window, cx)));
    let analyzer = rig.ws.read_with(&rig.cx, |w, cx| {
        let tabs = w.editors().read(cx).view_tabs();
        let tab = tabs.into_iter().find(|t| t.key.starts_with("dependencies:")).expect("the analyzer tab");
        assert_eq!(tab.title.as_ref(), "Dependencies: app");
        tab.view.downcast::<DepAnalyzer>().expect("a DepAnalyzer")
    });
    rig.until("the tree", |cx| analyzer.read_with(cx, |a, _| !a.is_loading()));
    let error = analyzer.read_with(&rig.cx, |a, _| a.error().map(str::to_owned));
    assert_eq!(error, None);
    assert_eq!(analyzer.read_with(&rig.cx, |a, _| a.configuration().to_owned()), "compileClasspath");

    let conflicts = analyzer.read_with(&rig.cx, |a, _| a.conflicts());
    println!("{conflicts:?}");
    let slf4j = conflicts.get("org.slf4j:slf4j-api").expect("slf4j-api is a conflict");
    assert!(slf4j.contains("1.7.36") && slf4j.contains("2.0.13"), "{slf4j:?}");

    let labels = |rig: &common::Rig| {
        analyzer.read_with(&rig.cx, |a, cx| a.visible_rows(cx).into_iter().map(|r| r.label).collect::<Vec<_>>())
    };
    let all = labels(&rig);
    println!("{}", all.join("\n"));
    assert!(all.iter().any(|l| l == "project :core"), "{all:?}");
    assert!(all.iter().any(|l| l == "org.slf4j:slf4j-api:2.0.13"), "{all:?}");

    // Show Conflicts Only keeps the branches that hold a conflict.
    rig.cx.update(|_, cx| analyzer.update(cx, |a, cx| a.set_conflicts_only(true, cx)));
    let only = labels(&rig);
    assert!(only.iter().any(|l| l == "org.slf4j:slf4j-api:1.7.36 \u{2192} 2.0.13"), "{only:?}");
    assert!(!only.iter().any(|l| l.contains("commons-lang3")), "{only:?}");
    rig.cx.update(|_, cx| analyzer.update(cx, |a, cx| a.set_conflicts_only(false, cx)));

    // The search narrows the tree; the catalog library opens app/build.gradle.kts at `libs.commons.lang`.
    rig.cx.update(|window, cx| analyzer.update(cx, |a, cx| a.set_query("commons", window, cx)));
    let rows = analyzer.read_with(&rig.cx, |a, cx| a.visible_rows(cx));
    let commons = rows.iter().find(|r| r.label.starts_with("org.apache.commons:commons-lang3")).expect("commons");
    assert_eq!(rows.len(), 1, "{:?}", rows.iter().map(|r| &r.label).collect::<Vec<_>>());
    let script = rig.project().join("app/build.gradle.kts");
    let declared = analyzer.read_with(&rig.cx, |a, _| a.declaration_of(&commons.path));
    assert_eq!(declared, Some((script.clone(), 5)));
    let path = commons.path.clone();
    rig.cx.update(|window, cx| analyzer.update(cx, |a, cx| a.jump(&path, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the build script", |cx| {
        ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == script))
    });
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    rig.until("the declaration line", |cx| state.read_with(cx, |s, _| s.cursor_position().line == 5));

    // A direct dependency of the script jumps to its line in app/build.gradle.kts.
    rig.cx.update(|window, cx| analyzer.update(cx, |a, cx| a.set_query("slf4j", window, cx)));
    let rows = analyzer.read_with(&rig.cx, |a, cx| a.visible_rows(cx));
    let direct = rows.iter().find(|r| r.depth == 0 && r.label.starts_with("org.slf4j")).expect("the direct slf4j");
    let declared = analyzer.read_with(&rig.cx, |a, _| a.declaration_of(&direct.path));
    assert_eq!(declared, Some((rig.project().join("app/build.gradle.kts"), 4)));

    // Another configuration is read from Gradle.
    rig.cx.update(|_, cx| analyzer.update(cx, |a, cx| a.set_configuration("testRuntimeClasspath".into(), cx)));
    rig.until("the test classpath", |cx| analyzer.read_with(cx, |a, _| !a.is_loading()));
    assert_eq!(analyzer.read_with(&rig.cx, |a, _| a.error().map(str::to_owned)), None);
    assert!(analyzer.read_with(&rig.cx, |a, _| a.conflicts().contains_key("org.slf4j:slf4j-api")));
}
