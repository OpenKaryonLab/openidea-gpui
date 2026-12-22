//! The right-click menu of the Database tree, with the entries plugins add to data sources, schemas, tables and
//! columns. A plugin is told names only, never how to connect.

use super::{DatabasePanel, Node};
use crate::ctxpop::{self, Row};
use crate::plugins::ui::{self, MenuEntry};
use crate::plugins::when::Facts;
use gpui_kit::*;
use ide_db::TableDetails;
use serde_json::{Value, json};

const OPEN: usize = 0;
const REFRESH: usize = 1;
const DISCONNECT: usize = 2;
const PLUGIN: usize = 100;

pub(super) struct Menu {
    at: Point<Pixels>,
    node: Node,
    entries: Vec<MenuEntry>,
    arg: String,
}

impl DatabasePanel {
    pub fn open_menu(&mut self, node: Node, at: Point<Pixels>, cx: &mut Context<Self>) {
        let (slot, about, arg) = self.about(&node);
        let entries = ui::menu(slot, &ui::facts(&self.backend, cx), &[about], cx);
        self.menu = Some(Menu { at, node, entries, arg: arg.to_string() });
        cx.notify();
    }

    fn driver(&self, id: &str) -> Value {
        self.source(id).map_or(Value::Null, |s| json!(s.driver))
    }

    /// The plugin menu of `node`, what its `when` clauses see and what its commands get.
    fn about(&self, node: &Node) -> (&'static str, Facts, Value) {
        let facts = |id: &str, kind: Value, more: &[(&str, Value)]| {
            let own = [
                ("databaseDriver", self.driver(id)),
                ("databaseObjectKind", kind),
                ("databaseSelectionCount", json!(1)),
            ];
            own.iter().chain(more).map(|(k, v)| ((*k).to_owned(), v.clone())).collect::<Facts>()
        };
        match node {
            Node::Source(id) => {
                let source = self.source(id);
                let read_only = json!(source.is_some_and(|s| s.read_only));
                let more = [("databaseSourceId", json!(id)), ("databaseReadOnly", read_only.clone())];
                let name = source.map(|s| s.name.clone());
                let arg = json!({"sourceId": id, "name": name, "driver": self.driver(id), "readOnly": read_only});
                ("database.source.context", facts(id, json!("source"), &more), json!({"sources": [arg]}))
            }
            Node::Schema(id, schema) => {
                let arg = json!({
                    "sourceId": id, "catalog": null, "schema": schema, "kind": "schema", "driver": self.driver(id),
                });
                let facts = facts(id, json!("schema"), &[("databaseSchema", json!(schema))]);
                ("database.schema.context", facts, json!({"schemas": [arg]}))
            }
            Node::Table(id, schema, table) => {
                let tables = self.tables.get(&(id.clone(), schema.clone()));
                let info = tables.and_then(|t| t.iter().find(|t| t.name == *table));
                let kind = info.map_or(json!("table"), |t| json!(t.kind));
                let arg = json!({
                    "sourceId": id, "catalog": null, "schema": schema, "table": table, "kind": kind,
                    "driver": self.driver(id),
                });
                let more = [("databaseSchema", json!(schema)), ("databaseTable", json!(table))];
                ("database.table.context", facts(id, kind, &more), json!({"tables": [arg]}))
            }
            Node::Column(id, schema, table, column) => {
                let details = self.columns.get(&(id.clone(), schema.clone(), table.clone()));
                let info = details.and_then(|d| d.columns.iter().find(|c| c.name == *column));
                let foreign = details.is_some_and(|d| is_foreign(d, column));
                let type_name = info.map(|c| c.data_type.clone());
                let arg = json!({
                    "sourceId": id, "catalog": null, "schema": schema, "table": table, "column": column,
                    "typeName": type_name, "nullable": info.is_some_and(|c| c.nullable),
                    "primaryKey": info.is_some_and(|c| c.primary_key), "foreignKey": foreign,
                    "driver": self.driver(id),
                });
                let more = [
                    ("databaseSchema", json!(schema)),
                    ("databaseTable", json!(table)),
                    ("databaseColumn", json!(column)),
                    ("databaseColumnType", json!(type_name)),
                ];
                ("database.column.context", facts(id, json!("column"), &more), json!({"columns": [arg]}))
            }
        }
    }

    pub(super) fn node_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let mut rows = match &menu.node {
            Node::Source(id) => vec![
                Row::item(OPEN, "Open Query Console"),
                Row::item(REFRESH, "Refresh"),
                Row::item(DISCONNECT, "Disconnect").when(self.connected.contains(id)),
            ],
            Node::Schema(..) => vec![Row::item(REFRESH, "Refresh")],
            Node::Table(..) => vec![Row::item(OPEN, "Open Table"), Row::item(REFRESH, "Refresh")],
            Node::Column(..) => Vec::new(),
        };
        if !rows.is_empty() && !menu.entries.is_empty() {
            rows.push(Row::Sep);
        }
        rows.extend(ui::rows(&menu.entries, PLUGIN));
        if rows.is_empty() {
            return None;
        }
        let (pick, close) = (cx.entity(), cx.entity());
        let pick = move |id| -> ctxpop::Pick {
            let panel = pick.clone();
            Box::new(move |_, window, cx| panel.update(cx, |p, cx| p.menu_pick(id, window, cx)))
        };
        let close = move |_: &mut Window, cx: &mut App| {
            close.update(cx, |p, cx| {
                p.menu = None;
                cx.notify()
            })
        };
        Some(ctxpop::menu("db-menu", menu.at, &rows, pick, close, cx).into_any_element())
    }

    /// Runs the entry `id` of the open menu.
    pub fn menu_pick(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.menu.take() else { return };
        match id {
            OPEN => self.open(&menu.node, cx),
            REFRESH => self.reload(&menu.node, cx),
            DISCONNECT => self.disconnect_selected(cx),
            _ => {
                if let Some(entry) = menu.entries.get(id - PLUGIN) {
                    window.dispatch_action(Box::new(entry.action(Some(menu.arg), &[])), cx);
                }
            }
        }
        cx.notify();
    }

    /// Reads what is under `node` again.
    fn reload(&mut self, node: &Node, cx: &mut Context<Self>) {
        match node {
            Node::Source(id) => {
                self.tables.retain(|(s, _), _| s != id);
                self.columns.retain(|(s, ..), _| s != id);
                self.load_schemas(id.clone(), cx).detach();
            }
            Node::Schema(id, schema) => {
                self.columns.retain(|(s, n, _), _| s != id || n != schema);
                self.load_tables(id.clone(), schema.clone(), cx);
            }
            Node::Table(id, schema, table) => self.load_columns((id.clone(), schema.clone(), table.clone()), cx),
            Node::Column(..) => {}
        }
    }

    pub(super) fn load_columns(&mut self, table: (String, String, String), cx: &mut Context<Self>) {
        let (id, schema, name) = table.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ide_host::ops::db::db_table_details(&host, &w, id, schema, name).await
        });
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(details) => {
                        this.columns.insert(table, details);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The column rows of `table`: name, type and whether it belongs to a key.
    pub(super) fn column_rows(&self, table: &(String, String, String)) -> Vec<(String, String, bool)> {
        let Some(details) = self.columns.get(table) else { return Vec::new() };
        let key = |c: &ide_db::ColumnInfo| c.primary_key || is_foreign(details, &c.name);
        details.columns.iter().map(|c| (c.name.clone(), c.data_type.clone(), key(c))).collect()
    }
}

fn is_foreign(details: &TableDetails, column: &str) -> bool {
    details.foreign_keys.iter().any(|k| k.columns.iter().any(|c| c == column))
}
