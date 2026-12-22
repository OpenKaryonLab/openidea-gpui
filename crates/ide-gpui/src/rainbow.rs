//! Rainbow brackets, rainbow indent guides and method separators, all off by default: the web's
//! `editor.rainbowBrackets`, `editor.appearance.rainbowIndentGuides` and `editor.appearance.methodSeparators`.

use crate::editor::DocView;
use crate::outline::Outline;
use crate::workspace::Workspace;
use gpui_kit::component::input::RopeExt as _;
use gpui_kit::component::input::{RangeDecoration, RangeDecorationStyle, TextDecoration};
use gpui_kit::{Context, Window, actions};
use ide_core::SymbolKind;
use ide_core::settings::Settings;
use std::ops::Range;

actions!(viewopts, [ToggleRainbowBrackets, ToggleRainbowIndentGuides, ToggleMethodSeparators]);

/// Documents larger than this are not scanned for brackets (the web skips minified lines the same way).
const MAX_SCAN: usize = 2 * 1024 * 1024;

/// What the three options ask for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Look {
    pub brackets: bool,
    pub guides: bool,
    /// The levels between the rainbow guides are tinted too.
    pub fill: bool,
    pub separators: bool,
    /// Round, square, curly and angle brackets coloured (`editor.rainbowBracketKinds`); angle ones only where the
    /// syntax tree makes them delimiters.
    pub kinds: [bool; 4],
    /// Colours the depth cycles through (2–5).
    pub colors: usize,
}

impl Look {
    /// The options before any settings are read: all off.
    pub const OFF: Look = Look {
        brackets: false,
        guides: false,
        fill: false,
        separators: false,
        kinds: [true, true, true, false],
        colors: 3,
    };

    pub fn of(settings: &Settings) -> Look {
        let e = &settings.editor;
        let k = &e.rainbow_bracket_kinds;
        Look {
            brackets: e.rainbow_brackets,
            guides: e.appearance.rainbow_indent_guides && e.appearance.indent_guides,
            fill: e.appearance.rainbow_indent_guides_fill,
            separators: e.appearance.method_separators,
            kinds: [k.round, k.square, k.curly, k.angle],
            colors: (e.rainbow_bracket_colors as usize).clamp(2, 5),
        }
    }
}

/// How much of its colour a filled indent level takes: faint, under the text.
const FILL: f32 = 0.15;

thread_local! {
    static LOOK: std::cell::Cell<Look> = const { std::cell::Cell::new(Look::OFF) };
}

/// The options the View menu shows: those of the editor focused last. Each editor paints its own project's
/// ([`crate::decor::Decor::look`]); UI thread only.
pub fn look() -> Look {
    LOOK.get()
}

/// Takes the options of the focused editor's project; the View menu check marks follow.
pub fn set_look(look: Look, cx: &mut gpui_kit::App) {
    if LOOK.replace(look) != look {
        cx.set_menus(crate::menus::menus());
    }
}

/// One bracket of the text: its byte offset and the depth of its pair (`None`: no partner).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bracket {
    pub at: usize,
    pub depth: Option<usize>,
}

/// The brackets of `text` with the depth of their pair, outermost 0; brackets for which `skip` is true
/// (strings, comments) are left out, and `<` `>` count only where `angle` says they delimit (generics, tags). A kind
/// switched off keeps counting so the others keep their depth.
pub fn brackets(
    text: &str,
    kinds: [bool; 4],
    skip: impl Fn(usize) -> bool,
    angle: impl Fn(usize) -> bool,
) -> Vec<Bracket> {
    let kind = |c: u8| match c {
        b'(' | b')' => Some(0),
        b'[' | b']' => Some(1),
        b'{' | b'}' => Some(2),
        b'<' | b'>' => Some(3),
        _ => None,
    };
    let mut out = Vec::new();
    // Open brackets: kind and index into `out`.
    let mut open: Vec<(usize, usize)> = Vec::new();
    for (at, c) in text.bytes().enumerate() {
        let Some(k) = kind(c) else { continue };
        if skip(at) || (k == 3 && !(kinds[3] && angle(at))) {
            continue;
        }
        if matches!(c, b'(' | b'[' | b'{' | b'<') {
            open.push((k, out.len()));
            out.push(Bracket { at, depth: None });
        } else if open.last().is_some_and(|(o, _)| *o == k) {
            let (_, ix) = open.pop().unwrap_or_default();
            let depth = Some(open.len());
            out[ix].depth = depth;
            out.push(Bracket { at, depth });
        } else {
            out.push(Bracket { at, depth: None });
        }
    }
    out.retain(|b| kinds[kind(text.as_bytes()[b.at]).unwrap_or(0)]);
    out
}

/// The rows where a function, method or constructor starts, after the first row (the web's `methodLines`).
pub fn method_rows(outline: &Outline) -> Vec<u32> {
    let mut rows: Vec<u32> = (0..outline.len())
        .map(|i| outline.node(i))
        .filter(|n| {
            matches!(
                n.kind,
                SymbolKind::Function
                    | SymbolKind::Method
                    | SymbolKind::Constructor
                    | SymbolKind::TestSuite
                    | SymbolKind::Test
            )
        })
        .map(|n| n.start)
        .filter(|r| *r > 0)
        .collect();
    rows.sort_unstable();
    rows.dedup();
    rows
}

/// Paints the options into `view` when the text, the theme, the outline or the options changed.
pub fn tick(view: &mut DocView, cx: &mut Context<DocView>) {
    let look = view.decor.look;
    let key = (view.decor.rev, crate::theme::generation(), view.decor.outline_rev, look);
    if view.decor.rainbow_seen == Some(key) {
        return;
    }
    view.decor.rainbow_seen = Some(key);
    let p = *crate::theme::palette(cx);
    let guides = if look.guides { p.rainbow().to_vec() } else { Vec::new() };
    let fills = if look.fill { guides.iter().map(|c: &gpui_kit::Hsla| c.opacity(FILL)).collect() } else { Vec::new() };
    view.state.update(cx, |s, cx| {
        s.set_indent_guide_colors(guides, cx);
        s.set_indent_level_fills(fills, cx);
    });
    let colors = p.brackets();
    let marks = if look.brackets {
        let state = view.state.read(cx);
        let text = state.text();
        if text.len() <= MAX_SCAN {
            let text = text.to_string();
            brackets(&text, look.kinds, |at| state.in_string_or_comment(at), |at| state.is_angle_delimiter(at))
                .into_iter()
                .map(|b| {
                    let color = b.depth.map_or(p.danger, |d| colors[d % look.colors]);
                    let style = gpui_kit::HighlightStyle { color: Some(color), ..Default::default() };
                    TextDecoration::new(b.at..b.at + 1, style)
                })
                .collect()
        } else {
            Vec::new()
        }
    } else {
        Vec::new()
    };
    view.decor.rainbow.set(marks, cx);
    let rules = if look.separators {
        let text = view.state.read(cx).text();
        method_rows(&view.decor.outline)
            .into_iter()
            .filter(|r| (*r as usize) < text.lines_len())
            .map(|r| {
                let start = text.line_start_offset(r as usize);
                let end = text.line_end_offset(r as usize).max(start + 1).min(text.len().max(start + 1));
                RangeDecoration::new(start..end).with_style(RangeDecorationStyle::Rule).with_color(p.border_strong)
            })
            .collect()
    } else {
        Vec::new()
    };
    view.decor.separators.set(rules, cx);
}

/// The ranges the bracket colours cover now (tests).
pub fn coloured(view: &DocView, cx: &gpui_kit::App) -> Vec<(Range<usize>, gpui_kit::Hsla)> {
    view.decor.rainbow.get(cx).into_iter().filter_map(|d| Some((d.range.clone(), d.style.color?))).collect()
}

/// The rows the method separators are drawn over now (tests).
pub fn separator_rows(view: &DocView, cx: &gpui_kit::App) -> Vec<usize> {
    let text = view.state.read(cx).text().clone();
    view.decor.separators.get_ranges(cx).into_iter().map(|r| text.offset_to_point(r.start).row).collect()
}

impl Workspace {
    /// View › Active Editor › Rainbow Brackets / Rainbow Indent Guides / Method Separators: flips the option and
    /// stores it in the global settings, as the web's editor settings.
    pub fn toggle_editor_look(&mut self, which: usize, _: &mut Window, cx: &mut Context<Self>) {
        let mut look = look();
        let (key, on) = match which {
            0 => {
                look.brackets = !look.brackets;
                ("editor.rainbowBrackets", look.brackets)
            }
            1 => {
                look.guides = !look.guides;
                ("editor.appearance.rainbowIndentGuides", look.guides)
            }
            _ => {
                look.separators = !look.separators;
                ("editor.appearance.methodSeparators", look.separators)
            }
        };
        set_look(look, cx);
        self.backend()
            .call(cx, move |host, w| async move {
                use ide_workspace::SettingsScope::Global;
                ide_host::ops::project::settings_set(&host, &w, Global, key.into(), on.to_string()).map(drop)
            })
            .detach();
        cx.refresh_windows();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_pairs_take_their_depth_and_strays_have_none() {
        let text = "f(a[b{c}]) )";
        let depths: Vec<_> = brackets(text, [true; 4], |_| false, |_| false).iter().map(|b| (b.at, b.depth)).collect();
        assert_eq!(
            depths,
            vec![(1, Some(0)), (3, Some(1)), (5, Some(2)), (7, Some(2)), (8, Some(1)), (9, Some(0)), (11, None)]
        );
    }

    #[test]
    fn skipped_and_switched_off_brackets_are_left_out_but_still_count() {
        let text = "(\"(\" [x])";
        let found = brackets(text, [true, false, true, false], |at| (1..4).contains(&at), |_| false);
        assert_eq!(found, vec![Bracket { at: 0, depth: Some(0) }, Bracket { at: 8, depth: Some(0) }]);
        let all = brackets(text, [true; 4], |at| (1..4).contains(&at), |_| false);
        assert_eq!(all.iter().find(|b| b.at == 5).and_then(|b| b.depth), Some(1));
    }

    #[test]
    fn methods_start_a_separator_except_on_the_first_row() {
        use ide_core::{OutlineItem, Pos, Range as TextRange};
        let item = |kind, line, children| OutlineItem {
            name: "x".into(),
            kind,
            detail: None,
            range: TextRange { start: Pos::new(line, 0), end: Pos::new(line + 1, 0) },
            selection_range: TextRange { start: Pos::new(line, 0), end: Pos::new(line, 1) },
            children,
            visibility: None,
            implements: None,
            self_type: None,
        };
        let outline = Outline::new(&[
            item(SymbolKind::Function, 0, vec![]),
            item(SymbolKind::Struct, 3, vec![item(SymbolKind::Method, 5, vec![]), item(SymbolKind::Field, 7, vec![])]),
            item(SymbolKind::Function, 9, vec![]),
        ]);
        assert_eq!(method_rows(&outline), vec![5, 9]);
    }
}
