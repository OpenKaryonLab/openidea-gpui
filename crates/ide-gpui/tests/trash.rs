//! Deleting where the Trash cannot take the file. In its own binary: it points the Trash of the process elsewhere.
#![cfg(target_os = "linux")]

mod common;
use common::*;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn a_file_the_trash_refuses_is_deleted_only_after_asking_again(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"x")]);
    // A file where the data folder should be: no Trash can be made in it.
    let data = rig.dir.path().join("no-data-folder");
    std::fs::write(&data, "").unwrap();
    unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
    let tree = rig.ws.read_with(&rig.cx, |w, _| w.tree().clone());
    rig.until("the listing", |cx| tree.read_with(cx, |t, _| t.visible() == ["a.txt"]));
    let a = rig.project().join("a.txt");
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    let prompt = |rig: &Rig| overlay.read_with(&rig.cx, |o, _| o.title().map(|t| (t.to_owned(), o.labels())));
    let answer = |rig: &mut Rig, label: &'static str| {
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(label, window, cx)));
        rig.cx.run_until_parked();
    };
    let ask = |rig: &mut Rig| {
        rig.cx.update(|window, cx| {
            tree.update(cx, |t, cx| {
                t.select(a.clone(), cx);
                t.delete_selected(window, cx)
            })
        });
        assert_eq!(prompt(rig).unwrap().0, "Delete a.txt?");
        answer(rig, "Delete");
        rig.until("the second question", |cx| overlay.read_with(cx, |o, _| o.title().is_some()));
        let asked = prompt(rig).unwrap();
        assert_eq!(asked, ("Delete a.txt permanently?".to_owned(), vec!["Delete Permanently", "Cancel"]));
        assert!(a.exists(), "the file was deleted without asking");
    };
    ask(&mut rig);
    answer(&mut rig, "Cancel");
    rig.cx.run_until_parked();
    assert!(a.exists());
    ask(&mut rig);
    answer(&mut rig, "Delete Permanently");
    rig.until("the file is gone", |_| !a.exists());
}
