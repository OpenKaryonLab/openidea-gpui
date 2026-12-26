//! The JSON Schemas a YAML or JSON document is validated with, and every schema its server knows (the
//! status bar's schema widget): yaml-language-server's `yaml/get/jsonSchema` and
//! `yaml/get/all/jsonSchemas` requests, the JSON server's `json/languageStatus` and settings.

use crate::{DEFAULT_TIMEOUT, LspManager, compose::SERVER};
use ide_core::{DocId, IdeResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const JSON_SERVER: &str = "vscode-json-language-server";

/// The schema yaml-language-server maps to a file to validate it with nothing ("No JSON Schema").
pub const NO_SCHEMA_URL: &str = "vscode://schemas/empty";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct YamlSchema {
    pub uri: String,
    pub name: Option<String>,
    pub description: Option<String>,
    /// In the list of every schema: whether the document is validated with it.
    pub used_for_current_file: bool,
}

impl YamlSchema {
    /// Its name, or the last segment of its URI.
    pub fn label(&self) -> String {
        match self.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
            Some(name) => name.to_owned(),
            None => {
                let uri = self.uri.trim_end_matches('/');
                uri.rsplit('/').next().unwrap_or(uri).to_owned()
            }
        }
    }
}

impl LspManager {
    /// The schemas of the document (`all`: every schema the server knows, the document's first);
    /// `None` when neither the YAML nor the JSON server serves the document, or it is not running.
    pub async fn yaml_schemas(&self, doc: DocId, all: bool) -> IdeResult<Option<Vec<YamlSchema>>> {
        let snap = self.snapshot(doc)?;
        let yaml: Vec<_> = snap.servers.iter().filter(|s| s.name == SERVER || s.name == JSON_SERVER).cloned().collect();
        let Some(t) = self.ready_targets(&yaml, |_| true).await.into_iter().next() else { return Ok(None) };
        if t.server.name == JSON_SERVER {
            let status: Value =
                self.call(&t, "json/languageStatus", json!([snap.uri.as_str()]), None, DEFAULT_TIMEOUT).await?;
            let configured = if all { t.server.effective_config().settings } else { None };
            return Ok(Some(json_schemas(&status, configured.as_ref())));
        }
        let method = if all { "yaml/get/all/jsonSchemas" } else { "yaml/get/jsonSchema" };
        let found: Value = self.call(&t, method, snap.uri.as_str(), None, DEFAULT_TIMEOUT).await?;
        Ok(Some(serde_json::from_value::<Vec<YamlSchema>>(found).unwrap_or_default()))
    }
}

/// The schemas in the JSON server's `status` of a document, then the others of its `settings`.
fn json_schemas(status: &Value, settings: Option<&Value>) -> Vec<YamlSchema> {
    let used = status["schemas"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let known = settings.and_then(|s| s["json"]["schemas"].as_array()).into_iter().flatten();
    let known = known.filter_map(|s| s["url"].as_str());
    let mut out: Vec<YamlSchema> = Vec::new();
    for (uri, used_for_current_file) in used.map(|u| (u, true)).chain(known.map(|u| (u, false))) {
        // "No JSON Schema" has a row of its own, and applies nothing.
        if uri != NO_SCHEMA_URL && !out.iter().any(|s| s.uri == uri) {
            out.push(YamlSchema { uri: uri.to_owned(), used_for_current_file, ..YamlSchema::default() });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_schemas_are_those_of_the_document_then_the_configured_ones() {
        let (npm, ts) = ("https://json.schemastore.org/package.json", "https://json.schemastore.org/tsconfig.json");
        let settings = json!({ "json": { "schemas": [{ "url": ts }, { "url": npm }, { "url": NO_SCHEMA_URL }] } });
        let read = |status: Value, settings: Option<&Value>| -> Vec<(String, bool)> {
            json_schemas(&status, settings).into_iter().map(|s| (s.uri, s.used_for_current_file)).collect()
        };
        let used = json!({ "schemas": [npm] });
        assert_eq!(read(used.clone(), None), [(npm.to_owned(), true)]);
        assert_eq!(read(used, Some(&settings)), [(npm.to_owned(), true), (ts.to_owned(), false)]);
        assert!(read(json!({ "schemas": [NO_SCHEMA_URL] }), None).is_empty());
        assert!(read(json!({}), None).is_empty());
    }

    #[test]
    fn schemas_read_the_servers_answer_and_are_labelled() {
        let answer = serde_json::json!([
            { "uri": "https://json.schemastore.org/github-workflow.json", "name": "GitHub Workflow", "usedForCurrentFile": true, "fromStore": true },
            { "uri": "file:///w/charts/web/values.schema.json", "fromStore": false, "usedForCurrentFile": false },
        ]);
        let schemas: Vec<YamlSchema> = serde_json::from_value(answer).unwrap();
        assert_eq!(schemas[0].label(), "GitHub Workflow");
        assert!(schemas[0].used_for_current_file);
        assert_eq!(schemas[1].label(), "values.schema.json");
    }
}
