//! What plugins draw over files: marked text, messages at line ends and hover cards in the editors, and the badges,
//! notes, colours and icons of files in the Project view.

use super::ui::{self, RunCommand};
use crate::backend::Backend;
use crate::editor::DocView;
use crate::lsp::Slot;
use crate::theme::{self, Palette, metrics};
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
use ide_plugin::{CardAction, Decoration, DecorationColors, FileDecoration, SyntaxNodeSnapshot};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

/// How long the text rests before the plugins are asked to colour it, and the wait for a parse under way.
const SYNTAX_DELAY: Duration = Duration::from_millis(50);
const PARSE_POLL: Duration = Duration::from_millis(100);
const MAX_SYNTAX_NODES: usize = 8192;

/// The published sets by plugin, the languages whose text plugins colour, and a count of the plugin changes.
#[derive(Default)]
struct Published {
    sets: BTreeMap<String, Vec<DecorationSet>>,
    languages: Vec<String>,
    rev: u64,
}

impl Global for Published {}

/// Replaces what `plugin` published.
pub fn set(plugin: &str, sets: Vec<DecorationSet>, cx: &mut App) {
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
    let sets: BTreeMap<_, _> = plugins.decoration_sets().into_iter().filter(|(_, s)| !s.is_empty()).collect();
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

/// How marked text looks; `None` for a style this version does not know.
fn mark_style(style: &str, colors: Option<&DecorationColors>, p: &Palette) -> Option<HighlightStyle> {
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
        "" if colors.is_some() => HighlightStyle::default(),
        _ => return None,
    };
    if let Some(colors) = colors {
        look.color = hex(colors.foreground.as_ref()).or(look.color);
        look.background_color = hex(colors.background.as_ref()).or(look.background_color);
    }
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

/// What plugins drew in one editor.
pub struct Marks {
    marks: Vec<Mark>,
    text: TextDecorationCollection,
    card: Rc<RefCell<Option<Card>>>,
    syntax: Syntax,
}

impl Marks {
    pub fn new(state: &mut EditorState, cx: &mut Context<EditorState>) -> Self {
        let card: Rc<RefCell<Option<Card>>> = Rc::default();
        let (shown, weak) = (card.clone(), cx.weak_entity());
        state.lsp_mut().hover_card = Some(Rc::new(move |hover: &lsp_types::Hover, _: &mut Window, _: &mut App| {
            let card = shown.borrow().clone()?;
            let lsp_types::HoverContents::Markup(m) = &hover.contents else { return None };
            (m.value == card.markdown).then(|| action_row(&card, &weak))
        }));
        let syntax = Syntax {
            text: state.create_decorations_collection(Vec::new(), cx),
            seen: None,
            slot: Slot::default(),
            task: None,
        };
        Self { marks: Vec::new(), text: state.create_decorations_collection(Vec::new(), cx), card, syntax }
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
                mark_style(&item.style, item.colors.as_ref(), p)?;
                let range = offset(item.range.start)?..offset(item.range.end)?;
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
            let end = map(m.range.end, false);
            let begin = if m.range.is_empty() { end } else { map(m.range.start, true) };
            m.range = begin..end;
            begin <= end
        });
    }

    pub fn paint(&self, cx: &mut App) {
        let p = *theme::palette(cx);
        let marks = self
            .marks
            .iter()
            .filter(|m| !m.range.is_empty())
            .filter_map(|m| {
                Some(TextDecoration::new(m.range.clone(), mark_style(&m.item.style, m.item.colors.as_ref(), &p)?))
            })
            .collect();
        self.text.set(marks, cx);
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
        let batch = if nodes.is_empty() {
            None
        } else {
            let Ok(ask) = this.update(cx, |v, cx| {
                let plugins = v.backend.plugins()?;
                Some(provider.ask(&v.plugin_marks.syntax.slot, text.len(), cx, move |host, w, id, doc| async move {
                    commands::plugin_syntax_decorations(&host, &plugins, &w, id, doc, vec![range], nodes, 0).await
                }))
            }) else {
                return;
            };
            match ask {
                Some(ask) => ask.await.ok(),
                None => None,
            }
        };
        this.update(cx, |v, cx| {
            if batch.as_ref().is_some_and(|b| b.stale) {
                v.plugin_marks.syntax.seen = None;
                return cx.notify();
            }
            let (p, dark) = (*theme::palette(cx), theme::is_dark(cx));
            let marks = batch.into_iter().flat_map(|b| b.marks).filter_map(|m| {
                let color = match &m.foreground {
                    Some(own) => hex(Some(if dark { &own.dark } else { &own.light }))?,
                    None => p.rainbow()[m.token.strip_prefix("rainbow-")?.parse::<usize>().ok()?.checked_sub(1)?],
                };
                let range = crate::lsp::offset_of(&text, m.range.start)..crate::lsp::offset_of(&text, m.range.end);
                Some(TextDecoration::new(range, HighlightStyle { color: Some(color), ..Default::default() }))
            });
            let marks = marks.collect();
            v.plugin_marks.syntax.text.clone().set(marks, cx);
        })
        .ok();
    }));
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
fn action_row(card: &Card, state: &WeakEntity<EditorState>) -> AnyElement {
    let buttons = card.actions.iter().enumerate().map(|(i, action)| {
        let run = RunCommand {
            plugin: card.plugin.clone(),
            command: action.command.clone(),
            arg: action.argument.clone(),
            ..Default::default()
        };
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
            Some(name) => button.child(IconChild(name)),
            None => button.label(action.label.clone()),
        };
        div().id(("plugin-card-tip", i)).tooltip(theme::tooltip_raw(tip)).child(button)
    });
    div().flex().flex_row().justify_end().gap(px(2.)).children(buttons).into_any_element()
}

/// An icon of the app's set, looked up when it is drawn.
#[derive(IntoElement)]
struct IconChild(String);

impl RenderOnce for IconChild {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        crate::icons::icon(&self.0, metrics::ICON, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::escape;

    #[test]
    fn plain_text_is_shown_as_written() {
        assert_eq!(escape("a *b*\n<c>"), "a \\*b\\*  \n\\<c\\>");
    }
}
