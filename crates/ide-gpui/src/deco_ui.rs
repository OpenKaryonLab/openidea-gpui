//! The pieces the editor draws over its text: right margin, sticky lines, the inspection widget, the change popup,
//! and the breadcrumb strip under it.

use crate::decor;
use crate::editor::{DocView, Highlighting};
use crate::icons;
use crate::theme::{self, metrics};
use crate::workspace::ToolId;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{GutterColumn, RopeExt as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{Pos, Severity, SymbolKind};
use std::path::Path;

/// Where the right margin is drawn, in columns (the web default `hardWrapAt`).
pub const MARGIN_COLUMN: f32 = 120.;
/// Room kept free on the right for the scrollbar and its marks.
const RAIL: Pixels = crate::lane::WIDTH;
const STICKY_MAX: usize = 5;

pub fn symbol_icon(kind: SymbolKind) -> &'static str {
    use SymbolKind::*;
    match kind {
        Class => "symbol-class",
        Interface => "symbol-interface",
        Trait => "symbol-trait",
        Struct => "symbol-struct",
        Enum => "symbol-enum",
        EnumMember | Field => "symbol-field",
        Function | Macro => "symbol-function",
        Method | Operator => "symbol-method",
        Constructor => "symbol-constructor",
        Property | Key => "symbol-property",
        Variable => "symbol-variable",
        Constant => "symbol-constant",
        Module | File => "symbol-module",
        Namespace => "symbol-namespace",
        Package => "symbol-package",
        TestSuite => "folder-test",
        Test => "jvm-test",
        TypeParameter | TypeAlias => "symbol-type",
        _ => "symbol-variable",
    }
}

/// Where the margin line goes, `None` when it lies right of the text area.
pub fn margin_x(column_zero: Pixels, advance: Pixels, right: Pixels, column: u32) -> Option<Pixels> {
    let x = column_zero + advance * column as f32;
    (x < right).then_some(x)
}

fn margin(view: &DocView, cx: &App) -> impl IntoElement {
    let state = view.state.clone();
    let color = theme::palette(cx).border;
    let column = view.margin_column;
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            let s = state.read(cx);
            let (Some(rows), Some(text)) = (s.visible_row_range(), s.text_bounds()) else { return };
            let at = s.text().line_start_offset(rows.start);
            let Some(origin) = s.range_to_bounds(&(at..at)) else { return };
            let theme = cx.theme();
            let system = window.text_system();
            let id = system.resolve_font(&font(theme.mono_font_family.clone()));
            let Ok(advance) = system.advance(id, theme.mono_font_size, 'm') else { return };
            if let Some(x) = margin_x(origin.left(), advance.width, text.right(), column) {
                window.paint_quad(fill(Bounds::new(point(x, text.top()), size(px(1.), text.size.height)), color));
            }
        },
    )
    .absolute()
    .size_full()
}

/// The 6 px triangle at the line edge where lines were deleted (the web's `cm-openidea-laneDeleted`).
fn deleted_marks(view: &DocView, cx: &App) -> impl IntoElement {
    let state = view.state.clone();
    let rows = view.decor.deleted_rows(state.read(cx).text(), cx);
    let color = theme::palette(cx).gutter_deleted;
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            let s = state.read(cx);
            let Some((x, _)) = s.gutter_column_span(GutterColumn::Decorations) else { return };
            let last = s.text().lines_len().saturating_sub(1);
            for row in rows {
                let top = match s.row_bounds(row.min(last)) {
                    Some(b) if row <= last => b.top(),
                    Some(b) => b.bottom(),
                    None => continue,
                };
                let mut path = PathBuilder::fill();
                path.move_to(point(x, top - px(3.)));
                path.line_to(point(x + px(6.), top));
                path.line_to(point(x, top + px(3.)));
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            }
        },
    )
    .absolute()
    .size_full()
}

/// A pinned scope header: its row, text and syntax colours (byte ranges inside `text`).
pub struct Pinned {
    pub row: u32,
    pub text: String,
    pub runs: Vec<(std::ops::Range<usize>, HighlightStyle)>,
}

/// Where a pinned line puts its number and its text, relative to the editor's left edge: the number's
/// column (x, width) and the code column (the gutter's width).
pub struct StickyColumns {
    pub numbers: (Pixels, Pixels),
    pub code: Pixels,
}

pub fn sticky_columns(view: &DocView, cx: &App) -> Option<StickyColumns> {
    let s = view.state.read(cx);
    let left = s.input_bounds().origin.x;
    let at = s.text().line_start_offset(s.visible_row_range()?.start);
    let text_x = s.range_to_bounds(&(at..at))?.left();
    let numbers = s.gutter_column_span(GutterColumn::LineNumbers)?;
    let gutter_right =
        [GutterColumn::FoldIcons, GutterColumn::Decorations, GutterColumn::Icons, GutterColumn::LineNumbers]
            .into_iter()
            .filter_map(|c| s.gutter_column_span(c))
            .map(|(x, w)| x + w)
            .fold(px(0.), Pixels::max);
    Some(StickyColumns { numbers: (numbers.0 - left, numbers.1), code: text_x.max(gutter_right) - left })
}

/// The buffer line at the top edge for the scroll offset of this frame (the laid-out range lags a frame behind
/// while scrolling), with the spacer rows above declarations counted in.
fn top_line(s: &gpui_kit::component::input::EditorState) -> Option<usize> {
    let lh = f64::from(f32::from(s.line_height()?));
    let map = s.display_map();
    let row = ((-s.target_scroll_y_f64()).max(0.) / lh).floor() as usize;
    Some(map.display_row_to_buffer_line(row.min(map.display_row_count().saturating_sub(1))))
}

pub fn pinned(view: &mut DocView, cx: &App) -> Vec<Pinned> {
    let s = view.state.read(cx);
    let Some(first) = top_line(s) else { return Vec::new() };
    let nodes = view.decor.outline.sticky(first as u32, STICKY_MAX);
    view.decor.sticky_rows = nodes.len();
    let text = s.text();
    nodes
        .into_iter()
        .map(|i| {
            let row = view.decor.outline.header_row(i);
            let start = text.line_start_offset(row as usize);
            let end = text.line_end_offset(row as usize);
            let runs = s
                .syntax_styles(&(start..end))
                .into_iter()
                .map(|(r, style)| (r.start - start..r.end - start, style))
                .collect();
            Pinned { row, text: text.slice(start..end).to_string(), runs }
        })
        .collect()
}

fn sticky(view: &mut DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let lines = pinned(view, cx);
    let features = view.features.clone();
    let columns = sticky_columns(view, cx)?;
    if lines.is_empty() {
        return None;
    }
    let (p, theme) = (*theme::palette(cx), cx.theme().clone());
    let rows: Vec<AnyElement> = lines
        .into_iter()
        .enumerate()
        .map(|(i, line)| {
            let row = line.row;
            div()
                .id(("sticky", i))
                .occlude()
                .flex()
                .flex_row()
                .flex_none()
                .h(crate::viewopts::code_line_height())
                .w_full()
                .cursor_pointer()
                .bg(p.island)
                .hover(|d| d.bg(p.current_line))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.goto(Pos::new(row, 0), window, cx)
                    }),
                )
                .child(
                    div().w(columns.code).flex_none().relative().border_r_1().border_color(p.border_gutter).child(
                        div()
                            .debug_selector(move || format!("sticky-number-{i}"))
                            .absolute()
                            .top_0()
                            .right(columns.code - columns.numbers.0 - columns.numbers.1)
                            .whitespace_nowrap()
                            .text_size(crate::viewopts::code_size() - px(1.))
                            .text_color(p.line_number)
                            .child((row + 1).to_string()),
                    ),
                )
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(StyledText::new(line.text).with_highlights(line.runs)),
                )
                .into_any_element()
        })
        .collect();
    Some(
        div()
            .absolute()
            .top_0()
            .left_0()
            .right(RAIL)
            .flex()
            .flex_col()
            .font_family(theme.mono_font_family.clone())
            .font_features(features)
            .text_size(crate::viewopts::code_size())
            .line_height(crate::viewopts::code_line_height())
            .text_color(p.editor_fg)
            .border_b_1()
            .border_color(p.border_gutter)
            .shadow_sm()
            .children(rows)
            .into_any_element(),
    )
}

/// Whether a click at `position` lands on a pinned line rather than on the text below it.
pub fn over_sticky(view: &DocView, position: Point<Pixels>, cx: &App) -> bool {
    let n = view.decor.sticky_rows;
    let ib = view.state.read(cx).input_bounds();
    n > 0
        && position.x >= ib.left()
        && position.x < ib.right() - RAIL
        && position.y >= ib.top()
        && position.y < ib.top() + crate::viewopts::code_line_height() * n as f32
}

/// Errors, warnings, weak warnings and typos of the widget. A greyed-out unused symbol and hints never count, as in
/// the web (`inspectionWidget.ts`).
pub fn inspection_counts(diags: &[crate::lsp::Diag]) -> [usize; 4] {
    let count = |f: fn(&crate::lsp::Diag) -> bool| diags.iter().filter(|d| !d.unnecessary && f(d)).count();
    [
        count(|d| !d.typo && d.severity == Severity::Error),
        count(|d| !d.typo && d.severity == Severity::Warning),
        count(|d| !d.typo && d.severity == Severity::Info),
        count(|d| d.typo),
    ]
}

/// The room the widget takes at the end of a line: its padding, the counts (dot, gap, digits) and the two arrows, or the tick.
pub fn corner_inset(counts: [usize; 4]) -> Pixels {
    let shown: Vec<_> = counts.iter().filter(|n| **n > 0).collect();
    let body = if shown.is_empty() {
        14.
    } else {
        shown.iter().map(|n| 11. + 7. * n.to_string().len() as f32 + 6.).sum::<f32>() + 36.
    };
    px(12. + body + 4.)
}

fn inspection(view: &DocView, cx: &mut Context<DocView>) -> AnyElement {
    let p = *theme::palette(cx);
    let [errors, warnings, weak, typos] = view.inspections;
    let counts = [(errors, p.danger), (warnings, p.warning), (weak, p.fg_subtle), (typos, p.success)];
    let arrow = |id: &'static str, name: &'static str, forward: bool, cx: &mut Context<DocView>| {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .size(px(18.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .child(icons::icon(name, px(14.), cx))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    decor::goto_problem(this, forward, window, cx)
                }),
            )
    };
    let clean = counts.iter().all(|(n, _)| *n == 0);
    div()
        .id("inspection")
        .occlude()
        .absolute()
        .top(px(4.))
        .right(RAIL + px(4.))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.))
        .px(px(6.))
        .h(px(22.))
        .rounded(metrics::control_radius())
        .bg(p.island.opacity(0.85))
        .text_size(metrics::fs_small())
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| this.intel.update(cx, |i, cx| i.show(ToolId::Problems, cx))),
        )
        .when(clean && view.highlighting() == Highlighting::All, |d| {
            d.child(icons::icon_tinted("check", px(14.), Some(p.success), cx))
        })
        .when(view.highlighting() != Highlighting::All, |d| {
            let level = crate::locale::text_in_context("highlighting", view.highlighting().label());
            d.child(div().debug_selector(|| "highlighting-level".into()).text_color(p.fg_muted).child(level))
        })
        .children(counts.into_iter().filter(|(n, _)| *n > 0).map(|(n, color)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(3.))
                .text_color(color)
                .child(div().size(px(8.)).rounded_full().bg(color))
                .child(n.to_string())
        }))
        .child(arrow("problem-up", "chevron-up", false, cx))
        .child(arrow("problem-down", "chevron-down", true, cx))
        .into_any_element()
}

/// The Run / Debug menu a play icon opens.
fn run_menu(view: &DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let (row, target) = view.decor.run_menu.clone()?;
    let (rb, ib) = {
        let s = view.state.read(cx);
        (s.row_bounds(row as usize)?, s.input_bounds())
    };
    let native = decor::native_kotlin(view, &target, cx);
    let config = crate::decor::target_config(view, row, &target, cx).filter(|_| native.as_ref().is_none_or(|n| n.jvm));
    if config.is_none() && native.is_none() {
        return None;
    }
    let p = *theme::palette(cx);
    #[derive(Clone, Copy)]
    enum How {
        Run,
        Debug,
        Coverage,
        Profile,
    }
    let item = |id: SharedString, label: String, how: How, config: ide_run::RunConfig, cx: &mut Context<DocView>| {
        div()
            .id(id.clone())
            .debug_selector(move || id.to_string())
            .px_2()
            .py_1()
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .hover(move |d| d.bg(p.hover))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.decor.run_menu = None;
                let config = Box::new(config.clone());
                cx.emit(match how {
                    How::Run => crate::editor::DocEvent::Run(config),
                    How::Debug => crate::editor::DocEvent::Debug(config),
                    How::Coverage => crate::editor::DocEvent::Coverage(config),
                    How::Profile => crate::editor::DocEvent::Profile(config),
                });
                cx.notify();
            }))
    };
    let name = match target.kind {
        crate::targets::Kind::Make => target.name.split(' ').next().unwrap_or_default().to_owned(),
        _ => crate::targets::label(&target),
    };
    let at = point(ib.left() + px(8.), rb.top() + crate::viewopts::code_line_height());
    let menu =
        div()
            .id("run-menu")
            .debug_selector(|| "run-menu".to_owned())
            .occlude()
            .flex()
            .flex_col()
            .p_1()
            .rounded(metrics::POPUP_RADIUS)
            .border_1()
            .border_color(p.border_popup)
            .bg(p.popup)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.decor.run_menu = None;
                cx.notify();
            }))
            .children(native.iter().flat_map(|n| n.native.iter()).map(|c| {
                item(format!("run-native-{}", c.id).into(), format!("Run '{}'", c.name), How::Run, c.clone(), cx)
            }))
            .children(crate::makefile::other_goals(&target).into_iter().filter_map(|goal| {
                let config = crate::decor::target_config(view, row, &goal, cx)?;
                let id = format!("run-item-{}", goal.name).into();
                Some(item(id, crate::targets::title(&goal), How::Run, config, cx))
            }))
            .when_some(config, |m, config| {
                m.child(item(
                    "run-item".into(),
                    match target.kind {
                        crate::targets::Kind::Compose => crate::targets::title(&target),
                        _ => format!("Run '{name}'"),
                    },
                    How::Run,
                    config.clone(),
                    cx,
                ))
                .when(crate::targets::can_debug(&target, &config), |m| {
                    m.child(item("debug-item".into(), format!("Debug '{name}'"), How::Debug, config.clone(), cx))
                })
                .when(crate::coverage::supports(&config), |d| {
                    d.child(item(
                        "coverage-item".into(),
                        format!("Run '{name}' with Coverage"),
                        How::Coverage,
                        config.clone(),
                        cx,
                    ))
                })
                .when(crate::profiler::supports(&config), |d| {
                    d.child(item("profile-item".into(), format!("Profile '{name}'"), How::Profile, config.clone(), cx))
                })
                .children(
                    crate::gotargets::with_fuzzing(&target, config)
                        .map(|fuzz| item("fuzz-item".into(), format!("Run '{name}' with Fuzzing"), How::Run, fuzz, cx)),
                )
            })
            .children(native.iter().flat_map(|n| n.blocked.iter().enumerate()).map(|(i, why)| {
                div()
                    .id(SharedString::from(format!("run-blocked-{i}")))
                    .debug_selector(move || format!("run-blocked-{i}"))
                    .px_2()
                    .py_1()
                    .max_w(px(360.))
                    .text_color(p.fg_muted)
                    .child(why.clone())
            }));
    Some(
        deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(menu))
            .with_priority(2)
            .into_any_element(),
    )
}

fn popup(view: &DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let index = view.decor.popup?;
    let hunk = view.decor.hunks.get(index)?;
    let range = view.decor.gutter_ranges(cx).get(index)?.clone();
    let (rb, ib, pad) = {
        let s = view.state.read(cx);
        let row = s.text().offset_to_point(range.start).row;
        (s.row_bounds(row)?, s.input_bounds(), s.text_bounds()?.origin.x - s.input_bounds().origin.x)
    };
    let (p, theme) = (*theme::palette(cx), cx.theme().clone());
    let title = match hunk.kind {
        ide_vcs::HunkKind::Added => "Added lines",
        ide_vcs::HunkKind::Modified => "Modified lines",
        ide_vcs::HunkKind::Deleted => "Deleted lines",
    };
    let old: String = hunk.old_text.lines().take(10).collect::<Vec<_>>().join("\n");
    let words = if hunk.kind == ide_vcs::HunkKind::Modified && hunk.old_text.starts_with(&old) {
        let new = view.state.read(cx).text().slice(range.clone()).to_string();
        crate::difftab::changed_words(&hunk.old_text, &new).0
    } else {
        Vec::new()
    };
    let mark = HighlightStyle { background_color: Some(p.gutter_modified.opacity(0.35)), ..Default::default() };
    let words: Vec<_> =
        words.into_iter().map(|r| r.start..r.end.min(old.len())).filter(|r| !r.is_empty()).map(|r| (r, mark)).collect();
    let last = view.decor.hunks.len() - 1;
    Some(
        div()
            .id("hunk-popup")
            .occlude()
            .absolute()
            .top(rb.top() - ib.top() + crate::viewopts::code_line_height())
            .left(pad)
            .w(px(380.))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(metrics::POPUP_RADIUS)
            .border_1()
            .border_color(p.border_popup)
            .bg(p.popup)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                decor::show_popup(this, None, cx);
            }))
            .child(div().text_color(p.fg_secondary).child(title))
            .when(!old.is_empty(), |d| {
                d.child(
                    div()
                        .id("hunk-old")
                        .debug_selector(|| "hunk-old".into())
                        .max_h(px(180.))
                        .min_w_0()
                        .flex()
                        .overflow_x_scroll()
                        .px_2()
                        .py_1()
                        .rounded(metrics::control_radius())
                        .bg(p.elev)
                        .font_family(theme.mono_font_family.clone())
                        .text_size(crate::viewopts::code_size())
                        .whitespace_nowrap()
                        .child(
                            div()
                                .debug_selector(|| "hunk-old-text".into())
                                .flex_none()
                                .child(StyledText::new(old).with_highlights(words)),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(
                        Button::new("hunk-rollback")
                            .small()
                            .ghost()
                            .label("Rollback")
                            .disabled(view.read_only)
                            .on_click(cx.listener(move |this, _, window, cx| decor::rollback(this, index, window, cx))),
                    )
                    .child(
                        div().debug_selector(|| "hunk-stage".into()).child(
                            Button::new("hunk-stage")
                                .small()
                                .ghost()
                                .label("Stage")
                                .disabled(view.read_only || view.is_dirty())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let hunk = &this.decor.hunks[index];
                                    let (start, lines) = (hunk.start, hunk.lines);
                                    decor::show_popup(this, None, cx);
                                    cx.emit(crate::editor::DocEvent::StageHunk(this.path.clone(), start, lines));
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(div().debug_selector(|| "hunk-diff".into()).child(
                        Button::new("hunk-diff").small().ghost().label("Show Diff").on_click(cx.listener(
                            |this, _, _, cx| {
                                decor::show_popup(this, None, cx);
                                cx.emit(crate::editor::DocEvent::ShowDiff(this.path.clone()));
                                cx.notify();
                            },
                        )),
                    ))
                    .child(
                        Button::new("hunk-previous").small().ghost().label("Previous").disabled(index == 0).on_click(
                            cx.listener(move |this, _, window, cx| decor::goto_hunk(this, index - 1, window, cx)),
                        ),
                    )
                    .child(Button::new("hunk-next").small().ghost().label("Next").disabled(index >= last).on_click(
                        cx.listener(move |this, _, window, cx| decor::goto_hunk(this, index + 1, window, cx)),
                    )),
            )
            .into_any_element(),
    )
}

/// The chooser of a crumb: the symbols beside it, the one the caret is in marked.
fn crumb_popup(view: &DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let at = view.decor.crumb_popup?;
    let outline = &view.decor.outline;
    if at >= outline.len() {
        return None;
    }
    let p = *theme::palette(cx);
    let inside = outline.chain(view.cursor(cx).line);
    let rows = outline.siblings(at).into_iter().map(|i| {
        let node = outline.node(i);
        let target = Pos::new(node.at.0, node.at.1);
        div()
            .id(("crumb-choice", i))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .h(px(22.))
            .rounded(metrics::control_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.hover))
            .when(inside.contains(&i), |d| d.bg(p.selection))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.decor.crumb_popup = None;
                this.goto(target, window, cx);
            }))
            .child(icons::icon(symbol_icon(node.kind), px(14.), cx))
            .child(node.name.clone())
    });
    Some(
        div()
            .id("crumb-popup")
            .occlude()
            .absolute()
            .bottom(px(2.))
            .left(px(10.))
            .min_w(px(180.))
            .max_h(px(260.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .p_1()
            .rounded(metrics::POPUP_RADIUS)
            .border_1()
            .border_color(p.border_popup)
            .bg(p.popup)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .shadow_md()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.decor.crumb_popup = None;
                cx.notify();
            }))
            .children(rows)
            .into_any_element(),
    )
}

/// Everything drawn over the text, in paint order.
pub fn overlays(view: &mut DocView, cx: &mut Context<DocView>) -> Vec<AnyElement> {
    let mut out = vec![margin(view, cx).into_any_element(), deleted_marks(view, cx).into_any_element()];
    out.extend(crumb_popup(view, cx));
    out.extend(sticky(view, cx));
    out.push(inspection(view, cx));
    out.extend(popup(view, cx));
    out.extend(run_menu(view, cx));
    out
}

impl DocView {
    pub fn open_navigation_bar(&mut self, cx: &mut Context<Self>) {
        let row = self.cursor(cx).line;
        self.decor.crumb_popup = self.decor.outline.chain(row).last().copied();
        cx.notify();
    }
}

/// The scope path at the caret, under the editor.
pub fn breadcrumbs(view: &DocView, cx: &mut Context<DocView>) -> Option<AnyElement> {
    let row = view.cursor(cx).line;
    let chain = view.decor.outline.chain(row);
    if chain.is_empty() {
        return None;
    }
    let p = *theme::palette(cx);
    let mut strip = div()
        .flex()
        .flex_row()
        .flex_none()
        .items_center()
        .h(px(24.))
        .px(px(10.))
        .gap(px(2.))
        .overflow_hidden()
        .text_size(metrics::fs_small())
        .text_color(p.fg_secondary)
        .border_t_1()
        .border_color(p.border_gutter);
    for (n, i) in chain.into_iter().enumerate() {
        let node = view.decor.outline.node(i);
        let _at = Pos::new(node.at.0, node.at.1);
        if n > 0 {
            strip = strip.child(icons::icon("chevron-right", px(12.), cx));
        }
        strip = strip.child(
            div()
                .id(("crumb", i))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.))
                .px(px(4.))
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.decor.crumb_popup = (this.decor.crumb_popup != Some(i)).then_some(i);
                    cx.notify();
                }))
                .child(icons::icon(symbol_icon(node.kind), px(14.), cx))
                .child(node.name.clone()),
        );
    }
    Some(strip.into_any_element())
}

pub struct Crumb {
    pub label: String,
    pub icon: &'static str,
    pub at: Option<Pos>,
}

/// The navigation path of the status bar: project, folders, file, then the symbols around the caret.
pub fn crumbs(view: &DocView, root: Option<&Path>, cx: &App) -> Vec<Crumb> {
    let mut out = Vec::new();
    let relative = root.and_then(|r| view.path.strip_prefix(r).ok());
    if let (Some(root), Some(_)) = (root, relative) {
        out.push(Crumb {
            label: root.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned()),
            icon: "folder",
            at: None,
        });
    }
    let parts: Vec<String> =
        relative.unwrap_or(&view.path).components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    let last = parts.len().saturating_sub(1);
    for (i, label) in parts.into_iter().enumerate() {
        let icon = if i == last { icons::file_icon_name(&label) } else { "folder" };
        out.push(Crumb { label, icon, at: None });
    }
    let row = view.cursor(cx).line;
    for i in view.decor.outline.chain(row) {
        let node = view.decor.outline.node(i);
        out.push(Crumb {
            label: node.name.clone(),
            icon: symbol_icon(node.kind),
            at: Some(Pos::new(node.at.0, node.at.1)),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lsp::Diag;
    use core::prelude::v1::test;

    #[test]
    fn the_margin_sits_120_columns_in_and_hides_when_the_text_area_is_narrower() {
        assert_eq!(margin_x(px(40.), px(8.), px(1200.), 120), Some(px(1000.)));
        assert_eq!(margin_x(px(40.), px(8.), px(900.), 120), None);
    }

    fn diag(severity: Severity, unnecessary: bool, typo: bool) -> Diag {
        Diag { range: 0..1, severity, message: String::new(), typo, unnecessary }
    }

    #[test]
    fn the_widget_does_not_count_unused_symbols() {
        let diags = [
            diag(Severity::Error, false, false),
            diag(Severity::Warning, true, false),
            diag(Severity::Warning, false, false),
            diag(Severity::Info, true, false),
            diag(Severity::Hint, true, false),
            diag(Severity::Info, false, true),
        ];
        assert_eq!(inspection_counts(&diags), [1, 1, 0, 1]);
    }
}
