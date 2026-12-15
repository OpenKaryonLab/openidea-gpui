#![allow(dead_code)]

use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext, WindowOptions};
use ide_gpui::backend::{Backend, Dirs};
use ide_gpui::workspace::Workspace;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub mod dap;
pub mod gh;

pub const UNDO: &str = if cfg!(target_os = "macos") { "cmd-z" } else { "ctrl-z" };

pub struct Rig {
    pub dir: tempfile::TempDir,
    pub ws: Entity<Workspace>,
    pub cx: VisualTestContext,
}

impl Rig {
    pub fn project(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
        let end = Instant::now() + Duration::from_secs(120);
        while !done(&mut self.cx) {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            self.cx.run_until_parked();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn trust(&mut self) {
        self.cx.update(|_, cx| self.ws.update(cx, |w, cx| w.trust_project(cx)));
        let ws = self.ws.clone();
        self.until("trust", |cx| ws.read_with(cx, |w, _| w.project().is_some_and(|p| p.trusted)));
    }
}

pub fn rig(cx: &mut TestAppContext) -> Rig {
    rig_with(cx, &[])
}

pub fn rig_with(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    rig_in(cx, files, false)
}

/// A rig whose `.fk` files are served by `fake_ls.py` (a stdio language server); the project is trusted.
/// Everything the server is asked goes to the returned log file.
pub fn rig_fake(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> (Rig, PathBuf) {
    rig_fake_with(cx, files, |_| {})
}

/// `rig_fake` with `prepare` run on the project folder once the files are written, before the project opens.
pub fn rig_fake_with(
    cx: &mut TestAppContext,
    files: &[(&str, &[u8])],
    prepare: impl FnOnce(&std::path::Path),
) -> (Rig, PathBuf) {
    let mut rig = rig_prepared(cx, files, true, prepare);
    rig.trust();
    let log = rig.dir.path().join("fake_ls.log");
    (rig, log)
}

impl Rig {
    pub fn asked(&self, method: &str) -> usize {
        let log = std::fs::read_to_string(self.dir.path().join("fake_ls.log")).unwrap_or_default();
        log.lines().filter(|l| l.split(' ').next() == Some(method)).count()
    }
}

fn rig_in(cx: &mut TestAppContext, files: &[(&str, &[u8])], fake: bool) -> Rig {
    rig_prepared(cx, files, fake, |_| {})
}

pub fn rig_prepared(
    cx: &mut TestAppContext,
    files: &[(&str, &[u8])],
    fake: bool,
    prepare: impl FnOnce(&std::path::Path),
) -> Rig {
    rig_opened(cx, files, fake, true, prepare)
}

/// A rig whose project nobody decided about yet: opening it asks whether to trust it.
pub fn rig_undecided(cx: &mut TestAppContext, files: &[(&str, &[u8])]) -> Rig {
    rig_opened(cx, files, false, false, |_| {})
}

/// `decided`: the project is recorded as restricted before it opens, so no trust question covers the window.
pub fn rig_opened(
    cx: &mut TestAppContext,
    files: &[(&str, &[u8])],
    fake: bool,
    decided: bool,
    prepare: impl FnOnce(&std::path::Path),
) -> Rig {
    #[cfg(unix)]
    ide_gpui::signals::restore_defaults();
    cx.executor().allow_parking();
    // Not under a `.tmpXYZ` folder: yaml-language-server's file globs skip dot segments.
    let dir = tempfile::Builder::new().prefix("gpui-test-").tempdir().unwrap();
    if fake {
        let languages = dir.path().join("config/languages");
        std::fs::create_dir_all(&languages).unwrap();
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/common/fake_ls.py");
        let log = dir.path().join("fake_ls.log");
        std::fs::write(
            languages.join("fake.toml"),
            format!(
                "id = \"fake\"\nname = \"Fake\"\nextensions = [\"fk\"]\n\n[[language-servers]]\nname = \"fake-ls\"\ncommand = \"python3\"\nargs = [\"{script}\"]\nenv = {{ FAKE_LS_LOG = \"{}\" }}\n",
                log.display()
            ),
        )
        .unwrap();
        std::fs::write(
            languages.join("fakets.toml"),
            format!(
                "id = \"fakets\"\nname = \"Fake TS\"\nextensions = [\"fkt\"]\n\n[[language-servers]]\nname = \"fake-ts\"\ncommand = \"python3\"\nargs = [\"{script}\"]\ntsserver-project = true\nenv = {{ FAKE_LS_LOG = \"{}\", FAKE_LS_TSSERVER = \"1\" }}\n",
                log.display()
            ),
        )
        .unwrap();
    }
    let project = dir.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    for (name, bytes) in files {
        std::fs::create_dir_all(project.join(name).parent().unwrap()).unwrap();
        std::fs::write(project.join(name), bytes).unwrap();
    }
    prepare(&project);
    let base = dir.path().to_path_buf();
    if decided {
        ide_gpui::trust::record_restricted(&Dirs::under(&base).data, &project);
    }
    let start = project.clone();
    let (handle, ws) = cx.update(|cx| {
        gpui_kit::init(cx);
        Backend::init(cx, Dirs::under(&base)).unwrap();
        // Never the developer's own ~/.ideavimrc.
        ide_gpui::vim::set_rc_home(base.join("home"), cx);
        gpui_kit::open_window(WindowOptions::default(), cx, |window, cx| {
            cx.new(|cx| Workspace::new(Some(start), window, cx))
        })
        .unwrap()
    });
    let mut rig = Rig { dir, ws, cx: VisualTestContext::from_window(handle, cx) };
    let ws = rig.ws.clone();
    rig.until("the project", |cx| ws.read_with(cx, |w, _| w.project().is_some()));
    rig
}

/// Runs git in `dir`, as a user would in a terminal next to the IDE, and returns its output; panics if it fails.
///
/// The IDE writes the stat data its status refreshed back to the index, as `git status` does, and holds
/// `index.lock` meanwhile. git refuses to start then; the commands run here take the lock before they change
/// anything, so the command runs again once the lock is gone. The IDE holds it for moments: a lock held longer
/// than the IDE's own index writes wait for it (2 s) fails the test, and a wait is reported with its length.
pub fn git_cli(dir: &Path, args: &[&str]) -> String {
    let (start, mut retried) = (Instant::now(), false);
    loop {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("LC_ALL", "C")
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let locked = stderr.lines().next().is_some_and(|line| {
            line.starts_with("fatal: Unable to create '") && line.ends_with("index.lock': File exists.")
        });
        let waited = start.elapsed();
        if out.status.success() || !locked || waited >= Duration::from_secs(2) {
            assert!(out.status.success(), "git {args:?} after waiting {waited:?} for the index lock: {stderr}");
            if retried {
                eprintln!("git {args:?} waited {waited:?} for the index lock");
            }
            return String::from_utf8_lossy(&out.stdout).into_owned();
        }
        retried = true;
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Links the directory `link` to `target`: a symlink, on Windows a junction (which needs no privilege).
pub fn dir_link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let output = std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(link.to_string_lossy().replace('/', "\\"))
            .arg(target.to_string_lossy().replace('/', "\\"))
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    }
}

/// Recreates the symlink `from` at `to`; on Windows a junction to its directory, or a copy of its file.
pub fn copy_link(from: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(std::fs::read_link(from).unwrap(), to).unwrap();
    #[cfg(windows)]
    if from.is_dir() {
        let target = from.parent().unwrap().join(std::fs::read_link(from).unwrap());
        dir_link(&std::path::absolute(target).unwrap(), to);
    } else {
        std::fs::copy(from, to).unwrap();
    }
}

/// Marks a script executable; Windows has no such bit.
pub fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Set where a test must not pass without running: the CI job that runs the tests excluded on Linux.
pub const NO_SKIP: &str = "OPENIDEA_TEST_NO_SKIP";

/// Says why the test skips itself (it then returns); where [`NO_SKIP`] is set, fails it instead.
pub fn skipped(reason: &str) {
    assert!(std::env::var_os(NO_SKIP).is_none(), "{reason}, and {NO_SKIP} is set: the test has to run here");
    println!("SKIPPED: {reason}");
}
