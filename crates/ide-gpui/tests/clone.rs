//! Get from Version Control against real temporary repositories; the GitHub source against the fake `gh`.
//! Its own test binary: the cancel test sets `GIT_SSH_COMMAND` for the whole process.

mod common;

use common::gh::fake_gh;
use common::{Rig, rig};
use gpui_kit::{Entity, TestAppContext};
use ide_gpui::clone::CloneDialog;
use std::path::{Path, PathBuf};
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A bare repository `name.git` under `dir` with a commit on `main` and one more on `feature`.
fn upstream(dir: &Path, name: &str) -> PathBuf {
    let work = dir.join(format!("{name}-work"));
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("README"), "main\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "first"]);
    git(&work, &["checkout", "-q", "-b", "feature"]);
    std::fs::write(work.join("feature.txt"), "feature\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["-c", "user.name=t", "-c", "user.email=t@t", "commit", "-q", "-m", "feature"]);
    git(&work, &["checkout", "-q", "main"]);
    let bare = dir.join(format!("{name}.git"));
    git(dir, &["clone", "-q", "--bare", work.to_str().unwrap(), bare.to_str().unwrap()]);
    bare
}

/// `ssh` for the whole process: hangs for `example.invalid`, any other host refuses the key.
fn fake_ssh() {
    let script = "f() { case \"$*\" in *example.invalid*) sleep 60;; \
                  *) echo 'git@codeberg.org: Permission denied (publickey).' >&2; exit 255;; esac; }; f";
    unsafe { std::env::set_var("GIT_SSH_COMMAND", script) };
}

fn open(rig: &mut Rig) -> Entity<CloneDialog> {
    let ws = rig.ws.clone();
    rig.cx.update(|window, cx| ws.update(cx, |w, cx| w.get_from_vcs(window, cx)))
}

fn project_root(rig: &mut Rig) -> Option<PathBuf> {
    rig.ws.read_with(&rig.cx, |w, _| w.project().map(|p| p.root.clone()))
}

#[gpui_kit::test]
fn clones_a_branch_from_a_url_and_opens_it(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let bare = upstream(rig.dir.path(), "tool");
    let dialog = open(&mut rig);
    let url = format!("file://{}", bare.display());
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_url(&url, window, cx)));
    let derived = dialog.read_with(&rig.cx, |d, cx| d.dir(cx));
    assert_eq!(Path::new(&derived).file_name().unwrap(), "tool", "the folder follows the URL");

    let dest = rig.dir.path().join("clones/tool-feature");
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_dir(dest.to_str().unwrap(), window, cx);
            d.set_branch("feature", window, cx);
            d.set_shallow(Some("1"), window, cx);
        })
    });
    // A folder edited by hand no longer follows the URL.
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_url(&format!("{url}/"), window, cx)));
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.dir(cx)), dest.to_str().unwrap());

    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.start(cx)));
    let probe = dialog.clone();
    rig.until("the clone", |cx| probe.read_with(cx, |d, _| !d.running()));
    dialog.read_with(&rig.cx, |d, _| assert_eq!((d.error(), d.cloned()), (None, Some(dest.as_path()))));
    assert_eq!(git(&dest, &["branch", "--show-current"]).trim(), "feature");
    assert_eq!(git(&dest, &["rev-list", "--count", "HEAD"]).trim(), "1");
    let want = dest.canonicalize().unwrap();
    let ws = rig.ws.clone();
    rig.until("the cloned project", |cx| {
        ws.read_with(cx, |w, _| w.project().and_then(|p| p.root.canonicalize().ok()) == Some(want.clone()))
    });
}

#[gpui_kit::test]
fn the_github_source_lists_searches_and_clones(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let tool = upstream(rig.dir.path(), "tool");
    let lib = upstream(rig.dir.path(), "lib");
    let rest = |full: &str, bare: &Path, private: bool| {
        let url = format!("file://{}", bare.display());
        serde_json::json!({"full_name": full, "description": format!("{full} repo"), "private": private,
            "fork": false, "archived": false, "clone_url": url, "ssh_url": url, "html_url": format!("https://github.com/{full}")})
    };
    let gh = fake_gh(
        rig.dir.path(),
        serde_json::json!({
            "accounts": [{"login": "alice", "active": true}, {"login": "bob", "active": false}],
            "repos": {"alice": [rest("alice/tool", &tool, false), rest("acme/lib", &lib, true)], "bob": [rest("bob/lib", &lib, false)]},
        }),
    );
    let dialog = open(&mut rig);
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select_tab(1, window, cx)));
    let probe = dialog.clone();
    rig.until("alice's repositories", |cx| probe.read_with(cx, |d, cx| !d.listed(cx).is_empty()));
    dialog.read_with(&rig.cx, |d, cx| {
        let names: Vec<String> = d.listed(cx).into_iter().map(|r| r.full_name).collect();
        assert_eq!(names, ["alice/tool", "acme/lib"]);
        let (accounts, chosen, _, error) = d.source_state(0).unwrap();
        assert_eq!((accounts, chosen, error), (vec!["alice".to_owned(), "bob".to_owned()], 0, None));
    });

    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_search("aclb", window, cx)));
    let listed = dialog.read_with(&rig.cx, |d, cx| d.listed(cx));
    assert_eq!(listed.iter().map(|r| r.full_name.as_str()).collect::<Vec<_>>(), ["acme/lib"]);

    // The other account's repositories.
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_search("", window, cx);
            d.load_source(0, Some(1), cx);
        })
    });
    let probe = dialog.clone();
    rig.until("bob's repositories", |cx| {
        probe.read_with(cx, |d, cx| d.listed(cx).iter().map(|r| r.full_name.clone()).collect::<Vec<_>>() == ["bob/lib"])
    });

    // A github.com URL clones as the chosen account, through a credential helper asking gh for its token.
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_url("https://github.com/bob/lib.git", window, cx)));
    let (forge, account) = dialog.read_with(&rig.cx, |d, cx| d.clone_account(cx)).expect("the chosen account");
    assert_eq!(account.login, "bob");
    let env = forge.git_env(&account);
    let helper = env.iter().find(|(_, v)| v.contains("auth token")).map(|(_, v)| v.as_str()).unwrap_or_default();
    assert!(helper.contains("--user bob") && helper.contains(&*gh.program.to_string_lossy()), "{env:?}");
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select_tab(0, window, cx)));
    assert!(dialog.read_with(&rig.cx, |d, cx| d.clone_account(cx)).is_none(), "the URL tab uses git's own helper");
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.select_tab(1, window, cx)));

    let repo = dialog.read_with(&rig.cx, |d, cx| d.listed(cx).remove(0));
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.pick(&repo, window, cx);
            d.start(cx);
        })
    });
    let probe = dialog.clone();
    rig.until("the clone", |cx| probe.read_with(cx, |d, _| !d.running()));
    let cloned = dialog.read_with(&rig.cx, |d, _| {
        assert_eq!(d.error(), None);
        d.cloned().unwrap().to_path_buf()
    });
    assert_eq!(cloned.file_name().unwrap(), "lib");
    assert!(cloned.join("README").exists());
}

#[gpui_kit::test]
fn cancel_stops_the_clone_and_removes_the_partial_folder(cx: &mut TestAppContext) {
    // The transport hangs after git has created the folder, the way a slow network does.
    fake_ssh();
    let mut rig = rig(cx);
    let dialog = open(&mut rig);
    let dest = rig.dir.path().join("slow");
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_url("ssh://example.invalid/slow.git", window, cx);
            d.set_dir(dest.to_str().unwrap(), window, cx);
            d.start(cx);
        })
    });
    let git_dir = dest.join(".git");
    rig.until("git to create the folder", |_| git_dir.exists());
    assert!(dialog.read_with(&rig.cx, |d, _| d.running()));
    let started = std::time::Instant::now();
    rig.cx.update(|_, cx| dialog.update(cx, |d, cx| d.cancel(cx)));
    let probe = dialog.clone();
    rig.until("the cancel", |cx| probe.read_with(cx, |d, _| !d.running()));
    assert!(started.elapsed().as_secs() < 30, "git was stopped, not waited for");
    assert_eq!(dialog.read_with(&rig.cx, |d, _| d.error().map(str::to_owned)).as_deref(), Some("Clone cancelled"));
    assert!(!dest.exists(), "the partial folder is removed");
    let project = rig.project();
    assert_eq!(
        project_root(&mut rig).and_then(|p| p.canonicalize().ok()),
        project.canonicalize().ok(),
        "nothing was opened"
    );
}

#[gpui_kit::test]
fn a_refused_ssh_key_offers_a_clone_over_https(cx: &mut TestAppContext) {
    fake_ssh();
    let mut rig = rig(cx);
    upstream(rig.dir.path(), "tool");
    // The HTTPS address leads to the local repository.
    let base = format!("url.file://{}/.insteadOf", rig.dir.path().display());
    for (name, value) in [
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", base.as_str()),
        ("GIT_CONFIG_VALUE_0", "https://codeberg.org/12345/"),
    ] {
        unsafe { std::env::set_var(name, value) };
    }
    let dialog = open(&mut rig);
    let dest = rig.dir.path().join("clones/tool");
    let ssh = "git@codeberg.org:12345/tool.git";
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| {
            d.set_url(ssh, window, cx);
            d.set_dir(dest.to_str().unwrap(), window, cx);
            d.start(cx);
        })
    });
    let probe = dialog.clone();
    rig.until("the refused clone", |cx| probe.read_with(cx, |d, _| !d.running()));
    assert!(dialog.read_with(&rig.cx, |d, _| d.error().unwrap().contains("Permission denied")));
    let shown = |rig: &mut Rig| {
        rig.cx.update(|window, _| window.refresh());
        rig.cx.run_until_parked();
        rig.cx.debug_bounds("clone-https")
    };
    assert!(shown(&mut rig).is_some());

    // Another address has not been refused.
    rig.cx.update(|window, cx| {
        dialog.update(cx, |d, cx| d.set_url("git@codeberg.org:12345/other.git", window, cx));
    });
    assert_eq!(dialog.read_with(&rig.cx, |d, cx| d.https_retry(cx)), None);
    rig.cx.update(|window, cx| dialog.update(cx, |d, cx| d.set_url(ssh, window, cx)));
    let at = shown(&mut rig).expect("Clone with HTTPS").center();
    rig.cx.simulate_click(at, gpui_kit::Modifiers::default());
    let probe = dialog.clone();
    rig.until("the clone over HTTPS", |cx| probe.read_with(cx, |d, _| !d.running() && d.cloned().is_some()));
    assert!(dest.join("README").exists());
}
