//! The data grid of query results and tables: cell selection and editing, row colours, Table Color Mapping, and the
//! Record / Value / Aggregates panel beside or below it.

use super::details::{self, Details};
use super::heatmap::Heatmap;
use super::*;
use crate::ctxpop::{self, Row as MenuRow};
use ide_core::settings::{TableColorMapping, TableColorMappingScope};
use std::ops::RangeInclusive;

const ROW: f32 = 25.;
const NUMBER: f32 = 40.;

pub enum GridEvent {
    /// A cell was edited: row, column and the new value (`None` is NULL).
    Commit(usize, usize, Option<String>),
    /// The Delete Rows key was pressed.
    DeleteRows,
}

pub struct Grid {
    backend: Backend,
    driver: DbDriver,
    pub columns: Vec<String>,
    types: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// Cells shown cut short.
    truncated: HashSet<(usize, usize)>,
    pub selected: Option<(usize, usize)>,
    /// The other end of the selected rows, when more than the current one is selected.
    anchor: Option<usize>,
    editing: Option<(usize, usize, Entity<InputState>)>,
    pub editable: bool,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// The Table Coloring Options menu, where it opened.
    coloring: Option<Point<Pixels>>,
    pub(super) details: Details,
    /// The ranges of Table Color Mapping for the rows shown and the settings they were worked out for.
    heat: Option<(ide_core::settings::DatabaseSettings, Option<Heatmap>)>,
}

impl EventEmitter<GridEvent> for Grid {}

impl Grid {
    pub fn new(backend: Backend, driver: DbDriver, editable: bool, cx: &mut Context<Self>) -> Self {
        Self {
            details: Details::load(&backend),
            backend,
            driver,
            columns: Vec::new(),
            types: Vec::new(),
            rows: Vec::new(),
            truncated: HashSet::new(),
            selected: None,
            anchor: None,
            editing: None,
            editable,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            coloring: None,
            heat: None,
        }
    }

    pub fn set(&mut self, result: Option<&QueryResult>, cx: &mut Context<Self>) {
        self.columns = result.map(|r| r.columns.iter().map(|c| c.name.clone()).collect()).unwrap_or_default();
        self.types = result.map(|r| r.columns.iter().map(|c| c.type_name.clone()).collect()).unwrap_or_default();
        self.rows = result.map(|r| r.rows.clone()).unwrap_or_default();
        self.truncated = result
            .map(|r| r.truncated.iter().map(|t| (t.row as usize, t.column as usize)).collect())
            .unwrap_or_default();
        self.editing = None;
        self.heat = None;
        self.anchor = None;
        self.selected = self.selected.filter(|(r, c)| *r < self.rows.len() && *c < self.columns.len());
        cx.notify();
    }

    pub(super) fn backend(&self) -> &Backend {
        &self.backend
    }

    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
    }

    pub(super) fn is_cut(&self, cell: (usize, usize)) -> bool {
        self.truncated.contains(&cell)
    }

    /// The selected rows, top to bottom.
    pub fn selected_rows(&self) -> Option<RangeInclusive<usize>> {
        let (row, _) = self.selected?;
        let anchor = self.anchor.unwrap_or(row);
        Some(row.min(anchor)..=row.max(anchor))
    }

    /// Makes (`row`, `col`) the current cell; with `extend` the rows from the previous one on stay selected.
    pub fn select(&mut self, row: usize, col: usize, extend: bool, cx: &mut Context<Self>) {
        self.anchor = if extend { self.anchor.or(self.selected.map(|(r, _)| r)) } else { None };
        self.selected = Some((row, col));
        cx.notify();
    }

    /// Selects the first cell of `column` and scrolls it into view.
    pub fn reveal_column(&mut self, column: &str, cx: &mut Context<Self>) {
        let Some(col) = self.columns.iter().position(|c| c == column) else { return };
        if !self.rows.is_empty() {
            self.select(self.selected.map_or(0, |(r, _)| r), col, false, cx);
        }
        self.reveal(None, col);
        cx.notify();
    }

    /// Scrolls so that column `col`, and `row`, are inside the view.
    fn reveal(&self, row: Option<usize>, col: usize) {
        let widths = self.widths();
        let view = self.scroll.bounds().size;
        let mut offset = self.scroll.offset();
        let left = px(NUMBER) + widths[..col].iter().copied().sum::<Pixels>();
        let fit = |offset: Pixels, from: Pixels, to: Pixels, view: Pixels| {
            if from + offset < px(0.) || to - from > view {
                -from
            } else if to + offset > view {
                view - to
            } else {
                offset
            }
        };
        offset.x = fit(offset.x, left, left + widths[col], view.width).min(px(0.));
        if let Some(row) = row {
            let top = px(ROW * (row + 1) as f32);
            offset.y = fit(offset.y, top, top + px(ROW), view.height).min(px(0.));
        }
        self.scroll.set_offset(offset);
    }

    pub fn scroll_offset(&self) -> Point<Pixels> {
        self.scroll.offset()
    }

    /// Where a menu for the current cell opens.
    pub(super) fn menu_position(&self) -> Point<Pixels> {
        let origin = self.scroll.bounds().origin;
        let Some((row, col)) = self.selected.filter(|(_, c)| *c < self.columns.len()) else { return origin };
        let left = px(NUMBER) + self.widths()[..col].iter().copied().sum::<Pixels>();
        origin + self.scroll.offset() + point(left, px(ROW * (row + 2) as f32))
    }

    /// Starts editing cell (`row`, `col`): a text field over the cell with its value.
    pub fn edit(&mut self, row: usize, col: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.editable || row >= self.rows.len() || col >= self.columns.len() {
            return;
        }
        let value = self.rows[row][col].clone().unwrap_or_default();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        cx.subscribe_in(&input, window, move |this, input, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { .. } => {
                let value = input.read(cx).value().to_string();
                this.commit(Some(value), window, cx);
            }
            InputEvent::Blur if this.editing.as_ref().is_some_and(|(_, _, i)| i == input) => {
                this.editing = None;
                cx.notify();
            }
            _ => {}
        })
        .detach();
        input.update(cx, |i, cx| i.focus(window, cx));
        self.anchor = None;
        self.selected = Some((row, col));
        self.editing = Some((row, col, input));
        cx.notify();
    }

    /// Ends editing with `value`: the cell shows it at once and the owner writes it to the database.
    pub fn commit(&mut self, value: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((row, col, _)) = self.editing.take() else { return };
        window.focus(&self.focus, cx);
        if self.rows[row][col] != value {
            self.rows[row][col] = value.clone();
            self.heat = None;
            cx.emit(GridEvent::Commit(row, col, value));
        }
        cx.notify();
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    fn widths(&self) -> Vec<Pixels> {
        (0..self.columns.len())
            .map(|c| {
                let longest = self
                    .rows
                    .iter()
                    .take(100)
                    .map(|r| r[c].as_deref().map_or(4, |v| v.chars().count().min(60)))
                    .chain([self.columns[c].chars().count() + 2])
                    .max()
                    .unwrap_or(4);
                px((longest as f32 * 7.5 + 16.).clamp(56., 420.))
            })
            .collect()
    }

    fn key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (key, held) = (e.keystroke.key.as_str(), e.keystroke.modifiers);
        if self.editing.is_some() {
            if key == "escape" {
                self.cancel(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        let Some((r, c)) = self.selected else { return };
        let (last_row, last_col) = (self.rows.len().saturating_sub(1), self.columns.len().saturating_sub(1));
        let next = match key {
            "a" if held.secondary(cx) => {
                self.anchor = Some(0);
                self.selected = Some((last_row, c));
                cx.stop_propagation();
                return cx.notify();
            }
            _ if held.secondary(cx) || held.alt => return,
            "up" => (r.saturating_sub(1), c),
            "down" => ((r + 1).min(last_row), c),
            "left" => (r, c.saturating_sub(1)),
            "right" => (r, (c + 1).min(last_col)),
            "enter" | "f2" => {
                self.edit(r, c, window, cx);
                return cx.stop_propagation();
            }
            _ => return,
        };
        self.select(next.0, next.1, held.shift, cx);
        self.reveal(Some(next.0), next.1);
        cx.stop_propagation();
    }

    pub fn open_coloring(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.coloring = Some(at);
        cx.notify();
    }

    /// The Table Coloring Options button of a toolbar above `grid`.
    pub fn coloring_button(grid: &Entity<Grid>, id: &'static str, cx: &App) -> impl IntoElement {
        let p = *theme::palette(cx);
        let on = grid.read(cx).backend.effective().database.table_color_mapping != TableColorMapping::Off;
        let grid = grid.clone();
        tool_button(id, "layers", "Table Coloring Options", cx)
            .when(on, |d| d.bg(p.stripe_selected))
            .on_click(move |e, _, cx| grid.update(cx, |g, cx| g.open_coloring(e.position(), cx)))
    }

    /// Stores `database.<key>` in the layer that sets it (the project's, else the user's).
    fn store_setting(&self, key: &str, value: serde_json::Value, cx: &mut Context<Self>) {
        let key = format!("database.{key}");
        let scope = crate::viewopts::layer_of(&self.backend, &key);
        let task = self.backend.call(cx, move |host, w| async move {
            ops::project::settings_set(&host, &w, scope, key, value.to_string()).map(drop)
        });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                tracing::warn!("storing a grid colour setting: {}", e.message);
            }
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    fn coloring_menu(&self, at: Point<Pixels>, cx: &mut Context<Self>) -> AnyElement {
        use TableColorMapping::*;
        let s = self.backend.effective().database;
        let (mapping, scope) = (s.table_color_mapping, s.table_color_mapping_scope);
        let on = mapping != Off;
        let rows = [
            MenuRow::item(0, "Table Color Mapping: Off").active(!on),
            MenuRow::item(1, "Sequential").active(mapping == Sequential),
            MenuRow::item(2, "Diverging").active(mapping == Diverging),
            MenuRow::Sep,
            MenuRow::item(3, "Whole Table").active(scope == TableColorMappingScope::Table).when(on),
            MenuRow::item(4, "Each Column Independently").active(scope == TableColorMappingScope::Column).when(on),
            MenuRow::item(5, "Color Boolean Columns").active(s.color_boolean_columns).when(on),
            MenuRow::Sep,
            MenuRow::item(6, "Alternate Row Colors").active(s.alternate_row_colors),
        ];
        let (pick, close) = (cx.entity(), cx.entity());
        ctxpop::menu(
            "db-coloring",
            at,
            &rows,
            move |i| {
                let grid = pick.clone();
                let (key, value) = match i {
                    0 => ("tableColorMapping", "off".into()),
                    1 => ("tableColorMapping", "sequential".into()),
                    2 => ("tableColorMapping", "diverging".into()),
                    3 => ("tableColorMappingScope", "table".into()),
                    4 => ("tableColorMappingScope", "column".into()),
                    5 => ("colorBooleanColumns", (!s.color_boolean_columns).into()),
                    _ => ("alternateRowColors", (!s.alternate_row_colors).into()),
                };
                let value: serde_json::Value = value;
                Box::new(move |_, _, cx| {
                    grid.update(cx, |this, cx| {
                        this.coloring = None;
                        this.store_setting(key, value.clone(), cx);
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.coloring = None;
                    cx.notify()
                })
            },
            cx,
        )
        .into_any_element()
    }

    /// The wash of a cell under the current settings.
    #[cfg(feature = "test-support")]
    pub fn heat_of(&self, row: usize, col: usize) -> Option<super::heatmap::Heat> {
        self.heat.as_ref()?.1.as_ref()?.heat(col, self.rows[row][col].as_deref())
    }
}

/// An icon button of a grid's or the panel's toolbar.
pub(super) fn tool_button(id: &'static str, icon: &'static str, label: &'static str, cx: &App) -> Stateful<Div> {
    let p = *theme::palette(cx);
    div()
        .id(id)
        .debug_selector(move || id.into())
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .hover(|d| d.bg(p.toolbar_hover))
        .tooltip(theme::tooltip(label))
        .child(icons::icon(icon, px(16.), cx))
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let settings = self.backend.effective().database;
        if self.heat.as_ref().is_none_or(|(s, _)| *s != settings) {
            let map = Heatmap::new(
                settings.table_color_mapping,
                settings.table_color_mapping_scope,
                settings.color_boolean_columns,
                self.driver,
                &self.types,
                &self.rows,
            );
            self.heat = Some((settings.clone(), map));
        }
        let heat = self.heat.as_ref().and_then(|(_, m)| m.as_ref());
        let striped = settings.alternate_row_colors;
        let current = self.selected_rows();
        let current_row = if striped { p.grid_row_hover } else { p.current_line };
        let widths = self.widths();
        let cell = |w: Pixels| {
            div().w(w).flex_none().h(px(24.)).px_2().flex().items_center().overflow_hidden().whitespace_nowrap()
        };
        let header = div()
            .flex()
            .flex_row()
            .border_b_1()
            .border_color(p.border)
            .bg(p.tab_selected)
            .child(cell(px(NUMBER)).text_color(p.fg_muted))
            .children(self.columns.iter().zip(&widths).map(|(name, w)| {
                cell(*w).border_l_1().border_color(p.border).font_weight(FontWeight::SEMIBOLD).child(name.clone())
            }));
        let current_col = self.selected.map(|(_, c)| c);
        let rows = self.rows.iter().enumerate().map(|(r, row)| {
            let is_current = current.as_ref().is_some_and(|rows| rows.contains(&r));
            let stripe = striped && r % 2 == 1;
            div()
                .flex()
                .flex_row()
                .border_b_1()
                // A striped grid draws no lines between its rows.
                .border_color(if striped { transparent_black() } else { p.border })
                .when(stripe, |d| d.bg(p.current_line).debug_selector(move || format!("db-stripe-{r}")))
                .when(is_current, |d| d.bg(current_row).debug_selector(move || format!("db-current-row-{r}")))
                .child(cell(px(NUMBER)).text_color(p.fg_muted).child((r + 1).to_string()))
                .children(row.iter().zip(&widths).enumerate().map(|(c, (value, w))| {
                    let selected = is_current && current_col == Some(c);
                    let editing = self.editing.as_ref().filter(|(er, ec, _)| (*er, *ec) == (r, c));
                    let wash = heat.filter(|_| !selected).and_then(|h| h.heat(c, value.as_deref())).map(|h| {
                        let end = if h.high { p.heatmap_high } else { p.heatmap_low };
                        end.alpha(end.a * h.intensity)
                    });
                    let base = cell(*w)
                        .id(("db-cell", r * 10_000 + c))
                        .debug_selector(move || format!("db-cell-{r}-{c}"))
                        .border_l_1()
                        .border_color(p.border)
                        .when_some(wash, |d, wash| d.bg(wash))
                        .when(selected, |d| d.bg(p.selected));
                    match editing {
                        Some((_, _, input)) => base
                            .px_0()
                            .debug_selector(|| "db-cell-editor".into())
                            .child(Input::new(input).small().w_full())
                            .into_any_element(),
                        None => base
                            .when_some(value.as_ref(), |d, v| d.child(v.lines().next().unwrap_or_default().to_owned()))
                            .when(value.is_none(), |d| d.text_color(p.fg_muted).child("<null>"))
                            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                this.select(r, c, e.modifiers().shift, cx);
                                window.focus(&this.focus, cx);
                                if e.click_count() >= 2 {
                                    this.edit(r, c, window, cx);
                                }
                            }))
                            .into_any_element(),
                    }
                }))
        });
        let table = div()
            .id("db-grid")
            .key_context("DbGrid")
            .track_focus(&self.focus)
            .track_scroll(&self.scroll)
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|this, _: &DeleteRows, _, cx| {
                if this.editing.is_none() {
                    cx.emit(GridEvent::DeleteRows)
                }
            }))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_scroll()
            .font_family(theme::CODE_FONT)
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_full()
                    .children((!self.columns.is_empty()).then_some(header))
                    .children(rows),
            );
        let menu = self.coloring.map(|at| self.coloring_menu(at, cx));
        let panel = self.details.open.then(|| self.details_panel(cx));
        div()
            .size_full()
            .flex()
            .when(self.details.below, |d| d.flex_col())
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<details::Resize>, _, cx| {
                this.details.resize(e.bounds, e.event.position);
                cx.notify();
            }))
            .child(table)
            .children(panel)
            .children(menu)
    }
}
