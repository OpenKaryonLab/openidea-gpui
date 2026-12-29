//! The diff viewer as an editor tab: the committed text against the working tree, side by side or
//! unified, with word emphasis, collapsed unchanged parts and a jump from change to change. Reading
//! the two sides, diffing and parsing run off the UI thread; an answer that is late is dropped.

use crate::editor::EditorArea;
use crate::git::{Git, Staging, renamed_from};
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{Diff, DiffFile, DiffGutterMarker, DiffLinePosition, DiffMode, DiffSide, DiffState};
use gpui_kit::component::{Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_vcs::ChangeKind;
use ide_workspace::{HistoryEntry, HistoryKind};
use similar::{Algorithm, DiffOp, capture_diff_slices, group_diff_ops};
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

mod imagediff;
mod options;
mod panes;
pub mod review;
mod three;
mod words;
pub(crate) use three::ThreeWay;
pub use words::changed_words;

pub use imagediff::{ImageDiff, ImageMode, Picture, decode_data_url, is_image};
pub use options::{Highlight, Ignore, Options};
use panes::Panes;
pub use review::{Poster, Review, ReviewComment, ReviewPost, ReviewThread, threads_of};

actions!(difftab, [NextChange, PreviousChange]);

const CONTEXT: usize = 3;

/// A unified patch of `rel` that holds the whole file as context: the viewer folds the unchanged
/// parts itself. Lines that differ only in what `ignore` names count as equal.
/// `old_rel` is the earlier name of a renamed file; a rename without a change is a patch of headers only.
pub fn patch(rel: &str, old_rel: Option<&str>, old: &str, new: &str, ignore: Ignore) -> String {
    let from = old_rel.filter(|o| *o != rel).unwrap_or(rel);
    let rename = if from != rel { format!("rename from {from}\nrename to {rel}\n") } else { String::new() };
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
    let keys = |lines: &[&str]| lines.iter().map(|l| ignore.key(l)).collect::<Vec<_>>();
    let ops = capture_diff_slices(Algorithm::Myers, &keys(&a), &keys(&b));
    if ops.iter().all(|op| matches!(op, DiffOp::Equal { .. })) {
        return if rename.is_empty() {
            String::new()
        } else {
            format!("diff --git a/{from} b/{rel}\nsimilarity index 100%\n{rename}")
        };
    }
    let mut out = format!("diff --git a/{from} b/{rel}\n{rename}");
    out.push_str(&if old.is_empty() { "--- /dev/null\n".to_owned() } else { format!("--- a/{from}\n") });
    out.push_str(&if new.is_empty() { "+++ /dev/null\n".to_owned() } else { format!("+++ b/{rel}\n") });
    let line = |out: &mut String, sign: char, text: &str| {
        out.push(sign);
        out.push_str(text.trim_end_matches('\n'));
        out.push('\n');
    };
    for group in group_diff_ops(ops, usize::MAX / 2) {
        let (first, last) = (group.first().unwrap(), group.last().unwrap());
        let (old_range, new_range) =
            (first.old_range().start..last.old_range().end, first.new_range().start..last.new_range().end);
        let start = |range: &std::ops::Range<usize>| if range.is_empty() { range.start } else { range.start + 1 };
        out.push_str(&format!(
            "@@ -{},{} +{},{} @@\n",
            start(&old_range),
            old_range.len(),
            start(&new_range),
            new_range.len()
        ));
        for op in group {
            match op {
                DiffOp::Equal { new_index, len, .. } => {
                    (new_index..new_index + len).for_each(|i| line(&mut out, ' ', b[i]))
                }
                DiffOp::Delete { old_index, old_len, .. } => {
                    (old_index..old_index + old_len).for_each(|i| line(&mut out, '-', a[i]))
                }
                DiffOp::Insert { new_index, new_len, .. } => {
                    (new_index..new_index + new_len).for_each(|i| line(&mut out, '+', b[i]))
                }
                DiffOp::Replace { old_index, old_len, new_index, new_len } => {
                    (old_index..old_index + old_len).for_each(|i| line(&mut out, '-', a[i]));
                    (new_index..new_index + new_len).for_each(|i| line(&mut out, '+', b[i]));
                }
            }
        }
    }
    out
}

/// `base` with the changes `keep` accepts (counted as the marks of [`lane_marks`] are) taken from `to`.
pub fn pick(base: &str, to: &str, keep: impl Fn(usize) -> bool) -> String {
    let (a, b): (Vec<&str>, Vec<&str>) = (base.split_inclusive('\n').collect(), to.split_inclusive('\n').collect());
    let keys = |lines: &[&str]| lines.iter().map(|l| Ignore::None.key(l)).collect::<Vec<_>>();
    let (mut out, mut n) = (String::new(), 0);
    for op in capture_diff_slices(Algorithm::Myers, &keys(&a), &keys(&b)) {
        let (old, new) = (op.old_range(), op.new_range());
        let lines = if matches!(op, DiffOp::Equal { .. }) || !keep(n) { &a[old] } else { &b[new] };
        if !matches!(op, DiffOp::Equal { .. }) {
            n += 1;
        }
        lines.iter().for_each(|l| out.push_str(l));
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarkKind {
    Added,
    Removed,
    Changed,
}

/// A change on the overview lane: where it is in the new text (one-based, `len` lines) and in the old text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mark {
    pub kind: MarkKind,
    pub new_line: usize,
    pub old_line: usize,
    pub len: usize,
    /// Lines of the new text, the height the lane is divided by.
    pub total: usize,
}

/// One change between the two texts: the lines it covers in each (0-based, half-open; one of them may be empty).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hunk {
    pub old: std::ops::Range<usize>,
    pub new: std::ops::Range<usize>,
}

/// The changes in the order [`pick`] and [`lane_marks`] count them.
pub fn hunk_ranges(old: &str, new: &str, ignore: Ignore) -> Vec<Hunk> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
    let keys = |lines: &[&str]| lines.iter().map(|l| ignore.key(l)).collect::<Vec<_>>();
    capture_diff_slices(Algorithm::Myers, &keys(&a), &keys(&b))
        .into_iter()
        .filter(|op| !matches!(op, DiffOp::Equal { .. }))
        .map(|op| Hunk { old: op.old_range(), new: op.new_range() })
        .collect()
}

/// The line of the other side that is level with `line`: of the old text when `to_old`, else of the new one.
/// Inside a change the lines pair up from its top, past the end of the shorter side they stay on its last line.
pub fn level(hunks: &[Hunk], line: usize, to_old: bool) -> usize {
    let mut shift = 0isize;
    for h in hunks {
        let (from, to) = if to_old { (&h.new, &h.old) } else { (&h.old, &h.new) };
        if line < from.start {
            break;
        }
        if line < from.end {
            return to.start + (line - from.start).min(to.len().saturating_sub(1));
        }
        shift += to.len() as isize - from.len() as isize;
    }
    (line as isize + shift).max(0) as usize
}

/// The changes of the file as marks for the 12 px lane next to the viewer.
pub fn lane_marks(old: &str, new: &str, ignore: Ignore) -> Vec<Mark> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.split_inclusive('\n').collect(), new.split_inclusive('\n').collect());
    let keys = |lines: &[&str]| lines.iter().map(|l| ignore.key(l)).collect::<Vec<_>>();
    let total = b.len().max(1);
    capture_diff_slices(Algorithm::Myers, &keys(&a), &keys(&b))
        .into_iter()
        .filter_map(|op| {
            let (kind, old_index, new_index, len) = match op {
                DiffOp::Equal { .. } => return None,
                DiffOp::Insert { old_index, new_index, new_len } => (MarkKind::Added, old_index, new_index, new_len),
                DiffOp::Delete { old_index, new_index, .. } => (MarkKind::Removed, old_index, new_index, 1),
                DiffOp::Replace { old_index, new_index, new_len, .. } => {
                    (MarkKind::Changed, old_index, new_index, new_len)
                }
            };
            Some(Mark { kind, new_line: new_index + 1, old_line: old_index + 1, len, total })
        })
        .collect()
}

/// A file of the change a diff tab walks through: a commit, or the files between two branches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainFile {
    pub path: PathBuf,
    /// The earlier path of a rename.
    pub old: Option<PathBuf>,
}

/// The revisions of the Local History tab: the active row (and the rows selected with it) decide what is diffed.
#[derive(Default)]
pub struct Hist {
    /// The file or folder the history was asked for.
    pub root: PathBuf,
    pub entries: Vec<HistoryEntry>,
    deleted: HashSet<PathBuf>,
    pub active: usize,
    /// Rows selected besides the active one (cmd-click, shift-click): two or more snapshots of a file diff against each other.
    pub extra: BTreeSet<usize>,
    anchor: usize,
    /// Why the right side shows no diff.
    pub note: Option<String>,
    loaded: bool,
    /// Show History for Selection: only the revisions in which these lines were different.
    selection: Option<SelectedLines>,
}

/// The lines Show History for Selection follows, and what they were in each revision listed.
struct SelectedLines {
    /// The text of the editor when it was asked, unsaved edits included.
    text: String,
    /// Zero-based, both ends included.
    lines: (usize, usize),
    /// One per entry: the lines as they were in it, nothing when they did not exist yet.
    blocks: Vec<String>,
}

fn block_of(text: &str, (from, to): (usize, usize)) -> String {
    text.split_inclusive('\n').skip(from).take(to + 1 - from).collect()
}

/// Where lines `from..=to` of the newer text were in the older one: a changed line at either end takes the whole
/// change with it. `None` when they were all added since.
pub fn lines_before(older: &str, newer: &str, (from, to): (usize, usize)) -> Option<(usize, usize)> {
    let hunks = hunk_ranges(older, newer, Ignore::None);
    let map = |line: usize, end: bool| {
        let mut shift = 0isize;
        for h in &hunks {
            if h.new.contains(&line) {
                return if end { h.old.end as isize - 1 } else { h.old.start as isize };
            }
            if h.new.end > line {
                break;
            }
            shift += h.old.len() as isize - h.new.len() as isize;
        }
        line as isize + shift
    };
    let (start, end) = (map(from, false), map(to, true));
    (start <= end && start >= 0).then_some((start as usize, end as usize))
}

/// The revisions, newest first, in which the lines differ from the next newer state, each with the lines as they
/// were: `next` gives the text of a revision. Stops where the lines did not exist yet.
pub async fn block_revisions<E, F: Future<Output = Result<String, E>>>(
    text: &str,
    lines: (usize, usize),
    entries: Vec<HistoryEntry>,
    mut next: impl FnMut(String) -> F,
) -> Result<Vec<(HistoryEntry, String)>, E> {
    let mut out = Vec::new();
    let (mut newer, mut range, mut block) = (text.to_owned(), lines, block_of(text, lines));
    for entry in entries.into_iter().filter(|e| !Hist::is_label(e)) {
        let older = match next(entry.id.clone()).await {
            Ok(text) => text,
            Err(e) if out.is_empty() => return Err(e),
            Err(_) => break,
        };
        let before = lines_before(&older, &newer, range);
        let was = before.map(|r| block_of(&older, r)).unwrap_or_default();
        if !was.lines().eq(block.lines()) {
            out.push((entry, was.clone()));
        }
        let Some(before) = before else { break };
        (newer, range, block) = (older, before, was);
    }
    Ok(out)
}

impl Hist {
    /// The list read again: the revisions selected stay selected, whatever was recorded since.
    fn renew(&mut self, entries: Vec<HistoryEntry>) {
        let old = std::mem::replace(&mut self.entries, entries);
        let row = |i: usize| {
            let was = old.get(i)?;
            // The id is the content's: a revert records the same one again.
            self.entries.iter().position(|e| {
                (&e.id, &e.path.0, e.timestamp_ms, &e.label) == (&was.id, &was.path.0, was.timestamp_ms, &was.label)
            })
        };
        let last = self.entries.len().saturating_sub(1);
        let active = row(self.active);
        self.extra = self.extra.iter().filter_map(|i| row(*i)).filter(|i| Some(*i) != active).collect();
        self.anchor = row(self.anchor).or(active).unwrap_or(0);
        self.active = active.unwrap_or(self.active.min(last));
    }

    fn is_label(e: &HistoryEntry) -> bool {
        e.kind == HistoryKind::Label
    }

    pub fn folder(&self) -> bool {
        self.entries.iter().any(|e| !Self::is_label(e) && e.path.0 != self.root)
    }

    /// The newest snapshot of each file recorded before `at`, a deletion left out: the state at a label.
    fn before(&self, at: f64) -> Vec<&HistoryEntry> {
        let mut seen = HashSet::new();
        self.entries
            .iter()
            .filter(|e| !Self::is_label(e) && e.timestamp_ms < at && seen.insert(e.path.0.clone()))
            .filter(|e| e.label != "Deleted")
            .collect()
    }

    /// The snapshot the row stands for: itself, or for a label of a file its newest one before the label.
    fn snapshot(&self, row: usize) -> Option<&HistoryEntry> {
        let e = self.entries.get(row)?;
        if !Self::is_label(e) {
            return Some(e);
        }
        if self.folder() {
            return None;
        }
        self.before(e.timestamp_ms).into_iter().find(|s| s.path.0 == self.root)
    }

    /// The oldest and the newest of the selected rows when all are snapshots of one file.
    fn range(&self) -> Option<(&HistoryEntry, &HistoryEntry)> {
        let mut picked: Vec<usize> = self.extra.iter().copied().chain([self.active]).collect();
        picked.sort_unstable();
        picked.dedup();
        let snaps: Vec<&HistoryEntry> =
            picked.iter().filter_map(|i| self.entries.get(*i)).filter(|e| !Self::is_label(e)).collect();
        (snaps.len() >= 2 && snaps.iter().all(|e| e.path == snaps[0].path)).then(|| (snaps[snaps.len() - 1], snaps[0]))
    }
}

/// The latest events, newest first; consecutive revisions of one file with the same label count once (typing saves often).
pub fn recent_changes(mut entries: Vec<HistoryEntry>) -> Vec<HistoryEntry> {
    entries.sort_by(|a, b| b.timestamp_ms.total_cmp(&a.timestamp_ms));
    let mut out: Vec<HistoryEntry> = Vec::new();
    for e in entries {
        if out
            .last()
            .is_some_and(|p| !Hist::is_label(p) && !Hist::is_label(&e) && p.path == e.path && p.label == e.label)
        {
            continue;
        }
        out.push(e);
        if out.len() >= 40 {
            break;
        }
    }
    out
}

pub fn recent_label(e: &HistoryEntry, root: &Path) -> String {
    if Hist::is_label(e) {
        return e.label.clone();
    }
    let rel = e.path.0.strip_prefix(root).unwrap_or(&e.path.0).to_string_lossy().into_owned();
    if e.label.is_empty() { rel } else { format!("{rel} \u{2014} {}", e.label) }
}

/// `YYYY-MM-DD HH:MM` in the local zone of a time in milliseconds.
/// A revision as the image diff labels it: a commit by its first eight characters.
/// Stands for the files on disk as the right side of a comparison; no revision can have a space in its name.
pub const WORKING_TREE: &str = "Working Tree";

fn short_rev(rev: &str) -> String {
    if rev.len() > 12 && rev.chars().all(|c| c.is_ascii_hexdigit()) { rev[..8].to_owned() } else { rev.to_owned() }
}

pub fn stamp(ms: f64) -> String {
    stamp_in(ms, &jiff::tz::TimeZone::system())
}

fn stamp_in(ms: f64, zone: &jiff::tz::TimeZone) -> String {
    let Ok(at) = jiff::Timestamp::from_millisecond(ms as i64) else { return String::new() };
    at.to_zoned(zone.clone()).strftime("%Y-%m-%d %H:%M").to_string()
}

type WordMarks = (Vec<std::ops::Range<usize>>, Vec<std::ops::Range<usize>>);

pub struct DiffTab {
    pub history: Option<Hist>,
    three: Option<ThreeWay>,
    three_scroll: UniformListScrollHandle,
    git: Entity<Git>,
    /// The file is on another machine.
    remote: bool,
    workspace: WeakEntity<Workspace>,
    pub path: PathBuf,
    /// The revisions whose difference is shown instead of the working tree: from, to.
    revs: Option<(String, String)>,
    /// The texts of a shelved file, which no revision holds.
    fixed: Option<(String, String)>,
    chain: Vec<ChainFile>,
    at: usize,
    staging: Staging,
    old: Option<PathBuf>,
    rel: String,
    old_rel: Option<String>,
    state: Entity<DiffState>,
    mode: DiffMode,
    options: Options,
    /// The last press found no more changes that way: the next one opens the neighbouring file.
    next_file_on: Option<bool>,
    /// Where the Diff Options menu is open.
    options_at: Option<Point<Pixels>>,
    /// Opened from the Commit window, which the tab names.
    from_commit: bool,
    folded: bool,
    sides: Option<(String, String)>,
    loaded: u64,
    generation: u64,
    loading: bool,
    changed: bool,
    marks: Vec<Mark>,
    /// How often the next / previous change was asked.
    pub jumps: usize,
    error: Option<String>,
    focus: FocusHandle,
    revisions: ScrollHandle,
    task: Option<Task<()>>,
    /// The side-by-side editors of a file of the working tree, once they are mounted.
    panes: Option<Panes>,
    opening: bool,
    sibling_wait: bool,
    base_stale: bool,
    editors: Option<Entity<EditorArea>>,
    /// Keeps the file's tab alive for the diff; when the diff goes, a tab only the diff opened goes with it.
    claim: Option<std::rc::Rc<()>>,
    edit_subs: Vec<Subscription>,
    debounce: Option<Task<()>>,
    seen_edits: u64,
    last_scroll: (f64, f64),
    /// The pane the other one was scrolled to follow, and where it was sent.
    drive: Option<(bool, f64)>,
    hunks: Vec<Hunk>,
    /// The changed words of the old and of the new text, as byte ranges.
    word_marks: WordMarks,
    /// Sides a load read that no diff has landed for yet: an edit's rebuild builds on them, not on the old ones.
    pending: Option<(String, String)>,
    built: u64,
    /// The file and the part of it the shown sides, marks and hunks were diffed for.
    shown_for: Option<(PathBuf, Staging)>,
    /// Counts the diffs that differ from the one shown before: a stage button names the one it was drawn with.
    version: u64,
    /// The pictures of a changed image, shown in place of a text diff.
    images: Option<Entity<ImageDiff>>,
    /// The line to show once the diff is there.
    reveal: Option<(DiffSide, usize)>,
    /// Part of another view, with only the controls that fit there.
    embedded: bool,
    /// The comment threads of a review.
    review: Option<review::Review>,
    _subscriptions: Vec<Subscription>,
}

impl DiffTab {
    pub fn new(git: Entity<Git>, workspace: WeakEntity<Workspace>, path: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::build(git, workspace, vec![ChainFile { path, old: None }], 0, None, false, None, None, cx)
    }

    /// The change of `chain[at]` between revisions `from` and `to`, with the other files of the chain a step away.
    pub fn between(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        chain: Vec<ChainFile>,
        at: usize,
        from: String,
        to: String,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(git, workspace, chain, at, Some((from, to)), false, None, None, cx)
    }

    /// A shelved change of `path`: the text before and after it, read-only like a commit's change.
    pub fn shelved(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        path: PathBuf,
        sides: (String, String),
        cx: &mut Context<Self>,
    ) -> Self {
        Self::texts(git, workspace, path, sides, ("Shelf".to_owned(), "Shelved".to_owned()), cx)
    }

    /// The file whose uncommitted changes this tab shows; `None` for a diff of revisions, texts or a history.
    pub fn local_change(&self) -> Option<&Path> {
        let other = self.revs.is_some()
            || self.fixed.is_some()
            || self.three.is_some()
            || self.history.is_some()
            || self.review.is_some();
        (!other).then_some(self.path.as_path())
    }

    /// Two texts of `path` that no revision holds, read-only, with the names of their sides.
    pub fn texts(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        path: PathBuf,
        sides: (String, String),
        names: (String, String),
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(git, workspace, vec![ChainFile { path, old: None }], 0, Some(names), false, Some(sides), None, cx)
    }

    /// Two files on disk (Compare Directories): the texts read when it opened, read-only.
    pub fn two_files(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        path: PathBuf,
        sides: (String, String),
        cx: &mut Context<Self>,
    ) -> Self {
        let revs = Some(("Left".to_owned(), "Right".to_owned()));
        Self::build(git, workspace, vec![ChainFile { path, old: None }], 0, revs, false, Some(sides), None, cx)
    }

    /// Local History of a file: its revisions on the left, the chosen one against the text on disk.
    pub fn local_history(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::build(git, workspace, vec![ChainFile { path, old: None }], 0, None, true, None, None, cx)
    }

    /// Local History of lines `lines` (zero-based, both ends included) of `text`, the text `path` has in the editor.
    pub fn local_selection_history(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        path: PathBuf,
        text: String,
        lines: (usize, usize),
        cx: &mut Context<Self>,
    ) -> Self {
        let mut tab = Self::build(git, workspace, vec![ChainFile { path, old: None }], 0, None, true, None, None, cx);
        if let Some(hist) = &mut tab.history {
            hist.selection = Some(SelectedLines { text, lines, blocks: Vec::new() });
        }
        tab.load(cx);
        tab
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Shared by the constructors for revision, history and three-way diffs"
    )]
    fn build(
        git: Entity<Git>,
        workspace: WeakEntity<Workspace>,
        chain: Vec<ChainFile>,
        at: usize,
        revs: Option<(String, String)>,
        history: bool,
        fixed: Option<(String, String)>,
        three: Option<ThreeWay>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mode = git.read(cx).mode;
        let options = Options::load(&git.read(cx).backend().dirs.data);
        let state = cx.new(|cx| {
            DiffState::new(Vec::new(), cx)
                .with_mode(mode)
                .with_context_lines(Some(CONTEXT))
                .with_inline_unit(options.highlight.unit())
        });
        let subscriptions = vec![cx.observe(&git, |this, git, cx| {
            if this.revs.is_none() && this.history.is_none() && git.read(cx).revision != this.loaded {
                this.load(cx);
            }
        })];
        let mut tab = Self {
            history: history.then(|| Hist { root: chain[at].path.clone(), ..Hist::default() }),
            remote: git.read(cx).backend().is_remote(),
            git,
            workspace,
            path: chain[at].path.clone(),
            revs,
            fixed,
            three,
            three_scroll: UniformListScrollHandle::new(),
            chain,
            at,
            staging: Staging::All,
            old: None,
            rel: String::new(),
            old_rel: None,
            state,
            mode,
            options,
            options_at: None,
            next_file_on: None,
            from_commit: false,
            folded: true,
            sides: None,
            loaded: u64::MAX,
            generation: 0,
            loading: false,
            changed: false,
            marks: Vec::new(),
            jumps: 0,
            error: None,
            focus: cx.focus_handle(),
            revisions: ScrollHandle::new(),
            task: None,
            panes: None,
            opening: false,
            sibling_wait: false,
            base_stale: false,
            editors: None,
            claim: None,
            edit_subs: Vec::new(),
            debounce: None,
            seen_edits: 0,
            last_scroll: (0., 0.),
            drive: None,
            hunks: Vec::new(),
            word_marks: Default::default(),
            pending: None,
            built: 0,
            shown_for: None,
            version: 0,
            images: None,
            reveal: None,
            embedded: false,
            review: None,
            _subscriptions: subscriptions,
        };
        tab.load(cx);
        tab
    }

    /// The names the shown file has in the repository: now and, after a rename, before.
    fn names(&mut self, cx: &App) {
        let git = self.git.read(cx);
        let status = git.changes.iter().find(|c| c.path.0 == self.path);
        self.old = match &self.revs {
            Some(_) => self.chain[self.at].old.clone(),
            None => status.and_then(renamed_from),
        };
        let rel = |p: &Path| match git.root().and_then(|r| p.strip_prefix(r).ok()) {
            Some(rel) => rel.to_string_lossy().into_owned(),
            None => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        };
        self.rel = match (&self.revs, status) {
            (None, Some(c)) => c.rel_path.clone(),
            _ => rel(&self.path),
        };
        self.old_rel = self.old.as_deref().map(rel);
    }

    /// `old -> new` of a renamed file, else its path.
    /// The two texts the viewer shows.
    pub fn sides(&self) -> Option<&(String, String)> {
        self.sides.as_ref()
    }

    pub fn heading(&self) -> String {
        if let Some(hist) = &self.history {
            return match &hist.selection {
                Some(SelectedLines { lines: (from, to), .. }) => {
                    format!("Local History: {}:{}-{}", self.rel, from + 1, to + 1)
                }
                None => format!("Local History: {}", self.rel),
            };
        }
        match &self.old_rel {
            Some(old) if *old != self.rel => format!("{old} -> {}", self.rel),
            _ => self.rel.clone(),
        }
    }

    pub fn files(&self) -> &[ChainFile] {
        &self.chain
    }

    pub fn file_index(&self) -> usize {
        self.at
    }

    /// Where the shown file is among those of the change, `2/5 files`.
    pub fn file_counter(&self) -> String {
        let (at, count) = ((self.at + 1).to_string(), self.chain.len().to_string());
        crate::locale::messages("{at}/{count} files", &[("at", &at), ("count", &count)])
    }

    pub fn show_file(&mut self, at: usize, cx: &mut Context<Self>) {
        let Some(file) = self.chain.get(at) else { return };
        (self.at, self.path, self.staging) = (at, file.path.clone(), Staging::All);
        self.next_file_on = None;
        self.stop_editing(cx);
        self.load(cx);
    }

    pub fn next_file(&mut self, cx: &mut Context<Self>) {
        self.show_file(self.at + 1, cx);
    }

    pub fn previous_file(&mut self, cx: &mut Context<Self>) {
        if let Some(at) = self.at.checked_sub(1) {
            self.show_file(at, cx);
        }
    }

    pub fn staging(&self) -> Staging {
        self.staging
    }

    pub fn set_staging(&mut self, staging: Staging, cx: &mut Context<Self>) {
        self.staging = staging;
        self.stop_editing(cx);
        self.load(cx);
    }

    /// Whether the file of the working tree has a staged and an unstaged part.
    fn partly_staged(&self, cx: &App) -> bool {
        self.revs.is_none()
            && self.git.read(cx).changes.iter().any(|c| {
                c.path.0 == self.path && c.staged.is_some() && c.unstaged.is_some_and(|k| k != ChangeKind::Untracked)
            })
    }

    /// What a hunk button does here: `Some(false)` stages the change, `Some(true)` unstages it.
    fn index_change(&self, cx: &App) -> Option<bool> {
        if self.revs.is_some() || self.options.ignore != Ignore::None {
            return None;
        }
        let c = self.git.read(cx).changes.iter().find(|c| c.path.0 == self.path)?;
        match self.staging {
            Staging::Unstaged => Some(false),
            Staging::Staged => Some(true),
            Staging::All => match (c.staged, c.unstaged) {
                (None, Some(k)) if k != ChangeKind::Untracked => Some(false),
                (Some(_), None) => Some(true),
                _ => None,
            },
        }
    }

    /// Whether the hunks on screen are of the file and the part of it shown now. A reload of the same file keeps
    /// them, and their buttons, until its diff lands; after a switch to another file or part they wait for its diff.
    fn hunks_current(&self) -> bool {
        self.shown_for.as_ref().is_some_and(|(path, staging)| *path == self.path && *staging == self.staging)
    }

    /// Counts the diffs shown so far that differ from the one before.
    pub fn diff_version(&self) -> u64 {
        self.version
    }

    /// Stages or unstages change `k` of the diff a button was drawn with (`version`). A click during a reload takes
    /// the hunk on screen, and `Git::change_index` checks that the index still holds the side it was diffed against.
    /// When the diff changed after the button was drawn, the hunk under it may be another one: nothing is staged.
    pub fn stage_change(&mut self, k: usize, version: u64, cx: &mut Context<Self>) {
        let (Some(unstage), Some(sides)) = (self.index_change(cx), self.sides.clone()) else { return };
        if !self.hunks_current() {
            return;
        }
        let mut changed = version != self.version;
        if let Some(p) = &self.panes {
            let doc = p.right.read(cx);
            if doc.is_dirty() {
                return self.notice("Save the file to stage a change: only saved text goes to the index.", cx);
            }
            changed |= doc.text(cx) != sides.1;
        }
        if changed {
            return self.notice("The diff changed before the click: the index was left as it is.", cx);
        }
        let path = self.path.clone();
        self.git.update(cx, |g, cx| g.change_index(path, sides, k, unstage, cx));
    }

    fn notice(&self, text: &'static str, cx: &mut Context<Self>) {
        if let Ok(overlay) = self.workspace.update(cx, |w, _| w.overlay().clone()) {
            overlay.update(cx, |o, cx| o.notify(crate::prompt::Level::Info, text, cx));
        }
    }

    /// The change of a file of the working tree, not one between revisions or two texts.
    pub fn shows_local_changes(&self) -> bool {
        self.revs.is_none() && self.history.is_none() && self.three.is_none()
    }

    /// What the tab is called: a diff opened from the Commit window says so.
    pub fn tab_name(&self) -> String {
        match self.from_commit {
            true => crate::locale::message("Commit: {name}", "name", self.title()),
            false => format!("{} (diff)", self.title()),
        }
    }

    pub fn set_from_commit(&mut self, cx: &mut Context<Self>) {
        self.from_commit = true;
        cx.notify();
    }

    pub fn title(&self) -> &str {
        self.path.file_name().and_then(|n| n.to_str()).unwrap_or(&self.rel)
    }

    pub fn state(&self) -> &Entity<DiffState> {
        &self.state
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn ignores_whitespace(&self) -> bool {
        self.options.ignore != Ignore::None
    }

    pub fn marks(&self) -> &[Mark] {
        &self.marks
    }

    /// Scrolls the viewer to what a lane mark stands for.
    pub fn show_mark(&mut self, mark: Mark, cx: &mut Context<Self>) {
        let (side, line) = if mark.kind == MarkKind::Removed {
            (DiffSide::Original, mark.old_line)
        } else {
            (DiffSide::Modified, mark.new_line)
        };
        if self.shown().is_some() {
            self.scroll_to(mark.new_line.saturating_sub(1), cx);
            return;
        }
        let position = DiffLinePosition::new(self.rel.clone(), side, line);
        self.state.update(cx, |s, cx| s.scroll_to_line(position, cx));
    }

    /// Scrolls to one-based `line` of `side`, once the diff is there.
    pub fn show_line(&mut self, side: DiffSide, line: usize, cx: &mut Context<Self>) {
        if self.loading || self.sides.is_none() {
            self.reveal = Some((side, line));
            return;
        }
        // Past the end is the last line.
        let last = self.sides.as_ref().map(|s| if side == DiffSide::Original { &s.0 } else { &s.1 });
        let line = line.min(last.map_or(1, |text| text.lines().count().max(1)));
        let position = DiffLinePosition::new(self.rel.clone(), side, line);
        self.state.update(cx, |s, cx| s.scroll_to_line(position, cx));
    }

    /// Shows the diff as part of another view: one column, and only the controls that fit.
    pub fn embed(&mut self, cx: &mut Context<Self>) {
        self.embedded = true;
        self.set_mode(DiffMode::Unified, cx);
    }

    /// The name the viewer knows the file by, which its line positions carry.
    pub fn name(&self) -> &str {
        &self.rel
    }

    pub fn has_changes(&self) -> bool {
        self.changed
    }

    /// Reads both sides again, then diffs.
    pub fn load(&mut self, cx: &mut Context<Self>) {
        if let Some(t) = self.three.as_ref() {
            self.changed = !t.changes.is_empty();
            self.names(cx);
            return;
        }
        self.generation += 1;
        let generation = self.generation;
        self.loading = true;
        self.names(cx);
        let image = self.history.is_none() && self.fixed.is_none() && is_image(&self.path);
        if !image {
            self.images = None;
        }
        if self.history.is_some() {
            return self.load_history(generation, cx);
        }
        if image {
            return self.load_images(generation, cx);
        }
        let revision = self.git.read(cx).revision;
        let git = self.git.read(cx);
        let read = match &self.revs {
            Some(_) if self.fixed.is_some() => Task::ready(Ok(self.fixed.clone().unwrap_or_default())),
            Some((from, to)) => git.read_rev_sides(self.path.clone(), self.old.clone(), from.clone(), to.clone(), cx),
            None => git.read_sides(self.path.clone(), self.old.clone(), self.staging, cx),
        };
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                this.loaded = revision;
                match result {
                    Ok(mut sides) => {
                        this.error = None;
                        if let Some(p) = &this.panes {
                            sides.1 = p.right.read(cx).text(cx);
                            this.base_stale |=
                                this.pending.as_ref().or(this.sides.as_ref()).is_some_and(|s| s.0 != sides.0);
                        }
                        this.rebuild_with(None, Some(sides), cx);
                    }
                    Err(e) => {
                        this.loading = false;
                        this.error = Some(e.message);
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    /// The two pictures of an image file, for the image diff.
    fn load_images(&mut self, generation: u64, cx: &mut Context<Self>) {
        let revision = self.git.read(cx).revision;
        let labels = match &self.revs {
            Some((from, to)) => (short_rev(from), short_rev(to)),
            None => match self.staging {
                Staging::All => ("HEAD".to_owned(), "Working Tree".to_owned()),
                Staging::Staged => ("HEAD".to_owned(), "Index".to_owned()),
                Staging::Unstaged => ("Index".to_owned(), "Working Tree".to_owned()),
            },
        };
        let read = self.git.read(cx).read_image_sides(
            self.path.clone(),
            self.old.clone(),
            self.revs.clone(),
            self.staging,
            cx,
        );
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                (this.loaded, this.loading) = (revision, false);
                match result {
                    Ok((old, new)) => {
                        this.changed = old.as_ref().map(|o| &o.1) != new.as_ref().map(|n| &n.1);
                        let picture = |side: Option<(ImageFormat, Vec<u8>)>| side.map(|(f, b)| Picture::new(f, b));
                        let (old, new) = (picture(old), picture(new));
                        match &this.images {
                            Some(images) => images.update(cx, |i, cx| i.set_pictures(old, new, cx)),
                            None => {
                                let data = this.git.read(cx).backend().dirs.data.clone();
                                this.images = Some(cx.new(|cx| ImageDiff::new(old, new, labels, data, cx)));
                            }
                        }
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn images(&self) -> Option<&Entity<ImageDiff>> {
        self.images.as_ref()
    }

    fn load_history(&mut self, generation: u64, cx: &mut Context<Self>) {
        let root = self.history.as_ref().map(|h| h.root.clone()).unwrap_or_default();
        let wanted = self.history.as_ref().and_then(|h| h.selection.as_ref()).map(|s| (s.text.clone(), s.lines));
        if let Some((text, lines)) = wanted {
            return self.load_selection_history(root, text, lines, generation, cx);
        }
        let list = self.git.read(cx).read_history(root, cx);
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = list.await;
            this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                match result {
                    Ok(found) => {
                        let hist = this.history.get_or_insert_default();
                        hist.renew(found.entries);
                        hist.deleted = found.deleted.into_iter().map(|p| p.0).collect();
                        hist.loaded = true;
                        this.error = None;
                        this.show_revision(cx);
                    }
                    Err(e) => {
                        this.loading = false;
                        this.error = Some(e.message);
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    fn load_selection_history(
        &mut self,
        path: PathBuf,
        text: String,
        lines: (usize, usize),
        generation: u64,
        cx: &mut Context<Self>,
    ) {
        let read = self.git.read(cx).read_selection_history(path, text, lines, cx);
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                match result {
                    Ok(found) => {
                        let hist = this.history.get_or_insert_default();
                        let (entries, blocks) = found.into_iter().unzip();
                        hist.renew(entries);
                        if let Some(selection) = &mut hist.selection {
                            selection.blocks = blocks;
                        }
                        hist.loaded = true;
                        this.error = None;
                        this.show_revision(cx);
                    }
                    Err(e) => {
                        this.loading = false;
                        this.error = Some(e.message);
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    /// Diffs the snapshot of the active row against the text on disk, or the oldest and newest selected one.
    fn show_revision(&mut self, cx: &mut Context<Self>) {
        let Some(hist) = self.history.as_mut() else { return };
        hist.note = None;
        if let Some(selection) = &hist.selection {
            let picked = || hist.extra.iter().copied().chain([hist.active]);
            let block = |row: Option<usize>| row.and_then(|r| selection.blocks.get(r)).cloned();
            let newer = if hist.extra.is_empty() {
                Some(block_of(&selection.text, selection.lines))
            } else {
                block(picked().min())
            };
            self.loading = false;
            self.sides = block(picked().max()).zip(newer);
            self.changed = false;
            if self.sides.is_some() {
                self.rebuild(cx);
            }
            return cx.notify();
        }
        let pair = hist.range().map(|(old, new)| (new.path.0.clone(), old.id.clone(), Some(new.id.clone())));
        let single = hist.snapshot(hist.active).map(|e| (e.path.0.clone(), e.id.clone(), None));
        let deleted = |path: &Path, hist: &Hist| hist.deleted.contains(path);
        let Some((path, id, newer)) = pair.clone().or(single) else {
            let row = hist.entries.get(hist.active);
            hist.note = Some(match row {
                Some(e) if Hist::is_label(e) => {
                    let n = hist.before(e.timestamp_ms).len();
                    format!("Label '{}' \u{b7} {n} file(s) recorded before it", e.label)
                }
                _ if !hist.extra.is_empty() => "Select revisions of one file to compare them".to_owned(),
                _ => "Select a revision".to_owned(),
            });
            self.sides = None;
            self.changed = false;
            self.loading = false;
            self.state.update(cx, |s, cx| s.set_files(Vec::new(), cx));
            cx.notify();
            return;
        };
        let gone = pair.is_none() && deleted(&path, hist);
        self.path = path.clone();
        self.names(cx);
        self.generation += 1;
        let generation = self.generation;
        let read = self.git.read(cx).read_history_sides(path, id, newer, gone, cx);
        self.loading = true;
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                if generation != this.generation {
                    return;
                }
                match result {
                    Ok(sides) => {
                        this.error = None;
                        this.sides = Some(sides);
                        this.rebuild(cx);
                    }
                    Err(e) => {
                        this.loading = false;
                        this.error = Some(e.message);
                        cx.notify();
                    }
                }
            })
            .ok();
        }));
    }

    /// A click on a row: plain selects it, cmd or ctrl adds or removes it, shift extends from the last plain click.
    pub fn click_revision(&mut self, row: usize, modifiers: Modifiers, cx: &mut Context<Self>) {
        let Some(hist) = self.history.as_mut().filter(|h| row < h.entries.len()) else { return };
        let previous = hist.active;
        if modifiers.shift {
            let (from, to) = (hist.anchor.min(row), hist.anchor.max(row));
            hist.extra = (from..=to).filter(|k| *k != row).collect();
        } else if modifiers.platform || modifiers.control {
            hist.anchor = row;
            if !hist.extra.remove(&row) && previous != row {
                hist.extra.insert(previous);
            }
        } else {
            hist.anchor = row;
            hist.extra.clear();
        }
        hist.active = row;
        self.show_revision(cx);
    }

    /// The arrow keys move through the revisions, with shift selecting them.
    fn history_key(&mut self, event: &KeyDownEvent, window: &Window, cx: &mut Context<Self>) {
        let Some(hist) = self.history.as_ref().filter(|h| !h.entries.is_empty()) else { return };
        let Modifiers { control, alt, platform, .. } = event.keystroke.modifiers;
        if !self.focus.is_focused(window) || control || alt || platform {
            return;
        }
        let last = hist.entries.len() - 1;
        let row = match event.keystroke.key.as_str() {
            "up" => hist.active.saturating_sub(1),
            "down" => (hist.active + 1).min(last),
            "home" => 0,
            "end" => last,
            _ => return,
        };
        cx.stop_propagation();
        if row != hist.active {
            self.revisions.scroll_to_item(row);
            self.click_revision(row, event.keystroke.modifiers, cx);
        }
    }

    pub fn select_revision(&mut self, row: usize, cx: &mut Context<Self>) {
        self.click_revision(row, Modifiers::default(), cx);
    }

    /// What Revert writes back (file, snapshot) and the question to ask first.
    pub fn revert_target(&self) -> Option<(Vec<(PathBuf, String)>, String)> {
        let hist = self.history.as_ref().filter(|h| h.selection.is_none())?;
        let row = hist.entries.get(hist.active)?;
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if Hist::is_label(row) && hist.folder() {
            let files: Vec<_> =
                hist.before(row.timestamp_ms).into_iter().map(|e| (e.path.0.clone(), e.id.clone())).collect();
            let question = format!("Revert {} files under {} to label '{}'?", files.len(), name(&hist.root), row.label);
            return (!files.is_empty()).then_some((files, question));
        }
        let snap = hist.snapshot(hist.active)?;
        let question = if Hist::is_label(row) {
            format!("Revert {} to label '{}'?", name(&snap.path.0), row.label)
        } else {
            format!("Revert {} to the revision from {} ({})?", name(&snap.path.0), stamp(row.timestamp_ms), row.label)
        };
        Some((vec![(snap.path.0.clone(), snap.id.clone())], question))
    }

    pub fn reverts_a_deleted_file(&self) -> bool {
        self.history.as_ref().is_some_and(|h| {
            h.entries.get(h.active).is_some_and(|e| !Hist::is_label(e) && h.deleted.contains(&e.path.0))
        })
    }

    fn revision_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let hist = self.history.as_ref().expect("a history tab");
        let folder = hist.folder();
        div()
            .id("history-list")
            .debug_selector(|| "history-list".to_owned())
            .flex_none()
            .w(px(240.))
            .h_full()
            .overflow_y_scroll()
            .track_scroll(&self.revisions)
            .border_r_1()
            .border_color(p.border)
            .text_size(metrics::fs_small())
            .when(hist.loaded && hist.entries.is_empty(), |d| {
                d.child(div().p_2().text_color(p.fg_muted).child(if hist.selection.is_some() {
                    "No local history for these lines yet"
                } else {
                    "No local history for this path yet"
                }))
            })
            .children(hist.entries.iter().enumerate().map(|(i, e)| {
                let label = Hist::is_label(e);
                let size = if label { String::new() } else { format!(" \u{b7} {} B", e.size) };
                let folder = folder && !label;
                let rel = folder
                    .then(|| e.path.0.strip_prefix(&hist.root).unwrap_or(&e.path.0).to_string_lossy().into_owned());
                let gone = hist.deleted.contains(&e.path.0);
                div()
                    .id(("history-row", i))
                    .debug_selector(move || format!("history-row-{i}"))
                    .h(if folder { px(56.) } else { px(44.) })
                    .px_2()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .when(i == hist.active || hist.extra.contains(&i), |d| d.bg(p.selected))
                    .on_click(
                        cx.listener(move |this, ev: &ClickEvent, _, cx| this.click_revision(i, ev.modifiers(), cx)),
                    )
                    .child(div().truncate().child(e.label.clone()))
                    .children(
                        rel.map(|r| {
                            div().truncate().text_color(if gone { p.fg_muted } else { p.fg_secondary }).child(r)
                        }),
                    )
                    .child(div().truncate().text_color(p.fg_muted).child(format!("{}{size}", stamp(e.timestamp_ms))))
            }))
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.rebuild_with(None, None, cx);
    }

    /// Diffs the two sides on a background thread; `typed` is a newer text of the right side. A newer call drops
    /// what is still running, and the sides, the marks and the hunks change together when the answer lands.
    /// While the editors are on screen a typed text skips the viewer's own file list, which they do not show.
    pub(super) fn rebuild_with(
        &mut self,
        typed: Option<String>,
        loaded: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let loaded = loaded.or_else(|| self.pending.clone());
        let Some((old, current)) = loaded.clone().or_else(|| self.sides.clone()) else { return };
        self.pending = loaded;
        let edit_only = typed.is_some() && self.shown().is_some() && self.pending.is_none();
        let new = typed.unwrap_or(current);
        self.built += 1;
        let Options { ignore, highlight, .. } = self.options;
        let (built, rel, old_rel) = (self.built, self.rel.clone(), self.old_rel.clone());
        let shown_for = (self.path.clone(), self.staging);
        self.loading = true;
        let work = cx.background_spawn(async move {
            let text = if edit_only { String::new() } else { patch(&rel, old_rel.as_deref(), &old, &new, ignore) };
            let files =
                if text.is_empty() { Ok(Vec::new()) } else { DiffFile::parse(&text).map_err(|e| e.to_string()) };
            let hunks = hunk_ranges(&old, &new, ignore);
            let words = words::of_hunks(&old, &new, &hunks, ignore, highlight);
            (files, lane_marks(&old, &new, ignore), hunks, words, (old, new))
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let (files, marks, hunks, words, sides) = work.await;
            this.update(cx, |this, cx| {
                if built != this.built {
                    return;
                }
                this.loading = false;
                match files {
                    Ok(files) => {
                        this.changed = if edit_only { !marks.is_empty() } else { !files.is_empty() };
                        let same = this.sides.as_ref() == Some(&sides)
                            && this.hunks == hunks
                            && this.shown_for.as_ref() == Some(&shown_for);
                        this.version += u64::from(!same);
                        this.shown_for = Some(shown_for);
                        this.marks = marks;
                        this.hunks = hunks;
                        this.word_marks = words;
                        this.sides = Some(sides);
                        this.pending = None;
                        if !edit_only {
                            this.state.update(cx, |s, cx| s.set_files(files, cx));
                        }
                        if let Some((side, line)) = this.reveal.take() {
                            this.show_line(side, line, cx);
                        }
                        this.decorate(cx);
                    }
                    Err(e) => this.error = Some(format!("Cannot show the diff: {e}")),
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn set_mode(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        self.mode = mode;
        self.state.update(cx, |s, cx| s.set_mode(mode, cx));
        if let (Some(editors), Some(p)) = (self.editors.clone(), &self.panes) {
            let (me, doc) = (cx.entity(), (mode == DiffMode::Split).then(|| p.right.clone()));
            editors.update(cx, |a, cx| a.set_diff_doc(&me, doc, cx));
        }
        if self.panes.is_some() {
            self.rebuild(cx);
        }
        cx.notify();
    }

    pub fn set_folded(&mut self, on: bool, cx: &mut Context<Self>) {
        self.folded = on;
        self.state.update(cx, |s, cx| s.set_context_lines(on.then_some(CONTEXT), cx));
        cx.notify();
    }

    fn jump_three(&mut self, next: bool, cx: &mut Context<Self>) -> bool {
        let Some(t) = &mut self.three else { return false };
        if let Some(row) = t.navigate(next) {
            self.three_scroll.scroll_to_item(row, ScrollStrategy::Center);
            cx.notify();
        }
        true
    }

    pub fn next_change(&mut self, cx: &mut Context<Self>) {
        self.step(true, cx);
    }

    pub fn previous_change(&mut self, cx: &mut Context<Self>) {
        self.step(false, cx);
    }

    /// Past the last change of a file the first press says so, and the second one goes on to the next file.
    fn step(&mut self, forward: bool, cx: &mut Context<Self>) {
        self.jumps += 1;
        let pending = self.next_file_on.take();
        let neighbour = if forward { self.at + 1 < self.chain.len() } else { self.at > 0 };
        if self.jump_three(forward, cx) {
            return;
        }
        if neighbour && !self.loading && self.shown().is_none() && !self.state.read(cx).has_change(forward) {
            if pending == Some(forward) {
                return if forward { self.next_file(cx) } else { self.previous_file(cx) };
            }
            self.next_file_on = Some(forward);
            return self.notice(
                match forward {
                    true => "Press again to go to the next file",
                    false => "Press again to go to the previous file",
                },
                cx,
            );
        }
        if !self.jump(forward, cx) {
            self.state.update(cx, |s, cx| if forward { s.next_change(cx) } else { s.previous_change(cx) });
        }
    }

    fn action(
        &self,
        id: &'static str,
        icon: &'static str,
        tip: &'static str,
        cx: &mut Context<Self>,
        run: fn(&mut Self, &mut Context<Self>),
    ) -> impl IntoElement {
        crate::find::icon_button(id, icon, tip.into(), false, cx)
            .debug_selector(move || id.to_owned())
            .on_click(cx.listener(move |this, _, _, cx| run(this, cx)))
    }

    /// The overview lane: one mark per change, as long as the change is of the file, a click shows it.
    fn lane(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let border = p.border;
        div()
            .id("diff-lane")
            .debug_selector(|| "diff-lane".to_owned())
            .relative()
            .flex_none()
            .w(metrics::OVERVIEW_LANE)
            .h_full()
            .border_l_1()
            .border_color(border)
            .children(self.marks.iter().copied().enumerate().map(|(i, m)| {
                let color = match m.kind {
                    MarkKind::Added => p.diff_inserted_stripe,
                    MarkKind::Removed => p.diff_deleted_stripe,
                    MarkKind::Changed => p.diff_modified_stripe,
                };
                let top = (m.new_line - 1) as f32 / m.total as f32;
                div()
                    .id(("diff-lane-mark", i))
                    .debug_selector(move || format!("diff-lane-mark-{i}"))
                    .absolute()
                    .top(relative(top))
                    .left_0()
                    .right_0()
                    .h(relative(m.len as f32 / m.total as f32))
                    .min_h(px(3.))
                    .cursor_pointer()
                    .bg(color)
                    .on_click(cx.listener(move |this, _, _, cx| this.show_mark(m, cx)))
            }))
    }

    /// The files of the change, the shown one marked; a click shows another.
    fn file_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let root = self.git.read(cx).root().map(Path::to_path_buf);
        let name = |path: &Path| match root.as_deref().and_then(|r| path.strip_prefix(r).ok()) {
            Some(rel) => rel.to_string_lossy().into_owned(),
            None => path.to_string_lossy().into_owned(),
        };
        div()
            .id("diff-files")
            .debug_selector(|| "diff-files".to_owned())
            .flex_none()
            .w(px(240.))
            .h_full()
            .overflow_y_scroll()
            .border_r_1()
            .border_color(p.border)
            .text_size(metrics::fs_small())
            .children(self.chain.iter().enumerate().map(|(i, f)| {
                let label = match &f.old {
                    Some(old) if *old != f.path => format!("{} -> {}", name(old), name(&f.path)),
                    _ => name(&f.path),
                };
                div()
                    .id(("diff-file", i))
                    .debug_selector(move || format!("diff-file-{i}"))
                    .h(px(22.))
                    .px_2()
                    .flex()
                    .items_center()
                    .truncate()
                    .cursor_pointer()
                    .hover(|d| d.bg(p.hover))
                    .when(i == self.at, |d| d.bg(p.selected))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_file(i, cx)))
                    .child(label)
            }))
    }

    fn mode_button(
        &self,
        id: &'static str,
        icon: &'static str,
        tip: &'static str,
        mode: DiffMode,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        crate::find::icon_button(id, icon, tip.into(), self.mode == mode, cx)
            .debug_selector(move || id.to_owned())
            .on_click(cx.listener(move |this, _, _, cx| this.set_mode(mode, cx)))
    }
}

impl Focusable for DiffTab {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DiffTab {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(t) = self.three.as_ref() {
            return self.render_three(t, cx);
        }
        let p = *theme::palette(cx);
        if !self.opening
            && self.panes.is_none()
            && self.mode == DiffMode::Split
            && self.editable()
            && self.changed
            && !self.loading
        {
            self.opening = true;
            cx.defer_in(window, |this, window, cx| this.begin_edit(window, cx));
        }
        let panes = self.panes_view(window, cx);
        let (path, workspace) = (self.path.clone(), self.workspace.clone());
        let heading = match (&self.fixed, &self.revs) {
            (Some(_), Some((left, right))) => format!("{} · {left} ↔ {right}", self.heading()),
            _ => self.heading(),
        };
        let partly_staged = self.partly_staged(cx);
        let stage = self.index_change(cx).filter(|_| self.hunks_current());
        let version = self.version;
        let markers: Vec<DiffGutterMarker> = match stage {
            Some(_) => self
                .marks
                .iter()
                .enumerate()
                .map(|(k, m)| {
                    let (side, line) = if m.kind == MarkKind::Removed {
                        (DiffSide::Original, m.old_line)
                    } else {
                        (DiffSide::Modified, m.new_line)
                    };
                    DiffGutterMarker::new(("diff-stage", k), DiffLinePosition::new(self.rel.clone(), side, line))
                })
                .collect(),
            None => Vec::new(),
        };
        let unstage = stage == Some(true);
        let annotations = self.review_annotations(window, cx);
        let on_add = self.on_add_comment(cx);
        let me = cx.entity().downgrade();
        let same = (!self.loading && !self.changed && self.sides.is_some()).then(|| "No differences".to_owned());
        let message =
            self.error.clone().or_else(|| same.clone().filter(|_| self.history.is_none())).filter(|_| panes.is_none());
        let banner = self.error.clone().filter(|_| panes.is_some());
        let history = self.history.is_some();
        let revertible = self.history.as_ref().is_some_and(|h| h.selection.is_none());
        let note = self.history.as_ref().and_then(|h| h.note.clone().or(same));
        let revert_label = if self.reverts_a_deleted_file() { "Restore" } else { "Revert" };
        let images = self.images.clone();
        let text = images.is_none();
        div()
            .key_context("DiffTab")
            .track_focus(&self.focus)
            .when(history, |d| {
                d.on_key_down(cx.listener(|this, event, window, cx| this.history_key(event, window, cx)))
            })
            .on_action(cx.listener(|this, _: &NextChange, _, cx| this.next_change(cx)))
            .on_action(cx.listener(|this, _: &PreviousChange, _, cx| this.previous_change(cx)))
            .on_action(cx.listener(|this, _: &crate::workspace::Save, _, cx| match this.doc().cloned() {
                Some(doc) => doc.update(cx, |d, cx| d.save(cx)),
                None => cx.propagate(),
            }))
            .on_action(cx.listener(|this, _: &crate::workspace::SaveAll, _, cx| {
                if let Some(doc) = this.doc().cloned() {
                    doc.update(cx, |d, cx| d.save(cx));
                }
                cx.propagate();
            }))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .h(px(30.))
                    .px_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .border_b_1()
                    .border_color(p.border)
                    .text_size(metrics::fs_small())
                    .child(self.action("diff-previous", "arrow-up", "Previous Difference", cx, Self::previous_change))
                    .child(self.action("diff-next", "arrow-down", "Next Difference", cx, Self::next_change))
                    .when(self.chain.len() > 1, |d| {
                        d.child(self.action(
                            "diff-previous-file",
                            "chevron-left",
                            "Compare Previous File",
                            cx,
                            Self::previous_file,
                        ))
                        .child(
                            div()
                                .flex_none()
                                .debug_selector(|| "diff-file-counter".to_owned())
                                .text_color(p.fg_muted)
                                .child(self.file_counter()),
                        )
                        .child(self.action(
                            "diff-next-file",
                            "chevron-right",
                            "Compare Next File",
                            cx,
                            Self::next_file,
                        ))
                    })
                    .when(text, |d| {
                        d.child(self.mode_button(
                            "diff-split",
                            "diff-side-by-side",
                            "Side-by-side Viewer",
                            DiffMode::Split,
                            cx,
                        ))
                        .child(self.mode_button(
                            "diff-unified",
                            "diff-unified",
                            "Unified Viewer",
                            DiffMode::Unified,
                            cx,
                        ))
                    })
                    .when(partly_staged, |d| {
                        d.children(
                            [("All", Staging::All), ("Staged", Staging::Staged), ("Unstaged", Staging::Unstaged)].map(
                                |(label, staging)| {
                                    let id = format!("diff-staging-{}", label.to_lowercase());
                                    div()
                                        .debug_selector({
                                            let id = id.clone();
                                            move || id.clone()
                                        })
                                        .child(
                                            Button::new(SharedString::from(id))
                                                .ghost()
                                                .small()
                                                .selected(self.staging == staging)
                                                .label(label)
                                                .on_click(
                                                    cx.listener(move |this, _, _, cx| this.set_staging(staging, cx)),
                                                ),
                                        )
                                },
                            ),
                        )
                    })
                    .when(text, |d| {
                        d.child(
                            crate::find::icon_button(
                                "diff-fold",
                                "collapse-all",
                                "Collapse Unchanged Fragments".into(),
                                self.folded,
                                cx,
                            )
                            .debug_selector(|| "diff-fold".to_owned())
                            .on_click(cx.listener(|this, _, _, cx| this.set_folded(!this.folded, cx))),
                        )
                    })
                    .when(text && !self.embedded, |d| {
                        d.child(
                            crate::find::icon_button(
                                "diff-options",
                                "settings",
                                "Diff Options".into(),
                                self.options_at.is_some(),
                                cx,
                            )
                            .debug_selector(|| "diff-options".to_owned())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.options_at = Some(window.mouse_position());
                                cx.notify();
                            })),
                        )
                    })
                    .child(
                        div()
                            .id("diff-heading")
                            .debug_selector(|| "diff-heading".to_owned())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .px_2()
                            .text_color(p.fg_secondary)
                            .child(heading),
                    )
                    .when(revertible, |d| {
                        d.child(div().debug_selector(|| "history-revert".to_owned()).child(
                            Button::new("history-revert").ghost().small().label(revert_label).on_click(cx.listener(
                                |this, _, window, cx| {
                                    let Some((files, question)) = this.revert_target() else { return };
                                    let (tab, restore) = (cx.weak_entity(), this.reverts_a_deleted_file());
                                    this.workspace
                                        .update(cx, |w, cx| w.confirm_revert(tab, files, question, restore, window, cx))
                                        .ok();
                                },
                            )),
                        ))
                    })
                    .when(self.review().is_some_and(|r| !r.threads().is_empty()), |d| {
                        d.child(self.action("diff-previous-comment", "chevron-up", "Previous Comment", cx, |t, cx| {
                            t.show_comment(false, cx)
                        }))
                        .child(self.action(
                            "diff-next-comment",
                            "chevron-down",
                            "Next Comment",
                            cx,
                            |t, cx| t.show_comment(true, cx),
                        ))
                    })
                    .when(!self.embedded, |d| {
                        d.child(div().debug_selector(|| "diff-open-file".to_owned()).child(
                            Button::new("diff-open-file").ghost().small().label("Open file").on_click(
                                move |_, window, cx| {
                                    let path = path.clone();
                                    workspace.update(cx, |w, cx| w.open_in_project(path, window, cx)).ok();
                                },
                            ),
                        ))
                    }),
            )
            .children(self.options_menu(cx))
            .children(banner.map(|e| div().flex_none().px_2().py_1().text_color(p.danger).child(e)))
            .child(match message {
                Some(text) => div().p_2().text_color(p.fg_muted).child(text).into_any_element(),
                None => div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .children((self.chain.len() > 1 && !history).then(|| self.file_list(cx)))
                    .children(history.then(|| self.revision_list(cx)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .font_features(theme::code_features(false))
                            .flex()
                            .flex_row()
                            .child(match panes {
                                Some(panes) => panes,
                                None => div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .children(note.clone().map(|n| div().p_2().text_color(p.fg_muted).child(n)))
                                    .children(images.clone())
                                    .when(note.is_none() && images.is_none(), |d| {
                                        d.child(
                                            Diff::new(&self.state)
                                                .soft_wrap(self.options.soft_wrap)
                                                .bg(crate::theme::code_background(cx))
                                                .code_size(crate::viewopts::code_size())
                                                .when_some(annotations, |d, (list, render)| {
                                                    d.annotations(list)
                                                        .render_annotation(move |a, w, cx| render(a, w, cx))
                                                })
                                                .when_some(on_add, |d, add| d.on_add_annotation(add))
                                                .gutter_markers(markers)
                                                .render_gutter_marker(move |marker, _, cx| {
                                                    let ElementId::NamedInteger(_, k) = marker.id().clone() else {
                                                        unreachable!()
                                                    };
                                                    let (me, k) = (me.clone(), k as usize);
                                                    let tip = if unstage { "Unstage Change" } else { "Stage Change" };
                                                    crate::find::icon_button(
                                                        "diff-stage",
                                                        if unstage { "minus" } else { "plus" },
                                                        tip.into(),
                                                        false,
                                                        cx,
                                                    )
                                                    .debug_selector(move || format!("diff-stage-{k}"))
                                                    .on_click(
                                                        move |_, _, cx| {
                                                            me.update(cx, |t, cx| t.stage_change(k, version, cx)).ok();
                                                        },
                                                    )
                                                }),
                                        )
                                    })
                                    .into_any_element(),
                            })
                            .child(self.lane(cx)),
                    )
                    .into_any_element(),
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_line_has_a_level_line_on_the_other_side_in_and_out_of_a_change() {
        let hunks = hunk_ranges("a\nb\nc\nd\ne\nf\n", "a\nB1\nB2\nB3\nc\nd\nf\n", Ignore::None);
        assert_eq!(hunks.len(), 2);
        assert_eq!((hunks[0].old.clone(), hunks[0].new.clone()), (1..2, 1..4));
        assert_eq!((hunks[1].old.clone(), hunks[1].new.clone()), (4..5, 6..6));
        let new_of_old = |l| level(&hunks, l, false);
        let old_of_new = |l| level(&hunks, l, true);
        assert_eq!([0, 1, 2, 3].map(new_of_old), [0, 1, 4, 5], "before, in and after a change");
        assert_eq!(new_of_old(4), 6, "a deleted line sits where it was cut out");
        assert_eq!([0, 1, 2, 3, 4, 5, 6].map(old_of_new), [0, 1, 1, 1, 2, 3, 5]);
    }

    #[test]
    fn selected_lines_are_followed_back_through_added_removed_and_changed_lines() {
        let newer = "new\na\nB\nc\nadded\n";
        assert_eq!(lines_before("a\nb\nc\n", newer, (2, 2)), Some((1, 1)), "a line above shifts them");
        assert_eq!(lines_before("a\nb\nc\n", newer, (1, 3)), Some((0, 2)));
        assert_eq!(lines_before("a\nb\nc\n", newer, (4, 4)), None, "added since");
        assert_eq!(lines_before("a\nx\ny\nc\n", "a\nB\nc\n", (1, 1)), Some((1, 2)), "the whole change");
    }

    #[test]
    fn only_revisions_with_other_selected_lines_are_listed() {
        let entry = |id: &str, kind: &str| -> HistoryEntry {
            serde_json::from_value(serde_json::json!({
                "id": id, "path": "/f", "timestampMs": 0., "label": "", "size": 0, "kind": kind,
            }))
            .unwrap()
        };
        let texts = [("3", "top\na\nTWO\n"), ("2", "a\nTWO\n"), ("1", "a\ntwo\n"), ("0", "a\n"), ("x", "never read")];
        let entries = [("l", "label")]
            .into_iter()
            .chain(texts.map(|(id, _)| (id, "snapshot")))
            .map(|(id, kind)| entry(id, kind))
            .collect();
        let read = |id: String| async move {
            assert_ne!(id, "x", "the walk ends where the line did not exist");
            texts.iter().find(|t| t.0 == id).map(|t| t.1.to_owned()).ok_or(())
        };
        let found = futures::executor::block_on(block_revisions("top\na\nnow\n", (2, 2), entries, read)).unwrap();
        let found: Vec<_> = found.iter().map(|(e, block)| (e.id.as_str(), block.as_str())).collect();
        assert_eq!(found, [("3", "TWO\n"), ("1", "two\n"), ("0", "")]);
    }

    #[test]
    fn history_times_show_the_local_zone() {
        let ms = 1_796_532_480_000.0; // 2026-12-06 04:48 UTC
        assert_eq!(stamp_in(ms, &jiff::tz::TimeZone::UTC), "2026-12-06 04:48");
        assert_eq!(stamp_in(ms, &jiff::tz::TimeZone::fixed(jiff::tz::offset(5))), "2026-12-06 09:48");
    }

    #[test]
    fn a_patch_holds_the_whole_file_and_marks_the_changed_lines() {
        let p = patch("f", None, "a\nb\nc\n", "a\nB\nc\nd\n", Ignore::None);
        assert!(p.starts_with("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,3 +1,4 @@\n a\n-b\n+B\n c\n+d\n"), "{p}");
    }

    #[test]
    fn whitespace_only_changes_vanish_when_ignored() {
        assert!(patch("f", None, "a  b\n", "a b\n", Ignore::Whitespace).is_empty());
        assert!(!patch("f", None, "a  b\n", "a b\n", Ignore::None).is_empty());
        assert!(patch("f", None, "  ab \n", "ab\n", Ignore::Trim).is_empty());
        assert!(!patch("f", None, "a  b\n", "a b\n", Ignore::Trim).is_empty(), "blanks inside a line count");
        let p = patch("f", None, "a  b\nc\n", "a b\nc\nd\n", Ignore::Whitespace);
        assert!(p.contains("+d\n") && !p.contains("-a"), "{p}");
    }

    #[test]
    fn the_lane_marks_each_change_where_it_is_in_the_new_text() {
        let m = lane_marks("a\nb\nc\nd\n", "a\nB\nc\nd\ne\n", Ignore::None);
        assert_eq!(
            m,
            [
                Mark { kind: MarkKind::Changed, new_line: 2, old_line: 2, len: 1, total: 5 },
                Mark { kind: MarkKind::Added, new_line: 5, old_line: 5, len: 1, total: 5 },
            ]
        );
        let gone = lane_marks("a\nb\n", "a\n", Ignore::None);
        assert_eq!(gone, [Mark { kind: MarkKind::Removed, new_line: 2, old_line: 2, len: 1, total: 1 }]);
        assert!(lane_marks("a  b\n", "a b\n", Ignore::Whitespace).is_empty());
    }

    #[test]
    fn a_new_file_comes_from_nothing() {
        let p = patch("n", None, "", "x\n", Ignore::None);
        assert!(p.contains("--- /dev/null\n+++ b/n\n@@ -0,0 +1,1 @@\n+x\n"), "{p}");
    }

    #[test]
    fn a_rename_names_both_files_and_a_pure_one_has_no_hunks() {
        let p = patch("new.txt", Some("old.txt"), "a\n", "a\nb\n", Ignore::None);
        assert!(
            p.starts_with(
                "diff --git a/old.txt b/new.txt\nrename from old.txt\nrename to new.txt\n--- a/old.txt\n+++ b/new.txt\n"
            ),
            "{p}"
        );
        let pure = patch("new.txt", Some("old.txt"), "a\n", "a\n", Ignore::None);
        let files = DiffFile::parse(&pure).unwrap();
        assert_eq!(files.len(), 1, "{pure}");
        assert!(patch("same.txt", Some("same.txt"), "a\n", "a\n", Ignore::None).is_empty());
    }

    #[test]
    fn one_change_is_taken_or_left_by_its_number() {
        let (base, to) = ("a\nb\nc\nd\n", "a\nB\nc\nD\n");
        assert_eq!(pick(base, to, |i| i == 0), "a\nB\nc\nd\n");
        assert_eq!(pick(base, to, |i| i == 1), "a\nb\nc\nD\n");
        assert_eq!(pick(base, to, |i| i != 1), "a\nB\nc\nd\n");
        assert_eq!(pick(base, to, |_| true), to);
    }
}
