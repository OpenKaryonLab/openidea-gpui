//! Laravel's `Route::…` calls with the groups around them, and Symfony's `#[Route]` attributes, `@Route`
//! annotations and `config/routes*.yaml`.

use super::source::{Lang, Source, is_word};
use super::{Endpoint, RouteSource, found, join_url};
use regex_lite::Regex;
use std::ops::Range;
use std::path::Path;

const VERBS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "any"];

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let annotation = Regex::new(r"@Route\(([^)]*)\)").expect("a pattern");
    let mut out = Vec::new();
    for source in sources {
        let path = &source.path.0;
        match path.extension().and_then(|e| e.to_str()) {
            Some("php") => {
                let src = Source::new(&source.text, Lang::Php);
                laravel(path, &src, &mut out);
                symfony(path, &src, &annotation, &mut out);
            }
            Some("yaml" | "yml") => yaml(path, &source.text, &mut out),
            _ => {}
        }
    }
    out
}

/// A literal whose value is known: one with a variable in it is not.
fn text(src: &Source, r: Range<usize>) -> Option<String> {
    let dynamic = src.text[r.clone()].starts_with('"') && src.text[r.clone()].contains('$');
    if dynamic { None } else { src.string(r, b'.', &|_| None) }
}

fn texts(src: &Source, r: Range<usize>) -> Vec<String> {
    src.items(r).into_iter().filter_map(|r| text(src, r)).collect()
}

/// `App\Http\UserController::class` as `UserController`.
fn class_name(src: &Source, r: Range<usize>) -> Option<String> {
    let name = src.code[r].strip_suffix("::class")?;
    Some(name.rsplit('\\').next().unwrap_or(name).to_owned())
}

struct Step<'s> {
    name: &'s str,
    at: usize,
    args: Vec<Range<usize>>,
}

#[derive(Default)]
struct Context {
    range: Range<usize>,
    prefix: String,
    controller: Option<String>,
}

/// `['prefix' => 'admin', …]`
fn entry(src: &Source, array: &Range<usize>, key: &str) -> Option<Range<usize>> {
    src.items(array.clone()).into_iter().find_map(|item| {
        let arrow = src.code[item.clone()].find("=>")? + item.start;
        let name = text(src, src.trim(item.start..arrow))?;
        (name == key).then(|| src.trim(arrow + 2..item.end))
    })
}

fn laravel(path: &Path, src: &Source, out: &mut Vec<Endpoint>) {
    let b = src.bytes();
    let api = path.ends_with("routes/api.php");
    let mut groups: Vec<Context> = Vec::new();
    for at in src.words("Route") {
        if b.get(at + 5..at + 7) != Some(b"::") {
            continue;
        }
        let mut steps = Vec::new();
        let mut i = at + 7;
        loop {
            let name = src.word(i, false);
            let open = i + name.len();
            let Some(close) = src.close(open).filter(|_| b.get(open) == Some(&b'(')) else { break };
            steps.push(Step { name, at, args: src.split(open + 1..close, b',') });
            let next = src.skip_space(close + 1);
            if !src.code[next..].starts_with("->") {
                break;
            }
            i = src.skip_space(next + 2);
        }
        let mut own = Context::default();
        for step in &steps {
            let first = step.args.first().cloned().unwrap_or_default();
            match step.name {
                "prefix" => own.prefix = join_url(&own.prefix, &text(src, first).unwrap_or_default()),
                "controller" => own.controller = class_name(src, first),
                "group" => {
                    if step.args.len() > 1 {
                        let prefix = entry(src, &first, "prefix").and_then(|r| text(src, r)).unwrap_or_default();
                        own.prefix = join_url(&own.prefix, &prefix);
                        own.controller = entry(src, &first, "controller").and_then(|r| class_name(src, r));
                    }
                    own.range = step.args.last().cloned().unwrap_or_default();
                }
                _ => {}
            }
        }
        if !own.range.is_empty() {
            groups.push(own);
            continue;
        }
        let mut prefix = if api { "/api".to_owned() } else { String::new() };
        for group in groups.iter().filter(|g| g.range.contains(&at)) {
            prefix = join_url(&prefix, &group.prefix);
            own.controller = own.controller.or_else(|| group.controller.clone());
        }
        // `Route::get(…)->prefix(…)` puts the prefix before the route's own path too.
        let prefix = join_url(&prefix, &own.prefix);
        for step in &steps {
            route(path, src, step, &steps, &prefix, own.controller.as_deref(), out);
        }
    }
}

fn route(
    path: &Path,
    src: &Source,
    step: &Step,
    chain: &[Step],
    prefix: &str,
    controller: Option<&str>,
    out: &mut Vec<Endpoint>,
) {
    let args = &step.args;
    let mut push = |method: &str, url: &str, class: &str, handler: &str| {
        let url = join_url(prefix, &url.replace("?}", "}"));
        out.push(found(src, path, "Laravel", method, url, class, handler, step.at));
    };
    match step.name {
        "resource" | "apiResource" => {
            let (Some(name), Some(class)) = (args.first().and_then(|r| text(src, r.clone())), args.get(1)) else {
                return;
            };
            let class = class_name(src, class.clone()).unwrap_or_default();
            let given = |name: &str| {
                chain.iter().find(|s| s.name == name).map(|s| {
                    let all = s.args.iter().flat_map(|r| texts(src, r.clone()));
                    all.collect::<Vec<_>>()
                })
            };
            let (only, except) = (given("only"), given("except").unwrap_or_default());
            let parts: Vec<&str> = name.split('.').collect();
            let mut base = String::new();
            for (i, part) in parts.iter().enumerate() {
                base = join_url(&base, part);
                if i + 1 < parts.len() {
                    base = join_url(&base, &parameter(part));
                }
            }
            let one = join_url(&base, &parameter(parts.last().unwrap_or(&"")));
            let actions = [
                ("GET", base.clone(), "index"),
                ("GET", format!("{base}/create"), "create"),
                ("POST", base.clone(), "store"),
                ("GET", one.clone(), "show"),
                ("GET", format!("{one}/edit"), "edit"),
                ("PUT", one.clone(), "update"),
                ("DELETE", one, "destroy"),
            ];
            for (method, url, action) in actions {
                let form = step.name == "apiResource" && ["create", "edit"].contains(&action);
                let listed = only.as_ref().is_none_or(|o| o.iter().any(|a| a == action));
                if !form && listed && !except.iter().any(|a| a == action) {
                    push(method, &url, &class, action);
                }
            }
        }
        "match" | "view" => {
            let at = usize::from(step.name == "match");
            let Some(url) = args.get(at).and_then(|r| text(src, r.clone())) else { return };
            let methods = if at == 1 { texts(src, args[0].clone()) } else { vec!["get".to_owned()] };
            let (class, handler) = action(src, args.get(at + 1).filter(|_| at == 1), controller);
            methods.iter().for_each(|m| push(&m.to_uppercase(), &url, &class, &handler));
        }
        verb if VERBS.contains(&verb) => {
            let Some(url) = args.first().and_then(|r| text(src, r.clone())) else { return };
            let (class, handler) = action(src, args.get(1), controller);
            push(&verb.to_uppercase(), &url, &class, &handler);
        }
        _ => {}
    }
}

/// `[C::class, 'm']`, `'C@m'`, `'m'` of the group's controller, or an invokable `C::class`.
fn action(src: &Source, r: Option<&Range<usize>>, controller: Option<&str>) -> (String, String) {
    let Some(r) = r else { return Default::default() };
    if let Some(class) = class_name(src, r.clone()) {
        return (class, "__invoke".to_owned());
    }
    if src.bytes()[r.start] == b'[' {
        let items = src.items(r.clone());
        let class = items.first().and_then(|r| class_name(src, r.clone())).unwrap_or_default();
        return (class, items.get(1).and_then(|r| text(src, r.clone())).unwrap_or_default());
    }
    let Some(name) = text(src, r.clone()) else { return Default::default() };
    match name.split_once('@') {
        Some((class, method)) => (class.rsplit('\\').next().unwrap_or(class).to_owned(), method.to_owned()),
        None => (controller.unwrap_or_default().to_owned(), name),
    }
}

/// The parameter Laravel names after a resource: `{photo}` for `photos`.
fn parameter(resource: &str) -> String {
    let name = resource.rsplit('/').next().unwrap_or(resource).replace('-', "_");
    let singular = match &name {
        n if n.ends_with("ies") => format!("{}y", &n[..n.len() - 3]),
        n if ["sses", "xes", "ches", "shes"].iter().any(|e| n.ends_with(e)) => n[..n.len() - 2].to_owned(),
        n if n.ends_with('s') && !n.ends_with("ss") => n[..n.len() - 1].to_owned(),
        n => n.clone(),
    };
    format!("{{{singular}}}")
}

struct Declared {
    at: usize,
    paths: Vec<String>,
    methods: Vec<String>,
}

fn symfony(path: &Path, src: &Source, annotation: &Regex, out: &mut Vec<Endpoint>) {
    let mut routes: Vec<(usize, Declared)> = Vec::new();
    for (at, _) in src.code.match_indices("#[") {
        let Some(close) = src.close(at + 1) else { continue };
        for item in src.split(at + 2..close, b',') {
            let head = &src.code[item.clone()];
            let name = head.split('(').next().unwrap_or_default().trim();
            if name.rsplit('\\').next() != Some("Route") {
                continue;
            }
            let args = src.arguments(item.start + head.find('(').unwrap_or(head.len()));
            let of = |key: &str| args.iter().find(|(n, _)| *n == Some(key)).map(|(_, r)| r.clone());
            let path = of("path").or_else(|| args.first().filter(|a| a.0.is_none()).map(|a| a.1.clone()));
            let declared = Declared {
                at: item.start,
                paths: path.map(|r| paths(src, r)).unwrap_or_default(),
                methods: of("methods").map(|r| texts(src, r)).unwrap_or_default(),
            };
            routes.push((close + 1, declared));
        }
    }
    let quoted = |s: &str| -> Vec<String> { s.split('"').skip(1).step_by(2).map(str::to_owned).collect() };
    for c in annotation.captures_iter(src.text) {
        let whole = c.get(0).expect("a match");
        // Only in a comment: the code there is blank.
        if src.code.get(whole.range()).is_some_and(|s| !s.trim().is_empty()) {
            continue;
        }
        let args = &c[1];
        let methods = args.find("methods").map(|at| {
            let list = &args[at..];
            quoted(list.split('}').next().unwrap_or(list))
        });
        let first = quoted(args.split("name=").next().unwrap_or(args)).into_iter().next();
        routes.push((
            whole.end(),
            Declared {
                at: whole.start(),
                paths: first.filter(|p| p.starts_with('/')).into_iter().collect(),
                methods: methods.unwrap_or_default(),
            },
        ));
    }
    let mut classes: Vec<(Range<usize>, String, Option<Declared>)> = src
        .words("class")
        .filter(|&at| at == 0 || src.bytes()[at - 1] != b':')
        .filter_map(|at| {
            let name = src.word(src.skip_space(at + 5), false).to_owned();
            let open = at + src.code[at..].find('{')?;
            Some((src.inside(open)?, name, None))
        })
        .collect();
    let mut methods = Vec::new();
    for (after, declared) in routes {
        match next_declaration(src, after) {
            Some(("class", at)) => {
                if let Some(class) = classes.iter_mut().find(|c| c.0.start > at) {
                    class.2 = Some(declared);
                }
            }
            Some((_, at)) => methods.push((src.word(src.skip_space(at + 8), false), at, declared)),
            None => {}
        }
    }
    for (_, name, class) in &classes {
        // An invokable controller answers at its class's own route.
        let Some(class) = class else { continue };
        let invoked = !methods.iter().any(|(_, at, _)| classes.iter().any(|c| c.1 == *name && c.0.contains(at)));
        if invoked && src.code.contains("function __invoke") {
            push(path, src, class, None, name, "__invoke", out);
        }
    }
    for (handler, at, declared) in &methods {
        let class = classes.iter().find(|c| c.0.contains(at));
        let name = class.map_or("", |c| c.1.as_str());
        push(path, src, declared, class.and_then(|c| c.2.as_ref()), name, handler, out);
    }
}

/// A path, or the localized paths `['en' => '/a', 'nl' => '/b']`.
fn paths(src: &Source, r: Range<usize>) -> Vec<String> {
    let value = |r: Range<usize>| match src.code[r.clone()].find("=>") {
        Some(arrow) => src.trim(r.start + arrow + 2..r.end),
        None => r,
    };
    src.items(r).into_iter().filter_map(|r| text(src, value(r))).collect()
}

fn push(
    path: &Path,
    src: &Source,
    route: &Declared,
    class: Option<&Declared>,
    name: &str,
    handler: &str,
    out: &mut Vec<Endpoint>,
) {
    let none = [String::new()];
    let list = |d: Option<&Declared>| -> Vec<String> {
        d.map(|d| d.paths.clone()).filter(|p| !p.is_empty()).unwrap_or_else(|| none.to_vec())
    };
    let methods = [Some(route), class].into_iter().flatten().map(|d| &d.methods).find(|m| !m.is_empty());
    let methods = methods.cloned().unwrap_or_else(|| vec!["ANY".to_owned()]);
    for prefix in list(class) {
        for own in list(Some(route)) {
            for method in &methods {
                let url = join_url(&parameters(&prefix), &parameters(&own));
                out.push(found(src, path, "Symfony", &method.to_uppercase(), url, name, handler, route.at));
            }
        }
    }
}

/// The class or function an attribute belongs to: other attributes and modifiers may come between.
fn next_declaration<'s>(src: &'s Source, mut i: usize) -> Option<(&'s str, usize)> {
    let b = src.bytes();
    while i < b.len() {
        match b[i] {
            b'#' if b.get(i + 1) == Some(&b'[') => i = src.close(i + 1)? + 1,
            b'{' | b';' => return None,
            c if is_word(c) => {
                let word = src.word(i, false);
                if word == "class" || word == "function" {
                    return Some((word, i));
                }
                i += word.len();
            }
            _ => i += 1,
        }
    }
    None
}

/// `{id<\d+>?1}`, `{id?}`, `{!id}` as `{id}`.
fn parameters(path: &str) -> String {
    let (mut out, mut depth, mut name) = (String::new(), 0, true);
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
            c if name && (c.is_alphanumeric() || c == '_') => out.push(c),
            '!' => {}
            _ => name = false,
        }
    }
    out
}

/// `config/routes.yaml` and `config/routes/*.yaml`: top-level names with a `path` and a `controller`.
fn yaml(path: &Path, text: &str, out: &mut Vec<Endpoint>) {
    let shown = path.to_string_lossy().replace('\\', "/");
    if !shown.contains("config/routes") {
        return;
    }
    let src = Source::new(text, Lang::Python);
    let mut start = 0;
    let mut route: Option<(usize, String, String, Vec<String>)> = None;
    let mut list = false;
    let mut flush = |route: &mut Option<(usize, String, String, Vec<String>)>| {
        let Some((at, url, controller, methods)) = route.take() else { return };
        if url.is_empty() || controller.is_empty() {
            return;
        }
        let (class, handler) = controller.split_once("::").unwrap_or((&controller, "__invoke"));
        let class = class.rsplit('\\').next().unwrap_or(class);
        for method in if methods.is_empty() { vec!["ANY".to_owned()] } else { methods } {
            let url = join_url("", &parameters(&url));
            out.push(found(&src, path, "Symfony", &method.to_uppercase(), url, class, handler, at));
        }
    };
    for line in text.split_inclusive('\n') {
        let at = start;
        start += line.len();
        let bare = line.trim();
        if bare.is_empty() || bare.starts_with('#') {
            continue;
        }
        if !line.starts_with([' ', '\t']) {
            flush(&mut route);
            route = Some((at, String::new(), String::new(), Vec::new()));
            continue;
        }
        let Some((_, url, controller, methods)) = &mut route else { continue };
        let clean = |s: &str| s.trim().trim_matches(['\'', '"']).to_owned();
        if let Some(item) = bare.strip_prefix("- ").filter(|_| list) {
            methods.push(clean(item));
            continue;
        }
        let (key, value) = bare.split_once(':').unwrap_or((bare, ""));
        list = key == "methods" && value.trim().is_empty();
        match key {
            "path" => *url = clean(value),
            "controller" => *controller = clean(value),
            "methods" => {
                let items = value.trim().trim_matches(['[', ']']).split([',', '|']);
                methods.extend(items.map(clean).filter(|m| !m.is_empty()));
            }
            _ => {}
        }
    }
    flush(&mut route);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn listed(path: &str, text: &str) -> Vec<String> {
        let found = endpoints(&[RouteSource { path: PathBuf::from(path).into(), text: text.to_owned() }]);
        found.iter().map(|e| format!("{} {} {}.{}", e.method, e.url, e.controller, e.method_name)).collect()
    }

    #[test]
    fn laravel_groups_resources_and_actions() {
        let php = r#"<?php
Route::get('/health', fn () => 'ok');
Route::prefix('admin')->middleware(['auth'])->group(function () {
    Route::get('/users/{user?}', [UserController::class, 'show'])->name('x');
    Route::controller(OrderController::class)->group(function () {
        Route::post('/orders', 'store');
    });
});
Route::group(['prefix' => 'v1'], function () {
    Route::match(['get', 'post'], 'search', 'SearchController@run');
});
// Route::get('/no', X::class);
Route::apiResource('photos.comments', CommentController::class)->only(['index', 'destroy']);
Route::get("/$dynamic", X::class);
"#;
        assert_eq!(
            listed("/p/routes/api.php", php),
            [
                "GET /api/health .",
                "GET /api/admin/users/{user} UserController.show",
                "POST /api/admin/orders OrderController.store",
                "GET /api/v1/search SearchController.run",
                "POST /api/v1/search SearchController.run",
                "GET /api/photos/{photo}/comments CommentController.index",
                "DELETE /api/photos/{photo}/comments/{comment} CommentController.destroy"
            ]
        );
    }

    #[test]
    fn symfony_attributes_annotations_and_yaml() {
        let php = r#"<?php
#[Route('/blog', name: 'blog_')]
final class BlogController extends AbstractController {
    #[Route('/{page<\d+>?1}', methods: ['GET', 'HEAD'])]
    #[IsGranted('X')]
    public function list(int $page): Response {}
    /**
     * @Route("/old/{id}", name="old", methods={"POST"})
     */
    public function old() {}
}
"#;
        assert_eq!(
            listed("/p/src/BlogController.php", php),
            [
                "GET /blog/{page} BlogController.list",
                "HEAD /blog/{page} BlogController.list",
                "POST /blog/old/{id} BlogController.old"
            ]
        );
        let yaml = "home:\n    path: /\n    controller: App\\Controller\\HomeController::index\n    methods: [GET]\nother:\n    resource: x\n";
        assert_eq!(listed("/p/config/routes.yaml", yaml), ["GET / HomeController.index"]);
    }
}
