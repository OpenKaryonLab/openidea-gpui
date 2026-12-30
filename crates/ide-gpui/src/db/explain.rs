//! Explain the current selection on the same connection as the console.
use super::*;

pub(super) fn supported(source: &DataSource) -> bool {
    matches!(source.driver, DbDriver::Sqlite | DbDriver::Postgres | DbDriver::Mysql)
        || (source.driver == DbDriver::Jdbc && source.vendor == "duckdb")
}

fn single_read(text: &str) -> bool {
    let sql = text.trim().strip_suffix(';').unwrap_or(text.trim());
    let keyword = sql.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').next().unwrap_or_default();
    !sql.contains(';') && (keyword.eq_ignore_ascii_case("select") || keyword.eq_ignore_ascii_case("with"))
}

impl Console {
    pub(super) fn explain(&mut self, cx: &mut Context<Self>) {
        if self.file {
            return;
        }
        let editor = self.editor.read(cx);
        let text = editor.value().to_string();
        let range = editor.selections().into_iter().next().unwrap_or((0..0, false)).0;
        self.explain_range(text, range, cx);
    }

    pub(super) fn explain_range(&mut self, text: String, range: std::ops::Range<usize>, cx: &mut Context<Self>) {
        if self.running || self.pending.is_some() || !supported(&self.source) {
            return;
        }
        let (from, to) = (utf16(&text, range.start), utf16(&text, range.end));
        let id = self.source.id.clone();
        let console = self.session.clone();
        let request = RequestId::next();
        self.plan.clear();
        self.error = None;
        self.running = true;
        self.request = Some(request);
        cx.notify();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let statements = ops::db::db_statements(&host, &w, id.clone(), text, from, to, None).await?;
            let [statement] = statements.as_slice() else {
                return Err(ide_core::IdeError::invalid("Choose one SELECT or WITH statement"));
            };
            if !single_read(&statement.text) {
                return Err(ide_core::IdeError::invalid("Choose a single SELECT or WITH without embedded semicolons"));
            }
            let result = ops::db::db_explain(
                &host,
                &w,
                request,
                id.clone(),
                statement.text.clone(),
                None,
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
                match result.and_then(|(result, open)| {
                    this.transaction_open = open;
                    result
                }) {
                    Ok(nodes) if nodes.is_empty() => this.error = Some("The database returned an empty plan".into()),
                    Ok(nodes) => this.plan = nodes,
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn plan_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut depths = Vec::<usize>::new();
        let rows = self.plan.iter().take(500).map(|node| {
            let depth = node.parent.and_then(|p| depths.get(p as usize)).map_or(0, |d| (d + 1).min(16));
            depths.push(depth);
            let details =
                node.properties.iter().map(|p| format!("{} = {}", p.name, p.value)).collect::<Vec<_>>().join("   ");
            div().pl(px(depth as f32 * 12.)).child(format!("{}   {}   {}", node.operation, node.params, details))
        });
        div()
            .id("db-plan")
            .debug_selector(|| "db-plan".into())
            .max_h(px(190.))
            .overflow_y_scroll()
            .child(div().flex().items_center().gap_2().child("Query plan").child(
                Button::new("db-plan-close").small().label("Close").on_click(cx.listener(|this, _, _, cx| {
                    this.plan.clear();
                    cx.notify();
                })),
            ))
            .children(rows)
            .when(self.plan.len() > 500, |d| d.child("Showing the first 500 operations"))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::single_read;
    #[test]
    fn one_statement_without_explain_options() {
        assert!(single_read(" SELECT * FROM t; "));
        assert!(single_read("with a as (select 1) select * from a"));
        for sql in ["", "UPDATE t SET v=0", "SELECT 1; DELETE FROM t", "ANALYZE SELECT 1", "selection"] {
            assert!(!single_read(sql));
        }
    }
}
