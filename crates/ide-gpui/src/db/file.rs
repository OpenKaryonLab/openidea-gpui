//! A SQL editor owns its result grid and connection for as long as the file stays open.
use super::*;
use crate::{
    chooser::{Item, Picked},
    editor::DocView,
    workspace::{ToolId, Workspace},
};

impl DocView {
    pub(crate) fn is_sql(&self) -> bool {
        self.language == "sql" || self.path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("sql"))
    }

    pub(crate) fn sql_bar(&self, cx: &App) -> impl IntoElement + use<> {
        let console = self.sql_console.as_ref().map(|c| c.read(cx));
        let busy = console.is_some_and(|c| c.running || c.pending.is_some());
        div()
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .child(
                Button::new("sql-source")
                    .debug_selector(|| "sql-source".into())
                    .small()
                    .label(console.map_or_else(|| "Choose data source".to_owned(), |c| c.source.name.clone()))
                    .disabled(busy || console.is_some_and(|c| c.transaction_open))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ChooseSqlSource), cx)),
            )
            .child(
                Button::new("sql-execute")
                    .debug_selector(|| "sql-execute".into())
                    .small()
                    .primary()
                    .label("Execute")
                    .tooltip("Run the selected SQL or the statement at the caret")
                    .disabled(busy)
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ExecuteQuery), cx)),
            )
            .child(
                Button::new("sql-explain")
                    .debug_selector(|| "sql-explain".into())
                    .small()
                    .label("Explain")
                    .tooltip("Choose a supported source to show a query plan")
                    .disabled(busy || console.is_none_or(|c| !explain::supported(&c.source)))
                    .on_click(|_, window, cx| window.dispatch_action(Box::new(ExplainQuery), cx)),
            )
    }

    fn execute_file_query(&self, cx: &mut Context<Self>) {
        let Some(console) = &self.sql_console else { return };
        let editor = self.state.read(cx);
        let text = editor.value().to_string();
        let range = editor.selected_range();
        console.update(cx, |c, cx| c.execute_range(text, range, cx));
    }
}

impl Workspace {
    pub(crate) fn explain_file_query(&self, cx: &mut Context<Self>) {
        let Some(doc) = self.active_editor(cx) else { return };
        let editor = doc.read(cx);
        let Some(console) = editor.sql_console.clone() else { return };
        let state = editor.state.read(cx);
        let text = state.value().to_string();
        let range = state.selected_range();
        console.update(cx, |c, cx| c.explain_range(text, range, cx));
    }

    pub(crate) fn file_query(&mut self, execute: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active_editor(cx).filter(|d| d.read(cx).is_sql()) else { return };
        if execute && doc.read(cx).sql_console.is_some() {
            return doc.update(cx, |d, cx| d.execute_file_query(cx));
        }
        if let Some(reason) = doc.read(cx).sql_console.as_ref().and_then(|c| c.read(cx).guard()) {
            return self.overlay().update(cx, |o, cx| o.notify(Level::Warning, reason, cx));
        }
        // The chooser and the connection both yield. Never run a different statement on return.
        let original = doc.read(cx);
        let edits = original.edits;
        let selected = original.state.read(cx).selected_range();
        let backend = self.database_panel().read(cx).backend.clone();
        let task = backend.call_trusted(cx, |host, w| async move { ops::db::db_sources(&host, &w) });
        cx.spawn_in(window, async move |this, cx| {
            let list = task.await;
            this.update_in(cx, |ws, window, cx| {
                if ws.active_editor(cx).as_ref() != Some(&doc) {
                    return;
                }
                let sources = match list {
                    Ok(s) if s.is_empty() => {
                        ws.open_tool(ToolId::Database, window, cx);
                        return ws
                            .overlay()
                            .update(cx, |o, cx| o.notify(Level::Info, "Add a data source to run SQL", cx));
                    }
                    Err(e) => return ws.overlay().update(cx, |o, cx| o.notify(Level::Error, e.message, cx)),
                    Ok(s) => s,
                };
                let items =
                    sources.iter().map(|s| Item::new(s.name.clone()).detail(format!("{:?}", s.driver))).collect();
                let weak = cx.weak_entity();
                ws.chooser().update(cx, |c, cx| {
                    c.show(
                        "SQL Data Source",
                        "Choose a connection",
                        items,
                        false,
                        move |picked, window, cx| {
                            let Picked::Item(i) = picked else { return };
                            let source = sources[i].clone();
                            weak.update(cx, |ws, cx| {
                                if ws.active_editor(cx).as_ref() != Some(&doc) {
                                    return;
                                }
                                let task = ws.database_panel().update(cx, |p, cx| p.connect(source.id.clone(), cx));
                                let (doc, backend) = (doc.clone(), backend.clone());
                                let selected = selected.clone();
                                cx.spawn_in(window, async move |this, cx| {
                                    let result = task.await;
                                    this.update_in(cx, |ws, window, cx| {
                                        if let Err(e) = result {
                                            return ws
                                                .overlay()
                                                .update(cx, |o, cx| o.notify(Level::Error, e.message, cx));
                                        }
                                        if ws.active_editor(cx).as_ref() != Some(&doc) {
                                            return;
                                        }
                                        doc.update(cx, |d, cx| {
                                            if d.sql_console.as_ref().is_some_and(|c| c.read(cx).guard().is_some()) {
                                                return;
                                            }
                                            if d.sql_console.as_ref().is_none_or(|c| c.read(cx).source.id != source.id)
                                            {
                                                let session =
                                                    cx.new(|cx| Console::session(backend, source, true, window, cx));
                                                cx.observe(&session, |_, _, cx| cx.notify()).detach();
                                                d.sql_console = Some(session);
                                            }
                                            if execute
                                                && edits == d.edits
                                                && selected == d.state.read(cx).selected_range()
                                            {
                                                d.execute_file_query(cx)
                                            }
                                            cx.notify();
                                        });
                                    })
                                    .ok();
                                })
                                .detach();
                            })
                            .ok();
                        },
                        window,
                        cx,
                    )
                });
            })
            .ok();
        })
        .detach();
    }
}
