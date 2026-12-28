//! Quick documentation (F1, ctrl-J): the hover answer in a window of its own. The first press shows it above the caret and it
//! closes when the caret moves or on Escape; a second press pins it, and a pinned window stays while the caret moves and the
//! text is edited until its close button is pressed (the web moves it to the Documentation tool window the same way). A pinned
//! window asks again at the new caret after the hover delay and shows the answer in place of the old one.
//! A link of Go documentation and a type name in a Go signature lead to that symbol's documentation in the same window
//! (`godoc`); Back returns, and cmd-click opens the link in the browser.

use crate::editor::DocView;
use crate::godoc::{Name, Place};
use crate::lsp::Provider;
use crate::syntax::LineStyles;
use crate::theme;
use gpui_kit::component::input::EditorState;
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

/// The web's `quickDocDelay` default: the wait before a pinned window follows the caret.
const FOLLOW_DELAY: Duration = Duration::from_millis(500);

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Prose(String),
    /// The fence's language (empty when it names none) and the code.
    Code(String, String),
}

/// The markdown split at its fenced code blocks: the signature is drawn as code text of our own, not by the markdown view.
pub fn blocks(markdown: &str) -> Vec<Block> {
    let mut out = Vec::new();
    // `fence`: the number of backticks that opened the block, 0 outside one; as many or more close it.
    let (mut text, mut fence, mut lang) = (String::new(), 0, String::new());
    let mut flush = |text: &mut String, fenced: bool, lang: &str| {
        let body = text.trim_matches('\n');
        if !body.trim().is_empty() {
            out.push(if fenced {
                Block::Code(lang.to_owned(), body.to_owned())
            } else {
                Block::Prose(body.to_owned())
            });
        }
        text.clear();
    };
    for line in markdown.lines() {
        let info = line.trim_start().trim_start_matches('`');
        let ticks = line.trim_start().len() - info.len();
        if ticks >= 3 && ticks >= fence {
            flush(&mut text, fence > 0, &lang);
            fence = if fence == 0 { ticks } else { 0 };
            lang =
                if fence > 0 { info.split_whitespace().next().unwrap_or_default().to_owned() } else { String::new() };
        } else {
            text.push_str(line);
            text.push('\n');
        }
    }
    flush(&mut text, fence > 0, &lang);
    out
}

/// What clangd's hover says a macro expands to: the code after the `// Expands to` line of its code block (web:
/// `macroExpansion`).
pub fn macro_expansion(blocks: &[Block]) -> Option<String> {
    blocks.iter().find_map(|b| {
        let Block::Code(_, code) = b else { return None };
        let at = code.lines().position(|l| l.trim() == "// Expands to")?;
        let expansion = code.lines().skip(at + 1).collect::<Vec<_>>().join("\n");
        let expansion = expansion.trim();
        (!expansion.is_empty()).then(|| expansion.to_owned())
    })
}

/// What of the hover answer the window shows.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    All,
    MacroExpansion,
    Type,
}

struct Shown {
    blocks: Vec<Block>,
    /// What it documents, to follow the names of its signature from.
    place: Place,
    /// The type names of a Go signature, the first block, that may lead to their declaration.
    names: Vec<(Range<usize>, Name)>,
    /// Syntax colours of each block's lines, empty for prose.
    styles: Vec<Vec<LineStyles>>,
    pinned: bool,
    at: (usize, usize),
    /// The statement that imports the Python name, and the web page about it; they arrive after the text.
    import: Option<String>,
    page: Option<String>,
}

/// A link followed inside the window.
enum Link {
    Symbol(String, String),
    Name(Name, Place),
}

#[derive(Default)]
pub struct QuickDoc {
    shown: Option<Shown>,
    /// What the window showed before a link was followed, the latest last.
    back: Vec<Shown>,
    task: Option<Task<()>>,
    extra: Option<Task<()>>,
    follow: Option<((usize, usize), Task<()>)>,
}

impl QuickDoc {
    /// Whether the window is open and pinned, and its text.
    pub fn text(&self) -> Option<(bool, String)> {
        let s = self.shown.as_ref()?;
        let text = s.blocks.iter().map(|b| match b {
            Block::Prose(t) | Block::Code(_, t) => t.as_str(),
        });
        Some((s.pinned, text.collect::<Vec<_>>().join("\n")))
    }

    /// The import statement the window shows and the address its External Documentation button opens.
    pub fn extra(&self) -> (Option<&str>, Option<&str>) {
        self.shown.as_ref().map_or((None, None), |s| (s.import.as_deref(), s.page.as_deref()))
    }

    pub fn is_pinned(&self) -> bool {
        self.shown.as_ref().is_some_and(|s| s.pinned)
    }

    pub fn close(&mut self) -> bool {
        self.task = None;
        self.extra = None;
        self.follow = None;
        self.back.clear();
        self.shown.take().is_some()
    }

    /// Escape and caret moves close the window unless it is pinned.
    pub fn close_unpinned(&mut self) -> bool {
        !self.is_pinned() && self.close()
    }

    /// Called from the render with the caret and the text length: an unpinned window does not outlive a move.
    pub fn tick(&mut self, at: (usize, usize)) {
        if self.shown.as_ref().is_some_and(|s| !s.pinned && s.at != at) {
            self.close();
        }
    }

    /// Back to the documentation a link was followed from.
    pub fn go_back(&mut self) {
        let Some(mut before) = self.back.pop() else { return };
        before.pinned = self.is_pinned();
        self.shown = Some(before);
    }

    /// The number of coloured spans in the code blocks.
    pub fn coloured(&self) -> usize {
        self.shown.iter().flat_map(|s| &s.styles).flatten().map(Vec::len).sum()
    }

    /// Whether a pinned window shows the answer for another caret and nobody is asking for this one yet.
    pub fn stale(&self, at: (usize, usize)) -> bool {
        self.shown.as_ref().is_some_and(|s| s.pinned && s.at != at) && self.follow.as_ref().is_none_or(|f| f.0 != at)
    }

    /// Asks again at `at` once the caret has rested; a newer move replaces the wait.
    pub fn follow_caret(&mut self, at: (usize, usize), view: &WeakEntity<DocView>, cx: &mut Context<DocView>) {
        let view = view.clone();
        let task = cx.spawn(async move |_, cx| {
            cx.background_executor().timer(FOLLOW_DELAY).await;
            cx.update(|cx| {
                let Some(view) = view.upgrade() else { return };
                let (provider, state) = view.update(cx, |v, _| {
                    v.key_hover = true;
                    (v.provider(), v.state.clone())
                });
                if let Some(provider) = provider {
                    QuickDoc::open(view, &provider, &state, cx);
                }
            });
        });
        self.follow = Some((at, task));
    }

    pub fn toggle_pin(&mut self) {
        if let Some(s) = &mut self.shown {
            s.pinned = !s.pinned;
        }
    }

    /// F1 on an open unpinned window pins it; false when there is none to pin.
    pub fn pin_open(&mut self) -> bool {
        match &mut self.shown {
            Some(s) if !s.pinned => {
                s.pinned = true;
                true
            }
            _ => false,
        }
    }

    /// F1: asks for the documentation at the caret. Runs outside the view's own update, the provider reads the view.
    pub fn open(view: Entity<DocView>, provider: &Rc<Provider>, state: &Entity<EditorState>, cx: &mut App) {
        Self::ask(view, provider, state, Part::All, cx);
    }

    /// View › Show Macro Expansion (C, C++, Objective-C): the window shows only what the macro at the caret expands
    /// to; a hint says when there is none.
    pub fn open_macro_expansion(
        view: Entity<DocView>,
        provider: &Rc<Provider>,
        state: &Entity<EditorState>,
        cx: &mut App,
    ) {
        if !crate::lsp::is_c_family(&view.read(cx).path) {
            let text = "Macro expansion is shown in C, C++ and Objective-C files".to_owned();
            return view.update(cx, |v, cx| v.say(crate::prompt::Level::Info, text, cx));
        }
        Self::ask(view, provider, state, Part::MacroExpansion, cx);
    }

    /// View › Expression Type Info: the window shows only the type of the symbol at the caret.
    pub fn open_type(view: Entity<DocView>, provider: &Rc<Provider>, state: &Entity<EditorState>, cx: &mut App) {
        Self::ask(view, provider, state, Part::Type, cx);
    }

    fn ask(view: Entity<DocView>, provider: &Rc<Provider>, state: &Entity<EditorState>, part: Part, cx: &mut App) {
        let (text, cursor) = {
            let s = state.read(cx);
            (s.text().clone(), s.cursor())
        };
        let at = (text.len(), cursor);
        let task = provider.hover_in(&provider.help, &text, cursor, cx);
        let state = state.clone();
        let weak = view.downgrade();
        let task = cx.spawn(async move |cx| {
            let Ok(answer) = task.await else { return };
            let _ = weak.update(cx, |this, cx| {
                let now = state.read(cx);
                if (now.text().len(), now.cursor()) != at {
                    return;
                }
                let pinned = this.quick.is_pinned();
                let mut blocks = answer.map_or_else(Vec::new, contents);
                let missing = match part {
                    Part::All => None,
                    Part::MacroExpansion => match macro_expansion(&blocks) {
                        Some(code) => {
                            blocks = vec![Block::Code(String::new(), code)];
                            None
                        }
                        None => Some("No macro to expand at the caret"),
                    },
                    Part::Type => match crate::typeinfo::of_hover(&blocks) {
                        Some((language, code)) => {
                            blocks = vec![Block::Code(language, code)];
                            None
                        }
                        None => Some("No type information found"),
                    },
                };
                if let Some(text) = missing {
                    this.say(crate::prompt::Level::Info, text.into(), cx);
                    return;
                }
                let place = (this.path.clone(), crate::lsp::pos_at(now.text(), at.1));
                this.quick.back.clear();
                this.quick.shown = Some(Shown::new(blocks, &this.language, pinned, at, place, cx));
                if this.language == "python" {
                    this.quick.extra = Some(python_extra(this, at, cx));
                }
                cx.notify();
            });
        });
        view.update(cx, |this, _| this.quick.task = Some(task));
    }

    /// Shows the documentation `link` leads to as the next step of the window; opens the declaration when it has none,
    /// and the web page of a symbol that isn't found.
    fn follow_link(view: &mut DocView, link: Link, url: Option<String>, cx: &mut Context<DocView>) {
        let Some(at) = view.quick.shown.as_ref().map(|s| s.at) else { return };
        let found = view.backend.call_trusted(cx, move |host, w| async move {
            let place = match &link {
                Link::Symbol(path, name) => crate::godoc::find(&host, &w, path, name).await,
                Link::Name(name, at) => crate::godoc::resolve(&host, &w, name, at).await,
            };
            let Some(place) = place else { return Ok(None) };
            let text = crate::godoc::documentation(&host, &w, &place).await?;
            Ok(Some((place, text)))
        });
        view.quick.task = Some(cx.spawn(async move |view, cx| {
            let found = found.await.ok().flatten();
            view.update(cx, |this, cx| {
                match found {
                    Some((place, Some(text))) => {
                        let Some(before) = this.quick.shown.take_if(|s| s.at == at) else { return };
                        let blocks = if text.kind == "plaintext" {
                            vec![Block::Code(String::new(), text.value)]
                        } else {
                            blocks(&text.value)
                        };
                        let language = this.language.clone();
                        this.quick.shown = Some(Shown::new(blocks, &language, before.pinned, at, place, cx));
                        this.quick.back.push(before);
                    }
                    Some((place, None)) => {
                        if let Some(provider) = this.provider() {
                            cx.defer(move |cx| provider.open_place(place, cx));
                        }
                    }
                    None => {
                        if let Some(url) = url {
                            cx.open_url(&url);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn view(&self, state: &Entity<EditorState>, cx: &mut Context<DocView>) -> Option<AnyElement> {
        let shown = self.shown.as_ref()?;
        let p = theme::palette(cx);
        let blocks = if shown.blocks.is_empty() {
            vec![Block::Prose("No documentation found".into())]
        } else {
            shown.blocks.clone()
        };
        let button = |id: &'static str, icon: &'static str, on: bool| {
            div()
                .id(id)
                .size(px(20.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(theme::metrics::control_radius())
                .when(on, |d| d.bg(p.tab_selected))
                .hover(|d| d.bg(p.toolbar_hover))
                .child(crate::icons::icon(icon, px(12.), cx))
        };
        let copy = shown.import.clone();
        let page = shown.page.clone();
        let view = cx.weak_entity();
        let panel = div()
            .id("quick-doc")
            .relative()
            .w(px(480.))
            .max_h(px(320.))
            .overflow_y_scroll()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(p.border_popup)
            .bg(p.popup)
            .text_color(p.fg)
            .text_size(px(13.))
            .occlude()
            .child(
                div()
                    .absolute()
                    .top_1()
                    .right_1()
                    .flex()
                    .gap_1()
                    .when(!self.back.is_empty(), |d| {
                        d.child(
                            button("quick-doc-back", "chevron-left", false)
                                .debug_selector(|| "quick-doc-back".into())
                                .tooltip(crate::theme::tooltip("Back"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.quick.go_back();
                                    cx.notify();
                                })),
                        )
                    })
                    .when_some(page, |d, page| {
                        d.child(
                            button("quick-doc-external", "external-link", false)
                                .tooltip(crate::theme::tooltip("External Documentation"))
                                .on_click(move |_, _, cx| cx.open_url(&page)),
                        )
                    })
                    .child(button("quick-doc-pin", "pin", shown.pinned).on_click(cx.listener(|this, _, _, cx| {
                        this.quick.toggle_pin();
                        cx.notify();
                    })))
                    .child(button("quick-doc-close", "close", false).on_click(cx.listener(|this, _, _, cx| {
                        this.quick.close();
                        cx.notify();
                    }))),
            )
            .children(blocks.into_iter().enumerate().map(|(i, b)| {
                match b {
                    Block::Code(_, t) => div()
                        .pr_12()
                        .pb_1()
                        .font_family(theme::CODE_FONT)
                        .text_size(px(12.))
                        .whitespace_nowrap()
                        .children(
                            t.lines()
                                .enumerate()
                                .map(|(n, l)| {
                                    let styles =
                                        shown.styles.get(i).and_then(|s| s.get(n)).cloned().unwrap_or_default();
                                    let start = l.as_ptr() as usize - t.as_ptr() as usize;
                                    let names = if i == 0 { &shown.names[..] } else { &[] };
                                    let of_line = names
                                        .iter()
                                        .filter(|(r, _)| start <= r.start && r.end <= start + l.len())
                                        .map(|(r, name)| (r.start - start..r.end - start, name.clone()));
                                    let line = StyledText::new(l.to_owned()).with_highlights(styles);
                                    div().child(signature_line(n, line, of_line.unzip(), &shown.place, &view))
                                })
                                .collect::<Vec<_>>(),
                        )
                        .into_any_element(),
                    Block::Prose(t) => div()
                        .debug_selector(|| "quick-doc-prose".into())
                        .pb_1()
                        .child(TextView::markdown(("quick-doc-text", i), t).selectable(true).on_link_click({
                            let view = view.clone();
                            move |url, event, _, cx| {
                                let symbol = crate::godoc::pkg_go_dev(url).filter(|_| !event.modifiers().secondary(cx));
                                let Some((path, name)) = symbol else { return cx.open_url(url) };
                                let (link, url) = (Link::Symbol(path, name), Some(url.to_string()));
                                view.update(cx, |v, cx| QuickDoc::follow_link(v, link, url, cx)).ok();
                            }
                        }))
                        .into_any_element(),
                }
            }))
            .when_some(copy, |d, statement| {
                let copied = statement.clone();
                d.child(
                    div()
                        .debug_selector(|| "quick-doc-import".into())
                        .flex()
                        .items_center()
                        .gap_1()
                        .pt_1()
                        .border_t_1()
                        .border_color(p.border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(theme::CODE_FONT)
                                .text_size(px(12.))
                                .child(statement),
                        )
                        .child(
                            button("quick-doc-copy-import", "copy", false)
                                .debug_selector(|| "quick-doc-copy-import".into())
                                .tooltip(crate::theme::tooltip("Copy Import Statement"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()));
                                }),
                        ),
                )
            });
        if shown.pinned {
            return Some(div().absolute().top_2().right_2().child(panel).into_any_element());
        }
        let caret = state.read(cx).range_to_bounds(&(shown.at.1..shown.at.1))?;
        Some(
            deferred(
                anchored()
                    .position(point(caret.origin.x, caret.origin.y + caret.size.height + px(4.)))
                    .anchor(Anchor::TopLeft)
                    .snap_to_window_with_margin(px(8.))
                    .child(panel),
            )
            .into_any_element(),
        )
    }
}

impl Shown {
    fn new(
        mut blocks: Vec<Block>,
        language: &str,
        pinned: bool,
        at: (usize, usize),
        place: Place,
        cx: &mut App,
    ) -> Self {
        wrap_signature(&mut blocks, language);
        let of = |lang: &str| if lang.is_empty() { language.to_owned() } else { lang.to_owned() };
        let styles = blocks
            .iter()
            .map(|b| match b {
                Block::Code(lang, text) => {
                    let lines: Vec<String> = text.lines().map(str::to_owned).collect();
                    crate::syntax::line_styles(&of(lang), &lines, cx)
                }
                Block::Prose(_) => Vec::new(),
            })
            .collect();
        let names = match blocks.first() {
            Some(Block::Code(lang, text)) if of(lang) == "go" => crate::godoc::type_names(text),
            _ => Vec::new(),
        };
        Self { blocks, place, names, styles, pinned, at, import: None, page: None }
    }
}

/// A line of a signature whose `names` follow to their documentation.
fn signature_line(
    row: usize,
    line: StyledText,
    (ranges, names): (Vec<Range<usize>>, Vec<Name>),
    place: &Place,
    view: &WeakEntity<DocView>,
) -> AnyElement {
    if ranges.is_empty() {
        return line.into_any_element();
    }
    let (place, view) = (place.clone(), view.clone());
    let line = InteractiveText::new(("quick-doc-signature", row), line).on_click(ranges, move |i, _, cx| {
        let link = Link::Name(names[i].clone(), place.clone());
        view.update(cx, |v, cx| QuickDoc::follow_link(v, link, None, cx)).ok();
    });
    div().flex().child(div().debug_selector(|| "quick-doc-signature".into()).child(line)).into_any_element()
}

/// Looks up the import statement and the web page of the name the window documents.
fn python_extra(view: &DocView, at: (usize, usize), cx: &mut Context<DocView>) -> Task<()> {
    let asked = view.asked_python(cx);
    let task = view.backend.call(cx, move |host, w| async move {
        let page = crate::pydoc::page(&host, &w, &asked);
        Ok((crate::pydoc::import_statement(&host, &w, &asked).await.ok().flatten(), page))
    });
    cx.spawn(async move |view, cx| {
        let Ok((import, page)) = task.await else { return };
        view.update(cx, |view, cx| {
            if let Some(shown) = view.quick.shown.as_mut().filter(|s| s.at == at) {
                (shown.import, shown.page) = (import, page);
                cx.notify();
            }
        })
        .ok();
    })
}

fn contents(hover: lsp_types::Hover) -> Vec<Block> {
    use lsp_types::{HoverContents, MarkedString, MarkupKind};
    let marked = |m: MarkedString| match m {
        MarkedString::String(s) => s,
        MarkedString::LanguageString(l) => format!("```{}\n{}\n```", l.language, l.value),
    };
    match hover.contents {
        HoverContents::Markup(m) if m.kind == MarkupKind::PlainText => vec![Block::Code(String::new(), m.value)],
        HoverContents::Markup(m) => blocks(&m.value),
        HoverContents::Scalar(m) => blocks(&marked(m)),
        HoverContents::Array(ms) => blocks(&ms.into_iter().map(marked).collect::<Vec<_>>().join("\n\n")),
    }
}

/// Wraps the signature block of a Kotlin answer: the first block, the one after the diagnostics and their `---`,
/// or, as Kotlin LSP writes the documentation first, the last one.
fn wrap_signature(blocks: &mut [Block], document_language: &str) {
    let at = match blocks {
        [Block::Prose(t), Block::Code(..), ..] if t.lines().last() == Some("---") => 1,
        [Block::Prose(_), .., Block::Code(..)] => blocks.len() - 1,
        _ => 0,
    };
    if let Some(Block::Code(lang, text)) = blocks.get_mut(at) {
        let lang = if lang.is_empty() { document_language } else { lang };
        if lang.eq_ignore_ascii_case("kotlin")
            && let Some(wrapped) = wrap_constructor(text)
        {
            *text = wrapped;
        }
    }
}

/// A long one-line Kotlin data class declaration with one constructor parameter per line; `None` leaves it as it is.
fn wrap_constructor(text: &str) -> Option<String> {
    static HEADER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:\w+ )*data class [\p{L}\p{N}_]+(?:<[^()]+>)?(?: (?:\w+ )*constructor)? *\(").unwrap()
    });
    let text = text.trim_end();
    if text.chars().count() <= 80 || text.contains('\n') {
        return None;
    }
    let head = HEADER.find(text)?.end();
    let b = text.as_bytes();
    let (mut stack, mut fields, mut quote, mut start, mut i) = (Vec::new(), Vec::new(), None, head, head);
    let close = loop {
        let c = *b.get(i)?;
        if let Some(q) = quote {
            if c == b'$' && b.get(i + 1) == Some(&b'{') {
                return None;
            } else if c == b'\\' && q != b'`' {
                i += 1;
            } else if c == q {
                quote = None;
            }
        } else {
            match c {
                b'"' | b'\'' | b'`' => quote = Some(c),
                b'/' if matches!(b.get(i + 1), Some(b'/' | b'*')) => return None,
                b'(' | b'[' | b'{' | b'<' => stack.push(c),
                b'>' if b[i - 1] == b'-' => {}
                b')' | b']' | b'}' | b'>' => match stack.pop() {
                    Some(open) if matches!((open, c), (b'(', b')') | (b'[', b']') | (b'{', b'}') | (b'<', b'>')) => {}
                    None if c == b')' => {
                        let last = text[start..i].trim();
                        if !last.is_empty() {
                            fields.push(last);
                        }
                        break i;
                    }
                    _ => return None,
                },
                b',' if stack.is_empty() => {
                    if text[start..i].trim().is_empty() {
                        return None;
                    }
                    fields.push(text[start..=i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
        i += 1;
    };
    (fields.len() >= 2).then(|| format!("{}\n    {}\n{}", &text[..head], fields.join("\n    "), &text[close..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn a_macro_expansion_is_the_code_after_expands_to() {
        let hover =
            "### macro `SQUARE`\n\n---\n```cpp\n#define SQUARE(x) ((x) * (x))\n\n// Expands to\n((3) * (3))\n```\n";
        assert_eq!(macro_expansion(&blocks(hover)).as_deref(), Some("((3) * (3))"));
        let plain = "### function `f`\n\n```cpp\nint f()\n```";
        assert_eq!(macro_expansion(&blocks(plain)), None);
    }

    #[test]
    fn the_signature_of_a_rust_analyzer_answer_is_a_code_block() {
        let answer = "\n```rust\ndemo\n```\n\n```rust\nfn score(\n    base: i32\n) -> f64\n```\n\n---\n\nComputes a score.\n\nSecond.";
        assert_eq!(
            blocks(answer),
            [
                Block::Code("rust".into(), "demo".into()),
                Block::Code("rust".into(), "fn score(\n    base: i32\n) -> f64".into()),
                Block::Prose("---\n\nComputes a score.\n\nSecond.".into()),
            ]
        );
    }

    #[test]
    fn an_unclosed_fence_keeps_its_text() {
        assert_eq!(
            blocks("text\n```rust\nfn a()"),
            [Block::Prose("text".into()), Block::Code("rust".into(), "fn a()".into())]
        );
    }

    #[test]
    fn a_long_data_class_constructor_gets_a_line_per_parameter() {
        let wrapped = |t: &str| wrap_constructor(t).unwrap();
        assert_eq!(
            wrapped(
                "data class Opts(val region: String, val tags: Map<String, List<Pair<Int, String>>> = emptyMap(), val note: String = \"a, b\")"
            ),
            "data class Opts(\n    val region: String,\n    val tags: Map<String, List<Pair<Int, String>>> = emptyMap(),\n    val note: String = \"a, b\"\n)"
        );
        assert_eq!(
            wrapped(
                "data class Opts(val on: (Int, String) -> Unit, val joined: String = join(\"a, b\", \"c\"), val last: Int = 1,)"
            ),
            "data class Opts(\n    val on: (Int, String) -> Unit,\n    val joined: String = join(\"a, b\", \"c\"),\n    val last: Int = 1,\n)"
        );
        assert_eq!(
            wrapped(
                "internal data class Box<T>(val first: T, val second: T, val third: List<T> = emptyList()) : Container<T>"
            ),
            "internal data class Box<T>(\n    val first: T,\n    val second: T,\n    val third: List<T> = emptyList()\n) : Container<T>"
        );
    }

    #[test]
    fn other_declarations_stay_as_they_are() {
        for t in [
            "data class Point(val x: Int, val y: Int)",
            "data class Opts(\n    val region: String,\n    val service: String = \"standard\",\n    val postalCode: String\n)",
            "data class Opts(val region: String, val service: String = \"standard\", val postalCode: String, val",
            "data class Record @Inject(a, b) constructor(val region: String, val service: String = \"standard\", val x: Int)",
            "class Opts(val region: String, val service: String = \"standard\", val postalCode: String, val x: Int)",
        ] {
            assert_eq!(wrap_constructor(t), None, "{t}");
        }
    }

    #[test]
    fn a_string_template_in_a_quoted_value_leaves_the_signature_alone() {
        let t =
            "data class Opts(val region: String, val greeting: String = \"hi ${name(\"x\")}\", val postalCode: String)";
        assert_eq!(wrap_constructor(t), None);
    }

    #[test]
    fn only_the_signature_block_of_a_kotlin_answer_is_wrapped() {
        let long = "data class Opts(val region: String, val service: String = \"standard\", val postalCode: String, val x: Int)";
        let wrapped = wrap_constructor(long).unwrap();
        let code = |lang: &str| Block::Code(lang.into(), long.into());
        let run = |mut blocks: Vec<Block>, doc: &str| {
            wrap_signature(&mut blocks, doc);
            blocks
        };
        let diagnostics = Block::Prose("unresolved reference\n\n---".into());
        assert_eq!(run(vec![code("kotlin"), code("kotlin")], "fake")[1], code("kotlin"));
        assert_eq!(run(vec![code("kotlin")], "fake"), [Block::Code("kotlin".into(), wrapped.clone())]);
        assert_eq!(run(vec![code("Kotlin")], "fake"), [Block::Code("Kotlin".into(), wrapped.clone())]);
        assert_eq!(run(vec![code("")], "kotlin"), [Block::Code(String::new(), wrapped.clone())]);
        assert_eq!(run(vec![code("")], "scala"), [code("")]);
        assert_eq!(run(vec![code("scala")], "kotlin"), [code("scala")]);
        let after = run(vec![diagnostics.clone(), code("kotlin"), code("kotlin")], "fake");
        assert_eq!(after, [diagnostics.clone(), Block::Code("kotlin".into(), wrapped), code("kotlin")]);
        let (docs, more) = (Block::Prose("some docs".into()), Block::Prose("more".into()));
        let example_then_docs = vec![docs, code("kotlin"), more];
        assert_eq!(run(example_then_docs.clone(), "fake"), example_then_docs);
    }

    #[test]
    fn the_signature_below_the_documentation_of_kotlin_lsp_is_wrapped() {
        let answer = "A [Order](file:///Order.kt#2,12) of the shop.\n```kotlin\nval example = 1\n```\n````kotlin\ndata class Order(val id: Long, val customer: String?, val lines: Map<String, String> = ..., val total: Double = ...)\n````\n";
        let mut answer = blocks(answer);
        wrap_signature(&mut answer, "kotlin");
        assert_eq!(answer.len(), 3);
        assert_eq!(answer[1], Block::Code("kotlin".into(), "val example = 1".into()));
        let signature = "data class Order(\n    val id: Long,\n    val customer: String?,\n    val lines: Map<String, String> = ...,\n    val total: Double = ...\n)";
        assert_eq!(answer[2], Block::Code("kotlin".into(), signature.into()));
    }

    #[test]
    fn a_longer_fence_keeps_a_shorter_one_inside() {
        assert_eq!(blocks("````md\n```\nx\n```\n````"), [Block::Code("md".into(), "```\nx\n```".into())]);
    }
}
