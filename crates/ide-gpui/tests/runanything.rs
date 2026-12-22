//! Run Anything: Enter runs the line that was typed, not a history row that merely resembles it.

mod common;

use common::rig_with;
use gpui_kit::TestAppContext;

#[gpui_kit::test]
fn a_typed_line_is_not_replaced_by_a_similar_history_row(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a")]);
    rig.trust();
    let (data, root) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().dirs.data.clone(), w.project().unwrap().root.clone()));
    let file = ide_gpui::runany::history_file(&data, &root);
    ide_gpui::runany::push_history(&file, "git push --force origin main");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.run_anything(window, cx)));
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("git push", window, cx)));
    assert!(chooser.read_with(&rig.cx, |c, _| c.labels().iter().any(|l| l.contains("--force"))));
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.selected_label().map(str::to_owned)), None);
}

#[gpui_kit::test]
fn a_row_named_exactly_like_the_typed_line_is_preselected(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a")]);
    rig.trust();
    let (data, root) =
        rig.ws.read_with(&rig.cx, |w, _| (w.backend().dirs.data.clone(), w.project().unwrap().root.clone()));
    let file = ide_gpui::runany::history_file(&data, &root);
    ide_gpui::runany::push_history(&file, "git push --force origin main");
    ide_gpui::runany::push_history(&file, "git push");
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.run_anything(window, cx)));
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("git push", window, cx)));
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.selected_label().map(str::to_owned)).as_deref(), Some("git push"));
}

#[gpui_kit::test]
fn open_lists_the_recent_projects_and_opens_the_chosen_one(cx: &mut TestAppContext) {
    let mut rig = rig_with(cx, &[("a.txt", b"a")]);
    rig.trust();
    let other = tempfile::tempdir().unwrap();
    let project = dunce::canonicalize(other.path()).unwrap().join("tokio-app");
    std::fs::create_dir_all(&project).unwrap();
    let (backend, first) = rig.ws.read_with(&rig.cx, |w, _| (w.backend().clone(), w.project().unwrap().root.clone()));
    backend.recent.touch(&project, None).unwrap();
    let chooser = rig.ws.read_with(&rig.cx, |w, _| w.chooser().clone());
    rig.cx.update(|window, cx| rig.ws.update(cx, |w, cx| w.run_anything(window, cx)));
    assert!(!chooser.read_with(&rig.cx, |c, _| c.labels()).contains(&"tokio-app".to_owned()), "not before `open`");
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.set_query("open tokio-app", window, cx)));
    assert_eq!(chooser.read_with(&rig.cx, |c, _| c.selected_label().map(str::to_owned)).as_deref(), Some("tokio-app"));
    rig.cx.update(|window, cx| chooser.update(cx, |c, cx| c.pick(window, cx)));
    let ws = rig.ws.clone();
    rig.until("the project", |cx| {
        ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.root == project))
            || cx.update(|_, cx| cx.windows().len() > 1)
            || ws.read_with(cx, |w, _| w.overlay().clone()).read_with(cx, |o, _| o.title().is_some())
    });
    let history = ide_gpui::runany::read_history(&ide_gpui::runany::history_file(&backend.dirs.data, &first));
    assert!(history.is_empty(), "opening a project is not a command: {history:?}");
}
