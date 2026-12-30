//! Optional optimistic table editing. The page is the immutable original, the grid is the draft.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Batch {
    pub enabled: bool,
    pub saving: bool,
    pub changed: BTreeSet<usize>,
    pub removed: BTreeSet<usize>,
}

impl Batch {
    pub fn clear(&mut self) {
        self.changed.clear();
        self.removed.clear();
    }
}

fn describe(values: &[CellValue]) -> String {
    values
        .iter()
        .map(|c| {
            let v = c.value.as_ref().map_or_else(|| "NULL".to_owned(), |v| format!("{v:?}"));
            format!("{} = {v}", c.column)
        })
        .collect::<Vec<_>>()
        .join(", ")
}

impl TableView {
    pub(super) fn has_edits(&self, cx: &App) -> bool {
        !self.batch.changed.is_empty() || !self.batch.removed.is_empty() || self.grid.read(cx).added() != 0
    }

    pub(super) fn keep_drafts(&mut self, cx: &mut Context<Self>) -> bool {
        if self.batch.saving || self.batch.enabled && (self.has_edits(cx) || self.grid.read(cx).is_editing()) {
            self.error = Some("Submit or revert the pending changes first".into());
            cx.notify();
            return true;
        }
        false
    }

    pub(super) fn pending_edits(&self, cx: &App) -> Result<Vec<DbRowEdit>, &'static str> {
        let grid = self.grid.read(cx);
        let mut edits = Vec::new();
        if self.batch.enabled {
            let page = self.page.as_ref().ok_or("Reload the table before editing")?;
            for &row in self.batch.changed.union(&self.batch.removed) {
                if grid.truncated.iter().any(|&(r, _)| r == row) {
                    return Err("Cannot compare a truncated row. Revert and edit a complete row.");
                }
                let original = page.result.rows.get(row).ok_or("The page has changed")?;
                // Compare every original value (including NULL), so a concurrent change outside
                // the edited column also causes the transaction's one-row assertion to fail.
                let key: Vec<_> = grid
                    .columns
                    .iter()
                    .zip(original)
                    .map(|(column, value)| CellValue { column: column.clone(), value: value.clone() })
                    .collect();
                if self.batch.removed.contains(&row) {
                    edits.push(DbRowEdit::Delete { key });
                } else {
                    let values = key
                        .iter()
                        .zip(&grid.rows[row])
                        .filter(|(cell, value)| &cell.value != *value)
                        .map(|(cell, value)| CellValue { column: cell.column.clone(), value: value.clone() })
                        .collect();
                    edits.push(DbRowEdit::Update { key, values });
                }
            }
        }
        edits.extend(Self::inserts(grid));
        Ok(edits)
    }

    pub(super) fn batch_toggle(&self, cx: &mut Context<Self>) -> AnyElement {
        Button::new("db-batch")
            .debug_selector(|| "db-batch".into())
            .small()
            .label(if self.batch.enabled { "Batch on" } else { "Batch" })
            .disabled(
                !self.writable() || self.has_edits(cx) || self.grid.read(cx).is_editing() || self.deleting.is_some(),
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.batch.enabled = !this.batch.enabled;
                cx.notify();
            }))
            .into_any_element()
    }

    pub(super) fn batch_review(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.batch.enabled || !self.has_edits(cx) {
            return None;
        }
        let panel = div()
            .id("db-review")
            .debug_selector(|| "db-review".into())
            .max_h(px(150.))
            .overflow_y_scroll()
            .px_3()
            .py_1();
        let edits = match self.pending_edits(cx) {
            Ok(edits) => edits,
            Err(e) => return Some(panel.child(e).into_any_element()),
        };
        let rows = edits.iter().map(|edit| {
            div().child(match edit {
                DbRowEdit::Insert { values } if values.is_empty() => "Insert default values".into(),
                DbRowEdit::Insert { values } => format!("Insert   {}", describe(values)),
                DbRowEdit::Delete { key } => format!("Delete   {}", describe(key)),
                DbRowEdit::Update { key, values } => format!("Update   {}  →  {}", describe(key), describe(values)),
            })
        });
        Some(panel.child(format!("Pending changes ({})", edits.len())).children(rows).into_any_element())
    }
}
