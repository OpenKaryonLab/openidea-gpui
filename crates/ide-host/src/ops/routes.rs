//! Web framework routes, source side: the project's files that could declare a route
//! (Spring's Java and Kotlin, Flask's and FastAPI's Python), with their text. The UI owns
//! the parsers and the index they feed, so this side stays a cheap scan.

use crate::Host;
use ide_command::command;
use ide_core::IdeResult;
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use specta::Type;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Files handed out at most, and bytes in total: the controllers and HTTP clients of a
/// large multi-project tree fit well inside these, and the UI indexes them once.
const MAX_FILES: usize = 8192;
const MAX_BYTES: usize = 128 << 20;
/// A single source bigger than this is not a controller.
const MAX_FILE_BYTES: u64 = 4 << 20;

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct RouteSource {
    pub path: ide_core::IpcPath,
    pub text: String,
}

/// Which files a framework's routes can live in: a file names one of `words`, and one of
/// `owners` when there are any.
#[derive(Clone, Copy)]
pub(crate) struct RouteFiles {
    extensions: &'static [&'static str],
    words: &'static [&'static str],
    owners: &'static [&'static str],
}

/// Spring mappings: Java and Kotlin sources that name a request mapping annotation and a
/// controller or Feign client, the only classes the UI reads them from. Other `…Mapping`
/// names (MapStruct's `@Mapping`, mappers, DTOs) would otherwise fill the file budget in a
/// large tree and push real controllers out.
pub(crate) const SPRING: RouteFiles = RouteFiles {
    extensions: &["java", "kt", "kts"],
    words: &["RequestMapping", "GetMapping", "PostMapping", "PutMapping", "DeleteMapping", "PatchMapping"],
    owners: &["Controller", "FeignClient"],
};
/// Flask and FastAPI routes: Python sources that import either (blueprints, routers and the
/// modules registering them all do).
pub(crate) const PYTHON: RouteFiles = RouteFiles { extensions: &["py"], words: &["flask", "fastapi"], owners: &[] };

impl RouteFiles {
    fn declares_routes(&self, path: &Path) -> bool {
        path.extension().and_then(|e| e.to_str()).is_some_and(|e| self.extensions.contains(&e))
            // Installed packages (a virtualenv the ignore rules don't cover) declare their own examples.
            && !path.components().any(|c| c.as_os_str() == "site-packages")
    }
}

/// Files under `root` whose text names a route: `ignore` rules and `excludes`
/// decide what counts, and the UI ranks the matches itself.
pub(crate) fn sources_in(root: &Path, excludes: &[String], kind: RouteFiles) -> Vec<RouteSource> {
    let found: Mutex<Vec<RouteSource>> = Mutex::new(Vec::new());
    let bytes = AtomicUsize::new(0);
    let truncated = AtomicBool::new(false);
    ide_vfs::walk_files(root, excludes, |path| {
        if !kind.declares_routes(path) {
            return;
        }
        if bytes.load(Ordering::Relaxed) >= MAX_BYTES {
            truncated.store(true, Ordering::Relaxed);
            return;
        }
        if std::fs::metadata(path).map_or(true, |m| m.len() > MAX_FILE_BYTES) {
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else { return };
        // Only a file that names a mapping annotation (or imports the framework) is worth parsing.
        if !kind.words.iter().any(|w| text.contains(w))
            || !(kind.owners.is_empty() || kind.owners.iter().any(|w| text.contains(w)))
        {
            return;
        }
        let Ok(mut found) = found.lock() else { return };
        if found.len() >= MAX_FILES {
            truncated.store(true, Ordering::Relaxed);
            return;
        }
        bytes.fetch_add(text.len(), Ordering::Relaxed);
        found.push(RouteSource { path: path.to_path_buf().into(), text });
    });
    let mut files = found.into_inner().unwrap_or_default();
    if truncated.into_inner() {
        tracing::warn!(
            "routes: more than {MAX_FILES} files or {MAX_BYTES} bytes of route sources under {root:?}; the rest is left out"
        );
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// The folders to scan: the project folder itself first, then content roots outside it
/// (`content_roots` lists only the ones outside, so the project folder is never implied —
/// forgetting it scans nothing).
fn scan_roots(root: &Path, content_roots: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots = vec![root.to_path_buf()];
    roots.extend(content_roots);
    roots
}

/// Every mapping source of the project, for the request-path index. Walks the whole tree,
/// so it runs on the blocking pool.
pub async fn spring_route_sources(host: &Host, window: &str) -> IdeResult<Vec<RouteSource>> {
    route_sources(host, window, SPRING, "spring").await
}

/// Every Flask / FastAPI source of the project, for the request-path index.
pub async fn python_route_sources(host: &Host, window: &str) -> IdeResult<Vec<RouteSource>> {
    route_sources(host, window, PYTHON, "python").await
}

async fn route_sources(
    host: &Host,
    window: &str,
    kind: RouteFiles,
    label: &'static str,
) -> IdeResult<Vec<RouteSource>> {
    let project = host.project(window)?;
    host.blocking(move || {
        let mut out = Vec::new();
        for root in scan_roots(&project.root, project.content_roots()) {
            out.extend(sources_in(&root, &project.search_excludes_in(&root), kind));
        }
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out.dedup_by(|a, b| a.path == b.path);
        match out.len() {
            0 => tracing::debug!("{label} routes: no route source under {:?}", project.root),
            n => tracing::info!("{label} routes: {n} route sources under {:?}", project.root),
        }
        Ok(out)
    })
    .await
}

/// One HTTP endpoint found in a route source, as Search Everywhere lists it (`EndpointEntry` of the web).
#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct Endpoint {
    /// `GET`, `POST`, ..., or `ANY` for a mapping without a method.
    pub method: String,
    pub framework: String,
    /// Class-level and method-level mapping joined; `{var}` kept.
    pub url: String,
    pub controller: String,
    pub method_name: String,
    pub path: ide_core::IpcPath,
    pub line: u32,
    pub col: u32,
}

fn join_url(prefix: &str, path: &str) -> String {
    let joined = format!("/{}/{}", prefix.trim_matches('/'), path.trim_matches('/'));
    let joined = joined.split('/').filter(|s| !s.is_empty()).collect::<Vec<_>>().join("/");
    format!("/{joined}")
}

/// Spring's mappings and Flask's / FastAPI's decorators of one file, one line per annotation: a class mapping prefixes the
/// mappings of the methods after it. Annotations that span lines and router prefixes are not followed.
pub(crate) fn endpoints_in(path: &Path, text: &str) -> Vec<Endpoint> {
    let spring = Regex::new(r#"@(Get|Post|Put|Delete|Patch|Request)Mapping\b(?:\(([^)]*)\))?"#).expect("a pattern");
    let quoted = Regex::new(r#""([^"]*)""#).expect("a pattern");
    let verb = Regex::new(r"RequestMethod\.([A-Z]+)").expect("a pattern");
    let class = Regex::new(r"\b(?:class|interface|object)\s+([A-Za-z_][A-Za-z0-9_]*)").expect("a pattern");
    let function = Regex::new(r"(?:\bfun\s+|\bdef\s+|\s)([A-Za-z_][A-Za-z0-9_]*)\s*\(").expect("a pattern");
    let decorator =
        Regex::new(r#"^@\w+\.(get|post|put|delete|patch|route)\(\s*["']([^"']*)["'](.*)"#).expect("a pattern");
    let methods = Regex::new(r#"["']([A-Za-z]+)["']"#).expect("a pattern");
    let python = path.extension().is_some_and(|e| e == "py");
    let (mut prefix, mut controller) = (String::new(), String::new());
    let mut pending: Vec<(String, String, u32)> = Vec::new();
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        let line_no = n as u32;
        if python {
            if let Some(c) = decorator.captures(trimmed) {
                let given = c[3].to_owned();
                let verbs: Vec<String> = if &c[1] == "route" {
                    match given.find("methods") {
                        Some(at) => methods.captures_iter(&given[at..]).map(|m| m[1].to_uppercase()).collect(),
                        None => vec!["GET".into()],
                    }
                } else {
                    vec![c[1].to_uppercase()]
                };
                pending.extend(verbs.into_iter().map(|v| (v, c[2].to_owned(), line_no)));
            } else if let Some(c) = trimmed.strip_prefix("def ").and_then(|_| function.captures(trimmed)) {
                for (method, url, at) in pending.drain(..) {
                    out.push(Endpoint {
                        method,
                        framework: "python".into(),
                        url: join_url("", &url),
                        controller: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
                        method_name: c[1].to_owned(),
                        path: path.to_path_buf().into(),
                        line: at,
                        col: 0,
                    });
                }
            }
            continue;
        }
        let mappings: Vec<_> = spring.captures_iter(trimmed).collect();
        if !mappings.is_empty() && !trimmed.contains("fun ") && !class.is_match(trimmed) {
            for m in mappings {
                let args = m.get(2).map_or("", |a| a.as_str());
                let url = quoted.captures(args).map_or(String::new(), |q| q[1].to_owned());
                let method = match &m[1] {
                    "Request" => verb.captures(args).map_or("ANY".to_owned(), |v| v[1].to_owned()),
                    other => other.to_uppercase(),
                };
                pending.push((method, url, line_no));
            }
            continue;
        }
        let comment = ["//", "/*", "*"].iter().any(|p| trimmed.starts_with(p));
        if let Some(c) = class.captures(trimmed).filter(|_| !comment) {
            prefix = pending.iter().find(|p| p.0 == "ANY").map_or(String::new(), |p| p.1.clone());
            controller = c[1].to_owned();
            pending.clear();
            continue;
        }
        if !pending.is_empty()
            && let Some(c) = function.captures(trimmed)
        {
            for (method, url, at) in pending.drain(..) {
                out.push(Endpoint {
                    method,
                    framework: "spring".into(),
                    url: join_url(&prefix, &url),
                    controller: controller.clone(),
                    method_name: c[1].to_owned(),
                    path: path.to_path_buf().into(),
                    line: at,
                    col: 0,
                });
            }
        }
    }
    out
}

/// A query matches a route when each word is in `METHOD url controller.method`; shorter URLs come first.
fn route_matches(e: &Endpoint, query: &str) -> bool {
    let hay = format!("{} {} {}.{}", e.method, e.url, e.controller, e.method_name).to_lowercase();
    query.split_whitespace().all(|w| hay.contains(&w.to_lowercase()))
}

type EndpointCache = Mutex<std::collections::HashMap<PathBuf, std::sync::Arc<Vec<Endpoint>>>>;
static ENDPOINTS: std::sync::OnceLock<EndpointCache> = std::sync::OnceLock::new();
/// Bumped on every invalidation, so a scan that raced with a file change is not stored.
static EPOCH: AtomicUsize = AtomicUsize::new(0);

fn endpoint_cache() -> &'static EndpointCache {
    ENDPOINTS.get_or_init(Default::default)
}

/// The project's route sources changed on disk: its endpoint list is read again on the next search.
pub(crate) fn sources_changed<'a>(root: &Path, changed: impl IntoIterator<Item = &'a PathBuf>) {
    let routes =
        |p: &PathBuf| p.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "java" | "kt" | "kts" | "py"));
    if changed.into_iter().any(routes) {
        EPOCH.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut cache) = endpoint_cache().lock() {
            cache.remove(root);
        }
    }
}

async fn project_endpoints(host: &Host, window: &str) -> IdeResult<std::sync::Arc<Vec<Endpoint>>> {
    let root = host.project(window)?.root.clone();
    if let Some(found) = endpoint_cache().lock().ok().and_then(|c| c.get(&root).cloned()) {
        return Ok(found);
    }
    let epoch = EPOCH.load(Ordering::SeqCst);
    let mut sources = spring_route_sources(host, window).await?;
    sources.extend(python_route_sources(host, window).await?);
    let found = std::sync::Arc::new(host.blocking(move || Ok(index_endpoints(&sources))).await?);
    if EPOCH.load(Ordering::SeqCst) == epoch
        && let Ok(mut cache) = endpoint_cache().lock()
    {
        cache.insert(root, found.clone());
    }
    Ok(found)
}

fn index_endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let mut found: Vec<Endpoint> = sources.iter().flat_map(|s| endpoints_in(&s.path.0, &s.text)).collect();
    found.sort_by(|a, b| (a.url.len(), &a.url, &a.method).cmp(&(b.url.len(), &b.url, &b.method)));
    found
}

/// Search Everywhere's Endpoints tab: the HTTP endpoints of the project's route sources that match `query`.
/// The list is built once per project and read again after a Java, Kotlin or Python file changes.
#[command(trust = trusted)]
pub async fn routes_search(host: &Host, window: &str, query: String, limit: u32) -> IdeResult<Vec<Endpoint>> {
    let all = project_endpoints(host, window).await?;
    Ok(all.iter().filter(|e| route_matches(e, &query)).take(limit as usize).cloned().collect())
}

ide_command::domain!(routes: routes_search);

#[cfg(test)]
mod tests {
    use super::*;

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
    fn python_sources_that_import_flask_or_fastapi_are_read_outside_installed_packages() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |rel: &str, text: &str| {
            let path = tmp.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write("app.py", "from flask import Flask\n");
        write("api/routers/items.py", "from fastapi import APIRouter\n");
        write("util.py", "import os\n");
        write("venv/lib/python3.12/site-packages/flask/app.py", "import flask\n");
        let files = sources_in(tmp.path(), &[], PYTHON);
        assert_eq!(files.len(), 2, "{:?}", files.iter().map(|f| &f.path).collect::<Vec<_>>());
        assert!(files[0].path.ends_with("api/routers/items.py"), "{:?}", files[0].path);
        assert!(files[1].path.ends_with("app.py"), "{:?}", files[1].path);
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
