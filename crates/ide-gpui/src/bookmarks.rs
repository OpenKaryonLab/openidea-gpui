//! The Bookmarks tool window and the bookmark keys, as `search/bookmarks`: line bookmarks in named lists (one is the
//! default), each with an optional digit mnemonic (unique), kept per project in the data folder.

use crate::breakpoints::{Bp, Breakpoints};
use crate::editor::EditorArea;
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::theme::{self, metrics};
use crate::{ctxpop, icons};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::Pos;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

actions!(
    bookmarks,
    [
        ToggleBookmark,
        ShowBookmarks,
        ToggleBookmarkWithMnemonic,
        BookmarkOpenTabs,
        RenameBookmark,
        RenameBookmarkAtCaret,
        DeleteBookmark,
        OpenBookmark,
        BookmarkUp,
        BookmarkDown,
        ToggleMnemonic0,
        ToggleMnemonic1,
        ToggleMnemonic2,
        ToggleMnemonic3,
        ToggleMnemonic4,
        ToggleMnemonic5,
        ToggleMnemonic6,
        ToggleMnemonic7,
        ToggleMnemonic8,
        ToggleMnemonic9,
        GotoMnemonic0,
        GotoMnemonic1,
        GotoMnemonic2,
        GotoMnemonic3,
        GotoMnemonic4,
        GotoMnemonic5,
        GotoMnemonic6,
        GotoMnemonic7,
        GotoMnemonic8,
        GotoMnemonic9,
    ]
);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub path: PathBuf,
    /// 0-based.
    pub line: u32,
    pub text: String,
    #[serde(default)]
    pub mnemonic: Option<char>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Id of its list; empty until the store puts it in the default list.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub list: String,
    /// Its line went away in a reload: the hash of the text that had it. It is back at `line` when the file
    /// has that text again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gone: Option<String>,
}

fn text_hash(text: &str) -> String {
    blake3::hash(text.as_bytes()).to_hex()[..16].to_owned()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BookmarkList {
    pub id: String,
    pub name: String,
}

/// A bookmark of the tool window: by place in the line bookmarks or in the file and folder bookmarks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mark {
    Line(usize),
    Path(usize),
}

const DEFAULT_LIST: &str = "default";

/// Ids of the rows of the bookmark menu and the list menu; the lists of "Move to Another List" count from `MOVE_TO`.
const MOVE_TO: usize = 100;
const MOVE_TO_NEW: usize = 99;
const LIST_NEW: usize = 0;
const LIST_RENAME: usize = 1;
const LIST_DEFAULT: usize = 2;
const LIST_DELETE: usize = 3;

/// A bookmarked file or folder.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathBookmark {
    pub path: PathBuf,
    pub dir: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    items: Vec<Bookmark>,
    #[serde(default)]
    paths: Vec<PathBookmark>,
    #[serde(default)]
    lists: Vec<BookmarkList>,
    #[serde(default)]
    default_list: String,
    /// The list of a file or folder bookmark that is not in the default list.
    #[serde(default)]
    path_lists: BTreeMap<PathBuf, String>,
}

impl Bookmark {
    fn is_at(&self, path: &Path, line: u32) -> bool {
        self.gone.is_none() && self.path == path && self.line == line
    }

    pub fn label(&self) -> String {
        let text = self.description.as_deref().unwrap_or(&self.text).trim();
        if text.is_empty() { "(empty line)".into() } else { text.to_owned() }
    }
}

fn sorted(mut list: Vec<Bookmark>) -> Vec<Bookmark> {
    list.sort_by(|a, b| a.path.cmp(&b.path).then(a.line.cmp(&b.line)));
    list
}

fn clip(text: &str) -> String {
    text.trim().chars().take(200).collect()
}

/// F3: removes the line's bookmark or adds one.
pub fn toggle(mut list: Vec<Bookmark>, path: &Path, line: u32, text: &str) -> Vec<Bookmark> {
    match list.iter().position(|b| b.is_at(path, line)) {
        Some(i) => {
            list.remove(i);
            list
        }
        None => {
            list.push(Bookmark {
                path: path.to_owned(),
                line,
                text: clip(text),
                mnemonic: None,
                description: None,
                list: String::new(),
                gone: None,
            });
            sorted(list)
        }
    }
}

/// Ctrl+Shift+digit: a line that has `mnemonic` loses its bookmark; otherwise the line gets it, taking it from any other.
pub fn toggle_mnemonic(mut list: Vec<Bookmark>, path: &Path, line: u32, text: &str, mnemonic: char) -> Vec<Bookmark> {
    if list.iter().any(|b| b.is_at(path, line) && b.mnemonic == Some(mnemonic)) {
        list.retain(|b| !b.is_at(path, line));
        return list;
    }
    for b in list.iter_mut().filter(|b| b.mnemonic == Some(mnemonic)) {
        b.mnemonic = None;
    }
    match list.iter_mut().find(|b| b.is_at(path, line)) {
        Some(b) => b.mnemonic = Some(mnemonic),
        None => list.push(Bookmark {
            path: path.to_owned(),
            line,
            text: clip(text),
            mnemonic: Some(mnemonic),
            description: None,
            list: String::new(),
            gone: None,
        }),
    }
    sorted(list)
}

fn known_in(lists: &[BookmarkList], id: &str) -> bool {
    lists.iter().any(|l| l.id == id)
}

fn file(data: &Path, root: &Path) -> PathBuf {
    data.join("bookmarks").join(format!("{:016x}.json", crate::recovery::hash(&root.display().to_string())))
}

fn write((file, bytes): (PathBuf, Vec<u8>)) {
    let written =
        std::fs::create_dir_all(file.parent().unwrap_or(Path::new("."))).and_then(|_| std::fs::write(&file, bytes));
    if let Err(e) = written {
        tracing::warn!("bookmarks {}: {e}", file.display());
    }
}

/// The bookmarks of the project: what the gutters, the keys and the tool window share.
pub struct Bookmarks {
    data: PathBuf,
    root: Option<PathBuf>,
    items: Vec<Bookmark>,
    paths: Vec<PathBookmark>,
    lists: Vec<BookmarkList>,
    default_list: String,
    path_lists: BTreeMap<PathBuf, String>,
    /// Bookmarked files (`false`) and folders (`true`) that are not on disk now.
    missing: HashSet<(PathBuf, bool)>,
    dirty: bool,
    pending: Option<Task<()>>,
}

const SAVE_AFTER: Duration = Duration::from_millis(400);

impl Drop for Bookmarks {
    fn drop(&mut self) {
        if let Some(job) = self.snapshot() {
            write(job);
        }
    }
}

impl Bookmarks {
    pub fn new(data: PathBuf) -> Self {
        let mut store = Self {
            data,
            root: None,
            items: Vec::new(),
            paths: Vec::new(),
            lists: Vec::new(),
            default_list: String::new(),
            path_lists: BTreeMap::new(),
            missing: HashSet::new(),
            dirty: false,
            pending: None,
        };
        store.settle();
        store
    }

    /// Keeps the lists whole: at least one, a default among them, and every bookmark in a list that exists.
    fn settle(&mut self) {
        if self.lists.is_empty() {
            let name = self.root.as_deref().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned());
            self.lists.push(BookmarkList { id: DEFAULT_LIST.into(), name: name.unwrap_or_else(|| "Bookmarks".into()) });
        }
        if !self.lists.iter().any(|l| l.id == self.default_list) {
            self.default_list = self.lists[0].id.clone();
        }
        let fallback = self.default_list.clone();
        for b in &mut self.items {
            if !known_in(&self.lists, &b.list) {
                b.list = fallback.clone();
            }
        }
        let paths = &self.paths;
        let lists = &self.lists;
        self.path_lists.retain(|p, l| paths.iter().any(|b| &b.path == p) && known_in(lists, l));
    }

    pub fn set_root(&mut self, root: Option<PathBuf>, cx: &mut Context<Self>) {
        let stored: Stored = root
            .as_deref()
            .and_then(|r| std::fs::read(file(&self.data, r)).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        (self.items, self.paths) = (stored.items, stored.paths);
        (self.lists, self.default_list, self.path_lists) = (stored.lists, stored.default_list, stored.path_lists);
        self.missing.clear();
        self.root = root;
        self.settle();
        cx.notify();
    }

    pub fn items(&self) -> &[Bookmark] {
        &self.items
    }

    pub fn paths(&self) -> &[PathBookmark] {
        &self.paths
    }

    pub fn lists(&self) -> &[BookmarkList] {
        &self.lists
    }

    pub fn default_list(&self) -> &str {
        &self.default_list
    }

    /// The id of the list `mark` is in.
    pub fn list_of(&self, mark: Mark) -> &str {
        match mark {
            Mark::Line(i) => self.items.get(i).map_or(&self.default_list, |b| &b.list),
            Mark::Path(i) => self.paths.get(i).and_then(|b| self.path_lists.get(&b.path)).unwrap_or(&self.default_list),
        }
    }

    /// The name to use for a new list or for `own` renamed, or why it cannot be.
    pub fn check_name(&self, name: &str, own: Option<&str>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Name cannot be empty".into());
        }
        match self.lists.iter().find(|l| l.name == name && Some(l.id.as_str()) != own) {
            Some(_) => Err(format!("A list named '{name}' already exists")),
            None => Ok(name.to_owned()),
        }
    }

    pub fn new_list(&mut self, name: &str, cx: &mut Context<Self>) -> Result<String, String> {
        let name = self.check_name(name, None)?;
        let id = (self.lists.len() + 1..)
            .map(|n| format!("list{n}"))
            .find(|id| !known_in(&self.lists, id))
            .unwrap_or_default();
        self.lists.push(BookmarkList { id: id.clone(), name });
        self.save(cx);
        Ok(id)
    }

    pub fn rename_list(&mut self, id: &str, name: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let name = self.check_name(name, Some(id))?;
        if let Some(l) = self.lists.iter_mut().find(|l| l.id == id) {
            l.name = name;
            self.save(cx);
        }
        Ok(())
    }

    pub fn set_default_list(&mut self, id: &str, cx: &mut Context<Self>) {
        if known_in(&self.lists, id) && self.default_list != id {
            for b in &self.paths {
                self.path_lists.entry(b.path.clone()).or_insert_with(|| self.default_list.clone());
            }
            self.default_list = id.to_owned();
            self.save(cx);
        }
    }

    /// Deletes the list with its bookmarks; the last list is replaced by an empty default one.
    pub fn delete_list(&mut self, id: &str, cx: &mut Context<Self>) {
        let doomed: Vec<PathBuf> = (0..self.paths.len())
            .filter(|&i| self.list_of(Mark::Path(i)) == id)
            .map(|i| self.paths[i].path.clone())
            .collect();
        self.items.retain(|b| b.list != id);
        self.paths.retain(|b| !doomed.contains(&b.path));
        self.lists.retain(|l| l.id != id);
        self.settle();
        self.save(cx);
    }

    pub fn move_to_list(&mut self, mark: Mark, to: &str, cx: &mut Context<Self>) {
        if !known_in(&self.lists, to) || self.list_of(mark) == to {
            return;
        }
        match mark {
            Mark::Line(i) => self.items[i].list = to.to_owned(),
            Mark::Path(i) => {
                self.path_lists.insert(self.paths[i].path.clone(), to.to_owned());
            }
        }
        self.settle();
        self.save(cx);
    }
    /// The 0-based rows of `path` that carry a bookmark.
    pub fn lines_in(&self, path: &Path) -> Vec<u32> {
        self.items.iter().filter(|b| b.path == path && b.gone.is_none()).map(|b| b.line).collect()
    }

    pub fn has_path(&self, path: &Path) -> bool {
        self.paths.iter().any(|b| b.path == path)
    }

    /// What `save` has to write: the file and its bytes.
    fn snapshot(&mut self) -> Option<(PathBuf, Vec<u8>)> {
        let root = self.root.as_ref().filter(|_| std::mem::take(&mut self.dirty))?;
        let stored = Stored {
            items: self.items.clone(),
            paths: self.paths.clone(),
            lists: self.lists.clone(),
            default_list: self.default_list.clone(),
            path_lists: self.path_lists.clone(),
        };
        Some((file(&self.data, root), serde_json::to_vec(&stored).unwrap_or_default()))
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.dirty = true;
        self.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_AFTER).await;
            let Some(job) = this.update(cx, |this, _| this.snapshot()).ok().flatten() else { return };
            cx.background_executor().spawn(async move { write(job) }).await;
        }));
        cx.notify();
    }

    pub fn toggle(&mut self, path: &Path, line: u32, text: &str, mnemonic: Option<char>, cx: &mut Context<Self>) {
        let items = std::mem::take(&mut self.items);
        self.items = match mnemonic {
            Some(m) => toggle_mnemonic(items, path, line, text, m),
            None => toggle(items, path, line, text),
        };
        self.settle();
        self.save(cx);
    }

    /// Adds the file or folder, or removes it when every target is bookmarked already.
    pub fn toggle_paths(&mut self, targets: &[PathBookmark], cx: &mut Context<Self>) {
        if targets.iter().all(|t| self.has_path(&t.path)) {
            self.paths.retain(|p| !targets.iter().any(|t| t.path == p.path));
        } else {
            let new: Vec<PathBookmark> = targets.iter().filter(|t| !self.has_path(&t.path)).cloned().collect();
            for b in &new {
                self.path_lists.insert(b.path.clone(), self.default_list.clone());
            }
            self.paths.extend(new);
        }
        self.settle();
        self.save(cx);
    }

    /// Puts `files` into `list` as file bookmarks; one bookmarked in another list moves.
    pub fn add_files(&mut self, files: &[PathBuf], list: &str, cx: &mut Context<Self>) {
        if !known_in(&self.lists, list) {
            return;
        }
        for path in files {
            if !self.has_path(path) {
                self.paths.push(PathBookmark { path: path.clone(), dir: false });
            }
            self.path_lists.insert(path.clone(), list.to_owned());
        }
        self.settle();
        self.save(cx);
    }

    pub fn describe(&mut self, path: &Path, line: u32, description: &str, cx: &mut Context<Self>) {
        if let Some(b) = self.items.iter_mut().find(|b| b.is_at(path, line)) {
            b.description = Some(clip(description)).filter(|d| !d.is_empty());
            self.save(cx);
        }
    }

    pub fn remove_line(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.items.len() {
            self.items.remove(i);
            self.save(cx);
        }
    }

    pub fn remove_path(&mut self, i: usize, cx: &mut Context<Self>) {
        if i < self.paths.len() {
            self.paths.remove(i);
            self.settle();
            self.save(cx);
        }
    }

    pub fn remove_all(&mut self, cx: &mut Context<Self>) {
        self.items.clear();
        self.paths.clear();
        self.settle();
        self.save(cx);
    }

    /// Bookmarks follow their lines through a reload of the file. One whose line is gone waits for the text `old`.
    pub fn replaced(&mut self, path: &Path, old: &str, new: &str, cx: &mut Context<Self>) {
        if old == new || !self.items.iter().any(|b| b.path == path) {
            return;
        }
        let rows = crate::breakpoints::carried_rows(old, new);
        let mut taken = HashSet::new();
        let mut hash = None;
        for b in self.items.iter_mut().filter(|b| b.path == path && b.gone.is_none()) {
            match rows.get(b.line as usize).copied().flatten().filter(|row| taken.insert(*row)) {
                Some(row) => b.line = row,
                None => b.gone = Some(hash.get_or_insert_with(|| text_hash(old)).clone()),
            }
        }
        self.items = sorted(std::mem::take(&mut self.items));
        self.save(cx);
        self.settle_text(path, || new.to_owned(), cx);
    }

    /// Bookmarks follow their lines through an edit; one whose line is removed goes away with it.
    pub fn shift(&mut self, path: &Path, edit: crate::breakpoints::RowEdit, cx: &mut Context<Self>) {
        if !self.items.iter().any(|b| b.path == path && b.gone.is_none()) {
            return;
        }
        let before: Vec<(PathBuf, u32)> = self.items.iter().map(|b| (b.path.clone(), b.line)).collect();
        let (mut mine, others): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.items).into_iter().partition(|b| b.path == path && b.gone.is_none());
        crate::breakpoints::shift_by(&mut mine, edit, |b| &mut b.line);
        self.items = sorted(others.into_iter().chain(mine).collect());
        if self.items.iter().map(|b| (b.path.clone(), b.line)).ne(before) {
            self.save(cx);
        }
    }

    /// `path` has the text `text` now: the bookmarks that waited for it are back on their lines.
    pub fn settle_text(&mut self, path: &Path, text: impl FnOnce() -> String, cx: &mut Context<Self>) {
        if !self.items.iter().any(|b| b.path == path && b.gone.is_some()) {
            return;
        }
        let hash = text_hash(&text());
        let back = |b: &Bookmark| b.path == path && b.gone.as_ref() == Some(&hash);
        if !self.items.iter().any(back) {
            return;
        }
        let taken = self.lines_in(path);
        // A bookmark put on the line meanwhile stays there alone.
        self.items.retain(|b| !(back(b) && taken.contains(&b.line)));
        self.items.iter_mut().filter(|b| back(b)).for_each(|b| b.gone = None);
        self.save(cx);
    }

    /// What is bookmarked: files (`false`) and folders (`true`).
    pub fn targets(&self) -> HashSet<(PathBuf, bool)> {
        let lines = self.items.iter().map(|b| (b.path.clone(), false));
        lines.chain(self.paths.iter().map(|b| (b.path.clone(), b.dir))).collect()
    }

    pub fn set_missing(&mut self, missing: HashSet<(PathBuf, bool)>, cx: &mut Context<Self>) {
        if self.missing != missing {
            self.missing = missing;
            cx.notify();
        }
    }

    /// Why the bookmark leads nowhere now; it stays in the list until the file or the line is back.
    pub fn away(&self, mark: Mark) -> Option<&'static str> {
        let (path, dir, gone) = match mark {
            Mark::Path(i) => (&self.paths[i].path, self.paths[i].dir, false),
            Mark::Line(i) => (&self.items[i].path, false, self.items[i].gone.is_some()),
        };
        if self.missing.contains(&(path.clone(), dir)) {
            Some(if dir { "This folder is not on disk now" } else { "This file is not on disk now" })
        } else {
            gone.then_some("The file does not have this line now")
        }
    }
}

pub struct BookmarksPanel {
    editors: Entity<EditorArea>,
    store: Entity<Bookmarks>,
    overlay: Entity<Overlay>,
    focus: FocusHandle,
    selected: Option<usize>,
    menu: Option<(usize, Point<Pixels>)>,
    list_menu: Option<(String, Point<Pixels>)>,
    selected_list: Option<String>,
    folded: std::collections::HashSet<String>,
    /// Autoscroll to Source: selecting a line or a file shows it in the editor.
    autoscroll: bool,
    options_menu: Option<Point<Pixels>>,
    /// The line breakpoints of the group under the lists; their rows are numbered after the bookmarks.
    breakpoints: Entity<Breakpoints>,
    _observe: [Subscription; 2],
}

/// The key of the Breakpoints group among the folded lists; no list has it as its id.
const BREAKPOINTS: &str = "\0breakpoints";
const BP_OPEN: usize = 0;
const BP_TOGGLE: usize = 1;
const BP_DELETE: usize = 2;

/// The condition or log text a breakpoint's row shows.
fn breakpoint_text(bp: &Bp) -> String {
    let of = |t: &Option<String>| t.as_deref().map(str::trim).filter(|t| !t.is_empty()).map(str::to_owned);
    of(&bp.condition).or_else(|| of(&bp.log_message)).or_else(|| of(&bp.hit_condition)).unwrap_or_default()
}

impl BookmarksPanel {
    pub fn new(
        editors: Entity<EditorArea>,
        store: Entity<Bookmarks>,
        overlay: Entity<Overlay>,
        breakpoints: Entity<Breakpoints>,
        cx: &mut Context<Self>,
    ) -> Self {
        let observe = [
            cx.observe(&store, |this, _, cx| {
                this.selected = None;
                cx.notify();
            }),
            cx.observe(&breakpoints, |this, _, cx| {
                if this.selected.is_some_and(|i| i >= this.marks(cx) + this.breakpoints.read(cx).all().count()) {
                    this.selected = None;
                }
                cx.notify();
            }),
        ];
        let autoscroll = crate::session::ui_load(&store.read(cx).data, "bookmarks-autoscroll").unwrap_or(false);
        Self {
            editors,
            store,
            overlay,
            focus: cx.focus_handle(),
            selected: None,
            menu: None,
            list_menu: None,
            selected_list: None,
            folded: Default::default(),
            autoscroll,
            options_menu: None,
            breakpoints,
            _observe: observe,
        }
    }

    /// The caret line of the active editor, with its text.
    fn caret(&self, cx: &App) -> Option<(PathBuf, u32, String)> {
        let view = self.editors.read(cx).active()?.read(cx);
        let line = view.cursor(cx).line;
        let text = view.state.read(cx).text().to_string().lines().nth(line as usize).unwrap_or_default().to_owned();
        Some((view.path.clone(), line, text))
    }

    pub fn toggle_at_caret(&mut self, mnemonic: Option<char>, cx: &mut Context<Self>) {
        let Some((path, line, text)) = self.caret(cx) else { return };
        self.store.update(cx, |s, cx| s.toggle(&path, line, &text, mnemonic, cx));
    }

    fn ask_remove_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let prompt = Prompt {
            title: "Remove All Bookmarks".into(),
            body: "Remove all bookmarks of this project?".into(),
            input: None,
            choices: vec![
                Choice::new("Remove All", move |_, _, cx| store.update(cx, |s, cx| s.remove_all(cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Alt+F3: asks for the mnemonic (0-9, A-Z) of the caret line's bookmark.
    pub fn ask_mnemonic(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((path, line, text)) = self.caret(cx) else { return };
        let store = self.store.clone();
        let prompt = Prompt {
            title: "Bookmark with Mnemonic".into(),
            body: crate::locale::message(
                "{location}  Type 0-9 or A-Z",
                "location",
                &format!("{}:{}", path.display(), line + 1),
            ),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Set", move |value, _, cx| {
                    let m = value.unwrap_or_default().trim().chars().next().map(|c| c.to_ascii_uppercase());
                    if let Some(m) = m.filter(char::is_ascii_alphanumeric) {
                        store.update(cx, |s, cx| s.toggle(&path, line, &text, Some(m), cx));
                    }
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn rename_at(&mut self, path: PathBuf, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(b) = self.store.read(cx).items.iter().find(|b| b.path == path && b.line == line).cloned() else {
            return;
        };
        let store = self.store.clone();
        let prompt = Prompt {
            title: "Rename Bookmark".into(),
            body: format!("{}:{}", path.display(), line + 1),
            input: Some(b.label()),
            choices: vec![
                Choice::new("Rename", move |value, _, cx| {
                    let value = value.unwrap_or_default();
                    store.update(cx, |s, cx| s.describe(&path, line, &value, cx));
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn rename_at_caret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, line, _)) = self.caret(cx) {
            self.rename_at(path, line, window, cx);
        }
    }

    fn rename_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let (None, Some(id)) = (self.selected, self.selected_list.clone()) {
            return self.ask_rename_list(id, window, cx);
        }
        let (n, items) = {
            let s = self.store.read(cx);
            (s.paths.len(), s.items.clone())
        };
        if let Some(b) = self.selected.and_then(|i| i.checked_sub(n)).and_then(|i| items.get(i)) {
            self.rename_at(b.path.clone(), b.line, window, cx);
        }
    }

    /// How many bookmarks there are: the rows from this number on are breakpoints.
    fn marks(&self, cx: &App) -> usize {
        let s = self.store.read(cx);
        s.paths.len() + s.items.len()
    }

    /// The file and line of the breakpoint in row `i`.
    fn breakpoint_at(&self, i: usize, cx: &App) -> Option<(PathBuf, u32)> {
        let k = i.checked_sub(self.marks(cx))?;
        self.breakpoints.read(cx).all().nth(k).map(|(path, bp)| (path.to_path_buf(), bp.line))
    }

    /// Opens row `i`: paths first, then lines, then breakpoints.
    pub fn open(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.breakpoint_at(i, cx) {
            return self.editors.update(cx, |e, cx| e.open(path, Some(Pos::new(line, 0)), window, cx));
        }
        if i >= self.store.read(cx).paths.len() + self.store.read(cx).items.len() {
            return;
        }
        if let Some(why) = self.away(i, cx) {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Info, why, cx));
        }
        let s = self.store.read(cx);
        let n = s.paths.len();
        let (path, at) = match i.checked_sub(n) {
            None => (s.paths[i].path.clone(), None),
            Some(k) => match s.items.get(k) {
                Some(b) => (b.path.clone(), Some(Pos::new(b.line, 0))),
                None => return,
            },
        };
        if path.is_dir() {
            return;
        }
        self.editors.update(cx, |e, cx| e.open(path, at, window, cx));
    }

    /// Why row `i` leads nowhere. A file that is not on disk can still be open in a tab.
    fn away(&self, i: usize, cx: &App) -> Option<&'static str> {
        let (s, mark) = (self.store.read(cx), self.mark_of(i, cx));
        let why = s.away(mark)?;
        let open = matches!(mark, Mark::Line(k) if s.items[k].gone.is_none()
            && self.editors.read(cx).tabs().iter().any(|t| t.read(cx).path == s.items[k].path));
        (!open).then_some(why)
    }

    pub fn autoscroll(&self) -> bool {
        self.autoscroll
    }

    pub fn toggle_autoscroll(&mut self, cx: &mut Context<Self>) {
        self.autoscroll = !self.autoscroll;
        crate::session::ui_store(&self.store.read(cx).data, "bookmarks-autoscroll", &self.autoscroll);
        cx.notify();
    }

    fn select(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let again = self.selected.replace(i) == Some(i);
        self.selected_list = None;
        window.focus(&self.focus, cx);
        cx.notify();
        if let Some((path, line)) = self.breakpoint_at(i, cx) {
            if self.autoscroll && !again {
                self.editors.update(cx, |e, cx| e.reveal_source(path, Pos::new(line, 0), window, cx));
            }
            return;
        }
        let s = self.store.read(cx);
        let (path, line) = match self.mark_of(i, cx) {
            Mark::Path(i) => (s.paths[i].path.clone(), 0),
            Mark::Line(k) => (s.items[k].path.clone(), s.items[k].line),
        };
        if self.autoscroll && !again && !path.is_dir() && self.away(i, cx).is_none() {
            self.editors.update(cx, |e, cx| e.reveal_source(path, Pos::new(line, 0), window, cx));
        }
    }

    /// The rows on screen, in their order.
    fn on_screen(&self, cx: &App) -> Vec<usize> {
        let s = self.store.read(cx);
        let all = 0..s.paths.len() + s.items.len();
        let of = |list: &BookmarkList| {
            let id = list.id.clone();
            all.clone().filter(move |&i| s.list_of(self.mark_of(i, cx)) == id)
        };
        let marks = self.marks(cx);
        let breakpoints = if self.folded.contains(BREAKPOINTS) { 0 } else { self.breakpoints.read(cx).all().count() };
        let lists = s.lists.iter().filter(|l| !self.folded.contains(&l.id)).flat_map(of);
        lists.chain(marks..marks + breakpoints).collect()
    }

    fn step(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.on_screen(cx);
        let at = self.selected.and_then(|i| rows.iter().position(|r| *r == i));
        let next = match (at, down) {
            (Some(at), true) => at + 1,
            (Some(at), false) => at.wrapping_sub(1),
            (None, _) => 0,
        };
        if let Some(&i) = rows.get(next) {
            self.select(i, window, cx);
        }
    }

    /// Bookmark Open Tabs…: asks for a new list and puts the files of the open tabs into it.
    pub fn bookmark_open_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tabs = self.editors.read(cx).tabs();
        let files: Vec<PathBuf> = tabs
            .iter()
            .map(|t| t.read(cx).path.clone())
            .filter(|p| !ide_core::is_virtual_uri(&p.to_string_lossy()))
            .collect();
        if files.is_empty() {
            return self.overlay.update(cx, |o, cx| o.notify(Level::Info, "No files are open in tabs", cx));
        }
        let store = self.store.clone();
        self.ask_new_list(move |id, cx| store.update(cx, |s, cx| s.add_files(&files, id, cx)), window, cx);
    }

    fn mark_of(&self, i: usize, cx: &App) -> Mark {
        let n = self.store.read(cx).paths.len();
        i.checked_sub(n).map_or(Mark::Path(i), Mark::Line)
    }

    /// Asks for a list name; `then` gets the id of the new list.
    pub fn ask_new_list(
        &mut self,
        then: impl Fn(&str, &mut App) + Clone + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (store, overlay) = (self.store.clone(), self.overlay.clone());
        let prompt = Prompt {
            title: "New Bookmark List".into(),
            body: "Name of the list".into(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("Create", move |value, _, cx| {
                    let made = store.update(cx, |s, cx| s.new_list(&value.unwrap_or_default(), cx));
                    match made {
                        Ok(id) => then(&id, cx),
                        Err(e) => overlay.update(cx, |o, cx| o.notify(Level::Warning, e, cx)),
                    }
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn ask_rename_list(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.store.read(cx).lists.iter().find(|l| l.id == id).cloned() else { return };
        let (store, overlay) = (self.store.clone(), self.overlay.clone());
        let prompt = Prompt {
            title: "Rename Bookmark List".into(),
            body: "New name of the list".into(),
            input: Some(list.name),
            choices: vec![
                Choice::new("Rename", move |value, _, cx| {
                    let done = store.update(cx, |s, cx| s.rename_list(&id, &value.unwrap_or_default(), cx));
                    if let Err(e) = done {
                        overlay.update(cx, |o, cx| o.notify(Level::Warning, e, cx));
                    }
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn ask_delete_list(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let (name, count) = {
            let s = store.read(cx);
            let name = s.lists.iter().find(|l| l.id == id).map(|l| l.name.clone()).unwrap_or_default();
            let n = (0..s.items.len()).filter(|&i| s.list_of(Mark::Line(i)) == id).count()
                + (0..s.paths.len()).filter(|&i| s.list_of(Mark::Path(i)) == id).count();
            (name, n)
        };
        if count == 0 {
            return store.update(cx, |s, cx| s.delete_list(&id, cx));
        }
        let prompt = Prompt {
            title: "Delete Bookmark List".into(),
            body: crate::locale::messages(
                if count == 1 {
                    "Delete the list '{name}' with its {count} bookmark?"
                } else {
                    "Delete the list '{name}' with its {count} bookmarks?"
                },
                &[("name", &name), ("count", &count.to_string())],
            ),
            input: None,
            choices: vec![
                Choice::new("Delete", move |_, _, cx| store.update(cx, |s, cx| s.delete_list(&id, cx))).danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn goto_mnemonic(&mut self, mnemonic: char, window: &mut Window, cx: &mut Context<Self>) {
        let s = self.store.read(cx);
        if let Some(k) = s.items.iter().position(|b| b.mnemonic == Some(mnemonic)) {
            let i = s.paths.len() + k;
            self.open(i, window, cx);
        }
    }

    fn remove(&mut self, i: usize, cx: &mut Context<Self>) {
        if let Some((path, line)) = self.breakpoint_at(i, cx) {
            return self.breakpoints.update(cx, |b, cx| b.remove(&path, line, cx));
        }
        let n = self.store.read(cx).paths.len();
        self.store.update(cx, |s, cx| match i.checked_sub(n) {
            None => s.remove_path(i, cx),
            Some(k) => s.remove_line(k, cx),
        });
    }

    /// The rows of the Cmd+F3 popup: mnemonic or dot, `file:line` and the text.
    pub fn popup_rows(&self, cx: &App) -> Vec<ctxpop::Row> {
        let s = self.store.read(cx);
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let files = s.paths.iter().enumerate().map(|(i, b)| {
            ctxpop::Row::item(i, format!("\u{2022}  {}", name(&b.path))).when(self.away(i, cx).is_none())
        });
        let lines = s.items.iter().enumerate().map(|(k, b)| {
            let mark = b.mnemonic.map_or("\u{2022}".to_owned(), |m| m.to_string());
            let i = s.paths.len() + k;
            ctxpop::Row::item(i, format!("{mark}  {}:{}  {}", name(&b.path), b.line + 1, b.label()))
                .when(self.away(i, cx).is_none())
        });
        files.chain(lines).collect()
    }
}

impl BookmarksPanel {
    /// The Breakpoints group: a head, and the breakpoints under the name of their file. Nothing without breakpoints.
    fn breakpoint_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let first = self.marks(cx);
        let breakpoints = self.breakpoints.read(cx);
        let muted = breakpoints.is_muted();
        let all: Vec<(PathBuf, Bp)> = breakpoints.all().map(|(path, bp)| (path.to_path_buf(), bp.clone())).collect();
        if all.is_empty() {
            return Vec::new();
        }
        let row =
            || div().w_full().h(metrics::row()).flex_none().flex().flex_row().items_center().gap(px(6.)).px(px(8.));
        let folded = self.folded.contains(BREAKPOINTS);
        let head = row()
            .id("bookmark-breakpoints")
            .debug_selector(|| "bookmark-breakpoints".to_owned())
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .hover(|d| d.bg(p.hover))
            .child(if folded { "\u{25b8}" } else { "\u{25be}" })
            .child(format!("{} ({})", crate::locale::text("Breakpoints"), all.len()))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
                if !this.folded.remove(BREAKPOINTS) {
                    this.folded.insert(BREAKPOINTS.to_owned());
                    this.selected = this.selected.filter(|&i| i < this.marks(cx));
                }
                cx.notify();
            }));
        let mut rows = vec![head.into_any_element()];
        if folded {
            return rows;
        }
        let mut file: Option<&Path> = None;
        for (k, (path, bp)) in all.iter().enumerate() {
            if file != Some(path.as_path()) {
                file = Some(path);
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                rows.push(
                    row()
                        .id(("bookmark-breakpoint-file", k))
                        .tooltip(theme::tooltip(path.display().to_string()))
                        .child(icons::file_icon(&name, metrics::ICON, cx))
                        .child(name)
                        .into_any_element(),
                );
            }
            let i = first + k;
            let selected = self.selected == Some(i);
            let (icon, state) = match (bp.enabled, muted) {
                (false, _) => ("breakpoint-disabled", "Disabled"),
                (true, true) => ("breakpoint-muted", "Muted"),
                (true, false) => ("breakpoint", "Enabled"),
            };
            rows.push(
                row()
                    .id(("bookmark-breakpoint", k))
                    .debug_selector(move || format!("bookmark-breakpoint-{k}"))
                    .pl(px(28.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .when(!bp.enabled || muted, |d| d.text_color(p.fg_muted))
                    .tooltip(theme::tooltip(crate::locale::text(state)))
                    .child(div().w(px(16.)).flex_none().child(icons::icon(icon, metrics::ICON, cx)))
                    .child(div().flex_none().child(format!("{}", bp.line + 1)))
                    .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(breakpoint_text(bp)))
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        if e.click_count() >= 2 {
                            this.selected = Some(i);
                            this.selected_list = None;
                            this.open(i, window, cx);
                        } else {
                            this.select(i, window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.selected = Some(i);
                            this.menu = Some((i, e.position));
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
        }
        rows
    }

    fn breakpoint_menu(&self, i: usize, at: Point<Pixels>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (path, line) = self.breakpoint_at(i, cx)?;
        let enabled = self.breakpoints.read(cx).in_file(&path).iter().any(|b| b.line == line && b.enabled);
        let rows = [
            ctxpop::Row::item(BP_OPEN, "Jump to Source"),
            ctxpop::Row::item(BP_TOGGLE, "Enabled").active(enabled),
            ctxpop::Row::Sep,
            ctxpop::Row::item(BP_DELETE, "Delete Breakpoint"),
        ];
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "bookmark-breakpoint-menu",
            at,
            &rows,
            move |id| {
                let (panel, path) = (pick.clone(), path.clone());
                Box::new(move |_, window, cx| {
                    panel.update(cx, |this, cx| {
                        this.menu = None;
                        match id {
                            BP_OPEN => this.open(i, window, cx),
                            BP_TOGGLE => this
                                .breakpoints
                                .update(cx, |b, cx| b.update(&path, line, |b| b.enabled = !b.enabled, cx)),
                            _ => this.breakpoints.update(cx, |b, cx| b.remove(&path, line, cx)),
                        }
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }
}

impl Focusable for BookmarksPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BookmarksPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let store = self.store.read(cx);
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let lists_of: Vec<&str> = (0..store.paths.len())
            .map(|i| store.list_of(Mark::Path(i)))
            .chain((0..store.items.len()).map(|k| store.list_of(Mark::Line(k))))
            .collect();
        let rows: Vec<AnyElement> = store
            .paths
            .iter()
            .map(|b| (None, if b.dir { "folder" } else { "file" }.to_owned(), name(&b.path), String::new()))
            .chain(
                store
                    .items
                    .iter()
                    .map(|b| (b.mnemonic, String::new(), b.label(), format!("{}:{}", name(&b.path), b.line + 1))),
            )
            .enumerate()
            .map(|(i, (mnemonic, icon, label, note))| {
                let selected = self.selected == Some(i);
                let is_path = !icon.is_empty();
                let away = self.away(i, cx);
                let lead = match (mnemonic, is_path) {
                    (Some(m), _) => div().w(px(16.)).flex_none().text_color(p.accent).child(m.to_string()),
                    (None, true) => div().w(px(16.)).flex_none().child(icons::icon(
                        if icon == "folder" { "folder" } else { "file" },
                        metrics::ICON,
                        cx,
                    )),
                    (None, false) => {
                        div().w(px(16.)).flex_none().child(icons::icon("toolwindow-bookmarks", metrics::ICON, cx))
                    }
                };
                div()
                    .id(("bookmark-row", i))
                    .debug_selector(move || format!("bookmark-row-{i}"))
                    .w_full()
                    .h(metrics::row())
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .when_some(away, |d, why| {
                        d.text_color(p.fg_muted).tooltip(theme::tooltip(crate::locale::text(why)))
                    })
                    .child(lead)
                    .child(div().flex_1().min_w_0().truncate().child(label))
                    .child(div().flex_none().text_color(p.fg_muted).text_size(metrics::fs_small()).child(note))
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        if e.click_count() >= 2 {
                            this.selected = Some(i);
                            this.selected_list = None;
                            this.open(i, window, cx);
                        } else {
                            this.select(i, window, cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.selected = Some(i);
                            this.menu = Some((i, e.position));
                            cx.notify();
                        }),
                    )
                    .into_any_element()
            })
            .collect();
        let count = store.items.len() + store.paths.len();
        let mut rows: Vec<Option<AnyElement>> = rows.into_iter().map(Some).collect();
        let mut grouped: Vec<AnyElement> = Vec::new();
        for (li, list) in store.lists.iter().enumerate() {
            let mine: Vec<usize> = (0..rows.len()).filter(|&i| lists_of[i] == list.id).collect();
            let folded = self.folded.contains(&list.id);
            let (id, picked) = (list.id.clone(), self.selected_list.as_deref() == Some(list.id.as_str()));
            let (toggle_id, menu_id, chevron_id) = (id.clone(), id.clone(), id.clone());
            grouped.push(
                div()
                    .id(("bookmark-list-head", li))
                    .debug_selector(move || format!("bookmark-list-{li}"))
                    .w_full()
                    .h(metrics::row())
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.))
                    .px(px(8.))
                    .rounded(metrics::control_radius())
                    .cursor_pointer()
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(picked, |d| d.bg(p.selected))
                    .when(!picked, |d| d.hover(|d| d.bg(p.hover)))
                    .child(
                        div()
                            .id(("bookmark-list-fold", li))
                            .debug_selector(move || format!("bookmark-list-fold-{li}"))
                            .child(if folded { "\u{25b8}" } else { "\u{25be}" })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.selected = None;
                                this.selected_list = Some(chevron_id.clone());
                                window.focus(&this.focus, cx);
                                if !this.folded.remove(&chevron_id) {
                                    this.folded.insert(chevron_id.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(format!("{} ({})", list.name, mine.len())))
                    .when(list.id == store.default_list, |d| {
                        d.child(
                            div()
                                .flex_none()
                                .font_weight(FontWeight::NORMAL)
                                .text_color(p.fg_muted)
                                .text_size(metrics::fs_small())
                                .child("default"),
                        )
                    })
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                        this.selected = None;
                        this.selected_list = Some(toggle_id.clone());
                        window.focus(&this.focus, cx);
                        if e.click_count() >= 2 && !this.folded.remove(&toggle_id) {
                            this.folded.insert(toggle_id.clone());
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                            this.selected = None;
                            this.selected_list = Some(menu_id.clone());
                            this.list_menu = Some((menu_id.clone(), e.position));
                            cx.notify();
                        }),
                    )
                    .into_any_element(),
            );
            if !folded {
                grouped.extend(mine.into_iter().filter_map(|i| rows[i].take()));
            }
        }
        let mut rows = grouped;
        rows.extend(self.breakpoint_rows(cx));
        let on_breakpoint = self.menu.filter(|(i, _)| *i >= self.marks(cx));
        let breakpoint_menu = on_breakpoint.and_then(|(i, at)| self.breakpoint_menu(i, at, cx));
        let menu = self.menu.filter(|_| on_breakpoint.is_none()).map(|(i, at)| {
            let (pick, close) = (cx.entity(), cx.entity());
            let line = i >= self.store.read(cx).paths.len();
            let mut rows = vec![ctxpop::Row::item(0, "Jump to Source").when(self.away(i, cx).is_none())];
            if line {
                rows.push(ctxpop::Row::item(2, "Rename\u{2026}").hint("F2"));
            }
            let at_list = self.store.read(cx).list_of(self.mark_of(i, cx)).to_owned();
            let mut lists: Vec<ctxpop::Row> = self
                .store
                .read(cx)
                .lists
                .iter()
                .enumerate()
                .map(|(n, l)| ctxpop::Row::data(MOVE_TO + n, l.name.clone()).when(l.id != at_list))
                .collect();
            lists.push(ctxpop::Row::Sep);
            lists.push(ctxpop::Row::item(MOVE_TO_NEW, "New List\u{2026}"));
            rows.push(ctxpop::Row::Sub { label: "Move to Another List".into(), rows: lists });
            rows.push(ctxpop::Row::Sep);
            rows.push(ctxpop::Row::item(1, "Delete Bookmark"));
            ctxpop::menu(
                "bookmark-menu",
                at,
                &rows,
                move |id| {
                    let panel = pick.clone();
                    Box::new(move |_, window, cx| {
                        panel.update(cx, |this, cx| {
                            this.menu = None;
                            let mark = this.mark_of(i, cx);
                            match id {
                                0 => this.open(i, window, cx),
                                2 => this.rename_selected(window, cx),
                                1 => this.remove(i, cx),
                                MOVE_TO_NEW => {
                                    let store = this.store.clone();
                                    this.ask_new_list(
                                        move |to, cx| store.update(cx, |s, cx| s.move_to_list(mark, to, cx)),
                                        window,
                                        cx,
                                    )
                                }
                                n => {
                                    let to = this.store.read(cx).lists.get(n - MOVE_TO).map(|l| l.id.clone());
                                    if let Some(to) = to {
                                        this.store.update(cx, |s, cx| s.move_to_list(mark, &to, cx));
                                    }
                                }
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let list_menu = self.list_menu.clone().map(|(id, at)| {
            let (pick, close) = (cx.entity(), cx.entity());
            let default = self.store.read(cx).default_list == id;
            let rows = vec![
                ctxpop::Row::item(LIST_NEW, "New List\u{2026}"),
                ctxpop::Row::item(LIST_RENAME, "Rename List\u{2026}").hint("F2"),
                ctxpop::Row::item(LIST_DEFAULT, "Make Default").when(!default),
                ctxpop::Row::Sep,
                ctxpop::Row::item(LIST_DELETE, "Delete List"),
            ];
            ctxpop::menu(
                "bookmark-list-menu",
                at,
                &rows,
                move |what| {
                    let (panel, id) = (pick.clone(), id.clone());
                    Box::new(move |_, window, cx| {
                        panel.update(cx, |this, cx| {
                            this.list_menu = None;
                            match what {
                                LIST_NEW => this.ask_new_list(|_, _| {}, window, cx),
                                LIST_RENAME => this.ask_rename_list(id.clone(), window, cx),
                                LIST_DEFAULT => this.store.update(cx, |s, cx| s.set_default_list(&id, cx)),
                                _ => this.ask_delete_list(id.clone(), window, cx),
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.list_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let options_menu = self.options_menu.map(|at| {
            let rows = [ctxpop::Row::item(0, "Autoscroll to Source").active(self.autoscroll)];
            let (pick, close) = (cx.entity(), cx.entity());
            ctxpop::menu(
                "bookmark-options-menu",
                at,
                &rows,
                move |_| {
                    let panel = pick.clone();
                    Box::new(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            this.options_menu = None;
                            this.toggle_autoscroll(cx)
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.options_menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let options = icons::icon("more", metrics::ICON, cx);
        let options = div()
            .id("bookmarks-options")
            .debug_selector(|| "bookmarks-options".to_owned())
            .size(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .child(options)
            .tooltip(theme::tooltip("Options".to_owned()))
            .on_click(cx.listener(|this, _, window, cx| {
                this.options_menu = Some(window.mouse_position());
                cx.notify()
            }));
        let trash = div()
            .id("bookmarks-remove-all")
            .debug_selector(|| "bookmarks-remove-all".to_owned())
            .size(px(22.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .child(icons::icon("trash", metrics::ICON, cx))
            .tooltip(theme::tooltip("Remove All Bookmarks".to_owned()))
            .on_click(cx.listener(|this, _, window, cx| this.ask_remove_all(window, cx)));
        div()
            .key_context("BookmarksPanel")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &RenameBookmark, window, cx| this.rename_selected(window, cx)))
            .on_action(cx.listener(|this, _: &OpenBookmark, window, cx| {
                if let Some(i) = this.selected {
                    this.open(i, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &BookmarkUp, window, cx| this.step(false, window, cx)))
            .on_action(cx.listener(|this, _: &BookmarkDown, window, cx| this.step(true, window, cx)))
            .on_action(cx.listener(|this, _: &DeleteBookmark, window, cx| {
                if let Some(i) = this.selected {
                    this.remove(i, cx);
                } else if let Some(id) = this.selected_list.clone() {
                    this.ask_delete_list(id, window, cx);
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .h(px(28.))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(px(8.))
                    .child(div().flex_1().text_color(p.fg_muted).child(format!("Bookmarks \u{b7} {count}")))
                    .child(trash)
                    .child(options),
            )
            .child(div().id("bookmark-list").flex_1().min_h_0().overflow_y_scroll().px(px(4.)).children(rows).children(
                (count == 0 && self.store.read(cx).lists.len() == 1).then(|| {
                    div()
                        .id("bookmarks-empty")
                        .p(px(12.))
                        .text_color(p.fg_muted)
                        .child("No bookmarks yet. Toggle a line bookmark with F3")
                }),
            ))
            .children(menu)
            .children(breakpoint_menu)
            .children(list_menu)
            .children(options_menu)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn lines(list: &[Bookmark]) -> Vec<(u32, Option<char>)> {
        list.iter().map(|b| (b.line, b.mnemonic)).collect()
    }

    #[test]
    fn f3_toggles_and_a_mnemonic_belongs_to_one_line() {
        let p = Path::new("/a.rs");
        let list = toggle(Vec::new(), p, 5, "  fn b()  ");
        assert_eq!(list[0].text, "fn b()");
        let list = toggle(list, p, 2, "x");
        assert_eq!(lines(&list), [(2, None), (5, None)]);
        let list = toggle(list, p, 2, "x");
        assert_eq!(lines(&list), [(5, None)]);
        let list = toggle_mnemonic(list, p, 5, "", '1');
        let list = toggle_mnemonic(list, p, 7, "", '1');
        assert_eq!(lines(&list), [(5, None), (7, Some('1'))]);
        let list = toggle_mnemonic(list, p, 7, "", '1');
        assert_eq!(lines(&list), [(5, None)]);
    }
}
