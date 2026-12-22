//! The panel of a data grid with the current row as a list (Record), the current cell in full (Value) and figures of
//! the selected cells (Aggregates). It stands at the right or below the grid; its place and size are remembered.

use super::grid::{Grid, tool_button};
use super::heatmap::number;
use super::*;
use serde::{Deserialize, Serialize};

const KEY: &str = "db-details";
const MIN: f32 = 120.;
/// What the panel leaves of the grid.
const GRID_MIN: f32 = 160.;
const WIDTH: f32 = 280.;
const HEIGHT: f32 = 180.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tab {
    Record,
    #[default]
    Value,
    Aggregates,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Details {
    pub open: bool,
    pub below: bool,
    pub tab: Tab,
    pub width: f32,
    pub height: f32,
}

impl Default for Details {
    fn default() -> Self {
        Self { open: false, below: false, tab: Tab::default(), width: WIDTH, height: HEIGHT }
    }
}

impl Details {
    pub fn load(backend: &Backend) -> Self {
        crate::session::ui_load(&backend.dirs.data, KEY).unwrap_or_default()
    }

    /// The edge towards the grid follows the pointer inside `area`, the grid and the panel together.
    pub fn resize(&mut self, area: Bounds<Pixels>, pointer: Point<Pixels>) {
        let size = |end: Pixels, at: Pixels, whole: Pixels| {
            f32::from(end - at).clamp(MIN, (f32::from(whole) - GRID_MIN).max(MIN))
        };
        if self.below {
            self.height = size(area.bottom(), pointer.y, area.size.height);
        } else {
            self.width = size(area.right(), pointer.x, area.size.width);
        }
    }
}

/// The drag of the panel's edge.
pub struct Resize;

struct Ghost;

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Figures of the selected cells of one column.
#[derive(Clone, Debug, PartialEq)]
pub struct Aggregates {
    pub count: usize,
    pub nulls: usize,
    pub distinct: usize,
    /// Sum, average, minimum and maximum of the cells that hold numbers.
    pub numbers: Option<[f64; 4]>,
}

pub fn aggregate<'a>(cells: impl Iterator<Item = Option<&'a str>>) -> Aggregates {
    let cells: Vec<Option<&str>> = cells.collect();
    let values: HashSet<&str> = cells.iter().flatten().copied().collect();
    let numbers: Vec<f64> = cells.iter().filter_map(|c| number(*c)).collect();
    let sum: f64 = numbers.iter().sum();
    Aggregates {
        count: cells.len(),
        nulls: cells.iter().filter(|c| c.is_none()).count(),
        distinct: values.len(),
        numbers: (!numbers.is_empty()).then(|| {
            let min = numbers.iter().copied().fold(f64::INFINITY, f64::min);
            let max = numbers.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            [sum, sum / numbers.len() as f64, min, max]
        }),
    }
}

/// A sum without the noise of binary fractions (`0.1 + 0.2` is `0.3`).
fn figure(n: f64) -> String {
    let rounded = (n * 1e9).round() / 1e9;
    if rounded.is_finite() && n.abs() < 1e15 { rounded.to_string() } else { n.to_string() }
}

impl Grid {
    fn change_details(&mut self, change: impl FnOnce(&mut Details), cx: &mut Context<Self>) {
        change(&mut self.details);
        crate::session::ui_store(&self.backend().dirs.data, KEY, &self.details);
        cx.notify();
    }

    pub fn toggle_details(&mut self, cx: &mut Context<Self>) {
        self.change_details(|d| d.open = !d.open, cx);
    }

    /// The button of a toolbar above `grid` that shows and hides the panel.
    pub fn details_button(grid: &Entity<Grid>, id: &'static str, cx: &App) -> impl IntoElement {
        let p = *theme::palette(cx);
        let open = grid.read(cx).details.open;
        let grid = grid.clone();
        tool_button(id, "eye", "Record / Value / Aggregates", cx)
            .when(open, |d| d.bg(p.stripe_selected))
            .on_click(move |_, _, cx| grid.update(cx, |g, cx| g.toggle_details(cx)))
    }

    /// The selected cells of the current column.
    fn selected_cells(&self) -> impl Iterator<Item = Option<&str>> {
        let col = self.selected.map_or(0, |(_, c)| c);
        self.selected_rows().into_iter().flatten().filter_map(move |r| Some(self.rows.get(r)?.get(col)?.as_deref()))
    }

    pub(super) fn details_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let below = self.details.below;
        let tabs = [(Tab::Record, "Record"), (Tab::Value, "Value"), (Tab::Aggregates, "Aggregates")];
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .children(tabs.map(|(tab, label)| {
                Button::new(label)
                    .debug_selector(move || format!("db-details-{label}"))
                    .small()
                    .ghost()
                    .when(self.details.tab == tab, |b| b.bg(p.stripe_selected))
                    .label(locale::text(label))
                    .on_click(cx.listener(move |this, _, _, cx| this.change_details(|d| d.tab = tab, cx)))
            }))
            .child(div().flex_1())
            .child(
                tool_button(
                    "db-details-move",
                    if below { "chevron-right" } else { "chevron-down" },
                    if below { "Move to the Right" } else { "Move to the Bottom" },
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| this.change_details(|d| d.below = !d.below, cx))),
            )
            .child(
                tool_button("db-details-close", "close", "Close", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.change_details(|d| d.open = false, cx))),
            );
        let line = |name: SharedString, value: AnyElement| {
            div()
                .flex()
                .gap_2()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(p.border)
                .child(div().w(px(110.)).flex_none().truncate().text_color(p.fg_secondary).child(name))
                .child(div().flex_1().min_w_0().child(value))
        };
        let shown = |value: Option<&str>| match value {
            Some(v) => div().child(v.to_owned()),
            None => div().text_color(p.fg_muted).child("<null>"),
        };
        let cell = self.selected.filter(|(r, c)| *r < self.rows.len() && *c < self.columns.len());
        let body = match (cell, self.details.tab) {
            (None, _) => div().p_2().text_color(p.fg_muted).child(locale::text("Select a cell")).into_any_element(),
            (Some((r, col)), Tab::Record) => div()
                .children(self.columns.iter().enumerate().map(|(c, name)| {
                    line(name.clone().into(), shown(self.rows[r][c].as_deref()).truncate().into_any_element())
                        .id(("db-record", c))
                        .debug_selector(move || format!("db-record-{c}"))
                        .when(c == col, |d| d.bg(p.selected))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let name = this.columns[c].clone();
                            this.reveal_column(&name, cx)
                        }))
                }))
                .into_any_element(),
            (Some((r, c)), Tab::Value) => div()
                .p_2()
                .debug_selector(|| "db-value".into())
                .child(shown(self.rows[r][c].as_deref()))
                .when(self.is_cut((r, c)), |d| {
                    d.child(
                        div()
                            .pt_2()
                            .text_color(p.fg_muted)
                            .child(locale::text("The value is longer than shown. Export writes it whole.")),
                    )
                })
                .into_any_element(),
            (Some(_), Tab::Aggregates) => {
                let a = aggregate(self.selected_cells());
                let mut figures = vec![
                    ("Count", a.count.to_string()),
                    ("Not NULL", (a.count - a.nulls).to_string()),
                    ("Distinct", a.distinct.to_string()),
                ];
                if let Some(numbers) = a.numbers {
                    figures.extend(["Sum", "Average", "Minimum", "Maximum"].into_iter().zip(numbers.map(figure)));
                }
                div()
                    .debug_selector(|| "db-aggregates".into())
                    .children(
                        figures.into_iter().map(|(name, value)| line(locale::text(name), value.into_any_element())),
                    )
                    .into_any_element()
            }
        };
        let handle = div()
            .id("db-details-resize")
            .debug_selector(|| "db-details-resize".into())
            .absolute()
            .top_0()
            .left_0()
            .map(|d| {
                if below { d.w_full().h(px(6.)).cursor_row_resize() } else { d.h_full().w(px(6.)).cursor_col_resize() }
            })
            .on_drag(Resize, |_, _, _, cx| cx.new(|_| Ghost))
            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                if e.click_count() == 2 {
                    this.change_details(|d| (d.width, d.height) = (WIDTH, HEIGHT), cx);
                }
            }));
        div()
            .debug_selector(|| "db-details".into())
            .relative()
            .flex()
            .flex_col()
            .flex_none()
            .border_color(p.border)
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .map(|d| {
                if below {
                    d.w_full().h(px(self.details.height)).border_t_1()
                } else {
                    d.h_full().w(px(self.details.width)).border_l_1()
                }
            })
            .child(header)
            .child(
                div()
                    .id("db-details-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .font_family(theme::CODE_FONT)
                    .child(body),
            )
            .child(handle)
            .on_drop(cx.listener(|this, _: &Resize, _, cx| this.change_details(|_| (), cx)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn aggregates_count_every_cell_and_add_up_the_numbers() {
        let a = aggregate([Some("0.1"), Some("0.2"), None, Some("x"), Some("0.2")].into_iter());
        assert_eq!((a.count, a.nulls, a.distinct), (5, 1, 3));
        let [sum, _, min, max] = a.numbers.unwrap();
        assert_eq!((figure(sum).as_str(), min, max), ("0.5", 0.1, 0.2));
        assert_eq!(figure(0.1 + 0.2), "0.3");
        assert_eq!(aggregate([None, Some("a")].into_iter()).numbers, None);
    }

    #[test]
    fn the_panel_keeps_its_size_and_the_grid_s_within_limits() {
        let area = Bounds::new(point(px(100.), px(0.)), size(px(800.), px(500.)));
        let mut d = Details::default();
        d.resize(area, point(px(600.), px(10.)));
        assert_eq!(d.width, 300.);
        d.resize(area, point(px(890.), px(10.)));
        assert_eq!(d.width, MIN);
        d.resize(area, point(px(0.), px(10.)));
        assert_eq!(d.width, 640.);
        d.below = true;
        d.resize(area, point(px(600.), px(300.)));
        assert_eq!((d.height, d.width), (200., 640.));
    }
}
