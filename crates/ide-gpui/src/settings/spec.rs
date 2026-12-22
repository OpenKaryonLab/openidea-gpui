//! Declarative pages of the Settings window (web: `features/settings/pages/spec.ts`).
//!
//! A page is a list of sections of options; each option edits one dotted key of `settings.toml`
//! (`editor.fontSize`). Option labels double as the search index, so a page is found by any of its
//! option names. A [`Opt::Custom`] option renders anything and edits the [`Draft`](super::Draft)
//! itself (Keymap, TODO patterns, ...).

use super::Draft;
use gpui_kit::{AnyElement, App, Entity, SharedString, Window};
use std::rc::Rc;

/// Renders a custom option. It reads and writes the dialog's [`Draft`] through
/// [`Draft::get`] / [`Draft::set`], so Apply, Cancel and Reset cover it like any other option.
pub type CustomRender = Rc<dyn Fn(&Entity<Draft>, PageScope, &mut Window, &mut App) -> AnyElement>;

/// Which layer a page edits: pages that offer it switch between the user settings and the
/// project's own `.openidea/settings.toml`; the others always edit the user settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageScope {
    /// The user settings only.
    Global,
    /// The scope chosen in the dialog (Global or This project).
    Chosen,
    /// The project's own settings (the user settings when no project is open), for values IDEA
    /// keeps with the project whatever the switch says (Project Default inspection profile).
    Project,
}

#[derive(Clone)]
pub enum Opt {
    /// A checkbox for a boolean key.
    Toggle { key: SharedString, label: SharedString, hint: Option<SharedString> },
    /// A number field; `integer` keys are stored without a fraction.
    Number {
        key: SharedString,
        label: SharedString,
        min: f64,
        max: f64,
        step: f64,
        integer: bool,
        hint: Option<SharedString>,
    },
    /// A dropdown of string values: `(value, label)`. Labels of `select` are fixed texts to translate,
    /// those of `select_owned` are data (`translate` is off).
    Select {
        key: SharedString,
        label: SharedString,
        options: Vec<(SharedString, SharedString)>,
        translate: bool,
        hint: Option<SharedString>,
    },
    /// A one-line text field for a string key.
    Text { key: SharedString, label: SharedString, hint: Option<SharedString> },
    /// A string list key edited as comma-separated text (`a, b`).
    List { key: SharedString, label: SharedString, hint: Option<SharedString> },
    /// A string-to-string map key edited as `NAME=value; NAME2=value` text (environment variables).
    Pairs { key: SharedString, label: SharedString, hint: Option<SharedString> },
    /// Anything else; `label` and `keywords` are still indexed for the search.
    Custom { label: SharedString, keywords: Vec<SharedString>, render: CustomRender },
}

impl Opt {
    pub fn toggle(key: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Opt::Toggle { key: key.into(), label: label.into(), hint: None }
    }

    /// An integer field between `min` and `max`.
    pub fn int(key: impl Into<SharedString>, label: impl Into<SharedString>, min: i64, max: i64) -> Self {
        Opt::Number {
            key: key.into(),
            label: label.into(),
            min: min as f64,
            max: max as f64,
            step: 1.,
            integer: true,
            hint: None,
        }
    }

    /// A fractional field between `min` and `max`, stepping by `step`.
    pub fn float(key: impl Into<SharedString>, label: impl Into<SharedString>, min: f64, max: f64, step: f64) -> Self {
        Opt::Number { key: key.into(), label: label.into(), min, max, step, integer: false, hint: None }
    }

    pub fn select(
        key: impl Into<SharedString>,
        label: impl Into<SharedString>,
        options: &[(&'static str, &'static str)],
    ) -> Self {
        Opt::Select {
            key: key.into(),
            label: label.into(),
            options: options.iter().map(|(v, l)| (SharedString::from(*v), SharedString::from(*l))).collect(),
            translate: true,
            hint: None,
        }
    }

    /// A dropdown whose choices are only known at run time (detected SDKs, installed fonts).
    pub fn select_owned(
        key: impl Into<SharedString>,
        label: impl Into<SharedString>,
        options: Vec<(SharedString, SharedString)>,
    ) -> Self {
        Opt::Select { key: key.into(), label: label.into(), options, translate: false, hint: None }
    }

    pub fn text(key: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Opt::Text { key: key.into(), label: label.into(), hint: None }
    }

    pub fn list(key: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Opt::List { key: key.into(), label: label.into(), hint: None }
    }

    pub fn pairs(key: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Opt::Pairs { key: key.into(), label: label.into(), hint: None }
    }

    pub fn custom(
        label: impl Into<SharedString>,
        keywords: &[&'static str],
        render: impl Fn(&Entity<Draft>, PageScope, &mut Window, &mut App) -> AnyElement + 'static,
    ) -> Self {
        Opt::Custom {
            label: label.into(),
            keywords: keywords.iter().map(|k| SharedString::from(*k)).collect(),
            render: Rc::new(render),
        }
    }

    /// A line under the label.
    pub fn hint(mut self, text: impl Into<SharedString>) -> Self {
        match &mut self {
            Opt::Toggle { hint, .. }
            | Opt::Number { hint, .. }
            | Opt::Select { hint, .. }
            | Opt::Text { hint, .. }
            | Opt::List { hint, .. }
            | Opt::Pairs { hint, .. } => *hint = Some(text.into()),
            Opt::Custom { .. } => {}
        }
        self
    }

    pub fn hint_text(&self) -> Option<&SharedString> {
        match self {
            Opt::Toggle { hint, .. }
            | Opt::Number { hint, .. }
            | Opt::Select { hint, .. }
            | Opt::Text { hint, .. }
            | Opt::List { hint, .. }
            | Opt::Pairs { hint, .. } => hint.as_ref(),
            Opt::Custom { .. } => None,
        }
    }

    pub fn label(&self) -> &SharedString {
        match self {
            Opt::Toggle { label, .. }
            | Opt::Number { label, .. }
            | Opt::Select { label, .. }
            | Opt::Text { label, .. }
            | Opt::List { label, .. }
            | Opt::Pairs { label, .. }
            | Opt::Custom { label, .. } => label,
        }
    }

    /// The settings key the option edits; custom options have none of their own.
    pub fn key(&self) -> Option<&SharedString> {
        match self {
            Opt::Toggle { key, .. }
            | Opt::Number { key, .. }
            | Opt::Select { key, .. }
            | Opt::Text { key, .. }
            | Opt::List { key, .. }
            | Opt::Pairs { key, .. } => Some(key),
            Opt::Custom { .. } => None,
        }
    }

    /// Texts the search matches: the label, a select's choices and a custom option's keywords.
    pub fn search_texts(&self) -> Vec<SharedString> {
        let mut out = vec![self.label().clone()];
        match self {
            Opt::Select { options, .. } => out.extend(options.iter().map(|(_, l)| l.clone())),
            Opt::Custom { keywords, .. } => out.extend(keywords.iter().cloned()),
            _ => {}
        }
        out
    }
}

#[derive(Clone)]
pub struct Section {
    pub title: Option<SharedString>,
    pub options: Vec<Opt>,
}

impl Section {
    pub fn new(title: impl Into<SharedString>, options: Vec<Opt>) -> Self {
        Self { title: Some(title.into()), options }
    }

    /// A section without a heading.
    pub fn plain(options: Vec<Opt>) -> Self {
        Self { title: None, options }
    }
}

/// One page of the Settings window.
#[derive(Clone)]
pub struct PageSpec {
    /// Stable id, e.g. `editor.general`; [`open`](super::open) takes it.
    pub id: SharedString,
    /// The sidebar heading the page is listed under ([`groups`]); empty lists it at the top level.
    pub group: SharedString,
    pub title: SharedString,
    /// Position among the pages of its group.
    pub order: i32,
    /// Extra search words (not shown).
    pub keywords: Vec<SharedString>,
    /// Offers the Global / This project switch.
    pub project_scope: bool,
    pub sections: Vec<Section>,
}

impl PageSpec {
    pub fn new(id: impl Into<SharedString>, group: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            group: group.into(),
            title: title.into(),
            order: 0,
            keywords: Vec::new(),
            project_scope: false,
            sections: Vec::new(),
        }
    }

    pub fn order(mut self, order: i32) -> Self {
        self.order = order;
        self
    }

    pub fn keywords(mut self, words: &[&'static str]) -> Self {
        self.keywords.extend(words.iter().map(|w| SharedString::from(*w)));
        self
    }

    pub fn project_scope(mut self) -> Self {
        self.project_scope = true;
        self
    }

    pub fn section(mut self, section: Section) -> Self {
        self.sections.push(section);
        self
    }

    /// Every text the search matches on this page.
    pub fn search_texts(&self) -> Vec<SharedString> {
        let mut out = vec![self.title.clone()];
        out.extend(self.keywords.iter().cloned());
        for section in &self.sections {
            out.extend(section.title.iter().cloned());
            for option in &section.options {
                out.extend(option.search_texts());
            }
        }
        out
    }

    /// The keys the page's plain options edit.
    pub fn keys(&self) -> Vec<SharedString> {
        self.sections.iter().flat_map(|s| s.options.iter().filter_map(Opt::key).cloned()).collect()
    }
}

/// Sidebar headings in IDEA's order; pages of an unknown group follow them in name order.
pub mod groups {
    pub const APPEARANCE: &str = "Appearance & Behavior";
    pub const KEYMAP: &str = "";
    pub const EDITOR: &str = "Editor";
    pub const VCS: &str = "Version Control";
    pub const BUILD: &str = "Build, Execution, Deployment";
    pub const LANGUAGES: &str = "Languages & Frameworks";
    pub const TOOLS: &str = "Tools";
    pub const PLUGINS: &str = "Plugins";

    pub const ORDER: [&str; 7] = [APPEARANCE, EDITOR, VCS, BUILD, LANGUAGES, TOOLS, PLUGINS];
}

/// The rank of a sidebar group: the top-level pages (Keymap) sit between Appearance & Behavior and Editor.
pub fn group_rank(group: &str) -> (usize, String) {
    if group.is_empty() {
        return (1, String::new());
    }
    match groups::ORDER.iter().position(|g| *g == group) {
        Some(0) => (0, String::new()),
        Some(i) => (i + 1, String::new()),
        None => (groups::ORDER.len() + 1, group.to_owned()),
    }
}
