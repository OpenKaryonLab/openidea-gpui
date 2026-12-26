//! Rails by its conventions (web: `features/rails`): Navigate › Related Symbol between a controller (and the
//! action at the caret), its views, helper and model, a model's migrations; and Go to Declaration on the method
//! symbols of callbacks (`before_action :load_user`) and of the conditions of any call (`validates :name, if: :admin?`),
//! and on the controller actions of `config/routes.rb`.

use regex::Regex;
use std::borrow::Cow;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    View,
    Controller,
    Helper,
    Model,
    Migration,
}

impl Group {
    pub fn label(self) -> &'static str {
        match self {
            Group::View => "View",
            Group::Controller => "Controller",
            Group::Helper => "Helper",
            Group::Model => "Model",
            Group::Migration => "Migration",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub path: PathBuf,
    pub group: Group,
    /// 0-based line of the action's `def`.
    pub line: Option<u32>,
    pub label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RailsFile {
    Controller { root: String, resource: String },
    Helper { root: String, resource: String },
    View { root: String, resource: String, file: String },
    Model { root: String, model: String },
}

/// ActiveSupport's default plural rules, first match wins.
static PLURALS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    [
        (r"\b(equipment|information|rice|money|species|series|fish|sheep|jeans|police)$", "${1}"),
        (r"(p)(?:erson|eople)$", "${1}eople"),
        (r"(m)[ae]n$", "${1}en"),
        (r"(child)(?:ren)?$", "${1}ren"),
        (r"(quiz)$", "${1}zes"),
        (r"^(ox)(?:en)?$", "${1}en"),
        (r"^([ml])(?:ouse|ice)$", "${1}ice"),
        (r"(matr|vert|ind)(?:ix|ex)$", "${1}ices"),
        (r"(x|ch|ss|sh)$", "${1}es"),
        (r"([^aeiouy]|qu)y$", "${1}ies"),
        (r"([^f])fe$", "${1}ves"),
        (r"([lr])f$", "${1}ves"),
        (r"sis$", "ses"),
        (r"([ti])(?:um|a)$", "${1}a"),
        (r"(buffal|tomat)o$", "${1}oes"),
        (r"(bus|alias|status)$", "${1}es"),
        (r"(octop|vir)(?:us|i)$", "${1}i"),
        (r"^(ax|test)is$", "${1}es"),
        (r"s?$", "s"),
    ]
    .map(|(rule, plural)| (Regex::new(rule).unwrap(), plural))
    .into()
});

/// The plurals a Rails app may use for `word`: ActiveSupport's default, then the regular one, which apps configure
/// where the default is odd (`human` → `humen`, `index` → `indices`).
pub fn plurals(word: &str) -> Vec<String> {
    let rails = PLURALS.iter().find(|(rule, _)| rule.is_match(word)).map(|(rule, plural)| rule.replace(word, *plural));
    let consonant_y = word.strip_suffix('y').filter(|w| w.chars().last().is_some_and(|c| !"aeiou".contains(c)));
    let regular = match consonant_y {
        Some(stem) => format!("{stem}ies"),
        None if ["s", "x", "z", "ch", "sh"].iter().any(|s| word.ends_with(s)) => format!("{word}es"),
        None => format!("{word}s"),
    };
    let mut all = vec![rails.map_or_else(|| regular.clone(), Cow::into_owned)];
    if all[0] != regular {
        all.push(regular);
    }
    all
}

fn camel(s: &str) -> String {
    s.split('_')
        .map(|part| {
            let mut c = part.chars();
            c.next().map(|f| f.to_ascii_uppercase().to_string() + c.as_str()).unwrap_or_default()
        })
        .collect()
}

/// `admin/users` → `Admin::UsersController`.
pub fn controller_name(resource: &str) -> String {
    format!("{}Controller", resource.split('/').map(camel).collect::<Vec<_>>().join("::"))
}

fn rails_file(path: &str) -> Option<RailsFile> {
    static APP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(.*)/app/(controllers|views|helpers|models)/(.+)$").unwrap());
    let m = APP.captures(path)?;
    let (root, dir, rest) = (m[1].to_owned(), &m[2], &m[3]);
    match dir {
        "controllers" => {
            let resource = rest.strip_suffix("_controller.rb").filter(|r| *r != "application")?;
            Some(RailsFile::Controller { root, resource: resource.to_owned() })
        }
        "helpers" => {
            let resource = rest.strip_suffix("_helper.rb").filter(|r| *r != "application")?;
            Some(RailsFile::Helper { root, resource: resource.to_owned() })
        }
        "views" => {
            let (resource, file) = rest.rsplit_once('/')?;
            if resource == "layouts" || resource.starts_with("layouts/") {
                return None;
            }
            Some(RailsFile::View { root, resource: resource.to_owned(), file: file.to_owned() })
        }
        _ => {
            let model = rest.strip_suffix(".rb").filter(|m| !m.starts_with("concerns/"))?;
            Some(RailsFile::Model { root, model: model.to_owned() })
        }
    }
}

static DEF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*def\s+(?:self\.)?([A-Za-z_]\w*[!?]?)").unwrap());
static CLASS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*class\s").unwrap());

/// The method whose `def` is nearest above byte `offset` (the action at the caret).
pub fn action_at(text: &str, offset: usize) -> Option<String> {
    for line in text[..offset.min(text.len())].split('\n').rev() {
        if let Some(m) = DEF.captures(line) {
            return Some(m[1].to_owned());
        }
        if CLASS.is_match(line) {
            return None;
        }
    }
    None
}

/// The 0-based line of `def name` in `text`.
pub fn def_line(text: &str, name: &str) -> Option<u32> {
    text.split('\n').position(|l| DEF.captures(l).is_some_and(|m| &m[1] == name)).map(|i| i as u32)
}

/// The files (not folders) of `dir`, sorted; `None` when it doesn't exist.
fn list(dir: &str) -> Option<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| !e.path().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Some(names)
}

fn target(path: String, group: Group) -> Target {
    Target { path: path.into(), group, line: None, label: None }
}

fn views(root: &str, resource: &str, action: Option<&str>) -> Vec<Target> {
    let dir = format!("{root}/app/views/{resource}");
    let names = list(&dir).unwrap_or_default();
    names
        .into_iter()
        .filter(|n| action.is_none_or(|a| n.starts_with(&format!("{a}."))))
        .map(|n| target(format!("{dir}/{n}"), Group::View))
        .collect()
}

fn existing(path: String, group: Group) -> Vec<Target> {
    if Path::new(&path).is_file() { vec![target(path, group)] } else { Vec::new() }
}

fn controller(root: &str, resource: &str, action: Option<&str>) -> Vec<Target> {
    let path = format!("{root}/app/controllers/{resource}_controller.rb");
    let Ok(text) = std::fs::read_to_string(&path) else { return Vec::new() };
    let line = action.and_then(|a| def_line(&text, a));
    let name = controller_name(resource);
    let label = match (line, action) {
        (Some(_), Some(a)) => format!("{name}#{a}"),
        _ => name,
    };
    vec![Target { path: path.into(), group: Group::Controller, line, label: Some(label) }]
}

fn last_segment(resource: &str) -> &str {
    resource.rsplit('/').next().unwrap_or(resource)
}

/// The namespaces around `name`, innermost first: `shop/admin/user` → `shop/admin/`, `shop/` and the top level.
fn namespaces(name: &str) -> Vec<&str> {
    let mut all: Vec<&str> = name.match_indices('/').map(|(i, _)| &name[..=i]).rev().collect();
    all.push("");
    all
}

/// The models `resource` is named after, in its namespace and the ones around it (`Admin::UsersController` may manage
/// `Admin::User` or `User`). Rails derives the plural from the model; the way back is ambiguous.
fn models(root: &str, resource: &str) -> Vec<Target> {
    let plural = last_segment(resource);
    let named =
        |n: &String| n.strip_suffix(".rb").is_some_and(|m| m == plural || plurals(m).iter().any(|p| p == plural));
    namespaces(resource)
        .into_iter()
        .flat_map(|namespace| {
            let dir = format!("{root}/app/models/{namespace}");
            let names = list(&dir).unwrap_or_default();
            names.into_iter().filter(named).map(move |n| target(format!("{dir}{n}"), Group::Model))
        })
        .collect()
}

/// The Rails files related to `path` (`text` with the caret at byte `offset`), grouped as Rails names them.
pub fn targets(path: &Path, text: &str, offset: usize) -> Vec<Target> {
    let path = path.to_string_lossy().replace('\\', "/");
    let Some(file) = rails_file(&path) else { return Vec::new() };
    match file {
        RailsFile::Controller { root, resource } => {
            let action = action_at(text, offset);

            [
                views(&root, &resource, action.as_deref()),
                existing(format!("{root}/app/helpers/{resource}_helper.rb"), Group::Helper),
                models(&root, &resource),
            ]
            .concat()
        }
        RailsFile::View { root, resource, file } => {
            let action = (!file.starts_with('_')).then(|| file.split('.').next().unwrap_or(&file).to_owned());
            [
                controller(&root, &resource, action.as_deref()),
                existing(format!("{root}/app/helpers/{resource}_helper.rb"), Group::Helper),
            ]
            .concat()
        }
        RailsFile::Helper { root, resource } => {
            [controller(&root, &resource, None), views(&root, &resource, None)].concat()
        }
        RailsFile::Model { root, model } => {
            let names = plurals(last_segment(&model));
            let resources: Vec<String> = namespaces(&model)
                .into_iter()
                .flat_map(|namespace| names.iter().map(move |name| format!("{namespace}{name}")))
                .collect();
            // A module may prefix its tables with its name: `Admin::User` is in `admin_users` or `users`.
            let tables: Vec<String> = resources.iter().map(|t| regex::escape(&t.replace('/', "_"))).collect();
            let migration = Regex::new(&format!(r"^\d+_\w*(?:create|to)_(?:{})\.rb$", tables.join("|"))).unwrap();
            let migrations = list(&format!("{root}/db/migrate"))
                .unwrap_or_default()
                .into_iter()
                .filter(|n| migration.is_match(n))
                .map(|n| target(format!("{root}/db/migrate/{n}"), Group::Migration));
            resources.iter().flat_map(|r| controller(&root, r, None)).chain(migrations).collect()
        }
    }
}

/// A reference Go to Declaration resolves by Rails conventions; `from..to` is the name's byte range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reference {
    Method {
        name: String,
        from: usize,
        to: usize,
    },
    /// `resources` are the names its controller may have.
    Action {
        resources: Vec<String>,
        action: Option<String>,
        from: usize,
        to: usize,
    },
}

static CALLBACK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:(?:prepend|append|skip)_)?(?:before|after|around)_[a-z_]+\b|^\s*(?:helper_method|validate|rescue_from|after_commit|after_rollback)\b").unwrap()
});
static SYMBOL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^\w:]):([A-Za-z_]\w*[!?]?)").unwrap());
/// `if: :a`, `:unless => :a`, `if: [:a, :b]`; the call may have started on a line above.
static CONDITION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(^|[^\w:.@$])(?:(?:if|unless):|:(?:if|unless)\s*=>)\s*(?::[A-Za-z_]\w*[!?]?|\[\s*:[A-Za-z_]\w*[!?]?(?:\s*,\s*:[A-Za-z_]\w*[!?]?)*)",
    )
    .unwrap()
});
static ACTION_STRING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(["'])((?:[a-z0-9_]+/)*[a-z0-9_]+)#([a-z_]\w*[!?]?)["']"#).unwrap());
static RESOURCES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(resources?)\s+((?::[a-z_]\w*\s*,\s*)*:[a-z_]\w*)").unwrap());
static RESOURCE_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r":([a-z_]\w*)").unwrap());

static NAMESPACE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*(?:namespace\s*\(?\s*[:"']([a-z_]\w*)|scope\b.*\bmodule:\s*[:"']([a-z_][\w/]*))"#).unwrap()
});

/// The controller folder the `namespace :admin` and `scope module: :admin` blocks around byte `line_start` of a
/// routes file give (`admin/`), read from their indentation.
fn namespace_at(text: &str, line_start: usize) -> String {
    let indent = |l: &str| l.len() - l.trim_start().len();
    let mut open: Vec<(usize, String)> = Vec::new();
    let pop_to = |open: &mut Vec<(usize, String)>, i: usize| {
        while open.last().is_some_and(|(at, _)| *at >= i) {
            open.pop();
        }
    };
    for line in text[..line_start].lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('#') {
            continue;
        }
        pop_to(&mut open, indent(line));
        if let Some(m) = NAMESPACE.captures(line).filter(|_| t.ends_with(" do") || t.contains(" do |")) {
            let name = m.get(1).or(m.get(2)).map_or("", |g| g.as_str());
            open.push((indent(line), name.to_owned()));
        }
    }
    let line = text[line_start..].lines().next().unwrap_or("");
    pop_to(&mut open, indent(line));
    open.iter().map(|(_, n)| format!("{n}/")).collect()
}

/// The Rails reference at byte `offset`: in `config/routes*.rb` (`routes`) a controller action, inside its
/// `namespace` blocks, else the method symbol of a callback or of an `if:` or `unless:`.
pub fn reference_at(text: &str, offset: usize, routes: bool) -> Option<Reference> {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let line = &text[start..end];
    let col = offset - start;
    if routes {
        let namespace = namespace_at(text, start);
        for m in ACTION_STRING.captures_iter(line) {
            let whole = m.get(0)?;
            // The quotes must match (the regex allows `"…'`).
            if m[1] != line[whole.end() - 1..whole.end()] {
                continue;
            }
            if col > whole.start() && col < whole.end() - 1 {
                return Some(Reference::Action {
                    resources: vec![format!("{namespace}{}", &m[2])],
                    action: Some(m[3].to_owned()),
                    from: start + whole.start() + 1,
                    to: start + whole.end() - 1,
                });
            }
        }
        let r = RESOURCES.captures(line)?;
        let names = r.get(2)?;
        for s in RESOURCE_NAME.captures_iter(names.as_str()) {
            let sym = s.get(0)?;
            let from = names.start() + sym.start();
            if col >= from && col < from + sym.len() {
                let names = if &r[1] == "resource" { plurals(&s[1]) } else { vec![s[1].to_owned()] };
                return Some(Reference::Action {
                    resources: names.iter().map(|name| format!("{namespace}{name}")).collect(),
                    action: None,
                    from: start + from + 1,
                    to: start + from + sym.len(),
                });
            }
        }
        return None;
    }
    let callback = CALLBACK.is_match(line);
    let in_condition =
        |at: usize| CONDITION.captures_iter(line).any(|m| m.get(1).unwrap().end() < at && at < m.get(0).unwrap().end());
    for m in SYMBOL.captures_iter(line) {
        let (whole, lead) = (m.get(0)?, m.get(1)?);
        let at = whole.start() + lead.len();
        if col >= at && col < whole.end() && (callback || in_condition(at)) {
            return Some(Reference::Method { name: m[2].to_owned(), from: start + at + 1, to: start + whole.end() });
        }
    }
    None
}

/// `config/routes.rb` or a file of `config/routes/`.
pub fn is_routes(path: &Path) -> Option<PathBuf> {
    let s = path.to_string_lossy().replace('\\', "/");
    static ROUTES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/config/routes(?:/[^/]+)?\.rb$").unwrap());
    ROUTES.find(&s).map(|m| PathBuf::from(&s[..m.start()]))
}

/// Where Go to Declaration on `reference` in `path` (`text`) goes: the files and the 0-based lines, with a label.
pub fn declarations(path: &Path, text: &str, reference: &Reference) -> Vec<(PathBuf, u32, String)> {
    match reference {
        Reference::Method { name, .. } => method(path, text, name).into_iter().collect(),
        Reference::Action { resources, action, .. } => {
            let Some(root) = is_routes(path) else { return Vec::new() };
            resources.iter().filter_map(|r| routed(&root, r, action.as_deref())).collect()
        }
    }
}

fn method(path: &Path, text: &str, name: &str) -> Option<(PathBuf, u32, String)> {
    if let Some(line) = def_line(text, name) {
        return Some((path.to_path_buf(), line, name.to_owned()));
    }
    let s = path.to_string_lossy().replace('\\', "/");
    static APP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(.*)/app/(controllers|models)/").unwrap());
    let m = APP.captures(&s)?;
    let base = match &m[2] {
        "models" => format!("{}/app/models/application_record.rb", &m[1]),
        _ => format!("{}/app/controllers/application_controller.rb", &m[1]),
    };
    let base_text = std::fs::read_to_string(&base).ok()?;
    Some((base.into(), def_line(&base_text, name)?, name.to_owned()))
}

/// The controller of `resource`, at `action` when the route names one.
fn routed(root: &Path, resource: &str, action: Option<&str>) -> Option<(PathBuf, u32, String)> {
    let controller = root.join(format!("app/controllers/{resource}_controller.rb"));
    let text = std::fs::read_to_string(&controller).ok()?;
    let name = controller_name(resource);
    match action {
        Some(a) => Some((controller, def_line(&text, a)?, format!("{name}#{a}"))),
        None => Some((controller, 0, name)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONTROLLER: &str = "class Admin::UsersController < ApplicationController
  before_action :load_user

  def index
    @users = User.all
  end

  def show
  end
end
";

    fn app() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let files = [
            ("app/views/admin/users/index.html.erb", ""),
            ("app/views/admin/users/show.html.erb", ""),
            ("app/views/admin/users/_form.html.erb", ""),
            ("app/helpers/admin/users_helper.rb", ""),
            ("app/models/user.rb", ""),
            ("app/controllers/admin/users_controller.rb", CONTROLLER),
            ("app/controllers/people_controller.rb", ""),
            ("app/controllers/users_controller.rb", "class UsersController\nend\n"),
            ("db/migrate/20240101000000_create_users.rb", ""),
            ("db/migrate/20240102000000_add_email_to_users.rb", ""),
            ("db/migrate/20240103_create_posts.rb", ""),
        ];
        for (name, text) in files {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    #[test]
    fn pluralizes_as_rails_does() {
        for (singular, plural) in [
            ("user", "users"),
            ("category", "categories"),
            ("day", "days"),
            ("box", "boxes"),
            ("address", "addresses"),
            ("movie", "movies"),
            ("cache", "caches"),
            ("status", "statuses"),
            ("alias", "aliases"),
            ("bus", "buses"),
            ("analysis", "analyses"),
            ("quiz", "quizzes"),
            ("index", "indices"),
            ("medium", "media"),
            ("wife", "wives"),
            ("shelf", "shelves"),
            ("wave", "waves"),
            ("mouse", "mice"),
            ("house", "houses"),
            ("person", "people"),
            ("sales_person", "sales_people"),
            ("woman", "women"),
            ("node_child", "node_children"),
            ("news", "news"),
            ("time_series", "time_series"),
            ("equipment", "equipment"),
            ("price", "prices"),
        ] {
            assert_eq!(plurals(singular)[0], plural, "{singular}");
        }
        assert_eq!(plurals("human"), ["humen", "humans"]);
        assert_eq!(controller_name("admin/order_items"), "Admin::OrderItemsController");
    }

    /// The paths under the project that `path` leads to when the project has `files`, all empty.
    fn related(path: &str, files: &[&str]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        for name in files {
            let file = dir.path().join(name);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "").unwrap();
        }
        targets(&dir.path().join(path), "", 0)
            .iter()
            .map(|t| t.path.strip_prefix(dir.path()).unwrap().to_string_lossy().replace('\\', "/"))
            .collect()
    }

    #[test]
    fn links_controllers_and_models_with_irregular_plurals_both_ways() {
        for (resource, model) in [
            ("movies", "movie"),
            ("cookies", "cookie"),
            ("caches", "cache"),
            ("statuses", "status"),
            ("analyses", "analysis"),
            ("quizzes", "quiz"),
            ("news", "news"),
            ("series", "series"),
            ("sales_people", "sales_person"),
            ("humans", "human"),
            ("indexes", "index"),
            ("indices", "index"),
        ] {
            let controller = format!("app/controllers/{resource}_controller.rb");
            let file = format!("app/models/{model}.rb");
            let files = [controller.as_str(), &file, "app/models/application_record.rb", "app/models/other_item.rb"];
            assert_eq!(related(&controller, &files), [file.as_str()]);
            assert_eq!(related(&file, &files), [controller.as_str()]);
        }
        // A singular controller (`resource :profile, controller: "profile"`) isn't derived from the model.
        let files = ["app/controllers/profile_controller.rb", "app/models/profile.rb"];
        assert_eq!(related(files[0], &files), [files[1]]);
        assert_eq!(related(files[1], &files), Vec::<String>::new());
        // Every model the name can come from.
        let bases = ["app/models/base.rb", "app/models/basis.rb", "app/models/bases.txt"];
        assert_eq!(related("app/controllers/bases_controller.rb", &bases), bases[..2]);
        let migrations = [
            "db/migrate/1_create_indices.rb",
            "db/migrate/2_add_a_to_indexes.rb",
            "db/migrate/3_create_index.rb",
            "db/migrate/4_create_indexes_old.rb",
        ];
        assert_eq!(related("app/models/index.rb", &migrations), migrations[..2]);
    }

    #[test]
    fn related_files_are_looked_up_in_the_namespace_and_the_ones_around_it() {
        let path = "app/controllers/shop/admin/users_controller.rb";
        let (own, outer, top) = ("app/models/shop/admin/user.rb", "app/models/shop/user.rb", "app/models/user.rb");
        assert_eq!(related(path, &[top, outer, own]), [own, outer, top], "the closest first");
        assert_eq!(related(path, &[top]), [top]);
        let elsewhere = ["app/models/admin/user.rb", "app/models/shop/admin/post.rb"];
        assert_eq!(related(path, &elsewhere), Vec::<String>::new());
        assert_eq!(related("app/controllers/users_controller.rb", &[outer]), Vec::<String>::new());

        let controllers = [path, "app/controllers/shop/users_controller.rb", "app/controllers/users_controller.rb"];
        assert_eq!(related(own, &controllers), controllers);
        assert_eq!(related(own, &["app/controllers/admin/users_controller.rb"]), Vec::<String>::new());

        let migrations = [
            "db/migrate/1_create_shop_admin_users.rb",
            "db/migrate/2_add_a_to_shop_admin_users.rb",
            "db/migrate/3_create_shop_users.rb",
            "db/migrate/4_create_users.rb",
        ];
        assert_eq!(related(own, &migrations), migrations);
        assert_eq!(related(own, &["db/migrate/5_create_admin_users.rb"]), Vec::<String>::new());
        assert_eq!(related(top, &migrations[..3]), Vec::<String>::new());
    }

    #[test]
    fn a_singular_resource_leads_to_the_controller_with_either_plural() {
        let dir = tempfile::tempdir().unwrap();
        let controllers = dir.path().join("app/controllers");
        std::fs::create_dir_all(&controllers).unwrap();
        for name in ["humans", "statuses", "saves", "safes"] {
            std::fs::write(controllers.join(format!("{name}_controller.rb")), "").unwrap();
        }
        let labels = |route: &str| -> Vec<String> {
            let reference = reference_at(route, route.len() - 2, true).unwrap();
            declarations(&dir.path().join("config/routes.rb"), route, &reference).into_iter().map(|d| d.2).collect()
        };
        assert_eq!(labels("resource :human"), ["HumansController"]);
        assert_eq!(labels("resource :status"), ["StatusesController"]);
        assert_eq!(labels("resource :safe"), ["SavesController", "SafesController"]);
        assert_eq!(labels("resource :user"), Vec::<String>::new());
    }

    #[test]
    fn classifies_files_under_app() {
        assert_eq!(
            rails_file("/app/app/controllers/admin/users_controller.rb"),
            Some(RailsFile::Controller { root: "/app".into(), resource: "admin/users".into() })
        );
        assert!(
            matches!(rails_file("/app/app/views/users/index.html.erb"), Some(RailsFile::View { file, .. }) if file == "index.html.erb")
        );
        assert_eq!(rails_file("/app/app/views/layouts/application.html.erb"), None);
        assert_eq!(rails_file("/app/app/controllers/application_controller.rb"), None);
        assert_eq!(rails_file("/app/app/models/concerns/taggable.rb"), None);
        assert_eq!(rails_file("/app/lib/tasks/x.rb"), None);
    }

    #[test]
    fn finds_the_action_at_the_caret() {
        assert_eq!(action_at(CONTROLLER, CONTROLLER.find("User.all").unwrap()).as_deref(), Some("index"));
        assert_eq!(action_at(CONTROLLER, CONTROLLER.find("before_action").unwrap()), None);
    }

    #[test]
    fn goes_from_an_action_to_its_views_and_from_a_controller_to_all_of_them_its_helper_and_model() {
        let dir = app();
        let root = dir.path();
        let path = root.join("app/controllers/admin/users_controller.rb");
        let at = CONTROLLER.find("User.all").unwrap();
        let found = targets(&path, CONTROLLER, at);
        let want = [
            ("app/views/admin/users/index.html.erb", Group::View),
            ("app/helpers/admin/users_helper.rb", Group::Helper),
            ("app/models/user.rb", Group::Model),
        ];
        assert_eq!(found, want.map(|(p, g)| target(root.join(p).to_string_lossy().into_owned(), g)));
        let all = targets(&path, CONTROLLER, 0);
        let views: Vec<String> = all
            .iter()
            .filter(|t| t.group == Group::View)
            .map(|t| t.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(views, ["_form.html.erb", "index.html.erb", "show.html.erb"]);
    }

    #[test]
    fn goes_from_a_view_to_its_action() {
        let dir = app();
        let root = dir.path();
        let found = targets(&root.join("app/views/admin/users/show.html.erb"), "", 0);
        assert_eq!(
            found[0],
            Target {
                path: root.join("app/controllers/admin/users_controller.rb"),
                group: Group::Controller,
                line: Some(7),
                label: Some("Admin::UsersController#show".into()),
            }
        );
        let partial = targets(&root.join("app/views/admin/users/_form.html.erb"), "", 0);
        assert_eq!((partial[0].line, partial[0].label.as_deref()), (None, Some("Admin::UsersController")));
    }

    #[test]
    fn goes_from_a_model_to_its_controller_and_migrations() {
        let dir = app();
        let found = targets(&dir.path().join("app/models/user.rb"), "", 0);
        let names: Vec<(Group, String)> =
            found.iter().map(|t| (t.group, t.path.file_name().unwrap().to_string_lossy().into_owned())).collect();
        assert_eq!(
            names,
            [
                (Group::Controller, "users_controller.rb".to_owned()),
                (Group::Migration, "20240101000000_create_users.rb".to_owned()),
                (Group::Migration, "20240102000000_add_email_to_users.rb".to_owned()),
            ]
        );
    }

    fn at(text: &str, routes: bool) -> Option<Reference> {
        let offset = text.find('|').unwrap();
        reference_at(&text.replace('|', ""), offset, routes)
    }

    fn name(r: Option<Reference>) -> Option<String> {
        match r? {
            Reference::Method { name, .. } => Some(name),
            Reference::Action { resources, action, .. } => {
                Some(format!("{}#{}", resources.join("|"), action.unwrap_or_default()))
            }
        }
    }

    #[test]
    fn reads_method_symbols_in_callbacks() {
        assert_eq!(
            at("  before_action :load_|user, only: [:show]", false),
            Some(Reference::Method { name: "load_user".into(), from: 17, to: 26 })
        );
        assert_eq!(name(at("  before_action :load_user, if: :ad|min?", false)).as_deref(), Some("admin?"));
        assert_eq!(name(at("  skip_before_action :auth|enticate!", false)).as_deref(), Some("authenticate!"));
        assert_eq!(name(at("  helper_method :current|_user", false)).as_deref(), Some("current_user"));
        assert_eq!(name(at("  validate :email_|format", false)).as_deref(), Some("email_format"));
        assert_eq!(at("  has_many :po|sts", false), None);
        assert_eq!(at("  before_action Foo::Ba|r", false), None);
    }

    #[test]
    fn reads_method_symbols_in_the_conditions_of_any_call() {
        for (text, want) in [
            ("  validates :name, presence: true, if: :ad|min?", Some("admin?")),
            ("  validates_length_of :name, unless: :dr|aft?, maximum: 5", Some("draft?")),
            ("  validates :name, :if => :ad|min?", Some("admin?")),
            ("  validates :name, if: [:admin?, :act|ive?]", Some("active?")),
            ("  validates :name, presence: { if: :ad|min? }", Some("admin?")),
            ("  validates :name,\n            presence: true,\n            if: :ad|min?", Some("admin?")),
            ("  before_action :load_user,\n                unless: :gu|est?", Some("guest?")),
            ("  validates :na|me, if: :admin?", None),
            ("  validates :name, if: :admin?, on: :cre|ate", None),
            ("  validates :name, if: :admin?, :o|n => :create", None),
            ("  validates :name, :i|f => :admin?", None),
            ("  validates :name, only_if: :ad|min?", None),
            ("  validates :name, if: -> { role == :ad|min }", None),
            ("  return :ad|min if admin?", None),
            ("  validates :name, if: Foo::Ba|r", None),
        ] {
            assert_eq!(name(at(text, false)).as_deref(), want, "{text}");
        }
        assert_eq!(
            at("  validates :name, presence: true, if: :ad|min?", false),
            Some(Reference::Method { name: "admin?".into(), from: 40, to: 46 })
        );
    }

    #[test]
    fn reads_controller_actions_in_routes() {
        assert_eq!(name(at("  get \"login\", to: \"sess|ions#new\"", true)).as_deref(), Some("sessions#new"));
        assert_eq!(name(at("  get '/x' => 'admin/rep|orts#index'", true)).as_deref(), Some("admin/reports#index"));
        assert_eq!(name(at("  resources :pho|tos", true)).as_deref(), Some("photos#"));
        assert_eq!(name(at("  resources :users, :pos|ts", true)).as_deref(), Some("posts#"));
        assert_eq!(name(at("  resource :prof|ile", true)).as_deref(), Some("profiles#"));
        assert_eq!(name(at("  resource :hum|an", true)).as_deref(), Some("humen|humans#"));
        assert_eq!(name(at("  root 'pages#ho|me'", true)).as_deref(), Some("pages#home"));
        assert_eq!(at("  mount Sidekiq::W|eb", true), None);
    }

    #[test]
    fn routes_inside_namespace_blocks_name_their_controllers_folder() {
        let routes = "Rails.application.routes.draw do\n  namespace :admin do\n    resources :us|ers\n    \
                      get \"stats\", to: \"rep|orts#index\"\n    scope module: :v1 do\n      resources :to|kens\n    end\n  \
                      end\n  resources :pho|tos\nend\n";
        let marks: Vec<usize> = routes.match_indices('|').map(|(i, _)| i).collect();
        let text = routes.replace('|', "");
        let names: Vec<String> =
            marks.iter().enumerate().map(|(n, at)| name(reference_at(&text, at - n, true)).unwrap()).collect();
        assert_eq!(names, ["admin/users#", "admin/reports#index", "admin/v1/tokens#", "photos#"]);
    }

    #[test]
    fn routes_and_callbacks_lead_to_the_methods() {
        let dir = app();
        let root = dir.path();
        std::fs::write(
            root.join("app/controllers/application_controller.rb"),
            "class ApplicationController\n  def load_user\n  end\nend\n",
        )
        .unwrap();
        let routes = root.join("config/routes.rb");
        let text = "Rails.application.routes.draw do\n  get \"users/:id\", to: \"admin/users#show\"\nend\n";
        let reference = reference_at(text, text.find("#show").unwrap(), true).unwrap();
        let (path, line, label) = declarations(&routes, text, &reference).remove(0);
        assert_eq!(
            (path, line, label.as_str()),
            (root.join("app/controllers/admin/users_controller.rb"), 7, "Admin::UsersController#show")
        );
        let controller = root.join("app/controllers/admin/users_controller.rb");
        let reference = reference_at(CONTROLLER, CONTROLLER.find(":load_user").unwrap() + 2, false).unwrap();
        let (path, line, _) = declarations(&controller, CONTROLLER, &reference).remove(0);
        assert_eq!((path, line), (root.join("app/controllers/application_controller.rb"), 1), "from the base class");
    }
}
