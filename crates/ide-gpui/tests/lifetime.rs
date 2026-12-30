//! Repeated GPUI application lifetimes must release host resources.
mod common;

#[gpui_kit::test]
fn one_database_workspace(cx: &mut gpui_kit::TestAppContext) {
    let mut rig = common::rig(cx);
    rig.trust();
}

#[cfg(target_os = "linux")]
#[test]
fn completed_tests_release_their_file_descriptors() {
    fn descriptors() -> usize {
        std::fs::read_dir("/proc/self/fd").unwrap().count()
    }
    one_database_workspace();
    std::thread::sleep(std::time::Duration::from_millis(100));
    let before = descriptors();
    for _ in 0..48 {
        one_database_workspace();
    }
    std::thread::sleep(std::time::Duration::from_millis(100));
    let after = descriptors();
    println!("GPUI descriptors after 48 lifetimes: {before} -> {after}");
    assert!(after <= before + 4, "completed GPUI tests retained descriptors: {before} -> {after}");
}
