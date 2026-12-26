//! Review comment threads of a pull request in the diff tab (`features/github/diff/reviewDiff.tsx`): each thread
//! shows beneath its line, an outdated one (its line is gone from the diff) under the file header; a thread takes a
//! reply, and the add button beside a line starts a new comment there. Posting is up to the owner of the review (the
//! Pull Requests window, or the plugin that opened the diff), which hands the threads back once it has them.

use super::DiffTab;
use crate::theme::{self, metrics};
use gpui_kit::component::Disableable as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::diff::{DiffAnnotation, DiffLinePosition, DiffLineRange, DiffSide};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewComment {
    pub id: u64,
    pub author: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ReviewThread {
    /// The id of the first comment, which replies answer.
    pub id: u64,
    /// Relative to the repository root, as the diff's file.
    pub path: String,
    /// One-based line of the current diff; none when the thread is outdated.
    pub line: Option<u32>,
    pub original_line: Option<u32>,
    pub side: DiffSide,
    /// The first line of a comment on several; `line` is the last.
    pub start: Option<u32>,
    pub comments: Vec<ReviewComment>,
    pub can_reply: bool,
    pub can_resolve: bool,
    pub resolved: bool,
}

/// The review comments as threads: each reply joins the thread of the comment it answers, in order.
pub fn threads_of(comments: &[ide_github::PrReviewComment]) -> Vec<ReviewThread> {
    let mut threads: Vec<ReviewThread> = Vec::new();
    let mut root_of: HashMap<u64, u64> = HashMap::new();
    for c in comments {
        let comment = ReviewComment {
            id: c.id,
            author: c.author.clone(),
            body: c.body.clone(),
            created_at: c.created_at.clone(),
        };
        let root = c.in_reply_to.map(|r| root_of.get(&r).copied().unwrap_or(r));
        match root.and_then(|r| threads.iter_mut().find(|t| t.id == r)) {
            Some(thread) => {
                root_of.insert(c.id, thread.id);
                thread.comments.push(comment);
            }
            None => {
                root_of.insert(c.id, c.id);
                threads.push(ReviewThread {
                    id: c.id,
                    path: c.path.clone(),
                    line: c.line,
                    original_line: c.original_line,
                    side: if c.side.eq_ignore_ascii_case("LEFT") { DiffSide::Original } else { DiffSide::Modified },
                    start: None,
                    comments: vec![comment],
                    can_reply: true,
                    can_resolve: false,
                    resolved: false,
                });
            }
        }
    }
    threads
}

/// What the review asks its owner to post.
#[derive(Clone, Debug, PartialEq)]
pub enum ReviewPost {
    Reply {
        to: u64,
        body: String,
    },
    /// On the lines from `start` to `line`.
    New {
        path: String,
        start: u32,
        line: u32,
        side: DiffSide,
        body: String,
    },
    Resolve {
        thread: u64,
        resolved: bool,
    },
}

pub type Poster = Rc<dyn Fn(ReviewPost, &mut App) -> Task<IdeResult<()>>>;

type AnnotationRenderer = Rc<dyn Fn(&DiffAnnotation, &mut Window, &mut App) -> AnyElement>;

pub struct Review {
    threads: Vec<ReviewThread>,
    post: Poster,
    replies: HashMap<u64, Entity<InputState>>,
    draft: Option<Draft>,
    can_comment: bool,
    /// The thread Next and Previous Comment went to.
    visited: Option<u64>,
    posting: bool,
    error: Option<String>,
}

/// A new comment being written beneath a line.
struct Draft {
    at: DiffLinePosition,
    /// The first line it is about.
    start: u32,
    input: Option<Entity<InputState>>,
}

impl Review {
    pub fn threads(&self) -> &[ReviewThread] {
        &self.threads
    }

    pub fn draft(&self) -> Option<&DiffLinePosition> {
        self.draft.as_ref().map(|d| &d.at)
    }

    pub fn is_posting(&self) -> bool {
        self.posting
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
}

/// What one annotation shows, copied for the renderer.
#[derive(Clone)]
enum Note {
    Thread(ReviewThread, Option<Entity<InputState>>),
    Outdated(Vec<ReviewThread>),
    Draft(Option<Entity<InputState>>),
}

impl DiffTab {
    /// Shows `threads` in the diff and lets it post replies and new comments through `post`.
    pub fn set_review(&mut self, threads: Vec<ReviewThread>, post: Poster, cx: &mut Context<Self>) {
        self.review = Some(Review {
            threads,
            post,
            replies: HashMap::new(),
            draft: None,
            can_comment: true,
            visited: None,
            posting: false,
            error: None,
        });
        cx.notify();
    }

    pub fn set_review_threads(&mut self, threads: Vec<ReviewThread>, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            review.replies.retain(|id, _| threads.iter().any(|t| t.id == *id));
            review.threads = threads;
            cx.notify();
        }
    }

    /// Whether lines take new comments.
    pub fn set_can_comment(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            review.can_comment = on;
            cx.notify();
        }
    }

    /// Whether a comment or a reply was written and not posted.
    pub fn has_unsent_comment(&self, cx: &App) -> bool {
        let Some(review) = &self.review else { return false };
        let draft = review.draft.as_ref().and_then(|d| d.input.as_ref());
        draft.into_iter().chain(review.replies.values()).any(|i| !i.read(cx).value().trim().is_empty())
    }

    /// Next Comment and Previous Comment: scrolls to the thread after or before the last one shown, round the end.
    pub fn show_comment(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(review) = self.review.as_mut() else { return };
        let mut threads: Vec<_> = review.threads.iter().filter_map(|t| Some((t.line?, t.id, t.side))).collect();
        threads.sort_by_key(|t| t.0);
        let last = threads.iter().position(|t| Some(t.1) == review.visited);
        let next = match (last, forward) {
            (None, true) => 0,
            (None, false) => threads.len().saturating_sub(1),
            (Some(i), true) => (i + 1) % threads.len(),
            (Some(i), false) => (i + threads.len() - 1) % threads.len(),
        };
        let Some((line, id, side)) = threads.get(next).copied() else { return };
        review.visited = Some(id);
        self.show_line(side, line as usize, cx);
        cx.notify();
    }

    pub fn set_resolved(&mut self, thread: u64, resolved: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.send(ReviewPost::Resolve { thread, resolved }, None, window, cx);
    }

    pub fn review(&self) -> Option<&Review> {
        self.review.as_ref()
    }

    /// Starts a new comment beneath `line`; its field appears with the next frame.
    pub fn start_comment(&mut self, line: DiffLinePosition, cx: &mut Context<Self>) {
        let start = line.line() as u32;
        self.start_comment_from(start, line, cx);
    }

    /// Starts a new comment on the lines from `start` to `at`. Text already written moves along.
    pub fn start_comment_from(&mut self, start: u32, at: DiffLinePosition, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            let written = review.draft.take().and_then(|d| d.input);
            let input = written.filter(|i| !i.read(cx).value().trim().is_empty());
            review.draft = Some(Draft { at, start, input });
            review.error = None;
            cx.notify();
        }
    }

    pub fn cancel_comment(&mut self, cx: &mut Context<Self>) {
        if let Some(review) = self.review.as_mut() {
            review.draft = None;
            cx.notify();
        }
    }

    /// The field of the new comment, or of the reply to `thread`.
    pub fn review_input(&self, thread: Option<u64>) -> Option<Entity<InputState>> {
        let review = self.review.as_ref()?;
        match thread {
            Some(id) => review.replies.get(&id).cloned(),
            None => review.draft.as_ref().and_then(|d| d.input.clone()),
        }
    }

    /// Posts the reply to `thread` (or the new comment, for none) with the text of its field.
    pub fn post_review(&mut self, thread: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.review_input(thread) else { return };
        let body = input.read(cx).value().trim().to_owned();
        let Some(review) = self.review.as_ref().filter(|_| !body.is_empty()) else { return };
        let post = match (thread, &review.draft) {
            (Some(to), _) => ReviewPost::Reply { to, body },
            (None, Some(Draft { at, start, .. })) => ReviewPost::New {
                path: at.path().to_string(),
                start: *start,
                line: at.line() as u32,
                side: at.side(),
                body,
            },
            (None, None) => return,
        };
        self.send(post, Some(input), window, cx);
    }

    /// Hands `post` to the owner of the review; `input` is emptied once it is through.
    fn send(
        &mut self,
        post: ReviewPost,
        input: Option<Entity<InputState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(review) = self.review.as_mut().filter(|r| !r.posting) else { return };
        review.posting = true;
        review.error = None;
        let is_new = matches!(post, ReviewPost::New { .. });
        let task = (review.post.clone())(post, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                let Some(review) = this.review.as_mut() else { return };
                review.posting = false;
                match result {
                    Ok(()) => {
                        if let Some(input) = input {
                            input.update(cx, |i, cx| i.set_value("", window, cx));
                        }
                        if is_new {
                            review.draft = None;
                        }
                    }
                    Err(e) => review.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The annotations of the review, its fields made on the way, and how each is drawn.
    pub(super) fn review_annotations(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(Vec<DiffAnnotation>, AnnotationRenderer)> {
        let state = self.state.clone();
        let review = self.review.as_mut()?;
        for thread in review.threads.iter().filter(|t| t.can_reply) {
            review.replies.entry(thread.id).or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Reply\u{2026}")))
            });
        }
        if let Some(Draft { input: input @ None, .. }) = review.draft.as_mut() {
            let field =
                cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Add a comment\u{2026}")));
            let focus = field.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            *input = Some(field);
        }
        let mut annotations = Vec::new();
        let mut notes: HashMap<ElementId, Note> = HashMap::new();
        let mut outdated: HashMap<String, Vec<ReviewThread>> = HashMap::new();
        let diff = state.read(cx);
        for thread in &review.threads {
            let at = thread.line.map(|l| DiffLinePosition::new(thread.path.clone(), thread.side, l as usize));
            match at.filter(|at| diff.has_line(at)) {
                Some(at) => {
                    let id = ElementId::NamedInteger("review-thread".into(), thread.id);
                    annotations.push(DiffAnnotation::line(id.clone(), at));
                    notes.insert(id, Note::Thread(thread.clone(), review.replies.get(&thread.id).cloned()));
                }
                None if diff.files().iter().any(|f| f.path() == thread.path.as_str()) => {
                    outdated.entry(thread.path.clone()).or_default().push(thread.clone())
                }
                None => {}
            }
        }
        for (n, (path, threads)) in outdated.into_iter().enumerate() {
            let id = ElementId::NamedInteger("review-outdated".into(), n as u64);
            annotations.push(DiffAnnotation::file(id.clone(), path));
            notes.insert(id, Note::Outdated(threads));
        }
        if let Some(Draft { at, input, .. }) = &review.draft {
            let id = ElementId::Name("review-draft".into());
            annotations.push(DiffAnnotation::line(id.clone(), at.clone()));
            notes.insert(id, Note::Draft(input.clone()));
        }
        let (me, posting, error) = (cx.entity().downgrade(), review.posting, review.error.clone());
        let render = move |a: &DiffAnnotation, _: &mut Window, cx: &mut App| -> AnyElement {
            match notes.get(a.id()) {
                Some(note) => render_note(note, me.clone(), posting, error.clone(), cx),
                None => Empty.into_any_element(),
            }
        };
        Some((annotations, Rc::new(render)))
    }

    /// The add button beside a line starts a comment at the end of the selected lines.
    pub(super) fn on_add_comment(
        &self,
        cx: &Context<Self>,
    ) -> Option<impl Fn(&DiffLineRange, &mut Window, &mut App) + 'static> {
        self.review.as_ref().filter(|r| r.can_comment)?;
        let me = cx.entity().downgrade();
        Some(move |range: &DiffLineRange, _: &mut Window, cx: &mut App| {
            let at = DiffLinePosition::new(range.path().clone(), range.end_side(), range.end());
            // Lines picked across both sides have no common numbering: the comment is about the last one.
            let start = if range.side() == range.end_side() { range.start().min(range.end()) } else { range.end() };
            me.update(cx, |t, cx| t.start_comment_from(start as u32, at, cx)).ok();
        })
    }
}

fn comment(c: &ReviewComment, p: &theme::Palette) -> Div {
    // A plugin gives a date to be shown as it is.
    let day = c.created_at.split_once('T').filter(|(day, _)| day.len() == 10).map_or(&*c.created_at, |d| d.0);
    let day = day.to_owned();
    div()
        .flex()
        .flex_col()
        .gap_0p5()
        .child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(c.author.clone()))
                .child(div().text_color(p.fg_muted).child(day)),
        )
        .child(div().whitespace_normal().child(c.body.clone()))
}

fn field(
    key: String,
    input: Option<Entity<InputState>>,
    action: &'static str,
    thread: Option<u64>,
    me: WeakEntity<DiffTab>,
    posting: bool,
    cancel: bool,
) -> Div {
    let Some(input) = input else { return div() };
    let (post, submit) = (me.clone(), me.clone());
    div()
        .capture_key_down(move |e: &KeyDownEvent, window, cx| {
            let m = e.keystroke.modifiers;
            if e.keystroke.key == "enter" && m.secondary(cx) && !m.shift && !m.alt {
                cx.stop_propagation();
                submit.update(cx, |t, cx| t.post_review(thread, window, cx)).ok();
            }
        })
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .child(div().flex_1().debug_selector(move || format!("{key}-input")).child(Input::new(&input).small()))
        .child(
            Button::new(SharedString::from(format!("review-post-{}", thread.unwrap_or(0))))
                .small()
                .primary()
                .label(crate::locale::text(action))
                .disabled(posting)
                .on_click(move |_, window, cx| {
                    post.update(cx, |t, cx| t.post_review(thread, window, cx)).ok();
                }),
        )
        .when(cancel, |d| {
            d.child(Button::new("review-cancel").small().label(crate::locale::text("Cancel")).on_click(
                move |_, _, cx| {
                    me.update(cx, |t, cx| t.cancel_comment(cx)).ok();
                },
            ))
        })
}

fn render_note(note: &Note, me: WeakEntity<DiffTab>, posting: bool, error: Option<String>, cx: &mut App) -> AnyElement {
    let p = *theme::palette(cx);
    let frame = |key: String| {
        let selector = key.clone();
        div()
            .debug_selector(move || selector.clone())
            .mx_2()
            .my_1()
            .p_2()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .font_family(theme::UI_FONT)
    };
    let error = |d: Div| d.children(error.clone().map(|e| div().text_color(p.danger).child(e)));
    match note {
        Note::Thread(thread, input) => {
            let key = format!("review-thread-{}", thread.id);
            let (id, resolved) = (thread.id, thread.resolved);
            let lines = thread.start.zip(thread.line).filter(|(from, to)| from < to).map(|(from, to)| {
                let (from, to) = (from.to_string(), to.to_string());
                crate::locale::messages("Lines {from}\u{2013}{to}", &[("from", &from), ("to", &to)])
            });
            let owner = me.clone();
            let resolve = thread.can_resolve.then(|| {
                let label = if resolved { "Unresolve" } else { "Resolve" };
                div().debug_selector(move || format!("review-resolve-{id}")).child(
                    Button::new(SharedString::from(format!("review-resolve-{id}")))
                        .small()
                        .ghost()
                        .label(crate::locale::text(label))
                        .disabled(posting)
                        .on_click(move |_, window, cx| {
                            owner.update(cx, |t, cx| t.set_resolved(id, !resolved, window, cx)).ok();
                        }),
                )
            });
            let reply = field(key.clone(), input.clone(), "Reply", Some(id), me, posting, false);
            error(
                frame(key)
                    .when(resolved, |d| d.opacity(0.75))
                    .children(lines.map(|l| div().text_color(p.fg_muted).child(l)))
                    .children(thread.comments.iter().map(|c| comment(c, &p))),
            )
            .child(div().flex().flex_row().items_center().gap_1().child(reply.flex_1()).children(resolve))
            .into_any_element()
        }
        Note::Outdated(threads) => frame("review-outdated".into())
            .children(threads.iter().map(|t| {
                let line = t.original_line.map(|l| format!("Outdated, line {l}")).unwrap_or_else(|| "Outdated".into());
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_color(p.fg_muted).child(line))
                    .children(t.comments.iter().map(|c| comment(c, &p)))
            }))
            .into_any_element(),
        Note::Draft(input) => error(frame("review-draft".into()).child(field(
            "review-draft".into(),
            input.clone(),
            "Add Comment",
            None,
            me,
            posting,
            true,
        )))
        .into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn c(id: u64, reply: Option<u64>, path: &str, line: Option<u32>, side: &str) -> ide_github::PrReviewComment {
        ide_github::PrReviewComment {
            id,
            in_reply_to: reply,
            path: path.into(),
            line,
            original_line: Some(3),
            side: side.into(),
            body: format!("c{id}"),
            author: "alice".into(),
            created_at: "2024-01-01T00:00:00Z".into(),
            url: String::new(),
            diff_hunk: String::new(),
        }
    }

    #[test]
    fn replies_join_the_thread_they_answer() {
        let threads = threads_of(&[
            c(1, None, "a.txt", Some(2), "RIGHT"),
            c(2, None, "b.txt", None, "LEFT"),
            c(3, Some(1), "a.txt", Some(2), "RIGHT"),
            c(4, Some(3), "a.txt", Some(2), "RIGHT"),
        ]);
        assert_eq!(threads.len(), 2);
        assert_eq!(threads[0].comments.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 3, 4], "a reply to a reply too");
        assert_eq!((threads[0].side, threads[0].line), (DiffSide::Modified, Some(2)));
        assert_eq!((threads[1].side, threads[1].line), (DiffSide::Original, None));
    }
}
