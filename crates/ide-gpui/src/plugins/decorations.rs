//! What plugins draw over files: marked text, messages at line ends and hover cards in the editors, and the badges,
//! notes, colours and icons of files in the Project view.

use super::ui::{self, RunCommand};
use crate::backend::Backend;
use crate::ctxpop::{self, Row};
use crate::editor::DocView;
use crate::lsp::Slot;
use crate::theme::{self, Palette, metrics};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{
    EditorState, InlayHint, Rope, RopeExt as _, TextDecoration, TextDecorationCollection,
};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;
use ide_host::plugins::commands;
use ide_host::plugins::ui_points::file_icon_asset;
use ide_host::plugins::{DecorationSet, PluginHost};
use ide_plugin::{
    CardAction, Decoration, DecorationColors, DecorationFont, DecorationFontFamily, DecorationFontStyle,
    DecorationFontWeight, FileDecoration, SyntaxNodeSnapshot,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation as _;

/// How long the text rests before the plugins are asked to colour it, and the wait for a parse under way.
const SYNTAX_DELAY: Duration = Duration::from_millis(50);
/// Colours the host or a slow plugin did not answer are asked for again after these waits.
const SYNTAX_RETRIES: [Duration; 3] = [Duration::from_millis(250), Duration::from_secs(1), Duration::from_secs(4)];
const PARSE_POLL: Duration = Duration::from_millis(100);
const MAX_SYNTAX_NODES: usize = 8192;
/// How much higher than its text a label is.
const LABEL_HEIGHT: f32 = 1.3;

/// The published sets by plugin, the languages whose text plugins colour, and a count of the plugin changes.
#[derive(Default)]
struct Published {
    sets: BTreeMap<String, Vec<DecorationSet>>,
    languages: Vec<String>,
    rev: u64,
}

impl Global for Published {}

/// Replaces what `plugin` published.
pub fn set(plugins: &PluginHost, plugin: &str, mut sets: Vec<DecorationSet>, cx: &mut App) {
    sets.retain(|s| plugins.is_enabled_for_path(plugin, Some(&s.root)));
    let known = cx.try_global::<Published>().and_then(|p| p.sets.get(plugin));
    if known == Some(&sets) || (known.is_none() && sets.is_empty()) {
        return;
    }
    let all = &mut cx.default_global::<Published>().sets;
    if sets.is_empty() {
        all.remove(plugin);
    } else {
        all.insert(plugin.to_owned(), sets);
    }
}

/// Catches up with everything published, for a window opened later or a plugin that went away.
pub fn refresh(plugins: &PluginHost, cx: &mut App) {
    let mut sets: BTreeMap<_, _> = plugins.decoration_sets().into_iter().collect();
    for (plugin, sets) in &mut sets {
        sets.retain(|s| plugins.is_enabled_for_path(plugin, Some(&s.root)));
    }
    sets.retain(|_, s| !s.is_empty());
    let languages = plugins.syntax_decoration_languages();
    let known = cx.try_global::<Published>();
    let same = known.map_or(sets.is_empty() && languages.is_empty(), |p| {
        p.sets == sets && p.languages.is_empty() && languages.is_empty()
    });
    if !same {
        let all = cx.default_global::<Published>();
        (all.sets, all.languages) = (sets, languages);
        all.rev += 1;
    }
}

/// Calls `f` when a plugin publishes.
pub fn observe<T: 'static>(cx: &mut Context<T>, f: impl FnMut(&mut T, &mut Context<T>) + 'static) -> Subscription {
    cx.default_global::<Published>();
    cx.observe_global::<Published>(f)
}

/// What plugins say about the file or folder at `path` of the project at `root`, each with its plugin.
pub fn of_file(root: &Path, path: &Path, cx: &App) -> Vec<(String, FileDecoration)> {
    let Some(all) = cx.try_global::<Published>() else { return Vec::new() };
    all.sets
        .iter()
        .flat_map(|(plugin, sets)| sets.iter().map(move |s| (plugin, s)))
        .filter(|(_, s)| s.tree && *s.path == *path && *s.root == *root)
        .filter_map(|(plugin, s)| Some((plugin.clone(), s.file.clone()?)))
        .collect()
}

/// The icon a plugin gave the file.
pub fn file_icon(list: &[(String, FileDecoration)], backend: &Backend, cx: &mut App) -> Option<AnyElement> {
    let (plugin, id) = list.iter().find_map(|(plugin, d)| Some((plugin, d.icon.as_ref()?)))?;
    let host = backend.plugins()?;
    ui::icon(plugin, "icon.svg", |dark| file_icon_asset(id, dark), metrics::ICON, Some(&host), cx)
}

/// The colour of a style's text, in the Project view and at line ends.
pub fn style_color(style: &str, p: &Palette) -> Option<Hsla> {
    Some(match style {
        "highlight" => p.accent,
        "search" => p.search_match,
        "added" => p.vcs_added,
        "modified" => p.vcs_modified,
        "removed" => p.vcs_deleted,
        "warning" => p.warning,
        "error" => p.danger,
        "info" => p.info,
        "typo" => p.success,
        "weak" | "muted" => p.fg_muted,
        "underline" | "strikethrough" => p.editor_fg,
        _ => return None,
    })
}

fn hex(color: Option<&String>) -> Option<Hsla> {
    Some(Rgba::try_from(color?.as_str()).ok()?.into())
}

fn weight_of(font: Option<&DecorationFont>) -> Option<FontWeight> {
    Some(match font?.weight? {
        DecorationFontWeight::Normal => FontWeight::NORMAL,
        DecorationFontWeight::Medium => FontWeight::MEDIUM,
        DecorationFontWeight::Semibold => FontWeight::SEMIBOLD,
        DecorationFontWeight::Bold => FontWeight::BOLD,
    })
}

fn slant_of(font: Option<&DecorationFont>) -> Option<FontStyle> {
    Some(match font?.style? {
        DecorationFontStyle::Normal => FontStyle::Normal,
        DecorationFontStyle::Italic => FontStyle::Italic,
    })
}

/// How marked text looks; `None` for a style this version does not know. The editor lays its text out in one family
/// and size, so of a font only the weight and the slant show in it.
fn mark_style(item: &Decoration, p: &Palette) -> Option<HighlightStyle> {
    let (style, colors, font) = (item.style.as_str(), item.colors.as_ref(), item.font.as_ref());
    let fill = |c: Hsla| HighlightStyle { background_color: Some(c.opacity(0.18)), ..Default::default() };
    let line = |c: Hsla, wavy: bool| HighlightStyle {
        underline: Some(UnderlineStyle { thickness: px(1.), color: Some(c), wavy }),
        ..Default::default()
    };
    let mut look = match style {
        "highlight" => fill(p.accent),
        "search" => HighlightStyle { background_color: Some(p.search_match), ..Default::default() },
        "added" => fill(p.vcs_added),
        "modified" => fill(p.vcs_modified),
        "removed" => fill(p.vcs_deleted),
        "warning" => line(p.wave_warning, true),
        "error" => line(p.wave_error, true),
        "typo" => line(p.success, true),
        "info" => line(p.info, false),
        "underline" => line(p.editor_fg, false),
        "strikethrough" => HighlightStyle {
            strikethrough: Some(StrikethroughStyle { thickness: px(1.), color: Some(p.editor_fg) }),
            ..Default::default()
        },
        "weak" | "muted" => HighlightStyle { color: Some(p.fg_muted), ..Default::default() },
        "" if colors.is_some() || font.is_some() => HighlightStyle::default(),
        _ => return None,
    };
    if let Some(colors) = colors {
        look.color = hex(colors.foreground.as_ref()).or(look.color);
        look.background_color = hex(colors.background.as_ref()).or(look.background_color);
    }
    (look.font_weight, look.font_style) = (weight_of(font), slant_of(font));
    Some(look)
}

/// One published item in this text: its range follows the edits until the plugin publishes again.
struct Mark {
    plugin: String,
    item: Decoration,
    range: Range<usize>,
}

/// The card under the pointer.
#[derive(Clone)]
struct Card {
    plugin: String,
    markdown: String,
    actions: Vec<CardAction>,
}

/// The buttons a card shows; one fewer and a More Actions menu when it has more actions.
const CARD_BUTTONS: usize = 4;

/// The menu of the actions a card has no button for. It outlives the card, which closes as the editor loses the focus.
#[derive(Clone)]
struct More {
    at: Point<Pixels>,
    plugin: String,
    actions: Vec<CardAction>,
}

/// The character at `at` with what is joined to it (an emoji sequence, a letter with its accents); empty at a line end.
fn character_at(text: &Rope, at: usize) -> Range<usize> {
    let start = text.line_start_offset(text.offset_to_point(at).row);
    let line = text.slice(start..line_end(text, at)).to_string();
    let found = line.grapheme_indices(true).map(|(i, c)| start + i..start + i + c.len()).find(|r| r.contains(&at));
    found.unwrap_or(at..at)
}

/// Where a label starts: with its character, or, when it would cross the `edge` there, so that it ends with it.
fn label_x(character: Range<Pixels>, width: Pixels, edge: Pixels) -> Pixels {
    if character.start + width > edge { character.end - width } else { character.start }
}

/// A label as it was painted last.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawnLabel {
    pub text: String,
    pub bounds: Bounds<Pixels>,
}

/// What plugins drew in one editor.
pub struct Marks {
    marks: Vec<Mark>,
    text: TextDecorationCollection,
    card: Rc<RefCell<Option<Card>>>,
    more: Rc<RefCell<Option<More>>>,
    labels: Rc<RefCell<Vec<DrawnLabel>>>,
    syntax: Syntax,
}

impl Marks {
    pub fn new(state: &mut EditorState, cx: &mut Context<EditorState>) -> Self {
        let card: Rc<RefCell<Option<Card>>> = Rc::default();
        let more: Rc<RefCell<Option<More>>> = Rc::default();
        let (shown, opened, weak) = (card.clone(), more.clone(), cx.weak_entity());
        state.lsp_mut().hover_card = Some(Rc::new(move |hover: &lsp_types::Hover, _: &mut Window, _: &mut App| {
            let card = shown.borrow().clone()?;
            let lsp_types::HoverContents::Markup(m) = &hover.contents else { return None };
            (m.value == card.markdown).then(|| action_row(&card, &opened, &weak))
        }));
        let syntax = Syntax {
            text: state.create_decorations_collection(Vec::new(), cx),
            seen: None,
            slot: Slot::default(),
            task: None,
        };
        let text = state.create_decorations_collection(Vec::new(), cx);
        Self { marks: Vec::new(), text, card, more, labels: Rc::default(), syntax }
    }

    /// The More Actions menu of a card, while it is open.
    pub fn more_menu(&self, cx: &App) -> Option<AnyElement> {
        let More { at, plugin, actions } = self.more.borrow().clone()?;
        let rows: Vec<Row> = actions.iter().enumerate().map(|(i, a)| Row::data(i, a.label.clone())).collect();
        let (picked, closed) = (self.more.clone(), self.more.clone());
        let pick = move |id: usize| -> ctxpop::Pick {
            let (more, run) = (picked.clone(), actions.get(id).map(|a| command_of(&plugin, a)));
            Box::new(move |_, window, cx| {
                more.take();
                window.refresh();
                if let Some(run) = &run {
                    window.dispatch_action(run.boxed_clone(), cx);
                }
            })
        };
        let close = move |window: &mut Window, _: &mut App| {
            closed.take();
            window.refresh();
        };
        Some(ctxpop::menu("plugin-card-menu", at, &rows, pick, close, cx).into_any_element())
    }

    pub fn is_empty(&self) -> bool {
        self.marks.is_empty()
    }

    pub fn ranges(&self) -> Vec<Range<usize>> {
        self.marks.iter().map(|m| m.range.clone()).collect()
    }

    pub fn coloured(&self, cx: &App) -> Vec<Range<usize>> {
        self.syntax.text.get_ranges(cx)
    }

    /// A setting changed: the plugins may colour the text differently.
    pub fn ask_again(&mut self) {
        if self.syntax.seen.is_some() {
            self.syntax.seen = Some((u64::MAX, 0..0, 0, 0));
        }
    }

    /// Takes the published items of `path` again, placed in the text as it is now.
    pub fn load(&mut self, path: &Path, state: &Entity<EditorState>, cx: &mut App) {
        let text = state.read(cx).text().clone();
        let offset = |pos: ide_core::Pos| {
            let row = pos.line as usize;
            if row >= text.lines_len() {
                return None;
            }
            let start = text.line_start_offset(row);
            let line = text.slice(start..text.line_end_offset(row)).to_string();
            (pos.col as usize <= line.encode_utf16().count()).then(|| start + crate::lsp::utf16_to_byte(&line, pos.col))
        };
        let p = theme::palette(cx);
        self.marks = cx
            .try_global::<Published>()
            .into_iter()
            .flat_map(|all| &all.sets)
            .flat_map(|(plugin, sets)| sets.iter().map(move |s| (plugin, s)))
            .filter(|(_, s)| !s.tree && *s.path == *path)
            .flat_map(|(plugin, s)| s.items.iter().map(move |item| (plugin, item)))
            .filter_map(|(plugin, item)| {
                let range = if item.label.is_some() {
                    character_at(&text, offset(item.range.start)?)
                } else {
                    mark_style(item, p)?;
                    offset(item.range.start)?..offset(item.range.end)?
                };
                (range.start <= range.end).then(|| Mark { plugin: plugin.clone(), item: item.clone(), range })
            })
            .collect();
        self.paint(cx);
        self.refresh_card(state, cx);
    }

    /// Moves the items through an edit of the text; those whose text is gone are dropped.
    pub fn edited(&mut self, start: usize, old_end: usize, new_end: usize) {
        // Text typed at an edge of a range stays outside it.
        let map = |at: usize, after: bool| {
            if at < start || (at == start && !after) {
                at
            } else if at >= old_end {
                at - old_end + new_end
            } else if after {
                new_end
            } else {
                start
            }
        };
        self.marks.retain_mut(|m| {
            let empty = m.range.is_empty();
            let end = map(m.range.end, false);
            let begin = if empty { end } else { map(m.range.start, true) };
            m.range = begin..end;
            // A label goes with its character.
            begin <= end && !(m.item.label.is_some() && !empty && begin == end)
        });
    }

    pub fn paint(&self, cx: &mut App) {
        let p = *theme::palette(cx);
        let marks = self
            .marks
            .iter()
            .filter(|m| !m.range.is_empty() && m.item.label.is_none())
            .filter_map(|m| Some(TextDecoration::new(m.range.clone(), mark_style(&m.item, &p)?)))
            .collect();
        self.text.set(marks, cx);
    }

    pub fn has_labels(&self) -> bool {
        self.marks.iter().any(|m| m.item.label.is_some())
    }

    /// The labels as they were painted last.
    pub fn drawn_labels(&self) -> Vec<DrawnLabel> {
        if self.has_labels() { self.labels.borrow().clone() } else { Vec::new() }
    }

    /// The labels, painted over the characters they mark; one that would cross the right edge of the text goes to the
    /// left of its character's end.
    pub fn paint_labels(&self, state: &Entity<EditorState>, cx: &App) -> impl IntoElement + use<> {
        let p = *theme::palette(cx);
        let (own, ui) = (cx.theme().mono_font_family.clone(), cx.theme().font_family.clone());
        let size = crate::viewopts::code_size();
        let labels: Vec<_> = self
            .marks
            .iter()
            .filter_map(|m| {
                let (label, font) = (m.item.label.clone()?, m.item.font.as_ref());
                let color = |of: fn(&DecorationColors) -> &Option<String>| {
                    hex(m.item.colors.as_ref().and_then(|c| of(c).as_ref()))
                };
                let family = match font.and_then(|f| f.family) {
                    Some(DecorationFontFamily::Ui) => ui.clone(),
                    Some(DecorationFontFamily::Editor | DecorationFontFamily::Monospace) | None => own.clone(),
                };
                let run = TextRun {
                    len: label.len(),
                    font: Font {
                        family,
                        weight: weight_of(font).unwrap_or(FontWeight::SEMIBOLD),
                        style: slant_of(font).unwrap_or_default(),
                        ..Font::default()
                    },
                    color: color(|c| &c.foreground).unwrap_or(p.on_accent),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let size = size * (font.and_then(|f| f.size_percent).unwrap_or(100) as f32 / 100.);
                Some((m.range.clone(), label, run, size, color(|c| &c.background).unwrap_or(p.accent)))
            })
            .collect();
        let (state, drawn) = (state.clone(), self.labels.clone());
        canvas(
            |_, _, _| (),
            move |_, _, window, cx| {
                drawn.borrow_mut().clear();
                let s = state.read(cx);
                let (Some(area), Some(row_height)) = (s.text_bounds(), s.line_height()) else { return };
                let spots: Vec<_> = labels
                    .into_iter()
                    .filter_map(|(at, label, run, size, fill)| {
                        let place = s.range_to_bounds(&at)?;
                        Some((place, at.is_empty(), label, run, size, fill))
                    })
                    .collect();
                window.with_content_mask(Some(ContentMask { bounds: area }), |window| {
                    for (place, at_end, label, run, font_size, fill) in spots {
                        let line = window.text_system().shape_line(label.clone().into(), font_size, &[run], None);
                        let height = (font_size * LABEL_HEIGHT).min(row_height);
                        let end = if at_end { place.left() } else { place.right() };
                        let x = label_x(place.left()..end, line.width, area.right());
                        let origin = point(x, place.top() + (row_height - height) / 2.);
                        let bounds = Bounds::new(origin, gpui_kit::size(line.width, height));
                        window.paint_quad(quad(
                            bounds,
                            metrics::control_radius(),
                            fill,
                            px(0.),
                            transparent_black(),
                            BorderStyle::default(),
                        ));
                        line.paint(origin, height, TextAlign::Left, None, window, cx).ok();
                        drawn.borrow_mut().push(DrawnLabel { text: label, bounds });
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }

    /// The messages, each at the end of the line its range ends on.
    pub fn messages(&self, text: &Rope, cx: &App) -> Vec<InlayHint> {
        let p = theme::palette(cx);
        self.marks
            .iter()
            .filter_map(|m| {
                let after = m.item.after.as_ref().filter(|a| !a.is_empty())?;
                let own = m.item.colors.as_ref().and_then(|c| hex(c.foreground.as_ref()));
                Some(InlayHint {
                    offset: line_end(text, m.range.end),
                    label: after.trim_start().to_owned().into(),
                    color: Some(own.or_else(|| style_color(&m.item.style, p)).unwrap_or(p.fg_muted)),
                })
            })
            .collect()
    }

    /// The card at `offset`: of a message when the pointer is past the end of the line's text, else of marked text.
    pub fn hover(&self, offset: usize, past_end: bool, text: &Rope) -> Option<lsp_types::Hover> {
        let label = |m: &&Mark| m.item.after.is_some() && line_end(text, m.range.end) == offset;
        let over = |m: &&Mark| m.range.start <= offset && offset < m.range.end;
        let has_card = |m: &&Mark| m.item.markdown_hover.is_some() || m.item.hover.is_some();
        let marks = || self.marks.iter().filter(has_card);
        let mark = if past_end { marks().find(label) } else { marks().rev().find(over) }?;
        let range = if past_end {
            // The last character of the line keeps the card's place and holds it open over the message.
            let start = text.line_start_offset(text.offset_to_point(offset).row);
            let last = text.slice(start..offset).to_string().chars().next_back().map_or(0, char::len_utf8);
            offset - last..offset
        } else {
            mark.range.clone()
        };
        let range = lsp_types::Range::new(text.offset_to_position(range.start), text.offset_to_position(range.end));
        Some(self.card_of(mark, Some(range)))
    }

    fn card_of(&self, mark: &Mark, range: Option<lsp_types::Range>) -> lsp_types::Hover {
        let (kind, value) = match (&mark.item.markdown_hover, &mark.item.hover) {
            (Some(markdown), _) => (lsp_types::MarkupKind::Markdown, markdown.clone()),
            (None, plain) => (lsp_types::MarkupKind::PlainText, escape(plain.as_deref().unwrap_or_default())),
        };
        let actions = mark.item.actions.clone();
        *self.card.borrow_mut() = Some(Card { plugin: mark.plugin.clone(), markdown: value.clone(), actions });
        lsp_types::Hover { contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent { kind, value }), range }
    }

    /// The card on screen shows what its plugin says now, or goes away with its item.
    fn refresh_card(&self, state: &Entity<EditorState>, cx: &mut App) {
        let Some(shown) = self.card.borrow().clone() else { return };
        let s = state.read(cx);
        let Some(popover) = s.hover_popover() else { return };
        if !matches!(&popover.hover.contents, lsp_types::HoverContents::Markup(m) if m.value == shown.markdown) {
            return;
        }
        let at = popover.symbol_range.clone();
        let text = s.text();
        let mark = self.marks.iter().filter(|m| m.plugin == shown.plugin).find(|m| {
            (m.item.markdown_hover.is_some() || m.item.hover.is_some())
                && (m.range == at || (m.item.after.is_some() && line_end(text, m.range.end) == at.end))
        });
        let hover = mark.map(|m| self.card_of(m, popover.hover.range));
        state.update(cx, |s, cx| s.replace_hover(hover, cx));
    }
}

/// The colours plugins gave the text on screen from its syntax tree.
struct Syntax {
    text: TextDecorationCollection,
    /// The edits, the lines on screen, the theme and the plugins of the last question.
    seen: Option<(u64, Range<usize>, u32, u64)>,
    slot: Slot,
    task: Option<Task<()>>,
}

/// Asks the plugins again when what they colour changed.
pub fn tick(view: &mut DocView, cx: &mut Context<DocView>) {
    let Some(all) = cx.try_global::<Published>() else { return };
    let active = all.languages.iter().any(|l| *l == "*" || *l == view.language);
    let rev = all.rev;
    let provider = view.provider().filter(|_| active);
    let Some(provider) = provider else {
        if view.plugin_marks.syntax.seen.take().is_some() {
            view.plugin_marks.syntax.task = None;
            view.plugin_marks.syntax.text.clone().set(Vec::new(), cx);
        }
        return;
    };
    let Some(rows) = view.state.read(cx).visible_row_range() else { return };
    let seen = (view.edits, rows, theme::generation(), rev);
    if view.plugin_marks.syntax.seen.as_ref() == Some(&seen) {
        return;
    }
    view.plugin_marks.syntax.seen = Some(seen);
    view.plugin_marks.syntax.task = Some(cx.spawn(async move |this, cx| {
        cx.background_executor().timer(SYNTAX_DELAY).await;
        let (text, range, nodes) = loop {
            let Ok(found) = this.update(cx, |v, cx| snapshot(&v.state, cx)) else { return };
            match found {
                Some(found) => break found,
                None => cx.background_executor().timer(PARSE_POLL).await,
            }
        };
        if nodes.is_empty() {
            this.update(cx, |v, cx| v.plugin_marks.syntax.text.clone().set(Vec::new(), cx)).ok();
            return;
        }
        // The next change of the text or the lines on screen replaces this task.
        let mut waits = SYNTAX_RETRIES.into_iter();
        loop {
            let nodes = nodes.clone();
            let Ok(ask) = this.update(cx, |v, cx| {
                let plugins = v.backend.plugins()?;
                Some(provider.ask(&v.plugin_marks.syntax.slot, text.len(), cx, move |host, w, id, doc| async move {
                    commands::plugin_syntax_decorations(&host, &plugins, &w, id, doc, vec![range], nodes, 0).await
                }))
            }) else {
                return;
            };
            let batch = match ask {
                Some(ask) => ask.await.ok(),
                None => None,
            };
            let wait = batch.as_ref().is_none_or(|b| b.late).then(|| waits.next()).flatten();
            // What is missing now is not taken away yet: it is asked for once more.
            if wait.is_none() || batch.as_ref().is_some_and(|b| b.stale || !b.marks.is_empty()) {
                let Ok(stale) = this.update(cx, |v, cx| show_syntax(v, &text, batch, cx)) else { return };
                if stale {
                    return;
                }
            }
            let Some(wait) = wait else { return };
            cx.background_executor().timer(wait).await;
        }
    }));
}

/// Shows the colours of `batch`; whether they are of an older text, and are asked for anew.
fn show_syntax(
    v: &mut DocView,
    text: &Rope,
    batch: Option<ide_plugin::SyntaxDecorationBatch>,
    cx: &mut Context<DocView>,
) -> bool {
    if batch.as_ref().is_some_and(|b| b.stale) {
        v.plugin_marks.syntax.seen = None;
        cx.notify();
        return true;
    }
    let (p, dark) = (*theme::palette(cx), theme::is_dark(cx));
    let marks = batch.into_iter().flat_map(|b| b.marks).filter_map(|m| {
        let color = match &m.foreground {
            Some(own) => hex(Some(if dark { &own.dark } else { &own.light }))?,
            None => p.rainbow()[m.token.strip_prefix("rainbow-")?.parse::<usize>().ok()?.checked_sub(1)?],
        };
        let range = crate::lsp::offset_of(text, m.range.start)..crate::lsp::offset_of(text, m.range.end);
        Some(TextDecoration::new(range, HighlightStyle { color: Some(color), ..Default::default() }))
    });
    let marks = marks.collect();
    v.plugin_marks.syntax.text.clone().set(marks, cx);
    false
}

/// The text, the lines on screen and the syntax tree over them; `None` while the text is being parsed.
fn snapshot(state: &Entity<EditorState>, cx: &App) -> Option<(Rope, ide_core::Range, Vec<SyntaxNodeSnapshot>)> {
    let s = state.read(cx);
    let (text, map) = (s.text(), s.display_map());
    let last = map.display_row_count().saturating_sub(1);
    let rows = s.visible_row_range()?;
    let line = |row: usize| map.display_row_to_buffer_line(row.min(last));
    let bytes = text.line_start_offset(line(rows.start))..text.line_end_offset(line(rows.end.saturating_sub(1)));
    let nodes = s.syntax_nodes(std::slice::from_ref(&bytes), MAX_SYNTAX_NODES)?;
    let at = |r: &Range<usize>| ide_core::Range {
        start: crate::lsp::pos_at(text, r.start),
        end: crate::lsp::pos_at(text, r.end),
    };
    // Plugins get the nodes by position.
    let mut order: Vec<usize> = (0..nodes.len()).collect();
    order.sort_by_key(|i| (nodes[*i].range.start, nodes[*i].range.end, nodes[*i].name));
    let mut place = vec![0; nodes.len()];
    for (to, from) in order.iter().enumerate() {
        place[*from] = to as u32;
    }
    let list = order
        .iter()
        .map(|i| &nodes[*i])
        .map(|n| SyntaxNodeSnapshot {
            name: n.name.to_owned(),
            range: at(&n.range),
            parent: n.parent.map(|p| place[p]),
        })
        .collect();
    Some((text.clone(), at(&bytes), list))
}

fn line_end(text: &Rope, offset: usize) -> usize {
    text.line_end_offset(text.offset_to_point(offset.min(text.len())).row)
}

/// Plain text for the hover popup, which reads Markdown.
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\n' => out.push_str("  \n"),
            c if c.is_ascii_punctuation() => out.extend(['\\', c]),
            c => out.push(c),
        }
    }
    out
}

/// The buttons over a card; each runs a command of the plugin and closes the card.
fn action_row(card: &Card, more: &Rc<RefCell<Option<More>>>, state: &WeakEntity<EditorState>) -> AnyElement {
    let shown = if card.actions.len() > CARD_BUTTONS { CARD_BUTTONS - 1 } else { card.actions.len() };
    let (shown, rest) = card.actions.split_at(shown);
    let buttons = shown.iter().enumerate().map(|(i, action)| {
        let run = command_of(&card.plugin, action);
        let state = state.clone();
        let icon = action.icon.as_deref().filter(|name| crate::icons::known(name)).map(str::to_owned);
        let tip = action.tooltip.clone().unwrap_or_else(|| action.label.clone());
        let button = Button::new(("plugin-card-action", i))
            .ghost()
            .xsmall()
            .debug_selector(move || format!("plugin-card-action-{i}"))
            .on_click(move |_, window, cx| {
                window.dispatch_action(run.boxed_clone(), cx);
                state.update(cx, |s, cx| s.replace_hover(None, cx)).ok();
            });
        let button = match icon {
            Some(name) => button.child(crate::icons::IconChild(name)),
            None => button.label(action.label.clone()),
        };
        div().id(("plugin-card-tip", i)).tooltip(theme::tooltip_raw(tip)).child(button)
    });
    let overflow = (!rest.is_empty()).then(|| {
        let (more, state) = (more.clone(), state.clone());
        let (plugin, actions) = (card.plugin.clone(), rest.to_vec());
        let name = crate::locale::text("More Actions");
        let button = Button::new("plugin-card-more")
            .ghost()
            .xsmall()
            .debug_selector(|| "plugin-card-more".into())
            .accessibility_label(name.clone())
            .child(crate::icons::IconChild("more".into()))
            .on_click(move |e: &ClickEvent, window, cx| {
                let (plugin, actions) = (plugin.clone(), actions.clone());
                more.replace(Some(More { at: e.position(), plugin, actions }));
                state.update(cx, |s, cx| s.replace_hover(None, cx)).ok();
                window.refresh();
            });
        div().id("plugin-card-more-tip").tooltip(theme::tooltip(name.to_string())).child(button)
    });
    div().flex().flex_row().justify_end().gap(px(2.)).children(buttons).children(overflow).into_any_element()
}

fn command_of(plugin: &str, action: &CardAction) -> RunCommand {
    RunCommand {
        plugin: plugin.to_owned(),
        command: action.command.clone(),
        arg: action.argument.clone(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::{character_at, escape, label_x};
    use gpui_kit::component::input::Rope;
    use gpui_kit::px;

    #[test]
    fn a_label_stays_left_of_the_edge_of_the_text() {
        assert_eq!(label_x(px(50.)..px(58.), px(16.), px(100.)), px(50.));
        assert_eq!(label_x(px(90.)..px(98.), px(16.), px(100.)), px(82.));
    }

    #[test]
    fn a_label_marks_a_whole_character() {
        let text = Rope::from("a\ne\u{301}👩‍💻x\n");
        assert_eq!(character_at(&text, 2), 2..5);
        assert_eq!(character_at(&text, 5), 5..16);
        assert_eq!(character_at(&text, 1), 1..1, "the end of a line has none");
    }

    #[test]
    fn plain_text_is_shown_as_written() {
        assert_eq!(escape("a *b*\n<c>"), "a \\*b\\*  \n\\<c\\>");
    }
}
