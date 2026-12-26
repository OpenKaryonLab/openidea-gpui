//! Live templates and postfix templates: built-in tables and expansion without the DOM.
//! The built-in tables are `data/templates.json`, the source of truth. A template expands to a snippet (`snippet.rs`): variables become tab stops,
//! repeated ones mirrors, `$END$` the final stop. User changes come from the files named in [`User::load`].

pub use crate::postfixscan::{Target, c_family, is_compound, postfix_target, text_targets, widen};
use crate::snippet::{self, Snippet};
pub use crate::varname::suggest_variable_name;
use gpui_kit::actions;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

actions!(templates, [InsertLiveTemplate, SurroundWith, SurroundWithLiveTemplate]);

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Var {
    pub name: String,
    pub expression: Option<String>,
    pub default_value: Option<String>,
    pub skip_if_defined: Option<bool>,
}

#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Live {
    pub id: String,
    pub group: String,
    pub abbrev: String,
    pub description: String,
    pub body: String,
    pub contexts: Vec<String>,
    pub variables: Vec<Var>,
    pub enabled: Option<bool>,
    pub scope: Option<String>,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Postfix {
    pub id: String,
    pub key: String,
    pub description: String,
    pub langs: Vec<String>,
    pub body: String,
    pub variables: Vec<Var>,
    pub statement: bool,
    pub wrap_compound: bool,
    /// Offered only for expressions of these kinds (`postfixtypes::KINDS`); any when empty.
    pub expression_types: Vec<String>,
    /// The built-in this one is a copy of.
    pub source_id: String,
}

/// A postfix template the user added in Settings, for the languages of one of [`POSTFIX_GROUPS`].
#[derive(Deserialize, Serialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CustomPostfix {
    /// `custom.<group>.<unique>`.
    pub id: String,
    pub group: String,
    pub key: String,
    pub description: String,
    pub body: String,
    pub variables: Vec<Var>,
    pub statement: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub expression_types: Vec<String>,
    /// The built-in it was made from, whose generated values it keeps (Go's error checks).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub source_id: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub wrap_compound: bool,
}

impl CustomPostfix {
    /// A built-in as the start of a template of the user.
    pub fn copy_of(t: &Postfix) -> Self {
        let (key, description, body) = (t.key.clone(), t.description.clone(), t.body.clone());
        Self {
            key,
            description,
            body,
            variables: t.variables.clone(),
            statement: t.statement,
            expression_types: t.expression_types.clone(),
            source_id: t.id.clone(),
            wrap_compound: t.wrap_compound,
            ..Self::default()
        }
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Surrounder {
    pub id: String,
    pub description: String,
    pub body: String,
    pub variables: Vec<Var>,
    pub kind: String,
    /// Valid only outside any block (Ruby's `BEGIN`).
    pub top_level: bool,
}

#[derive(Deserialize)]
struct Data {
    live: Vec<Live>,
    postfix: Vec<Postfix>,
    surrounders: HashMap<String, Vec<Surrounder>>,
}

fn data() -> &'static Data {
    static DATA: OnceLock<Data> = OnceLock::new();
    DATA.get_or_init(|| serde_json::from_str(include_str!("../data/templates.json")).expect("templates.json"))
}

// ---------------------------------------------------------------------------
// User changes: the values the web keeps in localStorage (`openidea.liveTemplates.v1`, `.options.v1`,
// `openidea.postfix.v1`), read from files of the same names' shapes in the config directory.

#[derive(Deserialize, Serialize, Default, Clone)]
#[serde(default)]
struct Custom {
    templates: HashMap<String, Live>,
    deleted: Vec<String>,
}

impl Custom {
    fn parse(text: Option<&str>) -> Custom {
        text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default()
    }

    /// The file text, keys sorted so an edit changes only its own lines.
    fn text(&self) -> String {
        let templates: std::collections::BTreeMap<_, _> = self.templates.iter().collect();
        let value = serde_json::json!({ "templates": templates, "deleted": self.deleted });
        serde_json::to_string_pretty(&value).unwrap_or_default()
    }
}

/// The file Settings › Live Templates edits, in the config directory.
pub const LIVE_FILE: &str = FILES[0];

/// Settings › Live Templates: the templates of `live-templates.json` (`text`) as the editor expands them,
/// built-ins with the user's edits first, then the user's own.
pub fn listed(text: Option<&str>) -> Vec<Live> {
    User { custom: Custom::parse(text), ..User::default() }.live()
}

/// Whether `id` names a built-in template.
pub fn is_builtin(id: &str) -> bool {
    data().live.iter().any(|t| t.id == id)
}

/// `live-templates.json` with `template` stored: a new one, or the edit of the one of its id.
pub fn with_template(text: Option<&str>, template: Live) -> String {
    let mut custom = Custom::parse(text);
    custom.deleted.retain(|d| *d != template.id);
    custom.templates.insert(template.id.clone(), template);
    custom.text()
}

/// `live-templates.json` without the template `id`: a built-in is marked deleted, the user's own goes.
pub fn without_template(text: Option<&str>, id: &str) -> String {
    let mut custom = Custom::parse(text);
    custom.templates.remove(id);
    if is_builtin(id) && !custom.deleted.iter().any(|d| d == id) {
        custom.deleted.push(id.to_owned());
    }
    custom.text()
}

/// `live-templates.json` with the built-in templates as they ship: their edits and deletions dropped.
pub fn restored_builtins(text: Option<&str>) -> String {
    let mut custom = Custom::parse(text);
    custom.templates.retain(|id, _| !is_builtin(id));
    custom.deleted.clear();
    custom.text()
}

/// A new id for a template the user adds.
pub fn new_id(group: &str, abbrev: &str, taken: &[Live]) -> String {
    let base = format!("user.{}.{}", group.trim().to_lowercase().replace(' ', "-"), abbrev.trim());
    let mut id = base.clone();
    let mut n = 2;
    while taken.iter().any(|t| t.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

#[derive(Deserialize, Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Options {
    pub enabled: bool,
    pub expand_with_tab: bool,
    pub show_in_completion: bool,
    pub disabled: Vec<String>,
    /// Postfix templates the user added.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub custom: Vec<CustomPostfix>,
    /// The user's edits of built-in postfix templates, by their id.
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub overrides: std::collections::BTreeMap<String, CustomPostfix>,
}

impl Options {
    /// The options in the text of `postfix-templates.json`.
    pub fn parse(text: Option<&str>) -> Options {
        text.and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default()
    }

    pub fn text(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn set_enabled(&mut self, id: &str, on: bool) {
        self.disabled.retain(|d| d != id);
        if !on {
            self.disabled.push(id.to_owned());
        }
    }

    /// Adds `template` with a new id when it has none, or replaces the user's template of its id; returns the id.
    pub fn store(&mut self, mut template: CustomPostfix) -> String {
        if template.id.is_empty() {
            let taken = |id: &str| self.custom.iter().any(|t| t.id == id);
            let id = |n: usize| format!("custom.{}.{}-{n}", template.group, template.key);
            template.id = (1..).map(id).find(|id| !taken(id)).unwrap_or_default();
        }
        let id = template.id.clone();
        match self.custom.iter_mut().find(|t| t.id == id) {
            Some(own) => *own = template,
            None => self.custom.push(template),
        }
        id
    }

    pub fn remove(&mut self, id: &str) {
        self.custom.retain(|t| t.id != id);
        self.disabled.retain(|d| d != id);
    }
}

impl Default for Options {
    fn default() -> Self {
        Self {
            enabled: true,
            expand_with_tab: true,
            show_in_completion: true,
            disabled: Vec::new(),
            custom: Vec::new(),
            overrides: Default::default(),
        }
    }
}

#[derive(Default, Clone)]
pub struct User {
    custom: Custom,
    pub live: Options,
    pub postfix: Options,
}

const FILES: [&str; 3] = ["live-templates.json", "live-template-options.json", "postfix-templates.json"];

impl User {
    /// `live-templates.json` (`{templates, deleted}`), `live-template-options.json` (`{expandWithTab, showInCompletion}`)
    /// and `postfix-templates.json` (`{enabled, expandWithTab, showInCompletion, disabled}`) in `config`; re-read when a
    /// file changed, nothing is held per document.
    pub fn load(config: &Path) -> std::sync::Arc<User> {
        type CachedUser = (std::path::PathBuf, [Option<SystemTime>; FILES.len()], std::sync::Arc<User>);
        static CACHE: Mutex<Option<CachedUser>> = Mutex::new(None);
        let stamp = FILES.map(|f| std::fs::metadata(config.join(f)).and_then(|m| m.modified()).ok());
        let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((dir, s, user)) = cache.as_ref()
            && dir == config
            && *s == stamp
        {
            return user.clone();
        }
        let read = |f: &str| std::fs::read_to_string(config.join(f)).ok();
        let user = std::sync::Arc::new(User {
            custom: read(FILES[0]).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
            live: read(FILES[1]).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
            postfix: read(FILES[2]).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default(),
        });
        *cache = Some((config.to_path_buf(), stamp, user.clone()));
        user
    }

    /// The web's `mergeTemplates`: built-ins without the deleted ones, edited ones replaced, then the user's own.
    fn live(&self) -> Vec<Live> {
        let deleted: HashSet<&str> = self.custom.deleted.iter().map(String::as_str).collect();
        let builtin: HashSet<&str> = data().live.iter().map(|t| t.id.as_str()).collect();
        let mut out: Vec<Live> = data()
            .live
            .iter()
            .filter(|t| !deleted.contains(t.id.as_str()))
            .map(|t| self.custom.templates.get(&t.id).unwrap_or(t).clone())
            .collect();
        let mut own: Vec<&Live> = self
            .custom
            .templates
            .values()
            .filter(|t| !builtin.contains(t.id.as_str()) && !deleted.contains(t.id.as_str()))
            .collect();
        own.sort_by(|a, b| a.id.cmp(&b.id));
        out.extend(own.into_iter().cloned());
        out
    }
}

/// What a Unity project adds to `language`'s templates: the messages of its C# scripts, the text of an assembly
/// definition or reference.
fn unity_context(language: &str, path: &Path) -> Option<&'static str> {
    let ext = path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase);
    let context = match (language, ext.as_deref()) {
        ("csharp", _) => "unity-csharp",
        ("jsonc", Some("asmdef")) => "unity-asmdef",
        ("jsonc", Some("asmref")) => "unity-asmref",
        _ => return None,
    };
    path.ancestors().skip(1).any(ide_workspace::unity::is_project).then_some(context)
}

/// The web's `applicableTemplates`; `context` is what the caret's place adds to the language.
pub fn applicable(user: &User, language: &str, path: &Path, in_code: bool, context: Option<&'static str>) -> Vec<Live> {
    let unity = unity_context(language, path);
    user.live()
        .into_iter()
        .filter(|t| {
            t.enabled != Some(false)
                && t.contexts
                    .iter()
                    .any(|c| c == "any" || c == language || [unity, context].contains(&Some(c.as_str())))
                && (in_code || t.scope.as_deref() == Some("any"))
        })
        .collect()
}

/// The file Settings › Postfix Completion edits, in the config directory.
pub const POSTFIX_FILE: &str = FILES[2];

const TS_LANGS: &[&str] = &["typescript", "typescriptreact", "javascript", "javascriptreact", "vue", "svelte"];

/// The language groups of postfix templates: the id prefix, the title and the languages.
pub const POSTFIX_GROUPS: [(&str, &str, &[&str]); 10] = [
    ("ts", "JavaScript / TypeScript", TS_LANGS),
    ("rust", "Rust", &["rust"]),
    ("py", "Python", &["python"]),
    ("go", "Go", &["go"]),
    ("zig", "Zig", &["zig"]),
    ("java", "Java", &["java"]),
    ("kt", "Kotlin", &["kotlin"]),
    ("cs", "C#", &["csharp"]),
    ("c", "C", &["c", "objective-c"]),
    ("cpp", "C++", &["cpp", "objective-cpp"]),
];

/// The built-in postfix templates of `group`.
pub fn builtin_postfix(group: &str) -> impl Iterator<Item = &'static Postfix> {
    data().postfix.iter().filter(move |t| t.id.split('.').next() == Some(group))
}

/// A usable key: what [`postfix_target`] reads after the dot.
pub fn is_postfix_key(key: &str) -> bool {
    key.starts_with(|c: char| c.is_alphabetic() || c == '_') && key.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The postfix templates for `language`: the user's first, and theirs win a key they share with a built-in.
pub fn postfix_for(user: &User, language: &str) -> Vec<Postfix> {
    let own = user.postfix.custom.iter().filter(|t| is_postfix_key(&t.key)).filter_map(|t| {
        let (.., langs) = POSTFIX_GROUPS.iter().find(|(id, ..)| *id == t.group)?;
        Some(Postfix {
            id: t.id.clone(),
            key: t.key.clone(),
            description: t.description.clone(),
            langs: langs.iter().map(|l| (*l).to_owned()).collect(),
            body: t.body.clone(),
            variables: t.variables.clone(),
            statement: t.statement,
            wrap_compound: t.wrap_compound,
            expression_types: t.expression_types.clone(),
            source_id: t.source_id.clone(),
        })
    });
    let builtin = data().postfix.iter().map(|t| match user.postfix.overrides.get(&t.id) {
        Some(edited) => Postfix {
            key: edited.key.clone(),
            description: edited.description.clone(),
            body: edited.body.clone(),
            variables: edited.variables.clone(),
            statement: edited.statement,
            expression_types: edited.expression_types.clone(),
            ..t.clone()
        },
        None => t.clone(),
    });
    let mut keys = HashSet::new();
    own.chain(builtin)
        .filter(|t| is_postfix_key(&t.key))
        .filter(|t| t.langs.iter().any(|l| l == language) && !user.postfix.disabled.contains(&t.id))
        .filter(|t| keys.insert(t.key.clone()))
        .collect()
}

// ---------------------------------------------------------------------------
// Body and expressions (live/model.ts)

#[derive(Debug, PartialEq)]
pub enum Seg {
    Text(String),
    Var(String),
    End,
    Selection,
}

pub fn parse_body(body: &str) -> Vec<Seg> {
    let chars: Vec<char> = body.chars().collect();
    let (mut out, mut text, mut i) = (Vec::new(), String::new(), 0);
    while i < chars.len() {
        let c = chars[i];
        if c != '$' {
            text.push(c);
            i += 1;
            continue;
        }
        if chars.get(i + 1) == Some(&'$') {
            text.push('$');
            i += 2;
            continue;
        }
        let close = chars[i + 1..].iter().position(|&c| c == '$').map(|p| p + i + 1);
        let name: String = close.map(|c| chars[i + 1..c].iter().collect()).unwrap_or_default();
        let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            text.push(c);
            i += 1;
            continue;
        }
        if !text.is_empty() {
            out.push(Seg::Text(std::mem::take(&mut text)));
        }
        out.push(match name.as_str() {
            "END" => Seg::End,
            "SELECTION" => Seg::Selection,
            _ => Seg::Var(name),
        });
        i = close.unwrap_or(i) + 1;
    }
    if !text.is_empty() {
        out.push(Seg::Text(text));
    }
    out
}

pub fn uses_selection(body: &str) -> bool {
    parse_body(body).contains(&Seg::Selection)
}

#[derive(Debug)]
enum Expr {
    Str(String),
    Ref(String),
    Call(String, Vec<Expr>),
}

struct P<'a> {
    s: &'a [char],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i).is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }

    fn expr(&mut self) -> Option<Expr> {
        self.ws();
        let c = *self.s.get(self.i)?;
        if c == '"' || c == '\'' {
            let mut v = String::new();
            self.i += 1;
            while self.i < self.s.len() && self.s[self.i] != c {
                if self.s[self.i] == '\\' && self.i + 1 < self.s.len() {
                    self.i += 1;
                }
                v.push(self.s[self.i]);
                self.i += 1;
            }
            if self.s.get(self.i) != Some(&c) {
                return None;
            }
            self.i += 1;
            return Some(Expr::Str(v));
        }
        let start = self.i;
        if !(c.is_ascii_alphabetic() || c == '_') {
            return None;
        }
        while self.s.get(self.i).is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_') {
            self.i += 1;
        }
        let name: String = self.s[start..self.i].iter().collect();
        self.ws();
        if self.s.get(self.i) != Some(&'(') {
            return Some(Expr::Ref(name));
        }
        self.i += 1;
        let mut args = Vec::new();
        self.ws();
        if self.s.get(self.i) == Some(&')') {
            self.i += 1;
            return Some(Expr::Call(name, args));
        }
        loop {
            args.push(self.expr()?);
            self.ws();
            match self.s.get(self.i) {
                Some(',') => self.i += 1,
                Some(')') => {
                    self.i += 1;
                    return Some(Expr::Call(name, args));
                }
                _ => return None,
            }
        }
    }
}

fn parse_expression(src: &str) -> Option<Expr> {
    let chars: Vec<char> = src.trim().chars().collect();
    let mut p = P { s: &chars, i: 0 };
    let e = p.expr()?;
    p.ws();
    (p.i == chars.len()).then_some(e)
}

fn words(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let next = chars.get(i + 1);
        let split = c.is_ascii_uppercase()
            && prev.is_some_and(|p| {
                p.is_ascii_lowercase()
                    || p.is_ascii_digit()
                    || (p.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase()))
            });
        if split {
            out.push(' ');
        }
        out.push(c);
    }
    out.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect()
}

pub fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

pub fn decapitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_lowercase().chain(c).collect())
}

pub fn camel_case(s: &str) -> String {
    words(s)
        .iter()
        .enumerate()
        .map(|(i, w)| if i > 0 { capitalize(&w.to_lowercase()) } else { w.to_lowercase() })
        .collect()
}

fn pascal_case(s: &str) -> String {
    capitalize(&camel_case(s))
}

fn component_name(s: &str) -> String {
    let pascal =
        s.chars().next().is_some_and(|c| c.is_ascii_uppercase()) && s.chars().all(|c| c.is_ascii_alphanumeric());
    let name = if pascal { s.to_owned() } else { pascal_case(s) };
    if name.starts_with(|c: char| c.is_ascii_digit()) { format!("Component{name}") } else { name }
}

pub fn snake_case(s: &str) -> String {
    words(s).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("_")
}

fn kebab_case(s: &str) -> String {
    words(s).iter().map(|w| w.to_lowercase()).collect::<Vec<_>>().join("-")
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

/// `SimpleDateFormat`-style subset of the web's `formatDate`, in local time.
fn format_date(format: &str) -> String {
    let mut now: libc::time_t = 0;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::time(&mut now);
        #[cfg(unix)]
        libc::localtime_r(&now, &mut tm);
        #[cfg(windows)]
        libc::localtime_s(&mut tm, &now);
    }
    format_tm(format, &tm)
}

fn format_tm(format: &str, tm: &libc::tm) -> String {
    static TOKENS: OnceLock<Regex> = OnceLock::new();
    let re = TOKENS.get_or_init(|| Regex::new(r"yyyy|yy|MMMM|MMM|MM|M|dd|d|HH|H|mm|ss|EEEE|EEE|'[^']*'").unwrap());
    let (year, month, day) = (tm.tm_year + 1900, tm.tm_mon as usize, tm.tm_mday);
    re.replace_all(format, |c: &regex::Captures| {
        let t = &c[0];
        match t {
            "yyyy" => year.to_string(),
            "yy" => format!("{:02}", year % 100),
            "MMMM" => MONTHS[month].to_owned(),
            "MMM" => MONTHS[month][..3].to_owned(),
            "MM" => format!("{:02}", month + 1),
            "M" => (month + 1).to_string(),
            "dd" => format!("{day:02}"),
            "d" => day.to_string(),
            "HH" => format!("{:02}", tm.tm_hour),
            "H" => tm.tm_hour.to_string(),
            "mm" => format!("{:02}", tm.tm_min),
            "ss" => format!("{:02}", tm.tm_sec),
            "EEEE" => DAYS[tm.tm_wday as usize].to_owned(),
            "EEE" => DAYS[tm.tm_wday as usize][..3].to_owned(),
            q => q[1..q.len() - 1].to_owned(),
        }
    })
    .into_owned()
}

/// What the editor knows at the caret (the web's `templateFunctions`).
#[derive(Default, Clone)]
pub struct Env {
    pub path: String,
    pub language: String,
    /// The text before the caret (class and function names are scanned back from it).
    pub before: String,
    pub clipboard: String,
    pub user: String,
    /// The postfix expression.
    pub expression: String,
}

fn scan_back(text: &str, re: &Regex) -> String {
    re.captures_iter(text).last().and_then(|c| c.get(1)).map(|m| m.as_str().to_owned()).unwrap_or_default()
}

fn enclosing(env: &Env, class: bool) -> String {
    static CLASS: OnceLock<Regex> = OnceLock::new();
    static FUNC: OnceLock<Regex> = OnceLock::new();
    let re = if class {
        CLASS.get_or_init(|| {
            Regex::new(r"\b(?:class|interface|struct|enum|trait|object|record|impl(?:<[^>\n]*>)?(?:\s+[\w:<>]+\s+for)?)\s+([A-Za-z_$][\w$]*)").unwrap()
        })
    } else {
        FUNC.get_or_init(|| {
            Regex::new(r"\b(?:fn|def|func|function|fun)\s+(?:\([^)\n]*\)\s*)?([A-Za-z_$][\w$]*)\s*[(<]").unwrap()
        })
    };
    scan_back(&env.before, re)
}

fn comment_tokens(language: &str) -> (Option<&'static str>, Option<(&'static str, &'static str)>) {
    match language {
        "python" | "ruby" | "shellscript" | "bash" | "sh" | "yaml" | "toml" | "makefile" | "dockerfile" | "perl"
        | "r" => (Some("#"), None),
        "sql" | "lua" | "haskell" => (Some("--"), None),
        "html" | "xml" | "markdown" | "mdx" | "vue" => (None, Some(("<!--", "-->"))),
        "css" => (None, Some(("/*", "*/"))),
        _ => (Some("//"), None),
    }
}

/// Java's `String.replaceAll` (IDEA's `regularExpression()`): in the replacement `$n` and `${name}` insert groups and
/// `\` quotes the next character. `None` for an invalid pattern or replacement.
fn replace_all(text: &str, pattern: &str, replacement: &str) -> Option<String> {
    let re = Regex::new(pattern).ok()?;
    let r: Vec<char> = replacement.chars().collect();
    let (mut out, mut last) = (String::new(), 0);
    for c in re.captures_iter(text) {
        let whole = c.get(0)?;
        out.push_str(&text[last..whole.start()]);
        last = whole.end();
        let group = |n: usize| c.get(n).map_or("", |m| m.as_str());
        let mut i = 0;
        while i < r.len() {
            match (r[i], r.get(i + 1)) {
                ('\\', next) => {
                    out.push(*next?);
                    i += 2;
                }
                ('$', Some('{')) => {
                    let end = i + 2 + r[i + 2..].iter().position(|c| *c == '}')?;
                    let name: String = r[i + 2..end].iter().collect();
                    re.capture_names().flatten().find(|n| *n == name)?;
                    out.push_str(c.name(&name).map_or("", |m| m.as_str()));
                    i = end + 1;
                }
                ('$', next) => {
                    let mut n = next?.to_digit(10)? as usize;
                    if n >= c.len() {
                        return None;
                    }
                    i += 2;
                    // Java takes further digits only while they still name an existing group.
                    while let Some(d) =
                        r.get(i).and_then(|d| d.to_digit(10)).filter(|d| n * 10 + (*d as usize) < c.len())
                    {
                        n = n * 10 + d as usize;
                        i += 1;
                    }
                    out.push_str(group(n));
                }
                (other, _) => {
                    out.push(other);
                    i += 1;
                }
            }
        }
    }
    out.push_str(&text[last..]);
    Some(out)
}

/// The words of a name with a space between them, for any script; their case is kept.
fn space_separated(s: &str) -> String {
    static CASES: OnceLock<[Regex; 3]> = OnceLock::new();
    let [camel, acronym, other] = CASES.get_or_init(|| {
        [r"([\p{Ll}\p{Nd}])(\p{Lu})", r"(\p{Lu}+)(\p{Lu}\p{Ll})", r"[^\p{L}\p{Nd}]+"].map(|r| Regex::new(r).unwrap())
    });
    let split = camel.replace_all(s, "$1 $2");
    let split = acronym.replace_all(&split, "$1 $2");
    other.replace_all(&split, " ").trim().to_owned()
}

/// The text as the body of a Java string literal: what IntelliJ does not consider printable becomes `\uXXXX`.
fn escape_string(s: &str) -> String {
    static HIDDEN: OnceLock<Regex> = OnceLock::new();
    let hidden = HIDDEN.get_or_init(|| {
        Regex::new(r"^[\p{Cn}\p{Cc}\p{Cf}\p{Co}\p{Zl}\p{Zp}\x{FE00}-\x{FE0F}\x{10000}-\x{10FFFF}]$").unwrap()
    });
    let mut out = String::new();
    for c in s.chars() {
        let short = match c {
            '\u{8}' => Some('b'),
            '\t' => Some('t'),
            '\n' => Some('n'),
            '\u{c}' => Some('f'),
            '\r' => Some('r'),
            '\\' | '"' => Some(c),
            _ => None,
        };
        match short {
            Some(c) => out.extend(['\\', c]),
            None if hidden.is_match(c.encode_utf8(&mut [0; 4])) => {
                c.encode_utf16(&mut [0; 2]).iter().for_each(|u| out.push_str(&format!("\\u{u:04X}")))
            }
            None => out.push(c),
        }
    }
    out
}

fn call(f: &str, a: &[String], env: &Env) -> String {
    let s = |i: usize| a.get(i).map(String::as_str).unwrap_or("");
    let file = env.path.rsplit('/').next().unwrap_or("");
    match f {
        "capitalize" => capitalize(s(0)),
        "decapitalize" => decapitalize(s(0)),
        "camelCase" => camel_case(s(0)),
        "pascalCase" => pascal_case(s(0)),
        "componentName" => component_name(s(0)),
        "snakeCase" => snake_case(s(0)),
        "lowercaseAndDash" | "kebabCase" => kebab_case(s(0)),
        "capitalizeAndUnderscore" => snake_case(s(0)).to_uppercase(),
        "upperCase" => s(0).to_uppercase(),
        "lowerCase" => s(0).to_lowercase(),
        "concat" => a.concat(),
        "substringBefore" => match s(1) {
            d if !d.is_empty() && s(0).contains(d) => s(0)[..s(0).find(d).unwrap_or(0)].to_owned(),
            _ => s(0).to_owned(),
        },
        "date" => format_date(if s(0).is_empty() { "yyyy-MM-dd" } else { s(0) }),
        "time" => format_date(if s(0).is_empty() { "HH:mm" } else { s(0) }),
        "enum" => s(0).to_owned(),
        "regularExpression" => match a {
            [text, pattern, replacement] => replace_all(text, pattern, replacement).unwrap_or_default(),
            _ => String::new(),
        },
        "underscoresToCamelCase" => s(0)
            .split('_')
            .enumerate()
            .map(|(i, w)| match i {
                0 => w.to_lowercase(),
                // IDEA drops a part that does not start with a letter or digit.
                _ if w.starts_with(|c: char| c.is_alphabetic() || c.is_ascii_digit()) => capitalize(&w.to_lowercase()),
                _ => String::new(),
            })
            .collect(),
        "spaceSeparated" => space_separated(s(0)),
        "spacesToUnderscores" => s(0).replace(' ', "_"),
        "underscoresToSpaces" => s(0).replace('_', " "),
        "firstWord" => s(0).split(' ').next().unwrap_or("").to_owned(),
        "escapeString" => escape_string(s(0)),
        "className" => enclosing(env, true),
        "methodName" | "functionName" => enclosing(env, false),
        "fileName" => file.to_owned(),
        "fileNameWithoutExtension" => {
            file.rsplit_once('.').filter(|(n, _)| !n.is_empty()).map_or(file, |(n, _)| n).to_owned()
        }
        "filePath" => env.path.clone(),
        "user" => env.user.clone(),
        "clipboard" => env.clipboard.clone(),
        "suggestVariableName" => suggest_variable_name(&env.expression, &env.language, ""),
        "expressionText" => env.expression.clone(),
        "commentStart" => {
            let (line, block) = comment_tokens(&env.language);
            line.map(|l| format!("{l} ")).or(block.map(|b| format!("{} ", b.0))).unwrap_or_else(|| "// ".into())
        }
        "commentEnd" => match comment_tokens(&env.language) {
            (None, Some((_, close))) => format!(" {close}"),
            _ => String::new(),
        },
        "lineCommentStart" => comment_tokens(&env.language).0.unwrap_or("//").to_owned(),
        // complete(), completeSmart(), db* and showParameterInfo need an editor round trip: a plain tab stop.
        _ => String::new(),
    }
}

fn eval(src: &str, env: &Env, values: &HashMap<String, String>) -> String {
    fn ev(e: &Expr, env: &Env, values: &HashMap<String, String>) -> String {
        match e {
            Expr::Str(v) => v.clone(),
            Expr::Ref(n) => values.get(n).cloned().unwrap_or_default(),
            Expr::Call(f, args) => call(f, &args.iter().map(|a| ev(a, env, values)).collect::<Vec<_>>(), env),
        }
    }
    parse_expression(src).map(|e| ev(&e, env, values)).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Expansion

#[derive(Default)]
pub struct Fill<'a> {
    /// `$SELECTION$` and the indentation of its first line.
    pub selection: Option<(&'a str, &'a str)>,
    /// Fixed values, inserted as text (postfix `$EXPR$`).
    pub predefined: HashMap<String, String>,
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if matches!(c, '\\' | '$' | '}') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn common_prefix(a: &str, b: &str) -> String {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(x, _)| x).collect()
}

fn indentation(line: &str) -> &str {
    &line[..line.len() - line.trim_start_matches([' ', '\t']).len()]
}

fn dedent_selection(text: &str, indent: &str) -> Vec<String> {
    let mut lines: Vec<&str> = text.split('\n').collect();
    if lines.len() > 1 && lines[lines.len() - 1].trim().is_empty() {
        lines.pop();
    }
    let rest: Vec<&&str> = lines.iter().skip(1).filter(|l| !l.trim().is_empty()).collect();
    let mut strip = indent.to_owned();
    if rest.iter().any(|l| !l.starts_with(&strip)) {
        let ws = |l: &str| l.chars().take_while(|c| *c == ' ' || *c == '\t').collect::<String>();
        let common = rest.iter().map(|l| ws(l)).reduce(|a, b| common_prefix(&a, &b)).unwrap_or_default();
        strip = common_prefix(&strip, &common);
    }
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if i == 0 {
                l.trim_start().to_owned()
            } else {
                l.strip_prefix(strip.as_str()).map_or_else(|| l.trim_start().to_owned(), str::to_owned)
            }
        })
        .collect()
}

/// The web's `expandTemplate`, as snippet source text (`snippet.rs` syntax; tabs are indent levels still to resolve).
pub fn expand(body: &str, variables: &[Var], fill: &Fill, env: &Env) -> String {
    let segs = parse_body(body);
    let declared: HashMap<&str, &Var> = variables.iter().map(|v| (v.name.as_str(), v)).collect();
    let mut order: Vec<String> = Vec::new();
    for v in variables {
        if segs.iter().any(|s| matches!(s, Seg::Var(n) if *n == v.name)) {
            order.push(v.name.clone());
        }
    }
    for s in &segs {
        if let Seg::Var(n) = s
            && !order.contains(n)
        {
            order.push(n.clone());
        }
    }
    let mut values = fill.predefined.clone();
    let mut stops: HashMap<String, usize> = HashMap::new();
    for name in &order {
        if fill.predefined.contains_key(name) {
            continue;
        }
        let v = declared.get(name.as_str());
        let mut value = v.and_then(|v| v.expression.as_deref()).map(|e| eval(e, env, &values)).unwrap_or_default();
        if value.is_empty()
            && let Some(d) = v.and_then(|v| v.default_value.as_deref()).filter(|d| !d.is_empty())
        {
            let e = eval(d, env, &values);
            value = if e.is_empty() { d.trim_matches('"').to_owned() } else { e };
        }
        values.insert(name.clone(), value.clone());
        if v.is_some_and(|v| v.skip_if_defined == Some(true)) && !value.is_empty() {
            continue;
        }
        stops.insert(name.clone(), stops.len() + 1);
    }
    let mut out = String::new();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut has_end = false;
    // The body's line up to the segment, a `$` for each placeholder.
    let mut line = String::new();
    for s in &segs {
        match s {
            Seg::Text(t) => out.push_str(&escape(t)),
            Seg::End => {
                if !has_end {
                    out.push_str("${0}");
                }
                has_end = true;
            }
            Seg::Selection => {
                let (sel, indent) = fill.selection.unwrap_or_default();
                let level = indentation(&line);
                let joined = dedent_selection(&sel.replace("\r\n", "\n"), indent)
                    .iter()
                    .enumerate()
                    .map(|(i, l)| if i == 0 { l.clone() } else { format!("{level}{l}") })
                    .collect::<Vec<_>>()
                    .join("\n");
                out.push_str(&escape(&joined));
            }
            Seg::Var(n) => {
                let value = values.get(n).cloned().unwrap_or_default();
                match stops.get(n) {
                    None => out.push_str(&escape(&value)),
                    Some(&stop) => {
                        let first = seen.insert(stop);
                        // One line of the value stays; cut from several it loses its braces, which would not close.
                        let d = match value.split_once('\n') {
                            Some((line, _)) => line.trim_end_matches('\r').replace(['{', '}'], ""),
                            None => value,
                        };
                        if first && !d.is_empty() {
                            out.push_str(&format!("${{{stop}:{}}}", escape(&d)));
                        } else {
                            out.push_str(&format!("${{{stop}}}"));
                        }
                    }
                }
            }
        }
        match s {
            Seg::Text(t) => {
                line.push_str(t);
                line = line_of(&line).to_owned();
            }
            _ => line.push('$'),
        }
    }
    if !has_end {
        out.push_str("${0}");
    }
    out
}

/// Tabs at the start of a line are indent levels, every later line starts at the indentation of the line the
/// template went into.
pub fn reindent(source: &str, base: &str, unit: &str) -> String {
    let mut out = String::with_capacity(source.len());
    for (i, line) in source.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
            out.push_str(base);
            let tabs = line.chars().take_while(|c| *c == '\t').count();
            out.push_str(&unit.repeat(tabs));
            out.push_str(&line[tabs..]);
        } else {
            out.push_str(line);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Where a template is wanted

const ABBREV: fn(char) -> bool = |c| c.is_alphanumeric() || matches!(c, '_' | '$' | '!' | '#' | '@' | '.' | '-');

/// The web's `wordBefore`: the abbreviation before the caret, stopping at a `.`.
pub fn word_before(line_before: &str) -> Option<&str> {
    let start = line_before.char_indices().rev().take_while(|(_, c)| ABBREV(*c)).last().map(|(i, _)| i)?;
    let w = &line_before[start..];
    let w = w.rfind('.').map_or(w, |d| &w[d + 1..]);
    (!w.is_empty()).then_some(w)
}

/// A row of the completion list or an expansion about to happen.
#[derive(Clone, Debug)]
pub struct Row {
    pub label: String,
    pub description: String,
    /// The text before the caret this row is filtered by.
    pub typed: String,
    pub boost: i32,
    /// What the row replaces, as bytes before the caret: from `from` bytes back.
    pub from: usize,
    pub snippet: String,
    pub postfix: bool,
}

#[derive(Default, Clone, Copy)]
pub struct Site<'a> {
    /// Up to 20000 bytes of text before the caret, on a character boundary.
    pub before: &'a str,
    pub language: &'a str,
    pub path: &'a str,
    pub in_code: bool,
    /// What the caret's place adds to the language ([`crate::httpedit::REQUEST`]).
    pub context: Option<&'static str>,
    pub unit: &'a str,
    /// Go: how the function around the caret returns an error, `\0` for the error's name.
    pub go_return: Option<&'a str>,
}

fn line_of(before: &str) -> &str {
    before.rsplit('\n').next().unwrap_or(before)
}

fn env_of(site: &Site) -> Env {
    Env {
        path: site.path.to_owned(),
        language: site.language.to_owned(),
        before: site.before.to_owned(),
        user: std::env::var("USER").unwrap_or_default(),
        ..Env::default()
    }
}

/// Live templates applicable at the caret as rows replacing the word before it (the web's `liveTemplateOptions`).
pub fn live_rows(site: &Site, user: &User, only_exact: bool) -> Vec<Row> {
    let line = line_of(site.before);
    let word = word_before(line).filter(|w| !line[..line.len() - w.len()].ends_with('.'));
    let (typed, from) = word.map_or(("", 0), |w| (w, w.len()));
    let env = env_of(site);
    let base: String = line.chars().take_while(|c| *c == ' ' || *c == '\t').collect();
    applicable(user, site.language, Path::new(site.path), site.in_code, site.context)
        .into_iter()
        .filter(|t| !uses_selection(&t.body) && (!only_exact || t.abbrev == typed))
        .map(|t| {
            let src = reindent(&expand(&t.body, &t.variables, &Fill::default(), &env), &base, site.unit);
            Row {
                boost: if !typed.is_empty() && t.abbrev == typed { 5 } else { -5 },
                label: t.abbrev,
                description: t.description,
                typed: typed.to_owned(),
                from,
                snippet: src,
                postfix: false,
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Postfix (postfix/model.ts)

/// The expressions of `targets` that `t` may use.
fn usable<'a>(t: &'a Postfix, targets: &'a [Target], language: &'a str) -> impl Iterator<Item = &'a Target> {
    let fits = move |expr: &str| {
        t.expression_types.is_empty()
            || crate::postfixtypes::kind(expr, language).is_some_and(|k| t.expression_types.iter().any(|t| t == k))
    };
    targets.iter().filter(move |c| (c.statement || !t.statement) && fits(&c.expr))
}

/// The rows Tab can expand for a postfix key: one per wider expression (the "Expressions" chooser when several).
pub fn tab_postfix(site: &Site, user: &User, ranges: &[Range<usize>]) -> Vec<(String, Row)> {
    let targets = text_targets(site.before, site.language);
    let Some(key) = targets.first().map(|t| t.key.clone()) else { return Vec::new() };
    let Some(t) = postfix_for(user, site.language).into_iter().find(|t| t.key == key) else { return Vec::new() };
    let targets = widen(site.before, targets, ranges, site.language);
    usable(&t, &targets, site.language)
        .map(|c| (c.expr.split_whitespace().collect::<Vec<_>>().join(" "), postfix_row(&t, c, site)))
        .collect()
}

/// The postfix templates that fit the expression before the caret; `asked`: Insert Live Template lists them.
pub fn postfix_rows(site: &Site, user: &User, asked: bool) -> Vec<Row> {
    if !user.postfix.enabled || !(asked || user.postfix.show_in_completion) || !site.in_code {
        return Vec::new();
    }
    let targets = text_targets(site.before, site.language);
    if targets.is_empty() {
        return Vec::new();
    }
    postfix_for(user, site.language)
        .into_iter()
        .filter_map(|t| usable(&t, &targets, site.language).next().map(|target| postfix_row(&t, target, site)))
        .collect()
}

/// The fixed variables of GoLand's error checks, from the expression and the function around it.
fn go_error_values(id: &str, expr: &str, returns: Option<&str>) -> Vec<(&'static str, String)> {
    let returned = |error: &str| returns.map_or_else(|| format!("return {error}"), |r| r.replace('\0', error));
    match id {
        // An error variable is checked as it is, any other expression through a new `err`.
        "go.rr" | "go.reterr" if is_postfix_key(expr) => {
            vec![("ERROR", expr.to_owned()), ("RETURN", returned(expr))]
        }
        "go.rr" | "go.reterr" => {
            // `T{}.f()` in an `if` header needs parentheses, or Go reads its `{` as the start of the block.
            let literal = expr.split('(').next().is_some_and(|head| head.contains('{'));
            let expr = if literal { format!("({expr})") } else { expr.to_owned() };
            vec![("ERROR", format!("err := {expr}; err")), ("RETURN", returned("err"))]
        }
        // `ctx.Err()` is an error itself: its variable is already `err`.
        "go.varCheckError" => {
            let own = suggest_variable_name(expr, "go", "value") == "err";
            vec![("ERR", if own { "" } else { ", err" }.to_owned()), ("RETURN", returned("err"))]
        }
        _ => Vec::new(),
    }
}

fn postfix_row(t: &Postfix, target: &Target, site: &Site) -> Row {
    // The snippet indents every line after the first, but not to the level `$EXPR$` has in the body.
    let from = site.before.len() - target.whole;
    let own = format!("\n{}", indentation(line_of_from(site.before, from)));
    let level = t.body.lines().find(|l| l.contains("$EXPR$")).map_or("", indentation);
    let text = target.expr.replace(&own, &format!("\n{level}"));
    let expr = if t.wrap_compound && is_compound(&target.expr) { format!("({text})") } else { text };
    let mut env = env_of(site);
    env.expression = target.expr.clone();
    let mut predefined = HashMap::from([("EXPR".to_owned(), expr)]);
    let source = if t.source_id.is_empty() { &t.id } else { &t.source_id };
    let values = go_error_values(source, &target.expr, site.go_return);
    predefined.extend(values.into_iter().map(|(name, value)| (name.to_owned(), value)));
    let fill = Fill { predefined, selection: None };
    // The later lines start where the expression's first one does.
    let base = indentation(line_of_from(site.before, from));
    Row {
        label: t.key.clone(),
        description: t.description.clone(),
        typed: target.key.clone(),
        boost: -10,
        from: target.whole,
        snippet: reindent(&expand(&t.body, &t.variables, &fill, &env), base, site.unit),
        postfix: true,
    }
}

/// The line of `text` the byte `at` is on.
fn line_of_from(text: &str, at: usize) -> &str {
    &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..]
}

/// The row Tab expands: a postfix key after a dot, else the live template named by the word before the caret.
pub fn tab_row(site: &Site, user: &User) -> Option<Row> {
    let line = line_of(site.before);
    if user.postfix.enabled && user.postfix.expand_with_tab && site.in_code {
        let targets = text_targets(site.before, site.language);
        if let Some(target) = targets.first()
            && let Some(t) = postfix_for(user, site.language).into_iter().find(|t| t.key == target.key)
            && let Some(target) = usable(&t, &targets, site.language).next()
        {
            return Some(postfix_row(&t, target, site));
        }
    }
    let word = word_before(line)?;
    if line[..line.len() - word.len()].ends_with('.') || !user.live.expand_with_tab {
        return None;
    }
    live_rows(site, user, true).into_iter().find(|r| r.label == word)
}

pub fn snippet_of(row: &Row) -> Snippet {
    snippet::parse(&row.snippet)
}

pub fn spans(row: &Row, offset: usize) -> Range<usize> {
    offset - row.from..offset
}

// ---------------------------------------------------------------------------
// Surround With (live/surrounders.ts, editor.ts `surroundWith`)

/// The web's `multiLineStatement`: the whole lines of the statement (or member) when it spans several lines and shares
/// them with no other code; Surround With without a selection wraps this instead of the caret line.
pub fn multi_line_statement(
    text: &str,
    stmt: Option<Range<usize>>,
    decl: Option<Range<usize>>,
) -> Option<Range<usize>> {
    let s = match (stmt, decl) {
        (Some(s), Some(d)) if !(d.start <= s.start && s.end <= d.end) => d,
        (Some(s), _) => s,
        (None, d) => d?,
    };
    if s.end > text.len() || !text[s.clone()].contains('\n') {
        return None;
    }
    let first = text[..s.start].rfind('\n').map_or(0, |i| i + 1);
    let last = text[s.end..].find('\n').map_or(text.len(), |i| s.end + i);
    let tail = text[s.end..last].trim();
    (text[first..s.start].trim().is_empty() && (tail.is_empty() || tail == ";")).then_some(first..last)
}

pub struct Entry {
    pub id: String,
    pub label: String,
    pub description: String,
    pub body: String,
    pub variables: Vec<Var>,
    /// The mnemonic character and, for templates, its index in the label.
    pub mnemonic: Option<(char, Option<usize>)>,
    pub template: bool,
}

/// The web's `surroundersFor` plus `surroundEntries`: language surrounders (1-9, 0, A-Z) then the `$SELECTION$` templates.
/// `indented`: the text's first line is, so it is likely inside a block.
pub fn surround_entries(
    user: &User,
    language: &str,
    lines: bool,
    inline: bool,
    indented: bool,
    templates_only: bool,
) -> Vec<Entry> {
    let all: &[Surrounder] = data().surrounders.get(language).map_or(&[], Vec::as_slice);
    let statements = (lines || !inline)
        .then(|| all.iter().filter(|s| s.kind == "statement" && !(s.top_level && indented)))
        .into_iter()
        .flatten();
    let expressions = inline.then(|| all.iter().filter(|s| s.kind == "expression")).into_iter().flatten();
    let chosen: Vec<&Surrounder> = if templates_only { Vec::new() } else { statements.chain(expressions).collect() };
    let mut used: HashSet<char> = HashSet::new();
    let mut out = Vec::new();
    for (i, s) in chosen.iter().enumerate() {
        let m = match i {
            0..=8 => char::from(b'1' + i as u8),
            9 => '0',
            n => char::from(b'A' + (n - 10) as u8),
        };
        used.insert(m.to_ascii_uppercase());
        out.push(Entry {
            id: s.id.clone(),
            label: s.description.clone(),
            description: String::new(),
            body: s.body.clone(),
            variables: s.variables.clone(),
            mnemonic: Some((m, None)),
            template: false,
        });
    }
    for t in applicable(user, language, Path::new(""), true, None).into_iter().filter(|t| uses_selection(&t.body)) {
        let at = t.abbrev.chars().position(|c| used.insert(c.to_ascii_uppercase()));
        let mnemonic = at.and_then(|i| t.abbrev.chars().nth(i).map(|c| (c, Some(i))));
        out.push(Entry {
            id: t.id,
            label: t.abbrev,
            description: t.description,
            body: t.body,
            variables: t.variables,
            mnemonic,
            template: true,
        });
    }
    out
}

/// The end of the Ruby heredocs opened on the line that ends at `line_end` (their text follows the statement), or
/// `line_end` itself.
pub fn heredocs_end(text: &str, line_end: usize) -> usize {
    static OPENERS: OnceLock<Regex> = OnceLock::new();
    // Strings and comments are matched first, so that a `<<` in them doesn't count.
    let openers = OPENERS.get_or_init(|| {
        let quoted = r#""([^"]+)"|'([^']+)'|`([^`]+)`"#;
        let pattern = format!(
            r#""(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|(?:^|\s)#.*|<<([~-]?)(?:{quoted}|([\p{{L}}_][\p{{L}}\p{{N}}_]*))"#
        );
        Regex::new(&pattern).unwrap()
    });
    let mut end = line_end;
    for opener in openers.captures_iter(line_of(&text[..line_end])) {
        let Some(id) = (2..=5).find_map(|i| opener.get(i)) else { continue };
        let mut at = end;
        while let Some(next) = text.get(at + 1..).filter(|_| at < text.len()) {
            let line = next.split('\n').next().unwrap_or("");
            at += 1 + line.len();
            let line = line.trim_end_matches('\r');
            let closes = if opener[1].is_empty() { line } else { line.trim_start() };
            if closes == id.as_str() {
                end = at;
                break;
            }
        }
    }
    end
}

/// What Surround With wraps: the snippet for `entry` around `selection`, whose first line sat at `indent`.
pub fn surround_snippet(entry: &Entry, selection: &str, indent: &str, site: &Site) -> String {
    let fill = Fill { selection: Some((selection, indent)), predefined: HashMap::new() };
    reindent(&expand(&entry.body, &entry.variables, &fill, &env_of(site)), indent, site.unit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_settings_page_edits_deletes_and_restores_templates_in_the_user_file() {
        let edited =
            Live { body: "fn $NAME$() {}".into(), ..listed(None).into_iter().find(|t| t.id == "rust.fn").unwrap() };
        let text = with_template(None, edited.clone());
        assert_eq!(listed(Some(&text)).into_iter().find(|t| t.id == "rust.fn"), Some(edited));

        let own = Live {
            id: new_id("My", "hi", &listed(Some(&text))),
            group: "My".into(),
            abbrev: "hi".into(),
            body: "hello".into(),
            contexts: vec!["any".into()],
            ..Live::default()
        };
        let text = with_template(Some(&text), own.clone());
        assert_eq!(listed(Some(&text)).last(), Some(&own), "the user's own come after the built-ins");

        let text = without_template(Some(&text), "rust.main");
        let text = without_template(Some(&text), &own.id);
        let ids: Vec<String> = listed(Some(&text)).into_iter().map(|t| t.id).collect();
        assert!(!ids.contains(&"rust.main".to_owned()) && !ids.contains(&own.id));

        let text = restored_builtins(Some(&text));
        let all = listed(Some(&text));
        assert!(all.iter().any(|t| t.id == "rust.main"));
        assert_eq!(
            all.iter().find(|t| t.id == "rust.fn").map(|t| t.body.as_str()),
            data().live.iter().find(|t| t.id == "rust.fn").map(|t| t.body.as_str())
        );
    }

    fn site<'a>(before: &'a str, language: &'a str) -> Site<'a> {
        Site { before, language, path: "src/main.rs", in_code: true, unit: "    ", ..Site::default() }
    }

    #[test]
    fn unity_templates_are_offered_in_a_unity_project_only() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        for dir in ["Game/Assets/Core", "Game/ProjectSettings", "Other"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join("Game").join(ide_workspace::unity::VERSION_FILE), "m_EditorVersion: 6000.0.1f1\n")
            .unwrap();
        let rows = |file: &str, language: &str, typed: &str| {
            let path = root.join(file).display().to_string();
            let site = Site { path: &path, ..site(typed, language) };
            live_rows(&site, &User::default(), true).into_iter().map(|r| r.snippet).collect::<Vec<_>>()
        };
        let trigger = rows("Game/Assets/Player.cs", "csharp", "ontriggerenter");
        assert_eq!(trigger.len(), 1);
        assert!(trigger[0].contains("void OnTriggerEnter(Collider "), "{trigger:?}");
        assert!(rows("Other/Player.cs", "csharp", "ontriggerenter").is_empty());
        let definition = rows("Game/Assets/Core/Game.Core.asmdef", "jsonc", "asmdef");
        assert!(definition.len() == 1 && definition[0].contains("Game.Core"), "{definition:?}");
        assert!(rows("Game/Assets/Core/Game.asmref", "jsonc", "asmdef").is_empty());
        let offers = |dir: &str| {
            let dir = root.join(dir);
            crate::newfile::offered(&dir, root, false, false)
                .into_iter()
                .any(|i| crate::newfile::TEMPLATES[i].extension == "asmdef")
        };
        assert!(offers("Game/Assets/Core") && !offers("Other"));
    }

    #[test]
    fn body_variables_end_and_literal_dollar() {
        assert_eq!(
            parse_body("a $X$ $$ $END$ $SELECTION$"),
            vec![
                Seg::Text("a ".into()),
                Seg::Var("X".into()),
                Seg::Text(" $ ".into()),
                Seg::End,
                Seg::Text(" ".into()),
                Seg::Selection
            ]
        );
    }

    #[test]
    fn expansion_has_ordered_stops_and_mirrors() {
        let t = data().live.iter().find(|t| t.id == "ts.fori").unwrap();
        let src = expand(&t.body, &t.variables, &Fill::default(), &Env::default());
        let s = snippet::parse(&reindent(&src, "", "  "));
        assert_eq!(s.text, "for (let i = 0; i < .length; i++) {\n  \n}");
        assert_eq!(s.stops.len(), 3);
        assert_eq!(s.stops[0].len(), 3, "I is a mirror of three places");
    }

    #[test]
    fn functions_and_dates() {
        let env = Env {
            path: "/p/my_file.rs".into(),
            language: "rust".into(),
            before: "impl Foo {\n fn bar() {".into(),
            ..Env::default()
        };
        let eval = |s: &str| eval(s, &env, &HashMap::new());
        assert_eq!(eval("capitalize(fileNameWithoutExtension())"), "My_file");
        assert_eq!(eval("className()"), "Foo");
        assert_eq!(eval("methodName()"), "bar");
        assert_eq!(eval("snakeCase(\"HelloWorld\")"), "hello_world");
        assert_eq!(eval("concat(\"a\", \"b\")"), "ab");
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_wday) = (126, 11, 4, 9, 5, 5);
        assert_eq!(format_tm("yyyy-MM-dd HH:mm EEE MMM 'at'", &tm), "2026-12-04 09:05 Fri Dec at");
    }

    #[test]
    fn regular_expression_replaces_as_java_does() {
        let eval = |v: &str, p: &str, r: &str| {
            let values = [("V", v), ("P", p), ("R", r)].map(|(k, v)| (k.to_owned(), v.to_owned()));
            eval("regularExpression(V, P, R)", &Env::default(), &HashMap::from(values))
        };
        assert_eq!(eval("a-b-c", "-", "_"), "a_b_c");
        assert_eq!(eval("getName", "^get(.)(.*)$", "$2$1"), "ameN");
        assert_eq!(eval("ab", "(?<x>a)", "[${x}]"), "[a]b");
        assert_eq!(eval("ab", "(?i)A", "\\$1"), "$1b");
        assert_eq!(eval("ab", "(a)", "$12"), "a2b", "$12 is group 1 and a 2 while there is no group 12");
        for (p, r) in [("(", "x"), ("a", "$1"), ("a", "${no}"), ("a", "\\")] {
            assert_eq!(eval("abc", p, r), "", "{p} {r}");
        }
    }

    #[test]
    fn string_functions_match_ideas() {
        let f = |name: &str, v: &str| {
            eval(&format!("{name}(V)"), &Env::default(), &HashMap::from([("V".to_owned(), v.to_owned())]))
        };
        for (name, v, want) in [
            ("underscoresToCamelCase", "FOO_BAR_BAZ", "fooBarBaz"),
            ("underscoresToCamelCase", "_foo__bar_", "FooBar"),
            ("underscoresToCamelCase", "foo_-bar", "foo"),
            ("underscoresToCamelCase", "foo_\u{b2}bar", "foo"),
            ("spaceSeparated", "user_name-field", "user name field"),
            ("spaceSeparated", "имяПользователя", "имя Пользователя"),
            ("spaceSeparated", "parseHTTPResponse", "parse HTTP Response"),
            ("spacesToUnderscores", "a b c", "a_b_c"),
            ("underscoresToSpaces", "a_b", "a b"),
            ("firstWord", "one two", "one"),
            ("escapeString", "a\"b\\\n\u{200b}é", "a\\\"b\\\\\\n\\u200Bé"),
        ] {
            assert_eq!(f(name, v), want, "{name}({v})");
        }
    }

    #[test]
    fn idea_abbreviations_of_java_and_kotlin_expand() {
        let user = User::default();
        let text = |before: &str, language: &str| {
            tab_row(&site(before, language), &user).map(|r| snippet::parse(&r.snippet).text)
        };
        assert_eq!(text("psfi", "java").as_deref(), Some("public static final int "));
        assert_eq!(text("soutc", "java").as_deref(), Some("System.out::println"));
        assert_eq!(text("else-if", "java").as_deref(), Some("else if () {\n    \n}"));
        assert_eq!(text("closure", "kotlin").as_deref(), Some("{ x -> x }"));
        assert_eq!(text("fun0", "kotlin").as_deref(), Some("fun (): Unit {\n    \n}"));
        assert_eq!(text("exval", "kotlin").as_deref(), Some("val Any.v: Any\n    get() {\n        \n    }"));
    }

    #[test]
    fn a_users_postfix_template_expands_and_wins_over_a_built_in() {
        let mut options = Options::parse(Some(r#"{"disabled":["rust.if"]}"#));
        assert!(options.enabled && options.expand_with_tab);
        let own = CustomPostfix {
            group: "rust".into(),
            key: "dbg".into(),
            body: "trace($EXPR$, $NAME$)$END$".into(),
            ..CustomPostfix::default()
        };
        let id = options.store(own.clone());
        let stmt = options.store(CustomPostfix { key: "stmt".into(), statement: true, ..own.clone() });
        assert_ne!(options.store(own), id, "a new template never replaces another");
        let user = User { postfix: Options::parse(Some(&options.text())), ..User::default() };
        assert_eq!(user.postfix, options, "the file keeps everything");

        let row = tab_row(&site("let a = b.c().dbg", "rust"), &user).unwrap();
        assert_eq!(snippet::parse(&row.snippet).text, "trace(b.c(), )");
        let labels: Vec<String> = postfix_rows(&site("x.d", "rust"), &user, false)
            .into_iter()
            .map(|r| r.label)
            .filter(|l| l == "dbg")
            .collect();
        assert_eq!(labels.len(), 1);
        assert!(tab_row(&site("let a = b.stmt", "rust"), &user).is_none(), "only at the start of a statement");
        assert!(tab_row(&site("b.stmt", "rust"), &user).is_some());
        assert!(tab_row(&site("a.dbg", "go"), &user).is_none_or(|r| !r.snippet.starts_with("trace")));

        options.set_enabled(&stmt, false);
        options.remove(&stmt);
        assert_eq!(options.disabled, ["rust.if"]);
        assert!(is_postfix_key("été_1") && !is_postfix_key("1a") && !is_postfix_key("a-b") && !is_postfix_key(""));
    }

    #[test]
    fn variable_names_follow_the_expression() {
        assert_eq!(suggest_variable_name("getUserName()", "java", "value"), "userName");
        assert_eq!(suggest_variable_name("items.iter()", "rust", "value"), "items");
        assert_eq!(suggest_variable_name("new ArrayList<>()", "java", "value"), "arrayList");
        assert_eq!(suggest_variable_name("1 + 2", "rust", "value"), "value");
    }

    #[test]
    fn a_built_in_postfix_template_can_be_edited_copied_and_limited_to_kinds_of_expressions() {
        let mut options = Options::default();
        let builtin = |id: &str| data().postfix.iter().find(|t| t.id == id).unwrap();
        let edited = CustomPostfix {
            key: "log".into(),
            body: "log($EXPR$);$END$".into(),
            expression_types: vec!["string".into(), "call".into()],
            ..CustomPostfix::copy_of(builtin("rust.dbg"))
        };
        options.overrides.insert("rust.dbg".into(), edited);
        // A copy keeps what the built-in computes: GoLand's error check returns what the function does.
        let copy = CustomPostfix { group: "go".into(), key: "chk".into(), ..CustomPostfix::copy_of(builtin("go.rr")) };
        options.store(copy);
        let user = User { postfix: Options::parse(Some(&options.text())), ..User::default() };
        assert_eq!(user.postfix, options, "the file keeps everything");
        let labels = |before: &str| -> Vec<String> {
            postfix_rows(&site(before, "rust"), &user, false).into_iter().map(|r| r.label).collect()
        };
        assert!(labels("\"a\".l").contains(&"log".into()) && labels("f(1).l").contains(&"log".into()));
        assert!(!labels("name.l").contains(&"log".into()), "an identifier is none of its kinds");
        assert!(!labels("f(1).d").contains(&"dbg".into()), "the key is the edited one");
        assert_eq!(tab_row(&site("f(1).log", "rust"), &user).unwrap().snippet, "log(f(1));${0}");
        let go = Site { go_return: Some("return 0, \0"), ..site("err.chk", "go") };
        assert!(tab_row(&go, &user).unwrap().snippet.contains("return 0, err"));
    }

    #[test]
    fn insert_live_template_lists_postfix_templates_that_completion_does_not() {
        let mut user = User::default();
        user.postfix.show_in_completion = false;
        assert!(postfix_rows(&site("x.", "rust"), &user, false).is_empty());
        assert!(postfix_rows(&site("x.", "rust"), &user, true).iter().any(|r| r.label == "dbg"));
        user.postfix.enabled = false;
        assert!(postfix_rows(&site("x.", "rust"), &user, true).is_empty());
    }

    #[test]
    fn postfix_expression_is_the_whole_call_chain() {
        let t = postfix_target("    let a = 1;\n    foo.bar(x, \"y\")[0].baz().i", "rust").unwrap();
        assert_eq!((t.key.as_str(), t.expr.as_str(), t.statement), ("i", "foo.bar(x, \"y\")[0].baz()", true));
        let t = postfix_target("let n = a.b().", "rust").unwrap();
        assert_eq!((t.expr.as_str(), t.statement), ("a.b()", false));
        assert!(postfix_target("x = 1.", "rust").is_none());
        assert!(postfix_target("x..i", "rust").is_none());
        assert!(is_compound("a + b") && !is_compound("a.b(c + d)") && !is_compound("a::b"));
    }

    #[test]
    fn tab_picks_postfix_then_live() {
        let user = User::default();
        let row = tab_row(&site("    items.iter().if", "rust"), &user).unwrap();
        assert_eq!((row.label.as_str(), row.postfix, row.from), ("if", true, "items.iter().if".len()));
        assert_eq!(snippet::parse(&row.snippet).text, "if items.iter() {\n        \n    }");
        let row = tab_row(&site("    fn", "rust"), &user).unwrap();
        assert!(!row.postfix && row.from == 2);
        assert!(tab_row(&site("    nothing", "rust"), &user).is_none());
        let mut off = User::default();
        off.postfix.disabled.push("rust.if".into());
        assert!(tab_row(&site("    a.if", "rust"), &off).is_none());
    }

    #[test]
    fn wider_expressions_come_from_syntax_ranges() {
        let before = "    x = a + b.par";
        let t = postfix_target(before, "rust").unwrap();
        let ranges = [8..9, 4..13, 8..13, 4..8, 0..13];
        let rows = tab_postfix(&site(before, "rust"), &User::default(), &ranges);
        let labels: Vec<&str> = rows.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!((t.expr.as_str(), labels), ("b", vec!["b", "x = a + b", "a + b"]));
        assert_eq!(snippet::parse(&rows[2].1.snippet).text, "(a + b)");
        assert_eq!(rows[2].1.from, "a + b.par".len());
    }

    #[test]
    fn surround_target_is_the_multi_line_statement() {
        let text = "fn f() {\n    if a {\n        b();\n    }\n    c(); d();\n}";
        let stmt = 13..38;
        assert_eq!(multi_line_statement(text, Some(stmt.clone()), None), Some(9..38));
        assert_eq!(multi_line_statement(text, Some(43..47), None), None, "one line");
        let shared = "x; if a {\n b();\n}";
        assert_eq!(multi_line_statement(shared, Some(3..shared.len()), None), None, "code before it");
        assert_eq!(multi_line_statement(text, None, None), None);
    }

    #[test]
    fn live_rows_rank_the_exact_abbreviation_first() {
        let rows = live_rows(&site("    p", "rust"), &User::default(), false);
        assert!(rows.iter().any(|r| r.label == "p" && r.boost == 5));
        assert!(rows.iter().all(|r| r.label == "p" || r.boost == -5));
        assert!(
            live_rows(&Site { in_code: false, ..site("    p", "rust") }, &User::default(), false)
                .iter()
                .all(|r| r.label != "p")
        );
    }

    #[test]
    fn surround_lists_surrounders_then_selection_templates() {
        let e = surround_entries(&User::default(), "java", true, false, false, false);
        assert_eq!(e[0].mnemonic, Some(('1', None)));
        assert!(e.iter().take_while(|x| !x.template).count() > 5);
        let s = surround_snippet(&e[0], "a();\nb();", "    ", &site("", "java"));
        assert_eq!(snippet::parse(&s).text, "if () {\n        a();\n        b();\n    }");
        assert!(e.iter().any(|x| x.template && x.label == "C" && x.mnemonic.is_some()));
    }

    /// The document after Tab on the postfix key at the end of `code`, indented by four spaces.
    fn expand_postfix(language: &str, code: &str, go_return: Option<&str>) -> Option<String> {
        let before = format!("x();\n    {code}");
        let row = tab_row(&Site { go_return, ..site(&before, language) }, &User::default()).filter(|r| r.postfix)?;
        let text = snippet::parse(&row.snippet).text;
        Some(format!("{}{text}", &before[..before.len() - row.from])[9..].to_owned())
    }

    fn block(head: &str) -> String {
        format!("{head} {{\n        \n    }}")
    }

    #[test]
    fn java_has_ideas_postfix_templates() {
        for (key, want) in [
            ("assert", "assert user.name();".to_owned()),
            ("forr", block("for (int i = user.name() - 1; i >= 0; i--)")),
            ("instanceof", "(user.name() instanceof  ? (() user.name()) : null)".into()),
            ("lambda", "() -> user.name()".into()),
            ("notnull", block("if (user.name() != null)")),
            ("opt", "java.util.Optional.ofNullable(user.name())".into()),
            ("reqnonnull", "java.util.Objects.requireNonNull(user.name())".into()),
            ("serr", "System.err.println(user.name());".into()),
            ("souf", "System.out.printf(\"\", user.name());".into()),
            ("soutv", "System.out.println(\"user.name() = \" + user.name());".into()),
            ("switch", block("switch (user.name())")),
            ("synchronized", block("synchronized (user.name())")),
            ("twr", block("try (var resource = user.name())")),
        ] {
            assert_eq!(expand_postfix("java", &format!("user.name().{key}"), None), Some(want));
        }
        assert_eq!(
            expand_postfix("java", r#"map.get("a\n{$x}").soutv"#, None).as_deref(),
            Some(r#"System.out.println("map.get(\"a\\n{$x}\") = " + map.get("a\n{$x}"));"#)
        );
        assert_eq!(expand_postfix("java", "call(user.switch", None), None);
        assert!(expand_postfix("java", "call(user.reqnonnull", None).is_some());
    }

    #[test]
    fn go_checks_errors_as_goland_does() {
        let check = |head: &str, ret: &str| format!("{head} {{\n        {ret}\n    }}");
        for (code, want) in [
            ("err.rr", check("if err != nil", "return 0, err")),
            ("readErr.reterr", check("if readErr != nil", "return 0, readErr")),
            ("f.Close().rr", check("if err := f.Close(); err != nil", "return 0, err")),
            ("s.err.rr", check("if err := s.err; err != nil", "return 0, err")),
            ("Client{url}.Do().rr", check("if err := (Client{url}.Do()); err != nil", "return 0, err")),
            ("run(func() {}).rr", check("if err := run(func() {}); err != nil", "return 0, err")),
            ("ctx.Err().varCheckError", format!("err := ctx.Err()\n    {}", check("if err != nil", "return 0, err"))),
            (
                "db.Select(q).varCheckError",
                format!("selectValue, err := db.Select(q)\n    {}", check("if err != nil", "return 0, err")),
            ),
            ("items.forr", block("for i, v := range items")),
            ("s.items.aappend", "s.items = append(s.items, )".into()),
        ] {
            assert_eq!(expand_postfix("go", code, Some("return 0, \0")), Some(want), "{code}");
        }
        assert_eq!(expand_postfix("go", "err.rr", None), Some(check("if err != nil", "return err")));
        assert_eq!(expand_postfix("go", "x := f.Close().rr", None), None);
    }

    #[test]
    fn csharp_and_c_family_postfix_templates_expand() {
        let brace = |head: &str| format!("{head}\n    {{\n        \n    }}");
        for (code, want) in [
            ("ok.if", brace("if (ok)")),
            ("items.foreach", brace("foreach (var item in items)")),
            ("items.for", brace("for (var i = 0; i < items.Length; i++)")),
            ("File.OpenRead(path).using", brace("using (var resource = File.OpenRead(path))")),
            ("user.Name.to", " = user.Name;".into()),
            ("args.Object.var", "var objectValue = args.Object;".into()),
            ("new List<int>().var", "var list = new List<int>();".into()),
            ("new Person { Name = n }.var", "var person = new Person { Name = n };".into()),
            ("new { a, b }.var", "var value = new { a, b };".into()),
            ("$\"hi {name}\".return", "return $\"hi {name}\";".into()),
            ("items\n        .ToList().var", "var toList = items\n        .ToList();".into()),
            ("var a = StringBuilder.new", "var a = new StringBuilder()".into()),
            ("var a = List<int>.typeof", "var a = typeof(List<int>)".into()),
            ("var a = text.tryparse", "var a = int.TryParse(text, out var value)".into()),
        ] {
            assert_eq!(expand_postfix("csharp", code, None), Some(want), "{code}");
        }
        assert_eq!(expand_postfix("csharp", "var a = items.foreach", None), None);
        for (language, code, want) in [
            ("c", "a == b.if", block("if (a == b)")),
            ("c", "p->next.null", block("if (p->next == NULL)")),
            ("c", "load_user(id).var", "int load_user_value = load_user(id);".into()),
            ("cpp", "a < b.else", block("if (!(a < b))")),
            ("cpp", "next(p).do", format!("{} while (next(p));", block("do"))),
            ("cpp", "p.nn", block("if (p != nullptr)")),
            ("cpp", "user.get_name().var", "auto name = user.get_name();".into()),
            ("cpp", "std::vector<int>{1, 2}.foreach", block("for (auto &&item : std::vector<int>{1, 2})")),
            ("cpp", "std::sort(items.beg", "std::sort(items.begin(), items.end()".into()),
            ("cpp", "g(arg.forward", "g(std::forward<decltype(arg)>(arg)".into()),
            ("cpp", "auto x = std::vector<int>.make_unique", "auto x = std::make_unique<std::vector<int>>()".into()),
            ("objective-cpp", "x.co_return", "co_return x;".into()),
        ] {
            assert_eq!(expand_postfix(language, code, None), Some(want), "{language} {code}");
        }
        assert_eq!(expand_postfix("c", "items.foreach", None), None);
        assert_eq!(expand_postfix("cpp", "return ok.if", None), None);
    }

    #[test]
    fn a_multi_line_expression_keeps_its_indentation() {
        let code = "foo({\n      a,\n    }).try";
        let want = "try {\n        foo({\n          a,\n        });\n    } catch (e) {\n        \n    }";
        assert_eq!(expand_postfix("typescript", code, None).as_deref(), Some(want));
        let mut user = User::default();
        user.postfix.store(CustomPostfix {
            group: "py".into(),
            key: "lock".into(),
            body: "with lock:\n    $EXPR$$END$".into(),
            ..CustomPostfix::default()
        });
        let row = tab_row(&site("def f():\n    foo(\n        a,\n    ).lock", "python"), &user).unwrap();
        assert_eq!(snippet::parse(&row.snippet).text, "with lock:\n        foo(\n            a,\n        )");
    }

    #[test]
    fn every_selected_line_gets_the_indentation_of_a_body_with_spaces() {
        let selection = "a = 1\n    if a:\n        b()";
        let surround = |body: &str| {
            let fill = Fill { selection: Some((selection, "    ")), predefined: HashMap::new() };
            snippet::parse(&reindent(&expand(body, &[], &fill, &Env::default()), "    ", "  ")).text
        };
        assert_eq!(
            surround("with lock:\n    $SELECTION$"),
            "with lock:\n        a = 1\n        if a:\n            b()"
        );
        assert_eq!(
            surround("try:\n\twith lock:\n\t  $SELECTION$"),
            "try:\n      with lock:\n        a = 1\n        if a:\n            b()"
        );
        assert_eq!(
            surround("with lock:\n    x; $SELECTION$"),
            "with lock:\n        x; a = 1\n        if a:\n            b()"
        );
        assert_eq!(
            surround("f($SELECTION$, $SELECTION$)"),
            "f(a = 1\n    if a:\n        b(), a = 1\n    if a:\n        b())"
        );
    }

    #[test]
    fn a_field_keeps_the_braces_of_its_value() {
        let expanded = |clipboard: &str| {
            let var = Var { name: "V".into(), expression: Some("clipboard()".into()), ..Var::default() };
            let env = Env { clipboard: clipboard.into(), ..Env::default() };
            snippet::parse(&expand("log($V$);$END$", &[var], &Fill::default(), &env))
        };
        let braces = expanded("{ a: { b: 1 } }");
        assert_eq!(braces.text, "log({ a: { b: 1 } });");
        assert_eq!(braces.stops[0], vec![4..19]);
        assert_eq!(expanded("if (x) {\n  y();\n}").text, "log(if (x) );");
    }

    #[test]
    fn php_ruby_and_swift_surrounders() {
        let labels = |language: &str, indented: bool| -> Vec<String> {
            let entries = surround_entries(&User::default(), language, true, false, indented, false);
            entries.into_iter().filter(|e| !e.template).map(|e| e.label).collect()
        };
        assert_eq!(
            labels("php", false)[..8],
            ["if", "if / else", "while", "do / while", "for", "foreach", "try / catch", "function"]
        );
        assert_eq!(labels("swift", false), ["if", "if / else", "while", "repeat / while", "do { }"]);
        assert!(labels("ruby", false).contains(&"BEGIN { }".to_owned()));
        assert!(!labels("ruby", true).contains(&"BEGIN { }".to_owned()), "BEGIN is for the top level");
        let wrap = |language: &str, label: &str, selection: &str| {
            let entries = surround_entries(&User::default(), language, true, false, false, false);
            let entry = entries.iter().find(|e| e.label == label).unwrap();
            snippet::parse(&surround_snippet(entry, selection, "", &site("", language))).text
        };
        assert_eq!(wrap("php", "for", "work();"), "for ($i = 0; $i < ; $i++) {\n    work();\n}");
        assert_eq!(wrap("php", "foreach", "work();"), "foreach ( as $value) {\n    work();\n}");
        assert_eq!(wrap("php", "try / catch", "$b;"), "try {\n    $b;\n} catch (\\Exception $e) {\n    \n}");
        assert_eq!(wrap("swift", "repeat / while", "a()"), "repeat {\n    a()\n} while ()");
        assert_eq!(wrap("ruby", "unless", "a\nb"), "unless \n    a\n    b\nend");
    }

    #[test]
    fn a_ruby_heredoc_belongs_to_the_line_that_opens_it() {
        for code in [
            "x = <<~SQL\n  select 1\nSQL",
            "run(<<~SQL.strip, 1)\n  select 1\n  SQL",
            "f(<<~A, <<~'B')\none\nA\ntwo\nB",
            "s.gsub(/#/, <<~A)\n  z\nA",
            "x = <<~\"END OF SQL\"\n  a\nEND OF SQL",
        ] {
            let text = format!("{code}\nputs 1\n");
            let line = text.find('\n').unwrap();
            assert_eq!(&text[..heredocs_end(&text, line)], code);
        }
        for line in ["puts '<<~A'", "a # <<~A", "list <<item"] {
            assert_eq!(heredocs_end(&format!("{line}\nA\n"), line.len()), line.len(), "{line}");
        }
    }

    #[test]
    fn django_templates_are_for_django_and_jinja_html() {
        for language in ["django-html", "jinja-html"] {
            let text = |typed: &str| {
                let row = tab_row(&site(typed, language), &User::default()).unwrap();
                snippet::parse(&row.snippet).text
            };
            assert_eq!(text("block"), "{% block content %}\n    \n{% endblock %}");
            assert_eq!(text("extends"), "{% extends \"base.html\" %}");
        }
        assert!(tab_row(&site("block", "html"), &User::default()).is_none());
    }
}
