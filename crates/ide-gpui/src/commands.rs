//! What the command line and the optional command file ask for: windows with folders, files as tabs.

use crate::workspace::Workspace;
use gpui_kit::{App, AsyncApp, WeakEntity};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const ENV_COMMANDS: &str = "KARYOFORGE_GPUI_COMMANDS";

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// A relative sentinel distinguishes diff mode from real paths, which reach the instance socket as absolute paths.
pub fn arguments(args: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut diff = false;
    args.enumerate()
        .map(|(i, p)| {
            if i == 0 && (p == Path::new("diff") || p == Path::new("--diff")) {
                diff = true;
                PathBuf::from("--diff")
            } else if p == Path::new(NEW_WINDOW) {
                p
            } else {
                let p = std::path::absolute(&p).unwrap_or(p);
                match p.parent() {
                    // An Unreal project file stands for the folder it is in.
                    Some(folder) if !diff && p.is_file() && ide_workspace::unreal::is_project_file(&p) => folder.into(),
                    _ => p,
                }
            }
        })
        .collect()
}

/// The files after it open in a window of their own instead of a tab; folders open as usual.
const NEW_WINDOW: &str = "--new-window";

/// What `--version` prints: this edition and the upstream version it is built on.
pub fn version() -> String {
    format!(
        "KaryoForge GPUI (experimental, OpenIDEA GPUI {})\nBuild #{}",
        env!("CARGO_PKG_VERSION"),
        option_env!("OPENIDEA_BUILD").unwrap_or("dev")
    )
}

/// The arguments without [`NEW_WINDOW`]; with it, the files are opened here and only the folders are left. `None`
/// when that was all there was to open.
fn new_windows(args: Vec<PathBuf>, cx: &mut App) -> Option<Vec<PathBuf>> {
    if !args.iter().any(|a| a == Path::new(NEW_WINDOW)) {
        return Some(args);
    }
    let (folders, files): (Vec<_>, Vec<_>) =
        args.into_iter().filter(|a| a != Path::new(NEW_WINDOW)).partition(|a| a.is_dir());
    let opened = !files.is_empty();
    for file in files {
        Workspace::open_sharing(file, cx);
    }
    (!opened || !folders.is_empty()).then_some(folders)
}

fn comparison(args: &[PathBuf], cx: &mut App) -> bool {
    if args.first().is_none_or(|p| p != Path::new("--diff")) {
        return false;
    }
    // Comparing loose files must not open, index or request trust in their enclosing folder.
    if let Some(ws) = Workspace::open_new(None, cx) {
        Workspace::update_in_window(&ws, cx, |w, window, cx| w.compare_files(args[1..].to_vec(), window, cx));
    }
    true
}

/// One window per folder; a file inside an earlier folder argument becomes a tab there, any other
/// file gets its own window with its repository or folder.
pub fn open_arguments(args: Vec<PathBuf>, cx: &mut App) {
    if comparison(&args, cx) {
        return;
    }
    let Some(args) = new_windows(args, cx) else { return };
    if args.is_empty() {
        Workspace::open_new(None, cx);
    }
    let mut folders: Vec<(PathBuf, WeakEntity<Workspace>)> = Vec::new();
    for arg in args {
        let file = !arg.is_dir();
        let inside = file.then(|| folders.iter().find(|(root, _)| canonical(&arg).starts_with(root))).flatten();
        if let Some((_, ws)) = inside {
            let arg = arg.clone();
            Workspace::update_in_window(ws, cx, |w, window, cx| w.open_in_project(arg, window, cx));
        } else if let Some(ws) = Workspace::open_target(arg.clone(), cx)
            && !file
        {
            folders.push((canonical(&arg), ws));
        }
    }
}

/// The arguments of a later launch of the binary, in their order: a folder opens as a window, a file becomes a tab
/// in a folder argument before it that holds it, else in an open window that holds it, else as at the start; without
/// arguments the app comes to the front.
pub fn open_forwarded(args: Vec<PathBuf>, cx: &mut App) {
    cx.activate(true);
    if comparison(&args, cx) {
        return;
    }
    let Some(args) = new_windows(args, cx) else { return };
    if args.is_empty() {
        match Workspace::last_opened(cx) {
            Some(ws) => Workspace::update_in_window(&ws, cx, |_, window, _| window.activate_window()),
            None => {
                Workspace::open_new(None, cx);
            }
        }
    }
    let mut folders: Vec<(PathBuf, WeakEntity<Workspace>)> = Vec::new();
    for arg in args {
        if arg.is_dir() {
            if let Some(ws) = Workspace::open_target(arg.clone(), cx) {
                folders.push((canonical(&arg), ws));
            }
            continue;
        }
        // A folder asked for with the file wins over a window of a folder around it.
        let path = canonical(&arg);
        let asked =
            folders.iter().filter(|(root, _)| path.starts_with(root)).max_by_key(|(root, _)| root.as_os_str().len());
        match asked.map(|(_, ws)| ws.clone()).or_else(|| Workspace::find_containing(&arg, cx)) {
            Some(ws) => Workspace::update_in_window(&ws, cx, |w, window, cx| {
                window.activate_window();
                w.open_in_project(arg, window, cx)
            }),
            None => {
                Workspace::open_target(arg, cx);
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Open(PathBuf),
    CloseAllTabs,
    Project(PathBuf),
}

pub fn parse(line: &str) -> Option<Command> {
    let line = line.trim();
    let absolute = |p: &str| Some(PathBuf::from(p.trim())).filter(|p| p.is_absolute());
    match line.split_once(' ') {
        Some(("open", path)) => absolute(path).map(Command::Open),
        Some(("project", path)) => absolute(path).map(Command::Project),
        None if line == "close-all-tabs" => Some(Command::CloseAllTabs),
        _ => None,
    }
}

fn run(command: Command, last: &mut Option<WeakEntity<Workspace>>, cx: &mut App) {
    match command {
        Command::Open(path) => {
            let target = Workspace::find_containing(&path, cx)
                .or_else(|| last.clone().filter(|w| w.upgrade().is_some()))
                .or_else(|| Workspace::last_opened(cx));
            if let Some(ws) = target {
                Workspace::update_in_window(&ws, cx, |w, window, cx| w.open_in_project(path, window, cx));
                *last = Some(ws);
            }
        }
        Command::CloseAllTabs => {
            let target = last.clone().filter(|w| w.upgrade().is_some()).or_else(|| Workspace::last_opened(cx));
            if let Some(ws) = target {
                Workspace::update_in_window(&ws, cx, |w, window, cx| w.close_all_tabs(window, cx));
            }
        }
        Command::Project(path) => {
            if let Some(ws) = Workspace::open_target(path, cx) {
                *last = Some(ws);
            }
        }
    }
}

/// The complete lines of `bytes` after the first `done` bytes, and the new offset.
fn fresh(bytes: &[u8], done: usize) -> (Vec<String>, usize) {
    let done = if bytes.len() < done { 0 } else { done };
    let fresh = &bytes[done..];
    let end = fresh.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    (String::from_utf8_lossy(&fresh[..end]).lines().map(str::to_owned).collect(), done + end)
}

/// Runs each complete line appended to `file` after the start, polling every 500 ms. Lines of an earlier
/// run are not replayed: a project window closed since stays closed.
pub fn watch(file: PathBuf, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        let mut done = fresh(&std::fs::read(&file).unwrap_or_default(), 0).1;
        let mut last = None;
        loop {
            let (lines, end) = fresh(&std::fs::read(&file).unwrap_or_default(), done);
            done = end;
            for command in lines.iter().filter_map(|l| parse(l)) {
                cx.update(|cx| run(command, &mut last, cx));
            }
            cx.background_executor().timer(Duration::from_millis(500)).await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_mode_preserves_order_and_only_the_leading_marker_is_special() {
        for flag in ["diff", "--diff"] {
            let files = arguments([flag, "left", "original", "right"].into_iter().map(PathBuf::from));
            assert_eq!(files[0], Path::new("--diff"));
            assert!(files[1..].iter().all(|p| p.is_absolute()));
            assert!(files[1].ends_with("left") && files[2].ends_with("original") && files[3].ends_with("right"));
        }
        assert!(arguments(["./diff", "diff"].into_iter().map(PathBuf::from)).iter().all(|p| p.is_absolute()));
    }

    #[test]
    fn an_unreal_project_file_opens_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Game.uproject");
        std::fs::write(&file, "{}").unwrap();
        assert_eq!(arguments([file.clone()].into_iter()), [dir.path()]);
        let compared = arguments([PathBuf::from("diff"), file.clone(), file.clone()].into_iter());
        assert_eq!(compared[1..], [file.clone(), file], "a comparison is about the file");
    }

    #[test]
    fn a_new_run_skips_the_lines_of_the_old_one() {
        let old = b"project /a\nproject /b\npartial";
        let (_, start) = fresh(old, 0);
        let (none, same) = fresh(old, start);
        assert!(none.is_empty() && same == start);
        let grown = b"project /a\nproject /b\npartial /c\n";
        assert_eq!(fresh(grown, start).0, vec!["partial /c".to_string()]);
    }

    #[test]
    fn parses_known_lines_and_ignores_the_rest() {
        let (file, folder) = if cfg!(windows) { (r"C:\a\b.rs", r"C:\a b") } else { ("/a/b.rs", "/a b") };
        assert_eq!(parse(&format!("open {file}")), Some(Command::Open(file.into())));
        assert_eq!(parse(&format!("  project {folder} \n")), Some(Command::Project(folder.into())));
        assert_eq!(parse("close-all-tabs"), Some(Command::CloseAllTabs));
        assert_eq!(parse("open relative.rs"), None);
        assert_eq!(parse("frobnicate /a"), None);
        assert_eq!(parse(""), None);
    }
}
