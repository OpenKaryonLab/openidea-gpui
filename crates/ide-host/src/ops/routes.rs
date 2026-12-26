//! The HTTP endpoints a project declares: a scan for the files that could declare a route (Spring, Micronaut and
//! JAX-RS, Flask, FastAPI and Django, Laravel and Symfony, ASP.NET Core, Node.js, Go) and their list, which Search
//! Everywhere, the Endpoints tool window and the editor's endpoint icons show. Each framework has its parser in a
//! module of its own.

use crate::Host;
use ide_command::command;
use ide_core::IdeResult;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

mod aspnet;
mod django;
mod go;
mod jvm;
mod node;
mod php;
mod python;
mod request;
mod source;

/// Files handed out at most, and bytes in total: the controllers and HTTP clients of a
/// large multi-project tree fit well inside these, and they are indexed once.
const MAX_FILES: usize = 8192;
const MAX_BYTES: usize = 128 << 20;
/// A single source bigger than this is not a controller.
const MAX_FILE_BYTES: u64 = 4 << 20;

#[derive(Clone, Debug)]
pub struct RouteSource {
    pub path: ide_core::IpcPath,
    pub text: String,
}

/// A text filter within [`RouteFiles`]: a file matches when it contains one of `words`
/// and one of `owners` (when `owners` is non-empty).
#[derive(Clone, Copy)]
struct RouteRule {
    words: &'static [&'static str],
    owners: &'static [&'static str],
}

impl RouteRule {
    fn matches(&self, text: &str) -> bool {
        self.words.iter().any(|w| text.contains(w))
            && (self.owners.is_empty() || self.owners.iter().any(|w| text.contains(w)))
    }
}

/// Which files a framework's routes can live in: a file matches at least one of `rules`.
#[derive(Clone, Copy)]
pub(crate) struct RouteFiles {
    extensions: &'static [&'static str],
    rules: &'static [RouteRule],
    /// Folders whose files declare no route of the project.
    skipped: &'static [&'static str],
    /// Generated-source folders of a build, relative to the folder of its build file (`pom.xml`,
    /// `build.gradle(.kts)`): ignored by the project's VCS rules, but sources all the same.
    generated: &'static [&'static str],
}

/// Installed packages (a virtualenv the ignore rules don't cover) declare their own examples.
const PACKAGES: &[&str] = &["site-packages"];

/// Java / Kotlin web routes:
/// - Spring Web: sources that name a request mapping annotation and a controller, a Feign client
///   or an interface (such as an OpenAPI-generated `…Api`), excluding MapStruct `@Mapping` DTOs;
///   and every controller, since its mappings may all be on the interface it implements.
/// - JAX-RS (`jakarta.ws.rs` / `javax.ws.rs`): resources, `Application` subclasses, custom
///   `@HttpMethod` meta-annotations and sub-resources without a class-level `@Path`.
/// - Micronaut: controllers and the interfaces and base classes whose mappings they inherit.
///
/// Generated interfaces live in the build's output.
pub(crate) const SPRING: RouteFiles = RouteFiles {
    extensions: &["java", "kt", "kts"],
    rules: &[
        RouteRule {
            words: &["RequestMapping", "GetMapping", "PostMapping", "PutMapping", "DeleteMapping", "PatchMapping"],
            owners: &["Controller", "FeignClient", "interface"],
        },
        RouteRule {
            words: &["@RestController", "@Controller", "annotation.RestController", "stereotype.Controller"],
            owners: &[],
        },
        RouteRule {
            words: &["jakarta.ws.rs", "javax.ws.rs"],
            owners: &["Path", "Application", "HttpMethod", "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"],
        },
        RouteRule { words: &["io.micronaut.http.annotation"], owners: &[] },
    ],
    skipped: PACKAGES,
    generated: &["target/generated-sources", "build/generated"],
};
/// Flask, FastAPI and Django routes: Python sources that import either of the first two (blueprints, routers and
/// the modules registering them all do), Django's URLconfs and the settings that name the root one.
pub(crate) const PYTHON: RouteFiles = RouteFiles {
    extensions: &["py"],
    rules: &[RouteRule {
        words: &["flask", "fastapi", "urlpatterns", "django.urls", "django.conf.urls", "ROOT_URLCONF"],
        owners: &[],
    }],
    skipped: PACKAGES,
    generated: &[],
};
/// Laravel and Symfony routes: PHP sources that call the `Route` facade or carry a `Route`
/// attribute or annotation, and the YAML files that give a route its controller. Not the
/// installed packages, nor what the frameworks generate (Symfony's `var`, Laravel's `storage`).
pub(crate) const PHP: RouteFiles = RouteFiles {
    extensions: &["php", "yaml", "yml"],
    rules: &[RouteRule { words: &["Route::", "#[Route", "@Route", "controller:"], owners: &[] }],
    skipped: &["vendor", "node_modules", "var", "storage"],
    generated: &[],
};

/// ASP.NET Core routes: C# sources that name a controller (conventionally routed ones carry no
/// route attribute), a route attribute or a Minimal API `Map…` call, Razor Pages that declare
/// `@page`, and the project files (a project's conventional routes apply to its own
/// controllers). Not the build output (`bin`, `obj`).
pub(crate) const ASPNET: RouteFiles = RouteFiles {
    extensions: &["cs", "cshtml", "csproj"],
    rules: &[RouteRule {
        words: &[
            "Controller",
            "Route",
            "HttpGet",
            "HttpPost",
            "HttpPut",
            "HttpDelete",
            "HttpPatch",
            "HttpHead",
            "HttpOptions",
            "AcceptVerbs",
            "MapGet",
            "MapPost",
            "MapPut",
            "MapDelete",
            "MapPatch",
            "MapMethods",
            "MapGroup",
            "@page",
            "<Project",
        ],
        owners: &[],
    }],
    skipped: &["bin", "obj", "node_modules"],
    generated: &[],
};

/// Node.js routes (Express, Fastify, NestJS, Koa, Hono): JS/TS sources that import or require
/// one of those frameworks (quoted package specifiers so words like `expression` or `honor` do
/// not match), outside installed packages and build outputs (`node_modules`, `dist`, `build`).
pub(crate) const NODE: RouteFiles = RouteFiles {
    extensions: &["js", "ts", "mjs", "cjs", "mts", "cts", "jsx", "tsx"],
    rules: &[RouteRule {
        words: &[
            "'express'",
            "\"express\"",
            "'express-promise-router'",
            "\"express-promise-router\"",
            "'fastify'",
            "\"fastify\"",
            "'fastify/",
            "\"fastify/",
            "'fastify-plugin'",
            "\"fastify-plugin\"",
            "'@nestjs/",
            "\"@nestjs/",
            "'@koa/router'",
            "\"@koa/router\"",
            "'koa-router'",
            "\"koa-router\"",
            "'koa'",
            "\"koa\"",
            "'hono'",
            "\"hono\"",
            "'hono/",
            "\"hono/",
        ],
        owners: &[],
    }],
    skipped: &["node_modules", "dist", "build"],
    generated: &[],
};

/// Go routes (`net/http`, Gin, Chi, Gorilla mux): sources that import a router or register a
/// route, the constants their paths are made of, and `go.mod`, which says what an import path
/// names. A file with a server's routes often imports no router: it is a field another file
/// declares. Not the installed packages, nor what Go itself leaves out of a build.
const GO: RouteFiles = RouteFiles {
    extensions: &["go", "mod"],
    rules: &[RouteRule {
        words: &[
            "\"github.com/gin-gonic/gin\"",
            "\"github.com/go-chi/chi",
            "\"github.com/gorilla/mux\"",
            "ServeMux",
            "HandleFunc(",
            ".Handle(",
            "StripPrefix(",
            ".GET(",
            ".POST(",
            ".PUT(",
            ".PATCH(",
            ".DELETE(",
            ".Get(\"/",
            ".Post(\"/",
            ".Put(\"/",
            ".Patch(\"/",
            ".Delete(\"/",
            ".Group(",
            ".PathPrefix(",
            ".Subrouter(",
            ".Route(",
            ".Mount(",
            // A constant with a path, and the module of a `go.mod`.
            "= \"/",
            "\ngo 1.",
        ],
        owners: &[],
    }],
    skipped: &["vendor", "node_modules", "testdata"],
    generated: &[],
};

impl RouteFiles {
    fn declares_routes(&self, path: &Path) -> bool {
        path.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| self.extensions.iter().any(|ext| e.eq_ignore_ascii_case(ext)))
            && !path.components().any(|c| self.skipped.iter().any(|folder| c.as_os_str() == *folder))
            // Go tests register routes of their own.
            && !path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.ends_with("_test.go"))
    }
}

const BUILD_FILES: &[&str] = &["pom.xml", "build.gradle", "build.gradle.kts"];

/// What the scan has gathered: the route sources and their size, within the budgets.
struct Found {
    files: Mutex<Vec<RouteSource>>,
    bytes: AtomicUsize,
    truncated: AtomicBool,
}

impl Found {
    /// Keeps `path` when its text names a route of `kind`.
    fn consider(&self, kind: RouteFiles, path: &Path) {
        if self.bytes.load(Ordering::Relaxed) >= MAX_BYTES {
            self.truncated.store(true, Ordering::Relaxed);
            return;
        }
        if std::fs::metadata(path).map_or(true, |m| m.len() > MAX_FILE_BYTES) {
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else { return };
        // Only a file that names a mapping annotation (or imports the framework) is worth parsing.
        if !kind.rules.iter().any(|rule| rule.matches(&text)) {
            return;
        }
        let Ok(mut files) = self.files.lock() else { return };
        if files.len() >= MAX_FILES {
            self.truncated.store(true, Ordering::Relaxed);
            return;
        }
        self.bytes.fetch_add(text.len(), Ordering::Relaxed);
        files.push(RouteSource { path: path.to_path_buf().into(), text });
    }
}

/// Files under `root` whose text names a route: `ignore` rules and `excludes`
/// decide what counts. A build's generated sources
/// (`kind.generated`, next to a build file the walk met) are read although the VCS ignores them.
pub(crate) fn sources_in(root: &Path, excludes: &[String], kind: RouteFiles) -> Vec<RouteSource> {
    let found = Found { files: Mutex::new(Vec::new()), bytes: AtomicUsize::new(0), truncated: AtomicBool::new(false) };
    let builds: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
    ide_vfs::walk_files(root, excludes, |path| {
        if !kind.generated.is_empty()
            && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| BUILD_FILES.contains(&n))
            && let (Some(dir), Ok(mut builds)) = (path.parent(), builds.lock())
        {
            builds.push(dir.to_path_buf());
        }
        if kind.declares_routes(path.strip_prefix(root).unwrap_or(path)) {
            found.consider(kind, path);
        }
    });
    let mut builds = builds.into_inner().unwrap_or_default();
    builds.sort();
    builds.dedup();
    for dir in builds {
        for generated in kind.generated {
            walk_generated(&dir.join(generated), kind, &found, 0);
        }
    }
    let mut files = found.files.into_inner().unwrap_or_default();
    if found.truncated.into_inner() {
        tracing::warn!(
            "routes: more than {MAX_FILES} files or {MAX_BYTES} bytes of route sources under {root:?}; the rest is left out"
        );
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    // A generated folder the VCS doesn't ignore was walked already.
    files.dedup_by(|a, b| a.path == b.path);
    files
}

/// The sources under a generated-source folder. Generators write a shallow tree (`openapi/src/
/// main/java/<package>`), so the depth is bounded instead of following VCS rules.
fn walk_generated(dir: &Path, kind: RouteFiles, found: &Found, depth: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else { continue };
        let path = entry.path();
        if file_type.is_dir() && depth < 16 {
            walk_generated(&path, kind, found, depth + 1);
        } else if file_type.is_file() && kind.declares_routes(&path) {
            found.consider(kind, &path);
        }
    }
}

/// The folders to scan: the project folder itself first, then content roots outside it
/// (`content_roots` lists only the ones outside, so the project folder is never implied —
/// forgetting it scans nothing).
fn scan_roots(root: &Path, content_roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots = vec![root.to_path_buf()];
    roots.extend(content_roots);
    roots
}

const KINDS: &[RouteFiles] = &[SPRING, PYTHON, PHP, ASPNET, NODE, GO];
/// Java and Kotlin sources that call an endpoint: the clients Find Clients lists.
const CLIENTS: RouteFiles = RouteFiles {
    extensions: &["java", "kt"],
    rules: &[RouteRule { words: &["FeignClient", "RestTemplate", "WebClient", "RestClient"], owners: &[] }],
    skipped: PACKAGES,
    generated: &[],
};

/// The project's files of `kinds`. Walks the whole tree, so it runs on the blocking pool.
async fn route_sources(host: &Host, window: &str, kinds: &'static [RouteFiles]) -> IdeResult<Vec<RouteSource>> {
    let project = host.project(window)?;
    host.blocking(move || {
        let mut out = Vec::new();
        let roots = scan_roots(&project.root, project.content_roots());
        for root in &roots {
            let excludes = project.search_excludes_in(root);
            kinds.iter().for_each(|kind| out.extend(sources_in(root, &excludes, *kind)));
        }
        let named = python::named_modules(&out, &roots);
        out.extend(named);
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out.dedup_by(|a, b| a.path == b.path);
        tracing::debug!("routes: {} route sources under {:?}", out.len(), project.root);
        Ok(out)
    })
    .await
}

/// One HTTP endpoint found in a route source.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    /// `GET`, `POST`, ..., or `ANY` for a mapping without a method.
    pub method: String,
    /// `Spring`, `JAX-RS`, `Express`, …
    pub framework: String,
    /// The whole path, its parameters as `{name}`.
    pub url: String,
    /// The class or module that declares it.
    pub controller: String,
    pub method_name: String,
    pub path: ide_core::IpcPath,
    pub line: u32,
    pub col: u32,
    /// Query parameters, `name` or `name=default`.
    pub query: Vec<String>,
    /// Whether it reads a request body.
    pub body: bool,
}

impl Endpoint {
    /// What answers: `Controller.method`, or the one of them there is.
    pub fn target(&self) -> String {
        let parts = [self.controller.as_str(), self.method_name.as_str()];
        parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(".")
    }
}

/// A caller of an endpoint, as Find Clients lists it.
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EndpointClient {
    /// `Class.method`
    pub name: String,
    pub method: String,
    pub url: String,
    pub path: ide_core::IpcPath,
    pub line: u32,
    pub col: u32,
    /// The client names no service, or the endpoint's service has no known name.
    pub possible: bool,
}

#[allow(clippy::too_many_arguments)]
fn found(
    src: &source::Source,
    path: &Path,
    framework: &str,
    method: &str,
    url: String,
    controller: &str,
    method_name: &str,
    at: usize,
) -> Endpoint {
    let (line, col) = src.position(at);
    Endpoint {
        method: method.to_owned(),
        framework: framework.to_owned(),
        url,
        controller: controller.to_owned(),
        method_name: method_name.to_owned(),
        path: path.to_path_buf().into(),
        line,
        col,
        query: Vec::new(),
        body: false,
    }
}

fn join_url(prefix: &str, path: &str) -> String {
    let segments = prefix.split('/').chain(path.split('/')).filter(|s| !s.is_empty());
    format!("/{}", segments.collect::<Vec<_>>().join("/"))
}

/// Whether two paths meet: a `{parameter}` of either stands for any segment.
fn same_route(a: &str, b: &str) -> bool {
    let segments = |s: &'_ str| s.split('/').filter(|s| !s.is_empty()).map(str::to_owned).collect::<Vec<_>>();
    let (a, b) = (segments(a), segments(b));
    let open = |s: &str| s.starts_with('{') && s.ends_with('}');
    a.len() == b.len() && a.iter().zip(&b).all(|(a, b)| a == b || open(a) || open(b))
}

/// The module a source belongs to: the folder above its `src/`, `app/` of a generated tree or build output, else its own.
pub fn module_dir(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let marks = ["/target/generated-sources/", "/build/generated/", "/src/main/", "/src/"];
    let at = marks.iter().find_map(|m| text.find(m)).or_else(|| text.rfind('/'));
    text[..at.unwrap_or(0)].to_owned()
}

/// A query matches a route when each word is in `METHOD url controller.method`.
fn route_matches(e: &Endpoint, query: &str) -> bool {
    let hay = format!("{} {} {}", e.method, e.url, e.target()).to_lowercase();
    query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

type EndpointCache = Mutex<std::collections::HashMap<PathBuf, Arc<Vec<Endpoint>>>>;
static ENDPOINTS: std::sync::OnceLock<EndpointCache> = std::sync::OnceLock::new();
/// Bumped on every invalidation, so a scan that raced with a file change is not stored.
static EPOCH: AtomicUsize = AtomicUsize::new(0);

fn endpoint_cache() -> &'static EndpointCache {
    ENDPOINTS.get_or_init(Default::default)
}

/// Whether a change of this file can change the endpoint list.
pub fn is_route_source(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| KINDS.iter().any(|k| k.extensions.iter().any(|x| e.eq_ignore_ascii_case(x))))
        && !path.components().any(|c| c.as_os_str() == "node_modules")
}

/// The project's route sources changed on disk: its endpoint list is read again on the next search.
pub(crate) fn sources_changed<'a>(root: &Path, changed: impl IntoIterator<Item = &'a PathBuf>) {
    if changed.into_iter().any(|p| is_route_source(p)) {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut cache) = endpoint_cache().lock() {
            cache.remove(root);
        }
    }
}

async fn project_endpoints(host: &Host, window: &str) -> IdeResult<Arc<Vec<Endpoint>>> {
    let root = host.project(window)?.root.clone();
    if let Some(found) = endpoint_cache().lock().ok().and_then(|c| c.get(&root).cloned()) {
        return Ok(found);
    }
    let epoch = EPOCH.load(Ordering::SeqCst);
    let sources = route_sources(host, window, KINDS).await?;
    let found = Arc::new(host.blocking(move || Ok(index_endpoints(&sources))).await?);
    if EPOCH.load(Ordering::SeqCst) == epoch
        && let Ok(mut cache) = endpoint_cache().lock()
    {
        cache.insert(root, found.clone());
    }
    Ok(found)
}

fn index_endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let jvm = jvm::Jvm::new(sources);
    let mut found = jvm.spring();
    found.extend(jvm.micronaut_routes());
    found.extend(jvm.jaxrs());
    found.extend(python::endpoints(sources));
    found.extend(php::endpoints(sources));
    found.extend(aspnet::endpoints(sources));
    found.extend(node::endpoints(sources));
    found.extend(go::endpoints(sources));
    found.sort_by(|a, b| {
        let key = |e: &Endpoint| (e.url.len(), e.url.clone(), e.method.clone(), e.path.clone(), e.line);
        key(a).cmp(&key(b))
    });
    found.dedup();
    found
}

/// Search Everywhere's Endpoints tab: the HTTP endpoints of the project's route sources that match `query`.
/// The list is built once per project and read again after a route source changes.
#[command(trust = trusted)]
pub async fn routes_search(host: &Host, window: &str, query: String, limit: u32) -> IdeResult<Vec<Endpoint>> {
    let all = project_endpoints(host, window).await?;
    Ok(all.iter().filter(|e| route_matches(e, &query)).take(limit as usize).cloned().collect())
}

/// Every endpoint of the project, for the Endpoints tool window.
#[command(trust = trusted)]
pub async fn routes_list(host: &Host, window: &str) -> IdeResult<Vec<Endpoint>> {
    Ok(project_endpoints(host, window).await?.to_vec())
}

/// The Feign, `RestTemplate`, `WebClient` and `RestClient` calls of a Java or Kotlin endpoint. Those that name
/// another service than the endpoint's (`spring.application.name`) are left out.
#[command(trust = trusted)]
pub async fn routes_clients(host: &Host, window: &str, endpoint: Endpoint) -> IdeResult<Vec<EndpointClient>> {
    let mut sources = route_sources(host, window, &[CLIENTS]).await?;
    let known: std::collections::HashSet<_> = sources.iter().map(|s| s.path.clone()).collect();
    // The other route sources hold the constants the clients' paths may be written with.
    let others = route_sources(host, window, &[SPRING]).await?;
    sources.extend(others.into_iter().filter(|s| !known.contains(&s.path)));
    host.blocking(move || {
        let service = request::service_name(&endpoint.path.0);
        let mut out: Vec<EndpointClient> = jvm::Jvm::new(&sources)
            .callers(&endpoint.method, &endpoint.url)
            .into_iter()
            .filter(|c| service.is_none() || c.service.is_none() || c.service == service)
            .map(|c| EndpointClient {
                possible: service.is_none() || c.service.is_none(),
                name: c.name,
                method: c.method,
                url: c.url,
                path: c.path.into(),
                line: c.line,
                col: c.col,
            })
            .collect();
        out.sort_by_key(|c| c.possible);
        Ok(out)
    })
    .await
}

/// The endpoint as a block of an `.http` file at `file`: the development server's address, or the environment's
/// `host` / `baseUrl` variable when `env` (or `$shared`) sets one.
#[command(trust = trusted)]
pub async fn routes_request(
    host: &Host,
    window: &str,
    endpoint: Endpoint,
    file: ide_core::IpcPath,
    env: Option<String>,
) -> IdeResult<String> {
    let project = host.project(window)?;
    host.blocking(move || {
        let root = project.root.clone();
        let address = request::address(&endpoint, &root);
        // Unreadable environment files: the literal address still works.
        let known = ide_http::env::Environments::load(Some(&file.0), Some(&root)).unwrap_or_default();
        Ok(request::block(&endpoint, &address, &known, env.as_deref()))
    })
    .await
}

/// The full URL of an endpoint on its development server, for Copy Full URL.
#[command(trust = trusted)]
pub async fn routes_url(host: &Host, window: &str, endpoint: Endpoint) -> IdeResult<String> {
    let root = host.project(window)?.root.clone();
    host.blocking(move || Ok(format!("{}{}", request::address(&endpoint, &root), endpoint.url))).await
}

ide_command::domain!(routes: routes_search, routes_list, routes_clients, routes_request, routes_url);

#[cfg(test)]
mod tests {
    use super::*;

    /// The endpoints of one file in the order of its lines; the index itself lists them by URL.
    fn endpoints_in(path: &Path, text: &str) -> Vec<Endpoint> {
        let mut found = index_endpoints(&[RouteSource { path: path.to_path_buf().into(), text: text.to_owned() }]);
        found.sort_by_key(|e| e.line);
        found
    }

    #[test]
    fn spring_and_flask_routes_are_read_from_their_annotations() {
        let java = "@RestController\n@RequestMapping(\"/api\")\nclass Menu {\n    @GetMapping(\"/menu/{id}\")\n    String one() {}\n    @PostMapping(\"items\")\n    void add() {}\n}\n";
        let found = endpoints_in(Path::new("Menu.java"), java);
        let got: Vec<_> = found.iter().map(|e| (e.method.as_str(), e.url.as_str(), e.method_name.as_str())).collect();
        assert_eq!(got, [("GET", "/api/menu/{id}", "one"), ("POST", "/api/items", "add")]);
        let py = "@app.route(\"/home\", methods=[\"GET\", \"POST\"])\ndef home():\n    pass\n@router.delete(\"/x\")\ndef gone():\n    pass\n";
        let found = endpoints_in(Path::new("app.py"), py);
        let got: Vec<_> = found.iter().map(|e| (e.method.as_str(), e.url.as_str())).collect();
        assert_eq!(got, [("GET", "/home"), ("POST", "/home"), ("DELETE", "/x")]);
    }

    #[test]
    fn the_project_folder_is_scanned_even_without_other_content_roots() {
        let root = Path::new("/p/demo");
        assert_eq!(scan_roots(root, Vec::new()), [PathBuf::from("/p/demo")]);
        assert_eq!(
            scan_roots(root, vec![PathBuf::from("/p/elsewhere")]),
            [PathBuf::from("/p/demo"), PathBuf::from("/p/elsewhere")]
        );
    }

    #[test]
    fn only_java_and_kotlin_sources_are_read() {
        for (name, expected) in
            [("A.java", true), ("B.kt", true), ("C.kts", true), ("D.txt", false), ("pom.xml", false), ("noext", false)]
        {
            assert_eq!(SPRING.declares_routes(Path::new(name)), expected, "{name}");
        }
    }

    #[test]
    fn python_route_sources_are_read_outside_installed_packages() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = tmp.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("app.py", "from flask import Flask\n");
        write("api/routers/items.py", "from fastapi import APIRouter\n");
        write("shop/models.py", "from django.db import models\n");
        write("shop/settings.py", "ROOT_URLCONF = \"shop.urls\"\n");
        write("shop/urls.py", "from django.urls import path\nurlpatterns = []\n");
        write("util.py", "import os\n");
        write("venv/lib/python3.12/site-packages/flask/app.py", "import flask\n");
        let files = sources_in(tmp.path(), &[], PYTHON);
        let names: Vec<_> = files
            .iter()
            .map(|f| f.path.0.strip_prefix(tmp.path()).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(names, ["api/routers/items.py", "app.py", "shop/settings.py", "shop/urls.py"]);
    }

    #[test]
    fn micronaut_sources_are_read_with_the_types_controllers_inherit_from() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(tmp.path().join(name), text).unwrap();
        write("Users.java", "import io.micronaut.http.annotation.*;\n@Controller(\"/users\") class Users {}");
        write("UsersApi.java", "import io.micronaut.http.annotation.Get;\ninterface UsersApi { @Get void all(); }");
        write("Users.kt", "import io.micronaut.http.annotation.Controller\n@Controller class KtUsers");
        write("Replies.java", "import io.micronaut.http.HttpResponse;\nclass Replies {}");
        let files = sources_in(tmp.path(), &[], SPRING);
        let names: Vec<_> =
            files.iter().map(|f| f.path.0.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Users.java", "Users.kt", "UsersApi.java"]);
    }

    #[test]
    fn files_that_name_no_mapping_are_left_out() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("src")).unwrap();
        std::fs::write(
            tmp.path().join("src/Ctl.java"),
            "@RestController class Ctl { @GetMapping(\"/a\") void a() {} }",
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("src/Client.java"),
            "@FeignClient(\"b\") interface Client { @PostMapping(\"/b\") void b(); }",
        )
        .unwrap();
        std::fs::write(tmp.path().join("src/Plain.java"), "class Plain { void a() {} }").unwrap();
        std::fs::write(tmp.path().join("src/Notes.txt"), "@RestController @GetMapping(\"/a\")").unwrap();
        // MapStruct mappers and other `…Mapping` names declare no route.
        std::fs::write(
            tmp.path().join("src/UserMapper.java"),
            "@Mapper interface UserMapper { @Mapping(target = \"id\") Dto to(User u); }",
        )
        .unwrap();
        std::fs::write(tmp.path().join("src/Dto.java"), "class Dto { RequestMapping meta; }").unwrap();
        let files = sources_in(tmp.path(), &[], SPRING);
        let names: Vec<_> = files.iter().map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Client.java", "Ctl.java"]);
        assert!(files[1].text.contains("@GetMapping"));
    }

    #[test]
    fn go_sources_that_register_or_import_a_router_are_read_outside_vendor_and_tests() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = tmp.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("go.mod", "module example.com/shop\n\ngo 1.25\n");
        write("server/paths.go", "const usersPath = \"/users\"\n");
        write("main.go", "import \"github.com/go-chi/chi/v5\"\n");
        write("server/routes.go", "func (s *server) routes() { s.router.Get(\"/users\", s.users()) }\n");
        write("server/mux.go", "func (s *server) mux() { http.HandleFunc(\"GET /ping\", ping) }\n");
        write("server/headers.go", "func id(r *http.Request) string { return r.Header.Get(\"X-Id\") }\n");
        write("server/routes_test.go", "func TestRoutes(t *testing.T) { http.HandleFunc(\"/fake\", fake) }\n");
        write("server/testdata/src/a.go", "func f() { http.HandleFunc(\"/fixture\", f) }\n");
        write("vendor/github.com/go-chi/chi/v5/mux.go", "import \"github.com/go-chi/chi/v5\"\n");
        let files = sources_in(tmp.path(), &[], GO);
        let found: Vec<String> = files
            .iter()
            .map(|f| Path::new(&*f.path).strip_prefix(tmp.path()).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        assert_eq!(found, ["go.mod", "main.go", "server/mux.go", "server/paths.go", "server/routes.go"]);
    }

    #[test]
    fn excluded_folders_are_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("module/src")).unwrap();
        std::fs::create_dir_all(tmp.path().join("build")).unwrap();
        std::fs::write(tmp.path().join("module/src/A.java"), "@Controller @RequestMapping(\"/a\")").unwrap();
        std::fs::write(tmp.path().join("build/B.java"), "@Controller @RequestMapping(\"/b\")").unwrap();
        let files = sources_in(tmp.path(), &["build/**".to_owned()], SPRING);
        assert_eq!(files.len(), 1, "{:?}", files.iter().map(|f| &f.path).collect::<Vec<_>>());
        assert!(files[0].path.ends_with("module/src/A.java"), "{:?}", files[0].path);
    }

    #[test]
    fn a_comment_that_says_class_does_not_start_a_controller() {
        let java = "@RestController\nclass Menu {\n    /**\n     * A class of its own.\n     */\n    @GetMapping(\"/a\")\n    void a() {}\n}\n";
        let found = endpoints_in(Path::new("Menu.java"), java);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].controller, "Menu");
    }

    #[test]
    fn a_changed_route_source_drops_the_cached_endpoints_of_its_project() {
        let root = PathBuf::from("/p/cache-test");
        endpoint_cache().lock().unwrap().insert(root.clone(), Default::default());
        sources_changed(&root, &[PathBuf::from("/p/cache-test/notes.txt")]);
        assert!(endpoint_cache().lock().unwrap().contains_key(&root));
        sources_changed(&root, &[PathBuf::from("/p/cache-test/A.kt")]);
        assert!(!endpoint_cache().lock().unwrap().contains_key(&root));
    }
}
