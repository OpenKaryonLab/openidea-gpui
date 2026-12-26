//! Panes plugins add to the Project view (`contributes.projectViewPanes`): a pane regroups the children of a folder
//! under virtual folders. A virtual folder is a row only: its path names no file, and no file command acts on it.

use super::*;
use ide_plugin::{ProjectViewNativeNode, ProjectViewNodeKind, ProjectViewProjectionNode as Projected};
use serde_json::json;

const MAX_NODES: usize = 4096;
const MAX_DEPTH: usize = 32;
/// Folders asked about at a time.
const AT_ONCE: usize = 4;
/// The built-in pane.
pub const PROJECT: &str = "project";

pub(super) struct Virtual {
    /// The id the plugin gave it.
    pub(super) id: String,
    /// The real folder whose children it groups.
    pub(super) dir: PathBuf,
    pub(super) icon: Option<String>,
    /// The solution or project file a row of the Solution pane stands for, and the project folder shown below it.
    pub(super) file: Option<PathBuf>,
    pub(super) files: Option<PathBuf>,
}

#[derive(Clone, PartialEq)]
struct Question {
    parent: ProjectViewNativeNode,
    children: Vec<ProjectViewNativeNode>,
    settings: String,
}

struct Answer {
    question: Question,
    nodes: Option<Vec<Projected>>,
    /// The plugin's rules changed since: shown until the new answer is here.
    stale: bool,
}

#[derive(Default)]
pub(super) struct Panes {
    /// What the user chose, kept while its plugin is not loaded.
    pub(super) chosen: Option<(String, String)>,
    /// `chosen` while an enabled plugin declares it.
    active: Option<(String, String)>,
    answers: HashMap<PathBuf, Answer>,
    asking: HashMap<PathBuf, (Question, usize)>,
    wanted: Vec<(PathBuf, Question)>,
    pub(super) virtuals: HashMap<PathBuf, Virtual>,
    serial: usize,
}

impl Panes {
    pub(super) fn new(chosen: Option<(String, String)>) -> Self {
        Self { chosen, ..Default::default() }
    }

    pub(super) fn forget(&mut self) {
        self.answers.clear();
        self.asking.clear();
        self.wanted.clear();
        self.virtuals.clear();
    }

    pub(super) fn is_active(&self) -> bool {
        self.active.is_some()
    }
}

fn virtual_path(pane: &(String, String), dir: &Path, id: &str) -> PathBuf {
    format!("\0{}", json!([pane.0, pane.1, dir.to_string_lossy(), id])).into()
}

fn node_ids(node: &Projected) -> (&str, Option<&str>) {
    match node {
        Projected::ExistingNode { id, parent } | Projected::VirtualFolder { id, parent, .. } => (id, parent.as_deref()),
    }
}

/// The virtual folders above `id`, inner first; `None` for a folder that is missing or in itself.
fn folders_above<'a>(nodes: &'a [Projected], folders: &HashMap<&str, &'a Projected>, id: &str) -> Option<Vec<&'a str>> {
    let mut out = Vec::new();
    let mut parent = nodes.iter().map(node_ids).find(|n| n.0 == id)?.1;
    while let Some(up) = parent {
        let (id, next) = node_ids(folders.get(up)?);
        if out.len() >= MAX_DEPTH {
            return None;
        }
        out.push(id);
        parent = next;
    }
    Some(out)
}

/// Whether `nodes` places each child of the question at most once, under folders that exist.
fn valid(nodes: &[Projected], children: &[ProjectViewNativeNode]) -> bool {
    if nodes.is_empty() || nodes.len() > MAX_NODES {
        return false;
    }
    let known: HashSet<&str> = children.iter().map(|c| c.id.as_str()).collect();
    let mut folders = HashMap::new();
    let mut used = HashSet::new();
    for node in nodes {
        let fits = match node {
            Projected::ExistingNode { id, .. } => known.contains(id.as_str()) && used.insert(id.as_str()),
            Projected::VirtualFolder { id, label, .. } => {
                !label.is_empty() && folders.insert(id.as_str(), node).is_none()
            }
        };
        if !fits {
            return false;
        }
    }
    nodes.iter().all(|n| {
        let mut parent = node_ids(n).1;
        for _ in 0..=MAX_DEPTH {
            let Some(up) = parent else { return true };
            let Some(folder) = folders.get(up) else { return false };
            parent = node_ids(folder).1;
        }
        false
    })
}

impl Tree {
    /// Shows the pane `chosen`, or the built-in one.
    pub fn choose_pane(&mut self, chosen: Option<(String, String)>, cx: &mut Context<Self>) {
        if self.panes.chosen != chosen {
            self.panes.chosen = chosen;
            self.save_options();
        }
        self.plugin_panes_changed(cx);
    }

    /// The pane shown: the plugin and the id of one of its panes; `None` for the built-in Project pane.
    pub fn pane(&self) -> Option<&(String, String)> {
        self.panes.active.as_ref()
    }

    /// The plugins that are live changed: the chosen pane may have come or gone.
    pub fn plugin_panes_changed(&mut self, cx: &mut Context<Self>) {
        let declared = crate::plugins::ui::project_panes(&self.backend.window, cx);
        let active = self.panes.chosen.clone().filter(|c| declared.iter().any(|p| (&p.plugin, &p.id) == (&c.0, &c.1)));
        if active != self.panes.active {
            self.panes.forget();
            self.panes.active = active;
        } else if active.is_none() {
            self.rebuild();
            cx.notify();
            return;
        } else {
            self.panes.answers.values_mut().for_each(|a| a.stale = true);
        }
        self.rebuild();
        cx.notify();
    }

    /// The rules of a plugin's pane changed, for `dir` or everywhere.
    pub fn refresh_pane(&mut self, pane: &(String, String), dir: Option<&Path>, cx: &mut Context<Self>) {
        if self.panes.active.as_ref() != Some(pane) {
            return;
        }
        for (at, answer) in &mut self.panes.answers {
            answer.stale |= dir.is_none_or(|d| d == at);
        }
        self.panes.asking.retain(|at, _| dir.is_some_and(|d| d != at));
        self.rebuild();
        cx.notify();
    }

    fn pane_settings(&self) -> String {
        let sort = match self.sort {
            Sort::Name => "name",
            Sort::Type => "type",
            Sort::Modified => "modified",
        };
        json!({
            "showHidden": self.show_hidden, "showExcluded": self.show_excluded, "compact": self.compact,
            "foldersFirst": self.folders_first, "sortBy": sort,
        })
        .to_string()
    }

    fn question(&self, dir: &Path) -> Option<Question> {
        let rows = self.entry_rows(dir, 0);
        let node = |path: &Path, label: String, dir: bool| ProjectViewNativeNode {
            id: path.to_string_lossy().into_owned(),
            path: path.to_string_lossy().into_owned(),
            label,
            kind: if dir { ProjectViewNodeKind::Directory } else { ProjectViewNodeKind::File },
        };
        let label = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        (!rows.is_empty() && rows.len() <= MAX_NODES).then(|| Question {
            parent: node(dir, label, true),
            children: rows.iter().map(|r| node(&r.path, r.name.clone(), r.dir)).collect(),
            settings: self.pane_settings(),
        })
    }

    /// Finds the open project folders the plugin has not grouped as they are now.
    pub(super) fn find_ungrouped(&mut self) {
        self.panes.wanted.clear();
        let (Some(_), Some(root)) = (&self.panes.active, self.root.clone()) else { return };
        let open = self.rows.iter().filter(|r| r.dir && r.path.starts_with(&root) && self.expanded.contains(&r.path));
        let open = open.map(|r| r.path.clone()).chain(self.expanded.contains(&root).then(|| root.clone()));
        let open: Vec<PathBuf> = open.filter(|d| self.children.contains_key(d)).collect();
        for dir in open {
            let Some(question) = self.question(&dir) else { continue };
            let answered = self.panes.answers.get(&dir).is_some_and(|a| !a.stale && a.question == question);
            let asked = self.panes.asking.get(&dir).is_some_and(|a| a.0 == question);
            if !answered && !asked {
                self.panes.wanted.push((dir, question));
            }
        }
    }

    /// Asks the plugin about the folders [`Self::find_ungrouped`] found.
    pub(super) fn ask_pane(&mut self, cx: &mut Context<Self>) {
        let (Some((plugin, view)), Some(plugins)) = (self.panes.active.clone(), self.backend.plugins()) else { return };
        while self.panes.asking.len() < AT_ONCE
            && let Some((dir, question)) = self.panes.wanted.pop()
        {
            self.panes.serial += 1;
            let serial = self.panes.serial;
            self.panes.asking.insert(dir.clone(), (question.clone(), serial));
            let (plugins, plugin, view, q) = (plugins.clone(), plugin.clone(), view.clone(), question.clone());
            let task = self.backend.call_trusted(cx, move |host, w| async move {
                ide_host::plugins::commands::plugin_project_view_modify(
                    &host, &plugins, &w, plugin, view, q.parent, q.children, q.settings, None,
                )
                .await
            });
            cx.spawn(async move |this, cx| {
                let nodes = task.await.ok().flatten();
                this.update(cx, |this, cx| {
                    if this.panes.asking.get(&dir).is_none_or(|a| a.1 != serial) {
                        return;
                    }
                    this.panes.asking.remove(&dir);
                    let nodes = nodes.filter(|n| valid(n, &question.children));
                    // What was selected on screen does not vanish into a closed virtual folder.
                    let seen = this.selected.clone().filter(|p| this.index_of(p).is_some());
                    this.panes.answers.insert(dir, Answer { question, nodes, stale: false });
                    if let Some(path) = seen {
                        this.open_groups_above(&path);
                    }
                    this.rebuild();
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    fn grouping(&self, dir: &Path) -> Option<(&(String, String), &[Projected])> {
        let pane = self.panes.active.as_ref()?;
        let answer = self.panes.answers.get(dir)?;
        let nodes = answer.nodes.as_deref()?;
        (self.question(dir).as_ref() == Some(&answer.question)).then_some((pane, nodes))
    }

    /// Opens the virtual folders that hold `path` or a folder above it.
    pub(super) fn open_groups_above(&mut self, path: &Path) {
        let mut open = Vec::new();
        for at in path.ancestors() {
            for dir in at.ancestors().skip(1) {
                let Some((pane, nodes)) = self.grouping(dir) else { continue };
                let folders = nodes.iter().filter(|n| matches!(n, Projected::VirtualFolder { .. }));
                let folders = folders.map(|n| (node_ids(n).0, n)).collect();
                let above = folders_above(nodes, &folders, &at.to_string_lossy()).unwrap_or_default();
                open.extend(above.into_iter().map(|id| virtual_path(pane, dir, id)));
            }
        }
        self.expanded.extend(open);
    }

    /// The virtual folders of the grouped folders on screen, by the path of their row.
    pub(super) fn note_virtuals(&mut self) {
        if self.is_solution_pane() {
            self.panes.virtuals = self.solution_virtuals();
            return;
        }
        let mut found = HashMap::new();
        if let Some(pane) = &self.panes.active {
            for (dir, answer) in &self.panes.answers {
                for node in answer.nodes.iter().flatten() {
                    if let Projected::VirtualFolder { id, icon, .. } = node {
                        let (id, icon) = (id.clone(), icon.clone());
                        let at = virtual_path(pane, dir, &id);
                        let folder = Virtual { id, dir: dir.clone(), icon, file: None, files: None };
                        found.insert(at, folder);
                    }
                }
            }
        }
        self.panes.virtuals = found;
    }

    /// The rows of `dir` the way the pane groups them; `false` when it leaves them alone.
    pub(super) fn walk_grouped(&self, dir: &Path, depth: usize, rows: &mut Vec<Row>) -> bool {
        let Some((pane, nodes)) = self.grouping(dir) else { return false };
        let mut entries: HashMap<String, (usize, Row)> = self
            .entry_rows(dir, depth)
            .into_iter()
            .enumerate()
            .map(|(i, r)| (r.path.to_string_lossy().into_owned(), (i, r)))
            .collect();
        self.push_group(nodes, None, (pane, dir), depth, &mut entries, rows);
        let placed: HashSet<&str> = nodes.iter().map(|n| node_ids(n).0).collect();
        let mut rest: Vec<(usize, Row)> =
            entries.into_iter().filter(|(id, _)| !placed.contains(id.as_str())).map(|(_, r)| r).collect();
        rest.sort_by_key(|r| r.0);
        rest.into_iter().for_each(|(_, row)| self.push_entry(row, rows));
        true
    }

    fn push_group(
        &self,
        nodes: &[Projected],
        under: Option<&str>,
        at: (&(String, String), &Path),
        depth: usize,
        entries: &mut HashMap<String, (usize, Row)>,
        rows: &mut Vec<Row>,
    ) {
        for node in nodes.iter().filter(|n| node_ids(n).1 == under) {
            match node {
                Projected::ExistingNode { id, .. } => {
                    if let Some((_, row)) = entries.remove(id) {
                        self.push_entry(Row { depth, ..row }, rows);
                    }
                }
                Projected::VirtualFolder { id, label, .. } => {
                    let path = virtual_path(at.0, at.1, id);
                    let open = self.expanded.contains(&path);
                    rows.push(Row {
                        path,
                        name: label.clone(),
                        depth,
                        dir: true,
                        dimmed: false,
                        kind: icons::FolderKind::Plain,
                        new: false,
                        detail: None,
                    });
                    if open {
                        self.push_group(nodes, Some(id), at, depth + 1, entries, rows);
                    }
                }
            }
        }
    }

    /// The icon the plugin gave the virtual folder at `path`.
    pub(super) fn virtual_icon(&self, path: &Path) -> Option<&str> {
        self.panes.virtuals.get(path)?.icon.as_deref().filter(|i| icons::known(i))
    }

    /// The menu rows that choose the pane; none while no plugin adds one.
    pub(super) fn pane_rows(&self, cx: &App) -> Vec<MenuRow> {
        let panes = crate::plugins::ui::project_panes(&self.backend.window, cx);
        let solution = self.solution_pane_row();
        if panes.is_empty() && solution.is_none() {
            return Vec::new();
        }
        let project = self.panes.active.is_none() && !self.is_solution_pane();
        let mut rows = vec![MenuRow::item(cmd::PANE, "Project").active(project)];
        rows.extend(solution);
        rows.extend(panes.into_iter().enumerate().map(|(i, p)| {
            let on = self.panes.active.as_ref().is_some_and(|a| (&a.0, &a.1) == (&p.plugin, &p.id));
            MenuRow::data(cmd::PANE + 1 + i, p.title).active(on)
        }));
        rows.push(MenuRow::Sep);
        rows
    }

    pub(super) fn pick_pane(&mut self, n: usize, cx: &mut Context<Self>) {
        let panes = crate::plugins::ui::project_panes(&self.backend.window, cx);
        let chosen = n.checked_sub(1).and_then(|i| panes.into_iter().nth(i)).map(|p| (p.plugin, p.id));
        self.choose_pane(chosen, cx);
    }

    /// The selected rows, virtual folders included, as `projectViewContext` entries are told them.
    pub(super) fn pane_context(&self) -> serde_json::Value {
        let built_in = if self.is_solution_pane() { solution::VIEW } else { PROJECT };
        let view = self.panes.active.as_ref().map_or(built_in.to_owned(), |(p, v)| format!("plugin:{p}:{v}"));
        let nodes = self.rows.iter().filter(|r| !r.new && self.is_selected(&r.path));
        let nodes: Vec<_> = nodes
            .map(|r| match self.panes.virtuals.get(&r.path) {
                Some(v) => json!({"id": v.id, "kind": "virtualFolder"}),
                None => {
                    let path = r.path.to_string_lossy();
                    json!({"id": path, "kind": if r.dir { "directory" } else { "file" }, "path": path})
                }
            })
            .collect();
        json!({"viewId": view, "nodes": nodes})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn folder(id: &str, parent: Option<&str>) -> Projected {
        Projected::VirtualFolder { id: id.into(), parent: parent.map(Into::into), label: id.into(), icon: None }
    }

    fn file(id: &str, parent: Option<&str>) -> Projected {
        Projected::ExistingNode { id: id.into(), parent: parent.map(Into::into) }
    }

    #[test]
    fn a_grouping_places_each_child_once_under_folders_that_exist() {
        let child = |id: &str| ProjectViewNativeNode {
            id: id.into(),
            path: id.into(),
            label: id.into(),
            kind: ProjectViewNodeKind::File,
        };
        let children = [child("/a"), child("/b")];
        let ok = [folder("g", None), folder("h", Some("g")), file("/a", Some("h"))];
        assert!(valid(&ok, &children), "a child left out is fine");
        for bad in [
            vec![],
            vec![file("/c", None)],
            vec![file("/a", None), file("/a", None)],
            vec![file("/a", Some("g"))],
            vec![folder("g", Some("h")), folder("h", Some("g")), file("/a", Some("g"))],
            vec![folder("g", None), folder("g", None)],
        ] {
            assert!(!valid(&bad, &children), "{bad:?}");
        }
    }
}
