//! Check RegExp (Alt+Enter on a JavaScript or TypeScript regular expression, `features/check-regexp` of the web): tries
//! the expression on a sample while either is typed, in a JavaScript engine that stops a match after a time limit. An
//! edited expression goes back to the file when the dialog closes, as one undo step.

use crate::theme;
use gpui_kit::component::input::{EditorState, Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const TIME_LIMIT: Duration = Duration::from_secs(2);
/// A check that takes longer is shown as running; the results of quicker ones replace each other directly.
const PENDING_AFTER: Duration = Duration::from_millis(150);
const MEMORY_LIMIT: usize = 64 << 20;

#[derive(Clone, Debug, PartialEq)]
pub struct Literal {
    pub range: Range<usize>,
    pub source: String,
    pub flags: String,
}

/// The regular expression literal at `at`, its two ends included.
pub fn literal_at(language: &str, text: &str, at: usize) -> Option<Literal> {
    if !matches!(language, "javascript" | "javascriptreact" | "typescript" | "typescriptreact") {
        return None;
    }
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1)..text[at..].find('\n').map_or(text.len(), |i| at + i);
    if text[line].matches('/').count() < 2 {
        return None;
    }
    let find = |root: tree_sitter::Node| {
        let around = [at..(at + 1).min(text.len()), at.saturating_sub(1)..at];
        around.into_iter().find_map(|side| {
            let mut node = root.descendant_for_byte_range(side.start, side.end)?;
            while node.kind() != "regex" {
                node = node.parent()?;
            }
            let (source, flags) = text[node.byte_range()].strip_prefix('/')?.rsplit_once('/')?;
            let whole = !source.is_empty() && !node.has_error();
            whole.then(|| Literal { range: node.byte_range(), source: source.into(), flags: flags.into() })
        })
    };
    let language = ide_core::LanguageId::new(language);
    crate::literals::SYNTAX.with_parsed(&language, text, &|| false, |p| find(p.tree.root_node())).ok()?
}

/// `source` as a literal; `None` while its text would not end where the literal does (`a\`, `[a`).
pub fn literal_text(source: &str, flags: &str) -> Option<String> {
    if source.starts_with('*') || source.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let (mut text, mut in_class) = (String::new(), false);
    let mut chars = source.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                text.push(c);
                text.push(chars.next()?);
                continue;
            }
            '[' => in_class = true,
            ']' => in_class = false,
            // With the `v` flag a class needs the escape too.
            '/' if !in_class || flags.contains('v') => text.push('\\'),
            _ => {}
        }
        text.push(c);
    }
    let text = if text.is_empty() { "(?:)" } else { &text };
    (!in_class).then(|| format!("/{text}/{flags}"))
}

/// The expression a check runs: as it is written to the file, or as typed while it can't be.
fn checked_source(source: &str, flags: &str) -> String {
    let literal = literal_text(source, flags);
    literal.and_then(|l| Some(l[1..].rsplit_once('/')?.0.to_owned())).unwrap_or_else(|| source.to_owned())
}

#[derive(Clone, Debug, PartialEq)]
pub enum Check {
    /// The text the expression matches first, and whether that is the whole sample.
    Match {
        text: String,
        whole: bool,
    },
    NoMatch,
    Invalid(String),
    TimedOut,
    Failed,
    Pending,
}

const PROGRAM: &str = r#"(function (source, flags, sample) {
  let expression;
  try { expression = new RegExp(source, flags); }
  catch (e) { return ["invalid", String((e && e.message) || e)]; }
  const match = expression.exec(sample);
  if (!match) return ["none"];
  return [match[0].length === sample.length ? "whole" : "part", match[0].toWellFormed()];
})"#;

/// What `/source/flags` finds in `sample`; stops once `cancel` is set or `limit` is over.
pub fn check(source: &str, flags: &str, sample: &str, limit: Duration, cancel: Arc<AtomicBool>) -> Check {
    use rquickjs::{Context, Function, Runtime};
    let Ok(runtime) = Runtime::new() else { return Check::Failed };
    runtime.set_memory_limit(MEMORY_LIMIT);
    let (deadline, over) = (Instant::now() + limit, Arc::new(AtomicBool::new(false)));
    let stopped = over.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        let stop = cancel.load(Ordering::Relaxed) || Instant::now() >= deadline;
        stopped.fetch_or(stop, Ordering::Relaxed);
        stop
    })));
    let Ok(context) = Context::full(&runtime) else { return Check::Failed };
    let found = context.with(|ctx| {
        ctx.eval::<Function, _>(PROGRAM)?.call::<_, Vec<String>>((checked_source(source, flags), flags, sample))
    });
    let found = found.unwrap_or_default();
    match (found.first().map(String::as_str), found.get(1)) {
        _ if over.load(Ordering::Relaxed) => Check::TimedOut,
        (Some("none"), _) => Check::NoMatch,
        (Some("invalid"), Some(message)) => Check::Invalid(message.clone()),
        (Some(kind), Some(text)) => Check::Match { text: text.clone(), whole: kind == "whole" },
        _ => Check::Failed,
    }
}

pub struct CheckRegExp {
    editor: WeakEntity<EditorState>,
    literal: Literal,
    pub source: Entity<InputState>,
    pub sample: Entity<TextareaState>,
    pub result: Option<Check>,
    cancel: Arc<AtomicBool>,
    checking: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

impl CheckRegExp {
    fn new(editor: &Entity<EditorState>, literal: Literal, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = cx.new(|cx| InputState::new(window, cx).default_value(literal.source.clone()));
        let sample = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8));
        let changed = |this: &mut Self, event: &InputEvent, cx: &mut Context<Self>| {
            if matches!(event, InputEvent::Change) {
                this.recheck(cx)
            }
        };
        let subscriptions = [
            cx.subscribe(&source, move |this, _, event, cx| changed(this, event, cx)),
            cx.subscribe(&sample, move |this, _, event, cx| changed(this, event, cx)),
        ];
        let mut this = Self {
            editor: editor.downgrade(),
            literal,
            source,
            sample,
            result: None,
            cancel: Arc::default(),
            checking: None,
            _subscriptions: subscriptions,
        };
        this.recheck(cx);
        this
    }

    fn recheck(&mut self, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::default();
        let (source, sample) = (self.source.read(cx).value(), self.sample.read(cx).value());
        let (flags, cancel) = (self.literal.flags.clone(), self.cancel.clone());
        let task = cx.background_spawn(async move { check(&source, &flags, &sample, TIME_LIMIT, cancel) });
        self.checking = Some(cx.spawn(async move |this, cx| {
            let set = |this: &WeakEntity<Self>, result: Check, cx: &mut AsyncApp| {
                this.update(cx, |this, cx| {
                    this.result = Some(result);
                    cx.notify();
                })
                .ok();
            };
            let timer = cx.background_executor().timer(PENDING_AFTER);
            let result = match futures::future::select(Box::pin(task), Box::pin(timer)).await {
                futures::future::Either::Left((result, _)) => result,
                futures::future::Either::Right((_, task)) => {
                    set(&this, Check::Pending, cx);
                    task.await
                }
            };
            set(&this, result, cx);
        }));
    }

    /// Writes the edited expression to the literal, if it still is where it was.
    fn write_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.checking = None;
        let source = self.source.read(cx).value().to_string();
        let old = format!("/{}/{}", self.literal.source, self.literal.flags);
        let text = literal_text(&source, &self.literal.flags).filter(|_| source != self.literal.source);
        let (Some(text), Some(editor)) = (text, self.editor.upgrade()) else { return };
        let range = self.literal.range.clone();
        editor.update(cx, |s, cx| {
            if !s.is_editable() || s.text().to_string().get(range.clone()) != Some(old.as_str()) {
                return;
            }
            let caret = range.start + text.len();
            let out = crate::actions::Out { edits: vec![(range, text)], sels: vec![crate::actions::Sel::caret(caret)] };
            crate::actions::apply(s, out, window, cx);
        });
    }

    /// What the last check says, and how it is coloured.
    pub fn status(&self, p: &theme::Palette) -> (String, Hsla) {
        use crate::locale::{message, text};
        match &self.result {
            None => (String::new(), p.fg_muted),
            Some(Check::Match { whole: true, .. }) => (text("Matches the whole sample").to_string(), p.success),
            Some(Check::Match { text: found, .. }) if found.is_empty() => {
                (text("Matches an empty string in the sample").to_string(), p.success)
            }
            Some(Check::Match { text: found, .. }) => {
                (message("Matches part of the sample: {text}", "text", found), p.success)
            }
            Some(Check::NoMatch) => (text("No match").to_string(), p.fg_muted),
            Some(Check::Invalid(why)) => (message("Invalid expression: {message}", "message", why), p.danger),
            Some(Check::Pending) => (text("Checking\u{2026}").to_string(), p.fg_muted),
            Some(Check::TimedOut) => {
                let stopped = "Stopped: the match takes too long (possibly catastrophic backtracking)";
                (text(stopped).to_string(), p.warning)
            }
            Some(Check::Failed) => (text("Could not run the check").to_string(), p.danger),
        }
    }
}

impl Render for CheckRegExp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let (family, size) = theme::code_font();
        let (status, color) = self.status(&p);
        let label = |text| div().text_color(p.fg_muted).child(crate::locale::text(text));
        let code = || div().font_family(family.clone()).text_size(px(size));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(500.))
            .child(label("RegExp:"))
            .child(
                code()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child("/")
                    .child(div().flex_1().child(Input::new(&self.source)))
                    .child(format!("/{}", self.literal.flags)),
            )
            .child(label("Sample:"))
            .child(code().child(Textarea::new(&self.sample)))
            .child(
                div()
                    .debug_selector(|| "check-regexp-status".into())
                    .min_h(theme::metrics::fs_small() * 1.5)
                    .text_size(theme::metrics::fs_small())
                    .text_color(color)
                    .when(!status.is_empty(), |d| d.child(status)),
            )
    }
}

/// Opens the check for the literal at `at`; closing it writes the edited expression back.
pub fn open(
    editor: &Entity<EditorState>,
    language: &str,
    at: usize,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<CheckRegExp>> {
    use gpui_kit::component::WindowExt as _;
    let literal = literal_at(language, &editor.read(cx).text().to_string(), at)?;
    let check = cx.new(|cx| CheckRegExp::new(editor, literal, window, cx));
    let (shown, sample) = (check.clone(), check.read(cx).sample.clone());
    window.open_dialog(cx, move |d, _, _| {
        let closed = shown.clone();
        // Enter is a line of the sample.
        d.title(crate::locale::text("Check RegExp"))
            .on_ok(|_, _, _| false)
            .on_close(move |_, window, cx| closed.update(cx, |c, cx| c.write_back(window, cx)))
            .child(shown.clone())
    });
    // After open_dialog has noted where the focus was, so that it returns there when the dialog closes.
    window.defer(cx, move |window, cx| sample.update(cx, |s, cx| s.focus(window, cx)));
    Some(check)
}

#[cfg(test)]
mod tests {
    use super::{Arc, Check, Duration, Instant, Literal, check, literal_at, literal_text};

    fn run(source: &str, flags: &str, sample: &str) -> Check {
        check(source, flags, sample, Duration::from_millis(300), Arc::default())
    }

    #[test]
    fn the_literal_at_either_end_is_found() {
        let text = "const a = /a\\/[b/]+/gi.test(s);";
        let (start, end) = (text.find('/').unwrap(), text.find(".test").unwrap());
        let want = Literal { range: start..end, source: "a\\/[b/]+".into(), flags: "gi".into() };
        for at in [start, start + 4, end - 1, end] {
            assert_eq!(literal_at("typescript", text, at), Some(want.clone()), "{at}");
        }
        assert_eq!(literal_at("typescript", text, start - 1), None);
        assert_eq!(literal_at("java", text, start), None);
        assert_eq!(literal_at("javascript", "a / b / c", 4), None);
    }

    #[test]
    fn a_source_is_written_only_when_it_ends_where_the_literal_does() {
        assert_eq!(literal_text("a/[b/]\\/", "g").as_deref(), Some("/a\\/[b/]\\//g"));
        assert_eq!(literal_text("[b/]", "v").as_deref(), Some("/[b\\/]/v"));
        assert_eq!(literal_text("", "").as_deref(), Some("/(?:)/"));
        for open in ["a\\", "[a", "*a", "a\nb"] {
            assert_eq!(literal_text(open, ""), None, "{open}");
        }
    }

    #[test]
    fn a_sample_is_checked_like_javascript_does() {
        let part = |text: &str| Check::Match { text: text.into(), whole: false };
        assert_eq!(run("a+", "", "aaa"), Check::Match { text: "aaa".into(), whole: true });
        assert_eq!(run("(?<=x)B", "i", "xb"), part("b"));
        assert_eq!(run("x*", "", "ab"), part(""));
        assert_eq!(run("^b", "", "ab"), Check::NoMatch);
        assert_eq!(run(".", "", "😀!"), part("\u{fffd}"));
        assert!(matches!(run("(", "", ""), Check::Invalid(why) if !why.is_empty()));
    }

    #[test]
    fn a_match_that_never_ends_is_stopped() {
        let started = Instant::now();
        assert_eq!(run("^(a+)+$", "", &format!("{}!", "a".repeat(60))), Check::TimedOut);
        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
