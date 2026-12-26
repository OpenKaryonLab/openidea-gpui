//! Submodules: both repositories listed, a commit in each, the pointer change and Update on pull, against real
//! repositories.

mod common;

use common::{Rig, rig_prepared};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::git::{CommitRequest, Git, RepoState};
use std::path::Path;

/// `common::git_cli`, which waits while the IDE's status holds `index.lock`, with local submodule URLs allowed.
fn git_cli(dir: &Path, args: &[&str]) -> String {
    let args: Vec<&str> = ["-c", "protocol.file.allow=always"].into_iter().chain(args.iter().copied()).collect();
    common::git_cli(dir, &args)
}

fn identity(dir: &Path) {
    for args in [["config", "user.name", "Tester"], ["config", "user.email", "t@example.com"]] {
        git_cli(dir, &args);
    }
}

/// Refreshes until `done` holds: the watcher does not see commits made in a submodule's own `.git` folder.
fn settle(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| {
        git.update(cx, |g, cx| {
            if g.busy.is_none() {
                g.refresh(cx)
            }
        });
        git.read_with(cx, |g, _| g.busy.is_none() && done(g))
    });
}

fn head(dir: &Path) -> String {
    git_cli(dir, &["rev-parse", "HEAD"]).trim().to_owned()
}

fn subject(dir: &Path) -> String {
    git_cli(dir, &["log", "-1", "--format=%s"]).trim().to_owned()
}

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

/// `lib` (a repository next to the project) added to the project as the submodule `lib`.
fn project_with_submodule(cx: &mut TestAppContext) -> (Rig, Entity<Git>) {
    open(cx, 2, |dir| {
        let lib = dir.parent().unwrap().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        git_cli(&lib, &["init", "-q", "-b", "main"]);
        identity(&lib);
        std::fs::write(lib.join("x.txt"), "x\n").unwrap();
        git_cli(&lib, &["add", "-A"]);
        git_cli(&lib, &["commit", "-qm", "lib first"]);
        git_cli(dir, &["init", "-q", "-b", "main"]);
        identity(dir);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git_cli(dir, &["submodule", "add", "-q", lib.to_str().unwrap(), "lib"]);
        identity(&dir.join("lib"));
        git_cli(dir, &["add", "-A"]);
        git_cli(dir, &["commit", "-qm", "first"]);
    })
}

/// The backend's git reads no global or system configuration (a developer's `commit.gpgsign` would make its
/// commits wait for a signature), and clones and fetches submodules over the file protocol, which git refuses by
/// default.
fn allow_file_protocol() {
    // SAFETY: every test of this binary sets the same values.
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    }
    common::add_git_config("protocol.file.allow", "always");
}

/// Opens the project prepared by `prepare` once its `roots` repositories are known.
fn open(cx: &mut TestAppContext, roots: usize, prepare: impl FnOnce(&Path)) -> (Rig, Entity<Git>) {
    allow_file_protocol();
    let mut rig = rig_prepared(cx, &[], false, prepare);
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git(cx));
    let probe = git.clone();
    rig.until("the repositories", |cx| {
        probe.update(cx, |g, cx| g.sync(cx));
        probe.update(cx, |g, cx| {
            if g.busy.is_none() {
                g.refresh(cx)
            }
        });
        probe.read_with(cx, |g, _| g.repo == RepoState::Repo && g.roots.len() == roots)
    });
    (rig, git)
}

#[gpui_kit::test]
fn both_repositories_are_listed_and_each_commits_its_own_files(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    let lib = dir.join("lib");
    git.read_with(&rig.cx, |g, _| {
        let labels = g.repository_labels();
        assert_eq!(labels.len(), 2, "{labels:?}");
        assert_eq!(labels[1], ("lib".into(), "main".into()), "{labels:?}");
        assert!(g.is_submodule(&lib));
        assert_eq!(g.repository_of(&lib.join("x.txt")).as_deref(), Some("lib"));
        assert_eq!(g.repository_of(&dir.join("a.txt")), None);
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.git_bar().update(cx, |b, cx| b.toggle(cx))));
    rig.cx.run_until_parked();
    for row in ["git-repo-row-0", "git-repo-row-1"] {
        assert!(rig.cx.debug_bounds(row).is_some(), "the branch popup lists both repositories");
    }
    assert!(rig.cx.debug_bounds("git-act-submodules").is_some(), "Update Submodules is offered");
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.git_bar().update(cx, |b, cx| b.toggle(cx))));

    std::fs::write(dir.join("a.txt"), "a2\n").unwrap();
    std::fs::write(lib.join("x.txt"), "x2\n").unwrap();
    settle(&mut rig, &git, "both changes", |g| {
        g.changes.iter().any(|c| c.rel_path.ends_with("x.txt")) && g.changes.len() >= 2
    });
    let (parent_before, lib_before) = (head(&dir), head(&lib));
    let ticked = vec![dir.join("a.txt"), lib.join("x.txt")];
    let request = CommitRequest { message: "both".into(), include: Some(ticked), ..Default::default() };
    git.update(&mut rig.cx, |g, cx| g.commit_with(request, cx));
    rig.until("both repositories committed", |_| head(&lib) != lib_before && head(&dir) != parent_before);
    wait(&mut rig, &git, "the commit to finish", |_| true);
    git.read_with(&rig.cx, |g, _| assert_eq!(g.output, "", "{}", g.output));
    assert_eq!(subject(&lib), "both");
    assert_eq!(subject(&dir), "both");
    let in_lib = git_cli(&lib, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(in_lib.trim(), "x.txt");
    let in_parent = git_cli(&dir, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(in_parent.trim(), "a.txt", "the parent commits only its own file");

    // The submodule moved: the parent shows its pointer as a change, and commits it.
    settle(&mut rig, &git, "the pointer", |g| g.changes.len() == 1 && g.changes[0].rel_path == "lib");
    let request = CommitRequest { message: "bump lib".into(), include: Some(vec![lib.clone()]), ..Default::default() };
    git.update(&mut rig.cx, |g, cx| g.commit_with(request, cx));
    rig.until("the pointer commit", |_| subject(&dir) == "bump lib");
    let pointer = git_cli(&dir, &["ls-tree", "HEAD", "lib"]);
    assert!(pointer.contains(&head(&lib)), "{pointer}");
    settle(&mut rig, &git, "a clean tree", |g| g.changes.is_empty());
}

#[gpui_kit::test]
fn rolling_back_a_pointer_returns_the_submodule_to_the_recorded_commit(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    let lib = dir.join("lib");
    let recorded = head(&lib);
    std::fs::write(lib.join("x.txt"), "x2\n").unwrap();
    git_cli(&lib, &["commit", "-qam", "lib second"]);
    settle(&mut rig, &git, "the pointer", |g| g.changes.len() == 1 && g.changes[0].rel_path == "lib");

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_revert(lib.clone(), window, cx)));
    overlay.read_with(&rig.cx, |o, _| assert_eq!(o.labels(), ["Revert", "Cancel"]));
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Revert", window, cx)));
    settle(&mut rig, &git, "the rollback", |g| g.changes.is_empty());
    assert_eq!(head(&lib), recorded);
    assert_eq!(std::fs::read_to_string(lib.join("x.txt")).unwrap(), "x\n");
}

#[gpui_kit::test]
fn rolling_back_a_moved_pointer_keeps_tracked_and_untracked_files_inside_the_submodule(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    let lib = dir.join("lib");
    let recorded = head(&lib);
    std::fs::write(lib.join("y.txt"), "y\n").unwrap();
    git_cli(&lib, &["add", "y.txt"]);
    git_cli(&lib, &["commit", "-qm", "lib second"]);
    std::fs::write(lib.join("x.txt"), "edited\n").unwrap();
    std::fs::write(lib.join("notes.txt"), "mine\n").unwrap();
    settle(&mut rig, &git, "the pointer, the edit and the new file", |g| {
        let has = |rel: &str| g.changes.iter().any(|c| c.rel_path.ends_with(rel));
        g.changes.iter().any(|c| c.rel_path == "lib") && has("x.txt") && has("notes.txt")
    });

    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.cx.update(|window, cx| git.update(cx, |g, cx| g.confirm_revert(lib.clone(), window, cx)));
    let body = overlay.read_with(&rig.cx, |o, _| o.body().map(str::to_owned)).unwrap_or_default();
    rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose("Revert", window, cx)));
    rig.until("the rollback", |_| head(&lib) == recorded);
    wait(&mut rig, &git, "the rollback to finish", |_| true);
    assert_eq!(
        std::fs::read_to_string(lib.join("x.txt")).ok().as_deref(),
        Some("edited\n"),
        "the tracked edit is kept"
    );
    assert_eq!(
        std::fs::read_to_string(lib.join("notes.txt")).ok().as_deref(),
        Some("mine\n"),
        "the untracked file is kept"
    );
    assert!(body.contains("kept"), "the prompt names only the pointer: {body}");
}

#[gpui_kit::test]
fn update_initializes_submodules_and_pull_brings_them_to_the_recorded_commit(cx: &mut TestAppContext) {
    let upstream = std::cell::RefCell::new(std::path::PathBuf::new());
    let (mut rig, git) = open(cx, 1, |dir| {
        let root = dir.parent().unwrap();
        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        git_cli(&lib, &["init", "-q", "-b", "main"]);
        identity(&lib);
        std::fs::write(lib.join("x.txt"), "x\n").unwrap();
        git_cli(&lib, &["add", "-A"]);
        git_cli(&lib, &["commit", "-qm", "lib first"]);
        let up = root.join("upstream");
        std::fs::create_dir_all(&up).unwrap();
        git_cli(&up, &["init", "-q", "-b", "main"]);
        identity(&up);
        std::fs::write(up.join("a.txt"), "a\n").unwrap();
        git_cli(&up, &["submodule", "add", "-q", lib.to_str().unwrap(), "lib"]);
        git_cli(&up, &["commit", "-qm", "first"]);
        std::fs::remove_dir_all(dir).unwrap();
        git_cli(root, &["clone", "-q", up.to_str().unwrap(), dir.to_str().unwrap()]);
        identity(dir);
        *upstream.borrow_mut() = up;
    });
    let up = upstream.borrow().clone();
    let dir = rig.project();
    let lib = dir.join("lib");
    settle(&mut rig, &git, "the uninitialized submodule", |g| g.uninitialized_submodules() == ["lib"]);
    assert!(!lib.join("x.txt").exists());

    git.update(&mut rig.cx, |g, cx| g.update_submodules(cx));
    settle(&mut rig, &git, "the submodule", |g| g.roots.len() == 2);
    assert_eq!(std::fs::read_to_string(lib.join("x.txt")).unwrap(), "x\n");
    git.read_with(&rig.cx, |g, _| {
        assert!(g.uninitialized_submodules().is_empty());
        assert_eq!(g.output, "", "{}", g.output);
    });

    // Upstream moves the submodule; Update Project pulls and checks the submodule out at the new pointer.
    let up_lib = up.join("lib");
    identity(&up_lib);
    std::fs::write(up_lib.join("x.txt"), "x2\n").unwrap();
    git_cli(&up_lib, &["commit", "-qam", "lib second"]);
    git_cli(&up_lib, &["push", "-q", "origin", "HEAD:refs/heads/next"]);
    git_cli(&up, &["commit", "-qam", "bump lib"]);
    let wanted = head(&up_lib);
    git.update(&mut rig.cx, |g, cx| g.pull(cx));
    rig.until("the submodule update", |_| head(&lib) == wanted);
    assert_eq!(std::fs::read_to_string(lib.join("x.txt")).unwrap(), "x2\n");
    assert_eq!(subject(&dir), "bump lib");
    settle(&mut rig, &git, "a clean tree", |g| g.changes.is_empty());
}

#[gpui_kit::test]
fn create_patch_exports_a_file_of_the_submodule(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    std::fs::write(dir.join("lib/x.txt"), "x2\n").unwrap();
    std::fs::write(dir.join("a.txt"), "a2\n").unwrap();
    settle(&mut rig, &git, "both changes", |g| g.changes.iter().any(|c| c.rel_path.ends_with("x.txt")));
    let file = dir.parent().unwrap().join("both.patch");
    let files = vec![dir.join("a.txt"), dir.join("lib/x.txt")];
    git.update(&mut rig.cx, |g, cx| g.create_changes_patch(files, Some(file.clone()), cx));
    wait(&mut rig, &git, "the patch", |_| file.exists());
    let patch = std::fs::read_to_string(&file).unwrap();
    assert!(patch.contains("lib/x.txt") && patch.contains("+x2") && patch.contains("+a2"), "{patch}");
}

#[gpui_kit::test]
fn commit_and_push_pushes_the_submodule_that_was_committed(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    let lib = dir.join("lib");
    let remote = dir.parent().unwrap().join("lib-remote.git");
    git_cli(dir.parent().unwrap(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    git_cli(&lib, &["remote", "set-url", "origin", remote.to_str().unwrap()]);
    git_cli(&lib, &["push", "-q", "-u", "origin", "main"]);
    std::fs::write(lib.join("x.txt"), "x2\n").unwrap();
    settle(&mut rig, &git, "the change", |g| g.changes.iter().any(|c| c.rel_path.ends_with("x.txt")));
    let request = CommitRequest {
        message: "lib change".into(),
        include: Some(vec![dunce::canonicalize(&lib).unwrap().join("x.txt")]),
        push: true,
        ..Default::default()
    };
    git.update(&mut rig.cx, |g, cx| g.commit_with(request, cx));
    rig.until("the submodule commit reaches its remote", |_| {
        subject(&lib) == "lib change" && git_cli(&remote, &["rev-parse", "main"]).trim() == head(&lib)
    });
}

#[gpui_kit::test]
fn completing_a_merge_commits_only_the_repository_that_is_merging(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    let lib = dir.join("lib");
    git_cli(&dir, &["checkout", "-q", "-b", "side"]);
    std::fs::write(dir.join("side.txt"), "s\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "side"]);
    git_cli(&dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join("other.txt"), "o\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "other"]);
    git_cli(&dir, &["merge", "-q", "--no-commit", "--no-ff", "side"]);
    let lib_before = head(&lib);
    std::fs::write(lib.join("x.txt"), "x2\n").unwrap();
    git_cli(&lib, &["add", "x.txt"]);
    settle(&mut rig, &git, "the merge and the staged file", |g| {
        g.merging() && g.changes.iter().any(|c| c.rel_path.ends_with("x.txt") && c.staged.is_some())
    });
    git.update(&mut rig.cx, |g, cx| g.commit(String::from("merge side"), false, cx));
    rig.until("the merge commit", |_| subject(&dir) == "merge side");
    assert_eq!(head(&lib), lib_before, "the submodule's staged work is not committed with the merge message");
    assert!(git_cli(&lib, &["diff", "--cached", "--name-only"]).contains("x.txt"));
}

#[gpui_kit::test]
fn update_project_initializes_a_submodule_the_pull_brought_in(cx: &mut TestAppContext) {
    let upstream = std::cell::RefCell::new(std::path::PathBuf::new());
    let (mut rig, git) = open(cx, 1, |dir| {
        let root = dir.parent().unwrap();
        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        git_cli(&lib, &["init", "-q", "-b", "main"]);
        identity(&lib);
        std::fs::write(lib.join("x.txt"), "x\n").unwrap();
        git_cli(&lib, &["add", "-A"]);
        git_cli(&lib, &["commit", "-qm", "lib first"]);
        let up = root.join("upstream");
        std::fs::create_dir_all(&up).unwrap();
        git_cli(&up, &["init", "-q", "-b", "main"]);
        identity(&up);
        std::fs::write(up.join("a.txt"), "a\n").unwrap();
        git_cli(&up, &["add", "-A"]);
        git_cli(&up, &["commit", "-qm", "first"]);
        std::fs::remove_dir_all(dir).unwrap();
        git_cli(root, &["clone", "-q", up.to_str().unwrap(), dir.to_str().unwrap()]);
        identity(dir);
        *upstream.borrow_mut() = up;
    });
    let up = upstream.borrow().clone();
    let lib = rig.project().join("lib");
    git_cli(&up, &["submodule", "add", "-q", up.parent().unwrap().join("lib").to_str().unwrap(), "lib"]);
    git_cli(&up, &["commit", "-qm", "add lib"]);
    git.update(&mut rig.cx, |g, cx| g.pull(cx));
    rig.until("the new submodule is populated", |_| lib.join("x.txt").exists());
}

#[gpui_kit::test]
fn commit_and_push_in_the_primary_repository_reports_a_plain_push(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    let remote = dir.parent().unwrap().join("parent-remote.git");
    git_cli(dir.parent().unwrap(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    git_cli(&dir, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git_cli(&dir, &["push", "-q", "-u", "origin", "main"]);
    std::fs::write(dir.join("a.txt"), "a2\n").unwrap();
    settle(&mut rig, &git, "the change", |g| g.changes.iter().any(|c| c.rel_path == "a.txt"));
    let request = CommitRequest {
        message: "parent change".into(),
        include: Some(vec![dunce::canonicalize(&dir).unwrap().join("a.txt")]),
        push: true,
        ..Default::default()
    };
    git.update(&mut rig.cx, |g, cx| g.commit_with(request, cx));
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    rig.until("the push notice", |cx| {
        overlay.read_with(cx, |o, _| o.log().iter().any(|e| e.text.starts_with("Pushed")))
    });
    let notice =
        overlay.read_with(&rig.cx, |o, _| o.log().iter().find(|e| e.text.starts_with("Pushed")).unwrap().text.clone());
    assert!(!notice.contains("repositor"), "{notice}");
    assert_eq!(git_cli(&remote, &["rev-parse", "main"]).trim(), head(&dir));
}

#[gpui_kit::test]
fn the_project_view_shows_the_branch_of_each_repository_root_and_its_sync_details_when_asked(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let (dir, lib) = (rig.project(), rig.project().join("lib"));
    git_cli(&lib, &["checkout", "-q", "main"]);
    let shown =
        |rig: &Rig, root: &Path| rig.ws.read_with(&rig.cx, |w, cx| w.tree().read(cx).root_branches.get(root).cloned());
    settle(&mut rig, &git, "both branches", |g| g.root_branches.len() == 2);
    rig.cx.run_until_parked();
    assert_eq!(shown(&rig, &lib).unwrap().branch, "main");
    assert_eq!(shown(&rig, &dir).unwrap().branch, "main");
    assert!(rig.cx.debug_bounds("tree-branch-0").is_some(), "beside the folder of the submodule");
    let beside = rig.cx.debug_bounds("tree-branch-root").expect("beside the project's own row");
    assert!(beside.size.width > gpui_kit::px(16.), "the long path gives way, not the branch: {beside:?}");

    // One commit that was not pushed, and one local change, in the submodule.
    std::fs::write(lib.join("x.txt"), "y\n").unwrap();
    git_cli(&lib, &["commit", "-qam", "ahead"]);
    std::fs::write(lib.join("x.txt"), "z\n").unwrap();
    set(&mut rig, "vcs.git.showSyncDetailsInProjectView", true);
    settle(&mut rig, &git, "the details", |g| {
        g.root_branches.get(&lib).is_some_and(|b| b.outgoing == 1 && b.changed == 1)
    });
    set(&mut rig, "vcs.git.showBranchInProjectView", false);
    settle(&mut rig, &git, "no branches", |g| g.root_branches.is_empty());
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("tree-branch-0").is_none() && rig.cx.debug_bounds("tree-branch-root").is_none());
}

fn set(rig: &mut Rig, key: &str, on: bool) {
    use gpui_kit::AppContext as _;
    let backend = rig.ws.read_with(&rig.cx, |w, _| w.backend().clone());
    let draft = rig.cx.update(|_, cx| cx.new(|_| ide_gpui::settings::Draft::new(backend)));
    rig.cx.update(|_, cx| {
        draft.update(cx, |d, cx| d.set(key, serde_json::json!(on), ide_gpui::settings::PageScope::Global, cx))
    });
    let done = std::rc::Rc::new(std::cell::Cell::new(None));
    let flag = done.clone();
    rig.cx.update(|window, cx| {
        let task = ide_gpui::settings::Draft::apply(&draft, window, cx);
        window.spawn(cx, async move |_| flag.set(Some(task.await))).detach();
    });
    rig.until("the write", |_| done.get().is_some());
    assert_eq!(done.get(), Some(true));
}

/// Both repositories changed and ticked, and a hook of the primary one that refuses every commit.
fn both_changed(rig: &mut Rig, git: &Entity<Git>) -> Entity<ide_gpui::git::CommitPanel> {
    let dir = rig.project();
    std::fs::write(dir.join("a.txt"), "a2\n").unwrap();
    std::fs::write(dir.join("lib/x.txt"), "x2\n").unwrap();
    settle(rig, git, "both changes", |g| {
        ["a.txt", "x.txt"].iter().all(|n| g.changes.iter().any(|c| c.path.0.ends_with(n)))
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.show_tool(ide_gpui::workspace::ToolId::Commit, cx)));
    let panel = rig.ws.read_with(&rig.cx, |w, _| w.commit_panel());
    let probe = panel.clone();
    let files = [dir.join("a.txt"), dir.join("lib/x.txt")];
    rig.until("the ticks", |cx| probe.read_with(cx, |p, _| files.iter().all(|f| p.checked().contains(f))));
    panel
}

fn tick_only(rig: &mut Rig, panel: &Entity<ide_gpui::git::CommitPanel>, file: &Path) {
    rig.cx.update(|_, cx| {
        panel.update(cx, |p, cx| {
            p.set_checked(&p.checked(), false, cx);
            p.set_checked(&[file.to_owned()], true, cx);
        })
    });
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no element {selector}")).center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::none());
    rig.cx.run_until_parked();
}

#[cfg(unix)]
#[gpui_kit::test]
fn a_commit_that_stops_halfway_names_the_repositories(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    let hook = dir.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho 'lint: 2 problems' >&2\nexit 1\n").unwrap();
    common::make_executable(&hook);
    let files = [dir.join("a.txt"), dir.join("lib/x.txt")];
    both_changed(&mut rig, &git);
    let before = head(&dir);
    let request = CommitRequest { message: "both".into(), include: Some(files.to_vec()), ..Default::default() };
    git.update(&mut rig.cx, |g, cx| g.commit_with(request, cx));
    wait(&mut rig, &git, "the commit to stop", |g| !g.output.is_empty());
    assert_eq!(subject(&dir.join("lib")), "both", "the submodule keeps its commit");
    assert_eq!(head(&dir), before);
    let name = dir.file_name().unwrap().to_string_lossy().into_owned();
    let output = git.read_with(&rig.cx, |g, _| g.output.clone());
    let expected = format!("Commit partially failed\nStopped in {name}.\nCompleted in lib.\n\n");
    assert!(output.starts_with(&expected), "{output}");
    assert!(output.contains("lint: 2 problems"), "{output}");
}

#[gpui_kit::test]
fn amend_takes_the_message_of_the_ticked_repository_and_asks_before_using_it_in_another(cx: &mut TestAppContext) {
    let (mut rig, git) = project_with_submodule(cx);
    let dir = rig.project();
    let lib = dir.join("lib");
    let panel = both_changed(&mut rig, &git);
    let message = |rig: &Rig| panel.read_with(&rig.cx, |p, cx| p.message().read(cx).value().to_string());
    tick_only(&mut rig, &panel, &lib.join("x.txt"));
    click(&mut rig, "git-amend");
    let probe = panel.clone();
    rig.until("the message", |cx| probe.read_with(cx, |p, cx| !p.message().read(cx).value().is_empty()));
    assert_eq!(message(&rig), "lib first", "the message of the repository that is amended");

    tick_only(&mut rig, &panel, &dir.join("a.txt"));
    let before = head(&dir);
    let overlay = rig.ws.read_with(&rig.cx, |w, _| w.overlay().clone());
    for (answer, amended) in [("Cancel", false), ("Amend Anyway", true)] {
        rig.cx.update(|window, cx| panel.update(cx, |p, cx| p.commit(window, cx)));
        rig.cx.run_until_parked();
        assert_eq!(head(&dir), before, "nothing is amended before the answer");
        rig.cx.update(|window, cx| overlay.update(cx, |o, cx| o.choose(answer, window, cx)));
        rig.cx.run_until_parked();
        if amended {
            rig.until("the amended commit", |_| head(&dir) != before);
            wait(&mut rig, &git, "the end of the commit", |_| true);
        }
    }
    assert_eq!(subject(&dir), "lib first");
    assert_eq!(subject(&lib), "lib first");
}
