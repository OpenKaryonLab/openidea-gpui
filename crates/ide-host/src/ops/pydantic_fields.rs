//! The fields a pydantic model declares, own and inherited through the project's imports, for
//! the names `@field_validator("…")` lists: Go to Declaration, completion, and the warning for a
//! name no field has. Nothing is imported or run; a model whose bases cannot all be followed to
//! `pydantic.BaseModel` is never reported on.

use super::pytest_fixtures::{import_file, import_search};
use crate::Project;
use ide_core::{Diagnostic, IpcPath, LanguageId, Location, Pos, Range, Severity};
use ide_language::{PydanticClass, PydanticLookup, PydanticModule, Syntax};
use serde::{Deserialize, Serialize};
use specta::Type;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::SystemTime;

/// Bases followed from a class before the chain counts as unknown.
const MAX_DEPTH: usize = 24;
/// Imports followed to find where a name is defined.
const MAX_REEXPORTS: usize = 6;

#[derive(Clone, Debug, Default, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PydanticFieldAt {
    /// The field name in the `field_validator` string at the position, and its declaration.
    pub reference: Option<PydanticFieldReference>,
    /// In such a string: the fields of the model, its own first.
    pub completions: Option<Vec<PydanticFieldItem>>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PydanticFieldReference {
    pub name: String,
    pub range: Range,
    /// None when no class of the chain declares it.
    pub definition: Option<Location>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PydanticFieldItem {
    pub name: String,
    /// The file declaring it.
    pub path: IpcPath,
    /// The class declaring it.
    pub class: String,
}

fn python() -> LanguageId {
    LanguageId::new("python")
}

struct Field {
    name: String,
    path: PathBuf,
    selection: Range,
    class: String,
}

/// What the chain of a class declares.
#[derive(Default)]
struct Fields {
    /// Nearest class first, one per name.
    list: Vec<Field>,
    /// Every base was followed to the end.
    complete: bool,
    /// The chain reaches `pydantic.BaseModel` (or `BaseSettings`).
    model: bool,
}

impl Fields {
    fn has(&self, name: &str) -> bool {
        self.list.iter().any(|f| f.name == name)
    }
}

struct Resolver<'a> {
    project: &'a Project,
    syntax: &'a Syntax,
    search: Vec<PathBuf>,
    seen: Vec<(PathBuf, String)>,
    out: Fields,
}

enum Located {
    /// `pydantic.BaseModel` itself.
    Root,
    /// A base that adds no fields (`Generic`, `ABC`).
    Neutral,
    Class(PathBuf, Arc<PydanticModule>, usize),
}

impl<'a> Resolver<'a> {
    fn new(project: &'a Project, syntax: &'a Syntax, search: Vec<PathBuf>) -> Self {
        let out = Fields { complete: true, ..Default::default() };
        Self { project, syntax, search, seen: Vec::new(), out }
    }

    /// The fields of `class`, defined in the file `path` that `module` was read from.
    fn resolve(mut self, path: &Path, module: &PydanticModule, class: &PydanticClass) -> Fields {
        self.collect(path, module, class, 0);
        self.out
    }

    fn collect(&mut self, path: &Path, module: &PydanticModule, class: &PydanticClass, depth: usize) {
        let key = (path.to_path_buf(), class.name.clone());
        if self.seen.contains(&key) {
            return;
        }
        if depth > MAX_DEPTH {
            self.out.complete = false;
            return;
        }
        self.seen.push(key);
        self.out.complete &= !class.opaque;
        for f in &class.fields {
            if !self.out.has(&f.name) {
                self.out.list.push(Field {
                    name: f.name.clone(),
                    path: path.to_path_buf(),
                    selection: f.selection,
                    class: class.name.clone(),
                });
            }
        }
        for base in &class.bases {
            self.follow(path, module, base, depth);
        }
    }

    fn follow(&mut self, path: &Path, module: &PydanticModule, base: &str, depth: usize) {
        match module.lookup(base) {
            PydanticLookup::Ambiguous => self.out.complete = false,
            PydanticLookup::Unbound => match module.class_named(base).filter(|_| !base.contains('.')) {
                Some(class) => self.collect(path, module, class, depth + 1),
                None if base == "object" => {}
                None => self.out.complete = false,
            },
            PydanticLookup::Found { module: from, name } => match self.locate(path, &from, &name, 0) {
                Some(Located::Root) => self.out.model = true,
                Some(Located::Neutral) => {}
                Some(Located::Class(file, found, at)) => self.collect(&file, &found, &found.classes[at], depth + 1),
                None => self.out.complete = false,
            },
        }
    }

    /// The class `name` of `module` imported from the file `from`, following what a package's
    /// `__init__` re-exports.
    fn locate(&self, from: &Path, module: &str, name: &str, hops: usize) -> Option<Located> {
        if is_root(module, name) {
            return Some(Located::Root);
        }
        if is_neutral(module, name) {
            return Some(Located::Neutral);
        }
        let file = import_file(module, from, &self.search)?;
        let found = models_of(self.project, self.syntax, &file)?;
        if let Some(at) = found.classes.iter().position(|c| c.name == name) {
            found.class_named(name)?;
            if is_root_file(&file, name) {
                return Some(Located::Root);
            }
            return Some(Located::Class(file, found, at));
        }
        match found.lookup(name) {
            PydanticLookup::Found { module, name } if hops < MAX_REEXPORTS => {
                self.locate(&file, &module, &name, hops + 1)
            }
            _ => None,
        }
    }
}

fn is_root(module: &str, name: &str) -> bool {
    matches!(
        (module, name),
        ("pydantic" | "pydantic.main", "BaseModel") | ("pydantic_settings" | "pydantic_settings.main", "BaseSettings")
    )
}

/// pydantic's own definition, reached through a relative import inside the package.
fn is_root_file(file: &Path, name: &str) -> bool {
    (name == "BaseModel" && file.ends_with("pydantic/main.py"))
        || (name == "BaseSettings" && file.ends_with("pydantic_settings/main.py"))
}

fn is_neutral(module: &str, name: &str) -> bool {
    matches!((module, name), ("typing" | "typing_extensions", "Generic") | ("abc", "ABC"))
}

/// The classes of a file: from its open editor, else from disk, parsed once per modification.
type Cached = (SystemTime, u64, Arc<PydanticModule>);

fn models_of(project: &Project, syntax: &Syntax, path: &Path) -> Option<Arc<PydanticModule>> {
    if let Some(text) = project.documents.text_of(path) {
        return Some(Arc::new(syntax.pydantic_module(&python(), &text)));
    }
    static CACHE: LazyLock<Mutex<HashMap<PathBuf, Cached>>> = LazyLock::new(Default::default);
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
    if meta.len() > project.documents.max_code_insight_bytes() {
        return None;
    }
    let stamp = (meta.modified().ok()?, meta.len());
    if let Some((time, len, m)) = CACHE.lock().ok()?.get(path)
        && (*time, *len) == stamp
    {
        return Some(m.clone());
    }
    let text = std::fs::read_to_string(path).ok()?;
    let module = Arc::new(syntax.pydantic_module(&python(), &ide_text::normalize_line_endings(&text)));
    CACHE.lock().ok()?.insert(path.to_path_buf(), (stamp.0, stamp.1, module.clone()));
    Some(module)
}

/// The field named at `pos` of the Python document `path` / `text`, and the fields to complete, when `pos` is in
/// the string of a `field_validator`.
pub(crate) fn field_at(project: &Project, syntax: &Syntax, path: &Path, text: &str, pos: Pos) -> PydanticFieldAt {
    let own = syntax.pydantic_module(&python(), text);
    let Some((class, arg)) = own.slot_at(pos) else { return PydanticFieldAt::default() };
    let fields = Resolver::new(project, syntax, import_search(project)).resolve(path, &own, class);
    let name = arg.name.clone().unwrap_or_default();
    let reference = (!name.is_empty() && name != "*").then(|| PydanticFieldReference {
        definition: fields.list.iter().find(|f| f.name == name).map(|f| Location {
            path: IpcPath::from(f.path.clone()),
            range: f.selection,
            uri: None,
        }),
        name,
        range: arg.range,
    });
    let item = |f: &Field| PydanticFieldItem {
        name: f.name.clone(),
        path: IpcPath::from(f.path.clone()),
        class: f.class.clone(),
    };
    let completions = fields.list.iter().map(item).collect();
    PydanticFieldAt { reference, completions: Some(completions) }
}

/// A warning for each name a `field_validator` of the document lists that no field of its model
/// declares, where the whole chain of the model is known.
pub(crate) fn check(project: &Project, syntax: &Syntax, path: &Path, text: &str) -> Vec<Diagnostic> {
    let own = syntax.pydantic_module(&python(), text);
    let mut out = Vec::new();
    let search = import_search(project);
    for class in &own.classes {
        let checked = || class.validators.iter().filter(|v| !v.unchecked);
        if own.class_named(&class.name).is_none() || checked().next().is_none() {
            continue;
        }
        let fields = Resolver::new(project, syntax, search.clone()).resolve(path, &own, class);
        if !fields.complete || !fields.model {
            continue;
        }
        let missing = checked().flat_map(|v| &v.args).filter_map(|arg| {
            let name = arg.name.as_deref().filter(|n| !n.is_empty() && *n != "*")?;
            (!fields.has(name)).then(|| (name, arg.range))
        });
        out.extend(missing.map(|(name, range)| Diagnostic {
            range,
            severity: Severity::Warning,
            message: format!("Field '{name}' is not declared in '{}'", class.name),
            source: Some("pydantic".into()),
            code: None,
            unnecessary: false,
            deprecated: false,
            server: None,
        }));
    }
    out
}
