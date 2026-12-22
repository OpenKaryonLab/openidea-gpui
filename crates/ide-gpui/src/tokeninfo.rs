//! Inspect Semantic Token: a panel in the editor, in the frame of the pinned Quick Documentation, that explains the token at
//! the caret. It reads the answer the semantic highlighting already got (`Semantic` in `hints.rs`) and is recomputed in
//! the render, so it asks the server for nothing and holds no observer or timer: closing it drops the flag and that is all.

use crate::editor::DocView;
use crate::hints::{FileKind, TOKEN_TYPES, host_token_name};
use crate::locale::text as tr;
use crate::lsp::{offset_of, pos_at};
use crate::theme;
use gpui_kit::component::input::{HighlightStyleResolver, Rope, RopeExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::event::ServerStatus;
use ide_core::{IdeError, Pos};
use ide_lsp::types::SemanticTokens;
use std::cell::RefCell;
use std::rc::Rc;

/// The tallest the pinned Quick Documentation window gets (`quickdoc.rs`); the panel sits below it.
const QUICK_DOC_HEIGHT: f32 = 320.;

/// Below the problem counter of the editor (`deco_ui::inspection`: 4 px from the top, 22 px high), which would cover the close button.
const INSPECTION_BELOW: Pixels = px(30.);

actions!(tokeninfo, [InspectSemanticToken]);

/// The last answer of the language service, or why there is none, and the text it was asked for.
pub struct Last {
    pub text: Rope,
    /// `Ok(None)`: the host found no server able to give tokens.
    pub answer: Result<Option<SemanticTokens>, IdeError>,
    /// The states of the file's servers when an `Ok(None)` came in; filled by `publish`.
    pub servers: Vec<ServerStatus>,
    pub file: FileKind,
    /// Of a server that answers by range: the first and last lines asked for so far.
    pub asked: Vec<(u32, u32)>,
}

impl Default for Last {
    fn default() -> Self {
        Self { text: Rope::new(), answer: Ok(None), servers: Vec::new(), file: FileKind::default(), asked: Vec::new() }
    }
}

impl Last {
    /// The server can't send the whole file's tokens: the lines on screen are asked for as they come into view.
    pub fn by_range(&self) -> bool {
        matches!(&self.answer, Ok(Some(tokens)) if tokens.by_range)
    }
}

/// Shared by the highlighting, which fills it, and the inspector, which reads it.
pub type Answer = Rc<RefCell<Option<Last>>>;

/// Keeps `last` and has the panel, when open, draw it.
pub fn publish(answer: &Answer, view: Option<Entity<DocView>>, mut last: Last, cx: &mut App) {
    if let (Ok(None), Some(view)) = (&last.answer, &view) {
        last.servers = view.read(cx).server_states().unwrap_or_default();
    }
    *answer.borrow_mut() = Some(last);
    if let Some(view) = view.filter(|v| v.read(cx).inspecting_token()) {
        view.update(cx, |_, cx| cx.notify());
    }
}

/// A name of the server's legend; an index the legend does not have stays a number.
#[derive(Clone, Debug, PartialEq)]
pub enum Name {
    Legend(String),
    Unknown(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Why {
    /// The type has no highlight rule: the syntax highlighting colours the word.
    NoRule,
    /// The rule names a highlight the theme has no style for.
    NoStyle(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Applied {
    Highlight { name: &'static str, colour: Option<Hsla> },
    Syntax(Why),
}

/// Who gave the token.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Server(Option<String>),
    Plugin,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub text: String,
    /// 1-based line and column in characters, as the status bar shows the caret.
    pub from: (u32, u32),
    pub to: (u32, u32),
    pub source: Source,
    pub kind: Name,
    pub modifiers: Vec<Name>,
    pub applied: Applied,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The file has no language service (plain text, a large file) or no server serves it.
    NoServer,
    /// A server serves the file but is not running.
    NotReady(ServerStatus),
    /// No answer yet, or the one there is was asked for other text.
    Waiting,
    /// The servers run and have no semantic tokens to give.
    NoTokens,
    /// The request failed (an untrusted project, an error, a timeout); the reason.
    Failed(String),
    /// Answered, but nothing at the caret; the server's name.
    NoToken(Option<String>),
    Token(Box<Found>),
}

fn name(list: &[String], index: usize) -> Name {
    list.get(index).cloned().map_or(Name::Unknown(index), Name::Legend)
}

fn applied(
    tokens: &SemanticTokens,
    t: &[u32; 5],
    word: &str,
    file: &FileKind,
    style: &impl Fn(&str) -> Option<HighlightStyle>,
) -> Applied {
    let Some(i) = host_token_name(t, &tokens.token_types, &tokens.token_modifiers, word, file) else {
        return Applied::Syntax(Why::NoRule);
    };
    let highlight = TOKEN_TYPES[i];
    match style(highlight) {
        Some(s) => Applied::Highlight { name: highlight, colour: s.color },
        None => Applied::Syntax(Why::NoStyle(highlight)),
    }
}

/// What the highlighting does with the token at `offset` of `text`. `style` is the theme's lookup of a highlight name and
/// `now` the state of the servers of the file. The painting lets the later of overlapping tokens win, so the last
/// non-empty token over the caret that gets a highlight is shown; when none gets one, the last token over it and why.
/// With no token over the caret, one the caret stands right behind counts.
pub fn inspect(
    last: Option<&Last>,
    text: &Rope,
    offset: usize,
    now: &[ServerStatus],
    style: impl Fn(&str) -> Option<HighlightStyle>,
) -> Outcome {
    let Some(last) = last.filter(|l| l.text.len() == text.len() && l.text == *text) else { return Outcome::Waiting };
    let tokens = match &last.answer {
        Err(e) => return Outcome::Failed(e.message.clone()),
        Ok(Some(tokens)) => tokens,
        Ok(None) => {
            let up = |s: &ServerStatus| matches!(s, ServerStatus::Ready | ServerStatus::Busy);
            return if now.is_empty() {
                Outcome::NoServer
            } else if let Some(down) = now.iter().find(|s| !up(s)) {
                Outcome::NotReady(*down)
            } else if !last.servers.iter().all(up) {
                // Asked while a server was still down: its answer says nothing about the server that runs now.
                Outcome::Waiting
            } else {
                Outcome::NoTokens
            };
        }
    };
    let caret = pos_at(text, offset);
    let all = tokens.data.as_chunks::<5>().0;
    let lo = all.partition_point(|t| t[0] < caret.line);
    let hi = all.partition_point(|t| (t[0], t[1]) <= (caret.line, caret.col));
    let line = (lo..hi).filter(|&i| all[i][2] > 0);
    let mut over: Vec<usize> = line.clone().filter(|&i| caret.col < all[i][1] + all[i][2]).collect();
    if over.is_empty() {
        over = line.filter(|&i| caret.col == all[i][1] + all[i][2]).collect();
    }
    let span = |t: &[u32; 5]| (offset_of(text, Pos::new(t[0], t[1])), offset_of(text, Pos::new(t[0], t[1] + t[2])));
    let applied = |i: usize| {
        let (start, end) = span(&all[i]);
        applied(tokens, &all[i], &text.slice(start..end).to_string(), &last.file, &style)
    };
    let shown = over
        .iter()
        .rev()
        .map(|&i| (i, applied(i)))
        .find(|(_, a)| matches!(a, Applied::Highlight { .. }))
        .or_else(|| over.last().map(|&i| (i, applied(i))));
    let Some((index, applied)) = shown else { return Outcome::NoToken(tokens.server.clone()) };
    let t = all[index];
    let (start, end) = span(&t);
    let (from, to) = (text.offset_to_position(start), text.offset_to_position(end));
    let modifiers = (0..32).filter(|bit| t[4] >> bit & 1 == 1).map(|bit| name(&tokens.token_modifiers, bit)).collect();
    let source = if tokens.plugin_tokens.binary_search(&(index as u32)).is_ok() {
        Source::Plugin
    } else {
        Source::Server(tokens.server.clone())
    };
    Outcome::Token(Box::new(Found {
        text: text.slice(start..end).to_string(),
        from: (from.line + 1, from.character + 1),
        to: (to.line + 1, to.character + 1),
        source,
        kind: name(&tokens.token_types, t[3] as usize),
        modifiers,
        applied,
    }))
}

impl DocView {
    pub fn inspecting_token(&self) -> bool {
        self.token_panel
    }

    pub fn toggle_token_inspector(&mut self, cx: &mut Context<Self>) {
        self.token_panel = !self.token_panel;
        cx.notify();
    }

    /// Escape: whether a panel was open.
    pub(crate) fn close_token_inspector(&mut self) -> bool {
        std::mem::take(&mut self.token_panel)
    }

    /// What the panel shows now.
    pub fn token_outcome(&self, cx: &App) -> Outcome {
        if self.provider().is_none() {
            return Outcome::NoServer;
        }
        let state = self.state.read(cx);
        let theme = theme::highlight(cx);
        let answer = self.hints().answer();
        let last = answer.borrow();
        let servers = match last.as_ref().map(|l| &l.answer) {
            Some(Ok(None)) => match self.server_states() {
                Ok(servers) => servers,
                Err(e) => return Outcome::Failed(e.message),
            },
            _ => Vec::new(),
        };
        let grammar = state.language_name();
        inspect(last.as_ref(), state.text(), state.cursor(), &servers, |n| {
            HighlightStyleResolver::style_in(&*theme, &grammar, n)
        })
    }

    /// The state of the servers of this file as the host already knows it; nothing is asked of a server.
    fn server_states(&self) -> Result<Vec<ServerStatus>, IdeError> {
        let (host, window) = (&self.backend.host, &self.backend.window);
        let serving = ide_host::ops::lsp::lsp_document_servers(host, window, self.doc)?;
        let all = ide_host::ops::lsp::lsp_servers(host, window)?;
        Ok(all.into_iter().filter(|s| serving.contains(&s.id)).map(|s| s.status).collect())
    }
}

pub fn hex(colour: Hsla) -> String {
    let c = Rgba::from(colour);
    let byte = |v: f32| (v * 255.).round() as u8;
    format!("#{:02X}{:02X}{:02X}", byte(c.r), byte(c.g), byte(c.b))
}

fn show(name: &Name) -> String {
    match name {
        Name::Legend(n) => n.clone(),
        Name::Unknown(i) => crate::locale::message("unknown ({n})", "n", &i.to_string()),
    }
}

fn state_text(status: ServerStatus) -> &'static str {
    match status {
        ServerStatus::Starting => "starting",
        ServerStatus::Crashed => "crashed",
        ServerStatus::Stopped => "stopped",
        ServerStatus::Missing => "not installed",
        ServerStatus::Misconfigured => "not configured",
        ServerStatus::Ready | ServerStatus::Busy => "running",
    }
}

fn place(found: &Found) -> String {
    let ((l1, c1), (l2, c2)) = (found.from, found.to);
    format!("{l1}:{c1} \u{2013} {l2}:{c2}")
}

pub fn view(v: &DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    if !v.token_panel {
        return None;
    }
    let p = theme::palette(cx);
    let (fg, muted) = (p.fg, p.fg_muted);
    let row = |label: &'static str, value: AnyElement| {
        div()
            .flex()
            .gap_2()
            .child(div().w(px(72.)).flex_none().text_color(muted).child(tr(label)))
            .child(div().flex_1().min_w_0().child(value))
            .into_any_element()
    };
    let plain = |t: String| div().child(t).into_any_element();
    let note = |t: &'static str| div().text_color(muted).child(tr(t)).into_any_element();
    let mut rows = Vec::new();
    match v.token_outcome(cx) {
        Outcome::NoServer => rows.push(note("No language service for this file")),
        Outcome::Waiting => rows.push(note("Waiting for the server")),
        Outcome::NoTokens => rows.push(note("The server gives no semantic tokens")),
        Outcome::NotReady(status) => rows.push(
            div()
                .text_color(muted)
                .child(crate::locale::message("The language server is {state}", "state", &tr(state_text(status))))
                .into_any_element(),
        ),
        Outcome::Failed(reason) => {
            rows.push(note("The server did not answer"));
            rows.push(div().text_color(muted).child(reason).into_any_element());
        }
        Outcome::NoToken(server) => {
            rows.push(note("No semantic token at the caret"));
            rows.extend(server.map(|s| row("Server", plain(s))));
        }
        Outcome::Token(found) => {
            rows.push(row(
                "Token",
                div().font_family(theme::CODE_FONT).text_color(fg).child(found.text.clone()).into_any_element(),
            ));
            rows.push(row("Range", plain(place(&found))));
            let server = match &found.source {
                Source::Server(Some(s)) => s.clone(),
                Source::Server(None) => tr("unknown").to_string(),
                Source::Plugin => tr("Plugin").to_string(),
            };
            rows.push(row("Server", plain(server)));
            rows.push(row("Type", plain(show(&found.kind))));
            let modifiers = if found.modifiers.is_empty() {
                tr("none").to_string()
            } else {
                found.modifiers.iter().map(show).collect::<Vec<_>>().join(", ")
            };
            rows.push(row("Modifiers", plain(modifiers)));
            let applied = match &found.applied {
                Applied::Highlight { name, colour } => div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(plain((*name).to_owned()))
                    .children(colour.map(|c| {
                        div()
                            .size(px(10.))
                            .flex_none()
                            .rounded_sm()
                            .border_1()
                            .border_color(p.border)
                            .bg(c)
                            .into_any_element()
                    }))
                    .children(colour.map(|c| div().text_color(muted).child(hex(c)).into_any_element()))
                    .into_any_element(),
                Applied::Syntax(why) => {
                    let reason = match why {
                        Why::NoRule => tr("syntax highlighting (the type has no highlight rule)").to_string(),
                        Why::NoStyle(n) => {
                            crate::locale::message("syntax highlighting (the theme has no style for {n})", "n", n)
                        }
                    };
                    plain(reason)
                }
            };
            rows.push(row("Applied", applied));
        }
    }
    let panel = div()
        .id("token-inspector")
        .debug_selector(|| "token-inspector".into())
        .relative()
        .w(px(340.))
        .max_w_full()
        .max_h_full()
        .overflow_y_scroll()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(p.border_popup)
        .bg(p.popup)
        .text_color(fg)
        .text_size(px(13.))
        .occlude()
        .child(
            div()
                .flex()
                .items_center()
                .pb_1()
                .child(div().flex_1().min_w_0().truncate().text_color(muted).child(tr("Semantic Token")))
                .child(
                    div()
                        .id("token-inspector-close")
                        .debug_selector(|| "token-inspector-close".into())
                        .size(px(20.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(theme::metrics::control_radius())
                        .hover(|d| d.bg(p.toolbar_hover))
                        .tooltip(theme::tooltip(tr("Close")))
                        .child(crate::icons::icon("close", px(12.), cx))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_token_inspector();
                            this.state.read(cx).focus_handle(cx).focus(window, cx);
                            cx.notify();
                        })),
                ),
        )
        .child(div().flex().flex_col().gap_1().children(rows));
    Some(
        div()
            .absolute()
            .right(crate::lane::WIDTH + px(8.))
            .bottom_2()
            .max_w_full()
            .when(v.quick.is_pinned(), |d| d.top(px(QUICK_DOC_HEIGHT + 16.)))
            .when(!v.quick.is_pinned(), |d| d.top(INSPECTION_BELOW))
            .child(panel)
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn strings(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn last(text: &str, data: Vec<u32>, types: &[&str], modifiers: &[&str]) -> Last {
        Last {
            text: Rope::from_str(text),
            answer: Ok(Some(SemanticTokens {
                data,
                token_types: strings(types),
                token_modifiers: strings(modifiers),
                server: Some("fake".into()),
                plugin_tokens: Vec::new(),
                by_range: false,
            })),
            servers: Vec::new(),
            ..Default::default()
        }
    }

    fn red(name: &str) -> Option<HighlightStyle> {
        (name != "none").then_some(HighlightStyle { color: Some(hsla(0., 1., 0.5, 1.)), ..Default::default() })
    }

    fn look(answer: &Last, text: &str, offset: usize) -> Outcome {
        inspect(Some(answer), &Rope::from_str(text), offset, &[], red)
    }

    fn found(outcome: Outcome) -> Found {
        match outcome {
            Outcome::Token(f) => *f,
            other => panic!("no token: {other:?}"),
        }
    }

    const RUST_ANALYZER: [&str; 6] = ["comment", "decorator", "enumMember", "enum", "function", "interface"];
    const TYPESCRIPT: [&str; 6] = ["class", "enum", "interface", "namespace", "typeParameter", "type"];

    #[test]
    fn one_index_names_the_type_of_each_servers_legend() {
        let text = "score(1)\n";
        let data = vec![0, 0, 5, 4, 0];
        let ra = found(look(&last(text, data.clone(), &RUST_ANALYZER, &[]), text, 2));
        let ts = found(look(&last(text, data, &TYPESCRIPT, &[]), text, 2));
        assert_eq!(ra.kind, Name::Legend("function".into()));
        assert_eq!(ts.kind, Name::Legend("typeParameter".into()));
        assert!(matches!(ra.applied, Applied::Highlight { name: "function.call", .. }));
        assert!(matches!(ts.applied, Applied::Highlight { name: "type", .. }));
        assert_eq!(ra.text, "score");
        assert_eq!((ra.from, ra.to), ((1, 1), (1, 6)));
        assert_eq!(ra.source, Source::Server(Some("fake".into())));
    }

    #[test]
    fn a_token_after_a_non_bmp_character_has_its_own_range_and_text() {
        let text = "\u{1F600} xy = 1;\n";
        // The emoji is two UTF-16 units and one character: `xy` starts at unit 3, character 2.
        let f = found(look(&last(text, vec![0, 3, 2, 0, 0], &["variable"], &[]), text, text.find("xy").unwrap()));
        assert_eq!(f.text, "xy");
        assert_eq!((f.from, f.to), ((1, 3), (1, 5)));
    }

    #[test]
    fn modifiers_decode_and_a_bit_outside_the_legend_is_unknown() {
        let text = "let x;\n";
        let legend = ["declaration", "static", "readonly"];
        let f = found(look(&last(text, vec![0, 4, 1, 0, 0b1_0101], &["variable"], &legend), text, 4));
        assert_eq!(
            f.modifiers,
            [Name::Legend("declaration".into()), Name::Legend("readonly".into()), Name::Unknown(4)]
        );
    }

    #[test]
    fn a_declaration_modifier_changes_the_highlight_like_the_painting_does() {
        let text = "fn f() {}\n";
        let declared = found(look(&last(text, vec![0, 3, 1, 0, 1], &["function"], &["declaration"]), text, 3));
        assert!(matches!(declared.applied, Applied::Highlight { name: "function", .. }));
    }

    #[test]
    fn a_type_outside_the_legend_shows_its_number_and_falls_back() {
        let text = "x\n";
        let f = found(look(&last(text, vec![0, 0, 1, 9, 0], &["variable"], &[]), text, 0));
        assert_eq!(f.kind, Name::Unknown(9));
        assert_eq!(f.applied, Applied::Syntax(Why::NoRule));
        assert_eq!(show(&f.kind), "unknown (9)");
    }

    #[test]
    fn a_type_without_a_rule_or_a_style_falls_back_with_its_reason() {
        let text = "x\n";
        let rope = Rope::from_str(text);
        let odd = found(look(&last(text, vec![0, 0, 1, 0, 0], &["event"], &[]), text, 0));
        assert_eq!(odd.applied, Applied::Syntax(Why::NoRule));
        let answer = last(text, vec![0, 0, 1, 0, 0], &["variable"], &[]);
        let bare = found(inspect(Some(&answer), &rope, 0, &[], |_| None));
        assert_eq!(bare.applied, Applied::Syntax(Why::NoStyle("variable")));
    }

    #[test]
    fn the_highlight_carries_the_themes_colour() {
        let text = "x\n";
        let f = found(look(&last(text, vec![0, 0, 1, 0, 0], &["keyword"], &[]), text, 0));
        let Applied::Highlight { colour: Some(c), .. } = f.applied else { panic!("no colour") };
        assert_eq!(hex(c), "#FF0000");
    }

    #[test]
    fn an_answer_for_other_text_is_waiting_never_data() {
        let answer = last("let a;\n", vec![0, 0, 3, 0, 0], &["keyword"], &[]);
        assert_eq!(look(&answer, "let b;\n", 0), Outcome::Waiting);
        assert_eq!(look(&answer, "let ab;\n", 0), Outcome::Waiting);
        assert_eq!(inspect(None, &Rope::from_str("let a;\n"), 0, &[], red), Outcome::Waiting);
    }

    #[test]
    fn the_caret_between_tokens_or_in_blank_space_has_no_token() {
        let text = "let  x;\n";
        let answer = last(text, vec![0, 0, 3, 0, 0, 0, 5, 1, 0, 0], &["keyword"], &[]);
        assert_eq!(found(look(&answer, text, 3)).text, "let");
        assert_eq!(look(&answer, text, 4), Outcome::NoToken(Some("fake".into())));
        assert_eq!(found(look(&answer, text, 5)).text, "x");
    }

    #[test]
    fn of_nested_tokens_the_last_one_with_a_highlight_is_shown() {
        let text = "abcdef\n";
        // `abcdef` (variable), `bcd` inside it (an event: no rule), `c` inside that (variable again).
        let types = ["variable", "event"];
        let nested = last(text, vec![0, 0, 6, 0, 0, 0, 1, 3, 1, 0, 0, 2, 1, 0, 0], &types, &[]);
        assert_eq!(found(look(&nested, text, 2)).text, "c");
        assert_eq!(found(look(&nested, text, 1)).text, "abcdef");
        let without_a_rule = last(text, vec![0, 0, 6, 1, 0, 0, 1, 3, 1, 0], &types, &[]);
        let f = found(look(&without_a_rule, text, 2));
        assert_eq!((f.text.as_str(), f.applied), ("bcd", Applied::Syntax(Why::NoRule)));
    }

    #[test]
    fn of_two_tokens_with_the_same_start_the_later_one_is_shown() {
        let text = "abcdef\n";
        let answer = last(text, vec![0, 0, 3, 0, 0, 0, 0, 6, 1, 0], &["variable", "keyword"], &[]);
        let f = found(look(&answer, text, 1));
        assert_eq!(f.kind, Name::Legend("keyword".into()));
        assert_eq!(f.text, "abcdef");
    }

    #[test]
    fn a_zero_length_token_is_never_shown() {
        let text = "abc\n";
        let answer = last(text, vec![0, 0, 3, 0, 0, 0, 1, 0, 1, 0], &["variable", "keyword"], &[]);
        assert_eq!(found(look(&answer, text, 1)).kind, Name::Legend("variable".into()));
        let alone = last(text, vec![0, 1, 0, 1, 0], &["variable", "keyword"], &[]);
        assert_eq!(look(&alone, text, 1), Outcome::NoToken(Some("fake".into())));
    }

    #[test]
    fn no_answer_is_told_apart_by_the_state_of_the_servers() {
        let text = "x\n";
        let none = Last {
            text: Rope::from_str(text),
            answer: Ok(None),
            servers: vec![ServerStatus::Ready],
            ..Default::default()
        };
        let ask = |servers: &[ServerStatus]| inspect(Some(&none), &Rope::from_str(text), 0, servers, red);
        assert_eq!(ask(&[]), Outcome::NoServer);
        assert_eq!(ask(&[ServerStatus::Starting]), Outcome::NotReady(ServerStatus::Starting));
        assert_eq!(ask(&[ServerStatus::Crashed, ServerStatus::Ready]), Outcome::NotReady(ServerStatus::Crashed));
        assert_eq!(ask(&[ServerStatus::Busy]), Outcome::NoTokens);
        let early = Last {
            text: Rope::from_str(text),
            answer: Ok(None),
            servers: vec![ServerStatus::Starting],
            ..Default::default()
        };
        let now = inspect(Some(&early), &Rope::from_str(text), 0, &[ServerStatus::Busy], red);
        assert_eq!(now, Outcome::Waiting);
    }

    #[test]
    fn a_failed_request_is_its_own_outcome_with_the_reason() {
        let failed = Last {
            text: Rope::from_str("x\n"),
            answer: Err(IdeError::unavailable("Restricted mode: trust the project to run language servers")),
            servers: Vec::new(),
            ..Default::default()
        };
        let outcome = inspect(Some(&failed), &Rope::from_str("x\n"), 0, &[], red);
        assert_eq!(outcome, Outcome::Failed("Restricted mode: trust the project to run language servers".into()));
    }

    #[test]
    fn plugin_tokens_are_named_one_by_one() {
        let text = "ab\n";
        let mut answer = last(text, vec![0, 0, 1, 0, 0, 0, 1, 1, 0, 0], &["variable"], &[]);
        let Ok(Some(tokens)) = &mut answer.answer else { unreachable!() };
        tokens.plugin_tokens = vec![1];
        assert_eq!(found(look(&answer, text, 0)).source, Source::Server(Some("fake".into())));
        assert_eq!(found(look(&answer, text, 1)).source, Source::Plugin);
    }
}
