//! Flask and FastAPI: decorated functions, under the prefixes of the blueprints, routers and apps they are registered
//! with, across modules. A route whose path or prefix is known only at run time is left out rather than listed under
//! a wrong URL. Django's routes are read in `django.rs`, from the same parsed files.

use super::source::{Lang, Source, is_word};
use super::{Endpoint, RouteSource, django, found};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options", "trace"];
/// How many names and modules a lookup goes through.
const MAX_HOPS: usize = 6;

pub(super) type Span = Range<usize>;

/// What a local name was imported as: a module, or a name in it.
pub(super) struct Import {
    pub module: String,
    pub name: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Flask,
    FastApi,
    Blueprint,
    ApiRouter,
}

/// An app, blueprint or router assigned to a name.
struct Object {
    name: String,
    kind: Kind,
    prefix: Option<Span>,
}

/// `parent.register_blueprint(child, …)`, `parent.include_router(child, …)` or `parent.mount(path, child)`.
struct Registration {
    parent: String,
    child: String,
    prefix: Option<Span>,
    mount: bool,
}

/// A route decorator, or an `add_url_rule` call.
struct Decorator {
    receiver: String,
    verb: String,
    path: Span,
    methods: Option<Span>,
    handler: String,
    at: usize,
}

pub(super) struct File<'a> {
    pub path: &'a Path,
    /// The whole path, dotted: a module is found by the end of it.
    pub module: String,
    pub src: Source<'a>,
    /// By local name; a star import by `*module`.
    pub imports: BTreeMap<String, Import>,
    objects: Vec<Object>,
    decorators: Vec<Decorator>,
    registrations: Vec<Registration>,
    pub constants: BTreeMap<String, Span>,
    /// `name = Class(…)`: the class.
    instances: HashMap<String, String>,
    pub classes: BTreeMap<String, BTreeMap<String, Span>>,
}

pub(super) fn is_name(text: &str, dots: bool) -> bool {
    !text.is_empty() && text.bytes().all(|c| is_word(c) || (dots && c == b'.'))
}

fn module_of(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_suffix(".py").unwrap_or(&text);
    let text = text.strip_suffix("/__init__").unwrap_or(text);
    text.trim_matches('/').replace('/', ".")
}

pub(super) fn join_module(a: &str, b: &str) -> String {
    [a, b].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(".")
}

/// `name = value` or `name: type = value`: the name and where the value starts in the line.
fn assignment(line: &str) -> Option<(&str, usize)> {
    let end = line.bytes().position(|c| !is_word(c)).filter(|&n| n > 0)?;
    let mut sign = end + (line.len() - end - line[end..].trim_start().len());
    if line[sign..].starts_with(':') {
        sign += line[sign..].find('=')?;
    }
    let value = line[sign..].strip_prefix('=').filter(|v| !v.starts_with('='))?;
    Some((&line[..end], line.len() - value.trim_start().len()))
}

impl<'a> File<'a> {
    fn new(path: &'a Path, text: &'a str) -> Self {
        let mut file = File {
            path,
            module: module_of(path),
            src: Source::new(text, Lang::Python),
            imports: BTreeMap::new(),
            objects: Vec::new(),
            decorators: Vec::new(),
            registrations: Vec::new(),
            constants: BTreeMap::new(),
            instances: HashMap::new(),
            classes: BTreeMap::new(),
        };
        file.read_lines();
        file.read_calls();
        file
    }

    fn read_lines(&mut self) {
        // The class whose body the lines are in, and the indentation of that body.
        let mut class: Option<(String, Option<usize>)> = None;
        let mut next = 0;
        let code = std::mem::take(&mut self.src.code);
        let lines: Vec<(usize, &str)> = code
            .split_inclusive('\n')
            .map(|line| {
                next += line.len();
                (next - line.len(), line.trim_end())
            })
            .filter(|(_, line)| !line.is_empty())
            .collect();
        self.src.code = code.clone();
        for (start, line) in lines {
            let text = line.trim_start();
            let indent = line.len() - text.len();
            let at = start + indent;
            if indent == 0 {
                class = text.strip_prefix("class ").map(|rest| {
                    let rest = rest.trim_start();
                    let end = rest.bytes().position(|c| !is_word(c)).unwrap_or(rest.len());
                    (rest[..end].to_owned(), None)
                });
                if let Some((name, _)) = &class {
                    self.classes.insert(name.clone(), BTreeMap::new());
                }
            } else if let Some((_, body)) = &mut class {
                body.get_or_insert(indent);
            }
            if text.starts_with("from ") || text.starts_with("import ") {
                let end = self.src.statement_end(at);
                self.read_import(&code[at..end]);
            } else if text.starts_with('@') {
                self.read_decorator(at);
            } else if let Some((name, value)) = assignment(text) {
                let value = at + value;
                let span = value..self.src.statement_end(value);
                self.read_object(name, value);
                if indent == 0 {
                    let callee = self.src.word(value, true);
                    if !callee.is_empty()
                        && code[value + callee.len()..].trim_start_matches([' ', '\t']).starts_with('(')
                    {
                        self.instances.insert(name.to_owned(), callee.to_owned());
                    }
                    self.constants.insert(name.to_owned(), span);
                } else if let Some((class, body)) = &class
                    && *body == Some(indent)
                    && let Some(attributes) = self.classes.get_mut(class)
                {
                    attributes.insert(name.to_owned(), span);
                }
            }
        }
    }

    fn read_import(&mut self, statement: &str) {
        let items = |list: &str| -> Vec<(String, Option<String>)> {
            let list = list.replace(['(', ')', '\\'], " ");
            let item = |item: &str| {
                let words: Vec<&str> = item.split_whitespace().collect();
                match words[..] {
                    [name] => Some((name.to_owned(), None)),
                    [name, "as", alias] => Some((name.to_owned(), Some(alias.to_owned()))),
                    _ => None,
                }
            };
            list.split(',').filter_map(item).collect()
        };
        if let Some(rest) = statement.strip_prefix("from ") {
            let Some((from, names)) = rest.split_once("import") else { return };
            let from = from.trim();
            let name = from.trim_start_matches('.');
            let dots = from.len() - name.len();
            let module = if dots == 0 {
                name.to_owned()
            } else {
                let mut package: Vec<&str> = self.module.split('.').collect();
                let up = if self.path.ends_with("__init__.py") { dots - 1 } else { dots };
                package.truncate(package.len().saturating_sub(up));
                join_module(&package.join("."), name)
            };
            for (name, alias) in items(names) {
                if name == "*" {
                    self.imports.insert(format!("*{module}"), Import { module: module.clone(), name: None });
                } else if is_name(&name, false) {
                    let import = Import { module: module.clone(), name: Some(name.clone()) };
                    self.imports.insert(alias.unwrap_or(name), import);
                }
            }
        } else if let Some(rest) = statement.strip_prefix("import ") {
            for (module, alias) in items(rest).into_iter().filter(|(m, _)| is_name(m, true)) {
                // `import a.b` binds `a`; `import a.b as c` binds `c` to `a.b`.
                let bound =
                    if alias.is_some() { module.as_str() } else { module.split('.').next().unwrap_or_default() };
                let import = Import { module: bound.to_owned(), name: None };
                self.imports.insert(alias.unwrap_or_else(|| bound.to_owned()), import);
            }
        }
    }

    fn read_object(&mut self, name: &str, value: usize) {
        let callee = self.src.word(value, true);
        let kind = match callee.rsplit('.').next() {
            Some("Flask") => Kind::Flask,
            Some("FastAPI") => Kind::FastApi,
            Some("Blueprint") => Kind::Blueprint,
            Some("APIRouter") => Kind::ApiRouter,
            _ => return,
        };
        let open = self.src.skip_space(value + callee.len());
        if self.src.bytes().get(open) == Some(&b'(') {
            let key = if kind == Kind::Blueprint { "url_prefix" } else { "prefix" };
            let prefix = self.call(open).named(key);
            self.objects.push(Object { name: name.to_owned(), kind, prefix });
        }
    }

    fn read_decorator(&mut self, at: usize) {
        let start = self.src.skip_space(at + 1);
        let name = self.src.word(start, true);
        let open = self.src.skip_space(start + name.len());
        let Some((receiver, verb)) = name.rsplit_once('.') else { return };
        if self.src.bytes().get(open) != Some(&b'(')
            || !(VERBS.contains(&verb) || verb == "route" || verb == "api_route")
        {
            return;
        }
        let args = self.call(open);
        let Some(path) = args.positional(0).or_else(|| args.named("rule")).or_else(|| args.named("path")) else {
            return;
        };
        let after = self.src.close(open).map_or(self.src.code.len(), |n| n + 1);
        let code = &self.src.code[after..];
        let def = code.match_indices("def").map(|(i, _)| after + i).find(|&i| {
            let b = self.src.bytes();
            !is_word(b[i - 1]) && b.get(i + 3).is_some_and(u8::is_ascii_whitespace)
        });
        let handler = def.map_or("", |def| self.src.word(self.src.skip_space(def + 3), false));
        let decorator = Decorator {
            receiver: receiver.to_owned(),
            verb: verb.to_owned(),
            path,
            methods: args.named("methods"),
            handler: handler.to_owned(),
            at,
        };
        self.decorators.push(decorator);
    }

    /// The calls of a method `name`: what is before the dot, and where its arguments open.
    fn calls(&self, name: &str) -> Vec<(usize, usize)> {
        let b = self.src.bytes();
        let call = |at: usize| {
            let open = self.src.skip_space(at + name.len());
            let start = b[..at].iter().rposition(|c| !is_word(*c) && *c != b'.').map_or(0, |n| n + 1);
            (at > start + 1 && b[at - 1] == b'.' && b.get(open) == Some(&b'(')).then_some((start, open))
        };
        self.src.words(name).filter_map(call).collect()
    }

    fn read_calls(&mut self) {
        let receiver = |start: usize, name: &str| {
            let whole = self.src.word(start, true);
            whole.strip_suffix(name).and_then(|w| w.strip_suffix('.')).unwrap_or_default().to_owned()
        };
        // `app.add_url_rule("/", view_func=index)`: Flask's route without a decorator.
        let mut rules = Vec::new();
        for (start, open) in self.calls("add_url_rule") {
            let args = self.call(open);
            let Some(path) = args.positional(0).or_else(|| args.named("rule")) else { continue };
            let view = args.named("view_func").or_else(|| args.positional(2));
            let view = view.map_or("", |r| self.src.word(r.start, true));
            let view = view.strip_suffix(".as_view").unwrap_or(view);
            rules.push(Decorator {
                receiver: receiver(start, "add_url_rule"),
                verb: "route".to_owned(),
                path,
                methods: args.named("methods"),
                handler: view.rsplit('.').next().unwrap_or_default().to_owned(),
                at: start,
            });
        }
        let mut registrations = Vec::new();
        for (name, key) in [("register_blueprint", "url_prefix"), ("include_router", "prefix"), ("mount", "path")] {
            let mount = name == "mount";
            for (start, open) in self.calls(name) {
                let args = self.call(open);
                let child = match name {
                    "mount" => args.positional(1).or_else(|| args.named("app")),
                    "include_router" => args.positional(0).or_else(|| args.named("router")),
                    _ => args.positional(0).or_else(|| args.named("blueprint")),
                };
                let Some(child) = child else { continue };
                let prefix = args.positional(0).filter(|_| mount).or_else(|| args.named(key));
                let child = self.src.code[child].to_owned();
                registrations.push(Registration { parent: receiver(start, name), child, prefix, mount });
            }
        }
        self.decorators.extend(rules);
        self.registrations = registrations;
    }

    pub fn call(&self, open: usize) -> Call<'_> {
        Call(self.src.arguments(open))
    }

    /// The text of a string literal, its escapes undone; `None` for an f-string.
    fn literal(&self, span: Span) -> Option<String> {
        let mut out = String::new();
        for (prefix, text) in self.src.adjacent(span)? {
            if prefix.contains(['f', 'F']) {
                return None;
            }
            out.push_str(&if prefix.contains(['r', 'R']) { text.to_owned() } else { unescape(text) });
        }
        Some(out)
    }
}

fn unescape(text: &str) -> String {
    let mut chars = text.chars();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        out.extend(if c == '\\' { chars.next() } else { Some(c) });
    }
    out
}

pub(super) struct Call<'s>(Vec<(Option<&'s str>, Span)>);

impl Call<'_> {
    pub fn positional(&self, n: usize) -> Option<Span> {
        self.0.iter().filter(|(name, _)| name.is_none()).nth(n).map(|(_, r)| r.clone())
    }

    pub fn named(&self, key: &str) -> Option<Span> {
        self.0.iter().find(|(name, _)| *name == Some(key)).map(|(_, r)| r.clone())
    }
}

/// The files a module may be, the likeliest first.
struct Candidates {
    files: Vec<usize>,
    /// Whether the first is found from a folder above the importing file.
    above: bool,
}

/// Finds the file a module is where a file imports it: first those in a folder above both (`one/app/api.py` for
/// `app.api` in `one/app/main.py`), the outermost first, then any other, the nearest first.
pub(super) struct Modules<'f, 'a> {
    pub files: &'f [File<'a>],
    by_name: HashMap<&'f str, Vec<usize>>,
    found: RefCell<HashMap<(usize, String), Rc<Candidates>>>,
}

fn last_name(module: &str) -> &str {
    module.rsplit('.').next().unwrap_or(module)
}

fn shared_folders(a: &Path, b: &Path) -> usize {
    a.components().zip(b.components()).take_while(|(a, b)| a == b).count()
}

impl<'f, 'a> Modules<'f, 'a> {
    fn new(files: &'f [File<'a>]) -> Self {
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, file) in files.iter().enumerate() {
            by_name.entry(last_name(&file.module)).or_default().push(i);
        }
        Modules { files, by_name, found: RefCell::default() }
    }

    fn candidates(&self, module: &str, user: usize) -> Rc<Candidates> {
        let key = (user, module.to_owned());
        if let Some(known) = self.found.borrow().get(&key) {
            return known.clone();
        }
        let importer = &self.files[user];
        let (mut above, mut others) = (Vec::new(), Vec::new());
        for &i in self.by_name.get(last_name(module)).into_iter().flatten() {
            let file = &self.files[i];
            let Some(root) = file.module.strip_suffix(module).filter(|r| r.is_empty() || r.ends_with('.')) else {
                continue;
            };
            if format!("{}.", importer.module).starts_with(root) {
                above.push((root.len(), i));
            } else {
                others.push((usize::MAX - shared_folders(file.path, importer.path), i));
            }
        }
        above.sort_by_key(|(rank, _)| *rank);
        others.sort_by_key(|(rank, _)| *rank);
        let found = Rc::new(Candidates {
            above: !above.is_empty(),
            files: above.into_iter().chain(others).map(|(_, i)| i).collect(),
        });
        self.found.borrow_mut().insert(key, found.clone());
        found
    }

    pub fn file_of(&self, module: &str, user: usize) -> Option<usize> {
        self.candidates(module, user).files.first().copied()
    }

    /// The strings an expression is: a literal, a list of them, or a name for one.
    fn values(&self, file: usize, span: Span, hops: usize) -> Option<Vec<String>> {
        let f = &self.files[file];
        let span = f.src.trim(span);
        if span.is_empty() {
            return None;
        }
        if let Some(text) = f.literal(span.clone()) {
            return Some(vec![text]);
        }
        let first = f.src.bytes()[span.start];
        if (first == b'[' || first == b'(') && f.src.close(span.start) == Some(span.end - 1) {
            let items = f.src.split(span.start + 1..span.end - 1, b',');
            let items: Option<Vec<_>> = items.into_iter().map(|r| self.values(file, r, hops)).collect();
            return items.map(|v| v.concat());
        }
        let name = &f.src.code[span];
        if hops < MAX_HOPS && is_name(name, true) { self.named(file, name, hops + 1) } else { None }
    }

    /// The value of `NAME`, `module.NAME` or `instance.ATTRIBUTE` in a file.
    fn named(&self, file: usize, dotted: &str, hops: usize) -> Option<Vec<String>> {
        let f = &self.files[file];
        let Some((head, attribute)) = dotted.split_once('.') else {
            if let Some(own) = f.constants.get(dotted) {
                return self.values(file, own.clone(), hops);
            }
            let bound = f.imports.get(dotted)?;
            let name = bound.name.as_ref().filter(|_| hops < MAX_HOPS)?;
            return self.named(self.file_of(&bound.module, file)?, name, hops + 1);
        };
        if attribute.contains('.') || hops >= MAX_HOPS {
            return None;
        }
        if let Some(class) = f.instances.get(head) {
            return self.attribute(file, class, attribute, hops);
        }
        let bound = f.imports.get(head)?;
        let Some(name) = &bound.name else {
            return self.named(self.file_of(&bound.module, file)?, attribute, hops + 1);
        };
        // `from app.core.config import settings`, or `from app import config`.
        if let Some(owner) = self.file_of(&bound.module, file)
            && let Some(class) = self.files[owner].instances.get(name)
        {
            return self.attribute(owner, class, attribute, hops);
        }
        self.named(self.file_of(&join_module(&bound.module, name), file)?, attribute, hops + 1)
    }

    /// An attribute of a class named in a file: `Settings().API_V1_STR`.
    fn attribute(&self, file: usize, class: &str, attribute: &str, hops: usize) -> Option<Vec<String>> {
        let f = &self.files[file];
        let (owner, class) = match class.split_once('.') {
            Some((_, name)) if name.contains('.') => return None,
            Some((module, name)) => {
                let bound = f.imports.get(module).filter(|b| b.name.is_none())?;
                (self.file_of(&bound.module, file)?, name)
            }
            None if f.classes.contains_key(class) => (file, class),
            None => {
                let bound = f.imports.get(class)?;
                (self.file_of(&bound.module, file)?, bound.name.as_deref()?)
            }
        };
        self.values(owner, self.files[owner].classes.get(class)?.get(attribute)?.clone(), hops + 1)
    }

    pub fn string(&self, file: usize, span: Span) -> Option<String> {
        let mut values = self.values(file, span, 0)?;
        if values.len() == 1 { values.pop() } else { None }
    }
}

/// An object by its file and its place there.
type Id = (usize, usize);

/// Finds the object a name refers to, also through modules that only pass it on (`from .items import router` in an
/// `__init__.py`). Modules that are not above the importing file are kept as `missing`.
struct Resolver<'m, 'f, 'a> {
    modules: &'m Modules<'f, 'a>,
    missing: RefCell<Vec<(usize, String)>>,
}

impl Resolver<'_, '_, '_> {
    fn own(&self, file: usize, name: &str) -> Option<Id> {
        let objects = &self.modules.files[file].objects;
        objects.iter().position(|o| o.name == name).map(|i| (file, i))
    }

    fn resolve(&self, file: usize, dotted: &str) -> Option<Id> {
        let path: Vec<&str> = dotted.split('.').collect();
        self.own(file, dotted).or_else(|| self.imported(file, &path, 0, &mut HashSet::new()))
    }

    fn imported(&self, file: usize, path: &[&str], hops: usize, seen: &mut HashSet<(usize, String)>) -> Option<Id> {
        let bound = self.modules.files[file].imports.get(*path.first()?)?;
        // Modules may import a name from each other in a circle.
        if !seen.insert((file, path.join("."))) {
            return None;
        }
        let names: Vec<&str> = bound.name.as_deref().into_iter().chain(path[1..].iter().copied()).collect();
        self.lookup(file, &bound.module, &names, hops, seen)
    }

    fn lookup(
        &self,
        from: usize,
        module: &str,
        path: &[&str],
        hops: usize,
        seen: &mut HashSet<(usize, String)>,
    ) -> Option<Id> {
        let (head, rest) = path.split_first()?;
        // `from app.routers import items`, then `items.router`: `items` is a module or a name in `app.routers`.
        if !rest.is_empty()
            && let Some(inner) = self.lookup(from, &join_module(module, head), rest, hops, seen)
        {
            return Some(inner);
        }
        let found = self.modules.candidates(module, from);
        if !found.above && !module.is_empty() {
            self.missing.borrow_mut().push((from, module.to_owned()));
        }
        found.files.iter().find_map(|&file| {
            let own = if rest.is_empty() { self.own(file, head) } else { None };
            own.or_else(|| if hops < MAX_HOPS { self.imported(file, path, hops + 1, seen) } else { None })
        })
    }
}

fn parse(sources: &[RouteSource]) -> Vec<File<'_>> {
    let python = sources.iter().filter(|s| s.path.0.extension().is_some_and(|e| e == "py"));
    python.map(|s| File::new(&s.path.0, &s.text)).collect()
}

/// The modules that a path or prefix takes a value from, or a router comes through, and that `files` lacks: a settings
/// module or a package's `__init__.py` names no framework, so the scan leaves it out.
fn missing(files: &[File]) -> Vec<(usize, String)> {
    let modules = Modules::new(files);
    let resolver = Resolver { modules: &modules, missing: RefCell::default() };
    let mut out = Vec::new();
    for (i, file) in files.iter().enumerate() {
        let known = |module: &str| modules.candidates(module, i).above;
        let objects = file.objects.iter().filter_map(|o| o.prefix.clone());
        let registered = file.registrations.iter().filter_map(|r| r.prefix.clone());
        let decorated = file.decorators.iter().flat_map(|d| [Some(d.path.clone()), d.methods.clone()]).flatten();
        for span in objects.chain(registered).chain(decorated).chain(django::named_paths(file)) {
            let name = &file.src.code[span];
            if !is_name(name, true) || name.matches('.').count() > 1 {
                continue;
            }
            let Some(bound) = file.imports.get(name.split('.').next().unwrap_or_default()) else { continue };
            let inner = bound.name.as_ref().map(|name| join_module(&bound.module, name));
            if known(inner.as_ref().unwrap_or(&bound.module)) {
                continue;
            }
            if let Some(name) = &bound.name
                && known(&bound.module)
                && modules.file_of(&bound.module, i).is_some_and(|f| files[f].constants.contains_key(name))
            {
                continue;
            }
            let wanted = std::iter::once(bound.module.clone()).chain(inner);
            out.extend(wanted.filter(|m| !m.is_empty() && !known(m)).map(|m| (i, m)));
        }
        // A route's path starts with `/` or is empty: `@mock.patch("app.x")` is not one.
        let routed = file.decorators.iter().filter(|d| is_route(file, d)).map(|d| &d.receiver);
        let names: HashSet<&String> =
            file.registrations.iter().flat_map(|r| [&r.parent, &r.child]).chain(routed).collect();
        for name in names {
            resolver.resolve(i, name);
        }
    }
    out.append(&mut resolver.missing.borrow_mut());
    out.sort();
    out.dedup();
    out
}

fn is_route(file: &File, decorator: &Decorator) -> bool {
    file.literal(decorator.path.clone()).is_some_and(|p| p.is_empty() || p.starts_with('/'))
}

/// The sources that the ones of the scan name a value or a router from, read from the folders above the file that
/// imports them, up to its folder of `roots`.
pub(super) fn named_modules(sources: &[RouteSource], roots: &[PathBuf]) -> Vec<RouteSource> {
    let mut tried = sources.iter().map(|s| s.path.0.clone()).collect();
    follow(parse(sources), roots, &mut tried, MAX_HOPS)
}

fn follow(files: Vec<File>, roots: &[PathBuf], tried: &mut HashSet<PathBuf>, hops: usize) -> Vec<RouteSource> {
    let mut added = Vec::new();
    for (file, module) in missing(&files) {
        let path = files[file].path;
        let Some(root) = roots.iter().filter(|r| path.starts_with(r)).max_by_key(|r| r.as_os_str().len()) else {
            continue;
        };
        // A relative import names the whole path.
        let whole = format!("{}.", module_of(root));
        let whole = module.strip_prefix(&whole).map(|m| (root.as_path(), m));
        let above = path.ancestors().skip(1).take_while(|dir| dir.starts_with(root)).map(|dir| (dir, module.as_str()));
        for (dir, module) in whole.into_iter().chain(above) {
            let at = dir.join(module.replace('.', "/"));
            for path in [at.with_extension("py"), at.join("__init__.py")] {
                if super::PACKAGES.iter().any(|p| path.components().any(|c| c.as_os_str() == *p))
                    || !tried.insert(path.clone())
                    || std::fs::metadata(&path).map_or(true, |m| m.len() > super::MAX_FILE_BYTES)
                {
                    continue;
                }
                if let Ok(text) = std::fs::read_to_string(&path) {
                    added.push(RouteSource { path: path.into(), text });
                }
            }
        }
    }
    // A module read now may name one more.
    if !added.is_empty() && hops > 1 {
        let all = files.into_iter().chain(parse(&added)).collect();
        let more = follow(all, roots, tried, hops - 1);
        added.extend(more);
    }
    added
}

struct Parent {
    id: Id,
    /// `Some(None)` for one known only at run time.
    prefix: Option<Option<String>>,
}

/// Every whole prefix of an object, one per chain of registrations up to an app; `None` where one is not known.
fn prefixes(modules: &Modules, parents: &HashMap<Id, Vec<Parent>>, id: Id, seen: &mut Vec<Id>) -> Vec<Option<String>> {
    let object = &modules.files[id.0].objects[id.1];
    let own = match (&object.prefix, object.kind) {
        (Some(span), Kind::Blueprint | Kind::ApiRouter) => modules.string(id.0, span.clone()),
        _ => Some(String::new()),
    };
    let above: Vec<&Parent> = parents.get(&id).into_iter().flatten().filter(|p| !seen.contains(&p.id)).collect();
    if above.is_empty() {
        return vec![own];
    }
    seen.push(id);
    let mut out = Vec::new();
    for parent in above {
        // A blueprint's prefix given at its registration replaces its own; a router's comes before it.
        let added = match &parent.prefix {
            None => own.clone(),
            Some(given) if object.kind == Kind::Blueprint => given.clone(),
            Some(given) => given.as_ref().zip(own.as_ref()).map(|(given, own)| join_path(given, own)),
        };
        for up in prefixes(modules, parents, parent.id, seen) {
            let whole = up.zip(added.as_ref()).map(|(up, added)| join_path(&up, added));
            if !out.contains(&whole) {
                out.push(whole);
            }
        }
    }
    seen.pop();
    out
}

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let files = parse(sources);
    let modules = Modules::new(&files);
    let resolver = Resolver { modules: &modules, missing: RefCell::default() };
    let mut parents: HashMap<Id, Vec<Parent>> = HashMap::new();
    for (i, file) in files.iter().enumerate() {
        for r in &file.registrations {
            let (Some(parent), Some(child)) = (resolver.resolve(i, &r.parent), resolver.resolve(i, &r.child)) else {
                continue;
            };
            let app = |id: Id| files[id.0].objects[id.1].kind == Kind::FastApi;
            // Only FastAPI apps mount other ones; blueprints and routers are registered.
            if parent == child || r.mount != (app(parent) && app(child)) {
                continue;
            }
            let prefix = r.prefix.clone().map(|span| modules.string(i, span));
            parents.entry(child).or_default().push(Parent { id: parent, prefix });
        }
    }
    let mut out = Vec::new();
    for (i, file) in files.iter().enumerate() {
        for d in &file.decorators {
            let target = resolver.resolve(i, &d.receiver);
            let (fastapi, prefixes) = match target {
                Some(id) => {
                    let kind = files[id.0].objects[id.1].kind;
                    let whole = prefixes(&modules, &parents, id, &mut Vec::new());
                    (matches!(kind, Kind::FastApi | Kind::ApiRouter), whole)
                }
                // An app made by a factory: its routes are at least known by their own path.
                None if is_route(file, d) => (file.src.text.contains("fastapi"), vec![Some(String::new())]),
                None => continue,
            };
            if !fastapi && ["head", "options", "trace"].contains(&d.verb.as_str()) {
                continue;
            }
            let methods = match &d.methods {
                Some(span) => modules.values(i, span.clone(), 0),
                None if VERBS.contains(&d.verb.as_str()) => Some(vec![d.verb.clone()]),
                None => Some(vec!["GET".to_owned()]),
            };
            let Some((paths, methods)) = modules.values(i, d.path.clone(), 0).zip(methods) else { continue };
            let framework = if fastapi { "FastAPI" } else { "Flask" };
            for prefix in prefixes.iter().flatten() {
                for (path, method) in paths.iter().flat_map(|p| methods.iter().map(move |m| (p, m))) {
                    let url = normalized(&join_path(prefix, path));
                    let method = method.to_uppercase();
                    let stem = last_name(&file.module);
                    out.push(found(&file.src, file.path, framework, &method, url, stem, &d.handler, d.at));
                }
            }
        }
    }
    out.extend(django::endpoints(&modules));
    out
}

/// A prefix and a rule with one `/` between them, as Flask and FastAPI join them.
fn join_path(prefix: &str, rule: &str) -> String {
    match (prefix, rule) {
        ("", path) | (path, "") => path.to_owned(),
        _ => format!("{}/{}", prefix.trim_end_matches('/'), rule.trim_start_matches('/')),
    }
}

/// Flask's `<int:id>` and Starlette's `{id:path}` as `{id}`, after a `/`.
pub(super) fn normalized(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(at) = rest.find(['<', '{']) {
        let (before, tail) = rest.split_at(at);
        out.push_str(before);
        let flask = tail.starts_with('<');
        let end = tail.find(if flask { '>' } else { '}' });
        let name = end.map(|end| {
            let inner = &tail[1..end];
            if flask { inner.rsplit(':').next() } else { inner.split(':').next() }.unwrap_or(inner).trim()
        });
        match end.zip(name.filter(|n| is_name(n, false))) {
            Some((end, name)) => {
                out.push_str(&format!("{{{name}}}"));
                rest = &tail[end + 1..];
            }
            None => {
                out.push_str(&tail[..1]);
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    if out.starts_with('/') { out } else { format!("/{out}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sources(files: &[(&str, &str)]) -> Vec<RouteSource> {
        let source =
            |(p, t): &(&str, &str)| RouteSource { path: Path::new("/p").join(p).into(), text: (*t).to_owned() };
        files.iter().map(source).collect()
    }

    fn urls(files: &[(&str, &str)]) -> Vec<String> {
        endpoints(&sources(files)).into_iter().map(|e| e.url).collect()
    }

    #[test]
    fn blueprints_and_routers_give_their_prefix() {
        let files = [
            (
                "app.py",
                "from fastapi import FastAPI\nfrom .routers import users\napp = FastAPI()\napp.include_router(users.router, prefix=\"/api\")\n",
            ),
            (
                "routers/users.py",
                "from fastapi import APIRouter\nrouter = APIRouter(prefix=\"/users\")\n@router.get(\n    \"/{id:int}\",\n    response_model=User,\n)\n@cached\nasync def one(id: int): ...\n",
            ),
            (
                "shop.py",
                "from flask import Blueprint\nbp = Blueprint('shop', __name__, url_prefix='/shop')\n@bp.route('/<int:id>', methods=['GET', 'POST'])\ndef item(id):\n    pass\n",
            ),
        ];
        let got: Vec<_> = endpoints(&sources(&files))
            .iter()
            .map(|e| format!("{} {} {} {}.{}", e.framework, e.method, e.url, e.controller, e.method_name))
            .collect();
        assert_eq!(
            got,
            [
                "FastAPI GET /api/users/{id} users.one",
                "Flask GET /shop/{id} shop.item",
                "Flask POST /shop/{id} shop.item"
            ]
        );
    }

    #[test]
    fn a_router_is_followed_through_the_modules_that_pass_it_on() {
        let router = |path: &str| {
            format!("from fastapi import APIRouter\nrouter = APIRouter()\n\n@router.get(\"{path}\")\ndef read(): ...\n")
        };
        let main = r#"from fastapi import FastAPI
import app.api
from app import api as routes
from app.api import items_router, loop, orders

application = FastAPI()
application.include_router(items_router, prefix="/a")
application.include_router(orders.router, prefix="/b")
application.include_router(routes.users_router, prefix="/c")
application.include_router(app.api.users_router, prefix="/d")
application.include_router(loop, prefix="/e")
"#;
        let api = "from .v1 import items_router, orders\nfrom .v1.users import router as users_router\nfrom .v1 import loop\n";
        let v1 = "from .items import router as items_router\nfrom . import orders\nfrom app.api import loop\n";
        let files = [
            ("app/main.py", main),
            ("app/api/__init__.py", api),
            ("app/api/v1/__init__.py", v1),
            ("app/api/v1/items.py", &router("/items")),
            ("app/api/v1/orders.py", &router("/orders")),
            ("app/api/v1/users.py", &router("/users")),
        ];
        assert_eq!(urls(&files), ["/a/items", "/b/orders", "/c/users", "/d/users"]);
    }

    #[test]
    fn a_module_next_to_the_importing_file_comes_before_another_services() {
        let main = |name: &str| {
            format!(
                "from fastapi import FastAPI\nfrom app.api import router\napp = FastAPI()\napp.include_router(router, prefix=\"/{name}\")\n"
            )
        };
        let child = |name: &str| {
            format!("from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(\"/{name}\")\ndef read(): ...\n")
        };
        let files = [
            ("one/app/main.py", main("one")),
            ("one/app/api/__init__.py", "from .items import router\n".to_owned()),
            ("one/app/api/items.py", child("items")),
            ("two/app/main.py", main("two")),
            ("two/app/api/__init__.py", "from .users import router\n".to_owned()),
            ("two/app/api/users.py", child("users")),
        ];
        let files: Vec<_> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
        assert_eq!(urls(&files), ["/one/items", "/two/users"]);
    }

    #[test]
    fn a_nearer_module_without_the_router_is_passed_over_and_circles_end() {
        let files = [
            (
                "svc/app/main.py",
                "from fastapi import FastAPI\nfrom users import router\napp = FastAPI()\napp.include_router(router, prefix=\"/api\")\n",
            ),
            ("svc/app/users.py", "import fastapi\nfrom users import router\n"),
            (
                "libs/users/__init__.py",
                "from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(\"/users\")\ndef read(): ...\n",
            ),
        ];
        assert_eq!(urls(&files), ["/api/users"]);
        let mut circle = vec![(
            "tests/t.py".to_owned(),
            "import fastapi\nfrom common import router\n@router.get(\"/a\")\ndef t(): ...\n",
        )];
        for i in 0..12 {
            circle.push((format!("l{i}/common/__init__.py"), "from base import router\n"));
            circle.push((format!("k{i}/base/__init__.py"), "from common import router\n"));
        }
        let circle: Vec<_> = circle.iter().map(|(p, t)| (p.as_str(), *t)).collect();
        assert!(missing(&parse(&sources(&circle))).len() < 100);
    }

    #[test]
    fn the_project_folder_may_be_a_package_itself() {
        let init = "from flask import Flask\nfrom . import auth\nfrom .shop import bp\nfrom . import config\napp = Flask(__name__)
app.register_blueprint(auth.bp, url_prefix=config.AUTH)\napp.register_blueprint(bp, url_prefix=\"/shop\")\n";
        let views = |path: &str| {
            format!(
                "from flask import Blueprint\nbp = Blueprint(\"b\", __name__)\n@bp.get(\"{path}\")\ndef view(): ...\n"
            )
        };
        let files = [
            ("__init__.py", init),
            ("auth.py", &views("/login")),
            ("shop.py", &views("/cart")),
            ("config.py", "AUTH = \"/auth\"\n"),
        ];
        assert_eq!(urls(&files), ["/auth/login", "/shop/cart"]);
        assert_eq!(missing(&parse(&sources(&files))), []);
    }

    #[test]
    fn a_prefix_known_only_at_run_time_leaves_the_routes_out() {
        let main = r#"from fastapi import FastAPI
from .config import settings
from .items import router
app = FastAPI()
app.include_router(router, prefix=PREFIX)
app.include_router(router, prefix=settings.API)
@app.get(f"/{x}")
def dynamic(): ...
@mock.patch("app.items")
def patched(): ...
"#;
        let config = "class Settings(BaseSettings):\n    API: str = \"/v1\"\n\nsettings = Settings()\n";
        let items = "from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(\"/items/\")\ndef read(): ...\n";
        let files = [("app/main.py", main), ("app/config.py", config), ("app/items.py", items)];
        assert_eq!(urls(&files), ["/v1/items/"]);
    }

    #[test]
    fn modules_the_scan_leaves_out_are_read_where_they_are_imported() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        let mut scanned = Vec::new();
        for (rel, text, by_scan) in [
            (
                "app/main.py",
                "from fastapi import FastAPI\nfrom app.api import router\nfrom app.config import settings\napp = FastAPI()\napp.include_router(router, prefix=settings.API)\n",
                true,
            ),
            (
                "app/api/items.py",
                "from fastapi import APIRouter\nrouter = APIRouter()\n@router.get(\"/items\")\ndef read(): ...\n",
                true,
            ),
            ("app/api/__init__.py", "from .v1 import router\n", false),
            ("app/api/v1.py", "from .items import router\n", false),
            ("app/config.py", "class Settings:\n    API = \"/v1\"\n\nsettings = Settings()\n", false),
        ] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            if by_scan {
                scanned.push(RouteSource { path: path.into(), text: text.to_owned() });
            }
        }
        let added = named_modules(&scanned, std::slice::from_ref(&root));
        scanned.extend(added);
        assert_eq!(endpoints(&scanned).iter().map(|e| e.url.as_str()).collect::<Vec<_>>(), ["/v1/items"]);
    }
}
