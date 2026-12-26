//! Java and Kotlin: Spring's request mappings, JAX-RS resources and the HTTP clients that call them. Mappings a
//! class takes from its interface or base class are followed, and so are string constants of other files.

use super::source::{Lang, Source, is_word, resolved};
use super::{Endpoint, RouteSource, join_url, same_route};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

mod micronaut;

struct Annotation {
    name: String,
    at: usize,
    /// Its `(`, when it has arguments.
    open: Option<usize>,
}

/// A method and the index of its file.
type MethodAt<'a> = (usize, &'a Method);

struct Method {
    name: String,
    at: usize,
    annotations: Vec<Annotation>,
    params: Range<usize>,
    returns: String,
    end: usize,
}

#[derive(PartialEq)]
enum Kind {
    Class,
    Interface,
}

struct Type {
    name: String,
    kind: Kind,
    is_abstract: bool,
    /// Its type parameters: `ID` and `T` of `class Crud<ID, T extends Item<ID>>`.
    variables: Vec<String>,
    annotations: Vec<Annotation>,
    supers: Vec<String>,
    methods: Vec<Method>,
    body: Range<usize>,
}

struct File<'a> {
    path: &'a Path,
    src: Source<'a>,
    types: Vec<Type>,
    /// `a.b.C`, `a.b.*`, also of static imports.
    imports: Vec<String>,
}

fn simple(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

const TYPE_WORDS: &[&str] = &["class", "interface", "object", "record", "enum"];
/// Words that start the next declaration after a Kotlin class without a body.
const DECLARATION: &[&str] = &[
    "class",
    "interface",
    "fun",
    "object",
    "val",
    "var",
    "data",
    "sealed",
    "public",
    "internal",
    "open",
    "abstract",
    "enum",
    "typealias",
    "const",
    "annotation",
    "import",
];

impl<'a> File<'a> {
    fn new(path: &'a Path, text: &'a str) -> Self {
        let src = Source::new(text, Lang::Jvm);
        let kotlin = path.extension().is_some_and(|e| e != "java");
        let types = parse(&src, kotlin);
        let imports = src.words("import").filter_map(|at| {
            let mut from = src.skip_space(at + "import".len());
            if src.word(from, false) == "static" {
                from = src.skip_space(from + "static".len());
            }
            let name = src.word(from, true);
            let star = name.ends_with('.') && src.bytes().get(from + name.len()) == Some(&b'*');
            (!name.is_empty()).then(|| format!("{name}{}", if star { "*" } else { "" }))
        });
        let imports = imports.collect();
        File { path, imports, src, types }
    }
}

/// Skips `<…>` that opens at `at`.
fn after_generics(src: &Source, at: usize) -> usize {
    let mut depth = 0;
    for (i, c) in src.bytes().iter().enumerate().skip(at) {
        match c {
            b'<' => depth += 1,
            b'>' if src.bytes()[i - 1] != b'-' => {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
            b';' | b'{' => return at + 1,
            _ => {}
        }
    }
    at + 1
}

/// The annotation at `at` (its `@`) and where the code goes on.
fn annotation(src: &Source, at: usize) -> (Annotation, usize) {
    let mut start = at + 1;
    let mut name = src.word(start, true);
    // Kotlin's use-site targets: `@get:GetMapping`.
    if src.bytes().get(start + name.len()) == Some(&b':') {
        start += name.len() + 1;
        name = src.word(start, true);
    }
    let end = start + name.len();
    let open = src.skip_space(end);
    let args = src.bytes().get(open) == Some(&b'(');
    let next = if args { src.close(open).map_or(src.code.len(), |c| c + 1) } else { end.max(at + 1) };
    (Annotation { name: simple(name).to_owned(), at, open: args.then_some(open) }, next)
}

/// The type parameters listed at `at`, after a type's name.
fn type_variables(src: &Source, at: usize) -> Vec<String> {
    let start = src.skip_space(at);
    if src.bytes().get(start) != Some(&b'<') {
        return Vec::new();
    }
    let (mut out, mut depth, mut expected) = (Vec::new(), 0, false);
    let mut i = start;
    let end = after_generics(src, start);
    while i < end {
        match src.bytes()[i] {
            b'<' => {
                depth += 1;
                expected = depth == 1;
            }
            b'>' => depth -= 1,
            b',' => expected |= depth == 1,
            c if is_word(c) => {
                let word = src.word(i, false);
                // Kotlin's variance comes first.
                if expected && word != "in" && word != "out" {
                    out.push(word.to_owned());
                    expected = false;
                }
                i += word.len() - 1;
            }
            _ => {}
        }
        i += 1;
    }
    out
}

/// A type as its overrides may write it: `long`, `Long` and Kotlin's `Long?` are the same.
fn comparable(ty: &str) -> String {
    let plain = ty.split('<').next().unwrap_or(ty).trim().trim_end_matches('?').replace("...", "[]");
    match simple(&plain).to_lowercase().as_str() {
        "int" => "integer".to_owned(),
        "char" => "character".to_owned(),
        other => other.to_owned(),
    }
}

fn parse(src: &Source, kotlin: bool) -> Vec<Type> {
    let b = src.bytes();
    let mut types: Vec<Type> = Vec::new();
    let mut open_types: Vec<usize> = Vec::new();
    let mut pending: Vec<Annotation> = Vec::new();
    let mut previous = "";
    let mut i = 0;
    while i < b.len() {
        while open_types.last().is_some_and(|&t| i >= types[t].body.end) {
            open_types.pop();
        }
        match b[i] {
            b'@' if !src.word(i + 1, false).is_empty() && src.word(i + 1, false) != "interface" => {
                let (found, next) = annotation(src, i);
                pending.push(found);
                i = next;
            }
            b'{' | b'(' => {
                pending.clear();
                i = src.close(i).map_or(b.len(), |c| c + 1);
            }
            b';' => {
                pending.clear();
                previous = "";
                i += 1;
            }
            b'=' => {
                pending.clear();
                previous = "";
                i += 1;
                while !kotlin && i < b.len() && b[i] != b';' {
                    i = if matches!(b[i], b'{' | b'(' | b'[') { src.close(i).unwrap_or(b.len()) } else { i } + 1;
                }
            }
            b'<' => i = after_generics(src, i),
            c if is_word(c) => {
                let word = src.word(i, false);
                let end = i + word.len();
                let next = src.skip_space(end);
                let member = i > 0 && matches!(b[i - 1], b'.' | b':');
                let name = src.word(next, false);
                if TYPE_WORDS.contains(&word) && !member && !name.is_empty() && !TYPE_WORDS.contains(&name) {
                    let kind = if word == "interface" { Kind::Interface } else { Kind::Class };
                    let variables = type_variables(src, next + name.len());
                    let modifiers = src.code[..i].rsplit([';', '{', '}', ')']).next().unwrap_or_default();
                    let is_abstract = modifiers.split_whitespace().any(|w| w == "abstract");
                    let (supers, body) = header(src, next + name.len());
                    i = body.start;
                    types.push(Type {
                        name: name.to_owned(),
                        kind,
                        is_abstract,
                        variables,
                        annotations: std::mem::take(&mut pending),
                        supers,
                        methods: Vec::new(),
                        body,
                    });
                    open_types.push(types.len() - 1);
                    previous = "";
                    continue;
                }
                let declares = if kotlin { previous == "fun" } else { !previous.is_empty() && previous != "new" };
                if b.get(next) == Some(&b'(') && declares {
                    let Some(close) = src.close(next) else { break };
                    let mut after = src.skip_space(close + 1);
                    let mut returns = if kotlin { "" } else { previous };
                    if kotlin && b.get(after) == Some(&b':') {
                        let at = src.skip_space(after + 1);
                        returns = src.word(at, true);
                        after = src.skip_space(at + returns.len());
                        if b.get(after) == Some(&b'<') {
                            after = src.skip_space(after_generics(src, after));
                        }
                    }
                    while !kotlin && after < b.len() && b[after] != b'{' && b[after] != b';' {
                        after += 1;
                    }
                    let end = match b.get(after) {
                        Some(b'{') => src.close(after).map_or(b.len(), |c| c + 1),
                        _ => after,
                    };
                    let method = Method {
                        name: word.to_owned(),
                        at: i,
                        annotations: std::mem::take(&mut pending),
                        params: next + 1..close,
                        returns: simple(returns).to_owned(),
                        end,
                    };
                    if let Some(&t) = open_types.last() {
                        types[t].methods.push(method);
                    }
                    previous = "";
                    i = end;
                    continue;
                }
                if kotlin && matches!(word, "val" | "var") {
                    pending.clear();
                }
                previous = word;
                i = end;
            }
            _ => i += 1,
        }
    }
    types
}

/// The supertypes named after a type's name, and its body (empty for a Kotlin class without one).
fn header(src: &Source, from: usize) -> (Vec<String>, Range<usize>) {
    let b = src.bytes();
    let (mut supers, mut listing) = (Vec::new(), false);
    let mut i = from;
    while i < b.len() {
        match b[i] {
            b'{' => return (supers, i + 1..src.close(i).unwrap_or(b.len())),
            b';' | b'}' => break,
            b'(' => i = src.close(i).map_or(b.len(), |c| c + 1),
            b'<' => i = after_generics(src, i),
            b':' => {
                listing = true;
                i += 1;
            }
            b'@' => {
                let (_, next) = annotation(src, i);
                let after = src.skip_space(next);
                if !["constructor", "private", "internal"].contains(&src.word(after, false)) {
                    break;
                }
                i = after;
            }
            c if is_word(c) => {
                let word = src.word(i, true);
                match word {
                    "extends" | "implements" => listing = true,
                    "permits" | "where" => listing = false,
                    "constructor" | "private" | "by" => {}
                    _ if DECLARATION.contains(&word) => break,
                    _ if listing => supers.push(simple(word).to_owned()),
                    _ => {}
                }
                i += word.len();
            }
            _ => i += 1,
        }
    }
    (supers, i..i)
}

/// The project's Java and Kotlin sources together: types by name and string constants.
pub(super) struct Jvm<'a> {
    files: Vec<File<'a>>,
    types: HashMap<String, Vec<(usize, usize)>>,
    /// By name: the class that holds it, its file and its value's expression.
    constants: HashMap<String, Vec<(String, usize, Range<usize>)>>,
}

const SHORTCUTS: &[(&str, &str)] = &[
    ("GetMapping", "GET"),
    ("PostMapping", "POST"),
    ("PutMapping", "PUT"),
    ("DeleteMapping", "DELETE"),
    ("PatchMapping", "PATCH"),
];
const VERBS: &[&str] = &["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS"];

/// A mapping annotation, with the file that writes it.
struct Mapping {
    methods: Vec<String>,
    paths: Vec<String>,
}

/// A method that calls an HTTP endpoint: a Feign client's or one with a `RestTemplate` / `WebClient` / `RestClient` call.
pub(super) struct Caller {
    pub path: std::path::PathBuf,
    pub line: u32,
    pub col: u32,
    pub name: String,
    pub method: String,
    pub url: String,
    /// The service the client names: a Feign client's name or the host of a load-balanced URL.
    pub service: Option<String>,
}

impl<'a> Jvm<'a> {
    pub fn new(sources: &'a [RouteSource]) -> Self {
        let files: Vec<File> = sources
            .iter()
            .filter(|s| s.path.0.extension().is_some_and(|e| e == "java" || e == "kt" || e == "kts"))
            .map(|s| File::new(&s.path.0, &s.text))
            .collect();
        let mut types: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
        let mut constants: HashMap<String, Vec<(String, usize, Range<usize>)>> = HashMap::new();
        for (f, file) in files.iter().enumerate() {
            for (t, ty) in file.types.iter().enumerate() {
                types.entry(ty.name.clone()).or_default().push((f, t));
            }
            for (name, at, value) in constants_of(&file.src) {
                let holder = file.types.iter().filter(|t| t.body.contains(&at)).min_by_key(|t| t.body.len());
                let holder = holder.map(|t| t.name.clone()).unwrap_or_default();
                constants.entry(name).or_default().push((holder, f, value));
            }
        }
        Jvm { files, types, constants }
    }

    fn resolve(&self, file: usize, name: &str, depth: usize) -> Option<String> {
        // `${api.base:/api}`, a property with a default.
        if name.contains(':') {
            return resolved(&format!("${{{name}}}"));
        }
        let mut parts = name.rsplit('.');
        let last = parts.next()?;
        let holder = parts.find(|p| *p != "Companion");
        let known = self.constants.get(last)?;
        let found = match holder {
            Some(holder) => known.iter().find(|c| c.0 == holder),
            None => known.iter().find(|c| c.1 == file).or_else(|| known.first().filter(|_| known.len() == 1)),
        }?;
        if depth > 8 {
            return None;
        }
        let (_, at, value) = found;
        self.files[*at].src.string(value.clone(), b'+', &|n| self.resolve(*at, n, depth + 1))
    }

    fn strings(&self, file: usize, range: Range<usize>) -> Vec<String> {
        self.files[file].src.strings(range, b'+', &|n| self.resolve(file, n, 0))
    }

    /// The value of the annotation's argument `names[..]`; a single unnamed argument is its `value`.
    fn argument(&self, file: usize, a: &Annotation, names: &[&str]) -> Vec<Range<usize>> {
        let Some(open) = a.open else { return Vec::new() };
        let args = self.files[file].src.arguments(open);
        args.into_iter()
            .filter(|(name, _)| name.map_or(names.contains(&"value"), |n| names.contains(&n)))
            .map(|(_, r)| r)
            .collect()
    }

    fn argument_strings(&self, file: usize, a: &Annotation, names: &[&str]) -> Vec<String> {
        self.argument(file, a, names).into_iter().flat_map(|r| self.strings(file, r)).collect()
    }

    /// The type a name stands for in a file; of several with that name the imported one, else the nearest.
    fn find_type(&self, from: usize, name: &str) -> Option<(usize, usize)> {
        let known = self.types.get(name)?;
        if known.len() == 1 {
            return known.first().copied();
        }
        let importer = &self.files[from];
        let folder =
            |f: usize| self.files[f].path.parent().unwrap_or(Path::new("")).to_string_lossy().replace('\\', "/");
        let imported = |f: usize, import: &str| folder(f).ends_with(&import.replace('.', "/"));
        let explicit = importer.imports.iter().find_map(|i| i.strip_suffix(name)?.strip_suffix('.'));
        let rank = |&&(f, _): &&(usize, usize)| {
            let shared = self.files[f].path.components().zip(importer.path.components());
            let shared = shared.take_while(|(a, b)| a == b).count();
            let scope = if explicit.is_some_and(|i| imported(f, i)) {
                4
            } else if f == from {
                3
            } else if folder(f) == folder(from) {
                2
            } else {
                usize::from(importer.imports.iter().any(|i| i.strip_suffix(".*").is_some_and(|i| imported(f, i))))
            };
            (scope, shared)
        };
        known.iter().rev().max_by_key(rank).copied()
    }

    fn ty(&self, at: (usize, usize)) -> &Type {
        &self.files[at.0].types[at.1]
    }

    /// The type's supertypes, nearest first.
    fn supers(&self, of: (usize, usize)) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        let mut queue = std::collections::VecDeque::from([of]);
        while let Some(at) = queue.pop_front() {
            for name in &self.ty(at).supers {
                if let Some(found) = self.find_type(at.0, name)
                    && found != of
                    && !out.contains(&found)
                    && out.len() < 64
                {
                    out.push(found);
                    queue.push_back(found);
                }
            }
        }
        out
    }

    /// The methods a class answers with: its own and those of its base classes, each with the declaration (its own or a
    /// supertype's) whose annotations `mapped` recognises.
    fn mapped_methods(
        &self,
        of: (usize, usize),
        mapped: &dyn Fn(usize, &Method) -> bool,
    ) -> Vec<(MethodAt<'_>, MethodAt<'_>)> {
        let supers = self.supers(of);
        let mut out = Vec::new();
        let arity = |f: usize, m: &Method| self.files[f].src.split(m.params.clone(), b',').len();
        let overloaded = |f: usize, m: &Method| {
            let owner = self.files[f].types.iter().find(|t| t.methods.iter().any(|o| o.at == m.at));
            owner.is_some_and(|t| {
                t.methods.iter().filter(|o| o.name == m.name && arity(f, o) == arity(f, m)).count() > 1
            })
        };
        // Overloads are told apart by the types of their parameters.
        let same = |a: (usize, &Method), b: (usize, &Method)| {
            a.1.name == b.1.name
                && arity(a.0, a.1) == arity(b.0, b.1)
                && (self.overrides(a, b) || !overloaded(a.0, a.1) && !overloaded(b.0, b.1))
        };
        let classes = supers.iter().filter(|t| self.ty(**t).kind == Kind::Class);
        let mut seen: Vec<(usize, &Method)> = Vec::new();
        for &(f, t) in std::iter::once(&of).chain(classes) {
            for method in &self.files[f].types[t].methods {
                let own = (f, method);
                if seen.iter().any(|s| same(*s, own)) {
                    continue;
                }
                seen.push(own);
                let declared = if mapped(f, method) {
                    Some(own)
                } else {
                    let inherited = supers
                        .iter()
                        .flat_map(|&(sf, st)| self.files[sf].types[st].methods.iter().map(move |m| (sf, m)));
                    inherited.filter(|d| same(*d, own)).find(|(sf, m)| mapped(*sf, m))
                };
                if let Some(declared) = declared {
                    out.push((own, declared));
                }
            }
        }
        out
    }

    /// The type of a parameter, as written.
    fn parameter_type(&self, f: usize, param: Range<usize>) -> &str {
        let src = &self.files[f].src;
        let mut at = src.skip_space(param.start);
        while at < param.end && src.bytes()[at] == b'@' {
            at = src.skip_space(annotation(src, at).1);
        }
        let text = src.code[at.min(param.end)..param.end].trim();
        if self.files[f].path.extension().is_some_and(|e| e != "java") {
            return text.split_once(':').map_or("", |(_, ty)| ty.split('=').next().unwrap_or(ty).trim());
        }
        let ty = text.rfind(char::is_whitespace).map_or("", |n| text[..n].trim());
        ty.strip_prefix("final ").unwrap_or(ty).trim()
    }

    /// Whether a method overrides `declared`, whose parameters may be of a type variable (`ID id`).
    fn overrides(&self, method: (usize, &Method), declared: (usize, &Method)) -> bool {
        let params = |(f, m): (usize, &Method)| -> Vec<&str> {
            self.files[f].src.split(m.params.clone(), b',').into_iter().map(|p| self.parameter_type(f, p)).collect()
        };
        let (own, theirs) = (params(method), params(declared));
        let owner = self.files[declared.0].types.iter().filter(|t| t.body.contains(&declared.1.at));
        let owner = owner.min_by_key(|t| t.body.len());
        let open = |ty: &str| owner.is_some_and(|t| t.variables.iter().any(|v| comparable(v) == comparable(ty)));
        method.1.name == declared.1.name
            && own.len() == theirs.len()
            && own.iter().zip(&theirs).all(|(a, b)| b.is_empty() || open(b) || comparable(a) == comparable(b))
    }

    fn mapping(&self, file: usize, annotations: &[Annotation]) -> Option<Mapping> {
        annotations.iter().find_map(|a| {
            let paths = || self.argument_strings(file, a, &["value", "path"]);
            if let Some((_, verb)) = SHORTCUTS.iter().find(|s| s.0 == a.name) {
                return Some(Mapping { methods: vec![(*verb).to_owned()], paths: paths() });
            }
            (a.name == "RequestMapping").then(|| {
                let src = &self.files[file].src;
                let methods = self.argument(file, a, &["method"]);
                let methods = methods.into_iter().flat_map(|r| src.items(r));
                Mapping { methods: methods.map(|r| simple(&src.code[r]).to_owned()).collect(), paths: paths() }
            })
        })
    }

    fn endpoint(&self, framework: &str, controller: &str, own: (usize, &Method), at: usize) -> Endpoint {
        let file = &self.files[own.0];
        let (line, col) = file.src.position(at);
        Endpoint {
            method: String::new(),
            framework: framework.to_owned(),
            url: String::new(),
            controller: controller.to_owned(),
            method_name: own.1.name.clone(),
            path: file.path.to_path_buf().into(),
            line,
            col,
            query: Vec::new(),
            body: false,
        }
    }

    pub fn spring(&self) -> Vec<Endpoint> {
        let mut out = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            for (t, ty) in file.types.iter().enumerate() {
                if ty.kind == Kind::Class && ty.annotations.iter().any(|a| a.name.ends_with("Controller")) {
                    self.spring_controller((f, t), &mut out);
                }
            }
        }
        out
    }

    fn spring_controller(&self, at: (usize, usize), out: &mut Vec<Endpoint>) {
        let ty = self.ty(at);
        let class = std::iter::once(at)
            .chain(self.supers(at))
            .find_map(|(f, t)| self.mapping(f, &self.files[f].types[t].annotations))
            .unwrap_or(Mapping { methods: Vec::new(), paths: Vec::new() });
        for (own, declared) in self.mapped_methods(at, &|f, m| self.mapping(f, &m.annotations).is_some()) {
            let Some(found) = self.mapping(declared.0, &declared.1.annotations) else { continue };
            let is_mapping = |a: &&Annotation| a.name.ends_with("Mapping");
            let position = own.1.annotations.iter().find(is_mapping).map_or(own.1.at, |a| a.at);
            let base = Endpoint {
                query: self.query(declared, "RequestParam"),
                body: self.annotated(declared, "RequestBody"),
                ..self.endpoint("Spring", &ty.name, own, position)
            };
            let methods = [&found.methods, &class.methods].into_iter().find(|m| !m.is_empty());
            push(out, base, methods.map_or(&[], |m| m), &class.paths, &found.paths);
        }
    }

    /// The parameters of `m` with annotation `name`, by the name in it or their own; `=value` when there is a default.
    fn query(&self, (f, m): (usize, &Method), name: &str) -> Vec<String> {
        let src = &self.files[f].src;
        let mut out = Vec::new();
        for param in src.split(m.params.clone(), b',') {
            let Some(a) = self.annotations_in(f, param.clone()).into_iter().find(|a| a.name == name) else { continue };
            let text = &src.code[param];
            if ["Map<", "HttpHeaders", "MultiValueMap"].iter().any(|t| text.contains(t)) {
                continue;
            }
            // `@RequestParam String q` / `@RequestParam q: String`.
            let own = match text.split_once(':') {
                Some((name, _)) => name.split_whitespace().last(),
                None => text.split(|c: char| !(c.is_alphanumeric() || c == '_')).rfind(|w| !w.is_empty()),
            };
            let given = self.argument_strings(f, &a, &["value", "name"]).into_iter().next();
            let Some(name) = given.or_else(|| own.map(str::to_owned)) else { continue };
            match self.argument_strings(f, &a, &["defaultValue"]).into_iter().next() {
                Some(value) => out.push(format!("{name}={value}")),
                None => out.push(name),
            }
        }
        out
    }

    fn annotations_in(&self, f: usize, r: Range<usize>) -> Vec<Annotation> {
        let src = &self.files[f].src;
        let (mut out, mut i) = (Vec::new(), r.start);
        while i < r.end {
            if src.bytes()[i] == b'@' {
                let (a, next) = annotation(src, i);
                out.push(a);
                i = next;
            } else {
                i += 1;
            }
        }
        out
    }

    fn annotated(&self, (f, m): (usize, &Method), name: &str) -> bool {
        self.annotations_in(f, m.params.clone()).iter().any(|a| a.name == name)
    }

    /// The verb of a JAX-RS method: `@GET` and friends, or an annotation the project marks `@HttpMethod("…")`.
    fn jaxrs_verb(&self, file: usize, m: &Method) -> Option<String> {
        m.annotations.iter().find_map(|a| {
            if VERBS.contains(&a.name.as_str()) {
                return Some(a.name.clone());
            }
            let (f, t) = self.find_type(file, &a.name)?;
            let marker = self.files[f].types[t].annotations.iter().find(|a| a.name == "HttpMethod")?;
            self.argument_strings(f, marker, &["value"]).into_iter().next()
        })
    }

    fn jaxrs_path(&self, file: usize, annotations: &[Annotation]) -> Option<String> {
        let path = annotations.iter().find(|a| a.name == "Path")?;
        self.argument_strings(file, path, &["value"]).into_iter().next().map(|p| without_patterns(&p))
    }

    fn uses_jaxrs(&self, file: usize) -> bool {
        self.files[file].src.code.contains("ws.rs")
    }

    pub fn jaxrs(&self) -> Vec<Endpoint> {
        let applications: Vec<(String, String)> = self
            .files
            .iter()
            .enumerate()
            .filter(|(f, _)| self.uses_jaxrs(*f))
            .flat_map(|(f, file)| file.types.iter().flat_map(|t| &t.annotations).map(move |a| (f, file, a)))
            .filter(|(_, _, a)| a.name == "ApplicationPath")
            .filter_map(|(f, file, a)| {
                Some((super::module_dir(file.path), self.argument_strings(f, a, &["value"]).into_iter().next()?))
            })
            .collect();
        let mut out = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            for (t, ty) in file.types.iter().enumerate() {
                if ty.kind != Kind::Class {
                    continue;
                }
                let own = std::iter::once((f, t)).chain(self.supers((f, t)));
                let root = own
                    .filter(|(f, _)| self.uses_jaxrs(*f))
                    .find_map(|(f, t)| self.jaxrs_path(f, &self.files[f].types[t].annotations));
                let Some(root) = root else { continue };
                let module = super::module_dir(file.path);
                let application = applications.iter().find(|a| a.0 == module).map_or("", |a| a.1.as_str());
                self.resource((f, t), &join_url(application, &root), &mut Vec::new(), &mut out);
            }
        }
        out
    }

    /// The methods of a resource under `prefix`; one with a path and no verb hands the rest to the type it returns.
    fn resource(&self, at: (usize, usize), prefix: &str, inside: &mut Vec<(usize, usize)>, out: &mut Vec<Endpoint>) {
        if inside.contains(&at) || inside.len() > 4 {
            return;
        }
        inside.push(at);
        let name = &self.ty(at).name;
        let mapped =
            |f: usize, m: &Method| m.annotations.iter().any(|a| a.name == "Path") || self.jaxrs_verb(f, m).is_some();
        for (own, declared) in self.mapped_methods(at, &mapped) {
            let path = self.jaxrs_path(declared.0, &declared.1.annotations).unwrap_or_default();
            let Some(verb) = self.jaxrs_verb(declared.0, declared.1) else {
                if let Some(next) = self.find_type(own.0, &own.1.returns) {
                    self.resource(next, &join_url(prefix, &path), inside, out);
                }
                continue;
            };
            let marks = |a: &&Annotation| a.name == "Path" || a.name == verb;
            let position = own.1.annotations.iter().find(marks).map_or(own.1.at, |a| a.at);
            let src = &self.files[declared.0].src;
            // An entity is the one parameter without an annotation.
            let body = verb != "GET"
                && src.split(declared.1.params.clone(), b',').into_iter().any(|p| src.bytes()[p.start] != b'@');
            let base = Endpoint {
                query: self.query(declared, "QueryParam"),
                body,
                ..self.endpoint("JAX-RS", name, own, position)
            };
            push(out, base, &[verb], &[prefix.to_owned()], &[path]);
        }
        inside.pop();
    }

    /// The Feign methods and `RestTemplate` / `WebClient` / `RestClient` calls whose URL literal matches the endpoint.
    pub fn callers(&self, method: &str, url: &str) -> Vec<Caller> {
        let mut out = Vec::new();
        for (f, file) in self.files.iter().enumerate() {
            for (t, ty) in file.types.iter().enumerate() {
                let Some(client) = ty.annotations.iter().find(|a| a.name == "FeignClient") else { continue };
                let service = self.argument_strings(f, client, &["value", "name", "serviceId"]).into_iter().next();
                let mut prefix = self.argument_strings(f, client, &["path"]).into_iter().next().unwrap_or_default();
                // The mappings may all be on an interface the client shares with the controller.
                let types: Vec<(usize, usize)> = std::iter::once((f, t)).chain(self.supers((f, t))).collect();
                let class = types.iter().find_map(|&at| self.mapping(at.0, &self.ty(at).annotations));
                if let Some(first) = class.and_then(|m| m.paths.into_iter().next()) {
                    prefix = join_url(&prefix, &first);
                }
                let methods =
                    types.iter().flat_map(|&(f, t)| self.files[f].types[t].methods.iter().map(move |m| (f, m)));
                let mut seen: Vec<(usize, &Method)> = Vec::new();
                for (f, m) in methods {
                    if seen.iter().any(|&s| self.overrides(s, (f, m))) {
                        continue;
                    }
                    let Some(found) = self.mapping(f, &m.annotations) else { continue };
                    seen.push((f, m));
                    let paths = if found.paths.is_empty() { vec![String::new()] } else { found.paths };
                    let verb = found.methods.first().map_or("GET", String::as_str);
                    let Some(path) = paths.iter().map(|p| join_url(&prefix, p)).find(|p| same_route(p, url)) else {
                        continue;
                    };
                    if method != "ANY" && verb != method {
                        continue;
                    }
                    let (line, col) = self.files[f].src.position(m.at);
                    out.push(Caller {
                        path: self.files[f].path.to_path_buf(),
                        line,
                        col,
                        name: format!("{}.{}", ty.name, m.name),
                        method: verb.to_owned(),
                        url: path,
                        service: service.clone(),
                    });
                }
            }
            self.rest_calls(f, method, url, &mut out);
        }
        out
    }

    fn rest_calls(&self, f: usize, method: &str, url: &str, out: &mut Vec<Caller>) {
        const TEMPLATE: &[(&str, &str)] = &[
            ("getForObject", "GET"),
            ("getForEntity", "GET"),
            ("headForHeaders", "HEAD"),
            ("postForObject", "POST"),
            ("postForEntity", "POST"),
            ("postForLocation", "POST"),
            ("patchForObject", "PATCH"),
            ("put", "PUT"),
            ("delete", "DELETE"),
            ("optionsForAllow", "OPTIONS"),
            ("exchange", ""),
            ("uri", ""),
        ];
        let file = &self.files[f];
        let src = &file.src;
        if !["RestTemplate", "WebClient", "RestClient"].iter().any(|t| src.code.contains(t)) {
            return;
        }
        let b = src.bytes();
        for (name, verb) in TEMPLATE {
            for at in src.words(name) {
                if at == 0 || b[at - 1] != b'.' {
                    continue;
                }
                let mut open = at + name.len();
                if b.get(open) == Some(&b'<') {
                    open = after_generics(src, open);
                }
                if b.get(open) != Some(&b'(') {
                    continue;
                }
                let args = src.arguments(open);
                let Some((_, first)) = args.first() else { continue };
                let Some(written) = src.string(first.clone(), b'+', &|n| self.resolve(f, n, 0)) else { continue };
                let verb = match *name {
                    // `.get().uri("…")`, `.method(HttpMethod.GET).uri("…")`.
                    "uri" => {
                        let before = src.code[..at - 1].trim_end();
                        let Some(open) = before.rfind('(').filter(|_| before.ends_with(')')) else { continue };
                        match before[..open].rsplit(|c: char| !c.is_alphanumeric()).next().unwrap_or_default() {
                            "method" => simple(before[open + 1..before.len() - 1].trim()).to_owned(),
                            other => other.to_uppercase(),
                        }
                    }
                    "exchange" => args.get(1).map(|a| simple(&src.code[a.1.clone()]).to_owned()).unwrap_or_default(),
                    // `cache.put("/a", …)` of a map takes a value and is no request.
                    "put" if writes_map(src, at) => continue,
                    _ => (*verb).to_owned(),
                };
                if !VERBS.contains(&verb.as_str()) || (method != "ANY" && verb != method) {
                    continue;
                }
                let (host, path) = split_url(&written);
                if path.is_empty() || !path.starts_with('/') || !same_route(path, url) {
                    continue;
                }
                let holder = file.types.iter().flat_map(|t| t.methods.iter().map(move |m| (t, m)));
                let holder = holder.filter(|(_, m)| m.at < at && at < m.end).max_by_key(|(_, m)| m.at);
                let (line, col) = src.position(first.start);
                out.push(Caller {
                    path: file.path.to_path_buf(),
                    line,
                    col,
                    name: holder.map_or_else(
                        || file.path.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
                        |(t, m)| format!("{}.{}", t.name, m.name),
                    ),
                    method: verb,
                    url: path.to_owned(),
                    // A bare host is a load-balanced service id; a real one can be any service.
                    service: host.filter(|h| !h.contains(['.', ':', '{']) && *h != "localhost").map(str::to_owned),
                });
            }
        }
    }
}

/// Whether the receiver of the `put` at `at` is declared in this file as a map.
fn writes_map(src: &Source, at: usize) -> bool {
    let before = &src.code[..at - 1];
    let start = before.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
    let receiver = &before[start..];
    src.words(receiver).any(|i| {
        let line = &src.code[src.code[..i].rfind('\n').map_or(0, |n| n + 1)..i];
        let java = line.contains("Map<") || line.trim_end().ends_with("Properties");
        let after = src.code[i + receiver.len()..].lines().next().unwrap_or_default();
        java || (after.trim_start().starts_with([':', '=']) && (after.contains("Map<") || after.contains("mapOf")))
    })
}

/// `http://host/path?query` as its host and path.
fn split_url(url: &str) -> (Option<&str>, &str) {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    match path.split_once("://") {
        Some((_, rest)) => match rest.find('/') {
            Some(at) => (Some(&rest[..at]), &rest[at..]),
            None => (Some(rest), "/"),
        },
        None => (None, path),
    }
}

fn push(out: &mut Vec<Endpoint>, base: Endpoint, methods: &[String], prefixes: &[String], paths: &[String]) {
    let (none, any) = ([String::new()], ["ANY".to_owned()]);
    for prefix in if prefixes.is_empty() { &none } else { prefixes } {
        for path in if paths.is_empty() { &none } else { paths } {
            for method in if methods.is_empty() { &any } else { methods } {
                out.push(Endpoint { method: method.clone(), url: join_url(prefix, path), ..base.clone() });
            }
        }
    }
}

/// `{id: \d+}` and `{id:[a-z]{2}}` as `{id}`.
fn without_patterns(path: &str) -> String {
    let (mut out, mut depth, mut skipping) = (String::new(), 0, false);
    for c in path.chars() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                skipping &= depth > 0;
            }
            ':' if depth == 1 => skipping = true,
            _ => {}
        }
        if !skipping && !(depth > 0 && c.is_whitespace()) {
            out.push(c);
        }
    }
    out
}

/// `String NAME = …;` and `const val NAME = …`: the name, where it is and its value.
fn constants_of(src: &Source) -> Vec<(String, usize, Range<usize>)> {
    let b = src.bytes();
    let mut out = Vec::new();
    for (word, end) in [("String", b';'), ("val", b'\n')] {
        for at in src.words(word) {
            let name_at = src.skip_space(at + word.len());
            let name = src.word(name_at, false);
            let mut i = src.skip_space(name_at + name.len());
            if word == "val" && b.get(i) == Some(&b':') {
                let ty = src.skip_space(i + 1);
                i = src.skip_space(ty + src.word(ty, true).len());
            }
            if name.is_empty() || b.get(i) != Some(&b'=') {
                continue;
            }
            let start = src.skip_space(i + 1);
            let Some(stop) = b[start..].iter().position(|c| *c == end || *c == b';').map(|n| start + n) else {
                continue;
            };
            let value = src.trim(start..stop);
            if !value.is_empty() {
                out.push((name.to_owned(), name_at, value));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn sources(files: &[(&str, &str)]) -> Vec<RouteSource> {
        files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: (*t).to_owned() }).collect()
    }

    fn listed(found: &[Endpoint]) -> Vec<String> {
        found.iter().map(|e| format!("{} {} {}.{}", e.method, e.url, e.controller, e.method_name)).collect()
    }

    #[test]
    fn mappings_span_lines_and_take_arrays_and_constants_of_other_files() {
        let files = sources(&[
            (
                "Paths.java",
                "class Paths { static final String API = \"/api\"; static final String V1 = API + \"/v1\"; }",
            ),
            (
                "Orders.java",
                "@RestController\n@RequestMapping(Paths.V1)\npublic class Orders {\n  private final Map<String, String> m = new HashMap<>();\n  @RequestMapping(\n    value = {\"/a\", \"/b\"},\n    method = {RequestMethod.GET, RequestMethod.POST})\n  public List<String> both(@RequestParam(defaultValue = \"1\") int page, @RequestParam(\"q\") String text) { return null; }\n  @PutMapping\n  void put(@RequestBody Order o) {}\n}",
            ),
        ]);
        let found = Jvm::new(&files).spring();
        assert_eq!(
            listed(&found),
            [
                "GET /api/v1/a Orders.both",
                "POST /api/v1/a Orders.both",
                "GET /api/v1/b Orders.both",
                "POST /api/v1/b Orders.both",
                "PUT /api/v1 Orders.put"
            ]
        );
        assert_eq!(found[0].query, ["page=1", "q"]);
        assert_eq!((found[0].line, found[0].col), (4, 2));
        assert!(found[4].body);
    }

    #[test]
    fn a_controller_lists_the_routes_of_its_interface_and_base_class() {
        let files = sources(&[
            (
                "OwnersApi.java",
                "@RequestMapping(\"/api\")\npublic interface OwnersApi {\n  @GetMapping(\"/owners/{id}\") Owner get(@PathVariable int id);\n  @PostMapping(\"/owners\") Owner add(@RequestBody Owner o);\n}",
            ),
            ("Base.java", "abstract class Base { @GetMapping(\"/ping\") String ping() { return \"\"; } }"),
            (
                "OwnerController.java",
                "@RestController\nclass OwnerController extends Base implements OwnersApi {\n  @Override public Owner get(int id) { return null; }\n  public Owner add(Owner o) { return o; }\n  public Owner add() { return null; }\n}",
            ),
        ]);
        let found = Jvm::new(&files).spring();
        assert_eq!(
            listed(&found),
            [
                "GET /api/owners/{id} OwnerController.get",
                "POST /api/owners OwnerController.add",
                "GET /api/ping OwnerController.ping"
            ]
        );
        assert!(found[0].path.0.ends_with("OwnerController.java"));
        assert_eq!(found[0].line, 2);
        assert!(found[1].body);
    }

    #[test]
    fn overloads_take_the_mapping_of_the_same_parameter_types() {
        let api = "package api;\n@RequestMapping(\"/api\") public interface Api {\n @GetMapping(\"/id\") String get(Long id);\n @GetMapping(\"/tags\") String get(java.util.List<String> tags);\n String get(int n);\n}";
        let controller = "package svc;\nimport api.Api;\n@RestController class C implements Api {\n public String get(List<String> t) { return \"\"; }\n public String get(final Long id) { return \"\"; }\n public String get(int n) { return \"\"; }\n}";
        let files = sources(&[("/p/api/Api.java", api), ("/p/svc/C.java", controller)]);
        assert_eq!(listed(&Jvm::new(&files).spring()), ["GET /api/tags C.get", "GET /api/id C.get"]);
        let any = "package api;\npublic interface Api { @GetMapping(\"/t\") String get(T id); }";
        let one = "package svc;\nimport api.Api;\n@RestController class C implements Api { public String get(Long id) { return \"\"; } }";
        let files = sources(&[("/p/api/Api.java", any), ("/p/svc/C.java", one)]);
        assert_eq!(listed(&Jvm::new(&files).spring()), ["GET /t C.get"]);
    }

    #[test]
    fn an_interface_is_the_imported_or_the_nearest_one() {
        let api = |package: &str, path: &str| {
            format!("package {package};\npublic interface Api {{ @GetMapping(\"{path}\") String get(); }}")
        };
        let controller = |import: &str| {
            format!(
                "package svc;\n{import}\n@RestController class C implements Api {{ public String get() {{ return \"\"; }} }}"
            )
        };
        let urls = |files: &[(&str, &str)]| -> Vec<String> {
            Jvm::new(&sources(files)).spring().into_iter().map(|e| e.url).collect()
        };
        let (own, other) = (api("api", "/own"), api("other", "/other"));
        let files = [("/p/api/Api.java", own.as_str()), ("/p/other/Api.java", other.as_str())];
        assert_eq!(urls(&[files[0], files[1], ("/p/svc/C.java", &controller("import api.Api;"))]), ["/own"]);
        assert_eq!(urls(&[files[0], files[1], ("/p/svc/C.java", &controller("import other.*;"))]), ["/other"]);
        let (a, b) = (api("api", "/a"), api("api", "/b"));
        let both = [("/p/a/api/Api.java", a.as_str()), ("/p/b/api/Api.java", b.as_str())];
        assert_eq!(urls(&[both[0], both[1], ("/p/b/svc/C.java", &controller("import api.Api;"))]), ["/b"]);
    }

    #[test]
    fn a_feign_client_has_the_mappings_of_the_interface_it_extends() {
        let files = sources(&[
            (
                "Api.java",
                "@RequestMapping(\"/api\") public interface Api { @GetMapping(\"/{id}\") String get(Long id); }",
            ),
            (
                "Client.java",
                "@FeignClient(\"orders\") interface OrdersClient extends Api { @PostMapping(\"/new\") void add(); }",
            ),
        ]);
        let jvm = Jvm::new(&files);
        let names = |method: &str, url: &str| -> Vec<String> {
            jvm.callers(method, url).into_iter().map(|c| format!("{} {}", c.name, c.url)).collect()
        };
        assert_eq!(names("GET", "/api/{id}"), ["OrdersClient.get /api/{id}"]);
        assert_eq!(names("POST", "/api/new"), ["OrdersClient.add /api/new"]);
    }

    #[test]
    fn kotlin_controllers_are_read() {
        let files = sources(&[(
            "Items.kt",
            "const val ROOT = \"/items\"\ndata class Item(val id: Int)\n@RestController\n@RequestMapping(ROOT)\nclass Items(private val repo: Repo) : Base() {\n    @GetMapping(\"/{id}\")\n    fun one(@PathVariable id: Int): Item = repo.find(id)\n\n    @PostMapping(path = [\"/x\", \"/y\"])\n    suspend fun add(@RequestBody item: Item) { repo.add(item) }\n}\n",
        )]);
        let found = Jvm::new(&files).spring();
        assert_eq!(listed(&found), ["GET /items/{id} Items.one", "POST /items/x Items.add", "POST /items/y Items.add"]);
    }

    #[test]
    fn jaxrs_resources_have_the_application_path_and_sub_resources() {
        let files = sources(&[
            (
                "app/src/main/java/App.java",
                "import jakarta.ws.rs.*;\n@ApplicationPath(\"/api\")\nclass App extends Application {}",
            ),
            (
                "app/src/main/java/Books.java",
                "import jakarta.ws.rs.*;\n@Path(\"books\")\npublic class Books {\n  @GET public List<Book> all(@QueryParam(\"page\") int page) { return null; }\n  @POST @Path(\"{id: [0-9]+}/copies\") public Response copy(@PathParam(\"id\") int id, Copy c) { return null; }\n  @Path(\"{id}/reviews\") public Reviews reviews() { return new Reviews(); }\n  @PURGE public void purge() {}\n}",
            ),
            (
                "app/src/main/java/Reviews.java",
                "import jakarta.ws.rs.*;\npublic class Reviews { @DELETE @Path(\"{r}\") public void drop() {} }",
            ),
            (
                "app/src/main/java/PURGE.java",
                "import jakarta.ws.rs.HttpMethod;\n@HttpMethod(\"PURGE\") public @interface PURGE {}",
            ),
        ]);
        let found = Jvm::new(&files).jaxrs();
        assert_eq!(
            listed(&found),
            [
                "GET /api/books Books.all",
                "POST /api/books/{id}/copies Books.copy",
                "DELETE /api/books/{id}/reviews/{r} Reviews.drop",
                "PURGE /api/books Books.purge"
            ]
        );
        assert_eq!(found[0].query, ["page"]);
        assert!(found[1].body);
    }

    #[test]
    fn clients_of_an_endpoint_are_feign_methods_and_url_literals() {
        let files = sources(&[
            (
                "UserClient.java",
                "@FeignClient(name = \"users\", path = \"/api\")\ninterface UserClient {\n  @GetMapping(\"/users/{id}\") User one(@PathVariable long id);\n  @PostMapping(\"/users\") User add(User u);\n}",
            ),
            (
                "Calls.java",
                "class Calls {\n  RestTemplate rest; WebClient web; Map<String, String> cache;\n  void a() { rest.getForObject(\"http://users/api/users/{id}\", User.class, 1); }\n  void b() { web.get().uri(\"/api/users/5\").retrieve(); }\n  void c() { rest.exchange(\"http://localhost:8080/api/users/1?x=1\", HttpMethod.GET, null, User.class); }\n  void d() { rest.delete(\"/api/users/1\"); cache.put(\"/api/users/1\", \"\"); }\n}",
            ),
        ]);
        let jvm = Jvm::new(&files);
        let of = |method: &str| {
            let found = jvm.callers(method, "/api/users/{id}");
            found.into_iter().map(|c| (c.name, c.service)).collect::<Vec<_>>()
        };
        assert_eq!(
            of("GET"),
            [
                ("UserClient.one".to_owned(), Some("users".to_owned())),
                ("Calls.a".to_owned(), Some("users".to_owned())),
                ("Calls.c".to_owned(), None),
                ("Calls.b".to_owned(), None),
            ]
        );
        assert_eq!(of("DELETE"), [("Calls.d".to_owned(), None)]);
        assert_eq!(of("PUT"), []);
    }
}
