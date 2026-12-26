//! An endpoint as a request block of an `.http` file: the address its development server listens on, from the
//! module's own settings, and the environment's host variable in its place when there is one.

use super::source::resolved;
use super::{Endpoint, module_dir};
use ide_http::env::Environments;
use std::collections::HashMap;
use std::path::Path;

/// The addresses the development servers listen on by default.
fn default_address(framework: &str) -> &'static str {
    match framework {
        "Flask" => "http://127.0.0.1:5000",
        "FastAPI" | "Django" | "Laravel" | "Symfony" => "http://127.0.0.1:8000",
        "ASP.NET Core" => "http://localhost:5000",
        "Express" | "Fastify" | "NestJS" | "Koa" | "Hono" => "http://localhost:3000",
        _ => "http://localhost:8080",
    }
}

/// `scheme://host:port[/context]` of the endpoint's module.
pub(super) fn address(endpoint: &Endpoint, root: &Path) -> String {
    let path = &endpoint.path.0;
    let configured = match endpoint.framework.as_str() {
        "Spring" | "JAX-RS" | "Micronaut" => jvm_address(path),
        "ASP.NET Core" => path
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(root))
            .find_map(|d| launch_url(&std::fs::read_to_string(d.join("Properties/launchSettings.json")).ok()?)),
        _ => None,
    };
    configured.unwrap_or_else(|| default_address(&endpoint.framework).to_owned())
}

/// The settings of a JVM module, dotted keys: its `application` files, the active profile's first.
fn jvm_settings(source: &Path) -> Vec<HashMap<String, String>> {
    let resources = Path::new(&module_dir(source)).join("src/main/resources");
    let read = |stem: &str| {
        let dirs = [resources.join("config"), resources.clone()];
        let names = dirs.iter().flat_map(|d| ["properties", "yml", "yaml"].map(|e| d.join(format!("{stem}.{e}"))));
        let texts = names.filter_map(|p| Some((p.extension()? == "properties", std::fs::read_to_string(&p).ok()?)));
        texts.map(|(plain, text)| if plain { properties(&text) } else { yaml(&text) }).collect::<Vec<_>>()
    };
    let base: Vec<_> = ["application", "bootstrap"].into_iter().flat_map(read).collect();
    let active = base.iter().find_map(|c| c.get("spring.profiles.active")).cloned().unwrap_or_default();
    let profiles = active.split(',').map(str::trim).filter(|p| !p.is_empty() && !p.contains(['/', '\\', '$'])).rev();
    profiles.flat_map(|p| read(&format!("application-{p}"))).chain(base).collect()
}

fn setting(settings: &[HashMap<String, String>], keys: &[&str]) -> Option<String> {
    settings.iter().find_map(|c| keys.iter().find_map(|k| c.get(*k))).and_then(|v| resolved(v))
}

fn jvm_address(source: &Path) -> Option<String> {
    let settings = jvm_settings(source);
    let yes = |keys: &[&str]| setting(&settings, keys).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    let micronaut_https = yes(&["micronaut.server.ssl.enabled", "micronaut.ssl.enabled"]);
    let port = if micronaut_https {
        let port = setting(&settings, &["micronaut.server.ssl.port", "micronaut.ssl.port"]);
        Some(port.unwrap_or_else(|| "8443".to_owned()))
    } else {
        setting(&settings, &["server.port", "quarkus.http.port", "micronaut.server.port"])
    };
    let context = setting(
        &settings,
        &[
            "server.servlet.context-path",
            "spring.webflux.base-path",
            "quarkus.http.root-path",
            "micronaut.server.context-path",
        ],
    );
    if port.is_none() && context.is_none() {
        return None;
    }
    // Port 0 is a random one.
    let port = port.filter(|p| p != "0" && p.parse::<u16>().is_ok()).unwrap_or_else(|| "8080".to_owned());
    let https = micronaut_https || setting(&settings, &["server.ssl.key-store", "server.ssl.bundle"]).is_some();
    let context = context.unwrap_or_default();
    let context = context.trim_matches('/');
    let slash = if context.is_empty() { "" } else { "/" };
    Some(format!("{}://localhost:{port}{slash}{context}", if https { "https" } else { "http" }))
}

/// The name a service is known by to its clients.
pub(super) fn service_name(source: &Path) -> Option<String> {
    setting(&jvm_settings(source), &["spring.application.name"])
}

fn properties(text: &str) -> HashMap<String, String> {
    let lines = text.lines().map(str::trim).filter(|l| !l.starts_with(['#', '!']));
    let pairs = lines.filter_map(|l| l.split_once('=').or_else(|| l.split_once(':')));
    pairs.map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned())).collect()
}

/// The scalars of a YAML file's first document, by dotted key.
fn yaml(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut above: Vec<(usize, String)> = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if line.starts_with("---") && !out.is_empty() {
            break;
        }
        if trimmed.is_empty() || trimmed.starts_with(['#', '-']) {
            continue;
        }
        let Some((key, value)) = trimmed.split_once(':') else { continue };
        let indent = line.len() - trimmed.len();
        above.retain(|a| a.0 < indent);
        let key = key.trim().trim_matches(['"', '\'']);
        let full = above.last().map_or_else(|| key.to_owned(), |a| format!("{}.{key}", a.1));
        let value = value.split(" #").next().unwrap_or_default().trim().trim_matches(['"', '\'']);
        if value.is_empty() {
            above.push((indent, full));
        } else {
            out.insert(full, value.to_owned());
        }
    }
    out
}

/// The address of the first `Project` profile, its `http://` one first; a wildcard host as `localhost`.
fn launch_url(text: &str) -> Option<String> {
    let settings: serde_json::Value = serde_json::from_str(&ide_core::jsonc::strip(text)).ok()?;
    settings["profiles"].as_object()?.values().filter(|p| p["commandName"] == "Project").find_map(|p| {
        let urls: Vec<&str> = p["applicationUrl"].as_str()?.split(';').map(str::trim).collect();
        let url = urls.iter().find(|u| u.starts_with("http://")).or(urls.first()).filter(|u| !u.is_empty())?;
        let (scheme, rest) = url.split_once("://")?;
        let any = ["*", "+", "0.0.0.0", "[::]"].into_iter().find_map(|h| rest.strip_prefix(h));
        let rest = any.map_or_else(|| rest.to_owned(), |port| format!("localhost{port}"));
        Some(format!("{scheme}://{}", rest.trim_end_matches('/')))
    })
}

/// The host variable a run would resolve in every environment, with the text that takes the address's place.
fn with_variable(address: &str, known: &Environments, env: Option<&str>) -> Option<String> {
    let (scheme, rest) = address.split_once("://")?;
    let context = rest.find('/').map_or("", |at| &rest[at..]);
    let name = ["host", "baseUrl"].into_iter().find(|n| known.variables(env).contains_key(*n))?;
    let names = known.names();
    let all = std::iter::once(None).chain(names.iter().map(|n| Some(n.as_str())));
    let values: Vec<String> = all.filter_map(|e| known.variables(e).remove(name)).filter(|v| !v.is_empty()).collect();
    // One text has to suit every environment's value.
    let uniform = |test: &dyn Fn(&str) -> bool| {
        let first = values.first().is_some_and(|v| test(v));
        values.iter().all(|v| test(v) == first).then_some(first)
    };
    let with_scheme = uniform(&|v| v.contains("://"))?;
    if values.is_empty() || uniform(&|v| v.ends_with('/'))? {
        return None;
    }
    let holds_context = !context.is_empty() && uniform(&|v| v.ends_with(context))?;
    let scheme = if with_scheme { String::new() } else { format!("{scheme}://") };
    Some(format!("{scheme}{{{{{name}}}}}{}", if holds_context { "" } else { context }))
}

pub(super) fn block(endpoint: &Endpoint, address: &str, known: &Environments, env: Option<&str>) -> String {
    let address = with_variable(address, known, env).unwrap_or_else(|| address.to_owned());
    let method = if endpoint.method == "ANY" { "GET" } else { endpoint.method.as_str() };
    let path = endpoint.url.replace('{', "{{").replace('}', "}}");
    let query = endpoint.query.iter().map(|q| match q.split_once('=') {
        Some(_) => q.clone(),
        None => format!("{q}={{{{{q}}}}}"),
    });
    let query = query.collect::<Vec<_>>().join("&");
    let sign = if query.is_empty() { "" } else { "?" };
    let target = endpoint.target();
    let title = if target.is_empty() { format!("{method} {}", endpoint.url) } else { target };
    let body = if endpoint.body { "Content-Type: application/json\n\n{}\n" } else { "" };
    format!("### {title}\n{method} {address}{path}{sign}{query}\n{body}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(path: &Path, framework: &str) -> Endpoint {
        Endpoint {
            method: "POST".into(),
            framework: framework.into(),
            url: "/users/{id}".into(),
            controller: "Users".into(),
            method_name: "save".into(),
            path: path.to_path_buf().into(),
            line: 0,
            col: 0,
            query: vec!["page=1".into(), "q".into()],
            body: true,
        }
    }

    #[test]
    fn a_spring_request_has_the_modules_port_and_context() {
        let tmp = tempfile::tempdir().unwrap();
        let resources = tmp.path().join("shop/src/main/resources");
        std::fs::create_dir_all(&resources).unwrap();
        std::fs::write(
            resources.join("application.yml"),
            "spring:\n  application:\n    name: shop\n  profiles:\n    active: dev\nserver:\n  port: ${PORT:9000}\n  servlet:\n    context-path: /shop # it\n",
        )
        .unwrap();
        let source = tmp.path().join("shop/src/main/java/a/Users.java");
        let e = endpoint(&source, "Spring");
        assert_eq!(address(&e, tmp.path()), "http://localhost:9000/shop");
        std::fs::write(resources.join("application-dev.properties"), "server.port=9100\n").unwrap();
        assert_eq!(address(&e, tmp.path()), "http://localhost:9100/shop");
        assert_eq!(service_name(&source).as_deref(), Some("shop"));
        let none = Environments::default();
        assert_eq!(
            block(&e, "http://localhost:9100/shop", &none, None),
            "### Users.save\nPOST http://localhost:9100/shop/users/{{id}}?page=1&q={{q}}\nContent-Type: application/json\n\n{}\n"
        );
    }

    #[test]
    fn nested_placeholders_have_the_innermost_default() {
        for (value, expected) in [
            ("8080", Some("8080")),
            ("${PORT:8081}", Some("8081")),
            ("${PORT}", None),
            ("${PORT:${SERVER_PORT:8181}}", Some("8181")),
            ("${A:${B:${C:8181}}}", Some("8181")),
            ("${BASE:/${NAME:shop}/v1}", Some("/shop/v1")),
            ("${PORT_${ENV:dev}:8181}", Some("8181")),
            ("${BASE:/{tenant}}/${VERSION:v1}", Some("/{tenant}/v1")),
            ("${BASE:/{id:[0-9]{3}}}", Some("/{id:[0-9]{3}}")),
            ("${PORT:${SERVER_PORT}}", None),
            ("${BASE:/${NAME}}", None),
        ] {
            assert_eq!(resolved(value).as_deref(), expected, "{value}");
        }
    }

    #[test]
    fn a_micronaut_request_has_its_port_context_and_tls() {
        let tmp = tempfile::tempdir().unwrap();
        let resources = tmp.path().join("src/main/resources");
        std::fs::create_dir_all(&resources).unwrap();
        let e = endpoint(&tmp.path().join("src/main/java/a/Users.java"), "Micronaut");
        for (yaml, expected) in [
            ("micronaut:\n  server:\n    port: 8085\n    context-path: /shop\n", "http://localhost:8085/shop"),
            ("micronaut:\n  server:\n    port: -1\n", "http://localhost:8080"),
            ("micronaut:\n  server:\n    port: 8085\n    ssl:\n      enabled: true\n", "https://localhost:8443"),
            ("micronaut:\n  ssl:\n    enabled: true\n    port: 9443\n", "https://localhost:9443"),
            ("micronaut:\n  server:\n    port: 8085\n    ssl:\n      enabled: false\n", "http://localhost:8085"),
        ] {
            std::fs::write(resources.join("application.yml"), yaml).unwrap();
            assert_eq!(address(&e, tmp.path()), expected, "{yaml}");
        }
    }

    #[test]
    fn an_environments_host_variable_replaces_the_address() {
        let line = |json: &str, env: Option<&str>| {
            let known = Environments::from_json(json, "{}").unwrap();
            let text = block(&endpoint(Path::new("/p/a.js"), "Express"), "http://localhost:3000", &known, env);
            text.lines().nth(1).unwrap().split('?').next().unwrap().to_owned()
        };
        assert_eq!(line(r#"{"dev":{"host":"localhost:3000"}}"#, Some("dev")), "POST http://{{host}}/users/{{id}}");
        assert_eq!(line(r#"{"$shared":{"baseUrl":"https://x.test"}}"#, None), "POST {{baseUrl}}/users/{{id}}");
        // No environment is chosen, or their values need different texts: the address itself.
        assert_eq!(line(r#"{"dev":{"host":"localhost:3000"}}"#, None), "POST http://localhost:3000/users/{{id}}");
        assert_eq!(
            line(r#"{"dev":{"host":"a"},"prod":{"host":"https://b"}}"#, Some("dev")),
            "POST http://localhost:3000/users/{{id}}"
        );
    }

    #[test]
    fn an_aspnet_request_has_the_launch_profiles_address() {
        let json = r#"{"profiles":{"IIS":{"commandName":"IISExpress"},"app":{"commandName":"Project","applicationUrl":"https://localhost:7001;http://*:5001"}}}"#;
        assert_eq!(launch_url(json).as_deref(), Some("http://localhost:5001"));
        let commented = r#"// Local profiles
{
  "profiles": {
    // "old": { "commandName": "Project", "applicationUrl": "http://localhost:1" },
    "http": {
      "commandName": "Project", /* Kestrel */
      "applicationUrl": "https://localhost:7180;http://localhost:5180",
    },
  },
}
"#;
        assert_eq!(launch_url(commented).as_deref(), Some("http://localhost:5180"));
        assert_eq!(launch_url("{ nope"), None);
    }
}
