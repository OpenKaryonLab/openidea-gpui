//! The WebDAV resource is a JSON map of the same category files as Git. Only a successful
//! conditional PUT advances the local merge base. Never follow a redirect with credentials.

use super::{Files, Merge, RUNNING, SettingsSyncResult, destination};
use crate::Host;
use ide_core::{IdeError, IdeResult, error::ErrorKind, settings::SettingsSyncSettings};
use ide_ssh::secrets::SecretFile;
use ide_workspace::settings_sync as categories;
use reqwest::{Method, StatusCode, Url, header};
use std::path::PathBuf;
use std::time::Duration;

const LIMIT: usize = 8 * 1024 * 1024;

pub fn validate_url(raw: &str) -> IdeResult<Url> {
    let invalid = || IdeError::invalid("Enter an HTTPS WebDAV file URL without credentials, query or fragment.");
    let mut url = Url::parse(raw.trim()).map_err(|_| invalid())?;
    if !(url.scheme() == "https"
        || url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    if url.path().ends_with('/') {
        url = url.join("openidea-settings.json").map_err(|_| invalid())?;
    }
    Ok(url)
}

struct Account {
    url: Url,
    login: String,
    id: String,
    passwords: SecretFile,
    cache: PathBuf,
}

impl Account {
    fn new(host: &Host, config: &SettingsSyncSettings) -> IdeResult<Self> {
        let url = validate_url(&config.webdav_url)?;
        let login = config.webdav_login.trim().to_string();
        if login.contains(':') || login.chars().any(char::is_control) {
            return Err(IdeError::invalid("Invalid WebDAV login."));
        }
        let id = blake3::hash(format!("{url}\n{login}").as_bytes()).to_hex().to_string();
        let passwords = SecretFile::new(host.data_dir.join("settings-webdav-credentials.json"));
        let cache = host.data_dir.join(format!("settings-webdav-{id}.json"));
        Ok(Self { url, login, id, passwords, cache })
    }

    fn password(&self) -> IdeResult<Option<String>> {
        if self.login.is_empty() {
            return Ok(None);
        }
        self.passwords
            .get(&self.id)
            .map(Some)
            .ok_or_else(|| IdeError::invalid("Enter the WebDAV password and check the connection first."))
    }

    fn request(
        &self,
        host: &Host,
        password: Option<&str>,
        upload: Option<(&[u8], Option<&str>)>,
    ) -> IdeResult<(Files, Option<String>)> {
        let mut proxy = host.with_proxy_password(host.global_settings.effective()).proxy;
        if self.url.scheme() == "http" {
            // Cleartext is permitted only on loopback and must not pass through a proxy.
            proxy.mode = ide_core::settings::ProxyMode::None;
        }
        // Also used by synchronous hosts and callers already inside a Tokio runtime.
        std::thread::scope(|scope| {
            scope
                .spawn(move || {
                    tokio::runtime::Builder::new_current_thread().enable_all().build()?.block_on(async {
                        let method = if upload.is_some() { Method::PUT } else { Method::GET };
                        let client = ide_http::client::build_with_redirect(&proxy, reqwest::redirect::Policy::none())?;
                        let mut req = client.request(method, self.url.clone()).timeout(Duration::from_secs(30));
                        if let Some(secret) = password {
                            req = req.basic_auth(&self.login, Some(secret));
                        }
                        if let Some((body, tag)) = upload {
                            req = req.header(header::CONTENT_TYPE, "application/json").body(body.to_vec());
                            req = match tag {
                                Some(tag) => req.header(header::IF_MATCH, tag),
                                None => req.header(header::IF_NONE_MATCH, "*"),
                            };
                        }
                        let network =
                            |_| IdeError::invalid("WebDAV connection failed. Check the server and certificate.");
                        let mut response = req.send().await.map_err(network)?;
                        match response.status() {
                            StatusCode::NOT_FOUND if upload.is_none() => return Ok((Files::new(), None)),
                            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                                return Err(IdeError::invalid("WebDAV authentication failed."));
                            }
                            StatusCode::PRECONDITION_FAILED | StatusCode::CONFLICT => {
                                return Err(IdeError::new(
                                    ErrorKind::OutOfSync,
                                    "WebDAV settings changed during sync. Sync again to review changes.",
                                ));
                            }
                            status if !status.is_success() => {
                                return Err(IdeError::invalid(format!("WebDAV returned HTTP {}.", status.as_u16())));
                            }
                            _ => {}
                        }
                        if upload.is_some() {
                            return Ok((Files::new(), None));
                        }
                        let tag = response
                            .headers()
                            .get(header::ETAG)
                            .and_then(|v| v.to_str().ok())
                            .filter(|v| {
                                v.len() >= 2
                                    && v.starts_with('"')
                                    && v.ends_with('"')
                                    && !v[1..v.len() - 1].contains('"')
                            })
                            .ok_or_else(|| {
                                IdeError::invalid(
                                    "WebDAV requires a strong ETag to prevent overwriting concurrent edits.",
                                )
                            })?
                            .to_owned();
                        let mut data = vec![];
                        while let Some(chunk) = response.chunk().await.map_err(network)? {
                            if data.len() + chunk.len() > LIMIT {
                                return Err(too_large());
                            }
                            data.extend_from_slice(&chunk);
                        }
                        let files = serde_json::from_slice(&data)
                            .map_err(|_| IdeError::invalid("Invalid WebDAV settings file."))?;
                        Ok((files, Some(tag)))
                    })
                })
                .join()
                .map_err(|_| IdeError::internal("WebDAV worker stopped"))?
        })
    }
}

fn too_large() -> IdeError {
    IdeError::invalid("WebDAV settings exceed 8 MiB.")
}

/// Check the applied destination without changing either side. Save a new password only after
/// the server accepted the request. An empty field reuses the credential for this exact account.
pub fn check(host: &Host, expected: &str, password: &str) -> IdeResult<bool> {
    let _running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    let config = host.global_settings.effective().settings_sync;
    if !config.use_webdav || destination(&config) != expected {
        return Err(IdeError::invalid("Apply the WebDAV destination first."));
    }
    let account = Account::new(host, &config)?;
    let password = if password.is_empty() { None } else { Some(password) };
    if password.is_some() && account.login.is_empty() {
        return Err(IdeError::invalid("Enter and apply a login before saving a password."));
    }
    let saved = if password.is_none() { account.password()? } else { None };
    let (_, tag) = account.request(host, password.or(saved.as_deref()), None)?;
    if let Some(password) = password {
        account.passwords.set(&account.id, password)?;
    }
    Ok(tag.is_some())
}

pub(super) fn base(host: &Host, config: &SettingsSyncSettings) -> IdeResult<Option<Files>> {
    let cache = Account::new(host, config)?.cache;
    match std::fs::read(cache) {
        Ok(data) => {
            serde_json::from_slice(&data).map(Some).map_err(|_| IdeError::invalid("Invalid WebDAV sync cache."))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn sync(host: &Host, config: &SettingsSyncSettings, merge: Merge<'_>) -> IdeResult<SettingsSyncResult> {
    let account = Account::new(host, config)?;
    let password = account.password()?;
    let base = base(host, config)?;
    let (remote, tag) = account.request(host, password.as_deref(), None)?;
    let mut synced = base.clone().unwrap_or_default();
    let initial = host.global_settings.global_layer()?;
    let result = merge.apply(remote, base, |files, changed| {
        let data = serde_json::to_vec(files).map_err(|_| IdeError::internal("Could not encode WebDAV settings."))?;
        if data.len() > LIMIT {
            return Err(too_large());
        }
        if &host.global_settings.effective().settings_sync != config {
            return Err(IdeError::invalid("The WebDAV configuration changed. Sync again."));
        }
        std::fs::create_dir_all(&host.data_dir)?;
        if changed {
            account.request(host, password.as_deref(), Some((&data, tag.as_deref())))?;
        }
        if host.global_settings.global_layer()? != initial {
            return Err(IdeError::new(ErrorKind::OutOfSync, "Local settings changed. Sync again."));
        }
        // Leave each disabled category at the version this profile last applied.
        for key in merge
            .enabled
            .iter()
            .map(|c| categories::file_name(c))
            .chain(merge.machine.map(|_| categories::PLUGINS_FILE.to_owned()))
        {
            if let Some(value) = files.get(&key) {
                synced.insert(key, value.clone());
            }
        }
        Ok(())
    })?;
    // A failed local write must not advance the merge base. Otherwise a retry could publish
    // the old local value as a fresh edit over the value the server already accepted.
    if !result.needs_choice {
        let bytes = serde_json::to_vec(&synced).map_err(|_| IdeError::internal("Could not cache WebDAV settings."))?;
        ide_vfs::write_atomic_private(&account.cache, &bytes)?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_secrets_and_insecure_urls_and_accepts_a_collection() {
        for url in
            ["http://example.org/", "https://name:pw@example.org/", "https://example.org/?token=pw", "file:///tmp"]
        {
            let err = validate_url(url).unwrap_err();
            assert!(!err.message.contains("pw"));
        }
        assert_eq!(validate_url("https://host/dav/").unwrap().as_str(), "https://host/dav/openidea-settings.json");
    }
}
