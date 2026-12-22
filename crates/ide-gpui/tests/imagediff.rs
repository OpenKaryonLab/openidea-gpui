//! The image diff: a changed picture shows as two pictures, with swipe and onion skin, against real repositories.

mod common;

use common::{Rig, rig};
use gpui_kit::{AppContext as _, Entity, Modifiers, TestAppContext};
use ide_gpui::difftab::{ChainFile, DiffTab, ImageDiff, ImageMode};
use ide_gpui::git::{Git, RepoState};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A PNG of one colour, `w` × `h`, written with uncompressed deflate blocks.
fn png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    fn crc(bytes: &[u8]) -> u32 {
        let mut c = !0u32;
        for b in bytes {
            c ^= *b as u32;
            for _ in 0..8 {
                c = if c & 1 == 1 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend((data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend(kind);
        out.extend(data);
        let sum = crc(&out[start..]);
        out.extend(sum.to_be_bytes());
    }
    let mut row = vec![0];
    row.extend(rgb.repeat(w as usize));
    let raw = row.repeat(h as usize);
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(i + 1 == blocks.len()));
        let len = block.len() as u16;
        zlib.extend(len.to_le_bytes());
        zlib.extend((!len).to_le_bytes());
        zlib.extend(*block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for x in &raw {
        a = (a + *x as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend(((b << 16) | a).to_be_bytes());
    let mut header = Vec::new();
    header.extend(w.to_be_bytes());
    header.extend(h.to_be_bytes());
    header.extend([8, 2, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    chunk(&mut out, b"IHDR", &header);
    chunk(&mut out, b"IDAT", &zlib);
    chunk(&mut out, b"IEND", &[]);
    out
}

fn red() -> Vec<u8> {
    png(200, 100, [255, 0, 0])
}

fn blue() -> Vec<u8> {
    png(300, 200, [0, 0, 255])
}

fn git_cli(dir: &Path, args: &[&str]) -> String {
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

fn wait(rig: &mut Rig, git: &Entity<Git>, what: &str, mut done: impl FnMut(&Git) -> bool) {
    let git = git.clone();
    rig.until(what, |cx| git.read_with(cx, |g, _| g.busy.is_none() && done(g)));
}

/// The backend's git reads no global or system configuration, as `git_cli` does not: a developer's own settings
/// must not change what the tests see.
fn isolate_git_config() {
    // SAFETY: every test of this binary sets the same values.
    unsafe {
        std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
    }
}

/// A trusted repository with `logo.png` (red, 200 × 100) committed.
fn repo(rig: &mut Rig) -> (Entity<Git>, PathBuf) {
    isolate_git_config();
    rig.trust();
    let git = rig.ws.read_with(&rig.cx, |w, cx| w.git_bar().read(cx).git().clone());
    wait(rig, &git, "the repository state", |g| g.repo == RepoState::NotRepo);
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.init_repository(cx)));
    wait(rig, &git, "init", |g| g.repo == RepoState::Repo);
    let dir = rig.project();
    for args in [["config", "user.name", "Tester"], ["config", "user.email", "t@example.com"]] {
        git_cli(&dir, &args);
    }
    std::fs::write(dir.join("logo.png"), red()).unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "first"]);
    refresh(rig, &git);
    wait(rig, &git, "a clean tree", |g| g.changes.is_empty() && g.branch_name().is_some());
    (git, dir)
}

fn refresh(rig: &mut Rig, git: &Entity<Git>) {
    rig.cx.update(|_, cx| git.update(cx, |g, cx| g.refresh(cx)));
}

/// Opens the diff of the change of `path` and waits for its pictures.
fn open(rig: &mut Rig, git: &Entity<Git>, path: &Path, changes: usize) -> (Entity<DiffTab>, Entity<ImageDiff>) {
    refresh(rig, git);
    // The change of `path` itself: the list before the refresh may have as many changes, of other files.
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    wait(rig, git, "the change", |g| {
        g.changes.len() == changes && g.changes.iter().any(|c| c.rel_path.ends_with(name.as_str()))
    });
    rig.cx.update(|_, cx| rig.ws.update(cx, |w, cx| w.open_diff(path.to_path_buf(), cx)));
    let tab = rig.ws.read_with(&rig.cx, |w, cx| w.editors().read(cx).diff_tab().expect("a diff tab").0);
    pictures(rig, tab)
}

fn pictures(rig: &mut Rig, tab: Entity<DiffTab>) -> (Entity<DiffTab>, Entity<ImageDiff>) {
    let probe = tab.clone();
    rig.until("the pictures", |cx| probe.read_with(cx, |t, _| !t.is_loading() && t.images().is_some()));
    rig.cx.run_until_parked();
    let images = tab.read_with(&rig.cx, |t, _| t.images().unwrap().clone());
    (tab, images)
}

type ImageSize = Option<(u32, u32)>;

fn sizes(rig: &Rig, images: &Entity<ImageDiff>) -> (ImageSize, ImageSize) {
    images.read_with(&rig.cx, |i, _| (i.old.as_ref().map(|p| p.size), i.new.as_ref().map(|p| p.size)))
}

fn click(rig: &mut Rig, selector: &'static str) {
    rig.cx.run_until_parked();
    let at = rig.cx.debug_bounds(selector).unwrap_or_else(|| panic!("no {selector}")).center();
    rig.cx.simulate_click(at, Modifiers::none());
    rig.cx.run_until_parked();
}

#[gpui_kit::test]
fn a_changed_png_shows_as_pictures_with_swipe_and_onion_skin(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let logo = dir.join("logo.png");
    std::fs::write(&logo, blue()).unwrap();
    let (tab, images) = open(&mut rig, &git, &logo, 1);
    assert_eq!(
        sizes(&rig, &images),
        (Some((200, 100)), Some((300, 200))),
        "HEAD on the left, the working tree on the right"
    );
    assert!(tab.read_with(&rig.cx, |t, _| t.has_changes() && t.sides().is_none()), "no text diff");
    for shown in ["image-old", "image-new", "image-mode-swipe"] {
        assert!(rig.cx.debug_bounds(shown).is_some(), "{shown}");
    }
    assert!(rig.cx.debug_bounds("diff-words").is_none(), "the text options are hidden");
    assert!(rig.cx.debug_bounds("diff-editor").is_none(), "an image never opens in the editor");

    click(&mut rig, "image-mode-swipe");
    assert_eq!(images.read_with(&rig.cx, |i, _| i.mode()), ImageMode::Swipe);
    assert!(rig.cx.debug_bounds("image-slider").is_some());
    rig.cx.update(|window, cx| images.update(cx, |i, cx| i.set_split(0.25, window, cx)));
    rig.cx.run_until_parked();
    let frame = rig.cx.debug_bounds("image-swipe").unwrap();
    let new = rig.cx.debug_bounds("image-swipe-new").unwrap();
    let w = f32::from(frame.size.width);
    let (left, width) = (f32::from(new.origin.x - frame.origin.x), f32::from(new.size.width));
    assert_eq!(w, 300., "the larger picture at its own size");
    assert!(
        (left - 75.).abs() < 1.5 && (width - 225.).abs() < 1.5,
        "the new picture right of the line: {left} {width}"
    );

    click(&mut rig, "image-mode-onion");
    assert_eq!(images.read_with(&rig.cx, |i, _| i.mode()), ImageMode::Onion);
    assert!(rig.cx.debug_bounds("image-onion").is_some());
}

#[gpui_kit::test]
fn a_deleted_or_added_image_shows_one_side_only(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let logo = dir.join("logo.png");
    std::fs::remove_file(&logo).unwrap();
    let (_, images) = open(&mut rig, &git, &logo, 1);
    assert_eq!(sizes(&rig, &images), (Some((200, 100)), None));
    assert!(rig.cx.debug_bounds("image-new-missing").is_some());
    click(&mut rig, "image-mode-swipe");
    assert_eq!(images.read_with(&rig.cx, |i, _| i.mode()), ImageMode::SideBySide, "swipe needs two pictures");

    git_cli(&dir, &["checkout", "--", "logo.png"]);
    let added = dir.join("new.png");
    std::fs::write(&added, blue()).unwrap();
    let (_, images) = open(&mut rig, &git, &added, 1);
    assert_eq!(sizes(&rig, &images), (None, Some((300, 200))));
    assert!(rig.cx.debug_bounds("image-old-missing").is_some());
}

#[gpui_kit::test]
fn a_commit_shows_its_image_change(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let logo = dir.join("logo.png");
    std::fs::write(&logo, blue()).unwrap();
    git_cli(&dir, &["commit", "-qam", "blue"]);
    let ws = rig.ws.downgrade();
    let chain = vec![ChainFile { path: logo.clone(), old: None }];
    let tab = rig.cx.update(|_, cx| {
        let tab = cx.new(|cx| DiffTab::between(git.clone(), ws, chain, 0, "HEAD~1".into(), "HEAD".into(), cx));
        rig.ws.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.open_diff(tab.clone(), cx)));
        tab
    });
    let (_, images) = pictures(&mut rig, tab);
    assert_eq!(sizes(&rig, &images), (Some((200, 100)), Some((300, 200))));
}

#[gpui_kit::test]
fn switching_from_an_image_to_a_text_file_drops_the_pictures(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let logo = dir.join("logo.png");
    std::fs::write(&logo, blue()).unwrap();
    std::fs::write(dir.join("a.txt"), "one\n").unwrap();
    git_cli(&dir, &["add", "-A"]);
    git_cli(&dir, &["commit", "-qm", "both"]);
    let ws = rig.ws.downgrade();
    let chain = vec![ChainFile { path: logo, old: None }, ChainFile { path: dir.join("a.txt"), old: None }];
    let tab = rig.cx.update(|_, cx| {
        let tab = cx.new(|cx| DiffTab::between(git.clone(), ws, chain, 0, "HEAD~1".into(), "HEAD".into(), cx));
        rig.ws.update(cx, |w, cx| w.editors().update(cx, |a, cx| a.open_diff(tab.clone(), cx)));
        tab
    });
    let (tab, _) = pictures(&mut rig, tab);
    rig.cx.update(|_, cx| tab.update(cx, |t, cx| t.show_file(1, cx)));
    let probe = tab.clone();
    rig.until("the text diff", |cx| probe.read_with(cx, |t, _| !t.is_loading()));
    assert!(tab.read_with(&rig.cx, |t, _| t.images().is_none()), "no picture under the text file");
}

#[gpui_kit::test]
fn difference_marks_the_changed_pixels_and_is_remembered(cx: &mut TestAppContext) {
    let mut rig = rig(cx);
    let (git, dir) = repo(&mut rig);
    let logo = dir.join("logo.png");
    std::fs::write(&logo, blue()).unwrap();
    let (_, images) = open(&mut rig, &git, &logo, 1);
    click(&mut rig, "image-mode-difference");
    let probe = images.clone();
    rig.until("the comparison", |cx| probe.read_with(cx, |i, _| i.changed_pixels().is_some()));
    assert_eq!(images.read_with(&rig.cx, |i, _| i.changed_pixels()), Some(300 * 200), "every pixel is another");
    rig.cx.run_until_parked();
    assert!(rig.cx.debug_bounds("image-difference").is_some());

    let (_, again) = open(&mut rig, &git, &logo, 1);
    assert_eq!(again.read_with(&rig.cx, |i, _| i.mode()), ImageMode::Difference, "the next diff opens the same way");
    let probe = again.clone();
    rig.until("compared at once", |cx| probe.read_with(cx, |i, _| i.changed_pixels().is_some()));
}
