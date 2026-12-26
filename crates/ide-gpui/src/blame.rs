//! Annotate (git blame) gutter and the inline blame after the caret line, as `blame.ts` and `inlineBlame.ts`:
//! the blame is read for the editor's text (so lines edited since the commit come back uncommitted), 300 ms after
//! the last edit or caret move; lines edited meanwhile are marked uncommitted at once, and nothing is shown or
//! clickable for an uncommitted line.
//!
//! The gutter's context menu has the options of `blame.ts`: Annotate Previous Revision (the text blamed as of the
//! line's commit's parent, so the lines that commit and later ones changed show as not committed yet), Ignore
//! Whitespace (the `vcs.git.annotate.ignoreWhitespace` setting), Show Commit Details and Add to
//! `.git-blame-ignore-revs`.

use crate::backend::{Backend, BackendEvent};
use crate::git::date;
use crate::theme::{self, metrics};
use gpui_kit::component::input::{EditorState, RopeExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{DocId, IdeEvent};
use ide_host::ops::vcs::commands as vcs;
use ide_vcs::{BlameLine, LogQuery};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

actions!(blame, [ToggleAnnotate]);

pub const DEBOUNCE: Duration = Duration::from_millis(300);
const STRIP_WIDTH: f32 = 176.;
const DATE_WIDTH: f32 = 76.;
const MAX_TEXT: usize = 8_000_000;
const ZERO: &str = "0000000000000000000000000000000000000000";

pub fn uncommitted(line: &BlameLine) -> bool {
    line.commit.chars().all(|c| c == '0')
}

fn placeholder() -> BlameLine {
    BlameLine {
        commit: ZERO.into(),
        author: String::new(),
        time_ms: 0.,
        summary: String::new(),
        origin_path: None,
        origin_line: None,
    }
}

/// "3 days ago", the web's `relativeBlameDate`.
pub fn relative_date(time_ms: f64, now_ms: f64) -> String {
    let seconds = ((now_ms - time_ms) / 1000.).max(0.);
    let units = [("year", 365. * 86400.), ("month", 30. * 86400.), ("day", 86400.), ("hour", 3600.), ("minute", 60.)];
    match units.iter().find(|(_, size)| seconds >= *size) {
        Some((name, size)) => {
            let n = (seconds / size).floor() as u64;
            format!("{n} {name}{} ago", if n == 1 { "" } else { "s" })
        }
        None => "now".into(),
    }
}

/// The text after the caret line: `Author, 3 days ago · subject`.
pub fn inline_text(line: &BlameLine, now_ms: f64) -> String {
    if uncommitted(line) {
        return "You, now \u{b7} Uncommitted changes".into();
    }
    let when = relative_date(line.time_ms, now_ms);
    let summary = line.summary.split_whitespace().collect::<Vec<_>>().join(" ");
    format!("{}{} \u{b7} {summary}", line.author, if when.is_empty() { String::new() } else { format!(", {when}") })
}

/// Rows of `lines` after an edit from `start` to `old_end` that now ends at `new_end`: the rows it touched are
/// uncommitted until the next blame arrives.
pub fn shift(lines: &mut Vec<BlameLine>, start: usize, old_end: usize, new_end: usize) {
    if start >= lines.len() {
        return;
    }
    let end = old_end.min(lines.len() - 1);
    lines.splice(start..=end, std::iter::repeat_with(placeholder).take(new_end.saturating_sub(start) + 1));
}

/// `shortAuthorName` of the web with Last Name, its default: an `<email>` part is dropped (it stands in for a
/// missing name) and a bare email's local part is split on delimiters and capitalized.
pub fn short_author(author: &str) -> String {
    let raw = author.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name = raw.clone();
    let mut from_email = false;
    if let (Some(lt), Some(gt), Some(at)) = (name.find('<'), name.find('>'), name.find('@'))
        && lt < at
        && at < gt
    {
        let email = name[lt + 1..gt].trim().to_owned();
        let around = [name[..lt].trim(), name[gt + 1..].trim()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        from_email = around.is_empty();
        name = if around.is_empty() { email } else { around };
    }
    if let Some(at) = name.find('@').filter(|at| *at > 0 && !name.contains(' ')) {
        from_email = true;
        name = name[..at].replace(|c| ".,<>()\":_-".contains(c), " ");
    }
    let Some(last) = name.split_whitespace().last() else { return raw };
    let mut chars = last.chars();
    match chars.next() {
        Some(c) if from_email && c.is_lowercase() => c.to_uppercase().chain(chars).collect(),
        _ => last.to_owned(),
    }
}

struct Popup {
    line: BlameLine,
    at: Point<Pixels>,
}

/// Ids of the gutter menu.
pub mod item {
    pub const CLOSE: usize = 0;
    pub const DETAILS: usize = 1;
    pub const COPY: usize = 2;
    pub const PREVIOUS: usize = 3;
    pub const CURRENT: usize = 4;
    pub const WHITESPACE: usize = 5;
    pub const IGNORE: usize = 6;
}

/// The gutter menu of a committed line: `at_revision` adds the way back to the current one.
pub fn menu_rows(at_revision: bool, ignore_whitespace: bool) -> Vec<crate::ctxpop::Row> {
    use crate::ctxpop::Row;
    vec![
        Row::item(item::DETAILS, "Show Commit Details"),
        Row::item(item::COPY, "Copy Revision Number"),
        Row::Sep,
        Row::item(item::PREVIOUS, "Annotate Previous Revision"),
        Row::item(item::CURRENT, "Annotate Current Revision").when(at_revision),
        Row::Sep,
        Row::item(item::WHITESPACE, "Ignore Whitespace").active(ignore_whitespace),
        Row::item(item::IGNORE, "Add to .git-blame-ignore-revs"),
        Row::Sep,
        Row::item(item::CLOSE, "Close Annotations"),
    ]
}

pub struct Blame {
    path: PathBuf,
    doc: DocId,
    state: Entity<EditorState>,
    backend: Backend,
    pub annotate: bool,
    inline: bool,
    lines: Vec<BlameLine>,
    /// `lines` were read for the text as it is now.
    fresh: bool,
    generation: u64,
    caret: usize,
    timer: Option<Task<()>>,
    popup: Option<Popup>,
    message: HashMap<String, (String, String)>,
    /// The gutter menu: the row it was opened on and where.
    menu: Option<(usize, Point<Pixels>)>,
    /// Annotate Previous Revision: the revision the lines are blamed as of (`None`: HEAD).
    revision: Option<String>,
    /// What the last gutter action said (no previous revision, a failure).
    pub notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl Blame {
    pub fn new(
        path: PathBuf,
        doc: DocId,
        state: Entity<EditorState>,
        backend: Backend,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe(&state, |this, state, cx| {
                let row = state.read(cx).cursor_position().line as usize;
                if row != this.caret {
                    this.caret = row;
                    this.schedule(cx);
                }
                cx.notify();
            }),
            cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| match event {
                BackendEvent::Ide(IdeEvent::SettingsChanged { .. }) => {
                    this.read_settings();
                    this.restart(cx);
                }
                BackendEvent::Saved { doc, result: Ok(()) } if *doc == this.doc => this.restart(cx),
                BackendEvent::Ide(IdeEvent::VcsChanged { .. }) => this.restart(cx),
                _ => {}
            }),
        ];
        let mut this = Self {
            path,
            doc,
            state,
            backend,
            annotate: false,
            inline: false,
            lines: Vec::new(),
            fresh: false,
            generation: 0,
            caret: 0,
            timer: None,
            popup: None,
            message: HashMap::new(),
            menu: None,
            revision: None,
            notice: None,
            _subscriptions: subscriptions,
        };
        this.read_settings();
        this.schedule(cx);
        this
    }

    fn read_settings(&mut self) {
        self.inline = self.backend.effective().vcs.git.inline_blame;
    }

    pub fn inline(&self) -> bool {
        self.inline
    }

    pub fn lines(&self) -> &[BlameLine] {
        &self.lines
    }

    pub fn is_fresh(&self) -> bool {
        self.fresh
    }

    pub fn popup_line(&self) -> Option<&BlameLine> {
        self.popup.as_ref().map(|p| &p.line)
    }

    pub fn toggle_annotate(&mut self, cx: &mut Context<Self>) {
        self.annotate = !self.annotate;
        if !self.annotate && self.revision.take().is_some() {
            self.fresh = false;
        }
        (self.menu, self.notice) = (None, None);
        self.schedule(cx);
        cx.notify();
    }

    /// The revision the annotations are as of; `None` for the current one.
    pub fn revision(&self) -> Option<&str> {
        self.revision.as_deref()
    }

    pub fn menu_open(&self) -> Option<usize> {
        self.menu.map(|(row, _)| row)
    }

    pub fn open_menu(&mut self, row: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.lines.get(row).is_some_and(|l| !uncommitted(l)) {
            self.popup = None;
            self.menu = Some((row, at));
            cx.notify();
        }
    }

    pub fn close_menu(&mut self, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
    }

    fn ignore_whitespace(&self) -> bool {
        self.backend.effective().vcs.git.annotate.ignore_whitespace
    }

    /// Runs the gutter menu item `id` for `row`.
    pub fn run_menu(&mut self, row: usize, id: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(line) = self.lines.get(row).filter(|l| !uncommitted(l)).cloned() else { return cx.notify() };
        match id {
            item::CLOSE => return self.toggle_annotate(cx),
            item::DETAILS => self.open_popup(row, at, cx),
            item::COPY => cx.write_to_clipboard(ClipboardItem::new_string(line.commit)),
            item::PREVIOUS => self.annotate_previous(line.commit, cx),
            item::CURRENT => self.annotate_at(None, cx),
            item::WHITESPACE => self.toggle_ignore_whitespace(cx),
            item::IGNORE => self.ignore_commit(line.commit, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Blames the text as of `revision` (`None`: HEAD).
    pub fn annotate_at(&mut self, revision: Option<String>, cx: &mut Context<Self>) {
        self.revision = revision;
        self.notice = None;
        self.restart(cx);
    }

    /// The annotations as of the parent of `commit`: one step back in the history of the line.
    pub fn annotate_previous(&mut self, commit: String, cx: &mut Context<Self>) {
        let id = commit.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let query = LogQuery { branch: Some(id), limit: 1, ..Default::default() };
            Ok(vcs::vcs_log(&host, &w, None, query).await?.pop().and_then(|c| c.parents.first().cloned()))
        });
        cx.spawn(async move |this, cx| {
            let parent: ide_core::IdeResult<Option<String>> = task.await;
            this.update(cx, |this, cx| match parent {
                Ok(Some(parent)) => this.annotate_at(Some(parent), cx),
                Ok(None) => {
                    this.notice = Some(format!("{} is the first commit of the file", short(&commit)));
                    cx.notify();
                }
                Err(e) => {
                    this.notice = Some(e.message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Flips `vcs.git.annotate.ignoreWhitespace` for the user; every gutter reads the blame again on the settings event.
    pub fn toggle_ignore_whitespace(&mut self, cx: &mut Context<Self>) {
        let on = !self.ignore_whitespace();
        self.backend
            .call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Global;
                let key = "vcs.git.annotate.ignoreWhitespace".into();
                ide_host::ops::project::settings_set(&host, &w, Global, key, on.to_string()).map(drop)
            })
            .detach();
    }

    /// Add to .git-blame-ignore-revs: annotate skips the commit from now on (the host says the repository changed).
    pub fn ignore_commit(&mut self, commit: String, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            vcs::vcs_ignore_blame_revision(&host, &w, path, commit).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.notice = Some(e.message);
                }
                this.restart(cx);
            })
            .ok();
        })
        .detach();
    }

    /// An edit: the touched rows are uncommitted at once and the blame is read again after the debounce.
    pub fn edited(&mut self, start: usize, old_end: usize, new_end: usize, cx: &mut Context<Self>) {
        shift(&mut self.lines, start, old_end, new_end);
        self.fresh = false;
        self.popup = None;
        self.schedule(cx);
    }

    fn restart(&mut self, cx: &mut Context<Self>) {
        self.fresh = false;
        self.schedule(cx);
        cx.notify();
    }

    fn wanted(&self) -> bool {
        self.annotate || self.inline
    }

    /// The caret moved in a text that is already blamed: nothing to ask. Otherwise ask after the debounce.
    fn schedule(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        if !self.wanted() || self.fresh {
            self.timer = None;
            return;
        }
        let generation = self.generation;
        self.timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update(cx, |this, cx| this.refresh(generation, cx)).ok();
        }));
    }

    fn refresh(&mut self, generation: u64, cx: &mut Context<Self>) {
        if generation != self.generation || !self.wanted() {
            return;
        }
        let text = self.state.read(cx).text().to_string();
        if text.len() > MAX_TEXT {
            return;
        }
        let path = self.path.clone();
        let revision = self.revision.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let at = revision.clone().unwrap_or_else(|| "HEAD".into());
            // A file reached through a symlink has the history of the file it leads to.
            let linked = vcs::vcs_linked_file_has_history(&host, &w, path.clone()).await.unwrap_or(false);
            if !linked && vcs::vcs_file_at(&host, &w, path.clone(), Some(at)).await?.is_none() {
                return Ok(Vec::new());
            }
            vcs::vcs_blame(&host, &w, path, Some(text), revision).await
        });
        cx.spawn(async move |this, cx| {
            let lines = task.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.lines = lines;
                    this.fresh = true;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn open_popup(&mut self, line: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(found) = self.lines.get(line).filter(|l| !uncommitted(l)).cloned() else { return };
        let commit = found.commit.clone();
        self.popup = Some(Popup { line: found, at });
        if !self.message.contains_key(&commit) {
            let id = commit.clone();
            let task = self.backend.call(cx, move |host, w| async move {
                vcs::vcs_log(&host, &w, None, LogQuery { branch: Some(id), limit: 1, ..Default::default() }).await
            });
            cx.spawn(async move |this, cx| {
                if let Some(c) = task.await.ok().and_then(|mut v| v.pop()) {
                    this.update(cx, |this, cx| {
                        if this.message.len() >= 100 {
                            this.message.clear();
                        }
                        this.message.insert(commit, (format!("{} <{}>", c.author, c.email), c.message));
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
        }
        cx.notify();
    }

    pub fn close_popup(&mut self, cx: &mut Context<Self>) {
        self.popup = None;
        cx.notify();
    }

    pub fn popup_message(&self) -> Option<&str> {
        self.popup.as_ref().and_then(|p| self.message.get(&p.line.commit)).map(|m| m.1.as_str())
    }

    fn rows(&self, cx: &App) -> Vec<(usize, Pixels)> {
        let s = self.state.read(cx);
        let Some(rows) = s.visible_row_range() else { return Vec::new() };
        let top = s.input_bounds().origin.y;
        rows.filter_map(|row| {
            let at = s.text().line_start_offset(row);
            s.range_to_bounds(&(at..at)).map(|b| (row, b.top() - top))
        })
        .collect()
    }

    /// The annotate column left of the editor; `None` when annotate is off.
    pub fn strip(this: &Entity<Self>, cx: &App) -> Option<AnyElement> {
        let me = this.read(cx);
        if !me.annotate {
            return None;
        }
        let p = *theme::palette(cx);
        let authors: Vec<&str> = {
            let mut a: Vec<&str> = me.lines.iter().filter(|l| !uncommitted(l)).map(|l| l.author.as_str()).collect();
            a.sort_unstable();
            a.dedup();
            a
        };
        let cells: Vec<AnyElement> = me
            .rows(cx)
            .into_iter()
            .filter_map(|(row, y)| {
                let line = me.lines.get(row).filter(|l| !uncommitted(l))?;
                let tint = authors
                    .iter()
                    .position(|a| *a == line.author)
                    .map_or(p.accent, |i| crate::git::lane_color(i, &p))
                    .opacity(0.22);
                let entity = this.clone();
                Some(
                    div()
                        .id(("blame-row", row))
                        .absolute()
                        .top(y)
                        .left_0()
                        .w_full()
                        .h(crate::viewopts::code_line_height())
                        .px(px(6.))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(6.))
                        .bg(tint)
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_secondary)
                        .cursor_pointer()
                        .child(div().w(px(DATE_WIDTH)).flex_none().child(date(line.time_ms)))
                        .child(div().flex_1().truncate().child(short_author(&line.author)))
                        .on_mouse_down(MouseButton::Left, {
                            let entity = entity.clone();
                            move |e, _, cx| entity.update(cx, |b, cx| b.open_popup(row, e.position, cx))
                        })
                        .on_mouse_down(MouseButton::Right, move |e, _, cx| {
                            cx.stop_propagation();
                            entity.update(cx, |b, cx| b.open_menu(row, e.position, cx));
                        })
                        .into_any_element(),
                )
            })
            .collect();
        Some(
            div()
                .id("blame-strip")
                .relative()
                .flex_none()
                .w(px(STRIP_WIDTH))
                .h_full()
                .overflow_hidden()
                .bg(p.island)
                .border_r_1()
                .border_color(p.border_gutter)
                .children(cells)
                .children(me.badge(this, cx))
                .into_any_element(),
        )
    }
}

impl Blame {
    /// The foot of the strip: the revision the annotations are as of (a click returns to the current one), or the
    /// notice of the last gutter action.
    fn badge(&self, this: &Entity<Self>, cx: &App) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let text = match (&self.notice, &self.revision) {
            (Some(notice), _) => notice.clone(),
            (None, Some(rev)) => format!("Annotated at {} \u{b7} back to current", short(rev)),
            (None, None) => return None,
        };
        let entity = this.clone();
        Some(
            div()
                .id("blame-badge")
                .debug_selector(|| "blame-badge".to_owned())
                .absolute()
                .bottom_0()
                .left_0()
                .w_full()
                .px(px(6.))
                .py(px(2.))
                .bg(p.island)
                .border_t_1()
                .border_color(p.border_gutter)
                .text_size(metrics::fs_small())
                .text_color(p.fg_secondary)
                .truncate()
                .cursor_pointer()
                .tooltip(theme::tooltip(text.clone()))
                .child(text)
                .on_click(move |_, _, cx| entity.update(cx, |b, cx| b.annotate_at(None, cx)))
                .into_any_element(),
        )
    }
}

fn short(id: &str) -> String {
    id.chars().take(8).collect()
}

impl Render for Blame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |d| d.as_millis() as f64);
        let me = cx.entity();
        let inline = (self.inline && self.fresh && self.popup.is_none())
            .then(|| {
                let line = self.lines.get(self.caret)?;
                let s = self.state.read(cx);
                let end = s.text().line_end_offset(self.caret);
                let b = s.range_to_bounds(&(end..end))?;
                let selection = s.selected_range();
                if !selection.is_empty()
                    && s.text().offset_to_position(selection.start).line
                        != s.text().offset_to_position(selection.end).line
                {
                    return None;
                }
                let text = inline_text(line, now);
                let clickable = !uncommitted(line);
                let caret = self.caret;
                let entity = me.clone();
                let label = div()
                    .id("inline-blame")
                    .px(px(12.))
                    .h(crate::viewopts::code_line_height())
                    .flex()
                    .items_center()
                    .whitespace_nowrap()
                    .text_color(p.inlay_fg)
                    .when(clickable, |d| {
                        d.cursor_pointer().on_mouse_down(MouseButton::Left, move |e, _, cx| {
                            cx.stop_propagation();
                            entity.update(cx, |b, cx| b.open_popup(caret, e.position, cx));
                        })
                    })
                    .child(text);
                Some(deferred(anchored().position(point(b.right(), b.top())).child(label)).with_priority(1))
            })
            .flatten();
        let popup = self.popup.as_ref().map(|popup| {
            let (who, message) = self
                .message
                .get(&popup.line.commit)
                .cloned()
                .unwrap_or_else(|| (popup.line.author.clone(), popup.line.summary.clone()));
            let hash = popup.line.commit.clone();
            let copy = hash.clone();
            let close = me.clone();
            let body = div()
                .id("blame-popup")
                .debug_selector(|| "blame-popup".to_owned())
                .w(px(360.))
                .p(px(10.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .on_mouse_down_out(move |_, _, cx| {
                    close.update(cx, |b, cx| b.close_popup(cx));
                })
                .child(div().font_weight(FontWeight::SEMIBOLD).child(who))
                .child(div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(date(popup.line.time_ms)))
                .child(div().whitespace_normal().child(message.trim_end().to_owned()))
                .child(
                    div()
                        .id("blame-hash")
                        .cursor_pointer()
                        .text_color(p.link)
                        .child(hash.chars().take(12).collect::<String>())
                        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))),
                );
            deferred(
                anchored()
                    .position(popup.at)
                    .snap_to_window_with_margin(px(8.))
                    .child(crate::ctxpop::frame(vec![body.into_any_element()], cx)),
            )
            .with_priority(3)
        });
        let menu = self.menu.map(|(row, at)| {
            let rows = menu_rows(self.revision.is_some(), self.ignore_whitespace());
            let (pick_me, close_me) = (me.clone(), me.clone());
            let pick = move |id: usize| -> crate::ctxpop::Pick {
                let me = pick_me.clone();
                Box::new(move |_, _, cx| me.update(cx, |b, cx| b.run_menu(row, id, at, cx)))
            };
            let close = move |_: &mut Window, cx: &mut App| close_me.update(cx, |b, cx| b.close_menu(cx));
            crate::ctxpop::menu("blame-menu", at, &rows, pick, close, cx).into_any_element()
        });
        div().children(inline).children(popup).children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::{inline_text, placeholder, relative_date, shift, short_author, uncommitted};
    use ide_vcs::BlameLine;

    fn line(commit: &str) -> BlameLine {
        BlameLine {
            commit: commit.into(),
            author: "Ada".into(),
            time_ms: 0.,
            summary: "fix  it".into(),
            origin_path: None,
            origin_line: None,
        }
    }

    #[test]
    fn dates_are_relative_like_the_web() {
        let day = 86_400_000.;
        assert_eq!(relative_date(0., 3. * day), "3 days ago");
        assert_eq!(relative_date(0., day), "1 day ago");
        assert_eq!(relative_date(0., 30_000.), "now");
        assert_eq!(relative_date(0., 400. * day), "1 year ago");
    }

    #[test]
    fn authors_are_shortened_as_the_web_does_with_last_name() {
        assert_eq!(short_author("Test User"), "User");
        assert_eq!(short_author("vasya.pupkin@example.com"), "Pupkin");
        assert_eq!(short_author("Vasya <vasya.pupkin@example.com> Pupkin"), "Pupkin");
        assert_eq!(short_author("Ada <ada@example.com>"), "Ada");
        assert_eq!(short_author("<x@y.z>"), "X");
        assert_eq!(short_author("Tester"), "Tester");
    }

    #[test]
    fn the_inline_text_and_dirty_rows() {
        assert_eq!(inline_text(&line("abc"), 3. * 86_400_000.), "Ada, 3 days ago \u{b7} fix it");
        assert_eq!(inline_text(&placeholder(), 0.), "You, now \u{b7} Uncommitted changes");
        let mut lines = vec![line("a"), line("b"), line("c")];
        shift(&mut lines, 1, 1, 2);
        assert_eq!(lines.len(), 4);
        assert!(!uncommitted(&lines[0]) && uncommitted(&lines[1]) && uncommitted(&lines[2]) && !uncommitted(&lines[3]));
        shift(&mut lines, 0, 2, 0);
        assert_eq!(lines.len(), 2);
    }
}
