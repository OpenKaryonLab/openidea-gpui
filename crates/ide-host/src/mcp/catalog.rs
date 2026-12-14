//! Browsing is read-only. Keep only public package coordinates and the names of
//! inputs, never values, defaults, credentials or arbitrary runtime arguments.
use ide_agent::{McpKeyValue, McpScope, McpServerInput, McpTransport};
use ide_core::proxy_settings::{ProxyMode, ProxySettings};
use ide_core::{IdeError, IdeResult};
use serde_json::Value;
use std::time::Duration;
use url::Url;

pub const REGISTRY: &str = "https://registry.modelcontextprotocol.io/v0.1/servers";

#[derive(Debug)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub next: Option<String>,
    pub skipped: usize,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub package: String,
    pub version: String,
    pub kind: String,
    pub launch: String,
    pub inputs: Vec<String>,
    pub(crate) connection: McpServerInput,
}

fn plain(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        && value.as_bytes()[0].is_ascii_alphanumeric()
}

fn name(value: &str) -> bool {
    value.len() <= 256 && value.split('/').all(plain)
}

/// An OCI image reference, `[host[:port]/]name[/name…][:tag]`, and its tag.
fn image(id: &str) -> Option<(&str, Option<&str>)> {
    let (path, tag) = match id.rsplit_once(':') {
        Some((path, tag)) if !tag.contains('/') => (path, Some(tag)),
        _ => (id, None),
    };
    let mut segments = path.split('/');
    let first = segments.next()?;
    let host = match first.split_once(':') {
        Some((host, port)) => {
            path.contains('/')
                && plain(host)
                && (1..=5).contains(&port.len())
                && port.bytes().all(|c| c.is_ascii_digit())
        }
        None => plain(first),
    };
    (id.len() <= 256 && host && segments.all(plain) && tag.is_none_or(plain)).then_some((path, tag))
}

fn inputs(data: &Value, headers: bool) -> Option<(Vec<String>, Vec<McpKeyValue>)> {
    let mut names = Vec::new();
    let mut values = Vec::new();
    if !data.is_null() {
        for item in data.as_array()? {
            let key = item["name"].as_str()?;
            if key.is_empty()
                || key.len() > 128
                || !key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || (headers && c == b'-'))
            {
                return None;
            }
            let suffix = if item["isRequired"] == true { " (required)" } else { "" };
            names.push(format!("{key}{suffix}"));
            values.push(McpKeyValue { name: key.into(), value: String::new() });
        }
    }
    Some((names, values))
}

fn connection(server: &Value) -> Option<McpServerInput> {
    let id = server["name"].as_str().filter(|s| name(s))?;
    Some(McpServerInput {
        id: None,
        name: id.replace('/', "-"),
        scope: McpScope::User,
        transport: McpTransport::Stdio,
        enabled: false,
        command: None,
        args: vec![],
        env: vec![],
        url: None,
        headers: vec![],
        agents: vec![],
    })
}

fn package(server: &Value, pkg: &Value) -> Option<Entry> {
    let mut connection = connection(server)?;
    if pkg.pointer("/transport/type").is_some_and(|t| t != "stdio") {
        return None;
    }
    let kind = pkg["registryType"].as_str()?;
    let id = pkg["identifier"].as_str()?;
    // The registry gives an image with its tag and no version.
    let tag = if kind == "oci" { image(id)?.1 } else { None };
    let version =
        tag.or_else(|| pkg["version"].as_str()).or_else(|| server["version"].as_str()).filter(|s| plain(s))?;
    let (mut required, env) = inputs(&pkg["environmentVariables"], false)?;
    let (cmd, mut args) = match kind {
        "npm" if plain(id) || id.strip_prefix('@').is_some_and(|s| name(s) && s.split('/').count() == 2) => {
            ("npx", vec!["-y".into(), format!("{id}@{version}")])
        }
        "pypi" if plain(id) => ("uvx", vec![format!("{id}=={version}")]),
        "oci" => {
            let mut args = vec!["run".into(), "--rm".into(), "-i".into()];
            for v in &env {
                args.extend(["-e".into(), v.name.clone()]);
            }
            args.push(if tag.is_some() { id.into() } else { format!("{id}:{version}") });
            ("docker", args)
        }
        _ => return None,
    };
    // Never let an untrusted record supply switches to the package manager.
    // User-supplied arguments appear only as named placeholders after the package.
    for item in pkg["packageArguments"].as_array().into_iter().flatten() {
        let key = item["name"].as_str().or_else(|| item["valueHint"].as_str()).unwrap_or("argument");
        let bare = key.trim_start_matches('-');
        if !plain(bare) {
            return None;
        }
        let required_arg = item["isRequired"] == true;
        required.push(format!("{}{}", key, if required_arg { " (required)" } else { "" }));
        if required_arg {
            if key.starts_with('-') {
                args.push(key.into());
            }
            args.push(format!("<{bare}>"));
        }
    }
    let launch = format!("{cmd} {}", args.join(" "));
    connection.command = Some(cmd.into());
    connection.args = args;
    connection.env = env;
    Some(Entry {
        name: server["name"].as_str()?.into(),
        kind: kind.into(),
        package: id.into(),
        version: version.into(),
        launch,
        inputs: required,
        connection,
    })
}

fn remote(server: &Value, remote: &Value) -> Option<Entry> {
    let mut connection = connection(server)?;
    let kind = remote["type"].as_str()?;
    connection.transport = match kind {
        "streamable-http" => McpTransport::Http,
        "sse" => McpTransport::Sse,
        _ => return None,
    };
    let url = endpoint(remote["url"].as_str()?).ok()?;
    if url.scheme() != "https" {
        return None;
    }
    let (inputs, headers) = inputs(&remote["headers"], true)?;
    connection.headers = headers;
    connection.url = Some(url.to_string());
    Some(Entry {
        name: server["name"].as_str()?.into(),
        kind: kind.into(),
        package: url.host_str()?.into(),
        version: server["version"].as_str().filter(|s| plain(s))?.into(),
        launch: url.to_string(),
        inputs,
        connection,
    })
}

fn invalid() -> IdeError {
    IdeError::invalid("The registry returned an invalid page.")
}

fn parse(data: &[u8]) -> IdeResult<Page> {
    let root: Value = serde_json::from_slice(data).map_err(|_| invalid())?;
    let servers = root["servers"].as_array().ok_or_else(invalid)?;
    let mut entries = Vec::new();
    let mut skipped = 0;
    for record in servers {
        let server = record.get("server").unwrap_or(record);
        let before = entries.len();
        for item in server["packages"].as_array().into_iter().flatten() {
            entries.extend(package(server, item));
        }
        for item in server["remotes"].as_array().into_iter().flatten() {
            entries.extend(remote(server, item));
        }
        if before == entries.len() {
            skipped += 1;
        }
    }
    let next = match &root["metadata"]["nextCursor"] {
        Value::Null => None,
        Value::String(s) if s.is_empty() => None,
        Value::String(s) if s.len() <= 4096 => Some(s.clone()),
        _ => return Err(invalid()),
    };
    Ok(Page { entries, next, skipped })
}

fn loopback(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn endpoint(value: &str) -> IdeResult<Url> {
    let error = || {
        IdeError::invalid("Use an HTTPS registry URL without credentials or query parameters, or a local test server.")
    };
    let url = Url::parse(value).map_err(|_| error())?;
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !(url.scheme() == "https" || (url.scheme() == "http" && loopback(&url)))
    {
        return Err(error());
    }
    Ok(url)
}

pub async fn browse(base: String, search: String, cursor: Option<String>) -> IdeResult<Page> {
    let mut url = endpoint(base.trim())?;
    let client = if loopback(&url) {
        let direct = ProxySettings { mode: ProxyMode::None, ..Default::default() };
        ide_http::client::build_with_redirect(&direct, reqwest::redirect::Policy::none())?
    } else {
        ide_http::client::shared_without_redirects()?
    };
    url.query_pairs_mut().append_pair("limit", "25").append_pair("version", "latest");
    if !search.trim().is_empty() {
        url.query_pairs_mut().append_pair("search", search.trim());
    }
    if let Some(cursor) = &cursor {
        url.query_pairs_mut().append_pair("cursor", cursor);
    }
    let failed = |_| IdeError::unavailable("The registry is unavailable. Check the address and try again.");
    let mut response = client.get(url).timeout(Duration::from_secs(15)).send().await.map_err(failed)?;
    if !response.status().is_success() {
        return Err(IdeError::unavailable(format!("Registry request failed (HTTP {}).", response.status().as_u16())));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(failed)? {
        if bytes.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk);
    }
    let page = parse(&bytes)?;
    if cursor.is_some() && page.next == cursor {
        return Err(invalid());
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oci_images_keep_their_tag_and_registry_port() {
        let page = |id: &str, version: Option<&str>| {
            let mut pkg = serde_json::json!({ "registryType": "oci", "identifier": id });
            if let Some(v) = version {
                pkg["version"] = v.into();
            }
            let record =
                serde_json::json!({ "servers": [{ "server": { "name": "io.github.x/y", "packages": [pkg] } }] });
            parse(record.to_string().as_bytes()).unwrap().entries.into_iter().next()
        };
        let launch = |id, version| page(id, version).map(|e| (e.launch, e.version));
        let run = |image: &str, version: &str| Some((format!("docker run --rm -i {image}"), version.to_owned()));
        assert_eq!(launch("ghcr.io/x/y:1.0.1", None), run("ghcr.io/x/y:1.0.1", "1.0.1"));
        assert_eq!(launch("localhost:5000/team/tool:2.0", None), run("localhost:5000/team/tool:2.0", "2.0"));
        assert_eq!(launch("localhost:5000/team/tool", Some("3")), run("localhost:5000/team/tool:3", "3"));
        assert_eq!(launch("docker.io/acme/tool", Some("4.1")), run("docker.io/acme/tool:4.1", "4.1"));
        for rejected in
            ["x/y", "ghcr.io/x/y:", "host:port/x:1", "x/y:--privileged", "-x/y:1", "x//y:1", "x/y@sha256:00"]
        {
            assert!(page(rejected, None).is_none(), "{rejected}");
        }
    }
}
