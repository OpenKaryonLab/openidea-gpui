//! The gutter of a test in a module of a multi-module Gradle build (the layout of the gshop check project):
//! the click runs the build's `./gradlew` with the module's task. Its only test runs a sh `gradlew`.
#![cfg(unix)]

mod common;

use common::rig_fake_with;
use gpui_kit::{Modifiers, MouseButton, TestAppContext, point, px};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const TEST: &str = "core/model/src/test/kotlin/shop/core/model/MoneyTest.kt";

fn gshop_layout(project: &Path) {
    let write = |name: &str, text: &str| {
        let file = project.join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    };
    write("settings.gradle.kts", "rootProject.name = \"gshop\"\ninclude(\":core:model\", \":app\")\n");
    write("build.gradle.kts", "");
    write("build-logic/settings.gradle.kts", "");
    write("core/model/build.gradle.kts", "");
    write("gradle/wrapper/gradle-wrapper.jar", "");
    write(
        "gradle/wrapper/gradle-wrapper.properties",
        "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.10-bin.zip\n",
    );
    write("gradlew", "#!/bin/sh\necho \"GRADLEW $*\"\n");
    std::fs::set_permissions(project.join("gradlew"), std::fs::Permissions::from_mode(0o755)).unwrap();
    write(TEST, "package shop.core.model\n\nclass MoneyTest {\n    @Test\n    fun addsCents() {\n    }\n}\n");
}

#[gpui_kit::test]
fn the_gutter_run_of_a_module_test_goes_through_the_wrapper_of_the_build(cx: &mut TestAppContext) {
    let mut rig = rig_fake_with(cx, &[], gshop_layout).0;
    let data = rig.cx.update(|_, cx| ide_gpui::backend::Backend::data_dir(cx));
    let home = ide_tools::jdk::jdks_dir(&data).join("jdk-21");
    std::fs::create_dir_all(home.join("bin")).unwrap();
    std::fs::write(home.join("release"), "JAVA_VERSION=\"21.0.1\"\n").unwrap();
    std::fs::write(home.join("bin/java"), "#!/bin/sh\necho 'openjdk version \"21.0.1\"' >&2\n").unwrap();
    std::fs::set_permissions(home.join("bin/java"), std::fs::Permissions::from_mode(0o755)).unwrap();
    ide_sdk::java::rescan_jdks();
    let file = rig.project().join(TEST);
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file, None, window, cx)));
    let ws = rig.ws.clone();
    rig.until("the tab", |cx| ws.read_with(cx, |w, cx| w.editors().read(cx).tabs().len() == 1));
    let view = rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap();
    let executor = rig.cx.executor();
    rig.until("the run targets", |cx| {
        executor.advance_clock(std::time::Duration::from_millis(100));
        cx.update(|window, _| window.refresh());
        view.read_with(cx, |v, _| v.decor.marks.nth(4, 0).is_some())
    });
    let state = view.read_with(&rig.cx, |v, _| v.state.clone());
    let (rb, ib, lh, icons) = state.read_with(&rig.cx, |s, _| {
        let (x, width) = s.gutter_column_span(gpui_kit::component::input::GutterColumn::Icons).unwrap();
        (s.row_bounds(4).unwrap(), s.input_bounds(), s.line_height().unwrap(), x + width)
    });
    let y = rb.origin.y + rb.size.height / 2.;
    rig.cx.simulate_mouse_down(point(icons - px(6.), y), MouseButton::Left, Modifiers::none());
    assert!(view.read_with(&rig.cx, |v, _| v.decor.run_menu.is_some()));
    rig.cx.run_until_parked();
    rig.cx.simulate_click(point(ib.origin.x + px(40.), rb.origin.y + lh + px(16.)), Modifiers::none());

    let run = rig.ws.read_with(&rig.cx, |w, cx| w.run_bar().read(cx).run().clone());
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let balloons = |cx: &gpui_kit::VisualTestContext| {
        overlay.read_with(cx, |o, _| o.balloons().iter().map(|e| e.text.clone()).collect::<Vec<_>>())
    };
    rig.until("the run or a message", |cx| {
        balloons(cx).iter().any(|b| b.contains("Cannot"))
            || run.read_with(cx, |r, cx| r.view(0).is_some_and(|v| v.read(cx).text().contains("GRADLEW")))
    });
    let failed: Vec<_> = balloons(&rig.cx).into_iter().filter(|b| b.contains("Cannot")).collect();
    assert_eq!(failed, Vec::<String>::new());
    let text = run.read_with(&rig.cx, |r, cx| r.view(0).unwrap().read(cx).text());
    assert!(text.contains(" :core:model:test --tests shop.core.model.MoneyTest.addsCents"), "{text}");
    rig.until("the exit", |cx| run.read_with(cx, |r, _| r.exit_code(0) == Some(Some(0))));
}
