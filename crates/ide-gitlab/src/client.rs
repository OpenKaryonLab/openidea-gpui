//! The HTTP side: one [`Client`] per server and credential, JSON in and out, GitLab's error
//! bodies turned into readable messages, `X-Next-Page` pagination.

use crate::account::Credential;
use ide_core::error::ErrorKind;
use ide_core::{IdeError, IdeResult};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

/// API calls normally answer within seconds; a job log or a large diff can take longer.
const TIMEOUT: Duration = Duration::from_secs(60);

/// Where to connect and with what.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    /// The instance's base URL as [`normalize_server`] gives it (`https://gitlab.example.com`,
    /// or with a path when GitLab is served under one).
    pub server: String,
    /// Trust only these roots for this instance, or use the operating system's trust store.
    pub ca_pem: Option<String>,
    pub credential: Option<Credential>,
}

impl Connection {
    pub fn new(server: &str, credential: Option<Credential>) -> Self {
        Self { server: server.trim_end_matches('/').to_owned(), ca_pem: None, credential }
    }
}

/// `input` as a server base URL: `https://` when no scheme is given, no trailing slash, no
/// `/api/v4` or `/-/…` suffix pasted along with it.
pub fn normalize_server(input: &str) -> IdeResult<String> {
    let input = input.trim();
    if input.is_empty() {
        return Err(IdeError::invalid("enter the server URL"));
    }
    let with_scheme = if input.contains("://") { input.to_owned() } else { format!("https://{input}") };
    let mut url =
        url::Url::parse(&with_scheme).map_err(|e| IdeError::invalid(format!("not a server URL: {input} ({e})")))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none_or(str::is_empty) {
        return Err(IdeError::invalid(format!("not a server URL: {input}")));
    }
    url.set_query(None);
    url.set_fragment(None);
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let mut path = url.path().trim_end_matches('/').to_owned();
    for suffix in ["/api/v4", "/api"] {
        if let Some(p) = path.strip_suffix(suffix) {
            path = p.to_owned();
        }
    }
    if let Some(at) = path.find("/-/") {
        path.truncate(at);
    }
    url.set_path(&path);
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

#[derive(Clone)]
pub struct Client {
    server: String,
    http: reqwest::Client,
    credential: Option<Credential>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").field("server", &self.server).finish_non_exhaustive()
    }
}

/// A page of a list and whether another follows.
pub(crate) struct Page<T> {
    pub items: Vec<T>,
    pub next: Option<u32>,
}

impl Client {
    pub fn new(conn: &Connection) -> IdeResult<Self> {
        let base = url::Url::parse(&conn.server)
            .map_err(|e| IdeError::invalid(format!("not a server URL: {} ({e})", conn.server)))?;
        if conn.credential.is_some() && !secure_enough(&base) {
            return Err(IdeError::invalid(format!(
                "{} is plain HTTP: the token would travel unencrypted. Use its https:// address",
                conn.server
            )));
        }
        let http = if let Some(pem) = &conn.ca_pem {
            ca_client(base, pem)?
        } else {
            ide_http::client::build_with_redirect(&ide_core::proxy_settings::proxy(), scoped_redirects(base))?
        };
        Ok(Self { server: conn.server.trim_end_matches('/').to_owned(), http, credential: conn.credential.clone() })
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    fn api_url(&self, path: &str) -> String {
        format!("{}/api/v4/{}", self.server, path.trim_start_matches('/'))
    }

    fn authorize(&self, req: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.credential {
            Some(Credential::Token { token }) => req.header("PRIVATE-TOKEN", token),
            Some(Credential::OAuth { access_token, .. }) => req.bearer_auth(access_token),
            None => req,
        }
    }

    async fn execute(
        &self,
        method: Method,
        url: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> IdeResult<reqwest::Response> {
        let mut req = self.http.request(method.clone(), url).timeout(TIMEOUT).header("Accept", "application/json");
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(body) = body {
            req = req.header("Content-Type", "application/json").body(body.to_string());
        }
        tracing::debug!(%method, url, "gitlab");
        let resp = self.authorize(req).send().await.map_err(|e| {
            IdeError::new(ErrorKind::Io, format!("{}: {}", self.server, ide_http::client::describe(&e)))
        })?;
        if resp.status().is_success() {
            return Ok(resp);
        }
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        Err(status_error(status.as_u16(), &text))
    }

    pub(crate) async fn page<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        page: u32,
        per_page: u32,
    ) -> IdeResult<Page<T>> {
        let mut q: Vec<(&str, String)> = query.to_vec();
        q.push(("page", page.to_string()));
        q.push(("per_page", per_page.clamp(1, 100).to_string()));
        let resp = self.execute(Method::GET, &self.api_url(path), &q, None).await?;
        let next = resp
            .headers()
            .get("x-next-page")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|n| *n > page);
        let text = resp.text().await.map_err(|e| IdeError::new(ErrorKind::Io, e.to_string()))?;
        Ok(Page { items: decode(&text)?, next })
    }

    /// Up to `limit` items of a list, following `X-Next-Page`.
    pub async fn get_all<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
        limit: usize,
    ) -> IdeResult<Vec<T>> {
        let mut out = Vec::new();
        let mut page = 1;
        let per_page = limit.clamp(1, 100) as u32;
        loop {
            let p = self.page::<T>(path, query, page, per_page).await?;
            let done = p.items.is_empty();
            out.extend(p.items);
            match p.next {
                Some(next) if !done && out.len() < limit => page = next,
                _ => break,
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, String)]) -> IdeResult<T> {
        let resp = self.execute(Method::GET, &self.api_url(path), query, None).await?;
        let text = resp.text().await.map_err(|e| IdeError::new(ErrorKind::Io, e.to_string()))?;
        decode(&text)
    }

    /// A plain-text resource (a job log).
    pub async fn get_text(&self, path: &str) -> IdeResult<String> {
        let resp = self.execute(Method::GET, &self.api_url(path), &[], None).await?;
        resp.text().await.map_err(|e| IdeError::new(ErrorKind::Io, e.to_string()))
    }

    /// `method` with a JSON body; the JSON answer (`null` for an empty one).
    pub async fn send<T: DeserializeOwned>(&self, method: Method, path: &str, body: Option<Value>) -> IdeResult<T> {
        let resp = self.execute(method, &self.api_url(path), &[], body.as_ref()).await?;
        let text = resp.text().await.map_err(|e| IdeError::new(ErrorKind::Io, e.to_string()))?;
        decode(if text.trim().is_empty() { "null" } else { &text })
    }

    pub async fn send_ignoring(&self, method: Method, path: &str, body: Option<Value>) -> IdeResult<()> {
        self.execute(method, &self.api_url(path), &[], body.as_ref()).await.map(drop)
    }

    /// A GraphQL query; the `data` of the answer. Errors of a partly answered query are logged
    /// and the partial data returned.
    pub async fn graphql(&self, query: &str, variables: Value) -> IdeResult<Value> {
        let url = format!("{}/api/graphql", self.server);
        let body = serde_json::json!({ "query": query, "variables": variables });
        let resp = self.execute(Method::POST, &url, &[], Some(&body)).await?;
        let text = resp.text().await.map_err(|e| IdeError::new(ErrorKind::Io, e.to_string()))?;
        let mut json: Value = decode(&text)?;
        let data = json.get_mut("data").map(Value::take).unwrap_or(Value::Null);
        if let Some(errors) = json.get("errors").and_then(Value::as_array).filter(|e| !e.is_empty()) {
            let message = errors.iter().filter_map(|e| e.get("message")?.as_str()).collect::<Vec<_>>().join("; ");
            if data.is_null() {
                return Err(IdeError::new(ErrorKind::Protocol, message));
            }
            tracing::debug!("gitlab graphql: {message}");
        }
        Ok(data)
    }

    /// The bytes at `url` (an avatar); the credential goes along only to this server.
    pub async fn fetch_bytes(&self, url: &str) -> IdeResult<Vec<u8>> {
        // An avatar may live on a CDN. Only the GitLab instance gets the account's
        // trust roots and token, even when a path contains dot segments.
        let req = if instance_url(&self.server, url) {
            self.authorize(self.http.get(url).timeout(TIMEOUT))
        } else {
            ide_http::client::shared()?.get(url).timeout(TIMEOUT)
        };
        let mut resp = req.send().await.map_err(|e| IdeError::new(ErrorKind::Io, ide_http::client::describe(&e)))?;
        if resp.status().is_redirection() {
            let next = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|l| url::Url::parse(url).ok()?.join(l).ok())
                .ok_or_else(|| status_error(resp.status().as_u16(), ""))?;
            resp = ide_http::client::shared()?
                .get(next)
                .timeout(TIMEOUT)
                .send()
                .await
                .map_err(|e| IdeError::new(ErrorKind::Io, ide_http::client::describe(&e)))?;
        }
        if !resp.status().is_success() {
            return Err(status_error(resp.status().as_u16(), ""));
        }
        let bytes = resp.bytes().await.map_err(|e| IdeError::new(ErrorKind::Io, e.to_string()))?;
        Ok(bytes.to_vec())
    }

    /// A form POST to a path at the server root (`oauth/token`).
    pub(crate) async fn post_form(&self, path: &str, form: &[(&str, &str)]) -> IdeResult<Value> {
        let url = format!("{}/{}", self.server, path.trim_start_matches('/'));
        if !url::Url::parse(&url).is_ok_and(|u| secure_enough(&u)) {
            return Err(IdeError::invalid("Use HTTPS for GitLab OAuth"));
        }
        let body: String = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(form).finish();
        let resp = self
            .http
            .post(&url)
            .timeout(TIMEOUT)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .header("Accept", "application/json")
            .body(body)
            .send()
            .await
            .map_err(|e| {
                IdeError::new(ErrorKind::Io, format!("{}: {}", self.server, ide_http::client::describe(&e)))
            })?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(status_error(status.as_u16(), &text));
        }
        decode(&text)
    }

    /// A GET of a path at the server root (`oauth/token/info`).
    pub(crate) async fn get_root(&self, path: &str) -> IdeResult<Value> {
        let url = format!("{}/{}", self.server, path.trim_start_matches('/'));
        let resp = self.execute(Method::GET, &url, &[], None).await?;
        let text = resp.text().await.map_err(|e| IdeError::new(ErrorKind::Io, e.to_string()))?;
        decode(&text)
    }
}

fn decode<T: DeserializeOwned>(text: &str) -> IdeResult<T> {
    serde_json::from_str(text).map_err(|e| IdeError::new(ErrorKind::Protocol, format!("unexpected GitLab answer: {e}")))
}

/// GitLab's error bodies: `{"message": "…"}`, `{"message": {"name": ["has already been taken"]}}`,
/// `{"error": "…", "error_description": "…"}`, or HTML from a proxy.
pub(crate) fn error_message(text: &str) -> Option<String> {
    let json: Value = serde_json::from_str(text).ok()?;
    if let Some(desc) = json.get("error_description").and_then(Value::as_str) {
        return Some(desc.to_owned());
    }
    let message = json.get("message").or_else(|| json.get("error"))?;
    Some(match message {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(flat).collect::<Vec<_>>().join("; "),
        Value::Object(fields) => fields
            .iter()
            .map(|(field, why)| match why {
                Value::Array(items) => items
                    .iter()
                    .map(|i| format!("{} {}", field.replace('_', " "), flat(i)))
                    .collect::<Vec<_>>()
                    .join("; "),
                other => format!("{} {}", field.replace('_', " "), flat(other)),
            })
            .collect::<Vec<_>>()
            .join("; "),
        other => flat(other),
    })
}

fn flat(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub(crate) fn status_error(status: u16, text: &str) -> IdeError {
    let detail = error_message(text).unwrap_or_else(|| {
        let t = text.trim();
        if t.starts_with('<') || t.is_empty() { String::new() } else { t.chars().take(300).collect() }
    });
    let with = |default: &str| if detail.is_empty() { default.to_owned() } else { detail.clone() };
    match status {
        401 => IdeError::new(
            ErrorKind::PermissionDenied,
            format!("The token was refused (401): {}", with("invalid or expired token")),
        ),
        403 => IdeError::new(ErrorKind::PermissionDenied, format!("Not allowed (403): {}", with("insufficient scope"))),
        404 => IdeError::not_found(format!("Not found (404): {}", with("no such resource or no access"))),
        400 | 405 | 406 | 409 | 422 => IdeError::invalid(with(&format!("GitLab refused the request ({status})"))),
        _ => IdeError::new(ErrorKind::Io, format!("GitLab answered {status}: {}", with("server error"))),
    }
}

/// Same origin, or the same host upgraded from http to https on the same (or default) port.
fn redirect_keeps_origin(prev: &url::Url, next: &url::Url) -> bool {
    prev.origin() == next.origin()
        || (prev.scheme() == "http"
            && next.scheme() == "https"
            && prev.host() == next.host()
            && (prev.port() == next.port() || (prev.port().is_none() && next.port().is_none())))
}

/// Whether `next` stays under the instance at `base`: its path is the base path or below it, a whole path
/// component at a time (`/gitlab` covers `/gitlab/api`, not `/gitlab-sso` or `/sso`).
fn under_instance(base: &url::Url, next: &url::Url) -> bool {
    let root = base.path().trim_end_matches('/');
    let path = next.path();
    root.is_empty() || path == root || path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
}

/// Whether `url`, a repository URL the server sent (`http_url_to_repo`), points back at the
/// instance at `server`: its scheme, host and port, under its path. Anything else (a `file:`
/// URL, a transport helper, another host) is never handed to Git with the account's credential.
pub fn repository_url_on(server: &str, url: &str) -> bool {
    !url.contains(['?', '#']) && !url.chars().any(char::is_control) && instance_url(server, url)
}

fn instance_url(server: &str, url: &str) -> bool {
    let (Ok(base), Ok(next)) = (url::Url::parse(server), url::Url::parse(url)) else {
        return false;
    };
    secure_enough(&next)
        && next.username().is_empty()
        && next.password().is_none()
        && next.scheme() == base.scheme()
        && next.host_str().map(str::to_ascii_lowercase) == base.host_str().map(str::to_ascii_lowercase)
        && next.port_or_known_default() == base.port_or_known_default()
        && under_instance(&base, &next)
}

/// https, or plain http to this machine only (a local test instance).
fn secure_enough(base: &url::Url) -> bool {
    match (base.scheme(), base.host()) {
        ("https", _) => true,
        ("http", Some(url::Host::Domain(d))) => d.eq_ignore_ascii_case("localhost"),
        ("http", Some(url::Host::Ipv4(ip))) => ip.is_loopback(),
        ("http", Some(url::Host::Ipv6(ip))) => ip.is_loopback(),
        _ => false,
    }
}

/// reqwest keeps custom headers (`PRIVATE-TOKEN`) across a redirect, so only redirects that stay on the instance's
/// origin and under its path are followed: a proxy's login app next to GitLab never sees the token.
fn scoped_redirects(base: url::Url) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| match attempt.previous().last() {
        Some(prev)
            if redirect_keeps_origin(prev, attempt.url())
                && under_instance(&base, attempt.url())
                && attempt.previous().len() < 10 =>
        {
            attempt.follow()
        }
        _ => attempt.stop(),
    })
}

/// Parse the entire bundle before persisting it. Reject extra PEM blocks such as
/// private keys, which must never be copied into the account list.
pub fn ca_roots(pem: &str) -> IdeResult<rustls::RootCertStore> {
    use base64::Engine as _;
    let invalid = || IdeError::invalid("Expected a PEM file containing only CA certificates");
    let mut roots = rustls::RootCertStore::empty();
    let mut rest = pem.trim();
    while !rest.is_empty() {
        let body = rest.strip_prefix("-----BEGIN CERTIFICATE-----").ok_or_else(invalid)?;
        let (b64, tail) = body.split_once("-----END CERTIFICATE-----").ok_or_else(invalid)?;
        let b64: String = b64.split_ascii_whitespace().collect();
        let der = base64::engine::general_purpose::STANDARD.decode(b64).map_err(|_| invalid())?;
        roots.add(der.into()).map_err(|_| invalid())?;
        rest = tail.trim_start();
    }
    if roots.is_empty() {
        return Err(invalid());
    }
    Ok(roots)
}

fn ca_client(base: url::Url, pem: &str) -> IdeResult<reqwest::Client> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| IdeError::internal(format!("TLS client: {e}")))?
        .with_root_certificates(ca_roots(pem)?)
        .with_no_client_auth();
    let builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .redirect(scoped_redirects(base))
        .connect_timeout(Duration::from_secs(30))
        .user_agent(concat!("KaryoForge/", env!("CARGO_PKG_VERSION")));
    ide_http::client::with_proxy(builder, &ide_core::proxy_settings::proxy())
        .build()
        .map_err(|e| IdeError::internal(format!("HTTP client: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_trust_roots_never_fall_back_to_system_trust() {
        for pem in ["", "-----BEGIN PRIVATE KEY-----", "-----BEGIN CERTIFICATE-----xx-----END CERTIFICATE-----"] {
            assert!(ca_roots(pem).is_err());
        }
    }

    #[test]
    fn a_repository_url_must_point_back_at_the_instance() {
        let server = "https://example.com/gitlab";
        assert!(repository_url_on(server, "https://example.com/gitlab/team/app.git"));
        assert!(repository_url_on(server, "https://EXAMPLE.com:443/gitlab/team/app.git"));
        assert!(!repository_url_on(server, "https://token@example.com/gitlab/team/app.git"));
        assert!(!repository_url_on(server, "https://example.com/gitlab/../team/app.git"));
        assert!(!repository_url_on(server, "file:///srv/team/app.git"));
        assert!(!repository_url_on(server, "ext::sh -c touch% /tmp/x"));
        assert!(!repository_url_on(server, "http://example.com/gitlab/team/app.git"));
        assert!(!repository_url_on(server, "https://example.com:8443/gitlab/team/app.git"));
        assert!(!repository_url_on(server, "https://evil.example/gitlab/team/app.git"));
        assert!(!repository_url_on(server, "https://example.com/gitlabx/team/app.git"));
    }

    #[test]
    fn a_token_never_goes_over_plain_http_except_to_this_machine() {
        let token = || Some(Credential::Token { token: "glpat-x".into() });
        let err = Client::new(&Connection::new("http://gitlab.corp", token())).unwrap_err();
        assert!(err.message.contains("https://"), "{}", err.message);
        assert!(Client::new(&Connection::new("https://gitlab.corp", token())).is_ok());
        assert!(Client::new(&Connection::new("http://127.0.0.1:8080", token())).is_ok());
        assert!(Client::new(&Connection::new("http://localhost:8080", token())).is_ok());
        assert!(Client::new(&Connection::new("http://[::1]:8080", token())).is_ok());
        assert!(Client::new(&Connection::new("http://gitlab.corp", None)).is_ok(), "nothing to protect");
    }

    #[test]
    fn a_redirect_stays_under_the_instance_path() {
        let u = |s: &str| url::Url::parse(s).unwrap();
        let base = u("https://corp.example/gitlab");
        assert!(under_instance(&base, &u("https://corp.example/gitlab/api/v4/user")));
        assert!(under_instance(&base, &u("https://corp.example/gitlab")));
        assert!(!under_instance(&base, &u("https://corp.example/sso/login")));
        assert!(!under_instance(&base, &u("https://corp.example/gitlab-sso/login")));
        assert!(under_instance(&u("https://gitlab.com"), &u("https://gitlab.com/anything")));
    }

    #[test]
    fn server_urls_are_normalized() {
        assert_eq!(normalize_server("gitlab.com").unwrap(), "https://gitlab.com");
        assert_eq!(normalize_server(" https://gitlab.example.com/ ").unwrap(), "https://gitlab.example.com");
        assert_eq!(normalize_server("https://example.com/gitlab/api/v4/").unwrap(), "https://example.com/gitlab");
        assert_eq!(normalize_server("http://10.0.0.5:8080").unwrap(), "http://10.0.0.5:8080");
        assert_eq!(
            normalize_server("https://gl.example/group/proj/-/merge_requests").unwrap(),
            "https://gl.example/group/proj"
        );
        assert_eq!(normalize_server("https://user:pw@gl.example?x=1").unwrap(), "https://gl.example");
        assert!(normalize_server("").is_err());
        assert!(normalize_server("ftp://gl.example").is_err());
    }

    #[test]
    fn redirects_may_upgrade_to_https_on_the_same_host_only() {
        let ok = |a: &str, b: &str| redirect_keeps_origin(&a.parse().unwrap(), &b.parse().unwrap());
        assert!(ok("http://gitlab.corp/api", "https://gitlab.corp/api"));
        assert!(ok("http://gitlab.corp:8080/a", "https://gitlab.corp:8080/a"));
        assert!(ok("https://gitlab.corp/a", "https://gitlab.corp/b"));
        assert!(!ok("https://gitlab.corp/a", "http://gitlab.corp/a"));
        assert!(!ok("http://gitlab.corp/a", "https://evil.corp/a"));
        assert!(!ok("http://gitlab.corp/a", "https://gitlab.corp:8443/a"));
    }

    #[test]
    fn error_bodies_become_sentences() {
        assert_eq!(error_message(r#"{"message":"401 Unauthorized"}"#).unwrap(), "401 Unauthorized");
        assert_eq!(
            error_message(r#"{"message":{"name":["has already been taken"],"path":["has already been taken"]}}"#)
                .unwrap(),
            "name has already been taken; path has already been taken"
        );
        assert_eq!(
            error_message(
                r#"{"error":"invalid_grant","error_description":"The provided authorization grant is invalid"}"#
            )
            .unwrap(),
            "The provided authorization grant is invalid"
        );
        assert_eq!(error_message(r#"{"message":["Branch cannot be merged"]}"#).unwrap(), "Branch cannot be merged");
        assert!(error_message("<html>502</html>").is_none());
        assert_eq!(status_error(404, "").kind, ErrorKind::NotFound);
        assert_eq!(status_error(401, r#"{"message":"401 Unauthorized"}"#).kind, ErrorKind::PermissionDenied);
        assert_eq!(status_error(409, r#"{"message":"Already exists"}"#).message, "Already exists");
    }
}
