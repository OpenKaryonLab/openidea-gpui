//! The project tree: directories load one level at a time and reload when the host reports a change.

use crate::backend::{Backend, BackendEvent};
use crate::ctxpop::{self, Row as MenuRow};
use crate::editor::{AreaEvent, EditorArea};
use crate::icons;
use crate::plugins::ui::{MenuEntry, RunCommand};
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_core::event::LspRefreshKind;
use ide_core::ignored::{DEFAULT_IGNORED_NAMES, IgnoredNames};
use ide_host::ops;
use ide_sdk::libraries::LibraryGroup;
use ide_vcs::{ChangeKind, FileStatus};
use ide_vfs::{EntryKind, FileEntry};
use ide_workspace::LibraryRoots;
use ide_workspace::roots::{RootKind, SourceFolder};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

actions!(
    tree,
    [
        Open,
        Rename,
        MoveTo,
        CopyTo,
        ConvertToPackage,
        ConvertToModule,
        Delete,
        Up,
        Down,
        Left,
        Right,
        Home,
        End,
        PageUp,
        PageDown,
        ExtendUp,
        ExtendDown,
        NewPopup,
        CollapseAll,
        ExpandSelected,
        Cancel
    ]
);

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Sort {
    Name,
    Type,
    Modified,
}

mod flatten;
mod nesting;
pub mod panes;
pub mod solution;

pub mod cmd {
    /// The first of the plugins' entries.
    pub const PLUGIN: usize = 1_000_000;
    /// The built-in pane; the plugins' ones follow.
    pub const PANE: usize = 900_000;
    pub const NEW_FILE: usize = 0;
    pub const NEW_DIR: usize = 1;
    pub const CUT: usize = 2;
    pub const COPY: usize = 3;
    pub const PASTE: usize = 4;
    pub const P_ABS: usize = 5;
    pub const P_NAME: usize = 6;
    pub const P_REL: usize = 7;
    pub const OPEN: usize = 8;
    pub const RENAME: usize = 9;
    pub const DELETE: usize = 10;
    pub const BESIDE: usize = 11;
    pub const FINDER: usize = 12;
    pub const TERMINAL: usize = 13;
    pub const RUN: usize = 14;
    pub const DEBUG: usize = 15;
    pub const MOVE: usize = 16;
    pub const COPY_TO: usize = 17;
    pub const GIT_ADD: usize = 18;
    pub const GIT_UNSTAGE: usize = 19;
    pub const AUTOSCROLL: usize = 20;
    pub const FOLDERS_FIRST: usize = 21;
    pub const SORT_NAME: usize = 22;
    pub const SORT_TYPE: usize = 23;
    pub const SORT_MODIFIED: usize = 24;
    pub const GIT_ROLLBACK: usize = 25;
    pub const USAGES: usize = 26;
    pub const SHOW_HIDDEN: usize = 27;
    pub const SHOW_EXCLUDED: usize = 28;
    pub const SINGLE_CLICK_OPEN: usize = 29;
    pub const SHOW_ROOT_PATHS: usize = 31;
    pub const FILE_DETAILS: usize = 32;
    pub const REFORMAT: usize = 33;
    pub const OPTIMIZE_IMPORTS: usize = 34;
    pub const REARRANGE: usize = 62;
    pub const SAFE_DELETE: usize = 35;
    pub const ASSOCIATED_APP: usize = 36;
    pub const GIT_HISTORY: usize = 37;
    pub const GIT_COMPARE: usize = 64;
    pub const SVN_UPDATE: usize = 65;
    pub const SVN_IGNORE: usize = 66;
    pub const SVN_LOCK: usize = 67;
    pub const SVN_UNLOCK: usize = 68;
    pub const SVN_PROPERTIES: usize = 69;
    pub const SVN_LINE: usize = 70;
    pub const SVN_RELOCATE: usize = 71;
    pub const SVN_CLEANUP: usize = 72;
    pub const SVN_MERGE: usize = 73;
    pub const BOOKMARK: usize = 40;
    pub const COMPACT: usize = 41;
    pub const FLATTEN: usize = 86;
    pub const PREVIEW_TAB: usize = 42;
    pub const GO_GENERATE_FILE: usize = 43;
    pub const GO_GENERATE_PACKAGE: usize = 44;
    /// `GO_MODULE + i`: the `i`-th command of `golang::ModOp::for_file`.
    pub const GO_MODULE: usize = 45;
    pub const GO_WORK_ADD: usize = 50;
    pub const COMPARE_DIRS: usize = 51;
    pub const COMPARE_WITH: usize = 52;
    pub const SWIFT_RESOLVE: usize = 53;
    pub const SWIFT_UPDATE: usize = 54;
    pub const XCODE_CLEAN: usize = 55;
    pub const XCODE_DELETE_DATA: usize = 56;
    pub const FILE_NESTING: usize = 57;
    pub const NESTING_RULES: usize = 58;
    pub const COMPARE_FILES: usize = 59;
    pub const CONVERT_PY_PACKAGE: usize = 60;
    pub const CONVERT_PY_MODULE: usize = 61;
    pub const SYNC_REQUIREMENTS: usize = 63;
    pub const INSTALL_DEPENDENCIES: usize = 80;
    pub const ADD_MAVEN: usize = 81;
    pub const UNITY_META: usize = 85;
    /// `DOTNET + i`: the `i`-th of `dotnetcmds::COMMANDS`.
    pub const DOTNET: usize = 110;
    pub const SOLUTION_PANE: usize = 104;
    pub const ADD_DOTNET_PROJECT: usize = 105;
    pub const OPEN_PROJECT_FILE: usize = 106;
    pub const UNMARK: usize = 82;
    pub const STICKY: usize = 83;
    pub const OPEN_PROJECT: usize = 84;
    /// `MARK + i`: the `i`-th entry of [`super::ROLES`].
    pub const MARK: usize = 90;
    pub const LOCAL_HISTORY: usize = 38;
    pub const PUT_LABEL: usize = 39;
    pub const NEW_PACKAGE: usize = 100;
    pub const NEW_PY_PACKAGE: usize = 101;
    pub const NEW_CRATE: usize = 102;
    pub const GO_PLAYGROUND: usize = 103;
    pub const NEW_BUNDLE: usize = 107;
    /// `NEW_TEMPLATE + template * KINDS + kind`: an entry of `newfile::TEMPLATES`.
    pub const NEW_TEMPLATE: usize = 1000;
    pub const KINDS: usize = 16;
    /// `EXTERNAL_TOOL + i`: the `i`-th tool of `exttools::grouped`.
    pub const EXTERNAL_TOOL: usize = 100_000;
}

/// The roles of Mark Directory as, with the label that takes each away.
const ROLES: [(RootKind, &str, &str); 5] = [
    (RootKind::Source, "Sources Root", "Unmark as Sources Root"),
    (RootKind::Test, "Test Sources Root", "Unmark as Test Sources Root"),
    (RootKind::Resources, "Resources Root", "Unmark as Resources Root"),
    (RootKind::TestResources, "Test Resources Root", "Unmark as Test Resources Root"),
    (RootKind::Excluded, "Excluded", "Cancel Exclusion"),
];

/// The toggles of the options menu, kept in the UI state file under `tree`.
#[derive(Serialize, Deserialize)]
#[serde(default)]
struct Options {
    always_select: bool,
    /// The former duplicate of `single_click_open`: read from older files, no longer written.
    #[serde(skip_serializing)]
    autoscroll_to_source: bool,
    sort: Sort,
    folders_first: bool,
    show_hidden: bool,
    show_excluded: bool,
    single_click_open: bool,
    preview_tab: bool,
    show_root_paths: bool,
    file_details: bool,
    compact: bool,
    flatten_packages: bool,
    nesting: bool,
    nesting_rules: nesting::Rules,
    /// The plugin and the id of the pane shown instead of the built-in one.
    pane: Option<(String, String)>,
    unity_meta_warnings: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            always_select: false,
            autoscroll_to_source: false,
            sort: Sort::Name,
            folders_first: true,
            show_hidden: false,
            show_excluded: true,
            single_click_open: false,
            preview_tab: false,
            show_root_paths: true,
            file_details: false,
            compact: true,
            flatten_packages: false,
            nesting: false,
            nesting_rules: vec![(".js".into(), ".js.map".into()), (".css".into(), ".css.map".into())],
            pane: None,
            unity_meta_warnings: true,
        }
    }
}

/// A path with the home folder as `~`.
fn tilde(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// `2026/11/11 22:43, 1.5 KB` in the local zone: what File Details shows beside a file (no modification time: the size only).
pub fn file_details(size: u64, mtime_ms: f64) -> String {
    file_details_in(size, mtime_ms, &jiff::tz::TimeZone::system())
}

fn file_details_in(size: u64, mtime_ms: f64, zone: &jiff::tz::TimeZone) -> String {
    let mut value = size as f64;
    let mut unit = 0;
    while unit < 4 && (value * 10.).round() / 10. >= 1024. {
        value /= 1024.;
        unit += 1;
    }
    let size = if unit == 0 {
        format!("{size} B")
    } else {
        format!("{} {}", (value * 10.).round() / 10., ["B", "KB", "MB", "GB", "TB"][unit])
    };
    if mtime_ms <= 0. {
        return size;
    }
    let Ok(stamp) = jiff::Timestamp::from_millisecond(mtime_ms as i64) else { return size };
    format!("{}, {size}", stamp.to_zoned(zone.clone()).strftime("%Y/%m/%d %H:%M"))
}

pub(crate) fn open_with_system(path: &Path, cx: &App) -> std::io::Result<()> {
    if cfg!(windows) {
        // No program to start there: the shell itself knows the file's application.
        cx.open_with_system(path);
        return Ok(());
    }
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    std::process::Command::new(opener).arg(path).spawn().map(drop)
}

enum Pop {
    Item(Point<Pixels>),
    New(Point<Pixels>),
    Options(Point<Pixels>),
}

/// What a drag in the tree carries: the rows being moved.
pub(crate) struct TreeDrag {
    pub paths: Vec<PathBuf>,
    label: String,
}

impl Render for TreeDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag_label(&self.label, cx)
    }
}

/// The label under the pointer while files are dragged.
pub(crate) fn drag_label(label: &str, cx: &App) -> Div {
    let p = *theme::palette(cx);
    div()
        .px_2()
        .h(metrics::row())
        .flex()
        .items_center()
        .rounded(metrics::control_radius())
        .bg(p.popup)
        .border_1()
        .border_color(p.border_popup)
        .text_color(p.fg)
        .child(label.to_owned())
}

struct Inline {
    dir: PathBuf,
    folder: bool,
    package: Option<PackageKind>,
    template: Option<(usize, usize)>,
    input: Entity<InputState>,
    _subscription: Subscription,
}

pub enum TreeEvent {
    Open(PathBuf),
    /// Add New Project on a solution or a solution folder.
    AddDotnetProject(solution::Place),
    /// Autoscroll to Source: the selected file shows in the editor, the focus stays in the tree.
    Peek(PathBuf),
    /// A single click opened the file: it shows in the preview tab.
    Preview(PathBuf),
    /// Reformat Code, Optimize Imports or Rearrange Code on a file: it opens, then the editor command runs on it.
    InFile(PathBuf, FileCommand),
    /// Where other files use a file: shown in the Find window.
    Usages(String, Vec<(PathBuf, ide_core::Range)>),
    Git(GitCommand, Vec<PathBuf>),
    /// The user created these files or folders (New, paste): Git may add them.
    Created(Vec<PathBuf>),
    /// The user deleted these files or folders: Git may stage the deletion.
    Deleted(Vec<PathBuf>),
    /// Compare Directories: the left folder and the right one.
    CompareDirectories(PathBuf, PathBuf),
    CompareFiles(Vec<PathBuf>),
    Terminal(PathBuf),
    /// Open In › KaryoForge: the folder opens as a project of its own.
    OpenProject(PathBuf),
    Run(Box<ide_run::RunConfig>),
    Debug(Box<ide_run::RunConfig>),
    /// An external tool of the settings, by name, on this file or folder.
    ExternalTool(String, PathBuf),
    /// A `go mod` / `go work` command on this `go.mod` or `go.work`.
    GoModule(crate::golang::ModOp, PathBuf),
    /// Resolve or Update Swift Packages on this `Package.swift`.
    SwiftPackage(crate::swift::PackageOperation, PathBuf),
    /// A .NET command on this solution, project or T4 template.
    Dotnet(crate::dotnetcmds::Command, PathBuf),
    /// Sync Requirements from Imports on this requirements file.
    SyncRequirements(PathBuf),
    /// Install the dependencies of this package manifest.
    InstallDependencies(PathBuf),
    XcodeContainer {
        path: PathBuf,
        delete_derived_data: bool,
    },
    /// New › Rust File › Module where several files can declare it: the user picks one.
    ChooseRustParent {
        module: crate::rustmodule::Module,
        body: String,
        parents: Vec<PathBuf>,
        dir: PathBuf,
    },
    /// New › Resource Bundle in this folder.
    NewResourceBundle(PathBuf),
    /// New › Cargo Crate: in the workspace at `workspace`, from the clicked `folder`.
    NewCrate {
        workspace: PathBuf,
        folder: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileCommand {
    Reformat,
    OptimizeImports,
    Rearrange,
}

/// Files whose language has a Rearrange Code arrangement.
pub(crate) fn rearrangeable(path: &Path) -> bool {
    let ext = path.extension().and_then(|e| e.to_str());
    matches!(ext, Some("py" | "pyi" | "pyw" | "ts" | "mts" | "cts" | "tsx" | "js" | "mjs" | "cjs" | "jsx"))
}

fn sticky_setting(cx: &App) -> Option<usize> {
    let appearance = Backend::appearance(cx)?;
    appearance.tree_sticky_scroll.then(|| usize::from(appearance.tree_sticky_scroll_max_rows.clamp(1, 20)))
}

/// Whether the folder `name` is a native project of the Flutter, React Native or Capacitor app whose root holds the
/// files `siblings`.
fn is_native_folder(name: &str, siblings: &[&str]) -> bool {
    let has = |file: &str| siblings.contains(&file);
    let config = |stem: &str, exts: &[&str]| {
        siblings.iter().any(|s| s.strip_prefix(stem).is_some_and(|ext| exts.contains(&ext)))
    };
    let mobile = matches!(name, "android" | "ios");
    // `.metadata` tells a Flutter app from a plain Dart package.
    ((mobile || matches!(name, "macos" | "linux" | "windows" | "web")) && has("pubspec.yaml") && has(".metadata"))
        || (mobile
            && has("package.json")
            && (config("metro.config.", &["js", "cjs", "mjs"])
                || config("capacitor.config.", &["ts", "json", "js", "cjs", "mjs"])))
}

/// The folders pinned over the top of the list, as row index and top edge: those holding the row under each slot.
/// `rows` are depth and whether the row is a folder. The last one is pushed up while its contents scroll out.
fn sticky_rows(rows: &[(usize, bool)], scroll: f32, height: f32, max: usize) -> Vec<(usize, f32)> {
    let mut pinned: Vec<(usize, f32)> = Vec::new();
    while pinned.len() < max {
        let slot = pinned.len();
        let top = scroll + slot as f32 * height;
        let probe = (top / height).max(0.) as usize;
        let Some(&(mut depth, dir)) = rows.get(probe) else { break };
        let mut chain = Vec::new();
        // The row itself, partly under the slot already.
        if dir && probe as f32 * height < top && rows.get(probe + 1).is_some_and(|next| next.0 > depth) {
            chain.push(probe);
        }
        for i in (0..probe).rev() {
            if depth == 0 {
                break;
            }
            if rows[i].0 < depth {
                depth = rows[i].0;
                if rows[i].1 {
                    chain.push(i);
                }
            }
        }
        chain.reverse();
        let Some(&row) = chain.get(slot) else { break };
        if slot > 0 && chain[slot - 1] != pinned[slot - 1].0 {
            break;
        }
        let end = (row + 1..rows.len()).find(|&i| rows[i].0 <= rows[row].0).unwrap_or(rows.len());
        let rest = slot as f32 * height;
        let y = rest.min((end as f32 - 1.) * height - scroll);
        pinned.push((row, y));
        if y < rest {
            break;
        }
    }
    pinned
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitCommand {
    Add,
    Unstage,
    Rollback,
    History,
    /// Compare with Branch or Revision.
    Compare,
    /// An entry of the Subversion submenu, by its `cmd` id.
    Svn(usize),
    LocalHistory,
    PutLabel,
}

impl EventEmitter<TreeEvent> for Tree {}

struct Row {
    path: PathBuf,
    name: String,
    depth: usize,
    dir: bool,
    dimmed: bool,
    kind: icons::FolderKind,
    /// The row of the name editor of a new file or folder.
    new: bool,
    /// Grey text after the name: where a module root lies.
    detail: Option<String>,
}

/// A folder outside the project shown as a top-level row: a module root or the scratches.
struct Extra {
    path: PathBuf,
    label: String,
    /// Shows its path beside the name (Show Root Paths).
    module: bool,
}

/// The path of the virtual row of an SDK under External Libraries.
fn sdk_node(group: &LibraryGroup) -> PathBuf {
    libraries_node().join(format!("{}:{}", group.kind, group.name))
}

/// The path of the virtual External Libraries row.
fn libraries_node() -> &'static Path {
    Path::new("External Libraries")
}

fn tip(marks: &[(String, ide_plugin::FileDecoration)]) -> Option<String> {
    let lines: Vec<&str> = marks.iter().filter_map(|(_, m)| m.tooltip.as_deref()).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

pub(crate) fn status_colour(kind: ChangeKind, p: &theme::Palette) -> Hsla {
    match kind {
        ChangeKind::Added => p.vcs_added,
        ChangeKind::Modified | ChangeKind::Renamed => p.vcs_modified,
        ChangeKind::Deleted => p.vcs_deleted,
        ChangeKind::Untracked => p.vcs_untracked,
        ChangeKind::Ignored => p.vcs_ignored,
        ChangeKind::Conflicted => p.vcs_conflict,
    }
}

/// The build tool of the module at `dir`, from the build file a root was detected from.
fn build_tool(dir: &str, roots: &[SourceFolder]) -> Option<&'static str> {
    let prefix = if dir.is_empty() { String::new() } else { format!("{dir}/") };
    roots.iter().find_map(|r| {
        let name = r.detected_from.as_deref()?.strip_prefix(&prefix)?;
        if name == "pom.xml" {
            Some("maven")
        } else if name.starts_with("build.gradle") || name.starts_with("settings.gradle") {
            Some("gradle")
        } else {
            None
        }
    })
}

/// Generated sources inside a module's output folder (`target` for Maven, `build` for Gradle; web `outputFolderKind`).
fn generated_kind(rel: &str, roots: &[SourceFolder]) -> Option<icons::FolderKind> {
    let parts: Vec<&str> = rel.split('/').collect();
    for (i, out) in parts.iter().enumerate().take(parts.len().saturating_sub(1)) {
        let want = match *out {
            "target" => "maven",
            "build" => "gradle",
            _ => continue,
        };
        if build_tool(&parts[..i].join("/"), roots) != Some(want) {
            continue;
        }
        let path = parts[i + 1..].join("/");
        let under = |d: &str| path == d || path.starts_with(&format!("{d}/"));
        if under("generated-test-sources")
            || (under("generated") && path.split(|c: char| !(c.is_alphanumeric() || c == '_')).any(|w| w == "test"))
        {
            return Some(icons::FolderKind::GeneratedTest);
        }
        if under("generated-sources") || under("generated") {
            return Some(icons::FolderKind::Generated);
        }
    }
    None
}

/// The icon kind of a project folder from the effective roots: a marked root, a folder inside an
/// excluded one, a folder holding a build file (module, Maven root), else plain.
pub fn folder_kind(rel: &str, roots: &[SourceFolder], excluded: bool) -> icons::FolderKind {
    let inside =
        |root: &str| root.is_empty() || rel == root || rel.strip_prefix(root).is_some_and(|r| r.starts_with('/'));
    if let Some(exact) = roots.iter().find(|r| r.path == rel && !r.path.is_empty()) {
        return match exact.kind {
            // KSP / kapt output marked as a root.
            RootKind::Source | RootKind::Test if let Some(kind) = generated_kind(rel, roots) => kind,
            RootKind::Source => icons::FolderKind::Source,
            RootKind::Test => icons::FolderKind::Test,
            RootKind::Resources => icons::FolderKind::Resources,
            RootKind::TestResources => icons::FolderKind::TestResources,
            RootKind::Excluded => icons::FolderKind::Excluded,
        };
    }
    if excluded || roots.iter().any(|r| r.kind == RootKind::Excluded && !r.path.is_empty() && inside(&r.path)) {
        return icons::FolderKind::Excluded;
    }
    if let Some(kind) = generated_kind(rel, roots) {
        return kind;
    }
    if !rel.is_empty() && build_tool(rel, roots).is_some() {
        icons::FolderKind::Module
    } else {
        icons::FolderKind::Plain
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PackageKind {
    Jvm,
    Python,
}

fn within(rel: &str, dir: &str) -> bool {
    dir.is_empty() || rel == dir || rel.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

/// `Jvm` inside a Java or Kotlin source or test root, `Python` inside a Python module: which package kind New offers
/// for the folder `rel` (project-tree/packages.ts `packageKindAt`).
pub fn package_kind(rel: &str, roots: &[SourceFolder]) -> Option<PackageKind> {
    let root = roots.iter().filter(|r| within(rel, &r.path)).max_by_key(|r| r.path.len());
    if root.is_some_and(|r| r.kind == RootKind::Excluded) {
        return None;
    }
    let name = |b: &str| b.rsplit('/').next().unwrap_or(b).to_owned();
    if let Some(r) = root.filter(|r| matches!(r.kind, RootKind::Source | RootKind::Test)) {
        let build = r.detected_from.as_deref().map(name).unwrap_or_default();
        let jvm_build =
            matches!(build.as_str(), "Gradle" | "pom.xml" | "build.gradle" | "build.gradle.kts" | ".classpath");
        let jvm_dir = matches!(r.path.rsplit('/').next(), Some("java" | "kotlin" | "scala" | "groovy"));
        if jvm_build || jvm_dir {
            return Some(PackageKind::Jvm);
        }
    }
    const PY_BUILD: [&str; 5] = ["pyproject.toml", "setup.py", "setup.cfg", "Pipfile", "requirements.txt"];
    let (mut python, mut other) = (None::<usize>, None::<usize>);
    for r in roots {
        let Some(from) = r.detected_from.as_deref() else { continue };
        if PY_BUILD.contains(&name(from).as_str()) {
            let dir = from.rsplit_once('/').map_or("", |(d, _)| d);
            if within(rel, dir) {
                python = python.max(Some(dir.len()));
            }
        } else if within(rel, &r.path) {
            other = other.max(Some(r.path.len()));
        }
    }
    python.filter(|p| other.is_none_or(|o| *p >= o)).map(|_| PackageKind::Python)
}

const JAVA_KEYWORDS: &str = "abstract assert boolean break byte case catch char class const continue default do double else enum extends false final finally float for goto if implements import instanceof int interface long native new null package private protected public return short static strictfp super switch synchronized this throw throws transient true try void volatile while";
const PY_KEYWORDS: &str = "False None True and as assert async await break class continue def del elif else except finally for from global if import in is lambda nonlocal not or pass raise return try while with yield";

/// The folders of a dotted package name (`com.acme.util` is `com/acme/util`), or the error shown.
pub fn package_segments(raw: &str, kind: PackageKind) -> Result<Vec<String>, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Name cannot be empty".into());
    }
    let keywords = if kind == PackageKind::Jvm { JAVA_KEYWORDS } else { PY_KEYWORDS };
    let ident = |s: &str| {
        let mut c = s.chars();
        let ok = |ch: char, first: bool| {
            ch == '_'
                || ch.is_ascii_alphabetic()
                || (!first && ch.is_ascii_digit())
                || (kind == PackageKind::Jvm && ch == '$')
        };
        c.next().is_some_and(|ch| ok(ch, true)) && c.all(|ch| ok(ch, false)) && !keywords.split(' ').any(|k| k == s)
    };
    let segments: Vec<String> = name.split('.').map(str::to_owned).collect();
    if segments.iter().all(|s| ident(s)) { Ok(segments) } else { Err(format!("Not a valid package name: '{name}'")) }
}

const JVM_SOURCES: [&str; 4] = ["java", "kotlin", "scala", "groovy"];

/// A chain of folders ends at `src/main/kotlin`-style source roots: the packages below compact on their own.
fn ends_chain(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    matches!(parts.as_slice(), [.., "main" | "test", s] if JVM_SOURCES.contains(s))
}

/// The name of a compacted chain: packages below a JVM source folder join with `.`, other folders with `/`.
pub fn chain_label(names: &[String], rel_parent: &str) -> String {
    let jvm = rel_parent.split('/').any(|s| JVM_SOURCES.contains(&s));
    names.join(if jvm { "." } else { "/" })
}

/// A template's entry; a kind the project's Default test runner rules out is left out (`kind_offered`).
fn template_row(t: usize, test_runner: &str) -> MenuRow {
    use cmd::*;
    let template = &crate::newfile::TEMPLATES[t];
    let id = |kind: usize| NEW_TEMPLATE + t * KINDS + kind;
    match template.kinds {
        [_] => MenuRow::item(id(0), template.name),
        kinds => MenuRow::Sub {
            label: template.name.into(),
            rows: kinds
                .iter()
                .enumerate()
                .filter(|(_, k)| crate::newfile::kind_offered(template, k, test_runner))
                .map(|(i, k)| MenuRow::item(id(i), k.label))
                .collect(),
        },
    }
}

/// The New entries of a folder: a package replaces Directory in a JVM source root, a Python package comes after it.
fn new_rows(kind: Option<PackageKind>, templates: &[usize], test_runner: &str) -> Vec<MenuRow> {
    use cmd::*;
    let mut rows = vec![MenuRow::item(NEW_FILE, "File")];
    rows.push(if kind == Some(PackageKind::Jvm) {
        MenuRow::item(NEW_PACKAGE, "Package")
    } else {
        MenuRow::item(NEW_DIR, "Directory")
    });
    if kind == Some(PackageKind::Python) {
        rows.push(MenuRow::item(NEW_PY_PACKAGE, "Python Package"));
    }
    if !templates.is_empty() {
        rows.push(MenuRow::Sep);
    }
    rows.extend(templates.iter().map(|&t| template_row(t, test_runner)));
    if templates.iter().any(|&t| crate::newfile::TEMPLATES[t].needs == crate::newfile::Needs::Jvm) {
        rows.push(MenuRow::item(NEW_BUNDLE, "Resource Bundle"));
    }
    rows.push(MenuRow::Sep);
    rows.push(MenuRow::Sub {
        label: "From Template\u{2026}".into(),
        rows: (0..crate::newfile::TEMPLATES.len()).map(|t| template_row(t, test_runner)).collect(),
    });
    rows
}

/// The status a folder shows: that of the most important change below it.
fn folder_status(status: &HashMap<PathBuf, ChangeKind>) -> HashMap<PathBuf, ChangeKind> {
    let rank = |k: ChangeKind| match k {
        ChangeKind::Conflicted => 3,
        ChangeKind::Modified | ChangeKind::Renamed | ChangeKind::Deleted => 2,
        ChangeKind::Added => 1,
        _ => 0,
    };
    let mut dirs: HashMap<PathBuf, ChangeKind> = HashMap::new();
    for (path, kind) in status {
        for dir in path.ancestors().skip(1) {
            let slot = dirs.entry(dir.to_path_buf()).or_insert(*kind);
            if rank(*kind) > rank(*slot) {
                *slot = *kind;
            }
        }
    }
    dirs
}

pub struct Tree {
    root: Option<PathBuf>,
    children: HashMap<PathBuf, Vec<FileEntry>>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    /// The rest of a multiple selection; `selected` is its lead.
    multi: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    query: String,
    inline: Option<Inline>,
    menu: Option<Pop>,
    /// The Cargo workspace of the folder the open menu acts on.
    crate_workspace: Option<PathBuf>,
    /// What the file under the open context menu can run: its `main` or its tests.
    runnable: Option<crate::targets::Target>,
    /// The CMake target that runs `runnable` of a C / C++ file.
    native: Option<ide_run::RunConfig>,
    runs: Option<gpui::WeakEntity<crate::run::Run>>,
    autoscroll: bool,
    show_root_paths: bool,
    file_details: bool,
    compact: bool,
    flatten: bool,
    nesting: bool,
    nested_parents: HashSet<PathBuf>,
    folded_files: HashSet<PathBuf>,
    nesting_rules: nesting::Rules,
    panes: panes::Panes,
    solution: solution::Pane,
    /// Set while a Unity project is open.
    unity: Option<crate::unitytree::Marks>,
    unity_meta_warnings: bool,
    sort: Sort,
    folders_first: bool,
    show_hidden: bool,
    show_excluded: bool,
    single_click_open: bool,
    preview_tab: bool,
    followed: Option<PathBuf>,
    reveal: Option<PathBuf>,
    clip: Option<(Vec<PathBuf>, bool)>,
    rows: Vec<Row>,
    ignored: IgnoredNames,
    status: HashMap<PathBuf, ChangeKind>,
    /// The branch shown beside each repository root.
    pub root_branches: HashMap<PathBuf, crate::git::RootBranch>,
    dirs: HashMap<PathBuf, ChangeKind>,
    /// The Subversion working copies of the project; the Subversion menu shows in them.
    svn_roots: Vec<PathBuf>,
    roots: Vec<SourceFolder>,
    extras: Vec<Extra>,
    /// The library roots of the External Libraries node, read when the project opens.
    /// The library roots with whether each is a folder (a jar is not).
    libs: Option<Vec<(PathBuf, bool)>>,
    /// The same libraries with links resolved, which nothing is written to (`LibraryRoots`).
    library_roots: LibraryRoots,
    /// Library rows not named after their folder: a Swift dependency and its version.
    lib_names: HashMap<PathBuf, String>,
    /// The project's SDKs under External Libraries, read when the node first opens.
    sdks: Option<Vec<LibraryGroup>>,
    sdks_request: usize,
    swift_packages: Vec<PathBuf>,
    libs_request: usize,
    /// Stops the last [`Self::load_classpaths`].
    classpaths_cancel: ide_core::CancellationToken,
    /// Counts the files looked for with [`Self::select_opened`], so a late answer for an earlier one is dropped.
    locate_request: usize,
    /// The file to select once the SDKs are read.
    locate_later: Option<PathBuf>,
    sdks_loading: bool,
    caches: crate::modules::Caches,
    focus: FocusHandle,
    overlay: Entity<Overlay>,
    bookmarks: Option<Entity<crate::bookmarks::Bookmarks>>,
    maven: Option<Entity<crate::maven::MavenPanel>>,
    editors: Entity<EditorArea>,
    backend: Backend,
    scroll: UniformListScrollHandle,
    /// The most folders kept pinned over the list while it scrolls; `None` with Sticky Folders off.
    sticky: Option<usize>,
    /// The last rename (`refactor_move_files`), which Undo takes back with the references it updated.
    renamed: Option<Renamed>,
    _plugin_marks: Subscription,
    _subscription: Subscription,
    _area: Subscription,
}

struct Renamed {
    id: u32,
    from: PathBuf,
    to: PathBuf,
    /// The folder whose listing the move (and its undo) changes, and the item Undo selects.
    reload: PathBuf,
    restored: PathBuf,
}

impl Tree {
    /// The run list the context menu's Run of a C / C++ file looks its CMake target up in.
    pub fn set_runs(&mut self, run: &Entity<crate::run::Run>) {
        self.runs = Some(run.downgrade());
    }

    pub fn new(
        overlay: Entity<Overlay>,
        editors: Entity<EditorArea>,
        backend: Backend,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscription = cx.subscribe_in(&backend.events.clone(), window, |this, _, event, window, cx| {
            if matches!(event, BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. })) {
                this.load_roots(cx);
                this.load_extras(cx);
                // Which entries are excluded comes with the listings.
                let shown: Vec<PathBuf> = this
                    .children
                    .keys()
                    .filter(|d| this.root.as_ref().is_some_and(|r| d.starts_with(r)))
                    .cloned()
                    .collect();
                this.load_all(shown, cx);
            }
            // Another interpreter or JDK, or the tools may run now.
            if matches!(
                event,
                BackendEvent::Ide(
                    IdeEvent::SettingsChanged { .. } | IdeEvent::ProjectTrustChanged { trusted: true, .. }
                )
            ) && (this.sdks.is_some() || this.expanded.contains(libraries_node()))
            {
                this.load_sdks(window, cx);
            }
            // The Java server resolved the build: versions a BOM sets are known now.
            if matches!(event, BackendEvent::Ide(IdeEvent::LspRefresh { kind: LspRefreshKind::JavaClasspath, .. })) {
                this.load_classpaths(cx);
            }
            // The build model, which names the jars, is read in a trusted project only.
            if matches!(event, BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. })) {
                this.load_libs(cx);
            }
            if matches!(event, BackendEvent::Ide(IdeEvent::SettingsChanged { .. })) {
                this.sticky = sticky_setting(cx);
                cx.notify();
            }
            if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) = event {
                // `go work use` and `go mod tidy`: the module folders and libraries are read again.
                let go = created
                    .iter()
                    .chain(modified)
                    .chain(removed)
                    .any(|p| p.file_name().is_some_and(|n| n == "go.work" || n == "go.mod" || n == "go.sum"));
                // An install changes the lockfile: the libraries, and which files are read-only, are read again.
                let installed = created.iter().chain(modified).chain(removed).any(|p| {
                    p.file_name().is_some_and(|n| {
                        ["package.json", "package-lock.json", "pnpm-lock.yaml", "yarn.lock", "Cargo.lock"]
                            .iter()
                            .any(|m| n == *m)
                    })
                });
                if go {
                    this.load_extras(cx);
                }
                if created.iter().chain(modified).chain(removed).any(|p| solution::matters(p)) {
                    this.load_solutions(cx);
                }
                if go || installed {
                    this.load_libs(cx);
                }
                let changed: HashSet<PathBuf> = created
                    .iter()
                    .chain(modified)
                    .chain(removed)
                    .filter_map(|p| p.parent().map(Path::to_path_buf))
                    .collect();
                let stale: Vec<PathBuf> = this.children.keys().filter(|dir| changed.contains(*dir)).cloned().collect();
                for dir in stale {
                    this.load(dir, window, cx);
                }
            }
        });
        let area = cx.subscribe_in(&editors, window, |this, _, event: &AreaEvent, window, cx| {
            if let AreaEvent::UndoFileMove(id) = event {
                this.undo_rename(Some(*id), window, cx);
            }
        });
        let o: Options = crate::session::ui_load(&backend.dirs.data, "tree").unwrap_or_default();
        Self {
            root: None,
            children: HashMap::new(),
            expanded: HashSet::new(),
            selected: None,
            multi: HashSet::new(),
            anchor: None,
            query: String::new(),
            inline: None,
            menu: None,
            crate_workspace: None,
            runnable: None,
            native: None,
            runs: None,
            autoscroll: o.always_select,
            show_root_paths: o.show_root_paths,
            file_details: o.file_details,
            compact: o.compact,
            flatten: o.flatten_packages,
            nesting: o.nesting,
            nesting_rules: o.nesting_rules,
            panes: panes::Panes::new(o.pane),
            solution: solution::Pane::default(),
            unity: None,
            unity_meta_warnings: o.unity_meta_warnings,
            nested_parents: HashSet::new(),
            folded_files: HashSet::new(),
            sort: o.sort,
            folders_first: o.folders_first,
            show_hidden: o.show_hidden,
            show_excluded: o.show_excluded,
            single_click_open: o.single_click_open || o.autoscroll_to_source,
            preview_tab: o.preview_tab,
            followed: None,
            reveal: None,
            clip: None,
            rows: Vec::new(),
            ignored: IgnoredNames::new(&DEFAULT_IGNORED_NAMES.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>()),
            status: HashMap::new(),
            root_branches: HashMap::new(),
            dirs: HashMap::new(),
            svn_roots: Vec::new(),
            roots: Vec::new(),
            extras: Vec::new(),
            libs: None,
            library_roots: LibraryRoots::default(),
            lib_names: HashMap::new(),
            sdks: None,
            sdks_request: 0,
            swift_packages: Vec::new(),
            libs_request: 0,
            classpaths_cancel: Default::default(),
            locate_request: 0,
            locate_later: None,
            sdks_loading: false,
            caches: crate::modules::Caches::from_env(),
            focus: cx.focus_handle(),
            overlay,
            bookmarks: None,
            maven: None,
            editors,
            backend,
            scroll: UniformListScrollHandle::new(),
            sticky: sticky_setting(cx),
            renamed: None,
            _subscription: subscription,
            _plugin_marks: crate::plugins::decorations::observe(cx, |_, cx| cx.notify()),
            _area: area,
        }
    }

    pub fn set_root(&mut self, root: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.children.clear();
        self.folded_files.clear();
        self.expanded.clear();
        self.panes.forget();
        self.forget_solutions();
        self.selected = None;
        self.multi.clear();
        self.inline = None;
        self.root = root.clone();
        self.roots.clear();
        self.extras.clear();
        self.libs = None;
        self.library_roots = LibraryRoots::default();
        self.lib_names.clear();
        self.sdks = None;
        self.sdks_loading = false;
        self.sdks_request += 1;
        self.swift_packages.clear();
        self.classpaths_cancel.cancel();
        self.caches.classpaths.clear();
        self.locate_request += 1;
        self.libs_request += 1;
        if let Some(root) = root {
            self.expanded.insert(root.clone());
            self.load(root, window, cx);
            self.load_roots(cx);
            self.load_extras(cx);
            self.load_solutions(cx);
            // Their files open read-only however they are reached, so they are known before the node opens.
            self.load_libs(cx);
        }
        self.rebuild();
        cx.notify();
    }

    /// The selected folder when the tree has the keyboard and the folder is excluded: a search of the whole
    /// project would leave it out.
    pub fn excluded_folder(&self, window: &Window, cx: &App) -> Option<PathBuf> {
        let [path] = self.selection().try_into().ok()?;
        if !self.focus.contains_focused(window, cx) || !self.rows.iter().any(|r| r.path == path && r.dir) {
            return None;
        }
        let rel = path.strip_prefix(self.root.as_ref()?).ok().map(|_| self.relative(&path))?;
        let holders = self.roots.iter().filter(|r| within(&rel, &r.path));
        holders.max_by_key(|r| r.path.len()).is_some_and(|r| r.kind == RootKind::Excluded).then_some(path)
    }

    /// The archives under External Libraries, as the folders their entries are listed in.
    pub fn library_archives(&self) -> Vec<PathBuf> {
        let archives = self.libs.iter().flatten().filter(|(_, dir)| !dir).map(|(path, _)| path);
        let archives = archives.filter(|p| ide_vfs::is_archive_file(p)).map(|p| ide_vfs::archive_root(p));
        // Several roots of an SDK are packages of one archive.
        let sdks = self.sdks.iter().flatten().flat_map(|g| &g.roots);
        let sdks = sdks.filter_map(|r| ide_vfs::split_archive_path(&r.path)).map(|(a, _)| ide_vfs::archive_root(&a));
        archives.chain(sdks.collect::<std::collections::BTreeSet<_>>()).collect()
    }

    /// The name and the path (home as `~`) the root row shows.
    pub fn root_label(&self) -> Option<(String, String)> {
        let root = self.root.as_deref()?;
        let name = root.file_name().map_or_else(|| root.display().to_string(), |n| n.to_string_lossy().into_owned());
        Some((name, tilde(root)))
    }

    /// Reads the library roots from `caches` instead of the environment, when External Libraries opens.
    pub fn set_caches(&mut self, caches: crate::modules::Caches) {
        self.caches = caches;
        self.libs = None;
        self.libs_request += 1;
    }

    /// The extra top-level rows: module roots outside the project (with their path) and the scratches.
    pub fn extra_roots(&self) -> Vec<(String, Option<String>)> {
        self.rows.iter().filter(|r| r.depth == 0).map(|r| (r.name.clone(), r.detail.clone())).collect()
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref().filter(|p| !self.panes.virtuals.contains_key(*p))
    }

    pub fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.multi.clear();
        self.anchor = Some(path.clone());
        self.selected = Some(path);
        cx.notify();
    }

    /// Selects `paths` together, as Cmd-click does; the last one leads.
    pub fn select_many(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.selected = paths.last().cloned();
        self.anchor = self.selected.clone();
        self.multi = paths.into_iter().collect();
        cx.notify();
    }

    /// The selected paths in the order of the rows; a virtual folder has none.
    pub fn selection(&self) -> Vec<PathBuf> {
        let mut paths = self.selected_rows();
        paths.retain(|p| !self.panes.virtuals.contains_key(p));
        paths
    }

    fn selected_rows(&self) -> Vec<PathBuf> {
        if self.multi.is_empty() {
            return self.selected.iter().cloned().collect();
        }
        self.rows.iter().filter(|r| self.multi.contains(&r.path)).map(|r| r.path.clone()).collect()
    }

    fn is_selected(&self, path: &Path) -> bool {
        self.selected.as_deref() == Some(path) || self.multi.contains(path)
    }

    pub fn autoscroll(&self) -> bool {
        self.autoscroll
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn inline_input(&self) -> Option<Entity<InputState>> {
        self.inline.as_ref().map(|i| i.input.clone())
    }

    fn index_of(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|r| !r.new && r.path == path)
    }

    /// Selection by click: plain, Cmd/Ctrl toggles one, Shift takes the range from the anchor.
    fn click_select(&mut self, i: usize, mods: Modifiers) {
        let Some(path) = self.rows.get(i).map(|r| r.path.clone()) else { return };
        if mods.shift {
            let from = self.anchor.as_deref().and_then(|a| self.index_of(a)).unwrap_or(i);
            let (lo, hi) = (from.min(i), from.max(i));
            self.multi = self.rows[lo..=hi].iter().filter(|r| !r.new).map(|r| r.path.clone()).collect();
            self.selected = Some(path);
        } else if mods.platform || mods.control {
            let mut all = self.selected_rows();
            if let Some(at) = all.iter().position(|p| *p == path) {
                all.remove(at);
            } else {
                all.push(path.clone());
            }
            self.selected = all.contains(&path).then(|| path.clone()).or_else(|| all.last().cloned());
            self.multi = all.into_iter().collect();
            self.anchor = Some(path);
        } else {
            self.multi.clear();
            self.anchor = Some(path.clone());
            self.selected = Some(path);
        }
    }

    /// The open folders whose contents are on screen.
    pub fn open_folders(&self) -> std::collections::BTreeSet<PathBuf> {
        let open = self.rows.iter().filter(|r| r.dir && self.expanded.contains(&r.path));
        open.filter(|r| !self.panes.virtuals.contains_key(&r.path)).map(|r| r.path.clone()).collect()
    }

    pub fn is_loaded(&self, dir: &Path) -> bool {
        self.children.contains_key(dir)
    }

    pub fn visible_depth(&self, path: &Path) -> Option<usize> {
        self.rows.iter().find(|r| r.path == path).map(|r| r.depth)
    }

    pub fn visible(&self) -> Vec<String> {
        self.rows.iter().filter(|r| r.depth > 0).map(|r| r.name.clone()).collect()
    }

    fn load(&mut self, dir: PathBuf, _: &mut Window, cx: &mut Context<Self>) {
        self.load_all(vec![dir], cx);
    }

    /// Reads every folder shown again: the changes made while the connection was down were not reported.
    pub fn reload(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.load_all(self.children.keys().cloned().collect(), cx);
        self.load_extras(cx);
    }

    /// Reads the folders together and rebuilds the rows once.
    fn load_all(&mut self, dirs: Vec<PathBuf>, cx: &mut Context<Self>) {
        let tasks: Vec<_> = dirs
            .iter()
            .map(|dir| {
                let dir = dir.clone();
                self.backend.call(cx, move |host, w| async move { ops::fs::fs_read_dir(&host, &w, dir).await })
            })
            .collect();
        cx.spawn(async move |this, cx| {
            let results = futures::future::join_all(tasks).await;
            this.update(cx, |this, cx| {
                for (dir, result) in dirs.into_iter().zip(results) {
                    match result {
                        Ok(entries) => {
                            this.children.insert(dir.clone(), entries);
                            this.mark_unity(&dir, cx);
                            this.prefetch(&dir, cx);
                        }
                        Err(e) => {
                            let message = format!("Cannot read {}: {}", dir.display(), e.message);
                            this.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                            this.children.remove(&dir);
                            this.expanded.remove(&dir);
                        }
                    }
                }
                this.rebuild();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn set_root_branches(&mut self, branches: HashMap<PathBuf, crate::git::RootBranch>, cx: &mut Context<Self>) {
        self.root_branches = branches;
        cx.notify();
    }

    /// The branch after the name of a repository root, with its commits to push and pull and a mark for local changes.
    fn root_branch(&self, row: &str, path: &Path, cx: &App) -> Option<Div> {
        let b = self.root_branches.get(path)?;
        let selector = format!("tree-branch-{row}");
        let p = *theme::palette(cx);
        let count = |icon: &str, n: u32| {
            (n > 0).then(|| {
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .child(icons::icon_tinted(icon, px(12.), Some(p.accent), cx))
                    .child(n.to_string())
            })
        };
        // The path after it gives way first.
        let label = div()
            .debug_selector(move || selector)
            .flex_none()
            .max_w(relative(0.6))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .text_size(metrics::fs_small())
            .text_color(p.fg_muted)
            .child(div().min_w_0().truncate().child(b.branch.clone()))
            .children(count("vcs-outgoing", b.outgoing))
            .children(count("vcs-incoming", b.incoming))
            .children((b.changed > 0).then(|| {
                div()
                    .id(SharedString::from(format!("tree-branch-changed-{row}")))
                    .flex_none()
                    .text_color(p.vcs_modified)
                    .tooltip(theme::tooltip_raw(crate::locale::message(
                        "{n} changed files",
                        "n",
                        &b.changed.to_string(),
                    )))
                    .child("*")
            }));
        Some(label)
    }

    pub fn set_svn_roots(&mut self, roots: Vec<PathBuf>) {
        self.svn_roots = roots;
    }

    /// Whether the project that opens next is a Unity project.
    pub fn set_unity(&mut self, unity: bool) {
        self.unity = unity.then(Default::default);
    }

    fn mark_unity(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let (Some(root), Some(marks)) = (self.root.clone(), self.unity.as_mut()) else { return };
        for path in marks.folder(&root, dir, &self.children) {
            let file = path.clone();
            let task =
                self.backend.call(cx, move |host, w| async move { ops::fs::fs_read_text(&host, &w, file).await });
            let root = root.clone();
            cx.spawn(async move |this, cx| {
                let Ok(text) = task.await else { return };
                this.update(cx, |this, cx| {
                    if let Some(marks) = this.unity.as_mut().filter(|_| this.root.as_ref() == Some(&root)) {
                        marks.set_name(path, &text);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    /// What the tree shows beside `path` in a Unity project: a missing `.meta` file and its assembly's name.
    pub fn unity_marks(&self, path: &Path) -> (bool, Option<String>) {
        let Some(marks) = &self.unity else { return (false, None) };
        (self.unity_meta_warnings && marks.missing_meta(path), marks.assembly(path).map(str::to_owned))
    }

    /// Colours the names of the files git reports as changed.
    pub fn set_status(&mut self, changes: &[FileStatus], cx: &mut Context<Self>) {
        let status: HashMap<PathBuf, ChangeKind> =
            changes.iter().filter_map(|c| Some((c.path.to_path_buf(), c.unstaged.or(c.staged)?))).collect();
        if status != self.status {
            let dirs = folder_status(&status);
            self.dirs = dirs;
            self.status = status;
            cx.notify();
        }
    }

    fn load_roots(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, w| async move { ide_host::ops::project::project_roots(&host, &w) });
        cx.spawn(async move |this, cx| {
            if let Ok(found) = task.await {
                this.update(cx, |this, cx| {
                    this.roots = found.roots;
                    this.read_flat_packages(cx);
                    this.rebuild();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// The module folders outside the project and the scratches folder, listed after the project's own rows.
    fn load_extras(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let started = root.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let build = ops::build::build_model(&host, &w).await.ok();
            let attached = ops::project::project_workspace_members(&host, &w)
                .map(|members| members.into_iter().map(|m| m.root.into_path_buf()).collect())
                .unwrap_or_default();
            let modules = {
                let host = host.clone();
                tokio::task::spawn_blocking(move || crate::modules::module_dirs(&host, &root, build.as_ref(), attached))
            }
            .await
            .unwrap_or_default();
            let scratches = ops::fs::fs_scratches_dir(&host).await.ok().map(|d| d.into_path_buf());
            Ok((modules, scratches))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((modules, scratches)) = task.await {
                this.update(cx, |this, cx| {
                    if this.root.as_ref() != Some(&started) {
                        return;
                    }
                    let name = |p: &Path| {
                        p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned())
                    };
                    this.extras = modules
                        .into_iter()
                        .map(|path| Extra { label: name(&path), path, module: true })
                        .chain(scratches.map(|path| Extra {
                            path,
                            label: "Scratches and Consoles".into(),
                            module: false,
                        }))
                        .collect();
                    this.rebuild();
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn folder_kinds(&self) -> Vec<(String, icons::FolderKind)> {
        self.rows.iter().filter(|r| r.dir).map(|r| (r.name.clone(), r.kind)).collect()
    }

    pub fn dir_status(&self, dir: &Path) -> Option<ChangeKind> {
        self.dirs.get(dir).copied()
    }

    /// The one folder a compacted chain continues into: the only visible entry of `dir`, if it is a folder.
    fn chain_next(&self, dir: &FileEntry) -> Option<&FileEntry> {
        let mut shown = self.shown(&dir.path);
        let only = shown.next().filter(|_| shown.next().is_none())?;
        (only.kind == EntryKind::Dir
            && only.ignored == dir.ignored
            && only.excluded == dir.excluded
            && self.inline.as_ref().is_none_or(|i| *i.dir != *only.path))
        .then_some(only)
    }

    fn shown<'a>(&'a self, dir: &Path) -> impl Iterator<Item = &'a FileEntry> {
        self.children
            .get(dir)
            .into_iter()
            .flatten()
            .filter(|e| self.show_hidden || !self.ignored.is_ignored_name(&e.name))
            .filter(|e| self.show_excluded || !e.excluded)
    }

    /// Whether the folder was read and has nothing to show: its row has no arrow. The project's own row keeps it.
    pub fn reads_empty(&self, dir: &Path) -> bool {
        self.children.contains_key(dir)
            && self.root.as_deref() != Some(dir)
            && !self.shown(dir).any(|e| self.flat_root(dir) || !self.listed_flat(dir, e))
    }

    /// A compacted chain needs the folders it runs into: below an open folder every folder is read, then only the
    /// single folder a chain continues with.
    fn prefetch(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let packages = self.unread_packages(dir);
        if !packages.is_empty() {
            self.load_all(packages, cx);
        }
        if !self.compact {
            return;
        }
        let open = self.expanded.contains(dir);
        let next: Vec<PathBuf> = {
            let shown: Vec<&FileEntry> = self.shown(dir).collect();
            shown
                .iter()
                .filter(|e| e.kind == EntryKind::Dir && (open || shown.len() == 1))
                .filter(|e| !self.children.contains_key(&*e.path))
                .map(|e| e.path.to_path_buf())
                .collect()
        };
        if !next.is_empty() {
            self.load_all(next, cx);
        }
    }

    /// `path` below the project root, `/`-separated (the whole path outside it).
    fn relative(&self, path: &Path) -> String {
        let below = self.root.as_deref().and_then(|r| path.strip_prefix(r).ok()).unwrap_or(path);
        below.to_string_lossy().replace('\\', "/")
    }

    /// The External Libraries node and, open, its library roots.
    fn push_libraries(&self, rows: &mut Vec<Row>) {
        let node = libraries_node();
        rows.push(Row {
            path: node.to_path_buf(),
            name: crate::locale::text("External Libraries").to_string(),
            depth: 0,
            dir: true,
            dimmed: false,
            kind: icons::FolderKind::Plain,
            new: false,
            detail: None,
        });
        if self.expanded.contains(node) {
            for (lib, dir) in self.libs.iter().flatten() {
                let dir = *dir;
                rows.push(Row {
                    path: lib.clone(),
                    name: self.lib_names.get(lib).cloned().unwrap_or_else(|| {
                        lib.file_name().map_or_else(|| lib.display().to_string(), |n| n.to_string_lossy().into_owned())
                    }),
                    depth: 1,
                    dir: dir || ide_vfs::is_archive_file(lib),
                    dimmed: false,
                    kind: icons::FolderKind::Plain,
                    new: false,
                    detail: None,
                });
                if self.expanded.contains(lib) {
                    self.walk(lib, 2, rows);
                }
            }
            for group in self.sdks.iter().flatten() {
                let path = sdk_node(group);
                let note = [group.detail.clone(), group.note.as_ref().map(|n| tilde(Path::new(n)))];
                let note = note.into_iter().flatten().collect::<Vec<_>>().join("  ");
                let open = self.expanded.contains(&path);
                let row = |path: PathBuf, name: &str, depth, dir, detail| Row {
                    path,
                    name: name.to_owned(),
                    depth,
                    dir,
                    dimmed: false,
                    kind: icons::FolderKind::Plain,
                    new: false,
                    detail,
                };
                rows.push(row(path, &group.name, 1, true, (!note.is_empty()).then_some(note)));
                for root in group.roots.iter().filter(|_| open) {
                    let path = root.path.to_path_buf();
                    let below = self.expanded.contains(&path);
                    rows.push(row(path.clone(), &root.name, 2, true, None));
                    if below {
                        self.walk(&path, 3, rows);
                    }
                }
            }
        }
    }

    fn rebuild(&mut self) {
        if self.panes.is_active()
            && let Some(path) = self.reveal.clone()
        {
            self.open_groups_above(&path);
        }
        let solutions = self.is_solution_pane();
        if solutions && let Some(path) = self.reveal.clone() {
            self.open_solutions_above(&path);
        }
        let mut rows = Vec::new();
        if let Some(root) = self.root.as_ref().filter(|r| self.expanded.contains(*r)) {
            if solutions {
                self.walk_solutions(&mut rows);
            } else {
                self.walk(root, 1, &mut rows);
            }
        }
        let mut libraries_done = false;
        for extra in &self.extras {
            if !extra.module && !libraries_done {
                self.push_libraries(&mut rows);
                libraries_done = true;
            }
            rows.push(Row {
                path: extra.path.clone(),
                name: if extra.module { extra.label.clone() } else { crate::locale::text(&extra.label).to_string() },
                depth: 0,
                dir: true,
                dimmed: false,
                kind: icons::FolderKind::Plain,
                new: false,
                detail: extra.module.then(|| tilde(&extra.path)),
            });
            if self.expanded.contains(&extra.path) {
                self.walk(&extra.path, 1, &mut rows);
            }
        }
        if !libraries_done {
            self.push_libraries(&mut rows);
        }
        self.nested_parents.clear();
        if self.nesting && !self.panes.is_active() {
            // Hide folded rows only after walking the actual directory. Reveal can reopen
            // every visual parent even when the directory finished loading asynchronously.
            self.nested_parents.extend(rows.windows(2).filter_map(|pair| {
                let parent = &pair[0];
                (!parent.dir && !parent.new && parent.depth < pair[1].depth).then(|| parent.path.clone())
            }));
            if let Some(index) = self.reveal.as_ref().and_then(|path| rows.iter().position(|r| &r.path == path)) {
                let mut depth = rows[index].depth;
                for parent in rows[..index].iter().rev() {
                    if parent.depth < depth {
                        self.folded_files.remove(&parent.path);
                        depth = parent.depth;
                    }
                    if depth <= 1 {
                        break;
                    }
                }
            }
            let mut folded_at = None;
            rows.retain(|row| {
                if folded_at.is_some_and(|depth| row.depth > depth) {
                    return false;
                }
                folded_at = (self.nested_parents.contains(&row.path) && self.folded_files.contains(&row.path))
                    .then_some(row.depth);
                true
            });
        }
        self.rows = rows;
        self.note_virtuals();
        self.find_ungrouped();
        if let Some(path) = self.reveal.clone()
            && let Some(i) = self.index_of(&path)
        {
            self.reveal = None;
            self.multi.clear();
            self.anchor = Some(path.clone());
            self.selected = Some(path);
            self.scroll.scroll_to_item(i, ScrollStrategy::Center);
        }
    }

    fn walk(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) {
        if let Some(inline) = self.inline.as_ref().filter(|i| i.dir == dir) {
            rows.push(Row {
                path: dir.join(""),
                name: String::new(),
                depth,
                dir: inline.folder,
                dimmed: false,
                kind: icons::FolderKind::Plain,
                new: true,
                detail: None,
            });
        }
        if !self.walk_grouped(dir, depth, rows) {
            self.entry_rows(dir, depth).into_iter().for_each(|row| self.push_entry(row, rows));
        }
    }

    /// A row for each entry of `dir` that is shown, in order, without what is below them.
    fn entry_rows(&self, dir: &Path, depth: usize) -> Vec<Row> {
        let mut rows = Vec::new();
        // The packages of a flattened source root have a qualified name.
        let mut entries: Vec<(&FileEntry, Option<String>)> =
            self.shown(dir).filter(|e| !self.listed_flat(dir, e)).map(|e| (e, None)).collect();
        entries.extend(self.flat_packages(dir).into_iter().map(|(name, e)| (e, Some(name))));
        let is_dir = |e: &FileEntry| e.kind == EntryKind::Dir || e.target_kind == Some(EntryKind::Dir);
        let extension = |e: &FileEntry| e.name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default();
        entries.sort_by(|(a, a_name), (b, b_name)| {
            let by_name =
                || ide_vfs::natural_cmp(a_name.as_ref().unwrap_or(&a.name), b_name.as_ref().unwrap_or(&b.name));
            let first = if self.folders_first { is_dir(b).cmp(&is_dir(a)) } else { std::cmp::Ordering::Equal };
            first.then_with(|| match self.sort {
                Sort::Name => by_name(),
                Sort::Type => extension(a).cmp(&extension(b)).then_with(by_name),
                Sort::Modified => b.mtime_ms.total_cmp(&a.mtime_ms),
            })
        });
        let order = if self.nesting && !self.panes.is_active() {
            let names = entries.iter().map(|(e, _)| (!is_dir(e)).then_some(e.name.as_str())).collect::<Vec<_>>();
            nesting::order(&names, &self.nesting_rules)
        } else {
            (0..entries.len()).map(|i| (i, 0)).collect()
        };
        for (index, indent) in order {
            let (entry, package) = &entries[index];
            let entry = *entry;
            let depth = depth + indent;
            let is_dir = is_dir(entry);
            if is_dir && self.is_other_project(&entry.path) {
                continue;
            }
            let mut end = entry;
            let mut names = vec![entry.name.clone()];
            while self.compact
                && package.is_none()
                && is_dir
                && entry.kind == EntryKind::Dir
                && !ends_chain(&self.relative(&end.path))
                && let Some(next) = self.chain_next(end)
            {
                end = next;
                names.push(next.name.clone());
            }
            let path = end.path.to_path_buf();
            let name = match package {
                Some(package) => package.clone(),
                None if names.len() > 1 => chain_label(&names, &self.relative(dir)),
                None => entry.name.clone(),
            };
            rows.push(Row {
                path: path.clone(),
                name,
                depth,
                dir: is_dir,
                dimmed: entry.ignored || entry.excluded || entry.hidden,
                kind: if is_dir {
                    folder_kind(&self.relative(&path), &self.roots, end.excluded)
                } else {
                    icons::FolderKind::Plain
                },
                new: false,
                detail: None,
            });
        }
        rows
    }

    fn push_entry(&self, row: Row, rows: &mut Vec<Row>) {
        let open = (row.dir && self.expanded.contains(&row.path)).then(|| (row.path.clone(), row.depth + 1));
        rows.push(row);
        if let Some((path, depth)) = open {
            self.walk(&path, depth, rows);
        }
    }

    pub fn options_open(&self) -> bool {
        matches!(self.menu, Some(Pop::Options(_)))
    }

    /// A `go get` ended: the module folders and libraries are read again, also when no manifest changed.
    pub fn go_modules_changed(&mut self, cx: &mut Context<Self>) {
        self.load_extras(cx);
        if self.libs.is_some() {
            self.load_libs(cx);
        }
    }

    /// Include the package the user just resolved, even if External Libraries has yet to be expanded.
    pub fn swift_resolved(&mut self, package: PathBuf, cx: &mut Context<Self>) {
        if self.root.as_ref().is_none_or(|r| !package.starts_with(r)) {
            return;
        }
        if !self.swift_packages.contains(&package) {
            self.swift_packages.push(package);
        }
        if self.libs.is_some() || self.expanded.contains(libraries_node()) {
            self.load_libs(cx);
        }
    }

    /// Asks the running Java server for the jars of the Gradle modules. The jars the build files and
    /// reports name are listed meanwhile; the resolved ones replace them when the server answers.
    fn load_classpaths(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        let started = root.clone();
        // A newer request cancels this one, and so does closing the project.
        let cancel = ide_core::CancellationToken::new();
        std::mem::replace(&mut self.classpaths_cancel, cancel.clone()).cancel();
        let token = cancel.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let build = ops::build::build_model(&host, &w).await?;
            let modules = build.gradle.iter().flat_map(|g| &g.projects).map(|p| root.join(&p.dir)).collect();
            Ok(host.project(&w)?.lsp.imported_java_libraries(modules, &token).await)
        });
        cx.spawn(async move |this, cx| {
            let Ok(classpaths) = task.await else { return };
            this.update(cx, |this, cx| {
                if cancel.is_cancelled() || this.root.as_ref() != Some(&started) || classpaths.is_empty() {
                    return;
                }
                if this.caches.classpaths != classpaths {
                    this.caches.classpaths = classpaths;
                    this.load_libs(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The library roots of the project, read off the UI thread. The project's documents learn them
    /// too: a tab of a library file opened before they were known turns read-only.
    fn load_libs(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.root.clone() else { return };
        self.libs_request += 1;
        let request = self.libs_request;
        let packages = self.swift_packages.clone();
        let known = self.libs.is_some();
        let sdks: Vec<PathBuf> =
            self.sdks.iter().flatten().flat_map(|g| &g.roots).map(|r| r.path.to_path_buf()).collect();
        let mut caches = self.caches.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let build = ops::build::build_model(&host, &w).await.ok();
            let project = host.project(&w).ok();
            caches.build_cache = project.as_ref().map(|p| p.build_cache_dir());
            Ok(tokio::task::spawn_blocking(move || {
                // The last good roots stay while a manifest is half-typed or has merge markers.
                if known && crate::modules::manifests_unreadable(&root) {
                    return None;
                }
                let (libs, names, local) = crate::modules::libraries(&root, build.as_ref(), &caches, &packages);
                let own: Vec<PathBuf> = std::iter::once(root.clone())
                    .chain(project.iter().flat_map(|p| p.content_roots()))
                    .chain(local)
                    .collect();
                let roots = LibraryRoots::new(&own, libs.iter().cloned().chain(sdks));
                let locked =
                    project.map(|p| p.documents.set_libraries(request as u64, roots.clone())).unwrap_or_default();
                let libs = libs
                    .into_iter()
                    .map(|l| {
                        let dir = l.is_dir();
                        (l, dir)
                    })
                    .collect::<Vec<_>>();
                Some((libs, names, roots, locked))
            })
            .await
            .unwrap_or_default())
        });
        cx.spawn(async move |this, cx| {
            let Some((libs, names, roots, locked)) = task.await.ok().flatten() else { return };
            this.update(cx, |this, cx| {
                // The state of the document now, not the one the scan saw: scans may finish in any order.
                let project = this.backend.host.project(&this.backend.window).ok();
                let editors = this.editors.read(cx);
                for view in editors.views().into_iter().chain(editors.diff_views()) {
                    let doc = view.read(cx).doc;
                    if locked.contains(&doc)
                        && let Some(read_only) = project.as_ref().and_then(|p| p.documents.is_read_only(doc).ok())
                    {
                        view.update(cx, |v, cx| v.set_read_only(read_only, cx));
                    }
                }
                if this.libs_request != request {
                    return;
                }
                this.libs = Some(libs);
                this.library_roots = roots;
                this.lib_names = names;
                this.publish_library_roots();
                this.rebuild();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The project's SDKs. A project that is not trusted runs none of its tools and shows none.
    fn load_sdks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sdks_request += 1;
        self.sdks_loading = true;
        let request = self.sdks_request;
        let task = self.backend.call_trusted(cx, |host, w| async move {
            ops::sdk::sdk_groups(&host, &w, ide_core::RequestId::next()).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let sdks = task.await;
            this.update_in(cx, |this, window, cx| {
                if this.sdks_request != request {
                    return;
                }
                this.sdks_loading = false;
                if let Ok(sdks) = sdks {
                    this.sdks = Some(sdks);
                    this.publish_library_roots();
                    // Their files open read-only, as those of the other libraries.
                    this.load_libs(cx);
                    if let Some(path) = this.locate_later.take()
                        && this.library_of(&path).is_some()
                    {
                        this.select_library_file(&path, window, cx);
                    }
                    this.rebuild();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens `dir` and the loaded folders above it that a compacted chain row folds into it.
    fn open_chain(&mut self, dir: &Path) {
        self.expanded.insert(dir.to_path_buf());
        for up in dir.ancestors().skip(1).take_while(|a| self.children.contains_key(*a)) {
            if !self.expanded.insert(up.to_path_buf()) {
                break;
            }
        }
    }

    fn toggle(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if !self.expanded.remove(&path) {
            self.open_chain(&path);
            if let Some(row) = self.panes.virtuals.get(&path) {
                // Its rows are the folder's own, or those of a project's folder.
                if let Some(dir) = row.files.clone().filter(|d| !self.children.contains_key(d)) {
                    self.load(dir, window, cx);
                }
            } else if path == libraries_node() {
                if self.libs.is_none() {
                    self.load_libs(cx);
                }
                if self.sdks.is_none() {
                    self.load_sdks(window, cx);
                }
            } else if path.starts_with(libraries_node()) {
                // An SDK, whose folders came with it.
            } else if self.children.contains_key(&path) {
                self.prefetch(&path, cx);
            } else {
                self.load(path, window, cx);
            }
        }
        self.rebuild();
        cx.notify();
    }

    fn toggle_nested(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if !self.folded_files.remove(&path) {
            self.folded_files.insert(path.clone());
        }
        self.select(path, cx);
        self.rebuild();
        cx.notify();
    }

    fn activate(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(index).filter(|r| !r.new) else { return };
        let (path, dir) = (row.path.clone(), row.dir);
        self.select(path.clone(), cx);
        if !dir && path.extension().is_some_and(|e| e == "jar") {
            return;
        }
        if dir {
            return self.toggle(path, window, cx);
        }
        let path = match self.panes.virtuals.get(&path) {
            Some(row) => row.file.clone(),
            None => Some(path),
        };
        if let Some(path) = path {
            cx.emit(TreeEvent::Open(path));
        }
    }

    fn open_selected(&mut self, _: &Open, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.selected.as_ref().and_then(|s| self.index_of(s)) {
            self.activate(i, window, cx);
        }
    }

    fn current(&self) -> Option<usize> {
        self.selected.as_ref().and_then(|s| self.index_of(s))
    }

    /// Moves the selection to row `to`; `extend` keeps the anchor and selects the range up to it.
    fn go(&mut self, to: usize, extend: bool, cx: &mut Context<Self>) {
        let Some(path) = self.rows.get(to).filter(|r| !r.new).map(|r| r.path.clone()) else { return };
        if extend {
            let from = self.anchor.as_deref().and_then(|a| self.index_of(a)).or_else(|| self.current()).unwrap_or(to);
            self.multi =
                self.rows[from.min(to)..=from.max(to)].iter().filter(|r| !r.new).map(|r| r.path.clone()).collect();
            self.selected = Some(path);
        } else {
            self.select(path, cx);
            self.peek(cx);
        }
        self.show_row(to);
        cx.notify();
    }

    /// Scrolls to the row when it is out of sight or under the pinned folders.
    fn show_row(&self, i: usize) {
        let holders = self.holders(i);
        let slots = self.sticky.map_or(0, |max| holders.min(max));
        let (scroll, height) = self.scrolled();
        if slots > 0 && (i as f32) * height < scroll + slots as f32 * height {
            self.scroll.scroll_to_item_strict_with_offset(i, ScrollStrategy::Top, slots);
        } else {
            self.scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }

    /// How many folders above row `i` hold it.
    fn holders(&self, i: usize) -> usize {
        let Some(mut depth) = self.rows.get(i).map(|r| r.depth) else { return 0 };
        let mut found = 0;
        for row in self.rows[..i].iter().rev() {
            if depth == 0 {
                break;
            }
            if row.depth < depth {
                depth = row.depth;
                found += usize::from(row.dir);
            }
        }
        found
    }

    /// How far the list is scrolled, and the height of a row.
    fn scrolled(&self) -> (f32, f32) {
        (-f32::from(self.scroll.0.borrow().base_handle.offset().y), f32::from(metrics::row()))
    }

    /// The pinned folders over the list: a click selects the folder and scrolls back to it, the chevron folds it.
    fn sticky_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let max = self.sticky?;
        let p = *theme::palette(cx);
        let (scroll, height) = self.scrolled();
        let shape: Vec<(usize, bool)> = self.rows.iter().map(|r| (r.depth, r.dir)).collect();
        let pinned = sticky_rows(&shape, scroll, height, max);
        let bottom = pinned.last()?.1 + height;
        // The first ones last: a pushed folder slides under the one that holds it.
        let rows = pinned.into_iter().enumerate().rev().filter_map(|(slot, (i, y))| {
            let row = self.rows.get(i)?;
            let selected = self.is_selected(&row.path);
            Some(
                div()
                    .id(("sticky", i))
                    .debug_selector(move || format!("tree-sticky-{slot}"))
                    .absolute()
                    .top(px(y))
                    .left_0()
                    .right_0()
                    .h(metrics::row())
                    .px(px(6.))
                    .bg(p.island)
                    .child(
                        div()
                            .size_full()
                            .pl(px(4.) + metrics::TREE_INDENT * row.depth as f32)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .cursor_pointer()
                            .rounded(metrics::control_radius())
                            .when(selected, |d| d.bg(p.selected))
                            .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                            .text_color(if row.dimmed { p.fg_subtle } else { p.fg })
                            .child(
                                div()
                                    .id(("sticky-toggle", i))
                                    .debug_selector(move || format!("tree-sticky-toggle-{slot}"))
                                    .size(metrics::ICON)
                                    .flex_none()
                                    .child(icons::icon("chevron-down", metrics::ICON, cx))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        window.focus(&this.focus, cx);
                                        this.scroll_to_slot(i, slot);
                                        this.activate(i, window, cx);
                                    })),
                            )
                            .child(icons::folder_icon(row.kind, metrics::ICON, cx))
                            .child(div().min_w_0().truncate().child(row.name.clone())),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            if this.rows.get(i).is_some_and(|r| !this.is_selected(&r.path)) {
                                this.click_select(i, Modifiers::none());
                            }
                            this.open_menu(Pop::Item(event.position), cx);
                        }),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        window.focus(&this.focus, cx);
                        this.click_select(i, event.modifiers());
                        this.scroll_to_slot(i, slot);
                        cx.notify();
                    })),
            )
        });
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(bottom))
                .overflow_hidden()
                .block_mouse_except_scroll()
                .border_b_1()
                .border_color(p.border)
                .children(rows)
                .into_any_element(),
        )
    }

    /// Scrolls the row to the pinned slot at once, so the folders pinned in the next frame are the right ones.
    fn scroll_to_slot(&self, row: usize, slot: usize) {
        let handle = self.scroll.0.borrow().base_handle.clone();
        let y = metrics::row() * row.saturating_sub(slot) as f32;
        handle.set_offset(point(handle.offset().x, -y.min(handle.max_offset().y)));
    }

    fn toggle_sticky(&mut self, cx: &mut Context<Self>) {
        let on = self.sticky.is_none();
        let task = self.backend.call(cx, move |host, w| async move {
            let scope = ide_workspace::SettingsScope::Global;
            ops::project::settings_set(&host, &w, scope, "appearance.treeStickyScroll".into(), on.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                }
                this.sticky = sticky_setting(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows the selected file as the options ask, keeping the focus in the tree: in the preview tab, else in a tab
    /// of its own. A file another tool opens waits for a double click or Enter.
    fn peek(&self, cx: &mut Context<Self>) {
        if !(self.preview_tab || self.single_click_open) || !self.multi.is_empty() {
            return;
        }
        let Some(path) = self.selected.clone() else { return };
        if path.extension().is_some_and(|e| e == "jar" || e == "cpuprofile")
            || self.panes.virtuals.contains_key(&path)
            || !self.rows.iter().any(|r| r.path == path && !r.dir && !r.new)
        {
            return;
        }
        cx.emit(if self.preview_tab { TreeEvent::Preview(path) } else { TreeEvent::Peek(path) });
    }

    fn step(&mut self, delta: isize, extend: bool, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        if !extend && !self.query.is_empty() && delta.unsigned_abs() == 1 {
            let query = self.query.to_lowercase();
            let len = self.rows.len() as isize;
            let from = self.current().map_or(if delta > 0 { -1 } else { 0 }, |i| i as isize);
            let next = (1..=len)
                .map(|step| (from + delta * step).rem_euclid(len) as usize)
                .find(|&i| !self.rows[i].new && self.rows[i].name.to_lowercase().contains(&query));
            if let Some(i) = next {
                self.go(i, false, cx);
            }
            return;
        }
        let next = self.current().map_or(0, |i| (i as isize + delta).clamp(0, self.rows.len() as isize - 1) as usize);
        self.go(next, extend, cx);
    }

    /// Right opens a folder, then walks into it; Left closes it, then walks out to the parent.
    fn sideways(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(i) = self.current() else { return };
        let (path, dir, depth) = (self.rows[i].path.clone(), self.rows[i].dir, self.rows[i].depth);
        let open = self.expanded.contains(&path);
        if self.nested_parents.contains(&path) && right == self.folded_files.contains(&path) {
            self.toggle_nested(path, cx);
        } else if right && dir && !open {
            self.toggle(path, window, cx);
        } else if right && self.rows.get(i + 1).is_some_and(|r| r.depth > depth) {
            self.go(i + 1, false, cx);
        } else if !right && dir && open {
            self.toggle(path, window, cx);
        } else if !right && let Some(parent) = (0..i).rev().find(|j| self.rows[*j].depth < depth) {
            self.go(parent, false, cx);
        }
    }

    pub fn open_options(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.open_menu(Pop::Options(at), cx);
    }

    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.expanded.clear();
        self.folded_files.extend(self.nested_parents.iter().cloned());
        self.expanded.extend(self.root.clone());
        self.rebuild();
        if self.selected.as_ref().is_some_and(|s| self.index_of(s).is_none()) {
            self.selected = None;
            self.multi.clear();
        }
        cx.notify();
    }

    /// Opens the selected folder and every folder below it that is already loaded.
    pub fn expand_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let folders = self.selected_rows().into_iter().filter(|p| self.panes.virtuals.contains_key(p));
        self.expanded.extend(folders.collect::<Vec<_>>());
        for path in self.selection() {
            let all: Vec<PathBuf> = self.children.keys().filter(|d| d.starts_with(&path)).cloned().collect();
            if self.rows.iter().any(|r| r.path == path && r.dir) {
                self.expanded.insert(path.clone());
                if !self.children.contains_key(&path) {
                    self.load(path.clone(), window, cx);
                }
            }
            self.folded_files.retain(|file| !file.starts_with(&path));
            self.expanded.extend(all);
        }
        self.rebuild();
        cx.notify();
    }

    /// Shows `path` in the tree: its folders open (and load), then it is selected and scrolled to.
    pub fn select_opened(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.locate_request += 1;
        self.locate_later = None;
        let Some(root) = self.root.clone().filter(|r| path.starts_with(r)) else {
            return self.select_library_file(path, window, cx);
        };
        for dir in path.ancestors().skip(1).take_while(|d| d.starts_with(&root)) {
            self.expanded.insert(dir.to_path_buf());
            if !self.children.contains_key(dir) {
                self.load(dir.to_path_buf(), window, cx);
            }
        }
        self.reveal = Some(path.to_path_buf());
        self.rebuild();
        cx.notify();
    }

    /// Shows a file outside the project under External Libraries, when they hold it: an entry of an
    /// archive, a class a language server opened, or a file of java-analyzer's cache, whose place the
    /// server knows. Archives are read and the server is asked off the UI thread.
    fn select_library_file(&mut self, path: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let request = self.locate_request;
        let name = path.to_string_lossy().into_owned();
        let known = if ide_core::is_virtual_uri(&name) {
            crate::librarypath::entry_paths(&name, &self.library_archives())
        } else {
            vec![name.clone()]
        };
        let known: Vec<PathBuf> =
            known.into_iter().map(PathBuf::from).filter(|p| self.library_of(p).is_some()).collect();
        let cached = known.is_empty() && !ide_core::is_virtual_uri(&name) && name.ends_with(".java");
        if known.is_empty() && self.sdks.is_none() {
            // An SDK may hold it: they are read once one is needed.
            self.locate_later = Some(path.to_path_buf());
            if !self.sdks_loading {
                self.load_sdks(window, cx);
            }
        }
        if known.is_empty() && !cached {
            return;
        }
        let path = path.to_path_buf();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let paths = if cached {
                let origin = ops::lsp::lsp_library_source_origin(&host, &w, path).await?;
                origin.iter().flat_map(crate::librarypath::origin_paths).map(PathBuf::from).collect()
            } else {
                known
            };
            host.blocking(move || Ok(paths.into_iter().filter(|p| crate::librarypath::exists(p)).collect::<Vec<_>>()))
                .await
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(paths) = task.await else { return };
            this.update_in(cx, |this, window, cx| {
                // Another file was looked for, or the project changed meanwhile.
                if this.locate_request != request {
                    return;
                }
                let Some((path, above)) = paths.into_iter().find_map(|p| this.library_of(&p).map(|above| (p, above)))
                else {
                    return;
                };
                for dir in above {
                    if dir != libraries_node() && !this.is_sdk_node(&dir) && !this.children.contains_key(&dir) {
                        this.load(dir.clone(), window, cx);
                    }
                    this.expanded.insert(dir);
                }
                this.reveal = Some(path);
                this.rebuild();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether External Libraries lists `path` or a folder above it.
    pub fn in_library(&self, path: &Path) -> bool {
        self.library_of(path).is_some()
    }

    /// Tells the editors which folders and archives hold library packages: the JDK's sources first.
    fn publish_library_roots(&self) {
        let sdks = || self.sdks.iter().flatten();
        let jdk = sdks().filter(|g| g.kind == "jdk").flat_map(|g| &g.roots).map(|r| r.path.to_path_buf());
        // A JDK's home folder holds no packages.
        let jdk = jdk.filter(|p| ide_vfs::is_archive_path(p));
        let own = sdks().filter(|g| matches!(g.kind.as_str(), "classpath" | "library")).flat_map(|g| &g.roots);
        let archives = self.libs.iter().flatten().filter(|(path, dir)| !dir && ide_vfs::is_archive_file(path));
        let archives = archives.map(|(path, _)| ide_vfs::archive_root(path));
        let roots = jdk.chain(archives).chain(own.map(|r| r.path.to_path_buf())).collect();
        *self.backend.library_roots.lock().unwrap() = roots;
    }

    fn is_sdk_node(&self, path: &Path) -> bool {
        self.sdks.iter().flatten().any(|g| sdk_node(g) == path)
    }

    /// The rows above `path` under External Libraries, from the outermost; `None` when no library or SDK holds it.
    fn library_of(&self, path: &Path) -> Option<Vec<PathBuf>> {
        let below = |root: &Path| -> Vec<PathBuf> {
            let mut dirs: Vec<PathBuf> = path
                .ancestors()
                .skip(1)
                .take_while(|d| *d != root && d.starts_with(root))
                .map(Path::to_path_buf)
                .collect();
            dirs.reverse();
            dirs
        };
        let node = libraries_node().to_path_buf();
        for (lib, dir) in self.libs.iter().flatten() {
            // An archive's row is the archive; its entries lie below `<archive>!`.
            let inside = if *dir { lib.clone() } else { ide_vfs::archive_root(lib) };
            if path != inside && path.starts_with(&inside) {
                return Some([node, lib.clone()].into_iter().chain(below(&inside)).collect());
            }
        }
        for group in self.sdks.iter().flatten() {
            if let Some(root) = group.roots.iter().find(|r| path != &*r.path && path.starts_with(&*r.path)) {
                return Some(
                    [node, sdk_node(group), root.path.to_path_buf()].into_iter().chain(below(&root.path)).collect(),
                );
            }
        }
        None
    }

    /// Shows the folder `dir` selected and open.
    pub fn open_folder(&mut self, dir: &Path, window: &mut Window, cx: &mut Context<Self>) {
        self.select_opened(dir, window, cx);
        if self.expanded.insert(dir.to_path_buf()) && !self.children.contains_key(dir) {
            self.load(dir.to_path_buf(), window, cx);
        }
        self.select(dir.to_path_buf(), cx);
        self.rebuild();
    }

    /// With "Always Select Opened File" on, the tree follows the editor.
    pub fn follow(&mut self, path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.autoscroll
            && path != self.followed
            && let Some(path) = path.as_deref()
        {
            self.select_opened(path, window, cx);
        }
        // A file of an SDK is read-only: they are read when a file outside the project may be one of theirs.
        if self.sdks.is_none()
            && !self.sdks_loading
            && path != self.followed
            && path.as_ref().is_some_and(|p| {
                p.is_absolute() && !self.root.as_ref().is_some_and(|r| p.starts_with(r)) && !ide_vfs::is_archive_path(p)
            })
        {
            self.load_sdks(window, cx);
        }
        self.followed = path;
    }

    pub fn set_autoscroll(&mut self, on: bool, cx: &mut Context<Self>) {
        self.autoscroll = on;
        self.followed = None;
        cx.notify();
    }

    /// Typing in the tree: the first row whose name holds the text is selected.
    fn type_ahead(&mut self, text: &str, cx: &mut Context<Self>) {
        self.query.push_str(text);
        self.jump(cx);
    }

    fn jump(&mut self, cx: &mut Context<Self>) {
        let q = self.query.to_lowercase();
        let n = self.rows.len();
        let from = self.current().unwrap_or(0);
        let hit = (0..n)
            .map(|k| (from + k) % n.max(1))
            .find(|i| !self.rows[*i].new && self.rows[*i].name.to_lowercase().contains(&q));
        if let Some(i) = hit {
            self.go(i, false, cx);
        }
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inline.take().is_some() {
            window.focus(&self.focus, cx);
            self.rebuild();
        }
        self.query.clear();
        self.menu = None;
        cx.notify();
    }

    /// Where a new item goes: the selected folder, the selected file's folder, or the project root.
    fn target_dir(&self) -> Option<PathBuf> {
        let selected = self.selected.as_ref()?;
        if self.root.as_ref() == Some(selected) {
            return self.root.clone();
        }
        if let Some(v) = self.panes.virtuals.get(selected) {
            return Some(v.dir.clone());
        }
        let row = self.rows.iter().find(|r| &r.path == selected);
        match row {
            Some(r) if r.dir => Some(r.path.clone()),
            _ => selected.parent().map(Path::to_path_buf),
        }
        .or_else(|| self.root.clone())
    }

    fn package_kind_here(&self) -> Option<PackageKind> {
        let root = self.root.as_deref()?;
        let rel = self.target_dir()?.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/");
        package_kind(&rel, &self.roots)
    }

    fn new_rows_here(&self) -> Vec<MenuRow> {
        let kind = self.package_kind_here();
        let templates = match (self.target_dir().or_else(|| self.root.clone()), self.root.as_deref()) {
            (Some(dir), Some(root)) => {
                crate::newfile::offered(&dir, root, kind == Some(PackageKind::Jvm), kind == Some(PackageKind::Python))
            }
            _ => Vec::new(),
        };
        let mut rows = new_rows(kind, &templates, &crate::python::test_runner(&self.backend));
        if self.crate_workspace.is_some() {
            rows.insert(2, MenuRow::item(cmd::NEW_CRATE, "Cargo Crate\u{2026}"));
        }
        rows
    }

    fn cargo_workspace_here(&self) -> Option<PathBuf> {
        ide_sdk::cargo_crate::workspace_root(self.root.as_deref()?, &self.target_dir().or_else(|| self.root.clone())?)
    }

    /// New Cargo Crate: asks the window for the dialog, unless the workspace manifest has unsaved changes.
    pub fn new_crate(&mut self, cx: &mut Context<Self>) {
        let (Some(workspace), Some(folder)) =
            (self.cargo_workspace_here(), self.target_dir().or_else(|| self.root.clone()))
        else {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Not inside a Cargo workspace", cx));
        };
        if !self.deny_write(&folder, cx) && !self.blocked_by_unsaved(&workspace.join("Cargo.toml"), cx) {
            cx.emit(TreeEvent::NewCrate { workspace, folder });
        }
    }

    /// New Resource Bundle: asks the window for the dialog.
    pub fn new_bundle(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.target_dir().or_else(|| self.root.clone()) else { return };
        if !self.deny_write(&folder, cx) {
            cx.emit(TreeEvent::NewResourceBundle(folder));
        }
    }

    /// A crate was just made at `folder`: lists it, selected.
    pub fn show_new(&mut self, folder: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let stale: Vec<PathBuf> =
            folder.ancestors().skip(1).filter(|d| self.children.contains_key(*d)).map(Path::to_path_buf).collect();
        for dir in stale {
            self.load(dir, window, cx);
        }
        self.open_folder(folder, window, cx);
    }

    pub fn new_item(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_new(folder, None, None, window, cx);
    }

    pub fn new_package(&mut self, kind: PackageKind, window: &mut Window, cx: &mut Context<Self>) {
        self.begin_new(true, Some(kind), None, window, cx);
    }

    pub fn new_from_template(&mut self, template: usize, kind: usize, window: &mut Window, cx: &mut Context<Self>) {
        let fixed = crate::newfile::TEMPLATES
            .get(template)
            .and_then(|t| t.kinds.get(kind))
            .and_then(crate::newfile::fixed_name);
        match (fixed, self.target_dir().or_else(|| self.root.clone())) {
            (Some(_), Some(dir)) if !self.deny_write(&dir, cx) => {
                self.create_from_template(dir, String::new(), template, kind, window, cx)
            }
            (Some(_), _) => {}
            (None, _) => self.begin_new(false, None, Some((template, kind)), window, cx),
        }
    }

    fn begin_new(
        &mut self,
        folder: bool,
        package: Option<PackageKind>,
        template: Option<(usize, usize)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dir) = self.target_dir().or_else(|| self.root.clone()) else { return };
        if self.deny_write(&dir, cx) {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx));
        let subscription = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                let name = input.read(cx).value().trim().to_owned();
                if let Some(inline) = this.inline.take() {
                    window.focus(&this.focus, cx);
                    this.rebuild();
                    match inline.template {
                        Some((t, k)) => this.create_from_template(inline.dir.clone(), name, t, k, window, cx),
                        None => this.create(inline.dir.clone(), name, inline.folder, inline.package, window, cx),
                    }
                }
            }
            InputEvent::Blur if this.inline.take().is_some() => {
                this.rebuild();
                cx.notify();
            }
            _ => {}
        });
        self.open_chain(&dir);
        if !self.children.contains_key(&dir) {
            self.load(dir.clone(), window, cx);
        }
        let focus = input.read(cx).focus_handle(cx);
        self.inline = Some(Inline { dir, folder, package, template, input, _subscription: subscription });
        self.rebuild();
        window.focus(&focus, cx);
        cx.notify();
    }

    fn create(
        &mut self,
        dir: PathBuf,
        name: String,
        folder: bool,
        package: Option<PackageKind>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = match package {
            Some(kind) => match package_segments(&name, kind) {
                Ok(segments) => segments.join("/"),
                Err(message) => return self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx)),
            },
            None => name,
        };
        if package.is_none()
            && let Err(message) = valid_name(&name)
        {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
        }
        let path = dir.join(&name);
        let task = self.backend.call(cx, {
            let (path, dir) = (path.clone(), dir.clone());
            move |host, w| async move {
                if ops::fs::fs_entry_kind(&host, path.clone()).await.is_ok() {
                    return Err(ide_core::IdeError::new(
                        ide_core::error::ErrorKind::AlreadyExists,
                        format!("{} already exists", path.display()),
                    ));
                }
                if !folder {
                    ops::fs::fs_create_file(&host, &w, path.clone())?;
                    return Ok(vec![path]);
                }
                ops::fs::fs_create_dir(path.clone()).await?;
                let mut made = Vec::new();
                if package == Some(PackageKind::Python) {
                    for level in path.ancestors().take_while(|p| *p != dir) {
                        let init = level.join("__init__.py");
                        if ops::fs::fs_create_file(&host, &w, init.clone()).is_ok() {
                            made.push(init);
                        }
                    }
                }
                Ok(made)
            }
        });
        self.after_with(task, dir.clone(), window, cx, move |this, created, window, cx| {
            this.open_chain(&dir);
            this.select(path.clone(), cx);
            this.load(dir, window, cx);
            cx.emit(TreeEvent::Created(created));
            if !folder {
                cx.emit(TreeEvent::Open(path));
            }
        });
    }

    fn create_from_template(
        &mut self,
        dir: PathBuf,
        input: String,
        template: usize,
        kind: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::newfile as nf;
        let (t, k) = (&nf::TEMPLATES[template], &nf::TEMPLATES[template].kinds[kind]);
        let Some((folders, name, file)) = nf::plan(t, k, &input) else {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Error, "Not a valid file name", cx));
        };
        let target_dir = folders.iter().fold(dir.clone(), |p, s| p.join(s));
        let rel = self
            .root
            .as_deref()
            .and_then(|r| target_dir.strip_prefix(r).ok())
            .map(|r| r.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let package = match t.needs {
            nf::Needs::Jvm => nf::jvm_package(&rel, &self.roots),
            nf::Needs::Go => crate::gopackage::of_folder(&target_dir, self.root.as_deref().unwrap_or(&dir)),
            nf::Needs::Node => nf::ts_test_module(&target_dir, self.root.as_deref().unwrap_or(&dir)).to_owned(),
            _ => String::new(),
        };
        let includes = nf::includes(&self.backend.dirs.config.join(nf::SETTINGS_FILE));
        let project = self.root.as_deref().and_then(|r| r.file_name()).map(|n| n.to_string_lossy().into_owned());
        let body = match t.extension {
            "js" => {
                let rel_file = if rel.is_empty() { file.clone() } else { format!("{rel}/{file}") };
                let runner = crate::targets::js_test_package(&target_dir.join(&file), &rel_file).map(|(_, r)| r);
                nf::javascript_body(k.label, runner, nf::esm_package(&target_dir)).unwrap_or(k.body)
            }
            _ => k.body,
        };
        let text = nf::render_with(body, &includes, project.as_deref().unwrap_or(""), &name, &file, &package);
        let path = target_dir.join(&file);
        if t.needs == nf::Needs::Cargo && matches!(k.label, "Module" | nf::RUST_MOD_FOLDER) {
            let own_folder = k.label == nf::RUST_MOD_FOLDER;
            let around = if own_folder { target_dir.parent().unwrap_or(&dir) } else { &target_dir };
            let module = crate::rustmodule::Module::new(around.to_path_buf(), name.clone(), own_folder);
            match module.parents(self.root.as_deref().unwrap_or(&dir)) {
                Err(message) => return self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx)),
                Ok(parents) if parents.is_empty() => {}
                Ok(mut parents) if parents.len() == 1 => {
                    return self.create_rust_module(module, text, parents.remove(0), dir, window, cx);
                }
                Ok(parents) => return cx.emit(TreeEvent::ChooseRustParent { module, body: text, parents, dir }),
            }
        }
        let guard =
            t.needs == nf::Needs::Cpp && nf::uses_include_guards(&target_dir, self.root.as_deref().unwrap_or(&dir));
        let files = nf::with_companion(k, &name, &file, text, guard);
        let created: Vec<PathBuf> = files.iter().map(|(f, _)| target_dir.join(f)).collect();
        let task = self.backend.call(cx, {
            let target_dir = target_dir.clone();
            move |host, w| async move {
                let mut taken = None;
                for (f, _) in &files {
                    if taken.is_none() && ops::fs::fs_entry_kind(&host, target_dir.join(f)).await.is_ok() {
                        taken = Some(f);
                    }
                }
                if let Some(taken) = taken {
                    return Err(ide_core::IdeError::new(
                        ide_core::error::ErrorKind::AlreadyExists,
                        format!("{} already exists", target_dir.join(taken).display()),
                    ));
                }
                for (file, text) in files {
                    let path = target_dir.join(file);
                    ops::fs::fs_create_file_bytes(&host, &w, path, ide_core::IpcBytes(text.into_bytes())).await?;
                }
                Ok(())
            }
        });
        self.after(task, dir.clone(), window, cx, move |this, window, cx| {
            this.open_chain(&dir);
            this.load(dir, window, cx);
            cx.emit(TreeEvent::Created(created));
            cx.emit(TreeEvent::Open(path));
        });
    }

    /// Makes the module and declares it in `parent`; the tree shows it from `dir`.
    pub fn create_rust_module(
        &mut self,
        module: crate::rustmodule::Module,
        body: String,
        parent: PathBuf,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = module.path.clone();
        let task = self.backend.call(cx, move |host, w| async move { module.create(&host, &w, body, parent).await });
        self.after(task, dir.clone(), window, cx, move |this, window, cx| {
            this.open_chain(&dir);
            this.load(dir, window, cx);
            cx.emit(TreeEvent::Created(vec![path.clone()]));
            cx.emit(TreeEvent::Open(path));
        });
    }

    fn after(
        &mut self,
        task: Task<ide_core::IdeResult<()>>,
        reload: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        self.after_with(task, reload, window, cx, move |this, (), window, cx| done(this, window, cx));
    }

    fn after_with<T: 'static>(
        &mut self,
        task: Task<ide_core::IdeResult<T>>,
        reload: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(value) => done(this, value, window, cx),
                Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                Err(e) => {
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                    this.load(reload, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// The project root and the extra top-level folders cannot be renamed, moved or deleted from the tree.
    fn is_fixed(&self, path: &Path) -> bool {
        self.root.as_deref() == Some(path)
            || self.panes.virtuals.contains_key(path)
            || self.extras.iter().any(|e| e.path == path)
            || path.starts_with(libraries_node())
            || self.libs.iter().flatten().any(|(l, _)| path == l)
            || self.sdks.iter().flatten().any(|g| g.roots.iter().any(|r| *r.path == *path))
            || ide_vfs::is_archive_path(path)
            || self.library_roots.contains(path)
    }

    /// The External Libraries node and the library folders are not written to.
    fn deny_write(&self, dir: &Path, cx: &mut Context<Self>) -> bool {
        let denied = dir.starts_with(libraries_node())
            || ide_vfs::is_archive_path(dir)
            || self.sdks.iter().flatten().any(|g| g.roots.iter().any(|r| dir.starts_with(&*r.path)))
            || self.library_roots.contains(dir);
        if denied {
            self.overlay.update(cx, |o, cx| o.notify(Level::Error, "External libraries are read-only", cx));
        }
        denied
    }

    fn selected_item(&self, cx: &mut Context<Self>) -> Option<PathBuf> {
        let path = self.selected.clone().filter(|p| !self.is_fixed(p));
        if path.is_none() {
            self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Select a file or folder first", cx));
        }
        path
    }

    fn blocked_by_unsaved(&self, path: &Path, cx: &mut Context<Self>) -> bool {
        let blocked = self.editors.read(cx).dirty_under(path, cx);
        if blocked {
            self.overlay
                .update(cx, |o, cx| o.notify(Level::Warning, "Save or close the unsaved files in it first", cx));
        }
        blocked
    }

    pub fn set_maven(&mut self, maven: Entity<crate::maven::MavenPanel>) {
        self.maven = Some(maven);
    }

    pub fn set_bookmarks(&mut self, bookmarks: Entity<crate::bookmarks::Bookmarks>) {
        self.bookmarks = Some(bookmarks);
    }

    fn toggle_bookmark(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.bookmarks.clone() else { return };
        let targets: Vec<crate::bookmarks::PathBookmark> = self
            .selection()
            .into_iter()
            .filter(|p| !self.is_fixed(p))
            .map(|path| crate::bookmarks::PathBookmark { dir: self.backend.is_dir(&path), path })
            .collect();
        store.update(cx, |s, cx| s.toggle_paths(&targets, cx));
    }

    pub fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected_item(cx) else { return };
        if self.blocked_by_unsaved(&path, cx) {
            return;
        }
        let this = cx.entity();
        let current = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let prompt = Prompt {
            title: "Rename".into(),
            body: path.display().to_string(),
            input: Some(current),
            choices: vec![
                Choice::new("Rename", move |name, window, cx| {
                    let name = name.unwrap_or_default().trim().to_owned();
                    this.update(cx, |t, cx| t.rename(path, name, window, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn rename(&mut self, from: PathBuf, name: String, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(message) = valid_name(&name) {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
        }
        let Some(parent) = from.parent().map(Path::to_path_buf) else { return };
        let to = parent.join(&name);
        if to == from {
            return;
        }
        // Asked now: a file system event about the move may close the tab before the move reports back.
        let was_open = self.editors.read(cx).tabs().iter().any(|v| v.read(cx).path == from);
        // As a move: the language servers update what refers to the file (imports), and one Undo (in the tab of the
        // renamed file or of a file whose imports changed, or in the tree) takes back both.
        let task = self.backend.call(cx, {
            let (from, to) = (from.clone(), to.clone());
            move |host, w| async move {
                // A change of case only, on a disk that ignores case, names the file itself.
                ide_vfs::validate_rename(&from, &to)?;
                let list = vec![ide_core::FileMove { from: from.into(), to: to.into() }];
                let request = ide_core::RequestId::next();
                ops::refactor::refactor_file_move_edits(&host, &w, request, list).await
            }
        });
        self.after_with(task, parent, window, cx, move |this, found, window, cx| {
            if found.errors.is_empty() {
                return this.finish_rename(from, to, was_open, found.edit, window, cx);
            }
            // A failed server may have missed references. Do not move anything until the user
            // decides. Retry asks every server again and discards the previous partial edits.
            let retry = cx.weak_entity();
            let proceed = retry.clone();
            let source = from.clone();
            let prompt = Prompt {
                title: "Import updates incomplete".into(),
                body: crate::locale::messages(
                    "{errors}\n\nNothing has been renamed. Retry checking references for {path} or rename with the available updates?",
                    &[("errors", &found.errors.join("\n")), ("path", &from.display().to_string())],
                ),
                input: None,
                choices: vec![
                    Choice::new("Retry", move |_, window, cx| {
                        retry.update(cx, |tree, cx| tree.rename(source, name, window, cx)).ok();
                    })
                    .primary(),
                    Choice::new("Rename Anyway", move |_, window, cx| {
                        proceed.update(cx, |tree, cx| {
                            tree.finish_rename(from, to, was_open, found.edit, window, cx);
                        }).ok();
                    }),
                    Choice::cancel(),
                ],
            };
            this.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        });
    }

    fn finish_rename(
        &mut self,
        from: PathBuf,
        to: PathBuf,
        was_open: bool,
        edit: ide_core::WorkspaceEdit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent) = from.parent().map(Path::to_path_buf) else { return };
        let task = self.backend.call(cx, {
            let list = vec![ide_core::FileMove { from: from.clone().into(), to: to.clone().into() }];
            move |host, w| async move {
                ide_vfs::validate_rename(&list[0].from, &list[0].to)?;
                let edited: Vec<PathBuf> = edit
                    .files
                    .iter()
                    .filter_map(|f| match f {
                        ide_core::FileEdit::Edit { path, .. } => {
                            Some(ide_workspace::file_moves::moved_path(path, &list))
                        }
                        _ => None,
                    })
                    .collect();
                let id = ops::refactor::refactor_move_files(&host, &w, list, edit, "Rename".into()).await?;
                Ok((id, edited))
            }
        });
        let editors = self.editors.clone();
        self.after_with(task, parent.clone(), window, cx, move |this, (id, edited), window, cx| {
            let open = |cx: &mut Context<Self>| editors.read(cx).tabs().iter().any(|v| v.read(cx).path == from);
            // A tab typed in since the check stays as it is; a clean one comes back under the new name.
            editors.update(cx, |a, cx| a.forget_under(&from, window, cx));
            let reopen = was_open && !open(cx) && this.backend.is_file(&to);
            if reopen {
                editors.update(cx, |a, cx| a.open(to.clone(), None, window, cx));
            }
            editors.update(cx, |a, cx| a.file_moved(id, &edited, reopen.then(|| to.clone()), cx));
            this.renamed = Some(Renamed { id, restored: from.clone(), from, to: to.clone(), reload: parent.clone() });
            this.selected = Some(to);
            this.load(parent, window, cx);
        });
    }

    /// Undo of the last rename (`id`, when it comes from a tab the rename left): the file gets its name back and the
    /// references it updated their text, through the host's file move undo; its tab follows it.
    fn undo_rename(&mut self, id: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Renamed { id, from, to, reload: parent, restored }) =
            self.renamed.take_if(|r| id.is_none_or(|id| r.id == id))
        else {
            return;
        };
        // Asked now: the watcher may close the tab of the file that goes before the undo reports back.
        let open = self.editors.read(cx).tabs().iter().any(|v| v.read(cx).path == to);
        self.editors.update(cx, |a, cx| a.pause_for(id, true, cx));
        let task = self
            .backend
            .call(cx, move |host, w| async move { ops::refactor::refactor_undo_file_move(&host, &w, id).await });
        let (editors, events) = (self.editors.clone(), self.backend.events.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match &result {
                    Ok(outcome) => {
                        editors.update(cx, |a, cx| a.forget_under(&to, window, cx));
                        if open && this.backend.is_file(&from) {
                            editors.update(cx, |a, cx| a.open(from.clone(), None, window, cx));
                        }
                        if !outcome.conflicts.is_empty() {
                            let files: Vec<String> =
                                outcome.conflicts.iter().map(|p| p.0.display().to_string()).collect();
                            let text = format!("Changed since the rename, so kept as they are:\n{}", files.join("\n"));
                            this.overlay.update(cx, |o, cx| o.notify(Level::Warning, text, cx));
                        }
                        this.selected = Some(restored);
                    }
                    Err(e) => this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message.clone(), cx)),
                }
                this.load(parent, window, cx);
                let result = result.map(drop);
                events
                    .update(cx, |_, cx| cx.emit(BackendEvent::Refactored { id, redo: false, file_move: true, result }));
            })
            .ok();
        })
        .detach();
    }

    /// What the context menu offers for `path`: `Some(true)` converts a Python module to a package, `Some(false)` a
    /// package to a module.
    fn python_conversion(&self, path: &Path) -> Option<bool> {
        if self.is_fixed(path) {
            return None;
        }
        let row = self.rows.iter().find(|r| r.path.as_path() == path)?;
        if row.dir {
            return self.backend.is_file(&path.join("__init__.py")).then_some(false);
        }
        let stem = path.file_name()?.to_str()?.strip_suffix(".py")?;
        let name = !stem.is_empty() && !stem.starts_with(|c: char| c.is_ascii_digit());
        let name = name && stem.chars().all(|c| c == '_' || c.is_alphanumeric());
        (name && !matches!(stem, "__init__" | "__main__" | "conftest")).then_some(true)
    }

    /// The conversion actions act on a single selected item the menu would offer that conversion for.
    fn convert_action(&mut self, to_package: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let [path] = self.selection().as_slice()
            && self.python_conversion(path) == Some(to_package)
        {
            self.convert_python(path.clone(), window, cx);
        }
    }

    /// Converts a Python module to a package or back: asks the host what it would do, shows that, and moves the file
    /// as one step that Undo takes back like a rename.
    fn convert_python(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.blocked_by_unsaved(&path, cx) {
            return;
        }
        let Some(parent) = path.parent().map(Path::to_path_buf) else { return };
        let task = self.backend.call(cx, {
            let path = path.clone();
            move |host, w| async move { ops::refactor::refactor_check_python_conversion(&host, &w, path).await }
        });
        self.after_with(task, parent, window, cx, move |this, plan, window, cx| {
            if let Some(why) = &plan.refusal {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let text = format!("Cannot convert {name}: {why}");
                return this.overlay.update(cx, |o, cx| o.notify(Level::Warning, text, cx));
            }
            let body = conversion_body(&plan, this.root.as_deref());
            let (title, go) = match (plan.to_package, plan.unsafe_imports.is_empty()) {
                (true, _) => ("Convert to Python Package", "Convert"),
                (false, true) => ("Convert to Python Module", "Convert"),
                (false, false) => ("Convert to Python Module", "Convert Anyway"),
            };
            let this_entity = cx.entity();
            let prompt = Prompt {
                title: title.into(),
                body,
                input: None,
                choices: vec![
                    Choice::new(go, move |_, window, cx| {
                        this_entity.update(cx, |t, cx| t.finish_convert(path, plan, window, cx));
                    })
                    .primary(),
                    Choice::cancel(),
                ],
            };
            this.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        });
    }

    fn finish_convert(
        &mut self,
        path: PathBuf,
        plan: ops::refactor::PythonConversion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The prompt may have been open while the user typed.
        if self.blocked_by_unsaved(&path, cx) {
            return;
        }
        let Some(m) = plan.moves.first() else { return };
        let (from, to) = (m.from.to_path_buf(), m.to.to_path_buf());
        let Some(reload) = path.parent().map(Path::to_path_buf) else { return };
        let was_open = self.editors.read(cx).tabs().iter().any(|v| v.read(cx).path == from);
        let edited = if plan.edit.files.is_empty() { Vec::new() } else { vec![to.clone()] };
        let task = self.backend.call(cx, {
            let path = path.clone();
            move |host, w| async move { ops::refactor::refactor_convert_python(&host, &w, path).await }
        });
        let editors = self.editors.clone();
        let shown = to.parent().filter(|_| plan.to_package).unwrap_or(&to).to_path_buf();
        self.after_with(task, reload.clone(), window, cx, move |this, id, window, cx| {
            let open = |cx: &mut Context<Self>| editors.read(cx).tabs().iter().any(|v| v.read(cx).path == from);
            editors.update(cx, |a, cx| a.forget_under(&from, window, cx));
            let reopen = was_open && !open(cx) && this.backend.is_file(&to);
            if reopen {
                editors.update(cx, |a, cx| a.open(to.clone(), None, window, cx));
            }
            editors.update(cx, |a, cx| a.file_moved(id, &edited, reopen.then(|| to.clone()), cx));
            this.renamed = Some(Renamed { id, from, to, reload: reload.clone(), restored: path });
            this.selected = Some(shown);
            this.load(reload, window, cx);
        });
    }

    pub fn delete_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.selection().into_iter().filter(|p| !self.is_fixed(p)).collect();
        if paths.is_empty() {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Select a file or folder first", cx));
        }
        if paths.iter().any(|p| self.blocked_by_unsaved(p, cx)) {
            return;
        }
        let this = cx.entity();
        let title = match paths.as_slice() {
            [one] => crate::locale::message(
                "Delete {name}?",
                "name",
                &one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            ),
            many => crate::locale::message("Delete {count} items?", "count", &many.len().to_string()),
        };
        let prompt = Prompt {
            title,
            body: "They move to the trash.".into(),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, window, cx| this.update(cx, |t, cx| t.delete(paths, false, window, cx)))
                    .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Moves `paths` to the Trash; `permanently`, chosen after the Trash refused them, deletes them.
    fn delete(&mut self, paths: Vec<PathBuf>, permanently: bool, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, {
            let paths = paths.clone();
            move |host, w| async move {
                let mut gone = Vec::new();
                let mut failures = Vec::new();
                for path in paths {
                    match ops::fs::fs_delete(&host, &w, path.clone(), Some(permanently)).await {
                        Ok(()) => gone.push(path),
                        Err(e) => failures.push((path, e)),
                    }
                }
                Ok((gone, failures))
            }
        });
        let editors = self.editors.clone();
        let reload = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf).unwrap_or_default();
        self.after_with(task, reload, window, cx, move |this, (gone, failures), window, cx| {
            let (refused, failures): (Vec<_>, Vec<_>) = failures.into_iter().partition(|(_, e)| no_trash(e));
            // What the Trash refused is still there, and stays selected.
            this.selected = refused.first().map(|(path, _)| path.clone());
            for path in &gone {
                editors.update(cx, |a, cx| a.forget_under(path, window, cx));
            }
            for parent in paths.iter().filter_map(|p| p.parent()).collect::<std::collections::BTreeSet<_>>() {
                this.load(parent.to_path_buf(), window, cx);
            }
            for (_, e) in failures {
                this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
            }
            cx.emit(TreeEvent::Deleted(gone));
            if let Some((_, e)) = refused.first() {
                let reason = e.message.clone();
                let paths: Vec<PathBuf> = refused.into_iter().map(|(path, _)| path).collect();
                let tree = cx.entity();
                let prompt = delete_permanently_prompt(paths, &reason, move |paths, window, cx| {
                    tree.update(cx, |t, cx| t.delete(paths, true, window, cx))
                });
                this.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
            }
        });
    }
}

/// Whether a delete failed because the item cannot go to a Trash; the item is still in place.
pub(crate) fn no_trash(e: &ide_core::IdeError) -> bool {
    e.data == Some(ide_core::error::ErrorData::TrashUnavailable)
}

/// Asks whether to delete `paths`, which the Trash refused for `reason`, for good.
pub(crate) fn delete_permanently_prompt(
    paths: Vec<PathBuf>,
    reason: &str,
    delete: impl FnOnce(Vec<PathBuf>, &mut Window, &mut App) + 'static,
) -> Prompt {
    let title = match paths.as_slice() {
        [one] => crate::locale::message(
            "Delete {name} permanently?",
            "name",
            &one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        ),
        many => crate::locale::message("Delete {count} items permanently?", "count", &many.len().to_string()),
    };
    Prompt {
        title,
        body: crate::locale::message(
            "They could not be moved to the Trash: {reason}\nThis cannot be undone.",
            "reason",
            reason,
        ),
        input: None,
        choices: vec![
            Choice::new("Delete Permanently", move |_, window, cx| delete(paths, window, cx)).danger(),
            Choice::cancel(),
        ],
    }
}

impl Tree {
    fn is_native_project(&self, dir: &Path) -> bool {
        let Some(entries) = dir.parent().and_then(|parent| self.children.get(parent)) else { return false };
        let is_file = |e: &&FileEntry| e.target_kind.unwrap_or(e.kind) == EntryKind::File;
        let files: Vec<&str> = entries.iter().filter(is_file).map(|e| e.name.as_str()).collect();
        dir.file_name().is_some_and(|n| is_native_folder(&n.to_string_lossy(), &files))
    }

    /// "Mark Directory as" for folders of the project, "Mark File as" for files, which can only be
    /// excluded; `None` for a mixed selection, the project folder and files of an excluded folder.
    fn mark_menu(&self, sel: &[PathBuf]) -> Option<MenuRow> {
        let root = self.root.as_ref()?;
        let rels: Vec<String> = sel
            .iter()
            .map(|p| p.strip_prefix(root).ok().map(|_| self.relative(p)).filter(|rel| !rel.is_empty()))
            .collect::<Option<_>>()?;
        let dirs = sel.iter().filter(|p| self.rows.iter().any(|r| r.path == **p && r.dir)).count();
        if rels.is_empty() || (dirs != 0 && dirs != sel.len()) {
            return None;
        }
        let marked = |rel: &str| self.roots.iter().find(|r| r.path == rel);
        let current: Vec<Option<RootKind>> = rels.iter().map(|rel| marked(rel).map(|r| r.kind)).collect();
        if dirs == 0 {
            let inside_excluded = |rel: &String| {
                let parents = self.roots.iter().filter(|r| r.path != *rel && within(rel, &r.path));
                parents.max_by_key(|r| r.path.len()).is_some_and(|r| r.kind == RootKind::Excluded)
            };
            if rels.iter().any(inside_excluded) {
                return None;
            }
            let row = if current.iter().all(|c| *c == Some(RootKind::Excluded)) {
                MenuRow::item(cmd::UNMARK, "Cancel Exclusion")
            } else {
                MenuRow::item(cmd::MARK + ROLES.len() - 1, "Excluded")
            };
            return Some(MenuRow::Sub { label: "Mark File as".into(), rows: vec![row] });
        }
        let mut rows: Vec<MenuRow> = ROLES
            .iter()
            .enumerate()
            .filter(|(_, (kind, ..))| !current.contains(&Some(*kind)))
            .map(|(i, (_, label, _))| MenuRow::item(cmd::MARK + i, *label))
            .collect();
        let shared = current[0].filter(|kind| current.iter().all(|c| *c == Some(*kind)));
        if let Some((kind, _, unmark)) = ROLES.iter().find(|(kind, ..)| Some(*kind) == shared) {
            // Which build file excluded the folder: what Cancel Exclusion overrides.
            let from = marked(&rels[0]).and_then(|r| r.detected_from.as_deref());
            let same = rels.iter().all(|rel| marked(rel).and_then(|r| r.detected_from.as_deref()) == from);
            if let Some(from) = from.filter(|_| same && *kind == RootKind::Excluded) {
                rows.push(MenuRow::Sep);
                rows.push(MenuRow::data(0, crate::locale::message("Excluded by {file}", "file", from)).when(false));
            }
            rows.push(MenuRow::item(cmd::UNMARK, *unmark));
        }
        Some(MenuRow::Sub { label: "Mark Directory as".into(), rows })
    }

    /// Stores the role of the folders or files in the project's Project Structure settings.
    fn mark_as(&mut self, role: Option<RootKind>, paths: &[PathBuf], cx: &mut Context<Self>) {
        let rels: Vec<String> = paths.iter().map(|p| self.relative(p)).filter(|rel| !rel.is_empty()).collect();
        let task = self.backend.call(cx, move |host, w| async move {
            let project = host.project(&w)?;
            let detected = project.roots().detected;
            let before = project.settings.own().project_structure;
            let after =
                rels.iter().fold(before.clone(), |ps, rel| ide_workspace::roots::mark(&ps, rel, role, &detected));
            for (key, old, new) in [
                ("sourceRoots", before.source_roots, after.source_roots),
                ("testRoots", before.test_roots, after.test_roots),
                ("resourceRoots", before.resource_roots, after.resource_roots),
                ("testResourceRoots", before.test_resource_roots, after.test_resource_roots),
                ("excluded", before.excluded, after.excluded),
                ("unmarked", before.unmarked, after.unmarked),
            ] {
                if old != new {
                    let value = serde_json::json!(new).to_string();
                    let scope = ide_workspace::SettingsScope::Project;
                    ops::project::settings_set(&host, &w, scope, format!("projectStructure.{key}"), value)?;
                }
            }
            Ok(())
        });
        let overlay = self.overlay.clone();
        cx.spawn(async move |_, cx| {
            if let Err(e) = task.await {
                overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
            }
        })
        .detach();
    }

    fn item_rows(&self, cx: &App) -> Vec<MenuRow> {
        use cmd::*;
        let sel = self.selection();
        if sel.is_empty() && self.selected.is_some() {
            let (list, _) = self.plugin_entries(cx);
            let mut rows = self.solution_menu();
            let plugins = crate::plugins::ui::rows(&list, PLUGIN);
            if !rows.is_empty() && !plugins.is_empty() {
                rows.push(MenuRow::Sep);
            }
            rows.extend(plugins);
            return rows;
        }
        let single = sel.len() == 1;
        let file = single && self.rows.iter().any(|r| Some(&r.path) == sel.first() && !r.dir);
        let dirs = sel.iter().filter(|p| self.rows.iter().any(|r| r.path == **p && r.dir)).count();
        // An archive is compared as the folder it holds.
        let folders = dirs + sel.iter().filter(|p| ide_vfs::is_archive_file(p) && p.is_file()).count();
        let inside = self.root.is_some();
        let native = single && dirs == 1 && self.is_native_project(&sel[0]);
        let playground = single && file && crate::goplayground::applies(&sel[0]);
        let convert = match sel.as_slice() {
            [one] => self.python_conversion(one),
            _ => None,
        };
        let bookmarked = self.bookmarks.as_ref().is_some_and(|b| {
            let b = b.read(cx);
            !sel.is_empty() && sel.iter().all(|p| b.has_path(p))
        });
        let mut rows = vec![
            MenuRow::Sub { label: "New".into(), rows: self.new_rows_here() },
            MenuRow::Sep,
            MenuRow::item(CUT, "Cut").when(!sel.is_empty()),
            MenuRow::item(COPY, "Copy").when(!sel.is_empty()),
            MenuRow::Sub {
                label: "Copy Path/Reference\u{2026}".into(),
                rows: [
                    MenuRow::item(P_ABS, "Absolute Path"),
                    MenuRow::item(P_NAME, "File Name"),
                    MenuRow::item(P_REL, "Path From Content Root").when(inside),
                ]
                .into(),
            },
            MenuRow::item(PASTE, "Paste").when(self.clip.is_some()),
            MenuRow::Sep,
            MenuRow::item(OPEN, "Jump to Source").hint("F4").when(single),
            MenuRow::Sep,
            MenuRow::item(USAGES, "Find Usages").hint("\u{2325}F7").when(file),
            MenuRow::item(RENAME, "Rename\u{2026}").hint("\u{21E7}F6").when(single),
            MenuRow::Sub {
                label: "Refactor".into(),
                rows: vec![
                    MenuRow::item(
                        MOVE,
                        if single && !file {
                            "Move Directory\u{2026}"
                        } else if single {
                            "Move File\u{2026}"
                        } else {
                            "Move\u{2026}"
                        },
                    )
                    .hint("F6")
                    .when(!sel.is_empty()),
                    MenuRow::item(
                        COPY_TO,
                        if single && !file {
                            "Copy Directory\u{2026}"
                        } else if single {
                            "Copy File\u{2026}"
                        } else {
                            "Copy\u{2026}"
                        },
                    )
                    .hint("F5")
                    .when(!sel.is_empty()),
                ]
                .into_iter()
                .chain(convert.map(|to_package| {
                    if to_package {
                        MenuRow::item(CONVERT_PY_PACKAGE, "Convert to Python Package")
                    } else {
                        MenuRow::item(CONVERT_PY_MODULE, "Convert to Python Module")
                    }
                }))
                .collect(),
            },
            MenuRow::item(SAFE_DELETE, "Safe Delete\u{2026}").hint("\u{2318}\u{232B}").when(!sel.is_empty()),
            MenuRow::item(DELETE, "Delete\u{2026}").hint("\u{232B}").when(!sel.is_empty()),
            MenuRow::Sep,
            MenuRow::item(REFORMAT, "Reformat Code").hint("\u{2325}\u{2318}L").when(file),
            MenuRow::item(OPTIMIZE_IMPORTS, "Optimize Imports").hint("\u{2303}\u{2325}O").when(file),
            MenuRow::item(REARRANGE, "Rearrange Code").when(file && sel.first().is_some_and(|p| rearrangeable(p))),
            MenuRow::Sep,
            MenuRow::item(BOOKMARK, if bookmarked { "Remove Bookmark" } else { "Add Bookmark" })
                .when(!sel.is_empty() && self.bookmarks.is_some()),
            MenuRow::Sep,
            MenuRow::item(BESIDE, "Open in Right Split").when(file),
            MenuRow::Sub {
                label: "Open In".into(),
                rows: vec![
                    MenuRow::item(FINDER, "Finder").when(single && !self.backend.is_remote()),
                    MenuRow::item(ASSOCIATED_APP, "Associated Application").when(file && !self.backend.is_remote()),
                    MenuRow::item(TERMINAL, "Terminal").when(single),
                ]
                .into_iter()
                .chain(playground.then(|| MenuRow::data(GO_PLAYGROUND, "Go Playground")))
                .chain(native.then(|| MenuRow::data(OPEN_PROJECT, "KaryoForge")))
                .collect(),
            },
            MenuRow::Sub {
                label: "Git".into(),
                rows: vec![
                    MenuRow::item(GIT_ADD, "Add"),
                    MenuRow::item(GIT_UNSTAGE, "Unstage"),
                    MenuRow::item(GIT_ROLLBACK, "Rollback\u{2026}"),
                    MenuRow::item(GIT_HISTORY, "Show History").when(single),
                    MenuRow::item(GIT_COMPARE, "Compare with Branch or Revision\u{2026}"),
                ],
            }
            .when(inside),
            MenuRow::Sub {
                label: "Subversion".into(),
                rows: vec![
                    MenuRow::item(SVN_UPDATE, "Update"),
                    MenuRow::item(SVN_IGNORE, "Add to svn:ignore\u{2026}"),
                    MenuRow::item(SVN_LOCK, "Lock\u{2026}").when(dirs == 0),
                    MenuRow::item(SVN_UNLOCK, "Unlock\u{2026}").when(dirs == 0),
                    MenuRow::item(SVN_PROPERTIES, "Properties").when(single),
                    MenuRow::Sep,
                    MenuRow::item(SVN_LINE, "Create Branch or Tag\u{2026}"),
                    MenuRow::item(SVN_MERGE, "Merge From\u{2026}"),
                    MenuRow::item(SVN_RELOCATE, "Relocate\u{2026}"),
                    MenuRow::item(SVN_CLEANUP, "Cleanup"),
                ],
            }
            .when(!sel.is_empty() && sel.iter().all(|p| self.svn_roots.iter().any(|r| p.starts_with(r)))),
            MenuRow::item(COMPARE_DIRS, "Compare Directories").when(folders == 2 && sel.len() == 2),
            MenuRow::item(COMPARE_FILES, "Compare Files")
                .when(folders < sel.len() && dirs == 0 && matches!(sel.len(), 2 | 3)),
            MenuRow::item(COMPARE_WITH, "Compare With\u{2026}").when(folders == 1 && single),
            MenuRow::Sub {
                label: "Local History".into(),
                rows: vec![MenuRow::item(LOCAL_HISTORY, "Show History"), MenuRow::item(PUT_LABEL, "Put Label\u{2026}")],
            }
            .when(single),
        ];
        if let Some(mark) = self.mark_menu(&sel) {
            rows.extend([MenuRow::Sep, mark]);
        }
        let go_ops = sel.first().filter(|_| file).map_or(&[][..], |p| crate::golang::ModOp::for_file(p));
        let go_work_add = single && !file && self.go_work_candidate(sel.first());
        if !go_ops.is_empty() || go_work_add {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            let mut go: Vec<MenuRow> =
                go_ops.iter().enumerate().map(|(i, op)| MenuRow::item(GO_MODULE + i, op.title())).collect();
            if go_work_add {
                go.push(MenuRow::item(GO_WORK_ADD, "Add to Go Workspace"));
            }
            go.push(MenuRow::Sep);
            rows.splice(at..at, go);
        }
        let addable = |p: &PathBuf| self.maven.as_ref().is_some_and(|m| m.read(cx).addable(p).is_some());
        if single && sel.first().is_some_and(addable) {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(at..at, [MenuRow::item(ADD_MAVEN, "Add as Maven Project"), MenuRow::Sep]);
        }
        let go_file = file && sel.first().is_some_and(|p| p.extension().is_some_and(|e| e == "go"));
        if go_file {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(
                at..at,
                [
                    MenuRow::item(GO_GENERATE_FILE, "Go Generate File"),
                    MenuRow::item(GO_GENERATE_PACKAGE, "Go Generate Package"),
                    MenuRow::Sep,
                ],
            );
        }
        if single
            && dirs == 1
            && self.root.as_ref().is_some_and(|root| sel[0].starts_with(root))
            && crate::run::xcode::container_actions(&sel[0])
            && self.backend.host.require_trust(&self.backend.window).is_ok()
        {
            rows.push(MenuRow::Sub {
                label: "Xcode".into(),
                rows: vec![
                    MenuRow::item(XCODE_CLEAN, "Clean Build Folder"),
                    MenuRow::item(XCODE_DELETE_DATA, "Delete DerivedData…"),
                ],
            });
        }
        if file && sel.first().is_some_and(|p| p.file_name().is_some_and(|n| n == "Package.swift")) {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(
                at..at,
                [
                    MenuRow::item(SWIFT_RESOLVE, crate::swift::PackageOperation::Resolve.title()),
                    MenuRow::item(SWIFT_UPDATE, crate::swift::PackageOperation::Update.title()),
                    MenuRow::Sep,
                ],
            );
        }
        let manifest =
            sel.first().filter(|_| file).and_then(|p| crate::installdeps::Manifest::of(p, self.root.as_deref()));
        if let Some(manifest) = manifest {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(at..at, [MenuRow::item(INSTALL_DEPENDENCIES, manifest.title()), MenuRow::Sep]);
        }
        let mut dotnet =
            sel.first().filter(|_| file).map_or_else(Vec::new, |p| crate::dotnetcmds::menu_rows(p, DOTNET));
        if !dotnet.is_empty() {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            dotnet.push(MenuRow::Sep);
            rows.splice(at..at, dotnet);
        }
        let name = sel.first().and_then(|p| p.file_name()?.to_str());
        if file && name.is_some_and(ide_workspace::dependencies::python::is_requirements_file) {
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            let sync = MenuRow::item(SYNC_REQUIREMENTS, "Sync Requirements from Imports\u{2026}");
            rows.splice(at..at, [sync, MenuRow::Sep]);
        }
        if let Some(target) = self.runnable.as_ref().filter(|_| file) {
            let title = match &self.native {
                Some(config) => format!("Run '{}'", config.name),
                None => crate::targets::title(target),
            };
            let at =
                rows.iter().position(|r| matches!(r, MenuRow::Item { id, .. } if *id == BESIDE)).unwrap_or(rows.len());
            rows.splice(
                at..at,
                [
                    MenuRow::item(RUN, title.clone()),
                    MenuRow::item(DEBUG, title.replacen("Run", "Debug", 1)),
                    MenuRow::Sep,
                ],
            );
            if self.native.as_ref().is_some_and(|c| c.id.starts_with(crate::kotlinnative::ID)) {
                rows.remove(at + 1);
            }
        }
        rows.extend(self.tool_rows());
        let (list, open_in) = self.plugin_entries(cx);
        crate::plugins::ui::extend_file_menu(&mut rows, &list, &open_in, PLUGIN);
        rows
    }

    fn external_tools(&self) -> Vec<(String, Vec<String>)> {
        crate::exttools::grouped(&self.backend.effective().external_tools)
    }

    /// A submenu for each group of external tools, run on the clicked file or folder.
    fn tool_rows(&self) -> Vec<MenuRow> {
        let mut id = cmd::EXTERNAL_TOOL..;
        let groups = self.external_tools().into_iter().map(|(label, names)| {
            let rows = names.into_iter().zip(id.by_ref()).map(|(name, id)| MenuRow::data(id, name)).collect();
            MenuRow::Sub { label, rows }
        });
        let groups: Vec<_> = groups.collect();
        if groups.is_empty() { groups } else { [vec![MenuRow::Sep], groups].concat() }
    }

    /// `run`, given by a shortcut, about the selection when its plugin offers it for files here.
    pub(crate) fn about_selection(&self, run: RunCommand, window: &Window, cx: &App) -> RunCommand {
        let bare = run.arg.is_none() && run.paths.is_empty() && run.git.is_none();
        if !bare || !self.focus.is_focused(window) {
            return run;
        }
        let entries = self.plugin_entries(cx).0;
        let paths = self.selection();
        match entries.iter().find(|e| e.plugin == run.plugin && e.command == run.command) {
            Some(e) if e.project_view => e.action(Some(self.pane_context().to_string()), &paths),
            Some(e) if !paths.is_empty() => e.action(Some(crate::plugins::ui::path_arg(&paths[0], None)), &paths),
            _ => run,
        }
    }

    /// What plugins add to the menu of the selection.
    fn plugin_entries(&self, cx: &App) -> (Vec<MenuEntry>, Vec<MenuEntry>) {
        let sel = self.selection();
        let dir = self.rows.iter().any(|r| Some(&r.path) == sel.first() && r.dir);
        crate::plugins::ui::project_menu(&sel, dir, &self.pane_context(), &self.backend, cx)
    }

    fn option_rows(&self, cx: &App) -> Vec<MenuRow> {
        use cmd::*;
        let mark = |on: bool| if on { "\u{2713}" } else { "" };
        let mut rows = self.pane_rows(cx);
        rows.extend([
            MenuRow::item(PREVIEW_TAB, "Enable Preview Tab").hint(mark(self.preview_tab)),
            MenuRow::item(SINGLE_CLICK_OPEN, "Open Files with Single Click").hint(mark(self.single_click_open)),
            MenuRow::item(AUTOSCROLL, "Always Select Opened File").hint(mark(self.autoscroll)),
            MenuRow::item(FOLDERS_FIRST, "Sort Folders First").hint(mark(self.folders_first)),
            MenuRow::item(SHOW_HIDDEN, "Show Hidden Files").hint(mark(self.show_hidden)),
            MenuRow::item(SHOW_EXCLUDED, "Show Excluded Files").hint(mark(self.show_excluded)),
            MenuRow::item(SHOW_ROOT_PATHS, "Show Root Paths").hint(mark(self.show_root_paths)),
            MenuRow::item(FILE_DETAILS, "File Details").hint(mark(self.file_details)),
            MenuRow::item(FLATTEN, "Flatten Packages").hint(mark(self.flatten)),
            MenuRow::item(COMPACT, "Compact Middle Packages").hint(mark(self.compact)),
            MenuRow::item(FILE_NESTING, "File Nesting").hint(mark(self.nesting)),
            MenuRow::item(NESTING_RULES, "File Nesting Rules…"),
            MenuRow::item(STICKY, "Sticky Folders").hint(mark(self.sticky.is_some())),
        ]);
        if self.unity.is_some() {
            rows.push(MenuRow::item(UNITY_META, "Show Missing Meta Warnings").hint(mark(self.unity_meta_warnings)));
        }
        rows.extend([
            MenuRow::Sep,
            MenuRow::item(SORT_NAME, "Sort by Name").hint(mark(self.sort == Sort::Name)),
            MenuRow::item(SORT_TYPE, "Sort by Type").hint(mark(self.sort == Sort::Type)),
            MenuRow::item(SORT_MODIFIED, "Sort by Modification Time").hint(mark(self.sort == Sort::Modified)),
        ]);
        rows
    }

    /// A folder with a `go.mod` inside the project's `go.work` folder that the workspace does not use yet.
    fn go_work_candidate(&self, dir: Option<&PathBuf>) -> bool {
        let (Some(root), Some(dir)) = (self.root.as_ref(), dir) else { return false };
        let Ok(work) = crate::backend::read_text(&self.backend.host, &root.join("go.work")) else { return false };
        dir.starts_with(root)
            && self.backend.is_file(&dir.join("go.mod"))
            && !crate::modules::go_work_uses(&work).iter().any(|u| crate::modules::join_clean(root, u) == *dir)
    }

    fn open_menu(&mut self, menu: Pop, cx: &mut Context<Self>) {
        self.crate_workspace = self.cargo_workspace_here();
        self.runnable = match (&menu, self.selection().as_slice(), &self.root) {
            (Pop::Item(_), [path], Some(root)) if self.rows.iter().any(|r| &r.path == path && !r.dir) => {
                let rel = path.strip_prefix(root).unwrap_or(path).to_string_lossy().into_owned();
                let big = !self.backend.is_remote()
                    && std::fs::metadata(path).map_or(true, |m| m.len() as usize > crate::targets::MAX_SCAN);
                let text = if big {
                    String::new()
                } else {
                    crate::backend::read_text(&self.backend.host, path).unwrap_or_default()
                };
                let found = crate::targets::find_at(path, &rel, &text);
                let whole = crate::targets::loose_whole(&found, path, crate::targets::is_loose(path));
                let pick = found
                    .iter()
                    .find(|t| {
                        t.kind == crate::targets::Kind::Main && !crate::targets::kotlin_main_runs_nothing(t, path)
                    })
                    .or(whole.as_ref())
                    .or_else(|| found.iter().find(|t| t.kind == crate::targets::Kind::Suite))
                    .or_else(|| found.iter().find(|t| t.kind == crate::targets::Kind::Bench && t.path.is_empty()));
                self.native = None;
                let kotlin = pick.and_then(|t| {
                    let run = self.runs.as_ref()?.upgrade()?;
                    crate::kotlinnative::resolve_in(run.read(cx), path, t)
                });
                let script = pick.is_none().then(|| crate::targets::script_in(&rel, &text)).flatten();
                if script.is_some()
                    && let Some(dir) = crate::targets::script_dir(path, &rel)
                {
                    crate::targets::warm_project_node_version(dir, &self.backend);
                }
                match pick {
                    // A native-only source set has no JVM class to run: its one executable, else no Run item.
                    Some(t) if kotlin.as_ref().is_some_and(|k| !k.jvm) => {
                        self.native = kotlin.and_then(|mut k| (k.native.len() == 1).then(|| k.native.remove(0)));
                        self.native.as_ref().map(|_| t.clone())
                    }
                    Some(t) if crate::targets::is_gleam(path) => {
                        let run = self.runs.as_ref().and_then(|r| r.upgrade());
                        self.native = run.and_then(|r| crate::targets::gleam_config(&rel, r.read(cx).configs()));
                        self.native.as_ref().map(|_| t.clone())
                    }
                    Some(t) if crate::targets::is_native(path) => {
                        let run = self.runs.as_ref().and_then(|r| r.upgrade());
                        let configs = run.as_ref().map(|r| r.read(cx).configs()).unwrap_or_default();
                        self.native = crate::targets::native_config(t, path, &rel, "", configs).or_else(|| {
                            (t.kind == crate::targets::Kind::Main)
                                .then(|| crate::targets::single_file_config(path, &rel))
                                .flatten()
                        });
                        self.native.as_ref().map(|_| t.clone())
                    }
                    pick => pick.cloned().or(script),
                }
            }
            _ => None,
        };
        self.menu = Some(menu);
        cx.notify();
    }

    fn menu_view(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (at, rows, prefix) = match self.menu.as_ref()? {
            Pop::Item(at) => (*at, self.item_rows(cx), "tree-menu"),
            Pop::Options(at) => (*at, self.option_rows(cx), "tree-options"),
            Pop::New(at) => (*at, self.new_rows_here(), "tree-new"),
        };
        let (pick, close) = (cx.entity(), cx.entity());
        Some(
            ctxpop::menu(
                prefix,
                at,
                &rows,
                move |id| {
                    let tree = pick.clone();
                    Box::new(move |_, window, cx| tree.update(cx, |t, cx| t.run_command(id, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |t, cx| {
                        t.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element(),
        )
    }

    /// Runs a command of the context menu or the options menu.
    pub fn run_command(&mut self, command: usize, window: &mut Window, cx: &mut Context<Self>) {
        use cmd::*;
        self.menu = None;
        let paths = self.selection();
        if command >= PLUGIN {
            let entries = self.plugin_entries(cx);
            let about = self.pane_context();
            return crate::plugins::ui::run_project_entry(&entries, command - PLUGIN, &paths, &about, window, cx);
        }
        if command >= PANE {
            return self.pick_pane(command - PANE, cx);
        }
        let relative =
            |p: &PathBuf| self.root.as_deref().and_then(|r| p.strip_prefix(r).ok()).map(|r| r.display().to_string());
        let joined = |list: Vec<String>| ClipboardItem::new_string(list.join("\n"));
        match command {
            SOLUTION_PANE => self.choose_solution_pane(cx),
            ADD_DOTNET_PROJECT => {
                if let Some(place) = self.solution_place() {
                    cx.emit(TreeEvent::AddDotnetProject(place));
                }
            }
            OPEN_PROJECT_FILE => {
                if let Some(file) = self.solution_file() {
                    cx.emit(TreeEvent::Open(file));
                }
            }
            NEW_FILE | NEW_DIR => self.new_item(command == NEW_DIR, window, cx),
            NEW_TEMPLATE..EXTERNAL_TOOL => {
                let n = command - NEW_TEMPLATE;
                self.new_from_template(n / KINDS, n % KINDS, window, cx)
            }
            NEW_PACKAGE => self.new_package(PackageKind::Jvm, window, cx),
            NEW_PY_PACKAGE => self.new_package(PackageKind::Python, window, cx),
            NEW_CRATE => self.new_crate(cx),
            NEW_BUNDLE => self.new_bundle(cx),
            CUT | COPY => {
                let cut = command == CUT;
                let paths: Vec<PathBuf> = paths
                    .into_iter()
                    .filter(|p| if cut { !self.is_fixed(p) } else { !p.starts_with(libraries_node()) })
                    .collect();
                if !paths.is_empty() {
                    self.clip = Some((paths, cut));
                }
            }
            PASTE => self.paste(window, cx),
            P_ABS => cx.write_to_clipboard(joined(paths.iter().map(|p| p.display().to_string()).collect())),
            P_NAME => cx.write_to_clipboard(joined(
                paths.iter().filter_map(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).collect(),
            )),
            P_REL => cx.write_to_clipboard(joined(paths.iter().filter_map(relative).collect())),
            OPEN => {
                if let Some(i) = self.current() {
                    self.activate(i, window, cx)
                }
            }
            USAGES => {
                if let Some(path) = paths.into_iter().next() {
                    self.find_usages(path, window, cx);
                }
            }
            RENAME => self.rename_selected(window, cx),
            CONVERT_PY_PACKAGE | CONVERT_PY_MODULE => {
                if let Some(path) = paths.into_iter().next() {
                    self.convert_python(path, window, cx);
                }
            }
            DELETE | SAFE_DELETE => self.delete_selected(window, cx),
            REFORMAT | OPTIMIZE_IMPORTS | REARRANGE => {
                if let Some(path) = paths.into_iter().next() {
                    let which = match command {
                        REFORMAT => FileCommand::Reformat,
                        REARRANGE => FileCommand::Rearrange,
                        _ => FileCommand::OptimizeImports,
                    };
                    cx.emit(TreeEvent::InFile(path, which));
                }
            }
            GO_PLAYGROUND => {
                if let [path] = paths.as_slice() {
                    crate::goplayground::share_file(&self.backend, path.clone(), self.overlay.clone(), window, cx);
                }
            }
            ASSOCIATED_APP => {
                for path in paths.iter().filter(|p| self.rows.iter().any(|r| &r.path == *p && !r.dir)) {
                    if let Err(e) = open_with_system(path, cx) {
                        let message = format!("Cannot open {} with its application: {e}", path.display());
                        self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                        break;
                    }
                }
            }
            COMPARE_DIRS => {
                if let [left, right] = paths.as_slice() {
                    cx.emit(TreeEvent::CompareDirectories(left.clone(), right.clone()));
                }
            }
            COMPARE_FILES => cx.emit(TreeEvent::CompareFiles(paths)),
            COMPARE_WITH => {
                let Some(left) = paths.into_iter().next() else { return };
                let archive = left.is_file();
                let chosen = cx.prompt_for_paths(PathPromptOptions {
                    files: archive,
                    directories: !archive,
                    multiple: false,
                    prompt: Some("Compare".into()),
                });
                cx.spawn(async move |this, cx| {
                    if let Ok(Ok(Some(paths))) = chosen.await
                        && let Some(right) = paths.into_iter().next()
                    {
                        this.update(cx, |_, cx| cx.emit(TreeEvent::CompareDirectories(left, right))).ok();
                    }
                })
                .detach();
            }
            BESIDE => {
                if let Some(path) = paths.into_iter().next() {
                    self.editors.update(cx, |a, cx| a.open_beside(path, window, cx));
                }
            }
            LOCAL_HISTORY | PUT_LABEL => {
                let kind = if command == PUT_LABEL { GitCommand::PutLabel } else { GitCommand::LocalHistory };
                cx.emit(TreeEvent::Git(kind, paths));
            }
            SVN_UPDATE..=SVN_MERGE => cx.emit(TreeEvent::Git(GitCommand::Svn(command), paths)),
            GIT_ADD | GIT_UNSTAGE | GIT_ROLLBACK | GIT_HISTORY | GIT_COMPARE => {
                let kind = match command {
                    GIT_ADD => GitCommand::Add,
                    GIT_UNSTAGE => GitCommand::Unstage,
                    GIT_HISTORY => GitCommand::History,
                    GIT_COMPARE => GitCommand::Compare,
                    _ => GitCommand::Rollback,
                };
                cx.emit(TreeEvent::Git(kind, paths));
            }
            FINDER => {
                if let Some(path) = paths.first() {
                    cx.reveal_path(&ide_vfs::file_manager_path(path));
                }
            }
            TERMINAL => {
                if let Some(path) = paths.first() {
                    let dir = if self.rows.iter().any(|r| &r.path == path && r.dir) {
                        Some(path.clone())
                    } else {
                        path.parent().map(Path::to_path_buf)
                    };
                    cx.emit(TreeEvent::Terminal(dir.unwrap_or_default()));
                }
            }
            RUN | DEBUG => {
                let native = self.native.clone();
                let config = native.or_else(|| {
                    self.runnable.as_ref().zip(paths.first()).and_then(|(target, file)| {
                        let rel = self
                            .root
                            .as_deref()
                            .and_then(|r| file.strip_prefix(r).ok())
                            .unwrap_or(file)
                            .to_string_lossy()
                            .into_owned();
                        crate::targets::config(target, file, &rel)
                    })
                });
                match config {
                    Some(config) if command == RUN => cx.emit(TreeEvent::Run(Box::new(config))),
                    Some(config) => cx.emit(TreeEvent::Debug(Box::new(config))),
                    None => self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Nothing to run in this file", cx)),
                }
            }
            id if id >= EXTERNAL_TOOL => {
                let tools = self.external_tools().into_iter().flat_map(|(_, names)| names).nth(id - EXTERNAL_TOOL);
                if let (Some(tool), Some(path)) = (tools, paths.first()) {
                    cx.emit(TreeEvent::ExternalTool(tool, path.clone()));
                }
            }
            id if (GO_MODULE..GO_MODULE + 5).contains(&id) => {
                let op = paths.first().and_then(|p| crate::golang::ModOp::for_file(p).get(id - GO_MODULE).copied());
                if let (Some(op), Some(path)) = (op, paths.first()) {
                    cx.emit(TreeEvent::GoModule(op, path.clone()));
                }
            }
            GO_WORK_ADD => {
                let work = self.root.as_ref().map(|r| r.join("go.work"));
                let config = work.zip(paths.first()).and_then(|(work, dir)| {
                    let rel = dir.strip_prefix(work.parent()?).ok()?.to_string_lossy().into_owned();
                    crate::golang::module_command(crate::golang::ModOp::Use, &work, Some(&format!("./{rel}")))
                });
                if let Some(config) = config {
                    cx.emit(TreeEvent::Run(Box::new(config)));
                }
            }
            GO_GENERATE_FILE | GO_GENERATE_PACKAGE => {
                let scope = if command == GO_GENERATE_FILE {
                    crate::golang::Scope::File
                } else {
                    crate::golang::Scope::Package
                };
                if let Some(config) = paths.first().and_then(|p| crate::golang::generate(p, scope, &[])) {
                    cx.emit(TreeEvent::Run(Box::new(config)));
                }
            }
            XCODE_CLEAN | XCODE_DELETE_DATA => {
                if let Some(path) = paths.first() {
                    cx.emit(TreeEvent::XcodeContainer {
                        path: path.clone(),
                        delete_derived_data: command == XCODE_DELETE_DATA,
                    });
                }
            }
            SWIFT_RESOLVE | SWIFT_UPDATE => {
                if let Some(path) = paths.first() {
                    let operation = if command == SWIFT_RESOLVE {
                        crate::swift::PackageOperation::Resolve
                    } else {
                        crate::swift::PackageOperation::Update
                    };
                    cx.emit(TreeEvent::SwiftPackage(operation, path.clone()));
                }
            }
            INSTALL_DEPENDENCIES => {
                if let Some(path) = paths.first() {
                    cx.emit(TreeEvent::InstallDependencies(path.clone()));
                }
            }
            id if (DOTNET..DOTNET + crate::dotnetcmds::COMMANDS.len()).contains(&id) => {
                if let Some(path) = paths.first().cloned().or_else(|| self.solution_file()) {
                    cx.emit(TreeEvent::Dotnet(crate::dotnetcmds::COMMANDS[id - DOTNET], path.clone()));
                }
            }
            SYNC_REQUIREMENTS => {
                if let Some(path) = paths.first() {
                    cx.emit(TreeEvent::SyncRequirements(path.clone()));
                }
            }
            BOOKMARK => self.toggle_bookmark(cx),
            ADD_MAVEN => {
                let Some((maven, path)) = self.maven.clone().zip(paths.first()) else { return };
                maven.update(cx, |m, cx| {
                    if let Some(pom) = m.addable(path) {
                        m.set_linked(&pom, true, cx);
                    }
                });
            }
            OPEN_PROJECT => {
                if let Some(dir) = paths.into_iter().next() {
                    cx.emit(TreeEvent::OpenProject(dir));
                }
            }
            STICKY => self.toggle_sticky(cx),
            UNMARK => self.mark_as(None, &paths, cx),
            id if (MARK..MARK + ROLES.len()).contains(&id) => self.mark_as(Some(ROLES[id - MARK].0), &paths, cx),
            MOVE | COPY_TO => self.ask_destination(command == MOVE, window, cx),
            AUTOSCROLL => {
                let on = !self.autoscroll;
                self.set_autoscroll(on, cx);
            }
            FOLDERS_FIRST => self.folders_first = !self.folders_first,
            SHOW_HIDDEN => self.show_hidden = !self.show_hidden,
            SHOW_EXCLUDED => self.show_excluded = !self.show_excluded,
            SINGLE_CLICK_OPEN => self.single_click_open = !self.single_click_open,
            PREVIEW_TAB => self.preview_tab = !self.preview_tab,
            SORT_NAME => self.sort = Sort::Name,
            SORT_TYPE => self.sort = Sort::Type,
            SORT_MODIFIED => self.sort = Sort::Modified,
            SHOW_ROOT_PATHS => self.show_root_paths = !self.show_root_paths,
            FILE_DETAILS => self.file_details = !self.file_details,
            COMPACT => self.compact = !self.compact,
            FLATTEN => self.flatten = !self.flatten,
            UNITY_META => self.unity_meta_warnings = !self.unity_meta_warnings,
            FILE_NESTING => {
                self.nesting = !self.nesting;
                self.folded_files.clear();
            }
            NESTING_RULES => {
                let input = self.nesting_rules.iter().map(|(p, c)| format!("{p}={c}")).collect::<Vec<_>>().join(", ");
                let tree = cx.weak_entity();
                let prompt = Prompt {
                    title: "File Nesting Rules".into(),
                    body: "Enter parent=child suffixes separated by commas, for example .js=.js.map, .ts=.js".into(),
                    input: Some(input),
                    choices: vec![
                        Choice::new("Save", move |typed, _, cx| {
                            tree.update(cx, |t, cx| {
                                let Some(rules) = nesting::parse(typed.as_deref().unwrap_or_default()) else {
                                    return t
                                        .overlay
                                        .update(cx, |o, cx| o.notify(Level::Error, "Invalid file nesting rules", cx));
                                };
                                t.nesting_rules = rules;
                                t.folded_files.clear();
                                t.nesting = true;
                                t.save_options();
                                t.rebuild();
                                cx.notify();
                            })
                            .ok();
                        })
                        .primary(),
                        Choice::cancel(),
                    ],
                };
                self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
            }
            _ => {}
        }
        if command == COMPACT {
            let loaded: Vec<PathBuf> = self.children.keys().cloned().collect();
            for dir in loaded {
                self.prefetch(&dir, cx);
            }
        }
        if command == FLATTEN {
            self.read_flat_packages(cx);
        }
        if (AUTOSCROLL..=SORT_MODIFIED).contains(&command)
            || (SHOW_HIDDEN..=FILE_DETAILS).contains(&command)
            || matches!(command, COMPACT | FLATTEN | PREVIEW_TAB | FILE_NESTING | UNITY_META)
        {
            self.save_options();
        }
        self.rebuild();
        cx.notify();
    }

    fn save_options(&self) {
        let options = Options {
            always_select: self.autoscroll,
            autoscroll_to_source: false,
            sort: self.sort,
            folders_first: self.folders_first,
            show_hidden: self.show_hidden,
            show_excluded: self.show_excluded,
            single_click_open: self.single_click_open,
            preview_tab: self.preview_tab,
            show_root_paths: self.show_root_paths,
            file_details: self.file_details,
            compact: self.compact,
            flatten_packages: self.flatten,
            nesting: self.nesting,
            nesting_rules: self.nesting_rules.clone(),
            pane: self.panes.chosen.clone(),
            unity_meta_warnings: self.unity_meta_warnings,
        };
        crate::session::ui_store(&self.backend.dirs.data, "tree", &options);
    }

    /// Copies or moves what Copy or Cut took into the selected folder; a name that is taken is never overwritten.
    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((paths, cut)) = self.clip.clone() else { return };
        let Some(dir) = self.target_dir() else { return };
        self.transfer(paths, dir, cut, window, cx);
        if cut {
            self.clip = None;
        }
    }

    /// The Move / Copy dialog: asks for the folder the selection goes to (relative paths start at the project root).
    fn ask_destination(&mut self, cut: bool, window: &mut Window, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.selection().into_iter().filter(|p| !self.is_fixed(p)).collect();
        let Some(dir) = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf) else { return };
        self.ask_move(paths, dir, cut, window, cx);
    }

    /// The Move / Copy dialog for `paths`, with `dir` as the first answer.
    fn ask_move(&mut self, paths: Vec<PathBuf>, dir: PathBuf, cut: bool, window: &mut Window, cx: &mut Context<Self>) {
        if cut && paths.iter().any(|p| self.blocked_by_unsaved(p, cx)) {
            return;
        }
        let this = cx.entity();
        let root = self.root.clone().unwrap_or_default();
        let initial = dir.strip_prefix(&root).unwrap_or(&dir).display().to_string();
        let what = match paths.as_slice() {
            [one] => crate::locale::message(
                if self.rows.iter().any(|r| &r.path == one && r.dir) { "directory '{name}'" } else { "file '{name}'" },
                "name",
                &one.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            ),
            many => crate::locale::message("{count} items", "count", &many.len().to_string()),
        };
        let prompt = Prompt {
            title: crate::locale::message(if cut { "Move {what}" } else { "Copy {what}" }, "what", &what),
            body: "To directory:".into(),
            input: Some(initial),
            choices: vec![
                Choice::new(if cut { "Refactor" } else { "OK" }, move |typed, window, cx| {
                    let typed = typed.unwrap_or_default();
                    let typed = typed.trim();
                    let dir = if typed.is_empty() { root.clone() } else { root.join(typed) };
                    let dir = crate::links::join_path(&dir, "");
                    this.update(cx, |t, cx| {
                        if let Some(p) = paths.iter().find(|p| dir.starts_with(p)) {
                            let message = format!("Cannot place '{}' inside itself", p.display());
                            return t.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                        }
                        t.transfer(paths.clone(), dir, cut, window, cx)
                    });
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn find_usages(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Usages of {}", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let info = ops::doc::doc_open(&host, &w, path).await?;
            let found = ops::lsp::lsp_file_references(&host, &w, ide_core::RequestId::next(), info.id).await;
            ops::doc::doc_close(&host, &w, info.id).await.ok();
            found
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(found) => {
                    let places = found.into_iter().map(|l| (l.path.to_path_buf(), l.range)).collect();
                    cx.emit(TreeEvent::Usages(title, places));
                }
                Err(e) => this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx)),
            })
            .ok();
        })
        .detach();
    }

    fn row_dir(&self, i: usize) -> Option<PathBuf> {
        let row = self.rows.get(i).filter(|r| !r.new)?;
        self.panes.virtuals.get(&row.path).map(|v| v.dir.clone()).or_else(|| drop_dir(&row.path, row.dir))
    }

    /// A drop of tree rows on a folder: the Move dialog (Copy with alt) opens for them, as for Cut and Paste.
    fn drop_on(&mut self, dir: Option<PathBuf>, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dir) = dir else { return };
        if self.deny_write(&dir, cx) {
            return;
        }
        let paths: Vec<PathBuf> =
            paths.into_iter().filter(|p| !self.is_fixed(p) && p.parent() != Some(dir.as_path())).collect();
        if !paths.is_empty() {
            self.ask_move(paths, dir, !window.modifiers().alt, window, cx);
        }
    }

    /// Files dropped from outside the window (Finder) are copied into the folder.
    fn drop_external(
        &mut self,
        dir: Option<PathBuf>,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(dir) = dir {
            self.transfer(paths, dir, false, window, cx);
        }
    }

    fn transfer(&mut self, paths: Vec<PathBuf>, dir: PathBuf, cut: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.deny_write(&dir, cx) {
            return;
        }
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| !cut || !self.is_fixed(p)).collect();
        if cut && paths.iter().any(|p| self.blocked_by_unsaved(p, cx)) {
            return;
        }
        let mut moves = Vec::new();
        for from in paths {
            let Some(name) = from.file_name().map(|n| n.to_owned()) else { continue };
            let to = dir.join(name);
            if self.backend.exists(&to) || to.starts_with(&from) {
                let message = format!("{} already exists", to.display());
                self.overlay.update(cx, |o, cx| o.notify(Level::Error, message, cx));
                continue;
            }
            moves.push((from, to));
        }
        if moves.is_empty() {
            return;
        }
        let task = self.backend.call(cx, {
            let moves = moves.clone();
            move |host, w| async move {
                if cut {
                    let list: Vec<_> = moves
                        .iter()
                        .map(|(f, t)| ide_core::FileMove { from: f.clone().into(), to: t.clone().into() })
                        .collect();
                    let request = ide_core::RequestId::next();
                    let found = ops::refactor::refactor_file_move_edits(&host, &w, request, list.clone()).await?;
                    ops::refactor::refactor_move_files(&host, &w, list, found.edit, "Move".into()).await?;
                    Ok(found.errors)
                } else {
                    for (from, to) in moves {
                        ops::fs::fs_copy(&host, &w, from, to).await?;
                    }
                    Ok(Vec::new())
                }
            }
        });
        let (editors, dir) = (self.editors.clone(), dir.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(errors) => {
                    if !errors.is_empty() {
                        let message = format!("Some references may not have been updated\n{}", errors.join("\n"));
                        this.overlay.update(cx, |o, cx| o.notify(Level::Warning, message, cx));
                    }
                    if cut {
                        for (from, _) in &moves {
                            editors.update(cx, |a, cx| a.forget_under(from, window, cx));
                            if let Some(parent) = from.parent() {
                                this.load(parent.to_path_buf(), window, cx);
                            }
                        }
                    }
                    this.load(dir, window, cx);
                    if !cut {
                        cx.emit(TreeEvent::Created(moves.into_iter().map(|(_, to)| to).collect()));
                    }
                }
                Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {}
                Err(e) => {
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                    this.load(dir, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}

/// The folder a drop on a row lands in: the folder itself, the parent folder of a file.
pub fn drop_dir(path: &Path, is_dir: bool) -> Option<PathBuf> {
    if is_dir { Some(path.to_path_buf()) } else { path.parent().map(Path::to_path_buf) }
}

/// The prompt text of a Python conversion: what moves where, which relative imports change and which cannot.
fn conversion_body(plan: &ops::refactor::PythonConversion, root: Option<&Path>) -> String {
    const SHOWN: usize = 8;
    let show = |p: &Path| root.and_then(|r| p.strip_prefix(r).ok()).unwrap_or(p).display().to_string();
    let lines = |list: &[ops::refactor::ImportLine]| {
        let mut out: String = list.iter().take(SHOWN).map(|l| format!("\n  line {}: {}", l.line + 1, l.text)).collect();
        if list.len() > SHOWN {
            out += &format!("\n  and {} more", list.len() - SHOWN);
        }
        out
    };
    let moves = plan.moves.iter().map(|m| format!("{} \u{2192} {}", show(&m.from), show(&m.to)));
    let mut out: Vec<String> = moves.collect();
    if !plan.rewritten.is_empty() {
        out.push(format!("\nRelative imports that are rewritten:{}", lines(&plan.rewritten)));
    }
    if !plan.unsafe_imports.is_empty() {
        let head = "\nImports of the package itself cannot be rewritten and may stop working:";
        out.push(format!("{head}{}", lines(&plan.unsafe_imports)));
    }
    out.join("\n")
}

fn valid_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\']) {
        return Err("Enter a name without slashes".into());
    }
    Ok(())
}

impl Focusable for Tree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Tree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.contains_focused(window, cx) {
            self.query.clear();
        }
        self.ask_pane(cx);
        let p = *theme::palette(cx);
        let show_root_paths = self.show_root_paths;
        let root = self.root_label().zip(self.root.clone()).map(|((name, path), root)| {
            let open = self.expanded.contains(&root);
            let selected = self.is_selected(&root);
            div()
                .id("tree-root")
                .debug_selector(|| "tree-root".to_owned())
                .mx(px(6.))
                .h(metrics::row())
                .pl(px(4.))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .flex_none()
                .cursor_pointer()
                .text_color(p.fg_strong)
                .when(selected, |d| d.bg(p.selected).rounded(metrics::control_radius()))
                .when(!selected, |d| d.hover(|d| d.bg(p.hover).rounded(metrics::control_radius())))
                .child(icons::icon(if open { "chevron-down" } else { "chevron-right" }, metrics::ICON, cx))
                .child(icons::folder_icon(icons::FolderKind::Plain, metrics::ICON, cx))
                .child(div().flex_none().child(name))
                .children(self.root_branch("root", &root, cx))
                .when(show_root_paths, |d| {
                    d.child(
                        div().min_w_0().truncate().text_size(metrics::fs_small()).text_color(p.fg_subtle).child(path),
                    )
                })
                .drag_over::<TreeDrag>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
                .drag_over::<ExternalPaths>(|d, _, _, cx| d.bg(theme::palette(cx).hover))
                .on_drop(cx.listener({
                    let root = root.clone();
                    move |this, drag: &TreeDrag, window, cx| {
                        this.drop_on(Some(root.clone()), drag.paths.clone(), window, cx)
                    }
                }))
                .on_drop(cx.listener({
                    let root = root.clone();
                    move |this, drop: &ExternalPaths, window, cx| {
                        this.drop_external(Some(root.clone()), drop.paths().to_vec(), window, cx)
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    this.select(root.clone(), cx);
                    this.toggle(root.clone(), window, cx);
                }))
        });
        let query = (!self.query.is_empty()).then(|| {
            div().px(px(12.)).h(px(22.)).text_size(metrics::fs_small()).text_color(p.fg_muted).child(self.query.clone())
        });
        let list = uniform_list(
            "tree-rows",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _, cx| {
                let p = *theme::palette(cx);
                let q = this.query.to_lowercase();
                let colors = crate::filecolor::resolver(&this.backend, cx);
                range
                    .filter_map(|i| this.rows.get(i).map(|row| (i, row)))
                    .map(|(i, row)| {
                        if row.new {
                            let input = this.inline.as_ref().map(|inline| Input::new(&inline.input));
                            return div()
                                .id(("row", i))
                                .w_full()
                                .h(metrics::row())
                                .pl(px(4.) + metrics::TREE_INDENT * row.depth as f32)
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(4.))
                                .child(div().size(metrics::ICON).flex_none())
                                .child(if row.dir {
                                    icons::folder_icon(icons::FolderKind::Plain, metrics::ICON, cx)
                                } else {
                                    icons::file_icon("", metrics::ICON, cx)
                                })
                                .child(div().flex_1().debug_selector(|| "tree-inline".to_owned()).children(input))
                                .into_any_element();
                        }
                        let selected = this.is_selected(&row.path);
                        let open = this.expanded.contains(&row.path);
                        let colour = this
                            .status
                            .get(&row.path)
                            .or_else(|| this.dirs.get(&row.path))
                            .map(|k| status_colour(*k, &p));
                        let marks = match &this.root {
                            Some(root) => crate::plugins::decorations::of_file(root, &row.path, cx),
                            None => Vec::new(),
                        };
                        let colour = marks
                            .iter()
                            .find_map(|(_, m)| crate::plugins::decorations::style_color(&m.style, &p))
                            .or(colour);
                        let details = (this.file_details && !row.dir)
                            .then(|| {
                                let entry =
                                    this.children.get(row.path.parent()?)?.iter().find(|e| e.name == row.name)?;
                                Some(file_details(entry.size, entry.mtime_ms))
                            })
                            .flatten();
                        let (no_meta, assembly) = this.unity_marks(&row.path);
                        let lower = row.name.to_lowercase();
                        let hit = (!q.is_empty())
                            .then(|| lower.find(&q))
                            .flatten()
                            .filter(|at| row.name.is_char_boundary(*at) && row.name.is_char_boundary(at + q.len()));
                        let mut name = match hit {
                            Some(at) => div()
                                .min_w_0()
                                .truncate()
                                .flex()
                                .flex_row()
                                .child(row.name[..at].to_owned())
                                .child(div().bg(p.tab_selected).child(row.name[at..at + q.len()].to_owned()))
                                .child(row.name[at + q.len()..].to_owned()),
                            None => div().min_w_0().truncate().child(row.name.clone()),
                        };
                        name.style().flex_shrink = Some(0.001);
                        div()
                            .id(("row", i))
                            .w_full()
                            .debug_selector(move || format!("tree-row-{i}"))
                            .h(metrics::row())
                            .pl(px(4.) + metrics::TREE_INDENT * row.depth as f32)
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(4.))
                            .cursor_pointer()
                            .when_some(
                                (!selected)
                                    .then(|| colors.tint(&row.path, crate::filecolor::Place::ProjectView, p.island))
                                    .flatten(),
                                |d, tint| d.bg(tint).rounded(metrics::control_radius()),
                            )
                            .when(selected, |d| d.bg(p.selected).rounded(metrics::control_radius()))
                            .when(!selected, |d| d.hover(|d| d.bg(p.hover).rounded(metrics::control_radius())))
                            .text_color(if row.dimmed { p.fg_subtle } else { colour.unwrap_or(p.fg) })
                            .child(
                                div()
                                    .size(metrics::ICON)
                                    .flex_none()
                                    .when(row.dir && !this.reads_empty(&row.path), |d| {
                                        d.child(icons::icon(
                                            if open { "chevron-down" } else { "chevron-right" },
                                            metrics::ICON,
                                            cx,
                                        ))
                                    })
                                    .when(this.nested_parents.contains(&row.path), |d| {
                                        let path = row.path.clone();
                                        let icon = if this.folded_files.contains(&path) {
                                            "chevron-right"
                                        } else {
                                            "chevron-down"
                                        };
                                        d.child(
                                            div()
                                                .id(("nesting-toggle", i))
                                                .size(metrics::ICON)
                                                .child(icons::icon(icon, metrics::ICON, cx))
                                                .on_click(cx.listener(move |this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    window.focus(&this.focus, cx);
                                                    this.toggle_nested(path.clone(), cx);
                                                })),
                                        )
                                    }),
                            )
                            .child(if let Some(icon) = this.virtual_icon(&row.path) {
                                icons::icon(icon, metrics::ICON, cx)
                            } else if let Some(icon) = crate::plugins::decorations::file_icon(&marks, &this.backend, cx)
                            {
                                icon
                            } else if row.dir && !ide_vfs::is_archive_file(&row.path) {
                                icons::folder_icon(row.kind, metrics::ICON, cx)
                            } else {
                                icons::file_icon(&row.name, metrics::ICON, cx)
                            })
                            .child(name)
                            .children(this.root_branch(&i.to_string(), &row.path, cx))
                            .when(no_meta, |d| {
                                d.child(
                                    div()
                                        .id(("no-meta", i))
                                        .flex_none()
                                        .child(icons::icon("warning", metrics::ICON, cx))
                                        .tooltip(theme::tooltip("This asset has no .meta file")),
                                )
                            })
                            .when_some(assembly, |d, name| {
                                d.child(
                                    div()
                                        .id(("assembly", i))
                                        .min_w_0()
                                        .truncate()
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_subtle)
                                        .child(name.clone())
                                        .tooltip(theme::tooltip_raw(name)),
                                )
                            })
                            .when_some(row.detail.clone().filter(|_| this.show_root_paths), |d, text| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_subtle)
                                        .child(text),
                                )
                            })
                            .children(marks.iter().filter_map(|(_, m)| m.note.clone()).map(|note| {
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_subtle)
                                    .child(note)
                            }))
                            .children(marks.iter().filter_map(|(_, m)| m.badge.clone()).map(|badge| {
                                div()
                                    .flex_none()
                                    .debug_selector(move || format!("tree-badge-{i}"))
                                    .text_size(metrics::fs_small())
                                    .child(badge)
                            }))
                            .when_some(tip(&marks), |d, tip| d.tooltip(theme::tooltip_raw(tip)))
                            .on_drag(
                                TreeDrag {
                                    paths: if selected { this.selection() } else { vec![row.path.clone()] },
                                    label: row.name.clone(),
                                },
                                |drag, _, _, cx| {
                                    cx.new(|_| TreeDrag { paths: drag.paths.clone(), label: drag.label.clone() })
                                },
                            )
                            .drag_over::<TreeDrag>(move |d, _, _, cx| d.bg(theme::palette(cx).hover))
                            .drag_over::<ExternalPaths>(move |d, _, _, cx| d.bg(theme::palette(cx).hover))
                            .on_drop(cx.listener(move |this, drag: &TreeDrag, window, cx| {
                                this.drop_on(this.row_dir(i), drag.paths.clone(), window, cx)
                            }))
                            .on_drop(cx.listener(move |this, drop: &ExternalPaths, window, cx| {
                                this.drop_external(this.row_dir(i), drop.paths().to_vec(), window, cx)
                            }))
                            .when_some(details, |d, text| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_subtle)
                                        .child(text),
                                )
                            })
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                    let path = this.rows.get(i).map(|r| r.path.clone());
                                    if path.as_deref().is_some_and(|p| !this.is_selected(p)) {
                                        this.click_select(i, Modifiers::none());
                                    }
                                    this.open_menu(Pop::Item(event.position), cx);
                                }),
                            )
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                window.focus(&this.focus, cx);
                                let mods = event.modifiers();
                                if mods.shift || (mods.platform || mods.control) {
                                    this.click_select(i, mods);
                                    cx.notify();
                                } else if event.click_count() >= 2 || this.rows.get(i).is_some_and(|r| r.dir) {
                                    this.activate(i, window, cx);
                                } else {
                                    this.click_select(i, mods);
                                    this.peek(cx);
                                    cx.notify();
                                }
                            }))
                            .into_any_element()
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.scroll)
        .px(px(6.))
        .flex_1();
        let sticky = self.sticky_view(cx);
        // The list scrolls to a row while it is laid out: the folders pinned over it follow in the next frame.
        if self.sticky.is_some() && self.scroll.0.borrow().deferred_scroll_to_item.is_some() {
            cx.on_next_frame(window, |_, _, cx| cx.notify());
        }
        let menu = self.menu_view(cx);
        div()
            .key_context("Tree")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::open_selected))
            .on_action(cx.listener(|this, _: &Rename, window, cx| this.rename_selected(window, cx)))
            .on_action(cx.listener(|this, _: &gpui_kit::base::input::Undo, window, cx| {
                if this.renamed.is_some() {
                    this.undo_rename(None, window, cx);
                } else {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &MoveTo, window, cx| this.run_command(cmd::MOVE, window, cx)))
            .on_action(cx.listener(|this, _: &CopyTo, window, cx| this.run_command(cmd::COPY_TO, window, cx)))
            .on_action(cx.listener(|this, _: &ConvertToPackage, window, cx| this.convert_action(true, window, cx)))
            .on_action(cx.listener(|this, _: &ConvertToModule, window, cx| this.convert_action(false, window, cx)))
            .on_action(cx.listener(|this, _: &Delete, window, cx| {
                if this.query.pop().is_some() {
                    this.jump(cx);
                } else {
                    this.delete_selected(window, cx)
                }
            }))
            .on_action(cx.listener(|this, _: &Up, _, cx| this.step(-1, false, cx)))
            .on_action(cx.listener(|this, _: &Down, _, cx| this.step(1, false, cx)))
            .on_action(cx.listener(|this, _: &ExtendUp, _, cx| this.step(-1, true, cx)))
            .on_action(cx.listener(|this, _: &ExtendDown, _, cx| this.step(1, true, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.step(-10, false, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.step(10, false, cx)))
            .on_action(cx.listener(|this, _: &Home, _, cx| this.go(0, false, cx)))
            .on_action(cx.listener(|this, _: &End, _, cx| this.go(this.rows.len().saturating_sub(1), false, cx)))
            .on_action(cx.listener(|this, _: &Left, window, cx| this.sideways(false, window, cx)))
            .on_action(cx.listener(|this, _: &Right, window, cx| this.sideways(true, window, cx)))
            .on_action(cx.listener(|this, _: &CollapseAll, _, cx| this.collapse_all(cx)))
            .on_action(cx.listener(|this, _: &ExpandSelected, window, cx| this.expand_selected(window, cx)))
            .on_action(
                cx.listener(|this, _: &NewPopup, window, cx| this.open_menu(Pop::New(window.mouse_position()), cx)),
            )
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.cancel(window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let m = event.keystroke.modifiers;
                if m.control || m.platform || m.alt || this.inline.is_some() {
                    return;
                }
                if let Some(text) = event.keystroke.key_char.as_deref().filter(|t| !t.chars().any(char::is_control))
                    && !(text == " " && this.query.is_empty())
                {
                    this.type_ahead(text, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .pt(metrics::TREE_TOP)
            .children(root)
            .children(query)
            .child(div().relative().flex_1().min_h_0().flex().flex_col().child(list).children(sticky))
            .children(menu)
    }
}

#[cfg(test)]
mod folder_tests {
    use super::*;
    use core::prelude::v1::test;
    use icons::FolderKind;
    use ide_workspace::roots::RootKind;

    #[test]
    fn sticky_folders_hold_the_top_row_and_slide_out_with_their_contents() {
        // a/ (b/ (1 2) 3) c/ (4)
        let rows = [(0, true), (1, true), (2, false), (2, false), (1, false), (0, true), (1, false)];
        let at = |scroll| sticky_rows(&rows, scroll, 10., 5);
        assert_eq!(at(0.), [], "nothing is hidden yet");
        assert_eq!(at(5.), [(0, 0.), (1, 10.)]);
        assert_eq!(at(10.), [(0, 0.), (1, 10.)]);
        // The last file of b/ leaves: b/ moves up under a/.
        assert_eq!(at(25.), [(0, 0.), (1, 5.)]);
        assert_eq!(at(30.), [(0, 0.)]);
        // a/ goes the same way, and c/ is not pinned before its own row is.
        assert_eq!(at(45.), [(0, -5.)]);
        assert_eq!(at(55.), [(5, 0.)]);
        assert_eq!(sticky_rows(&rows, 10., 10., 1), [(0, 0.)], "no more than the limit");
    }

    #[test]
    fn native_folders_need_the_markers_of_their_app() {
        let flutter = ["pubspec.yaml", ".metadata"];
        assert!(is_native_folder("macos", &flutter) && is_native_folder("android", &flutter));
        assert!(!is_native_folder("lib", &flutter));
        assert!(!is_native_folder("android", &["pubspec.yaml"]), "a plain Dart package");
        assert!(is_native_folder("ios", &["package.json", "metro.config.cjs"]));
        assert!(is_native_folder("ios", &["package.json", "capacitor.config.ts"]));
        assert!(!is_native_folder("web", &["package.json", "metro.config.js"]));
        assert!(!is_native_folder("ios", &["package.json"]));
    }

    fn root(path: &str, kind: RootKind, from: Option<&str>) -> SourceFolder {
        SourceFolder { path: path.into(), kind, detected_from: from.map(str::to_owned) }
    }

    #[test]
    fn marked_roots_excluded_folders_and_build_folders_get_their_kinds() {
        let roots = [
            root("app/src/main/java", RootKind::Source, Some("app/pom.xml")),
            root("app/src/test/java", RootKind::Test, Some("app/pom.xml")),
            root("app/src/main/resources", RootKind::Resources, Some("app/pom.xml")),
            root("app/target", RootKind::Excluded, None),
            root("app/src/test/resources", RootKind::TestResources, Some("app/pom.xml")),
            root("lib/build/generated/src", RootKind::Source, None),
            root("lib/build/generated/ksp/test/kotlin", RootKind::Test, Some("lib/build.gradle")),
            root("lib/src/main/java", RootKind::Source, Some("lib/build.gradle")),
        ];
        let kind = |rel: &str, excluded| folder_kind(rel, &roots, excluded);
        assert_eq!(kind("app/src/main/java", false), FolderKind::Source);
        assert_eq!(kind("app/src/test/java", false), FolderKind::Test);
        assert_eq!(kind("app/src/main/resources", false), FolderKind::Resources);
        assert_eq!(kind("app/src/test/resources", false), FolderKind::TestResources);
        assert_eq!(kind("app/target/classes", false), FolderKind::Excluded);
        assert_eq!(kind("lib/build/generated/sources", false), FolderKind::Generated);
        assert_eq!(kind("lib/build/generated/sources/test", false), FolderKind::GeneratedTest);
        assert_eq!(kind("lib/build/generated/sources/testFixtures", false), FolderKind::Generated);
        assert_eq!(kind("lib/build/generated/test/java", false), FolderKind::GeneratedTest);
        assert_eq!(kind("lib/build/generated/src", false), FolderKind::Generated);
        assert_eq!(kind("lib/build/generated/ksp/test/kotlin", false), FolderKind::GeneratedTest);
        assert_eq!(kind("lib/build/classes", false), FolderKind::Plain);
        assert_eq!(kind("docs", true), FolderKind::Excluded);
        assert_eq!(kind("app", false), FolderKind::Module);
        assert_eq!(kind("docs", false), FolderKind::Plain);
    }

    #[test]
    fn a_folder_takes_the_most_important_status_below_it() {
        let status = HashMap::from([
            (PathBuf::from("/p/a/x.rs"), ChangeKind::Untracked),
            (PathBuf::from("/p/a/b/y.rs"), ChangeKind::Modified),
            (PathBuf::from("/p/c/z.rs"), ChangeKind::Added),
        ]);
        let dirs = folder_status(&status);
        assert_eq!(dirs[Path::new("/p/a")], ChangeKind::Modified);
        assert_eq!(dirs[Path::new("/p")], ChangeKind::Modified);
        assert_eq!(dirs[Path::new("/p/c")], ChangeKind::Added);
    }
}

#[cfg(test)]
mod package_tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_workspace::roots::RootKind;

    fn root(path: &str, kind: RootKind, from: Option<&str>) -> SourceFolder {
        SourceFolder { path: path.into(), kind, detected_from: from.map(str::to_owned) }
    }

    #[test]
    fn new_offers_a_package_by_the_kind_of_the_folder() {
        let roots = [
            root("src/main/java", RootKind::Source, Some("pom.xml")),
            root("", RootKind::Source, Some("pyproject.toml")),
            root("web", RootKind::Source, Some("web/package.json")),
            root("src/main/java/gen", RootKind::Excluded, None),
        ];
        assert_eq!(package_kind("src/main/java/com", &roots), Some(PackageKind::Jvm));
        assert_eq!(package_kind("lib", &roots), Some(PackageKind::Python));
        assert_eq!(package_kind("web/src", &roots), None);
        assert_eq!(package_kind("src/main/java/gen", &roots), None);
        let labels = |k| new_rows(k, &[], "auto").len();
        assert_eq!((labels(None), labels(Some(PackageKind::Jvm)), labels(Some(PackageKind::Python))), (4, 4, 5));
    }

    #[test]
    fn package_names_are_dotted_identifiers() {
        assert_eq!(package_segments("com.acme", PackageKind::Jvm), Ok(vec!["com".into(), "acme".into()]));
        assert!(package_segments("a.native", PackageKind::Jvm).is_err());
        assert!(package_segments("a.native", PackageKind::Python).is_ok());
        assert!(package_segments("a..b", PackageKind::Python).is_err());
        assert!(package_segments(" ", PackageKind::Python).is_err());
    }
}

#[cfg(test)]
mod details_tests {
    use super::file_details_in;
    use core::prelude::v1::test;

    #[test]
    fn details_are_date_time_and_size() {
        let utc = jiff::tz::TimeZone::UTC;
        let plus3 = jiff::tz::TimeZone::fixed(jiff::tz::offset(3));
        assert_eq!(file_details_in(1536, 1_700_000_000_000., &utc), "2023/11/14 22:13, 1.5 KB");
        assert_eq!(file_details_in(1536, 1_700_000_000_000., &plus3), "2023/11/15 01:13, 1.5 KB");
        assert_eq!(file_details_in(12, 0., &utc), "12 B");
    }
}

#[cfg(test)]
mod cmd_ids {
    #[test]
    fn are_unique() {
        let src = include_str!("tree.rs");
        let body = &src[src.find("mod cmd {").unwrap()..];
        let body = &body[..body.find("\n}").unwrap()];
        let mut seen = std::collections::HashMap::new();
        for line in body.lines().filter_map(|l| l.trim().strip_prefix("pub const ")) {
            let (name, value) = line.split_once(": usize = ").unwrap();
            if name == "KINDS" {
                continue;
            }
            let value = value.trim_end_matches(';').to_string();
            if let Some(other) = seen.insert(value.clone(), name.to_string()) {
                panic!("{other} and {name} share command id {value}");
            }
        }
    }
}
