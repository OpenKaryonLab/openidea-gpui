//! Laravel's `Route::…` calls with the groups around them, and Symfony's `#[Route]` attributes, `@Route`
//! annotations and `config/routes*.yaml`.

use super::source::{Lang, Source, is_word};
use super::{Endpoint, RouteSource, found, join_url};
use regex_lite::Regex;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

const VERBS: &[&str] = &["get", "post", "put", "patch", "delete", "options", "any"];

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let mut out = Vec::new();
    for source in sources {
        let path = &source.path.0;
        match path.extension().and_then(|e| e.to_str()) {
            Some("php") => {
                let src = Source::new(&source.text, Lang::Php);
                laravel(path, &src, &mut out);
                symfony(path, &src, &mut out);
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

/// Without the `*` that starts the lines of a doc comment.
fn unstarred(src: &Source, mut r: Range<usize>) -> Range<usize> {
    let edge = |c: u8| c.is_ascii_whitespace() || c == b'*';
    let b = src.bytes();
    while r.start < r.end && edge(b[r.start]) {
        r.start += 1;
    }
    while r.start < r.end && edge(b[r.end - 1]) {
        r.end -= 1;
    }
    r
}

/// The HTTP methods of `'GET'`, `Request::METHOD_GET` or a list of them.
fn http_methods(src: &Source, r: Range<usize>) -> Vec<String> {
    const KNOWN: &[&str] =
        &["HEAD", "GET", "POST", "PUT", "PATCH", "DELETE", "PURGE", "OPTIONS", "TRACE", "CONNECT", "QUERY"];
    let one = |r: Range<usize>| {
        let r = unstarred(src, r);
        if let Some(name) = text(src, r.clone()) {
            return Some(name.to_uppercase());
        }
        let constant = src.code[r].rsplit_once("::")?.1.trim().strip_prefix("METHOD_")?;
        KNOWN.contains(&constant).then(|| constant.to_owned())
    };
    src.items(r).into_iter().filter_map(one).collect()
}

/// An entry of an array: its key when that is a plain string, and its value.
struct Entry {
    key: Option<String>,
    value: Range<usize>,
    at: usize,
}

struct Array {
    entries: Vec<Entry>,
    /// Where the code goes on after its closing bracket.
    end: usize,
}

/// `['a' => 1]` or `array('a' => 1)` at the start of `r`.
fn array(src: &Source, r: &Range<usize>) -> Option<Array> {
    let word = src.word(r.start, false);
    let open = src.skip_space(r.start + word.len());
    let bracket = *src.bytes().get(open).filter(|_| open < r.end)?;
    if !(word.is_empty() && bracket == b'[' || word.eq_ignore_ascii_case("array") && bracket == b'(') {
        return None;
    }
    let close = src.close(open)?;
    let entry = |item: Range<usize>| {
        let arrow = src.code[item.clone()].find("=>").map(|n| item.start + n);
        let key = arrow.and_then(|n| text(src, src.trim(item.start..n)));
        let value = match (&key, arrow) {
            (Some(_), Some(n)) => src.trim(n + 2..item.end),
            _ => item.clone(),
        };
        Entry { key, value, at: item.start }
    };
    Some(Array { entries: src.split(open + 1..close, b',').into_iter().map(entry).collect(), end: close + 1 })
}

fn entries(src: &Source, r: Option<&Range<usize>>) -> Vec<Entry> {
    r.and_then(|r| array(src, r)).map(|a| a.entries).unwrap_or_default()
}

fn value(entries: &[Entry], key: &str) -> Option<Range<usize>> {
    entries.iter().find(|e| e.key.as_deref() == Some(key)).map(|e| e.value.clone())
}

fn is_null(src: &Source, r: Range<usize>) -> bool {
    src.code[r].eq_ignore_ascii_case("null")
}

struct Step<'s> {
    name: &'s str,
    args: Vec<Range<usize>>,
}

struct Context {
    range: Range<usize>,
    /// `None` when it is known only at run time.
    prefix: Option<String>,
    controller: Option<String>,
}

/// The paths of the `prefix` calls of a chain, one after the other.
fn own_prefix(src: &Source, chain: &[Step]) -> Option<String> {
    chain
        .iter()
        .filter(|s| s.name == "prefix")
        .try_fold(String::new(), |before, s| Some(join_url(&before, &text(src, s.args.first()?.clone())?)))
}

/// The `prefix` in the options of a group, empty when they have none. `None` when something else than a plain array
/// may add one; of merged arrays the last plain one counts.
fn option_prefix(src: &Source, options: Range<usize>) -> Option<String> {
    let named = src.word(options.start, false).len();
    let colon = src.skip_space(options.start + named);
    let b = src.bytes();
    let options = if named > 0 && b.get(colon) == Some(&b':') && b.get(colon + 1) != Some(&b':') {
        src.trim(colon + 1..options.end)
    } else {
        options
    };
    if let Some(array) = array(src, &options) {
        if let Some(found) = value(&array.entries, "prefix") {
            return if is_null(src, found.clone()) { Some(String::new()) } else { text(src, found) };
        }
        let open = |e: &Entry| {
            let code = &src.code[e.value.clone()];
            let key = code.split_once("=>").map(|(key, _)| key.trim_end());
            let name = |c: char| c.is_alphanumeric() || "_$\\:".contains(c);
            e.key.is_none() && (code.starts_with("...") || key.is_some_and(|k| !k.is_empty() && k.chars().all(name)))
        };
        let known = src.trim(array.end..options.end).is_empty() && !array.entries.iter().any(open);
        return known.then(String::new);
    }
    let merged = Regex::new(r#"['"]prefix['"]\s*=>\s*(?:'([^']*)'|"([^"$]*)")\s*[,\])]"#).expect("a pattern");
    let last = merged.captures_iter(&src.text[options]).last()?;
    last.get(1).or(last.get(2)).map(|m| m.as_str().to_owned())
}

fn laravel(path: &Path, src: &Source, out: &mut Vec<Endpoint>) {
    let b = src.bytes();
    let base = if path.ends_with("routes/api.php") { "/api" } else { "" };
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
            steps.push(Step { name, args: src.split(open + 1..close, b',') });
            let next = src.skip_space(close + 1);
            if !src.code[next..].starts_with("->") {
                break;
            }
            i = src.skip_space(next + 2);
        }
        let first = |name: &str| steps.iter().find(|s| s.name == name).and_then(|s| s.args.first().cloned());
        let mut controller = first("controller").and_then(|r| class_name(src, r));
        if let Some(group) = steps.iter().find(|s| s.name == "group") {
            let own = own_prefix(src, &steps);
            let (options, range) = match group.args.as_slice() {
                [] => continue,
                [body] => (Some(String::new()), body.clone()),
                [options, .., body] => {
                    let named = value(&entries(src, Some(options)), "controller");
                    controller = controller.or_else(|| class_name(src, named?));
                    (option_prefix(src, options.clone()), body.clone())
                }
            };
            let prefix = own.zip(options).map(|(own, options)| join_url(&own, &options));
            groups.push(Context { range, prefix, controller });
            continue;
        }
        let mut prefix = Some(base.to_owned());
        for group in groups.iter().filter(|g| g.range.contains(&at)) {
            prefix = prefix.zip(group.prefix.as_ref()).map(|(before, own)| join_url(&before, own));
            // The innermost group's.
            if !steps.iter().any(|s| s.name == "controller") {
                controller = group.controller.clone().or(controller);
            }
        }
        let Some(prefix) = prefix else { continue };
        for step in &steps {
            if route(path, src, step, &steps, &prefix, controller.as_deref(), at, out) {
                break;
            }
        }
    }
}

/// An action of a resource controller: the method, the path after the resource's, whether it has an id, and whether
/// `shallow` drops the resource's parents.
struct Action {
    name: &'static str,
    method: &'static str,
    tail: &'static str,
    member: bool,
    shallow: bool,
}

const fn on(name: &'static str, method: &'static str, tail: &'static str, member: bool, shallow: bool) -> Action {
    Action { name, method, tail, member, shallow }
}

const RESOURCE: &[Action] = &[
    on("index", "GET", "", false, false),
    on("create", "GET", "create", false, false),
    on("store", "POST", "", false, false),
    on("show", "GET", "", true, true),
    on("edit", "GET", "edit", true, true),
    on("update", "PUT", "", true, true),
    on("destroy", "DELETE", "", true, true),
];
/// The last three only of a `creatable()` one, or the last alone of a `destroyable()` one.
const SINGLETON: &[Action] = &[
    on("show", "GET", "", false, false),
    on("edit", "GET", "edit", false, true),
    on("update", "PUT", "", false, true),
    on("create", "GET", "create", false, false),
    on("store", "POST", "", false, false),
    on("destroy", "DELETE", "", false, true),
];

/// The options of a resource: the array given with it, and the calls chained after it, which come first.
struct Options<'a> {
    src: &'a Source<'a>,
    chain: &'a [Step<'a>],
    given: Vec<Entry>,
}

impl Options<'_> {
    fn value(&self, name: &str) -> Option<Vec<Range<usize>>> {
        let called = self.chain.iter().find(|s| s.name == name).map(|s| s.args.clone());
        called.or_else(|| Some(vec![value(&self.given, name)?]))
    }

    /// Actions given by a variable or a constant are not known: as if there were none given.
    fn actions(&self, name: &str) -> Option<Vec<String>> {
        let found = self.value(name)?;
        let listed: Vec<String> = found.iter().flat_map(|r| texts(self.src, r.clone())).collect();
        let empty = matches!(found.as_slice(), [one] if array(self.src, one).is_some_and(|a| a.entries.is_empty()));
        (empty || !listed.is_empty()).then_some(listed)
    }

    fn flag(&self, name: &str) -> bool {
        let off = |r: &Range<usize>| ["false", "null"].iter().any(|w| self.src.code[r.clone()].eq_ignore_ascii_case(w));
        self.value(name).is_some_and(|args| !args.first().is_some_and(off))
    }

    /// The parameter after `segment`, renamed or named as `Str::singular` does.
    fn parameter(&self, segment: &str) -> String {
        let listed = self.value("parameters").and_then(|args| args.into_iter().next());
        let mut renamed = value(&entries(self.src, listed.as_ref()), segment).and_then(|r| text(self.src, r));
        for step in self.chain.iter().filter(|s| s.name == "parameter") {
            if let [from, to] = step.args.as_slice()
                && text(self.src, from.clone()).as_deref() == Some(segment)
            {
                renamed = text(self.src, to.clone());
            }
        }
        format!("{{{}}}", renamed.unwrap_or_else(|| singular(segment)).replace('-', "_"))
    }

    /// `photos.comments` as `photos/{photo}/comments`, then `/{comment}` and the action's tail. What is before the
    /// last `/` of the name is a prefix.
    fn path(&self, name: &str, action: &Action, shallow: bool) -> String {
        let (prefix, own) = name.rsplit_once('/').unwrap_or(("", name));
        let mut names: Vec<&str> = own.split('.').collect();
        if shallow && action.shallow {
            names.drain(..names.len() - 1);
        }
        let mut out = prefix.to_owned();
        for (i, segment) in names.iter().enumerate() {
            out = join_url(&out, segment);
            if i + 1 < names.len() || action.member {
                out = join_url(&out, &self.parameter(segment));
            }
        }
        join_url(&out, action.tail)
    }
}

/// Lists the route `step` declares; `false` when it declares none.
#[allow(clippy::too_many_arguments)]
fn route(
    path: &Path,
    src: &Source,
    step: &Step,
    chain: &[Step],
    prefix: &str,
    controller: Option<&str>,
    at: usize,
    out: &mut Vec<Endpoint>,
) -> bool {
    let args = &step.args;
    let mut push = |method: &str, url: &str, class: &str, handler: &str, at: usize| {
        let url = join_url(prefix, &url.replace("?}", "}"));
        out.push(found(src, path, "Laravel", method, url, class, handler, at));
    };
    if let Some(kind) = resource_kind(step.name) {
        // Laravel ignores a `Route::prefix(…)` chained right before these: only a group's counts.
        let given = entries(src, args.get(if kind.plural { 1 } else { 2 }));
        let options = Options { src, chain, given };
        let (only, except) = (options.actions("only"), options.actions("except").unwrap_or_default());
        let (creatable, destroyable) = (options.flag("creatable"), options.flag("destroyable"));
        let shallow = options.flag("shallow");
        let declared: Vec<Entry> = if kind.plural {
            entries(src, args.first())
        } else {
            let key = args.first().and_then(|r| text(src, r.clone()));
            args.get(1).map(|r| Entry { key, value: r.clone(), at }).into_iter().collect()
        };
        for Entry { key, value, at } in declared {
            let Some(name) = key else { continue };
            let class = class_name(src, value).unwrap_or_default();
            for action in if kind.singleton { SINGLETON } else { RESOURCE } {
                let hidden = match action.name {
                    "create" | "edit" if kind.api && only.is_none() => true,
                    "create" | "store" => kind.singleton && !creatable,
                    "destroy" => kind.singleton && !creatable && !destroyable,
                    _ => false,
                };
                let listed = only.as_ref().is_none_or(|o| o.iter().any(|a| a == action.name));
                if !hidden && listed && !except.iter().any(|a| a == action.name) {
                    push(action.method, &options.path(&name, action, shallow), &class, action.name, at);
                }
            }
        }
        return true;
    }
    let matching = step.name == "match";
    let without_action = ["view", "redirect", "permanentRedirect"].contains(&step.name);
    if !matching && !without_action && !VERBS.contains(&step.name) {
        return false;
    }
    let first = usize::from(matching);
    let url = args.get(first).and_then(|r| text(src, r.clone()));
    // `Route::get(…)->prefix(…)` puts the prefix before the route's own path too.
    let Some((own, url)) = own_prefix(src, chain).zip(url) else { return true };
    let methods = match step.name {
        "match" => http_methods(src, args[0].clone()),
        "view" => vec!["GET".to_owned()],
        "redirect" | "permanentRedirect" => vec!["ANY".to_owned()],
        verb => vec![verb.to_uppercase()],
    };
    let (class, handler) = action(src, args.get(first + 1).filter(|_| !without_action), controller);
    methods.iter().for_each(|m| push(m, &join_url(&own, &url), &class, &handler, at));
    true
}

struct ResourceKind {
    api: bool,
    singleton: bool,
    /// Takes `[name => controller]`.
    plural: bool,
}

/// `resource`, `apiResource`, `singleton`, `apiSingleton` and their plurals.
fn resource_kind(call: &str) -> Option<ResourceKind> {
    let name = call.to_ascii_lowercase();
    if name == "softdeletableresources" {
        return Some(ResourceKind { api: false, singleton: false, plural: true });
    }
    let (api, name) = name.strip_prefix("api").map_or((false, name.as_str()), |n| (true, n));
    let (plural, name) = name.strip_suffix('s').map_or((false, name), |n| (true, n));
    ["resource", "singleton"].contains(&name).then(|| ResourceKind { api, singleton: name == "singleton", plural })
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

/// The common plurals as Laravel's `Str::singular` reads them (`bases` is `basis`); the first match wins.
const SINGULARS: &[(&str, &str)] = &[
    ("^nurseries$", "nursery"),
    (
        "(ss|status|campus|news|radius|series|species|^alias|^clothes|^data|^headquarters|^metadata|^sms|^trivia)$",
        "${1}",
    ),
    ("people$", "person"),
    ("men$", "man"),
    ("children$", "child"),
    ("criteria$", "criterion"),
    ("([ti])a$", "${1}um"),
    ("(alumn|cact|foc|fung|nucle|radi|stimul|syllab)i$", "${1}us"),
    ("matrices$", "matrix"),
    ("(vert|ind)ices$", "${1}ex"),
    ("quizzes$", "quiz"),
    (
        "^(abuse|avalanche|axe|brownie|cache|cafe|cave|cookie|curve|foe|genie|grave|move|niche|save|sieve|valve|wave|zombie)s$",
        "${1}",
    ),
    ("movies$", "movie"),
    ("([^aeiouy]|qu)ies$", "${1}y"),
    ("(alias|^atlas|^canvas|^gas|^iris|^lens)es$", "${1}"),
    ("(analy|^ba|cri|diagno|the)ses$", "${1}sis"),
    ("ouses$", "ouse"),
    ("([^a])uses$", "${1}us"),
    ("shoes$", "shoe"),
    ("(ch|o|sh|ss|x)es$", "${1}"),
    ("^(lea|loa|thie)ves$", "${1}f"),
    ("(dive|drive|hive|olive|slave|tive)s$", "${1}"),
    ("([lr])ves$", "${1}f"),
    ("([^fo])ves$", "${1}fe"),
    ("s$", ""),
];

fn singular(word: &str) -> String {
    static RULES: OnceLock<Vec<(Regex, &str)>> = OnceLock::new();
    let rules =
        RULES.get_or_init(|| SINGULARS.iter().map(|(p, to)| (Regex::new(p).expect("a pattern"), *to)).collect());
    let rule = rules.iter().find(|(plural, _)| plural.is_match(word));
    rule.map_or_else(|| word.to_owned(), |(plural, to)| plural.replace(word, *to).into_owned())
}

/// A route's path under an empty locale, or its localized paths by locale.
type Paths = Vec<(String, String)>;

struct Declared {
    at: usize,
    /// `None` when they are known only at run time.
    paths: Option<Paths>,
    methods: Vec<String>,
}

fn plain(path: String) -> Paths {
    vec![(String::new(), path)]
}

/// `'/about'`, or the localized `['en' => '/about', 'nl' => '/over-ons']`.
fn attribute_paths(src: &Source, r: Range<usize>) -> Option<Paths> {
    if let Some(path) = text(src, r.clone()) {
        return Some(plain(path));
    }
    let mut out = Paths::new();
    for entry in entries(src, Some(&r)) {
        let Some(locale) = entry.key else { continue };
        // The options array of Symfony 5, `['path' => '/about', 'name' => 'about']`, not a path per locale.
        if ["path", "value", "name"].contains(&locale.as_str()) {
            return None;
        }
        out.extend(text(src, entry.value).map(|path| (locale, path)));
    }
    (!out.is_empty()).then_some(out)
}

/// The arguments of the `@Route` annotation whose `(` is at `open` of the source.
fn annotation(source: &Source, open: usize, end: usize) -> Option<(Option<Paths>, Vec<String>)> {
    // Read on its own: in the source the comment is blank.
    let doc = Source::new(&source.text[open..end], Lang::Php);
    let close = doc.close(0)?;
    let args: Vec<_> = doc.split(1..close, b',').into_iter().map(|r| unstarred(&doc, r)).collect();
    let name = |r: &Range<usize>| {
        let word = doc.word(r.start, false);
        let sign = doc.skip_space(r.start + word.len());
        (!word.is_empty() && sign < r.end && doc.bytes()[sign] == b'=').then_some((word, sign + 1))
    };
    let args: Vec<_> = args.into_iter().filter(|r| !r.is_empty()).map(|r| (name(&r), r)).collect();
    let named = |key: &str| {
        let found = args.iter().find(|(n, _)| n.is_some_and(|(n, _)| n == key))?;
        Some(unstarred(&doc, found.0?.1..found.1.end))
    };
    // Symfony 4 reads the unnamed argument as `value`, which wins over `path`.
    let unnamed = args.iter().find(|a| a.0.is_none()).map(|a| a.1.clone());
    let path = match unnamed.or_else(|| named("value")).or_else(|| named("path")) {
        Some(given) => text(&doc, given),
        None => (!args.is_empty()).then(String::new),
    };
    Some((path.map(plain), named("methods").map(|r| http_methods(&doc, r)).unwrap_or_default()))
}

fn symfony(path: &Path, src: &Source, out: &mut Vec<Endpoint>) {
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
                paths: path.map_or_else(|| Some(plain(String::new())), |r| attribute_paths(src, r)),
                methods: of("methods").map(|r| http_methods(src, r)).unwrap_or_default(),
            };
            routes.push((close + 1, declared));
        }
    }
    const MARK: &str = "@Route(";
    for (at, _) in src.text.match_indices(MARK) {
        // Only in a comment: the code there is blank.
        if src.code.get(at..at + MARK.len()).is_some_and(|s| !s.trim().is_empty()) {
            continue;
        }
        let Some(end) = src.text[at..].find("*/").map(|n| at + n) else { continue };
        if let Some((paths, methods)) = annotation(src, at + MARK.len() - 1, end) {
            routes.push((end + 2, Declared { at, paths, methods }));
        }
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

fn push(
    path: &Path,
    src: &Source,
    route: &Declared,
    class: Option<&Declared>,
    name: &str,
    handler: &str,
    out: &mut Vec<Endpoint>,
) {
    let top = plain(String::new());
    let Some(prefixes) = class.map_or(Some(&top), |c| c.paths.as_ref()) else { return };
    let Some(paths) = &route.paths else { return };
    let mut methods: Vec<&str> = Vec::new();
    for method in class.iter().flat_map(|c| &c.methods).chain(&route.methods) {
        if !methods.contains(&method.as_str()) {
            methods.push(method);
        }
    }
    if methods.is_empty() {
        methods.push("ANY");
    }
    for url in symfony_urls(prefixes, paths) {
        for method in &methods {
            out.push(found(src, path, "Symfony", method, url.clone(), name, handler, route.at));
        }
    }
}

/// The URLs of a route in a class with `prefixes`: a localized one goes with the same locale's.
fn symfony_urls(prefixes: &Paths, paths: &Paths) -> Vec<String> {
    let mut out = Vec::new();
    for (locale, path) in paths {
        for (own, prefix) in prefixes {
            let url = join_url(&parameters(prefix), &parameters(path));
            if (locale.is_empty() || own.is_empty() || locale == own) && !out.contains(&url) {
                out.push(url);
            }
        }
    }
    out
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

/// `{id<\d+>?1}`, `{!id}` and `{slug:post.slug}` as `{id}` and `{slug}`, by the pattern of Symfony's `Route` class.
fn parameters(path: &str) -> String {
    static PLACEHOLDER: OnceLock<Regex> = OnceLock::new();
    let placeholder = PLACEHOLDER.get_or_init(|| {
        let name = r"[\w\x80-\x{10ffff}]+";
        let pattern = format!(r"\{{!?({name})(?::{name}(?:\.{name})?)?(?:<.*?>)?(?:\?[^}}]*)?\}}");
        Regex::new(&pattern).expect("a pattern")
    });
    placeholder.replace_all(path, "{${1}}").into_owned()
}

/// A route of a YAML file while its lines are read.
#[derive(Default)]
struct YamlRoute {
    at: usize,
    paths: Paths,
    controller: String,
    methods: Vec<String>,
    /// Loads other routes: it is none itself.
    resource: bool,
    /// The key the line is under, whether that had a value on its line, and the indentation of those keys.
    under: String,
    valued: bool,
    indent: usize,
}

/// `config/routes.yaml` and `config/routes/*.yaml`: top-level names with a `path`, or one for each locale on lines of
/// their own, and a `controller`.
fn yaml(path: &Path, text: &str, out: &mut Vec<Endpoint>) {
    let shown = path.to_string_lossy().replace('\\', "/");
    if !shown.contains("config/routes") {
        return;
    }
    let src = Source::new(text, Lang::Python);
    let mut flush = |route: Option<YamlRoute>| {
        let Some(route) = route.filter(|r| !r.paths.is_empty() && !r.controller.is_empty() && !r.resource) else {
            return;
        };
        let (class, handler) = route.controller.split_once("::").unwrap_or((&route.controller, "__invoke"));
        let class = class.rsplit('\\').next().unwrap_or(class);
        let methods = if route.methods.is_empty() { vec!["ANY".to_owned()] } else { route.methods };
        for url in symfony_urls(&plain(String::new()), &route.paths) {
            for method in &methods {
                out.push(found(&src, path, "Symfony", &method.to_uppercase(), url.clone(), class, handler, route.at));
            }
        }
    };
    let clean = |s: &str| {
        let s = s.trim();
        let end = s.find(" #").filter(|_| !s.starts_with(['\'', '"'])).unwrap_or(s.len());
        s[..end].trim().trim_matches(['\'', '"']).to_owned()
    };
    let mut start = 0;
    let mut route: Option<YamlRoute> = None;
    for line in text.split_inclusive('\n') {
        let at = start;
        start += line.len();
        let bare = line.trim();
        if bare.is_empty() || bare.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            flush(route.replace(YamlRoute { at, ..Default::default() }));
            continue;
        }
        let Some(route) = &mut route else { continue };
        if let Some(item) = bare.strip_prefix("- ") {
            if route.under == "methods" && !route.valued {
                route.methods.push(clean(item));
            }
            continue;
        }
        let (key, value) = bare.split_once(':').unwrap_or((bare, ""));
        let (key, value) = (clean(key), value.trim());
        if route.indent == 0 {
            route.indent = indent;
        }
        if indent > route.indent {
            if route.under == "path" && !route.valued {
                route.paths.push((key, clean(value)));
            }
            continue;
        }
        (route.under, route.valued) = (key, !value.is_empty() && !value.starts_with('#'));
        match route.under.as_str() {
            // Braces are a YAML map: localized paths in one, `{ en: /about }`, are not read.
            "path" if route.valued && !value.starts_with('{') => route.paths = plain(clean(value)),
            "controller" => route.controller = clean(value),
            "resource" => route.resource = true,
            "methods" if route.valued => {
                let items = value.trim_matches(['[', ']']).split([',', '|']);
                route.methods.extend(items.map(clean).filter(|m| !m.is_empty()));
            }
            _ => {}
        }
    }
    flush(route);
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

    #[test]
    fn symfony_placeholders_are_shown_by_name() {
        let php = r#"<?php
#[Route('/{_locale<en|nl>}/blog')]
class BlogController {
    #[Route('/{page<\d+>?1}', methods: ['GET'])]
    public function index() {}
    #[Route('/{year<\d{4}>}/{slug:post.slug}.{_format<html|rss>?html}')]
    public function show() {}
    #[Route('/files/{path<.+/[^/]+>}/raw')]
    public function raw() {}
    #[Route('/{!sort?}/{größe}')]
    public function sorted() {}
}
"#;
        assert_eq!(
            listed("/p/src/Blog.php", php),
            [
                "GET /{_locale}/blog/{page} BlogController.index",
                "ANY /{_locale}/blog/{year}/{slug}.{_format} BlogController.show",
                "ANY /{_locale}/blog/files/{path}/raw BlogController.raw",
                "ANY /{_locale}/blog/{sort}/{größe} BlogController.sorted",
            ]
        );
    }

    #[test]
    fn symfony_methods_are_constants_too_and_add_to_the_classs() {
        let php = r#"<?php
#[Route('/api', methods: ['GET', 'HEAD'])]
class Api {
    #[Route('/a', methods: ['HEAD', \Symfony\Component\HttpFoundation\Request::METHOD_POST])]
    public function a() {}
}
class Other {
    #[Route('/c', methods: Request::METHOD_DELETE)]
    public function c() {}
    #[Route('/d', methods: self::METHOD_LIST)]
    public function d() {}
}
"#;
        assert_eq!(
            listed("/p/src/Api.php", php),
            ["GET /api/a Api.a", "HEAD /api/a Api.a", "POST /api/a Api.a", "DELETE /c Other.c", "ANY /d Other.d"]
        );
        let laravel = "<?php\nRoute::match([Request::METHOD_GET, 'post'], '/x', [X::class, 'run']);\n";
        assert_eq!(listed("/p/routes/web.php", laravel), ["GET /x X.run", "POST /x X.run"]);
    }

    #[test]
    fn symfony_paths_may_differ_by_locale() {
        let urls = |class: &str, route: &str| {
            let php = format!("<?php\n{class}\nclass C {{\n  #[Route({route})]\n  public function a() {{}}\n}}\n");
            let found = listed("/p/src/C.php", &php);
            found.iter().map(|r| r.split(' ').nth(1).unwrap().to_owned()).collect::<Vec<_>>()
        };
        let about = "['en' => '/about-us', \"nl\" => '/over-ons'], name: 'about'";
        assert_eq!(urls("", about), ["/about-us", "/over-ons"]);
        assert_eq!(urls("", &format!("name: 'about', path: {about}")), ["/about-us", "/over-ons"]);
        assert_eq!(urls("#[Route('/site')]", about), ["/site/about-us", "/site/over-ons"]);
        let prefix = "#[Route(['en' => '/en', 'nl' => '/nl'])]";
        assert_eq!(urls(prefix, "'/contact'"), ["/en/contact", "/nl/contact"]);
        assert_eq!(urls(prefix, about), ["/en/about-us", "/nl/over-ons"]);
        assert_eq!(urls("", "['en' => '/{page<[a-z]{1,2}>}', 'nl' => '/{page<[a-z]{1,2}>}']"), ["/{page}"]);
        // A path known only at run time is left out, alone or with the others.
        assert_eq!(urls("", "['en' => self::EN, 'nl' => '/over-ons']"), ["/over-ons"]);
        for unknown in ["['en' => self::EN]", "self::PATHS", "['path' => '/foo', 'name' => 'app_foo']"] {
            assert!(urls("", unknown).is_empty(), "{unknown}");
        }
    }

    #[test]
    fn a_symfony_annotation_has_its_arguments_in_any_order() {
        let annotated = |args: &str| {
            let php = format!(
                "<?php\n/** @Route(\"/api\") */\nclass A {{\n  /**\n   * It's one.\n   * @Route({args})\n   */\n  public function a() {{}}\n}}\n"
            );
            listed("/p/src/A.php", &php)
        };
        let lines = "\n   *     \"/{id}\",\n   *     name=\"show\",\n   *     requirements={\"id\"=\"\\d+\"},\n   *     methods={\"GET\"}\n   * ";
        for (args, expected) in [
            (lines, "GET /api/{id} A.a"),
            (&lines.replace('\n', "\r\n"), "GET /api/{id} A.a"),
            ("\n   *     path=\"/a\",\n   *     name=\"a\",\n   * ", "ANY /api/a A.a"),
            ("name=\"a\", methods={\"POST\"}, path=\"/a\"", "POST /api/a A.a"),
            ("\n   *     name=\"a\",\n   *     \"/a\"\n   * ", "ANY /api/a A.a"),
            ("\"/a\", path=\"/b\"", "ANY /api/a A.a"),
            ("name=\"a\", value=\"/a\"", "ANY /api/a A.a"),
            // `path` inside another argument is not the route's path.
            ("name=\"a\", defaults={\"path\"=\"/b\"}, options={\"c\"=\"path=\"\"/d\"\"\"}", "ANY /api A.a"),
            ("\"/{id<(\\d+)>}\", methods=Request::METHOD_PATCH", "PATCH /api/{id} A.a"),
            ("\"/a\", methods=\"DELETE\"", "DELETE /api/a A.a"),
        ] {
            assert_eq!(annotated(args), [expected], "{args}");
        }
        assert_eq!(
            annotated("\"/a\", methods={Request::METHOD_POST,\n   *   \"put\"\n   * }, options={\"x\"=\"y\"}"),
            ["POST /api/a A.a", "PUT /api/a A.a"]
        );
        for unknown in ["name=\"a\", path=A::PATH", "\n   *     A::PATH,\n   *     name=\"a\"\n   * ", "", "\n   * "] {
            assert!(annotated(unknown).is_empty(), "{unknown}");
        }
    }

    #[test]
    fn symfony_yaml_has_localized_paths_and_any_line_ending() {
        let yaml = r#"about:
    path:
        # One for each locale.
        en: /about-us

        'nl': "/over-ons"
        pt_BR : /{page<\d+>?1}
    controller: App\About::show
    methods: [GET]
everything:
    path: /{path}  # all
    controller: App\Spa::index
    requirements:
        path: .+
    defaults:
        controller: x
flow:
    path: { en: /a, nl: /b }
    controller: App\Flow::index
quoted:
    path: '{slug}'
    controller: App\Page::show
listed:
    path: /listed
    controller: App\Listed
    methods:
        - GET
        - 'delete'
other:
    resource: ../src/Controller/
    path: /x
    controller: App\X
"#;
        let expected = [
            "GET /about-us About.show",
            "GET /over-ons About.show",
            "GET /{page} About.show",
            "ANY /{path} Spa.index",
            "ANY /{slug} Page.show",
            "GET /listed Listed.__invoke",
            "DELETE /listed Listed.__invoke",
        ];
        assert_eq!(listed("/p/config/routes.yaml", yaml), expected);
        assert_eq!(listed("/p/config/routes.yaml", &yaml.replace('\n', "\r\n")), expected);
    }

    #[test]
    fn laravel_resources_have_options() {
        let php = r#"<?php
Route::resource('photos.comments', CommentController::class)->shallow()->only(['index', 'show', 'edit']);
Route::resource('admin/teams.user-roles', RoleController::class, ['only' => ['show'], 'parameters' => ['teams' => 'group']]);
Route::resource('users', UserController::class)->parameters(['users' => 'admin-user'])->only('show');
Route::resource('posts.tags', TagController::class)->parameter('posts', 'article')->only('show');
Route::resource('files.versions', VersionController::class, ['shallow' => false, 'only' => 'show']);
Route::apiResource('songs', SongController::class)->only(['index', 'edit']);
Route::apiResource('notes', NoteController::class, ['only' => null, 'except' => ['store', 'show', 'update', 'destroy']]);
Route::resource('drafts', DraftController::class, ['only' => self::ACTIONS])->except('create', 'store', 'edit', 'update', 'destroy');
Route::resource('v1.0/items', ItemController::class)->only('index');
"#;
        assert_eq!(
            listed("/p/routes/web.php", php),
            [
                "GET /photos/{photo}/comments CommentController.index",
                "GET /comments/{comment} CommentController.show",
                "GET /comments/{comment}/edit CommentController.edit",
                "GET /admin/teams/{group}/user-roles/{user_role} RoleController.show",
                "GET /users/{admin_user} UserController.show",
                "GET /posts/{article}/tags/{tag} TagController.show",
                "GET /files/{file}/versions/{version} VersionController.show",
                "GET /songs SongController.index",
                "GET /songs/{song}/edit SongController.edit",
                "GET /notes NoteController.index",
                "GET /drafts DraftController.index",
                "GET /drafts/{draft} DraftController.show",
                "GET /v1.0/items ItemController.index",
            ]
        );
    }

    #[test]
    fn a_resources_parameter_is_its_singular() {
        for (name, expected) in [
            ("addresses", "address"),
            ("statuses", "status"),
            ("status", "status"),
            ("access", "access"),
            ("categories", "category"),
            ("boxes", "box"),
            ("buses", "bus"),
            ("houses", "house"),
            ("courses", "course"),
            ("caches", "cache"),
            ("movies", "movie"),
            ("archives", "archive"),
            ("wives", "wife"),
            ("shelves", "shelf"),
            ("people", "person"),
            ("children", "child"),
            ("media", "medium"),
            ("data", "data"),
            ("series", "series"),
            ("analyses", "analysis"),
            ("indices", "index"),
            ("graves", "grave"),
            ("alumni", "alumnus"),
            ("user-data", "user-datum"),
            ("nurseries", "nursery"),
        ] {
            assert_eq!(singular(name), expected, "{name}");
        }
    }

    #[test]
    fn laravel_lists_singletons_and_redirects() {
        let php = r#"<?php
Route::apiResources([
    'photos' => PhotoController::class,
    // 'old' => OldController::class,
    $name => DynamicController::class,
], ['only' => ['index']]);
Route::resources(array('tags' => TagController::class), ['except' => ['index', 'create', 'store', 'edit', 'update']]);
Route::apiResources($resources);
Route::singleton('profile', ProfileController::class);
Route::singleton('photos.thumbnail', ThumbnailController::class)->creatable()->except('edit');
Route::apiSingleton('avatar', AvatarController::class)->destroyable();
Route::singleton('users.badge', BadgeController::class, ['shallow' => true]);
Route::redirect('/here', '/there');
Route::permanentRedirect('/old', '/new');
"#;
        assert_eq!(
            listed("/p/routes/web.php", php),
            [
                "GET /photos PhotoController.index",
                "GET /tags/{tag} TagController.show",
                "DELETE /tags/{tag} TagController.destroy",
                "GET /profile ProfileController.show",
                "GET /profile/edit ProfileController.edit",
                "PUT /profile ProfileController.update",
                "GET /photos/{photo}/thumbnail ThumbnailController.show",
                "PUT /photos/{photo}/thumbnail ThumbnailController.update",
                "GET /photos/{photo}/thumbnail/create ThumbnailController.create",
                "POST /photos/{photo}/thumbnail ThumbnailController.store",
                "DELETE /photos/{photo}/thumbnail ThumbnailController.destroy",
                "GET /avatar AvatarController.show",
                "PUT /avatar AvatarController.update",
                "DELETE /avatar AvatarController.destroy",
                "GET /users/{user}/badge BadgeController.show",
                "GET /badge/edit BadgeController.edit",
                "PUT /badge BadgeController.update",
                "ANY /here .",
                "ANY /old .",
            ]
        );
        let found = endpoints(&[RouteSource { path: PathBuf::from("/p/routes/web.php").into(), text: php.into() }]);
        assert_eq!((found[0].line, found[0].col), (2, 4), "each where it is declared");
    }

    #[test]
    fn laravel_routes_under_a_prefix_of_run_time_are_left_out() {
        let php = r#"<?php
Route::prefix(config('admin.path'))->group(function () {
    Route::get('/users', [UserController::class, 'index']);
    Route::prefix('reports')->group(function () {
        Route::get('/daily', DailyReport::class);
    });
});
Route::group(['prefix' => $locale], function () {
    Route::resource('pages', PageController::class);
});
Route::group(['prefix' => 'v' . VERSION], function () { Route::get('/ping', fn () => 1); });
Route::group($attributes, function () { Route::get('/unknown', fn () => 1); });
Route::group([...$attributes, 'as' => 'x.'], function () { Route::get('/unknown', fn () => 1); });
Route::group(['as' => 'x.'] + $attributes, function () { Route::get('/unknown', fn () => 1); });
Route::group([Key::PREFIX => 'x'], function () { Route::get('/unknown', fn () => 1); });
Route::group(['prefix' => null], function () { Route::get('/null', fn () => 1); });
Route::group(attributes: ['middleware' => ['auth']], routes: function () { Route::get('/named', fn () => 1); });
Route::group(array_merge(['prefix' => 'a'], ['prefix' => 'b']), function () { Route::get('/last', fn () => 1); });
Route::group(array_merge($attributes, ['prefix' => $x]), function () { Route::get('/unknown', fn () => 1); });
Route::group(array_merge($attributes, ['prefix' => 'merged']), function () { Route::get('/kept', fn () => 1); });
Route::prefix("$tenant/api")->get('/status', fn () => 1);
Route::group(['middleware' => ['prefix' => $x]], function () { Route::get('/kept', fn () => 1); });
Route::group(array('prefix' => 'legacy'), function () { Route::get('/kept', fn () => 1); });
Route::get('/after', fn () => 1);
Route::prefix('admin')->resource('photos', PhotoController::class)->only('index');
Route::prefix('admin')->group(function () {
    Route::resource('posts', PostController::class)->only('index');
});
"#;
        assert_eq!(
            listed("/p/routes/web.php", php),
            [
                "GET /null .",
                "GET /named .",
                "GET /b/last .",
                "GET /merged/kept .",
                "GET /kept .",
                "GET /legacy/kept .",
                "GET /after .",
                "GET /photos PhotoController.index",
                "GET /admin/posts PostController.index",
            ]
        );
    }
}
