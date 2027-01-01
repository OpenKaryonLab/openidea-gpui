//! The root view: project tree, editor tabs, tool windows, status bar.
//!
//! Panels reach it through its public API (`open_file`, `active_editor`, `show_tool`, `notify`)
//! and the entity handles they are given; none of them needs the others.

mod contexts;
mod detached;
mod plugintools;
mod services;
mod windowing;

pub use windowing::{Side, is_linked_worktree};

use crate::backend::{Backend, BackendEvent};
use crate::breakpoints::Breakpoints;
use crate::debug::{DebugPanel, Debugger};
use crate::difftab::ChainFile;
use crate::editor::{AreaEvent, DocView, EditorArea};
use crate::find_popup::{FindPopup, PopupEvent, ReplaceInFiles};
use crate::git::{CommitPanel, ConflictsDialog, Git, GitBar, LogPanel, SyncDialog};
use crate::groups::Dir;
use crate::icons;
use crate::lsp::{self, Intel, IntelEvent};
use crate::problems::ProblemsPanel;
use crate::prompt::{Choice, Level, Overlay, Prompt};
use crate::quick::{GoToLine, Mode, NavigationBar, OpenFile, OpenSymbol, QuickOpen, RecentFiles};
use crate::recovery::{Found, Recovery};
use crate::run::{Run, RunBar};
use crate::search::{FindInFiles, SearchPanel};
use crate::term::TermPanel;
use crate::theme::{self, metrics};
use crate::toolbar;
use crate::tree::{FileCommand, Tree, TreeEvent};
use crate::welcome::{Welcome, WelcomeEvent};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::WindowExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::resizable::{ResizableState, h_resizable, resizable_panel, v_resizable};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeEvent, Pos};
use ide_host::ops;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

actions!(
    ide,
    [
        Save,
        SaveAll,
        CloseTab,
        ReopenClosedTab,
        NextTab,
        PrevTab,
        GoToTab1,
        GoToTab2,
        GoToTab3,
        GoToTab4,
        GoToTab5,
        GoToTab6,
        GoToTab7,
        GoToTab8,
        GoToTab9,
        GoToLastTab,
        OpenFolder,
        Quit,
        NewWindow,
        OpenInNewWindow,
        SplitRight,
        SplitDown,
        SplitAndMoveRight,
        SplitAndMoveDown,
        NextSplitter,
        PrevSplitter,
        Unsplit,
        UnsplitAll,
        ChangeSplitterOrientation,
        MaximizeEditor,
        CloseNotifications
    ]
);

/// What one window owns and hands to the views it creates.
#[derive(Clone)]
pub struct Services {
    pub backend: Backend,
    pub intel: Entity<Intel>,
    pub breakpoints: Entity<Breakpoints>,
    pub bookmarks: Entity<crate::bookmarks::Bookmarks>,
    pub debugger: Entity<Debugger>,
    pub recovery: Recovery,
    pub requirements: Entity<crate::requirements::Requirements>,
    pub load_changes: Entity<crate::loadchanges::LoadChanges>,
}

type QuitHook = Rc<dyn Fn(&mut App)>;

#[derive(Default)]
struct Windows {
    list: Vec<(AnyWindowHandle, WeakEntity<Workspace>)>,
    opened: usize,
    /// A quit is asking window by window.
    quitting: bool,
    quit: Option<QuitHook>,
    /// The host is being stopped before the process ends.
    closing: bool,
}

impl Global for Windows {}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// The project folder a start path stands for, and the file to open in it.
fn resolve_start(start: PathBuf) -> (PathBuf, Option<PathBuf>) {
    if start.is_dir() {
        return (start, None);
    }
    let parent = start.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    let repo = parent.ancestors().find(|dir| dir.join(".git").exists());
    (repo.map_or(parent.clone(), |dir| dir.to_path_buf()), Some(start))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolId {
    Project,
    Commit,
    Structure,
    Bookmarks,
    Search,
    Run,
    Terminal,
    Debug,
    Problems,
    Git,
    Build,
    Hierarchy,
    Todo,
    Gradle,
    Maven,
    Sbt,
    Inspection,
    Coverage,
    Database,
    Services,
    RemoteHost,
    JupyterVariables,
    Agent,
    Cargo,
    NpmScripts,
    PythonPackages,
    PythonConsole,
    Plots,
    MergeRequests,
    Pipelines,
    Actions,
    PullRequests,
    Logcat,
    LspConsole,
    FlutterProperties,
    Endpoints,
    UnitTests,
    /// The ports open on a remote project's machine.
    Ports,
    Plugin(&'static crate::plugins::view::PluginTool),
}

impl ToolId {
    /// In stripe order: the upper group, then the bottom tools as the web orders them.
    pub const ALL: [ToolId; 38] = [
        ToolId::Project,
        ToolId::Commit,
        ToolId::Structure,
        ToolId::Bookmarks,
        ToolId::Search,
        ToolId::Build,
        ToolId::Run,
        ToolId::Terminal,
        ToolId::Debug,
        ToolId::Problems,
        ToolId::Todo,
        ToolId::Inspection,
        ToolId::UnitTests,
        ToolId::Services,
        ToolId::PythonPackages,
        ToolId::PythonConsole,
        ToolId::Git,
        ToolId::MergeRequests,
        ToolId::Pipelines,
        ToolId::Logcat,
        ToolId::LspConsole,
        ToolId::FlutterProperties,
        ToolId::Hierarchy,
        ToolId::Gradle,
        ToolId::Maven,
        ToolId::Sbt,
        ToolId::Coverage,
        ToolId::Database,
        ToolId::RemoteHost,
        ToolId::JupyterVariables,
        ToolId::Agent,
        ToolId::Cargo,
        ToolId::NpmScripts,
        ToolId::Endpoints,
        ToolId::Plots,
        ToolId::Actions,
        ToolId::PullRequests,
        ToolId::Ports,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ToolId::Project => "Project",
            ToolId::Commit => "Commit",
            ToolId::Structure => "Structure",
            ToolId::Bookmarks => "Bookmarks",
            ToolId::Hierarchy => "Hierarchy",
            ToolId::Git => "Git",
            ToolId::Problems => "Problems",
            ToolId::Todo => "TODO",
            ToolId::PythonPackages => "Python Packages",
            ToolId::PythonConsole => "Python Console",
            ToolId::Plots => "Plots",
            ToolId::Pipelines => "Pipelines",
            ToolId::MergeRequests => "Merge Requests",
            ToolId::Actions => "GitHub Actions",
            ToolId::PullRequests => "Pull Requests",
            ToolId::Search => "Find",
            ToolId::Terminal => "Terminal",
            ToolId::Run => "Run",
            ToolId::Debug => "Debug",
            ToolId::Build => "Build",
            ToolId::Gradle => "Gradle",
            ToolId::Maven => "Maven",
            ToolId::Sbt => "sbt",
            ToolId::Inspection => "Inspection Results",
            ToolId::Coverage => "Coverage",
            ToolId::UnitTests => "Unit Tests",
            ToolId::Database => "Database",
            ToolId::RemoteHost => "Remote Host",
            ToolId::Services => "Services",
            ToolId::JupyterVariables => "Jupyter Variables",
            ToolId::Agent => "Agent",
            ToolId::Cargo => "Cargo",
            ToolId::NpmScripts => "npm Scripts",
            ToolId::Endpoints => "Endpoints",
            ToolId::Logcat => "Logcat",
            ToolId::LspConsole => "LSP Console",
            ToolId::FlutterProperties => "Flutter Property Editor",
            ToolId::Ports => "Ports",
            ToolId::Plugin(t) => &t.title,
        }
    }

    /// The label as shown, in the interface language.
    pub fn title(self) -> gpui_kit::SharedString {
        match self {
            ToolId::Plugin(t) => t.title.clone().into(),
            _ => crate::locale::text_in_context("tool window", self.label()),
        }
    }

    /// What tells the tool window from the others: the title of a plugin's may be that of another one.
    pub fn name(self) -> &'static str {
        match self {
            ToolId::Plugin(t) => &t.key,
            _ => self.label(),
        }
    }

    /// Structure stands below Project, in the lower half of the left side.
    pub fn is_left_low(self) -> bool {
        match self {
            ToolId::Plugin(t) => t.location == "left" && t.secondary,
            _ => matches!(self, ToolId::Structure | ToolId::Bookmarks),
        }
    }

    pub fn is_left(self) -> bool {
        if let ToolId::Plugin(t) = self {
            return t.location == "left";
        }
        matches!(self, ToolId::Project | ToolId::Commit | ToolId::PullRequests | ToolId::Structure | ToolId::Bookmarks)
    }

    pub fn is_right(self) -> bool {
        if let ToolId::Plugin(t) = self {
            return t.location == "right";
        }
        matches!(
            self,
            ToolId::Hierarchy
                | ToolId::Gradle
                | ToolId::Maven
                | ToolId::Sbt
                | ToolId::Coverage
                | ToolId::Database
                | ToolId::RemoteHost
                | ToolId::Agent
                | ToolId::Cargo
                | ToolId::NpmScripts
                | ToolId::Endpoints
                | ToolId::FlutterProperties
                | ToolId::Plots
        )
    }

    /// The icon of the tool window's stripe button.
    pub fn icon(self) -> &'static str {
        match self {
            ToolId::Project => "toolwindow-project",
            ToolId::Commit => "toolwindow-commit",
            ToolId::Structure => "toolwindow-structure",
            ToolId::Bookmarks => "toolwindow-bookmarks",
            ToolId::Hierarchy => "toolwindow-hierarchy",
            ToolId::Git => "toolwindow-git",
            ToolId::Problems => "toolwindow-problems",
            ToolId::Todo => "toolwindow-todo",
            ToolId::PythonPackages => "package",
            ToolId::PythonConsole => "file-python",
            ToolId::Plots => "file-image",
            ToolId::Pipelines => "toolwindow-services",
            ToolId::MergeRequests => "branch",
            ToolId::Actions => "github",
            ToolId::PullRequests => "toolwindow-pull-requests",
            ToolId::Search => "toolwindow-find",
            ToolId::Terminal => "toolwindow-terminal",
            ToolId::Run => "toolwindow-run",
            ToolId::Debug => "toolwindow-debug",
            ToolId::Build => "toolwindow-build",
            ToolId::Gradle => "toolwindow-gradle",
            ToolId::Maven => "toolwindow-maven",
            ToolId::Sbt => "toolwindow-sbt",
            ToolId::Inspection => "toolwindow-inspection",
            ToolId::Coverage => "toolwindow-coverage",
            ToolId::UnitTests => "toolwindow-unit-tests",
            ToolId::Database => "toolwindow-database",
            ToolId::RemoteHost => "toolwindow-remote-host",
            ToolId::Services => "toolwindow-services",
            ToolId::JupyterVariables => "toolwindow-jupyter",
            ToolId::Agent => "toolwindow-agents",
            ToolId::Cargo => "file-cargo",
            ToolId::NpmScripts => "file-npm",
            ToolId::Endpoints => "toolwindow-endpoints",
            ToolId::Logcat => "toolwindow-logcat",
            ToolId::LspConsole => "toolwindow-logcat",
            ToolId::FlutterProperties => "file-dart",
            ToolId::Ports => "toolwindow-remote-host",
            ToolId::Plugin(_) => "plugin",
        }
    }

    /// The tools whose stripe button shows from the start.
    pub const PINNED: [ToolId; 6] =
        [ToolId::Project, ToolId::Commit, ToolId::Structure, ToolId::Terminal, ToolId::Problems, ToolId::Git];

    /// The action that shows the tool window, for the keys in its tooltip.
    pub fn action(self) -> Option<Box<dyn Action>> {
        use crate::menus::*;
        match self {
            ToolId::Project => Some(Box::new(ViewProject)),
            ToolId::Bookmarks => Some(Box::new(ViewBookmarks)),
            ToolId::Search => Some(Box::new(ViewFind)),
            ToolId::Run => Some(Box::new(ViewRun)),
            ToolId::Debug => Some(Box::new(ViewDebug)),
            ToolId::Problems => Some(Box::new(ViewProblems)),
            ToolId::Structure => Some(Box::new(ViewStructure)),
            ToolId::Services => Some(Box::new(crate::services::ViewServices)),
            ToolId::Git => Some(Box::new(ViewGit)),
            ToolId::Commit => Some(Box::new(ViewCommit)),
            ToolId::Terminal => Some(Box::new(ViewTerminal)),
            ToolId::Build
            | ToolId::Hierarchy
            | ToolId::Todo
            | ToolId::PythonPackages
            | ToolId::PythonConsole
            | ToolId::Plots
            | ToolId::Pipelines
            | ToolId::MergeRequests
            | ToolId::Actions
            | ToolId::PullRequests
            | ToolId::Cargo
            | ToolId::NpmScripts
            | ToolId::Endpoints
            | ToolId::Database
            | ToolId::RemoteHost
            | ToolId::JupyterVariables
            | ToolId::Agent
            | ToolId::Gradle
            | ToolId::Maven
            | ToolId::Sbt
            | ToolId::Inspection
            | ToolId::Coverage
            | ToolId::UnitTests
            | ToolId::FlutterProperties
            | ToolId::Logcat
            | ToolId::LspConsole
            | ToolId::Ports
            | ToolId::Plugin(_) => None,
        }
    }
}

/// The Trusted Locations row of the gear menu, past the rows of its submenus.
const GEAR_TRUST: usize = 1000;

/// The tallest bottom panel: the title bar, the status bar and a few lines of editor always stay.
pub fn bottom_max(window_height: Pixels) -> Pixels {
    (window_height - metrics::titlebar() - metrics::statusbar() - px(160.)).clamp(px(80.), px(900.))
}

pub struct ProjectState {
    pub root: PathBuf,
    pub name: String,
    pub trusted: bool,
    /// "Stay restricted" was chosen: the banner stays away, the project stays untrusted.
    pub banner_dismissed: bool,
    /// The root is a linked Git worktree: the window title names its branch.
    pub linked_worktree: bool,
}

#[derive(Clone, Copy)]
enum ChromePart {
    Title,
    Left,
    Right,
}

struct WorkspaceChrome {
    owner: WeakEntity<Workspace>,
    part: ChromePart,
}

impl Render for WorkspaceChrome {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner
            .update(cx, |ws, cx| match self.part {
                ChromePart::Title => ws.render_title(window, cx),
                ChromePart::Left => ws.render_left_strip(cx),
                ChromePart::Right => ws.render_right_strip(cx),
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

pub struct Workspace {
    chrome: [Entity<WorkspaceChrome>; 3],
    focus: FocusHandle,
    /// The focus of each tool window as a whole, to tell which one the keyboard is in.
    tool_focus: HashMap<ToolId, FocusHandle>,
    hidden: windowing::Hidden,
    /// The window title as last set.
    title: String,
    /// The quick list on screen.
    pub(crate) quick_list: Option<crate::quicklists::Popup>,
    pub(crate) backend: Backend,
    intel: Entity<Intel>,
    tool_prompts: Entity<crate::toolprompt::ToolPrompts>,
    breakpoints: Entity<Breakpoints>,
    /// The background image of the project's own settings.
    pub(crate) own_background: Option<ide_core::settings::BackgroundImageSettings>,
    debugger: Entity<Debugger>,
    recovery: Recovery,
    pub(crate) project: Option<ProjectState>,
    /// The folder being opened or open (canonical), so a second request for it finds this window.
    claim: Option<PathBuf>,
    /// The connection to the machine the project is on, and the password or passphrase it asks for.
    remote: Option<Entity<crate::remote::RemoteSession>>,
    remote_secret: Entity<InputState>,
    loading: bool,
    /// Files asked for while the project was still loading.
    pending: Vec<PathBuf>,
    welcome: Entity<Welcome>,
    tree: Entity<Tree>,
    pub(crate) editors: Entity<EditorArea>,
    build: Entity<crate::build::BuildPanel>,
    gradle: Entity<crate::gradle::GradlePanel>,
    maven: Entity<crate::maven::MavenPanel>,
    sbt: Entity<crate::sbt::SbtPanel>,
    load_changes: Entity<crate::loadchanges::LoadChanges>,
    term: Entity<TermPanel>,
    detached_terminal: Option<AnyWindowHandle>,
    pub(crate) overlay: Entity<Overlay>,
    pub(crate) run_bar: Entity<RunBar>,
    unity: Entity<crate::unity::UnityBar>,
    /// Widths and heights the user dragged; kept for the session even while a tool window is hidden.
    side_split: Entity<ResizableState>,
    low_split: Entity<ResizableState>,
    bottom_split: Entity<ResizableState>,
    /// Side width and bottom height of the session, still to be applied once the panels have a size.
    sizes: (Option<f32>, Option<f32>),
    sizes_pending: bool,
    quick: Entity<QuickOpen>,
    everywhere: Entity<crate::everywhere::Everywhere>,
    find_popup: Entity<FindPopup>,
    pub(crate) http: crate::httpclient::State,
    /// The callers Find Clients found; they are listed in the next frame, which has a window.
    pub(crate) clients_pending: Option<crate::endpoints::Clients>,
    /// A notebook the editor area was asked to open; it opens in the next frame, which has a window.
    notebook_pending: Option<PathBuf>,
    assembly_pending: Option<PathBuf>,
    large_table_pending: Option<PathBuf>,
    /// Ids of the script configurations whose start waits for their Node.js version.
    scripts_waiting: HashSet<String>,
    /// The pick list of New Scratch File, Run Anything and New from Template.
    pub(crate) chooser: Entity<crate::chooser::Chooser>,
    deployment_conflicts: std::collections::VecDeque<ide_core::event::DeploymentConflict>,
    pub(crate) plugin_prompts: crate::plugins::prompts::Prompts,
    plugin_navigation: Entity<crate::plugins::navigation::Navigation>,
    pub(crate) plugin_events: crate::plugins::events::Events,
    pub(crate) plugin_debugs: Vec<crate::plugins::requests::PluginDebug>,
    search_panel: Entity<SearchPanel>,
    double_shift: crate::everywhere::DoubleShift,
    double_ctrl: crate::everywhere::DoubleShift,
    git_bar: Entity<GitBar>,
    sync_dialog: Entity<SyncDialog>,
    gitlab: Entity<crate::gitlab::GitLab>,
    gitlab_dialogs: GitLabDialogs,
    conflicts: Entity<ConflictsDialog>,
    project_widget: Entity<crate::titlebar::ProjectWidget>,
    pub(crate) status_bar: Entity<crate::statusbar::StatusBar>,
    status_branch: Entity<GitBar>,
    /// The tool windows; [`Workspace::make_panel`] adds those that wait for their first use.
    panels: Vec<(ToolId, AnyView)>,
    left: Option<ToolId>,
    left_low: Option<ToolId>,
    right: Option<ToolId>,
    bottom: Option<ToolId>,
    bookmark_check: Option<Task<()>>,
    bookmarks_popup: Option<Point<Pixels>>,
    bookmarks: Entity<crate::bookmarks::Bookmarks>,
    /// Tools whose stripe button stays; the others are under More Tool Windows until opened.
    pinned: std::collections::HashSet<ToolId>,
    plugin_tools: Vec<ToolId>,
    /// The ids of the threads of a plugin's review diff, by its session.
    pub(crate) review_ids: HashMap<String, std::rc::Rc<std::cell::RefCell<Vec<String>>>>,
    pub(crate) plugin_panels: HashMap<String, Entity<crate::plugins::view::PluginViewPanel>>,
    pub(crate) view_badges: HashMap<(String, String), String>,
    /// The plugins' tool windows whose stripe button was hidden, and those of the left, its lower half, the bottom and
    /// the right that open once their plugin is there.
    hidden_tools: std::collections::HashSet<String>,
    absent_tools: [Option<String>; 4],
    more: Option<Point<Pixels>>,
    stripe_menu: Option<(ToolId, Point<Pixels>)>,
    pub(crate) gear: Option<Point<Pixels>>,
    pub(crate) toolbar_menu: Option<Point<Pixels>>,
    pub(crate) toolbar_dialog: Option<WeakEntity<crate::tbdialog::ToolbarDialog>>,
    /// View > Recent Changes: where the list stands and its entries (newest first).
    recent: Option<(Point<Pixels>, Vec<ide_workspace::HistoryEntry>)>,
    recent_marked: Option<PathBuf>,
    maximized: Option<ToolId>,
    options_menu: Option<(ToolId, Point<Pixels>)>,
    /// x, y, width, height of the window while it is not zoomed or full screen.
    window_place: Option<[f32; 4]>,
    /// The project whose editor session is kept up to date; none while it loads.
    session_root: Option<PathBuf>,
    /// Keep the last choice while run configurations are still being discovered.
    session_run_config: Option<String>,
    /// The project (its claim) this window opened beside the window that has it: that one keeps the saved tabs.
    sharing: Option<PathBuf>,
    contexts: contexts::Tracker,
    python_project: Option<Entity<crate::newpyproject::NewPythonProjectDialog>>,
    new_crate: Option<Entity<crate::newcrate::NewCrateDialog>>,
    export_html: Option<WeakEntity<crate::exporthtml::ExportHtmlDialog>>,
    session_task: Option<Task<()>>,
    /// Settings › Trusted Locations, while open.
    trust_dialog: Option<Entity<crate::trust::TrustedLocations>>,
    /// Show Publish Order of a Cargo package, while open.
    publish_order: Option<Entity<crate::publishorder::PublishOrder>>,
    publish_restore: Option<FocusHandle>,
    /// Deployment Configuration, Sync with Deployed or a password question.
    deploy_dialog: Option<AnyView>,
    /// Credential prompts of `ssh`, `git` and `svn`, shown while this window is the active one.
    askpass: Entity<crate::askpass::Askpass>,
    deploy_restore: Option<FocusHandle>,
    /// The first-open question about trusting the project, while unanswered.
    trust_question: Option<Entity<crate::trust::TrustQuestion>>,
    /// What's New shown in place of the Welcome screen, while no project is open.
    whats_new: Option<Entity<crate::whatsnew::WhatsNewPage>>,
    /// What's New waits for the project that is loading.
    whats_new_pending: bool,
    /// The Plugins page shown in place of the Welcome screen, while no project is open.
    welcome_plugins: Option<Entity<crate::plugins::PluginsPage>>,
    /// The Plugins page this window listens to.
    plugins_subscription: Option<(EntityId, Subscription)>,
    /// The MCP tool call waiting for Allow / Deny, and the ones queued behind it.
    mcp_confirm: Option<Entity<crate::mcp::Confirm>>,
    mcp_queue: Vec<(u32, ide_core::event::McpUiRequest)>,
    /// The open editors the MCP server was last told, the report on its way, and the focused editor watched.
    mcp_reported: Option<String>,
    mcp_report: crate::debounce::Debounce,
    mcp_watch: Option<(EntityId, Subscription)>,
    /// The text tab used last: the view that showed it and the tab it belongs to.
    mcp_last_text: Option<(WeakEntity<DocView>, WeakEntity<DocView>)>,
    /// File › New Project, while open.
    new_project: Option<Entity<crate::newproject::NewProjectDialog>>,
    _subscriptions: Vec<Subscription>,
    /// The subscriptions of the agent tasks open in editor tabs, by tab key.
    agent_tabs: HashMap<String, Vec<Subscription>>,
    pub(crate) gfx: crate::gfx::Quiet,
    pub(crate) view_mode: crate::modes::Mode,
    pub(crate) presentation_zoom: Option<i32>,
    pub(crate) assistant_on: bool,
    pub(crate) assistant_seconds: u32,
    pub(crate) presented: Option<(crate::modes::Presented, Task<()>)>,
    pub(crate) presented_count: u64,
}

/// The dialogs of Git › GitLab, each made when it is first asked for.
#[derive(Default)]
struct GitLabDialogs {
    accounts: Option<Entity<crate::gitlab::accounts::AccountsDialog>>,
    clone: Option<Entity<crate::gitlab::clone::CloneDialog>>,
    share: Option<Entity<crate::gitlab::share::ShareDialog>>,
    create_mr: Option<Entity<crate::gitlab::create_mr::CreateMrDialog>>,
    snippet: Option<Entity<crate::gitlab::snippet::SnippetDialog>>,
}

impl GitLabDialogs {
    fn views(&self) -> Vec<AnyView> {
        [
            self.accounts.clone().map(AnyView::from),
            self.clone.clone().map(AnyView::from),
            self.share.clone().map(AnyView::from),
            self.create_mr.clone().map(AnyView::from),
            self.snippet.clone().map(AnyView::from),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

impl Workspace {
    pub fn gfx(&mut self) -> &mut crate::gfx::Quiet {
        &mut self.gfx
    }

    pub fn new(start: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let backend = Backend::for_window(cx);
        Self::with_backend(backend, start, window, cx)
    }

    fn with_backend(backend: Backend, start: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        crate::theme::attach(window, cx);
        crate::gfx::set_drawables(window);
        crate::plugins::report_ui(&backend, cx);
        crate::plugins::links::install(cx);
        cx.observe_global::<theme::Palette>(|this, cx| crate::plugins::report_ui(&this.backend, cx)).detach();
        let intel = cx.new(|cx| Intel::new(&backend, cx));
        let breakpoints = cx.new(|_| Breakpoints::new(backend.clone()));
        let debugger = cx.new(|cx| Debugger::new(backend.clone(), breakpoints.clone(), intel.clone(), cx));
        let bookmarks = cx.new(|_| crate::bookmarks::Bookmarks::new(backend.dirs.data.clone()));
        crate::settingsync::startup(&backend, cx);
        let load_changes = cx.new(|_| crate::loadchanges::LoadChanges::default());
        let services = Services {
            backend: backend.clone(),
            intel: intel.clone(),
            breakpoints: breakpoints.clone(),
            bookmarks: bookmarks.clone(),
            debugger: debugger.clone(),
            recovery: Recovery::new(backend.store.clone()),
            requirements: cx.new(|cx| crate::requirements::Requirements::new(backend.clone(), intel.clone(), cx)),
            load_changes: load_changes.clone(),
        };
        let recovery = services.recovery.clone();
        let weak = cx.entity().downgrade();
        let overlay = cx.new(Overlay::new);
        let plugin_navigation = cx.new(|cx| crate::plugins::navigation::Navigation::new(backend.clone(), cx));
        let tool_prompts =
            cx.new(|cx| crate::toolprompt::ToolPrompts::new(backend.clone(), overlay.clone(), &intel, cx));
        let editors = cx.new(|cx| EditorArea::new(overlay.clone(), services, cx));
        let tree = cx.new(|cx| Tree::new(overlay.clone(), editors.clone(), backend.clone(), window, cx));
        tree.update(cx, |t, _| t.set_bookmarks(bookmarks.clone()));
        let welcome = cx.new(|cx| Welcome::new(backend.clone(), cx));
        let run = cx.new(|cx| Run::new(weak.clone(), backend.clone(), cx));
        tree.update(cx, |t, _| t.set_runs(&run));
        let term = cx.new(|cx| TermPanel::new(weak.clone(), backend.clone(), cx));
        let build = cx.new(|cx| crate::build::BuildPanel::new(weak.clone(), backend.clone(), cx));
        let gradle =
            cx.new(|cx| crate::gradle::GradlePanel::new(weak.clone(), backend.clone(), load_changes.clone(), cx));
        let maven = cx.new(|cx| crate::maven::MavenPanel::new(weak.clone(), backend.clone(), load_changes.clone(), cx));
        tree.update(cx, |t, _| t.set_maven(maven.clone()));
        let sbt = cx.new(|cx| crate::sbt::SbtPanel::new(weak.clone(), backend.clone(), load_changes.clone(), cx));
        let run_bar = cx.new(|cx| RunBar::new(run.clone(), weak.clone(), debugger.clone(), window, cx));
        let unity = cx.new(|_| crate::unity::UnityBar::new(backend.clone(), weak.clone()));
        let quick = cx.new(|cx| QuickOpen::new(backend.clone(), intel.clone(), window, cx));
        quick.update(cx, |q, _| {
            let editors = editors.clone();
            q.set_open_text(move |path, cx| {
                editors.read(cx).tabs().iter().find(|t| t.read(cx).path == path).map(|t| t.read(cx).text(cx))
            });
        });
        let everywhere = cx.new(|cx| crate::everywhere::Everywhere::new(backend.clone(), intel.clone(), window, cx));
        let git = cx.new(|cx| Git::new(weak.clone(), backend.clone(), cx));
        let sync_dialog = cx.new(|cx| SyncDialog::new(git.clone(), window, cx));
        let conflicts = cx.new(|cx| ConflictsDialog::new(git.clone(), cx));
        let gitlab = cx.new(|cx| crate::gitlab::GitLab::new(backend.clone(), editors.clone(), cx));
        let git_bar = cx.new(|cx| GitBar::new(git.clone(), window, cx));
        let project_widget = cx.new(|_| crate::titlebar::ProjectWidget::new(weak.clone(), backend.clone()));
        let status_branch = cx.new(|cx| GitBar::new_up(git.clone(), window, cx));
        for bar in [&git_bar, &status_branch] {
            let badge = cx.new(|cx| crate::gitlab::commit_status::PipelineBadge::new(gitlab.clone(), git.clone(), cx));
            bar.update(cx, |b, cx| b.set_badge(badge.into(), cx));
            let (linked, ws) = (gitlab.clone(), weak.clone());
            bar.update(cx, |b, _| {
                b.add_action(crate::git::ExtraAction {
                    id: "git-act-gitlab-mr",
                    icon: "branch",
                    label: "Create Merge Request\u{2026}",
                    shown: std::rc::Rc::new(move |cx| linked.read(cx).link.is_some()),
                    run: std::rc::Rc::new(move |window, cx| {
                        ws.update(cx, |w, cx| w.show_create_merge_request(window, cx)).ok();
                    }),
                })
            });
        }
        let status_bar = cx.new(|cx| {
            crate::statusbar::StatusBar::new(
                weak.clone(),
                editors.clone(),
                overlay.clone(),
                intel.clone(),
                status_branch.clone(),
                backend.clone(),
                window,
                cx,
            )
        });
        let search_panel = cx.new(|cx| SearchPanel::new(overlay.clone(), backend.clone(), intel.clone(), window, cx));
        let find_popup = cx.new(|cx| FindPopup::new(overlay.clone(), backend.clone(), intel.clone(), window, cx));
        search_panel.update(cx, |p, _| p.workspace = Some(weak.clone()));
        find_popup.read(cx).panel().clone().update(cx, |p, _| p.workspace = Some(weak.clone()));
        let chooser = cx.new(|cx| crate::chooser::Chooser::new(window, cx));
        let database = cx.new(|cx| crate::db::DatabasePanel::new(backend.clone(), overlay.clone(), cx));
        let remote_host = cx.new(|cx| crate::deploy::RemoteHostPanel::new(backend.clone(), cx));
        let services = cx.new(|cx| crate::services::ServicesPanel::new(backend.clone(), cx));
        let cargo = cx.new(|cx| crate::cargo::CargoPanel::new(backend.clone(), window, cx));
        let npm_scripts = cx.new(|cx| crate::npmscripts::NpmPanel::new(run.clone(), weak.clone(), cx));
        let endpoints = cx.new(|cx| crate::endpoints::EndpointsPanel::new(backend.clone(), weak.clone(), window, cx));
        let unit_tests = cx.new(|cx| crate::unittests::UnitTestsPanel::new(backend.clone(), run.clone(), cx));
        let agent = cx.new(|cx| crate::agent::AgentPanel::new(backend.clone(), overlay.clone(), window, cx));
        agent.update(cx, |a, cx| a.follow_editors(&editors, cx));
        let askpass = cx.new(|cx| crate::askpass::Askpass::new(backend.clone(), window, cx));
        let panels: Vec<(ToolId, AnyView)> = vec![
            (ToolId::Cargo, cargo.clone().into()),
            (ToolId::NpmScripts, npm_scripts.clone().into()),
            (ToolId::Endpoints, endpoints.clone().into()),
            (ToolId::UnitTests, unit_tests.clone().into()),
            (ToolId::Project, tree.clone().into()),
            (ToolId::Structure, cx.new(|cx| crate::structure::StructurePanel::new(editors.clone(), window, cx)).into()),
            (
                ToolId::Bookmarks,
                cx.new(|cx| {
                    crate::bookmarks::BookmarksPanel::new(
                        editors.clone(),
                        bookmarks.clone(),
                        overlay.clone(),
                        breakpoints.clone(),
                        cx,
                    )
                })
                .into(),
            ),
            (
                ToolId::Hierarchy,
                cx.new(|_| crate::hierarchy::HierarchyPanel::new(editors.clone(), backend.clone())).into(),
            ),
            (ToolId::Commit, cx.new(|cx| CommitPanel::new(git.clone(), weak.clone(), window, cx)).into()),
            (
                ToolId::Git,
                cx.new(|cx| {
                    let mut log = LogPanel::new(git.clone(), weak.clone(), window, cx);
                    log.set_gitlab(gitlab.clone(), cx);
                    log
                })
                .into(),
            ),
            (
                ToolId::Problems,
                cx.new(|cx| ProblemsPanel::new(backend.clone(), intel.clone(), editors.clone(), cx)).into(),
            ),
            (
                ToolId::Todo,
                cx.new(|cx| crate::todo::TodoPanel::new(backend.clone(), editors.clone(), window, cx)).into(),
            ),
            (
                ToolId::Inspection,
                cx.new(|cx| {
                    crate::inspect::InspectPanel::new(weak.clone(), backend.clone(), editors.clone(), intel.clone(), cx)
                })
                .into(),
            ),
            (
                ToolId::Coverage,
                cx.new(|cx| crate::coverage::CoveragePanel::new(backend.clone(), editors.clone(), cx)).into(),
            ),
            (
                ToolId::PythonPackages,
                cx.new(|cx| {
                    let (b, e, o) = (backend.clone(), editors.clone(), overlay.clone());
                    crate::pypackages::PackagesPanel::new(b, e, o, weak.clone(), window, cx)
                })
                .into(),
            ),
            (
                ToolId::PythonConsole,
                cx.new(|cx| {
                    crate::pyconsole::ConsolePanel::new(backend.clone(), editors.clone(), weak.clone(), window, cx)
                })
                .into(),
            ),
            (ToolId::Plots, cx.new(|cx| crate::plots::PlotsPanel::new(backend.clone(), weak.clone(), cx)).into()),
            (
                ToolId::Actions,
                cx.new(|cx| crate::github::actions::ActionsPanel::new(git.clone(), backend.clone(), cx)).into(),
            ),
            (
                ToolId::PullRequests,
                cx.new(|cx| {
                    crate::github::pulls::PullRequestsPanel::new(git.clone(), backend.clone(), weak.clone(), window, cx)
                })
                .into(),
            ),
            (
                ToolId::FlutterProperties,
                cx.new(|cx| crate::flutter::properties::Properties::new(editors.clone(), cx)).into(),
            ),
            (
                ToolId::LspConsole,
                cx.new(|cx| crate::lspconsole::LspConsolePanel::new(backend.clone(), &intel, cx)).into(),
            ),
            (ToolId::Search, search_panel.clone().into()),
            (ToolId::Database, database.clone().into()),
            (ToolId::RemoteHost, remote_host.clone().into()),
            (ToolId::Ports, cx.new(crate::remote::PortsPanel::new).into()),
            (ToolId::JupyterVariables, cx.new(|cx| crate::notebook::VariablesPanel::new(backend.clone(), cx)).into()),
            (ToolId::Agent, agent.clone().into()),
            (ToolId::Services, services.clone().into()),
            (ToolId::Terminal, term.clone().into()),
            (ToolId::Build, build.clone().into()),
            (ToolId::Gradle, gradle.clone().into()),
            (ToolId::Maven, maven.clone().into()),
            (ToolId::Sbt, sbt.clone().into()),
            (ToolId::Run, run.clone().into()),
            (
                ToolId::Debug,
                cx.new(|cx| DebugPanel::new(weak.clone(), debugger.clone(), breakpoints.clone(), window, cx)).into(),
            ),
        ];
        let interpreters = status_bar.read(cx).interpreters().downgrade();
        intel.update(cx, |i, _| i.interpreters = Some(interpreters));
        let rubies = status_bar.read(cx).rubies().clone();
        let subscriptions = vec![
            cx.subscribe_in(&agent, window, |this, _, event, window, cx| this.agent_event(event, window, cx)),
            cx.subscribe_in(&services, window, |this, _, event, window, cx| this.services_event(event, window, cx)),
            cx.subscribe_in(&remote_host, window, |this, _, event: &crate::deploy::RemoteHostEvent, window, cx| {
                use crate::deploy::RemoteHostEvent as E;
                match event {
                    E::Configure => this.deployment_configuration(window, cx),
                    E::Load(server) => this.remote_host_load(server.clone(), window, cx),
                    E::Open(server, entry) => this.remote_host_open(server.clone(), entry.clone(), window, cx),
                    E::Compare(..) | E::Sync(..) | E::Terminal(..) => this.remote_host_action(event, window, cx),
                }
            }),
            cx.subscribe_in(&database, window, |this, _, event: &crate::db::DatabaseEvent, window, cx| match event {
                crate::db::DatabaseEvent::Diagram(source, schema, table) => {
                    this.open_db_table(source.clone(), schema.clone(), table.clone(), window, cx);
                    let key = crate::db::table_key(&source.id, schema, table);
                    if let Some(t) =
                        this.editors.read(cx).extra(&key).and_then(|v| v.downcast::<crate::db::TableView>().ok())
                    {
                        t.update(cx, |v, cx| v.show_diagram(cx));
                    }
                }
                crate::db::DatabaseEvent::OpenConsole(source) => this.open_db_console(source.clone(), window, cx),
                crate::db::DatabaseEvent::OpenTable(source, schema, table, column) => {
                    this.open_db_table(source.clone(), schema.clone(), table.clone(), window, cx);
                    let key = crate::db::table_key(&source.id, schema, table);
                    if let Some(column) = column.clone()
                        && let Some(view) = this.editors.read(cx).extra(&key)
                        && let Ok(view) = view.downcast::<crate::db::TableView>()
                    {
                        view.update(cx, |v, cx| v.show_column(column, cx));
                    }
                }
            }),
            // A change of the project Ruby starts a new IRB on it.
            cx.subscribe(&rubies, |this, _, event: &crate::rubies::RubiesEvent, cx| {
                if let crate::rubies::RubiesEvent::Selected(_) = event {
                    crate::irb::restart_if_running(this, cx);
                }
            }),
            cx.observe_window_bounds(window, |this, window, cx| {
                if let WindowBounds::Windowed(b) = window.window_bounds() {
                    let f = |p: Pixels| f32::from(p);
                    this.window_place = Some([f(b.origin.x), f(b.origin.y), f(b.size.width), f(b.size.height)]);
                    this.schedule_session_save(cx);
                }
            }),
            cx.subscribe_in(&tree, window, |this, _, event: &TreeEvent, window, cx| match event {
                // A V8 CPU profile or JFR recording opens in a Profiler tab, as File › Open Profiler Snapshot does.
                TreeEvent::Open(path) if path.extension().is_some_and(|e| e == "cpuprofile" || e == "jfr") => {
                    crate::profiler::open_snapshot(this, path.clone(), cx)
                }
                TreeEvent::Open(path) => this.open_file(path.clone(), None, window, cx),
                TreeEvent::InFile(path, command) => this.in_file(path.clone(), *command, window, cx),
                TreeEvent::Preview(path) => {
                    this.editors.update(cx, |area, cx| area.open_preview(path.clone(), window, cx));
                    let focus = this.tree.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                TreeEvent::Peek(path) => {
                    this.editors.update(cx, |area, cx| area.peek(path.clone(), window, cx));
                    let focus = this.tree.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                }
                TreeEvent::Usages(title, places) => {
                    this.intel.update(cx, |i, cx| i.references(title.clone(), places.clone(), cx));
                }
                TreeEvent::Git(crate::tree::GitCommand::History, paths) => {
                    if let Some(path) = paths.first() {
                        this.show_file_history(path.clone(), cx);
                    }
                }
                TreeEvent::Git(crate::tree::GitCommand::LocalHistory, paths) => {
                    if let Some(path) = paths.first() {
                        this.open_local_history(path.clone(), window, cx);
                    }
                }
                TreeEvent::Git(crate::tree::GitCommand::Compare, paths) => {
                    let (ws, paths) = (cx.weak_entity(), paths.clone());
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.compare_with_revision(paths, window, cx)).ok();
                    });
                }
                TreeEvent::Git(crate::tree::GitCommand::Svn(command), paths) => {
                    let (ws, command, paths) = (cx.weak_entity(), *command, paths.clone());
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.svn_command(command, paths, window, cx)).ok();
                    });
                }
                TreeEvent::Git(crate::tree::GitCommand::PutLabel, _) => this.put_label(window, cx),
                TreeEvent::Git(command, paths) => {
                    let (git, paths) = (this.git(cx), paths.clone());
                    let command = *command;
                    window.defer(cx, move |window, cx| {
                        git.update(cx, |g, cx| match command {
                            crate::tree::GitCommand::Add => g.stage(paths, cx),
                            crate::tree::GitCommand::Unstage => g.unstage(paths, cx),
                            crate::tree::GitCommand::Rollback => g.confirm_rollback(paths, window, cx),
                            crate::tree::GitCommand::History
                            | crate::tree::GitCommand::Compare
                            | crate::tree::GitCommand::Svn(_)
                            | crate::tree::GitCommand::LocalHistory
                            | crate::tree::GitCommand::PutLabel => {}
                        })
                    })
                }
                TreeEvent::Created(paths) => this.git_created(paths.clone(), true, window, cx),
                TreeEvent::Deleted(paths) => this.git_created(paths.clone(), false, window, cx),
                TreeEvent::CompareFiles(paths) => this.compare_files(paths.clone(), window, cx),
                TreeEvent::CompareDirectories(left, right) => {
                    let (left, right) = (left.clone(), right.clone());
                    let ws = cx.weak_entity();
                    window.defer(cx, move |window, cx| {
                        ws.update(cx, |w, cx| w.compare_directories(left, right, window, cx)).ok();
                    });
                }
                TreeEvent::OpenProject(dir) => this.open_project(dir.clone(), None, window, cx),
                TreeEvent::Terminal(dir) => {
                    this.show_tool(ToolId::Terminal, cx);
                    let dir = dir.clone();
                    this.in_terminal_window(window, cx, move |t, window, cx| t.new_tab_in(None, Some(dir), window, cx));
                }
                TreeEvent::Run(config) => {
                    let config = this.listed(config, cx);
                    this.when_node_known(config, ToolId::Run, cx, |this, config, cx| this.run_config(config, cx))
                }
                TreeEvent::ExternalTool(tool, path) => this.run_external_tool_on(tool, Some(path.clone()), cx),
                TreeEvent::GoModule(op, path) => this.go_module(*op, path.clone(), window, cx),
                TreeEvent::Debug(config) => {
                    let config = this.listed(config, cx);
                    this.when_node_known(config, ToolId::Debug, cx, Self::debug_config)
                }
                TreeEvent::NewResourceBundle(folder) => {
                    crate::resbundle::open(this, folder.clone(), window, cx);
                }
                TreeEvent::ChooseRustParent { module, body, parents, dir } => {
                    let label = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().into_owned());
                    let items = parents.iter().filter_map(label).map(crate::chooser::Item::new).collect();
                    let (tree, module, body) = (this.tree.clone(), module.clone(), body.clone());
                    let (parents, dir) = (parents.clone(), dir.clone());
                    let pick = move |picked, window: &mut Window, cx: &mut App| {
                        let crate::chooser::Picked::Item(i) = picked else { return };
                        let (module, body, parent) = (module.clone(), body.clone(), parents[i].clone());
                        let dir = dir.clone();
                        tree.update(cx, |t, cx| t.create_rust_module(module, body, parent, dir, window, cx));
                    };
                    let title = crate::locale::text("Choose Parent Module");
                    this.chooser().clone().update(cx, |c, cx| {
                        c.show(title, crate::locale::text("Module"), items, false, pick, window, cx)
                    });
                }
                TreeEvent::NewCrate { workspace, folder } => {
                    this.new_cargo_crate(workspace.clone(), folder.clone(), window, cx)
                }
                TreeEvent::SwiftPackage(operation, path) => this.swift_package(*operation, Some(path.clone()), cx),
                TreeEvent::InstallDependencies(path) => crate::installdeps::start(this, Some(path.clone()), cx),
                TreeEvent::AddDotnetProject(place) => this.add_dotnet_project(place.clone(), window, cx),
                TreeEvent::Dotnet(command, path) => {
                    crate::dotnetcmds::run(this, *command, Some(path.clone()), window, cx)
                }
                TreeEvent::SyncRequirements(path) => crate::reqsync::start(this, Some(path.clone()), window, cx),
                TreeEvent::XcodeContainer { path, delete_derived_data } => {
                    use crate::run::xcode::Operation;
                    let action = if *delete_derived_data { Operation::Delete } else { Operation::Clean };
                    let run = this.run_bar.read(cx).run().clone();
                    let path = path.clone();
                    cx.defer(move |cx| run.update(cx, |r, cx| r.xcode_action_on(action, Some(&path), cx)));
                }
            }),
            cx.subscribe_in(&cargo, window, |this, _, event: &crate::cargo::CargoEvent, window, cx| match event {
                crate::cargo::CargoEvent::Run(config) => {
                    let run = this.run_bar.read(cx).run().clone();
                    this.show_tool(ToolId::Run, cx);
                    let config = (**config).clone();
                    cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
                }
                crate::cargo::CargoEvent::Debug(config) => {
                    let debugger = this.debugger.clone();
                    let config = (**config).clone();
                    cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
                }
                crate::cargo::CargoEvent::Open(path) => {
                    let path = path.clone();
                    this.intel.update(cx, |i, cx| i.open(path, None, cx));
                }
                crate::cargo::CargoEvent::SelectMember => {
                    this.notify(Level::Info, "Select a workspace member in the Cargo window", cx)
                }
                crate::cargo::CargoEvent::PublishOrder(package, plan) => {
                    this.show_publish_order(package.clone(), (**plan).clone(), window, cx)
                }
            }),
            cx.subscribe_in(&endpoints, window, |this, _, event: &crate::endpoints::EndpointsEvent, window, cx| {
                this.endpoints_event(event, window, cx)
            }),
            cx.subscribe(&npm_scripts, |this, _, event: &crate::npmscripts::NpmEvent, cx| match event {
                crate::npmscripts::NpmEvent::Run(config) => {
                    let run = this.run_bar.read(cx).run().clone();
                    this.show_tool(ToolId::Run, cx);
                    let config = (**config).clone();
                    cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
                }
                crate::npmscripts::NpmEvent::Debug(config) => {
                    let debugger = this.debugger.clone();
                    let config = (**config).clone();
                    cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
                }
                crate::npmscripts::NpmEvent::Open(path, at) => {
                    let (path, at) = (path.clone(), *at);
                    this.intel.update(cx, |i, cx| i.open(path, at, cx));
                }
            }),
            cx.subscribe(&unit_tests, |this, _, event: &crate::unittests::UnitTestsEvent, cx| {
                use crate::unittests::UnitTestsEvent as Event;
                match event {
                    Event::Run(configs) => {
                        let run = this.run_bar.read(cx).run().clone();
                        this.show_tool(ToolId::Run, cx);
                        let configs = configs.clone();
                        cx.defer(move |cx| run.update(cx, |r, cx| r.start_each(configs, cx)));
                    }
                    Event::Debug(config) => this.debug_config((**config).clone(), cx),
                    Event::Coverage(config) => crate::coverage::run(this, (**config).clone(), cx),
                    Event::Open(path, at) => {
                        let (path, at) = (path.clone(), *at);
                        this.intel.update(cx, |i, cx| i.open(path, at, cx));
                    }
                    Event::Tell(text) => this.notify(Level::Info, text.clone(), cx),
                }
            }),
            cx.subscribe(&git, |this, _, event: &crate::git::GitEvent, cx| match event {
                crate::git::GitEvent::Pushed(target) => this.offer_merge_request(target.clone(), cx),
                crate::git::GitEvent::CommittedClean(paths) => {
                    this.editors.update(cx, |a, cx| a.close_committed_diffs(paths, cx))
                }
                crate::git::GitEvent::RemotesChanged => this.gitlab.update(cx, |g, cx| g.reload(cx)),
                crate::git::GitEvent::Committed => this.agent_panel().update(cx, |p, cx| p.load_strip(cx)),
                _ => {}
            }),
            cx.subscribe_in(&welcome, window, |this, _, event: &WelcomeEvent, window, cx| match event {
                WelcomeEvent::Browse => this.browse(window, cx),
                WelcomeEvent::Remote => crate::remote::open(cx),
                WelcomeEvent::TrustedLocations => this.manage_trusted_locations(window, cx),
                WelcomeEvent::NewProject => this.new_project(window, cx),
                WelcomeEvent::NewPythonProject => this.new_python_project(window, cx),
                WelcomeEvent::Clone => {
                    this.get_from_vcs(window, cx);
                }
                WelcomeEvent::Open(path) => this.open_project(path.clone(), None, window, cx),
            }),
            cx.subscribe_in(&backend.events.clone(), window, |this, _, event: &BackendEvent, window, cx| {
                if let BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. }) = event {
                    if !created.is_empty() || !removed.is_empty() {
                        this.check_bookmarks(cx);
                    }
                    // The web closes the unmodified tabs of removed files; a path that is back (an atomic save) keeps its tab.
                    let back: Vec<PathBuf> = created.iter().chain(modified).map(|p| p.to_path_buf()).collect();
                    // Java conversion removes the source before its callback can report warnings and open
                    // the Kotlin file. Only suppress the watcher close, not an explicit close or project switch.
                    let open: Vec<PathBuf> = this
                        .editors
                        .read(cx)
                        .tabs()
                        .iter()
                        .map(|tab| tab.read(cx))
                        .filter(|view| !view.converting_to_kotlin)
                        .map(|view| view.path.clone())
                        .collect();
                    let manifests: Vec<PathBuf> =
                        back.iter().filter(|p| crate::npminstall::watched(p)).cloned().collect();
                    if !manifests.is_empty() {
                        this.check_npm_install(Some(manifests), cx);
                    }
                    for gone in removed.iter().filter(|g| open.iter().any(|t| t.starts_with(&***g))) {
                        // A folder that is back (replaced as a whole) may lack files that have a tab.
                        for tab in open
                            .iter()
                            .filter(|t| t.starts_with(&**gone) && !back.contains(t) && !this.backend.exists(t))
                        {
                            this.editors.update(cx, |a, cx| a.forget_under(tab, window, cx));
                        }
                    }
                }
                if let BackendEvent::Ide(IdeEvent::ExcludedDirsChanged { dirs }) = event {
                    // Only the folders are reported, a build changes thousands of files in them: look for the open files.
                    let gone: Vec<PathBuf> = {
                        let tabs = this.editors.read(cx).tabs().iter().map(|tab| tab.read(cx));
                        tabs.filter(|v| !v.converting_to_kotlin && dirs.iter().any(|d| v.path.starts_with(&**d)))
                            .map(|v| v.path.clone())
                            .collect()
                    };
                    for tab in gone.iter().filter(|p| !this.backend.exists(p)) {
                        this.editors.update(cx, |a, cx| a.forget_under(tab, window, cx));
                    }
                }
                this.on_backend(event, window, cx)
            }),
            cx.observe_in(&editors, window, |this, editors, window, cx| {
                if let Some(view) = editors.read(cx).active().cloned() {
                    let run = this.run_bar.read(cx).run().clone();
                    view.update(cx, |v, cx| crate::decor::adopt_runs(v, &run, cx));
                }
                let path = editors.read(cx).active().map(|v| v.read(cx).path.clone());
                // Restoring a layout changes focus several times while files open. This also
                // covers the final notification, when the last open has already finished.
                if this.contexts.switching_layout {
                    this.contexts.switching_layout = editors.read(cx).restoring();
                } else if path.is_some() && path != this.recent_marked {
                    this.save_on_switch(this.recent_marked.clone(), cx);
                }
                this.mark_recent(path.clone(), cx);
                this.tree.update(cx, |t, cx| t.follow(path, window, cx));
                this.schedule_mcp_report(window, cx);
                this.track_plugin_editors(cx);
                cx.notify()
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                this.gfx.activation(window, cx);
                this.schedule_mcp_report(window, cx);
                let files = this.files_settings();
                if window.is_window_active() {
                    crate::filelinks::front(this.project.as_ref().map(|p| p.root.as_path()), cx);
                    this.sync_mode_menus(cx);
                    crate::plugins::ui::sync_tools_menu(&this.backend, true, cx);
                    if files.sync_on_focus {
                        this.sync_from_disk(cx);
                    }
                } else {
                    if files.auto_save {
                        this.editors.update(cx, |e, cx| e.save_all(cx));
                    }
                    this.save_session(cx);
                }
            }),
            cx.observe_keystrokes(|this, ev, _, _| {
                this.double_shift.key(&ev.keystroke.key);
                this.double_ctrl.key(&ev.keystroke.key);
            }),
            cx.observe(&overlay, |_, _, cx| cx.notify()),
            cx.observe(&quick, |_, _, cx| cx.notify()),
            cx.observe(&everywhere, |_, _, cx| cx.notify()),
            cx.observe(&find_popup, |_, _, cx| cx.notify()),
            cx.subscribe_in(&find_popup, window, |this, popup, _: &PopupEvent, window, cx| {
                let from = popup.read(cx).panel().clone();
                this.show_tool(ToolId::Search, cx);
                this.search_panel.update(cx, |p, cx| p.adopt(&from, window, cx));
            }),
            cx.observe(&run, |this, run, cx| {
                for view in this.editors.read(cx).tabs().to_vec() {
                    view.update(cx, |v, cx| crate::decor::refresh_states(v, &run, cx));
                }
                cx.notify()
            }),
            cx.observe_in(&git, window, |this, git, window, cx| {
                this.branch_changed(git, window, cx);
            }),
            cx.observe(&git, {
                let mut stamp = None;
                move |this, git, cx| {
                    let g = git.read(cx);
                    let now = Some((g.revision, g.changes.len(), g.repo));
                    let svn = g.svn_roots();
                    if stamp != now {
                        stamp = now;
                        let changes = g.changes.clone();
                        this.tree.update(cx, |t, cx| t.set_status(&changes, cx));
                        this.editors.update(cx, |a, cx| a.set_status(&changes, cx));
                        let changed = crate::coverage::changed_files(git.read(cx));
                        this.coverage().update(cx, |c, cx| c.set_changes(changed, cx));
                    }
                    let branches = &git.read(cx).root_branches;
                    if *branches != this.tree.read(cx).root_branches {
                        let branches = branches.clone();
                        this.tree.update(cx, |t, cx| t.set_root_branches(branches, cx));
                    }
                    this.tree.update(cx, |t, _| t.set_svn_roots(svn));
                    cx.notify()
                }
            }),
            cx.subscribe(&load_changes, |this, _, event: &crate::loadchanges::LoadRequested, cx| match event.0 {
                crate::loadchanges::LoadTool::Maven => this.maven.update(cx, |m, cx| m.reload(cx)),
                crate::loadchanges::LoadTool::Sbt => this.sbt.update(cx, |s, cx| s.reload(cx)),
                crate::loadchanges::LoadTool::Gradle => {
                    let build = event.1.clone();
                    this.gradle.update(cx, |g, cx| g.reload(build, cx))
                }
            }),
            cx.subscribe_in(&intel, window, |this, _, event: &IntelEvent, window, cx| match event {
                IntelEvent::Open(path, _) if this.backend.is_dir(path) || crate::librarypath::is_archive_dir(path) => {
                    this.open_folder(path.clone(), window, cx)
                }
                IntelEvent::Open(path, pos) => this.open_file(path.clone(), *pos, window, cx),
                IntelEvent::Reveal(path, pos) => {
                    this.editors.update(cx, |area, cx| area.reveal_source(path.clone(), *pos, window, cx))
                }
                IntelEvent::OpenReadOnly(path, pos) => {
                    this.open_file(path.clone(), *pos, window, cx);
                    this.with_synced_view(
                        path.clone(),
                        true,
                        window,
                        cx,
                        |view, _, cx| view.update(cx, |v, cx| v.set_read_only(true, cx)),
                        |_| {},
                    );
                }
                IntelEvent::Show(tool) => this.show_tool(*tool, cx),
                IntelEvent::QuickFixes(path, pos) => {
                    this.open_file(path.clone(), Some(*pos), window, cx);
                    if crate::notebook::cell_target(path).is_some() {
                        return;
                    }
                    let pos = *pos;
                    this.when_synced(path.clone(), window, cx, move |view, window, cx| {
                        view.update(cx, |v, cx| {
                            if v.fixes_current(pos, cx) {
                                v.show_quick_fixes(window, cx)
                            } else {
                                v.say(
                                    Level::Info,
                                    "The problem is out of date: the file changed since it was reported".into(),
                                    cx,
                                )
                            }
                        })
                    })
                }
                IntelEvent::Usages(path, at) => {
                    let view = this.editors.read(cx).tabs().iter().find(|t| t.read(cx).path == *path).cloned();
                    match view {
                        Some(view) => view.update(cx, |v, cx| v.show_usages(*at, window, cx)),
                        None => this.open_file(path.clone(), Some(*at), window, cx),
                    }
                }
                IntelEvent::Pick(title, items) => {
                    let items = items.iter().map(|(label, path, pos)| lsp::pick_item(label, path, *pos)).collect();
                    this.quick.update(cx, |q, cx| q.pick(title.clone(), items, window, cx));
                }
                IntelEvent::PickItems(title, items) => {
                    this.quick.update(cx, |q, cx| q.pick(title.clone(), items.clone(), window, cx));
                }
                IntelEvent::Diagnostics(path, _) => {
                    this.post_plugin_event(ide_plugin::WorkbenchEvent::ProblemsChanged, cx);
                    this.plugin_problems_changed(path, cx);
                    cx.notify()
                }
                _ => {}
            }),
            cx.subscribe_in(&editors, window, |this, _, event: &AreaEvent, window, cx| {
                if matches!(event, AreaEvent::Changed)
                    && this.contexts.awaiting_layout
                    && !this.editors.read(cx).restoring()
                {
                    this.branch_changed(this.git(cx), window, cx);
                }
                match event {
                    AreaEvent::Http { path, text, index } => {
                        let source =
                            crate::httpclient::Source { path: path.clone(), text: text.clone(), index: *index };
                        this.http.pending = Some(source);
                    }
                    AreaEvent::Command(launch) => this.run_command_line(launch.clone(), window, cx),
                    AreaEvent::Endpoint(endpoint) => this.url_actions((**endpoint).clone(), window, cx),
                    AreaEvent::UrlRequest(url) => this.generate_url_request(url, window, cx),
                    AreaEvent::Assembly(path) => this.assembly_pending = Some(path.clone()),
                    AreaEvent::LargeTable(path) => this.large_table_pending = Some(path.clone()),
                    AreaEvent::Edited { path, base_version, version, changes } => {
                        this.plugin_document_changed(path, *base_version, *version, changes, cx)
                    }
                    AreaEvent::Saved(path) => {
                        let path = path.to_string_lossy().into_owned();
                        this.post_plugin_event(ide_plugin::WorkbenchEvent::FileSaved(path), cx)
                    }
                    AreaEvent::Notebook(path) => this.notebook_pending = Some(path.clone()),
                    AreaEvent::Run(config) => {
                        let config = this.listed(config, cx);
                        this.when_node_known(config, ToolId::Run, cx, |this, config, cx| this.run_config(config, cx))
                    }
                    AreaEvent::Coverage(config) => {
                        let config = (**config).clone();
                        crate::coverage::run(this, config, cx);
                    }
                    AreaEvent::Profile(config) => {
                        let config = (**config).clone();
                        crate::profiler::run(this, config, ide_profiler::ProfileMode::Cpu, cx);
                    }
                    AreaEvent::Debug(config) => {
                        let config = this.listed(config, cx);
                        this.when_node_known(config, ToolId::Debug, cx, Self::debug_config)
                    }
                    AreaEvent::DartSaved(path) => {
                        if this.backend.effective().debugger.flutter_hot_reload_on_save
                            && !this.intel().read(cx).has_errors(path)
                        {
                            let run = this.run_bar().read(cx).run().clone();
                            run.update(cx, |r, cx| r.flutter_restart(false, true, cx));
                            this.debugger().update(cx, |d, cx| d.flutter_restart(false, true, cx));
                        }
                    }
                    AreaEvent::IgnoreSaved(path) => this.offer_unstage_ignored(path.clone(), cx),
                    AreaEvent::SwiftPackage(operation, path) => this.swift_package(*operation, Some(path.clone()), cx),
                    AreaEvent::InstallDependencies(path) => crate::installdeps::start(this, Some(path.clone()), cx),
                    AreaEvent::SyncRequirements(path) => crate::reqsync::start(this, Some(path.clone()), window, cx),
                    AreaEvent::Diff(path) => this.open_diff(path.clone(), cx),
                    AreaEvent::StageHunk(path, start, lines) => {
                        let (path, start, lines) = (path.clone(), *start, *lines);
                        let git = this.git(cx);
                        cx.defer(move |cx| git.update(cx, |g, cx| g.stage_lines(path, start, lines, cx)));
                    }
                    AreaEvent::CommitHunk(shown) => {
                        let shown = shown.as_ref().clone();
                        let git = this.git(cx);
                        // The dialog belongs to this workspace, which is being updated here.
                        window
                            .defer(cx, move |window, cx| git.update(cx, |g, cx| g.ask_commit_hunk(shown, window, cx)));
                    }
                    AreaEvent::FileUsages(path) => {
                        let path = path.clone();
                        this.tree.update(cx, |t, cx| t.find_usages(path, window, cx));
                    }
                    AreaEvent::Created(path) => this.git_created(vec![path.clone()], true, window, cx),
                    AreaEvent::RenameAgentTask(task) => {
                        this.agent_panel().update(cx, |a, cx| a.rename(task, window, cx));
                    }
                    AreaEvent::Changed => this.schedule_session_save(cx),
                    AreaEvent::UndoFileMove(_) => {}
                }
                cx.notify()
            }),
            cx.observe_in(&overlay, window, |this, _, window, cx| {
                this.next_plugin_prompt(window, cx);
                this.next_deployment_conflict(window, cx);
            }),
            cx.observe(&tree, |this, _, cx| this.track_plugin_tree(cx)),
            cx.subscribe(&plugin_navigation, |this, _, event, cx| this.on_navigation(event, cx)),
            cx.observe(&debugger, |this, _, cx| this.check_plugin_debugs(cx)),
            cx.observe_in(&chooser, window, |this, _, window, cx| {
                this.next_plugin_prompt(window, cx);
                this.next_deployment_conflict(window, cx);
            }),
            cx.on_focus_lost(window, |this, window, cx| {
                if let Some(view) = this.editors.read(cx).active().cloned() {
                    view.update(cx, |v, cx| v.request_focus(cx));
                }
                this.focus.focus(window, cx);
            }),
        ];
        let assistant = Backend::appearance(cx).map(|a| a.presentation_assistant).unwrap_or_default();
        let owner = cx.weak_entity();
        let chrome = [ChromePart::Title, ChromePart::Left, ChromePart::Right]
            .map(|part| cx.new(|_| WorkspaceChrome { owner: owner.clone(), part }));
        let mut this = Self {
            chrome,
            focus: cx.focus_handle(),
            tool_focus: ToolId::ALL.into_iter().map(|t| (t, cx.focus_handle())).collect(),
            hidden: Default::default(),
            title: String::new(),
            quick_list: None,
            backend,
            intel,
            tool_prompts,
            own_background: None,
            breakpoints,
            debugger,
            recovery,
            project: None,
            claim: None,
            remote: None,
            remote_secret: cx.new(|cx| InputState::new(window, cx).masked(true)),
            loading: false,
            pending: Vec::new(),
            welcome,
            tree,
            editors,
            overlay,
            run_bar,
            unity,
            build,
            gradle,
            maven,
            sbt,
            load_changes,
            term,
            detached_terminal: None,
            side_split: cx.new(|_| ResizableState::default()),
            low_split: cx.new(|_| ResizableState::default()),
            bottom_split: cx.new(|_| ResizableState::default()),
            sizes: (None, None),
            sizes_pending: false,
            quick,
            everywhere,
            find_popup: find_popup.clone(),
            chooser,
            deployment_conflicts: Default::default(),
            plugin_prompts: Default::default(),
            plugin_navigation,
            plugin_events: Default::default(),
            plugin_debugs: Vec::new(),
            http: Default::default(),
            clients_pending: None,
            notebook_pending: None,
            assembly_pending: None,
            large_table_pending: None,
            scripts_waiting: HashSet::new(),
            search_panel: search_panel.clone(),
            double_shift: Default::default(),
            double_ctrl: Default::default(),
            git_bar,
            sync_dialog,
            gitlab,
            gitlab_dialogs: GitLabDialogs::default(),
            conflicts,
            project_widget,
            status_bar,
            status_branch,
            panels,
            left: Some(ToolId::Project),
            left_low: None,
            right: None,
            bookmark_check: None,
            bookmarks_popup: None,
            bookmarks: bookmarks.clone(),
            pinned: ToolId::PINNED.into_iter().collect(),
            plugin_tools: Vec::new(),
            review_ids: HashMap::new(),
            plugin_panels: HashMap::new(),
            view_badges: HashMap::new(),
            hidden_tools: Default::default(),
            absent_tools: Default::default(),
            more: None,
            stripe_menu: None,
            gear: None,
            trust_dialog: None,
            publish_order: None,
            publish_restore: None,
            deploy_dialog: None,
            askpass,
            deploy_restore: None,
            trust_question: None,
            whats_new: None,
            mcp_confirm: None,
            mcp_queue: Vec::new(),
            python_project: None,
            new_crate: None,
            export_html: None,
            mcp_reported: None,
            mcp_report: Default::default(),
            mcp_watch: None,
            mcp_last_text: None,
            whats_new_pending: false,
            welcome_plugins: None,
            plugins_subscription: None,
            toolbar_menu: None,
            toolbar_dialog: None,
            recent: None,
            recent_marked: None,
            maximized: None,
            options_menu: None,
            window_place: None,
            bottom: None,
            session_root: None,
            session_run_config: None,
            sharing: None,
            contexts: contexts::Tracker::default(),
            new_project: None,
            session_task: None,
            _subscriptions: subscriptions,
            agent_tabs: HashMap::new(),
            gfx: crate::gfx::Quiet::default(),
            view_mode: crate::modes::Mode::Normal,
            presentation_zoom: None,
            assistant_on: assistant.enabled,
            assistant_seconds: assistant.duration_seconds,
            presented: None,
            presented_count: 0,
        };
        crate::modes::set_assistant(assistant.enabled);
        crate::vim::install(cx);
        // Every window hears every keystroke: the assistant shows only those typed in its own window.
        let own = window.window_handle();
        this.watch_terminal(own, cx);
        this._subscriptions.push(cx.observe_keystrokes(move |this, event, window, cx| {
            let Some(action) = event.action.as_ref().filter(|_| window.window_handle() == own) else { return };
            let keystroke = crate::ctxmenu::keystroke_label(&event.keystroke);
            this.plugin_action(action.as_ref(), keystroke.clone(), cx);
            this.present(action.as_ref(), Some(keystroke), cx);
        }));
        let git = this.git(cx);
        this._subscriptions.push(cx.observe_in(&git, window, |this, _, window, cx| this.update_title(window, cx)));
        window.focus(&this.focus, cx);
        let weak = cx.entity().downgrade();
        window
            .observe_window_visibility({
                let weak = weak.clone();
                move |visibility, window, cx| {
                    weak.update(cx, |this, cx| this.gfx.visibility(visibility, window, cx)).ok();
                }
            })
            .detach();
        window.on_window_should_close(cx, move |window, cx| {
            weak.update(cx, |this, cx| this.should_close(window, cx)).unwrap_or(true)
        });
        let me = (window.window_handle(), cx.weak_entity());
        let windows = cx.default_global::<Windows>();
        windows.list.retain(|(_, w)| w.upgrade().is_some());
        windows.list.push(me);
        cx.on_release(move |this, cx| {
            crate::recorder::release(own, cx);
            if this.presentation_zoom.is_some() {
                crate::modes::leave_presentation();
            }
            this.close_detached_terminal(cx);
            crate::plugins::ui::forget(&this.backend.window, cx);
            this.backend.close_window(cx)
        })
        .detach();
        cx.on_app_quit(|this, cx| {
            this.save_session(cx);
            this.editors.update(cx, |a, cx| a.flush_recovery(cx));
            let recovery = this.recovery.clone();
            async move {
                recovery.sync(Duration::from_millis(100));
            }
        })
        .detach();
        if let Some(start) = start {
            let (root, file) = resolve_start(start);
            this.claim = Some(canonical(&root));
            let workspace = cx.entity();
            window.defer(cx, move |window, cx| {
                workspace.update(cx, |w, cx| w.open_project(root, file, window, cx));
            });
        }
        this
    }

    pub fn project(&self) -> Option<&ProjectState> {
        self.project.as_ref()
    }

    /// A configuration from the gutter or a context menu, or the listed one that runs the same thing.
    fn listed(&self, config: &ide_run::RunConfig, cx: &App) -> ide_run::RunConfig {
        let run = self.run_bar.read(cx).run().read(cx);
        run.same_as_listed(config).unwrap_or_else(|| config.clone())
    }

    pub fn backend(&self) -> &Backend {
        &self.backend
    }

    pub fn tool_prompts(&self) -> &Entity<crate::toolprompt::ToolPrompts> {
        &self.tool_prompts
    }

    pub fn intel(&self) -> &Entity<Intel> {
        &self.intel
    }

    pub fn debugger(&self) -> &Entity<Debugger> {
        &self.debugger
    }

    pub fn breakpoints(&self) -> &Entity<Breakpoints> {
        &self.breakpoints
    }

    pub fn tree(&self) -> &Entity<Tree> {
        &self.tree
    }

    pub fn terminal(&self) -> &Entity<TermPanel> {
        &self.term
    }

    pub fn build(&self) -> &Entity<crate::build::BuildPanel> {
        &self.build
    }

    pub fn sbt(&self) -> &Entity<crate::sbt::SbtPanel> {
        &self.sbt
    }

    pub fn maven(&self) -> &Entity<crate::maven::MavenPanel> {
        &self.maven
    }

    pub fn load_changes(&self) -> &Entity<crate::loadchanges::LoadChanges> {
        &self.load_changes
    }

    pub fn gradle(&self) -> &Entity<crate::gradle::GradlePanel> {
        &self.gradle
    }

    /// The Dependency Analyzer of a Gradle project, in an editor tab (one per project).
    pub fn open_dependency_analyzer(
        &mut self,
        target: crate::depanalyzer::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.project().map(|p| p.root.clone()) else { return };
        let key = target.key();
        let title: SharedString = crate::locale::message("Dependencies: {name}", "name", &target.name).into();
        let (weak, backend) = (cx.entity().downgrade(), self.backend.clone());
        let view = cx.new(|cx| crate::depanalyzer::DepAnalyzer::new(weak, backend, root, target, window, cx));
        let tab = crate::editor::ViewTab { key, title, icon: "build-dependencies", view: view.into() };
        self.editors.update(cx, |a, cx| a.open_view(tab, cx));
    }

    pub fn editors(&self) -> &Entity<EditorArea> {
        &self.editors
    }

    pub fn quick(&self) -> &Entity<QuickOpen> {
        &self.quick
    }

    pub fn overlay(&self) -> &Entity<Overlay> {
        &self.overlay
    }

    /// Whether Run can start, whether a configuration is selected, and whether Stop has a run to end.
    pub fn run_state(&self, cx: &App) -> (bool, bool, bool) {
        let run = self.run_bar.read(cx).run().read(cx);
        let trusted = self.project.as_ref().is_some_and(|p| p.trusted);
        let selected = run.selected_config().map(|c| c.id.clone());
        (trusted && selected.is_some(), selected.is_some(), run.stop_target().is_some())
    }

    /// The CMake build of the selected run configuration (a target's), which Build Project runs (web: `run.cmakeBuild`).
    pub fn selected_cmake_build(&self, cx: &App) -> Option<String> {
        let run = self.run_bar.read(cx).run().read(cx);
        crate::cmake::build_id(run.selected_config(), run.configs())
    }

    pub fn in_repo(&self, cx: &App) -> bool {
        self.git(cx).read(cx).branch_name().is_some()
    }

    pub fn git(&self, cx: &App) -> Entity<Git> {
        self.git_bar.read(cx).git().clone()
    }

    /// Files the user created or deleted in the IDE: Git adds them or stages the deletion, as the settings say.
    fn git_created(&self, paths: Vec<PathBuf>, created: bool, window: &mut Window, cx: &mut Context<Self>) {
        let git = self.git(cx);
        window.defer(cx, move |window, cx| {
            git.update(cx, |g, cx| if created { g.created(paths, window, cx) } else { g.deleted(paths, window, cx) })
        });
    }

    /// The side tool window and the bottom one: the split state holds the panel sizes.
    pub fn splits(&self) -> (&Entity<ResizableState>, &Entity<ResizableState>) {
        (&self.side_split, &self.bottom_split)
    }

    pub fn unity(&self) -> &Entity<crate::unity::UnityBar> {
        &self.unity
    }

    pub(crate) fn plugin_navigation(&self) -> &Entity<crate::plugins::navigation::Navigation> {
        &self.plugin_navigation
    }

    pub fn run_bar(&self) -> &Entity<RunBar> {
        &self.run_bar
    }

    pub fn status_branch(&self) -> &Entity<GitBar> {
        &self.status_branch
    }

    pub fn conflicts(&self) -> &Entity<ConflictsDialog> {
        &self.conflicts
    }

    pub fn sync_dialog(&self) -> &Entity<SyncDialog> {
        &self.sync_dialog
    }

    pub fn gitlab(&self) -> &Entity<crate::gitlab::GitLab> {
        &self.gitlab
    }

    /// How many dialogs of Git › GitLab were asked for so far.
    pub fn gitlab_dialogs_made(&self) -> usize {
        self.gitlab_dialogs.views().len()
    }

    /// The dialog, made now when this is its first use; so are the other `gitlab_*` dialogs.
    pub fn gitlab_accounts(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::gitlab::accounts::AccountsDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.accounts {
            return dialog.clone();
        }
        let (gitlab, overlay) = (self.gitlab.clone(), self.overlay.clone());
        let dialog = cx.new(|cx| crate::gitlab::accounts::AccountsDialog::new(gitlab, overlay, window, cx));
        self.gitlab_dialogs.accounts = Some(dialog.clone());
        cx.notify();
        dialog
    }

    pub fn gitlab_clone(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::gitlab::clone::CloneDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.clone {
            return dialog.clone();
        }
        let gitlab = self.gitlab.clone();
        let dialog = cx.new(|cx| crate::gitlab::clone::CloneDialog::new(gitlab, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::gitlab::clone::Cloned, window, cx| {
            this.open_cloned(event.0.clone(), window, cx)
        })
        .detach();
        self.gitlab_dialogs.clone = Some(dialog.clone());
        cx.notify();
        dialog
    }

    /// Git › GitLab › Clone…: new clones go next to the most recent project.
    pub fn show_gitlab_clone(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let recent = self.backend.recent.list_live();
        let parent = recent
            .first()
            .and_then(|r| r.path.parent().map(Path::to_path_buf))
            .or_else(|| self.backend.host.home_dir())
            .unwrap_or_default();
        self.gitlab_clone(window, cx).update(cx, |d, cx| d.open(parent, window, cx));
    }

    pub fn merge_requests(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::gitlab::mr::MrPanel> {
        self.make_panel(ToolId::MergeRequests, window, cx);
        self.panel(ToolId::MergeRequests).downcast().expect("the merge requests panel")
    }

    pub fn pipelines(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::gitlab::pipelines::PipelinesPanel> {
        self.make_panel(ToolId::Pipelines, window, cx);
        self.panel(ToolId::Pipelines).downcast().expect("the pipelines panel")
    }

    pub fn gitlab_share(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::gitlab::share::ShareDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.share {
            return dialog.clone();
        }
        let gitlab = self.gitlab.clone();
        let dialog = cx.new(|cx| crate::gitlab::share::ShareDialog::new(gitlab, window, cx));
        cx.subscribe(&dialog, |this, _, event: &crate::gitlab::share::Shared, cx| {
            let url = event.0.clone();
            let open = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| cx.open_url(&url));
            this.overlay.update(cx, |o, cx| {
                o.notify_with(
                    crate::prompt::Level::Info,
                    "Project shared on GitLab",
                    vec![("Open in Browser", open)],
                    cx,
                )
            });
            this.git_bar.read(cx).git().clone().update(cx, |g, cx| g.refresh(cx));
        })
        .detach();
        self.gitlab_dialogs.share = Some(dialog.clone());
        cx.notify();
        dialog
    }

    /// Git › GitLab › Share Project on GitLab…: the project's folder name is the suggested name.
    pub fn show_gitlab_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.project.as_ref().map(|p| p.name.clone()) else { return };
        self.gitlab_share(window, cx).update(cx, |d, cx| d.open(name, window, cx));
    }

    pub fn gitlab_create_mr(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::gitlab::create_mr::CreateMrDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.create_mr {
            return dialog.clone();
        }
        let gitlab = self.gitlab.clone();
        let dialog = cx.new(|cx| crate::gitlab::create_mr::CreateMrDialog::new(gitlab, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::gitlab::create_mr::Created, window, cx| {
            let iid = event.0;
            this.open_tool(ToolId::MergeRequests, window, cx);
            this.merge_requests(window, cx).update(cx, |p, cx| {
                p.reload(cx);
                p.select(iid, cx);
            });
        })
        .detach();
        self.gitlab_dialogs.create_mr = Some(dialog.clone());
        cx.notify();
        dialog
    }

    /// Git › GitLab › Create Merge Request…: from the current branch.
    pub fn show_create_merge_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(branch) = self.git(cx).read(cx).branch_name().map(str::to_owned) else { return };
        self.gitlab_create_mr(window, cx).update(cx, |d, cx| d.open(branch, window, cx));
    }

    pub fn gitlab_snippet(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::gitlab::snippet::SnippetDialog> {
        if let Some(dialog) = &self.gitlab_dialogs.snippet {
            return dialog.clone();
        }
        let (gitlab, overlay) = (self.gitlab.clone(), self.overlay.clone());
        let dialog = cx.new(|cx| crate::gitlab::snippet::SnippetDialog::new(gitlab, overlay, window, cx));
        self.gitlab_dialogs.snippet = Some(dialog.clone());
        cx.notify();
        dialog
    }

    /// Git › GitLab › Create Snippet…: the active editor's selection (whole lines), or its whole file.
    pub fn show_gitlab_snippet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else {
            self.overlay.update(cx, |o, cx| o.notify(Level::Info, "Open a file to make a snippet of it", cx));
            return;
        };
        let (name, text, selected) = {
            let view = view.read(cx);
            let state = view.state.read(cx);
            let name = view.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            (name, state.text().to_string(), state.selected_range())
        };
        let source = crate::gitlab::snippet::Source::new(name, &text, selected);
        self.gitlab_snippet(window, cx).update(cx, |d, cx| d.open(source, window, cx));
    }

    /// After a push of a branch with no open merge request (and not the default branch), offers one. The offer and
    /// its form keep the pushed branch and the GitLab project of the remote it went to, whatever is checked out later.
    fn offer_merge_request(&mut self, pushed: crate::git::PushTarget, cx: &mut Context<Self>) {
        let gitlab = self.gitlab.clone();
        let Some(link) = gitlab.read(cx).link.clone() else { return };
        if pushed.branch.is_empty() || !pushed.remote.is_empty() && pushed.remote != link.remote_name {
            return;
        }
        let branch = pushed.branch;
        let key = link.key();
        let query = ide_gitlab::MrQuery { source_branch: Some(branch.clone()), limit: 1, ..Default::default() };
        let asked = branch.clone();
        let task = gitlab.read(cx).with_project_as(cx, key.clone(), move |client, link| async move {
            let project = client.project(&link.project).await?;
            if project.default_branch.as_deref() == Some(asked.as_str()) {
                return Ok(false);
            }
            Ok(client.merge_requests(&link.project, &query).await?.is_empty())
        });
        cx.spawn(async move |this, cx| {
            if !matches!(task.await, Ok(true)) {
                return;
            }
            this.update(cx, |this, cx| {
                let ws = cx.entity().downgrade();
                let source = branch.clone();
                let create = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                    let (source, key) = (source.clone(), key.clone());
                    ws.update(cx, |w, cx| {
                        w.gitlab_create_mr(window, cx).update(cx, |d, cx| d.open_for(source, Some(key), window, cx))
                    })
                    .ok();
                });
                let text = format!("Pushed {branch}. Create a merge request for it on GitLab?");
                this.overlay
                    .update(cx, |o, cx| o.notify_with(Level::Info, text, vec![("Create Merge Request", create)], cx));
            })
            .ok();
        })
        .detach();
    }

    /// A cloned folder opens in this window when it has no project, else in a new one.
    fn open_cloned(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            self.open_project(root, None, window, cx);
        } else {
            // After this update: opening a window reads every workspace, this one included.
            cx.defer(move |cx| {
                Workspace::open_target(root, cx);
            });
        }
    }

    pub fn log_panel(&self) -> Entity<LogPanel> {
        self.panel(ToolId::Git).downcast().expect("the log panel")
    }

    /// A request of the MCP server for this window: a confirmation waits in line for its dialog; the rest is carried
    /// out as the user's own action would be (`mcp/requests.ts`), and answered once it started or failed.
    fn mcp_request(
        &mut self,
        id: u32,
        request: ide_core::event::McpUiRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use ide_core::event::McpUiRequest as R;
        match &request {
            R::Confirm { .. } => {
                self.mcp_queue.push((id, request));
                if self.mcp_confirm.is_none() {
                    self.mcp_next(window, cx);
                }
            }
            R::OpenFile { path, line, column, end_line, end_column, focus, preview } => {
                let at = |line: u32, col: Option<u32>| ide_core::Pos {
                    line: line.saturating_sub(1),
                    col: col.unwrap_or(1).saturating_sub(1),
                };
                let start = line.map(|l| at(l, *column));
                let end = end_line.map(|l| at(l, *end_column));
                self.mcp_open_file(id, path.0.clone(), start, end, *focus, *preview, window, cx);
            }
            R::RunConfiguration { config } => match serde_json::from_value::<ide_run::RunConfig>(config.clone()) {
                Ok(mut config) => {
                    // The server ran the before launch tasks already.
                    config.extras.before_launch.clear();
                    let backend = self.backend.clone();
                    let run = self.run_bar.read(cx).run().clone();
                    self.open_tool(ToolId::Run, window, cx);
                    // Deferred: starting reads the workspace, which this update holds.
                    cx.defer(move |cx| {
                        run.update(cx, |r, cx| {
                            r.start_reporting(
                                config,
                                Box::new(move |_, result, cx| answer(&backend, id, result, cx)),
                                cx,
                            )
                        })
                    });
                }
                Err(e) => answer(&self.backend, id, Err(format!("Not a run configuration: {e}")), cx),
            },
            R::DebugConfiguration { config } => match serde_json::from_value::<ide_run::RunConfig>(config.clone()) {
                Ok(config) => {
                    let backend = self.backend.clone();
                    let report =
                        Box::new(move |result: Result<Option<ide_core::DebugSessionId>, String>, cx: &mut App| {
                            let (allow, error, value) = match result {
                                Ok(session) => (true, None, session.map(|s| s.0.to_string())),
                                Err(e) => (false, Some(e), None),
                            };
                            crate::mcp::respond_with(&backend, id, allow, error, value, cx).detach();
                        });
                    let debugger = self.debugger.clone();
                    cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_reporting(config, report, cx)));
                }
                Err(e) => answer(&self.backend, id, Err(format!("Not a run configuration: {e}")), cx),
            },
            R::SetBreakpoint { path, breakpoint } => {
                let bp = crate::breakpoints::Bp {
                    line: breakpoint.line.saturating_sub(1),
                    enabled: breakpoint.enabled,
                    condition: breakpoint.condition.clone(),
                    hit_condition: breakpoint.hit_condition.clone(),
                    log_message: breakpoint.log_message.clone(),
                    description: None,
                    state: None,
                };
                let (path, backend) = (std::path::PathBuf::from(path), self.backend.clone());
                self.breakpoints.update(cx, |b, cx| {
                    b.put(&path, bp, cx);
                    b.when_flushed(move |result, cx| answer(&backend, id, result, cx), cx);
                });
            }
            R::RemoveBreakpoints { path, line } => {
                let (path, line, backend) = (path.clone().map(std::path::PathBuf::from), *line, self.backend.clone());
                self.breakpoints.update(cx, |b, cx| {
                    match (&path, line) {
                        (Some(path), Some(line)) => b.remove(path, line.saturating_sub(1), cx),
                        (path, _) => b.clear(path.as_deref(), cx),
                    }
                    b.when_flushed(move |result, cx| answer(&backend, id, result, cx), cx);
                });
            }
            R::FlushBreakpoints => {
                let backend = self.backend.clone();
                self.breakpoints
                    .update(cx, |b, cx| b.when_flushed(move |result, cx| answer(&backend, id, result, cx), cx));
            }
            R::AgentRun { name, command, cwd, env, target } => {
                let (name, command, cwd, env, target) =
                    (name.clone(), command.clone(), cwd.clone(), env.clone(), target.clone());
                let backend = self.backend.clone();
                let run = self.run_bar.read(cx).run().clone();
                if run.read(cx).is_running(&format!("mcp-agent:{name}")) {
                    answer(&backend, id, Err(format!("{name} is still running")), cx);
                    return;
                }
                self.open_tool(ToolId::Run, window, cx);
                let terminal = self
                    .backend
                    .call(cx, |host, w| async move { Ok(crate::backend::effective_settings(&host, &w).terminal) });
                cx.spawn(async move |_, cx| {
                    let terminal = terminal.await.unwrap_or_default();
                    let config = crate::mcp::agent_config(&name, &command, cwd, &env, &target, &terminal);
                    run.update(cx, |r, cx| {
                        r.start_reporting(config, Box::new(move |_, result, cx| answer(&backend, id, result, cx)), cx)
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    /// Shows a file for `open_file_in_editor`. The focus stays with an agent that has it unless the call says
    /// otherwise, and an agent's own tab stays in view: the file opens beside it. The answer names the tab's state.
    #[allow(clippy::too_many_arguments)]
    fn mcp_open_file(
        &mut self,
        id: u32,
        path: PathBuf,
        start: Option<Pos>,
        end: Option<Pos>,
        focus: Option<bool>,
        preview: Option<bool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_panel = self.agent_panel().read(cx).focus_handle(cx).contains_focused(window, cx);
        let area = self.editors.read(cx);
        let in_tab = area.front_extra().is_some_and(|key| crate::agent::tab::tab_task(&key).is_some());
        let focus = focus.unwrap_or(!in_panel && !in_tab);
        let asked = end.is_some() || preview.is_some();
        if crate::notebook::is_notebook(&path) || (focus && !asked) {
            self.open_file(path, start, window, cx);
            crate::mcp::respond(&self.backend, id, true, None, cx).detach();
            return;
        }
        let already = area.tabs().iter().any(|t| t.read(cx).path == path);
        self.editors.update(cx, |area, cx| {
            area.open_shown(path.clone(), focus, preview == Some(true), !focus && in_tab, window, cx)
        });
        let (backend, editors) = (self.backend.clone(), self.editors.downgrade());
        let (failed, shown) = (backend.clone(), path.clone());
        self.with_synced_view(
            path.clone(),
            focus,
            window,
            cx,
            move |view, _, cx| {
                let selection = start.map(|start| {
                    view.update(cx, |v, cx| v.select_range(ide_core::Range { start, end: end.unwrap_or(start) }, cx));
                    let state = view.read(cx).state.read(cx);
                    let range = crate::actions::selections(state).first().map_or(0..0, |s| s.range());
                    let (from, to) = (lsp::pos_at(state.text(), range.start), lsp::pos_at(state.text(), range.end));
                    serde_json::json!({
                        "startLine": from.line + 1,
                        "startColumn": from.col + 1,
                        "endLine": to.line + 1,
                        "endColumn": to.col + 1,
                    })
                });
                let in_preview =
                    editors.read_with(cx, |a, cx| a.preview_path(cx).as_ref() == Some(&path)).unwrap_or_default();
                let mut state = serde_json::json!({ "alreadyOpen": already, "preview": in_preview });
                if let Some(selection) = selection {
                    state["selection"] = selection;
                }
                crate::mcp::respond_with(&backend, id, true, None, Some(state.to_string()), cx).detach();
            },
            move |cx| {
                let error = format!("{} was not opened", shown.display());
                crate::mcp::respond(&failed, id, false, Some(error), cx).detach();
            },
        );
    }

    /// Tells the MCP server the open editors and the focused one's selection, once edits settle.
    fn schedule_mcp_report(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let area = self.editors.read(cx);
        if let Some(view) = area.active() {
            self.mcp_last_text = Some((view.downgrade(), area.tab_of(view, cx).downgrade()));
        }
        let handle = window.window_handle();
        self.mcp_report.schedule(Duration::from_millis(300), cx, move |this, cx| {
            handle.update(cx, |_, window, cx| this.update(cx, |w, cx| w.report_mcp_editors(window, cx)).ok()).ok();
        });
    }

    /// The text tab used last, while an agent's tab is in front of it and it is still open.
    fn text_behind_agent(&self, cx: &App) -> Option<Entity<DocView>> {
        let area = self.editors.read(cx);
        crate::agent::tab::tab_task(&area.front_extra()?)?;
        let (view, tab) = self.mcp_last_text.as_ref()?;
        let tab = tab.upgrade().filter(|t| area.tabs().contains(t))?;
        Some(view.upgrade().unwrap_or(tab))
    }

    fn report_mcp_editors(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.project().is_some_and(|p| p.trusted) {
            return;
        }
        let area = self.editors.read(cx);
        let mut paths: Vec<PathBuf> = Vec::new();
        for view in area.tabs() {
            let path = view.read(cx).path.clone();
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        let active = area.active().cloned();
        let agent_fallback = active.is_none();
        let active = active.or_else(|| self.text_behind_agent(cx));
        let focused = active.as_ref().map(|view| {
            let v = view.read(cx);
            let state = v.state.read(cx);
            let text = state.text().to_string();
            let sel = crate::actions::selections(state).first().map_or(0..0, |s| s.range());
            ide_host::mcp::FocusedEditor { agent_fallback, ..crate::mcp::focused_editor(&v.path, &text, sel) }
        });
        match &active {
            Some(view) => {
                let state = view.read(cx).state.clone();
                if self.mcp_watch.as_ref().is_none_or(|(id, _)| *id != state.entity_id()) {
                    let sub = cx.observe_in(&state, window, |this, _, window, cx| this.schedule_mcp_report(window, cx));
                    self.mcp_watch = Some((state.entity_id(), sub));
                }
            }
            None => self.mcp_watch = None,
        }
        let window_focused = window.is_window_active();
        let key = serde_json::to_string(&(&paths, &focused, window_focused)).unwrap_or_default();
        if self.mcp_reported.as_ref() == Some(&key) {
            return;
        }
        self.mcp_reported = Some(key);
        let task = crate::mcp::report_editors(&self.backend, paths, focused, window_focused, cx);
        cx.spawn(async move |this, cx| {
            if task.await.is_err() {
                this.update(cx, |this, _| this.mcp_reported = None).ok();
            }
        })
        .detach();
    }

    /// Shows the next queued confirmation.
    fn mcp_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.mcp_queue.is_empty() {
            return;
        }
        let (id, request) = self.mcp_queue.remove(0);
        if !matches!(request, ide_core::event::McpUiRequest::Confirm { .. }) {
            return self.mcp_next(window, cx);
        }
        let confirm = cx.new(|cx| crate::mcp::Confirm::new(id, &request, cx).expect("a confirmation"));
        cx.subscribe_in(&confirm, window, |this, _, event: &crate::mcp::ConfirmEvent, window, cx| {
            let crate::mcp::ConfirmEvent::Answer(id, allow) = *event;
            let error = (!allow).then(|| "The user denied the tool call".to_owned());
            crate::mcp::respond(&this.backend, id, allow, error, cx).detach();
            this.mcp_confirm = None;
            this.mcp_next(window, cx);
            if this.mcp_confirm.is_none() {
                match this.editors.read(cx).active().cloned() {
                    Some(view) => view.update(cx, |v, cx| v.request_focus(cx)),
                    None => window.focus(&this.focus, cx),
                }
            }
            cx.notify();
        })
        .detach();
        let focus = confirm.read(cx).focus_handle();
        window.focus(&focus, cx);
        self.mcp_confirm = Some(confirm);
        cx.notify();
    }

    /// File › New Project: the generator dialog; the created project opens in this window.
    pub fn new_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.elsewhere(cx) {
            return;
        }
        let backend = self.backend.clone();
        let dialog = cx.new(|cx| crate::newproject::NewProjectDialog::new(backend, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::newproject::NewProjectEvent, window, cx| {
            this.new_project = None;
            match event {
                crate::newproject::NewProjectEvent::Created(dir) => this.open_project(dir.clone(), None, window, cx),
                crate::newproject::NewProjectEvent::Close => window.focus(&this.focus, cx),
            }
            cx.notify();
        })
        .detach();
        self.new_project = Some(dialog);
        cx.notify();
    }

    /// Add New Project of a .NET solution or a solution folder: the .NET form beside the solution; what it makes is
    /// added to the solution.
    pub fn add_dotnet_project(
        &mut self,
        place: crate::tree::solution::Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.backend.host.require_trust(&self.backend.window).is_err() {
            return self.notify(Level::Warning, crate::locale::text("Trust this project to run .NET commands"), cx);
        }
        let status =
            self.backend.call(cx, |host, w| async move { ide_host::ops::sdk::sdk_dotnet_status(&host, &w).await });
        let dir = place.solution.parent().unwrap_or(Path::new("")).to_path_buf();
        cx.spawn_in(window, async move |this, cx| {
            // The SDK `global.json` selects, so the form offers its templates.
            let pinned = status.await.ok().filter(|s| s.global_json.as_ref().is_some_and(|g| g.version.is_some()));
            let sdk = pinned.and_then(|s| s.effective).unwrap_or_default();
            this.update_in(cx, |this, window, cx| {
                let backend = this.backend.clone();
                let dialog =
                    cx.new(|cx| crate::newproject::NewProjectDialog::for_solution(backend, &dir, &sdk, window, cx));
                cx.subscribe_in(
                    &dialog,
                    window,
                    move |this, _, event: &crate::newproject::NewProjectEvent, window, cx| {
                        this.new_project = None;
                        window.focus(&this.focus, cx);
                        if let crate::newproject::NewProjectEvent::Created(dir) = event {
                            this.add_created(place.clone(), dir.clone(), cx);
                        }
                        cx.notify();
                    },
                )
                .detach();
                this.new_project = Some(dialog);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn add_created(&mut self, place: crate::tree::solution::Place, dir: PathBuf, cx: &mut Context<Self>) {
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            ide_host::ops::run::run_dotnet_add_created(&host, &w, place.solution, place.folder, dir).await
        });
        cx.spawn(async move |this, cx| {
            let Err(e) = task.await else { return };
            this.update(cx, |this, cx| {
                let text =
                    crate::locale::message("Could not add the project to the solution: {error}", "error", &e.message);
                this.notify(Level::Error, text, cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn new_project_dialog(&self) -> Option<&Entity<crate::newproject::NewProjectDialog>> {
        self.new_project.as_ref()
    }

    /// Edit File Templates: the includes `#parse` inserts (`file-templates.json`), created on first use.
    pub fn edit_file_templates(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.backend.dirs.config.join(crate::newfile::SETTINGS_FILE);
        if !path.exists() {
            let written = path
                .parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, crate::newfile::SETTINGS_DEFAULT));
            if let Err(e) = written {
                return self.notify(Level::Error, format!("Cannot create {}: {e}", path.display()), cx);
            }
        }
        self.open_file(path, None, window, cx);
    }

    /// The Allow / Deny dialog in front, for tests.
    pub fn mcp_confirm(&self) -> Option<&Entity<crate::mcp::Confirm>> {
        self.mcp_confirm.as_ref()
    }

    /// Tools › MCP Server: turns the IDE's MCP server on or off.
    pub fn toggle_mcp_server(&mut self, cx: &mut Context<Self>) {
        let on = !crate::mcp::enabled(&self.backend);
        let task = crate::mcp::set_enabled(&self.backend, on, cx);
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => cx.set_menus(crate::menus::menus()),
                    Err(e) => this.notify(Level::Error, format!("MCP server: {}", e.message), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn agent_panel(&self) -> Entity<crate::agent::AgentPanel> {
        self.panel(ToolId::Agent).downcast().expect("the agent panel")
    }

    pub fn services_panel(&self) -> Entity<crate::services::ServicesPanel> {
        self.panel(ToolId::Services).downcast().expect("the services panel")
    }

    pub fn remote_host_panel(&self) -> Entity<crate::deploy::RemoteHostPanel> {
        self.panel(ToolId::RemoteHost).downcast().expect("the remote host panel")
    }

    pub fn variables_panel(&self) -> Entity<crate::notebook::VariablesPanel> {
        self.panel(ToolId::JupyterVariables).downcast().expect("the Jupyter Variables panel")
    }

    /// The notebook editor of `path`, when its tab is open.
    pub fn notebook(&self, path: &Path, cx: &App) -> Option<Entity<crate::notebook::NotebookView>> {
        self.editors.read(cx).extra(&crate::notebook::tab_key(path)).and_then(|v| v.downcast().ok())
    }

    /// The open notebook at `path`, however the tab was opened (the host's paths are canonical).
    fn notebook_at(&self, path: &Path, cx: &App) -> Option<Entity<crate::notebook::NotebookView>> {
        let area = self.editors.read(cx);
        area.extra_keys()
            .iter()
            .filter_map(|key| area.extra(key)?.downcast::<crate::notebook::NotebookView>().ok())
            .find(|v| v.read(cx).is_at(path))
    }

    /// Opens a CSV or TSV file too large for the editor in a tab that reads it page by page.
    fn open_large_table(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (key, backend) = (crate::csvpreview::tab_key(&path), self.backend.clone());
        let icon = crate::icons::file_icon_name(&title);
        let view = self.editors.update(cx, |a, cx| {
            let make = |cx: &mut Context<EditorArea>| {
                cx.new(|cx| crate::csvpreview::CsvPreview::new(backend, path, cx)).into()
            };
            a.open_extra(&key, title, icon, make, cx)
        });
        if let Ok(view) = view.downcast::<crate::csvpreview::CsvPreview>() {
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    pub fn open_assembly(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (key, backend, weak) = (crate::assembly::tab_key(&path), self.backend.clone(), cx.weak_entity());
        let prompts = self.tool_prompts.clone();
        let view = self.editors.update(cx, |a, cx| {
            let make = |cx: &mut Context<EditorArea>| {
                cx.new(|cx| crate::assembly::AssemblyView::new(weak, prompts, backend, path, cx)).into()
            };
            a.open_extra(&key, title, "file-binary", make, cx)
        });
        if let Ok(view) = view.downcast::<crate::assembly::AssemblyView>() {
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    /// Opens `path` in the notebook editor: a tab of its cells, whose runs the Jupyter Variables tool window follows.
    pub fn open_notebook(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let key = crate::notebook::tab_key(&path);
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let (backend, intel) = (self.backend.clone(), self.intel.clone());
        let breakpoints = self.breakpoints.clone();
        let mut made = None;
        let view = self.editors.update(cx, |a, cx| {
            a.open_extra(
                &key,
                title,
                "file-jupyter",
                |cx| {
                    let view = cx.new(|cx| {
                        crate::notebook::NotebookView::new(backend, intel, breakpoints, path.clone(), window, cx)
                    });
                    made = Some(view.clone());
                    view.into()
                },
                cx,
            )
        });
        if let Some(view) = made {
            cx.subscribe(&view, move |this, view, event: &crate::notebook::NotebookEvent, cx| {
                use crate::notebook::NotebookEvent as E;
                let panel = this.variables_panel();
                match event {
                    E::Changed => {
                        let title = view.read(cx).title(cx);
                        this.editors.update(cx, |a, cx| a.set_extra_title(&key, title, cx));
                    }
                    E::Ran(id) => panel.update(cx, |p, cx| p.refresh(id.clone(), cx)),
                    E::KernelGone(id) => panel.update(cx, |p, cx| p.forget(id, cx)),
                }
            })
            .detach();
        }
        if let Ok(view) = view.downcast::<crate::notebook::NotebookView>() {
            window.focus(&view.focus_handle(cx), cx);
        }
    }

    /// The deployment settings in force for this window (the project's over the global ones).
    pub fn deployment_settings(&self) -> ide_core::remote_settings::DeploymentSettings {
        self.backend.effective().deployment
    }

    /// The credential prompts of `ssh`, `git` and `svn` waiting for an answer.
    pub fn askpass(&self) -> &Entity<crate::askpass::Askpass> {
        &self.askpass
    }

    /// Shows `view` as the window's modal dialog (Create Test), focusing `focus`; [`Self::close_dialog`] gives the focus back.
    pub fn show_dialog(
        &mut self,
        view: AnyView,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_deploy_dialog(view, focus, window, cx);
    }

    pub fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_deploy_dialog(window, cx);
    }

    /// The open deployment dialog, when it is a `T`.
    pub fn deploy_dialog<T: 'static>(&self) -> Option<Entity<T>> {
        self.deploy_dialog.clone()?.downcast::<T>().ok()
    }

    fn show_deploy_dialog(
        &mut self,
        view: AnyView,
        focus: Option<FocusHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.deploy_dialog.is_none() {
            self.deploy_restore = window.focused(cx);
        }
        self.deploy_dialog = Some(view);
        if let Some(focus) = focus {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn close_deploy_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deploy_dialog = None;
        if let Some(focus) = self.deploy_restore.take() {
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    fn ssh_configurations(&self) -> Vec<ide_core::remote_settings::SshConfiguration> {
        self.backend.host.global_settings.effective().ssh.configs
    }

    /// How the SSH configuration (or FTP server) `key` signs in, and the `user@host` it names.
    fn ssh_login(&self, key: &str) -> (ide_core::remote_settings::SshAuth, String) {
        self.ssh_configurations()
            .into_iter()
            .find(|c| c.id == key)
            .map(|c| (c.auth, c.label()))
            .unwrap_or((ide_core::remote_settings::SshAuth::Password, key.to_owned()))
    }

    /// Runs remote work for the SSH configuration (or FTP server) `key`; an unknown host key or a missing or
    /// wrong password is asked about and the work tried again (`deployment/ssh.ts` `withSsh`).
    pub fn with_ssh<T: Send + 'static>(
        &mut self,
        key: String,
        run: impl Fn(&Backend, &mut App) -> Task<ide_core::IdeResult<T>> + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<ide_core::IdeResult<T>> {
        use crate::deploy::Remedy;
        let backend = self.backend.clone();
        let closed = |_| ide_core::IdeError::cancelled();
        cx.spawn_in(window, async move |this, cx| {
            let mut attempt = 0;
            loop {
                let result = cx.update(|_, cx| run(&backend, cx)).map_err(closed)?.await;
                let (kind, message) = match &result {
                    Ok(_) => return result,
                    Err(e) => (e.kind, e.message.clone()),
                };
                attempt += 1;
                let (auth, login) = this.read_with(cx, |w, _| w.ssh_login(&key)).map_err(closed)?;
                match crate::deploy::remedy(kind, &message, auth) {
                    _ if attempt > 3 => return result,
                    Some(Remedy::TrustHostKey) => {
                        let asked = this
                            .update_in(cx, |w, window, cx| w.ask_trust_host(message, window, cx))
                            .map_err(closed)?;
                        if !asked.await.unwrap_or(false) {
                            return result;
                        }
                        let key = key.clone();
                        let trust = cx
                            .update(|_, cx| {
                                backend
                                    .call(cx, move |host, _| async move { ops::ssh::ssh_trust_host(&host, key).await })
                            })
                            .map_err(closed)?;
                        // Another request may have trusted it first: try again either way.
                        trust.await.ok();
                    }
                    Some(Remedy::Secret) => {
                        let title = format!("Password for {login}");
                        let asked = this
                            .update_in(cx, |w, window, cx| w.ask_password(title, Some(message), window, cx))
                            .map_err(closed)?;
                        let Ok(Some((secret, save))) = asked.await else { return result };
                        let key = key.clone();
                        let set = cx
                            .update(|_, cx| {
                                backend.call(cx, move |host, w| async move {
                                    ops::ssh::ssh_set_secret(&host, &w, key, Some(secret), save).await;
                                    Ok(())
                                })
                            })
                            .map_err(closed)?;
                        set.await?;
                    }
                    None => return result,
                }
            }
        })
    }

    fn ask_trust_host(
        &mut self,
        message: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<bool> {
        let (tx, rx) = futures::channel::oneshot::channel();
        let prompt = Prompt {
            title: "Unknown Host Key".into(),
            body: message,
            input: None,
            choices: vec![
                Choice::cancel(),
                Choice::new("Trust and Connect", move |_, _, _| {
                    tx.send(true).ok();
                })
                .primary(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
        rx
    }

    fn ask_password(
        &mut self,
        title: String,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> futures::channel::oneshot::Receiver<Option<(String, bool)>> {
        let (tx, rx) = futures::channel::oneshot::channel();
        let view = cx.new(|cx| crate::deploy::PasswordPrompt::new(title, error, window, cx));
        let mut tx = Some(tx);
        cx.subscribe_in(&view, window, move |this, _, event: &crate::deploy::PasswordEvent, window, cx| {
            let crate::deploy::PasswordEvent::Answer(answer) = event;
            if let Some(tx) = tx.take() {
                tx.send(answer.clone()).ok();
            }
            this.close_deploy_dialog(window, cx);
        })
        .detach();
        self.show_deploy_dialog(view.into(), None, window, cx);
        rx
    }

    /// The files Upload acts on: the Project view's selection while it has the focus, else the active editor's file.
    pub fn deploy_targets(&self, window: &Window, cx: &App) -> Vec<PathBuf> {
        let tree = self.tree.read(cx);
        if tree.focus_handle(cx).contains_focused(window, cx) && !tree.selection().is_empty() {
            return tree.selection();
        }
        if let Some(key) = self.editors.read(cx).front_extra() {
            let notebook =
                self.editors.read(cx).extra(&key).and_then(|v| v.downcast::<crate::notebook::NotebookView>().ok());
            return notebook.map(|n| vec![n.read(cx).path.clone()]).unwrap_or_default();
        }
        match self.active_editor(cx) {
            Some(view) => vec![view.read(cx).path.clone()],
            None => tree.selection(),
        }
    }

    /// The server Upload and Sync use, or `None` after saying why there is none.
    pub(crate) fn deploy_server(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<ide_core::remote_settings::DeploymentServer> {
        let settings = self.deployment_settings();
        if let Some(server) = crate::deploy::default_server(&settings) {
            return Some(server.clone());
        }
        let text = if settings.servers.is_empty() {
            "No deployment servers: add one with Tools \u{203a} Deployment \u{203a} Configuration\u{2026}"
        } else {
            "Choose the default deployment server in Tools \u{203a} Deployment \u{203a} Configuration\u{2026}"
        };
        self.notify(Level::Warning, text, cx);
        None
    }

    fn next_deployment_conflict(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlay.read(cx).is_open() || self.chooser.read(cx).is_open() {
            return;
        }
        let Some(conflict) = self.deployment_conflicts.pop_front() else { return };
        let ws = cx.weak_entity();
        let prompt = Prompt {
            title: "Remote file changed".into(),
            body: format!(
                "{} on {} changed since the last transfer. Overwrite it with {}?",
                conflict.remote_path,
                conflict.server,
                conflict.path.display()
            ),
            input: None,
            choices: vec![
                Choice::cancel().primary(),
                Choice::new("Overwrite", move |_, _, cx| {
                    ws.update(cx, |w, cx| {
                        let task = w.backend.call_trusted(cx, move |host, window| async move {
                            ops::deploy::deploy_overwrite(&window, &host, conflict, ide_core::RequestId::next()).await
                        });
                        cx.spawn(async move |ws, cx| {
                            let result = task.await;
                            ws.update(cx, |w, cx| match result {
                                Ok(r) if r.files == 1 => w.notify(Level::Info, "File uploaded", cx),
                                Ok(_) => w.notify(
                                    Level::Warning,
                                    "The file changed again. Review it and retry the upload.",
                                    cx,
                                ),
                                Err(e) => w.notify(Level::Error, e.message, cx),
                            })
                            .ok();
                        })
                        .detach();
                    })
                    .ok();
                })
                .danger(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn upload_to_default_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = self.deploy_targets(window, cx);
        if paths.is_empty() {
            return self.notify(Level::Info, "Select files in the Project view or open a file in the editor", cx);
        }
        let Some(server) = self.deploy_server(cx) else { return };
        let (id, name, files) = (server.id.clone(), server.name.clone(), crate::deploy::ipc(&paths));
        let shown = id.clone();
        let task = self.with_ssh(
            crate::deploy::secret_key(&server),
            move |backend, cx| {
                let (files, id) = (files.clone(), id.clone());
                backend.call_trusted(cx, move |host, w| async move {
                    ops::deploy::deploy_upload(&w, &host, files, Some(id), ide_core::RequestId::next()).await
                })
            },
            window,
            cx,
        );
        cx.spawn(async move |this, cx| {
            let result = task.await.and_then(|r| crate::deploy::failure(&r).map_or(Ok(r), Err));
            this.update(cx, |this, cx| match result {
                Ok(report) => {
                    let level = if report.errors.is_empty() { Level::Info } else { Level::Warning };
                    this.notify(level, crate::deploy::report_text("uploaded to", &report, &name), cx);
                    this.remote_host_panel().update(cx, |p, cx| {
                        if p.server.as_deref() == Some(shown.as_str()) {
                            p.refresh(cx)
                        }
                    });
                }
                Err(e) => this.notify(Level::Error, format!("Upload to {name} failed: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    pub fn sync_with_deployed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let Some(server) = self.deploy_server(cx) else { return };
        self.sync_paths(server, root, window, cx)
    }

    /// Compares `path` of the project with `server` and lists what differs.
    pub(crate) fn sync_paths(
        &mut self,
        server: ide_core::remote_settings::DeploymentServer,
        root: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, name) = (server.id.clone(), server.name.clone());
        let task = self.with_ssh(
            crate::deploy::secret_key(&server),
            move |backend, cx| {
                let (path, id) = (ide_core::IpcPath::from(root.as_path()), id.clone());
                backend.call_trusted(cx, move |host, w| async move {
                    ops::deploy::deploy_compare(&w, &host, path, Some(id), ide_core::RequestId::next()).await
                })
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(entries) => this.open_sync_dialog(server, entries, window, cx),
                Err(e) => this.notify(Level::Error, format!("Sync with {name} failed: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    fn open_sync_dialog(
        &mut self,
        server: ide_core::remote_settings::DeploymentServer,
        entries: Vec<ide_remote::SyncEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| crate::deploy::SyncDialog::new(server.name.clone(), entries, cx));
        let focus = view.read(cx).focus_handle();
        cx.subscribe_in(&view, window, move |this, view, event: &crate::deploy::SyncEvent, window, cx| match event {
            crate::deploy::SyncEvent::Close => this.close_deploy_dialog(window, cx),
            crate::deploy::SyncEvent::Run(steps) => {
                this.run_sync(server.clone(), steps.clone(), view.clone(), window, cx)
            }
        })
        .detach();
        self.show_deploy_dialog(view.into(), Some(focus), window, cx);
    }

    fn run_sync(
        &mut self,
        server: ide_core::remote_settings::DeploymentServer,
        steps: Vec<ide_remote::SyncStep>,
        view: Entity<crate::deploy::SyncDialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (id, name) = (server.id.clone(), server.name.clone());
        let shown = id.clone();
        let task = self.with_ssh(
            crate::deploy::secret_key(&server),
            move |backend, cx| {
                let (steps, id) = (steps.clone(), id.clone());
                backend.call_trusted(cx, move |host, w| async move {
                    ops::deploy::deploy_sync(&w, &host, steps, Some(id), ide_core::RequestId::next()).await
                })
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                let error = match result {
                    Ok(report) if report.errors.is_empty() => {
                        this.notify(Level::Info, crate::deploy::report_text("synchronized with", &report, &name), cx);
                        if this.deploy_dialog::<crate::deploy::SyncDialog>().is_some_and(|d| d == view) {
                            this.close_deploy_dialog(window, cx);
                        }
                        this.remote_host_panel().update(cx, |p, cx| {
                            if p.server.as_deref() == Some(shown.as_str()) {
                                p.refresh(cx)
                            }
                        });
                        return;
                    }
                    Ok(report) => crate::deploy::report_text("synchronized with", &report, &name),
                    Err(e) => e.message,
                };
                view.update(cx, |v, cx| {
                    v.running = false;
                    v.error = Some(error);
                    cx.notify();
                });
            })
            .ok();
        })
        .detach();
    }

    fn change_container_limits(
        &mut self,
        container: crate::services::limits::DevContainer,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::services::limits::{Closed, LimitsDialog};
        let restore = window.focused(cx);
        let view = cx.new(|cx| LimitsDialog::new(self.backend.clone(), container, window, cx));
        cx.subscribe_in(&view, window, |this, _, _: &Closed, window, cx| this.close_dialog(window, cx)).detach();
        self.show_dialog(view.into(), None, window, cx);
        self.deploy_restore = restore;
    }

    pub fn deployment_configuration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.deployment_settings();
        let view = cx.new(|cx| crate::deploy::ConfigDialog::new(&settings, window, cx));
        cx.subscribe_in(&view, window, |this, view, event: &crate::deploy::ConfigEvent, window, cx| {
            use crate::deploy::ConfigEvent as E;
            let result = match event {
                E::Add(form) => return this.add_deployment_server(form, view, cx),
                E::Remove(id) => this.change_deployment(|d| {
                    d.servers.retain(|s| &s.id != id);
                    d.groups.iter_mut().for_each(|g| g.servers.retain(|s| s != id));
                    if &d.default_server == id {
                        d.default_server.clear();
                    }
                }),
                E::WarnOnOverwrite(on) => {
                    let scope = if this.project.is_some() {
                        ide_workspace::SettingsScope::Project
                    } else {
                        ide_workspace::SettingsScope::Global
                    };
                    ops::project::settings_set(
                        &this.backend.host,
                        &this.backend.window,
                        scope,
                        "deployment.warnOnOverwrite".into(),
                        on.to_string(),
                    )
                    .map(|_| ())
                }
                E::SetDefault(id) => this.change_deployment(|d| d.default_server = id.clone()),
                E::AddGroup(name) => this.change_deployment(|d| {
                    // The default is a server or a group by id: the two kinds never share one.
                    let taken: Vec<String> =
                        d.groups.iter().map(|g| &g.id).chain(d.servers.iter().map(|s| &s.id)).cloned().collect();
                    let id = crate::deploy::new_id(&format!("group-{name}"), &taken);
                    let group = ide_core::remote_settings::DeploymentGroup { id, name: name.clone(), servers: vec![] };
                    d.groups.push(group);
                }),
                E::RemoveGroup(id) => this.change_deployment(|d| {
                    d.groups.retain(|g| &g.id != id);
                    if &d.default_server == id {
                        d.default_server.clear();
                    }
                }),
                E::Member { group, server, on } => this.change_deployment(|d| {
                    for g in d.groups.iter_mut().filter(|g| &g.id == group) {
                        g.servers.retain(|s| s != server);
                        if *on {
                            g.servers.push(server.clone());
                        }
                    }
                }),
                E::Close => return this.close_deploy_dialog(window, cx),
            };
            this.deployment_changed(view, result, cx);
        })
        .detach();
        self.show_deploy_dialog(view.into(), None, window, cx);
    }

    /// Writes the deployment servers and the default server: to the project's settings when a project is open.
    fn change_deployment(
        &mut self,
        change: impl FnOnce(&mut ide_core::remote_settings::DeploymentSettings),
    ) -> ide_core::IdeResult<()> {
        let mut deployment = self.deployment_settings();
        change(&mut deployment);
        let scope = if self.project.is_some() {
            ide_workspace::SettingsScope::Project
        } else {
            ide_workspace::SettingsScope::Global
        };
        let (host, w) = (&self.backend.host, &self.backend.window);
        ops::project::settings_set(
            host,
            w,
            scope,
            "deployment.servers".into(),
            serde_json::to_string(&deployment.servers).map_err(|e| ide_core::IdeError::internal(e.to_string()))?,
        )?;
        ops::project::settings_set(
            host,
            w,
            scope,
            "deployment.groups".into(),
            serde_json::to_string(&deployment.groups).map_err(|e| ide_core::IdeError::internal(e.to_string()))?,
        )?;
        ops::project::settings_set(
            host,
            w,
            scope,
            "deployment.defaultServer".into(),
            serde_json::to_string(&deployment.default_server)
                .map_err(|e| ide_core::IdeError::internal(e.to_string()))?,
        )?;
        Ok(())
    }

    /// Shows the servers after a change, or why it failed.
    fn deployment_changed(
        &mut self,
        view: &Entity<crate::deploy::ConfigDialog>,
        result: ide_core::IdeResult<()>,
        cx: &mut Context<Self>,
    ) {
        if let Err(e) = result {
            view.update(cx, |v, cx| {
                v.error = Some(e.message);
                cx.notify();
            });
        }
        let settings = self.deployment_settings();
        view.update(cx, |v, cx| v.set_servers(&settings, cx));
        self.sync_remote_host(cx);
    }

    /// Shows the servers and SSH configurations of the settings in Remote Host.
    fn sync_remote_host(&mut self, cx: &mut Context<Self>) {
        let (servers, ssh) = (self.deployment_settings(), self.ssh_configurations());
        self.remote_host_panel().update(cx, |p, cx| p.set_settings(&servers, &ssh, cx));
    }

    /// Adds the server of the form once its password is stored, so that connecting to it finds the password.
    fn add_deployment_server(
        &mut self,
        form: &crate::deploy::ServerForm,
        view: &Entity<crate::deploy::ConfigDialog>,
        cx: &mut Context<Self>,
    ) {
        let configs = ops::project::settings_get_global(&self.backend.host).ssh.configs;
        let ssh_ids: Vec<String> = configs.iter().map(|c| c.id.clone()).collect();
        let server_ids: Vec<String> = self.deployment_settings().servers.iter().map(|s| s.id.clone()).collect();
        let (ssh, server) = crate::deploy::server_from(form, &ssh_ids, &server_ids);
        let (id, password, save) = (ssh.id.clone(), form.password.clone(), form.save_password);
        let stored = (!password.is_empty()).then(|| {
            self.backend.call(cx, move |host, w| async move {
                ops::ssh::ssh_set_secret(&host, &w, id, Some(password), save).await;
                Ok(())
            })
        });
        let view = view.clone();
        cx.spawn(async move |this, cx| {
            if let Some(stored) = stored {
                stored.await.ok();
            }
            this.update(cx, |this, cx| {
                let result = this.store_deployment_server(ssh, server);
                this.deployment_changed(&view, result, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Stores the SSH configuration and its SFTP server; the first server becomes the default.
    fn store_deployment_server(
        &mut self,
        ssh: ide_core::remote_settings::SshConfiguration,
        server: ide_core::remote_settings::DeploymentServer,
    ) -> ide_core::IdeResult<()> {
        let (host, w) = (self.backend.host.clone(), self.backend.window.clone());
        let mut configs = ops::project::settings_get_global(&host).ssh.configs;
        configs.push(ssh);
        ops::project::settings_set(
            &host,
            &w,
            ide_workspace::SettingsScope::Global,
            "ssh.configs".into(),
            serde_json::to_string(&configs).map_err(|e| ide_core::IdeError::internal(e.to_string()))?,
        )?;
        self.change_deployment(move |d| {
            if d.servers.is_empty() && d.default_server.is_empty() {
                d.default_server = server.id.clone();
            }
            d.servers.push(server);
        })
    }

    /// The root of a server and its entries, for the Remote Host tool window; an empty id only takes the servers.
    fn remote_host_load(&mut self, server: String, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.deployment_settings();
        let panel = self.remote_host_panel();
        let generation = panel.read(cx).generation();
        if server.is_empty() {
            let ssh = self.ssh_configurations();
            panel.update(cx, |p, cx| p.set_settings(&settings, &ssh, cx));
            return;
        }
        let Some(target) = panel.read(cx).targets.iter().find(|t| t.id() == server).cloned() else { return };
        let folder = panel.read(cx).folder.clone().unwrap_or_else(|| "~".to_owned());
        let task = self.with_ssh(
            target.secret_key(),
            move |backend, cx| {
                let (target, connection, folder) = (target.clone(), target.connection(), folder.clone());
                backend.call_trusted(cx, move |host, w| async move {
                    let root = match target {
                        crate::deploy::HostTarget::Deployment(server) => {
                            ops::deploy::deploy_server_root(&w, &host, server.id).await?
                        }
                        crate::deploy::HostTarget::Ssh(_) => {
                            let root = ops::deploy::remote_resolve_root(&host, connection.clone(), folder).await?;
                            ide_remote::DeploymentRoot { root, mappings: Vec::new() }
                        }
                    };
                    let entries = ops::deploy::remote_list(&host, connection, root.root.clone()).await?;
                    Ok((root, entries))
                })
            },
            window,
            cx,
        );
        cx.spawn(async move |_, cx| {
            let result = task.await;
            panel.update(cx, |p, cx| p.loaded(&server, generation, result, cx));
        })
        .detach();
    }

    /// Opens a remote file: a local copy in the editor.
    fn remote_host_open(
        &mut self,
        server: String,
        entry: ide_ssh::RemoteEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = self.remote_host_panel();
        let Some(target) = panel.read(cx).targets.iter().find(|t| t.id() == server).cloned() else { return };
        let connection = target.connection();
        let task = self.with_ssh(
            target.secret_key(),
            move |backend, cx| {
                let (connection, path) = (connection.clone(), entry.path.clone());
                backend.call_trusted(cx, move |host, _| async move {
                    ops::deploy::remote_open(&host, connection, path).await
                })
            },
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(path) => this.open_file(path.to_path_buf(), None, window, cx),
                Err(e) => this.notify(Level::Error, format!("Cannot open the remote file: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    fn reset_database(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editors.update(cx, |a, cx| {
            for key in a.extra_keys().into_iter().filter(|k| k.starts_with("db-")) {
                a.close_extra_asking(&key, window, cx);
            }
        });
        self.database_panel().update(cx, |d, cx| d.reset(cx));
    }

    pub fn database_panel(&self) -> Entity<crate::db::DatabasePanel> {
        self.panel(ToolId::Database).downcast().expect("the database panel")
    }

    /// Opens the query console of `source` in an editor tab (or brings its tab to the front).
    pub fn open_db_console(&mut self, source: ide_db::DataSource, window: &mut Window, cx: &mut Context<Self>) {
        let key = crate::db::console_key(&source.id);
        let title = format!("{} [console]", source.name);
        let backend = self.backend.clone();
        let view = self.editors.update(cx, |area, cx| {
            area.open_extra(
                &key,
                SharedString::from(title),
                "db-console",
                |cx| cx.new(|cx| crate::db::Console::new(backend, source, window, cx)).into(),
                cx,
            )
        });
        if let Ok(console) = view.downcast::<crate::db::Console>() {
            let editor = console.read(cx).editor().clone();
            editor.update(cx, |e, cx| e.focus(window, cx));
        }
        cx.notify();
    }

    /// Opens the rows of `table` in an editor tab.
    pub fn open_db_table(
        &mut self,
        source: ide_db::DataSource,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = crate::db::table_key(&source.id, &schema, &table);
        let backend = self.backend.clone();
        let title = table.clone();
        self.editors.update(cx, |area, cx| {
            area.open_extra(
                &key,
                SharedString::from(title),
                "db-table",
                |cx| cx.new(|cx| crate::db::TableView::new(backend, source, schema, table, window, cx)).into(),
                cx,
            )
        });
        cx.notify();
    }

    pub fn commit_panel(&self) -> Entity<CommitPanel> {
        self.panel(ToolId::Commit).downcast().expect("the commit panel")
    }

    pub fn status_bar(&self) -> &Entity<crate::statusbar::StatusBar> {
        &self.status_bar
    }

    pub fn project_widget(&self) -> &Entity<crate::titlebar::ProjectWidget> {
        &self.project_widget
    }

    pub fn bookmarks_panel(&self) -> Entity<crate::bookmarks::BookmarksPanel> {
        self.panel(ToolId::Bookmarks).downcast().expect("the bookmarks panel")
    }

    /// Looks which bookmarked files and folders are on disk; the others stay in the list, greyed out.
    fn check_bookmarks(&mut self, cx: &mut Context<Self>) {
        let targets = self.bookmarks.read(cx).targets();
        if targets.is_empty() {
            return;
        }
        let call = self.backend.call(cx, move |host, _| async move {
            let mut missing = HashSet::new();
            for (path, dir) in targets {
                let away = match ide_host::ops::fs::fs_entry_kind(&host, path.clone()).await {
                    Ok(kind) => dir != (kind == ide_vfs::EntryKind::Dir),
                    // Anything else, such as a lost connection, says nothing about the file.
                    Err(e) => matches!(
                        e.kind,
                        ide_core::error::ErrorKind::NotFound | ide_core::error::ErrorKind::InvalidInput
                    ),
                };
                if away {
                    missing.insert((path, dir));
                }
            }
            Ok(missing)
        });
        let bookmarks = self.bookmarks.clone();
        self.bookmark_check = Some(cx.spawn(async move |_, cx| {
            if let Ok(missing) = call.await {
                bookmarks.update(cx, |b, cx| b.set_missing(missing, cx));
            }
        }));
    }

    pub fn bookmarks(&self) -> Entity<crate::bookmarks::Bookmarks> {
        self.bookmarks.clone()
    }

    pub fn hierarchy(&self) -> Entity<crate::hierarchy::HierarchyPanel> {
        self.panel(ToolId::Hierarchy).downcast().expect("the hierarchy panel")
    }

    /// Ctrl+H / Ctrl+Alt+H: the hierarchy of the symbol at the caret of the active editor.
    pub fn show_hierarchy(&mut self, mode: crate::hierarchy::Mode, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        self.show_tool(ToolId::Hierarchy, cx);
        self.hierarchy().update(cx, |h, cx| h.show(mode, &view, window, cx));
    }

    /// Cmd+F3: the bookmarks as a list.
    pub fn show_bookmarks_popup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bookmarks_popup = Some(point(window.viewport_size().width / 2. - px(180.), px(140.)));
        cx.notify();
    }

    pub fn structure(&self) -> Entity<crate::structure::StructurePanel> {
        self.panel(ToolId::Structure).downcast().expect("the structure panel")
    }

    pub fn flutter_properties(&self) -> Entity<crate::flutter::properties::Properties> {
        self.panel(ToolId::FlutterProperties).downcast().expect("the Flutter Property Editor")
    }

    pub fn git_bar(&self) -> &Entity<GitBar> {
        &self.git_bar
    }

    pub fn active_editor(&self, cx: &App) -> Option<Entity<DocView>> {
        self.editors.read(cx).active().cloned()
    }

    /// A menu item for the editor while the focus is elsewhere (a tool window): the web version acts on the
    /// active tab then. Not while a text field or a dialog has the focus: the web suspends the editor keys there.
    pub fn forward_to_editor(&self, action: &dyn Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        let focus = view.read(cx).state.read(cx).focus_handle(cx);
        let typing = window.context_stack().iter().any(|c| c.contains("Input"));
        if focus.contains_focused(window, cx)
            || typing
            || self.overlay.read(cx).is_open()
            || self.conflicts.read(cx).is_open()
        {
            return;
        }
        window.focus(&focus, cx);
        window.dispatch_action(action.boxed_clone(), cx);
    }

    /// Opens the diff viewer of `path` as a tab of the focused editor group.
    pub fn open_diff(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::difftab::DiffTab::new(git, weak, path, cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
    }

    /// Compare Directories of `left` and `right`.
    pub fn compare_directories(
        &mut self,
        left: PathBuf,
        right: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::dircompare::DirCompareDialog> {
        let (backend, git) = (self.backend.clone(), self.git(cx));
        crate::dircompare::open_dir_compare(backend, git, cx.weak_entity(), left, right, window, cx)
    }

    /// Runs the entry `command` (a `tree::cmd` id) of the Subversion menu on `paths`.
    pub fn svn_command(&mut self, command: usize, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        use crate::tree::cmd::*;
        let git = self.git(cx);
        let Some(first) = paths.first().cloned() else { return };
        let Some(root) = git.read(cx).svn_root_of(&first) else { return };
        if command == SVN_PROPERTIES {
            crate::git::svn::open_properties(git, first, window, cx);
            return;
        }
        // A prompt is asked in the overlay of this workspace, which is being updated now.
        window.defer(cx, move |window, cx| {
            git.update(cx, |g, cx| match command {
                SVN_UPDATE => g.svn_update(paths, cx),
                SVN_IGNORE => g.ask_svn_ignore(paths, window, cx),
                SVN_LOCK => g.ask_svn_lock(paths, window, cx),
                SVN_UNLOCK => g.ask_svn_unlock(paths, window, cx),
                SVN_LINE => g.ask_svn_line(root, window, cx),
                SVN_MERGE => g.ask_svn_merge(root, window, cx),
                SVN_RELOCATE => g.ask_svn_relocate(root, window, cx),
                SVN_CLEANUP => g.svn_cleanup(root, cx),
                _ => {}
            })
        });
    }

    /// VCS › Subversion › Browse Repository: at the repository of the first working copy, if there is one.
    pub fn browse_subversion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let Some(root) = git.read(cx).svn_roots().into_iter().next() else {
            crate::git::svnview::open_browser(git, weak, None, window, cx);
            return;
        };
        let info = self.backend.call_trusted(cx, move |host, w| async move {
            ide_host::ops::svn::svn_repository_info(&host, &w, Some(root)).await
        });
        cx.spawn_in(window, async move |_, cx| {
            let url = info.await.ok().map(|i| i.root_url);
            cx.update(|window, cx| {
                crate::git::svnview::open_browser(git, weak, url, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Compare with Branch or Revision of the files and folders `paths`.
    pub fn compare_with_revision(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<crate::branchcompare::BranchCompareDialog> {
        let (backend, git) = (self.backend.clone(), self.git(cx));
        crate::branchcompare::open_branch_compare(backend, git, cx.weak_entity(), paths, window, cx)
    }

    /// Opens `path` as a tab without showing it, so the diff viewer can edit its document.
    pub fn open_doc_behind(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<EditorArea> {
        self.editors.update(cx, |a, cx| a.open_behind(path, window, cx));
        self.editors.clone()
    }

    pub fn show_file_history(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.git(cx).update(cx, |g, cx| g.show_history(&path, cx));
        self.show_tool(ToolId::Git, cx);
    }

    pub fn show_selection_history(&mut self, path: PathBuf, lines: (u32, u32), cx: &mut Context<Self>) {
        self.git(cx).update(cx, |g, cx| g.show_selection_history(&path, lines, cx));
        self.show_tool(ToolId::Git, cx);
    }

    /// Opens the Local History of `path`: its revisions and the diff of the chosen one against the text on disk.
    pub fn open_local_history(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::difftab::DiffTab::local_history(git, weak, path, cx));
        self.show_revisions(tab, window, cx);
    }

    /// The keyboard goes to the revisions once the menu or popup that asked for them has closed.
    fn show_revisions(&self, tab: Entity<crate::difftab::DiffTab>, window: &mut Window, cx: &mut Context<Self>) {
        let focus = tab.focus_handle(cx);
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
        window.defer(cx, move |window, cx| window.focus(&focus, cx));
    }

    /// Opens the Local History of the lines selected in the active editor, or of the caret line.
    pub fn open_local_selection_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        let (path, (from, to)) = view.read(cx).selected_lines(cx);
        let text = view.read(cx).text(cx);
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let lines = (from as usize, to as usize);
        let tab = cx.new(|cx| crate::difftab::DiffTab::local_selection_history(git, weak, path, text, lines, cx));
        self.show_revisions(tab, window, cx);
    }

    /// Revert asks first, then writes the snapshot back and reads the history again.
    pub fn confirm_revert(
        &mut self,
        tab: WeakEntity<crate::difftab::DiffTab>,
        files: Vec<(PathBuf, String)>,
        question: String,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (ws, label) = (cx.weak_entity(), if restore { "Restore" } else { "Revert" });
        let unsaved: Vec<String> = self
            .editors
            .read(cx)
            .dirty(cx)
            .iter()
            .map(|v| v.read(cx).path.clone())
            .filter(|p| files.iter().any(|(f, _)| f == p))
            .map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
            .collect();
        let question = if unsaved.is_empty() {
            question
        } else {
            format!("{question}\n\nUnsaved changes in {} will be replaced.", unsaved.join(", "))
        };
        let prompt = Prompt {
            title: label.into(),
            body: question,
            input: None,
            choices: vec![
                Choice::new(label, move |_, _, cx| {
                    ws.update(cx, |w, cx| {
                        let done = w.git(cx).read(cx).restore_history(files.clone(), cx);
                        cx.spawn(async move |w, cx| {
                            let result = done.await;
                            w.update(cx, |w, cx| match result {
                                Ok(()) => {
                                    let what = match files.as_slice() {
                                        [(path, _)] => path
                                            .file_name()
                                            .map(|n| n.to_string_lossy().into_owned())
                                            .unwrap_or_default(),
                                        many => format!("{} files", many.len()),
                                    };
                                    w.notify(Level::Info, format!("{what} reverted"), cx);
                                    tab.update(cx, |t, cx| t.load(cx)).ok();
                                }
                                Err(e) => w.notify(Level::Error, e.message, cx),
                            })
                            .ok();
                        })
                        .detach();
                    })
                    .ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// [`Self::run_config`], then `then` once the process ends, with how it ended (none: it never started).
    pub fn run_config_then(
        &mut self,
        config: ide_run::RunConfig,
        then: impl FnOnce(&mut crate::run::Run, Option<crate::run::Exit>, &mut Context<crate::run::Run>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let run = self.run_bar.read(cx).run().clone();
        self.show_tool(ToolId::Run, cx);
        cx.defer(move |cx| run.update(cx, |r, cx| r.start_then(config, then, cx)));
    }

    /// View > Recent Changes: the project's latest Local History events; choosing one opens its history.
    /// Runs `config` in the Run window, as the play icons do.
    pub fn run_config(&mut self, config: ide_run::RunConfig, cx: &mut Context<Self>) {
        let run = self.run_bar.read(cx).run().clone();
        self.show_tool(ToolId::Run, cx);
        cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
    }

    pub(crate) fn debug_config(&mut self, config: ide_run::RunConfig, cx: &mut Context<Self>) {
        let debugger = self.debugger.clone();
        cx.defer(move |cx| debugger.update(cx, |d, cx| d.start_with(Some(config), cx)));
    }

    /// Continues with `config`, a TypeScript script that was built before the Node.js of its folder answered (the
    /// project was only just trusted) rebuilt once it has: `npx tsx` would ask to install a package nobody sees.
    /// `tool` shows meanwhile; a second start of the same configuration is ignored until the first one goes on.
    fn when_node_known(
        &mut self,
        config: ide_run::RunConfig,
        tool: ToolId,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, ide_run::RunConfig, &mut Context<Self>) + 'static,
    ) {
        let interpreter = crate::targets::trusted_node_interpreter(&self.backend);
        let Some(interpreter) = interpreter.filter(|_| crate::targets::awaits_node_version(&config)) else {
            return then(self, config, cx);
        };
        if !self.scripts_waiting.insert(config.id.clone()) {
            return;
        }
        self.show_tool(tool, cx);
        let root = self.project.as_ref().map(|p| p.root.clone());
        let id = config.id.clone();
        cx.spawn(async move |this, cx| {
            let config =
                cx.background_spawn(async move { crate::targets::with_node_version(config, interpreter) }).await;
            this.update(cx, |this, cx| {
                this.scripts_waiting.remove(&id);
                if this.project.as_ref().map(|p| &p.root) == root.as_ref() {
                    then(this, config, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Go Generate File / Package on the active editor's file.
    pub fn go_generate(&mut self, scope: crate::golang::Scope, cx: &mut Context<Self>) {
        let path = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        if let Some(config) = path.and_then(|p| crate::golang::generate(&p, scope, &[])) {
            self.run_config(config, cx);
        }
    }

    /// Run golangci-lint: lints the project's Go module and lists its issues in Problems (Project Errors).
    pub fn golangci_lint(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let project = root.clone();
        let task = self.backend.call_trusted(cx, move |_, _| async move {
            tokio::task::spawn_blocking(move || crate::golint::run(&root))
                .await
                .map_err(|e| ide_core::IdeError::unavailable(e.to_string()))?
        });
        let events = self.backend.events.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok((issues, failed)) => {
                    if !failed.is_empty() {
                        let text: Vec<_> = failed.iter().map(|(_, m)| m.as_str()).collect();
                        this.notify(Level::Error, text.join("; "), cx);
                    }
                    let dirs: Vec<_> = failed.into_iter().map(|(d, _)| d).collect();
                    let gone = crate::golint::remember(&project, &issues, &dirs);
                    let count: usize = issues.values().map(Vec::len).sum();
                    events.update(cx, |_, cx| {
                        let empty = gone.into_iter().map(|p| (p, Vec::new()));
                        for (path, items) in empty.chain(issues) {
                            let source = crate::golint::SOURCE.to_owned();
                            cx.emit(BackendEvent::Ide(IdeEvent::Diagnostics { path: path.into(), source, items }));
                        }
                    });
                    if count > 0 {
                        this.problems().update(cx, |p, cx| p.set_tab(crate::problems::Tab::Project, cx));
                        this.show_tool(ToolId::Problems, cx);
                    } else if dirs.is_empty() {
                        this.notify(Level::Info, "golangci-lint found no issues", cx);
                    }
                }
                Err(e) => this.notify(Level::Error, e.message, cx),
            })
            .ok();
        })
        .detach();
    }

    /// A `go mod` / `go work` command on the `go.mod` or `go.work` at `path`; Add Directory asks which one first.
    pub fn go_module(&mut self, op: crate::golang::ModOp, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if op == crate::golang::ModOp::Get {
            return self.add_go_module(Some(path), window, cx);
        }
        if op != crate::golang::ModOp::Use {
            let Some(config) = crate::golang::module_command(op, &path, None) else { return };
            if op != crate::golang::ModOp::Tidy {
                return self.run_config(config, cx);
            }
            // The banner goes once tidy succeeded on the go.mod as saved when it started.
            let saved: Vec<_> = self
                .editors
                .read(cx)
                .tabs()
                .iter()
                .filter_map(|view| Some((view.downgrade(), view.read(cx).tidy_revision(&path)?)))
                .collect();
            let run = self.run_bar.read(cx).run().clone();
            self.show_tool(ToolId::Run, cx);
            cx.defer(move |cx| {
                run.update(cx, |r, cx| {
                    r.start_then(
                        config,
                        move |_, exit, cx| {
                            if exit.is_some_and(|e| e.code == Some(0)) {
                                for (view, revision) in saved {
                                    view.update(cx, |v, cx| v.tidy_done(&path, revision, cx)).ok();
                                }
                            }
                        },
                        cx,
                    )
                })
            });
            return;
        }
        let ws = cx.entity();
        let prompt = crate::prompt::Prompt {
            title: "Add Directory to Go Workspace".into(),
            body: "Module directory: relative to go.work, or an absolute folder that holds a go.mod.".into(),
            input: Some("./".into()),
            choices: vec![
                crate::prompt::Choice::new("Add", move |answer, _, cx| {
                    let config = answer.and_then(|d| crate::golang::module_command(op, &path, Some(&d)));
                    if let Some(config) = config {
                        ws.update(cx, |w, cx| w.run_config(config, cx));
                    }
                })
                .primary(),
                crate::prompt::Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Add Go Module…: the dialog that finds a module, picks its version and the `go.mod`, and runs `go get`.
    pub fn add_go_module(&mut self, from: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        if !project.trusted {
            let root = project.root.clone();
            self.notify(
                Level::Warning,
                "Adding a Go module is off in restricted mode. Trust the project to add modules.",
                cx,
            );
            return self.ask_trust(root, window, cx);
        }
        crate::goadd::open(self, from, window, cx);
    }

    pub fn show_recent_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let list = self.git(cx).read(cx).read_history(root.clone(), cx);
        let at = point(window.viewport_size().width / 2. - px(200.), px(120.));
        cx.spawn(async move |this, cx| {
            let Ok(found) = list.await else { return };
            this.update(cx, |this, cx| {
                this.recent = Some((at, crate::difftab::recent_changes(found.entries)));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Local History > Put Label...: names the state of every file of the project.
    pub fn put_label(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ws = cx.weak_entity();
        let prompt = Prompt {
            title: "Put Label".into(),
            body: "Label name:".into(),
            input: Some(String::new()),
            choices: vec![
                Choice::new("OK", move |name, _, cx| {
                    let Some(name) = name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()) else { return };
                    ws.update(cx, |w, cx| {
                        let done = w.git(cx).read(cx).put_label(name.clone(), cx);
                        cx.spawn(async move |w, cx| {
                            let result = done.await;
                            w.update(cx, |w, cx| match result {
                                Ok(()) => w.notify(Level::Info, format!("Label '{name}' added to Local History"), cx),
                                Err(e) => w.notify(Level::Error, e.message, cx),
                            })
                            .ok();
                        })
                        .detach();
                    })
                    .ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Opens the diff viewer of what commit `id` changed in `path` as a tab of the focused editor group.
    pub fn open_commit_diff(&mut self, path: PathBuf, old: Option<PathBuf>, id: String, cx: &mut Context<Self>) {
        let (from, chain) = (format!("{id}^"), vec![ChainFile { path, old }]);
        self.open_revs_diff(chain, 0, from, id, cx);
    }

    /// Opens the diff viewer of a shelved change of `path` as a tab of the focused editor group.
    pub fn open_shelf_diff(&mut self, path: PathBuf, before: String, after: String, cx: &mut Context<Self>) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::difftab::DiffTab::shelved(git, weak, path, (before, after), cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
    }

    /// Opens a read-only diff of two texts of `path`, with the names of their sides, as a tab of the focused group.
    pub fn open_texts_diff(
        &mut self,
        path: PathBuf,
        sides: (String, String),
        names: (String, String),
        cx: &mut Context<Self>,
    ) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::difftab::DiffTab::texts(git, weak, path, sides, names, cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
    }

    /// Opens the diff viewer of `chain[at]` between revisions `from` and `to`; the tab steps through the chain.
    pub fn open_revs_diff(
        &mut self,
        chain: Vec<ChainFile>,
        at: usize,
        from: String,
        to: String,
        cx: &mut Context<Self>,
    ) {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::difftab::DiffTab::between(git, weak, chain, at, from, to, cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab, cx));
    }

    /// Opens a pull request's review diff like [`Self::open_revs_diff`]; the caller hands the tab its threads.
    pub fn open_review_diff(
        &mut self,
        chain: Vec<ChainFile>,
        at: usize,
        from: String,
        to: String,
        cx: &mut Context<Self>,
    ) -> Entity<crate::difftab::DiffTab> {
        let (git, weak) = (self.git(cx), cx.weak_entity());
        let tab = cx.new(|cx| crate::difftab::DiffTab::between(git, weak, chain, at, from, to, cx));
        self.editors.update(cx, |a, cx| a.open_diff(tab.clone(), cx));
        tab
    }

    pub fn open_file(&mut self, path: PathBuf, pos: Option<Pos>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((notebook, cell)) = crate::notebook::cell_target(&path) {
            return self.open_notebook_cell(notebook, cell, pos, window, cx);
        }
        self.editors.update(cx, |area, cx| area.open(path, pos, window, cx));
    }

    /// Opens the notebook of a cell (a definition or a problem in it) and puts the caret in the cell.
    fn open_notebook_cell(
        &mut self,
        notebook: PathBuf,
        cell: String,
        pos: Option<Pos>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open = self.notebook_at(&notebook, cx).map_or_else(|| notebook.clone(), |v| v.read(cx).path.clone());
        self.open_file(open, None, window, cx);
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..100 {
                // The tab opens on the next frame and takes the focus; the caret follows once it has.
                cx.background_executor().timer(Duration::from_millis(50)).await;
                let revealed = this.update_in(cx, |this, window, cx| {
                    let Some(view) = this.notebook_at(&notebook, cx).filter(|_| this.notebook_pending.is_none()) else {
                        return false;
                    };
                    let key = crate::notebook::tab_key(&view.read(cx).path);
                    // Another tab came to the front meanwhile: the caret is not wanted any more.
                    this.editors.read(cx).front_extra().as_ref() != Some(&key)
                        || view.update(cx, |v, cx| v.reveal(&cell, pos, window, cx))
                });
                if revealed.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    /// A folder a navigation ended in (a `go.mod` replace target): shown open in the Project tree; one outside the
    /// project (the module cache) opens its `go.mod`.
    pub fn open_folder(&mut self, dir: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let root = self.project.as_ref().map(|p| p.root.clone());
        if root.as_ref().is_some_and(|r| dir.starts_with(r)) {
            self.show_tool(ToolId::Project, cx);
            self.tree.update(cx, |t, cx| t.open_folder(&dir, window, cx));
        } else if self.tree.read(cx).in_library(&dir) || ide_vfs::is_archive_path(&dir) {
            self.show_tool(ToolId::Project, cx);
            self.tree.update(cx, |t, cx| t.select_opened(&dir, window, cx));
        } else if self.backend.is_file(&dir.join("go.mod")) {
            self.open_file(dir.join("go.mod"), None, window, cx);
        } else {
            self.notify(Level::Info, format!("{} is outside the project", dir.display()), cx);
        }
    }

    /// Opens `path`, then runs the editor command on it once the host holds its text.
    fn in_file(&mut self, path: PathBuf, command: FileCommand, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file(path.clone(), None, window, cx);
        self.when_synced(path, window, cx, move |view, window, cx| {
            view.update(cx, |v, cx| match command {
                FileCommand::Reformat => v.format_document(window, cx),
                FileCommand::OptimizeImports => crate::actions::optimize_imports(v, window, cx),
                FileCommand::Rearrange => v.rearrange_code(window, cx),
            })
        })
    }

    /// Focuses the editor of `path` once the host holds its text, then runs `run` on its view directly: an action
    /// dispatched in the step that moved the focus goes to the focus of the last drawn frame and is lost.
    fn when_synced(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl Fn(&Entity<DocView>, &mut Window, &mut App) + 'static,
    ) {
        self.when_synced_or(path, window, cx, run, |_| {});
    }

    pub(crate) fn when_synced_or(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl Fn(&Entity<DocView>, &mut Window, &mut App) + 'static,
        timeout: impl FnOnce(&mut App) + 'static,
    ) {
        self.with_synced_view(path, true, window, cx, run, timeout);
    }

    fn with_synced_view(
        &mut self,
        path: PathBuf,
        take_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
        run: impl Fn(&Entity<DocView>, &mut Window, &mut App) + 'static,
        timeout: impl FnOnce(&mut App) + 'static,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..100 {
                let done = this.update_in(cx, |this, window, cx| {
                    let area = this.editors.read(cx);
                    // In a split the caret moved in the view of the focused group, which may be the second view.
                    let Some(view) = area
                        .active()
                        .filter(|v| v.read(cx).path == path)
                        .or_else(|| area.tabs().iter().find(|t| t.read(cx).path == path))
                        .cloned()
                    else {
                        return false;
                    };
                    let state = view.read(cx).state.clone();
                    let len = state.read(cx).text().len();
                    if view.read(cx).sync_state(len) != Some(true) {
                        return false;
                    }
                    if take_focus {
                        let focus = state.read(cx).focus_handle(cx);
                        window.focus(&focus, cx);
                    }
                    run(&view, window, cx);
                    true
                });
                if done.unwrap_or(true) {
                    return;
                }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
            this.update(cx, |_, cx| timeout(cx)).ok();
        })
        .detach();
    }

    /// A file is recent when its tab becomes active, not only when it is opened (`tracking.ts`).
    fn mark_recent(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(path) = path.filter(|p| self.recent_marked.as_ref() != Some(p)) else { return };
        self.recent_marked = Some(path.clone());
        self.backend.call(cx, move |host, w| async move { ide_host::ops::nav::mark_recent(&host, &w, path) }).detach();
    }

    /// System Settings › Files of the project.
    fn files_settings(&self) -> ide_core::settings::FileSettings {
        self.backend.effective().files
    }

    /// Saves the edits of the tab left for another one, when Files › Save on tab switch is on.
    fn save_on_switch(&mut self, left: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(left) = left else { return };
        if !self.files_settings().auto_save {
            return;
        }
        let dirty = self.editors.read(cx).to_save(cx).into_iter().find(|v| v.read(cx).path == left);
        if let Some(view) = dirty {
            view.update(cx, |v, cx| v.autosave(cx));
        }
    }

    /// A window that comes to the front asks the host for external changes its watchers missed.
    fn sync_from_disk(&mut self, cx: &mut Context<Self>) {
        let backend = self.backend.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(200)).await;
            let call = this.update(cx, |_, cx| {
                backend.call(cx, |host, w| async move { ide_host::ops::doc::doc_sync_from_disk(&host, &w).await })
            });
            if let Ok(call) = call {
                call.await.ok();
            }
        })
        .detach();
    }

    pub fn everywhere(&self) -> &Entity<crate::everywhere::Everywhere> {
        &self.everywhere
    }

    pub fn search_panel(&self) -> &Entity<SearchPanel> {
        &self.search_panel
    }

    pub fn find_popup(&self) -> &Entity<FindPopup> {
        &self.find_popup
    }

    pub fn find_in_files(&mut self, replacing: bool, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        let open: Vec<PathBuf> = self.editors.read(cx).tabs().iter().map(|v| v.read(cx).path.clone()).collect();
        let excluded = self.tree.read(cx).excluded_folder(window, cx);
        self.find_popup.update(cx, |p, cx| {
            p.show(replacing, active, open, window, cx);
            if let Some(dir) = excluded {
                p.panel().clone().update(cx, |panel, cx| panel.search_in(&dir, window, cx));
            }
        });
    }

    pub fn search_everywhere(&mut self, tab: crate::everywhere::Tab, window: &mut Window, cx: &mut Context<Self>) {
        self.publish_plugin_facts(cx);
        let active = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        let libraries = self.tree.read(cx).library_archives();
        self.everywhere.update(cx, |e, cx| {
            e.set_libraries(libraries);
            e.show(tab, active, window, cx)
        });
    }

    pub fn quick_open(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active_editor(cx).map(|v| v.read(cx).path.clone());
        self.quick.update(cx, |q, cx| q.show(mode, active, window, cx));
    }

    /// Whether `tool`'s window is on screen.
    pub fn tool_shown(&self, tool: ToolId) -> bool {
        [self.left, self.left_low, self.right, self.bottom].contains(&Some(tool))
    }

    /// Opens agent task `task` in the Agent window.
    pub fn open_agent_task(&mut self, task: String, window: &mut Window, cx: &mut Context<Self>) {
        self.show_tool(ToolId::Agent, cx);
        self.agent_panel().update(cx, |a, cx| a.select(Some(task), cx));
        let focus = self.agent_panel().read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// What the Agent window, or a task's editor tab, asks of the workspace.
    fn agent_event(&mut self, event: &crate::agent::AgentPanelEvent, window: &mut Window, cx: &mut Context<Self>) {
        use crate::agent::AgentPanelEvent as E;
        match event {
            E::OpenFile { path, line, column } => {
                let pos = line
                    .map(|l| ide_core::Pos { line: l.saturating_sub(1), col: column.unwrap_or(1).saturating_sub(1) });
                self.open_file(path.clone(), pos, window, cx);
            }
            E::OpenUrl(url) => {
                let (url, me) = (url.clone(), cx.weak_entity());
                cx.defer(move |cx| crate::plugins::links::open(&url, Some(&me), cx))
            }
            E::Attention { task, title, reason, shown } => {
                self.agent_attention(task.clone(), title, *reason, *shown, cx)
            }
            E::Counts => cx.notify(),
            E::OpenDiff { path, sides, names } => self.open_texts_diff(path.clone(), sides.clone(), names.clone(), cx),
            E::Recovered { interrupted, resumed } => self.agent_recovered(interrupted.clone(), resumed.clone(), cx),
            E::PickTurn { panel, task, turns } => {
                let items = turns.iter().map(|(_, text)| crate::chooser::Item::new(text.as_str())).collect();
                let (panel, task) = (panel.clone(), task.clone());
                let at: Vec<usize> = turns.iter().map(|(i, _)| *i).collect();
                self.chooser.update(cx, |c, cx| {
                    c.show(
                        "Go to Turn",
                        "Message",
                        items,
                        false,
                        move |picked, _, cx| {
                            let crate::chooser::Picked::Item(i) = picked else { return };
                            panel.update(cx, |p, cx| p.show_turn(&task, at[i], cx)).ok();
                        },
                        window,
                        cx,
                    );
                });
            }
            E::OpenInEditor { task } => self.open_agent_tab(task.clone(), window, cx),
            E::Removed { task } => {
                let key = crate::agent::tab::tab_key(task);
                self.agent_tabs.remove(&key);
                self.editors.update(cx, |a, cx| a.close_extra(&key, cx));
            }
            E::SignIn { agent, name } => {
                self.open_tool(ToolId::Terminal, window, cx);
                let (agent, name) = (agent.clone(), name.clone());
                self.in_terminal_window(window, cx, move |t, window, cx| t.sign_in_tab(agent, &name, window, cx));
            }
        }
    }

    /// Shows `task` in an editor tab: a panel of its own, kept in step with the Agent window through the backend. The
    /// tab's title and dot follow the task.
    pub fn open_agent_tab(&mut self, task: String, window: &mut Window, cx: &mut Context<Self>) {
        let key = crate::agent::tab::tab_key(&task);
        let title =
            self.agent_panel().read(cx).task(&task).map_or_else(|| "Agent Task".to_owned(), |t| t.title.clone());
        if self.editors.read(cx).extra(&key).is_none() {
            let (backend, overlay) = (self.backend.clone(), self.overlay.clone());
            let id = task.clone();
            let panel = cx.new(|cx| crate::agent::AgentPanel::pinned(backend, overlay, id, window, cx));
            let editors = self.editors.clone();
            panel.update(cx, |a, cx| a.follow_editors(&editors, cx));
            panel.update(cx, |p, cx| p.attach(window, cx));
            let tab_key = key.clone();
            let subscriptions = vec![
                cx.subscribe_in(&panel, window, |this, _, event, window, cx| this.agent_event(event, window, cx)),
                cx.observe(&panel, move |this, panel, cx| {
                    let Some((title, mark)) = panel.read(cx).tab_state() else { return };
                    this.editors.update(cx, |a, cx| {
                        a.set_extra_title(&tab_key, title, cx);
                        a.set_extra_mark(&tab_key, mark, cx);
                    });
                }),
            ];
            self.agent_tabs.insert(key.clone(), subscriptions);
            let view: AnyView = panel.into();
            self.editors.update(cx, |a, cx| a.open_extra(&key, title, "toolwindow-agents", move |_| view, cx));
        } else {
            self.editors.update(cx, |a, cx| a.open_extra(&key, title, "toolwindow-agents", |_| unreachable!(), cx));
        }
        if let Some(view) = self.editors.read(cx).extra(&key)
            && let Ok(panel) = view.downcast::<crate::agent::AgentPanel>()
        {
            let composer = panel.read(cx).composer().clone();
            composer.update(cx, |c, cx| c.focus(window, cx));
        }
    }

    /// A balloon for a task that finished, needs input or failed, unless the user is looking at it.
    fn agent_attention(
        &mut self,
        task: String,
        title: &str,
        reason: ide_agent::AgentAttentionReason,
        shown: bool,
        cx: &mut Context<Self>,
    ) {
        if shown && self.tool_shown(ToolId::Agent) {
            return;
        }
        if self.editors.read(cx).front_extra() == Some(crate::agent::tab::tab_key(&task)) {
            return;
        }
        let level = match reason {
            ide_agent::AgentAttentionReason::Failed => Level::Error,
            ide_agent::AgentAttentionReason::Input => Level::Warning,
            ide_agent::AgentAttentionReason::Finished => Level::Info,
        };
        let text = crate::agent::organize::attention_text(title, reason);
        let ws = cx.entity().downgrade();
        let open = std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
            ws.update(cx, |w, cx| w.open_agent_task(task.clone(), window, cx)).ok();
        });
        self.overlay.update(cx, |o, cx| o.notify_with(level, text, vec![("Open", open as _)], cx));
    }

    /// Reports the agent tasks a reopened project found interrupted (Resume / Resume All, Review), and those its
    /// recovery policy resumed (View, Stop / Stop All).
    fn agent_recovered(&mut self, interrupted: Vec<String>, resumed: Vec<String>, cx: &mut Context<Self>) {
        let (stopped, resuming) = crate::agent::recovery::report_text(interrupted.len(), resumed.len());
        let ws = cx.entity().downgrade();
        let agent = self.agent_panel();
        type Action = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
        let open = |task: String| -> Action {
            let ws = ws.clone();
            std::rc::Rc::new(move |window: &mut Window, cx: &mut App| {
                ws.update(cx, |w, cx| w.open_agent_task(task.clone(), window, cx)).ok();
            })
        };
        if let (Some(text), Some(first)) = (resuming, resumed.first()) {
            let (panel, tasks) = (agent.clone(), resumed.clone());
            let stop: Action = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                panel.update(cx, |p, cx| tasks.iter().for_each(|t| p.stop_task(t, cx)));
            });
            let label = if resumed.len() == 1 { "Stop" } else { "Stop All" };
            self.overlay.update(cx, |o, cx| {
                o.notify_with(Level::Info, text, vec![("View", open(first.clone())), (label, stop)], cx)
            });
        }
        if let (Some(text), Some(first)) = (stopped, interrupted.first()) {
            let panel = agent.clone();
            let resume: Action = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                panel.update(cx, |p, cx| p.resume_all(cx));
            });
            let label = if interrupted.len() == 1 { "Resume" } else { "Resume All" };
            self.overlay.update(cx, |o, cx| {
                o.offer(Level::Info, text, vec![(label, resume), ("Review", open(first.clone()))], cx)
            });
        }
    }

    /// The tool windows shown on the left and at the bottom.
    pub fn open_tools(&self) -> (Option<ToolId>, Option<ToolId>) {
        (self.left, self.bottom)
    }

    /// The tool window on the right side.
    pub fn open_right(&self) -> Option<ToolId> {
        self.right
    }

    /// The tool window in the lower half of the left side.
    pub fn open_left_low(&self) -> Option<ToolId> {
        self.left_low
    }

    fn slot(&mut self, tool: ToolId) -> &mut Option<ToolId> {
        match (tool.is_left_low(), tool.is_left()) {
            _ if tool.is_right() => &mut self.right,
            (true, _) => &mut self.left_low,
            (_, true) => &mut self.left,
            _ => &mut self.bottom,
        }
    }

    /// Writes the editor session shortly after the last change.
    fn schedule_session_save(&mut self, cx: &mut Context<Self>) {
        if self.session_root.is_none() {
            return;
        }
        self.session_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            this.update(cx, |this, cx| this.save_session(cx)).ok();
        }));
    }

    /// Writes the editor session of the project now. Not while a restore is still opening files.
    pub fn save_session(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.session_root.clone() else { return };
        if self.editors.read(cx).restoring() {
            return;
        }
        if !self.sizes_pending {
            let read = |state: &Entity<ResizableState>, open: bool, ix: usize, cx: &App| {
                state.read(cx).sizes().get(ix).map(|s| f32::from(*s)).filter(|s| open && *s > 0.)
            };
            self.sizes = (
                read(&self.side_split, self.left.is_some() || self.left_low.is_some(), 0, cx).or(self.sizes.0),
                read(&self.bottom_split, self.bottom.is_some(), 1, cx).or(self.sizes.1),
            );
        }
        let sizes = self.sizes;
        let run = self.run_bar.read(cx).run().read(cx);
        if run.root() == Some(root.as_path()) && self.project.as_ref().is_some_and(|p| p.trusted) {
            crate::session::remember_run(&mut self.session_run_config, run.listed(), run.selected_id());
        }
        let session = self.editors.read(cx).snapshot(cx).map(|mut s| {
            s.tools = Some(crate::session::Tools {
                left: self.left.map(|t| t.name().to_owned()).or_else(|| self.absent_tools[0].clone()),
                left_low: self.left_low.map(|t| t.name().to_owned()).or_else(|| self.absent_tools[1].clone()),
                bottom: self.bottom.map(|t| t.name().to_owned()).or_else(|| self.absent_tools[2].clone()),
                left_size: sizes.0,
                bottom_size: sizes.1,
                window: self.window_place,
                run_config: self.session_run_config.clone(),
                pinned: Some(
                    ToolId::ALL.into_iter().filter(|t| self.pinned.contains(t)).map(|t| t.label().to_owned()).collect(),
                ),
                hidden: {
                    let mut hidden: Vec<String> = self.hidden_tools.iter().cloned().collect();
                    hidden.sort();
                    hidden
                },
            });
            s
        });
        crate::session::store(&self.backend.dirs.data, &root, session.as_ref());
    }

    fn restore_session(&mut self, root: &Path, window: &mut Window, cx: &mut Context<Self>) {
        // A Cargo project shows the Cargo tool window's button, unless a saved layout lists the buttons shown.
        if self.backend.is_file(&root.join("Cargo.toml")) {
            self.pinned.insert(ToolId::Cargo);
        }
        self.session_run_config = None;
        let Some(session) = crate::session::load(&self.backend.dirs.data, root) else { return };
        self.session_run_config = session.tools.as_ref().and_then(|tools| tools.run_config.clone());
        if let Some(tools) = &session.tools {
            let all = self.tools();
            let find = |name: &Option<String>| all.iter().copied().find(|t| Some(t.name()) == name.as_deref());
            self.sizes = (tools.left_size, tools.bottom_size);
            self.sizes_pending = self.sizes != (None, None);
            let left = find(&tools.left).filter(|t| t.is_left());
            self.left = left.filter(|t| !t.is_left_low());
            self.left_low = find(&tools.left_low).or(left).filter(|t| t.is_left_low());
            self.bottom = find(&tools.bottom).filter(|t| !t.is_left());
            let absent = |name: &Option<String>| {
                name.clone().filter(|n| n.starts_with("plugin.") && !all.iter().any(|t| t.name() == n))
            };
            self.absent_tools = [absent(&tools.left), absent(&tools.left_low), absent(&tools.bottom), None];
            self.hidden_tools = tools.hidden.iter().cloned().collect();
            if let Some(names) = &tools.pinned {
                self.pinned = ToolId::ALL.into_iter().filter(|t| names.iter().any(|n| n == t.label())).collect();
            }
            let shown = self.plugin_tools.iter().filter(|t| !self.hidden_tools.contains(t.name()));
            self.pinned.extend(shown.copied());
            self.pinned.retain(|t| !self.hidden_tools.contains(t.name()));
        }
        if !self.is_sharing() {
            self.editors.update(cx, |a, cx| a.restore(&session, window, cx));
        }
    }

    fn is_sharing(&self) -> bool {
        self.sharing.is_some() && self.sharing == self.claim
    }

    fn note_shown(&mut self, tool: ToolId) {
        self.hidden_tools.remove(tool.name());
        let at = [tool.is_left_low(), tool.is_left(), tool.is_right(), true].iter().position(|on| *on).unwrap_or(3);
        self.absent_tools[[1, 0, 3, 2][at]] = None;
    }

    pub fn show_tool(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        if self.focus_detached_terminal(tool, cx) {
            return;
        }
        self.note_shown(tool);
        *self.slot(tool) = Some(tool);
        self.pinned.insert(tool);
        if tool == ToolId::LspConsole {
            self.lsp_console().update(cx, |p, cx| p.reload(cx));
        }
        self.schedule_session_save(cx);
        cx.notify();
    }

    /// Switches the theme in every window and stores it as `appearance.theme`, as the web does; an explicit choice ends "Sync with OS".
    pub fn choose_theme(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.theme = id.to_owned();
        setting.sync_with_os = false;
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        let id = serde_json::Value::from(id).to_string();
        theme::store(&self.backend, cx, move |host, w| async move {
            use ide_host::ops::project::settings_set;
            use ide_workspace::SettingsScope::Global;
            // The theme last: once it is stored, so is the rest.
            settings_set(&host, &w, Global, "appearance.syncWithOs".into(), "false".into())?;
            settings_set(&host, &w, Global, "appearance.theme".into(), id).map(drop)
        });
        self.gear = None;
        cx.notify();
    }

    /// Appearance › "Adjust colors for red-green vision deficiency": flips `appearance.redGreenVision` and stores it.
    pub fn toggle_red_green(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.red_green = !setting.red_green;
        let on = setting.red_green.to_string();
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        theme::store(&self.backend, cx, move |host, w| async move {
            use ide_host::ops::project::settings_set;
            use ide_workspace::SettingsScope::Global;
            settings_set(&host, &w, Global, "appearance.redGreenVision".into(), on).map(drop)
        });
        self.gear = None;
        cx.refresh_windows();
    }

    /// Customize Main Toolbar: shows or hides the widget `id` (`None` restores the default toolbar) and stores `appearance.mainToolbar`.
    fn customize_toolbar(&mut self, id: Option<&str>, window: &mut Window, cx: &mut Context<Self>) {
        let saved = cx.global::<theme::Setting>().main_toolbar.clone();
        self.set_main_toolbar(id.map(|id| toolbar::toggle(saved.as_ref(), id)), window, cx);
    }

    /// Saves the title bar layout (`appearance.mainToolbar`); `None` is the default one.
    pub fn set_main_toolbar(
        &mut self,
        layout: Option<ide_core::settings::MainToolbarSettings>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.main_toolbar = layout;
        let json = serde_json::to_string(&setting.main_toolbar).unwrap_or_else(|_| "null".into());
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        theme::store(&self.backend, cx, move |host, w| async move {
            use ide_host::ops::project::settings_set;
            use ide_workspace::SettingsScope::Global;
            settings_set(&host, &w, Global, "appearance.mainToolbar".into(), json).map(drop)
        });
        self.gear = None;
        self.toolbar_menu = None;
        cx.refresh_windows();
    }

    /// The check items of the toolbar menu (ids `base..`) and "Reset to Default" (id `base + 100`).
    fn toolbar_rows(base: usize, cx: &App) -> Vec<crate::ctxpop::Row> {
        use crate::ctxpop::Row;
        use crate::locale::text;
        let layout = toolbar::layout(cx.global::<theme::Setting>().main_toolbar.as_ref());
        let mut rows: Vec<Row> = toolbar::WIDGETS
            .iter()
            .enumerate()
            .map(|(i, (id, label, _))| Row::item(base + i, text(label).to_string()).active(toolbar::shown(&layout, id)))
            .collect();
        rows.push(Row::Sep);
        rows.push(Row::item(base + 101, text("Customize Toolbar\u{2026}").to_string()));
        rows.push(Row::item(base + 100, text("Reset to Default").to_string()));
        rows
    }

    fn pick_toolbar(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if id == 101 {
            return self.customize_main_toolbar(window, cx);
        }
        let widget = (id < 100).then(|| toolbar::WIDGETS[id % 10].0);
        self.customize_toolbar(widget, window, cx);
    }

    /// One title bar widget, or `None` for one that has nothing to show.
    fn title_widget(&self, id: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        Some(match id {
            toolbar::PROJECT => self.project_widget.clone().into_any_element(),
            toolbar::VCS => self.git_bar.clone().into_any_element(),
            toolbar::RUN if self.unity.read(cx).is_unity() => {
                let (run, unity) = (self.run_bar.clone(), self.unity.clone());
                div().flex().flex_row().items_center().gap(px(4.)).child(run).child(unity).into_any_element()
            }
            toolbar::RUN => self.run_bar.clone().into_any_element(),
            toolbar::BUILD => {
                let building = self.build.read(cx).is_running();
                self.title_button("title-build", "toolwindow-build", "Build Project", cx)
                    .debug_selector(|| "title-build".into())
                    .when(building, |b| b.opacity(0.4).cursor_default())
                    .when(!building, |b| {
                        b.on_click(cx.listener(|this, _, _, cx| {
                            let cmake = this.selected_cmake_build(cx);
                            this.build().update(cx, |b, cx| b.start(ide_build::compile::BuildKind::Build, cmake, cx));
                        }))
                    })
                    .into_any_element()
            }
            toolbar::SEARCH => self
                .title_button("search-everywhere", "search", "Search Everywhere", cx)
                .on_click(cx.listener(|this, _, window, cx| this.quick_open(Mode::Files, window, cx)))
                .into_any_element(),
            _ => return None,
        })
    }

    /// Asks whether this project's Rust tests (gutter, Rerun Failed) run with `cargo test` or `cargo nextest run`.
    pub fn choose_rust_test_runner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let nextest = crate::targets::nextest(&self.backend.host, &self.backend.window);
        let set = |runner: &'static str, backend: Backend| {
            move |_: Option<String>, _: &mut Window, cx: &mut App| {
                backend
                    .call(cx, move |host, w| async move {
                        use ide_workspace::SettingsScope::Project;
                        let runner = serde_json::Value::from(runner).to_string();
                        ops::project::settings_set(&host, &w, Project, "languages.rust.testRunner".into(), runner)
                            .map(drop)
                    })
                    .detach();
            }
        };
        let prompt = Prompt {
            title: "Rust Test Runner".into(),
            body: crate::locale::message(
                "Gutter test runs and Rerun Failed use {runner} in this project. cargo nextest run needs cargo-nextest \
                 (cargo install cargo-nextest); doctests always run with cargo test.",
                "runner",
                if nextest { "cargo nextest run" } else { "cargo test" },
            ),
            input: None,
            choices: vec![
                Choice::new("cargo test", set("cargo", self.backend.clone())).primary_if(!nextest),
                Choice::new("cargo nextest run", set("nextest", self.backend.clone())).primary_if(nextest),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Asks whether rust-analyzer's diagnostics come from `cargo check` or `cargo clippy`, with which extra
    /// arguments, and whether the check runs on save.
    pub fn choose_rust_linter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rust = self.backend.effective().languages.rust;
        let clippy = rust.check_command == "clippy";
        let set = |values: Vec<(&'static str, serde_json::Value)>, backend: Backend| {
            move |args: Option<String>, _: &mut Window, cx: &mut App| {
                let mut values = values;
                if let Some(args) = args {
                    values.push(("checkArgs", args.trim().into()));
                }
                backend
                    .call(cx, move |host, w| async move {
                        use ide_workspace::SettingsScope::Project;
                        for (key, value) in values {
                            let key = format!("languages.rust.{key}");
                            ops::project::settings_set(&host, &w, Project, key, value.to_string())?;
                        }
                        Ok(())
                    })
                    .detach();
            }
        };
        let command = |name: &'static str| vec![("checkCommand", serde_json::Value::from(name))];
        let on_save = !rust.check_on_save;
        let prompt = Prompt {
            title: "Rust External Linter".into(),
            body: crate::locale::message(
                if rust.check_on_save {
                    "rust-analyzer shows the warnings of {tool} in this project each time a file is saved, and their suggested fixes \
                     under Show Context Actions. Extra arguments go after the command, for example -- -W clippy::pedantic."
                } else {
                    "rust-analyzer shows the warnings of {tool} in this project; it does not run on save, and their suggested fixes \
                     under Show Context Actions. Extra arguments go after the command, for example -- -W clippy::pedantic."
                },
                "tool",
                if clippy { "cargo clippy" } else { "cargo check" },
            ),
            input: Some(rust.check_args.clone()),
            choices: vec![
                Choice::new("Cargo Check", set(command("check"), self.backend.clone())).primary_if(!clippy),
                Choice::new("Clippy", set(command("clippy"), self.backend.clone())).primary_if(clippy),
                Choice::new(
                    if on_save { "Run on Save" } else { "Don't Run on Save" },
                    set(vec![("checkOnSave", on_save.into())], self.backend.clone()),
                ),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// View › Compact Mode: flips `appearance.compactMode` in every window, stores it and refreshes the menu check mark.
    pub fn toggle_compact_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut setting = cx.global::<theme::Setting>().clone();
        setting.compact_mode = !setting.compact_mode;
        let on = setting.compact_mode.to_string();
        theme::set_setting(setting, window.appearance() == WindowAppearance::Dark, cx);
        cx.set_menus(crate::menus::menus());
        for view in self.editors.read(cx).tabs().to_vec() {
            let state = view.read(cx).state.clone();
            state.update(cx, |s, _| crate::hints::Hints::set_density(s));
        }
        theme::store(&self.backend, cx, move |host, w| async move {
            use ide_host::ops::project::settings_set;
            use ide_workspace::SettingsScope::Global;
            settings_set(&host, &w, Global, "appearance.compactMode".into(), on).map(drop)
        });
        cx.refresh_windows();
    }

    /// A tool key: shows the window and gives it the focus; a window without a focus target takes it from the one before.
    pub fn open_tool(&mut self, tool: ToolId, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus_detached_terminal(tool, cx) {
            return;
        }
        self.show_tool(tool, cx);
        let focus = match tool {
            ToolId::Project => self.tree.read(cx).focus_handle(cx),
            ToolId::Commit => self.commit_panel().read(cx).focus_handle(cx),
            ToolId::Actions => self.actions().read(cx).focus_handle(cx),
            ToolId::PullRequests => self.pull_requests().read(cx).focus_handle(cx),
            ToolId::Terminal => match self.term.read(cx).active_view() {
                Some(view) => view.read(cx).focus_handle(cx),
                None => self.focus.clone(),
            },
            ToolId::Search => {
                self.search_panel.update(cx, |p, cx| p.focus_query(cx));
                return;
            }
            ToolId::Inspection => self.inspection().read(cx).focus_handle().clone(),
            ToolId::Coverage => self.coverage().read(cx).focus_handle().clone(),
            ToolId::Logcat => self.logcat(window, cx).read(cx).focus_handle().clone(),
            ToolId::NpmScripts => {
                let panel = self.npm_scripts();
                // The panel reads the workspace, which is being updated here.
                let later = panel.clone();
                cx.defer(move |cx| later.update(cx, |p, cx| p.select_first(cx)));
                panel.read(cx).focus_handle(cx)
            }
            ToolId::UnitTests => self.unit_tests().read(cx).focus_handle().clone(),
            ToolId::LspConsole => self.lsp_console().read(cx).focus_handle().clone(),
            ToolId::Endpoints => self.endpoints().read(cx).focus_handle(cx),
            ToolId::Plugin(t) => match self.plugin_panels.get(&t.key) {
                Some(panel) => panel.read(cx).focus_handle(cx),
                None => self.focus.clone(),
            },
            _ => self.tool_focus[&tool].clone(),
        };
        window.focus(&focus, cx);
    }

    /// Maximize / Restore Size of a tool window: it fills the area of the editors and the other windows.
    pub fn toggle_maximized(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        self.maximized = if self.maximized == Some(tool) { None } else { Some(tool) };
        self.options_menu = None;
        cx.notify();
    }

    pub fn maximized(&self) -> Option<ToolId> {
        self.maximized
    }

    pub fn gear_open(&self) -> bool {
        self.gear.is_some()
    }

    /// The stripe button menu's Hide: the button goes under More Tool Windows and the window closes.
    pub fn hide_stripe_button(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        self.pinned.remove(&tool);
        if matches!(tool, ToolId::Plugin(_)) {
            self.hidden_tools.insert(tool.name().to_owned());
        }
        let slot = self.slot(tool);
        if *slot == Some(tool) {
            *slot = None;
        }
        self.stripe_menu = None;
        self.schedule_session_save(cx);
        cx.notify();
    }

    pub fn pinned(&self, tool: ToolId) -> bool {
        self.pinned.contains(&tool)
    }

    pub fn toggle_tool(&mut self, tool: ToolId, cx: &mut Context<Self>) {
        if self.focus_detached_terminal(tool, cx) {
            return;
        }
        let slot = self.slot(tool);
        *slot = if *slot == Some(tool) { None } else { Some(tool) };
        if *slot == Some(tool) {
            self.note_shown(tool);
            self.pinned.insert(tool);
            if tool == ToolId::LspConsole {
                self.lsp_console().update(cx, |p, cx| p.reload(cx));
            }
        } else if self.maximized == Some(tool) {
            self.maximized = None;
        }
        self.schedule_session_save(cx);
        cx.notify();
    }

    /// Resolve or Update Swift Packages: `swift package resolve|update` in a Run tab, in the folder of
    /// `path`, else of the active editor's `Package.swift`, else of the project's. When it ends, the run
    /// configurations and External Libraries are read again.
    pub fn swift_package(
        &mut self,
        operation: crate::swift::PackageOperation,
        path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let root = self.project.as_ref().map(|p| p.root.clone());
        let path = path.or_else(|| self.editors.read(cx).active().map(|d| d.read(cx).path.clone()));
        let config = crate::swift::package_manifest(path.as_deref(), root.as_deref())
            .and_then(|manifest| crate::swift::package_command(operation, &manifest));
        let Some(config) = config else {
            return self.notify(
                Level::Warning,
                "No Package.swift found. Open a Package.swift, or a project with one in its root folder.",
                cx,
            );
        };
        self.show_tool(ToolId::Run, cx);
        let (run, tree) = (self.run_bar.read(cx).run().clone(), self.tree.clone());
        let package = config.cwd.clone();
        cx.defer(move |cx| {
            run.update(cx, |r, cx| {
                r.start_then(
                    config,
                    move |r, _, cx| {
                        r.reload(cx);
                        if let Some(package) = package {
                            tree.update(cx, |t, cx| t.swift_resolved(package.0, cx));
                        }
                    },
                    cx,
                )
            })
        });
    }

    pub fn notify(&mut self, level: Level, text: impl Into<String>, cx: &mut Context<Self>) {
        let text = text.into();
        self.tool_prompts.update(cx, |t, cx| t.notify(level, text, cx));
    }

    /// Reads whether the project has a background image of its own; the window then shows it instead of the user's.
    fn read_own_background(&mut self, cx: &mut Context<Self>) {
        let project = self.backend.host.project(&self.backend.window).ok();
        let own = project
            .filter(|p| p.settings.project_has("appearance.backgroundImage").unwrap_or(false))
            .map(|p| p.settings.effective().appearance.background_image);
        if self.own_background != own {
            self.own_background = own;
            cx.notify();
        }
    }

    /// The background image of the window: the project's own, else the user's or the theme's.
    pub fn background_image(&self, cx: &App) -> ide_core::settings::BackgroundImageSettings {
        self.own_background.clone().unwrap_or_else(|| theme::background_image(cx))
    }

    /// Applies the re-read settings; while an appearance write runs, again once it has ended.
    fn apply_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_own_background(cx);
        let Some(all) = Backend::settings(cx) else { return };
        crate::filelinks::apply(cx);
        if crate::locale::set(&all.appearance.locale) {
            crate::plugins::report_ui(&self.backend, cx);
            cx.set_menus(crate::menus::menus());
        }
        let setting = theme::Setting::from_settings(&all);
        // Not while the windows show values still being stored: the files have the ones before
        // (Restore Defaults right after a change), the next re-read the new ones.
        if theme::storing() {
            let stored = theme::stored();
            cx.spawn_in(window, async move |this, cx| {
                if stored.await.is_ok() {
                    this.update_in(cx, |this, window, cx| this.apply_settings(window, cx)).ok();
                }
            })
            .detach();
        } else if setting != *cx.global::<theme::Setting>() {
            let compact = setting.compact_mode != theme::compact();
            theme::set_setting(setting, cx.window_appearance() == WindowAppearance::Dark, cx);
            theme::apply_zoom(window);
            if compact {
                cx.set_menus(crate::menus::menus());
                for view in self.editors.read(cx).tabs().to_vec() {
                    let state = view.read(cx).state.clone();
                    state.update(cx, |s, _| crate::hints::Hints::set_density(s));
                }
            }
            cx.refresh_windows();
        }
    }

    fn on_backend(&mut self, event: &BackendEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.plugin_navigation.update(cx, |n, cx| n.on_backend(event, cx));
        match event {
            BackendEvent::Ide(IdeEvent::WorkspaceEditApplied { .. }) | BackendEvent::Refactored { .. } => {
                self.editors.update(cx, |a, cx| a.refactoring_event(event, window, cx));
            }
            BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) => {
                crate::filecolor::invalidate(&self.backend.window, cx);
                cx.refresh_windows();
            }
            // Only the hand-edit reload: the app's own `settings_set` calls apply their value themselves.
            BackendEvent::Ide(IdeEvent::SettingsChanged { key }) if key == "settings.toml" => {
                crate::filecolor::invalidate(&self.backend.window, cx);
                crate::settingsync::changed(&self.backend, cx);
                cx.refresh_windows();
                crate::settings::keymap::sync(cx);
                self.backend.apply_recent_limit();
                self.apply_settings(window, cx);
                self.update_project_name(window, cx);
                self.sync_remote_host(cx);
            }
            BackendEvent::Ide(IdeEvent::Askpass { id, prompt, kind, remember }) => {
                let prompt =
                    crate::askpass::Prompt { id: *id, prompt: prompt.clone(), kind: *kind, remember: *remember };
                self.askpass.update(cx, |a, cx| a.push(prompt, window, cx));
            }
            BackendEvent::Ide(IdeEvent::AskpassDone { id }) => {
                self.askpass.update(cx, |a, cx| a.done(*id, window, cx));
            }
            BackendEvent::Ide(IdeEvent::ProjectTrustChanged { root, trusted }) => {
                if let Some(p) = self.project.as_mut().filter(|p| p.root == **root) {
                    p.trusted = *trusted;
                    crate::mcp::set_ready(&self.backend, *trusted, cx).detach();
                    self.unity.update(cx, |u, cx| u.trust_changed(*trusted, cx));
                    self.sync_project_plugins(cx);
                    if *trusted {
                        self.agent_panel().update(cx, |a, cx| a.project_trusted(cx));
                    }
                    cx.notify();
                }
            }
            BackendEvent::Ide(IdeEvent::UnityEditor { state }) => {
                self.unity.update(cx, |u, cx| u.set_state(*state, cx));
            }
            BackendEvent::Ide(IdeEvent::UnityPipeline { state }) => {
                self.unity.update(cx, |u, cx| u.set_pipeline(*state, cx));
            }
            BackendEvent::Ide(IdeEvent::UnityTests { run }) => {
                let runs = self.run_bar.read(cx).run().clone();
                runs.update(cx, |r, cx| r.unity_tests(run, cx));
            }
            BackendEvent::Ide(IdeEvent::UnityConsole { entries }) => {
                let runs = self.run_bar.read(cx).run().clone();
                runs.update(cx, |r, cx| r.unity_console(entries, cx));
            }
            BackendEvent::Ide(IdeEvent::McpRequest { id, request }) => {
                self.mcp_request(*id, request.clone(), window, cx)
            }
            BackendEvent::Ide(IdeEvent::VcsLogFilterChanged { root, branches, paths }) => {
                if self.project.as_ref().is_some_and(|p| p.root == **root) {
                    let mut filter = self.git(cx).read(cx).filter.clone();
                    if let Some(branches) = branches {
                        filter.set_branches(branches.clone());
                    }
                    if let Some(paths) = paths {
                        filter.set_paths(paths.iter().map(|p| p.to_string_lossy().into_owned()).collect());
                    }
                    self.git(cx).update(cx, |g, cx| g.set_filter(filter, cx));
                }
            }
            BackendEvent::Ide(IdeEvent::DeploymentConflicts { conflicts }) => {
                for conflict in conflicts {
                    self.deployment_conflicts.retain(|c| c.server != conflict.server || c.path != conflict.path);
                    self.deployment_conflicts.push_back(conflict.clone());
                }
                self.next_deployment_conflict(window, cx);
            }
            BackendEvent::Ide(IdeEvent::McpRequestClosed { id }) => {
                self.mcp_queue.retain(|(i, _)| i != id);
                if self.mcp_confirm.as_ref().is_some_and(|c| c.read(cx).id == *id) {
                    self.mcp_confirm = None;
                    self.mcp_next(window, cx);
                }
                cx.notify();
            }
            BackendEvent::Ide(IdeEvent::Notify { level, title, body }) => {
                let level = match format!("{level:?}").as_str() {
                    "Error" => Level::Error,
                    "Warning" => Level::Warning,
                    _ => Level::Info,
                };
                let text = match body {
                    Some(body) if !body.is_empty() => format!("{title}: {body}"),
                    _ => title.clone(),
                };
                self.notify(level, text, cx);
            }
            BackendEvent::Ide(IdeEvent::SettingsChanged { key }) => {
                if key.starts_with("ssh.") || key.starts_with("deployment.") {
                    self.sync_remote_host(cx);
                }
                self.post_plugin_event(ide_plugin::WorkbenchEvent::SettingsChanged(Vec::new()), cx)
            }
            BackendEvent::Ide(IdeEvent::VcsChanged { root, .. }) => {
                let root = root.0.to_string_lossy().into_owned();
                self.post_plugin_event(ide_plugin::WorkbenchEvent::VcsChanged(root), cx)
            }
            BackendEvent::Plugin(event) => self.on_plugin_event(event, window, cx),
            BackendEvent::Ide(IdeEvent::LspShowDocument { uri, path, selection, take_focus }) => {
                let path = path.clone().map(|p| p.into_path_buf());
                self.show_document(uri, path, *selection, *take_focus, window, cx);
            }
            _ => {}
        }
    }

    /// A language server's `window/showDocument` (sourcekit-lsp's Expand Macro): the file opens with the
    /// selection selected, read-only when it is outside the project; a web address opens in the browser.
    /// Without `take_focus` the focus stays where it is.
    pub(crate) fn show_document(
        &mut self,
        uri: &str,
        path: Option<PathBuf>,
        selection: Option<ide_core::Range>,
        take_focus: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = path else { return cx.open_url(uri) };
        let outside = self.project.as_ref().is_none_or(|p| !path.starts_with(&p.root));
        if take_focus {
            self.open_file(path.clone(), None, window, cx);
        } else {
            self.editors.update(cx, |area, cx| area.open_background(path.clone(), window, cx));
        }
        self.with_synced_view(
            path,
            take_focus,
            window,
            cx,
            move |view, _, cx| {
                view.update(cx, |v, cx| {
                    if let Some(range) = selection {
                        v.select_range(range, cx);
                    }
                    if outside {
                        v.set_read_only(true, cx);
                    }
                });
            },
            |_| {},
        );
    }

    /// Runs `then` once no tab holds unsaved work, asking what to do with it first.
    pub fn guard_unsaved(
        &mut self,
        then: impl FnOnce(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(session) = self.editors.read(cx).guarded_query(None, cx) {
            return crate::editor::EditorArea::warn_query(&self.overlay, session, window, cx);
        }
        let dirty = self.editors.read(cx).unsaved(cx);
        if dirty == 0 {
            return window.defer(cx, then);
        }
        self.editors.update(cx, |a, cx| a.drop_idle_saves(cx));
        let (save_editors, discard_editors, then) =
            (self.editors.clone(), self.editors.clone(), std::rc::Rc::new(std::cell::RefCell::new(Some(then))));
        let (skip, run) = (then.clone(), then);
        let prompt = Prompt {
            title: crate::locale::message(
                if dirty == 1 { "{count} file with unsaved changes" } else { "{count} files with unsaved changes" },
                "count",
                &dirty.to_string(),
            ),
            body: "Save them before continuing?".into(),
            input: None,
            choices: vec![
                Choice::new("Save All", move |_, window, cx| {
                    if let Some(then) = run.borrow_mut().take() {
                        save_editors.update(cx, |a, cx| a.save_everything_then(then, window, cx));
                    }
                })
                .primary(),
                Choice::new("Don't Save", move |_, window, cx| {
                    discard_editors.update(cx, |a, cx| a.discard_recovery(cx));
                    if let Some(then) = skip.borrow_mut().take() {
                        then(window, cx);
                    }
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn request_quit(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        cx.spawn(async move |_, cx| {
            cx.update(Workspace::quit);
        })
        .detach();
    }

    /// Asks window by window about unsaved files, then quits. Cancel (or Escape) anywhere ends the
    /// chain and nothing is lost; a second quit while a prompt is up does nothing.
    pub fn quit(cx: &mut App) {
        let windows = Workspace::live(cx);
        let asking =
            windows.iter().any(|(_, ws)| ws.read_with(cx, |w, cx| w.overlay.read(cx).is_open()).unwrap_or(false));
        let state = cx.default_global::<Windows>();
        if state.closing || (state.quitting && asking) {
            return;
        }
        state.quitting = true;
        for (_, ws) in &windows {
            ws.update(cx, |w, cx| w.editors.update(cx, |a, cx| a.drop_idle_saves(cx))).ok();
        }
        Workspace::ask_next(windows.into_iter().collect(), cx);
    }

    fn ask_next(mut queue: VecDeque<(AnyWindowHandle, WeakEntity<Workspace>)>, cx: &mut App) {
        while let Some((handle, ws)) = queue.pop_front() {
            if ws
                .read_with(cx, |w, cx| {
                    w.editors.read(cx).unsaved(cx) == 0 && w.editors.read(cx).guarded_query(None, cx).is_none()
                })
                .unwrap_or(true)
            {
                continue;
            }
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    ws.update(cx, |w, cx| w.guard_unsaved(move |_, cx| Workspace::ask_next(queue, cx), window, cx))
                })
                .ok();
            return;
        }
        Workspace::finish_quit(cx);
    }

    fn finish_quit(cx: &mut App) {
        match cx.default_global::<Windows>().quit.clone() {
            Some(quit) => quit(cx),
            None => Workspace::shutdown_and_quit(cx),
        }
    }

    /// Writes the unsaved text still waiting, stops the host (children, language servers) for at most
    /// `SHUTDOWN_LIMIT`, then quits. A second call does nothing.
    pub fn shutdown_and_quit(cx: &mut App) {
        let core = Backend::core(cx);
        if !core.begin_quit() {
            return;
        }
        cx.default_global::<Windows>().closing = true;
        Workspace::flush_recovery(cx);
        cx.spawn(async move |cx| {
            core.shutdown(crate::backend::SHUTDOWN_LIMIT).await;
            cx.update(|cx| cx.quit());
        })
        .detach();
    }

    /// Hands every window's pending recovery text to the writer and waits briefly for it.
    pub fn flush_recovery(cx: &mut App) {
        for (_, ws) in Workspace::live(cx) {
            ws.update(cx, |w, cx| {
                w.save_session(cx);
                w.editors.update(cx, |a, cx| a.flush_recovery(cx))
            })
            .ok();
        }
        Backend::store(cx).sync(Duration::from_millis(100));
    }

    /// Replaces what the end of a quit does; the headless test platform ignores `App::quit`.
    pub fn on_quit(cx: &mut App, quit: impl Fn(&mut App) + 'static) {
        cx.default_global::<Windows>().quit = Some(Rc::new(quit));
    }

    /// The windows that are open, oldest first.
    /// The workspace of `window`.
    pub fn of_window(window: &Window, cx: &App) -> Option<Entity<Workspace>> {
        let handle = window.window_handle();
        Workspace::live(cx).into_iter().find(|(h, _)| *h == handle).and_then(|(_, ws)| ws.upgrade())
    }

    pub fn open_windows(cx: &App) -> Vec<WeakEntity<Workspace>> {
        Workspace::live(cx).into_iter().map(|(_, ws)| ws).collect()
    }

    fn live(cx: &App) -> Vec<(AnyWindowHandle, WeakEntity<Workspace>)> {
        cx.try_global::<Windows>()
            .map(|w| w.list.iter().filter(|(_, ws)| ws.upgrade().is_some()).cloned().collect())
            .unwrap_or_default()
    }

    /// The window that has (or is opening) this folder, other than `except`.
    fn find_window(
        root: &Path,
        except: Option<EntityId>,
        cx: &App,
    ) -> Option<(AnyWindowHandle, WeakEntity<Workspace>)> {
        let root = canonical(root);
        Workspace::live(cx).into_iter().find(|(_, ws)| {
            Some(ws.entity_id()) != except && ws.read_with(cx, |w, _| w.claim.as_ref() == Some(&root)).unwrap_or(false)
        })
    }

    /// Brings the window that has the remote project `location` open to the front.
    pub fn show_remote(location: &str, cx: &mut App) -> bool {
        let claim = Path::new(location);
        let found = Workspace::live(cx)
            .into_iter()
            .find(|(_, ws)| ws.read_with(cx, |w, _| w.claim.as_deref() == Some(claim)).unwrap_or(false));
        let Some((handle, ws)) = found else { return false };
        Workspace::show(handle, &ws, None, cx);
        true
    }

    /// Opens a window for a remote project the connect dialog has connected to.
    pub fn open_remote(opened: crate::remote::Opened, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        let windows = cx.default_global::<Windows>();
        let step = px(28. * (windows.opened % 8) as f32);
        windows.opened += 1;
        let root = PathBuf::from(&opened.connected.root);
        let bounds = match crate::session::window_of(&opened.backend.dirs.data, &root) {
            Some([x, y, w, h]) => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
            None => Bounds::new(point(px(60.) + step, px(60.) + step), size(px(1200.), px(800.))),
        };
        gpui_kit::open_window(crate::titlebar::window_options(bounds), cx, |window, cx| {
            cx.new(|cx| {
                let mut this = Workspace::with_backend(opened.backend.clone(), None, window, cx);
                let session = cx.new(|cx| crate::remote::RemoteSession::new(opened, cx));
                this.attach_remote(session, window, cx);
                let workspace = cx.entity();
                window.defer(cx, move |window, cx| {
                    workspace.update(cx, |w, cx| w.load_project(root, None, window, cx));
                });
                this
            })
        })
        .ok()?;
        Workspace::last_opened(cx)
    }

    /// The connection of a remote window.
    pub fn remote(&self) -> Option<&Entity<crate::remote::RemoteSession>> {
        self.remote.as_ref()
    }

    fn attach_remote(
        &mut self,
        session: Entity<crate::remote::RemoteSession>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.claim = Some(PathBuf::from(&session.read(cx).location));
        self._subscriptions.push(cx.observe_in(&session, window, |this, session, _, cx| {
            if !session.read(cx).is_connected() {
                this.editors.update(cx, |a, cx| a.set_offline(cx));
            }
            this.status_bar.update(cx, |_, cx| cx.notify());
            cx.notify();
        }));
        self._subscriptions.push(cx.subscribe_in(&session, window, |this, _, event, window, cx| match event {
            crate::remote::SessionEvent::Reconnected { restarted } => this.reconnected(*restarted, window, cx),
        }));
        if let Ok(ports) = self.panel(ToolId::Ports).downcast::<crate::remote::PortsPanel>() {
            ports.update(cx, |p, cx| p.set_session(session.clone(), cx));
        }
        self.status_bar.update(cx, |b, cx| b.set_remote(session.clone(), cx));
        self.pinned.insert(ToolId::Ports);
        self.remote = Some(session);
    }

    /// The remote project's machine is back: everything the window shows of it is brought up to date.
    fn reconnected(&mut self, restarted: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.editors.update(cx, |a, cx| a.reconnected(restarted, window, cx));
        self.term.update(cx, |t, cx| t.reconnected(restarted, cx));
        self.run_bar.read(cx).run().clone().update(cx, |r, cx| r.reconnected(restarted, cx));
        self.tree.update(cx, |t, cx| t.reload(window, cx));
        self.git_bar.read(cx).git().clone().update(cx, |g, cx| g.refresh(cx));
        self.backend.call(cx, |host, w| async move { ops::lsp::lsp_resend_diagnostics(&host, &w) }).detach();
    }

    /// New projects are made on this machine: a remote window says so instead of making them on the other one.
    pub(crate) fn elsewhere(&mut self, cx: &mut Context<Self>) -> bool {
        if self.remote.is_some() {
            let text = crate::locale::text("Create new projects from a window with a folder of this computer.");
            self.notify(Level::Info, text.to_string(), cx);
        }
        self.remote.is_some()
    }

    /// The bar of a remote window without a connection: why, and Reconnect.
    fn remote_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        use crate::remote::State;
        let session = self.remote.clone()?;
        let (notice, state) = (session.read(cx).notice()?, session.read(cx).state().clone());
        let p = *theme::palette(cx);
        let secret = self.remote_secret.clone();
        let asks = matches!(state, State::Credential(_));
        Some(
            div()
                .debug_selector(|| "remote-lost".into())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .mx(metrics::island_gap())
                .mb(metrics::island_gap())
                .px_3()
                .py_1()
                .rounded(metrics::island_radius())
                .border_1()
                .border_color(p.feedback_warning_border)
                .bg(p.feedback_warning)
                .child(div().flex_1().min_w_0().child(notice))
                .when(asks, |d| d.child(div().w(px(180.)).child(Input::new(&self.remote_secret).small())))
                .when(state != State::Connecting, |d| {
                    let label = if state == State::HostKey { "Trust Host Key and Reconnect" } else { "Reconnect" };
                    d.child(
                        Button::new("remote-reconnect")
                            .primary()
                            .small()
                            .label(crate::locale::text(label))
                            .debug_selector(|| "remote-reconnect".into())
                            .on_click(move |_, window, cx| {
                                let typed = asks.then(|| secret.read(cx).value().to_string());
                                secret.update(cx, |s, cx| s.set_value("", window, cx));
                                session.update(cx, |s, cx| match state {
                                    State::HostKey => s.trust_host_key(cx),
                                    _ => s.reconnect(typed, cx),
                                });
                            }),
                    )
                })
                .into_any_element(),
        )
    }

    /// What windows and recovered text are told apart by: the folder, or a remote project's location.
    fn claim_of(&self, root: &Path, cx: &App) -> PathBuf {
        match &self.remote {
            Some(session) => PathBuf::from(&session.read(cx).location),
            None => canonical(root),
        }
    }

    /// The OS window `workspace` is shown in.
    pub fn window_of(workspace: &WeakEntity<Workspace>, cx: &App) -> Option<AnyWindowHandle> {
        Workspace::live(cx).into_iter().find(|(_, ws)| ws.entity_id() == workspace.entity_id()).map(|(h, _)| h)
    }

    /// The window whose folder contains `path`.
    pub fn find_containing(path: &Path, cx: &App) -> Option<WeakEntity<Workspace>> {
        let path = canonical(path);
        Workspace::live(cx)
            .into_iter()
            .find(|(_, ws)| {
                ws.read_with(cx, |w, _| w.claim.as_ref().is_some_and(|c| path.starts_with(c))).unwrap_or(false)
            })
            .map(|(_, ws)| ws)
    }

    /// The window opened last.
    pub fn last_opened(cx: &App) -> Option<WeakEntity<Workspace>> {
        Workspace::live(cx).pop().map(|(_, ws)| ws)
    }

    /// Opens a window for `start` (a folder, or a file with its repository or folder), or brings the
    /// window that already has that folder to the front.
    pub fn open_target(start: PathBuf, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        let (root, file) = resolve_start(start.clone());
        if let Some((handle, ws)) = Workspace::find_window(&root, None, cx) {
            Workspace::show(handle, &ws, file, cx);
            return Some(ws);
        }
        Workspace::open_new(Some(start), cx)
    }

    fn show(handle: AnyWindowHandle, ws: &WeakEntity<Workspace>, file: Option<PathBuf>, cx: &mut App) {
        handle
            .update(cx, |_, window, cx| {
                window.activate_window();
                if let Some(file) = file {
                    ws.update(cx, |w, cx| w.open_in_project(file, window, cx)).ok();
                }
            })
            .ok();
    }

    /// Runs `f` on a workspace with its window, without raising the window.
    pub fn update_in_window(
        target: &WeakEntity<Workspace>,
        cx: &mut App,
        f: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>),
    ) {
        let handle = Workspace::live(cx).into_iter().find(|(_, w)| w.entity_id() == target.entity_id());
        if let Some((handle, _)) = handle {
            handle.update(cx, |_, window, cx| target.update(cx, |w, cx| f(w, window, cx)).ok()).ok();
        }
    }

    /// Closes every tab the way the tab's close button does: a tab with unsaved work asks first.
    pub fn close_all_tabs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editors.update(cx, |area, cx| {
            for view in area.tabs().to_vec() {
                area.close_everywhere(&view, window, cx);
            }
        });
    }

    /// A new window, cascaded so that it does not cover the others exactly.
    /// What's New after an update: in the first window, once its project (if any) has loaded.
    pub fn show_whats_new_in_first(cx: &mut App) {
        let Some(first) = cx.default_global::<Windows>().list.first().map(|(_, ws)| ws.clone()) else { return };
        Workspace::update_in_window(&first, cx, |w, window, cx| w.open_whats_new(window, cx));
    }

    pub fn open_new(start: Option<PathBuf>, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        Workspace::open_window(start, false, cx)
    }

    /// A new window for a file, which loads the file's project even when another window has it open.
    pub fn open_sharing(file: PathBuf, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        Workspace::open_window(Some(file), true, cx)
    }

    fn open_window(start: Option<PathBuf>, share: bool, cx: &mut App) -> Option<WeakEntity<Workspace>> {
        let windows = cx.default_global::<Windows>();
        let step = px(28. * (windows.opened % 8) as f32);
        windows.opened += 1;
        let kept = start.as_ref().filter(|_| !share).and_then(|s| {
            let root = resolve_start(s.clone()).0;
            crate::session::window_of(&Backend::data_dir(cx), &root)
        });
        let bounds = match kept {
            Some([x, y, w, h]) => Bounds::new(point(px(x), px(y)), size(px(w), px(h))),
            None => Bounds::new(point(px(60.) + step, px(60.) + step), size(px(1200.), px(800.))),
        };
        let options = crate::titlebar::window_options(bounds);
        let beside = share
            && start.as_ref().is_some_and(|s| Workspace::find_window(&resolve_start(s.clone()).0, None, cx).is_some());
        gpui_kit::open_window(options, cx, |window, cx| {
            window.on_next_frame(|_, _| {
                crate::startup::painted();
            });
            cx.new(|cx| {
                let Some(shared) = start.clone().filter(|_| share) else { return Workspace::new(start, window, cx) };
                let mut this = Workspace::new(None, window, cx);
                let (root, file) = resolve_start(shared);
                this.sharing = beside.then(|| canonical(&root));
                let workspace = cx.entity();
                window.defer(cx, move |window, cx| {
                    workspace.update(cx, |w, cx| w.load_project(root, file, window, cx));
                });
                this
            })
        })
        .ok()?;
        Workspace::last_opened(cx)
    }

    /// Opens a file as a tab, after the project when it is still loading; without a project, in the
    /// folder the file belongs to.
    pub fn open_in_project(&mut self, file: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_some() && !self.loading {
            self.open_file(file, None, window, cx);
        } else if self.loading || self.claim.is_some() {
            self.pending.push(file);
        } else {
            let (root, file) = resolve_start(file);
            self.open_project(root, file, window, cx);
        }
    }

    /// Closes this window after the unsaved work was dealt with.
    pub fn close_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self.guard_unsaved(
            move |window, cx| {
                this.update(cx, |this, cx| this.leave(window, cx)).ok();
            },
            window,
            cx,
        );
    }

    /// What closing does with a running remote server: `None` when there is none, or it is kept without asking.
    fn server_on_close(&self, cx: &App) -> Option<String> {
        self.remote.as_ref().filter(|s| s.read(cx).is_connected())?;
        let choice = self.backend.host.global_settings.effective().general.close_remote_window;
        (choice != "keep").then_some(choice)
    }

    /// Closes the window for good, once it is settled what happens to the server of a remote project.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(choice) = self.server_on_close(cx) else { return window.remove_window() };
        if choice == "stop" {
            return self.stop_server_and_close(window, cx);
        }
        let host = self.remote.as_ref().map(|s| s.read(cx).label()).unwrap_or_default();
        let remember = std::rc::Rc::new(std::cell::Cell::new(false));
        let save = |choice: &'static str, remember: &std::rc::Rc<std::cell::Cell<bool>>, backend: &Backend| {
            if remember.get() {
                let (key, value) = ("general.closeRemoteWindow".into(), format!("\"{choice}\""));
                let scope = ide_workspace::SettingsScope::Global;
                if let Err(e) = ops::project::settings_set(&backend.host, &backend.window, scope, key, value) {
                    tracing::warn!("cannot remember what closing a remote window does: {}", e.message);
                }
            }
        };
        let (keep, stop, this) = (remember.clone(), remember.clone(), cx.weak_entity());
        let (keeping, stopping) = (self.backend.clone(), self.backend.clone());
        let prompt = Prompt {
            title: "Close Remote Development Window".into(),
            body: crate::locale::message(
                "Keep the IDE backend on {host} running so you can reconnect later, or stop it and end its terminals, runs and agent tasks.",
                "host",
                &host,
            ),
            input: None,
            choices: vec![
                Choice::new("Keep Backend Running", move |_, window, _| {
                    save("keep", &keep, &keeping);
                    window.remove_window();
                })
                .primary(),
                Choice::new("Stop Backend", move |_, window, cx| {
                    save("stop", &stop, &stopping);
                    this.update(cx, |this, cx| this.stop_server_and_close(window, cx)).ok();
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask_with_check(prompt, "Don't ask again", remember, window, cx));
    }

    fn stop_server_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(link) = self.backend.host.remote_link().cloned() else { return window.remove_window() };
        let task = self.backend.call(cx, move |_, _| async move { link.stop_server().await });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok(()) => window.remove_window(),
                Err(e) => {
                    let text = format!("{}: {}", crate::locale::text("Could not stop the remote backend"), e.message);
                    this.overlay.update(cx, |o, cx| o.notify(Level::Error, text, cx));
                }
            })
            .ok();
        })
        .detach();
    }

    fn should_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.save_session(cx);
        if self.editors.read(cx).unsaved(cx) == 0
            && self.editors.read(cx).guarded_query(None, cx).is_none()
            && self.server_on_close(cx).is_none()
        {
            return true;
        }
        self.close_window(window, cx);
        false
    }

    fn pick_folder(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(PathBuf, &mut Window, &mut App) + 'static,
    ) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Open".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(answer) = chosen.await else { return };
            let path = this.update(cx, |this, cx| this.chosen_folder(answer, cx)).ok().flatten();
            if let Some(path) = path {
                cx.update(|window, cx| then(path, window, cx)).ok();
            }
        })
        .detach();
    }

    /// The folder of the system dialog's answer. On Linux the dialog comes from the desktop portal, which may
    /// be missing.
    pub fn chosen_folder(
        &mut self,
        answer: Result<Option<Vec<PathBuf>>, impl std::fmt::Display>,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        match answer {
            Ok(paths) => paths.into_iter().flatten().next(),
            Err(e) => {
                let text = crate::locale::message("Cannot open the folder dialog: {error}", "error", &e.to_string());
                self.notify(Level::Error, text, cx);
                None
            }
        }
    }

    pub fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        self.pick_folder(window, cx, move |path, window, cx| {
            this.update(cx, |this, cx| this.open_project(path, None, window, cx)).ok();
        });
    }

    /// The New Python Project dialog while it is open.
    pub fn python_project_dialog(&self) -> Option<&Entity<crate::newpyproject::NewPythonProjectDialog>> {
        self.python_project.as_ref()
    }

    /// Opens New Python Project; the project it creates opens in this window, as Open Folder does.
    pub fn new_python_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.elsewhere(cx) {
            return;
        }
        use crate::newpyproject::{NewPythonProjectDialog, NewPythonProjectEvent};
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::component::dialog::DialogFooter;
        if self.python_project.is_some() {
            return;
        }
        let location = self
            .project
            .as_ref()
            .and_then(|p| p.root.parent().map(Path::to_path_buf))
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let backend = self.backend.clone();
        let dialog = cx.new(|cx| NewPythonProjectDialog::new(backend, location, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &NewPythonProjectEvent, window, cx| match event {
            NewPythonProjectEvent::Created(root) => {
                this.python_project = None;
                window.close_dialog(cx);
                this.open_project(root.clone(), Some(root.join("main.py")).filter(|f| f.is_file()), window, cx);
            }
        })
        .detach();
        self.python_project = Some(dialog.clone());
        let this = cx.entity().downgrade();
        window.open_dialog(cx, move |d, _, cx| {
            let (create, cancel, close) = (dialog.clone(), dialog.clone(), this.clone());
            let busy = dialog.read(cx).busy();
            d.title("New Python Project")
                .child(dialog.clone())
                .on_close(move |_, _, cx| {
                    cancel.update(cx, |d, cx| d.cancel(cx));
                    close.update(cx, |w, _| w.python_project = None).ok();
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            Button::new("newproject-cancel")
                                .label("Cancel")
                                .on_click(|_, window, cx| window.close_dialog(cx)),
                        )
                        .child(
                            Button::new("newproject-create")
                                .primary()
                                .label(if busy { "Creating\u{2026}" } else { "Create" })
                                .on_click(move |_, _, cx| create.update(cx, |d, cx| d.create(cx))),
                        ),
                )
        });
    }

    /// Shows files just made in one folder: the tree lists them, the first one opens and Git may add them.
    pub fn show_created(&mut self, files: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(first) = files.first().cloned() else { return };
        if let Some(folder) = first.parent() {
            self.tree.update(cx, |t, cx| t.show_new(folder, window, cx));
        }
        self.git_created(files, true, window, cx);
        self.open_file(first, None, window, cx);
    }

    /// The New Cargo Crate dialog while it is open.
    pub fn new_crate_dialog(&self) -> Option<&Entity<crate::newcrate::NewCrateDialog>> {
        self.new_crate.as_ref()
    }

    /// New Cargo Crate in the workspace at `workspace`; the crate it makes is shown in the tree and opened, and the
    /// Cargo window reloads. Run configurations follow the new manifest through the file watch.
    pub fn new_cargo_crate(
        &mut self,
        workspace: PathBuf,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use crate::newcrate::{NewCrateDialog, NewCrateEvent};
        use gpui_kit::component::Disableable as _;
        use gpui_kit::component::dialog::DialogFooter;
        if self.new_crate.is_some() {
            return;
        }
        let backend = self.backend.clone();
        let dialog = cx.new(|cx| NewCrateDialog::new(backend, workspace, folder, window, cx));
        cx.observe(&dialog, |_, _, cx| cx.notify()).detach();
        cx.subscribe_in(&dialog, window, |this, origin, event: &NewCrateEvent, window, cx| {
            let NewCrateEvent::Create(request) = event;
            let (request, origin) = (request.clone(), origin.clone());
            let call = this
                .backend
                .call(cx, move |host, w| async move { ops::build::cargo_crate_create(&host, &w, request).await });
            cx.spawn_in(window, async move |this, cx| {
                let result = call.await;
                this.update_in(cx, |this, window, cx| this.crate_made(result, &origin, window, cx)).ok();
            })
            .detach();
        })
        .detach();
        self.new_crate = Some(dialog.clone());
        let this = cx.entity().downgrade();
        let name = dialog.read(cx).name.clone();
        window.open_dialog(cx, move |d, _, cx| {
            let (create, close, cancel) = (dialog.clone(), this.clone(), this.clone());
            let (busy, ready) = (dialog.read(cx).busy(), dialog.read(cx).can_create());
            // Enter in a field creates the crate; it must not confirm and close the dialog.
            d.title(crate::locale::text("New Cargo Crate"))
                .on_ok(|_, _, _| false)
                .child(dialog.clone())
                .on_close(move |_, _, cx| {
                    close.update(cx, |w, _| w.new_crate = None).ok();
                })
                .footer(
                    DialogFooter::new()
                        .child(div().debug_selector(|| "newcrate-cancel".into()).child(
                            Button::new("newcrate-cancel").label(crate::locale::text("Cancel")).on_click(
                                move |_, window, cx| {
                                    cancel.update(cx, |w, _| w.new_crate = None).ok();
                                    window.close_dialog(cx);
                                },
                            ),
                        ))
                        .child(
                            Button::new("newcrate-create")
                                .primary()
                                .disabled(!ready)
                                .label(crate::locale::text(if busy { "Creating\u{2026}" } else { "Create" }))
                                .on_click(move |_, _, cx| create.update(cx, |d, cx| d.create(cx))),
                        ),
                )
        });
        // After open_dialog has noted where the focus was, so that it returns there when the dialog closes.
        window.defer(cx, move |window, cx| name.update(cx, |n, cx| n.focus(window, cx)));
    }

    /// The answer to Create: shows the crate and opens it, or puts the message in the dialog that asked if it is still
    /// open (a closed dialog does not lose the result).
    fn crate_made(
        &mut self,
        result: ide_core::IdeResult<ide_sdk::cargo_crate::CrateCreated>,
        origin: &Entity<crate::newcrate::NewCrateDialog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let asked_from_open = self.new_crate.as_ref().is_some_and(|d| d.entity_id() == origin.entity_id());
        match result {
            Ok(made) => {
                if asked_from_open {
                    self.new_crate = None;
                    window.close_dialog(cx);
                }
                self.tree.update(cx, |t, cx| t.show_new(&made.folder, window, cx));
                self.open_file(made.entry, None, window, cx);
                if let Ok(cargo) = self.panel(ToolId::Cargo).downcast::<crate::cargo::CargoPanel>() {
                    cargo.update(cx, |c, cx| c.reload_if_shown(cx));
                }
                if let Some(warning) = made.warning {
                    self.notify(Level::Warning, warning, cx);
                }
            }
            Err(e) if asked_from_open => origin.update(cx, |d, cx| d.failed(e.message, cx)),
            Err(e) => self.notify(Level::Error, e.message, cx),
        }
    }

    /// File › Export to HTML…: the file in the editor, or its selection, as a page in the editor's colours.
    pub fn export_to_html(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        let dialog = crate::exporthtml::open(&view, self.backend.dirs.data.clone(), window, cx);
        cx.observe(&dialog, |_, _, cx| cx.notify()).detach();
        cx.subscribe(&dialog, |this, _, crate::exporthtml::Exported(path), cx| {
            let text = crate::locale::message("Exported to HTML: {path}", "path", &path.display().to_string());
            this.notify(Level::Info, text, cx);
        })
        .detach();
        self.export_html = Some(dialog.downgrade());
    }

    /// Tools › Export Markdown File to HTML…: the rendered text as it is in the editor, saved where asked.
    pub fn export_markdown(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.active_editor(cx) else { return };
        let (file, text) = (view.read(cx).path.clone(), view.read(cx).text(cx));
        let look = crate::mdexport::Look::now(cx);
        let name = file.with_extension("html").file_name().map(|n| n.to_string_lossy().into_owned());
        let dir = file.parent().filter(|d| d.is_dir()).map_or_else(std::env::temp_dir, Path::to_path_buf);
        let asked = cx.prompt_for_new_path(&dir, name.as_deref());
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(target))) = asked.await else { return };
            let page = target.clone();
            let written = cx.background_spawn(async move {
                let made = crate::mdexport::export(&text, &file, &page, &look);
                std::fs::write(&page, made.html).map(|()| made.missing)
            });
            let written = written.await;
            this.update(cx, |this, cx| {
                let path = target.display().to_string();
                match written {
                    Ok(missing) => {
                        let mut text = crate::locale::message("Exported to HTML: {path}", "path", &path);
                        let level = if missing.is_empty() { Level::Info } else { Level::Warning };
                        if !missing.is_empty() {
                            let images = missing.join(", ");
                            text.push('\n');
                            text += &crate::locale::message("Images not found: {images}", "images", &images);
                        }
                        this.notify(level, text, cx);
                    }
                    Err(e) => {
                        let text = crate::locale::message("Cannot export to HTML: {e}", "e", &e.to_string());
                        this.notify(Level::Error, text, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn export_html_dialog(&self) -> Option<Entity<crate::exporthtml::ExportHtmlDialog>> {
        self.export_html.as_ref()?.upgrade()
    }

    /// File › Get from Version Control…: clones a repository and opens it here.
    pub fn get_from_vcs(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::clone::CloneDialog> {
        let dialog = crate::clone::open_clone(self.backend.clone(), crate::forge::all(), window, cx);
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::clone::CloneEvent, window, cx| {
            let crate::clone::CloneEvent::Cloned(path) = event;
            window.close_dialog(cx);
            this.open_project(path.clone(), None, window, cx);
        })
        .detach();
        dialog
    }

    fn browse_new_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pick_folder(window, cx, |path, _, cx| {
            Workspace::open_target(path, cx);
        });
    }

    /// Opens a folder as the project (after dealing with unsaved work) and then an optional file.
    /// A folder another window has open is brought to the front instead.
    /// A remote window keeps its project: a folder of this machine gets a window of its own.
    pub fn open_project(&mut self, root: PathBuf, file: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if self.remote.is_some() {
            return window.defer(cx, move |_, cx| {
                Workspace::open_target(file.unwrap_or(root), cx);
            });
        }
        if let Some((handle, other)) = Workspace::find_window(&root, Some(cx.entity_id()), cx) {
            return window.defer(cx, move |_, cx| Workspace::show(handle, &other, file, cx));
        }
        let this = cx.entity();
        let consoles = self.consoles_with_sql(cx);
        if consoles == 0 {
            return self.guard_unsaved(
                move |window, cx| this.update(cx, |this, cx| this.load_project(root, file, window, cx)),
                window,
                cx,
            );
        }
        // A query console closes with its project and keeps no file: its SQL would go without a word.
        let prompt = Prompt {
            title: crate::locale::message(
                if consoles == 1 {
                    "Close {count} query console with SQL?"
                } else {
                    "Close {count} query consoles with SQL?"
                },
                "count",
                &consoles.to_string(),
            ),
            body: "The SQL typed in them is lost when another project opens.".into(),
            input: None,
            choices: vec![
                Choice::new("Open Project", move |_, window, cx| {
                    this.update(cx, |this, cx| {
                        let then = cx.entity();
                        this.guard_unsaved(
                            move |window, cx| then.update(cx, |this, cx| this.load_project(root, file, window, cx)),
                            window,
                            cx,
                        )
                    })
                })
                .danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// The open query consoles that hold SQL.
    pub fn consoles_with_sql(&self, cx: &App) -> usize {
        let editors = self.editors.read(cx);
        let consoles = editors.extra_keys().into_iter().filter(|k| k.starts_with("db-console-"));
        consoles
            .filter_map(|k| editors.extra(&k)?.downcast::<crate::db::Console>().ok())
            .filter(|c| c.read(cx).has_text(cx))
            .count()
    }

    pub fn load_project(&mut self, root: PathBuf, file: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.save_session(cx);
        self.session_root = None;
        self.contexts = contexts::Tracker::default();
        self.close_detached_terminal(cx);
        self.claim = Some(self.claim_of(&root, cx));
        self.loading = true;
        let task = self.backend.call(cx, {
            let root = root.clone();
            move |host, w| async move { ops::project::open_project(&host, &w, root).await }
        });
        let backend = self.backend.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let opened = result.is_ok();
            let updated = this.update_in(cx, |this, window, cx| {
                this.loading = false;
                match result {
                    Ok(info) => {
                        let root = info.root.to_path_buf();
                        let root_for_trust = root.clone();
                        this.claim = Some(this.claim_of(&root, cx));
                        this.recovery.set_root(this.claim.clone());
                        this.editors.update(cx, |a, cx| a.close_all(window, cx));
                        // The recent projects are folders of this machine.
                        if this.remote.is_none()
                            && let Err(e) = this.backend.recent.touch(&root, None)
                        {
                            tracing::warn!("recent projects: {e}");
                        }
                        crate::wintabs::update_dock(&this.backend.recent, cx);
                        crate::filecolor::invalidate(&this.backend.window, cx);
                        this.read_own_background(cx);
                        let unity = info.unity.as_ref().map(|u| (root.clone(), info.trusted, u.package));
                        this.unity.update(cx, |u, cx| u.set_project(unity, cx));
                        this.project = Some(ProjectState {
                            root: root.clone(),
                            name: info.name,
                            trusted: info.trusted,
                            banner_dismissed: false,
                            linked_worktree: is_linked_worktree(&root),
                        });
                        this.hidden = Default::default();
                        this.update_title(window, cx);
                        this.pull_requests().update(cx, |p, cx| p.reset(cx));
                        this.plots().update(cx, |p, cx| p.project_changed(cx));
                        let unity = this.unity.read(cx).is_unity();
                        this.tree.update(cx, |t, cx| {
                            t.set_unity(unity);
                            t.set_root(Some(root.clone()), window, cx)
                        });
                        this.bookmarks.update(cx, |b, cx| b.set_root(Some(root.clone()), cx));
                        this.check_bookmarks(cx);
                        if let Some(logcat) = this.made_logcat() {
                            logcat.update(cx, |l, cx| l.set_root(Some(root.clone()), cx));
                        }
                        this.lsp_console().update(cx, |p, cx| p.reset(cx));
                        this.editors.update(cx, |a, cx| a.set_root(Some(root.clone()), cx));
                        this.reset_database(window, cx);
                        this.database_panel().update(cx, |d, cx| d.offer_idea_sources(cx));
                        let (servers, ssh) = (this.deployment_settings(), this.ssh_configurations());
                        this.remote_host_panel().update(cx, |p, cx| {
                            p.choose(None, cx);
                            p.set_settings(&servers, &ssh, cx);
                        });
                        this.gitlab.update(cx, |g, cx| g.reload(cx));
                        this.restore_session(&root, window, cx);
                        // As in IDEA, a Gradle project shows the Gradle stripe button.
                        if this.remote.is_none() && crate::backend::is_gradle(&root) {
                            this.pinned.insert(ToolId::Gradle);
                        }
                        if root.join("pom.xml").is_file() {
                            this.pinned.insert(ToolId::Maven);
                        }
                        if root.join("build.sbt").is_file() {
                            this.pinned.insert(ToolId::Sbt);
                        }
                        this.gradle.update(cx, |g, cx| g.project_opened(root.clone(), cx));
                        this.maven.update(cx, |m, cx| m.project_opened(root.clone(), cx));
                        this.sbt.update(cx, |s, cx| s.project_opened(root.clone(), cx));
                        this.hierarchy().update(cx, |h, cx| h.project_opened(&root, cx));
                        if let Ok(cargo) = this.panel(ToolId::Cargo).downcast::<crate::cargo::CargoPanel>() {
                            cargo.update(cx, |c, cx| c.project_changed(cx));
                        }
                        this.publish_order = None;
                        this.publish_restore = None;
                        this.session_root = (!this.is_sharing()).then_some(root);
                        for file in file.into_iter().chain(std::mem::take(&mut this.pending)) {
                            this.open_file(file, None, window, cx);
                        }
                        this.offer_recovery(window, cx);
                        this.check_npm_install(None, cx);
                        this.warn_invalid_settings(cx);
                        if !info.trusted {
                            this.ask_trust(root_for_trust.clone(), window, cx);
                        }
                        crate::mcp::set_ready(&this.backend, info.trusted, cx).detach();
                        this.agent_panel().update(cx, |a, cx| a.attach(window, cx));
                        this.whats_new = None;
                        this.welcome_plugins = None;
                        if std::mem::take(&mut this.whats_new_pending) {
                            this.open_whats_new(window, cx);
                        }
                        this.tool_prompts.update(cx, |t, cx| t.check_toolchain(cx));
                        this.sync_project_plugins(cx);
                        cx.notify();
                    }
                    Err(e) => {
                        this.claim = this.project.as_ref().map(|p| this.claim_of(&p.root, cx));
                        let own = this.project.as_ref().filter(|_| !this.is_sharing());
                        this.session_root = own.map(|p| p.root.clone());
                        this.pending.clear();
                        let text = format!("Cannot open {}: {}", root.display(), e.message);
                        this.notify(Level::Error, text, cx);
                    }
                }
            });
            // The window is gone: nobody owns the project the host just opened for its label.
            if updated.is_err() && opened {
                backend.host.close_project_detached(&backend.window);
            }
        })
        .detach();
    }

    /// A trusted project's npm packages that are missing or older than package.json: offer to install them.
    /// `changed` limits the check to the packages of the changed manifests and lockfiles.
    fn check_npm_install(&mut self, changed: Option<Vec<PathBuf>>, cx: &mut Context<Self>) {
        if self.remote.is_some() {
            return;
        }
        let Some(root) = self.project.as_ref().filter(|p| p.trusted).map(|p| p.root.clone()) else { return };
        let project = self.backend.host.project(&self.backend.window).ok();
        let manager = project.map(|p| p.settings.read_effective(|s| s.languages.node.package_manager.clone()));
        let task = cx.background_spawn({
            let root = root.clone();
            async move {
                let found = crate::npminstall::check(&root, changed.as_deref());
                crate::npminstall::with_manager(found, manager.as_deref().unwrap_or_default())
            }
        });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            this.update(cx, |this, cx| {
                if this.project.as_ref().is_none_or(|p| p.root != root) {
                    return;
                }
                type Action = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;
                for pending in found.into_iter().filter(crate::npminstall::take_new) {
                    let ws = cx.entity().downgrade();
                    let config = crate::npminstall::install_config(&pending.root, pending.manager);
                    let install: Action = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
                        ws.update(cx, |w, cx| w.run_config(config.clone(), cx)).ok();
                    });
                    let text = crate::npminstall::message(&pending, &root);
                    let ignore: Action =
                        std::rc::Rc::new(move |_: &mut Window, _: &mut App| crate::npminstall::ignore(&pending));
                    let topic = crate::mutes::Topic { key: "npm-install".into(), name: "Install npm packages".into() };
                    let actions = vec![("Install", install), ("Ignore", ignore)];
                    crate::mutes::offer(&this.overlay, &this.backend, topic, Level::Warning, text, actions, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Unsaved text a crashed or killed session left behind for this project: one question for all files.
    fn offer_recovery(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.claim.clone() else { return };
        let store = self.backend.store.clone();
        let task = self.backend.call(cx, move |_, _| async move { Ok(store.scan(&root)) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(found) = task.await else { return };
            if !found.is_empty() {
                this.update_in(cx, |this, window, cx| this.ask_recovery(found, window, cx)).ok();
            }
        })
        .detach();
    }

    fn ask_recovery(&mut self, found: Vec<Found>, window: &mut Window, cx: &mut Context<Self>) {
        let (editors, store, files) = (
            self.editors.clone(),
            self.backend.store.clone(),
            found.iter().map(|f| f.file.clone()).collect::<Vec<_>>(),
        );
        let n = found.len();
        let prompt = Prompt {
            title: crate::locale::message(
                if n == 1 {
                    "Unsaved changes of {count} file was recovered"
                } else {
                    "Unsaved changes of {count} files were recovered"
                },
                "count",
                &n.to_string(),
            ),
            body: "Restore them as unsaved edits, or discard them. Closing this keeps them for the next start.".into(),
            input: None,
            choices: vec![
                Choice::new("Restore", move |_, window, cx| {
                    editors.update(cx, |a, cx| found.into_iter().for_each(|f| a.open_recovered(f, window, cx)));
                })
                .primary(),
                Choice::new("Discard", move |_, _, _| files.iter().for_each(|f| store.remove_file(f))).danger(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Trust Project: the root is trusted; the window leaves Restricted Mode once every attached project is too.
    pub fn trust_project(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let task = self.backend.call(cx, {
            let root = root.clone();
            move |host, w| async move {
                ops::project::project_trust_set(&host, root, true, false).await?;
                Ok(window_trusted(&host, &w))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(trusted) => {
                    if let Some(p) = this.project.as_mut().filter(|p| p.root == root) {
                        p.trusted = trusted;
                    }
                    if !trusted {
                        this.notify(Level::Warning, STILL_RESTRICTED, cx);
                    }
                    this.trust_granted(cx);
                    cx.notify();
                }
                Err(e) => this.notify(Level::Error, format!("Cannot trust the project: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    /// The first open of a folder nobody decided about asks whether to trust it (`features/project-trust`).
    fn ask_trust(&mut self, root: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let status = self.backend.call(cx, {
            let root = root.clone();
            move |host, _| async move { ops::project::project_trust_status(&host, root) }
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(status) = status.await else { return };
            if status.decided {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                // Trusted while the answer was on its way: nothing is left to ask.
                if this.project.as_ref().is_none_or(|p| p.root != root || p.trusted) {
                    return;
                }
                let question = cx.new(|cx| crate::trust::TrustQuestion::new(root.clone(), window, cx));
                cx.subscribe_in(&question, window, move |this, _, event: &crate::trust::QuestionEvent, window, cx| {
                    this.trust_question = None;
                    if let crate::trust::QuestionEvent::Decided(d) = event {
                        this.decide_trust(root.clone(), *d, cx);
                    }
                    if !this.overlay.read(cx).is_open() {
                        window.focus(&this.focus, cx);
                    }
                    cx.notify();
                })
                .detach();
                this.trust_question = Some(question);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Reads what only a trusted project may be asked for.
    fn trust_granted(&mut self, cx: &mut Context<Self>) {
        self.gradle.update(cx, |g, cx| g.trusted(cx));
        self.maven.update(cx, |m, cx| m.trusted(cx));
        self.sbt.update(cx, |s, cx| s.trusted(cx));
        self.gitlab.update(cx, |g, cx| g.reload(cx));
        self.database_panel().update(cx, |d, cx| d.offer_idea_sources(cx));
        self.check_npm_install(None, cx);
    }

    pub fn decide_trust(&mut self, root: PathBuf, decision: crate::trust::Decision, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, {
            let root = root.clone();
            move |host, w| async move {
                crate::trust::decide(&host, &root, decision).await?;
                Ok(window_trusted(&host, &w))
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(trusted) => {
                    if let Some(p) = this.project.as_mut().filter(|p| p.root == root) {
                        p.trusted = trusted;
                        p.banner_dismissed = false;
                    }
                    if !trusted && decision != crate::trust::Decision::Restricted {
                        this.notify(Level::Warning, STILL_RESTRICTED, cx);
                    }
                    if trusted {
                        this.trust_granted(cx);
                    }
                    cx.notify();
                }
                Err(e) => this.notify(Level::Error, format!("Cannot record the trust decision: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    fn show_publish_order(
        &mut self,
        package: String,
        plan: ide_sdk::cargo::PublishPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.publish_restore.is_none() {
            self.publish_restore = window.focused(cx);
        }
        let dialog = cx.new(|cx| crate::publishorder::PublishOrder::new(package, plan, window, cx));
        cx.subscribe_in(&dialog, window, |this, _, event: &crate::publishorder::PublishEvent, window, cx| {
            this.publish_order = None;
            let restore = this.publish_restore.take();
            match event {
                crate::publishorder::PublishEvent::Close => {
                    if let Some(focus) = restore {
                        window.focus(&focus, cx);
                    }
                }
                crate::publishorder::PublishEvent::Open(path) => {
                    let path = path.clone();
                    this.intel.update(cx, |i, cx| i.open(path, None, cx));
                }
            }
            cx.notify();
        })
        .detach();
        self.publish_order = Some(dialog);
        cx.notify();
    }

    /// Settings › Trusted Locations.
    pub fn manage_trusted_locations(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.trust_dialog.is_some() {
            return;
        }
        let dialog = cx.new(|cx| crate::trust::TrustedLocations::new(self.backend.clone(), window, cx));
        cx.subscribe_in(&dialog, window, |this, _, _: &crate::trust::LocationsEvent, window, cx| {
            this.trust_dialog = None;
            window.focus(&this.focus, cx);
            cx.notify();
        })
        .detach();
        self.trust_dialog = Some(dialog);
        cx.notify();
    }

    pub fn trust_dialog(&self) -> Option<&Entity<crate::trust::TrustedLocations>> {
        self.trust_dialog.as_ref()
    }

    /// What lies over the window and takes its clicks, for the message of a UI test that waits in vain.
    #[cfg(feature = "test-support")]
    pub fn covered_by(&self, window: &mut Window, cx: &mut App) -> Vec<&'static str> {
        [
            ("loading", self.loading),
            ("kit dialog", window.has_active_dialog(cx)),
            ("drag", cx.has_active_drag()),
            ("prompt", self.overlay.read(cx).is_open()),
            ("notifications", self.overlay.read(cx).log_open()),
            ("balloon", !self.overlay.read(cx).balloons().is_empty()),
            ("quick open", self.quick.read(cx).is_open()),
            ("search everywhere", self.everywhere.read(cx).is_open()),
            ("chooser", self.chooser.read(cx).is_open()),
            ("push or update", self.sync_dialog.read(cx).mode().is_some()),
            ("conflicts", self.conflicts.read(cx).is_open()),
            ("stripe menu", self.stripe_menu.is_some()),
            ("options menu", self.options_menu.is_some()),
            ("toolbar menu", self.toolbar_menu.is_some()),
            ("bookmarks", self.bookmarks_popup.is_some()),
            ("trusted locations", self.trust_dialog.is_some()),
            ("trust question", self.trust_question.is_some()),
            ("mcp confirmation", self.mcp_confirm.is_some()),
            ("dialog", self.deploy_dialog.is_some()),
            ("askpass", self.askpass.read(cx).current().is_some()),
        ]
        .into_iter()
        .filter_map(|(name, open)| open.then_some(name))
        .collect()
    }

    pub fn trust_question(&self) -> Option<&Entity<crate::trust::TrustQuestion>> {
        self.trust_question.as_ref()
    }

    /// Help › What's New: the notes of the running version in an editor tab (in place of Welcome without a project).
    pub fn open_whats_new(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            self.whats_new_pending = true;
            return;
        }
        let version = crate::whatsnew::VERSION.to_owned();
        let backend = self.backend.clone();
        if self.project.is_none() {
            self.whats_new = Some(cx.new(|_| crate::whatsnew::WhatsNewPage::new(backend, version)));
            cx.notify();
            return;
        }
        self.editors.update(cx, |a, cx| {
            a.open_extra(
                &crate::whatsnew::tab_key(&version),
                "What's New",
                "info",
                |cx| cx.new(|_| crate::whatsnew::WhatsNewPage::new(backend, version)).into(),
                cx,
            );
        });
        window.focus(&self.focus, cx);
    }

    pub fn whats_new_page(&self) -> Option<&Entity<crate::whatsnew::WhatsNewPage>> {
        self.whats_new.as_ref()
    }

    /// The Plugins page: an editor tab, or in place of the Welcome screen while no project is open.
    pub fn open_plugins(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::plugins::PluginsPage> {
        let backend = self.backend.clone();
        let page = if self.project.is_none() {
            let page = self
                .welcome_plugins
                .get_or_insert_with(|| cx.new(|cx| crate::plugins::PluginsPage::new(backend, cx)))
                .clone();
            cx.notify();
            page
        } else {
            let view = self.editors.update(cx, |a, cx| {
                a.open_extra(
                    crate::plugins::TAB_KEY,
                    "Plugins",
                    "plugin",
                    |cx| cx.new(|cx| crate::plugins::PluginsPage::new(backend, cx)).into(),
                    cx,
                )
            });
            window.focus(&self.focus, cx);
            view.downcast::<crate::plugins::PluginsPage>().expect("the Plugins tab holds the Plugins page")
        };
        if self.plugins_subscription.as_ref().is_none_or(|(id, _)| *id != page.entity_id()) {
            let subscription = cx.subscribe_in(&page, window, |this, _, event, window, cx| match event {
                crate::plugins::PluginsEvent::Install(path) => this.install_plugin(path.clone(), window, cx),
                crate::plugins::PluginsEvent::Changed => this.refresh_plugins(cx),
                crate::plugins::PluginsEvent::Pick { theme } => this.pick_plugin_source(*theme, window, cx),
                crate::plugins::PluginsEvent::Review(plugin) => this.review_plugin(plugin, window, cx),
            });
            self.plugins_subscription = Some((page.entity_id(), subscription));
        }
        page
    }

    /// The open Plugins page, if any.
    pub fn plugins_page(&self, cx: &App) -> Option<Entity<crate::plugins::PluginsPage>> {
        self.welcome_plugins.clone().or_else(|| {
            self.editors
                .read(cx)
                .extra(crate::plugins::TAB_KEY)
                .and_then(|v| v.downcast::<crate::plugins::PluginsPage>().ok())
        })
    }

    /// Reads the plugins' commands and theme again, and the Plugins page's list.
    pub fn refresh_plugins(&mut self, cx: &mut Context<Self>) {
        if let Some(plugins) = self.backend.plugins() {
            crate::plugins::refresh(&self.backend, &plugins, cx);
        }
        self.refresh_plugin_events(cx);
        let trusted = self.project.as_ref().is_some_and(|p| p.trusted);
        self.plugin_navigation.update(cx, |n, cx| n.sync(trusted, cx));
        self.status_bar.update(cx, |bar, cx| bar.refresh_plugin_items(cx));
        let run = self.run_bar.read(cx).run().clone();
        run.update(cx, |r, cx| r.load_device_providers(cx));
        self.tree.update(cx, |t, cx| t.plugin_panes_changed(cx));
        if let Some(page) = self.plugins_page(cx) {
            page.update(cx, |p, cx| p.refresh(cx));
        }
        cx.notify();
    }

    /// Install from Disk… (a plugin folder or package) or Import IntelliJ Theme… (a `.jar`, `.zip` or `.theme.json`).
    pub fn pick_plugin_source(&mut self, theme: bool, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some(if theme { "Import" } else { "Install" }.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update_in(cx, |this, window, cx| {
                    if theme { this.import_intellij_theme(path, cx) } else { this.install_plugin(path, window, cx) }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Installs the plugin package at `path`, asking first when it needs consent (a first install, new permissions,
    /// an unsigned package or another signer).
    pub fn install_plugin(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let preview = cx.background_spawn({
            let plugins = plugins.clone();
            async move {
                let dir = plugin_folder(&plugins, &path)?;
                plugins.preview_install(&dir).map(|preview| (dir, preview))
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let preview = preview.await;
            this.update_in(cx, |this, window, cx| match preview {
                Err(e) => this.notify(Level::Error, format!("Could not install the plugin: {}", e.message), cx),
                Ok((path, preview)) if !preview.needs_consent => {
                    this.finish_install(path, granted_consent(&preview), cx)
                }
                Ok((path, preview)) => this.ask_install(path, preview, window, cx),
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn confirm_install(
        &mut self,
        path: PathBuf,
        preview: ide_host::plugins::InstallPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let me = cx.weak_entity();
        let consent = crate::plugins::consent_for(&preview);
        let prompt = Prompt {
            title: crate::locale::messages(
                "Install {name} {version}?",
                &[("name", &preview.name), ("version", &preview.version)],
            ),
            body: crate::plugins::consent_text(&preview),
            input: None,
            choices: vec![
                Choice::new("Install", move |_, _, cx| {
                    me.update(cx, |this, cx| this.finish_install(path, consent, cx)).ok();
                })
                .primary(),
                Choice::cancel(),
            ],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn finish_install(&mut self, path: PathBuf, consent: ide_host::plugins::Consent, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let task = cx.background_spawn(async move { plugins.install_from_dir(&path, &consent) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(info) => this.notify(Level::Info, format!("Installed {} {}", info.name, info.version), cx),
                    Err(e) => this.notify(Level::Error, format!("Could not install the plugin: {}", e.message), cx),
                }
                this.refresh_plugins(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Imports an IntelliJ theme plugin or `.theme.json` as a theme plugin and switches to its first theme.
    pub fn import_intellij_theme(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let task = cx.background_spawn(async move { crate::plugins::import_intellij_theme(&plugins, &path) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(imported) => {
                        this.notify(Level::Info, format!("Imported {}", imported.name), cx);
                        crate::plugins::use_theme(&this.backend, &imported.plugin, &imported.theme, cx);
                    }
                    Err(e) => this.notify(Level::Error, format!("Could not import the theme: {}", e.message), cx),
                }
                this.refresh_plugins(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Run Anything: recent command lines and the run configurations; a typed line runs through the shell.
    pub fn run_anything(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else { return };
        let file = crate::runany::history_file(&self.backend.dirs.data, &root);
        let history = crate::runany::read_history(&file);
        let run = self.run_bar.read(cx).run().clone();
        let configs = run.read(cx).configs().to_vec();
        let (mut items, mut targets) = crate::runany::rows(&history, &configs);
        let recent = self.backend.recent.list_live().into_iter().filter(|r| !r.missing);
        let recent: Vec<_> = recent.map(|r| (r.name, r.path.to_path_buf(), r.branch)).collect();
        let (projects, open) = crate::runany::project_rows(&recent);
        items.extend(projects);
        targets.extend(open);
        let me = cx.weak_entity();
        self.chooser.update(cx, |c, cx| {
            c.show(
                "Run Anything",
                "Command or run configuration",
                items,
                true,
                move |picked, window, cx| {
                    let target = match picked {
                        crate::chooser::Picked::Item(i) => targets[i].clone(),
                        crate::chooser::Picked::Text(line) => crate::runany::Target::Line(line),
                        crate::chooser::Picked::Many(_) | crate::chooser::Picked::Keys(_) => return,
                    };
                    me.update(cx, |this, cx| match target {
                        crate::runany::Target::Project(path) => this.open_project(path, None, window, cx),
                        target => this.run_target(target, cx),
                    })
                    .ok();
                },
                window,
                cx,
            );
            c.set_per_section(Some(crate::runany::GROUP_LIMIT), cx);
        });
    }

    pub fn run_target(&mut self, target: crate::runany::Target, cx: &mut Context<Self>) {
        let Some((root, trusted)) = self.project.as_ref().map(|p| (p.root.clone(), p.trusted)) else { return };
        let run = self.run_bar.read(cx).run().clone();
        let config = match target {
            crate::runany::Target::Project(_) => None,
            crate::runany::Target::Config(id) => run.read(cx).configs().iter().find(|c| c.id == id).cloned(),
            crate::runany::Target::Line(line) => {
                // A line Restricted Mode refuses to run is not remembered either.
                if trusted {
                    crate::runany::push_history(&crate::runany::history_file(&self.backend.dirs.data, &root), &line);
                }
                Some(crate::runany::shell_config(&line, &root))
            }
        };
        let Some(config) = config else { return };
        self.show_tool(ToolId::Run, cx);
        cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
    }

    /// Runs a command of a Markdown file; nothing in an untrusted project.
    fn run_command_line(&mut self, launch: crate::mdcommands::Launch, window: &mut Window, cx: &mut Context<Self>) {
        use crate::mdcommands::{BuildTool, Launch, tool_line};
        if !self.project.as_ref().is_some_and(|p| p.trusted) {
            return;
        }
        let line = match launch {
            Launch::Terminal { lines, dir } => {
                self.show_tool(ToolId::Terminal, cx);
                let run = move |t: &mut crate::term::TermPanel, window: &mut Window, cx: &mut Context<_>| {
                    t.run_lines(&lines, dir, window, cx)
                };
                return self.in_terminal_window(window, cx, run);
            }
            Launch::Line(line) => line,
        };
        let config =
            self.run_bar.read(cx).run().read(cx).configs().iter().find(|c| c.name == line).map(|c| c.id.clone());
        if let Some(id) = config {
            return self.run_target(crate::runany::Target::Config(id), cx);
        }
        // The build tool's panel runs it as its tasks; without a model the shell does.
        let config = match tool_line(&line) {
            Some((BuildTool::Gradle, tasks)) => self.gradle.read(cx).line_config(tasks, cx),
            Some((BuildTool::Maven, goals)) => self.maven.read(cx).line_config(goals),
            None => None,
        };
        match config {
            Some(config) => {
                self.show_tool(ToolId::Run, cx);
                let run = self.run_bar.read(cx).run().clone();
                cx.defer(move |cx| run.update(cx, |r, cx| r.start(config, cx)));
            }
            None => self.run_target(crate::runany::Target::Line(line), cx),
        }
    }

    pub fn chooser(&self) -> &Entity<crate::chooser::Chooser> {
        &self.chooser
    }

    /// File › New Scratch File: the language first, then `scratch[_n].<ext>` under Scratches and Consoles.
    pub fn new_scratch_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let host = self.backend.host.clone();
        let langs = crate::scratch::languages(&host.languages.all());
        let items = langs
            .iter()
            .map(|l| {
                crate::chooser::Item::new(l.name.clone())
                    .detail(format!(".{}", l.ext))
                    .icon(crate::icons::file_icon_name(&format!("x.{}", l.ext)))
            })
            .collect();
        let me = cx.weak_entity();
        self.chooser.update(cx, |c, cx| {
            c.show(
                "New Scratch File",
                "Language",
                items,
                false,
                move |picked, window, cx| {
                    if let crate::chooser::Picked::Item(i) = picked {
                        let lang = langs[i].clone();
                        me.update(cx, |this, cx| this.create_scratch(lang, window, cx)).ok();
                    }
                },
                window,
                cx,
            )
        });
    }

    pub fn create_scratch(&mut self, lang: crate::scratch::Language, window: &mut Window, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, move |host, w| async move {
            let dir = ops::fs::fs_scratches_dir(&host).await?.into_path_buf();
            if host.remote_link().is_some() {
                let entries = ops::fs::fs_read_dir(&host, &w, dir.clone()).await?;
                let path = dir.join(crate::scratch::file_name(entries.iter().map(|e| e.name.as_str()), &lang.ext));
                let (text, caret) = crate::scratch::content(lang.template.as_deref());
                ops::fs::fs_create_file_bytes(&host, &w, path.clone(), text.into_bytes().into()).await?;
                return Ok((path, caret));
            }
            tokio::task::spawn_blocking(move || crate::scratch::create(&dir, &lang))
                .await
                .map_err(|e| ide_core::IdeError::internal(e.to_string()))?
                .map_err(ide_core::IdeError::from)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| match result {
                Ok((path, caret)) => {
                    // The file watch covers the project only: tell the project view.
                    this.backend.emit(IdeEvent::FsChanged {
                        created: vec![path.clone().into()],
                        modified: Vec::new(),
                        removed: Vec::new(),
                        ignore_rules: Vec::new(),
                    });
                    this.open_file(path, caret, window, cx);
                }
                Err(e) => this.notify(Level::Error, format!("Cannot create scratch file: {}", e.message), cx),
            })
            .ok();
        })
        .detach();
    }

    pub fn stay_restricted(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = self.project.as_mut() {
            p.banner_dismissed = true;
        }
        cx.notify();
    }

    /// The count on a stripe button: errors on Problems, changed files on Git.
    pub fn badge(&self, tool: ToolId, cx: &App) -> Option<String> {
        if let ToolId::Plugin(t) = tool {
            return self.plugin_tool_badge(t, cx);
        }
        let n = match tool {
            ToolId::Problems => crate::problems::counts(self.intel.read(cx)).0,
            ToolId::Agent => self.agent_panel().read(cx).badge_count(),
            ToolId::Commit => {
                let git = self.git_bar.read(cx).git().read(cx);
                if git.repo == crate::git::RepoState::Repo { git.changes.len() } else { 0 }
            }
            _ => 0,
        };
        (n > 0).then(|| if n > 99 { "99+".into() } else { n.to_string() })
    }

    fn counter(text: String, p: &theme::Palette) -> Div {
        div()
            .absolute()
            .top(metrics::STRIPE_BADGE_OFFSET)
            .right(metrics::STRIPE_BADGE_OFFSET)
            .min_w(metrics::COUNTER_HEIGHT)
            .h(metrics::COUNTER_HEIGHT)
            .px(metrics::COUNTER_PADDING)
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::COUNTER_HEIGHT / 2.)
            .bg(p.counter_bg)
            .text_color(p.counter_fg)
            .text_size(metrics::COUNTER_FONT)
            .child(text)
    }

    fn notification_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = *theme::palette(cx);
        let log = self.overlay.read(cx);
        let (open, unread) = (log.log_open(), log.unread());
        self.title_button("notifications-bell", "bell", "Notifications", cx)
            .debug_selector(|| "notifications-bell".into())
            .size(metrics::stripe_button())
            .relative()
            .when(open, |d| d.bg(p.stripe_selected))
            .when(unread > 0, |d| d.child(Self::counter(unread.to_string(), &p)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.overlay.update(cx, |o, cx| o.toggle_log(cx))),
            )
    }

    fn stripe_button(&self, tool: ToolId, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = [self.left, self.left_low, self.right, self.bottom].contains(&Some(tool));
        let p = *theme::palette(cx);
        let tip = match tool.action() {
            Some(action) => crate::ctxmenu::tip(&tool.title(), action.as_ref(), cx),
            None => tool.title().to_string(),
        };
        div()
            .id(tool.name())
            .debug_selector(move || format!("stripe-{}", tool.name()))
            .size(metrics::stripe_button())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .when(active, |d| d.bg(p.stripe_selected))
            .when(!active, |d| d.hover(|d| d.bg(p.stripe_hover)))
            .relative()
            .child(match tool {
                ToolId::Plugin(t) => crate::plugins::view::icon(t, metrics::ICON_STRIPE, &self.backend, cx),
                _ => icons::icon(tool.icon(), metrics::ICON_STRIPE, cx),
            })
            .children(self.badge(tool, cx).map(|text| Self::counter(text, &p)))
            .tooltip(theme::tooltip(tip))
            .on_click(cx.listener(move |this, _, _, cx| this.toggle_tool(tool, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.stripe_menu = Some((tool, e.position));
                    cx.notify();
                }),
            )
    }

    fn header(&self, tool: ToolId, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        let menu_open = (tool == ToolId::Project && self.tree.read(cx).options_open())
            || self.options_menu.is_some_and(|(open, _)| open == tool);
        let button = |id: SharedString, icon: &'static str, tip: &'static str, cx: &App| {
            div()
                .id(id.clone())
                .debug_selector(move || id.to_string())
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.toolbar_hover))
                .child(icons::icon(icon, metrics::ICON, cx))
                .when(!menu_open, |d| d.tooltip(theme::tooltip(tip)))
        };
        let project = tool == ToolId::Project;
        let (tree, autoscroll) = (self.tree.clone(), self.tree.read(cx).autoscroll());
        let title = div()
            .id("tree-title")
            .debug_selector(|| "tree-title".into())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .min_w_0()
            .font_weight(FontWeight::SEMIBOLD)
            .child(div().min_w_0().truncate().child(tool.title()))
            .when(project, |d| {
                let tree = tree.clone();
                d.cursor_pointer()
                    .child(icons::icon_tinted("chevron-down", px(12.), Some(p.fg_muted), cx))
                    .on_click(move |e, _, cx| tree.update(cx, |t, cx| t.open_options(e.position(), cx)))
            });
        let actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.))
            .when(project, |d| {
                let (locate, expand, collapse, options) = (tree.clone(), tree.clone(), tree.clone(), tree.clone());
                d.when(!autoscroll, |d| {
                    d.child(button("tree-locate".into(), "locate", "Select Opened File", cx).on_click(cx.listener(
                        move |this, _, window, cx| {
                            if let Some(path) = this.editors.read(cx).active().map(|v| v.read(cx).path.clone()) {
                                locate.update(cx, |t, cx| t.select_opened(&path, window, cx));
                            }
                        },
                    )))
                })
                .child(
                    button("tree-expand".into(), "expand-all", "Expand Selected", cx)
                        .on_click(move |_, window, cx| expand.update(cx, |t, cx| t.expand_selected(window, cx))),
                )
                .child(
                    button("tree-collapse".into(), "collapse-all", "Collapse All", cx)
                        .on_click(move |_, _, cx| collapse.update(cx, |t, cx| t.collapse_all(cx))),
                )
                .child(
                    button("tree-options-button".into(), "settings", "Options", cx)
                        .on_click(move |e, _, cx| options.update(cx, |t, cx| t.open_options(e.position(), cx))),
                )
            })
            .child(button(format!("options-{}", tool.name()).into(), "more", "Options", cx).on_click(cx.listener(
                move |this, e: &ClickEvent, _, cx| {
                    this.options_menu = Some((tool, e.position()));
                    cx.notify();
                },
            )))
            .child(
                button(format!("hide-{}", tool.name()).into(), "hide", "Hide", cx)
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_tool(tool, cx))),
            )
            .when(project, |d| {
                d.absolute().right(metrics::TAB_INSET).bg(p.island).opacity(0.).group_hover("island", |s| s.opacity(1.))
            });
        div()
            .h(metrics::header())
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .pl(px(12.))
            .pr(px(8.))
            .text_size(metrics::fs_ui())
            .text_color(p.fg_strong)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    if e.click_count == 2 {
                        this.toggle_maximized(tool, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |this, _: &MouseDownEvent, _, cx| this.toggle_tool(tool, cx)),
            )
            .relative()
            .child(title)
            .child(actions)
    }

    fn island(&self, tool: ToolId, cx: &mut Context<Self>) -> Div {
        let p = *theme::palette(cx);
        div()
            .debug_selector(move || format!("island-{}", tool.name()))
            .when_some(self.tool_focus.get(&tool), |d, focus| d.track_focus(focus))
            .group("island")
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(metrics::island_radius())
            .bg(p.island)
            .child(self.header(tool, cx))
            .child(div().flex_1().min_h_0().child(self.panel(tool).cached(StyleRefinement::default().size_full())))
            .relative()
            .children(crate::look::island_outline(&p))
    }

    fn title_button(&self, id: &'static str, icon: &'static str, tip: &'static str, cx: &App) -> Stateful<Div> {
        let p = theme::palette(cx);
        div()
            .id(id)
            .size(metrics::titlebar_button())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(metrics::toolbar_button_radius())
            .cursor_pointer()
            .hover(|d| d.bg(p.toolbar_hover))
            .child(icons::icon(icon, metrics::ICON, cx))
            .when(id != "title-gear" || self.gear.is_none(), |d| d.tooltip(theme::tooltip(tip)))
    }

    pub fn todo(&self) -> Entity<crate::todo::TodoPanel> {
        self.panel(ToolId::Todo).downcast().expect("the todo panel")
    }

    pub fn coverage(&self) -> Entity<crate::coverage::CoveragePanel> {
        self.panel(ToolId::Coverage).downcast().expect("the coverage panel")
    }

    pub fn inspection(&self) -> Entity<crate::inspect::InspectPanel> {
        self.panel(ToolId::Inspection).downcast().expect("the inspection panel")
    }

    pub fn unit_tests(&self) -> Entity<crate::unittests::UnitTestsPanel> {
        self.panel(ToolId::UnitTests).downcast().expect("the Unit Tests panel")
    }

    pub fn npm_scripts(&self) -> Entity<crate::npmscripts::NpmPanel> {
        self.panel(ToolId::NpmScripts).downcast().expect("the npm Scripts panel")
    }

    pub fn python_packages(&self) -> Entity<crate::pypackages::PackagesPanel> {
        self.panel(ToolId::PythonPackages).downcast().expect("the Python packages panel")
    }

    pub fn python_console(&self) -> Entity<crate::pyconsole::ConsolePanel> {
        self.panel(ToolId::PythonConsole).downcast().expect("the Python console panel")
    }

    pub fn plots(&self) -> Entity<crate::plots::PlotsPanel> {
        self.panel(ToolId::Plots).downcast().expect("the Plots panel")
    }

    pub fn actions(&self) -> Entity<crate::github::actions::ActionsPanel> {
        self.panel(ToolId::Actions).downcast().expect("the GitHub Actions panel")
    }

    pub fn pull_requests(&self) -> Entity<crate::github::pulls::PullRequestsPanel> {
        self.panel(ToolId::PullRequests).downcast().expect("the Pull Requests panel")
    }

    pub fn logcat(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<crate::logcat::LogcatPanel> {
        self.make_panel(ToolId::Logcat, window, cx);
        self.panel(ToolId::Logcat).downcast().expect("the logcat panel")
    }

    fn made_logcat(&self) -> Option<Entity<crate::logcat::LogcatPanel>> {
        self.has_panel(ToolId::Logcat).then(|| self.panel(ToolId::Logcat).downcast().ok()).flatten()
    }

    /// The Android device Logcat watches; none while Logcat was never shown.
    pub fn android_serial(&self, cx: &App) -> Option<String> {
        self.made_logcat().and_then(|l| l.read(cx).android_serial().map(str::to_owned))
    }

    /// Whether the content of `tool`'s window exists yet.
    pub fn has_panel(&self, tool: ToolId) -> bool {
        self.panels.iter().any(|(id, _)| *id == tool)
    }

    /// Makes the content of a window that waits for its first use: these read a server or a device from the start.
    fn make_panel(&mut self, tool: ToolId, window: &mut Window, cx: &mut Context<Self>) {
        if self.has_panel(tool) {
            return;
        }
        let gitlab = self.gitlab.clone();
        let view: AnyView = match tool {
            ToolId::Logcat => {
                let root = self.project.as_ref().map(|p| p.root.clone());
                let logcat = cx.new(|cx| {
                    let mut panel = crate::logcat::LogcatPanel::new(window, cx);
                    panel.set_root(root, cx);
                    panel
                });
                cx.subscribe_in(&logcat, window, |this, _, event: &crate::logcat::FrameClicked, window, cx| {
                    let (own, backend, link) = (cx.entity().downgrade(), this.backend.clone(), event.0.clone());
                    let handle = window.window_handle();
                    cx.defer(move |cx| crate::run::open_link(link, &own, Some(handle), &backend, None, cx));
                })
                .detach();
                logcat.into()
            }
            ToolId::MergeRequests => {
                let git = self.git(cx);
                cx.new(|cx| crate::gitlab::mr::MrPanel::new(gitlab, git, window, cx)).into()
            }
            ToolId::Pipelines => {
                let (git, overlay) = (self.git(cx), self.overlay.clone());
                cx.new(|cx| {
                    let mut panel = crate::gitlab::pipelines::PipelinesPanel::new(gitlab, overlay, window, cx);
                    panel.follow_git(&git, cx);
                    panel
                })
                .into()
            }
            _ => return,
        };
        self.panels.push((tool, view));
    }

    pub fn lsp_console(&self) -> Entity<crate::lspconsole::LspConsolePanel> {
        self.panel(ToolId::LspConsole).downcast().expect("the LSP console panel")
    }

    pub fn problems(&self) -> Entity<ProblemsPanel> {
        self.panel(ToolId::Problems).downcast().expect("the problems panel")
    }

    pub(crate) fn panel(&self, tool: ToolId) -> AnyView {
        if let Some(panel) = self.plugin_panels.get(tool.name()) {
            return panel.clone().into();
        }
        self.panels.iter().find(|(id, _)| *id == tool).map(|(_, v)| v.clone()).expect("every tool has a panel")
    }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

fn chrome_element<T: Render>(view: &Entity<T>, reuse: bool, style: StyleRefinement) -> AnyElement {
    if reuse { view.clone().cached(style).into_any_element() } else { view.clone().into_any_element() }
}

impl Workspace {
    fn render_title(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(project) = &self.project else { return div().into_any_element() };
        let setting = cx.global::<theme::Setting>().clone();
        let layout = toolbar::layout(setting.main_toolbar.as_ref());
        let zone = |ids: &[String], cx: &mut Context<Self>| -> Vec<AnyElement> {
            toolbar::known(ids).filter_map(|id| self.title_widget(id, cx)).collect()
        };
        let mut row = div().flex().flex_row().items_center().size_full().gap(px(4.)).px(px(10.));
        if setting.show_main_toolbar {
            row = row
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, e: &MouseDownEvent, _, cx| {
                        this.gear = None;
                        this.toolbar_menu = Some(e.position);
                        cx.notify();
                    }),
                )
                .children(zone(&layout.left, cx))
                .child(div().flex_1())
                .children(zone(&layout.center, cx))
                .child(div().flex_1())
                .children(zone(&layout.right, cx))
                .child(
                    self.title_button("title-gear", "settings", "IDE and Project Settings", cx)
                        .debug_selector(|| "title-gear".into())
                        .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                            // The submenu opens to the right of the menu: keep both inside the window.
                            this.gear =
                                if this.gear.is_some() { None } else { Some(e.position() - point(px(320.), px(0.))) };
                            cx.notify();
                        })),
                );
        }
        let name = project.root.file_name().map(|n| n.to_string_lossy().into_owned());
        div()
            .w_full()
            .flex_none()
            .child(crate::titlebar::bar(window, name.as_deref(), cx).child(row))
            .into_any_element()
    }

    fn stripe_shown(&self, tool: ToolId) -> bool {
        self.pinned.contains(&tool) || [self.left, self.left_low, self.right, self.bottom].contains(&Some(tool))
    }

    fn stripe_overflow(&self, tool: ToolId) -> bool {
        !self.stripe_shown(tool) && (tool != ToolId::Ports || self.remote.is_some())
    }

    fn render_left_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let strip = |buttons: Vec<_>| div().flex().flex_col().gap(metrics::STRIPE_SPACING).children(buttons);
        let tools = self.tools();
        let mut top: Vec<_> = tools
            .iter()
            .copied()
            .filter(|t| t.is_left() && self.stripe_shown(*t))
            .map(|t| self.stripe_button(t, cx))
            .collect();
        if tools.iter().any(|t| self.stripe_overflow(*t)) {
            top.push(
                self.title_button("stripe-more", "more", "More Tool Windows", cx)
                    .size(metrics::stripe_button())
                    .debug_selector(|| "stripe-more".into())
                    .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                        this.more = Some(e.position());
                        cx.notify();
                    })),
            );
        }
        let low: Vec<_> = tools
            .iter()
            .copied()
            .filter(|t| !t.is_left() && !t.is_right() && self.stripe_shown(*t))
            .map(|t| self.stripe_button(t, cx))
            .collect();
        let left_strip = div()
            .h_full()
            .flex_none()
            .w(metrics::stripe_width())
            .flex()
            .flex_col()
            .justify_between()
            .pl(metrics::STRIPE_PAD)
            .pr(metrics::island_gap())
            .pt(metrics::STRIPE_TOP)
            .pb(metrics::STRIPE_TOP)
            .child(strip(top))
            .child(strip(low));
        left_strip.into_any_element()
    }

    fn render_right_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let strip = |buttons: Vec<_>| div().flex().flex_col().gap(metrics::STRIPE_SPACING).children(buttons);
        let tools = self.tools();
        let mut right_buttons = vec![self.notification_button(cx)];
        right_buttons.extend(
            tools.iter().copied().filter(|t| t.is_right() && self.stripe_shown(*t)).map(|t| self.stripe_button(t, cx)),
        );
        let right_strip = div()
            .h_full()
            .flex_none()
            .w(metrics::stripe_width())
            .flex()
            .flex_col()
            .pr(metrics::STRIPE_PAD)
            .pl(metrics::island_gap())
            .pt(metrics::STRIPE_TOP)
            .child(strip(right_buttons));
        right_strip.into_any_element()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _render = gpui_kit::frame_trace::stage("workspace");
        self.gfx.drawn(window, cx);
        let services_visible =
            self.tool_shown(ToolId::Services) && self.maximized.is_none_or(|tool| tool == ToolId::Services);
        self.services_panel().update(cx, |panel, cx| panel.usage_visible(services_visible, cx));
        if let Some(path) = self.notebook_pending.take() {
            let me = cx.entity();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.open_notebook(path, window, cx)));
        }
        if let Some(path) = self.assembly_pending.take() {
            let me = cx.entity();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.open_assembly(path, window, cx)));
        }
        if let Some(path) = self.large_table_pending.take() {
            let me = cx.entity();
            window.defer(cx, move |window, cx| me.update(cx, |this, cx| this.open_large_table(path, window, cx)));
        }
        self.http_pending(window, cx);
        self.show_clients(window, cx);
        crate::look::close_splash(window, cx);
        let hidden = *self.slot(ToolId::Project) != Some(ToolId::Project);
        self.editors.update(cx, |a, _| a.project_hidden = hidden);
        self.publish_plugin_facts(cx);
        self.update_plugin_tools(cx);
        for tool in [self.left, self.left_low, self.right, self.bottom].into_iter().flatten() {
            self.make_panel(tool, window, cx);
        }
        let p = *theme::palette(cx);
        let _actions = gpui_kit::frame_trace::stage("workspace_actions");
        let corners = gpui_kit::component::window_corner_radii(window, cx);
        let root = div()
            .key_context("Workspace")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(p.frame)
            .rounded_tl(corners.top_left)
            .rounded_tr(corners.top_right)
            .rounded_bl(corners.bottom_left)
            .rounded_br(corners.bottom_right)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .on_action(cx.listener(|this, _: &CloseNotifications, window, cx| {
                if this.overlay.read(cx).log_open() {
                    this.overlay.update(cx, |o, cx| o.close_log(cx));
                } else if !this.run_plugin_escape(window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &crate::lsp::RecentLocations, _, cx| {
                this.editors.update(cx, |a, cx| a.recent_locations(cx))
            }))
            .on_action(cx.listener(|this, _: &Save, _, cx| this.editors.update(cx, |a, cx| a.save_active(cx))))
            .on_action(cx.listener(|this, _: &SaveAll, window, cx| {
                let away = this.remote.as_ref().is_some_and(|s| !s.read(cx).is_connected());
                if away && this.editors.read(cx).unsaved(cx) > 0 {
                    let text = crate::locale::text("Not saved: not connected, the text is kept here");
                    return this.overlay.update(cx, |o, cx| o.notify(Level::Error, text, cx));
                }
                this.editors.update(cx, |a, cx| a.save_everything_then(|_, _| {}, window, cx))
            }))
            .on_action(
                cx.listener(|this, _: &CloseTab, window, cx| {
                    this.editors.update(cx, |a, cx| a.close_active(window, cx))
                }),
            )
            .on_action(cx.listener(|this, _: &crate::structural::SearchStructurally, window, cx| {
                crate::structural::show(this, crate::structural::Mode::Search, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::structural::ReplaceStructurally, window, cx| {
                crate::structural::show(this, crate::structural::Mode::Replace, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::structural::LocateDuplicates, window, cx| {
                crate::structural::show(this, crate::structural::Mode::Duplicates, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::structural::PackageCycles, window, cx| {
                crate::structural::show(this, crate::structural::Mode::Cycles, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::structural::DataFlowTo, window, cx| {
                crate::structural::show(this, crate::structural::Mode::Sources, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::structural::DataFlowFrom, window, cx| {
                crate::structural::show(this, crate::structural::Mode::Consumers, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::inspect::InspectCode, window, cx| {
                crate::inspect::choose_scope(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::inspect::InspectCurrentFile, window, cx| {
                crate::inspect::inspect_current_file(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::inspect::RunInspectionByName, window, cx| {
                crate::inspect::choose_by_name(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::bytecode::ShowBytecode, window, cx| {
                crate::bytecode::show(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::inspect::CodeCleanup, window, cx| {
                crate::inspect::cleanup_current(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::gototest::GotoTest, window, cx| {
                crate::gototest::run(this, false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::gototest::CreateTest, window, cx| {
                crate::gototest::run(this, true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::kotlin_replace::ReplaceDeprecatedUsages, window, cx| {
                crate::kotlin_replace::run(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ReopenClosedTab, window, cx| {
                this.editors.update(cx, |a, cx| a.reopen_closed(window, cx))
            }))
            .on_action(
                cx.listener(|this, _: &SplitRight, _, cx| {
                    this.editors.update(cx, |a, cx| a.split(Dir::Row, false, cx))
                }),
            )
            .on_action(cx.listener(|this, _: &SplitDown, _, cx| {
                this.editors.update(cx, |a, cx| a.split(Dir::Column, false, cx))
            }))
            .on_action(cx.listener(|this, _: &SplitAndMoveRight, _, cx| {
                this.editors.update(cx, |a, cx| a.split(Dir::Row, true, cx))
            }))
            .on_action(cx.listener(|this, _: &SplitAndMoveDown, _, cx| {
                this.editors.update(cx, |a, cx| a.split(Dir::Column, true, cx))
            }))
            .on_action(
                cx.listener(|this, _: &NextSplitter, _, cx| this.editors.update(cx, |a, cx| a.next_group_by(1, cx))),
            )
            .on_action(
                cx.listener(|this, _: &PrevSplitter, _, cx| this.editors.update(cx, |a, cx| a.next_group_by(-1, cx))),
            )
            .on_action(cx.listener(|this, _: &Unsplit, _, cx| {
                this.editors.update(cx, |a, cx| {
                    let id = a.focused_id();
                    a.unsplit(id, cx)
                })
            }))
            .on_action(cx.listener(|this, _: &UnsplitAll, _, cx| this.editors.update(cx, |a, cx| a.unsplit_all(cx))))
            .on_action(cx.listener(|this, _: &ChangeSplitterOrientation, _, cx| {
                this.editors.update(cx, |a, cx| a.flip_split(cx))
            }))
            .on_action(
                cx.listener(|this, _: &MaximizeEditor, _, cx| this.editors.update(cx, |a, cx| a.toggle_maximized(cx))),
            )
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.select_tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| this.select_tab(-1, window, cx)))
            .on_action(cx.listener(|this, _: &lsp::NavBack, window, cx| {
                this.editors.update(cx, |a, cx| a.navigate(false, window, cx))
            }))
            .on_action(cx.listener(|this, _: &lsp::NavForward, window, cx| {
                this.editors.update(cx, |a, cx| a.navigate(true, window, cx))
            }))
            .on_action(cx.listener(|this, _: &crate::everywhere::SearchEverywhere, window, cx| {
                this.search_everywhere(crate::everywhere::Tab::All, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::everywhere::SearchActions, window, cx| {
                this.search_everywhere(crate::everywhere::Tab::Actions, window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::quick::OpenClass, window, cx| this.quick_open(Mode::Classes, window, cx)),
            )
            .on_modifiers_changed(cx.listener(|this, ev: &ModifiersChangedEvent, window, cx| {
                let m = ev.modifiers;
                let others = m.control || m.alt || m.platform || m.function;
                let now = cx.background_executor().now();
                if this.double_shift.modifiers(m.shift, others, now) {
                    this.search_everywhere(crate::everywhere::Tab::All, window, cx);
                }
                let not_ctrl = m.shift || m.alt || m.platform || m.function;
                if this.double_ctrl.modifiers(m.control, not_ctrl, now) {
                    this.run_anything(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &OpenFile, window, cx| this.quick_open(Mode::Files, window, cx)))
            .on_action(cx.listener(|this, _: &RecentFiles, window, cx| this.quick_open(Mode::Recent, window, cx)))
            .on_action(cx.listener(|this, _: &NavigationBar, _, cx| {
                if let Some(view) = this.editors.read(cx).active().cloned() {
                    view.update(cx, |v, cx| v.open_navigation_bar(cx));
                }
            }))
            .on_action(cx.listener(|this, _: &OpenSymbol, window, cx| this.quick_open(Mode::Symbols, window, cx)))
            .on_action(cx.listener(|this, _: &GoToLine, window, cx| this.quick_open(Mode::Line, window, cx)))
            .on_action(cx.listener(|this, _: &crate::actions::FileStructure, window, cx| {
                crate::actions::file_structure(this, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FindInFiles, window, cx| this.find_in_files(false, window, cx)))
            .on_action(cx.listener(|this, _: &ReplaceInFiles, window, cx| this.find_in_files(true, window, cx)))
            .on_action(cx.listener(|this, _: &crate::db::ExecuteQuery, window, cx| this.file_query(true, window, cx)))
            .on_action(cx.listener(|this, _: &crate::db::ExplainQuery, _, cx| this.explain_file_query(cx)))
            .on_action(
                cx.listener(|this, _: &crate::db::ChooseSqlSource, window, cx| this.file_query(false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::db::ShowDiagram, window, cx| {
                let editors = this.editors.read(cx);
                let table = editors
                    .front_extra()
                    .and_then(|key| editors.extra(&key))
                    .and_then(|v| v.downcast::<crate::db::TableView>().ok());
                if let Some(t) = table {
                    t.update(cx, |t, cx| t.show_diagram(cx));
                } else {
                    let panel = this.database_panel();
                    if matches!(panel.read(cx).selected, Some(crate::db::Node::Table(..) | crate::db::Node::Column(..)))
                    {
                        panel.update(cx, |d, cx| d.show_diagram(cx))
                    } else {
                        this.open_tool(ToolId::Database, window, cx);
                        this.overlay.update(cx, |o, cx| {
                            o.notify(crate::prompt::Level::Info, "Select a database table first", cx)
                        });
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &OpenFolder, window, cx| this.browse(window, cx)))
            .on_action(cx.listener(|this, _: &OpenInNewWindow, window, cx| this.browse_new_window(window, cx)))
            .on_action(cx.listener(|this, _: &crate::resbundle::NewResourceBundle, _, cx| {
                this.tree.update(cx, |t, cx| t.new_bundle(cx))
            }))
            .on_action(cx.listener(|this, _: &crate::newcrate::NewCargoCrate, _, cx| {
                this.tree.update(cx, |t, cx| t.new_crate(cx))
            }))
            .on_action(cx.listener(|this, _: &crate::newpyproject::NewPythonProject, window, cx| {
                this.new_python_project(window, cx)
            }))
            .on_action(cx.listener(|_, _: &NewWindow, window, cx| {
                window.defer(cx, |_, cx| {
                    Workspace::open_new(None, cx);
                })
            }))
            .on_action(cx.listener(|this, _: &Quit, window, cx| this.request_quit(window, cx)))
            .on_action(cx.listener(|_, _: &crate::whatsnew::About, window, cx| crate::whatsnew::about(window, cx)))
            .on_action(cx.listener(|this, _: &crate::whatsnew::WhatsNew, window, cx| this.open_whats_new(window, cx)))
            .on_action(cx.listener(|this, _: &crate::exttools::ExternalTools, _, cx| this.choose_external_tool(cx)))
            .on_action(cx.listener(|this, tool: &crate::exttools::RunExternalTool, _, cx| {
                let file = this.active_editor(cx).map(|e| e.read(cx).path.clone());
                this.run_external_tool_on(&tool.0, file, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::npmversionsview::ExplainNpmVersions, _, cx| {
                crate::npmversionsview::open(this, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::plugins::ShowPlugins, window, cx| {
                this.open_plugins(window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::plugins::RunPluginCommand, _, cx| this.run_plugin_command(cx)))
            .on_action(cx.listener(|this, run: &crate::plugins::ui::RunCommand, window, cx| {
                // A shortcut is bound for every window, the plugin may be off in this one's project.
                match crate::plugins::ui::runs(&run.plugin, &this.backend.window, cx) {
                    true => {
                        let run = this.tree.read(cx).about_selection(run.clone(), window, cx);
                        this.run_plugin(run, cx)
                    }
                    false => cx.propagate(),
                }
            }))
            .on_action(cx.listener(|this, _: &crate::plugins::InstallPluginFromDisk, window, cx| {
                this.pick_plugin_source(false, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::plugins::ImportIntellijTheme, window, cx| {
                this.pick_plugin_source(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::mcp::ToggleMcpServer, _, cx| this.toggle_mcp_server(cx)))
            .on_action(cx.listener(|this, _: &crate::newproject::NewProject, window, cx| this.new_project(window, cx)))
            .on_action(cx.listener(|this, _: &crate::newproject::EditFileTemplates, window, cx| {
                this.edit_file_templates(window, cx)
            }))
            .on_action(cx.listener(|this, _: &crate::runany::RunAnything, window, cx| this.run_anything(window, cx)))
            .on_action(cx.listener(|this, _: &crate::httpclient::SelectHttpEnvironment, window, cx| {
                this.http_choose_environment(window, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::httpclient::ShowHttpHistory, window, cx| this.http_history(window, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::httpclient::ShowHttpCookies, window, cx| {
                crate::httpcookies::open(this.backend().clone(), window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::httpclient::ConvertToCurl, _, cx| this.http_copy_curl(cx)))
            .on_action(
                cx.listener(|this, _: &crate::scratch::NewScratchFile, window, cx| this.new_scratch_file(window, cx)),
            )
            .on_action(cx.listener(|this, _: &crate::cargo::ShowPublishOrder, window, cx| {
                let Ok(cargo) = this.panel(ToolId::Cargo).downcast::<crate::cargo::CargoPanel>() else { return };
                if !cargo.update(cx, |c, cx| c.show_publish_order(cx)) {
                    this.show_tool(ToolId::Cargo, cx);
                    let focus = cargo.read(cx).focus_handle(cx);
                    window.focus(&focus, cx);
                    if !cargo.read(cx).publish_pending() {
                        this.notify(Level::Info, "Select a workspace member in the Cargo window", cx);
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &crate::trust::ManageTrustedLocations, window, cx| {
                this.manage_trusted_locations(window, cx)
            }));
        let root = crate::menus::attach(root, self, cx);
        drop(_actions);
        let Some(project) = &self.project else {
            return root
                .child(crate::titlebar::bar(window, None, cx))
                .child(div().flex_1().min_h_0().map(|d| {
                    let page: Option<(AnyView, &'static str)> = match (&self.whats_new, &self.welcome_plugins) {
                        (Some(page), _) => Some((page.clone().into(), "whats-new-close")),
                        (None, Some(page)) => Some((page.clone().into(), "plugins-close")),
                        (None, None) => None,
                    };
                    match page {
                        Some((page, close)) => d
                            .flex()
                            .flex_col()
                            .child(div().flex().flex_row().justify_end().px_2().py_1().bg(p.island).child(
                                Button::new(close).small().label("Close").on_click(cx.listener(|this, _, _, cx| {
                                    if this.whats_new.take().is_none() {
                                        this.welcome_plugins = None;
                                    }
                                    cx.notify();
                                })),
                            ))
                            .child(div().flex_1().min_h_0().child(page)),
                        None if self.editors.read(cx).diff_tab().is_some() => d.child(self.editors.clone()),
                        None => d.child(self.welcome.clone()),
                    }
                }))
                .children(self.trust_dialog.clone())
                .child(self.overlay.clone())
                .children(self.new_project.clone());
        };
        let banner = (!project.trusted && !project.banner_dismissed).then(|| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .mx(metrics::island_gap())
                .mb(metrics::island_gap())
                .px_3()
                .py_1()
                .rounded(metrics::island_radius())
                .border_1()
                .border_color(p.feedback_warning_border)
                .bg(p.feedback_warning)
                .child(div().flex_1().child(crate::locale::text(
                    "Restricted mode: running, debugging and building are off until you trust this project.",
                )))
                .child(
                    Button::new("trust")
                        .primary()
                        .small()
                        .label(crate::locale::text("Trust project"))
                        .on_click(cx.listener(|this, _, _, cx| this.trust_project(cx))),
                )
                .child(
                    Button::new("restricted")
                        .small()
                        .label(crate::locale::text("Stay restricted"))
                        .on_click(cx.listener(|this, _, _, cx| this.stay_restricted(cx))),
                )
        });
        let lost = self.remote_banner(cx);
        let reuse = !cx.has_active_drag()
            && self.active_editor(cx).is_some_and(|doc| {
                let view = doc.read(cx);
                // The input notifies both the document and its gutter. The
                // document notification then propagates to the area and workspace.
                window.is_scroll_update(
                    view.state.entity_id(),
                    &[view.blame.entity_id(), doc.entity_id(), self.editors.entity_id(), cx.entity_id()],
                )
            });
        let show_status = cx.global::<theme::Setting>().show_status_bar;
        // A non-scroll frame always renders live views. In particular a selection
        // change can update the status text without notifying the bar directly.
        let [title, left, right] = &self.chrome;
        let stripe = || StyleRefinement::default().flex_none().w(metrics::stripe_width()).h_full();
        let title =
            chrome_element(title, reuse, StyleRefinement::default().flex_none().w_full().h(metrics::titlebar()));
        let left_strip = chrome_element(left, reuse, stripe());
        let right_strip = chrome_element(right, reuse, stripe());
        let me = cx.entity();
        let more_menu = self.more.map(|at| {
            let tools = self.tools();
            let listed = |t: &ToolId| self.stripe_overflow(*t);
            let more_tools: Vec<ToolId> = tools.iter().copied().filter(listed).collect();
            let rows: Vec<_> = more_tools
                .iter()
                .map(|t| {
                    let at = tools.iter().position(|x| x == t).unwrap_or(0);
                    crate::ctxpop::Row::item(at, t.title().to_string())
                })
                .collect();
            let (pick, close, listed) = (me.clone(), me.clone(), tools.clone());
            crate::ctxpop::menu(
                "stripe-more-menu",
                at,
                &rows,
                move |id| {
                    let (ws, tool) = (pick.clone(), listed[id]);
                    Box::new(move |_, _, cx| {
                        ws.update(cx, |w, cx| {
                            w.more = None;
                            w.show_tool(tool, cx);
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.more = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let bookmarks_menu = self.bookmarks_popup.map(|at| {
            let bookmarks = self.bookmarks_panel();
            let rows = bookmarks.read(cx).popup_rows(cx);
            let (pick, close) = (me.clone(), me.clone());
            crate::ctxpop::menu(
                "bookmarks-popup",
                at,
                &rows,
                move |id| {
                    let ws = pick.clone();
                    let bookmarks = bookmarks.clone();
                    Box::new(move |_, window, cx| {
                        ws.update(cx, |w, cx| {
                            w.bookmarks_popup = None;
                            cx.notify();
                        });
                        bookmarks.update(cx, |b, cx| b.open(id, window, cx));
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.bookmarks_popup = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let recent_menu = self.recent.as_ref().map(|(at, entries)| {
            let root = self.project.as_ref().map(|p| p.root.clone()).unwrap_or_default();
            let rows: Vec<_> = if entries.is_empty() {
                vec![crate::ctxpop::Row::item(0, "No recent changes").when(false)]
            } else {
                entries
                    .iter()
                    .enumerate()
                    .map(|(i, e)| {
                        crate::ctxpop::Row::item(i, crate::difftab::recent_label(e, &root))
                            .hint(&crate::difftab::stamp(e.timestamp_ms))
                    })
                    .collect()
            };
            let targets: Vec<PathBuf> = entries
                .iter()
                .map(|e| if e.kind == ide_workspace::HistoryKind::Label { root.clone() } else { e.path.0.clone() })
                .collect();
            let (pick, close) = (me.clone(), me.clone());
            crate::ctxpop::menu(
                "recent-changes",
                *at,
                &rows,
                move |id| {
                    let (ws, target) = (pick.clone(), targets.get(id).cloned());
                    Box::new(move |_, window, cx| {
                        ws.update(cx, |w, cx| {
                            w.recent = None;
                            if let Some(path) = target.clone() {
                                w.open_local_history(path, window, cx);
                            }
                            cx.notify();
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.recent = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let gear_menu = self.gear.map(|at| {
            use crate::locale::text;
            let current = cx.global::<theme::Setting>().clone();
            let shown = current.theme_id(window.appearance() == WindowAppearance::Dark);
            let mut themes: Vec<_> = theme::BUILTIN_THEMES
                .iter()
                .enumerate()
                .map(|(i, (id, label, _))| crate::ctxpop::Row::item(i, *label).active(shown == *id))
                .collect();
            themes.push(crate::ctxpop::Row::Sep);
            themes.push(
                crate::ctxpop::Row::item(theme::BUILTIN_THEMES.len(), text("Red-Green Vision").to_string())
                    .active(current.red_green),
            );
            let (pick, close) = (me.clone(), me.clone());
            crate::ctxpop::menu(
                "gear-menu",
                at,
                &[
                    crate::ctxpop::Row::Sub { label: text("Theme").to_string(), rows: themes },
                    crate::ctxpop::Row::Sub {
                        label: text("Customize Main Toolbar").to_string(),
                        rows: Self::toolbar_rows(10, cx),
                    },
                    crate::ctxpop::Row::Sub {
                        label: text("Background Image").to_string(),
                        rows: vec![
                            crate::ctxpop::Row::item(8, text("Set Background Image\u{2026}").to_string()),
                            crate::ctxpop::Row::item(9, text("Remove Background Image").to_string())
                                .when(!current.background.path.is_empty()),
                        ],
                    },
                    crate::ctxpop::Row::Sep,
                    crate::ctxpop::Row::item(GEAR_TRUST, text("Trusted Locations\u{2026}").to_string()),
                ],
                move |id| {
                    let ws = pick.clone();
                    Box::new(move |_, window, cx| {
                        ws.update(cx, |w, cx| match id {
                            GEAR_TRUST => {
                                w.gear = None;
                                w.manage_trusted_locations(window, cx)
                            }
                            _ if id < theme::BUILTIN_THEMES.len() => {
                                w.choose_theme(theme::BUILTIN_THEMES[id].0, window, cx)
                            }
                            8 => {
                                w.gear = None;
                                w.choose_background_image(window, cx)
                            }
                            9 => {
                                w.gear = None;
                                w.set_background_image(None, window, cx)
                            }
                            _ if id < 10 => w.toggle_red_green(window, cx),
                            _ => w.pick_toolbar(id - 10, window, cx),
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.gear = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let toolbar_menu = self.toolbar_menu.map(|at| {
            let (pick, close) = (me.clone(), me.clone());
            crate::ctxpop::menu(
                "toolbar-menu",
                at,
                &Self::toolbar_rows(0, cx),
                move |id| {
                    let ws = pick.clone();
                    Box::new(move |_, window, cx| ws.update(cx, |w, cx| w.pick_toolbar(id, window, cx)))
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.toolbar_menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let options_menu = self.options_menu.map(|(tool, at)| {
            let (pick, close) = (me.clone(), me.clone());
            let maxed = self.maximized == Some(tool);
            let mut rows = vec![crate::ctxpop::Row::item(0, if maxed { "Restore Size" } else { "Maximize" })];
            if tool == ToolId::Terminal {
                rows.push(crate::ctxpop::Row::item(2, "Detach Terminal"));
            }
            rows.extend([crate::ctxpop::Row::Sep, crate::ctxpop::Row::item(1, "Hide")]);
            crate::ctxpop::menu(
                "tool-options-menu",
                at - point(px(120.), px(0.)),
                &rows,
                move |id| {
                    let ws = pick.clone();
                    Box::new(move |_, window, cx| {
                        ws.update(cx, |w, cx| {
                            w.options_menu = None;
                            match id {
                                0 => w.toggle_maximized(tool, cx),
                                2 => w.detach_terminal(window, cx),
                                _ => w.toggle_tool(tool, cx),
                            }
                        })
                    })
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.options_menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let stripe_menu = self.stripe_menu.map(|(tool, at)| {
            let (pick, close) = (me.clone(), me.clone());
            crate::ctxpop::menu(
                "stripe-button-menu",
                at,
                &[crate::ctxpop::Row::item(0, "Hide")],
                move |_| {
                    let ws = pick.clone();
                    Box::new(move |_, _, cx| ws.update(cx, |w, cx| w.hide_stripe_button(tool, cx)))
                },
                move |_, cx| {
                    close.update(cx, |w, cx| {
                        w.stripe_menu = None;
                        cx.notify();
                    })
                },
                cx,
            )
            .into_any_element()
        });
        let right = self.right.map(|t| div().size_full().pl(metrics::island_gap() / 2.).child(self.island(t, cx)));
        let half = metrics::island_gap() / 2.;
        let editors = div()
            .size_full()
            .pl(half)
            .when(self.bottom.is_some(), |d| d.pb(half))
            .when(self.right.is_some(), |d| d.pr(half))
            .child(
                div()
                    .size_full()
                    .overflow_hidden()
                    .rounded(metrics::island_radius())
                    .bg(p.island)
                    .child(self.editors.clone())
                    .child(crate::look::editor_corners(&p))
                    .relative()
                    .children(crate::look::island_outline(&p)),
            );
        let bottom = self.bottom.map(|t| {
            div().size_full().pl(half).pt(half).when(self.right.is_some(), |d| d.pr(half)).child(self.island(t, cx))
        });
        let center =
            v_resizable("bottom-split").with_state(&self.bottom_split).child(resizable_panel().child(editors)).child(
                resizable_panel()
                    .visible(bottom.is_some())
                    .size(px(220.))
                    .size_range(px(80.)..bottom_max(window.viewport_size().height))
                    .fixed()
                    .children(bottom),
            );
        let side = match (self.left, self.left_low) {
            (None, None) => None,
            (Some(t), None) | (None, Some(t)) => Some(div().size_full().pr(half).child(self.island(t, cx))),
            (Some(a), Some(b)) => Some(
                div().size_full().pr(half).child(
                    v_resizable("left-split")
                        .with_state(&self.low_split)
                        .child(resizable_panel().child(div().size_full().pb(half).child(self.island(a, cx))))
                        .child(
                            resizable_panel()
                                .size_range(px(80.)..px(900.))
                                .child(div().size_full().pt(half).child(self.island(b, cx))),
                        ),
                ),
            ),
        };
        let maximized = self
            .maximized
            .filter(|t| [self.left, self.left_low, self.right, self.bottom].contains(&Some(*t)))
            .map(|t| div().size_full().pl(half).pb(half).child(self.island(t, cx)));
        let left_open = side.is_some();
        if self.sizes_pending {
            let apply = |state: &Entity<ResizableState>,
                         open: bool,
                         ix: usize,
                         size: &mut Option<f32>,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
                let ready = open && state.read(cx).sizes().get(ix).is_some_and(|s| *s > px(0.));
                if let (true, Some(v)) = (ready, *size) {
                    state.update(cx, |s, cx| s.resize_panel(ix, px(v), window, cx));
                    *size = None;
                }
            };
            let (mut side, mut bottom) = self.sizes;
            apply(&self.side_split, left_open, 0, &mut side, window, cx);
            apply(&self.bottom_split, self.bottom.is_some(), 1, &mut bottom, window, cx);
            if (side, bottom) != self.sizes {
                self.sizes_pending = side.is_some() || bottom.is_some();
                cx.notify();
            }
        }
        // Read visibility here to keep the window subscribed without laying out
        // empty popups. The conflicts view also handles pending resolutions while closed.
        if self.view_mode.hides_chrome() {
            let name = project.root.file_name().map(|n| n.to_string_lossy().into_owned());
            // The layout state is left alone, so leaving the mode brings back what it hid.
            let columns =
                self.backend.host.global_settings.read_effective(|s| s.editor.appearance.distraction_free_width);
            let column = crate::modes::column_width(columns);
            return root
                .child(crate::titlebar::bar(window, name.as_deref(), cx))
                .child(
                    div()
                        .debug_selector(|| "distraction-free".into())
                        .flex_1()
                        .min_h_0()
                        .flex()
                        .flex_row()
                        .justify_center()
                        .pb(metrics::island_gap())
                        .child(
                            div()
                                .debug_selector(|| "distraction-free-column".into())
                                .h_full()
                                .w(column)
                                .max_w_full()
                                .overflow_hidden()
                                .rounded(metrics::island_radius())
                                .bg(p.island)
                                .child(self.editors.clone())
                                .child(crate::look::editor_corners(&p))
                                .relative()
                                .children(crate::look::island_outline(&p)),
                        ),
                )
                .children(crate::look::background(&self.background_image(cx), window.viewport_size()))
                .children(self.quick_list_popup(window, cx))
                .when(self.quick.read(cx).is_open(), |d| d.child(self.quick.clone()))
                .when(self.everywhere.read(cx).is_open(), |d| d.child(self.everywhere.clone()))
                .when(self.find_popup.read(cx).is_open(), |d| d.child(self.find_popup.clone()))
                .when(self.sync_dialog.read(cx).mode().is_some(), |d| d.child(self.sync_dialog.clone()))
                .children(self.gitlab_dialogs.views())
                .child(self.conflicts.clone())
                .children(self.assistant_popup(cx))
                .child(over_dialogs(self.overlay.clone(), window, cx));
        }
        root.child(title)
            .children(banner)
            .children(lost)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(left_strip)
                    .child(div().flex_1().min_w_0().children(maximized).when(self.maximized.is_none(), |d| {
                        d.child(
                            h_resizable("side-split")
                                .with_state(&self.side_split)
                                .child(
                                    resizable_panel()
                                        .visible(side.is_some())
                                        .size(px(260.))
                                        .size_range(px(120.)..px(700.))
                                        .fixed()
                                        .children(side),
                                )
                                .child(resizable_panel().child(center))
                                .child(
                                    resizable_panel()
                                        .visible(right.is_some())
                                        .size(px(280.))
                                        .size_range(px(160.)..px(700.))
                                        .fixed()
                                        .children(right),
                                ),
                        )
                    }))
                    .child(right_strip),
            )
            .when(show_status, |d| {
                d.child(chrome_element(
                    &self.status_bar,
                    reuse,
                    StyleRefinement::default().flex_none().w_full().h(metrics::statusbar()),
                ))
            })
            .children(crate::look::background(&self.background_image(cx), window.viewport_size()))
            .children(more_menu)
            .children(gear_menu)
            .children(toolbar_menu)
            .children(bookmarks_menu)
            .children(recent_menu)
            .children(options_menu)
            .children(stripe_menu)
            .children(self.quick_list_popup(window, cx))
            .when(self.quick.read(cx).is_open(), |d| d.child(self.quick.clone()))
            .when(self.everywhere.read(cx).is_open(), |d| d.child(self.everywhere.clone()))
            .when(self.find_popup.read(cx).is_open(), |d| d.child(self.find_popup.clone()))
            .when(self.chooser.read(cx).is_open(), |d| d.child(over_dialogs(self.chooser.clone(), window, cx)))
            .when(self.sync_dialog.read(cx).mode().is_some(), |d| d.child(self.sync_dialog.clone()))
            .children(self.gitlab_dialogs.views())
            .child(self.conflicts.clone())
            .children(self.trust_dialog.clone())
            .children(self.publish_order.clone())
            .children(self.assistant_popup(cx))
            .child(over_dialogs(self.overlay.clone(), window, cx))
            .children(self.trust_question.clone())
            .children(self.mcp_confirm.clone())
            .children(self.new_project.clone())
            .children(self.deploy_dialog.clone())
            .when(window.is_window_active() && self.askpass.read(cx).current().is_some(), |d| {
                d.child(self.askpass.clone())
            })
    }
}

/// A question or a balloon, above an open dialog such as Settings, whose pages have actions that ask and tell.
fn over_dialogs(layer: impl IntoElement, window: &mut Window, cx: &mut App) -> AnyElement {
    // The kit draws its dialogs at 10 and their number.
    const PRIORITY: usize = 100;
    match window.has_active_dialog(cx) {
        true => deferred(layer).with_priority(PRIORITY).into_any_element(),
        false => layer.into_any_element(),
    }
}

/// The folder of the plugin the user picked: a folder, its `plugin.toml`, or a package file to unpack.
fn plugin_folder(plugins: &ide_host::plugins::PluginHost, picked: &std::path::Path) -> ide_core::IdeResult<PathBuf> {
    match picked {
        p if p.file_name().is_some_and(|n| n == "plugin.toml") => Ok(p.parent().unwrap_or(p).to_path_buf()),
        p if p.is_file() => plugins.unpack_package(p),
        p => Ok(p.to_path_buf()),
    }
}

/// An update that needs no question keeps what the installed version was granted.
fn granted_consent(preview: &ide_host::plugins::InstallPreview) -> ide_host::plugins::Consent {
    let optional = preview.capabilities.iter().filter(|c| c.optional && c.granted).map(|c| c.id.clone()).collect();
    let package = (!preview.digest.is_empty()).then(|| preview.digest.clone());
    ide_host::plugins::Consent { optional, signer_change: false, package }
}

/// Answers MCP request `id`: done, or why not.
fn answer(backend: &Backend, id: u32, result: Result<(), String>, cx: &App) {
    let (allow, error) = match result {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e)),
    };
    crate::mcp::respond(backend, id, allow, error, cx).detach();
}

const STILL_RESTRICTED: &str = "An attached project is not trusted yet, so this window stays in Restricted Mode.";

/// Whether the host lets the project of window `w` run code: its root and every attached project trusted.
fn window_trusted(host: &ide_host::Host, w: &str) -> bool {
    host.require_trust(w).is_ok()
}

#[cfg(test)]
mod bottom_tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_bottom_panel_leaves_room_for_the_title_status_bar_and_editor() {
        assert_eq!(bottom_max(px(1200.)), px(900.));
        assert_eq!(bottom_max(px(500.)), px(500.) - metrics::titlebar() - metrics::statusbar() - px(160.));
        assert_eq!(bottom_max(px(100.)), px(80.));
    }
}
