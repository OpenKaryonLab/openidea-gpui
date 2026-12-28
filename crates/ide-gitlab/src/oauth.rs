//! OAuth 2 authorization code flow with PKCE, as GitLab offers it to native apps: the browser
//! opens `/oauth/authorize`, GitLab redirects to a loopback address the IDE listens on, and the
//! code is exchanged for a token without a client secret.
//!
//! GitLab compares the redirect URI exactly, so the port is fixed ([`REDIRECT_PORT`]); the OAuth
//! application on the server must list [`redirect_uri`], be non-confidential, and have the
//! `api` and `read_user` scopes. gitlab.com uses the application id built in with
//! `OPENIDEA_GITLAB_OAUTH_APP_ID`, a self-hosted instance the id the user enters.

use crate::account::Credential;
use crate::client::{Client, Connection};
use base64::Engine as _;
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub const REDIRECT_PORT: u16 = 47_291;
pub const SCOPES: &str = "api read_user";

/// The application id of gitlab.com built into this build, if any.
pub fn builtin_app_id(server: &str) -> Option<&'static str> {
    let id = option_env!("OPENIDEA_GITLAB_OAUTH_APP_ID")?;
    (crate::account::host_of(server) == "gitlab.com" && !id.is_empty()).then_some(id)
}

pub fn redirect_uri(port: u16) -> String {
    format!("http://127.0.0.1:{port}/callback")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
    /// Anti-CSRF value echoed by the redirect.
    pub state: String,
}

fn random_hex() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

pub fn pkce() -> Pkce {
    let verifier = format!("{}{}", random_hex(), random_hex());
    let challenge = challenge_of(&verifier);
    Pkce { verifier, challenge, state: random_hex() }
}

pub fn challenge_of(verifier: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

pub fn authorize_url(server: &str, app_id: &str, redirect_uri: &str, pkce: &Pkce) -> String {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", app_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("state", &pkce.state)
        .append_pair("scope", SCOPES)
        .append_pair("code_challenge", &pkce.challenge)
        .append_pair("code_challenge_method", "S256")
        .finish();
    format!("{}/oauth/authorize?{query}", server.trim_end_matches('/'))
}

/// The loopback server waiting for GitLab's redirect.
pub struct Loopback {
    listener: tokio::net::TcpListener,
}

impl Loopback {
    pub async fn bind(port: u16) -> IdeResult<Self> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.map_err(|e| {
            IdeError::unavailable(format!("cannot listen on 127.0.0.1:{port} for the login redirect: {e}"))
        })?;
        Ok(Self { listener })
    }

    pub fn port(&self) -> u16 {
        self.listener.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    /// Waits for the redirect carrying `state`; the authorization code, or GitLab's error.
    /// Requests for other paths (a browser's `favicon.ico`) are answered and ignored.
    pub async fn code(self, state: &str, cancel: &CancellationToken) -> IdeResult<String> {
        loop {
            let (mut stream, _) = tokio::select! {
                accepted = self.listener.accept() => accepted.map_err(|e| IdeError::internal(e.to_string()))?,
                () = cancel.cancelled() => return Err(IdeError::cancelled()),
            };
            let mut buf = vec![0u8; 8192];
            let mut len = 0;
            let read = async {
                while len < buf.len() {
                    let n = stream.read(&mut buf[len..]).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    len += n;
                    if buf[..len].windows(4).any(|w| w == b"\r\n\r\n") {
                        break;
                    }
                }
            };
            // A connection that never sends its request is dropped, not waited on.
            tokio::select! {
                _ = tokio::time::timeout(REQUEST_TIMEOUT, read) => {}
                () = cancel.cancelled() => return Err(IdeError::cancelled()),
            }
            let request = String::from_utf8_lossy(&buf[..len]);
            let target = request.split_whitespace().nth(1).unwrap_or_default().to_owned();
            let outcome = callback_outcome(&target, state);
            let page =
                |text: &str| format!("<!doctype html><meta charset=utf-8><title>KaryoForge</title><p>{text}</p>");
            let (status, body) = match &outcome {
                Some(Ok(_)) => ("200 OK", page("Signed in to GitLab. You can close this tab and return to the IDE.")),
                Some(Err(_)) => ("200 OK", page("GitLab sign-in failed. Return to the IDE for details.")),
                None if is_callback(&target) => {
                    ("400 Bad Request", page("This sign-in link is out of date. Use the tab the IDE opened last."))
                }
                None => ("404 Not Found", String::new()),
            };
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
            let _ = stream.shutdown().await;
            if let Some(outcome) = outcome {
                return outcome;
            }
        }
    }
}

/// How long the loopback server waits for a connection to send its request.
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

fn is_callback(target: &str) -> bool {
    url::Url::parse(&format!("http://127.0.0.1{target}")).is_ok_and(|u| u.path() == "/callback")
}

/// What a request to the loopback server means: none for anything but `/callback` carrying
/// this sign-in's `state`, so an old tab revisiting its callback cannot end the sign-in.
pub fn callback_outcome(target: &str, state: &str) -> Option<IdeResult<String>> {
    let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
    if url.path() != "/callback" {
        return None;
    }
    let get = |key: &str| url.query_pairs().find(|(k, _)| k == key).map(|(_, v)| v.into_owned());
    if get("state").as_deref() != Some(state) {
        return None;
    }
    if let Some(error) = get("error") {
        let why = get("error_description").unwrap_or(error);
        return Some(Err(IdeError::new(ide_core::error::ErrorKind::PermissionDenied, why)));
    }
    Some(get("code").filter(|c| !c.is_empty()).ok_or_else(|| IdeError::invalid("GitLab sent no authorization code")))
}

fn credential_of(token: &Value) -> IdeResult<Credential> {
    let access_token = token
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| IdeError::invalid("GitLab sent no access token"))?
        .to_owned();
    let refresh_token = token.get("refresh_token").and_then(Value::as_str).map(str::to_owned);
    let expires_at =
        match (token.get("created_at").and_then(Value::as_i64), token.get("expires_in").and_then(Value::as_i64)) {
            (Some(c), Some(e)) => Some(c + e),
            (None, Some(e)) => Some(now() + e),
            _ => None,
        };
    Ok(Credential::OAuth { access_token, refresh_token, expires_at })
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Exchanges the code for a token.
pub async fn exchange(
    server: &str,
    ca_pem: Option<&str>,
    app_id: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> IdeResult<Credential> {
    let client =
        Client::new(&Connection { server: server.to_owned(), ca_pem: ca_pem.map(str::to_owned), credential: None })?;
    let token = client
        .post_form(
            "oauth/token",
            &[
                ("client_id", app_id),
                ("code", code),
                ("grant_type", "authorization_code"),
                ("redirect_uri", redirect_uri),
                ("code_verifier", verifier),
            ],
        )
        .await?;
    credential_of(&token)
}

/// A new access token for `refresh_token`.
pub async fn refresh(server: &str, ca_pem: Option<&str>, app_id: &str, refresh_token: &str) -> IdeResult<Credential> {
    let client =
        Client::new(&Connection { server: server.to_owned(), ca_pem: ca_pem.map(str::to_owned), credential: None })?;
    let token = client
        .post_form(
            "oauth/token",
            &[("client_id", app_id), ("refresh_token", refresh_token), ("grant_type", "refresh_token")],
        )
        .await?;
    credential_of(&token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_follows_rfc_7636() {
        // The example of RFC 7636 appendix B.
        assert_eq!(
            challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        let p = pkce();
        assert_eq!(p.verifier.len(), 64);
        assert_ne!(p.state, pkce().state);
    }

    #[test]
    fn the_authorize_url_carries_every_parameter() {
        let p = Pkce { verifier: "v".into(), challenge: "c".into(), state: "s".into() };
        let url = authorize_url("https://gl.example/", "app", &redirect_uri(47291), &p);
        assert_eq!(
            url,
            "https://gl.example/oauth/authorize?client_id=app&redirect_uri=http%3A%2F%2F127.0.0.1%3A47291%2Fcallback&response_type=code&state=s&scope=api+read_user&code_challenge=c&code_challenge_method=S256"
        );
    }

    #[test]
    fn callbacks_check_state_and_report_errors() {
        assert_eq!(callback_outcome("/callback?code=abc&state=s", "s").unwrap().unwrap(), "abc");
        assert!(callback_outcome("/callback?code=abc&state=x", "s").is_none());
        assert!(callback_outcome("/callback?error=access_denied", "s").is_none());
        let denied = callback_outcome("/callback?error=access_denied&error_description=The+user+denied&state=s", "s");
        assert_eq!(denied.unwrap().unwrap_err().message, "The user denied");
        assert!(callback_outcome("/favicon.ico", "s").is_none());
    }

    #[tokio::test]
    async fn an_old_tab_or_a_silent_connection_does_not_end_the_sign_in() {
        use std::time::Duration;
        let loopback = Loopback::bind(0).await.unwrap();
        let port = loopback.port();
        let cancel = CancellationToken::new();
        let waiting = tokio::spawn(async move { loopback.code("s", &cancel).await });
        let _silent = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        for target in [
            "/callback?code=old&state=previous",
            "/callback?error=access_denied&state=previous",
            "/callback?code=abc&state=s",
        ] {
            let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.unwrap();
            stream.write_all(format!("GET {target} HTTP/1.1\r\nHost: x\r\n\r\n").as_bytes()).await.unwrap();
            let mut answer = String::new();
            let _ = tokio::time::timeout(Duration::from_secs(30), stream.read_to_string(&mut answer)).await;
        }
        let code = tokio::time::timeout(Duration::from_secs(30), waiting).await.unwrap().unwrap();
        assert_eq!(code.unwrap(), "abc");
    }

    #[test]
    fn token_answers_become_credentials() {
        let c = credential_of(&serde_json::json!({
            "access_token": "a", "refresh_token": "r", "expires_in": 7200, "created_at": 1000, "token_type": "Bearer"
        }))
        .unwrap();
        assert_eq!(
            c,
            Credential::OAuth { access_token: "a".into(), refresh_token: Some("r".into()), expires_at: Some(8200) }
        );
    }
}
