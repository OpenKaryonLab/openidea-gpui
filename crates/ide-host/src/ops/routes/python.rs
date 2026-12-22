//! Flask and FastAPI: decorated functions, under the prefixes of their blueprints and routers.

use super::source::{Lang, Source};
use super::{Endpoint, RouteSource, found, join_url};
use std::collections::HashMap;
use std::path::Path;

const VERBS: &[&str] = &["get", "post", "put", "delete", "patch", "head", "options"];

struct File<'a> {
    path: &'a Path,
    stem: String,
    src: Source<'a>,
    /// Blueprint or router name → its own prefix.
    routers: HashMap<String, String>,
    /// Local name → module stem and the name there.
    imports: HashMap<String, (String, String)>,
}

fn stem(path: &Path) -> String {
    let own = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    match path.parent().and_then(Path::file_name) {
        Some(package) if own == "__init__" => package.to_string_lossy().into_owned(),
        _ => own,
    }
}

impl<'a> File<'a> {
    fn new(path: &'a Path, text: &'a str) -> Self {
        let src = Source::new(text, Lang::Python);
        let (mut routers, mut imports) = (HashMap::new(), HashMap::new());
        for (word, key) in [("Blueprint", "url_prefix"), ("APIRouter", "prefix")] {
            for at in src.words(word) {
                let line = src.code[..at].rfind('\n').map_or(0, |n| n + 1);
                let Some((name, _)) = src.code[line..at].split_once('=') else { continue };
                let name = name.split(':').next().unwrap_or_default().trim();
                let prefix = src.arguments(at + word.len()).into_iter().find(|(n, _)| *n == Some(key));
                let prefix = prefix.and_then(|(_, r)| src.string(r, b'+', &|_| None)).unwrap_or_default();
                routers.insert(name.to_owned(), prefix);
            }
        }
        for line in src.code.lines() {
            let Some((module, names)) = line.trim().strip_prefix("from ").and_then(|l| l.split_once(" import ")) else {
                continue;
            };
            let module = module.rsplit('.').next().unwrap_or_default().trim();
            for item in names.trim_matches(['(', ')', ' ']).split(',') {
                let (there, here) = item.split_once(" as ").unwrap_or((item, item));
                imports.insert(here.trim().to_owned(), (module.to_owned(), there.trim().to_owned()));
            }
        }
        File { path, stem: stem(path), src, routers, imports }
    }
}

pub(super) fn endpoints(sources: &[RouteSource]) -> Vec<Endpoint> {
    let files: Vec<File> = sources
        .iter()
        .filter(|s| s.path.0.extension().is_some_and(|e| e == "py"))
        .map(|s| File::new(&s.path.0, &s.text))
        .collect();
    // (module, router) → the prefix it is registered under and whether that replaces its own.
    let mut mounted: HashMap<(String, String), (String, bool)> = HashMap::new();
    for file in &files {
        for (word, key, replaces) in [("register_blueprint", "url_prefix", true), ("include_router", "prefix", false)] {
            for at in file.src.words(word) {
                let args = file.src.arguments(at + word.len());
                let Some((_, child)) = args.first() else { continue };
                let name = file.src.word(child.start, true);
                let (module, name) = match name.rsplit_once('.') {
                    Some((module, name)) => {
                        let module = module.rsplit('.').next().unwrap_or_default();
                        (file.imports.get(module).map_or(module, |i| i.1.as_str()), name)
                    }
                    None => file.imports.get(name).map_or((file.stem.as_str(), name), |i| (i.0.as_str(), i.1.as_str())),
                };
                let prefix = args.iter().find(|(n, _)| *n == Some(key));
                if let Some(prefix) = prefix.and_then(|(_, r)| file.src.string(r.clone(), b'+', &|_| None)) {
                    mounted.insert((module.to_owned(), name.to_owned()), (prefix, replaces));
                }
            }
        }
    }
    let mut out = Vec::new();
    for file in &files {
        let src = &file.src;
        let framework = if src.text.contains("fastapi") { "FastAPI" } else { "Flask" };
        for (at, _) in src.code.match_indices('@') {
            let line = src.code[..at].rfind('\n').map_or(0, |n| n + 1);
            let decorator = src.word(at + 1, true);
            let open = at + 1 + decorator.len();
            let Some((router, verb)) = decorator.rsplit_once('.') else { continue };
            let known = VERBS.contains(&verb) || verb == "route" || verb == "api_route";
            if !known || !src.code[line..at].trim().is_empty() || src.bytes().get(open) != Some(&b'(') {
                continue;
            }
            let args = src.arguments(open);
            let path = args.iter().find(|(n, _)| n.is_none_or(|n| n == "rule" || n == "path"));
            let Some(path) = path.and_then(|(_, r)| src.string(r.clone(), b'+', &|_| None)) else { continue };
            let methods = match args.iter().find(|(n, _)| *n == Some("methods")) {
                Some((_, r)) => src.strings(r.clone(), b'+', &|_| None),
                None if verb == "route" || verb == "api_route" => vec!["GET".to_owned()],
                None => vec![verb.to_owned()],
            };
            let Some(def) = src.words("def").find(|&d| d > at) else { continue };
            let handler = src.word(src.skip_space(def + 3), false);
            let own = file.routers.get(router).map_or("", String::as_str);
            let prefix = match mounted.get(&(file.stem.clone(), router.to_owned())) {
                Some((prefix, true)) => prefix.clone(),
                Some((prefix, false)) => join_url(prefix, own),
                None => own.to_owned(),
            };
            for method in methods {
                let url = join_url(&prefix, &parameters(&path));
                out.push(found(src, file.path, framework, &method.to_uppercase(), url, &file.stem, handler, at));
            }
        }
    }
    out
}

/// Flask's `<int:id>` and Starlette's `{id:path}` as `{id}`.
fn parameters(path: &str) -> String {
    let segments = path.split('/').map(|s| {
        if let Some(inner) = s.strip_prefix('<').and_then(|s| s.strip_suffix('>')) {
            format!("{{{}}}", inner.rsplit(':').next().unwrap_or(inner))
        } else if let Some(inner) = s.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            format!("{{{}}}", inner.split(':').next().unwrap_or(inner))
        } else {
            s.to_owned()
        }
    });
    segments.collect::<Vec<_>>().join("/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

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
        let sources: Vec<_> =
            files.iter().map(|(p, t)| RouteSource { path: PathBuf::from(p).into(), text: (*t).to_owned() }).collect();
        let got: Vec<_> = endpoints(&sources)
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
}
