//! File Colors (Appearance & Behavior › File Colors): files of a scope get a tinted background on
//! their editor tab and in the project view; the first entry whose scope holds a file decides. A tab's
//! own colour (File Color in its menu) is a scope named after the file plus an entry in front, as the
//! web's `platform/fileColors.ts` keeps them.

use crate::backend::Backend;
use gpui_kit::{App, Global, Hsla};
use ide_core::settings::{FileColor, FileColorSettings, NamedScope, Settings};
use ide_search::{ScopeContext, ScopePattern};
use ide_workspace::roots::{ProjectRoots, RootKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

/// The palette colours (the same in every theme) and how much of one tints a background.
const PALETTE: [(&str, u32); 7] = [
    ("blue", 0x3b92b8),
    ("green", 0x5fad65),
    ("orange", 0xe08855),
    ("rose", 0xe06c88),
    ("violet", 0x955ae0),
    ("yellow", 0xd4b106),
    ("gray", 0x8c8c8c),
];
const TINT: f32 = 0.09;

/// Where a file colour shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    EditorTabs,
    ProjectView,
    /// The Go to choosers: coloured whenever File Colors are on.
    Popups,
}

/// The colour a stored value names: a palette name or `#rrggbb`.
pub fn css(color: &str) -> Option<Hsla> {
    let name = color.trim().to_lowercase();
    match PALETTE.iter().find(|(n, _)| *n == name) {
        Some((_, rgb)) => Some(gpui_kit::rgb(*rgb).into()),
        None if name.len() == 7 && name.starts_with('#') => crate::theme::css_color(&name),
        None => None,
    }
}

/// A file as the scopes that refer to roots and other scopes see it; `within` are the scopes that led here.
struct Scoped<'a> {
    resolver: &'a Resolver,
    path: &'a Path,
    in_root: Option<(&'a str, bool)>,
    within: Vec<&'a str>,
}

impl ScopeContext for Scoped<'_> {
    fn in_scope(&self, name: &str) -> bool {
        !self.within.contains(&name) && self.resolver.scope_holds(name, self.path, &self.within)
    }

    fn in_root(&self) -> Option<(&str, bool)> {
        self.in_root
    }
}

/// The File Colors of one window's project, ready to ask per file.
pub struct Resolver {
    settings: FileColorSettings,
    scopes: Vec<(String, Option<ScopePattern>)>,
    root: Option<PathBuf>,
    roots: Option<ProjectRoots>,
}

impl Resolver {
    pub fn new(settings: &Settings, root: Option<PathBuf>, roots: Option<ProjectRoots>) -> Self {
        let scopes = settings.scopes.iter().map(|s| (s.name.clone(), ScopePattern::parse(&s.pattern).ok())).collect();
        Self { settings: settings.file_colors.clone(), scopes, root, roots }
    }

    /// Whether `path` is in the scope named `scope`: a built-in one or one of the settings.
    pub(crate) fn in_scope(&self, scope: &str, path: &Path) -> bool {
        self.scope_holds(scope, path, &[])
    }

    fn scope_holds(&self, scope: &str, path: &Path, within: &[&str]) -> bool {
        let rel = self
            .root
            .as_deref()
            .and_then(|r| path.strip_prefix(r).ok())
            .map(|r| r.to_string_lossy().replace('\\', "/"));
        let test = |rel: &str| {
            self.roots.as_ref().map_or_else(
                || ide_workspace::roots::is_test_file_name(rel.rsplit('/').next().unwrap_or(rel)),
                |r| r.is_test(rel),
            )
        };
        match (scope, rel.as_deref()) {
            ("Non-Project Files", rel) => rel.is_none(),
            ("Project Files", rel) => rel.is_some(),
            ("Tests", Some(rel)) => test(rel),
            ("Production", Some(rel)) => !test(rel),
            (_, Some("")) => false,
            (_, rel) => {
                let Some((name, Some(pattern))) = self.scopes.iter().find(|(name, _)| name == scope) else {
                    return false;
                };
                let in_root = self.roots.as_ref().zip(rel).and_then(|(roots, rel)| {
                    let root = roots.root_for(rel).filter(|r| r.kind != RootKind::Excluded)?;
                    Some((rel.strip_prefix(root.path.as_str())?.trim_start_matches('/'), roots.is_test(rel)))
                });
                let within = within.iter().copied().chain([name.as_str()]).collect();
                pattern.matches_in(rel, &Scoped { resolver: self, path, in_root, within })
            }
        }
    }

    /// The colour of `path` in `place`, as stored (a palette name or `#rrggbb`).
    pub fn color_name(&self, path: &Path, place: Place) -> Option<&str> {
        let s = &self.settings;
        let shown = match place {
            Place::EditorTabs => s.editor_tabs,
            Place::ProjectView => s.project_view,
            Place::Popups => true,
        };
        if !s.enabled || !shown {
            return None;
        }
        s.colors.iter().find(|c| self.in_scope(&c.scope, path)).map(|c| c.color.as_str())
    }

    /// The background `path` gets in `place` over `base`: the colour mixed in lightly.
    pub fn tint(&self, path: &Path, place: Place, base: Hsla) -> Option<Hsla> {
        let color = css(self.color_name(path, place)?)?;
        let (a, b) = (gpui_kit::Rgba::from(base), gpui_kit::Rgba::from(color));
        let mix = |x: f32, y: f32| x + (y - x) * TINT;
        Some(gpui_kit::Rgba { r: mix(a.r, b.r), g: mix(a.g, b.g), b: mix(a.b, b.b), a: a.a }.into())
    }
}

/// The resolvers of the open windows, built on first use and dropped when the settings change.
#[derive(Default)]
struct Cache(HashMap<Arc<str>, Rc<Resolver>>);

impl Global for Cache {}

/// The File Colors of `backend`'s window.
pub fn resolver(backend: &Backend, cx: &mut App) -> Rc<Resolver> {
    if let Some(found) = cx.default_global::<Cache>().0.get(&backend.window) {
        return found.clone();
    }
    let settings = backend.effective();
    let project = backend.host.project(&backend.window).ok();
    let root = backend.host.project_root(&backend.window).ok();
    let resolver = Rc::new(Resolver::new(&settings, root, project.map(|p| p.roots())));
    cx.default_global::<Cache>().0.insert(backend.window.clone(), resolver.clone());
    resolver
}

/// Forgets `window`'s File Colors: its settings or project changed.
pub fn invalidate(window: &str, cx: &mut App) {
    cx.default_global::<Cache>().0.remove(window);
}

pub const NAMES: [(&str, &str); 7] = [
    ("blue", "Blue"),
    ("green", "Green"),
    ("orange", "Orange"),
    ("rose", "Rose"),
    ("violet", "Violet"),
    ("yellow", "Yellow"),
    ("gray", "Gray"),
];

/// A pattern for exactly `rel`, or None when it has characters a pattern cannot hold.
pub fn pattern(rel: &str) -> Option<String> {
    let bad = |c: char| c.is_whitespace() || "()|&!*[]".contains(c);
    (!rel.is_empty() && !rel.contains(bad)).then(|| format!("file:{rel}"))
}

/// The colour `rel` was given through its own scope, lower case.
pub fn own(settings: &Settings, rel: &str) -> Option<String> {
    let pattern = pattern(rel)?;
    settings.scopes.iter().find(|s| s.name == rel && s.pattern == pattern)?;
    let found = settings.file_colors.colors.iter().find(|c| c.scope == rel)?;
    Some(found.color.to_lowercase())
}

/// The scopes and File Colors with `rel` given `color` in front, or with its scope and colour removed.
pub fn with_own(settings: &Settings, rel: &str, color: Option<&str>) -> Option<(Vec<NamedScope>, FileColorSettings)> {
    let pattern = pattern(rel)?;
    let mut scopes: Vec<NamedScope> = settings.scopes.iter().filter(|s| s.name != rel).cloned().collect();
    let mut colors = settings.file_colors.clone();
    colors.colors.retain(|c| c.scope != rel);
    if let Some(color) = color {
        scopes.push(NamedScope { name: rel.into(), pattern });
        colors.colors.insert(0, FileColor { scope: rel.into(), color: color.into() });
    }
    Some((scopes, colors))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ide_workspace::roots::SourceFolder;

    #[test]
    fn the_first_entry_whose_scope_holds_the_file_decides_its_colour() {
        let mut s = Settings {
            scopes: vec![NamedScope { name: "Generated".into(), pattern: "file:gen//*".into() }],
            ..Default::default()
        };
        s.file_colors.colors.insert(0, FileColor { scope: "Generated".into(), color: "#112233".into() });
        let r = Resolver::new(&s, Some("/p".into()), None);
        let name = |path: &str, place| r.color_name(Path::new(path), place).map(str::to_owned);
        assert_eq!(name("/p/gen/a.rs", Place::EditorTabs).as_deref(), Some("#112233"));
        assert_eq!(name("/p/src/a_test.go", Place::ProjectView).as_deref(), Some("green"), "Tests");
        assert_eq!(name("/elsewhere/a.rs", Place::EditorTabs).as_deref(), Some("yellow"), "Non-Project Files");
        assert_eq!(name("/p/src/main.rs", Place::EditorTabs), None);
        assert!(r.tint(Path::new("/p/gen/a.rs"), Place::EditorTabs, gpui_kit::white()).is_some());

        s.file_colors.editor_tabs = false;
        let r = Resolver::new(&s, Some("/p".into()), None);
        assert_eq!(r.color_name(Path::new("/p/gen/a.rs"), Place::EditorTabs), None, "not in tabs");
        assert!(r.color_name(Path::new("/p/gen/a.rs"), Place::ProjectView).is_some());
        s.file_colors.project_view = false;
        let r = Resolver::new(&s, Some("/p".into()), None);
        assert!(r.color_name(Path::new("/p/gen/a.rs"), Place::Popups).is_some());
        s.file_colors.enabled = false;
        let r = Resolver::new(&s, Some("/p".into()), None);
        assert_eq!(r.color_name(Path::new("/p/gen/a.rs"), Place::Popups), None);
        assert_eq!(css("Gray"), Some(gpui_kit::rgb(0x8c8c8c).into()));
    }

    #[test]
    fn a_scope_can_name_packages_and_other_scopes() {
        let scope = |name: &str, pattern: &str| NamedScope { name: name.into(), pattern: pattern.into() };
        let scopes = vec![
            scope("Orders", "src:com.acme..*"),
            scope("Docs", "file:*.md"),
            scope("Both", "$Orders||$Docs && !$Tests"),
            scope("Loop", "file:a || $Loop 2"),
            scope("Loop 2", "$Loop"),
            scope("Gone", "$Removed || file:a"),
            scope("Outside", "$Non-Project Files && !$Docs"),
            scope("Not tests", "!$Tests"),
        ];
        let root = |path: &str, kind| SourceFolder { path: path.into(), kind, detected_from: None };
        let detected = vec![root("src/main/java", RootKind::Source), root("src/test/java", RootKind::Test)];
        let roots = ProjectRoots::compute(detected, &Default::default());
        let r = Resolver::new(&Settings { scopes, ..Default::default() }, Some("/p".into()), Some(roots));
        let has = |scope: &str, path: &str| r.in_scope(scope, Path::new(path));
        assert!(has("Orders", "/p/src/main/java/com/acme/api/Client.java"));
        assert!(!has("Orders", "/p/src/test/java/com/acme/AppTest.java"));
        assert!(!has("Orders", "/p/com/acme/App.java"), "in no root");
        assert!(has("Both", "/p/README.md") && !has("Both", "/p/src/test/java/README.md"));
        assert!(has("Loop", "/p/a") && has("Loop 2", "/p/a") && !has("Loop", "/p/b"));
        assert!(has("Gone", "/p/a") && !has("Gone", "/p/b"));
        assert!(has("Outside", "/lib/a.ts") && !has("Outside", "/p/a.ts"));
        assert!(has("Not tests", "/p/a.ts") && !has("Not tests", "/lib/a.ts"));
    }

    #[test]
    fn a_colour_goes_in_front_and_clearing_removes_it() {
        let s = Settings::default();
        let (scopes, file_colors) = with_own(&s, "src/a.rs", Some("blue")).unwrap();
        let s = Settings { scopes, file_colors, ..s };
        assert_eq!(own(&s, "src/a.rs").as_deref(), Some("blue"));
        assert_eq!(s.file_colors.colors[0].scope, "src/a.rs");
        let (scopes, file_colors) = with_own(&s, "src/a.rs", None).unwrap();
        let s = Settings { scopes, file_colors, ..s };
        assert_eq!(own(&s, "src/a.rs"), None);
        assert!(with_own(&s, "a b.rs", Some("blue")).is_none());
    }
}
