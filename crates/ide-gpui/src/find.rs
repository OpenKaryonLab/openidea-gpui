//! The find and replace bar of the editor (`core/view/FindBar.tsx`, `cm/find.ts`): query with case, word and regex
//! toggles, counter, previous / next, replace, replace all, exclude and preserve case. The matches come from
//! `ide_search`, the matcher of Find in Files, over the whole text; they are painted and marked in the overview ruler.
//! The last search outlives the bar: cmd-G works without it and a new bar starts from it.

use crate::editor::DocView;
use crate::icons;
use crate::lsp;
use crate::theme;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::Button;
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::component::input::{
    BufferPoint, Input, InputEvent, InputState, OverviewRulerDecoration, OverviewRulerDecorationCollection,
    OverviewRulerLane, RangeDecoration, RangeDecorationCollection, RangeDecorationStyle, Textarea, TextareaState,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_search::{SearchContext, SearchQuery, SearchScope};
use std::ops::Range;

actions!(find, [FindInFile, ReplaceInFile]);

pub const MAX_COUNT: usize = 9_999;
const MAX_PAINTED: usize = 2_000;

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Options {
    pub search: String,
    pub replace: String,
    pub case: bool,
    pub word: bool,
    pub regex: bool,
    pub preserve: bool,
    /// Search only in this range ("In Selection").
    pub scope: Option<Range<usize>>,
}

const HISTORY_MAX: usize = 20;

struct Last(Options);

/// Searches that were stepped through, newest last; shared by all editors.
#[derive(Default)]
struct History(Vec<String>);

impl Global for History {}

impl Global for Last {}

pub struct Find {
    pub open: bool,
    pub replace_open: bool,
    query: Entity<TextareaState>,
    replace: Entity<InputState>,
    pub opts: Options,
    pub matches: Vec<Range<usize>>,
    pub excluded: Vec<Range<usize>>,
    pub bad: bool,
    capped: bool,
    seen: Option<(u64, Options, bool)>,
    seen_sel: Option<Range<usize>>,
    serial: u64,
    later: Option<Task<()>>,
    painted_at: (usize, Option<usize>),
    recalled: Option<usize>,
    painted: RangeDecorationCollection,
    framed: RangeDecorationCollection,
    ruler: OverviewRulerDecorationCollection,
    _subscriptions: Vec<Subscription>,
}

impl Find {
    pub fn new(
        state: &Entity<gpui_kit::component::input::EditorState>,
        window: &mut Window,
        cx: &mut Context<DocView>,
    ) -> Self {
        let query = cx.new(|cx| TextareaState::new(window, cx).placeholder("Find"));
        let replace = cx.new(|cx| InputState::new(window, cx).placeholder("Replace"));
        let (painted, framed, ruler) = state.update(cx, |s, cx| {
            (
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_range_decorations_collection(Vec::new(), cx),
                s.create_overview_ruler_decorations_collection(Vec::new(), cx),
            )
        });
        let subscriptions = vec![
            cx.subscribe_in(&query, window, |this: &mut DocView, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    set_search(this, text, cx);
                }
            }),
            cx.subscribe_in(&replace, window, |this: &mut DocView, input, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.find.opts.replace = input.read(cx).value().to_string();
                    remember(this, cx);
                }
            }),
        ];
        Self {
            open: false,
            replace_open: false,
            query,
            replace,
            opts: Options::default(),
            matches: Vec::new(),
            excluded: Vec::new(),
            bad: false,
            capped: false,
            seen: None,
            seen_sel: None,
            serial: 0,
            later: None,
            painted_at: (0, None),
            recalled: None,
            painted,
            framed,
            ruler,
            _subscriptions: subscriptions,
        }
    }

    pub fn query_input(&self) -> &Entity<TextareaState> {
        &self.query
    }

    pub fn replace_input(&self) -> &Entity<InputState> {
        &self.replace
    }

    pub fn painted_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.painted.get_ranges(cx)
    }

    pub fn framed_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.framed.get_ranges(cx)
    }

    pub fn ruler_ranges(&self, cx: &App) -> Vec<Range<usize>> {
        self.ruler.get_ranges(cx)
    }

    pub fn counter(&self, current: Option<usize>) -> String {
        if self.bad {
            "Bad regex".into()
        } else if self.opts.search.is_empty() {
            String::new()
        } else if self.matches.is_empty() {
            "0 results".into()
        } else {
            let at = current.map_or("?".to_owned(), |i| (i + 1).to_string());
            format!("{at}/{}{}", self.matches.len(), if self.capped { "+" } else { "" })
        }
    }
}

/// The search text changed by typing.
pub fn set_search(view: &mut DocView, text: String, cx: &mut Context<DocView>) {
    view.find.opts.search = text;
    remember(view, cx);
    recompute(view, cx);
    reveal_first(view, cx);
}

/// Scrolls the first match at or after the caret into view while the user types; the caret stays.
fn reveal_first(view: &mut DocView, cx: &mut Context<DocView>) {
    let caret = view.state.read(cx).selected_range().start;
    let Some(at) = next_index(&view.find.matches, &(caret..caret)) else { return };
    let start = view.find.matches[at].start;
    view.state.update(cx, |s, cx| {
        let at = s.text().offset_to_position(start);
        let row =
            s.display_map().buffer_pos_to_display_pos(BufferPoint::new(at.line as usize, at.character as usize)).row;
        let (Some(rows), Some(line)) = (s.visible_row_range(), s.line_height()) else { return };
        if !rows.contains(&row) {
            s.set_scroll_y_f64(-(row.saturating_sub(3) as f64) * f64::from(line), cx);
        }
    });
}

fn push_history(search: &str, cx: &mut App) {
    if search.is_empty() {
        return;
    }
    let history = cx.default_global::<History>();
    history.0.retain(|h| h != search);
    history.0.push(search.to_owned());
    if history.0.len() > HISTORY_MAX {
        history.0.remove(0);
    }
}

/// Up / Down in the find field: an older or newer search from the history.
pub fn recall(view: &mut DocView, older: bool, window: &mut Window, cx: &mut Context<DocView>) {
    let entries = cx.default_global::<History>().0.clone();
    let next = match (view.find.recalled, older) {
        (None, true) => entries.len().checked_sub(1),
        (Some(i), true) => i.checked_sub(1).or(Some(0)),
        (Some(i), false) => (i + 1 < entries.len()).then_some(i + 1),
        (None, false) => None,
    };
    view.find.recalled = next;
    if let Some(text) = next.and_then(|i| entries.get(i).cloned()) {
        view.find.query.update(cx, |q, cx| q.set_value(text.clone(), window, cx));
        set_search(view, text, cx);
    }
}

/// "In Selection": limits the search to the selected text, or lifts the limit.
pub fn toggle_selection(view: &mut DocView, cx: &mut Context<DocView>) {
    let sel = view.state.read(cx).selected_range();
    view.find.opts.scope = if view.find.opts.scope.is_some() || sel.is_empty() { None } else { Some(sel) };
    remember(view, cx);
}

fn remember(view: &mut DocView, cx: &mut Context<DocView>) {
    cx.set_global(Last(view.find.opts.clone()));
    cx.notify();
}

fn search_query(o: &Options) -> SearchQuery {
    SearchQuery {
        pattern: o.search.clone(),
        is_regex: o.regex,
        case_sensitive: o.case,
        whole_word: o.word,
        include: Vec::new(),
        exclude: Vec::new(),
        scope: SearchScope::Project,
        max_matches: 0,
        context: SearchContext::Any,
        include_excluded: false,
        skip_large_files: false,
    }
}

/// The non-empty matches of `o` in `text` (capped at [`MAX_COUNT`]) and whether the pattern is a bad regex.
pub fn find_matches(text: &str, o: &Options) -> (Vec<Range<usize>>, bool, bool) {
    if o.search.is_empty() {
        return (Vec::new(), false, false);
    }
    match ide_search::match_ranges(text, &search_query(o)) {
        Ok(found) => {
            let capped = found.len() > MAX_COUNT;
            (found.into_iter().filter(|(a, b)| b > a).take(MAX_COUNT).map(|(a, b)| a..b).collect(), false, capped)
        }
        Err(_) => (Vec::new(), true, false),
    }
}

/// The index of the match to go to from the selection `sel`: the first one at or after its end (not the selected one), else the first.
pub fn next_index(matches: &[Range<usize>], sel: &Range<usize>) -> Option<usize> {
    matches.iter().position(|m| m.start >= sel.end && m != sel).or_else(|| (!matches.is_empty()).then_some(0))
}

/// The last match ending at or before the start of `sel`, else the last.
pub fn previous_index(matches: &[Range<usize>], sel: &Range<usize>) -> Option<usize> {
    matches.iter().rposition(|m| m.end <= sel.start).or_else(|| matches.len().checked_sub(1))
}

fn current(view: &DocView, cx: &App) -> Option<usize> {
    let sel = view.state.read(cx).selected_range();
    view.find.matches.iter().position(|m| *m == sel)
}

fn load_last(view: &mut DocView, cx: &mut Context<DocView>) {
    if let Some(Last(o)) = cx.try_global::<Last>() {
        let scope = view.find.opts.scope.take();
        view.find.opts = Options { scope, ..o.clone() };
    }
}

fn recompute(view: &mut DocView, cx: &mut Context<DocView>) {
    search(view, true, cx);
}

/// Without `forget_excluded` the excluded ranges stay as they are; right after an edit of this view they are not shifted yet.
fn search(view: &mut DocView, forget_excluded: bool, cx: &mut Context<DocView>) {
    view.find.serial += 1;
    view.find.later = None;
    let text = view.state.read(cx).text().to_string();
    let found = find_matches(&text, &view.find.opts);
    apply(view, found, forget_excluded, cx);
}

fn apply(
    view: &mut DocView,
    (mut matches, bad, capped): (Vec<Range<usize>>, bool, bool),
    forget_excluded: bool,
    cx: &mut Context<DocView>,
) {
    // shortcut: the scope is not moved by edits, toggle it again after editing
    if let Some(scope) = &view.find.opts.scope {
        matches.retain(|m| m.start >= scope.start && m.end <= scope.end);
    }
    if forget_excluded {
        view.find.excluded.retain(|x| matches.contains(x));
    }
    (view.find.matches, view.find.bad, view.find.capped) = (matches, bad, capped);
    view.find.seen = Some((view.decor.rev, view.find.opts.clone(), view.find.open));
    paint_ticks(view, cx);
    paint(view, cx);
}

/// After an edit: the search waits for a pause and runs on the background executor; a late answer is dropped.
fn search_later(view: &mut DocView, cx: &mut Context<DocView>) {
    view.find.serial += 1;
    // the kit moves every ruler mark through each edit (about 5 ms for 10 000): the marks come back with the answer
    view.find.ruler.set(Vec::new(), cx);
    let (serial, text, opts, rev) =
        (view.find.serial, view.state.read(cx).text().clone(), view.find.opts.clone(), view.decor.rev);
    view.find.seen = Some((rev, opts.clone(), view.find.open));
    view.find.later = Some(cx.spawn(async move |this, cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(150)).await;
        let found = cx.background_spawn(async move { find_matches(&text.to_string(), &opts) }).await;
        this.update(cx, |view, cx| {
            if view.find.serial == serial {
                apply(view, found, true, cx);
                view.find.seen = Some((rev, view.find.opts.clone(), view.find.open));
            }
        })
        .ok();
    }));
}

fn paint_ticks(view: &mut DocView, cx: &mut Context<DocView>) {
    let p = *theme::palette(cx);
    let f = &view.find;
    let ticks: Vec<_> = if f.open {
        f.matches
            .iter()
            .map(|m| OverviewRulerDecoration::new(m.clone()).with_lane(OverviewRulerLane::Center).with_color(p.warning))
            .collect()
    } else {
        Vec::new()
    };
    view.find.ruler.set(ticks, cx);
}

/// The first painted match and the index of the match that is the selection.
fn window(f: &Find, sel: &Range<usize>) -> (usize, Option<usize>) {
    let i = f.matches.partition_point(|m| m.start < sel.start);
    (i.saturating_sub(MAX_PAINTED / 2), f.matches.get(i).filter(|m| *m == sel).map(|_| i))
}

fn paint(view: &mut DocView, cx: &mut Context<DocView>) {
    let p = *theme::palette(cx);
    let sel = view.state.read(cx).selected_range();
    view.find.painted_at = window(&view.find, &sel);
    let f = &view.find;
    let shown: Vec<_> = if f.open {
        f.matches[f.painted_at.0..].iter().take(MAX_PAINTED).filter(|m| !f.excluded.contains(m)).cloned().collect()
    } else {
        Vec::new()
    };
    let marks = shown
        .iter()
        .map(|m| {
            let color = if *m == sel { p.search_match_current } else { p.search_match };
            RangeDecoration::new(m.clone()).with_style(RangeDecorationStyle::Fill).with_color(color)
        })
        .collect();
    // The pale light-theme fill alone hardly shows on the white page: an outline carries it.
    let frames = shown
        .iter()
        .map(|m| {
            RangeDecoration::new(m.clone()).with_style(RangeDecorationStyle::Frame).with_color(p.search_match_current)
        })
        .collect();
    view.find.painted.set(marks, cx);
    view.find.framed.set(frames, cx);
}

/// Called each frame the editor renders: recomputes only when the text, the options or the bar changed.
pub fn tick(view: &mut DocView, cx: &mut Context<DocView>) {
    let sel = view.state.read(cx).selected_range();
    let key = (view.decor.rev, view.find.opts.clone(), view.find.open);
    if view.find.seen.as_ref() != Some(&key) {
        let edited = view.find.seen.as_ref().is_some_and(|(_, o, open)| *o == key.1 && *open == key.2);
        if view.find.open && edited {
            search_later(view, cx);
        } else if view.find.open {
            recompute(view, cx);
        } else {
            view.find.seen = Some(key);
            paint_ticks(view, cx);
            paint(view, cx);
        }
    } else if view.find.open && view.find.seen_sel != Some(sel.clone()) {
        let (at, current) = window(&view.find, &sel);
        let (painted, painted_current) = view.find.painted_at;
        if current != painted_current || at.abs_diff(painted) > MAX_PAINTED / 4 {
            paint(view, cx);
        }
    }
    view.find.seen_sel = Some(sel);
}

pub fn open(view: &mut DocView, replace: bool, window: &mut Window, cx: &mut Context<DocView>) {
    load_last(view, cx);
    let seed = {
        let s = view.state.read(cx);
        let r = s.selected_range();
        (!r.is_empty() && r.len() <= 200).then(|| s.text().slice(r).to_string())
    };
    if let Some(seed) = seed {
        view.find.opts.search = seed;
    }
    view.find.open = true;
    view.find.replace_open |= replace;
    let (search, replacement) = (view.find.opts.search.clone(), view.find.opts.replace.clone());
    view.find.query.update(cx, |q, cx| {
        q.set_value(search, window, cx);
        q.focus(window, cx);
    });
    view.find.replace.update(cx, |r, cx| r.set_value(replacement, window, cx));
    remember(view, cx);
    recompute(view, cx);
}

pub fn close(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    view.find.open = false;
    view.find.seen = None;
    view.find.later = None;
    paint_ticks(view, cx);
    paint(view, cx);
    view.state.read(cx).focus_handle(cx).focus(window, cx);
    cx.notify();
}

fn select(view: &mut DocView, range: Range<usize>, cx: &mut Context<DocView>) {
    view.state.update(cx, |s, cx| s.set_selected_range(range, cx));
    paint(view, cx);
}

/// Goes to the next or previous match (cmd-G, cmd-shift-G, Enter in the field); works without the bar.
pub fn step(view: &mut DocView, forward: bool, cx: &mut Context<DocView>) {
    if crate::fileusages::step(view, forward, cx) {
        return;
    }
    push_history(&view.find.opts.search.clone(), cx);
    if !view.find.open {
        load_last(view, cx);
        recompute(view, cx);
    }
    let sel = view.state.read(cx).selected_range();
    let at = if forward { next_index(&view.find.matches, &sel) } else { previous_index(&view.find.matches, &sel) };
    if let Some(m) = at.map(|i| view.find.matches[i].clone()) {
        select(view, m, cx);
    }
}

/// Why Replace cannot insert what its field holds, such as a group the expression does not have.
pub fn replacement_error(o: &Options) -> Option<String> {
    if !o.regex || o.search.is_empty() || ide_search::validate_query(&search_query(o)).is_err() {
        return None;
    }
    ide_search::validate_replacement(&search_query(o), &o.replace).err().map(|e| e.message)
}

fn edit_for(view: &DocView, only: Option<&Range<usize>>, cx: &App) -> Vec<(Range<usize>, String)> {
    let rope = view.state.read(cx).text().clone();
    let text = rope.to_string();
    let only: Option<Vec<ide_core::Pos>> = only.map(|r| vec![lsp::pos_at(&rope, r.start)]);
    let o = &view.find.opts;
    let edits = ide_search::replacement_edits(&text, &search_query(o), &o.replace, o.preserve, only.as_deref())
        .unwrap_or_default();
    edits
        .into_iter()
        .map(|e| (lsp::offset_of(&rope, e.range.start)..lsp::offset_of(&rope, e.range.end), e.new_text))
        .filter(|(r, _)| only.is_some() || !view.find.excluded.contains(r))
        .filter(|(r, _)| o.scope.as_ref().is_none_or(|s| r.start >= s.start && r.end <= s.end))
        .collect()
}

pub fn replace_one(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only || view.find.matches.is_empty() {
        return;
    }
    let Some(i) = current(view, cx) else {
        step(view, true, cx);
        return;
    };
    let m = view.find.matches[i].clone();
    let edits = edit_for(view, Some(&m), cx);
    let Some((range, new_text)) = edits.into_iter().next() else { return };
    let after = range.start + new_text.len();
    view.state.update(cx, |s, cx| s.edit_atomic(&[(range, new_text)], &[(after..after, false)], window, cx));
    search(view, false, cx);
    if let Some(next) = next_index(&view.find.matches, &(after..after)) {
        let m = view.find.matches[next].clone();
        select(view, m, cx);
    }
}

pub fn replace_all(view: &mut DocView, window: &mut Window, cx: &mut Context<DocView>) {
    if view.read_only {
        return;
    }
    let edits = edit_for(view, None, cx);
    if edits.is_empty() {
        return;
    }
    let at = view.state.read(cx).cursor();
    view.state.update(cx, |s, cx| s.edit_atomic(&edits, &[(at..at, false)], window, cx));
    recompute(view, cx);
}

pub fn exclude(view: &mut DocView, cx: &mut Context<DocView>) {
    let Some(m) = current(view, cx).map(|i| view.find.matches[i].clone()) else { return };
    match view.find.excluded.iter().position(|x| *x == m) {
        Some(i) => {
            view.find.excluded.remove(i);
        }
        None => view.find.excluded.push(m),
    }
    step(view, true, cx);
}

fn toggle(view: &mut DocView, flip: fn(&mut Options) -> &mut bool, cx: &mut Context<DocView>) {
    let flag = flip(&mut view.find.opts);
    *flag = !*flag;
    remember(view, cx);
}

pub(crate) fn icon_button(id: &'static str, name: &'static str, tip: String, pressed: bool, cx: &App) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(id)
        .size(px(22.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .cursor_pointer()
        .when(pressed, |d| d.bg(p.selected))
        .hover(|d| d.bg(p.toolbar_hover))
        .tooltip(theme::tooltip(tip))
        .child(icons::icon(name, px(16.), cx))
}

fn small_button(id: &'static str, label: &'static str, tip: String, off: bool) -> Button {
    Button::new(id).small().label(label).disabled(off).tooltip(tip)
}

/// The bar, or nothing while it is closed.
pub fn bar(view: &DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    if !view.find.open {
        return None;
    }
    let p = *theme::palette(cx);
    let at = current(view, cx);
    let counter = view.find.counter(at);
    let none = view.find.bad || (!view.find.opts.search.is_empty() && view.find.matches.is_empty());
    let can = !view.find.opts.search.is_empty() && !view.find.bad;
    let has = !view.find.matches.is_empty();
    let o = view.find.opts.clone();
    let excluded = at.is_some_and(|i| view.find.excluded.contains(&view.find.matches[i]));
    let replace_open = view.find.replace_open;
    let lines = o.search.lines().count().max(1);
    let toggles = div()
        .flex()
        .items_center()
        .gap(px(2.))
        .child(
            icon_button("find-case", "case", "Match Case (\u{2325}C)".into(), o.case, cx)
                .on_click(cx.listener(|this, _, _, cx| toggle(this, |o| &mut o.case, cx))),
        )
        .child(
            icon_button("find-word", "word", "Words (\u{2325}W)".into(), o.word, cx)
                .on_click(cx.listener(|this, _, _, cx| toggle(this, |o| &mut o.word, cx))),
        )
        .child(
            icon_button("find-selection", "filter", "In Selection (\u{2325}E)".into(), o.scope.is_some(), cx)
                .on_click(cx.listener(|this, _, _, cx| toggle_selection(this, cx))),
        )
        .child(
            icon_button("find-regex", "regex", "Regex (\u{2325}X)".into(), o.regex, cx)
                .on_click(cx.listener(|this, _, _, cx| toggle(this, |o| &mut o.regex, cx))),
        );
    let first = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.))
        .child(
            icon_button(
                "find-expand",
                if replace_open { "chevron-down" } else { "chevron-right" },
                if replace_open { "Hide Replace" } else { "Show Replace" }.into(),
                false,
                cx,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.find.replace_open = !this.find.replace_open;
                cx.notify();
            })),
        )
        .child(
            div()
                .w(px(300.))
                .min_w(px(160.))
                .when(none, |d| d.border_1().border_color(p.danger).rounded(px(4.)))
                .child(Textarea::new(&view.find.query).small().h(px(24. + 16. * (lines.min(3) - 1) as f32))),
        )
        .child(toggles)
        .child(
            div()
                .min_w(px(48.))
                .px(px(4.))
                .text_size(theme::metrics::fs_small())
                .text_color(if none { p.danger } else { p.fg_subtle })
                .child(counter),
        )
        .child(
            icon_button("find-prev", "arrow-up", "Previous Occurrence (\u{21e7}\u{21a9})".into(), false, cx)
                .on_click(cx.listener(|this, _, _, cx| step(this, false, cx))),
        )
        .child(
            icon_button("find-next", "arrow-down", "Next Occurrence (\u{21a9})".into(), false, cx)
                .on_click(cx.listener(|this, _, _, cx| step(this, true, cx))),
        )
        .child(
            icon_button("find-close", "close", "Close (\u{238b})".into(), false, cx)
                .on_click(cx.listener(|this, _, window, cx| close(this, window, cx))),
        );
    let bad = if replace_open { replacement_error(&o) } else { None };
    let can = can && bad.is_none();
    let second = replace_open.then(|| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .pl(px(26.))
            .child(
                div()
                    .w(px(300.))
                    .min_w(px(160.))
                    .when(bad.is_some(), |d| d.border_1().border_color(p.danger).rounded(px(4.)))
                    .child(
                        Input::new(&view.find.replace).small().suffix(
                            icon_button("find-preserve", "preserve-case", "Preserve Case".into(), o.preserve, cx)
                                .on_click(cx.listener(|this, _, _, cx| toggle(this, |o| &mut o.preserve, cx))),
                        ),
                    ),
            )
            .child(
                small_button("replace-one", "Replace", "Replace (\u{2325}P)".into(), !can || !has)
                    .on_click(cx.listener(|this, _, window, cx| replace_one(this, window, cx))),
            )
            .child(
                small_button("replace-all", "Replace All", "Replace All (\u{2325}A)".into(), !can || !has)
                    .on_click(cx.listener(|this, _, window, cx| replace_all(this, window, cx))),
            )
            .child(
                small_button(
                    "replace-exclude",
                    if excluded { "Include" } else { "Exclude" },
                    format!("{} (\u{2325}L)", if excluded { "Include" } else { "Exclude" }),
                    !can || at.is_none(),
                )
                .on_click(cx.listener(|this, _, _, cx| exclude(this, cx))),
            )
            .children(bad.map(|error| {
                div()
                    .debug_selector(|| "find-replace-error".to_owned())
                    .min_w_0()
                    .truncate()
                    .text_size(theme::metrics::fs_small())
                    .text_color(p.danger)
                    .child(error)
            }))
    });
    Some(
        div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(4.))
            .px(px(8.))
            .py(px(6.))
            .bg(p.elev)
            .border_b_1()
            .border_color(p.border)
            .capture_action(cx.listener(|this, e: &gpui_kit::base::input::Enter, window, cx| {
                if this.find.query.read(cx).focus_handle(cx).is_focused(window) {
                    step(this, !e.shift, cx);
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::IndentInline, window, cx| {
                if this.find.query.read(cx).focus_handle(cx).is_focused(window) {
                    if this.find.replace_open {
                        let replace = this.find.replace.clone();
                        replace.update(cx, |r, cx| r.focus(window, cx));
                    }
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::OutdentInline, window, cx| {
                if this.find.query.read(cx).focus_handle(cx).is_focused(window) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::MoveUp, window, cx| {
                line_step(this, false, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &gpui_kit::base::input::MoveDown, window, cx| {
                line_step(this, true, window, cx);
            }))
            .capture_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                let m = ev.keystroke.modifiers;
                let handled = match ev.keystroke.key.as_str() {
                    "escape" => {
                        close(this, window, cx);
                        true
                    }
                    "enter" if this.find.replace.read(cx).focus_handle(cx).is_focused(window) => {
                        replace_one(this, window, cx);
                        true
                    }
                    "enter" => {
                        step(this, !m.shift, cx);
                        true
                    }
                    "g" if m.platform => {
                        step(this, !m.shift, cx);
                        true
                    }
                    "down" if m.alt && this.find.query.read(cx).focus_handle(cx).is_focused(window) => {
                        recall(this, true, window, cx);
                        true
                    }
                    "e" if m.alt => {
                        toggle_selection(this, cx);
                        true
                    }
                    "c" if m.alt => toggle_key(this, |o| &mut o.case, cx),
                    "w" if m.alt => toggle_key(this, |o| &mut o.word, cx),
                    "x" if m.alt => toggle_key(this, |o| &mut o.regex, cx),
                    "p" if m.alt => {
                        replace_one(this, window, cx);
                        true
                    }
                    "a" if m.alt => {
                        replace_all(this, window, cx);
                        true
                    }
                    "l" if m.alt => {
                        exclude(this, cx);
                        true
                    }
                    _ => false,
                };
                if handled {
                    cx.stop_propagation();
                }
            }))
            .child(first)
            .children(second)
            .into_any_element(),
    )
}

/// Up and Down in a one-line query step through the matches; in a multi-line one they move the caret.
fn line_step(view: &mut DocView, forward: bool, window: &mut Window, cx: &mut Context<DocView>) {
    let query = view.find.query.read(cx);
    if query.focus_handle(cx).is_focused(window) && !query.value().contains('\n') {
        step(view, forward, cx);
        cx.stop_propagation();
    }
}

fn toggle_key(view: &mut DocView, flip: fn(&mut Options) -> &mut bool, cx: &mut Context<DocView>) -> bool {
    toggle(view, flip, cx);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn o(search: &str) -> Options {
        Options { search: search.into(), ..Default::default() }
    }

    #[test]
    fn matches_follow_the_options() {
        let t = "Foo foo food";
        assert_eq!(find_matches(t, &o("foo")).0, vec![0..3, 4..7, 8..11]);
        assert_eq!(find_matches(t, &Options { case: true, ..o("foo") }).0, vec![4..7, 8..11]);
        assert_eq!(find_matches(t, &Options { word: true, ..o("foo") }).0, vec![0..3, 4..7]);
        assert_eq!(find_matches(t, &Options { regex: true, ..o("fo+d") }).0, vec![8..12]);
        assert!(find_matches(t, &Options { regex: true, ..o("(") }).1);
        assert!(find_matches(t, &o("")).0.is_empty());
    }

    #[test]
    fn stepping_wraps_and_skips_the_selected_match() {
        let m = vec![0..3, 4..7, 8..11];
        assert_eq!(next_index(&m, &(4..7)), Some(2));
        assert_eq!(next_index(&m, &(8..11)), Some(0));
        assert_eq!(next_index(&m, &(1..1)), Some(1));
        assert_eq!(previous_index(&m, &(4..7)), Some(0));
        assert_eq!(previous_index(&m, &(0..3)), Some(2));
        assert_eq!(next_index(&[], &(0..0)), None);
    }
}
