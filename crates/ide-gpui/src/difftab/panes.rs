//! The side-by-side view of a file of the working tree as two editors: the text it is compared with on the left,
//! read-only, and a second view of the file's own document on the right. They scroll together, line marks and a strip
//! between them show the hunks, and the strip stages one hunk.

use super::{DiffTab, Hunk, level};
use crate::editor::{DocView, EditorArea};
use crate::theme;
use gpui_kit::component::input::{
    Editor, EditorState, GutterDecoration, GutterDecorationCollection, RangeDecoration, RangeDecorationCollection,
    RangeDecorationStyle, RopeExt as _,
};
use gpui_kit::*;
use std::ops::Range;
use std::time::Duration;

const DEBOUNCE: Duration = Duration::from_millis(150);
pub(super) const STRIP: f32 = 44.;

pub(super) struct Panes {
    pub left: Entity<EditorState>,
    pub right: Entity<DocView>,
    left_fill: RangeDecorationCollection,
    right_fill: RangeDecorationCollection,
    left_gutter: GutterDecorationCollection,
    left_braces: crate::decor::BraceMarks,
    _subs: Vec<Subscription>,
}

/// The byte offset every line of `text` starts at, and the end of the text.
pub(super) fn starts(text: &str) -> Vec<usize> {
    let mut v = vec![0];
    v.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    v.push(text.len());
    v
}

fn lh() -> f64 {
    f64::from(f32::from(crate::viewopts::code_line_height()))
}

/// The display row a buffer line starts at: folded lines and wrapped rows above it count.
fn row_of(state: &EditorState, line: usize) -> usize {
    let map = state.display_map();
    if line >= state.text().lines_len() { map.display_row_count() } else { map.buffer_line_to_display_row(line) }
}

/// The buffer line on the first row on screen at scroll offset `y`, and how far into that row the offset is.
fn line_at(state: &EditorState, y: f64) -> (usize, f64) {
    let row = (-y / lh()).max(0.);
    let map = state.display_map();
    let last = map.display_row_count().saturating_sub(1);
    (map.display_row_to_buffer_line((row.floor() as usize).min(last)), row.fract())
}

/// The scroll offset that puts `line` (and `frac` of its row) at the top.
fn y_of(state: &EditorState, line: usize, frac: f64) -> f64 {
    -((row_of(state, line) as f64 + frac) * lh())
}

pub(super) fn span(starts: &[usize], lines: &Range<usize>) -> Range<usize> {
    let at = |l: usize| starts[l.min(starts.len() - 1)];
    at(lines.start)..at(lines.end)
}

impl DiffTab {
    /// The editors, once they are mounted and the viewer is side by side.
    pub(super) fn shown(&self) -> Option<&Panes> {
        self.panes.as_ref().filter(|_| self.mode == gpui_kit::component::diff::DiffMode::Split)
    }

    /// The document the right side edits, while the side-by-side editors are shown.
    pub fn doc(&self) -> Option<&Entity<DocView>> {
        self.shown().map(|p| &p.right)
    }

    /// The read-only editor of the left side, while the side-by-side editors are shown.
    pub fn left(&self) -> Option<&Entity<EditorState>> {
        self.shown().map(|p| &p.left)
    }

    /// The ranges coloured in the left and in the right editor: the changed lines, then their changed words.
    pub fn fills(&self, cx: &App) -> Option<[Vec<Range<usize>>; 2]> {
        self.shown().map(|p| [p.left_fill.get_ranges(cx), p.right_fill.get_ranges(cx)])
    }

    /// The braces marked in the left editor.
    pub fn left_braces(&self, cx: &App) -> Vec<Range<usize>> {
        self.shown().map(|p| p.left_braces.ranges(cx)).unwrap_or_default()
    }

    pub fn hunks(&self) -> &[Hunk] {
        &self.hunks
    }

    /// Whether the right side is the file on disk, so it can be typed into.
    pub fn editable(&self) -> bool {
        self.revs.is_none()
            && self.history.is_none()
            && self.staging != super::Staging::Staged
            && (self.remote || self.path.is_file())
            && !super::is_image(&self.path)
    }

    pub(super) fn stop_editing(&mut self, cx: &mut Context<Self>) {
        if let Some(editors) = self.editors.clone() {
            let me = cx.entity();
            editors.update(cx, |a, cx| a.set_diff_doc(&me, None, cx));
        }
        self.panes = None;
        self.claim = None;
        self.opening = false;
        self.sibling_wait = false;
        self.edit_subs.clear();
        self.debounce = None;
    }

    /// Opens the file's document behind the tabs, then a second view of it for the right pane.
    pub(super) fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let Some(editors) = self.workspace.update(cx, |w, cx| w.open_doc_behind(path, window, cx)).ok() else {
            self.opening = false;
            return;
        };
        self.edit_subs
            .push(cx.observe_in(&editors, window, |this, editors, window, cx| this.attach(editors, window, cx)));
        self.attach(editors, window, cx);
    }

    fn attach(&mut self, editors: Entity<EditorArea>, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.is_some() || self.sibling_wait || self.sides.is_none() {
            return;
        }
        let path = self.path.clone();
        let Some(tab) = editors.read(cx).tabs().iter().find(|t| t.read(cx).path == path).cloned() else { return };
        if self.claim.is_none() {
            self.claim = Some(editors.update(cx, |a, _| a.claim_doc(&tab)));
            self.edit_subs.push(cx.observe_in(&tab, window, move |this, _, window, cx| {
                if let Some(editors) = this.editors.clone() {
                    this.attach(editors, window, cx);
                }
            }));
        }
        self.editors = Some(editors.clone());
        self.sibling_wait = true;
        let Some(claim) = self.claim.clone() else { return };
        let task = editors.update(cx, |a, cx| a.diff_sibling(tab.clone(), &claim, window, cx));
        cx.spawn_in(window, async move |this, cx| {
            let view = task.await;
            this.update_in(cx, |this, window, cx| {
                this.sibling_wait = false;
                if let Some(view) = view {
                    this.mount(view, &tab, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn mount(&mut self, right: Entity<DocView>, tab: &Entity<DocView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((base, _)) = self.sides.clone() else { return };
        let language = tab.read(cx).language.clone();
        let left = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(true)
                .gutter_order(theme::GUTTER_ORDER)
                // The right side has the find bar of its document; the left one the find panel of the editor itself.
                .searchable(true)
                .language(language)
                .default_value(base)
        });
        left.update(cx, |s, cx| s.set_readonly(true, cx));
        let left_fill = left.update(cx, |s, cx| s.create_range_decorations_collection(Vec::new(), cx));
        let left_gutter = left.update(cx, |s, cx| s.create_gutter_decorations_collection(Vec::new(), cx));
        let left_braces = left.update(cx, crate::decor::BraceMarks::new);
        let right_fill =
            right.read(cx).state.clone().update(cx, |s, cx| s.create_range_decorations_collection(Vec::new(), cx));
        self.seen_edits = right.read(cx).edit_count();
        let subs = vec![
            cx.observe(&left, |this, left, cx| {
                if let Some(p) = &mut this.panes {
                    p.left_braces.follow(&left, cx);
                }
                if this.scrolled(cx) {
                    cx.notify();
                }
            }),
            cx.observe(&right, |this, _, cx| this.right_changed(cx)),
        ];
        if let Some(editors) = self.editors.clone() {
            let (me, doc) =
                (cx.entity(), (self.mode == gpui_kit::component::diff::DiffMode::Split).then(|| right.clone()));
            editors.update(cx, |a, cx| a.set_diff_doc(&me, doc, cx));
        }
        self.panes = Some(Panes { left, right, left_fill, right_fill, left_gutter, left_braces, _subs: subs });
        self.last_scroll = (0., 0.);
        self.apply_options(window, cx);
        self.rebuild_from_doc(cx);
    }

    /// Long lines and whitespace of both sides follow the options of the diff, not those of the editor.
    pub(super) fn apply_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.panes else { return };
        let shown = [self.options.soft_wrap, self.options.whitespaces];
        for state in [p.left.clone(), p.right.read(cx).state.clone()] {
            crate::viewopts::own(&state, shown, window, cx);
        }
    }

    fn right_changed(&mut self, cx: &mut Context<Self>) {
        let mut changed = self.scrolled(cx);
        let Some(n) = self.panes.as_ref().map(|p| p.right.read(cx).edit_count()) else { return };
        if n != self.seen_edits {
            self.seen_edits = n;
            changed = true;
            self.debounce = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(DEBOUNCE).await;
                this.update(cx, |this, cx| this.rebuild_from_doc(cx)).ok();
            }));
        }
        if changed {
            cx.notify();
        }
    }

    /// Diffs the text the document holds now against the other side; a newer edit drops what is still running.
    pub(super) fn rebuild_from_doc(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.panes.as_ref().map(|p| p.right.read(cx).text(cx)) else { return };
        self.rebuild_with(Some(text), None, cx);
    }

    /// A pane scrolled for real (not the cursor blinking, nor the other pane settling on the line we sent it to):
    /// the other follows to the line that is level with the first line on screen. Says whether a pane moved.
    fn scrolled(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(p) = &self.panes else { return false };
        let (left, right) = (p.left.clone(), p.right.read(cx).state.clone());
        let (l, r) = (left.read(cx).target_scroll_y_f64(), right.read(cx).target_scroll_y_f64());
        let (mut moved_l, mut moved_r) = ((l - self.last_scroll.0).abs() > 0.5, (r - self.last_scroll.1).abs() > 0.5);
        if let Some((to_left, target)) = self.drive {
            let (v, last, moved) =
                if to_left { (l, self.last_scroll.0, moved_l) } else { (r, self.last_scroll.1, moved_r) };
            if moved {
                if v >= last.min(target) - 0.5 && v <= last.max(target) + 0.5 {
                    if to_left {
                        (self.last_scroll.0, moved_l) = (v, false);
                    } else {
                        (self.last_scroll.1, moved_r) = (v, false);
                    }
                    if (v - target).abs() <= 0.5 {
                        self.drive = None;
                    }
                } else {
                    self.drive = None;
                }
            }
        }
        if !self.options.sync_scroll {
            (self.last_scroll, self.drive) = ((l, r), None);
            return moved_l || moved_r;
        }
        if moved_l {
            let (line, frac) = line_at(left.read(cx), l);
            let y = y_of(right.read(cx), level(&self.hunks, line, false), frac);
            self.last_scroll.0 = l;
            self.drive = Some((false, y));
            right.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
        } else if moved_r {
            let (line, frac) = line_at(right.read(cx), r);
            let y = y_of(left.read(cx), level(&self.hunks, line, true), frac);
            self.last_scroll.1 = r;
            self.drive = Some((true, y));
            left.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
        }
        moved_l || moved_r
    }

    /// Puts `line` of the file (0-based) near the top of both panes.
    pub(super) fn scroll_to(&mut self, line: usize, cx: &mut Context<Self>) -> bool {
        let Some(p) = &self.panes else { return false };
        let right = p.right.read(cx).state.clone();
        let y = y_of(right.read(cx), line.saturating_sub(3), 0.);
        right.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
        if !self.options.sync_scroll {
            let left = p.left.clone();
            let y = y_of(left.read(cx), level(&self.hunks, line, true).saturating_sub(3), 0.);
            left.update(cx, |s, cx| s.set_scroll_y_f64(y, cx));
        }
        true
    }

    /// The next or previous hunk from the line three below the first one on screen, where `scroll_to` puts it.
    pub(super) fn jump(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(p) = self.shown() else { return false };
        let state = p.right.read(cx).state.read(cx);
        let anchor = line_at(state, state.target_scroll_y_f64()).0 + 3;
        let found = if forward {
            self.hunks.iter().find(|h| h.new.start > anchor).or(self.hunks.first())
        } else {
            self.hunks.iter().rev().find(|h| h.new.start < anchor).or(self.hunks.last())
        };
        let Some(line) = found.map(|h| h.new.start) else { return true };
        self.scroll_to(line, cx)
    }

    /// Puts the text of the left side in place of change `k` in the right editor, as one edit Undo takes back.
    /// `version` is the diff the button was drawn with: when it changed since, the hunk may be another one.
    pub fn revert_change(&mut self, k: usize, version: u64, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(p), Some((old, new)), Some(hunk)) = (self.shown(), &self.sides, self.hunks.get(k)) else { return };
        let doc = p.right.clone();
        let current = doc.read(cx).text(cx) == *new && version == self.version;
        if !current || !self.hunks_current() {
            return self.notice("The diff changed before the click: the file was left as it is.", cx);
        }
        let mut range = span(&starts(new), &hunk.new);
        let mut text = old[span(&starts(old), &hunk.old)].to_owned();
        // A side that ends without a line break: the break before the last line comes or goes with it.
        if range.end == new.len() && range.start > 0 && !range.is_empty() && text.is_empty() && !old.ends_with('\n') {
            range.start -= 1;
        } else if range.start == new.len() && !new.is_empty() && !new.ends_with('\n') && !text.is_empty() {
            text.insert(0, '\n');
        }
        doc.update(cx, |d, cx| {
            if d.read_only {
                return;
            }
            d.state.update(cx, |s, cx| {
                s.set_selected_range(range, cx);
                s.replace(text, window, cx);
            });
        });
    }

    /// Colours the changed lines of both editors and marks them in the gutter of the left one.
    pub(super) fn decorate(&mut self, cx: &mut Context<Self>) {
        let (Some(p), Some((old, new))) = (&self.panes, &self.sides) else { return };
        let pal = *theme::palette(cx);
        let (os, ns) = (starts(old), starts(new));
        let fill = |range: Range<usize>, color: Hsla| {
            RangeDecoration::new(range).with_style(RangeDecorationStyle::Fill).with_color(color.opacity(0.22))
        };
        let color = |h: &Hunk| {
            if h.old.is_empty() {
                pal.gutter_added
            } else if h.new.is_empty() {
                pal.gutter_deleted
            } else {
                pal.gutter_modified
            }
        };
        let hunks = &self.hunks;
        // The words lie on the colour of their lines.
        let words = |ranges: &[Range<usize>]| -> Vec<RangeDecoration> {
            ranges.iter().map(|r| fill(r.clone(), pal.gutter_modified)).collect()
        };
        p.left_fill.set(
            hunks
                .iter()
                .filter(|h| !h.old.is_empty())
                .map(|h| fill(span(&os, &h.old), color(h)))
                .chain(words(&self.word_marks.0))
                .collect(),
            cx,
        );
        p.left_gutter.set(
            hunks
                .iter()
                .filter(|h| !h.old.is_empty())
                .map(|h| GutterDecoration::new(span(&os, &h.old)).with_color(color(h)))
                .collect(),
            cx,
        );
        let current = p.right.read(cx).text(cx) == *new;
        p.right_fill.set(
            hunks
                .iter()
                .filter(|h| current && !h.new.is_empty())
                .map(|h| fill(span(&ns, &h.new), color(h)))
                .chain(words(if current { &self.word_marks.1 } else { &[] }))
                .collect(),
            cx,
        );
    }

    /// The editors with the strip between them; `None` while the viewer is not side by side or they are not ready.
    pub(super) fn panes_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if std::mem::take(&mut self.base_stale) {
            let base = self.sides.as_ref().map(|s| s.0.clone())?;
            self.panes.as_ref()?.left.update(cx, |s, cx| s.set_value(base, window, cx));
            self.decorate(cx);
        }
        let p = self.shown()?;
        let pal = *theme::palette(cx);
        let lh = lh() as f32;
        let (lstate, rstate) = (p.left.read(cx), p.right.read(cx).state.read(cx));
        let (ly, ry) = (lstate.scroll_y_f64() as f32, rstate.scroll_y_f64() as f32);
        // Where the right editor starts below the left one: bars above it push its text down.
        let off = f32::from(rstate.input_bounds().origin.y - lstate.input_bounds().origin.y);
        let rows: Vec<_> = self
            .hunks
            .iter()
            .map(|h| {
                let (l, r) = (|n| row_of(lstate, n) as f32 * lh + ly, |n| row_of(rstate, n) as f32 * lh + ry + off);
                (l(h.old.start), l(h.old.end), r(h.new.start), r(h.new.end))
            })
            .collect();
        let unstage = self.index_change(cx).filter(|_| self.hunks_current());
        let version = self.version;
        let revertible = self.hunks_current() && !p.right.read(cx).read_only;
        let me = cx.entity().downgrade();
        let mut bands = Vec::new();
        let mut buttons = Vec::new();
        for (k, (h, (a0, a1, c0, c1))) in self.hunks.iter().zip(rows).enumerate() {
            let color = if h.old.is_empty() {
                pal.gutter_added
            } else if h.new.is_empty() {
                pal.gutter_deleted
            } else {
                pal.gutter_modified
            };
            bands.push((a0, a1.max(a0 + 1.), c0, c1.max(c0 + 1.), color.opacity(0.35)));
            if revertible {
                let me = me.clone();
                buttons.push(
                    div()
                        .id(("diff-revert-at", k))
                        .absolute()
                        .top(px(a0 + (a1 - a0).max(lh) / 2. - 10.))
                        .left(px(1.))
                        .child(
                            crate::find::icon_button("diff-revert", "chevron-right", "Revert Change".into(), false, cx)
                                .debug_selector(move || format!("diff-revert-{k}"))
                                .on_click(move |_, window, cx| {
                                    me.update(cx, |t, cx| t.revert_change(k, version, window, cx)).ok();
                                }),
                        ),
                );
            }
            if let Some(unstage) = unstage {
                let me = me.clone();
                let tip = if unstage { "Unstage Change" } else { "Stage Change" };
                buttons.push(
                    div()
                        .id(("diff-stage-at", k))
                        .absolute()
                        .top(px(c0 + (c1 - c0).max(lh) / 2. - 10.))
                        .left(px(STRIP - 21.))
                        .child(
                            crate::find::icon_button(
                                "diff-stage",
                                if unstage { "minus" } else { "plus" },
                                tip.into(),
                                false,
                                cx,
                            )
                            .debug_selector(move || format!("diff-stage-{k}"))
                            .on_click(move |_, _, cx| {
                                me.update(cx, |t, cx| t.stage_change(k, version, cx)).ok();
                            }),
                        ),
                );
            }
        }
        let strip = div()
            .relative()
            .flex_none()
            .w(px(STRIP))
            .h_full()
            .overflow_hidden()
            .bg(crate::theme::code_background(cx))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        for (a0, a1, c0, c1, color) in bands {
                            let mut path = PathBuilder::fill();
                            path.move_to(point(bounds.left(), bounds.top() + px(a0)));
                            path.line_to(point(bounds.right(), bounds.top() + px(c0)));
                            path.line_to(point(bounds.right(), bounds.top() + px(c1)));
                            path.line_to(point(bounds.left(), bounds.top() + px(a1)));
                            path.close();
                            if let Ok(path) = path.build() {
                                window.paint_path(path, color);
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .children(buttons);
        let editor = |state: &Entity<EditorState>, cx: &App| {
            Editor::new(state)
                .readonly(true)
                .h(relative(1.))
                .bordered(false)
                .text_size(crate::viewopts::code_size())
                .line_height(crate::viewopts::code_line_height())
                .gutter_style(theme::gutter_style(theme::palette(cx)))
        };
        Some(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_row()
                .child(
                    div()
                        .debug_selector(|| "diff-left".to_owned())
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(editor(&p.left, cx)),
                )
                .child(strip)
                .child(
                    div()
                        .debug_selector(|| "diff-editor".to_owned())
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .child(p.right.clone()),
                )
                .into_any_element(),
        )
    }
}
