//! Express, Fastify, NestJS, Koa and Hono: the routes of a project's JavaScript and TypeScript, under the prefixes
//! of the routers, plugins and controllers that hold them, across its modules.

use super::source::{Lang, Source, is_word};
use super::{Endpoint, RouteSource, found, join_url};
use regex_lite::Regex;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Component, Path, PathBuf};

const EXTENSIONS: &[&str] = &["js", "ts", "mjs", "cjs", "mts", "cts", "jsx", "tsx"];
const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options", "all"];

/// An app, a router or the first parameter of a Fastify plugin, by its name in the file.
struct Router {
    name: String,
    framework: &'static str,
    prefix: String,
}

/// `parent.use(prefix, child)`: `None` when the prefix is known only at run time.
struct Mount {
    parent: String,
    child: String,
    prefix: Option<String>,
}

struct File<'a> {
    path: &'a Path,
    src: Source<'a>,
    routers: Vec<Router>,
    mounts: Vec<Mount>,
    /// Local name → the module it comes from and its name there (`default`, or empty for the whole module).
    imports: HashMap<String, (String, String)>,
    /// Exported name → local name.
    exports: HashMap<String, String>,
    constants: HashMap<String, Range<usize>>,
}

struct Patterns {
    import: Regex,
    require: Regex,
    variable: Regex,
    export: Regex,
    function: Regex,
}

impl Patterns {
    fn new() -> Self {
        let re = |p: &str| Regex::new(p).expect("a pattern");
        Patterns {
            import: re(
                r#"\bimport\s+(?:type\s+)?([\w$]+)?\s*,?\s*(?:\{([^}]*)\}|\*\s*as\s+([\w$]+))?\s*from\s*["']([^"']+)["']"#,
            ),
            require: re(
                r#"\b(?:const|let|var)\s+(?:([\w$]+)|\{([^}]*)\})\s*=\s*require\(\s*["']([^"']+)["']\s*\)(?:\.([\w$]+))?"#,
            ),
            variable: re(r"\b(?:const|let|var)\s+([\w$]+)\s*(?::[^=;\n]+)?=\s*"),
            export: re(
                r"\bexport\s+default\s+([\w$]+)\s*;?|\bmodule\.exports\s*=\s*(?:([\w$]+)|\{([^}]*)\})|\bexports\.([\w$]+)\s*=\s*([\w$]+)|\bexport\s*\{([^}]*)\}",
            ),
            function: re(
                r"(?:\bfunction\s*([\w$]*)\s*|\b(?:const|let|var)\s+([\w$]+)\s*(?::[^=;\n]+)?=\s*(?:async\s*)?)\(\s*([\w$]+)\s*(?::\s*([\w$.]+))?",
            ),
        }
    }
}

/// `a, b as c` / `a, b: c` as (name there, local name).
fn names(list: &str) -> impl Iterator<Item = (String, String)> + '_ {
    list.split(',').filter_map(|item| {
        let item = item.trim().trim_start_matches("type ");
        let (there, here) = item.split_once(" as ").or_else(|| item.split_once(':')).unwrap_or((item, item));
        (!there.trim().is_empty()).then(|| (there.trim().to_owned(), here.trim().to_owned()))
    })
}

impl<'a> File<'a> {
    fn new(path: &'a Path, text: &'a str, re: &Patterns) -> Self {
        let src = Source::new(text, Lang::Js);
        // A match in a comment or a string is no code.
        let real = |at: usize| src.bytes().get(at) == text.as_bytes().get(at);
        let (mut imports, mut exports) = (HashMap::new(), HashMap::new());
        for c in re.import.captures_iter(text).filter(|c| real(c.get(0).map_or(0, |m| m.start()))) {
            let module = c[4].to_owned();
            if let Some(name) = c.get(1) {
                imports.insert(name.as_str().to_owned(), (module.clone(), "default".to_owned()));
            }
            if let Some(name) = c.get(3) {
                imports.insert(name.as_str().to_owned(), (module.clone(), String::new()));
            }
            for (there, here) in c.get(2).iter().flat_map(|m| names(m.as_str())) {
                imports.insert(here, (module.clone(), there));
            }
        }
        for c in re.require.captures_iter(text).filter(|c| real(c.get(0).map_or(0, |m| m.start()))) {
            let module = c[3].to_owned();
            if let Some(name) = c.get(1) {
                let member = c.get(4).map_or("default", |m| m.as_str());
                imports.insert(name.as_str().to_owned(), (module.clone(), member.to_owned()));
            }
            for (there, here) in c.get(2).iter().flat_map(|m| names(m.as_str())) {
                imports.insert(here, (module.clone(), there));
            }
        }
        let code = &src.code;
        for c in re.export.captures_iter(code) {
            if let Some(name) = c.get(1).or(c.get(2)) {
                exports.insert("default".to_owned(), name.as_str().to_owned());
            }
            if let Some(name) = c.get(4) {
                exports.insert(name.as_str().to_owned(), c[5].to_owned());
            }
            // `module.exports = { there: here }`, `export { here as there }`.
            for (there, here) in c.get(3).iter().flat_map(|m| names(m.as_str())) {
                exports.insert(there, here);
            }
            for (here, there) in c.get(6).iter().flat_map(|m| names(m.as_str())) {
                exports.insert(there, here);
            }
        }
        let mut file =
            File { path, routers: Vec::new(), mounts: Vec::new(), imports, exports, constants: HashMap::new(), src };
        file.declarations(re);
        file.mounts();
        file
    }

    fn string(&self, r: Range<usize>) -> Option<String> {
        self.src.string(r, b'+', &|n| {
            let value = self.constants.get(n)?.clone();
            self.src.string(value, b'+', &|_| None)
        })
    }

    /// A route's path: templates with parts known only at run time are left out.
    fn paths(&self, r: Range<usize>) -> Vec<String> {
        let items = if self.src.bytes().get(r.start) == Some(&b'[') { self.src.items(r) } else { vec![r] };
        let dynamic = |r: &Range<usize>| self.src.text[r.clone()].contains("${");
        items
            .into_iter()
            .filter(|r| !dynamic(r) || self.string(r.clone()).is_some_and(|s| !s.contains('{')))
            .filter_map(|r| self.string(r))
            .collect()
    }

    fn property(&self, object: Range<usize>, name: &str) -> Option<Range<usize>> {
        if self.src.bytes().get(object.start) != Some(&b'{') {
            return None;
        }
        self.src.arguments(object.start).into_iter().find(|(n, _)| *n == Some(name)).map(|(_, r)| r)
    }

    fn declarations(&mut self, re: &Patterns) {
        let code = self.src.code.clone();
        let mentions = |words: &[&str]| words.iter().any(|w| self.src.text.contains(w));
        let koa = mentions(&["koa-router", "@koa/router"]);
        let fastify = mentions(&["fastify"]);
        let mut routers = Vec::new();
        for c in re.variable.captures_iter(&code) {
            let (whole, name) = (c.get(0).expect("a match"), c[1].to_owned());
            let mut at = whole.end();
            for word in ["await", "new"] {
                if self.src.word(at, false) == word {
                    at = self.src.skip_space(at + word.len());
                }
            }
            let mut call = self.src.word(at, true).to_owned();
            let mut open = at + call.len();
            if code[at..].starts_with("require(") {
                // `require("fastify")({ … })`
                let Some(close) = self.src.close(open) else { continue };
                call = self.string(open + 1..close).unwrap_or_default();
                open = close + 1;
            }
            if self.src.bytes().get(open) == Some(&b'<') {
                open = code[open..].find('(').map_or(open, |n| open + n);
            }
            if self.src.bytes().get(open) != Some(&b'(') {
                let end = code[whole.end()..].find([';', '\n']).map_or(code.len(), |n| whole.end() + n);
                let value = self.src.trim(whole.end()..end);
                if matches!(self.src.bytes().get(value.start), Some(b'"' | b'\'' | b'`')) {
                    self.constants.insert(name, value);
                }
                continue;
            }
            let from = self.imports.get(call.split('.').next().unwrap_or_default()).map(|i| i.0.as_str());
            let framework = match (from.unwrap_or(&call), call.rsplit('.').next().unwrap_or_default()) {
                ("koa-router" | "@koa/router", _) => "Koa",
                ("hono" | "@hono/zod-openapi", _) => "Hono",
                ("fastify", _) => "Fastify",
                ("express" | "express-promise-router", _) => "Express",
                (_, "Router") if koa => "Koa",
                _ => continue,
            };
            let args = self.src.arguments(open);
            let mut prefix = args
                .first()
                .and_then(|(_, r)| self.property(r.clone(), "prefix"))
                .and_then(|r| self.string(r))
                .unwrap_or_default();
            if framework == "Hono"
                && let Some(close) = self.src.close(open)
                && code[close + 1..].starts_with(".basePath(")
            {
                prefix = self.src.inside(close + 10).and_then(|r| self.string(r)).unwrap_or_default();
            }
            routers.push(Router { name, framework, prefix });
        }
        // A plugin: a function whose first parameter is the Fastify instance.
        for c in re.function.captures_iter(&code).filter(|_| fastify || self.src.text.contains("Fastify")) {
            let (param, ty) = (c[3].to_owned(), c.get(4).map_or("", |m| m.as_str()));
            if !ty.starts_with("Fastify") && !["fastify", "app", "instance", "server"].contains(&param.as_str()) {
                continue;
            }
            let name = c.get(1).or(c.get(2)).map_or("", |m| m.as_str()).to_owned();
            let start = c.get(0).expect("a match").start();
            let before = code[..start].trim_end().trim_end_matches("async").trim_end();
            if before.ends_with("export default") || before.ends_with("module.exports =") {
                self.exports.insert("default".to_owned(), param.clone());
            }
            if !name.is_empty() {
                self.exports.entry(name.clone()).or_insert_with(|| param.clone());
                for local in self.exports.values_mut().filter(|v| **v == name) {
                    local.clone_from(&param);
                }
            }
            if !routers.iter().any(|r| r.name == param) {
                routers.push(Router { name: param, framework: "Fastify", prefix: String::new() });
            }
        }
        self.routers = routers;
    }

    /// `name.member(` calls: the member and its `(`.
    fn calls<'s>(&'s self, name: &'s str) -> impl Iterator<Item = (&'s str, usize, usize)> + 's {
        self.src.words(name).filter_map(move |at| {
            let b = self.src.bytes();
            if at > 0 && b[at - 1] == b'.' {
                return None;
            }
            self.member(self.src.skip_space(at + name.len()))
        })
    }

    /// The `.member(` at `at`: its name, where it is and its `(`.
    fn member(&self, at: usize) -> Option<(&str, usize, usize)> {
        let b = self.src.bytes();
        if b.get(at) != Some(&b'.') {
            return None;
        }
        let start = self.src.skip_space(at + 1);
        let word = self.src.word(start, false);
        let mut open = start + word.len();
        if b.get(open) == Some(&b'<') {
            open += self.src.code[open..].find('(')?;
        }
        (b.get(open) == Some(&b'(') && !word.is_empty()).then_some((word, start, open))
    }

    fn mounts(&mut self) {
        let mut mounts = Vec::new();
        for router in &self.routers {
            for (member, _, open) in self.calls(&router.name) {
                let args = self.src.arguments(open);
                let Some((_, first)) = args.first() else { continue };
                let (children, prefix) = match (router.framework, member) {
                    ("Fastify", "register") => {
                        let options = args.get(1).map(|a| a.1.clone());
                        let prefix = options.and_then(|r| self.property(r, "prefix"));
                        (vec![first.clone()], prefix.map_or(Some(String::new()), |r| self.string(r)))
                    }
                    ("Hono", "route") => {
                        (args.iter().skip(1).map(|a| a.1.clone()).collect(), self.string(first.clone()))
                    }
                    ("Express" | "Koa", "use") => {
                        let path = matches!(self.src.bytes()[first.start], b'"' | b'\'' | b'`')
                            || self.constants.contains_key(&self.src.code[first.clone()]);
                        let children = args.iter().skip(usize::from(path)).map(|a| a.1.clone()).collect();
                        (children, if path { self.string(first.clone()) } else { Some(String::new()) })
                    }
                    _ => continue,
                };
                for child in children {
                    let text = &self.src.code[child.clone()];
                    let child = if text.starts_with("require(") || text.starts_with("import(") {
                        let open = child.start + text.find('(').unwrap_or_default();
                        let module = self.src.inside(open).and_then(|r| self.string(r)).unwrap_or_default();
                        format!("\"{module}")
                    } else {
                        let word = self.src.word(child.start, true);
                        word.strip_suffix(".routes").unwrap_or(word).to_owned()
                    };
                    if child.is_empty() || child == "async" || child == "function" {
                        continue;
                    }
                    mounts.push(Mount { parent: router.name.clone(), child, prefix: prefix.clone() });
                }
            }
        }
        self.mounts = mounts;
    }
}

/// A mounting router: its file, its index there and the prefix it mounts under.
type Parent = (usize, usize, Option<String>);

struct Project<'a> {
    files: Vec<File<'a>>,
    by_path: HashMap<PathBuf, usize>,
    /// (file, router) → the routers that mount it.
    parents: HashMap<(usize, usize), Vec<Parent>>,
}

fn normal(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

impl Project<'_> {
    fn module(&self, from: usize, module: &str) -> Option<usize> {
        if !module.starts_with('.') {
            return None;
        }
        let base = normal(&self.files[from].path.parent()?.join(module));
        let stem = match base.extension().and_then(|e| e.to_str()) {
            Some(e) if EXTENSIONS.contains(&e) => base.with_extension(""),
            _ => base.clone(),
        };
        let named = EXTENSIONS.iter().map(|e| PathBuf::from(format!("{}.{e}", stem.display())));
        let index = EXTENSIONS.iter().map(|e| base.join(format!("index.{e}")));
        std::iter::once(base.clone()).chain(named).chain(index).find_map(|p| self.by_path.get(&p).copied())
    }

    /// The router a name stands for, through the file's imports.
    fn router(&self, file: usize, name: &str, depth: usize) -> Option<(usize, usize)> {
        if depth > 8 {
            return None;
        }
        let f = &self.files[file];
        if let Some(module) = name.strip_prefix('"') {
            return self.exported(self.module(file, module)?, "default", depth);
        }
        if let Some(i) = f.routers.iter().position(|r| r.name == name) {
            return Some((file, i));
        }
        let (head, member) = name.split_once('.').unwrap_or((name, ""));
        if let Some((module, there)) = f.imports.get(head) {
            let whole = there.is_empty() || (there == "default" && !member.is_empty());
            return self.exported(self.module(file, module)?, if whole { member } else { there }, depth);
        }
        // A plugin declared in this file, by its function's name.
        let local = f.exports.get(name)?;
        f.routers.iter().position(|r| r.name == *local).map(|i| (file, i))
    }

    fn exported(&self, file: usize, name: &str, depth: usize) -> Option<(usize, usize)> {
        let local = self.files[file].exports.get(name).map_or(name, String::as_str);
        self.router(file, local, depth + 1)
    }

    fn prefixes(&self, at: (usize, usize), depth: usize) -> Vec<String> {
        let own = &self.files[at.0].routers[at.1].prefix;
        let Some(parents) = self.parents.get(&at).filter(|_| depth < 8) else { return vec![own.clone()] };
        let mut out = Vec::new();
        for (file, router, prefix) in parents {
            let Some(prefix) = prefix else { continue };
            for above in self.prefixes((*file, *router), depth + 1) {
                out.push(join_url(&join_url(&above, prefix), own));
            }
        }
        out
    }
}

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let re = Patterns::new();
    let is_node = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e));
    let files: Vec<File> =
        sources.iter().filter(|s| is_node(&s.path.0)).map(|s| File::new(&s.path.0, &s.text, &re)).collect();
    let by_path = files.iter().enumerate().map(|(i, f)| (normal(f.path), i)).collect();
    let mut project = Project { files, by_path, parents: HashMap::new() };
    let mut parents: HashMap<(usize, usize), Vec<_>> = HashMap::new();
    for (f, file) in project.files.iter().enumerate() {
        for mount in &file.mounts {
            let Some(parent) = file.routers.iter().position(|r| r.name == mount.parent) else { continue };
            if let Some(child) = project.router(f, &mount.child, 0).filter(|c| *c != (f, parent)) {
                parents.entry(child).or_default().push((f, parent, mount.prefix.clone()));
            }
        }
    }
    project.parents = parents;
    let mut out = Vec::new();
    for (f, file) in project.files.iter().enumerate() {
        for (r, router) in file.routers.iter().enumerate() {
            let prefixes = project.prefixes((f, r), 0);
            routes(file, router, &prefixes, &mut out);
        }
    }
    nest(&project, &mut out);
    out
}

fn routes(file: &File, router: &Router, prefixes: &[String], out: &mut Vec<Endpoint>) {
    let src = &file.src;
    let module = file.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut push = |method: &str, path: &str, handler: &str, at: usize| {
        let method = if method == "all" { "ANY".to_owned() } else { method.to_uppercase() };
        for prefix in prefixes {
            let url = parameters(&join_url(prefix, path), router.framework == "Hono");
            out.push(found(src, file.path, router.framework, &method, url, &module, handler, at));
        }
    };
    for (member, at, open) in file.calls(&router.name) {
        let mut step = Some((member, at, open));
        // The path `router.route("/x")` gives the verbs after it.
        let mut shared: Option<Vec<String>> = None;
        while let Some((member, at, open)) = step {
            let args = src.arguments(open);
            let handler = args.last().map_or("", |a| src.word(a.1.start, true));
            let handler = if ["async", "function"].contains(&handler) { "" } else { handler };
            if member == "route" && router.framework == "Fastify" {
                let options = args.first().map(|a| a.1.clone()).unwrap_or(open..open);
                let url = file.property(options.clone(), "url").or_else(|| file.property(options.clone(), "path"));
                let methods = file.property(options, "method").map(|r| file.paths(r)).unwrap_or_default();
                for url in url.map(|r| file.paths(r)).unwrap_or_default() {
                    methods.iter().for_each(|m| push(m, &url, "", at));
                }
            } else if member == "route" && router.framework == "Express" {
                shared = args.first().map(|a| file.paths(a.1.clone()));
            } else if member == "on" && router.framework == "Hono" && args.len() > 2 {
                for path in file.paths(args[1].1.clone()) {
                    file.paths(args[0].1.clone()).iter().for_each(|m| push(m, &path, handler, at));
                }
            } else if VERBS.contains(&member) || (member == "del" && router.framework == "Koa") {
                let verb = if member == "del" { "delete" } else { member };
                if let Some(paths) = &shared {
                    paths.iter().for_each(|p| push(verb, p, handler, at));
                } else if args.len() > 1 {
                    // `app.get("port")` reads a setting; a Koa route may have a name before its path.
                    let named = router.framework == "Koa" && args.len() > 2;
                    let first = file.paths(args[0].1.clone());
                    let second = if named { file.paths(args[1].1.clone()) } else { Vec::new() };
                    let paths = if second.iter().any(|p| p.starts_with('/')) { second } else { first };
                    let is_path = |p: &&String| p.starts_with(['/', '*']) || p.is_empty() || router.framework == "Hono";
                    paths.iter().filter(is_path).for_each(|p| push(verb, p, handler, at));
                }
            }
            step = src.close(open).and_then(|c| file.member(src.skip_space(c + 1)));
        }
    }
}

fn nest(project: &Project, out: &mut Vec<Endpoint>) {
    const VERBS: &[&str] = &["Get", "Post", "Put", "Delete", "Patch", "Head", "Options", "All"];
    let app = |p: &Path| {
        let text = p.to_string_lossy().replace('\\', "/");
        text.rfind("/src/").map_or_else(|| p.parent().unwrap_or(p).to_path_buf(), |at| PathBuf::from(&text[..at]))
    };
    let globals: Vec<(PathBuf, String)> = project
        .files
        .iter()
        .filter_map(|f| {
            let at = f.src.words("setGlobalPrefix").next()?;
            let first = f.src.arguments(at + "setGlobalPrefix".len()).into_iter().next()?;
            Some((app(f.path), f.string(first.1)?))
        })
        .collect();
    for file in project.files.iter().filter(|f| f.src.text.contains("@nestjs/")) {
        let src = &file.src;
        let b = src.bytes();
        let global = globals.iter().filter(|g| file.path.starts_with(&g.0)).max_by_key(|g| g.0.as_os_str().len());
        let global = global.map_or("", |g| g.1.as_str());
        for at in src.words("Controller").filter(|&at| at > 0 && b[at - 1] == b'@') {
            let open = at + "Controller".len();
            let Some(close) = src.close(open).filter(|_| b.get(open) == Some(&b'(')) else { continue };
            let bases = match src.arguments(open).into_iter().next() {
                Some((_, r)) if b[r.start] == b'{' => file.property(r, "path").map(|r| file.paths(r)),
                Some((_, r)) => Some(file.paths(r)),
                None => Some(vec![String::new()]),
            };
            let bases = bases.unwrap_or_default();
            let Some(class) = src.words("class").find(|&c| c > close) else { continue };
            let name = src.word(src.skip_space(class + 5), false);
            let Some(body) = src.code[class..].find('{').and_then(|n| src.inside(class + n)) else { continue };
            let mut i = body.start;
            let mut pending: Vec<(&str, Vec<String>, usize)> = Vec::new();
            while i < body.end {
                match b[i] {
                    b'@' => {
                        let word = src.word(i + 1, false);
                        let open = i + 1 + word.len();
                        let call = b.get(open) == Some(&b'(');
                        if let Some(verb) = VERBS.iter().find(|v| **v == word).filter(|_| call) {
                            let paths = src.arguments(open).into_iter().next().map(|(_, r)| file.paths(r));
                            pending.push((verb, paths.unwrap_or_else(|| vec![String::new()]), i));
                        }
                        i = if call { src.close(open).unwrap_or(body.end) + 1 } else { open.max(i + 1) };
                    }
                    b'{' => i = src.close(i).unwrap_or(body.end) + 1,
                    c if is_word(c) => {
                        let word = src.word(i, false);
                        let next = src.skip_space(i + word.len());
                        if b.get(next) == Some(&b'(') {
                            for (verb, paths, at) in pending.drain(..) {
                                let verb = if verb == "All" { "ANY".to_owned() } else { verb.to_uppercase() };
                                for base in &bases {
                                    for path in &paths {
                                        let url = parameters(&join_url(&join_url(global, base), path), false);
                                        out.push(found(src, file.path, "NestJS", &verb, url, name, word, at));
                                    }
                                }
                            }
                            i = src.close(next).unwrap_or(body.end) + 1;
                        } else {
                            i = (i + word.len()).max(i + 1);
                        }
                    }
                    _ => i += 1,
                }
            }
        }
    }
}

/// Where the `(…)` or `{…}` at `from` ends; `from` when there is none or it isn't closed.
fn group_end(b: &[u8], from: usize) -> usize {
    let (open, close) = match b.get(from) {
        Some(b'(') => (b'(', b')'),
        Some(b'{') => (b'{', b'}'),
        _ => return from,
    };
    let (mut depth, mut i) = (0, from);
    while i < b.len() {
        match b[i] {
            b'\\' => i += 1,
            c if c == open => depth += 1,
            c if c == close => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    from
}

/// Express 5's optional segment `{/:id}` as `/:id`.
fn optional_segments(path: &str) -> String {
    let (mut out, mut rest) = (String::new(), path);
    while let Some(at) = rest.find("{/") {
        let Some(end) = rest[at..].find('}').map(|n| at + n).filter(|end| *end > at + 2) else { break };
        out.push_str(&rest[..at]);
        out.push_str(&rest[at + 1..end]);
        rest = &rest[end + 1..];
    }
    out + rest
}

/// `:id`, `:id(\d+)`, `:id{[0-9]+}`, `*rest` as `{id}`, `{rest}`, several in one segment included (`:from-:to`).
/// Hono's parameters are whole segments, and their names may have a `-`.
fn parameters(path: &str, hono: bool) -> String {
    let text = optional_segments(path);
    let b = text.as_bytes();
    let name = |from: usize, dash: bool| {
        let first = b.get(from).is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_');
        let rest = b[from.min(b.len())..].iter();
        let count = rest.take_while(|c| c.is_ascii_alphanumeric() || **c == b'_' || (dash && **c == b'-')).count();
        &text[from.min(b.len())..][..if first { count } else { 0 }]
    };
    // After a word or another parameter a colon is an RPC verb (`/items:batchGet`), after `:` or `\` an escaped one.
    let may_start = |i: usize| match i.checked_sub(1).map(|n| b[n]) {
        None => true,
        Some(c) if hono => c == b'/',
        Some(c) => !(c.is_ascii_alphanumeric() || b"_:\\(){}?+*".contains(&c)),
    };
    let quantified = |i: usize| i + usize::from(b.get(i).is_some_and(|c| b"?+*".contains(c)));
    let mut out = String::new();
    let mut i = 0;
    // Whether the segment has a parameter already.
    let mut inside = false;
    while let Some(c) = text[i..].chars().next() {
        if c == '/' {
            inside = false;
        }
        if c == ':' && may_start(i) && !name(i + 1, hono).is_empty() {
            let name = name(i + 1, hono);
            out.push_str(&format!("{{{name}}}"));
            inside = true;
            i = quantified(group_end(b, i + 1 + name.len()));
            continue;
        }
        if !hono && matches!(c, '(' | '{') && !text[..i].ends_with('\\') {
            let end = group_end(b, i);
            if end > i {
                // After a parameter, a nameless expression is a wildcard and an optional part is left out.
                if !inside {
                    out.push_str(&text[i..end]);
                } else if c == '(' {
                    out.push('*');
                }
                i = if inside { quantified(end) } else { end };
                continue;
            }
        }
        if c == '*' && (i == 0 || b[i - 1] == b'/') && !name(i + 1, true).is_empty() {
            let name = name(i + 1, true);
            out.push_str(&format!("{{{name}}}"));
            i += 1 + name.len();
            continue;
        }
        out.push(c);
        i += c.len_utf8();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(files: &[(&str, &str)]) -> Vec<String> {
        let sources: Vec<_> =
            files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: (*t).to_owned() }).collect();
        let found = endpoints(&sources);
        found.iter().map(|e| format!("{} {} {} {}", e.framework, e.method, e.url, e.method_name)).collect()
    }

    #[test]
    fn express_routers_are_followed_across_modules() {
        let got = listed(&[
            (
                "/p/app.js",
                "const express = require('express');\nconst users = require('./routes/users');\nconst app = express();\napp.get('port');\napp.get('/health', (req, res) => res.send('ok'));\napp.use('/api', users);\napp.route('/books').get(list).post(add);\n// app.get('/no', x)\n",
            ),
            (
                "/p/routes/users.js",
                "const { Router } = require('express');\nconst router = Router();\nrouter.get('/users/:id(\\\\d+)', auth, show);\nrouter.delete(`/users/${dynamic}`, x);\nmodule.exports = router;\n",
            ),
        ]);
        assert_eq!(
            got,
            [
                "Express GET /health ",
                "Express GET /books list",
                "Express POST /books add",
                "Express GET /api/users/{id} show"
            ]
        );
    }

    #[test]
    fn fastify_plugins_have_the_prefix_they_are_registered_with() {
        let got = listed(&[
            (
                "/p/server.ts",
                "import Fastify from 'fastify';\nimport items from './items.js';\nconst app = Fastify({ logger: true });\napp.register(items, { prefix: '/items' });\napp.route({ method: ['GET', 'HEAD'], url: '/status', handler });\n",
            ),
            (
                "/p/items.ts",
                "import type { FastifyInstance } from 'fastify';\nexport default async function items(fastify: FastifyInstance) {\n  fastify.get<{ Params: P }>('/:id', async (req) => 1);\n}\n",
            ),
        ]);
        assert_eq!(got, ["Fastify GET /status ", "Fastify HEAD /status ", "Fastify GET /items/{id} "]);
    }

    #[test]
    fn koa_and_hono_routes_are_read() {
        assert_eq!(
            listed(&[(
                "/p/koa.js",
                "import Router from '@koa/router';\nconst router = new Router({ prefix: '/v1' });\nrouter.get('user', '/users/:id', show).del('/users/:id', drop);\n"
            )]),
            ["Koa GET /v1/users/{id} show", "Koa DELETE /v1/users/{id} drop"]
        );
        assert_eq!(
            listed(&[(
                "/p/hono.ts",
                "import { Hono } from 'hono';\nconst book = new Hono();\nbook.get('/:id{[0-9]+}', (c) => c.text('')).post('/', add);\nconst app = new Hono().basePath('/api');\napp.route('/book', book);\n"
            )]),
            ["Hono GET /api/book/{id} ", "Hono POST /api/book add"]
        );
    }

    #[test]
    fn nest_controllers_have_the_global_prefix() {
        let got = listed(&[
            ("/p/src/main.ts", "import { NestFactory } from '@nestjs/core';\napp.setGlobalPrefix('api');\n"),
            (
                "/p/src/cats.controller.ts",
                "import { Controller, Get } from '@nestjs/common';\n@Controller('cats')\nexport class CatsController {\n  constructor(private readonly s: CatsService) {}\n  @Get()\n  @HttpCode(200)\n  async findAll(@Query() q: Q): Promise<Cat[]> { return this.s.all(); }\n  @Post(':id/feed') feed(@Param('id') id: string) {}\n}\n",
            ),
        ]);
        assert_eq!(got, ["NestJS GET /api/cats findAll", "NestJS POST /api/cats/{id}/feed feed"]);
    }

    #[test]
    fn a_segment_may_have_several_parameters() {
        for (path, expected) in [
            ("/flights/:from-:to", "/flights/{from}-{to}"),
            ("/f/:a-:b?", "/f/{a}-{b}"),
            ("/plantae/:genus.:species", "/plantae/{genus}.{species}"),
            ("/at/:lat(\\d+)-:lng(\\d+)/near", "/at/{lat}-{lng}/near"),
            ("/@:username", "/@{username}"),
            ("/posts/:id-draft", "/posts/{id}-draft"),
            // Express 5's optional parts of a segment are left out, so the shorter request still matches.
            ("/users{/:id}", "/users/{id}"),
            ("/files/:name{.:ext}", "/files/{name}"),
            ("/flights/:from-:to{.:ext}", "/flights/{from}-{to}"),
            ("/archive{/:year{-:month}}", "/archive/{year}"),
            ("/files/*rest", "/files/{rest}"),
            // Groups stay whole.
            ("/archive{-:year-:month}", "/archive{-:year-:month}"),
            ("/files{\\.:ext}", "/files{\\.:ext}"),
            ("/([^:id]+)/x", "/([^:id]+)/x"),
            ("/:slug-(\\d+)/edit", "/{slug}-*/edit"),
            ("/v/:a-(?:x|:y)", "/v/{a}-*"),
            ("/posts/:slug-(\\d+)?", "/posts/{slug}-*"),
            // Colons that start no parameter.
            ("/users/:id(\\d+):archive", "/users/{id}:archive"),
            ("/a/::name", "/a/::name"),
            ("/a/\\:name", "/a/\\:name"),
            ("/(?:en|de)/news", "/(?:en|de)/news"),
            ("/items:batchGet", "/items:batchGet"),
        ] {
            assert_eq!(parameters(path, false), expected, "{path}");
        }
        assert_eq!(parameters("/users/:user-id", true), "/users/{user-id}");
        assert_eq!(parameters("/v/:tag{.:x}", true), "/v/{tag}");
        assert_eq!(parameters("/@:name", true), "/@:name");
        let express = "import express from \"express\";\nconst app = express();\nconst router = express.Router();\nrouter.get(\"/seats/:row-:col\", seat);\napp.use(\"/flights/:from-:to\", router);\n";
        assert_eq!(listed(&[("/p/app.ts", express)]), ["Express GET /flights/{from}-{to}/seats/{row}-{col} seat"]);
    }
}
