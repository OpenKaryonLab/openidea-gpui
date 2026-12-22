//! ASP.NET Core: controllers' attribute and conventional routes, Minimal API `Map…` calls under their `MapGroup`
//! prefixes, and Razor Pages.

use super::source::{Lang, Source, is_word};
use super::{Endpoint, RouteSource, found, join_url};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;

/// `Name(arguments)` inside `[…]`.
struct Attribute {
    name: String,
    at: usize,
    open: Option<usize>,
}

struct Method {
    name: String,
    at: usize,
    public: bool,
    attributes: Vec<Attribute>,
}

struct Class {
    name: String,
    base: Vec<String>,
    is_abstract: bool,
    attributes: Vec<Attribute>,
    methods: Vec<Method>,
    body: Range<usize>,
}

struct File<'a> {
    path: &'a Path,
    src: Source<'a>,
    classes: Vec<Class>,
}

const VERBS: &[(&str, &str)] = &[
    ("HttpGet", "GET"),
    ("HttpPost", "POST"),
    ("HttpPut", "PUT"),
    ("HttpDelete", "DELETE"),
    ("HttpPatch", "PATCH"),
    ("HttpHead", "HEAD"),
    ("HttpOptions", "OPTIONS"),
];
const MAPS: &[(&str, &str)] =
    &[("MapGet", "GET"), ("MapPost", "POST"), ("MapPut", "PUT"), ("MapDelete", "DELETE"), ("MapPatch", "PATCH")];

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let mut out = Vec::new();
    let mut files = Vec::new();
    for s in sources {
        let path = s.path.0.as_path();
        match path.extension().and_then(|e| e.to_str()) {
            Some("cs") => {
                let src = Source::new(&s.text, Lang::CSharp);
                let classes = classes(&src);
                files.push(File { path, src, classes });
            }
            Some("cshtml") => page(path, &s.text, &mut out),
            _ => {}
        }
    }
    let conventional = files.iter().find_map(|f| {
        if f.src.words("MapDefaultControllerRoute").next().is_some() {
            return Some("{controller=Home}/{action=Index}/{id?}".to_owned());
        }
        let at = f.src.words("MapControllerRoute").next()?;
        let args = f.src.arguments(at + "MapControllerRoute".len());
        let pattern = args.iter().find(|a| a.0 == Some("pattern")).or_else(|| args.get(1))?;
        text(&f.src, pattern.1.clone())
    });
    for file in &files {
        for class in &file.classes {
            controller(&files, file, class, conventional.as_deref(), &mut out);
        }
    }
    minimal(&files, &mut out);
    out
}

/// A literal, or `None` for an interpolated one.
fn text(src: &Source, r: Range<usize>) -> Option<String> {
    if src.code[r.clone()].starts_with('$') {
        return None;
    }
    src.string(r, b'+', &|name| constant(src, name.rsplit('.').next().unwrap_or(name)))
}

fn constant(src: &Source, name: &str) -> Option<String> {
    src.words("const").find_map(|at| {
        let end = at + src.code[at..].find(';')?;
        let (left, _) = src.code[at..end].split_once('=')?;
        (left.split_whitespace().last() == Some(name))
            .then(|| src.string(src.trim(at + left.len() + 1..end), b'+', &|_| None))?
    })
}

fn attributes(src: &Source, open: usize) -> Vec<Attribute> {
    let Some(inside) = src.inside(open) else { return Vec::new() };
    src.split(inside, b',')
        .into_iter()
        .map(|r| {
            let name = src.word(r.start, true);
            let paren = r.start + name.len();
            let simple = name.rsplit('.').next().unwrap_or(name);
            Attribute {
                name: simple.strip_suffix("Attribute").unwrap_or(simple).to_owned(),
                at: open,
                open: (src.bytes().get(paren) == Some(&b'(')).then_some(paren),
            }
        })
        .collect()
}

fn classes(src: &Source) -> Vec<Class> {
    let b = src.bytes();
    let mut out: Vec<Class> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut pending = Vec::new();
    let mut words: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        while open.last().is_some_and(|&c| i >= out[c].body.end) {
            open.pop();
        }
        match b[i] {
            b'[' => {
                if words.is_empty() {
                    pending.extend(attributes(src, i));
                }
                i = src.close(i).map_or(b.len(), |c| c + 1);
            }
            b'{' | b'(' => {
                pending.clear();
                words.clear();
                i = src.close(i).map_or(b.len(), |c| c + 1);
            }
            b';' | b'}' => {
                pending.clear();
                words.clear();
                i += 1;
            }
            b'=' => {
                while i < b.len() && b[i] != b';' {
                    i = if matches!(b[i], b'{' | b'(' | b'[') { src.close(i).unwrap_or(b.len()) } else { i } + 1;
                }
            }
            c if is_word(c) => {
                let word = src.word(i, true);
                let end = i + word.len();
                let next = src.skip_space(end);
                if word == "namespace" {
                    i = src.code[end..].find(['{', ';']).map_or(b.len(), |n| end + n + 1);
                    words.clear();
                } else if word == "class" || (word == "record" && src.word(next, false) != "class") {
                    let name = src.word(next, false).to_owned();
                    let brace = src.code[next..].find(['{', ';']).map_or(b.len(), |n| next + n);
                    let head = &src.code[next + name.len()..brace];
                    let base = head.split_once(':').map_or("", |h| h.1).split(" where ").next().unwrap_or_default();
                    let base =
                        base.split(',').map(|s| s.trim().split(['<', '(']).next().unwrap_or_default().to_owned());
                    let body = src.inside(brace).filter(|_| b.get(brace) == Some(&b'{')).unwrap_or(brace..brace);
                    i = (brace + 1).min(b.len());
                    out.push(Class {
                        name,
                        base: base.filter(|s| !s.is_empty()).collect(),
                        is_abstract: words.contains(&"abstract"),
                        attributes: std::mem::take(&mut pending),
                        methods: Vec::new(),
                        body,
                    });
                    open.push(out.len() - 1);
                    words.clear();
                } else {
                    // Generic methods are no actions: `Get<T>(`.
                    if b.get(next) == Some(&b'(')
                        && words.len() > 1
                        && let Some(&class) = open.last()
                    {
                        out[class].methods.push(Method {
                            name: word.to_owned(),
                            at: i,
                            public: words.contains(&"public") && !words.contains(&"static"),
                            attributes: std::mem::take(&mut pending),
                        });
                        words.clear();
                        i = src.close(next).map_or(b.len(), |c| c + 1);
                    } else {
                        words.push(word);
                        i = end;
                    }
                }
            }
            _ => i += 1,
        }
    }
    out
}

/// The route templates of `[Route("…")]` or `[HttpGet("…")]`; an attribute without one gives none.
fn template(src: &Source, a: &Attribute) -> Option<String> {
    let args = src.arguments(a.open?);
    let given = args.iter().find(|(n, _)| n.is_none_or(|n| n == "template"))?;
    text(src, given.1.clone())
}

fn controller(files: &[File], file: &File, class: &Class, conventional: Option<&str>, out: &mut Vec<Endpoint>) {
    let marked = class.attributes.iter().any(|a| a.name == "ApiController" || a.name == "Controller");
    let derived = class.base.iter().any(|b| b.ends_with("Controller") || b.ends_with("ControllerBase"));
    if class.is_abstract || class.attributes.iter().any(|a| a.name == "NonController") {
        return;
    }
    if !(marked || derived || class.name.ends_with("Controller")) {
        return;
    }
    // The class, then its base classes in the project.
    let mut chain = vec![(file, class)];
    while let Some(next) = chain.last().and_then(|(_, c)| c.base.first()).and_then(|base| {
        files.iter().flat_map(|f| f.classes.iter().map(move |c| (f, c))).find(|(_, c)| c.name == *base)
    }) {
        if chain.len() > 8 || chain.iter().any(|(_, c)| std::ptr::eq(*c, next.1)) {
            break;
        }
        chain.push(next);
    }
    let routes_of = |f: &File, list: &[Attribute]| -> Vec<String> {
        list.iter().filter(|a| a.name == "Route").filter_map(|a| template(&f.src, a)).collect()
    };
    let bases = chain.iter().map(|(f, c)| routes_of(f, &c.attributes)).find(|r| !r.is_empty()).unwrap_or_default();
    let area = chain
        .iter()
        .find_map(|(f, c)| c.attributes.iter().find(|a| a.name == "Area").and_then(|a| template(&f.src, a)));
    let name = class.name.strip_suffix("Controller").unwrap_or(&class.name);
    let mut seen: Vec<&str> = Vec::new();
    for (f, c) in &chain {
        for m in &c.methods {
            if !m.public || seen.contains(&m.name.as_str()) && !std::ptr::eq(*c, class) || m.name == c.name {
                continue;
            }
            seen.push(&m.name);
            if m.attributes.iter().any(|a| a.name == "NonAction") {
                continue;
            }
            let action = m.name.strip_suffix("Async").unwrap_or(&m.name);
            let fill = |t: &str| {
                let t = t.replace("[controller]", name).replace("[action]", action);
                parameters(&t.replace("[area]", area.as_deref().unwrap_or("")))
            };
            let join = |own: &str| -> Vec<String> {
                if let Some(rooted) = own.strip_prefix("~/").or_else(|| own.strip_prefix('/')) {
                    return vec![join_url("", &fill(rooted))];
                }
                if bases.is_empty() {
                    return vec![join_url("", &fill(own))];
                }
                bases.iter().map(|b| join_url(&fill(b), &fill(own))).collect()
            };
            let own_routes = routes_of(f, &m.attributes);
            let mut verbs: Vec<(&str, Option<String>, usize)> = Vec::new();
            for a in &m.attributes {
                if let Some((_, verb)) = VERBS.iter().find(|v| v.0 == a.name) {
                    verbs.push((verb, template(&f.src, a), a.at));
                }
            }
            let mut push = |method: &str, url: String, at: usize| {
                out.push(found(&f.src, f.path, "ASP.NET Core", method, url, &class.name, &m.name, at));
            };
            if verbs.is_empty() && own_routes.is_empty() && bases.is_empty() {
                let Some(pattern) = conventional else { continue };
                push("ANY", by_convention(pattern, name, action, area.as_deref()), m.at);
                continue;
            }
            if verbs.is_empty() {
                let at = m.attributes.iter().find(|a| a.name == "Route").map_or(m.at, |a| a.at);
                verbs.push(("ANY", None, at));
            }
            for (verb, own, at) in verbs {
                let templates = own.map_or_else(|| own_routes.clone(), |t| vec![t]);
                let templates = if templates.is_empty() { vec![String::new()] } else { templates };
                if templates == [""] && bases.is_empty() {
                    if let Some(pattern) = conventional {
                        push(verb, by_convention(pattern, name, action, area.as_deref()), at);
                    }
                    continue;
                }
                templates.iter().flat_map(|t| join(t)).for_each(|url| push(verb, url, at));
            }
        }
    }
}

/// `{controller=Home}/{action=Index}/{id?}` for an action; its optional parameters are left out.
fn by_convention(pattern: &str, controller: &str, action: &str, area: Option<&str>) -> String {
    let segments = pattern.split('/').filter_map(|s| {
        let name = s.trim_matches(['{', '}']).split(['=', ':', '?']).next().unwrap_or_default();
        match name {
            _ if !s.starts_with('{') => Some(s.to_owned()),
            "controller" => Some(controller.to_owned()),
            "action" => Some(action.to_owned()),
            "area" => area.map(str::to_owned),
            _ if s.ends_with("?}") || s.contains('=') => None,
            _ => Some(format!("{{{name}}}")),
        }
    });
    join_url("", &segments.collect::<Vec<_>>().join("/"))
}

/// `{id:int}`, `{id?}`, `{*path}`, `{n=1}` as `{id}`, `{path}`, `{n}`.
fn parameters(path: &str) -> String {
    let (mut out, mut depth, mut name) = (String::new(), 0, false);
    for c in path.chars() {
        match c {
            '{' => {
                depth += 1;
                name = true;
                if depth == 1 {
                    out.push('{');
                }
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    out.push('}');
                }
            }
            _ if depth == 0 => out.push(c),
            '*' => {}
            c if name && (c.is_alphanumeric() || c == '_' || c == '-') => out.push(c),
            _ => name = false,
        }
    }
    out
}

/// The `Map…` calls of all files; `prefixes` holds what each extension method's first parameter stands for.
fn minimal(files: &[File], out: &mut Vec<Endpoint>) {
    let mut prefixes: HashMap<(usize, String), Vec<String>> = HashMap::new();
    let mut extensions: Vec<(usize, &str, &str, Range<usize>)> = Vec::new();
    for (f, file) in files.iter().enumerate() {
        for at in file.src.words("this") {
            let before = file.src.code[..at].trim_end();
            let Some(before) = before.strip_suffix('(') else { continue };
            let start = before.rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
            let ty = file.src.skip_space(at + 4);
            let param = file.src.skip_space(ty + file.src.word(ty, true).len());
            let body = file.src.code[param..].find('{').and_then(|n| file.src.inside(param + n));
            if let Some(body) = body {
                extensions.push((f, &before[start..], file.src.word(param, false), body));
            }
        }
    }
    // Extensions may map groups of other extensions: a few rounds reach the inner ones.
    for _ in 0..4 {
        let mut next: HashMap<(usize, String), Vec<String>> = HashMap::new();
        for (f, file) in files.iter().enumerate() {
            for (at_file, name, param, _) in &extensions {
                for at in file.src.words(name).filter(|&at| at > 0 && file.src.bytes()[at - 1] == b'.') {
                    let into = next.entry((*at_file, format!("{name}.{param}"))).or_default();
                    for prefix in receiver(file, f, at - 1, &extensions, &prefixes, 0) {
                        if !into.contains(&prefix) {
                            into.push(prefix);
                        }
                    }
                }
            }
        }
        if next == prefixes {
            break;
        }
        prefixes = next;
    }
    for (f, file) in files.iter().enumerate() {
        let src = &file.src;
        for (call, verb) in MAPS.iter().copied().chain([("MapMethods", ""), ("Map", "ANY")]) {
            for at in src.words(call).filter(|&at| at > 0 && src.bytes()[at - 1] == b'.') {
                let open = at + call.len();
                if src.bytes().get(open) != Some(&b'(') {
                    continue;
                }
                let args = src.arguments(open);
                let Some(own) = args.first().and_then(|a| text(src, a.1.clone())) else { continue };
                if args.len() < 2 {
                    continue;
                }
                let verbs = if verb.is_empty() {
                    let list = &src.text[args[1].1.clone()];
                    list.split('"').skip(1).step_by(2).map(str::to_uppercase).collect()
                } else {
                    vec![verb.to_owned()]
                };
                let handler = args.last().map_or("", |a| &src.code[a.1.clone()]);
                let handler = if handler.bytes().all(|c| is_word(c) || c == b'.') { handler } else { "" };
                let class = file.classes.iter().find(|c| c.body.contains(&at)).map_or("Program", |c| c.name.as_str());
                for prefix in receiver(file, f, at - 1, &extensions, &prefixes, 0) {
                    for verb in &verbs {
                        let url = join_url(&prefix, &parameters(&own));
                        out.push(found(src, file.path, "ASP.NET Core", verb, url, class, handler, at));
                    }
                }
            }
        }
    }
}

/// The prefixes of the expression that ends before the `.` at `dot`.
fn receiver(
    file: &File,
    f: usize,
    dot: usize,
    extensions: &[(usize, &str, &str, Range<usize>)],
    prefixes: &HashMap<(usize, String), Vec<String>>,
    depth: usize,
) -> Vec<String> {
    let src = &file.src;
    let before = src.code[..dot].trim_end();
    let none = || vec![String::new()];
    if depth > 16 {
        return none();
    }
    let word_start =
        |end: usize| src.code[..end].rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
    if before.ends_with(')') {
        // The `(` that this `)` closes: the last one whose match is here.
        let close = before.len() - 1;
        let Some(open) = src.code[..close].rmatch_indices('(').map(|m| m.0).find(|&o| src.close(o) == Some(close))
        else {
            return none();
        };
        let start = word_start(open);
        if start == 0 || src.bytes()[start - 1] != b'.' {
            return none();
        }
        let above = receiver(file, f, start - 1, extensions, prefixes, depth + 1);
        if &src.code[start..open] != "MapGroup" {
            return above;
        }
        let Some(own) = src.arguments(open).first().and_then(|a| text(src, a.1.clone())) else { return Vec::new() };
        return above.iter().map(|p| join_url(p, &parameters(&own))).collect();
    }
    let start = word_start(before.len());
    let name = &before[start..];
    if name.is_empty() {
        return none();
    }
    // `var group = app.MapGroup("…")…;` — the nearest one above.
    let assigned = src.words(name).filter(|&at| at < start).filter_map(|at| {
        let sign = src.skip_space(at + name.len());
        let value = src.bytes().get(sign) == Some(&b'=') && src.bytes().get(sign + 1) != Some(&b'>');
        value.then_some(sign + 1)
    });
    if let Some(value) = assigned.last() {
        let end = src.code[value..].find(';').map_or(src.code.len(), |n| value + n);
        if src.code[value..end].contains(".MapGroup(") && end < dot {
            return receiver(file, f, end, extensions, prefixes, depth + 1);
        }
        return none();
    }
    let extension = extensions.iter().find(|e| e.0 == f && e.2 == name && e.3.contains(&dot));
    match extension.and_then(|e| prefixes.get(&(f, format!("{}.{name}", e.1)))) {
        Some(known) if !known.is_empty() => known.clone(),
        _ => none(),
    }
}

/// A Razor Page answers at its path under `Pages`, with the template of its `@page`.
fn page(path: &Path, text: &str, out: &mut Vec<Endpoint>) {
    let mut at = 0;
    let line = text.split_inclusive('\n').find(|l| {
        let is = l.trim_start_matches('\u{feff}').trim_start().starts_with("@page");
        at += if is { 0 } else { l.len() };
        is
    });
    let Some(line) = line else { return };
    let shown = path.with_extension("").to_string_lossy().replace('\\', "/");
    let Some((above, rel)) = shown.rsplit_once("/Pages/") else { return };
    let area = above.rsplit_once("/Areas/").map_or("", |a| a.1);
    let template = line.split('"').nth(1).unwrap_or_default();
    let own = rel.strip_suffix("Index").filter(|r| r.is_empty() || r.ends_with('/')).unwrap_or(rel);
    let url = match template.strip_prefix('/') {
        Some(rooted) => join_url("", &parameters(rooted)),
        None => join_url(&join_url(area, own), &parameters(template)),
    };
    let src = Source::new(text, Lang::CSharp);
    out.push(found(&src, path, "ASP.NET Core", "GET", url, &format!("{rel}.cshtml"), "", at));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn listed(files: &[(&str, &str)]) -> Vec<String> {
        let sources: Vec<_> =
            files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: (*t).to_owned() }).collect();
        let found = endpoints(&sources);
        found.iter().map(|e| format!("{} {} {}.{}", e.method, e.url, e.controller, e.method_name)).collect()
    }

    #[test]
    fn controllers_fill_their_tokens_and_inherit_routes() {
        let got = listed(&[
            ("/p/Base.cs", "[Route(\"api/[controller]\")]\npublic abstract class ApiBase : ControllerBase { }"),
            (
                "/p/BookingsController.cs",
                "namespace X;\n[ApiController]\npublic class BookingsController : ApiBase\n{\n  private readonly Db _db = new Db();\n  [HttpGet(\"{id:int}\")]\n  public async Task<ActionResult<Booking>> Get(int id) => await _db.Find(id);\n  [HttpPost, Authorize]\n  public IActionResult Create([FromBody] Booking b) { return Ok(); }\n  [HttpDelete(\"/all/[action]\")] public void Clear() {}\n  private int Helper(int a) { return a; }\n}",
            ),
        ]);
        assert_eq!(
            got,
            [
                "GET /api/Bookings/{id} BookingsController.Get",
                "POST /api/Bookings BookingsController.Create",
                "DELETE /all/Clear BookingsController.Clear"
            ]
        );
    }

    #[test]
    fn minimal_apis_have_their_groups_and_extension_methods() {
        let got = listed(&[
            (
                "/p/Program.cs",
                "var app = builder.Build();\napp.MapGet(\"/\", () => \"hi\");\nvar api = app.MapGroup(\"/api\").RequireAuthorization();\napi.MapPost(\"/items/{id?}\", Items.Add);\napi.MapGroup(\"/shows\").MapShows();\napp.MapControllerRoute(name: \"default\", pattern: \"{controller=Home}/{action=Index}/{id?}\");\n",
            ),
            (
                "/p/Shows.cs",
                "public static class Shows {\n  public static void MapShows(this IEndpointRouteBuilder g) {\n    g.MapGet(\"/{id}\", GetShow);\n    g.MapMethods(\"/x\", new[] { \"GET\", \"PUT\" }, Do);\n  }\n}",
            ),
            (
                "/p/HomeController.cs",
                "public class HomeController : Controller { public IActionResult Privacy() { return View(); } }",
            ),
        ]);
        assert_eq!(
            got,
            [
                "ANY /Home/Privacy HomeController.Privacy",
                "GET / Program.",
                "POST /api/items/{id} Program.Items.Add",
                "GET /api/shows/{id} Shows.GetShow",
                "GET /api/shows/x Shows.Do",
                "PUT /api/shows/x Shows.Do"
            ]
        );
    }

    #[test]
    fn razor_pages_answer_at_their_path() {
        assert_eq!(
            listed(&[
                ("/p/Pages/Orders/Index.cshtml", "@page \"{id:int?}\"\n@model M"),
                ("/p/Areas/Admin/Pages/Users.cshtml", "@page\n"),
                ("/p/Pages/_Layout.cshtml", "<html>")
            ]),
            ["GET /Orders/{id} Orders/Index.cshtml.", "GET /Admin/Users Users.cshtml."]
        );
    }
}
