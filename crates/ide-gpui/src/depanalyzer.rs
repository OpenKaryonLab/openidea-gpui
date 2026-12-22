//! The Dependency Analyzer editor tab of a Gradle project, as the web's `DependencyAnalyzer.tsx`: the dependency tree Gradle
//! resolves for one configuration, the artifacts that come in different versions marked as conflicts, a search box and a
//! conflicts-only filter, and a jump to where the build script (or the version catalog) declares a dependency.

use crate::backend::Backend;
use crate::icons;
use crate::theme::{self, metrics};
use crate::workspace::Workspace;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_build::GradleDependency;
use ide_core::{Pos, RequestId};
use ide_host::ops;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// The Gradle project the analyzer shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// Project-relative directory of the build.
    pub build_dir: String,
    pub gradle_path: String,
    pub name: String,
    /// The configurations Gradle reported as resolvable; empty before the build was read.
    pub configurations: Vec<String>,
    pub offline: bool,
    /// Project-relative build script of the project, from the build model.
    pub build_file: Option<String>,
}

impl Target {
    pub fn key(&self) -> String {
        format!("dependencies:{}|{}", self.build_dir, self.gradle_path)
    }
}

/// The configuration shown first: the one IDEA opens with when the project has it.
pub fn default_configuration(configurations: &[String]) -> String {
    ["compileClasspath", "runtimeClasspath", "jvmCompileClasspath", "testCompileClasspath"]
        .iter()
        .find(|c| configurations.iter().any(|x| x == *c))
        .map(|c| (*c).to_owned())
        .or_else(|| configurations.first().cloned())
        .unwrap_or_else(|| "compileClasspath".to_owned())
}

pub fn artifact_key(d: &GradleDependency) -> String {
    if d.project { d.name.clone() } else { format!("{}:{}", d.group, d.name) }
}

/// The version a node ends up with.
pub fn version(d: &GradleDependency) -> Option<&str> {
    d.selected.as_deref().or(d.requested.as_deref())
}

/// Artifacts asked for in more than one version, or whose request conflict resolution replaced, with the versions asked
/// for (`analyzeArtifacts`).
pub fn conflicts(roots: &[GradleDependency]) -> BTreeMap<String, BTreeSet<String>> {
    fn walk(d: &GradleDependency, requested: &mut BTreeMap<String, BTreeSet<String>>, replaced: &mut HashSet<String>) {
        if !d.project && !d.constraint {
            let key = artifact_key(d);
            if let Some(v) = &d.requested {
                requested.entry(key.clone()).or_default().insert(v.clone());
            }
            if d.selected.is_some() && d.requested.is_some() && d.selected != d.requested {
                replaced.insert(key);
            }
        }
        for c in &d.children {
            walk(c, requested, replaced);
        }
    }
    let (mut requested, mut replaced) = (BTreeMap::new(), HashSet::new());
    for d in roots {
        walk(d, &mut requested, &mut replaced);
    }
    requested.into_iter().filter(|(k, versions)| versions.len() > 1 || replaced.contains(k)).collect()
}

/// A row of the tree: the node by its child indexes from the roots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub path: Vec<usize>,
    pub depth: usize,
    pub label: String,
    pub conflict: bool,
    pub expandable: bool,
}

fn node<'a>(roots: &'a [GradleDependency], path: &[usize]) -> Option<&'a GradleDependency> {
    let (first, rest) = path.split_first()?;
    let mut d = roots.get(*first)?;
    for i in rest {
        d = d.children.get(*i)?;
    }
    Some(d)
}

const SHOW_GROUP_ID_KEY: &str = "dependency-analyzer-show-group-id";

/// The row of `d`; without `group_id` a library is named by its artifact alone.
pub fn label(d: &GradleDependency, group_id: bool) -> String {
    if d.project {
        return format!("project {}", d.name);
    }
    let mut out = if group_id { artifact_key(d) } else { d.name.clone() };
    match (&d.requested, &d.selected) {
        (Some(r), Some(s)) if r != s => out.push_str(&format!(":{r} \u{2192} {s}")),
        (_, Some(v)) | (Some(v), None) => out.push_str(&format!(":{v}")),
        (None, None) => {}
    }
    if d.constraint {
        out.push_str(" (c)");
    }
    if d.repeated {
        out.push_str(" (*)");
    }
    if d.unresolved {
        out.push_str(" (unresolved)");
    }
    out
}

/// Whether the node, or one below it, matches the filter.
fn matches(
    d: &GradleDependency,
    query: &str,
    conflicts_only: bool,
    conflicted: &BTreeMap<String, BTreeSet<String>>,
) -> bool {
    let me = (query.is_empty() || label(d, true).to_lowercase().contains(query))
        && (!conflicts_only || conflicted.contains_key(&artifact_key(d)));
    me || d.children.iter().any(|c| matches(c, query, conflicts_only, conflicted))
}

/// The rows on screen. While a filter narrows the tree every matching branch is open; otherwise the open set decides.
/// A search also finds a group that is not shown.
pub fn rows(
    roots: &[GradleDependency],
    open: &HashSet<Vec<usize>>,
    query: &str,
    conflicts_only: bool,
    group_id: bool,
) -> Vec<Row> {
    let conflicted = conflicts(roots);
    let query = query.trim().to_lowercase();
    let mut out = Vec::new();
    #[allow(clippy::too_many_arguments)]
    fn walk(
        out: &mut Vec<Row>,
        list: &[GradleDependency],
        path: &mut Vec<usize>,
        open: &HashSet<Vec<usize>>,
        query: &str,
        conflicts_only: bool,
        group_id: bool,
        conflicted: &BTreeMap<String, BTreeSet<String>>,
    ) {
        let narrowing = conflicts_only || !query.is_empty();
        for (i, d) in list.iter().enumerate() {
            if narrowing && !matches(d, query, conflicts_only, conflicted) {
                continue;
            }
            path.push(i);
            out.push(Row {
                path: path.clone(),
                depth: path.len() - 1,
                label: label(d, group_id),
                conflict: conflicted.contains_key(&artifact_key(d)),
                expandable: !d.children.is_empty(),
            });
            if narrowing || open.contains(path) {
                walk(out, &d.children, path, open, query, conflicts_only, group_id, conflicted);
            }
            path.pop();
        }
    }
    walk(&mut out, roots, &mut Vec::new(), open, &query, conflicts_only, group_id, &conflicted);
    out
}

/// Where the project's build files declare `d`: the line of its coordinates in the build script, else the line of the
/// catalog alias the script uses for it, else the entry in `gradle/libs.versions.toml`.
pub fn declaration(build_file: &Path, catalog: Option<&Path>, d: &GradleDependency) -> Option<(PathBuf, u32)> {
    let script = std::fs::read_to_string(build_file).ok()?;
    let find = |text: &str, needle: &str| text.lines().position(|l| l.contains(needle)).map(|n| n as u32);
    if d.project {
        let quoted = [format!("\"{}\"", d.name), format!("'{}'", d.name)];
        return quoted.iter().find_map(|q| find(&script, q)).map(|l| (build_file.to_path_buf(), l));
    }
    // Whole components only: `g:client` is not `g:client-core`, `libs.client` not `libs.client.core`.
    let whole = |text: &str, needle: &str, after: &[char]| {
        text.lines().position(|l| bounded(l, needle, after)).map(|n| n as u32)
    };
    let coordinates = format!("{}:{}", d.group, d.name);
    if let Some(line) = whole(&script, &coordinates, &[':', '"', '\'', '@']) {
        return Some((build_file.to_path_buf(), line));
    }
    let catalog = catalog?;
    let toml = std::fs::read_to_string(catalog).ok()?;
    let (alias, entry) = catalog_alias(&toml, &d.group, &d.name)?;
    let accessor = format!("libs.{}", alias.replace(['-', '_'], "."));
    match whole(&script, &accessor, &[')', ',', ' ', '\t']) {
        Some(line) => Some((build_file.to_path_buf(), line)),
        None => Some((catalog.to_path_buf(), entry)),
    }
}

/// Whether `needle` is in `line` as a whole: no name character before it, and at its end of the line or one of
/// `after` next.
fn bounded(line: &str, needle: &str, after: &[char]) -> bool {
    let name = |c: char| c.is_alphanumeric() || matches!(c, '.' | '-' | '_');
    line.match_indices(needle).any(|(at, _)| {
        !line[..at].chars().next_back().is_some_and(name)
            && line[at + needle.len()..].chars().next().is_none_or(|c| after.contains(&c))
    })
}

/// The alias of the `[libraries]` entry of `group:name` in a version catalog, and its line.
pub fn catalog_alias(toml: &str, group: &str, name: &str) -> Option<(String, u32)> {
    let mut in_libraries = false;
    let module = format!("{group}:{name}");
    for (n, line) in toml.lines().enumerate() {
        let t = line.trim();
        if t.starts_with('[') {
            in_libraries = t == "[libraries]";
            continue;
        }
        if !in_libraries || t.starts_with('#') {
            continue;
        }
        let Some((alias, value)) = t.split_once('=') else { continue };
        let value = value.trim();
        let hit = value.contains(&format!("\"{module}\""))
            || value.contains(&format!("\"{module}:"))
            || (value.contains(&format!("group = \"{group}\"")) && value.contains(&format!("name = \"{name}\"")));
        if hit {
            return Some((alias.trim().trim_matches('"').to_owned(), n as u32));
        }
    }
    None
}

enum Load {
    Loading(RequestId),
    Done,
    Failed(String),
}

pub struct DepAnalyzer {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    root: PathBuf,
    target: Target,
    configuration: String,
    roots: Vec<GradleDependency>,
    load: Load,
    open: HashSet<Vec<usize>>,
    selected: Option<Vec<usize>>,
    conflicts_only: bool,
    show_group_id: bool,
    search: Entity<InputState>,
    menu: Option<Point<Pixels>>,
    _subscriptions: Vec<Subscription>,
}

impl DepAnalyzer {
    pub fn new(
        workspace: WeakEntity<Workspace>,
        backend: Backend,
        root: PathBuf,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let subscriptions = vec![cx.subscribe_in(&search, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })];
        let configuration = default_configuration(&target.configurations);
        // A closed tab stops its Gradle request, which would otherwise hold up the next one.
        cx.on_release(|this: &mut Self, _| {
            if let Load::Loading(request) = this.load {
                ops::project::cancel_request(&this.backend.host, request);
            }
        })
        .detach();
        let show_group_id = crate::session::ui_load(&backend.dirs.data, SHOW_GROUP_ID_KEY).unwrap_or(true);
        let mut this = Self {
            workspace,
            backend,
            root,
            target,
            configuration,
            roots: Vec::new(),
            load: Load::Done,
            open: HashSet::new(),
            selected: None,
            conflicts_only: false,
            show_group_id,
            search,
            menu: None,
            _subscriptions: subscriptions,
        };
        this.reload(cx);
        this
    }

    pub fn configuration(&self) -> &str {
        &self.configuration
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.load, Load::Loading(_))
    }

    pub fn error(&self) -> Option<&str> {
        match &self.load {
            Load::Failed(e) => Some(e),
            _ => None,
        }
    }

    pub fn dependencies(&self) -> &[GradleDependency] {
        &self.roots
    }

    /// The artifacts marked as conflicts and the versions asked for.
    pub fn conflicts(&self) -> BTreeMap<String, BTreeSet<String>> {
        conflicts(&self.roots)
    }

    /// Switches the configuration and reads its tree from Gradle.
    pub fn set_configuration(&mut self, configuration: String, cx: &mut Context<Self>) {
        self.configuration = configuration;
        self.reload(cx);
    }

    pub fn set_conflicts_only(&mut self, on: bool, cx: &mut Context<Self>) {
        self.conflicts_only = on;
        cx.notify();
    }

    /// Show GroupId, on by default: off, the rows leave out the group. Kept for every analyzer.
    pub fn set_show_group_id(&mut self, on: bool, cx: &mut Context<Self>) {
        self.show_group_id = on;
        crate::session::ui_store(&self.backend.dirs.data, SHOW_GROUP_ID_KEY, &on);
        cx.notify();
    }

    pub fn set_query(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value(text.to_owned(), window, cx));
        cx.notify();
    }

    pub fn visible_rows(&self, cx: &App) -> Vec<Row> {
        let query = self.search.read(cx).value().to_string();
        rows(&self.roots, &self.open, &query, self.conflicts_only, self.show_group_id)
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        if let Load::Loading(old) = self.load {
            ops::project::cancel_request(&self.backend.host, old);
        }
        let request = RequestId::next();
        self.load = Load::Loading(request);
        cx.notify();
        let (path, configuration, offline) =
            (self.target.gradle_path.clone(), self.configuration.clone(), self.target.offline);
        let build_dir = Some(self.target.build_dir.clone());
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ops::build::gradle_dependencies(&host, &w, path, configuration, offline, request, build_dir).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if !matches!(this.load, Load::Loading(r) if r == request) {
                    return;
                }
                match result {
                    Ok(roots) => {
                        this.roots = roots;
                        this.load = Load::Done;
                        this.open.clear();
                        this.selected = None;
                    }
                    Err(e) => this.load = Load::Failed(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle(&mut self, path: &[usize], cx: &mut Context<Self>) {
        if !self.open.remove(path) {
            self.open.insert(path.to_vec());
        }
        cx.notify();
    }

    fn build_file(&self) -> Option<PathBuf> {
        self.target.build_file.as_ref().map(|f| self.root.join(f)).filter(|f| f.is_file())
    }

    fn catalog(&self) -> Option<PathBuf> {
        let file = self.root.join(&self.target.build_dir).join("gradle/libs.versions.toml");
        file.is_file().then_some(file)
    }

    /// Where the declaration of the row at `path` is: a transitive dependency leads to the direct one that brings it.
    pub fn declaration_of(&self, path: &[usize]) -> Option<(PathBuf, u32)> {
        let direct = node(&self.roots, &path[..1.min(path.len())])?;
        let d = node(&self.roots, path)?;
        let build_file = self.build_file()?;
        declaration(&build_file, self.catalog().as_deref(), d)
            .or_else(|| declaration(&build_file, self.catalog().as_deref(), direct))
    }

    /// Jump to Source: opens the build file at the declaration.
    pub fn jump(&mut self, path: &[usize], window: &mut Window, cx: &mut Context<Self>) {
        let Some((file, line)) = self.declaration_of(path) else { return };
        if let Some(ws) = self.workspace.upgrade() {
            ws.update(cx, |w, cx| w.open_file(file, Some(Pos::new(line, 0)), window, cx));
        }
    }

    fn configurations(&self) -> Vec<String> {
        let mut list = self.target.configurations.clone();
        if list.is_empty() {
            list = ["compileClasspath", "runtimeClasspath", "testCompileClasspath", "testRuntimeClasspath"]
                .map(String::from)
                .to_vec();
        }
        if !list.contains(&self.configuration) {
            list.insert(0, self.configuration.clone());
        }
        list
    }
}

impl Render for DepAnalyzer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let rows = self.visible_rows(cx);
        let conflicts_only = self.conflicts_only;
        let button = |id: &'static str, icon: &'static str, tip: &'static str, on: bool| {
            div()
                .id(id)
                .debug_selector(move || id.to_owned())
                .size(px(22.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .when(on, |d| d.bg(p.selected))
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon(icon, metrics::ICON, cx))
                .tooltip(theme::tooltip(tip.to_owned()))
        };
        let configuration = div()
            .id("deps-configuration")
            .debug_selector(|| "deps-configuration".into())
            .flex_none()
            .h(px(22.))
            .px_2()
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(cx.theme().border)
            .cursor_pointer()
            .hover(|d| d.bg(p.toolbar_hover))
            .child(self.configuration.clone())
            .child(icons::icon_tinted("chevron-down", px(12.), Some(p.fg_muted), cx))
            .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                this.menu = Some(e.position());
                cx.notify();
            }));
        let toolbar = div()
            .flex_none()
            .h(px(32.))
            .px_2()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(cx.theme().border)
            .child(div().flex_none().text_color(p.fg_muted).child(format!("{} \u{2014}", self.target.name)))
            .child(configuration)
            .child(div().w(px(220.)).flex_none().child(Input::new(&self.search)))
            .child(
                button("deps-conflicts", "warning", "Show Conflicts Only", conflicts_only)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_conflicts_only(!conflicts_only, cx))),
            )
            .child(
                button("deps-group-id", "eye", "Show GroupId", self.show_group_id)
                    .on_click(cx.listener(|this, _, _, cx| this.set_show_group_id(!this.show_group_id, cx))),
            )
            .child(
                button("deps-reload", "refresh", "Reload", false)
                    .on_click(cx.listener(|this, _, _, cx| this.reload(cx))),
            );
        let body = match &self.load {
            Load::Loading(_) => {
                div().p(px(12.)).text_color(p.fg_muted).child("Resolving dependencies\u{2026}").into_any_element()
            }
            Load::Failed(e) => div()
                .id("deps-error")
                .p(px(12.))
                .text_color(p.danger)
                .child(e.lines().take(6).collect::<Vec<_>>().join("\n"))
                .into_any_element(),
            Load::Done if rows.is_empty() => div()
                .p(px(12.))
                .text_color(p.fg_muted)
                .child(if self.roots.is_empty() { "No dependencies" } else { "Nothing matches" })
                .into_any_element(),
            Load::Done => div()
                .id("deps-rows")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .p(px(4.))
                .flex()
                .flex_col()
                .children(rows.into_iter().map(|row| {
                    let open = self.open.contains(&row.path);
                    let selected = self.selected.as_ref() == Some(&row.path);
                    let (a, b, c) = (row.path.clone(), row.path.clone(), row.label.clone());
                    div()
                        .id(SharedString::from(format!("deps-row-{:?}", row.path)))
                        .debug_selector(move || format!("deps-row-{c}"))
                        .h(metrics::row())
                        .flex_none()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(4.))
                        .pl(px(6. + 16. * row.depth as f32))
                        .pr(px(8.))
                        .rounded(metrics::control_radius())
                        .cursor_pointer()
                        .when(selected, |d| d.bg(p.selected))
                        .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                        .child(div().size(px(14.)).flex_none().when(row.expandable, |d| {
                            d.child(icons::icon_tinted(
                                if open { "chevron-down" } else { "chevron-right" },
                                px(12.),
                                Some(p.fg_muted),
                                cx,
                            ))
                        }))
                        .child(icons::icon(if row.conflict { "warning" } else { "folder-library" }, metrics::ICON, cx))
                        .child(div().truncate().when(row.conflict, |d| d.text_color(p.danger)).child(row.label.clone()))
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            this.selected = Some(a.clone());
                            if e.click_count() >= 2 {
                                this.jump(&a, window, cx);
                            } else if e.position().x < px(6. + 16. * (a.len() as f32)) + px(14.) {
                                this.toggle(&b, cx);
                            }
                            cx.notify();
                        }))
                        .into_any_element()
                }))
                .into_any_element(),
        };
        let menu = self.menu.map(|at| {
            let rows: Vec<crate::ctxpop::Row> = self
                .configurations()
                .iter()
                .enumerate()
                .map(|(i, c)| crate::ctxpop::Row::data(i, c.clone()).active(*c == self.configuration))
                .collect();
            let list = self.configurations();
            let (pick, close) = (cx.entity(), cx.entity());
            crate::ctxpop::menu(
                "deps-configurations",
                at,
                &rows,
                move |i| {
                    let (pick, chosen) = (pick.clone(), list.get(i).cloned().unwrap_or_default());
                    Box::new(move |_, _, cx| {
                        pick.update(cx, |this, cx| {
                            this.menu = None;
                            this.set_configuration(chosen.clone(), cx)
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |this, cx| {
                        this.menu = None;
                        cx.notify()
                    })
                },
                cx,
            )
            .into_any_element()
        });
        div()
            .id("dependency-analyzer")
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .child(toolbar)
            .child(body)
            .children(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn dep(
        group: &str,
        name: &str,
        requested: &str,
        selected: Option<&str>,
        children: Vec<GradleDependency>,
    ) -> GradleDependency {
        GradleDependency {
            group: group.into(),
            name: name.into(),
            requested: Some(requested.into()),
            selected: selected.map(Into::into),
            children,
            ..Default::default()
        }
    }

    fn tree() -> Vec<GradleDependency> {
        vec![
            dep(
                "com.squareup.okhttp3",
                "okhttp",
                "4.12.0",
                None,
                vec![dep("com.squareup.okio", "okio", "3.6.0", None, vec![])],
            ),
            dep("com.squareup.okio", "okio", "3.2.0", Some("3.6.0"), vec![]),
            dep("org.slf4j", "slf4j-api", "2.0.9", None, vec![]),
        ]
    }

    #[test]
    fn two_versions_of_one_library_are_a_conflict() {
        let c = conflicts(&tree());
        assert_eq!(c.keys().collect::<Vec<_>>(), ["com.squareup.okio:okio"]);
        assert_eq!(c["com.squareup.okio:okio"].iter().collect::<Vec<_>>(), ["3.2.0", "3.6.0"]);
        assert_eq!(label(&tree()[1], true), "com.squareup.okio:okio:3.2.0 \u{2192} 3.6.0");
    }

    #[test]
    fn without_the_group_a_row_names_the_artifact_and_a_search_still_finds_the_group() {
        let labels = |query| -> Vec<String> {
            rows(&tree(), &HashSet::new(), query, false, false).into_iter().map(|r| r.label).collect()
        };
        assert_eq!(labels(""), ["okhttp:4.12.0", "okio:3.2.0 \u{2192} 3.6.0", "slf4j-api:2.0.9"]);
        assert_eq!(labels("org.slf4j"), ["slf4j-api:2.0.9"]);
    }

    #[test]
    fn the_filter_keeps_matching_branches_open() {
        let all = rows(&tree(), &HashSet::new(), "", false, true);
        assert_eq!(all.len(), 3);
        let open = rows(&tree(), &HashSet::from([vec![0]]), "", false, true);
        assert_eq!(open.len(), 4);
        let conflicts_only: Vec<String> =
            rows(&tree(), &HashSet::new(), "", true, true).into_iter().map(|r| r.label).collect();
        assert_eq!(
            conflicts_only,
            [
                "com.squareup.okhttp3:okhttp:4.12.0",
                "com.squareup.okio:okio:3.6.0",
                "com.squareup.okio:okio:3.2.0 \u{2192} 3.6.0"
            ]
        );
        let search: Vec<String> =
            rows(&tree(), &HashSet::new(), "SLF4J", false, true).into_iter().map(|r| r.label).collect();
        assert_eq!(search, ["org.slf4j:slf4j-api:2.0.9"]);
    }

    #[test]
    fn the_declaration_is_found_in_the_script_or_through_the_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("build.gradle.kts");
        let catalog = dir.path().join("libs.versions.toml");
        std::fs::write(
            &script,
            "dependencies {\n    implementation(\"org.slf4j:slf4j-api:2.0.9\")\n    implementation(libs.okhttp.core)\n}\n",
        )
        .unwrap();
        std::fs::write(
            &catalog,
            "[versions]\nokhttp = \"4.12.0\"\n\n[libraries]\nokhttp-core = { module = \"com.squareup.okhttp3:okhttp\", version.ref = \"okhttp\" }\nokio = { group = \"com.squareup.okio\", name = \"okio\", version = \"3.2.0\" }\n",
        )
        .unwrap();
        let t = tree();
        assert_eq!(declaration(&script, Some(&catalog), &t[2]), Some((script.clone(), 1)));
        assert_eq!(declaration(&script, Some(&catalog), &t[0]), Some((script.clone(), 2)));
        assert_eq!(declaration(&script, Some(&catalog), &t[1]), Some((catalog.clone(), 5)));

        // A dependency whose name starts another one's is found at its own line.
        std::fs::write(
            &script,
            "dependencies {\n    implementation(\"g:client-core:1\")\n    implementation(\"g:client:1\")\n    implementation(libs.okhttp.core.extra)\n    implementation(libs.okhttp.core)\n}\n",
        )
        .unwrap();
        let client = GradleDependency { group: "g".into(), name: "client".into(), ..t[2].clone() };
        assert_eq!(declaration(&script, None, &client), Some((script.clone(), 2)));
        assert_eq!(declaration(&script, Some(&catalog), &t[0]), Some((script.clone(), 4)));
        assert!(catalog_alias("[libraries]\na = \"g:client-core:1\"\n", "g", "client").is_none());
    }

    #[test]
    fn a_declaration_matches_whole_coordinates_and_aliases() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("build.gradle.kts");
        let catalog = dir.path().join("libs.versions.toml");
        std::fs::write(
            &script,
            "dependencies {\n    implementation(\"g:client-core:1\")\n    implementation(\"g:client:1\")\n    implementation(libs.ktor.client.core)\n    implementation(libs.ktor.client)\n}\n",
        )
        .unwrap();
        let toml = "[libraries]\nktor-client-core = { module = \"io.ktor:ktor-client-core\", version = \"2\" }\nktor-client = \"io.ktor:ktor-client:2\"\n";
        std::fs::write(&catalog, toml).unwrap();
        let client = dep("g", "client", "1", None, vec![]);
        assert_eq!(declaration(&script, Some(&catalog), &client), Some((script.clone(), 2)));
        assert_eq!(catalog_alias(toml, "io.ktor", "ktor-client"), Some(("ktor-client".into(), 2)));
        let ktor = dep("io.ktor", "ktor-client", "2", None, vec![]);
        assert_eq!(declaration(&script, Some(&catalog), &ktor), Some((script.clone(), 4)));
    }

    #[test]
    fn compile_classpath_is_shown_first() {
        let list = ["annotationProcessor", "runtimeClasspath", "compileClasspath"].map(String::from);
        assert_eq!(default_configuration(&list), "compileClasspath");
        assert_eq!(default_configuration(&[]), "compileClasspath");
    }
}
