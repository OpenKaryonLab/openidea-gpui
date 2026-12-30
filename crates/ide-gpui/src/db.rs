//! The Database tool window (`features/database`): data sources with their schemas and tables, a query console per
//! source whose results show in a grid, a table editor whose cells are edited in place, and CSV export of a result.

use crate::backend::Backend;
use crate::icons;
use crate::locale;
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_db::split::SqlStatement;
use ide_db::unsafe_sql::unsafe_statement;
use ide_db::{CellValue, ColumnInfo, DataSource, DbDriver, DbRowEdit, QueryResult, TableInfo, TablePage};
use ide_host::ops::{self, db::StatementOutcome};
use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::rc::Rc;

mod assist;
mod batch;
mod details;
mod explain;
mod export_options;
mod file;
mod filter;
mod grid;
mod heatmap;
mod import;
mod menu;
mod network;
mod paste;
mod relations;
mod rows;
mod script;
mod tree;

pub use filter::Field;
pub use grid::{Grid, GridEvent};
pub use heatmap::Heat;
pub use tree::ColumnDrag;

actions!(
    database,
    [
        ViewDatabase,
        ExecuteQuery,
        ExplainQuery,
        ChooseSqlSource,
        StopQuery,
        AddSqliteSource,
        AddRow,
        DuplicateRows,
        DeleteRows,
        SubmitChanges,
        EditFilterCriteria,
        EditOrdering,
        GoToRelatedRows,
        DropObjects,
        RunSqlScript,
        ShowTableSizes,
        ShowDiagram,
        ExpandColumnList
    ]
);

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

const EXPORT_KEY: &str = "db-export-folder";

/// The save dialog of Export to CSV, then the file write. The dialog starts in the folder of the last export.
fn export(bytes: Vec<u8>, name: String, backend: &Backend, window: &mut Window, cx: &mut App) {
    let data = backend.dirs.data.clone();
    let last = crate::session::ui_load::<PathBuf>(&data, EXPORT_KEY).filter(|d| d.is_dir());
    let asked = cx.prompt_for_new_path(&last.unwrap_or_else(dirs_home), Some(&name));
    window
        .spawn(cx, async move |cx| {
            if let Ok(Ok(Some(path))) = asked.await {
                let target = path.clone();
                match cx
                    .background_executor()
                    .spawn(async move {
                        {
                            use std::io::Write;
                            let mut temp = tempfile::NamedTempFile::new_in(target.parent().unwrap_or(Path::new(".")))?;
                            temp.write_all(&bytes)?;
                            temp.as_file().sync_all()?;
                            temp.persist(target).map(|_| ()).map_err(|e| e.error)
                        }
                    })
                    .await
                {
                    Ok(()) => crate::session::ui_store(&data, EXPORT_KEY, &path.parent()),
                    Err(e) => tracing::warn!("export to {}: {e}", path.display()),
                }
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
    session: String,
    file: bool,
    pub transaction_open: bool,
    export_options: export_options::Options,
    export_job: export_options::Job,
    editor: Entity<TextareaState>,
    pub outcomes: Vec<StatementOutcome>,
    plan: Vec<ide_db::PlanNode>,
    /// The run failed as a whole (the connection, not a statement).
    pub error: Option<String>,
    pub running: bool,
    /// The run Stop cancels.
    request: Option<RequestId>,
    grid: Entity<Grid>,
    result: Option<QueryResult>,
    /// The statement `result` came from: Export reads the cells it shows cut short again from it.
    result_statement: Option<SqlStatement>,
    focus: FocusHandle,
    /// Statements held back until the user confirms the unsafe one, and why it is unsafe.
    pending: Option<(Vec<SqlStatement>, String)>,
    /// The tables and columns of the source, once read.
    model: Option<ide_db::CompletionModel>,
}

impl Console {
    pub fn new(backend: Backend, source: DataSource, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::session(backend, source, false, window, cx)
    }

    fn session(backend: Backend, source: DataSource, file: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = if file { format!("sql-file-{:?}", cx.entity_id()) } else { console_key(&source.id) };
        let editor =
            cx.new(|cx| TextareaState::new(window, cx).placeholder("SQL: Ctrl+Enter runs the statement at the caret"));
        let grid = cx.new(|cx| Grid::new(backend.clone(), source.driver, false, cx));
        cx.subscribe(&grid, |this, _, event: &GridEvent, cx| {
            if let GridEvent::CopyWhole(what) = event {
                this.copy_whole(*what, cx)
            }
        })
        .detach();
        cx.subscribe(&editor, |this, _, event: &InputEvent, cx| match event {
            InputEvent::PressEnter { secondary: true, .. } => this.execute(cx),
            InputEvent::Change => this.update_hints(cx),
            _ => {}
        })
        .detach();
        // A transaction, temporary table or setting keeps a connection of its own for the console: let go of it.
        cx.on_release(|this, cx| {
            this.stop();
            let id = this.source.id.clone();
            let console = this.session.clone();
            this.backend
                .call_trusted(cx, move |host, w| async move {
                    ops::db::db_release_console(&host, &w, console, Some(id)).await
                })
                .detach();
        })
        .detach();
        let mut this = Self {
            backend,
            source,
            session,
            file,
            transaction_open: false,
            export_options: Default::default(),
            export_job: Default::default(),
            editor,
            outcomes: Vec::new(),
            plan: Vec::new(),
            error: None,
            running: false,
            request: None,
            grid,
            result: None,
            result_statement: None,
            focus: cx.focus_handle(),
            pending: None,
            model: None,
        };
        this.load_model(cx);
        this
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
        self.update_hints(cx);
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
        self.execute_range(text, range, cx);
    }

    fn execute_range(&mut self, text: String, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if self.running || self.pending.is_some() {
            return;
        }
        let (from, to) = (utf16(&text, range.start), utf16(&text, range.end));
        self.plan.clear();
        let id = self.source.id.clone();
        self.running = true;
        if self.file {
            self.outcomes.clear();
            self.result = None;
            self.result_statement = None;
            self.grid.update(cx, |g, cx| g.set(None, cx));
        }
        (self.error, self.pending) = (None, None);
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::db::db_statements(&host, &w, id, text, from, to, None).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.running = false;
                match result {
                    Ok(statements) if statements.is_empty() => {}
                    Ok(statements) => {
                        match statements.iter().find_map(|s| unsafe_statement(&s.text, this.source.driver)) {
                            Some(why) => this.pending = Some((statements, why)),
                            None => this.run(statements, cx),
                        }
                    }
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
        let console = self.session.clone();
        let request = RequestId::next();
        (self.running, self.request) = (true, Some(request));
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let result = ops::db::db_execute(
                &host,
                &w,
                request,
                id.clone(),
                statements,
                0,
                PAGE,
                None,
                Some(CELL_LIMIT),
                Some(console.clone()),
                None,
            )
            .await;
            let open = host.project(&w)?.db.console_transaction_open(&id, ide_db::ConsoleId::new(&w, &console)).await;
            Ok((result, open))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                (this.running, this.request) = (false, None);
                let result = result.and_then(|(outcomes, open)| {
                    this.transaction_open = open;
                    outcomes
                });
                match result {
                    Ok(outcomes) => {
                        let last = outcomes.iter().rev().find_map(|o| {
                            o.result.as_ref().filter(|r| !r.columns.is_empty()).map(|r| (r, &o.statement))
                        });
                        if let Some((r, statement)) = last {
                            (this.result, this.result_statement) = (Some(r.clone()), Some(statement.clone()));
                            this.grid.update(cx, |g, cx| g.set(Some(r), cx));
                        }
                        this.model_after(&outcomes, cx);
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

    pub(crate) fn finish_explicit(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.transaction_open && !self.running && self.pending.is_none() {
            self.run(ide_db::split::split(query, self.source.driver), cx)
        }
    }

    pub(crate) fn guard(&self) -> Option<String> {
        if self.running {
            Some(format!("{} is running a query. Stop it or wait for the result.", self.source.name))
        } else if self.transaction_open {
            Some(format!(
                "{} has an open transaction. Finish it before closing this session. The tab stays open to review the result.",
                self.source.name
            ))
        } else {
            None
        }
    }

    pub fn is_stoppable(&self) -> bool {
        self.request.is_some()
    }

    /// Stop: cancels the running statements in the database.
    pub fn stop(&self) {
        if let Some(request) = self.request {
            self.backend.host.cancel_request(request);
        }
    }

    /// Export to CSV: the rows shown, with every cell whole (cells shown cut short are read again first). When the
    /// result has more rows than were fetched, the suggested file name says which rows the file holds.
    pub fn exporting(&self) -> bool {
        self.export_job.active()
    }

    pub fn export_csv(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(result), Some(statement)) = (self.result.clone(), self.result_statement.clone()) else { return };
        let name = if result.has_more {
            format!("result (rows 1-{}).csv", result.rows.len())
        } else {
            "result.csv".to_owned()
        };
        let options = self.export_options;
        let task = self.complete_rows(result, statement, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(r) => {
                    let columns: Vec<String> = r.columns.iter().map(|c| c.name.clone()).collect();
                    export(options.bytes(&columns, &r.rows), name, &this.backend, window, cx)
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
        let console = self.session.clone();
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
            .when(!self.file, |bar| {
                bar.child(
                    Button::new("db-console-run")
                        .debug_selector(|| "db-console-run".into())
                        .small()
                        .primary()
                        .label(if self.running { "Running\u{2026}" } else { "Execute" })
                        .disabled(self.running)
                        .on_click(cx.listener(|this, _, _, cx| this.execute(cx))),
                )
            })
            .when(!self.file && explain::supported(&self.source), |bar| {
                bar.child(
                    Button::new("db-explain")
                        .debug_selector(|| "db-explain".into())
                        .small()
                        .label("Explain")
                        .tooltip("Show the query plan without running the statement")
                        .disabled(self.running || self.pending.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.explain(cx))),
                )
            })
            .child(
                grid::tool_button("db-console-stop", "stop", "Stop", cx)
                    .when(self.request.is_none(), |d| d.opacity(0.4).cursor_default())
                    .on_click(cx.listener(|this, _, _, _| this.stop())),
            )
            .child(div().text_color(p.fg_muted).child(self.source.name.clone()))
            .when(self.transaction_open, |bar| {
                bar.child(
                    div().debug_selector(|| "sql-transaction".into()).text_color(p.warning).child("Transaction open"),
                )
                .children([("Commit", "COMMIT"), ("Roll back", "ROLLBACK")].into_iter().map(
                    |(label, query)| {
                        Button::new(label)
                            .small()
                            .label(label)
                            .disabled(self.running || self.pending.is_some())
                            .on_click(cx.listener(move |this, _, _, cx| this.finish_explicit(query, cx)))
                    },
                ))
            })
            .child(div().flex_1())
            .child(Grid::coloring_button(&self.grid, "db-console-coloring", cx))
            .child(Grid::details_button(&self.grid, "db-console-details", cx))
            .child(
                Button::new("db-console-export")
                    .debug_selector(|| "db-console-export".into())
                    .small()
                    .ghost()
                    .label("Export to CSV\u{2026}")
                    .disabled(self.result.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.export_options.open = !this.export_options.open;
                        cx.notify()
                    })),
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
            .on_action(cx.listener(|this, _: &ExplainQuery, _, cx| this.explain(cx)))
            .on_action(cx.listener(|this, _: &StopQuery, _, _| this.stop()))
            .on_action(cx.listener(|this, _: &ExpandColumnList, window, cx| this.expand_columns(window, cx)))
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .child(toolbar)
            .children(export_options::status(&self.export_job, cx, |this| &mut this.export_job))
            .when(self.export_options.open && self.result.is_some(), |d| {
                d.child(export_options::bar(
                    self.export_options,
                    self.result_statement
                        .as_ref()
                        .filter(|_| !self.transaction_open && !self.running)
                        .map(|q| (&self.backend, &self.source, q.text.clone())),
                    |this| &mut this.export_job,
                    self.result.as_ref(),
                    cx,
                    |this| &mut this.export_options,
                    |this, window, cx| this.export_csv(window, cx),
                ))
            })
            .when(!self.file, |d| {
                d.child(
                    div()
                        .debug_selector(|| "db-console-editor".into())
                        .h(px(160.))
                        .flex_none()
                        .p_2()
                        .drag_over::<ColumnDrag>(|d, _, _, _| d.opacity(0.8))
                        .on_drop(cx.listener(|this, columns: &ColumnDrag, window, cx| {
                            this.drop_columns(columns, window.mouse_position(), window, cx)
                        }))
                        .child(Textarea::new(&self.editor).h_full()),
                )
            })
            .child(div().border_t_1().border_color(p.border).child(messages))
            .when(!self.plan.is_empty(), |d| d.child(self.plan_view(cx)))
            .child(div().flex_1().min_h_0().border_t_1().border_color(p.border).child(self.grid.clone()))
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The table editor

pub struct TableView {
    backend: Backend,
    nav: relations::Navigation,
    export_options: export_options::Options,
    export_job: export_options::Job,
    refresh: u64,
    pub source: DataSource,
    pub schema: String,
    pub table: String,
    pub page: Option<TablePage>,
    pub error: Option<String>,
    pub loading: bool,
    grid: Entity<Grid>,
    /// The rows Delete Rows asks about.
    deleting: Option<RangeInclusive<usize>>,
    confirm: FocusHandle,
    filter: filter::Filter,
    /// The column to show once the rows are there.
    column: Option<String>,
    /// The added rows, while the grid shows related rows of another table.
    parked: Vec<Vec<rows::NewCell>>,
    batch: batch::Batch,
}

impl TableView {
    pub fn new(
        backend: Backend,
        source: DataSource,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let grid = cx.new(|cx| Grid::new(backend.clone(), source.driver, !source.read_only, cx));
        grid.update(cx, |g, _| g.target = Some(rows::Target { schema: schema.clone(), table: table.clone() }));
        cx.subscribe_in(&grid, window, |this, _, event: &GridEvent, window, cx| match event {
            GridEvent::Commit(row, col, value) => this.update_cell(*row, *col, value.clone(), cx),
            GridEvent::AddRow => this.add_row(window, cx),
            GridEvent::DuplicateRows => this.duplicate_rows(window, cx),
            GridEvent::DeleteRows => this.ask_delete(window, cx),
            GridEvent::CopyWhole(_) => {}
            GridEvent::Refused(why) => {
                this.error = Some(locale::text(why).into());
                cx.notify();
            }
        })
        .detach();
        cx.observe(&grid, |_, _, cx| cx.notify()).detach();
        let root = backend.host.project(&backend.window).map(|p| p.root.display().to_string()).unwrap_or_default();
        let name = format!("{root} {}", table_key(&source.id, &schema, &table));
        let filter = filter::Filter::new(&backend, name, window, cx);
        let mut this = Self {
            filter,
            column: None,
            parked: Vec::new(),
            batch: Default::default(),
            nav: Default::default(),
            export_options: Default::default(),
            export_job: Default::default(),
            refresh: 0,
            backend,
            source,
            schema,
            table,
            page: None,
            error: None,
            loading: false,
            grid,
            deleting: None,
            confirm: cx.focus_handle(),
        };
        this.reload(cx);
        this
    }

    pub fn grid(&self) -> &Entity<Grid> {
        &self.grid
    }

    /// Selects `column` and scrolls to it, now or when the rows arrive.
    pub fn show_column(&mut self, column: String, cx: &mut Context<Self>) {
        if self.page.is_some() && !self.loading {
            self.grid.update(cx, |g, cx| g.reveal_column(&column, cx));
        } else {
            self.column = Some(column);
        }
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if self.keep_drafts(cx) {
            return;
        }
        let id = self.source.id.clone();
        let relations::Destination { name: (schema, table), key } = self.target();
        self.loading = true;
        self.deleting = None;
        self.refresh += 1;
        let refresh = self.refresh;
        self.metadata(false, cx);
        self.error = None;
        let (filter, sort) = if self.nav.current.is_none() { self.filter.applied.clone() } else { Default::default() };
        let filter = Some(filter).filter(|f| !f.is_empty());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !key.is_empty() {
                let db = host.project(&w)?.db.clone();
                return db.related_page(&id, &schema, &table, &key, PAGE).await;
            }
            ops::db::db_table_page(&host, &w, RequestId::next(), id, schema, table, filter, sort, 0, PAGE).await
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
                        this.show(&page.result, cx);
                        this.page = Some(page);
                        this.error = None;
                        this.remember_filter(cx);
                        if let Some(column) = this.column.take() {
                            this.grid.update(cx, |g, cx| g.reveal_column(&column, cx));
                        }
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

    /// The rows Delete Rows would delete: the selected ones of the table's own page.
    fn deletable(&self, cx: &App) -> Option<RangeInclusive<usize>> {
        self.grid.read(cx).selected_rows().filter(|_| self.writable())
    }

    /// Delete Rows: asks first, as the rows leave the database at once.
    pub fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deleting = self.deletable(cx);
        let first = self.grid.read(cx).first_added();
        // Rows not in the database yet go without a question.
        if let Some(rows) = self.deleting.clone().filter(|rows| *rows.end() >= first) {
            self.deleting = (*rows.start() < first).then(|| *rows.start()..=first - 1);
            self.grid.update(cx, |g, cx| g.drop_added(rows, cx));
        }
        if self.deleting.is_some() {
            window.focus(&self.confirm, cx);
        }
        cx.notify();
    }

    pub fn cancel_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deleting = None;
        self.grid.update(cx, |g, cx| g.focus(window, cx));
        cx.notify();
    }

    pub fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(rows) = self.deleting.take() else { return };
        self.grid.update(cx, |g, cx| g.focus(window, cx));
        if self.batch.enabled {
            self.batch.removed.extend(rows);
            cx.notify();
            return;
        }
        let edits = rows.map(|r| DbRowEdit::Delete { key: self.key(r) }).collect();
        self.write(edits, false, cx);
    }

    /// The question above the grid before rows are deleted: Enter deletes, Escape keeps them.
    fn delete_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let count = self.deleting.clone()?.count();
        let text = if count == 1 {
            locale::message("Delete 1 row from {name}?", "name", &self.table)
        } else {
            locale::messages(
                "Delete {count} rows from {name}?",
                &[("count", &count.to_string()), ("name", &self.table)],
            )
        };
        Some(
            div()
                .debug_selector(|| "db-delete-question".into())
                .track_focus(&self.confirm)
                .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                    match e.keystroke.key.as_str() {
                        "enter" => this.confirm_delete(window, cx),
                        "escape" => this.cancel_delete(window, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(p.border)
                .child(div().flex_1().min_w_0().text_color(p.warning).child(text))
                .child(
                    Button::new("db-delete-confirm")
                        .debug_selector(|| "db-delete-confirm".into())
                        .small()
                        .danger()
                        .label(locale::text("Delete"))
                        .on_click(cx.listener(|this, _, window, cx| this.confirm_delete(window, cx))),
                )
                .child(
                    Button::new("db-delete-cancel")
                        .debug_selector(|| "db-delete-cancel".into())
                        .small()
                        .label(locale::text("Cancel"))
                        .on_click(cx.listener(|this, _, window, cx| this.cancel_delete(window, cx))),
                )
                .into_any_element(),
        )
    }

    fn update_cell(&mut self, row: usize, col: usize, value: Option<String>, cx: &mut Context<Self>) {
        if self.nav.current.is_some() || self.source.read_only || self.loading {
            return;
        }
        let Some(page) = &self.page else { return };
        if self.batch.enabled {
            if self.grid.read(cx).rows[row] == page.result.rows[row] {
                self.batch.changed.remove(&row);
            } else {
                self.batch.changed.insert(row);
            }
            cx.notify();
            return;
        }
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

    /// The table's path in the Database tree, for the status bar.
    pub fn crumbs(&self) -> Vec<crate::deco_ui::Crumb> {
        let node = Node::Table(self.source.id.clone(), self.schema.clone(), self.table.clone());
        let crumb = |label: &str, icon, node| crate::deco_ui::Crumb { label: label.into(), icon, at: None, node };
        let mut path = vec![crumb(
            &self.source.name,
            tree::source_icon(self.source.driver),
            node.parent().and_then(|n| n.parent()),
        )];
        if !self.schema.is_empty() {
            path.push(crumb(&self.schema, "db-schema", node.parent()));
        }
        path.push(crumb(&self.table, "db-table", Some(node)));
        path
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
            .child(
                grid::tool_button("db-add-row", "plus", "Add Row", cx)
                    .when(!self.writable(), |d| d.opacity(0.4).cursor_default())
                    .on_click(cx.listener(|this, _, window, cx| this.add_row(window, cx))),
            )
            .child(
                grid::tool_button("db-delete-rows", "minus", "Delete Rows", cx)
                    .when(self.deletable(cx).is_none(), |d| d.opacity(0.4).cursor_default())
                    .on_click(cx.listener(|this, _, window, cx| this.ask_delete(window, cx))),
            )
            .when_some(count, |d, c| d.child(div().text_color(p.fg_muted).child(c)))
            .when(self.writable() || self.batch.enabled, |d| d.child(self.batch_toggle(cx)))
            .child(div().text_color(p.fg_muted).child(if self.nav.current.is_some() || self.source.read_only {
                "Read only"
            } else if self.batch.enabled {
                "Enter stages"
            } else {
                "Double-click a cell to edit it; Enter saves"
            }))
            .children(self.pending_buttons(cx))
            .child(div().flex_1())
            .child(Grid::coloring_button(&self.grid, "db-table-coloring", cx))
            .child(Grid::details_button(&self.grid, "db-table-details", cx))
            .child(
                Button::new("db-table-export")
                    .debug_selector(|| "db-table-export".into())
                    .small()
                    .ghost()
                    .label("Export to CSV\u{2026}")
                    .disabled(self.page.is_none())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.export_options.open = !this.export_options.open;
                        cx.notify()
                    })),
            );
        let own = self.nav.current.is_none() && !self.nav.diagram;
        div()
            .size_full()
            .key_context("DbTable")
            .on_action(
                cx.listener(|this, _: &EditFilterCriteria, window, cx| this.edit_field(Field::Where, window, cx)),
            )
            .on_action(cx.listener(|this, _: &EditOrdering, window, cx| this.edit_field(Field::OrderBy, window, cx)))
            .on_action(cx.listener(|this, _: &GoToRelatedRows, _, cx| this.related_rows(cx)))
            .on_action(cx.listener(|this, _: &AddRow, window, cx| this.add_row(window, cx)))
            .on_action(cx.listener(|this, _: &DuplicateRows, window, cx| this.duplicate_rows(window, cx)))
            .on_action(cx.listener(|this, _: &SubmitChanges, _, cx| this.submit(cx)))
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .child(toolbar)
            .children(export_options::status(&self.export_job, cx, |this| &mut this.export_job))
            .when(self.export_options.open && self.page.is_some(), |d| {
                d.child(export_options::bar(
                    self.export_options,
                    (own && !self.loading).then(|| {
                        let (filter, sort) = &self.filter.applied;
                        (
                            &self.backend,
                            &self.source,
                            ide_db::sql::table_query(self.source.driver, &self.schema, &self.table, Some(filter), sort),
                        )
                    }),
                    |this| &mut this.export_job,
                    self.page.as_ref().map(|p| &p.result),
                    cx,
                    |this| &mut this.export_options,
                    |this, window, cx| {
                        if let Some(r) = this.page.as_ref().map(|p| &p.result) {
                            let columns = r.columns.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
                            export(
                                this.export_options.bytes(&columns, &r.rows),
                                format!("{}.csv", this.table),
                                &this.backend,
                                window,
                                cx,
                            );
                        }
                    },
                ))
            })
            .child(self.links(cx))
            .when(own, |d| d.child(self.filter_bar(cx)))
            .children(self.delete_question(cx))
            .children(self.batch_review(cx))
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
            .children(self.history_menu(cx))
            .children(self.related_menu(cx))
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
    /// The data source the node belongs to.
    pub fn source(&self) -> &str {
        match self {
            Node::Source(id) | Node::Schema(id, _) | Node::Table(id, ..) | Node::Column(id, ..) => id,
        }
    }

    pub fn parent(&self) -> Option<Node> {
        match self {
            Node::Source(_) => None,
            Node::Schema(id, _) => Some(Node::Source(id.clone())),
            Node::Table(id, schema, _) => Some(Node::Schema(id.clone(), schema.clone())),
            Node::Column(id, schema, table, _) => Some(Node::Table(id.clone(), schema.clone(), table.clone())),
        }
    }
}

pub enum DatabaseEvent {
    OpenConsole(DataSource),
    Diagram(DataSource, String, String),
    /// Schema and table, and the column to show.
    OpenTable(DataSource, String, String, Option<String>),
}

impl EventEmitter<DatabaseEvent> for DatabasePanel {}

pub struct DatabasePanel {
    overlay: Entity<Overlay>,
    form: Option<network::Form>,
    form_id: u64,
    pub(crate) offered: Vec<DataSource>,
    backend: Backend,
    pub sources: Vec<DataSource>,
    expanded: HashSet<Node>,
    schemas: HashMap<String, Vec<String>>,
    tables: HashMap<(String, String), Vec<TableInfo>>,
    /// The tables unfolded so far, with their columns.
    columns: HashMap<Node, ide_db::TableDetails>,
    pub connected: HashSet<String>,
    /// The current node.
    pub selected: Option<Node>,
    tree: tree::Tree,
    script: Option<script::Run>,
    pub error: Option<String>,
    loaded: bool,
    /// Bumped by [`Self::reset`]: an answer to a request of the previous project is dropped.
    generation: u64,
    /// Bumped by each reading of the sources and each change to them: an older reading is dropped.
    listing: u64,
    focus: FocusHandle,
}

impl DatabasePanel {
    pub fn new(backend: Backend, overlay: Entity<Overlay>, cx: &mut Context<Self>) -> Self {
        Self {
            tree: tree::Tree::load(&backend),
            script: None,
            backend,
            overlay,
            form: None,
            form_id: 0,
            offered: Vec::new(),
            sources: Vec::new(),
            expanded: HashSet::new(),
            schemas: HashMap::new(),
            tables: HashMap::new(),
            columns: HashMap::new(),
            connected: HashSet::new(),
            selected: None,
            error: None,
            loaded: false,
            generation: 0,
            listing: 0,
            focus: cx.focus_handle(),
        }
    }

    pub fn source(&self, id: &str) -> Option<&DataSource> {
        self.sources.iter().find(|s| s.id == id)
    }

    /// A new project: nothing of the previous one stays, the sources are read again.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.stop_script(cx);
        let (focus, generation) = (self.focus.clone(), self.generation + 1);
        *self = Self { focus, generation, ..Self::new(self.backend.clone(), self.overlay.clone(), cx) };
        cx.notify();
    }

    /// Reads the data sources of the project (once, then on Refresh).
    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.loaded = true;
        let task = self.backend.call(cx, |host, w| async move { ops::db::db_sources(&host, &w) });
        self.listing += 1;
        let (generation, listing) = (self.generation, self.listing);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation || this.listing != listing {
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
                    this.listing += 1;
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
        self.listing += 1;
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
        self.columns.retain(|n, _| n.source() != id);
        self.tree.forget_sizes(&id);
        self.expanded.retain(|n| n.source() != id);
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
                Node::Table(..) if !self.columns.contains_key(&node) => self.load_columns(node.clone(), cx),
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
                    // Disconnected meanwhile: the tree of the source is folded.
                    Ok(_) if !this.connected.contains(&id) => {}
                    Ok(tables) => {
                        this.load_sizes(id.clone(), schema.clone(), cx);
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
            Node::Table(id, schema, table) | Node::Column(id, schema, table, _) => {
                let column = if let Node::Column(.., column) = node { Some(column.clone()) } else { None };
                if let Some(source) = self.source(id).cloned() {
                    cx.emit(DatabaseEvent::OpenTable(source, schema.clone(), table.clone(), column));
                }
            }
            Node::Schema(..) => self.toggle(node.clone(), cx),
        }
    }

    pub(crate) fn show_diagram(&self, cx: &mut Context<Self>) {
        if let Some(Node::Table(id, schema, table) | Node::Column(id, schema, table, _)) = &self.selected
            && let Some(source) = self.source(id)
        {
            cx.emit(DatabaseEvent::Diagram(source.clone(), schema.clone(), table.clone()))
        }
    }

    pub fn open_console_for_selected(&mut self, cx: &mut Context<Self>) {
        let source =
            self.selected_source().and_then(|id| self.source(&id).cloned()).or_else(|| self.sources.first().cloned());
        if let Some(source) = source {
            cx.emit(DatabaseEvent::OpenConsole(source));
        }
    }
}

impl Focusable for DatabasePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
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
