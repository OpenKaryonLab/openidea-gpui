//! The Agent tool window (`features/agents`): the project's agent tasks, the conversation of the selected one as it
//! streams (replies, thoughts, tool calls, plans, permission requests), and a composer with file references, images,
//! and the session's skills and memory.

pub mod agents;
mod approvals;
mod ask;
pub mod attempts;
pub mod automations;
pub mod changes;
mod compose;
pub mod composer;
mod dropin;
pub mod export;
mod external;
mod font;
pub mod mcp;
pub mod mcp_catalog;
pub mod memory;
mod openfile;
pub mod organize;
pub mod outline;
mod pictures;
pub mod plugins;
pub mod preview;
pub mod providers;
pub mod recovery;
mod remember;
pub mod replies;
pub mod rows;
pub mod skills;
pub mod status;
pub mod strip;
pub mod tab;
mod tasklist;
pub mod timeline;
pub mod timing;
pub mod typed;
pub mod view;

use crate::backend::{Backend, BackendEvent};
use crate::theme::{self, metrics};
use base64::Engine as _;
use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    AgentAttentionReason, AgentEntry, AgentEvent, AgentImage, AgentMemoryCatalog, AgentMemoryOverrides,
    AgentPermissionOption, AgentPrompt, AgentProvider, AgentSkillState, AgentStatus, AgentSubagentStatus, AgentTask,
    AgentToolStatus, Isolation,
};
use ide_core::IpcPath;
use ide_core::settings::{AgentMemoryMode, AgentSkillMode};
use ide_host::ops;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

actions!(
    agent,
    [
        ShowAgent,
        NewTask,
        SendPrompt,
        FindInConversation,
        GoToTurn,
        TaskUp,
        TaskDown,
        OpenTask,
        RenameTask,
        DeleteTask,
        CompletionUp,
        CompletionDown,
        CompletionAccept,
        CompletionCancel,
        AcceptSuggestion,
        RecallPrevious,
        RecallNext,
        CycleEffort,
        FocusComposer,
        AgentSettings,
        ExportConversation
    ]
);

/// What the panel asks the workspace to do.
pub enum AgentPanelEvent {
    /// Open a file the conversation links to, at a 1-based line and column.
    OpenFile { path: PathBuf, line: Option<u32>, column: Option<u32> },
    /// Open a web link of the conversation.
    OpenUrl(String),
    /// A task finished, needs input or failed; `shown` when it is the task on screen.
    Attention { task: String, title: String, reason: AgentAttentionReason, shown: bool },
    /// The badge count or the running / waiting tasks changed.
    Counts,
    /// Open a read-only diff of two texts of `path`, with the names of their sides.
    OpenDiff { path: PathBuf, sides: (String, String), names: (String, String) },
    /// Show the task in an editor tab.
    OpenInEditor { task: String },
    /// Offer the turns of a conversation (their entries and first lines) to go to.
    PickTurn { panel: WeakEntity<AgentPanel>, task: String, turns: Vec<(usize, String)> },
    /// A task was deleted.
    Removed { task: String },
    /// Tasks found interrupted when the project opened, and those the recovery policy resumed.
    Recovered { interrupted: Vec<String>, resumed: Vec<String> },
    /// Run the agent's sign-in in a Terminal tab.
    SignIn { agent: String, name: String },
}

/// Longest tool output shown under a tool call.
const MAX_TOOL_OUTPUT: usize = 4000;

/// Tallest an image of a message is drawn.
const IMAGE_HEIGHT: f32 = 96.;

/// How a status reads in the task list (`statusLabel`).
pub fn status_label(task: &AgentTask) -> &'static str {
    if task.interrupted.is_some() {
        return "Interrupted";
    }
    match task.status {
        AgentStatus::Starting => "Starting",
        AgentStatus::Running => "Running",
        AgentStatus::NeedsInput => "Needs input",
        AgentStatus::Ready => "Ready",
        AgentStatus::Failed => "Failed",
        AgentStatus::Limited => "Usage limit",
        AgentStatus::Archived => "Archived",
    }
}

fn busy(task: &AgentTask) -> bool {
    matches!(task.status, AgentStatus::Starting | AgentStatus::Running | AgentStatus::NeedsInput)
}

/// Adds `text`, which follows the first `from` UTF-16 units of the message, to `shown` in place; the new UTF-16
/// length, or `None` when `shown` is too short to take it (the conversation is read again). `have` is the length
/// `shown` is known to have, which saves counting it again on every chunk.
pub fn grow(shown: &mut String, have: Option<usize>, from: u32, text: &str) -> Option<usize> {
    let have = have.unwrap_or_else(|| shown.encode_utf16().count());
    let (from, len) = (from as usize, text.encode_utf16().count());
    if have < from {
        return None;
    }
    if have >= from + len {
        return Some(have);
    }
    let skip = have - from;
    if skip == 0 {
        shown.push_str(text);
        return Some(have + len);
    }
    let tail: Vec<u16> = text.encode_utf16().skip(skip).collect();
    shown.push_str(&String::from_utf16_lossy(&tail));
    Some(shown.encode_utf16().count())
}

/// Adds `text` to the message (or tool output) at `index` of `entries`; its new UTF-16 length, or `None` when it
/// can't take it.
pub fn append(entries: &mut [AgentEntry], index: u32, from: u32, text: &str, have: Option<usize>) -> Option<usize> {
    match entries.get_mut(index as usize) {
        Some(AgentEntry::Agent { text: shown, .. } | AgentEntry::Thought { text: shown, .. }) => {
            grow(shown, have, from, text)
        }
        Some(AgentEntry::Tool { output, .. }) => {
            let present = output.is_some();
            let mut shown = output.take().unwrap_or_default();
            let grown = grow(&mut shown, have, from, text);
            if present || grown.is_some() {
                *output = Some(shown);
            }
            grown
        }
        _ => None,
    }
}

fn now_ms() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |d| d.as_millis() as f64)
}

/// An image of a message, drawn from its bytes.
fn image_element(image: &AgentImage) -> Option<Img> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(image.data.trim()).ok()?;
    let format = match image.media_type() {
        "image/png" => ImageFormat::Png,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/gif" => ImageFormat::Gif,
        "image/webp" => ImageFormat::Webp,
        _ => return None,
    };
    Some(img(Arc::new(Image::from_bytes(format, bytes))).h_full().object_fit(ObjectFit::Contain))
}

const HANDOFF_ICON: &str = "chevron-right";

/// A toolbar button showing `icon`, with tooltip `tip`.
fn icon_button(id: &'static str, icon: &'static str, tip: &'static str, cx: &App) -> Stateful<Div> {
    let p = theme::palette(cx);
    div()
        .id(id)
        .debug_selector(move || id.to_string())
        .size(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(metrics::control_radius())
        .cursor_pointer()
        .hover(|d| d.bg(p.toolbar_hover))
        .child(crate::icons::icon(icon, metrics::ICON, cx))
        .tooltip(theme::tooltip(tip.to_owned()))
}

/// Which list the header's picker shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picker {
    Providers,
    Skills,
    Memory,
    /// The values of setting `n` of [`AgentPanel::config_options`].
    Config(usize),
    /// The branch a worktree task starts from.
    Branch,
    /// The MCP servers of the session.
    Mcp,
    /// Send the draft later, or repeat it.
    Schedule,
}

/// The calls creating new tasks, the tasks there were before them, and what the new ones asked for so far.
#[derive(Default)]
struct Creating {
    calls: usize,
    known: HashSet<String>,
    early: Vec<(String, ide_agent::AgentAttentionReason)>,
}

pub struct AgentPanel {
    backend: Backend,
    /// Newest first.
    pub tasks: Vec<AgentTask>,
    pub providers: Vec<AgentProvider>,
    /// The agent new tasks start with.
    pub provider: Option<String>,
    pub selected: Option<String>,
    /// The conversations read so far, by task.
    pub entries: HashMap<String, Vec<AgentEntry>>,
    composer: Entity<TextareaState>,
    pub files: Vec<PathBuf>,
    /// Tasks whose conversation is held, the most recently shown last; the oldest beyond a few are dropped.
    held: Vec<String>,
    /// What the composer held for each task it was left on (`None`: the new task's), restored on return.
    composers: HashMap<Option<String>, ComposerDraft>,
    /// The window the panel was made in, to set the composer's text where no `Window` is at hand.
    window_handle: AnyWindowHandle,
    pub images: Vec<AgentImage>,
    pub error: Option<String>,
    pub picker: Option<Picker>,
    pub skills: Option<Vec<AgentSkillState>>,
    pub memory: Option<AgentMemoryCatalog>,
    /// Skill and memory choices for the next new task.
    new_skills: BTreeMap<String, AgentSkillMode>,
    new_memory: AgentMemoryOverrides,
    new_mcp: BTreeMap<String, bool>,
    /// The configured MCP servers and whether the IDE's own runs, for the composer's MCP picker.
    pub mcp_catalog: Option<(Vec<ide_agent::McpServer>, bool)>,
    /// The window's subscription to the project's agent events.
    subscriber: Option<String>,
    _events: Option<Task<()>>,
    focus: FocusHandle,
    /// The rows of the shown conversation: which task they are of and how many the list holds.
    scroller: Entity<MessageScrollerState>,
    rows: (Option<String>, usize),
    /// Entries of the shown task that changed since the list last measured them.
    dirty: Vec<usize>,
    /// Tool calls and thoughts opened to show everything, by task and entry.
    pub expanded: HashSet<(String, usize)>,
    /// The UTF-16 length of the streaming message or tool output at (task, entry), as last appended to.
    utf16_len: HashMap<(String, u32), usize>,
    /// When the last update of each task's conversation came.
    pub news: HashMap<String, f64>,
    /// Tasks whose conversation is being read, with the events that arrived meanwhile (replayed on top of it).
    loading: HashMap<String, Vec<AgentEvent>>,
    /// How many times the provider list was asked for: an answer to an earlier ask is stale.
    pub providers_asked: u64,
    /// Whether a path a reply mentions is a file, so it reads as a link.
    files_seen: HashMap<PathBuf, bool>,
    /// Links clicked in replies (the Markdown view's handler must be `Send`).
    links: UnboundedSender<String>,
    pub find: Option<Find>,
    _links: Task<()>,
    overlay: Entity<crate::prompt::Overlay>,
    /// The task list's filter.
    pub search: Entity<InputState>,
    pub show_archived: bool,
    /// Tasks marked unread by hand (the backend only knows replies not seen yet).
    pub marked_unread: HashSet<String>,
    /// The task list's keyboard row.
    pub cursor: Option<String>,
    /// The task whose context menu is open, and where.
    pub menu: Option<(String, Point<Pixels>)>,
    list_focus: FocusHandle,
    /// The shown task being marked read.
    marking: Option<String>,
    pub completion: Option<compose::Completion>,
    completion_seq: u64,
    /// The `@` search with no file so far, by its `completion_seq`: the index may still be filling.
    files_unfound: Option<u64>,
    /// New tasks being created: their events can come before the call that shows them returns.
    creating: Creating,
    /// Lets a UI test hold the answer to creating a task.
    #[cfg(feature = "test-support")]
    pub create_gate: Option<futures::channel::oneshot::Receiver<()>>,
    /// Lets a UI test hold a file search response while it edits the composer.
    #[cfg(feature = "test-support")]
    pub file_completion_gate: Option<(futures::channel::oneshot::Sender<()>, futures::channel::oneshot::Receiver<()>)>,
    /// The `/` commands of an agent (and task), read on the first `/`.
    commands: Option<(compose::CommandsKey, Vec<ide_agent::AgentCommand>)>,
    /// The model catalog of the agent new tasks start with, and the agent it was asked for.
    pub catalog: Option<ide_agent::AgentModelCatalog>,
    catalog_for: Option<String>,
    /// Settings chosen for the next new task, by option id.
    pub new_config: BTreeMap<String, String>,
    /// The project's remembered new-task settings are in place.
    restored: bool,
    pub isolation: Isolation,
    /// The branch a worktree task starts from; the current one when `None`.
    pub base: Option<String>,
    pub branches: Option<Vec<String>>,
    /// Messages sent from this composer, oldest first, and the one Up / Down recalled.
    pub sent: Vec<String>,
    recall: Option<usize>,
    /// The suggested message the composer shows in place of its hint.
    pub suggested: Option<String>,
    /// The `!` command running in each task.
    pub shell: HashMap<String, ide_core::RequestId>,
    /// Answers in progress on open question and form cards, by task and entry.
    drafts: HashMap<(String, usize), ask::Draft>,
    /// The message whose context menu is open, and where.
    pub message_menu: Option<(usize, Point<Pixels>)>,
    /// The file whose context menu is open, and where.
    pub file_menu: Option<(PathBuf, Point<Pixels>)>,
    /// Several background tasks are listed one by one rather than counted.
    pub background_open: bool,
    /// The parsed edit previews drawn so far, and those opened to show every line, by task, entry and diff.
    previews: HashMap<(String, usize, usize), std::rc::Rc<preview::Parsed>>,
    previews_open: HashSet<(String, usize, usize)>,
    /// The files the shown task changed since it started, listed above the composer, and which ask they answer.
    pub strip: Vec<ide_agent::AgentChange>,
    pub strip_open: bool,
    strip_asked: u64,
    /// The agent display settings in effect, and where their menu is open.
    pub display: ide_core::settings::AgentSettings,
    pub view_menu: Option<Point<Pixels>>,
    /// Thoughts folded while they stream, when the setting keeps those open.
    folded_live: HashSet<(String, usize)>,
    statusline: view::Statusline,
    /// Display settings being saved, the first one now.
    display_saves: std::collections::VecDeque<(&'static str, serde_json::Value)>,
    /// The editors whose active file the composer names, the file it last named, and the one the user took off.
    editors: Option<WeakEntity<crate::editor::EditorArea>>,
    _editors: Option<Subscription>,
    shown_file: Option<PathBuf>,
    removed_file: Option<openfile::Removed>,
    /// Pictures still being made small enough to send.
    preparing: usize,
    /// The search box of the model picker, for an agent that takes models it doesn't list.
    model_search: Option<typed::ModelSearch>,
    /// Points added to the conversation's text size.
    zoom: i32,
    /// The message just copied, shown with a check for a moment.
    copied: Option<usize>,
    _copied: Option<Task<()>>,
    /// The account's usage limits each agent last reported, by provider.
    pub limits: HashMap<String, Vec<ide_agent::AgentLimit>>,
    /// Repaints when the next usage limit resets, so an expired one does not stay on screen while nothing else moves.
    limits_reset: Option<Task<()>>,
    /// The context window breakdown, while open.
    pub context: Option<status::ContextDetails>,
    _ticker: Option<Task<()>>,
    /// The shown task's Changes view, while it replaces the conversation.
    pub changes: Option<changes::ChangesState>,
    /// The pinned request the agent waits for, and which one took the focus.
    permission_focus: FocusHandle,
    focused_permission: Option<(String, u32)>,
    permission_shown: Option<std::time::Instant>,
    /// Agent Settings, while open in place of the task list: its tab, and the pages read so far.
    pub settings: Option<mcp::SettingsTab>,
    pub agents: Option<agents::AgentsPage>,
    pub model_providers: Option<providers::ProvidersPage>,
    _agents_search: Option<Subscription>,
    /// Agent Settings › Skills, while it is open.
    pub skills_page: Option<skills::SkillsPage>,
    _skills_search: Option<Subscription>,
    /// Agent Settings › Memory, while it is open.
    pub memory_page: Option<memory::MemoryPage>,
    _memory_search: Option<Subscription>,
    pub plugins_page: Option<plugins::PluginsPage>,
    _plugins_search: Option<Subscription>,
    /// The project's automations, their runs and the session schedules, kept current by `AutomationsChanged`.
    pub automation_snapshot: Option<Result<ide_agent::AutomationSnapshot, String>>,
    /// How often they were read: only the answer to the last read is shown.
    pub automations_asked: u64,
    /// The Automations page, while open in place of the task list.
    pub automations_page: Option<automations::AutomationsPage>,
    _automation_events: Subscription,
    pub mcp: Option<mcp::McpPage>,
    pub rules: Option<approvals::Rules>,
    /// Import Sessions, while open in place of the task list.
    pub import: Option<external::ImportState>,
    pub review: Option<attempts::Review>,
    /// The one task an editor tab's panel shows.
    pinned: Option<String>,
    /// The task being resumed, the open recovery window menu, and the backend incarnation last reconciled.
    resuming: Option<String>,
    pub recovery_menu: Option<(String, Point<Pixels>)>,
    recovery_instance: Option<String>,
    _composer: Subscription,
    /// The badge count and (waiting, running) last reported.
    counts: (usize, (usize, usize)),
    _search: Subscription,
}

/// How many conversations stay in memory: the one shown and the last few shown before it. Another one is read again
/// from the host when it is selected.
const HELD_TRANSCRIPTS: usize = 6;

/// Takes the oldest tasks off `held` (most recent last) beyond `keep`, and returns them.
pub fn dropped_transcripts(held: &mut Vec<String>, keep: usize) -> Vec<String> {
    let over = held.len().saturating_sub(keep);
    held.drain(..over).collect()
}

/// The composer's content kept for a task while another one is shown.
#[derive(Default)]
struct ComposerDraft {
    text: String,
    files: Vec<PathBuf>,
    images: Vec<AgentImage>,
}

impl ComposerDraft {
    fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.files.is_empty() && self.images.is_empty()
    }
}

fn composer_text(composer: &Entity<TextareaState>, cx: &App) -> String {
    composer.read(cx).value().to_string()
}

/// Find in the conversation: the query, the entries it matches, and the one shown.
pub struct Find {
    pub input: Entity<InputState>,
    pub matches: Vec<usize>,
    pub at: usize,
    _subscription: Subscription,
}

impl EventEmitter<AgentPanelEvent> for AgentPanel {}

impl AgentPanel {
    pub fn new(
        backend: Backend,
        overlay: Entity<crate::prompt::Overlay>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search tasks"));
        let search_changed = cx.subscribe(&search, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.cursor = None;
                cx.notify();
            }
        });
        let composer = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10).placeholder(compose::HINT));
        let composer_changed = cx.subscribe(&composer, |this: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.composer_changed(cx);
            }
        });
        cx.on_release(|this: &mut Self, cx| {
            if let Some(subscriber) = this.subscriber.take() {
                this.backend
                    .call(cx, move |host, w| async move { ops::agent::agent_unsubscribe(&host, &w, subscriber) })
                    .detach();
            }
        })
        .detach();
        let automation_events =
            cx.subscribe(&backend.events.clone(), |this: &mut Self, _, event: &BackendEvent, cx| {
                if let BackendEvent::Ide(ide_core::event::IdeEvent::AutomationsChanged) = event {
                    this.load_automations(cx);
                }
                if let BackendEvent::Ide(ide_core::event::IdeEvent::TerminalExited { .. }) = event {
                    this.terminal_exited(cx);
                }
                if let BackendEvent::Ide(ide_core::event::IdeEvent::SettingsChanged { .. }) = event {
                    this.load_display(cx);
                }
                if let BackendEvent::Ide(ide_core::event::IdeEvent::IndexState { indexing: false, .. }) = event {
                    this.files_indexed(cx);
                }
            });
        let (links, mut clicked) = unbounded::<String>();
        let mut this = Self {
            display: view::display(&backend),
            backend,
            tasks: Vec::new(),
            providers: Vec::new(),
            provider: None,
            selected: None,
            entries: HashMap::new(),
            composer,
            files: Vec::new(),
            images: Vec::new(),
            composers: HashMap::new(),
            held: Vec::new(),
            window_handle: window.window_handle(),
            error: None,
            picker: None,
            skills: None,
            memory: None,
            new_skills: BTreeMap::new(),
            new_memory: AgentMemoryOverrides::default(),
            new_mcp: BTreeMap::new(),
            mcp_catalog: None,
            subscriber: None,
            _events: None,
            focus: cx.focus_handle(),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            rows: (None, 0),
            dirty: Vec::new(),
            expanded: HashSet::new(),
            files_seen: HashMap::new(),
            utf16_len: HashMap::new(),
            news: HashMap::new(),
            loading: HashMap::new(),
            providers_asked: 0,
            links,
            find: None,
            overlay,
            search,
            show_archived: false,
            marked_unread: HashSet::new(),
            cursor: None,
            menu: None,
            list_focus: cx.focus_handle(),
            marking: None,
            completion: None,
            completion_seq: 0,
            files_unfound: None,
            creating: Creating::default(),
            #[cfg(feature = "test-support")]
            create_gate: None,
            #[cfg(feature = "test-support")]
            file_completion_gate: None,
            commands: None,
            catalog: None,
            catalog_for: None,
            new_config: BTreeMap::new(),
            restored: false,
            isolation: Isolation::Local,
            base: None,
            branches: None,
            sent: Vec::new(),
            recall: None,
            suggested: None,
            shell: HashMap::new(),
            drafts: HashMap::new(),
            message_menu: None,
            file_menu: None,
            background_open: false,
            previews: HashMap::new(),
            previews_open: HashSet::new(),
            strip: Vec::new(),
            strip_open: false,
            strip_asked: 0,
            view_menu: None,
            folded_live: HashSet::new(),
            statusline: view::Statusline::default(),
            display_saves: Default::default(),
            editors: None,
            _editors: None,
            shown_file: None,
            removed_file: None,
            preparing: 0,
            model_search: None,
            zoom: 0,
            copied: None,
            _copied: None,
            limits: HashMap::new(),
            limits_reset: None,
            context: None,
            _ticker: None,
            changes: None,
            permission_focus: cx.focus_handle(),
            focused_permission: None,
            permission_shown: None,
            settings: None,
            agents: None,
            model_providers: None,
            _agents_search: None,
            skills_page: None,
            _skills_search: None,
            memory_page: None,
            _memory_search: None,
            plugins_page: None,
            _plugins_search: None,
            automation_snapshot: None,
            automations_asked: 0,
            automations_page: None,
            _automation_events: automation_events,
            mcp: None,
            rules: None,
            import: None,
            review: None,
            pinned: None,
            resuming: None,
            recovery_menu: None,
            recovery_instance: None,
            _composer: composer_changed,
            counts: (0, (0, 0)),
            _search: search_changed,
            _links: cx.spawn(async move |this, cx| {
                while let Some(url) = clicked.next().await {
                    if this.update(cx, |this, cx| this.open_link(&url, cx)).is_err() {
                        return;
                    }
                }
            }),
        };
        this.load_automations(cx);
        this
    }

    pub fn composer(&self) -> &Entity<TextareaState> {
        &self.composer
    }

    /// The task on screen.
    pub fn selected_task(&self) -> Option<&AgentTask> {
        self.selected.as_deref().and_then(|id| self.task(id))
    }

    pub fn task(&self, id: &str) -> Option<&AgentTask> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// Follows the agent tasks of the window's project, and reads which agents can run.
    pub fn attach(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pinned.is_none() {
            self.reset_project_state(window, cx);
        }
        let subscriber = match &self.pinned {
            Some(task) => format!("{}#{task}", self.backend.window),
            None => self.backend.window.to_string(),
        };
        let (tx, mut rx) = unbounded::<AgentEvent>();
        let sub = subscriber.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let channel = ops::Channel::new(move |event: AgentEvent| {
                tx.unbounded_send(event).ok();
            });
            ops::agent::agent_subscribe(&host, &w, channel, sub)
        });
        self.subscriber = Some(subscriber);
        self._events = Some(cx.spawn_in(window, async move |this, cx| {
            match task.await {
                Ok(tasks) => {
                    if this
                        .update(cx, |this, cx| {
                            this.tasks = tasks;
                            this.error = None;
                            if this.pinned.is_none() {
                                this.reconcile(cx);
                            }
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                Err(e) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(e.message);
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            }
            while let Some(event) = rx.next().await {
                let mut batch = vec![event];
                while let Ok(event) = rx.try_recv() {
                    batch.push(event);
                }
                if this
                    .update(cx, |this, cx| {
                        for event in batch {
                            this.apply(event, cx);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
        }));
        self.load_providers(cx);
    }

    /// The project became trusted: the provider query and the reconcile it failed before are asked again.
    pub fn project_trusted(&mut self, cx: &mut Context<Self>) {
        self.load_providers(cx);
        if self.pinned.is_none() {
            self.reconcile(cx);
        }
    }

    /// Forgets what belongs to the previous project when the window opens another folder.
    fn reset_project_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composers.clear();
        self.files.clear();
        self.images.clear();
        self.sent.clear();
        self.recall = None;
        self.composer.update(cx, |c, cx| c.set_value("", window, cx));
        self.import = None;
        self.review = None;
        self.tasks.clear();
        self.selected = None;
        self.cursor = None;
        self.entries.clear();
        self.loading.clear();
        self.utf16_len.clear();
        self.news.clear();
        self.drafts.clear();
        self.expanded.clear();
        self.previews.clear();
        self.previews_open.clear();
        self.folded_live.clear();
        self.files_seen.clear();
        self.marked_unread.clear();
        self.branches = None;
        self.base = None;
        self.new_config.clear();
        self.restored = false;
        self.find = None;
        self.changes = None;
        self.menu = None;
        self.message_menu = None;
        self.context = None;
        self.recovery_menu = None;
        self.picker = None;
        self.completion = None;
        self.shell.clear();
        self.rows = (None, 0);
    }

    pub fn load_providers(&mut self, cx: &mut Context<Self>) {
        self.providers_asked += 1;
        let asked = self.providers_asked;
        let task = self.backend.call(cx, |host, w| async move { ops::agent::agent_providers(&host, &w).await });
        cx.spawn(async move |this, cx| {
            if let Ok(providers) = task.await {
                this.update(cx, |this, cx| this.providers_answered(asked, providers, cx)).ok();
            }
        })
        .detach();
    }

    /// The answer to ask number `asked`; one that a later ask has overtaken is dropped, as it can lack an agent added
    /// since and would reset the agent picked for new tasks.
    pub fn providers_answered(&mut self, asked: u64, providers: Vec<AgentProvider>, cx: &mut Context<Self>) {
        if asked != self.providers_asked {
            return;
        }
        if self.provider.as_ref().is_none_or(|p| !providers.iter().any(|q| q.id == *p)) {
            self.provider = providers.iter().find(|p| p.installed).map(|p| p.id.clone());
        }
        self.providers = providers;
        self.restore_new_task(cx);
        self.load_accounts(cx);
        cx.notify();
    }

    fn apply(&mut self, event: AgentEvent, cx: &mut Context<Self>) {
        let of_task = match &event {
            AgentEvent::Entry { task, subagent: None, .. }
            | AgentEvent::Append { task, subagent: None, .. }
            | AgentEvent::ToolOutput { task, subagent: None, .. }
            | AgentEvent::Truncated { task, .. } => Some(task.clone()),
            _ => None,
        };
        let shown_changed = of_task.is_some() && of_task == self.selected;
        if let Some(task) = of_task.clone() {
            self.news.insert(task, now_ms());
        }
        if let Some(buffer) = of_task.and_then(|task| self.loading.get_mut(&task)) {
            buffer.push(event);
            return;
        }
        match event {
            AgentEvent::Task { task } => {
                let task = *task;
                if !task.unread && self.marking.as_deref() == Some(&task.id) {
                    self.marking = None;
                }
                let was_busy = self.task(&task.id).is_some_and(busy);
                if was_busy && !busy(&task) && self.changes.as_ref().is_some_and(|c| c.task == task.id) {
                    self.load_changes(cx);
                }
                if was_busy && !busy(&task) {
                    // A turn can create the files an earlier reply named: look for those again.
                    self.files_seen.retain(|_, file| *file);
                }
                let statusline = self.selected.as_deref() == Some(&task.id)
                    && self.task(&task.id).is_some_and(|before| Self::statusline_due(before, &task));
                let ended = was_busy && !busy(&task) && self.selected.as_deref() == Some(&task.id);
                match self.tasks.iter_mut().find(|t| t.id == task.id) {
                    Some(have) => *have = task,
                    None => self.tasks.push(task),
                }
                self.tasks.sort_by(|a, b| b.updated_ms.total_cmp(&a.updated_ms));
                if ended {
                    self.load_strip(cx);
                }
                if statusline {
                    self.refresh_statusline(cx);
                }
            }
            AgentEvent::Removed { id } => {
                if self.pinned.is_none() {
                    cx.emit(AgentPanelEvent::Removed { task: id.clone() });
                }
                self.tasks.retain(|t| t.id != id);
                self.composers.remove(&Some(id.clone()));
                self.held.retain(|t| *t != id);
                self.entries.remove(&id);
                self.loading.remove(&id);
                self.utf16_len.retain(|(t, _), _| *t != id);
                self.news.remove(&id);
                if self.selected.as_deref() == Some(&id) {
                    self.selected = None;
                }
            }
            AgentEvent::Truncated { task, length } => {
                self.utf16_len.retain(|(t, i), _| *t != task || *i < length);
                self.drafts.retain(|(t, i), _| *t != task || *i < length as usize);
                self.expanded.retain(|(t, i)| *t != task || *i < length as usize);
                self.previews_open.retain(|(t, i, _)| *t != task || *i < length as usize);
                if self.selected.as_deref() == Some(&task) {
                    self.find = None;
                    self.message_menu = None;
                }
                if let Some(entries) = self.entries.get_mut(&task) {
                    entries.truncate(length as usize);
                }
            }
            AgentEvent::Entry { task, subagent: None, index, entry } => {
                if self.selected.as_deref() == Some(&task) {
                    self.dirty.push(index as usize);
                }
                self.utf16_len.remove(&(task.clone(), index));
                let Some(entries) = self.entries.get_mut(&task) else { return };
                let index = index as usize;
                if index < entries.len() {
                    entries[index] = entry;
                } else if index == entries.len() {
                    entries.push(entry);
                } else {
                    self.load_entries(&task, cx);
                }
            }
            AgentEvent::Append { task, subagent: None, index, from, text }
            | AgentEvent::ToolOutput { task, subagent: None, index, from, text } => {
                if self.selected.as_deref() == Some(&task) {
                    self.dirty.push(index as usize);
                }
                let Some(entries) = self.entries.get_mut(&task) else { return };
                let key = (task.clone(), index);
                match append(entries, index, from, &text, self.utf16_len.get(&key).copied()) {
                    Some(len) => {
                        self.utf16_len.insert(key, len);
                    }
                    None => {
                        self.utf16_len.remove(&key);
                        self.load_entries(&task, cx);
                    }
                }
            }
            AgentEvent::Limits { provider, limits } => {
                self.limits.insert(provider, limits);
                let now = now_ms();
                let next = self.limits.values().flatten().filter_map(|l| l.resets_ms).filter(|at| *at > now);
                self.limits_reset = next.min_by(f64::total_cmp).map(|at| {
                    let wait = std::time::Duration::from_millis((at - now) as u64 + 1);
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(wait).await;
                        this.update(cx, |_, cx| cx.notify()).ok();
                    })
                });
                cx.notify();
            }
            AgentEvent::Providers => self.load_providers(cx),
            AgentEvent::ModelCatalog { catalog } => self.set_catalog(catalog, cx),
            AgentEvent::Attention { task, reason, .. } if self.pinned.is_none() => {
                if self.creating.calls > 0 && !self.creating.known.contains(&task) {
                    self.creating.early.push((task, reason));
                } else {
                    self.ask_attention(task, reason, cx);
                }
            }
            _ => {}
        }
        if shown_changed {
            self.refind(cx);
        }
        self.update_counts(cx);
    }

    fn load_entries(&mut self, task: &str, cx: &mut Context<Self>) {
        if self.loading.contains_key(task) {
            return;
        }
        let id = task.to_owned();
        self.loading.insert(id.clone(), Vec::new());
        let read = self.backend.call(cx, {
            let id = id.clone();
            move |host, w| async move { ops::agent::agent_entries(&host, &w, id, None).await }
        });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| {
                let Some(buffered) = this.loading.remove(&id) else { return };
                match result {
                    Ok(entries) => {
                        if this.selected.as_deref() == Some(&id) {
                            this.rows.0 = None;
                        }
                        this.utf16_len.retain(|(t, _), _| *t != id);
                        this.entries.insert(id, entries);
                        for event in buffered {
                            this.apply(event, cx);
                        }
                        this.refind(cx);
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Shows the conversation of `task` (`None`: the task list and a new task's composer).
    pub fn select(&mut self, task: Option<String>, cx: &mut Context<Self>) {
        if self.pinned.is_some() && task != self.pinned {
            return;
        }
        self.picker = None;
        let moved = self.selected != task;
        if moved {
            self.review = None;
            self.switch_composer(&task, cx);
            self.find = None;
            self.context = None;
            self.message_menu = None;
            self.file_menu = None;
            self.view_menu = None;
            self.background_open = false;
            self.changes = None;
            self.recovery_menu = None;
        }
        self.menu = None;
        if let Some(id) = &task {
            self.marked_unread.remove(id);
            self.cursor = Some(id.clone());
            if !self.entries.contains_key(id) {
                self.load_entries(id, cx);
            }
        }
        self.selected = task;
        if let Some(id) = &self.selected {
            self.held.retain(|t| t != id);
            self.held.push(id.clone());
            for gone in dropped_transcripts(&mut self.held, HELD_TRANSCRIPTS) {
                if !self.loading.contains_key(&gone) {
                    self.entries.remove(&gone);
                    self.utf16_len.retain(|(t, _), _| *t != gone);
                }
            }
        }
        if moved {
            self.strip = Vec::new();
            self.strip_open = false;
            self.load_strip(cx);
            self.refresh_statusline(cx);
        }
        self.rows.0 = None;
        self.update_counts(cx);
        cx.notify();
    }

    /// Shows `task` with `prompt` in its message field, for the user to read and send.
    pub fn open_with_prompt(&mut self, task: String, prompt: String, cx: &mut Context<Self>) {
        // Leaving and coming back lets `switch_composer` put the text in, whichever task is shown.
        if self.selected.as_ref() == Some(&task) {
            self.select(None, cx);
        }
        self.composers.entry(Some(task.clone())).or_default().text = prompt;
        self.select(Some(task), cx);
    }

    /// Keeps what the composer holds for the task left, and puts back what it held for `next`: a draft, its file
    /// references and images never go to another task.
    fn switch_composer(&mut self, next: &Option<String>, cx: &mut Context<Self>) {
        let leaving = ComposerDraft {
            text: composer_text(&self.composer, cx),
            files: std::mem::take(&mut self.files),
            images: std::mem::take(&mut self.images),
        };
        if leaving.is_empty() {
            self.composers.remove(&self.selected);
        } else {
            self.composers.insert(self.selected.clone(), leaving);
        }
        let back = self.composers.remove(next).unwrap_or_default();
        self.files = back.files;
        self.images = back.images;
        self.completion = None;
        let composer = self.composer.clone();
        if back.text != composer_text(&composer, cx) {
            let (handle, text) = (self.window_handle, back.text);
            cx.defer(move |cx| {
                handle.update(cx, |_, window, cx| composer.update(cx, |c, cx| c.set_value(text, window, cx))).ok();
            });
        }
    }

    /// A reply on the task on screen is seen: only a drawn panel calls this.
    fn mark_shown_read(&mut self, cx: &mut Context<Self>) {
        let Some(task) = self.selected.as_deref().and_then(|id| self.task(id)) else { return };
        if !task.unread {
            if self.marking.as_deref() == Some(&task.id) {
                self.marking = None;
            }
            return;
        }
        if self.marking.as_deref() == Some(&task.id) {
            return;
        }
        let id = task.id.clone();
        self.marking = Some(id.clone());
        self.backend.call(cx, move |host, w| async move { ops::agent::agent_mark_read(&host, &w, id).await }).detach();
    }

    /// The folder the shown task works in, which its replies' relative paths are in.
    fn cwd(&self) -> Option<PathBuf> {
        self.selected.as_deref().and_then(|id| self.task(id)).map(|t| t.cwd.0.clone())
    }

    /// Whether `path` is a file (cached: replies are drawn again as they stream).
    fn is_file(&mut self, path: PathBuf) -> bool {
        *self.files_seen.entry(path).or_insert_with_key(|p| p.is_file())
    }

    /// `text` with its references to files inside the task folder made links, as the conversation draws it.
    fn linked(&mut self, text: &str) -> String {
        let cwd = self.cwd().unwrap_or_default();
        timeline::linkify(text, &mut |rel| within(&cwd, rel).is_some_and(|path| self.is_file(path)))
    }

    /// Follows a link of a reply: a file of the project opens in the editor, a web link in the browser.
    pub fn open_link(&mut self, url: &str, cx: &mut Context<Self>) {
        match timeline::parse_file_link(url) {
            Some((path, line, column)) => {
                let cwd = self.cwd().unwrap_or_default();
                let Some(path) = within(&cwd, &path) else { return };
                if let (Ok(real), Ok(root)) = (path.canonicalize(), cwd.canonicalize())
                    && !real.starts_with(root)
                {
                    return;
                }
                cx.emit(AgentPanelEvent::OpenFile { path, line, column });
            }
            None if url.starts_with("http://") || url.starts_with("https://") => {
                cx.emit(AgentPanelEvent::OpenUrl(url.to_owned()))
            }
            None => {}
        }
    }

    /// Shows the full output of a tool call or a whole thought, or folds it again.
    pub fn toggle_expanded(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        if !self.expanded.remove(&(task.clone(), index)) {
            self.expanded.insert((task, index));
        }
        self.dirty.push(index);
        cx.notify();
    }

    /// Stops subagent `subagent` of the shown task.
    pub fn stop_subagent(&mut self, subagent: String, cx: &mut Context<Self>) {
        let Some(task) = self.selected.clone() else { return };
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_cancel(&host, &w, task, Some(subagent)) });
        self.after(call, |_, _, _| {}, cx);
    }

    /// The list of the shown conversation's rows.
    pub fn scroller(&self) -> &Entity<MessageScrollerState> {
        &self.scroller
    }

    /// Reply `index` of the shown task as the conversation draws it: Markdown with its file references made links.
    pub fn reply_markdown(&mut self, index: usize) -> Option<String> {
        let entry = self.selected.as_ref().and_then(|id| self.entries.get(id)?.get(index).cloned())?;
        let (AgentEntry::Agent { text, .. } | AgentEntry::Message { text, .. }) = entry else { return None };
        Some(self.linked(&text))
    }

    /// Brings the list of rows in line with the shown conversation: a new task starts at its end, new entries are
    /// added, changed ones measured again.
    fn sync_rows(&mut self, cx: &mut Context<Self>) {
        let len = self.selected.as_ref().and_then(|id| self.entries.get(id)).map_or(0, Vec::len);
        let dirty = std::mem::take(&mut self.dirty);
        let (shown, count) = self.rows.clone();
        self.scroller.update(cx, |s, cx| {
            if shown != self.selected || len < count {
                s.reset(len, cx);
                return;
            }
            if len > count {
                s.append(len - count, cx);
            }
            for i in dirty.into_iter().filter(|i| *i < count) {
                s.remeasure_items(i..i + 1, cx);
            }
        });
        self.rows = (self.selected.clone(), len);
    }

    /// Opens the find bar of the conversation, or moves focus back into it.
    pub fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected.is_none() {
            return;
        }
        if self.find.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find in conversation"));
            let subscription = cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::Change => this.search(cx),
                InputEvent::PressEnter { shift, .. } => this.step_find(!*shift, cx),
                _ => {}
            });
            self.find = Some(Find { input, matches: Vec::new(), at: 0, _subscription: subscription });
        }
        if let Some(find) = &self.find {
            find.input.update(cx, |i, cx| i.focus(window, cx));
        }
        cx.notify();
    }

    pub fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.find.take().is_some() {
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// Finds the query in the shown conversation and shows the first match.
    pub fn search(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value().to_string();
        let entries = self.selected.as_ref().and_then(|id| self.entries.get(id));
        find.matches = entries.map(|e| timeline::find_matches(e, &query)).unwrap_or_default();
        find.at = 0;
        self.show_match(cx);
    }

    /// Searches again after the shown conversation changed, staying on the entry shown when it still matches; Enter
    /// then never steps to an entry that is gone.
    fn refind(&mut self, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let query = find.input.read(cx).value().to_string();
        let entries = self.selected.as_ref().and_then(|id| self.entries.get(id));
        let matches = entries.map(|e| timeline::find_matches(e, &query)).unwrap_or_default();
        if matches == find.matches {
            return;
        }
        let shown = find.matches.get(find.at).copied();
        find.at = shown.and_then(|i| matches.iter().position(|m| *m == i)).unwrap_or(0);
        find.matches = matches;
        cx.notify();
    }

    /// Shows the next (or previous) match, wrapping around.
    pub fn step_find(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(find) = &mut self.find else { return };
        let n = find.matches.len();
        if n == 0 {
            return;
        }
        find.at = if forward { (find.at + 1) % n } else { (find.at + n - 1) % n };
        self.show_match(cx);
    }

    fn show_match(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.find.as_ref().and_then(|f| f.matches.get(f.at).copied()) else {
            cx.notify();
            return;
        };
        self.sync_rows(cx);
        self.scroller.update(cx, |s, cx| {
            s.scroll_to_item(at, cx);
        });
        cx.notify();
    }

    /// Sends the composer's message: to the selected task, or as a new task.
    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pinned.is_some() && self.selected_task().is_none() {
            return;
        }
        // The message waits for its pictures.
        if self.preparing > 0 {
            return;
        }
        let raw = self.composer.read(cx).value().to_string();
        let text = raw.trim().to_owned();
        if text.is_empty() && self.files.is_empty() && self.images.is_empty() {
            return;
        }
        self.completion = None;
        self.recall = None;
        if !text.is_empty() && self.sent.last() != Some(&text) {
            self.sent.push(text.clone());
        }
        if self.files.is_empty() && self.images.is_empty() && self.run_schedule_command(&text, window, cx) {
            self.error = None;
            cx.notify();
            return;
        }
        if self.files.is_empty()
            && self.images.is_empty()
            && let Some(command) = composer::shell_command(&raw)
        {
            self.error = None;
            self.run_shell(command.to_owned(), cx);
            self.composer.update(cx, |c, cx| c.set_value("", window, cx));
            cx.notify();
            return;
        }
        let prompt = AgentPrompt {
            text,
            files: self.files.iter().map(|p| IpcPath(p.clone())).collect(),
            images: self.images.clone(),
            editor: self.open_file_context(cx),
        };
        self.open_file_sent();
        self.error = None;
        match self.selected.clone() {
            Some(task) => {
                let send = self.backend.call_trusted(cx, move |host, w| async move {
                    ops::agent::agent_prompt(&host, &w, task, prompt, false).await
                });
                self.after(send, |_, _, _| {}, cx);
            }
            None => {
                let Some(provider) = self.provider.clone() else {
                    self.error = Some("No agent is installed. Set one up in Agent Settings \u{203a} Agents.".into());
                    cx.notify();
                    return;
                };
                let project = match self.backend.host.project(&self.backend.window) {
                    Ok(project) => Arc::downgrade(&project),
                    Err(e) => {
                        self.error = Some(e.message);
                        cx.notify();
                        return;
                    }
                };
                let expected = project.clone();
                let draft = ComposerDraft { text: raw, files: self.files.clone(), images: self.images.clone() };
                let request = self.new_task_request(prompt, provider.clone(), false);
                let create = self
                    .backend
                    .call_trusted(cx, move |host, w| async move { ops::agent::agent_create(&host, &w, request).await });
                #[cfg(feature = "test-support")]
                let create = match self.create_gate.take() {
                    Some(release) => cx.spawn(async move |_, _| {
                        let result = create.await;
                        release.await.ok();
                        result
                    }),
                    None => create,
                };
                if self.creating.calls == 0 {
                    self.creating.known = self.tasks.iter().map(|t| t.id.clone()).collect();
                }
                self.creating.calls += 1;
                self.after_or(
                    create,
                    move |this, task: AgentTask, _, cx| {
                        if !this.same_project(&expected) {
                            return this.created(cx);
                        }
                        this.new_task_created();
                        let id = task.id.clone();
                        if this.task(&id).is_none() {
                            this.tasks.insert(0, task);
                        }
                        this.select(Some(id.clone()), cx);
                        this.created(cx);
                    },
                    move |this, window, cx| {
                        this.created(cx);
                        if !this.same_project(&project) {
                            return;
                        }
                        // Keep a failed submission with the new-task draft. Never merge its
                        // attachments into another task or a new message typed in the meantime.
                        if this.selected.is_some() {
                            this.composers.entry(None).or_insert(draft);
                        } else if this.composer.read(cx).value().is_empty()
                            && this.files.is_empty()
                            && this.images.is_empty()
                        {
                            this.composer.update(cx, |c, cx| c.set_value(draft.text, window, cx));
                            this.files = draft.files;
                            this.images = draft.images;
                        }
                    },
                    window,
                    cx,
                );
            }
        }
        self.composer.update(cx, |c, cx| c.set_value("", window, cx));
        self.files.clear();
        self.images.clear();
        cx.notify();
    }

    /// A new task was created, or could not be: what the new tasks asked for meanwhile is told now.
    fn created(&mut self, cx: &mut Context<Self>) {
        self.creating.calls -= 1;
        if self.creating.calls == 0 {
            for (task, reason) in std::mem::take(&mut self.creating).early {
                self.ask_attention(task, reason, cx);
            }
        }
    }

    fn ask_attention(&self, task: String, reason: ide_agent::AgentAttentionReason, cx: &mut Context<Self>) {
        if let Some(title) = self.task(&task).map(|t| t.title.clone()) {
            let shown = self.selected.as_deref() == Some(&task);
            cx.emit(AgentPanelEvent::Attention { task, title, reason, shown });
        }
    }

    /// Runs `then` with the call's result, or shows its error.
    fn after<T: 'static>(
        &mut self,
        call: Task<ide_core::IdeResult<T>>,
        then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(value) => then(this, value, cx),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs `then` with the call's result; on an error shows it and runs `failed`.
    fn after_or<T: 'static>(
        &mut self,
        call: Task<ide_core::IdeResult<T>>,
        then: impl FnOnce(&mut Self, T, &mut Window, &mut Context<Self>) + 'static,
        failed: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(value) => then(this, value, window, cx),
                    Err(e) => {
                        this.error = Some(e.message);
                        failed(this, window, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Answers permission request `permission` of `task` with `option` (`None` cancels it).
    pub fn respond(&mut self, task: &str, permission: u32, option: Option<String>, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            ops::agent::agent_respond(&host, &w, task, permission, option)
        });
        self.after(call, |_, _, _| {}, cx);
    }

    /// Stops the selected task's turn.
    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(task) = self.selected.clone() {
            self.stop_task(&task, cx);
        }
    }

    /// Cancels the turn `task` runs.
    pub fn stop_task(&mut self, task: &str, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self.backend.call(cx, move |host, w| async move { ops::agent::agent_cancel(&host, &w, task, None) });
        self.after(call, |_, _, _| {}, cx);
    }

    pub fn archive(&mut self, task: &str, cx: &mut Context<Self>) {
        let task = task.to_owned();
        let call = self.backend.call(cx, move |host, w| async move { ops::agent::agent_archive(&host, &w, task) });
        self.after(call, |this, _, cx| this.select(None, cx), cx);
    }

    fn same_project(&self, expected: &std::sync::Weak<ide_host::Project>) -> bool {
        self.backend.host.project(&self.backend.window).is_ok_and(|p| expected.ptr_eq(&Arc::downgrade(&p)))
    }

    fn pick_attachments(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(project) = self.backend.host.project(&self.backend.window) else { return };
        let expected = Arc::downgrade(&project);
        let task = self.selected.clone();
        let provider = self.provider.clone();
        // Where a chooser picks files or folders but not both (Linux portals, Windows), Folder… asks for folders.
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder || cx.can_select_mixed_files_and_dirs(),
            multiple: true,
            prompt: Some("Attach".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                this.update(cx, |this, cx| {
                    if this.selected == task
                        && (task.is_some() || this.provider == provider)
                        && this.same_project(&expected)
                        && expected.upgrade().is_some_and(|p| p.is_trusted())
                    {
                        this.attach_paths(paths, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// Opens (or closes) a picker, reading its list.
    pub fn toggle_picker(&mut self, picker: Picker, cx: &mut Context<Self>) {
        if self.picker == Some(picker) {
            self.picker = None;
            cx.notify();
            return;
        }
        self.picker = Some(picker);
        match picker {
            Picker::Providers => self.load_providers(cx),
            Picker::Config(_) | Picker::Branch => {}
            Picker::Mcp => self.load_mcp(cx),
            Picker::Schedule => {}
            Picker::Skills => {
                let call =
                    self.backend.call(cx, |host, w| async move { ops::agent::agent_skills_list(&host, &w).await });
                self.after(
                    call,
                    |this, skills, cx| {
                        this.skills = Some(skills);
                        cx.notify();
                    },
                    cx,
                );
            }
            Picker::Memory => {
                let call =
                    self.backend.call(cx, |host, w| async move { ops::agent::agent_memory_list(&host, &w).await });
                self.after(
                    call,
                    |this, memory, cx| {
                        this.memory = Some(memory);
                        cx.notify();
                    },
                    cx,
                );
            }
        }
        cx.notify();
    }

    /// The skill modes of the selected task, or of the next new task.
    pub fn skill_overrides(&self) -> BTreeMap<String, AgentSkillMode> {
        match self.selected.as_deref().and_then(|id| self.task(id)) {
            Some(task) => task.skill_overrides.clone(),
            None => self.new_skills.clone(),
        }
    }

    pub fn memory_overrides(&self) -> AgentMemoryOverrides {
        match self.selected.as_deref().and_then(|id| self.task(id)) {
            Some(task) => task.memory_overrides.as_deref().cloned().unwrap_or_default(),
            None => self.new_memory.clone(),
        }
    }

    /// Turns a skill off for the session, or back on in the mode its settings give it.
    pub fn toggle_skill(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(state) = self.skills.iter().flatten().find(|s| s.skill.name == name).cloned() else { return };
        let current = self.skill_overrides();
        let (mode, _, locked) = skills::session_mode(&state, &current);
        if locked {
            return;
        }
        let overrides = skills::next_skill_overrides(&current, name, state.mode, mode == AgentSkillMode::Off);
        self.set_skill_overrides(overrides, cx);
    }

    /// Sets the session's skill overrides: on the selected task, or for the next new task.
    pub fn set_skill_overrides(&mut self, overrides: BTreeMap<String, AgentSkillMode>, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(task) => {
                let call = self.backend.call(cx, move |host, w| async move {
                    ops::agent::agent_set_skill_overrides(&host, &w, task, overrides)
                });
                self.after(call, |this, task, cx| this.apply(AgentEvent::Task { task: Box::new(task) }, cx), cx);
            }
            None => self.new_skills = overrides,
        }
        cx.notify();
    }

    /// Leaves a memory entry out of the session, or puts it back.
    pub fn toggle_memory(&mut self, id: &str, cx: &mut Context<Self>) {
        let base = self.memory.iter().flat_map(|m| &m.entries).find(|e| e.entry.id == id).map(|e| e.mode);
        let mut overrides = self.memory_overrides();
        let now = overrides.entries.get(id).copied().or(base).unwrap_or_default();
        let next = if now == AgentMemoryMode::Off { AgentMemoryMode::Auto } else { AgentMemoryMode::Off };
        overrides.entries.insert(id.to_owned(), next);
        match self.selected.clone() {
            Some(task) => {
                let call = self.backend.call(cx, move |host, w| async move {
                    ops::agent::agent_set_memory_overrides(&host, &w, task, overrides)
                });
                self.after(call, |this, task, cx| this.apply(AgentEvent::Task { task: Box::new(task) }, cx), cx);
            }
            None => self.new_memory = overrides,
        }
        cx.notify();
    }

    fn picker_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let row = |id: String, label: String, detail: String, on: bool| {
            let selector = id.clone();
            div()
                .id(SharedString::from(id))
                .debug_selector(move || selector)
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(metrics::control_radius())
                .cursor_pointer()
                .hover(|d| d.bg(p.hover))
                .child(div().w(px(14.)).flex_none().child(if on { "\u{2713}" } else { "" }))
                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(label))
                .child(div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(detail))
        };
        match self.picker {
            Some(Picker::Providers) => self
                .providers
                .iter()
                .map(|provider| {
                    let id = provider.id.clone();
                    let detail = if provider.installed { "" } else { "not installed" };
                    row(
                        format!("agent-provider-{}", provider.id),
                        provider.name.clone(),
                        detail.into(),
                        self.provider.as_deref() == Some(&provider.id),
                    )
                    .when(provider.installed, |d| {
                        d.on_click(cx.listener(move |this, _, _, cx| {
                            if this.import.is_some() {
                                this.load_history(Some(id.clone()), cx);
                            }
                            this.picker = None;
                            this.choose_provider(&id, cx);
                        }))
                    })
                    .when(!provider.installed, |d| d.opacity(0.5))
                    .into_any_element()
                })
                .collect(),
            Some(Picker::Skills) => match &self.skills {
                None => vec![div().px_2().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
                Some(skills) if skills.is_empty() => {
                    vec![div().px_2().text_color(p.fg_muted).child("No skills found").into_any_element()]
                }
                Some(skills) => {
                    let overrides = self.skill_overrides();
                    let mut rows = Vec::new();
                    for &(source, label, paths) in &skills::GROUPS {
                        let items: Vec<&AgentSkillState> = skills.iter().filter(|s| s.skill.source == source).collect();
                        if items.is_empty() {
                            continue;
                        }
                        rows.push(
                            div()
                                .px_2()
                                .pt_1()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child(label)
                                .id(SharedString::from(format!("agent-skill-group-{label}-{paths}")))
                                .tooltip(theme::tooltip(paths.to_owned()))
                                .into_any_element(),
                        );
                        rows.extend(items.into_iter().map(|s| {
                            let (mode, overridden, locked) = skills::session_mode(s, &overrides);
                            let name = s.skill.name.clone();
                            let mut detail = match mode {
                                AgentSkillMode::Auto => "Auto",
                                AgentSkillMode::SlashOnly => "/Slash",
                                AgentSkillMode::Off => "",
                            }
                            .to_owned();
                            if overridden {
                                detail =
                                    if detail.is_empty() { "Session".into() } else { format!("{detail} · Session") };
                            }
                            if locked {
                                detail = "Untrusted".into();
                            }
                            row(format!("agent-skill-{name}"), name.clone(), detail, mode != AgentSkillMode::Off)
                                .when(locked, |d| d.opacity(0.5))
                                .when(!locked, |d| {
                                    d.on_click(cx.listener(move |this, _, _, cx| this.toggle_skill(&name, cx)))
                                })
                                .into_any_element()
                        }));
                    }
                    if !overrides.is_empty() {
                        rows.push(
                            row("agent-skill-reset".into(), "Reset to Settings".into(), String::new(), false)
                                .on_click(cx.listener(|this, _, _, cx| this.set_skill_overrides(BTreeMap::new(), cx)))
                                .into_any_element(),
                        );
                    }
                    rows.push(
                        row("agent-skill-settings".into(), "Skills\u{2026}".into(), String::new(), false)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.picker = None;
                                this.open_settings(mcp::SettingsTab::Skills, window, cx);
                            }))
                            .into_any_element(),
                    );
                    rows
                }
            },
            Some(Picker::Memory) => match &self.memory {
                None => vec![div().px_2().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
                Some(m) if m.entries.is_empty() => {
                    vec![
                        div().px_2().text_color(p.fg_muted).child("No memory or instructions found").into_any_element(),
                    ]
                }
                Some(m) => {
                    let overrides = self.memory_overrides();
                    m.entries
                        .iter()
                        .map(|e| {
                            let mode = overrides.entries.get(&e.entry.id).copied().unwrap_or(e.mode);
                            let id = e.entry.id.clone();
                            let detail = match mode {
                                AgentMemoryMode::Auto => "Auto",
                                AgentMemoryMode::Always => "Always",
                                AgentMemoryMode::Off => "Off",
                            };
                            row(
                                format!("agent-memory-{}", e.entry.title),
                                e.entry.title.clone(),
                                detail.into(),
                                mode != AgentMemoryMode::Off,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_memory(&id, cx)))
                            .into_any_element()
                        })
                        .chain(std::iter::once(
                            row("agent-memory-settings".into(), "Memory\u{2026}".into(), String::new(), false)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.picker = None;
                                    this.open_settings(mcp::SettingsTab::Memory, window, cx);
                                }))
                                .into_any_element(),
                        ))
                        .collect()
                }
            },
            Some(Picker::Config(n)) => match self.config_options().get(n) {
                None => Vec::new(),
                Some(option) if self.takes_typed_model() => {
                    let kept = self.typed_models().unwrap_or_default();
                    let (found, typed) = typed::matches(&option.values, &self.model_query(cx));
                    let mut rows: Vec<AnyElement> =
                        found
                            .into_iter()
                            .map(|v| {
                                let (id, value) = (option.id.clone(), v.value.clone());
                                let current = option.current.as_deref() == Some(v.value.as_str());
                                let removable = !current && kept.contains(&v.value);
                                let forget = v.value.clone();
                                row(
                                    format!("agent-config-value-{}", v.value),
                                    v.name.clone(),
                                    v.description.clone().unwrap_or_default(),
                                    current,
                                )
                                .when(removable, |d| {
                                    let selector = format!("agent-model-remove-{forget}");
                                    d.child(
                                        Button::new(SharedString::from(selector.clone()))
                                            .debug_selector(move || selector)
                                            .xsmall()
                                            .ghost()
                                            .child(crate::icons::icon("close", metrics::fs_small(), cx))
                                            .tooltip("Remove model")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.forget_model(&forget, cx)
                                            })),
                                    )
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.choose_model(&id, value.clone(), window, cx)
                                }))
                                .into_any_element()
                            })
                            .collect();
                    if let Some(typed) = typed {
                        let id = option.id.clone();
                        let label = crate::locale::message("Use \"{id}\"", "id", &typed);
                        rows.push(
                            row("agent-model-use".into(), label, String::new(), false)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.choose_model(&id, typed.clone(), window, cx)
                                }))
                                .into_any_element(),
                        );
                    } else if rows.is_empty() {
                        rows.push(
                            div()
                                .px_2()
                                .text_color(p.fg_muted)
                                .child("No models reported by this agent.")
                                .into_any_element(),
                        );
                    }
                    rows
                }
                Some(option) => option
                    .values
                    .iter()
                    .map(|v| {
                        let (id, value) = (option.id.clone(), v.value.clone());
                        row(
                            format!("agent-config-value-{}", v.value),
                            v.name.clone(),
                            v.description.clone().unwrap_or_default(),
                            option.current.as_deref() == Some(v.value.as_str()),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_config(&id, value.clone(), cx)))
                        .into_any_element()
                    })
                    .collect(),
            },
            Some(Picker::Mcp) => self.mcp_picker_rows(cx),
            Some(Picker::Schedule) => self.schedule_picker_rows(cx),
            Some(Picker::Branch) => {
                let current = self.base.clone().or_else(|| self.branches.as_ref().and_then(|b| b.first().cloned()));
                self.branches
                    .iter()
                    .flatten()
                    .map(|b| {
                        let name = b.clone();
                        row(format!("agent-branch-{b}"), b.clone(), String::new(), current.as_ref() == Some(b))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.base = Some(name.clone());
                                this.picker = None;
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect()
            }
            None => Vec::new(),
        }
    }

    /// Row `index` of the shown conversation, marked when a find matches it.
    fn row(&mut self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(task) = self.selected.clone() else { return div().into_any_element() };
        let Some(entry) = self.entries.get(&task).and_then(|e| e.get(index)).cloned() else {
            return div().into_any_element();
        };
        let p = *theme::palette(cx);
        let (matched, current) = match &self.find {
            Some(f) => (f.matches.contains(&index), f.matches.get(f.at) == Some(&index)),
            None => (false, false),
        };
        let view = self.entry_view(&task, index, &entry, cx);
        div()
            .id(("agent-row", index))
            .group("agent-row")
            .relative()
            .border_l_2()
            .border_color(if current { p.accent } else { transparent_black() })
            .when(matched, |d| d.bg(p.feedback_info))
            .children(self.time_divider(&task, index, cx))
            .child(view)
            .children(self.message_toolbar(index, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| this.open_message_menu(index, e.position, cx)),
            )
            .into_any_element()
    }

    fn entry_view(&mut self, task: &str, index: usize, entry: &AgentEntry, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let small = |text: String, color: Hsla| div().text_size(metrics::fs_small()).text_color(color).child(text);
        let selector = format!("agent-entry-{index}");
        let base = div().id(SharedString::from(selector.clone())).debug_selector(move || selector).px_3().py_1();
        let expanded = self.expanded.contains(&(task.to_owned(), index));
        let now = now_ms();
        match entry {
            AgentEntry::User { recovery: Some(reason), turn_summary, .. } => base
                .child(self.recovery_divider(*reason, cx))
                .children(turn_summary.map(|s| self.turn_summary(index, s, cx)))
                .into_any_element(),
            AgentEntry::User { text, attachments, images, turn_summary, .. } => base
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded(metrics::control_radius())
                        .bg(p.selected)
                        .text_color(p.fg_strong)
                        .child(self.chat_text(div()).child(text.clone()))
                        .children(attachments.iter().map(|a| {
                            let name = Path::new(a).file_name().map_or(a.clone(), |n| n.to_string_lossy().into_owned());
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .child(crate::icons::icon(crate::icons::file_icon_name(&name), px(14.), cx))
                                .child(small(a.clone(), p.fg_secondary))
                        }))
                        .when(!images.is_empty(), |d| {
                            d.child(div().flex().flex_row().flex_wrap().gap_1().children(
                                images.iter().enumerate().map(|(i, image)| {
                                    let selector = format!("agent-image-{index}-{i}");
                                    div()
                                        .id(SharedString::from(selector.clone()))
                                        .debug_selector(move || selector)
                                        .h(px(IMAGE_HEIGHT))
                                        .max_w(px(IMAGE_HEIGHT * 2.))
                                        .rounded(metrics::control_radius())
                                        .overflow_hidden()
                                        .children(image_element(image))
                                }),
                            ))
                        }),
                )
                .children(turn_summary.map(|s| self.turn_summary(index, s, cx)))
                .into_any_element(),
            AgentEntry::Agent { text, .. } | AgentEntry::Message { text, .. } => {
                let markdown = self.linked(text);
                let links = self.links.clone();
                base.text_color(p.fg)
                    .child(
                        self.chat_text(div()).child(
                            TextView::markdown(SharedString::from(format!("agent-md-{task}-{index}")), markdown)
                                .style(self.reply_style())
                                .selectable(true)
                                .on_link_click(move |url, _, _, _| {
                                    links.unbounded_send(url.to_string()).ok();
                                }),
                        ),
                    )
                    .into_any_element()
            }
            AgentEntry::Thought { text, .. } => {
                let last = self.entries.get(task).is_some_and(|e| e.len() == index + 1);
                let live = last && self.task(task).is_some_and(busy);
                let expanded = self.thought_open(task, index, live);
                let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().to_owned();
                let more = text.trim().lines().count() > 1;
                let toggle = format!("agent-thought-{index}");
                base.child(
                    div()
                        .id(SharedString::from(toggle.clone()))
                        .debug_selector(move || toggle)
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_1()
                        .cursor_pointer()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(crate::icons::icon(if expanded { "chevron-down" } else { "chevron-right" }, px(12.), cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .italic()
                                .map(|d| if expanded { d.child(text.clone()) } else { d.truncate().child(first) }),
                        )
                        .when(more, |d| d.child(div().flex_none().child(if expanded { "Less" } else { "More" })))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_thought(index, live, cx))),
                )
                .into_any_element()
            }
            AgentEntry::Tool { compaction: Some(c), status, output, started_ms, ended_ms, .. } => base
                .child(self.compaction_row(
                    index,
                    (*status, c),
                    (*started_ms, *ended_ms),
                    output.as_deref(),
                    expanded,
                    cx,
                ))
                .into_any_element(),
            AgentEntry::Tool { title, kind, status, output, diffs, started_ms, ended_ms, command, .. } => {
                let (mark, color) = match status {
                    AgentToolStatus::Pending => ("\u{25cb}", p.fg_muted),
                    AgentToolStatus::Running => ("\u{25d4}", p.accent),
                    AgentToolStatus::Completed => ("\u{2713}", p.success),
                    AgentToolStatus::Failed => ("\u{2715}", p.danger),
                };
                let took = started_ms.map(|s| timeline::elapsed(ended_ms.unwrap_or(now) - s));
                let times = timing::step_times(*started_ms, *ended_ms);
                let expanded = expanded != self.display.expand_tool_output;
                let output = output.as_deref().filter(|o| !o.trim().is_empty()).map(|o| {
                    let cut = o.char_indices().nth(MAX_TOOL_OUTPUT).map_or(o.len(), |(i, _)| i);
                    (o[..cut].to_owned(), o.lines().count())
                });
                let cwd = self.cwd();
                let header = format!("agent-tool-{index}");
                let deleted = kind == "delete";
                let previews: Vec<Option<AnyElement>> = diffs
                    .iter()
                    .enumerate()
                    .map(|(j, d)| {
                        let preview = d.preview.as_ref()?;
                        Some(self.edit_preview((index, j), &d.path.0, preview, deleted, cx))
                    })
                    .collect();
                base.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .rounded(metrics::control_radius())
                        .border_1()
                        .border_color(p.border)
                        .child(
                            div()
                                .id(SharedString::from(header.clone()))
                                .debug_selector(move || header)
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .when(output.is_some(), |d| {
                                    d.cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(index, cx)))
                                })
                                .child(crate::icons::icon(timeline::tool_icon(kind), px(14.), cx))
                                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(title.clone()))
                                .children(took.map(|t| {
                                    small(t, p.fg_muted)
                                        .id(("agent-tool-time", index))
                                        .when_some(times, |d, times| d.tooltip(theme::tooltip(times)))
                                }))
                                .child(div().text_color(color).child(mark)),
                        )
                        .children(command.clone().filter(|c| !title.contains(c.as_str())).map(|c| {
                            div()
                                .font_family(theme::CODE_FONT)
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_secondary)
                                .child(format!("$ {c}"))
                        }))
                        .children(diffs.iter().zip(previews).enumerate().map(|(j, (d, preview))| {
                            let path = d.path.0.clone();
                            let shown = cwd
                                .as_deref()
                                .and_then(|c| path.strip_prefix(c).ok())
                                .unwrap_or(&path)
                                .display()
                                .to_string();
                            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            let selector = format!("agent-diff-{index}-{j}");
                            let menu_path = path.clone();
                            let row = div()
                                .id(SharedString::from(selector.clone()))
                                .debug_selector(move || selector)
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .cursor_pointer()
                                .hover(|d| d.bg(p.hover))
                                .child(crate::icons::icon(crate::icons::file_icon_name(&name), px(14.), cx))
                                .child(div().flex_1().min_w_0().truncate().text_color(p.fg_secondary).child(shown))
                                .child(small(format!("+{}", d.added), p.success))
                                .child(small(format!("\u{2212}{}", d.removed), p.danger))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(AgentPanelEvent::OpenFile { path: path.clone(), line: None, column: None })
                                }))
                                .on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        this.open_file_menu(menu_path.clone(), e.position, cx)
                                    }),
                                );
                            div().flex().flex_col().gap_1().child(row).children(preview)
                        }))
                        .children(output.map(|(o, lines)| {
                            let toggle = format!("agent-tool-output-{index}");
                            if expanded {
                                div()
                                    .id(SharedString::from(toggle.clone()))
                                    .debug_selector(move || toggle)
                                    .font_family(theme::CODE_FONT)
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_secondary)
                                    .child(o)
                            } else {
                                div()
                                    .id(SharedString::from(toggle.clone()))
                                    .debug_selector(move || toggle)
                                    .cursor_pointer()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.link)
                                    .child(format!("Show output ({lines} line{})", if lines == 1 { "" } else { "s" }))
                                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_expanded(index, cx)))
                            }
                        })),
                )
                .into_any_element()
            }
            AgentEntry::Plan { items, explanation } => {
                base.child(self.plan_row(index, items, explanation.as_deref(), expanded, cx)).into_any_element()
            }
            AgentEntry::Subagent { id, title, description, status, error, tools, activity, cancellable, .. } => {
                let (label, color) = match status {
                    AgentSubagentStatus::Running => ("Running", p.accent),
                    AgentSubagentStatus::NeedsInput => ("Needs input", p.warning),
                    AgentSubagentStatus::Done => ("Done", p.success),
                    AgentSubagentStatus::Cancelled => ("Stopped", p.fg_muted),
                    AgentSubagentStatus::Failed => ("Failed", p.danger),
                };
                let live = matches!(status, AgentSubagentStatus::Running | AgentSubagentStatus::NeedsInput);
                let name = title.clone().or_else(|| description.clone()).unwrap_or_else(|| "Subagent".into());
                let subagent = id.clone();
                base.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_0p5()
                        .px_2()
                        .py_1()
                        .rounded(metrics::control_radius())
                        .border_1()
                        .border_color(p.border)
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().min_w_0().truncate().text_color(p.fg).child(name))
                                .child(small(label.into(), color))
                                .when(live && *cancellable, |d| {
                                    let selector = format!("agent-subagent-stop-{index}");
                                    d.child(
                                        Button::new(SharedString::from(selector.clone()))
                                            .debug_selector(move || selector)
                                            .small()
                                            .ghost()
                                            .label("Stop")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.stop_subagent(subagent.clone(), cx)
                                            })),
                                    )
                                }),
                        )
                        .child(small(
                            match (tools, activity) {
                                (0, _) => "No tool calls yet".to_owned(),
                                (n, Some(a)) => format!("{n} tool call{} \u{00b7} {a}", if *n == 1 { "" } else { "s" }),
                                (n, None) => format!("{n} tool call{}", if *n == 1 { "" } else { "s" }),
                            },
                            p.fg_muted,
                        ))
                        .children(error.clone().map(|e| small(e, p.danger))),
                )
                .into_any_element()
            }
            AgentEntry::Permission { id, title, form: Some(form), chosen, .. } => {
                base.child(self.form_card(index, *id, title, form, chosen.as_deref(), cx)).into_any_element()
            }
            AgentEntry::Permission { title, questions, chosen, .. } if !questions.is_empty() => {
                base.child(self.question_card(index, title, questions, chosen.as_deref(), cx)).into_any_element()
            }
            AgentEntry::Permission { title, chosen: None, .. } => base
                .child(small(format!("{title} \u{2014} waiting for your answer below"), p.fg_secondary))
                .into_any_element(),
            AgentEntry::Permission { id, title, options, chosen, command, .. } => {
                self.permission(task, *id, title, command.as_deref(), options, chosen.as_deref(), base, cx)
            }
            AgentEntry::Question { title, questions, chosen, .. } => {
                base.child(self.question_card(index, title, questions, chosen.as_deref(), cx)).into_any_element()
            }
            AgentEntry::Notice { title, description, severity } => {
                base.child(self.notice_row(index, title, description, severity, cx)).into_any_element()
            }
            AgentEntry::Error { message, warning: true } => base
                .flex()
                .items_start()
                .gap_1p5()
                .child(crate::icons::icon_tinted("warning", px(14.), Some(p.warning), cx))
                .child(small(message.clone(), p.fg_muted).flex_1().min_w_0())
                .into_any_element(),
            AgentEntry::Error { message, .. } => base.text_color(p.danger).child(message.clone()).into_any_element(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn permission(
        &self,
        task: &str,
        id: u32,
        title: &str,
        command: Option<&str>,
        options: &[AgentPermissionOption],
        chosen: Option<&str>,
        base: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let card = div()
            .flex()
            .flex_col()
            .gap_1()
            .px_2()
            .py_1p5()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(if chosen.is_none() { p.feedback_warning_border } else { p.border })
            .when(chosen.is_none(), |d| d.bg(p.feedback_warning))
            .child(div().text_color(p.fg_strong).child(title.to_owned()))
            .children(
                command.map(|c| div().font_family(theme::CODE_FONT).text_size(metrics::fs_small()).child(c.to_owned())),
            );
        let card = match chosen {
            Some(answer) => card.child(
                div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!("Answered: {answer}")),
            ),
            None => card.child(div().flex().flex_row().flex_wrap().gap_1().children(options.iter().map(|o| {
                let selector = format!("agent-permission-{}", o.id);
                let (task, option) = (task.to_owned(), o.id.clone());
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .label(o.name.clone())
                    .when(o.kind.starts_with("allow"), |b| b.primary())
                    .on_click(cx.listener(move |this, _, _, cx| this.respond(&task, id, Some(option.clone()), cx)))
            }))),
        };
        base.child(card).into_any_element()
    }
}

impl AgentPanel {
    fn find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let find = self.find.as_ref()?;
        let p = *theme::palette(cx);
        let count = match (find.matches.len(), find.input.read(cx).value().trim().is_empty()) {
            (_, true) => String::new(),
            (0, false) => "No matches".to_owned(),
            (n, false) => format!("{}/{n}", find.at + 1),
        };
        Some(
            div()
                .key_context("FindBar")
                .on_action(cx.listener(|this, _: &crate::quick::QuickClose, window, cx| this.close_find(window, cx)))
                .debug_selector(|| "agent-find".into())
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(p.border)
                .child(div().flex_1().child(Input::new(&find.input)))
                .child(
                    div()
                        .debug_selector(|| "agent-find-count".into())
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(count),
                )
                .child(
                    icon_button("agent-find-prev", "arrow-up", "Previous Occurrence (Shift+Enter)", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(false, cx))),
                )
                .child(
                    icon_button("agent-find-next", "arrow-down", "Next Occurrence (Enter)", cx)
                        .on_click(cx.listener(|this, _, _, cx| this.step_find(true, cx))),
                )
                .child(
                    icon_button("agent-find-close", "close", "Close (Escape)", cx)
                        .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx))),
                )
                .into_any_element(),
        )
    }
}

impl Focusable for AgentPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// `path` (relative to `cwd`, or absolute inside it) as a path under `cwd`; no `..`, nothing outside, so agent text
/// never makes the panel look at a network share or a secret.
fn within(cwd: &Path, path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return None;
    }
    // A Windows `\x` has a root and no drive: joined, it is at the root of the drive, outside `cwd`.
    let path = cwd.join(path);
    path.starts_with(cwd).then_some(path)
}

impl Render for AgentPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_rows(cx);
        self.mark_shown_read(cx);
        self.prepare_drafts(window, cx);
        self.focus_pending(window, cx);
        self.tick(cx);
        self.show_suggestion(window, cx);
        let p = *theme::palette(cx);
        let selected = self.selected.as_deref().and_then(|id| self.task(id)).cloned();
        let provider_name = self
            .provider
            .as_deref()
            .and_then(|id| self.providers.iter().find(|pr| pr.id == id))
            .map_or("No agent".to_owned(), |pr| pr.name.clone());
        let header =
            div().flex().flex_row().items_center().gap_1().px_2().py_1().border_b_1().border_color(p.border).map(|d| {
                match &selected {
                    Some(task) => d
                        .when(self.pinned.is_none(), |d| {
                            d.child(
                                Button::new("agent-back")
                                    .debug_selector(|| "agent-back".into())
                                    .small()
                                    .ghost()
                                    .label("\u{2039} Tasks")
                                    .on_click(cx.listener(|this, _, _, cx| this.select(None, cx))),
                            )
                        })
                        .child(div().flex_1().min_w_0().truncate().text_color(p.fg_strong).child(task.title.clone()))
                        .when(self.pinned.is_none() && self.entries.contains_key(&task.id), |d| {
                            d.child(
                                icon_button("agent-handoff", HANDOFF_ICON, "Hand off to another agent", cx)
                                    .on_click(cx.listener(|this, _, window, cx| this.review_attempt(window, cx))),
                            )
                        })
                        .child(self.view_button(cx))
                        .child(
                            Button::new("agent-changes-toggle")
                                .debug_selector(|| "agent-changes-toggle".into())
                                .small()
                                .when(self.changes.is_some(), |b| b.primary())
                                .when(self.changes.is_none(), |b| b.ghost())
                                .label(match self.changes.as_ref().filter(|c| !c.loading) {
                                    Some(c) => format!("Changes ({})", c.files.len()),
                                    None => "Changes".to_owned(),
                                })
                                .tooltip("Show the files the task changed, or the conversation again")
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_changes(window, cx))),
                        )
                        .when(busy(task), |d| {
                            d.child(
                                Button::new("agent-stop")
                                    .debug_selector(|| "agent-stop".into())
                                    .small()
                                    .label("Stop")
                                    .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                            )
                        })
                        .when(!busy(task), |d| {
                            let id = task.id.clone();
                            d.child(
                                Button::new("agent-archive")
                                    .debug_selector(|| "agent-archive".into())
                                    .small()
                                    .ghost()
                                    .label("Archive")
                                    .on_click(cx.listener(move |this, _, _, cx| this.archive(&id, cx))),
                            )
                        }),
                    None if self.pinned.is_some() => {
                        d.child(div().flex_1().text_color(p.fg_muted).child(crate::locale::text("Agent task")))
                    }
                    None => d
                        .child(div().flex_1().min_w_0().truncate().text_color(p.fg_strong).child(crate::locale::text(
                            if self.settings.is_some() {
                                "Agent Settings"
                            } else if self.import.is_some() {
                                "Import Sessions"
                            } else if self.automations_page.is_some() {
                                "Agent Automations"
                            } else {
                                "Agent tasks"
                            },
                        )))
                        .child(
                            Button::new("agent-provider")
                                .debug_selector(|| "agent-provider".into())
                                .small()
                                .ghost()
                                .label(format!("{provider_name} \u{25be}"))
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Providers, cx))),
                        )
                        .when(
                            self.settings.is_none() && self.automations_page.is_none() && self.import.is_none(),
                            |d| {
                                d.child(
                                    icon_button("agent-compare", "branch", "Compare two worktree attempts", cx)
                                        .on_click(cx.listener(|this, _, window, cx| this.review_attempt(window, cx))),
                                )
                            },
                        )
                        .child(
                            icon_button("agent-automations", "clock", "Automations", cx)
                                .when(self.automations_page.is_some(), |d| d.bg(p.toolbar_hover))
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_automations(window, cx))),
                        )
                        .child(
                            icon_button("agent-import-sessions", "download", "Import Sessions\u{2026}", cx)
                                .when(self.import.is_some(), |d| d.bg(p.toolbar_hover))
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_import(window, cx))),
                        )
                        .child(
                            icon_button("agent-settings", "settings", "Agent Settings", cx)
                                .when(self.settings.is_some(), |d| d.bg(p.toolbar_hover))
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx))),
                        ),
                }
            });
        let changes = self.changes_view(self.worktree_task(), cx);
        let body: AnyElement = match &selected {
            Some(_) if changes.is_some() => changes.unwrap_or_else(|| div().into_any_element()),
            Some(task) => {
                let loaded = self.entries.contains_key(&task.id);
                let weak = cx.weak_entity();
                div()
                    .id("agent-timeline")
                    .debug_selector(|| "agent-timeline".into())
                    .key_context("AgentTimeline")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .children(self.automation_banner(task, cx))
                    .children(self.find_bar(cx))
                    .children(self.message_menu(cx))
                    .children(self.file_menu(cx))
                    .children(self.view_menu(cx))
                    .child(if loaded {
                        MessageScroller::new("agent-rows", self.scroller.clone(), move |i, _, cx| {
                            weak.update(cx, |this, cx| this.row(i, cx)).unwrap_or_else(|_| div().into_any_element())
                        })
                        .with_jump_button_label("Jump to latest")
                        .flex_1()
                        .min_h_0()
                        .into_any_element()
                    } else {
                        div().flex_1().p_3().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()
                    })
                    .when_some(task.error.clone(), |d, e| d.child(div().px_3().py_1().text_color(p.danger).child(e)))
                    .children(self.working_row(cx))
                    .children(self.background_rows(task, cx))
                    .children(self.context_popover(cx))
                    .children(self.status_line(task, cx))
                    .children(self.interrupted_banner(task, cx))
                    .children(self.recovery_window_menu(cx))
                    .into_any_element()
            }
            None if self.pinned.is_some() => div()
                .flex_1()
                .p_3()
                .text_color(p.fg_muted)
                .child(if self.tasks.is_empty() { "Loading\u{2026}" } else { "This task was deleted." })
                .into_any_element(),
            None => match self.settings_view(window, cx) {
                Some(settings) => settings,
                None => match self.import_view(window, cx) {
                    Some(import) => import,
                    None => match self.automations_view(window, cx) {
                        Some(automations) => automations,
                        None => self.task_list(cx),
                    },
                },
            },
        };
        let search = self.model_search.as_ref().filter(|_| self.takes_typed_model()).map(|s| {
            div()
                .debug_selector(|| "agent-model-search".into())
                .mx_2()
                .on_action(cx.listener(|this, _: &gpui_kit::component::input::Escape, window, cx| {
                    this.close_model_search(window, cx)
                }))
                .child(Input::new(&s.input).small())
        });
        let picker = self.picker.map(|_| {
            div()
                .id("agent-picker")
                .debug_selector(|| "agent-picker".into())
                .max_h(px(240.))
                .overflow_y_scroll()
                .mx_2()
                .p_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border_popup)
                .bg(p.popup)
                .children(self.picker_rows(cx))
        });
        let chips = self
            .files
            .iter()
            .map(|f| f.file_name().map_or_else(|| f.display().to_string(), |n| n.to_string_lossy().into_owned()))
            .chain(self.images.iter().map(|i| i.name.clone().unwrap_or_else(|| "image".into())))
            .enumerate()
            .map(|(i, name)| {
                let selector = format!("agent-chip-{i}");
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_1p5()
                    .rounded(metrics::control_radius())
                    .bg(p.hover)
                    .text_size(metrics::fs_small())
                    .child(name)
                    .child(
                        div()
                            .id(SharedString::from(format!("agent-chip-remove-{i}")))
                            .cursor_pointer()
                            .text_color(p.fg_muted)
                            .child("\u{2715}")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if i < this.files.len() {
                                    this.files.remove(i);
                                } else if i - this.files.len() < this.images.len() {
                                    let at = i - this.files.len();
                                    this.images.remove(at);
                                }
                                cx.notify();
                            })),
                    )
            })
            .collect::<Vec<_>>();
        let can_send = selected.as_ref().is_none_or(|t| t.status != AgentStatus::Archived);
        if selected.is_none() {
            self.load_catalog(cx);
        }
        let completion = self.completion_list(cx);
        let completing = completion.is_some();
        let queue = self.queue_rows(cx);
        let settings = self.settings_row(cx);
        let context = match (self.recalling(cx), self.suggestion(cx).is_some()) {
            (_, true) => "AgentComposer recalling suggesting",
            (true, _) => "AgentComposer recalling",
            _ => "AgentComposer",
        };
        let shell = self.selected.as_ref().is_some_and(|t| self.shell.contains_key(t));
        let statusline = self.statusline_row(cx);
        let open_file = self.open_file_chip(cx);
        let pasted = cx.entity();
        let preparing = self.preparing > 0;
        let composer = dropin::accept_files(div().debug_selector(|| "agent-composer".into()), cx)
            .key_context(context)
            .on_action(cx.listener(|this, _: &SendPrompt, window, cx| this.send(window, cx)))
            .on_action(cx.listener(|this, _: &CompletionUp, _, cx| this.move_completion(false, cx)))
            .on_action(cx.listener(|this, _: &CompletionDown, _, cx| this.move_completion(true, cx)))
            .on_action(cx.listener(|this, _: &CompletionAccept, window, cx| this.accept_completion(None, window, cx)))
            .on_action(cx.listener(|this, _: &CompletionCancel, _, cx| this.cancel_completion(cx)))
            .on_action(cx.listener(|this, _: &AcceptSuggestion, window, cx| this.accept_suggestion(window, cx)))
            .on_action(cx.listener(|this, _: &RecallPrevious, window, cx| this.recall(true, window, cx)))
            .on_action(cx.listener(|this, _: &RecallNext, window, cx| this.recall(false, window, cx)))
            .on_action(cx.listener(|this, _: &CycleEffort, _, cx| this.cycle_effort(cx)))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .border_t_1()
            .border_color(p.border)
            .children(self.changes_strip(cx))
            .children(self.schedule_strip(cx))
            .children(queue)
            .children(completion)
            .when(!chips.is_empty() || open_file.is_some() || preparing, |d| {
                d.child(div().flex().flex_row().flex_wrap().gap_1().children(open_file).children(chips).when(
                    preparing,
                    |d| {
                        d.child(
                            div()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child(crate::locale::text("Preparing image\u{2026}")),
                        )
                    },
                ))
            })
            .child(
                div().when(completing, |d| d.key_context("AgentCompletion")).child(
                    Textarea::new(&self.composer)
                        .aria_label("Message to the agent")
                        .on_paste(move |item, _, cx| pasted.update(cx, |this, cx| this.paste(item, cx))),
                ),
            )
            .when(!settings.is_empty(), |d| {
                d.child(div().flex().flex_row().flex_wrap().items_center().gap_1().children(settings))
            })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .flex_1()
                            .min_w_0()
                            .child(
                                Button::new("agent-attach")
                                    .debug_selector(|| "agent-attach".into())
                                    .small()
                                    .ghost()
                                    .label("Attach\u{2026}")
                                    .tooltip("Reference files or attach images")
                                    .on_click(
                                        cx.listener(|this, _, window, cx| this.pick_attachments(false, window, cx)),
                                    ),
                            )
                            .when(!cx.can_select_mixed_files_and_dirs(), |d| {
                                d.child(
                                    Button::new("agent-attach-folder")
                                        .debug_selector(|| "agent-attach-folder".into())
                                        .small()
                                        .ghost()
                                        .label("Folder…")
                                        .tooltip("Reference folders")
                                        .on_click(
                                            cx.listener(|this, _, window, cx| this.pick_attachments(true, window, cx)),
                                        ),
                                )
                            })
                            .child(
                                Button::new("agent-skills")
                                    .debug_selector(|| "agent-skills".into())
                                    .small()
                                    .ghost()
                                    .label("Skills")
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Skills, cx))),
                            )
                            .child(
                                Button::new("agent-memory")
                                    .debug_selector(|| "agent-memory".into())
                                    .small()
                                    .ghost()
                                    .label("Memory")
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Memory, cx))),
                            )
                            .child(
                                Button::new("agent-mcp")
                                    .debug_selector(|| "agent-mcp".into())
                                    .small()
                                    .ghost()
                                    .label(self.mcp_button_label())
                                    .tooltip("MCP servers for this session")
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle_picker(Picker::Mcp, cx))),
                            )
                            .children(self.schedule_button(cx)),
                    )
                    .when(shell, |d| {
                        d.child(
                            Button::new("agent-shell-stop")
                                .debug_selector(|| "agent-shell-stop".into())
                                .small()
                                .label("Stop Command")
                                .on_click(cx.listener(|this, _, _, cx| this.stop_shell(cx))),
                        )
                    })
                    .child(
                        Button::new("agent-send")
                            .debug_selector(|| "agent-send".into())
                            .small()
                            .primary()
                            .label(crate::locale::text(if selected.is_some() { "Send" } else { "Start Task" }))
                            .disabled(!can_send)
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
            .children(statusline);
        Self::zoomable(div().id("agent-panel"), cx)
            .key_context("AgentPanel")
            .track_focus(&self.focus)
            .on_action(cx.listener(|this, _: &FindInConversation, window, cx| this.open_find(window, cx)))
            .on_action(cx.listener(|this, _: &GoToTurn, _, cx| this.pick_turn(cx)))
            .on_action(
                cx.listener(|this, _: &FocusComposer, window, cx| {
                    this.composer.update(cx, |c, cx| c.focus(window, cx))
                }),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .when(self.review.is_none(), |d| d.child(header).children(self.comparison_view(cx)))
            .children(self.error.clone().map(|e| {
                div()
                    .debug_selector(|| "agent-error".into())
                    .px_3()
                    .py_1()
                    .bg(p.feedback_error)
                    .text_color(p.fg_strong)
                    .child(e)
            }))
            .map(|d| match self.review_view(cx) {
                Some(review) => d.child(review),
                None => {
                    d.child(body).children(self.pinned_permission(cx)).children(search).children(picker).child(composer)
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handoff_uses_a_bundled_icon() {
        assert!(crate::icons::known(HANDOFF_ICON));
    }

    #[test]
    fn only_the_last_shown_conversations_stay_in_memory() {
        let mut held: Vec<String> = (0..9).map(|i| format!("t{i}")).collect();
        assert_eq!(dropped_transcripts(&mut held, 6), ["t0", "t1", "t2"]);
        assert_eq!(held, ["t3", "t4", "t5", "t6", "t7", "t8"]);
        assert!(dropped_transcripts(&mut held, 6).is_empty());
    }
    use core::prelude::v1::test;

    #[test]
    fn links_stay_inside_the_task_folder() {
        let cwd = Path::new("/work/app");
        assert_eq!(within(cwd, "src/a.rs"), Some(PathBuf::from("/work/app/src/a.rs")));
        assert_eq!(within(cwd, "/work/app/a.rs"), Some(PathBuf::from("/work/app/a.rs")));
        assert_eq!(within(cwd, "/net/host/a.rs"), None);
        assert_eq!(within(cwd, "../x"), None);
        if cfg!(windows) {
            let cwd = Path::new(r"C:\work\app");
            assert_eq!(within(cwd, r"src\a.rs"), Some(PathBuf::from(r"C:\work\app\src\a.rs")));
            assert_eq!(within(cwd, r"\Windows\win.ini"), None, "the root of the task folder's drive");
            assert_eq!(within(cwd, "D:x"), None, "a folder on another drive");
        }
    }

    #[test]
    fn appends_by_utf16_units() {
        let grown = |shown: &str, from, text| {
            let mut shown = shown.to_owned();
            grow(&mut shown, None, from, text).map(|_| shown)
        };
        assert_eq!(grown("Hé", 2, " 👋 there").as_deref(), Some("Hé 👋 there"));
        assert_eq!(grown("Hé 👋", 2, " 👋 there").as_deref(), Some("Hé 👋 there"), "a copy read mid-stream");
        assert_eq!(grown("Hé 👋 there", 2, " 👋").as_deref(), Some("Hé 👋 there"), "already holds it");
        assert_eq!(grown("H", 2, "x"), None, "a gap: read again");
        let mut entries = vec![AgentEntry::Agent { text: "Hel".into(), sent_ms: None }];
        assert_eq!(append(&mut entries, 0, 3, "lo", None), Some(5));
        assert_eq!(append(&mut entries, 0, 5, "👋", Some(5)), Some(7), "a known length is trusted");
        assert_eq!(entries[0], AgentEntry::Agent { text: "Hello👋".into(), sent_ms: None });
        assert_eq!(append(&mut entries, 1, 0, "x", None), None);
    }
}
