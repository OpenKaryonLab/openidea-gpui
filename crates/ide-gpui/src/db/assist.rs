//! Help while writing SQL in a console: the columns behind a `*`, the names of an INSERT's columns beside its values,
//! and column names dropped from the tree.

use super::*;
use gpui_kit::component::input::{InlayHint, InputHitArea};
use ide_db::{CompletionModel, assist};

/// Whether `sql` can change which tables and columns there are.
fn changes_schema(sql: &str) -> bool {
    let first = sql.split_whitespace().next().unwrap_or_default().to_ascii_lowercase();
    !matches!(first.as_str(), "select" | "with" | "insert" | "update" | "delete" | "values" | "explain" | "show")
}

impl Console {
    /// Reads the tables and columns of the source; without `connect` only over a connection that is open.
    fn read_model(&self, connect: bool, cx: &App) -> Task<ide_core::IdeResult<Option<CompletionModel>>> {
        let id = self.source.id.clone();
        self.backend.call_trusted(cx, move |host, w| async move {
            if !connect && !ops::db::db_connected(&host, &w)?.contains(&id) {
                return Ok(None);
            }
            ops::db::db_completion(&host, &w, id).await.map(Some)
        })
    }

    pub(super) fn load_model(&mut self, cx: &mut Context<Self>) {
        let task = self.read_model(false, cx);
        cx.spawn(async move |this, cx| match task.await {
            Ok(Some(model)) => {
                this.update(cx, |this, cx| {
                    this.model = Some(model);
                    this.update_hints(cx);
                })
                .ok();
            }
            Ok(None) => {}
            Err(e) => tracing::debug!("reading the columns for a console: {}", e.message),
        })
        .detach();
    }

    /// Reads the columns after a run: the first one, and any that can have changed them.
    pub(super) fn model_after(&mut self, outcomes: &[StatementOutcome], cx: &mut Context<Self>) {
        if self.model.is_none() || outcomes.iter().any(|o| changes_schema(&o.statement.text)) {
            self.load_model(cx);
        }
    }

    /// The names of the INSERT columns, in front of their values.
    pub(super) fn update_hints(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).value();
        let columns = assist::insert_columns(&text, self.source.driver, self.model.as_ref());
        let hints = columns
            .into_iter()
            .map(|(offset, name)| InlayHint { offset, label: format!("{name}: ").into(), color: None })
            .collect();
        self.editor.update(cx, |e, cx| e.set_inlay_hints(hints, cx));
    }

    /// Expand Column List: replaces the `*` at the caret with the columns it stands for.
    pub fn expand_columns(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.editor.read(cx);
        let (text, caret) = (editor.value(), editor.cursor());
        let task = self.read_model(true, cx);
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                // Typed on while the columns were read: the star may be elsewhere.
                if this.editor.read(cx).value() != text {
                    return;
                }
                match result {
                    Ok(model) => {
                        this.model = model;
                        this.update_hints(cx);
                    }
                    Err(e) => {
                        this.error = Some(e.message);
                        return cx.notify();
                    }
                }
                let model = this.model.as_ref();
                match model.and_then(|m| assist::expand_star(&text, caret, this.source.driver, m)) {
                    Some(change) => {
                        this.error = None;
                        let end = change.from + change.text.len();
                        this.editor.update(cx, |e, cx| {
                            e.replace_text_in_ranges(&[(change.from..change.to, change.text)], window, cx);
                            e.set_selected_range(end..end, cx);
                        });
                    }
                    None => {
                        this.error =
                            Some(locale::text("There is no * at the caret whose columns are known").to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Columns dropped from the tree are written where the pointer is, or at the caret beside the text.
    pub fn drop_columns(
        &mut self,
        columns: &ColumnDrag,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = columns.text();
        self.editor.update(cx, |e, cx| {
            let offset = match e.hit_test(at).map(|hit| hit.area) {
                Some(InputHitArea::Text { offset, .. }) => offset,
                _ => e.cursor(),
            };
            let end = offset + text.len();
            e.replace_text_in_ranges(&[(offset..offset, text)], window, cx);
            e.set_selected_range(end..end, cx);
            e.focus(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn only_other_statements_can_change_the_schema() {
        assert!(changes_schema("  CREATE table x(id int)"));
        assert!(changes_schema("alter table x add y int"));
        assert!(!changes_schema("Select 1"));
        assert!(!changes_schema("INSERT into x values (1)"));
    }
}
