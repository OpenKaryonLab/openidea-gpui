//! The fields a pydantic model declares, own and inherited through the project's imports, for
//! the names `@field_validator("…")` lists: Go to Declaration, completion, and the warning for a
//! name no field has. Nothing is imported or run; a model whose bases cannot all be followed to
//! `pydantic.BaseModel` is never reported on.

use super::pytest_fixtures::{import_file, import_search};
use crate::Project;
use ide_core::{Diagnostic, IpcPath, LanguageId, Location, Pos, Range, Severity};
use ide_language::{PydanticLookup, PydanticModule, Syntax};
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

/// A class: the file it is in, what was read of the file, and its place there.
type Entry = (PathBuf, Arc<PydanticModule>, usize);

fn key(entry: &Entry) -> (&Path, &str) {
    (&entry.0, &entry.1.classes[entry.2].name)
}

struct Resolver<'a> {
    project: &'a Project,
    syntax: &'a Syntax,
    search: Vec<PathBuf>,
    /// The classes being linearized, to break cycles.
    stack: Vec<(PathBuf, String)>,
    out: Fields,
}

enum Located {
    /// `pydantic.BaseModel` itself.
    Root,
    /// A base that adds no fields (`Generic`, `ABC`).
    Neutral,
    Class(Entry),
}

impl<'a> Resolver<'a> {
    fn new(project: &'a Project, syntax: &'a Syntax, search: Vec<PathBuf>) -> Self {
        let out = Fields { complete: true, ..Default::default() };
        Self { project, syntax, search, stack: Vec::new(), out }
    }

    /// The fields of `class` of `module`, read from the file `path`: its own, then those of its bases in
    /// Python's method resolution order.
    fn resolve(mut self, path: &Path, module: &Arc<PydanticModule>, class: usize) -> Fields {
        for (file, found, at) in self.linearize((path.to_path_buf(), module.clone(), class), 0) {
            let class = &found.classes[at];
            for f in &class.fields {
                if !self.out.has(&f.name) {
                    let (name, selection) = (f.name.clone(), f.selection);
                    self.out.list.push(Field { name, path: file.clone(), selection, class: class.name.clone() });
                }
            }
        }
        self.out
    }

    /// `entry` and its bases, nearest first (C3); where Python would refuse the bases, depth first.
    fn linearize(&mut self, entry: Entry, depth: usize) -> Vec<Entry> {
        let class = &entry.1.classes[entry.2];
        let id = (entry.0.clone(), class.name.clone());
        if depth > MAX_DEPTH || self.stack.contains(&id) {
            self.out.complete = false;
            return Vec::new();
        }
        self.out.complete &= !class.opaque;
        self.stack.push(id);
        let mut parents: Vec<Vec<Entry>> = Vec::new();
        for base in &class.bases {
            match self.base(&entry.0, &entry.1, base) {
                Some(Located::Root) => self.out.model = true,
                Some(Located::Neutral) => {}
                Some(Located::Class(found)) => parents.push(self.linearize(found, depth + 1)),
                None => self.out.complete = false,
            }
        }
        self.stack.pop();
        let direct: Vec<Entry> = parents.iter().filter_map(|p| p.first().cloned()).collect();
        let mut lists = parents.clone();
        lists.push(direct);
        let rest = merge(lists).unwrap_or_else(|| {
            let mut all: Vec<Entry> = Vec::new();
            for e in parents.into_iter().flatten() {
                if !all.iter().any(|a| key(a) == key(&e)) {
                    all.push(e);
                }
            }
            all
        });
        std::iter::once(entry).chain(rest).collect()
    }

    fn base(&self, path: &Path, module: &Arc<PydanticModule>, base: &str) -> Option<Located> {
        match module.lookup(base) {
            PydanticLookup::Ambiguous => None,
            PydanticLookup::Unbound => match module.class_index(base).filter(|_| !base.contains('.')) {
                Some(at) => Some(Located::Class((path.to_path_buf(), module.clone(), at))),
                None => (base == "object").then_some(Located::Neutral),
            },
            PydanticLookup::Found { module: from, name } => self.locate(path, &from, &name, 0),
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
        let file = import_target(module, from, &self.search)?;
        let found = models_of(self.project, self.syntax, &file)?;
        if found.classes.iter().any(|c| c.name == name) {
            let at = found.class_index(name)?;
            if is_root_file(&file, name) {
                return Some(Located::Root);
            }
            return Some(Located::Class((file, found, at)));
        }
        match found.lookup(name) {
            PydanticLookup::Found { module, name } if hops < MAX_REEXPORTS => {
                self.locate(&file, &module, &name, hops + 1)
            }
            _ => None,
        }
    }
}

/// C3 merge of the linearizations of the bases and the list of the bases themselves.
fn merge(mut lists: Vec<Vec<Entry>>) -> Option<Vec<Entry>> {
    let mut out = Vec::new();
    loop {
        lists.retain(|l| !l.is_empty());
        if lists.is_empty() {
            return Some(out);
        }
        let head = lists
            .iter()
            .map(|l| &l[0])
            .find(|h| !lists.iter().any(|l| l[1..].iter().any(|e| key(e) == key(h))))?
            .clone();
        for l in &mut lists {
            if key(&l[0]) == key(&head) {
                l.remove(0);
            }
        }
        out.push(head);
    }
}

/// The file of `module` as imported from the file `from`. A relative import counts from the folder; an absolute
/// one from the import root holding `from`, else from the only root that has it.
fn import_target(module: &str, from: &Path, search: &[PathBuf]) -> Option<PathBuf> {
    if module.starts_with('.') {
        return import_file(module, from, search);
    }
    let own = search.iter().filter(|r| from.starts_with(r)).max_by_key(|r| r.components().count());
    if let Some(file) = own.and_then(|root| import_file(module, from, std::slice::from_ref(root))) {
        return Some(file);
    }
    let in_root = |r: &PathBuf| import_file(module, from, std::slice::from_ref(r));
    let mut found: Vec<PathBuf> = search.iter().filter_map(in_root).collect();
    found.dedup();
    (found.len() == 1).then(|| found.remove(0))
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
    let own = Arc::new(syntax.pydantic_module(&python(), text));
    let Some((class, arg)) = own.slot_at(pos) else { return PydanticFieldAt::default() };
    let Some(at) = own.class_index(&class.name) else { return PydanticFieldAt::default() };
    let fields = Resolver::new(project, syntax, import_search(project)).resolve(path, &own, at);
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
    if !text.contains("field_validator") {
        return Vec::new();
    }
    let own = Arc::new(syntax.pydantic_module(&python(), text));
    let mut out = Vec::new();
    let mut search = None;
    for class in &own.classes {
        let checked = || class.validators.iter().filter(|v| !v.unchecked);
        let Some(at) = own.class_index(&class.name).filter(|_| checked().next().is_some()) else { continue };
        let search = search.get_or_insert_with(|| import_search(project)).clone();
        let fields = Resolver::new(project, syntax, search).resolve(path, &own, at);
        if !fields.complete || !fields.model {
            continue;
        }
        let missing = checked().flat_map(|v| &v.args).filter_map(|arg| {
            let name = arg.name.as_deref().filter(|n| !n.is_empty() && *n != "*")?;
            (!fields.has(name)).then_some((name, arg.range))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_absolute_import_prefers_the_root_of_the_importing_file_and_needs_one_other_match() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b, c) = (dir.path().join("a"), dir.path().join("b"), dir.path().join("c"));
        for root in [&a, &b] {
            std::fs::create_dir_all(root).unwrap();
            std::fs::write(root.join("m.py"), "").unwrap();
        }
        std::fs::create_dir_all(&c).unwrap();
        std::fs::write(c.join("only.py"), "").unwrap();
        let search = [a.clone(), b.clone(), c.clone()];
        assert_eq!(import_target("m", &a.join("x.py"), &search), Some(a.join("m.py")));
        assert_eq!(import_target("m", &b.join("x.py"), &search), Some(b.join("m.py")));
        assert_eq!(import_target("m", &c.join("x.py"), &search), None, "two other roots have it");
        assert_eq!(import_target("only", &a.join("x.py"), &search), Some(c.join("only.py")));
    }
}
