//! Response history: every exchange is saved under the project's data folder
//! (IDEA keeps them in `.idea/httpRequests`), newest first, capped.

use crate::exec::{HttpResponse, PreparedRequest};
use crate::script::{HttpPreScriptResult, HttpScriptResult};
use ide_core::{IdeError, IdeResult, IpcPath};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::PathBuf;

pub const MAX_ENTRIES: usize = 100;
const INDEX: &str = "index.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
#[serde(rename = "HttpHistoryEntry")]
pub struct HistoryEntry {
    pub id: String,
    /// Unix epoch, ms.
    pub time_ms: f64,
    pub name: Option<String>,
    pub method: String,
    pub url: String,
    /// `None` when the request failed.
    pub status: Option<u16>,
    pub total_ms: Option<f64>,
    /// The `.http` file the request came from.
    pub file: Option<IpcPath>,
    pub error: Option<String>,
}

/// One request with its outcome.
#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HttpExchange {
    pub entry: HistoryEntry,
    pub request: PreparedRequest,
    pub response: Option<HttpResponse>,
    /// Response-handler script outcome; absent when the request had no handlers
    /// or when reading history written before scripts existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub script: Option<HttpScriptResult>,
    /// Pre-request script logs. Absent when the request had no pre-request script,
    /// or when reading history written before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre_script: Option<HttpPreScriptResult>,
}

/// What a redacted value reads.
pub const REDACTED: &str = "<redacted>";

/// Whether a header or query parameter named `name` carries a credential.
fn secret_name(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(name.as_str(), "authorization" | "proxy-authorization" | "cookie" | "set-cookie" | "code" | "sig")
        || [
            "token",
            "secret",
            "password",
            "passwd",
            "apikey",
            "api-key",
            "api_key",
            "signature",
            "session",
            "credential",
        ]
        .iter()
        .any(|w| name.contains(w))
        || name.ends_with("key")
}

/// `url` with the password of its user info and the values of credential query parameters replaced.
pub fn redact_url(url: &str) -> String {
    let (head, fragment) = url.split_once('#').map_or((url, None), |(h, f)| (h, Some(f)));
    let (base, query) = head.split_once('?').map_or((head, None), |(b, q)| (b, Some(q)));
    let mut out = match base.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.find('/').map_or((rest, ""), |i| rest.split_at(i));
            let authority = match authority.rsplit_once('@') {
                Some((user, host)) if user.contains(':') => {
                    format!("{}:{REDACTED}@{host}", user.split(':').next().unwrap_or_default())
                }
                Some((_, host)) => format!("{REDACTED}@{host}"),
                None => authority.to_owned(),
            };
            format!("{scheme}://{authority}{path}")
        }
        None => base.to_owned(),
    };
    if let Some(query) = query {
        let pairs: Vec<String> = query
            .split('&')
            .map(|pair| match pair.split_once('=') {
                Some((name, _)) if secret_name(name) => format!("{name}={REDACTED}"),
                _ => pair.to_owned(),
            })
            .collect();
        out = format!("{out}?{}", pairs.join("&"));
    }
    match fragment {
        Some(f) => format!("{out}#{f}"),
        None => out,
    }
}

/// `exchange` as the history keeps it: credential headers, URL passwords and credential query values replaced
/// by [`REDACTED`]. The request that was sent is not changed.
pub fn redacted(exchange: &HttpExchange) -> HttpExchange {
    let mut out = exchange.clone();
    let hide = |headers: &mut Vec<(String, String)>| {
        for (name, value) in headers.iter_mut().filter(|(n, _)| secret_name(n)) {
            // `Bearer x` keeps its scheme: what kind of credential it was still shows.
            *value = match value.split_once(' ') {
                Some((scheme, _)) if name.eq_ignore_ascii_case("authorization") => format!("{scheme} {REDACTED}"),
                _ => REDACTED.to_owned(),
            };
        }
    };
    hide(&mut out.request.headers);
    out.request.url = redact_url(&out.request.url);
    out.entry.url = redact_url(&out.entry.url);
    if let Some(response) = out.response.as_mut() {
        hide(&mut response.headers);
        for hop in &mut response.redirects {
            hop.location = redact_url(&hop.location);
        }
    }
    out
}

pub struct History {
    dir: PathBuf,
    lock: Mutex<()>,
}

impl History {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, lock: Mutex::new(()) }
    }

    fn read_index(&self) -> Vec<HistoryEntry> {
        std::fs::read_to_string(self.dir.join(INDEX))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn file(&self, id: &str) -> IdeResult<PathBuf> {
        if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err(IdeError::invalid("invalid history id"));
        }
        Ok(self.dir.join(format!("{id}.json")))
    }

    pub fn list(&self) -> Vec<HistoryEntry> {
        let _g = self.lock.lock();
        self.read_index()
    }

    pub fn get(&self, id: &str) -> IdeResult<HttpExchange> {
        let text = std::fs::read_to_string(self.file(id)?)?;
        serde_json::from_str(&text).map_err(|e| IdeError::internal(format!("corrupt history entry: {e}")))
    }

    /// Saves `exchange` with its credentials [redacted], dropping the oldest entries beyond [`MAX_ENTRIES`]:
    /// the history is a plain file. An exchange that ran a script is not kept, since a script can put secrets
    /// anywhere, including arbitrary response text.
    pub fn add(&self, exchange: &HttpExchange) -> IdeResult<()> {
        if exchange.script.is_some() || exchange.pre_script.is_some() {
            return Ok(());
        }
        let _g = self.lock.lock();
        create_private_dir(&self.dir)?;
        let exchange = &redacted(exchange);
        let json = serde_json::to_string(exchange).map_err(|e| IdeError::internal(e.to_string()))?;
        write_private(&self.file(&exchange.entry.id)?, json.as_bytes())?;
        let mut index = self.read_index();
        index.insert(0, exchange.entry.clone());
        for old in index.drain(MAX_ENTRIES.min(index.len())..) {
            if let Ok(p) = self.file(&old.id) {
                let _ = std::fs::remove_file(p);
            }
        }
        self.write_index(&index)
    }

    fn write_index(&self, index: &[HistoryEntry]) -> IdeResult<()> {
        let json = serde_json::to_string_pretty(index).map_err(|e| IdeError::internal(e.to_string()))?;
        write_private(&self.dir.join(INDEX), json.as_bytes())?;
        Ok(())
    }

    pub fn clear(&self) -> IdeResult<()> {
        let _g = self.lock.lock();
        for e in self.read_index() {
            if let Ok(p) = self.file(&e.id) {
                let _ = std::fs::remove_file(p);
            }
        }
        if self.dir.exists() {
            self.write_index(&[])?;
        }
        Ok(())
    }
}

/// History holds resolved `Authorization` headers and bodies: keep it owner-only.
pub(crate) fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir)
    }
}

use ide_core::private_temp::write_private;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_never_reach_the_history_file() {
        let dir = tempfile::tempdir().unwrap();
        let history = History::new(dir.path().to_path_buf());
        let mut e = exchange("1");
        e.request.url = "https://me:hunter2@api.example.com/v1?access_token=abc&page=2".into();
        e.entry.url = e.request.url.clone();
        e.request.headers = vec![
            ("Authorization".into(), "Bearer abc".into()),
            ("X-Api-Key".into(), "abc".into()),
            ("Accept".into(), "application/json".into()),
        ];
        history.add(&e).unwrap();
        let disk: String = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap())
            .collect();
        assert!(!disk.contains("abc") && !disk.contains("hunter2"), "{disk}");
        let saved = history.get("1").unwrap();
        assert_eq!(saved.request.url, "https://me:<redacted>@api.example.com/v1?access_token=<redacted>&page=2");
        assert_eq!(saved.request.headers[0].1, "Bearer <redacted>");
        assert_eq!(saved.request.headers[2].1, "application/json");
        assert_eq!(history.list()[0].url, saved.request.url);
        assert_eq!(e.request.headers[0].1, "Bearer abc", "what was sent is not changed");
    }

    fn exchange(id: &str) -> HttpExchange {
        HttpExchange {
            entry: HistoryEntry {
                id: id.into(),
                time_ms: 1.0,
                name: None,
                method: "GET".into(),
                url: "http://x".into(),
                status: Some(200),
                total_ms: Some(3.0),
                file: None,
                error: None,
            },
            request: PreparedRequest {
                name: None,
                method: "GET".into(),
                url: "http://x".into(),
                headers: vec![],
                body: None,
            },
            response: None,
            script: None,
            pre_script: None,
        }
    }

    #[cfg(unix)]
    #[test]
    fn history_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("h");
        History::new(dir.clone()).add(&exchange("a")).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&dir.join("a.json")), 0o600);
        assert_eq!(mode(&dir.join(INDEX)), 0o600);
    }

    #[test]
    fn stores_newest_first_and_caps() {
        let tmp = tempfile::tempdir().unwrap();
        let h = History::new(tmp.path().join("h"));
        for i in 0..MAX_ENTRIES + 3 {
            h.add(&exchange(&format!("e{i}"))).unwrap();
        }
        let list = h.list();
        assert_eq!(list.len(), MAX_ENTRIES);
        assert_eq!(list[0].id, format!("e{}", MAX_ENTRIES + 2));
        assert!(h.get("e0").is_err());
        assert_eq!(h.get("e5").unwrap().entry.id, "e5");
        assert!(h.get("../x").is_err());
        h.clear().unwrap();
        assert!(h.list().is_empty());
    }

    #[test]
    fn history_without_pre_script_reads_as_none() {
        let json = r#"{"entry":{"id":"e1","timeMs":1.0,"name":null,"method":"GET","url":"http://x","status":200,"totalMs":3.0,"file":null,"error":null},"request":{"name":null,"method":"GET","url":"http://x","headers":[],"body":null},"response":null,"script":null}"#;
        let exchange: HttpExchange = serde_json::from_str(json).unwrap();
        assert!(exchange.pre_script.is_none());
        assert!(!serde_json::to_string(&exchange).unwrap().contains("preScript"));
    }

    #[test]
    fn an_exchange_that_ran_a_script_is_not_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let h = History::new(tmp.path().join("h"));
        let mut e = exchange("p1");
        e.pre_script = Some(HttpPreScriptResult { logs: vec!["signed".into()] });
        h.add(&e).unwrap();
        assert!(h.list().is_empty());
    }
}
