//! Django: the `path()`, `re_path()` and `url()` entries of each `urlpatterns`, under the prefixes of the `include()`s
//! that lead to it from a `ROOT_URLCONF`. A view gets a request of any method, so the method is `ANY`.

use super::python::{File, Modules, Span, is_name, join_module, normalized};
use super::source::is_word;
use super::{Endpoint, found};
use std::collections::{HashMap, HashSet};

const PATTERNS: &str = "urlpatterns";

/// The paths a URLconf gives by name (`path(API_PREFIX, …)`): the scan may not return the module that has it.
pub(super) fn named_paths(file: &File) -> Vec<Span> {
    if !file.src.code.contains(PATTERNS) {
        return Vec::new();
    }
    let src = &file.src;
    let first = |word: &'static str| {
        let calls = src.words(word).filter(|at| src.bytes().get(at + word.len()) == Some(&b'('));
        calls.filter_map(move |at| src.split(src.inside(at + word.len())?, b',').into_iter().next())
    };
    let paths = ["path", "re_path", "url"].into_iter().flat_map(first);
    paths.filter(|r| is_name(&src.code[r.clone()], true)).collect()
}

/// The lists of patterns being read (file and name), each with the offset of the assignment it is at.
type Reading = HashMap<(usize, String), usize>;

struct Reader<'m, 'f, 'a> {
    modules: &'m Modules<'f, 'a>,
    routes: Vec<Endpoint>,
    /// URLconfs another one takes its patterns from.
    included: HashSet<usize>,
    /// The same list under the same prefix gives the same routes.
    read: HashSet<(usize, String, usize, Option<String>)>,
    /// Files with an `include()`, and whether one of them names its module only at run time.
    including: HashSet<usize>,
    computed: bool,
}

pub(super) fn endpoints(modules: &Modules) -> Vec<Endpoint> {
    let files = modules.files;
    let urlconfs: Vec<usize> = (0..files.len()).filter(|&i| files[i].src.code.contains(PATTERNS)).collect();
    if urlconfs.is_empty() {
        return Vec::new();
    }
    let mut reader = Reader {
        modules,
        routes: Vec::new(),
        included: HashSet::new(),
        read: HashSet::new(),
        including: HashSet::new(),
        computed: false,
    };
    // The import folders of the projects whose settings name a `ROOT_URLCONF`.
    let mut settled = Vec::new();
    for (i, file) in files.iter().enumerate() {
        for scope in std::iter::once(&file.constants).chain(file.classes.values()) {
            let module = scope.get("ROOT_URLCONF").and_then(|span| modules.string(i, span.clone()));
            let Some((module, root)) = module.and_then(|m| modules.file_of(&m, i).map(|root| (m, root))) else {
                continue;
            };
            settled.extend(files[root].module.strip_suffix(&module).map(str::to_owned));
            reader.foreign(root, PATTERNS, Some(String::new()), &Reading::new());
        }
    }
    let mut out = std::mem::take(&mut reader.routes);
    // An include the scan can't follow (in a comprehension) still names its module.
    for &i in &urlconfs {
        let texts = files[i].src.literal_texts().filter(|s| is_name(s, true) && s.contains('.')).map(str::to_owned);
        let bound = files[i].imports.values();
        let bound = bound.map(|b| join_module(&b.module, b.name.as_deref().unwrap_or_default()));
        for name in texts.chain(bound).collect::<HashSet<_>>() {
            reader.included.extend(modules.file_of(&name, i).filter(|&f| f != i && urlconfs.contains(&f)));
        }
    }
    // Elsewhere nothing says where the URLs start (a reusable app): at the URLconfs no other one includes.
    let mut others = Vec::new();
    for i in urlconfs {
        if !settled.iter().any(|folder| files[i].module.starts_with(folder)) {
            reader.read.clear();
            reader.named(i, PATTERNS, Some(String::new()), &Reading::new(), usize::MAX);
            others.push((i, std::mem::take(&mut reader.routes)));
        }
    }
    for (i, routes) in others {
        // A module named only at run time could be any URLconf without includes of its own.
        if !reader.included.contains(&i) && (!reader.computed || reader.including.contains(&i)) {
            out.extend(routes);
        }
    }
    // Two settings modules may lead to the same route.
    let mut seen = HashSet::new();
    out.retain(|e| seen.insert((e.path.clone(), e.line, e.col, e.url.clone())));
    out
}

impl Reader<'_, '_, '_> {
    /// What a name is called where it is defined: `from django.urls import path as p`.
    fn original(&self, file: usize, dotted: &str) -> String {
        match dotted.rsplit_once('.') {
            Some((_, name)) => name.to_owned(),
            None => {
                let bound = self.modules.files[file].imports.get(dotted).and_then(|b| b.name.clone());
                bound.unwrap_or_else(|| dotted.to_owned())
            }
        }
    }

    /// The text of an expression; that of a regular expression keeps its escapes.
    fn text(&self, file: usize, span: Span, regex: bool) -> Option<String> {
        if regex && let Some(parts) = self.modules.files[file].src.adjacent(span.clone()) {
            let part = |(prefix, text): (&str, &str)| match prefix {
                p if p.contains(['f', 'F']) => None,
                p if p.contains(['r', 'R']) => Some(text.to_owned()),
                _ => Some(text.replace("\\\\", "\\")),
            };
            return parts.into_iter().map(part).collect();
        }
        self.modules.string(file, span)
    }

    /// The patterns a name of `file` holds, as of the offset `end`.
    fn named(&mut self, file: usize, name: &str, prefix: Option<String>, reading: &Reading, end: usize) {
        if !self.read.insert((file, name.to_owned(), end, prefix.clone())) {
            return;
        }
        let f = &self.modules.files[file];
        let at = |offset: usize| {
            let mut next = reading.clone();
            next.insert((file, name.to_owned()), offset);
            next
        };
        let changes: Vec<Change> = changes(f, name).into_iter().filter(|c| c.offset < end).collect();
        // One inside an `if` may not run, so what was there before counts too.
        let last = changes.iter().rposition(|c| c.kind == "=" && !c.nested);
        if last.is_none() {
            self.imported(file, name, prefix.clone(), &at(0));
        }
        for change in &changes[last.unwrap_or(0)..] {
            let next = at(change.offset);
            if change.kind.ends_with('=') {
                self.list(file, change.at..f.src.statement_end(change.at), prefix.clone(), &next);
            } else if let Some(arg) = f.call(change.at).positional(usize::from(change.kind == "insert")) {
                if change.kind == "extend" {
                    self.list(file, arg, prefix.clone(), &next);
                } else {
                    self.item(file, arg, prefix.clone(), &next);
                }
            }
        }
    }

    /// The patterns a name holds in another file; none when that is being read (URLconfs that include each other).
    fn foreign(&mut self, file: usize, name: &str, prefix: Option<String>, reading: &Reading) {
        if name == PATTERNS {
            self.included.insert(file);
        }
        if !reading.contains_key(&(file, name.to_owned())) {
            self.named(file, name, prefix, reading, usize::MAX);
        }
    }

    /// The patterns of an imported list or URLconf module.
    fn imported(&mut self, file: usize, dotted: &str, prefix: Option<String>, reading: &Reading) {
        let f = &self.modules.files[file];
        let (head, rest) = dotted.split_once('.').unwrap_or((dotted, ""));
        let Some(bound) = f.imports.get(head) else {
            if rest.is_empty() {
                for (_, star) in f.imports.iter().filter(|(key, _)| key.starts_with('*')) {
                    if let Some(owner) = self.modules.file_of(&star.module, file) {
                        self.foreign(owner, dotted, prefix.clone(), reading);
                    }
                }
            }
            return;
        };
        let whole = join_module(&join_module(&bound.module, bound.name.as_deref().unwrap_or_default()), rest);
        if let Some(module) = self.modules.file_of(&whole, file) {
            self.foreign(module, PATTERNS, prefix, reading);
        } else if let Some((module, name)) = whole.rsplit_once('.')
            && let Some(owner) = self.modules.file_of(module, file)
        {
            self.foreign(owner, name, prefix, reading);
        }
    }

    /// An expression for a list of patterns: `[path(…), *more] + other`.
    fn list(&mut self, file: usize, span: Span, prefix: Option<String>, reading: &Reading) {
        let f = &self.modules.files[file];
        let terms = operands(f, span.clone());
        if terms.len() > 1 {
            terms.into_iter().for_each(|term| self.list(file, term, prefix.clone(), reading));
            return;
        }
        let span = trim(f, span);
        let text = &f.src.code[span.clone()];
        if is_name(text, true) {
            if text.contains('.') {
                return self.imported(file, text, prefix, reading);
            }
            // In `urlpatterns = [path("app/", include(urlpatterns))]`, what it held until then.
            let end = reading.get(&(file, text.to_owned())).copied().unwrap_or(usize::MAX);
            return self.named(file, text, prefix, reading, end);
        }
        if text.starts_with(['[', '(']) {
            let Some(inside) = f.src.inside(span.start) else { return };
            let items = f.src.split(inside, b',');
            // `(patterns)` is the list itself, `(path(…),)` a tuple.
            if let [only] = items.as_slice()
                && text.starts_with('(')
                && f.src.bytes()[trim(f, only.clone()).start] != b'*'
                && self.route(file, only.clone()).is_none()
            {
                return self.list(file, only.clone(), prefix, reading);
            }
            items.into_iter().for_each(|item| self.item(file, item, prefix.clone(), reading));
            return;
        }
        let Some((name, open)) = callee(f, span) else { return };
        let args = f.call(open);
        match self.original(file, name).as_str() {
            "format_suffix_patterns" => {
                if let Some(first) = args.positional(0) {
                    self.list(file, first, prefix, reading);
                }
            }
            "i18n_patterns" => {
                // The default language's URLs may do without the prefix; else the active language is a parameter.
                let bare = args.named("prefix_default_language").is_some_and(|r| &f.src.code[r] == "False");
                let prefix = prefix.map(|p| if bare { p } else { p + "{language_code}/" });
                for item in (0..).map_while(|n| args.positional(n)) {
                    self.item(file, item, prefix.clone(), reading);
                }
            }
            _ => {}
        }
    }

    /// The `path(…)`, `re_path(…)` or `url(…)` call that `span` is: whether its path is a regular expression, and
    /// where its arguments open.
    fn route(&self, file: usize, span: Span) -> Option<(bool, usize)> {
        let (name, open) = callee(&self.modules.files[file], span)?;
        match self.original(file, name).as_str() {
            "path" => Some((false, open)),
            "re_path" | "url" => Some((true, open)),
            _ => None,
        }
    }

    /// One element of a list of patterns.
    fn item(&mut self, file: usize, span: Span, prefix: Option<String>, reading: &Reading) {
        let f = &self.modules.files[file];
        let span = trim(f, span);
        if f.src.bytes().get(span.start) == Some(&b'*') {
            return self.list(file, span.start + 1..span.end, prefix, reading);
        }
        let Some((regex, open)) = self.route(file, span.clone()) else { return };
        let args = f.call(open);
        let pattern = args.positional(0).or_else(|| args.named("route")).or_else(|| args.named("regex"));
        let Some((pattern, view)) = pattern.zip(args.positional(1).or_else(|| args.named("view"))) else { return };
        let include = callee(f, view.clone()).filter(|(name, _)| self.original(file, name) == "include");
        let mut part = self.text(file, pattern, regex);
        if regex {
            // Nothing follows `$`, so `url(r"^$", include(…))` leads nowhere.
            let ends = |p: &String| p.ends_with('$') && !p.ends_with("\\$");
            part = part.filter(|p| include.is_none() || !ends(p)).and_then(|p| regex_path(&p));
        }
        let url = prefix.zip(part).map(|(prefix, part)| prefix + &part);
        if let Some((_, open)) = include {
            self.including.insert(file);
            let mut conf = f.call(open).positional(0);
            // `include((patterns, "app_name"))`
            if let Some(tuple) = conf.clone().filter(|r| f.src.bytes()[r.start] == b'(') {
                conf = f.call(tuple.start).positional(0);
            }
            let Some(conf) = conf else { return };
            let Some(module) = self.text(file, conf.clone(), false) else {
                // `f"{app}.urls"`
                let code = &f.src.code[conf.clone()];
                self.computed |= code.split('[').next().is_some_and(|c| c.contains(['"', '\'']));
                return self.list(file, conf, url, reading);
            };
            if let Some(urlconf) = self.modules.file_of(&module, file) {
                self.foreign(urlconf, PATTERNS, url, reading);
            }
            return;
        }
        // `admin.site.urls` and `([…], "app", "namespace")` are more patterns, not a view.
        let target = &f.src.code[view.clone()];
        let Some(url) = url.filter(|_| !target.starts_with(['[', '(']) && !target.ends_with(".urls")) else { return };
        let (module, handler) = view_of(f, view);
        // Joined as Django does, a missing or doubled `/` included.
        let url = normalized(&format!("/{url}"));
        self.routes.push(found(&f.src, f.path, "Django", "ANY", url, &module, &handler, span.start));
    }
}

/// `span` without the spaces and line continuations around it.
fn trim(file: &File, mut span: Span) -> Span {
    let b = file.src.bytes();
    let blank = |c: u8| c.is_ascii_whitespace() || c == b'\\';
    while span.start < span.end && blank(b[span.start]) {
        span.start += 1;
    }
    while span.start < span.end && blank(b[span.end - 1]) {
        span.end -= 1;
    }
    span
}

/// The name a call starts with, and where its arguments open.
fn callee<'s>(file: &'s File, span: Span) -> Option<(&'s str, usize)> {
    let at = trim(file, span).start;
    let name = file.src.word(at, true);
    let open = file.src.skip_space(at + name.len());
    (!name.is_empty() && file.src.bytes().get(open) == Some(&b'(')).then_some((name, open))
}

struct Change {
    /// `=`, `+=`, `append`, `extend` or `insert`.
    kind: &'static str,
    offset: usize,
    /// Where the value starts, or the `(` of the call.
    at: usize,
    /// Inside an `if` or another block.
    nested: bool,
}

/// What a module does to its variable `name`, outside functions and classes.
fn changes(file: &File, name: &str) -> Vec<Change> {
    let code = &file.src.code;
    let change = |at: usize| {
        let line = code[..at].rfind('\n').map_or(0, |n| n + 1);
        let end = code[at..].find('\n').map_or(code.len(), |n| at + n);
        if !code[line..at].trim().is_empty() {
            return None;
        }
        let tail = &code[at + name.len()..end];
        let value = |rest: &str| end - rest.trim_start().len();
        let (kind, at) = if let Some(call) = tail.strip_prefix('.') {
            let kind = ["append", "extend", "insert"].into_iter().find(|k| call.starts_with(k))?;
            let open = call[kind.len()..].trim_start();
            open.starts_with('(').then_some((kind, end - open.len()))?
        } else {
            let tail = tail.trim_start();
            let tail = if tail.starts_with(':') { &tail[tail.find('=')?..] } else { tail };
            if let Some(rest) = tail.strip_prefix("+=") {
                ("+=", value(rest))
            } else {
                ("=", value(tail.strip_prefix('=').filter(|r| !r.starts_with('='))?))
            }
        };
        let nested = line < code.len() && code[line..].starts_with([' ', '\t']);
        Some(Change { kind, offset: line, at, nested })
    };
    file.src.words(name).filter_map(change).filter(|c| !c.nested || !in_definition(code, c.offset)).collect()
}

/// Whether the line at `offset` is in the body of a function or class.
fn in_definition(code: &str, offset: usize) -> bool {
    let indent_of = |line: &str| line.len() - line.trim_start().len();
    let mut indent = indent_of(code[offset..].lines().next().unwrap_or_default());
    for line in code[..offset].lines().rev() {
        let text = line.trim_start();
        // A line that closes a bracket goes on with the one that opened it: `):` of a `def` over several lines.
        if text.is_empty() || text.starts_with([')', ']', '}']) || indent_of(line) >= indent {
            continue;
        }
        if ["async def ", "def ", "class "].iter().any(|w| text.starts_with(w)) {
            return true;
        }
        indent = indent_of(line);
        if indent == 0 {
            return false;
        }
    }
    false
}

/// The lists that an `a + b` or `a if … else b` outside brackets may be.
fn operands(file: &File, span: Span) -> Vec<Span> {
    let b = file.src.bytes();
    let (mut out, mut from, mut condition, mut i) = (Vec::new(), span.start, false, span.start);
    while i < span.end {
        if matches!(b[i], b'(' | b'[' | b'{') {
            i = file.src.close(i).unwrap_or(span.end);
        } else if b[i] == b'+' && !condition {
            out.push(from..i);
            from = i + 1;
        } else if is_word(b[i]) {
            let word = file.src.word(i, false);
            if word == "if" {
                out.push(from..i);
                condition = true;
            } else if word == "else" {
                from = i + word.len();
                condition = false;
            }
            i += word.len() - 1;
        }
        i += 1;
    }
    out.push(from.min(span.end)..span.end);
    out
}

/// The view a URL leads to, inside `as_view()` and decorators, and the last two names of the module it is from.
fn view_of(file: &File, span: Span) -> (String, String) {
    let short = |module: &str| {
        let parts: Vec<&str> = module.split('.').collect();
        parts[parts.len().saturating_sub(2)..].join(".")
    };
    let code = &file.src.code[span.clone()];
    let dotted = code.split(".as_view").next().filter(|c| c.len() < code.len() || is_name(code, true));
    let dotted =
        dotted.map(|c| &c[c.rfind(|c: char| !is_name(c.encode_utf8(&mut [0; 4]), true)).map_or(0, |n| n + 1)..]);
    if let Some(dotted) = dotted.filter(|d| !d.is_empty()) {
        let (head, rest) = dotted.split_once('.').unwrap_or((dotted, ""));
        let whole = match file.imports.get(head) {
            Some(b) => join_module(&join_module(&b.module, b.name.as_deref().unwrap_or_default()), rest),
            None => dotted.to_owned(),
        };
        return match whole.rsplit_once('.') {
            Some((module, handler)) => (short(module), handler.to_owned()),
            None => (short(&file.module), whole),
        };
    }
    let Some((name, mut open)) = callee(file, span.clone()) else { return (short(&file.module), String::new()) };
    // `cache_page(60)(view)`: the argument of the last call.
    while let Some(next) = file.src.close(open).map(|n| n + 1).filter(|&n| file.src.bytes().get(n) == Some(&b'(')) {
        open = next;
    }
    let start = trim(file, span).start;
    view_of(file, file.call(open).positional(0).unwrap_or(start..start + name.len()))
}

/// A path the regular expression matches, its groups as `{name}` (`{var}` without one); `None` when it has no single
/// form (`a|b`, `[0-9]+` outside a group).
fn regex_path(regex: &str) -> Option<String> {
    let chars: Vec<char> = regex.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied().unwrap_or(' ');
        match c {
            '^' | '$' => {
                i += 1;
                continue;
            }
            '\\' => {
                let escaped = *chars.get(i + 1)?;
                if !(escaped.is_ascii_alphanumeric() || escaped == '_') {
                    out.push(escaped);
                } else if !"AZbB".contains(escaped) {
                    return None;
                }
                i += 2;
            }
            '(' => {
                let end = group_end(&chars, i);
                let group: String = chars[i + 1..end].iter().collect();
                let name = group.strip_prefix("?P<").and_then(|g| g.split_once('>')).map(|(name, _)| name);
                if let Some(name) = name {
                    out.push_str(&format!("{{{name}}}"));
                } else if group.starts_with('?') && !group.starts_with("?:") {
                    return None;
                } else {
                    // `(page-(\d+)/)?` groups more of the path, `(\d+)` is a parameter.
                    match regex_path(group.strip_prefix("?:").unwrap_or(&group)) {
                        Some(inner) => out.push_str(&inner),
                        None if group.starts_with("?:") || group.contains("(?P<") => return None,
                        None => out.push_str("{var}"),
                    }
                }
                i = end + 1;
            }
            '|' | '*' | '+' | '?' | '[' | ']' | '{' | '}' | ')' => return None,
            '.' if "*+?".contains(next) => return None,
            _ => {
                out.push(c);
                i += 1;
            }
        }
        // One copy matches `?`, `*` and `+`, greedy or not.
        if chars.get(i).is_some_and(|c| "?*+".contains(*c)) {
            i += 1 + usize::from(chars.get(i + 1).is_some_and(|c| "?+".contains(*c)));
        }
    }
    Some(out)
}

/// The place of the `)` that closes the group at `open`.
fn group_end(regex: &[char], open: usize) -> usize {
    let (mut depth, mut i) = (0, open);
    while i < regex.len() {
        match regex[i] {
            '\\' => i += 1,
            '[' => {
                // A `]` first in a class is a literal.
                i += 1;
                i += usize::from(regex.get(i) == Some(&'^'));
                i += usize::from(regex.get(i) == Some(&']'));
                while i < regex.len() && regex[i] != ']' {
                    i += if regex[i] == '\\' { 2 } else { 1 };
                }
            }
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
        i += 1;
    }
    regex.len()
}

#[cfg(test)]
mod tests {
    use super::regex_path;
    use std::path::Path;

    /// `url module.handler file:line` of each Django route of a project.
    fn routes(files: &[(&str, &str)]) -> Vec<String> {
        let sources: Vec<_> = files
            .iter()
            .map(|(p, t)| super::super::RouteSource { path: Path::new("/p").join(p).into(), text: (*t).to_owned() })
            .collect();
        let route = |e: super::Endpoint| {
            assert_eq!((e.framework.as_str(), e.method.as_str()), ("Django", "ANY"));
            let file = e.path.0.strip_prefix("/p").unwrap().to_string_lossy().replace('\\', "/");
            format!("{} {} {file}:{}", e.url, e.target(), e.line + 1)
        };
        super::super::python::endpoints(&sources).into_iter().map(route).collect()
    }

    fn urls(files: &[(&str, &str)]) -> Vec<String> {
        routes(files).iter().map(|r| r.split(' ').next().unwrap().to_owned()).collect()
    }

    const SETTINGS: (&str, &str) = ("config/settings.py", "ROOT_URLCONF = \"config.urls\"\n");

    /// The URLs of a root URLconf with these entries in `urlpatterns`.
    fn entries(list: &[&str]) -> Vec<String> {
        let conf = format!("from django.urls import *\nurlpatterns = [{}]\n", list.join(", "));
        urls(&[SETTINGS, ("config/urls.py", &conf)])
    }

    #[test]
    fn includes_are_followed_from_the_root_urlconf_and_views_named() {
        let config = r#"from django.contrib import admin
from django.urls import include, path
from shop import urls as shop_urls
from . import views

urlpatterns = [
    path("admin/", admin.site.urls),
    path("", views.home, name="home"),
    # path("old/", views.home),
    path("shop/", include("shop.urls", namespace="s")),
    path("store/", include(shop_urls)),
    path("api/v1/", include(("shop.api.urls", "api"), namespace="v1")),
    path("health/", include("health_check.urls")),
]
"#;
        let shop = r#"from django.urls import path
from .views import ItemView, index as home

app_name = "shop"
urlpatterns = [
    path("", home),
    path("<int:pk>/", ItemView.as_view(), name="item"),
]
"#;
        let api = "from django.urls import path\nfrom ..views import checkout\nurlpatterns = [path(\"orders/<str:id>\", checkout)]\n";
        let files = [
            SETTINGS,
            ("config/urls.py", config),
            ("shop/urls.py", shop),
            ("shop/api/urls.py", api),
            // Nothing includes it, so no URL leads there.
            ("shop/old_urls.py", "from django.urls import path\nurlpatterns = [path(\"dead/\", x)]\n"),
        ];
        assert_eq!(
            routes(&files),
            [
                "/ config.views.home config/urls.py:8",
                "/shop/ shop.views.index shop/urls.py:6",
                "/shop/{pk}/ shop.views.ItemView shop/urls.py:7",
                "/store/ shop.views.index shop/urls.py:6",
                "/store/{pk}/ shop.views.ItemView shop/urls.py:7",
                "/api/v1/orders/{id} shop.views.checkout shop/api/urls.py:3",
            ]
        );
    }

    #[test]
    fn without_settings_the_urlconfs_nothing_includes_are_the_start() {
        let list = |url: &str| format!("from django.urls import path\nurlpatterns = [path(\"{url}/\", v)]\n");
        let (app, lib) = (list("list"), list("lib"));
        let proj = "from django.urls import include, path\nurlpatterns = [path(\"app/\", include(\"app.urls\"))]\n";
        let files = [("proj/urls.py", proj), ("app/urls.py", app.as_str()), ("lib/urls.py", lib.as_str())];
        assert_eq!(urls(&files), ["/app/list/", "/lib/"]);
        // A prefix known only at run time leaves the included routes out, not at the root.
        let runtime = proj.replace("\"app/\"", "f\"{BASE}/\"");
        assert_eq!(urls(&[("proj/urls.py", &runtime), files[1], files[2]]), ["/lib/"]);
        // Settings read from the environment say nothing either.
        let env = ("proj/settings.py", "ROOT_URLCONF = env(\"URLS\")\n");
        assert_eq!(urls(&[files[0], files[1], files[2], env]), ["/app/list/", "/lib/"]);
    }

    #[test]
    fn a_module_name_is_looked_for_in_the_project_that_includes_it() {
        let settings = "class Base(Configuration):\n    ROOT_URLCONF = \"config.urls\"\n";
        let conf = |name: &str| format!("urlpatterns = [path(\"{name}/\", include(\"api.urls\"))]\n");
        let api = |name: &str| format!("urlpatterns = [path(\"of-{name}/\", v)]\n");
        let files = [
            ("a/config/settings.py", settings),
            ("a/config/urls.py", &conf("a")),
            ("a/api/urls.py", &api("a")),
            ("b/config/settings.py", settings),
            ("b/config/urls.py", &conf("b")),
            ("b/api/urls.py", &api("b")),
        ];
        assert_eq!(urls(&files), ["/a/of-a/", "/b/of-b/"]);
        // The top of the project comes before a package's app of the same name.
        let list = |url: &str| format!("urlpatterns = [path(\"{url}/\", v)]\n");
        let files = [
            ("back/config/settings.py", "ROOT_URLCONF = \"config.urls\"\n"),
            ("back/config/urls.py", "urlpatterns = [path(\"api/\", include(\"api.urls\"))]\n"),
            ("back/api/urls.py", "USERS = \"users.urls\"\nurlpatterns = [path(\"u/\", include(USERS))]\n"),
            ("back/api/users/urls.py", &list("nested")),
            ("back/users/urls.py", &list("top")),
        ];
        assert_eq!(urls(&files), ["/api/u/top/"]);
        // The project folder may be the package itself.
        for root in [
            "urlpatterns = [path(\"blog/\", include(\"p.blog.urls\"))]\n",
            "from .blog import urls as blog\nurlpatterns = [path(\"blog/\", include(blog))]\n",
        ] {
            let settings = ("settings.py", "ROOT_URLCONF = \"p.urls\"\n");
            assert_eq!(urls(&[settings, ("urls.py", root), ("blog/urls.py", &list("list"))]), ["/blog/list/"]);
        }
    }

    #[test]
    fn every_way_to_put_a_list_together_is_read() {
        let conf = r#"from django.urls import include, path, path as p
from django.conf.urls.i18n import i18n_patterns
from rest_framework.urlpatterns import format_suffix_patterns
from . import extra
from .extra import more, urlpatterns as extra_patterns

API = "api/"
local: list[URLPattern] = [
    p("local/", v),
]

urlpatterns = [
    path(API, include(local)),
    path("tuple/", include((local, "app"))),
    path("inline", include([path("/a/", v), path("<path:rest>", v)])),
    path("name/", include(more)),
    path("dotted/", include(extra.more)),
    *extra_patterns,
] + format_suffix_patterns([path("suffix/", v)]) + static("/media/", document_root="x")

if settings.DEBUG:
    urlpatterns += [path("debug/", v)]
urlpatterns.append(path("appended/", v))
urlpatterns.extend((path("extended/", v),))
urlpatterns += i18n_patterns(path("about/", v))
urlpatterns += i18n_patterns(path("plain/", v), prefix_default_language=False)
urlpatterns = format_suffix_patterns(urlpatterns)
"#;
        let extra = "from django.urls import path\nmore = (path(\"more/\", v),)\nurlpatterns = [path(\"extra/\", v)]\n";
        assert_eq!(
            urls(&[SETTINGS, ("config/urls.py", conf), ("config/extra.py", extra)]),
            [
                "/api/local/",
                "/tuple/local/",
                "/inline/a/",
                "/inline{rest}",
                "/name/more/",
                "/dotted/more/",
                "/extra/",
                "/suffix/",
                "/debug/",
                "/appended/",
                "/extended/",
                "/{language_code}/about/",
                "/plain/",
            ]
        );
    }

    #[test]
    fn parts_are_joined_as_django_does_and_unknown_ones_left_out() {
        assert_eq!(entries(&["path(\"a\", include([path(\"b/\", v)]))", "path(\"/c/\", v)"]), ["/ab/", "//c/"]);
        let unknown = ["path(f\"{x}/\", v)", "path(\"a/\" + b, v)", "path(settings.X, v)", "path(\"ok/\", v)"];
        assert_eq!(entries(&unknown), ["/ok/"]);
        assert!(
            entries(&["path(\"r/\", include(router.urls))", "path(\"n/\", ([path(\"x/\", v)], \"a\", \"b\"))"])
                .is_empty()
        );
        let named = ["path(route=\"kw/<uuid:pk>/\", view=v, name=\"kw\")", "path(\"no-view/\")"];
        assert_eq!(entries(&named), ["/kw/{pk}/"]);
    }

    #[test]
    fn urlpatterns_assigned_again_or_imported() {
        let root = |code: &str, base: Option<&str>| {
            let base = base.unwrap_or("urlpatterns = [path(\"base/\", v)]\n");
            urls(&[SETTINGS, ("config/urls.py", code), ("config/base.py", base)])
        };
        let items = "urlpatterns = [path(\"items/\", v)]\n";
        let after = |code: &str| root(&format!("{items}{code}"), None);
        assert_eq!(after("urlpatterns = [path(\"app/\", include(urlpatterns))]\n"), ["/app/items/"]);
        assert_eq!(after("urlpatterns = [path(\"new/\", v)]\n"), ["/new/"]);
        let debug = "if X:\n    urlpatterns = [path(\"debug/\", v), *urlpatterns]\n";
        assert_eq!(after(debug), ["/items/", "/debug/"]);
        assert_eq!(after("urlpatterns.insert(0, path(\"first/\", v))\n"), ["/items/", "/first/"]);
        let either = "a = [path(\"a/\", v)]\nurlpatterns = a + [path(\"b/\", v)] if A + B else [path(\"c/\", v)]\n";
        assert_eq!(root(either, None), ["/a/", "/b/", "/c/"]);
        let added = "urlpatterns += [path(\"debug/\", v)]\n";
        assert_eq!(root(&format!("from config.base import urlpatterns\n{added}"), None), ["/base/", "/debug/"]);
        assert_eq!(root(&format!("from .base import *\n{added}"), None), ["/base/", "/debug/"]);
        assert!(root("from .base import *\n", Some("from .urls import *\n")).is_empty());
        let split = "urlpatterns = \\\n    [path(\"a/\", v)] + \\\n    [path(\"b/\", v)]\n";
        assert_eq!(root(split, None), ["/a/", "/b/"]);
    }

    #[test]
    fn long_and_often_changed_lists_are_read_quickly() {
        let more: String =
            (0..40).map(|i| format!("if F:\n    urlpatterns = urlpatterns + [path(\"{i}/\", v)]\n")).collect();
        let old = "    # path(\"old/\", v),\n".repeat(4000);
        let conf = format!("urlpatterns = [\n    path(\"a/\", v),\n{old}]\n{more}");
        let started = std::time::Instant::now();
        assert_eq!(urls(&[SETTINGS, ("config/urls.py", &conf)]).len(), 41);
        assert!(started.elapsed().as_secs() < 5, "{:?}", started.elapsed());
    }

    #[test]
    fn a_urlconf_that_may_be_included_is_not_taken_for_the_start() {
        let list = |url: &str| format!("urlpatterns = [path(\"{url}/\", v)]\n");
        // Another project next to one with settings.
        let (a, b, unused) = (list("a"), list("b"), list("unused"));
        let site = [("a/s.py", "ROOT_URLCONF = \"a_urls\"\n"), ("a/a_urls.py", &a), ("a/unused.py", &unused)];
        assert_eq!(urls(&[site[0], site[1], site[2], ("b/urls.py", &b)]), ["/a/", "/b/"]);
        // Taking one list from a URLconf doesn't include the URLconf.
        let lib = format!("extra = [path(\"extra/\", v)]\n{}", list("list"));
        let user = "from lib.urls import extra\nurlpatterns = [path(\"x/\", include(extra))]\n";
        assert_eq!(urls(&[("lib/urls.py", &lib), ("other/urls.py", user)]), ["/list/", "/x/extra/"]);
        // The admin's own URLs, under a prefix it knows.
        let admin =
            format!("class A:\n    def get_urls(self):\n        {}        return urlpatterns\n", list("export"));
        assert!(urls(&[("shop/admin.py", &admin)]).is_empty());
        // The app may be any of them.
        let blog = list("list");
        let apps = "urlpatterns = [path(\"home/\", v)]\nfor a in APPS:\n    urlpatterns.append(path(f\"{a}/\", include(f\"{a}.urls\")))\n";
        assert_eq!(urls(&[("config/urls.py", apps), ("blog/urls.py", &blog)]), ["/home/"]);
        let pairs = "urlpatterns = [path(p, include(m)) for p, m in [(\"blog/\", \"blog.urls\")]]\n";
        assert!(urls(&[("config/urls.py", pairs), ("blog/urls.py", &blog)]).is_empty());
        let built = format!("def build(\n    x,\n):\n    {}", list("fn"));
        assert!(urls(&[("config/urls.py", &built)]).is_empty());
    }

    #[test]
    fn regular_expressions_of_re_path_and_url() {
        assert_eq!(
            entries(&[
                r#"re_path(r"^blog/", include([re_path(r"^(?P<year>[0-9]{4})/(?P<slug>[\w)(-]+)/$", v)]))"#,
                r#"url("^feed\\.xml$", v)"#,
                r"url('^old/(\d+)/$', v)",
                r#"re_path(r"^(a|b)c|d$", v)"#,
                r#"url(r"^$", include([path("never/", v)]))"#,
                "re_path(r\"^split/\" # why\n  r\"(?P<slug>[\\w-]+)/$\" # and this\n  , v)",
                r#"path("two/" "parts/", v)"#,
                r#"path("two/" f"{x}/", v)"#,
            ]),
            ["/blog/{year}/{slug}/", "/feed.xml", "/old/{var}/", "/split/{slug}/", "/two/parts/"]
        );
        for (regex, path) in [
            (r"^$", ""),
            (r"^a-b/(?P<id>\d+)/?$", "a-b/{id}/"),
            (r"^(\d+)/(?:page-(?P<page>\d+)/)?$", "{var}/page-{page}/"),
            (r"^(?P<a>(x|y)\))\.(?P<fmt>[])]+)\Z", "{a}.{fmt}"),
            (r"^v1.0/$", "v1.0/"),
            (r"^articles/(page-(?P<n>\d+)/)?$", "articles/page-{n}/"),
            (r"^((a|b)-(\d+))(/)?$", "{var}-{var}/"),
        ] {
            assert_eq!(regex_path(regex).as_deref(), Some(path), "{regex}");
        }
        for regex in [r"^a|b$", r"^[0-9]+/$", r"^\d+/$", r"^.*$", r"^a{2}$", r"^(?!api)x$", r"^(?:a|b)/$"] {
            assert_eq!(regex_path(regex), None, "{regex}");
        }
    }

    #[test]
    fn views_are_named_inside_decorators() {
        for (code, expected) in [
            ("login_required(views.CartView.as_view())", "shop.views.CartView"),
            ("cache_page(60 * 15)(views.cart)", "shop.views.cart"),
            ("csrf_exempt(login_required(views.cart))", "shop.views.cart"),
            ("shop.feeds.Latest()", "shop.feeds.Latest"),
            ("lambda request: None", "config.urls"),
        ] {
            let conf = format!("from shop import views\nimport shop.feeds\nurlpatterns = [path(\"x/\", {code})]\n");
            let found = routes(&[SETTINGS, ("config/urls.py", &conf)]);
            assert_eq!(found[0].split(' ').nth(1), Some(expected), "{code}");
        }
    }

    #[test]
    fn urlconfs_that_include_each_other_end() {
        let include = |to: &str| format!("urlpatterns = [path(\"{to}/\", include(\"{to}\")), path(\"end/\", v)]\n");
        let files = [("s.py", "ROOT_URLCONF = \"a\"\n"), ("a.py", &include("b")), ("b.py", &include("a"))];
        assert_eq!(urls(&files), ["/b/end/", "/end/"]);
    }
}
