//! The Database tool window (`features/database`): data sources with their schemas and tables, a query console per
//! source whose results show in a grid, a table editor whose cells are edited in place, and CSV export of a result.

use crate::backend::Backend;
use crate::icons;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_db::split::SqlStatement;
use ide_db::unsafe_sql::unsafe_statement;
use ide_db::{CellValue, DataSource, DbDriver, DbRowEdit, QueryResult, TableInfo, TablePage};
use ide_host::ops::{self, db::StatementOutcome};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

mod menu;
mod network;
mod relations;

actions!(database, [ViewDatabase, ExecuteQuery, AddSqliteSource]);

/// Rows fetched per query or table page.
pub const PAGE: u32 = 500;
/// Cells longer than this come back cut.
const CELL_LIMIT: u32 = 2000;

pub fn console_key(id: &str) -> String {
    format!("db-console-{id}")
}

pub fn table_key(id: &str, schema: &str, table: &str) -> String {
    format!("db-table-{id}-{schema}.{table}")
}

/// One CSV field: quoted when it holds a separator, a quote, a line break or edge spaces; NULL is empty.
fn csv_field(value: Option<&str>) -> String {
    let Some(v) = value else { return String::new() };
    if v.contains([',', '"', '\n', '\r']) || v.starts_with(' ') || v.ends_with(' ') {
        format!("\"{}\"", v.replace('"', "\"\""))
    } else {
        v.to_owned()
    }
}

/// A result as CSV: a header row with the column names, then a line per row.
pub fn to_csv(columns: &[String], rows: &[Vec<Option<String>>]) -> String {
    let mut out = String::new();
    let line = |cells: Vec<String>, out: &mut String| {
        out.push_str(&cells.join(","));
        out.push('\n');
    };
    line(columns.iter().map(|c| csv_field(Some(c))).collect(), &mut out);
    for row in rows {
        line(row.iter().map(|c| csv_field(c.as_deref())).collect(), &mut out);
    }
    out
}

/// A data source for the SQLite file `path`; `taken` are the ids in use.
pub fn sqlite_source(path: &Path, taken: &[String]) -> DataSource {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "SQLite".into());
    let base = format!("sqlite-{}", name.to_lowercase().replace(|c: char| !c.is_ascii_alphanumeric(), "-"));
    let id = (0..).map(|n| if n == 0 { base.clone() } else { format!("{base}-{n}") }).find(|id| !taken.contains(id));
    DataSource {
        id: id.unwrap_or(base),
        name,
        driver: DbDriver::Sqlite,
        file: Some(path.into()),
        ..DataSource::default()
    }
}

/// `3 rows retrieved in 4 ms`, `1 row affected in 2 ms`, or the error.
pub fn outcome_line(outcome: &StatementOutcome) -> String {
    if let Some(error) = &outcome.error {
        return error.clone();
    }
    let Some(r) = &outcome.result else { return "Done".into() };
    let ms = r.elapsed_ms.round() as u64;
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    match r.affected {
        Some(n) if r.columns.is_empty() => format!("{n} row{} affected in {ms} ms", plural(n as usize)),
        _ => format!(
            "{}{} row{} retrieved in {ms} ms",
            r.rows.len(),
            if r.has_more { "+" } else { "" },
            plural(r.rows.len())
        ),
    }
}

/// The statements a console runs: the selection's, or the one at the caret (UTF-8 offsets in, UTF-16 out).
fn utf16(text: &str, byte: usize) -> u32 {
    let mut b = byte.min(text.len());
    while !text.is_char_boundary(b) {
        b -= 1;
    }
    text[..b].encode_utf16().count() as u32
}

// ---------------------------------------------------------------------------------------------------------------
// The results grid

pub enum GridEvent {
    /// A cell was edited: row, column and the new value (`None` is NULL).
    Commit(usize, usize, Option<String>),
}

pub struct Grid {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub selected: Option<(usize, usize)>,
    editing: Option<(usize, usize, Entity<InputState>)>,
    pub editable: bool,
    focus: FocusHandle,
}

impl EventEmitter<GridEvent> for Grid {}

impl Grid {
    pub fn new(editable: bool, cx: &mut Context<Self>) -> Self {
        Self {
            columns: Vec::new(),
            rows: Vec::new(),
            selected: None,
            editing: None,
            editable,
            focus: cx.focus_handle(),
        }
    }

    pub fn set(&mut self, result: Option<&QueryResult>, cx: &mut Context<Self>) {
        self.columns = result.map(|r| r.columns.iter().map(|c| c.name.clone()).collect()).unwrap_or_default();
        self.rows = result.map(|r| r.rows.clone()).unwrap_or_default();
        self.editing = None;
        self.selected = self.selected.filter(|(r, c)| *r < self.rows.len() && *c < self.columns.len());
        cx.notify();
    }

    pub fn is_editing(&self) -> bool {
        self.editing.is_some()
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
}

impl Render for Grid {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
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
            .child(cell(px(40.)).text_color(p.fg_muted))
            .children(self.columns.iter().zip(&widths).map(|(name, w)| {
                cell(*w).border_l_1().border_color(p.border).font_weight(FontWeight::SEMIBOLD).child(name.clone())
            }));
        let rows = self.rows.iter().enumerate().map(|(r, row)| {
            div()
                .flex()
                .flex_row()
                .border_b_1()
                .border_color(p.border)
                .child(cell(px(40.)).text_color(p.fg_muted).child((r + 1).to_string()))
                .children(row.iter().zip(&widths).enumerate().map(|(c, (value, w))| {
                    let selected = self.selected == Some((r, c));
                    let editing = self.editing.as_ref().filter(|(er, ec, _)| (*er, *ec) == (r, c));
                    let base = cell(*w)
                        .id(("db-cell", r * 10_000 + c))
                        .debug_selector(move || format!("db-cell-{r}-{c}"))
                        .border_l_1()
                        .border_color(p.border)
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
                                this.selected = Some((r, c));
                                window.focus(&this.focus, cx);
                                if e.click_count() >= 2 {
                                    this.edit(r, c, window, cx);
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                    }
                }))
        });
        div()
            .id("db-grid")
            .key_context("DbGrid")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let key = e.keystroke.key.as_str();
                if this.editing.is_some() {
                    if key == "escape" {
                        this.cancel(window, cx);
                        cx.stop_propagation();
                    }
                    return;
                }
                let Some((r, c)) = this.selected else { return };
                let (rows, cols) = (this.rows.len(), this.columns.len());
                let next = match key {
                    "up" => (r.saturating_sub(1), c),
                    "down" => ((r + 1).min(rows.saturating_sub(1)), c),
                    "left" => (r, c.saturating_sub(1)),
                    "right" => (r, (c + 1).min(cols.saturating_sub(1))),
                    "enter" | "f2" => {
                        this.edit(r, c, window, cx);
                        cx.stop_propagation();
                        return;
                    }
                    _ => return,
                };
                this.selected = Some(next);
                cx.stop_propagation();
                cx.notify();
            }))
            .size_full()
            .overflow_scroll()
            .font_family(theme::CODE_FONT)
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .child(div().flex().flex_col().min_w_full().child(header).children(rows))
    }
}

/// The save dialog of Export to CSV, then the file write; `Err` tells what went wrong.
fn export(csv: String, name: String, window: &mut Window, cx: &mut App) {
    let dir = dirs_home();
    let asked = cx.prompt_for_new_path(&dir, Some(&name));
    window
        .spawn(cx, async move |_| {
            if let Ok(Ok(Some(path))) = asked.await
                && let Err(e) = std::fs::write(&path, csv)
            {
                tracing::warn!("export to {}: {e}", path.display());
            }
        })
        .detach();
}

fn dirs_home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

// ---------------------------------------------------------------------------------------------------------------
// The query console

pub struct Console {
    backend: Backend,
    pub source: DataSource,
    editor: Entity<TextareaState>,
    pub outcomes: Vec<StatementOutcome>,
    /// The run failed as a whole (the connection, not a statement).
    pub error: Option<String>,
    pub running: bool,
    grid: Entity<Grid>,
    result: Option<QueryResult>,
    /// The statement `result` came from: Export reads the cells it shows cut short again from it.
    result_statement: Option<SqlStatement>,
    focus: FocusHandle,
    /// Statements held back until the user confirms the unsafe one, and why it is unsafe.
    pending: Option<(Vec<SqlStatement>, String)>,
}

impl Console {
    pub fn new(backend: Backend, source: DataSource, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("SQL: Ctrl+Enter runs the statement at the caret"));
        let grid = cx.new(|cx| Grid::new(false, cx));
        cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { secondary: true, .. } = event {
                this.execute(cx);
            }
        })
        .detach();
        Self {
            backend,
            source,
            editor,
            outcomes: Vec::new(),
            error: None,
            running: false,
            grid,
            result: None,
            result_statement: None,
            focus: cx.focus_handle(),
            pending: None,
        }
    }

    pub fn editor(&self) -> &Entity<TextareaState> {
        &self.editor
    }

    pub fn grid(&self) -> &Entity<Grid> {
        &self.grid
    }

    pub fn result(&self) -> Option<&QueryResult> {
        self.result.as_ref()
    }

    /// Whether the console holds SQL that would be lost with it.
    pub fn has_text(&self, cx: &App) -> bool {
        !self.editor.read(cx).value().trim().is_empty()
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.update(cx, |e, cx| e.set_value(text.to_owned(), window, cx));
    }

    pub fn focus_editor(&self, window: &mut Window, cx: &mut App) {
        self.editor.update(cx, |e, cx| e.focus(window, cx));
    }

    /// Execute: the selected statements, or the one at the caret; nothing runs when they hold no statement. A
    /// statement that changes a whole table (a DELETE without WHERE, a TRUNCATE, …) waits for a confirmation.
    pub fn execute(&mut self, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let editor = self.editor.read(cx);
        let text = editor.value().to_string();
        let (range, _) = editor.selections().into_iter().next().unwrap_or((0..0, false));
        let (from, to) = (utf16(&text, range.start), utf16(&text, range.end));
        let id = self.source.id.clone();
        self.running = true;
        (self.error, self.pending) = (None, None);
        cx.notify();
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::db::db_statements(&host, &w, id, text, from, to) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.running = false;
                match result {
                    Ok(statements) if statements.is_empty() => {}
                    Ok(statements) => match statements.iter().find_map(|s| unsafe_statement(&s.text)) {
                        Some(why) => this.pending = Some((statements, why)),
                        None => this.run(statements, cx),
                    },
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The reason the statements wait for a confirmation, if they do.
    pub fn unsafe_warning(&self) -> Option<&str> {
        self.pending.as_ref().map(|(_, why)| why.as_str())
    }

    /// Runs the statements that waited for a confirmation.
    pub fn confirm_unsafe(&mut self, cx: &mut Context<Self>) {
        if let Some((statements, _)) = self.pending.take() {
            self.run(statements, cx);
        }
    }

    pub fn cancel_unsafe(&mut self, cx: &mut Context<Self>) {
        self.pending = None;
        cx.notify();
    }

    fn run(&mut self, statements: Vec<SqlStatement>, cx: &mut Context<Self>) {
        let id = self.source.id.clone();
        let console = console_key(&id);
        self.running = true;
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::db::db_execute(
                &host,
                &w,
                RequestId::next(),
                id,
                statements,
                0,
                PAGE,
                None,
                Some(CELL_LIMIT),
                Some(console),
                None,
            )
            .await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.running = false;
                match result {
                    Ok(outcomes) => {
                        let last = outcomes.iter().rev().find_map(|o| {
                            o.result.as_ref().filter(|r| !r.columns.is_empty()).map(|r| (r, &o.statement))
                        });
                        if let Some((r, statement)) = last {
                            (this.result, this.result_statement) = (Some(r.clone()), Some(statement.clone()));
                            this.grid.update(cx, |g, cx| g.set(Some(r), cx));
                        }
                        this.outcomes = outcomes;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Export to CSV: the rows shown, with every cell whole (cells shown cut short are read again first). When the
    /// result has more rows than were fetched, the suggested file name says which rows the file holds.
    pub fn export_csv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(result), Some(statement)) = (self.result.clone(), self.result_statement.clone()) else { return };
        let name = if result.has_more {
            format!("result (rows 1-{}).csv", result.rows.len())
        } else {
            "result.csv".to_owned()
        };
        let task = self.complete_rows(result, statement, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(r) => {
                    let columns: Vec<String> = r.columns.iter().map(|c| c.name.clone()).collect();
                    export(to_csv(&columns, &r.rows), name, window, cx)
                }
                Err(e) => {
                    this.error = Some(format!("Export failed: {}", e.message));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// `result` with the cells it lists as cut short replaced by their whole values.
    pub fn complete_rows(
        &self,
        mut result: QueryResult,
        statement: SqlStatement,
        cx: &App,
    ) -> Task<ide_core::IdeResult<QueryResult>> {
        if result.truncated.is_empty() {
            return Task::ready(Ok(result));
        }
        let id = self.source.id.clone();
        let console = console_key(&id);
        self.backend.call_trusted(cx, move |host, w| async move {
            let rows: std::collections::BTreeSet<u32> = result.truncated.iter().map(|t| t.row).collect();
            for row in rows {
                let whole = ops::db::db_result_row(
                    &host,
                    &w,
                    RequestId::next(),
                    id.clone(),
                    statement.clone(),
                    row,
                    None,
                    Some(console.clone()),
                    None,
                )
                .await?;
                let (Some(cells), Some(target)) = (whole.rows.into_iter().next(), result.rows.get_mut(row as usize))
                else {
                    return Err(ide_core::IdeError::invalid("The result changed since it was shown; run it again"));
                };
                for cell in result.truncated.iter().filter(|t| t.row == row) {
                    let column = cell.column as usize;
                    match (cells.get(column), target.get_mut(column)) {
                        (Some(Some(value)), Some(slot)) if cell.is_whole(value) => *slot = Some(value.clone()),
                        _ => {
                            return Err(ide_core::IdeError::invalid(
                                "The result changed since it was shown; run it again",
                            ));
                        }
                    }
                }
            }
            result.truncated.clear();
            Ok(result)
        })
    }

    /// The statement the shown result came from.
    pub fn result_statement(&self) -> Option<&SqlStatement> {
        self.result_statement.as_ref()
    }

    pub fn csv(&self) -> Option<String> {
        let r = self.result.as_ref()?;
        Some(to_csv(&r.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), &r.rows))
    }
}

impl Focusable for Console {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.editor.read(cx).focus_handle(cx)
    }
}

impl Render for Console {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(
                Button::new("db-console-run")
                    .debug_selector(|| "db-console-run".into())
                    .small()
                    .primary()
                    .label(if self.running { "Running\u{2026}" } else { "Execute" })
                    .disabled(self.running)
                    .on_click(cx.listener(|this, _, _, cx| this.execute(cx))),
            )
            .child(div().text_color(p.fg_muted).child(self.source.name.clone()))
            .child(div().flex_1())
            .child(
                Button::new("db-console-export")
                    .debug_selector(|| "db-console-export".into())
                    .small()
                    .ghost()
                    .label("Export to CSV\u{2026}")
                    .disabled(self.result.is_none())
                    .on_click(cx.listener(|this, _, window, cx| this.export_csv(window, cx))),
            );
        let messages = div()
            .debug_selector(|| "db-console-output".into())
            .flex()
            .flex_col()
            .px_3()
            .py_1()
            .gap_1()
            .font_family(theme::CODE_FONT)
            .text_size(metrics::fs_small())
            .when_some(self.error.clone(), |d, e| d.child(div().text_color(p.danger).child(e)))
            .when_some(self.unsafe_warning().map(str::to_owned), |d, why| {
                d.child(
                    div()
                        .debug_selector(|| "db-console-unsafe".into())
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().text_color(p.warning).child(why))
                        .child(
                            Button::new("db-console-unsafe-run")
                                .small()
                                .danger()
                                .label("Execute")
                                .on_click(cx.listener(|this, _, _, cx| this.confirm_unsafe(cx))),
                        )
                        .child(
                            Button::new("db-console-unsafe-cancel")
                                .small()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| this.cancel_unsafe(cx))),
                        ),
                )
            })
            .children(self.outcomes.iter().map(|o| {
                let first = o.statement.text.lines().next().unwrap_or_default().to_owned();
                div().flex().flex_row().gap_2().child(div().text_color(p.fg_secondary).child(first)).child(
                    div().text_color(if o.error.is_some() { p.danger } else { p.fg_muted }).child(outcome_line(o)),
                )
            }));
        div()
            .id("db-console")
            .key_context("DbConsole")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &ExecuteQuery, _, cx| this.execute(cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .child(toolbar)
            .child(div().h(px(160.)).flex_none().p_2().child(Textarea::new(&self.editor).h_full()))
            .child(div().border_t_1().border_color(p.border).child(messages))
            .child(div().flex_1().min_h_0().border_t_1().border_color(p.border).child(self.grid.clone()))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The table editor

pub struct TableView {
    backend: Backend,
    nav: relations::Navigation,
    refresh: u64,
    pub source: DataSource,
    pub schema: String,
    pub table: String,
    pub page: Option<TablePage>,
    pub error: Option<String>,
    pub loading: bool,
    grid: Entity<Grid>,
}

impl TableView {
    pub fn new(backend: Backend, source: DataSource, schema: String, table: String, cx: &mut Context<Self>) -> Self {
        let grid = cx.new(|cx| Grid::new(!source.read_only, cx));
        cx.subscribe(&grid, |this, _, event: &GridEvent, cx| match event {
            GridEvent::Commit(row, col, value) => this.update_cell(*row, *col, value.clone(), cx),
        })
        .detach();
        let mut this = Self {
            nav: Default::default(),
            refresh: 0,
            backend,
            source,
            schema,
            table,
            page: None,
            error: None,
            loading: false,
            grid,
        };
        this.reload(cx);
        this
    }

    pub fn grid(&self) -> &Entity<Grid> {
        &self.grid
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let id = self.source.id.clone();
        let relations::Destination { name: (schema, table), key } = self.target();
        self.loading = true;
        self.refresh += 1;
        let refresh = self.refresh;
        self.metadata(false, cx);
        self.error = None;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !key.is_empty() {
                let db = host.project(&w)?.db.clone();
                return db.related_page(&id, &schema, &table, &key, PAGE).await;
            }
            ops::db::db_table_page(&host, &w, RequestId::next(), id, schema, table, None, Vec::new(), 0, PAGE).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.refresh != refresh {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(page) => {
                        this.grid.update(cx, |g, cx| g.set(Some(&page.result), cx));
                        this.page = Some(page);
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The row's key: its primary key columns, or every column when the table has none.
    fn key(&self, row: usize) -> Vec<CellValue> {
        let Some(page) = &self.page else { return Vec::new() };
        let cols = &page.result.columns;
        let pk: HashSet<&str> =
            page.details.columns.iter().filter(|c| c.primary_key).map(|c| c.name.as_str()).collect();
        cols.iter()
            .enumerate()
            .filter(|(_, c)| pk.is_empty() || pk.contains(c.name.as_str()))
            .map(|(i, c)| CellValue { column: c.name.clone(), value: page.result.rows[row][i].clone() })
            .collect()
    }

    fn update_cell(&mut self, row: usize, col: usize, value: Option<String>, cx: &mut Context<Self>) {
        if self.nav.current.is_some() || self.source.read_only || self.loading {
            return;
        }
        let Some(page) = &self.page else { return };
        let column = page.result.columns[col].name.clone();
        let edit = DbRowEdit::Update { key: self.key(row), values: vec![CellValue { column, value: value.clone() }] };
        if let Some(page) = &mut self.page {
            page.result.rows[row][col] = value;
        }
        let (id, schema, table) = (self.source.id.clone(), self.schema.clone(), self.table.clone());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::db::db_apply_edits(&host, &w, id, schema, table, vec![edit]).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.error = Some(e.message);
                    this.reload(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn csv(&self) -> Option<String> {
        let r = &self.page.as_ref()?.result;
        Some(to_csv(&r.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>(), &r.rows))
    }
}

impl Render for TableView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let count = self.page.as_ref().map(|pg| {
            let r = &pg.result;
            format!("{}{} rows", r.rows.len(), if r.has_more { "+" } else { "" })
        });
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .child(
                Button::new("db-table-reload")
                    .debug_selector(|| "db-table-reload".into())
                    .small()
                    .ghost()
                    .label("Reload")
                    .disabled(self.loading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.metadata(true, cx);
                        this.reload(cx)
                    })),
            )
            .when_some(count, |d, c| d.child(div().text_color(p.fg_muted).child(c)))
            .child(div().text_color(p.fg_muted).child(if self.nav.current.is_some() || self.source.read_only {
                "Read only"
            } else {
                "Double-click a cell to edit it; Enter saves"
            }))
            .child(div().flex_1())
            .child(
                Button::new("db-table-export")
                    .debug_selector(|| "db-table-export".into())
                    .small()
                    .ghost()
                    .label("Export to CSV\u{2026}")
                    .disabled(self.page.is_none())
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(csv) = this.csv() {
                            export(csv, format!("{}.csv", this.table), window, cx);
                        }
                    })),
            );
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .child(toolbar)
            .child(self.links(cx))
            .when(self.nav.current.is_some() && self.page.as_ref().is_some_and(|p| p.result.rows.is_empty()), |d| {
                d.child(div().p_2().child("No matching rows"))
            })
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "db-table-error".into()).px_3().py_1().text_color(p.danger).child(e))
            })
            .child(div().flex_1().min_h_0().child(if self.nav.diagram {
                self.diagram(cx)
            } else {
                self.grid.clone().into_any_element()
            }))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The tool window

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    Source(String),
    Schema(String, String),
    Table(String, String, String),
    Column(String, String, String, String),
}

impl Node {
    fn source(&self) -> &str {
        let (Self::Source(id) | Self::Schema(id, _) | Self::Table(id, ..) | Self::Column(id, ..)) = self;
        id
    }
}

pub enum DatabaseEvent {
    OpenConsole(DataSource),
    OpenTable(DataSource, String, String),
}

impl EventEmitter<DatabaseEvent> for DatabasePanel {}

struct Row {
    depth: usize,
    node: Node,
    label: String,
    detail: Option<String>,
    icon: &'static str,
    /// `None`: a leaf.
    expanded: Option<bool>,
    selector: String,
}

pub struct DatabasePanel {
    form: Option<network::Form>,
    form_id: u64,
    backend: Backend,
    pub sources: Vec<DataSource>,
    expanded: HashSet<Node>,
    schemas: HashMap<String, Vec<String>>,
    tables: HashMap<(String, String), Vec<TableInfo>>,
    columns: HashMap<(String, String, String), ide_db::TableDetails>,
    menu: Option<menu::Menu>,
    pub connected: HashSet<String>,
    pub selected: Option<Node>,
    pub error: Option<String>,
    loaded: bool,
    /// Bumped by [`Self::reset`]: an answer to a request of the previous project is dropped.
    generation: u64,
    focus: FocusHandle,
}

impl DatabasePanel {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        Self {
            backend,
            form: None,
            form_id: 0,
            sources: Vec::new(),
            expanded: HashSet::new(),
            schemas: HashMap::new(),
            tables: HashMap::new(),
            columns: HashMap::new(),
            menu: None,
            connected: HashSet::new(),
            selected: None,
            error: None,
            loaded: false,
            generation: 0,
            focus: cx.focus_handle(),
        }
    }

    pub fn source(&self, id: &str) -> Option<&DataSource> {
        self.sources.iter().find(|s| s.id == id)
    }

    /// A new project: nothing of the previous one stays, the sources are read again.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        let (focus, generation) = (self.focus.clone(), self.generation + 1);
        *self = Self { focus, generation, ..Self::new(self.backend.clone(), cx) };
        cx.notify();
    }

    /// Reads the data sources of the project (once, then on Refresh).
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.loaded = true;
        let task = self.backend.call(cx, |host, w| async move { ops::db::db_sources(&host, &w) });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(sources) => this.sources = sources,
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Adds the SQLite file `path` as a data source of the project and connects to it.
    pub fn add_sqlite(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let mut sources = ops::db::db_sources(&host, &w)?;
            let taken: Vec<String> = sources.iter().map(|s| s.id.clone()).collect();
            let source = sqlite_source(&path, &taken);
            sources.push(source.clone());
            ops::db::db_save_sources(&host, &w, sources.clone()).await?;
            Ok((sources, source))
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                _ if this.generation != generation => {}
                Ok((sources, source)) => {
                    this.sources = sources;
                    this.selected = Some(Node::Source(source.id.clone()));
                    this.toggle(Node::Source(source.id), cx)
                }
                Err(e) => {
                    this.error = Some(e.message);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Add › SQLite: a file chooser, then [`Self::add_sqlite`].
    pub fn ask_sqlite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Add SQLite Data Source".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = asked.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.add_sqlite(path, cx)).ok();
            }
        })
        .detach();
    }

    /// Removes the selected data source from the project (its file stays).
    pub fn remove_selected(&mut self, cx: &mut Context<Self>) {
        let Some(Node::Source(id)) = self.selected.clone() else { return };
        self.sources.retain(|s| s.id != id);
        self.selected = None;
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let _ = ops::db::db_disconnect(&host, &w, id.clone(), Some(true)).await;
            let mut sources = ops::db::db_sources(&host, &w)?;
            sources.retain(|s| s.id != id);
            ops::db::db_save_sources(&host, &w, sources).await
        });
        cx.spawn(async move |this, cx| {
            if let Err(e) = task.await {
                this.update(cx, |this, cx| {
                    this.error = Some(e.message);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    /// Disconnects the selected data source; its tree folds.
    pub fn disconnect_selected(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.selected_source() else { return };
        self.connected.remove(&id);
        self.schemas.remove(&id);
        self.tables.retain(|(s, _), _| *s != id);
        self.columns.retain(|(s, ..), _| *s != id);
        self.expanded.retain(|n| *n.source() != id);
        let task = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::db::db_disconnect(&host, &w, id, Some(true)).await });
        task.detach();
        cx.notify();
    }

    pub fn selected_source(&self) -> Option<String> {
        self.selected.as_ref().map(|n| n.source().to_owned())
    }

    /// Expands or folds `node`, connecting and reading the schema on the first expansion.
    pub fn toggle(&mut self, node: Node, cx: &mut Context<Self>) {
        if !self.expanded.remove(&node) {
            self.expanded.insert(node.clone());
            match &node {
                Node::Source(id) if !self.schemas.contains_key(id) => self.load_schemas(id.clone(), cx).detach(),
                Node::Schema(id, schema) if !self.tables.contains_key(&(id.clone(), schema.clone())) => {
                    self.load_tables(id.clone(), schema.clone(), cx)
                }
                Node::Table(id, schema, table) => {
                    let table = (id.clone(), schema.clone(), table.clone());
                    if !self.columns.contains_key(&table) {
                        self.load_columns(table, cx);
                    }
                }
                _ => {}
            }
        }
        cx.notify();
    }

    /// Connects `id` and shows its schemas; the caller hears whether that worked.
    pub fn connect(&mut self, id: String, cx: &mut Context<Self>) -> Task<ide_core::IdeResult<()>> {
        if !self.loaded {
            self.load(cx);
        }
        self.expanded.insert(Node::Source(id.clone()));
        self.load_schemas(id, cx)
    }

    fn load_schemas(&mut self, id: String, cx: &mut Context<Self>) -> Task<ide_core::IdeResult<()>> {
        let key = id.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::db::db_connect(&host, &w, key.clone()).await?;
            ops::db::db_schemas(&host, &w, key).await
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let answer = result.as_ref().map(|_| ()).map_err(Clone::clone);
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(schemas) => {
                        this.connected.insert(id.clone());
                        this.error = None;
                        if let [only] = schemas.as_slice() {
                            this.expanded.insert(Node::Schema(id.clone(), only.clone()));
                            this.load_tables(id.clone(), only.clone(), cx);
                        }
                        this.schemas.insert(id, schemas);
                    }
                    Err(e) => {
                        this.expanded.remove(&Node::Source(id));
                        this.error = Some(e.message);
                    }
                }
                cx.notify();
            })
            .ok();
            answer
        })
    }

    fn load_tables(&mut self, id: String, schema: String, cx: &mut Context<Self>) {
        let (key, s) = (id.clone(), schema.clone());
        let task =
            self.backend.call_trusted(cx, move |host, w| async move { ops::db::db_tables(&host, &w, key, s).await });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(tables) => {
                        this.tables.insert((id, schema), tables);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The table names shown under `schema` of `id`, once read.
    pub fn tables(&self, id: &str, schema: &str) -> Option<Vec<String>> {
        self.tables.get(&(id.to_owned(), schema.to_owned())).map(|t| t.iter().map(|t| t.name.clone()).collect())
    }

    /// Opens what `node` stands for: a console for a data source, the table editor for a table.
    pub fn open(&mut self, node: &Node, cx: &mut Context<Self>) {
        match node {
            Node::Source(id) => {
                if let Some(source) = self.source(id).cloned() {
                    cx.emit(DatabaseEvent::OpenConsole(source));
                }
            }
            Node::Table(id, schema, table) => {
                if let Some(source) = self.source(id).cloned() {
                    cx.emit(DatabaseEvent::OpenTable(source, schema.clone(), table.clone()));
                }
            }
            Node::Schema(..) => self.toggle(node.clone(), cx),
            Node::Column(..) => {}
        }
    }

    pub fn open_console_for_selected(&mut self, cx: &mut Context<Self>) {
        let source =
            self.selected_source().and_then(|id| self.source(&id).cloned()).or_else(|| self.sources.first().cloned());
        if let Some(source) = source {
            cx.emit(DatabaseEvent::OpenConsole(source));
        }
    }

    fn rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        for s in &self.sources {
            let node = Node::Source(s.id.clone());
            let open = self.expanded.contains(&node);
            rows.push(Row {
                depth: 0,
                label: s.name.clone(),
                detail: s.file.as_ref().map(|f| f.0.display().to_string()),
                icon: match s.driver {
                    DbDriver::Sqlite => "db-sqlite",
                    DbDriver::Postgres => "db-postgres",
                    DbDriver::Mysql => "db-mysql",
                    _ => "db-database",
                },
                expanded: Some(open),
                selector: format!("db-node-{}", s.name),
                node,
            });
            if !open {
                continue;
            }
            for schema in self.schemas.get(&s.id).into_iter().flatten() {
                let node = Node::Schema(s.id.clone(), schema.clone());
                let open = self.expanded.contains(&node);
                rows.push(Row {
                    depth: 1,
                    label: schema.clone(),
                    detail: None,
                    icon: "db-schema",
                    expanded: Some(open),
                    selector: format!("db-node-{}/{schema}", s.name),
                    node,
                });
                if !open {
                    continue;
                }
                for t in self.tables.get(&(s.id.clone(), schema.clone())).into_iter().flatten() {
                    let node = Node::Table(s.id.clone(), schema.clone(), t.name.clone());
                    let open = self.expanded.contains(&node);
                    rows.push(Row {
                        depth: 2,
                        label: t.name.clone(),
                        detail: t.comment.clone(),
                        icon: if t.kind == ide_db::DbTableKind::Table { "db-table" } else { "db-view" },
                        expanded: Some(open),
                        selector: format!("db-node-{}/{schema}/{}", s.name, t.name),
                        node,
                    });
                    let table = (s.id.clone(), schema.clone(), t.name.clone());
                    let columns = if open { self.column_rows(&table) } else { Vec::new() };
                    rows.extend(columns.into_iter().map(|(name, kind, key)| Row {
                        depth: 3,
                        label: name.clone(),
                        detail: Some(kind),
                        icon: if key { "db-column-key" } else { "db-column" },
                        expanded: None,
                        selector: format!("db-node-{}/{schema}/{}/{name}", s.name, t.name),
                        node: Node::Column(s.id.clone(), schema.clone(), t.name.clone(), name),
                    }));
                }
            }
        }
        rows
    }
}

impl Focusable for DatabasePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for DatabasePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.loaded {
            self.load(cx);
        }
        let p = *theme::palette(cx);
        if let Some(form) = &self.form {
            return self.network_form(form, cx);
        }
        let editable = self.selected_source().and_then(|id| self.source(&id)).is_some_and(|s| {
            matches!(s.driver, DbDriver::Postgres | DbDriver::Mysql) && !s.url_only && s.plugin_owner.is_none()
        });
        let tool = |id: &'static str, icon: &'static str, label: &'static str, cx: &mut Context<Self>| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .hover(|d| d.bg(p.toolbar_hover))
                .tooltip(theme::tooltip(label))
                .child(icons::icon(icon, px(16.), cx))
        };
        let source_selected = matches!(self.selected, Some(Node::Source(_)));
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .child(
                tool("db-add-sqlite", "plus", "Add SQLite Data Source\u{2026}", cx)
                    .on_click(cx.listener(|this, _, window, cx| this.ask_sqlite(window, cx))),
            )
            .child(
                Button::new("db-network")
                    .small()
                    .ghost()
                    .label("+ Network")
                    .on_click(cx.listener(|this, _, window, cx| this.show_network(false, window, cx))),
            )
            .when(editable, |d| {
                d.child(
                    Button::new("db-edit-source")
                        .small()
                        .ghost()
                        .label("Edit")
                        .on_click(cx.listener(|this, _, window, cx| this.show_network(true, window, cx))),
                )
            })
            .when(source_selected, |d| {
                d.child(
                    tool("db-remove", "minus", "Remove Data Source", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.remove_selected(cx))),
                )
            })
            .child(tool("db-refresh", "refresh", "Refresh", cx).on_click(cx.listener(|this, _, _, cx| {
                this.schemas.clear();
                this.tables.clear();
                this.columns.clear();
                this.expanded.clear();
                this.load(cx);
            })))
            .child(
                tool("db-console", "db-console", "Open Query Console", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.open_console_for_selected(cx))),
            )
            .when(self.selected_source().is_some_and(|id| self.connected.contains(&id)), |d| {
                d.child(
                    tool("db-disconnect", "db-disconnect", "Disconnect", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.disconnect_selected(cx))),
                )
            });
        let menu = self.node_menu(cx);
        let rows = self.rows();
        let empty = rows.is_empty();
        let list = rows.into_iter().enumerate().map(|(i, row)| {
            let selected = self.selected.as_ref() == Some(&row.node);
            let node = row.node.clone();
            let (toggle, about) = (row.node.clone(), row.node.clone());
            let selector = row.selector.clone();
            div()
                .id(("db-row", i))
                .debug_selector(move || selector)
                .h(px(24.))
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .pl(px(8. + row.depth as f32 * 16.))
                .pr_2()
                .when(selected, |d| d.bg(p.selected))
                .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                .child(match row.expanded {
                    Some(open) => div()
                        .id(("db-twisty", i))
                        .child(icons::icon(if open { "chevron-down" } else { "chevron-right" }, px(16.), cx))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle(toggle.clone(), cx)
                        }))
                        .into_any_element(),
                    None => div().w(px(16.)).into_any_element(),
                })
                .child(icons::icon(row.icon, px(16.), cx))
                .child(div().whitespace_nowrap().child(row.label))
                .when_some(row.detail, |d, detail| {
                    d.child(div().text_color(p.fg_muted).whitespace_nowrap().overflow_hidden().child(detail))
                })
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, e: &MouseDownEvent, window, cx| {
                        this.selected = Some(about.clone());
                        window.focus(&this.focus, cx);
                        this.open_menu(about.clone(), e.position, cx);
                    }),
                )
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    this.selected = Some(node.clone());
                    window.focus(&this.focus, cx);
                    if e.click_count() >= 2 {
                        this.open(&node, cx);
                    }
                    cx.notify();
                }))
        });
        div()
            .id("database-panel")
            .key_context("DatabasePanel")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "enter"
                    && let Some(node) = this.selected.clone()
                {
                    this.open(&node, cx);
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .child(toolbar)
            .children(menu)
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "db-error".into()).px_3().py_1().text_color(p.danger).child(e))
            })
            .child(div().id("db-tree").flex_1().min_h_0().overflow_y_scroll().children(list).when(empty, |d| {
                d.child(
                    div()
                        .p_3()
                        .text_color(p.fg_muted)
                        .child("Add a SQLite file with + or use Network for PostgreSQL and MySQL."),
                )
            }))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn csv_quotes_what_needs_it_and_leaves_null_empty() {
        let csv = to_csv(
            &["id".into(), "name".into()],
            &[vec![Some("1".into()), Some("a, \"b\"".into())], vec![Some("2".into()), None]],
        );
        assert_eq!(csv, "id,name\n1,\"a, \"\"b\"\"\"\n2,\n");
        assert_eq!(csv_field(Some("two\nlines")), "\"two\nlines\"");
        assert_eq!(csv_field(Some(" pad")), "\" pad\"");
    }

    #[test]
    fn a_sqlite_source_gets_a_free_id_and_its_file_name() {
        let s = sqlite_source(Path::new("/x/My Data.db"), &["sqlite-my-data-db".into()]);
        assert_eq!(s.id, "sqlite-my-data-db-1");
        assert_eq!(s.name, "My Data.db");
        assert_eq!(s.driver, DbDriver::Sqlite);
        assert_eq!(s.file.unwrap().0, PathBuf::from("/x/My Data.db"));
    }

    #[test]
    fn offsets_are_utf16() {
        assert_eq!(utf16("é;x", 2), 1);
        assert_eq!(utf16("ab", 9), 2);
    }
}
