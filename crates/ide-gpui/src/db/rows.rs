//! Rows added in the table editor (Add Row, Duplicate Row, a pasted INSERT), which wait in the grid until Submit, and
//! what the grid copies.

use super::paste::{self, Pasted};
use super::*;
use crate::ctxpop::{self, Row as MenuRow};

/// A cell of an added row: `None` is left to the database (its default).
pub type NewCell = Option<Option<String>>;

/// The table a grid shows, for the names in what it copies.
#[derive(Clone, Debug, Default)]
pub struct Target {
    pub schema: String,
    pub table: String,
}

/// What Copy puts on the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyAs {
    /// The current cell, or the selected rows as TSV.
    Text,
    Inserts,
}

fn tsv(rows: &[Vec<Option<String>>]) -> String {
    let cell = |v: &Option<String>| v.as_deref().unwrap_or_default().replace(['\t', '\n', '\r'], " ");
    rows.iter().map(|r| r.iter().map(cell).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n")
}

impl Grid {
    /// The added rows, not in the database yet, from the first one on.
    pub fn first_added(&self) -> usize {
        self.rows.len() - self.added
    }

    pub fn added(&self) -> usize {
        self.added
    }

    pub(super) fn is_unset(&self, cell: (usize, usize)) -> bool {
        self.unset.contains(&cell)
    }

    /// The cells of the added rows.
    pub(super) fn added_rows(&self) -> Vec<Vec<NewCell>> {
        let cell = |r: usize, c: usize| (!self.is_unset((r, c))).then(|| self.rows[r][c].clone());
        (self.first_added()..self.rows.len()).map(|r| (0..self.columns.len()).map(|c| cell(r, c)).collect()).collect()
    }

    /// Adds `rows` after the last one; the first of them becomes the current row and is scrolled to.
    pub(super) fn add_rows(&mut self, rows: Vec<Vec<NewCell>>, cx: &mut Context<Self>) {
        let first = self.rows.len();
        self.append(rows);
        let col = (0..self.columns.len()).find(|c| !self.is_unset((first, *c))).unwrap_or(0);
        self.select(first, col, false, cx);
        self.reveal(Some(first), col);
    }

    pub(super) fn append(&mut self, rows: Vec<Vec<NewCell>>) {
        for row in rows {
            let at = self.rows.len();
            self.unset.extend(row.iter().enumerate().filter(|(_, v)| v.is_none()).map(|(c, _)| (at, c)));
            self.rows.push(row.into_iter().map(Option::flatten).collect());
            self.added += 1;
        }
        self.heat = None;
    }

    /// Takes the added rows among `rows` away.
    pub(super) fn drop_added(&mut self, rows: RangeInclusive<usize>, cx: &mut Context<Self>) {
        let first = self.first_added();
        let mut kept = self.added_rows();
        let mut at = first;
        kept.retain(|_| {
            at += 1;
            !rows.contains(&(at - 1))
        });
        self.rows.truncate(first);
        (self.added, self.editing, self.anchor) = (0, None, None);
        self.unset.clear();
        self.append(kept);
        self.selected = self.selected.and_then(|(r, c)| Some((r.min(self.rows.len().checked_sub(1)?), c)));
        cx.notify();
    }

    fn cut_in(&self, rows: &RangeInclusive<usize>, col: Option<usize>) -> bool {
        self.truncated.iter().any(|(r, c)| rows.contains(r) && col.is_none_or(|col| col == *c))
    }

    /// Copies the selection; cells shown cut short are read whole by the owner first.
    pub fn copy(&mut self, what: CopyAs, cx: &mut Context<Self>) {
        let Some(rows) = self.selected_rows() else { return };
        let col = self.selected.map(|(_, c)| c).filter(|_| what == CopyAs::Text && rows.clone().count() == 1);
        if self.cut_in(&rows, col) {
            return cx.emit(GridEvent::CopyWhole(what));
        }
        let shown = self.rows[rows].to_vec();
        self.copy_rows(what, &shown, cx);
    }

    /// Puts `rows`, the values of the selected ones, on the clipboard.
    pub(super) fn copy_rows(&self, what: CopyAs, rows: &[Vec<Option<String>>], cx: &mut Context<Self>) {
        let text = match (what, rows, self.selected) {
            (CopyAs::Text, [row], Some((_, c))) => row.get(c).cloned().flatten().unwrap_or_default(),
            (CopyAs::Text, ..) => tsv(rows),
            (CopyAs::Inserts, ..) => {
                let Some(target) = &self.target else { return };
                let binary: Vec<String> = self
                    .columns
                    .iter()
                    .zip(&self.types)
                    .filter(|(_, t)| ide_db::sql::binary_column(self.driver, t))
                    .map(|(c, _)| c.clone())
                    .collect();
                paste::inserts(self.driver, &target.schema, &target.table, &self.columns, &binary, rows)
            }
        };
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Copy Reference: the qualified name of the current column.
    pub fn copy_reference(&mut self, cx: &mut Context<Self>) {
        let (Some(target), Some((_, col))) = (&self.target, self.selected) else { return };
        let Some(column) = self.columns.get(col) else { return };
        let text = paste::column_reference(self.driver, &target.schema, &target.table, column);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    /// Pastes into the current added row: a copied INSERT fills the columns it names, any other text the current cell.
    pub fn paste(&mut self, cx: &mut Context<Self>) {
        if !self.editable {
            return;
        }
        let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) else { return };
        let (Some((row, col)), Some(target)) = (self.selected, &self.target) else { return };
        if self.anchor.is_some() || row < self.first_added() {
            return;
        }
        let read = paste::read_insert(&text, self.driver, &target.schema, &target.table, &self.columns);
        let values = match read {
            Pasted::Row(values) => values,
            Pasted::Text => [(self.columns[col].clone(), Some(text))].into(),
            Pasted::Invalid => {
                return cx.emit(GridEvent::Refused("The copied INSERT doesn\u{2019}t fit this table"));
            }
        };
        for (c, column) in self.columns.iter().enumerate() {
            if let Some(value) = values.get(column) {
                self.rows[row][c] = value.clone();
                self.unset.remove(&(row, c));
            }
        }
        self.heat = None;
        cx.notify();
    }

    pub(super) fn open_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some(at);
        cx.notify();
    }

    pub(super) fn cell_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let at = self.menu?;
        let table = self.target.is_some();
        let added = self.selected.is_some_and(|(r, _)| r >= self.first_added());
        let mut rows = vec![MenuRow::item(0, "Copy")];
        if table {
            rows.push(MenuRow::item(1, "Copy as SQL INSERT").when(self.driver != DbDriver::Clickhouse));
            rows.push(MenuRow::item(2, "Copy Reference"));
        }
        if self.editable {
            rows.extend([
                MenuRow::item(3, "Paste").when(added),
                MenuRow::Sep,
                MenuRow::item(4, "Add Row"),
                MenuRow::item(5, "Duplicate Row"),
                MenuRow::item(6, "Delete Rows"),
            ]);
        }
        let (pick, close) = (cx.entity(), cx.entity());
        let menu = ctxpop::menu(
            "db-cell-menu",
            at,
            &rows,
            move |i| {
                let grid = pick.clone();
                Box::new(move |_, window, cx| {
                    grid.update(cx, |this, cx| {
                        this.menu = None;
                        this.focus(window, cx);
                        match i {
                            0 => this.copy(CopyAs::Text, cx),
                            1 => this.copy(CopyAs::Inserts, cx),
                            2 => this.copy_reference(cx),
                            3 => this.paste(cx),
                            4 => cx.emit(GridEvent::AddRow),
                            5 => cx.emit(GridEvent::DuplicateRows),
                            _ => cx.emit(GridEvent::DeleteRows),
                        }
                        cx.notify();
                    })
                })
            },
            move |_, cx| {
                close.update(cx, |this, cx| {
                    this.menu = None;
                    cx.notify()
                })
            },
            cx,
        );
        Some(menu.into_any_element())
    }
}

impl Console {
    /// Copies the selection of the result with every cell whole.
    pub(super) fn copy_whole(&mut self, what: CopyAs, cx: &mut Context<Self>) {
        let (Some(result), Some(statement)) = (&self.result, self.result_statement.clone()) else { return };
        let Some(rows) = self.grid.read(cx).selected_rows() else { return };
        let mut result = result.clone();
        result.truncated.retain(|t| rows.contains(&(t.row as usize)));
        let task = self.complete_rows(result, statement, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(r) => this.grid.update(cx, |g, cx| g.copy_rows(what, &r.rows[rows], cx)),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl TableView {
    /// Whether rows can be added, changed and deleted: the table's own page, not a related one.
    pub(super) fn writable(&self) -> bool {
        self.page.is_some()
            && self.nav.current.is_none()
            && !self.nav.diagram
            && !self.source.read_only
            && !self.loading
            && self.source.driver != DbDriver::Clickhouse
    }

    /// Shows the rows of a page; the added rows stay below those of the table's own page.
    pub(super) fn show(&mut self, result: &QueryResult, cx: &mut Context<Self>) {
        let own = self.nav.current.is_none();
        let parked = &mut self.parked;
        self.grid.update(cx, |g, cx| {
            if g.added() > 0 {
                *parked = g.added_rows();
            }
            g.set(Some(result), cx);
            if own {
                let added = std::mem::take(parked);
                g.append(added.into_iter().filter(|row| row.len() == g.columns.len()).collect());
            }
        });
    }

    /// Add Row: an empty row after the last one, written by Submit.
    pub fn add_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.writable() {
            self.grid.update(cx, |g, cx| {
                g.add_rows(vec![vec![None; g.columns.len()]], cx);
                g.focus(window, cx);
            });
        }
    }

    /// Duplicate Row: copies of the selected rows after the last one. Their primary key is left to the database, so a
    /// copy never collides with its original.
    pub fn duplicate_rows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (true, Some(page), Some(rows)) = (self.writable(), &self.page, self.grid.read(cx).selected_rows()) else {
            return;
        };
        let key: HashSet<&str> =
            page.details.columns.iter().filter(|c| c.primary_key).map(|c| c.name.as_str()).collect();
        let grid = self.grid.read(cx);
        let copies = rows
            .map(|r| {
                let cell = |(c, name): (usize, &String)| {
                    (!key.contains(name.as_str()) && !grid.is_unset((r, c))).then(|| grid.rows[r][c].clone())
                };
                grid.columns.iter().enumerate().map(cell).collect()
            })
            .collect();
        self.grid.update(cx, |g, cx| {
            g.add_rows(copies, cx);
            g.focus(window, cx);
        });
    }

    /// Submit: writes the added rows, all or none.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        let grid = self.grid.read(cx);
        if !self.writable() || !self.has_edits(cx) || grid.is_editing() || self.deleting.is_some() {
            return;
        }
        let edits = match self.pending_edits(cx) {
            Ok(edits) => edits,
            Err(message) => {
                self.error = Some(message.into());
                cx.notify();
                return;
            }
        };
        self.write(edits, true, cx);
    }

    pub(super) fn inserts(grid: &Grid) -> Vec<DbRowEdit> {
        grid.added_rows()
            .into_iter()
            .map(|row| DbRowEdit::Insert {
                values: grid
                    .columns
                    .iter()
                    .zip(row)
                    .filter_map(|(column, value)| Some(CellValue { column: column.clone(), value: value? }))
                    .collect(),
            })
            .collect()
    }

    /// Revert: takes the added rows away.
    pub fn revert(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        if self.batch.enabled {
            self.batch.clear();
            self.error = None;
            self.deleting = None;
            if let Some(page) = &self.page {
                self.grid.update(cx, |g, cx| g.set(Some(&page.result), cx));
            }
            cx.notify();
            return;
        }
        self.grid.update(cx, |g, cx| g.drop_added(0..=usize::MAX, cx));
    }

    /// Writes `edits` and reads the rows again; the added rows go once `submitted` ones are in the table.
    pub(super) fn write(&mut self, edits: Vec<DbRowEdit>, submitted: bool, cx: &mut Context<Self>) {
        let (id, schema, table) = (self.source.id.clone(), self.schema.clone(), self.table.clone());
        self.loading = true;
        self.batch.saving = true;
        self.grid.update(cx, |g, _| g.editable = false);
        self.error = None;
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::db::db_apply_edits(&host, &w, id, schema, table, edits).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                this.batch.saving = false;
                this.grid.update(cx, |g, _| g.editable = true);
                match result {
                    Ok(_) => {
                        if submitted {
                            this.revert(cx);
                        }
                        this.reload(cx)
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Submit and Revert, while rows wait to be written.
    pub(super) fn pending_buttons(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.has_edits(cx).then(|| {
            div()
                .flex()
                .gap_2()
                .child(
                    Button::new("db-submit")
                        .debug_selector(|| "db-submit".into())
                        .small()
                        .primary()
                        .label(locale::text("Submit"))
                        .disabled(!self.writable() || self.grid.read(cx).is_editing() || self.deleting.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
                )
                .child(
                    Button::new("db-revert")
                        .debug_selector(|| "db-revert".into())
                        .small()
                        .label(locale::text("Revert"))
                        .disabled(self.loading)
                        .on_click(cx.listener(|this, _, _, cx| this.revert(cx))),
                )
                .into_any_element()
        })
    }
}
