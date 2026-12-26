//! Kotlin Multiplatform: an `expect` declaration has a gutter arrow down to its `actual`s in the other source sets
//! of the module, an `actual` one an arrow up to the `expect`, and the status bar names the file's source set.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;
use ide_gpui::decor::MarkKind;

const COMMON: &str = "package shop.time\n\nexpect fun now(): Long\n\nexpect class Clock {\n    fun tick(): Int\n}\n";
const JVM: &str = "package shop.time\n\nactual fun now(): Long = System.currentTimeMillis()\n\nactual class Clock {\n    actual fun tick(): Int = 1\n}\n";

#[gpui_kit::test]
fn expect_and_actual_point_at_each_other_and_the_status_bar_names_the_source_set(cx: &mut TestAppContext) {
    let mut rig = rig_with(
        cx,
        &[
            ("settings.gradle.kts", b"rootProject.name = \"shop\"\n"),
            ("build.gradle.kts", b"plugins { kotlin(\"multiplatform\") version \"2.1.20\" }\nkotlin { jvm() }\n"),
            ("src/commonMain/kotlin/shop/time/Clock.kt", COMMON.as_bytes()),
            ("src/jvmMain/kotlin/shop/time/Clock.jvm.kt", JVM.as_bytes()),
            ("notes.kt", b"fun main() {}\n"),
        ],
    );
    rig.trust();
    let open = |rig: &mut common::Rig, rel: &str| {
        let file = rig.project().join(rel);
        rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.open_file(file.clone(), None, window, cx)));
        let ws = rig.ws.clone();
        rig.until("the tab", |cx| {
            ws.read_with(cx, |w, cx| w.active_editor(cx).is_some_and(|v| v.read(cx).path == file))
        });
        rig.ws.read_with(&rig.cx, |w, cx| w.active_editor(cx)).unwrap()
    };
    let jvm_file = rig.project().join("src/jvmMain/kotlin/shop/time/Clock.jvm.kt");
    let common_file = rig.project().join("src/commonMain/kotlin/shop/time/Clock.kt");

    let view = open(&mut rig, "src/commonMain/kotlin/shop/time/Clock.kt");
    let v = view.clone();
    rig.until_clocked("the expect arrows", |cx| v.read_with(cx, |v, _| v.decor.marks.nth(4, 0).is_some()));
    for (row, line) in [(2, 2), (4, 4)] {
        match view.read_with(&rig.cx, |v, _| v.decor.marks.nth(row, 0)).map(|m| m.kind) {
            Some(MarkKind::Implemented(places)) => {
                assert_eq!(places.len(), 1, "{places:?}");
                assert_eq!((places[0].0.clone(), places[0].1.line), (jvm_file.clone(), line));
            }
            other => panic!("row {row}: {other:?}"),
        }
    }
    assert!(rig.cx.debug_bounds("status-source-set").is_some(), "commonMain is shown");

    let view = open(&mut rig, "src/jvmMain/kotlin/shop/time/Clock.jvm.kt");
    let v = view.clone();
    rig.until_clocked("the actual arrows", |cx| v.read_with(cx, |v, _| v.decor.marks.nth(2, 0).is_some()));
    match view.read_with(&rig.cx, |v, _| v.decor.marks.nth(2, 0)).map(|m| m.kind) {
        Some(MarkKind::Overrides(places)) => assert_eq!(places, vec![(common_file.clone(), ide_core::Pos::new(2, 11))]),
        other => panic!("{other:?}"),
    }

    open(&mut rig, "notes.kt");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("status-source-set").is_none(), "a file outside a source set shows none");
}
