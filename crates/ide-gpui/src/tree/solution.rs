//! The Solution pane of the Project view: the .NET solutions with their solution folders, projects and solution items.
//! A solution, a solution folder, a project and its Dependencies are rows only (see [`super::panes`]); below a project
//! come the files of its folder.

use super::panes::Virtual;
use super::*;
use ide_run::solution::{Project, Solution, Workspace};
use serde_json::json;

/// What `Options.pane` holds for this pane: no plugin has an empty id.
const CHOSEN: (&str, &str) = ("", "solution");
pub(super) const VIEW: &str = "solution";

/// A solution folder of a solution, by its names from the top; none for the solution itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    pub solution: PathBuf,
    pub folder: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
struct Node {
    path: PathBuf,
    name: String,
    detail: Option<String>,
    icon: Option<&'static str>,
    dimmed: bool,
    /// The folder whose files follow `children`.
    files: Option<PathBuf>,
    /// The file a double click opens and the menu acts on; none for a folder.
    file: Option<PathBuf>,
    place: Option<Place>,
    branch: bool,
    children: Vec<Node>,
}

#[derive(Default)]
pub(super) struct Pane {
    nodes: Vec<Node>,
    /// The folders of the projects: each shows under its own project only.
    folders: HashSet<PathBuf>,
    request: usize,
}

/// Whether a change of `path` changes what the pane shows.
pub(super) fn matters(path: &Path) -> bool {
    let named = path.file_name().is_some_and(|n| {
        n.eq_ignore_ascii_case("Directory.Build.props") || n.eq_ignore_ascii_case("Directory.Packages.props")
    });
    named
        || path.extension().is_some_and(|e| {
            let e = e.to_string_lossy().to_ascii_lowercase();
            e == "sln" || e == "slnx" || e.ends_with("proj")
        })
}

fn id(parts: &[&str]) -> PathBuf {
    format!("\0{}", json!([VIEW, parts])).into()
}

fn sort(nodes: &mut [Node]) {
    nodes.sort_by(|a, b| ide_vfs::natural_cmp(&a.name, &b.name));
}

fn stem(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn row(path: PathBuf, name: String, icon: Option<&'static str>) -> Node {
    Node {
        path,
        name,
        icon,
        detail: None,
        dimmed: false,
        files: None,
        file: None,
        place: None,
        branch: true,
        children: Vec::new(),
    }
}

fn project_node(at: &str, project: &Path, all: &HashMap<&Path, &Project>) -> Node {
    let own = project.to_string_lossy();
    let mut node = row(id(&[at, &own]), stem(project), Some("project-dotnet"));
    node.file = Some(project.to_path_buf());
    let Some(known) = all.get(project).filter(|p| !p.missing) else {
        node.dimmed = true;
        node.detail = Some(crate::locale::text("not found").to_string());
        node.branch = false;
        return node;
    };
    node.files = project.parent().map(Path::to_path_buf);
    let leaf = |kind: &str, name: &str, icon, file: &Path| {
        let mut leaf = row(id(&[at, &own, kind, name]), name.to_owned(), Some(icon));
        leaf.file = Some(file.to_path_buf());
        leaf.branch = false;
        leaf
    };
    let frameworks = known.frameworks.iter().map(|f| leaf("framework", f, "package", project));
    let projects = known.projects.iter().map(|p| {
        let mut leaf = leaf("project", &p.to_string_lossy(), "project-dotnet", p);
        leaf.name = stem(p);
        leaf
    });
    let packages = known.packages.iter().map(|p| {
        let mut leaf = leaf("package", &p.name, "package", project);
        leaf.detail = Some(p.version.clone()).filter(|v| !v.is_empty());
        leaf
    });
    let below: Vec<Node> = frameworks.chain(projects).chain(packages).collect();
    if !below.is_empty() {
        let name = crate::locale::text("Dependencies").to_string();
        let mut group = row(id(&[at, &own, "dependencies"]), name, Some("package"));
        group.children = below;
        node.children.push(group);
    }
    node
}

fn solution_node(solution: &Solution, all: &HashMap<&Path, &Project>) -> Node {
    let at = solution.path.to_string_lossy();
    let projects = |list: &[ide_core::IpcPath]| {
        let mut nodes: Vec<Node> = list.iter().map(|p| project_node(&at, p, all)).collect();
        sort(&mut nodes);
        nodes
    };
    let folder_node = |names: &[String]| {
        let mut parts = vec![at.as_ref(), "folder"];
        parts.extend(names.iter().map(String::as_str));
        let mut node = row(id(&parts), names.last().cloned().unwrap_or_default(), None);
        node.place = Some(Place { solution: solution.path.to_path_buf(), folder: names.to_vec() });
        node
    };
    let mut top = folder_node(&[]);
    top.path = id(&[&at]);
    top.name = stem(&solution.path);
    top.icon = Some("project-dotnet");
    top.file = Some(solution.path.to_path_buf());
    let one = solution.projects.len() == 1;
    let count = solution.projects.len().to_string();
    top.detail = Some(if one {
        crate::locale::text("1 project").to_string()
    } else {
        crate::locale::message("{n} projects", "n", &count)
    });
    let mut placed: HashSet<&Path> = HashSet::new();
    for folder in &solution.folders {
        // A `.slnx` may name `/a/b/` without `/a/`.
        let mut here = &mut top;
        for depth in 1..=folder.path.len() {
            let node = folder_node(&folder.path[..depth]);
            let index = here.children.iter().position(|c| c.path == node.path).unwrap_or_else(|| {
                here.children.push(node);
                here.children.len() - 1
            });
            here = &mut here.children[index];
        }
        placed.extend(folder.projects.iter().map(|p| p.as_ref()));
        here.children.extend(projects(&folder.projects));
        here.children.extend(folder.files.iter().map(|f| {
            let name = f.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let mut item = row(f.to_path_buf(), name, None);
            item.branch = false;
            item
        }));
    }
    let rest: Vec<_> = solution.projects.iter().filter(|p| !placed.contains::<Path>(p.as_ref())).cloned().collect();
    top.children.extend(projects(&rest));
    arrange(&mut top);
    top
}

/// Solution folders first, then projects, then solution items, each by name.
fn arrange(node: &mut Node) {
    let rank = |n: &Node| if n.place.is_some() { 0 } else { 2 - usize::from(n.icon.is_some()) };
    node.children.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| ide_vfs::natural_cmp(&a.name, &b.name)));
    node.children.iter_mut().filter(|c| c.place.is_some()).for_each(arrange);
}

fn nodes(found: &Workspace) -> Vec<Node> {
    let all: HashMap<&Path, &Project> = found.projects.iter().map(|p| (p.path.as_ref(), p)).collect();
    let mut solutions: Vec<Node> = found.solutions.iter().map(|s| solution_node(s, &all)).collect();
    let mut loose: Vec<Node> = found.loose.iter().map(|p| project_node("", p, &all)).collect();
    sort(&mut solutions);
    sort(&mut loose);
    solutions.extend(loose);
    solutions
}

fn each<'a>(nodes: &'a [Node], f: &mut impl FnMut(&'a Node)) {
    for node in nodes {
        f(node);
        each(&node.children, f);
    }
}

/// The rows from the top to the one that shows `path`: the solution item, else the project with the closest folder.
fn above(nodes: &[Node], path: &Path) -> Vec<PathBuf> {
    fn best(nodes: &[Node], path: &Path, trail: &mut Vec<PathBuf>, found: &mut Option<(usize, Vec<PathBuf>)>) {
        for node in nodes {
            let near = if node.path == path {
                usize::MAX
            } else {
                node.files.as_ref().filter(|d| path.starts_with(d)).map_or(0, |d| d.components().count())
            };
            trail.push(node.path.clone());
            if near > found.as_ref().map_or(0, |f| f.0) {
                *found = Some((near, trail.clone()));
            }
            best(&node.children, path, trail, found);
            trail.pop();
        }
    }
    let mut found = None;
    best(nodes, path, &mut Vec::new(), &mut found);
    found.map(|f| f.1).unwrap_or_default()
}

impl Tree {
    /// Whether the project has .NET solutions or projects to show.
    fn has_solutions(&self) -> bool {
        !self.solution.nodes.is_empty()
    }

    pub fn is_solution_pane(&self) -> bool {
        self.has_solutions() && self.panes.chosen.as_ref().is_some_and(|c| (c.0.as_str(), c.1.as_str()) == CHOSEN)
    }

    pub fn choose_solution_pane(&mut self, cx: &mut Context<Self>) {
        self.choose_pane(Some((CHOSEN.0.into(), CHOSEN.1.into())), cx);
        self.open_only_solution();
        self.rebuild();
        cx.notify();
    }

    /// A single solution is shown open.
    fn open_only_solution(&mut self) {
        if self.is_solution_pane()
            && let [only] = self.solution.nodes.as_slice()
        {
            self.expanded.insert(only.path.clone());
        }
    }

    pub(super) fn forget_solutions(&mut self) {
        self.solution = Pane { request: self.solution.request + 1, ..Default::default() };
    }

    /// Reads the solutions and project files again.
    pub fn load_solutions(&mut self, cx: &mut Context<Self>) {
        self.solution.request += 1;
        let request = self.solution.request;
        let task = self.backend.call(cx, move |host, w| async move { ops::run::run_dotnet_workspace(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let Ok(found) = task.await else { return };
            this.update(cx, |this, cx| {
                if this.solution.request != request {
                    return;
                }
                let first = this.solution.nodes.is_empty();
                this.solution.nodes = nodes(&found);
                let folders = found.projects.iter().filter_map(|p| p.path.parent().map(Path::to_path_buf));
                this.solution.folders = folders.collect();
                if first {
                    this.open_only_solution();
                }
                this.rebuild();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The menu row that shows this pane.
    pub(super) fn solution_pane_row(&self) -> Option<MenuRow> {
        self.has_solutions().then(|| MenuRow::item(cmd::SOLUTION_PANE, "Solution").active(self.is_solution_pane()))
    }

    /// Whether `entry` is another project's folder, which shows under that project.
    pub(super) fn is_other_project(&self, entry: &Path) -> bool {
        self.is_solution_pane() && self.solution.folders.contains(entry)
    }

    pub(super) fn walk_solutions(&self, rows: &mut Vec<Row>) {
        self.push_nodes(&self.solution.nodes, 1, rows);
    }

    fn push_nodes(&self, nodes: &[Node], depth: usize, rows: &mut Vec<Row>) {
        for node in nodes {
            rows.push(Row {
                path: node.path.clone(),
                name: node.name.clone(),
                depth,
                dir: node.branch,
                dimmed: node.dimmed,
                kind: icons::FolderKind::Plain,
                new: false,
                detail: node.detail.clone(),
            });
            if !node.branch || !self.expanded.contains(&node.path) {
                continue;
            }
            self.push_nodes(&node.children, depth + 1, rows);
            if let Some(dir) = &node.files {
                self.walk(dir, depth + 1, rows);
            }
        }
    }

    /// The rows that are no files, the ones in closed folders too.
    pub(super) fn solution_virtuals(&self) -> HashMap<PathBuf, Virtual> {
        let mut found = HashMap::new();
        each(&self.solution.nodes, &mut |node| {
            if !node.path.to_string_lossy().starts_with('\0') {
                return;
            }
            let place = node.place.as_ref().and_then(|p| p.solution.parent());
            let dir = node.files.as_deref().or(place).or_else(|| node.file.as_deref()?.parent());
            let dir = dir.or(self.root.as_deref()).unwrap_or(Path::new("")).to_path_buf();
            let icon = node.icon.map(str::to_owned);
            let id = node.path.to_string_lossy().into_owned();
            found.insert(
                node.path.clone(),
                Virtual { id, dir, icon, file: node.file.clone(), files: node.files.clone() },
            );
        });
        found
    }

    /// Opens the rows above the file `path`.
    pub(super) fn open_solutions_above(&mut self, path: &Path) {
        let mut rows = above(&self.solution.nodes, path);
        if rows.last().is_some_and(|last| last == path) {
            rows.pop();
        }
        self.expanded.extend(rows);
    }

    /// Where Add New Project adds from the selected solution or solution folder.
    pub(super) fn solution_place(&self) -> Option<Place> {
        let [path] = &self.selected_rows()[..] else { return None };
        let mut place = None;
        each(&self.solution.nodes, &mut |node| {
            if &node.path == path {
                place = node.place.clone();
            }
        });
        place
    }

    /// The menu of a selected row that is no file.
    pub(super) fn solution_menu(&self) -> Vec<MenuRow> {
        let [path] = &self.selected_rows()[..] else { return Vec::new() };
        let Some(row) = self.panes.virtuals.get(path).filter(|_| self.is_solution_pane()) else { return Vec::new() };
        let mut rows = Vec::new();
        if self.solution_place().is_some() {
            rows.extend([MenuRow::item(cmd::ADD_DOTNET_PROJECT, "Add New Project\u{2026}"), MenuRow::Sep]);
        }
        if row.files.is_some() {
            rows.extend([MenuRow::Sub { label: "New".into(), rows: self.new_rows_here() }, MenuRow::Sep]);
        }
        let Some(file) = &row.file else { return rows };
        rows.push(MenuRow::item(cmd::OPEN_PROJECT_FILE, "Open File"));
        if row.files.is_some() || self.solution_place().is_some() {
            rows.extend(crate::dotnetcmds::menu_rows(file, cmd::DOTNET));
        }
        rows
    }

    /// The solution or project file of the selected row that stands for one.
    pub(super) fn solution_file(&self) -> Option<PathBuf> {
        let [path] = &self.selected_rows()[..] else { return None };
        self.panes.virtuals.get(path)?.file.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    use ide_run::solution::{Folder, Package};

    fn names(nodes: &[Node], depth: usize, out: &mut Vec<String>) {
        for node in nodes {
            let detail = node.detail.as_ref().map(|d| format!(" ({d})")).unwrap_or_default();
            out.push(format!("{}{}{detail}", "  ".repeat(depth), node.name));
            names(&node.children, depth + 1, out);
        }
    }

    fn sample() -> Workspace {
        let project = |path: &str| Project {
            path: path.into(),
            missing: false,
            packages: Vec::new(),
            projects: Vec::new(),
            frameworks: Vec::new(),
        };
        let mut app = project("/p/App/App.csproj");
        app.packages = vec![Package { name: "Dapper".into(), version: "2.1".into() }];
        app.projects = vec!["/p/src/Core/Core.csproj".into()];
        let missing = Project { missing: true, ..project("/p/Gone/Gone.csproj") };
        let folder = Folder {
            path: vec!["src".into(), "libs".into()],
            files: vec!["/p/docs/notes.md".into()],
            projects: vec!["/p/src/Core/Core.csproj".into()],
        };
        let solution = Solution {
            path: "/p/All.slnx".into(),
            projects: ["/p/src/Core/Core.csproj", "/p/Gone/Gone.csproj", "/p/App/App.csproj"].map(Into::into).into(),
            folders: vec![folder],
        };
        Workspace {
            solutions: vec![solution],
            loose: vec!["/p/tools/Gen.fsproj".into()],
            projects: vec![app, missing, project("/p/src/Core/Core.csproj"), project("/p/tools/Gen.fsproj")],
        }
    }

    #[test]
    fn folders_come_before_projects_and_items() {
        let mut out = Vec::new();
        names(&nodes(&sample()), 0, &mut out);
        assert_eq!(
            out,
            [
                "All (3 projects)",
                "  src",
                "    libs",
                "      Core",
                "      notes.md",
                "  App",
                "    Dependencies",
                "      Core",
                "      Dapper (2.1)",
                "  Gone (not found)",
                "Gen",
            ]
        );
    }

    #[test]
    fn a_file_is_shown_under_the_closest_project() {
        let nodes = nodes(&sample());
        let shown = |path: &str| {
            let rows = above(&nodes, Path::new(path));
            let mut names = Vec::new();
            each(&nodes, &mut |n| names.extend(rows.contains(&n.path).then(|| n.name.clone())));
            names
        };
        assert_eq!(shown("/p/src/Core/a/B.cs"), ["All", "src", "libs", "Core"]);
        assert_eq!(shown("/p/docs/notes.md"), ["All", "src", "libs", "notes.md"]);
        assert!(shown("/p/README.md").is_empty());
    }
}
