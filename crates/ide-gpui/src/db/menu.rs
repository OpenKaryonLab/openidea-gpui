//! What plugins add to the right-click menu of data sources, schemas, tables and columns in the Database tree. A plugin
//! is told names only, never how to connect.

use super::{DatabasePanel, Node};
use crate::plugins::ui::{self, MenuEntry};
use crate::plugins::when::Facts;
use gpui_kit::*;
use ide_db::TableDetails;
use serde_json::{Value, json};

/// The plugin entries of the open menu and the argument their commands get.
#[derive(Default)]
pub(super) struct PluginEntries {
    pub list: Vec<MenuEntry>,
    arg: String,
}

impl PluginEntries {
    pub fn run(&self, i: usize, window: &mut Window, cx: &mut App) {
        if let Some(entry) = self.list.get(i) {
            window.dispatch_action(Box::new(entry.action(Some(self.arg.clone()), &[])), cx);
        }
    }
}

impl DatabasePanel {
    pub(super) fn plugin_entries(&self, node: &Node, cx: &App) -> PluginEntries {
        let (slot, about, arg) = self.about(node);
        let list = ui::menu(slot, &ui::facts(&self.backend, cx), &[about], &self.backend.window, cx);
        PluginEntries { list, arg: arg.to_string() }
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
                let details = self.columns.get(&Node::Table(id.clone(), schema.clone(), table.clone()));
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

    /// Reads what is under `node` again.
    pub(super) fn reload(&mut self, node: &Node, cx: &mut Context<Self>) {
        match node {
            Node::Source(id) => {
                self.tables.retain(|(s, _), _| s != id);
                self.columns.retain(|n, _| n.source() != id);
                self.expanded.retain(|n| n.source() != id || n == node);
                self.tree.forget_sizes(id);
                self.load_schemas(id.clone(), cx).detach();
            }
            Node::Schema(id, schema) => {
                let within = |n: &Node| matches!(n, Node::Table(s, n, _) if s == id && n == schema);
                for table in self.expanded.iter().filter(|n| within(n)).cloned().collect::<Vec<_>>() {
                    self.load_columns(table, cx);
                }
                self.load_tables(id.clone(), schema.clone(), cx);
            }
            Node::Table(..) => self.load_columns(node.clone(), cx),
            Node::Column(id, schema, table, _) => {
                self.load_columns(Node::Table(id.clone(), schema.clone(), table.clone()), cx)
            }
        }
    }
}

/// Whether `column` belongs to a foreign key.
pub(super) fn is_foreign(details: &TableDetails, column: &str) -> bool {
    details.foreign_keys.iter().any(|k| k.columns.iter().any(|c| c == column))
}
