//! Agent setup (`AgentList.tsx`, `LocalCliUpdate.tsx`): the Agents page of Agent Settings. It lists the built-in,
//! custom and ACP Registry agents with where their command comes from, tests one by starting it, edits a built-in
//! agent's executable, additional arguments and environment (staged until Apply), adds, imports (`acp.json`) and
//! removes custom agents, starts an agent's sign-in in a Terminal tab, checks npm-installed CLIs for updates, and picks
//! the agent new tasks start with. Agents of the ACP Registry (`registry.ts`) are offered under Available, installed
//! with their progress (and Cancel), updated when the registry has a newer version, and removed.

use super::mcp::{join_args, split_args};
use super::providers::agent_protocols;
use super::{AgentPanel, AgentPanelEvent};
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::registry::{AgentRegistry, RegistryAgent, RegistryDistribution};
use ide_agent::{
    AcpImportOutcome, AgentCliInstallResult, AgentCliOffer, AgentCliUpdateResult, AgentCommandReadOnlyReason,
    AgentExecutable, AgentExecutables, AgentProbe, AgentProvider, AgentSource, ClaudeAuthStatus, CustomAgentInput,
};
use ide_ai::AiSelection;
use ide_core::{IdeResult, RequestId};
use ide_host::ops;
use std::collections::{BTreeMap, HashMap};

/// The Agents page.
pub struct AgentsPage {
    /// Narrows the list by name and id.
    pub search: Entity<InputState>,
    /// Test results by agent; `None` while the agent starts.
    pub probes: HashMap<String, Option<Result<AgentProbe, String>>>,
    /// CLI update checks by agent.
    pub updates: HashMap<String, Update>,
    /// The launch settings of one built-in agent, while they are edited.
    pub details: Option<Details>,
    /// Add Custom Agent, while open.
    pub custom: Option<CustomForm>,
    /// The `acp.json` text to import, while Import from acp.json is open.
    pub import: Option<Entity<TextareaState>>,
    /// The last change's result, and whether it failed.
    pub notice: Option<(String, bool)>,
    /// The ACP Registry's agents, or why they could not be read; `None` while it loads.
    pub registry: Option<Result<AgentRegistry, String>>,
    /// Registry installs started here, by agent.
    pub installs: HashMap<String, Install>,
    /// The account each signed-in Claude Code agent uses.
    pub accounts: HashMap<String, ClaudeAuthStatus>,
    accounts_asked: u64,
    /// Sign In was started here: the account can change when its Terminal tab ends.
    signing_in: bool,
}

/// A registry install in progress: its request (for Cancel) and its latest output.
pub struct Install {
    pub request: RequestId,
    pub status: String,
    pub fraction: Option<f64>,
}

/// The state of a built-in agent's CLI: its update check, or a change of its installation.
pub enum Update {
    Checking,
    Updating,
    /// The missing CLI is being installed; the request is for Cancel.
    Installing(RequestId),
    Installed,
    /// The copy KaryoForge installed is being removed.
    Removing,
    Done(AgentCliUpdateResult),
    Failed(String),
}

/// A built-in agent's launch settings, applied together.
pub struct Details {
    pub id: String,
    pub command: Entity<InputState>,
    pub args: Entity<InputState>,
    pub env: Entity<TextareaState>,
    /// The provider's model new sessions run on, once it was changed here.
    pub model: Option<Option<AiSelection>>,
    /// The installs the Executable field offers; `None` until each has told its version.
    pub executables: Option<AgentExecutables>,
    pub error: Option<String>,
    pub saving: bool,
}

/// The fields of Add Custom Agent.
pub struct CustomForm {
    /// The built-in agent this one is a copy of (Duplicate): it runs the same command.
    pub base: Option<(String, String)>,
    pub name: Entity<InputState>,
    pub command: Entity<InputState>,
    pub args: Entity<InputState>,
    pub env: Entity<TextareaState>,
    pub error: Option<String>,
}

/// The id a custom agent named `name` is saved under, as upstream's `slugifyId`.
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_matches('-').to_owned()
}

/// `NAME=value` lines; a line without `=` or with a name that is not an environment variable's is refused. A value in
/// quotes, its own quote doubled inside, keeps its line breaks and the spaces around it; backslashes are literal.
pub fn parse_env(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut env = BTreeMap::new();
    let mut rest = text;
    while !rest.is_empty() {
        let line = rest.split('\n').next().unwrap_or_default();
        let quoted = line.find('=').and_then(|eq| {
            let (value, len) = quoted_value(&rest[eq + 1..])?;
            Some((value, eq + 1 + len))
        });
        let end = quoted.as_ref().map_or(line.len(), |(_, end)| *end);
        let pair = rest[..end].trim();
        rest = rest.get(end + 1..).unwrap_or_default();
        if pair.is_empty() {
            continue;
        }
        let refused = || format!("Expected NAME=value: {pair}");
        let (name, value) = pair.split_once('=').ok_or_else(refused)?;
        let name = name.trim();
        let valid = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !valid {
            return Err(refused());
        }
        env.insert(name.to_owned(), quoted.map_or_else(|| value.trim().to_owned(), |(value, _)| value));
    }
    Ok(env)
}

/// The quoted value at the start of `text` and the length up to the end of its last line; `None` when the value is not
/// quoted, its quote is never closed, or text follows it.
fn quoted_value(text: &str) -> Option<(String, usize)> {
    let blank = |c: char| c.is_whitespace() && c != '\n';
    let start = text.len() - text.trim_start_matches(blank).len();
    let quote = text[start..].chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let mut value = String::new();
    let mut rest = &text[start + 1..];
    loop {
        let close = rest.find(quote)?;
        value.push_str(&rest[..close]);
        rest = &rest[close + 1..];
        let Some(more) = rest.strip_prefix(quote) else { break };
        value.push(quote);
        rest = more;
    }
    let after = rest.trim_start_matches(blank);
    (after.is_empty() || after.starts_with('\n')).then(|| (value, text.len() - after.len()))
}

/// The text [`parse_env`] reads back; a value is quoted only when it needs it.
pub fn format_env(env: &BTreeMap<String, String>) -> String {
    let line = |(name, value): (&String, &String)| {
        if !value.contains(['\n', '\r']) && !value.starts_with(['\'', '"']) && value.trim() == value {
            return format!("{name}={value}");
        }
        let quote = if value.contains('\'') { "\"" } else { "'" };
        format!("{name}={quote}{}{quote}", value.replace(quote, &quote.repeat(2)))
    };
    env.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// Whether the agent can start: found, custom, from the registry, or given an executable (`runnable`).
pub fn runnable(agent: &AgentProvider) -> bool {
    agent.installed || agent.source != AgentSource::Builtin || agent.command_overridden
}

/// Whether the agent runs the copy of its CLI that KaryoForge installed (`usesManagedCli`).
pub fn uses_managed_cli(agent: &AgentProvider) -> bool {
    agent.source == AgentSource::Builtin
        && agent.installed
        && !agent.command_overridden
        && agent.default_program.as_ref().is_some_and(|p| *p != agent.program)
}

/// The version KaryoForge can install after an update check, and whether it goes into KaryoForge's own copy.
pub fn update_offer(update: &Update) -> Option<(&AgentCliOffer, bool)> {
    match update {
        Update::Done(AgentCliUpdateResult::Available(offer)) => Some((offer, false)),
        Update::Done(AgentCliUpdateResult::InstallManaged(offer)) => Some((offer, true)),
        Update::Done(AgentCliUpdateResult::Permission { managed_offer: Some(offer), .. }) => Some((offer, true)),
        _ => None,
    }
}

fn update_busy(update: Option<&Update>) -> bool {
    matches!(update, Some(Update::Checking | Update::Updating | Update::Installing(_) | Update::Removing))
}

/// The name of a copy of `base`: "Claude Code 2", or the first higher number whose name and id are free.
pub fn copy_name(base: &AgentProvider, providers: &[AgentProvider]) -> String {
    (2..)
        .map(|n| format!("{} {n}", base.name))
        .find(|name| !providers.iter().any(|p| p.name == *name || p.id == slug(name)))
        .unwrap_or_default()
}

/// How to give a copy of `base` its own configuration (`copyEnvHint`).
fn copy_env_hint(base: &str) -> &'static str {
    match base {
        "claude" => "Set CLAUDE_CONFIG_DIR to give this copy its own configuration and sign-in.",
        "copilot" => "Set COPILOT_HOME to give this copy its own configuration and sign-in.",
        _ => "Variables this copy starts with, such as its own configuration directory.",
    }
}

/// Whether every word of `query` is in the agent's name or id.
pub fn matches(agent: &AgentProvider, query: &str) -> bool {
    let text = format!("{} {}", agent.name, agent.id).to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| text.contains(w))
}

/// Whether every word of `query` is in the registry agent's name, id or description.
pub fn registry_matches(agent: &RegistryAgent, query: &str) -> bool {
    let text = format!("{} {} {}", agent.name, agent.id, agent.description).to_lowercase();
    query.to_lowercase().split_whitespace().all(|w| text.contains(w))
}

/// An install's latest output, with its progress when known.
pub fn install_text(install: &Install) -> String {
    match install.fraction {
        Some(f) => format!("{} ({}%)", install.status, (f.clamp(0.0, 1.0) * 100.0).round() as u32),
        None => install.status.clone(),
    }
}

/// Where the agent's command comes from (`providerStatus`).
pub fn provider_status(agent: &AgentProvider) -> String {
    match &agent.source {
        AgentSource::Registry { version, .. } => format!("ACP Registry \u{b7} {version}"),
        AgentSource::Custom => "Agent file".into(),
        AgentSource::Builtin if agent.command_overridden => "Custom executable".into(),
        AgentSource::Builtin if uses_managed_cli(agent) => crate::locale::text("Installed by KaryoForge").to_string(),
        AgentSource::Builtin if agent.installed => "Found on PATH".into(),
        AgentSource::Builtin => "Not found on PATH".into(),
    }
}

/// A test's result: the agent's own name and version and how it is driven, or why it could not start.
pub fn probe_summary(probe: &AgentProbe) -> String {
    if let Some(error) = &probe.error {
        return error.clone();
    }
    let name = match (&probe.name, &probe.version) {
        (Some(name), Some(version)) => format!("{name} {version}"),
        (Some(name), None) => name.clone(),
        (None, Some(version)) => version.clone(),
        (None, None) => "Started".into(),
    };
    format!("{name} \u{b7} {}", probe.protocol)
}

/// What an update check found (`LocalCliUpdate.tsx`).
pub fn update_text(update: &Update) -> (String, bool) {
    match update {
        Update::Checking => ("Checking\u{2026}".into(), false),
        Update::Updating => (crate::locale::text("Installing with npm\u{2026}").to_string(), false),
        Update::Installing(_) => (crate::locale::text("Installing the CLI\u{2026}").to_string(), false),
        Update::Installed => (crate::locale::text("Installed the CLI. New sessions will use it.").to_string(), false),
        Update::Removing => (crate::locale::text("Removing the copy KaryoForge installed\u{2026}").to_string(), false),
        Update::Failed(e) => (e.clone(), true),
        Update::Done(result) => match result {
            AgentCliUpdateResult::Available(o) => (
                format!("Installed: {} \u{b7} npm latest: {} \u{b7} {}", o.current, o.latest, o.prefix.display()),
                false,
            ),
            AgentCliUpdateResult::InstallManaged(o) => (
                crate::locale::messages(
                    "Installed: {current} \u{b7} npm latest: {latest}. KaryoForge can install and manage {latest} at {path}.",
                    &[("current", &o.current), ("latest", &o.latest), ("path", &o.prefix.display().to_string())],
                ),
                false,
            ),
            AgentCliUpdateResult::Permission { current, latest, prefix, .. } => (
                crate::locale::messages(
                    "Installed: {current} \u{b7} npm latest: {latest}. No write permission for the npm installation at {path}.",
                    &[("current", current), ("latest", latest), ("path", &prefix.display().to_string())],
                ),
                true,
            ),
            AgentCliUpdateResult::Current { current } => {
                (format!("Installed: {current} \u{b7} No newer npm release."), false)
            }
            AgentCliUpdateResult::Channel { current } => {
                (format!("Installed: {current}. Use your installer to manage this release channel."), false)
            }
            AgentCliUpdateResult::Updated { current } => {
                (format!("Updated to {current}. New sessions will use this version."), false)
            }
            AgentCliUpdateResult::Unmanaged { current, latest } => {
                let versions = match (current, latest) {
                    (Some(current), Some(latest)) => crate::locale::messages(
                        "Installed: {current} \u{b7} npm latest: {latest}. ",
                        &[("current", current), ("latest", latest)],
                    ),
                    (Some(current), None) => crate::locale::message("Installed: {current}. ", "current", current),
                    _ => String::new(),
                };
                let text = crate::locale::text(
                    "This is not a global npm install KaryoForge can update. Use its original installer.",
                );
                (format!("{versions}{text}"), false)
            }
            AgentCliUpdateResult::Error { code } => (format!("npm could not complete the operation ({code})."), true),
        },
    }
}

fn is_claude(agent: &AgentProvider) -> bool {
    agent.base.as_deref().unwrap_or(&agent.id) == "claude"
}

/// Whose account an agent's sessions use; an API key or a cloud provider names none.
pub fn account_text(account: &ClaudeAuthStatus) -> String {
    match (&account.email, &account.organization) {
        (Some(email), Some(organization)) => crate::locale::messages(
            "Signed in as {email} ({organization})",
            &[("email", email), ("organization", organization)],
        ),
        (Some(email), None) => crate::locale::message("Signed in as {email}", "email", email),
        _ => crate::locale::text("Signed in").to_string(),
    }
}

/// What importing `acp.json` did.
pub fn import_notice(outcomes: &[AcpImportOutcome]) -> String {
    let saved: Vec<&str> = outcomes.iter().filter(|o| o.saved).map(|o| o.name.as_str()).collect();
    let skipped: Vec<String> =
        outcomes.iter().filter(|o| !o.saved).map(|o| format!("{} ({})", o.name, o.reason)).collect();
    let mut text = if saved.is_empty() {
        "Imported nothing from acp.json.".to_owned()
    } else {
        format!("Imported {} from acp.json.", saved.join(", "))
    };
    if !skipped.is_empty() {
        text.push_str(&format!(" Skipped {}.", skipped.join(", ")));
    }
    text
}

fn read_only_text(reason: &AgentCommandReadOnlyReason) -> &'static str {
    match reason {
        AgentCommandReadOnlyReason::PackageRunner => {
            "This agent runs through a package runner (npm or uv) and has no executable to choose."
        }
        AgentCommandReadOnlyReason::Registry => "This agent is installed from the ACP Registry, which launches it.",
        AgentCommandReadOnlyReason::CustomAgent => "This agent is configured in its agent file.",
    }
}

impl AgentPanel {
    pub(super) fn open_agents_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.agents.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search agents"));
            self._agents_search =
                Some(cx.subscribe(&search, |_, _, _: &gpui_kit::component::input::InputEvent, cx| cx.notify()));
            self.agents = Some(AgentsPage {
                search,
                probes: HashMap::new(),
                updates: HashMap::new(),
                details: None,
                custom: None,
                import: None,
                notice: None,
                registry: None,
                installs: HashMap::new(),
                accounts: HashMap::new(),
                accounts_asked: 0,
                signing_in: false,
            });
            self.load_registry(cx);
        }
        self.load_providers(cx);
    }

    /// Asks which account each installed Claude Code agent uses; a no-op while the page was not opened.
    pub(super) fn load_accounts(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self
            .providers
            .iter()
            .filter(|p| p.installed && p.can_sign_in && is_claude(p))
            .map(|p| p.id.clone())
            .collect();
        let Some(page) = self.agents_page() else { return };
        page.accounts_asked += 1;
        let asked = page.accounts_asked;
        page.accounts.retain(|id, _| ids.contains(id));
        for id in ids {
            let agent = id.clone();
            let call = self
                .backend
                .call(cx, |host, w| async move { ops::agent::agent_claude_auth_status(&host, &w, agent).await });
            cx.spawn(async move |this, cx| {
                let status = call.await.ok().flatten();
                this.update(cx, |this, cx| {
                    let Some(page) = this.agents_page().filter(|p| p.accounts_asked == asked) else { return };
                    match status.filter(|s| s.signed_in) {
                        Some(status) => page.accounts.insert(id, status),
                        None => page.accounts.remove(&id),
                    };
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
    }

    /// A Terminal tab ended: after Sign In, it can be the one that changed the account.
    pub(super) fn terminal_exited(&mut self, cx: &mut Context<Self>) {
        if self.agents_page().is_some_and(|p| p.signing_in) {
            self.load_accounts(cx);
        }
    }

    /// Reads the ACP Registry (or the copy saved when it was last reached).
    pub fn load_registry(&mut self, cx: &mut Context<Self>) {
        let call = self
            .backend
            .call(cx, |host, _| async move { ops::agent::agent_registry_list(&host, RequestId::next()).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if let Some(page) = this.agents_page() {
                    page.registry = Some(result);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn registry_agent(&self, id: &str) -> Option<&RegistryAgent> {
        self.agents.as_ref()?.registry.as_ref()?.as_ref().ok()?.agents.iter().find(|a| a.id == id)
    }

    /// Installs (or updates to) the registry's version of `id`, showing its output on the card.
    pub fn registry_install(&mut self, id: &str, cx: &mut Context<Self>) {
        let name = self
            .registry_agent(id)
            .map(|a| a.name.clone())
            .or_else(|| self.providers.iter().find(|p| p.id == id).map(|p| p.name.clone()))
            .unwrap_or_else(|| id.to_owned());
        let Some(page) = self.agents_page() else { return };
        if page.installs.contains_key(id) {
            return;
        }
        let request = RequestId::next();
        page.installs
            .insert(id.to_owned(), Install { request, status: format!("Installing {name}\u{2026}"), fraction: None });
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ide_tools::InstallEvent>();
        let key = id.to_owned();
        cx.spawn(async move |this, cx| {
            use futures::StreamExt as _;
            while let Some(event) = rx.next().await {
                let (status, fraction) = match event {
                    ide_tools::InstallEvent::Line { text } => (text, None),
                    ide_tools::InstallEvent::Progress { fraction, message } => (message, fraction),
                };
                let ok = this.update(cx, |this, cx| {
                    if let Some(install) = this.agents_page().and_then(|p| p.installs.get_mut(&key)) {
                        if !status.trim().is_empty() {
                            install.status = status.trim().to_owned();
                        }
                        install.fraction = fraction.or(install.fraction);
                    }
                    cx.notify();
                });
                if ok.is_err() {
                    return;
                }
            }
        })
        .detach();
        let (key, id) = (id.to_owned(), id.to_owned());
        let call = self.backend.call(cx, move |host, _| async move {
            let channel = ops::Channel::new(move |e| {
                tx.unbounded_send(e).ok();
            });
            ops::agent::agent_registry_install(&host, id, request, channel).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(page) = this.agents_page() {
                    page.installs.remove(&key);
                    page.notice = Some(match result {
                        Ok(()) => (format!("Installed {name}."), false),
                        Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => {
                            (format!("Cancelled installing {name}."), false)
                        }
                        Err(e) => (format!("Cannot install {name}: {}", e.message), true),
                    });
                }
                this.load_registry(cx);
                this.load_providers(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Stops an install started here.
    pub fn registry_cancel(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(request) = self.agents.as_ref().and_then(|p| p.installs.get(id)).map(|i| i.request) else { return };
        self.backend
            .call(cx, move |host, _| async move {
                ops::project::cancel_request(&host, request);
                Ok(())
            })
            .detach();
    }

    fn agents_page(&mut self) -> Option<&mut AgentsPage> {
        self.agents.as_mut()
    }

    fn agents_notice(&mut self, text: String, failed: bool, cx: &mut Context<Self>) {
        if let Some(page) = self.agents_page() {
            page.notice = Some((text, failed));
        }
        cx.notify();
    }

    /// Runs a change, then re-reads the agents (the picker follows) and shows `done` or the error.
    fn agents_change<T: 'static>(
        &mut self,
        call: Task<IdeResult<T>>,
        done: impl FnOnce(&mut Self, T, &mut Context<Self>) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(value) => {
                        let text = done(this, value, cx);
                        if let Some(page) = this.agents_page() {
                            page.notice = text.map(|t| (t, false));
                        }
                    }
                    Err(e) => {
                        if let Some(page) = this.agents_page() {
                            page.notice = Some((e.message, true));
                        }
                    }
                }
                this.load_providers(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Starts the agent and reads what it says about itself.
    pub fn agent_test(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(page) = self.agents_page() else { return };
        page.probes.insert(id.to_owned(), None);
        let (key, id) = (id.to_owned(), id.to_owned());
        let call =
            self.backend.call(cx, move |host, w| async move { ops::agent::agent_probe(&host, &w, id, true).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if let Some(page) = this.agents_page() {
                    page.probes.insert(key, Some(result));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// New tasks start with `id`.
    pub fn agent_use_for_new_tasks(&mut self, id: &str, cx: &mut Context<Self>) {
        self.choose_provider(id, cx);
        let name = self.providers.iter().find(|p| p.id == id).map_or_else(|| id.to_owned(), |p| p.name.clone());
        self.agents_notice(format!("New tasks start with {name}."), false, cx);
    }

    pub fn agent_open_details(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.providers.iter().find(|p| p.id == id).cloned() else { return };
        let command = if agent.command_overridden { agent.program.clone() } else { String::new() };
        let placeholder = format!("Auto-detect ({})", agent.default_program.clone().unwrap_or_default());
        let details = Details {
            id: agent.id.clone(),
            command: cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder(placeholder);
                s.set_value(command, window, cx);
                s
            }),
            args: cx.new(|cx| {
                let mut s = InputState::new(window, cx).placeholder("--flag value");
                s.set_value(join_args(agent.additional_args.as_deref().unwrap_or_default()), window, cx);
                s
            }),
            env: cx.new(|cx| {
                let mut s = TextareaState::new(window, cx).auto_grow(2, 10).placeholder("NAME=value");
                s.set_value(format_env(&agent.env), window, cx);
                s
            }),
            model: None,
            executables: None,
            error: None,
            saving: false,
        };
        if agent.command_editable {
            self.load_executables(id, cx);
        }
        if !agent_protocols(&agent).is_empty() {
            self.load_model_providers(cx);
        }
        if let Some(page) = self.agents_page() {
            page.custom = None;
            page.import = None;
            page.details = Some(details);
        }
        cx.notify();
    }

    /// Asks each install of agent `id` for its version and offers them beside Executable.
    fn load_executables(&mut self, id: &str, cx: &mut Context<Self>) {
        let (key, id) = (id.to_owned(), id.to_owned());
        let call =
            self.backend.call(cx, move |host, w| async move { ops::agent::agent_executables(&host, &w, id).await });
        cx.spawn(async move |this, cx| {
            // Without an answer the path is still typed by hand.
            let Ok(found) = call.await else { return };
            this.update(cx, |this, cx| {
                if let Some(d) = this.agents_page().and_then(|p| p.details.as_mut()).filter(|d| d.id == key) {
                    d.executables = Some(found);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Empties the staged fields: Apply then launches the agent as it comes.
    pub fn agent_reset_details(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(details) = self.agents.as_ref().and_then(|p| p.details.as_ref()) else { return };
        let (command, args, env) = (details.command.clone(), details.args.clone(), details.env.clone());
        command.update(cx, |s, cx| s.set_value("", window, cx));
        args.update(cx, |s, cx| s.set_value("", window, cx));
        env.update(cx, |s, cx| s.set_value("", window, cx));
        self.agent_choose_model(None, cx);
    }

    /// Stages the provider's model the agent runs on; `None` is the agent's own settings.
    pub fn agent_choose_model(&mut self, model: Option<AiSelection>, cx: &mut Context<Self>) {
        if let Some(details) = self.agents_page().and_then(|p| p.details.as_mut()) {
            details.model = Some(model);
        }
        cx.notify();
    }

    /// Stages the model Claude Code's alias `slot` means; `None` is the CLI's own.
    pub fn agent_choose_alias(&mut self, slot: &str, id: Option<String>, cx: &mut Context<Self>) {
        let Some(details) = self.agents.as_ref().and_then(|p| p.details.as_ref()) else { return };
        let Some(mut model) = self.details_model(details).cloned() else { return };
        match id {
            Some(id) => model.overrides.insert(slot.to_owned(), id),
            None => model.overrides.remove(slot),
        };
        self.agent_choose_model(Some(model), cx);
    }

    /// The staged provider's model, or else the saved one.
    fn details_model<'a>(&'a self, details: &'a Details) -> Option<&'a AiSelection> {
        match &details.model {
            Some(staged) => staged.as_ref(),
            None => self.provider_catalog()?.bindings.get(&format!("agent/{}", details.id)),
        }
    }

    /// Saves the executable, additional arguments and environment together.
    pub fn agent_apply_details(&mut self, cx: &mut Context<Self>) {
        let Some(details) = self.agents.as_ref().and_then(|p| p.details.as_ref()) else { return };
        let Some(agent) = self.providers.iter().find(|p| p.id == details.id).cloned() else { return };
        let command = details.command.read(cx).value().trim().to_owned();
        let args = split_args(details.args.read(cx).value().trim());
        let env = match parse_env(&details.env.read(cx).value()) {
            Ok(env) => env,
            Err(e) => {
                if let Some(d) = self.agents_page().and_then(|p| p.details.as_mut()) {
                    d.error = Some(e);
                }
                cx.notify();
                return;
            }
        };
        let id = agent.id.clone();
        let set_command = agent.command_editable.then_some(command);
        let set_args = agent.additional_args.is_some();
        let set_models = details.model.as_ref().and_then(|model| self.bound(&agent.id, model.as_ref()));
        let call = self.backend.call(cx, move |host, w| async move {
            if let Some(command) = set_command {
                ops::agent::agent_set_command(&host, &w, id.clone(), (!command.is_empty()).then_some(command))?;
            }
            if set_args {
                ops::agent::agent_set_additional_args(&host, &w, id.clone(), args)?;
            }
            ops::agent::agent_set_env(&host, &w, id, env)?;
            if let Some(models) = set_models {
                ops::agent::agent_set_model_services(&host, &w, models).await?;
            }
            Ok(())
        });
        if let Some(d) = self.agents_page().and_then(|p| p.details.as_mut()) {
            d.saving = true;
            d.error = None;
        }
        let name = agent.name;
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.agents_page() else { return };
                match result {
                    Ok(()) => {
                        page.details = None;
                        page.notice = Some((format!("Saved {name}'s launch settings."), false));
                        page.probes.clear();
                    }
                    Err(e) => {
                        if let Some(d) = page.details.as_mut() {
                            d.saving = false;
                            d.error = Some(e.message);
                        }
                    }
                }
                this.load_providers(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn agent_open_custom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.agent_open_form(None, window, cx);
    }

    /// Duplicate: a copy of built-in agent `id` with its own name, environment and so its own sign-in.
    pub fn agent_duplicate(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(base) = self.providers.iter().find(|p| p.id == id && p.can_duplicate).cloned() else { return };
        self.agent_open_form(Some(base), window, cx);
    }

    fn agent_open_form(&mut self, base: Option<AgentProvider>, window: &mut Window, cx: &mut Context<Self>) {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let form = CustomForm {
            name: input("My agent", window, cx),
            command: input("/path/to/agent-acp", window, cx),
            args: input("--acp", window, cx),
            env: cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 10).placeholder("NAME=value")),
            error: None,
            base: base.as_ref().map(|b| (b.id.clone(), b.name.clone())),
        };
        if let Some(base) = &base {
            let name = copy_name(base, &self.providers);
            form.name.update(cx, |s, cx| s.set_value(name, window, cx));
        }
        form.name.update(cx, |s, cx| s.focus(window, cx));
        if let Some(page) = self.agents_page() {
            page.details = None;
            page.import = None;
            page.custom = Some(form);
        }
        cx.notify();
    }

    /// Saves Add Custom Agent's agent file.
    pub fn agent_save_custom(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.agents.as_ref().and_then(|p| p.custom.as_ref()) else { return };
        let base = form.base.as_ref().map(|(id, _)| id.clone());
        let name = form.name.read(cx).value().trim().to_owned();
        let command = form.command.read(cx).value().trim().to_owned();
        let args = split_args(form.args.read(cx).value().trim());
        let checked = if name.is_empty() || slug(&name).is_empty() {
            Err("Enter a name.".to_owned())
        } else if command.is_empty() && base.is_none() {
            Err("Enter the command that starts the agent.".to_owned())
        } else {
            parse_env(&form.env.read(cx).value())
        };
        let env = match checked {
            Ok(env) => env,
            Err(e) => {
                if let Some(form) = self.agents_page().and_then(|p| p.custom.as_mut()) {
                    form.error = Some(e);
                }
                cx.notify();
                return;
            }
        };
        let input = CustomAgentInput { id: slug(&name), base, name: name.clone(), command, args, env };
        let call =
            self.backend.call(cx, move |host, w| async move { ops::agent::agent_custom_save(&host, &w, input).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.agents_page() else { return };
                match result {
                    Ok(()) => {
                        page.custom = None;
                        page.notice = Some((format!("Added {name}."), false));
                    }
                    Err(e) => {
                        if let Some(form) = page.custom.as_mut() {
                            form.error = Some(e.message);
                        }
                    }
                }
                this.load_providers(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Asks, then removes the custom agent's file, or the registry agent and its installed files.
    pub fn agent_remove(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(agent) = self.providers.iter().find(|p| p.id == id).cloned() else { return };
        let panel = cx.entity();
        let registry = matches!(agent.source, AgentSource::Registry { .. });
        let (id, name) = (agent.id.clone(), agent.name.clone());
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| {
                let (id, name) = (id.clone(), name.clone());
                let call = this.backend.call(cx, move |host, w| async move {
                    if registry {
                        ops::agent::agent_registry_remove(&host, id).await
                    } else {
                        ops::agent::agent_custom_remove(&host, &w, id).await
                    }
                });
                this.agents_change(
                    call,
                    move |this, (), cx| {
                        if registry {
                            this.load_registry(cx);
                        }
                        Some(format!("Removed {name}."))
                    },
                    cx,
                );
            })
        };
        let body = if registry {
            crate::locale::message(
                "Remove {name} from this computer? Its tasks stay, but can't continue until it is installed again.",
                "name",
                &agent.name,
            )
        } else {
            crate::locale::message("Remove \u{201c}{name}\u{201d} and its agent file?", "name", &agent.name)
        };
        let prompt = Prompt {
            title: crate::locale::message("Remove {name}", "name", &agent.name),
            body,
            input: None,
            choices: vec![Choice::new("Remove", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn agent_open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = cx.new(|cx| {
            TextareaState::new(window, cx).auto_grow(6, 16).placeholder("{ \"agent_servers\": { \u{2026} } }")
        });
        if let Some(page) = self.agents_page() {
            page.details = None;
            page.custom = None;
            page.import = Some(text);
        }
        cx.notify();
    }

    /// Imports the `agent_servers` of the pasted `acp.json`.
    pub fn agent_import(&mut self, cx: &mut Context<Self>) {
        let Some(text) = self.agents.as_ref().and_then(|p| p.import.as_ref()) else { return };
        let text = text.read(cx).value().to_string();
        let call =
            self.backend.call(cx, move |host, w| async move { ops::agent::agent_custom_import(&host, &w, text).await });
        self.agents_change(
            call,
            |this, outcomes, _| {
                if let Some(page) = this.agents_page() {
                    page.import = None;
                }
                Some(import_notice(&outcomes))
            },
            cx,
        );
    }

    /// Runs the agent's sign-in in a Terminal tab.
    pub fn agent_sign_in(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(agent) = self.providers.iter().find(|p| p.id == id) else { return };
        cx.emit(AgentPanelEvent::SignIn { agent: agent.id.clone(), name: agent.name.clone() });
        if let Some(page) = self.agents_page() {
            page.signing_in = true;
        }
    }

    /// Installs the missing CLI of built-in agent `id` with the command its card shows.
    pub fn agent_cli_install(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(command) = self.providers.iter().find(|p| p.id == id).and_then(|p| p.cli_install_command.clone())
        else {
            return;
        };
        let Some(page) = self.agents_page() else { return };
        if update_busy(page.updates.get(id)) {
            return;
        }
        let request = RequestId::next();
        page.updates.insert(id.to_owned(), Update::Installing(request));
        let (key, id) = (id.to_owned(), id.to_owned());
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_cli_install(&host, &w, id, command, request).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(page) = this.agents_page() {
                    let update = match result {
                        Ok(AgentCliInstallResult::Installed) => Some(Update::Installed),
                        Ok(AgentCliInstallResult::NodeRequired) => Some(Update::Failed(
                            crate::locale::text("Install Node.js with npm on the project host, then try again.")
                                .to_string(),
                        )),
                        Ok(AgentCliInstallResult::Error { code }) => {
                            Some(Update::Done(AgentCliUpdateResult::Error { code }))
                        }
                        Err(e) if e.kind == ide_core::error::ErrorKind::Cancelled => None,
                        Err(e) => Some(Update::Failed(e.message)),
                    };
                    match update {
                        Some(update) => page.updates.insert(key, update),
                        None => page.updates.remove(&key),
                    };
                }
                this.load_providers(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Stops [`Self::agent_cli_install`].
    pub fn agent_cli_cancel(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(Update::Installing(request)) = self.agents.as_ref().and_then(|p| p.updates.get(id)) else { return };
        let request = *request;
        self.backend
            .call(cx, move |host, _| async move {
                ops::project::cancel_request(&host, request);
                Ok(())
            })
            .detach();
    }

    /// Removes the copy of the CLI KaryoForge installed: the agent runs the one on PATH again.
    pub fn agent_cli_remove(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(page) = self.agents_page() else { return };
        if update_busy(page.updates.get(id)) {
            return;
        }
        page.updates.insert(id.to_owned(), Update::Removing);
        let (key, id) = (id.to_owned(), id.to_owned());
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_cli_remove_managed(&host, &w, id).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(page) = this.agents_page() {
                    match result {
                        Ok(()) => page.updates.remove(&key),
                        Err(e) => page.updates.insert(key, Update::Failed(e.message)),
                    };
                }
                this.load_providers(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Checks npm for a newer CLI, or installs the `offer`ed one.
    pub fn agent_cli_update(&mut self, id: &str, update: bool, cx: &mut Context<Self>) {
        let state = self.agents.as_ref().and_then(|p| p.updates.get(id));
        if update_busy(state) {
            return;
        }
        let offer = state.filter(|_| update).and_then(update_offer).map(|(offer, _)| offer.clone());
        let Some(page) = self.agents_page() else { return };
        page.updates.insert(id.to_owned(), if offer.is_some() { Update::Updating } else { Update::Checking });
        let (key, id) = (id.to_owned(), id.to_owned());
        let call = self.backend.call(cx, move |host, w| async move {
            let request = RequestId::next();
            match offer {
                Some(offer) => ops::agent::agent_cli_update(&host, &w, id, offer, request).await,
                None => ops::agent::agent_cli_update_check(&host, &w, id, request).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let updated = matches!(result, Ok(AgentCliUpdateResult::Updated { .. }));
                if let Some(page) = this.agents_page() {
                    page.updates.insert(
                        key,
                        match result {
                            Ok(result) => Update::Done(result),
                            Err(e) => Update::Failed(e.message),
                        },
                    );
                }
                if updated {
                    this.load_providers(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn agents_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.agents.as_ref()?;
        if let Some(details) = &page.details {
            return self.agent_details_view(details, window, cx);
        }
        if let Some(form) = &page.custom {
            return Some(self.agent_custom_view(form, cx));
        }
        if let Some(text) = &page.import {
            return Some(self.agent_import_view(text, cx));
        }
        let p = *theme::palette(cx);
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .child(
                Button::new("agent-agents-add")
                    .debug_selector(|| "agent-agents-add".into())
                    .small()
                    .primary()
                    .label("Add Custom Agent\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.agent_open_custom(window, cx))),
            )
            .child(
                Button::new("agent-agents-import")
                    .debug_selector(|| "agent-agents-import".into())
                    .small()
                    .ghost()
                    .label("Import from acp.json\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.agent_open_import(window, cx))),
            );
        let notice = page.notice.as_ref().map(|(text, failed)| {
            div()
                .debug_selector(|| "agent-agents-notice".into())
                .text_size(metrics::fs_small())
                .text_color(if *failed { p.danger } else { p.fg_secondary })
                .child(text.clone())
        });
        let query = page.search.read(cx).value().to_string();
        let shown: Vec<&AgentProvider> = self.providers.iter().filter(|a| matches(a, &query)).collect();
        let header = |label: &'static str| {
            div()
                .pt_1()
                .text_size(metrics::fs_small())
                .text_color(p.fg_secondary)
                .debug_selector(move || format!("agent-agents-section-{}", label.to_lowercase().replace(' ', "-")))
                .child(label)
                .into_any_element()
        };
        // The registry's agents not installed yet, after the built-ins not found.
        let offered: Vec<&RegistryAgent> = match &page.registry {
            Some(Ok(registry)) => registry
                .agents
                .iter()
                .filter(|r| r.installed.is_none() && !self.providers.iter().any(|p| p.id == r.id))
                .filter(|r| registry_matches(r, &query))
                .collect(),
            _ => Vec::new(),
        };
        let mut cards: Vec<AnyElement> = Vec::new();
        let installed: Vec<&AgentProvider> = shown.iter().copied().filter(|a| runnable(a)).collect();
        if !installed.is_empty() {
            cards.push(header("Installed"));
            cards.extend(installed.into_iter().map(|agent| self.agent_card(agent, page, cx)));
        }
        let missing: Vec<&AgentProvider> = shown.iter().copied().filter(|a| !runnable(a)).collect();
        if !missing.is_empty() || !offered.is_empty() {
            cards.push(header("Available"));
            cards.extend(missing.into_iter().map(|agent| self.agent_card(agent, page, cx)));
            cards.extend(offered.into_iter().map(|agent| self.registry_card(agent, page, cx)));
        }
        let registry_line = match &page.registry {
            None => Some(("Loading the ACP Registry\u{2026}".to_owned(), false)),
            Some(Err(e)) => Some((format!("Cannot load the ACP Registry: {e}"), true)),
            Some(Ok(registry)) => registry.warning.clone().map(|w| (w, false)),
        };
        let registry_line = registry_line.map(|(text, failed)| {
            div()
                .debug_selector(|| "agent-agents-registry-status".into())
                .text_size(metrics::fs_small())
                .text_color(if failed { p.danger } else { p.fg_muted })
                .child(text)
        });
        let empty = if self.providers.is_empty() {
            Some("Loading\u{2026}")
        } else if cards.is_empty() {
            Some("No agents match.")
        } else {
            None
        };
        Some(
            div()
                .id("agent-agents-page")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(toolbar)
                .child(div().debug_selector(|| "agent-agents-search".into()).child(Input::new(&page.search).small()))
                .children(notice)
                .when_some(empty, |d, text| d.child(div().text_color(p.fg_muted).child(text)))
                .children(cards)
                .children(registry_line)
                .into_any_element(),
        )
    }

    fn agent_card(&self, agent: &AgentProvider, page: &AgentsPage, cx: &mut Context<Self>) -> AnyElement {
        let mut pills = vec![
            crate::locale::text(match agent.source {
                AgentSource::Builtin => "Built-in",
                AgentSource::Custom if agent.base.is_some() => "Copy",
                AgentSource::Custom => "Custom",
                AgentSource::Registry { .. } => "ACP Registry",
            })
            .to_string(),
        ];
        let current = self.provider.as_deref() == Some(agent.id.as_str());
        if current {
            pills.push("New tasks".into());
        }
        if let AgentSource::Registry { update: Some(version), .. } = &agent.source {
            pills.push(format!("{version} is available"));
        }
        let probe = page.probes.get(&agent.id);
        let (status, failed) = match probe {
            Some(None) => ("Starting the agent\u{2026}".to_owned(), None),
            Some(Some(Ok(probe))) => (probe_summary(probe), Some(probe.error.is_some())),
            Some(Some(Err(e))) => (e.clone(), Some(true)),
            None => (provider_status(agent), Some(!agent.installed)),
        };
        let base = agent.base.as_ref().map(|base| {
            let name = self.providers.iter().find(|p| p.id == *base).map_or(base.as_str(), |p| p.name.as_str());
            crate::locale::message("Based on {name}", "name", name)
        });
        let status = base.map_or(status.clone(), |base| format!("{base} \u{b7} {status}"));
        let account = page.accounts.get(&agent.id).filter(|_| probe.is_none());
        let status = account.map_or(status.clone(), |a| format!("{status} \u{b7} {}", account_text(a)));
        let button = |kind: &str, label: &'static str, id: &str| {
            let selector = format!("agent-agents-{kind}-{id}");
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .label(crate::locale::text(label))
        };
        let mut actions = Vec::new();
        if agent.installed && !current {
            let id = agent.id.clone();
            actions.push(
                button("use", "Use for New Tasks", &agent.id)
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| this.agent_use_for_new_tasks(&id, cx)))
                    .into_any_element(),
            );
        }
        let id = agent.id.clone();
        actions.push(
            button("test", "Test Connection", &agent.id)
                .ghost()
                .disabled(probe.is_some_and(Option::is_none))
                .on_click(cx.listener(move |this, _, _, cx| this.agent_test(&id, cx)))
                .into_any_element(),
        );
        if agent.source == AgentSource::Builtin || agent.base.is_some() {
            let id = agent.id.clone();
            actions.push(
                button("configure", "Configure\u{2026}", &agent.id)
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| this.agent_open_details(&id, window, cx)))
                    .into_any_element(),
            );
        }
        if agent.can_duplicate {
            let id = agent.id.clone();
            actions.push(
                button("duplicate", "Duplicate\u{2026}", &agent.id)
                    .ghost()
                    .tooltip(crate::locale::text("Add a copy of this agent with its own environment and sign-in"))
                    .on_click(cx.listener(move |this, _, window, cx| this.agent_duplicate(&id, window, cx)))
                    .into_any_element(),
            );
        }
        if agent.can_sign_in {
            let id = agent.id.clone();
            actions.push(
                button(
                    "sign-in",
                    if account.is_some() { "Switch Account\u{2026}" } else { "Sign In\u{2026}" },
                    &agent.id,
                )
                .ghost()
                .when_some(agent.login_hint.clone(), |b, hint| b.tooltip(hint))
                .on_click(cx.listener(move |this, _, _, cx| this.agent_sign_in(&id, cx)))
                .into_any_element(),
            );
        }
        let update = page.updates.get(&agent.id);
        if matches!(update, Some(Update::Installing(_))) {
            let id = agent.id.clone();
            actions.push(
                button("cli-cancel", "Cancel", &agent.id)
                    .ghost()
                    .on_click(cx.listener(move |this, _, _, cx| this.agent_cli_cancel(&id, cx)))
                    .into_any_element(),
            );
        } else if agent.cli_install_command.is_some() {
            let id = agent.id.clone();
            actions.push(
                button("cli-install", "Install CLI", &agent.id)
                    .primary()
                    .disabled(update_busy(update))
                    .on_click(cx.listener(move |this, _, _, cx| this.agent_cli_install(&id, cx)))
                    .into_any_element(),
            );
        } else if agent.can_check_cli_update {
            let id = agent.id.clone();
            actions.push(
                button("check-update", "Check for Updates", &agent.id)
                    .ghost()
                    .disabled(update_busy(update))
                    .on_click(cx.listener(move |this, _, _, cx| this.agent_cli_update(&id, false, cx)))
                    .into_any_element(),
            );
            if let Some((offer, managed)) = update.and_then(update_offer) {
                let id = agent.id.clone();
                let label = if managed {
                    crate::locale::message("Install {version} in KaryoForge", "version", &offer.latest)
                } else {
                    crate::locale::message("Update to {version}", "version", &offer.latest)
                };
                let selector = format!("agent-agents-update-{}", agent.id);
                actions.push(
                    Button::new(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .small()
                        .primary()
                        .label(SharedString::from(label))
                        .on_click(cx.listener(move |this, _, _, cx| this.agent_cli_update(&id, true, cx)))
                        .into_any_element(),
                );
            }
            if uses_managed_cli(agent) {
                let id = agent.id.clone();
                actions.push(
                    button("cli-remove", "Remove KaryoForge Copy", &agent.id)
                        .ghost()
                        .disabled(update_busy(update))
                        .tooltip(crate::locale::text("Run the CLI found on PATH again"))
                        .on_click(cx.listener(move |this, _, _, cx| this.agent_cli_remove(&id, cx)))
                        .into_any_element(),
                );
            }
        }
        let install = page.installs.get(&agent.id);
        if let AgentSource::Registry { update: Some(version), .. } = &agent.source
            && install.is_none()
        {
            let id = agent.id.clone();
            let selector = format!("agent-agents-registry-update-{}", agent.id);
            actions.push(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .primary()
                    .label(SharedString::from(format!("Update to {version}")))
                    .on_click(cx.listener(move |this, _, _, cx| this.registry_install(&id, cx)))
                    .into_any_element(),
            );
        }
        if let Some(cancel) = install.map(|_| self.registry_cancel_button(&agent.id, cx)) {
            actions.push(cancel);
        }
        if agent.source != AgentSource::Builtin && install.is_none() {
            let id = agent.id.clone();
            actions.push(
                button("remove", "Remove", &agent.id)
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| this.agent_remove(&id, window, cx)))
                    .into_any_element(),
            );
        }
        let (status, failed) = match install {
            Some(install) => (install_text(install), None),
            None => (status, failed),
        };
        // The exact command Install CLI runs.
        let status = match agent.cli_install_command.as_ref().filter(|_| install.is_none()) {
            Some(command) => format!("{status}\n{command}"),
            None => status,
        };
        let (status, failed) = match update.map(update_text) {
            Some((text, bad)) => (format!("{status}\n{text}"), Some(failed == Some(true) || bad)),
            None => (status, failed),
        };
        self.mcp_card(
            format!("agent-agents-agent-{}", agent.id),
            agent.name.clone(),
            pills,
            agent.command.clone(),
            status,
            failed,
            actions,
            cx,
        )
    }

    fn registry_cancel_button(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let (id, selector) = (id.to_owned(), format!("agent-agents-registry-cancel-{id}"));
        Button::new(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .small()
            .ghost()
            .label("Cancel")
            .on_click(cx.listener(move |this, _, _, cx| this.registry_cancel(&id, cx)))
            .into_any_element()
    }

    /// A registry agent not installed yet: what it is, and Install.
    fn registry_card(&self, agent: &RegistryAgent, page: &AgentsPage, cx: &mut Context<Self>) -> AnyElement {
        let mut pills = vec!["ACP Registry".to_owned(), agent.version.clone()];
        pills.push(
            match agent.distribution {
                Some(RegistryDistribution::Binary) => "Binary",
                Some(RegistryDistribution::Npx) => "npm",
                Some(RegistryDistribution::Uvx) => "uv",
                None => "Unavailable here",
            }
            .to_owned(),
        );
        if agent.no_checksum {
            pills.push("No checksum".into());
        }
        let install = page.installs.get(&agent.id);
        let status = match install {
            Some(install) => install_text(install),
            None if agent.installing => "Installing in the background\u{2026}".to_owned(),
            None => "Not installed".to_owned(),
        };
        let mut actions = Vec::new();
        if install.is_some() {
            actions.push(self.registry_cancel_button(&agent.id, cx));
        } else if agent.distribution.is_some() && !agent.installing {
            let (id, selector) = (agent.id.clone(), format!("agent-agents-registry-install-{}", agent.id));
            actions.push(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .primary()
                    .label("Install")
                    .tooltip(SharedString::from(format!("Install {}", agent.name)))
                    .on_click(cx.listener(move |this, _, _, cx| this.registry_install(&id, cx)))
                    .into_any_element(),
            );
        }
        self.mcp_card(
            format!("agent-agents-registry-{}", agent.id),
            agent.name.clone(),
            pills,
            agent.description.clone(),
            status,
            None,
            actions,
            cx,
        )
    }

    fn agent_details_view(
        &self,
        details: &Details,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let agent = self.providers.iter().find(|p| p.id == details.id)?;
        let p = *theme::palette(cx);
        let base = agent.base.as_ref().and_then(|id| self.providers.iter().find(|p| p.id == *id));
        let mut fields: Vec<AnyElement> = vec![
            field(
                "Command:",
                "agent-agents-launch",
                div().text_size(metrics::fs_small()).child(agent.command.clone()).into_any_element(),
                None,
                cx,
            ),
            match &agent.command_read_only_reason {
                Some(reason) if !agent.command_editable => field(
                    "Executable:",
                    "agent-agents-details-command",
                    div()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(match base {
                            Some(base) => {
                                crate::locale::message("Runs the same command as {name}.", "name", &base.name)
                            }
                            None => read_only_text(reason).to_owned(),
                        })
                        .into_any_element(),
                    None,
                    cx,
                ),
                _ => field(
                    "Executable:",
                    "agent-agents-details-command",
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(div().flex_1().min_w_0().child(Input::new(&details.command).small()))
                        .children(installs_button(details))
                        .into_any_element(),
                    Some("Empty: found on PATH. Applies to new sessions."),
                    cx,
                ),
            },
        ];
        fields.extend(self.agent_provider_field(agent, self.details_model(details), cx));
        if agent.additional_args.is_some() {
            fields.push(field(
                "Additional arguments:",
                "agent-agents-details-args",
                Input::new(&details.args).small().into_any_element(),
                Some("Appended to the launch command. Quote values containing spaces."),
                cx,
            ));
        }
        fields.push(field(
            "Environment variables:",
            "agent-agents-details-env",
            Textarea::new(&details.env).into_any_element(),
            Some(match &agent.base {
                Some(base) => copy_env_hint(base),
                None => "Override the agent process environment. Applies to new sessions.",
            }),
            cx,
        ));
        let buttons = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .child(
                Button::new("agent-agents-details-apply")
                    .debug_selector(|| "agent-agents-details-apply".into())
                    .small()
                    .primary()
                    .label("Apply")
                    .disabled(details.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.agent_apply_details(cx))),
            )
            .child(
                Button::new("agent-agents-details-reset")
                    .debug_selector(|| "agent-agents-details-reset".into())
                    .small()
                    .ghost()
                    .label("Reset to Defaults")
                    .tooltip("Clear the executable, arguments and environment; Apply saves it")
                    .on_click(cx.listener(|this, _, window, cx| this.agent_reset_details(window, cx))),
            )
            .child(
                Button::new("agent-agents-details-cancel")
                    .debug_selector(|| "agent-agents-details-cancel".into())
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.agents_page() {
                            page.details = None;
                        }
                        cx.notify();
                    })),
            );
        Some(form_page(agent.name.clone(), fields, details.error.clone(), "agent-agents-details-error", buttons, cx))
    }

    fn agent_custom_view(&self, form: &CustomForm, cx: &mut Context<Self>) -> AnyElement {
        let mut fields = vec![field(
            "Name:",
            "agent-agents-custom-name",
            Input::new(&form.name).small().into_any_element(),
            None,
            cx,
        )];
        if form.base.is_none() {
            fields.push(field(
                "Command:",
                "agent-agents-custom-command",
                Input::new(&form.command).small().into_any_element(),
                Some("The executable that speaks the Agent Client Protocol on stdio."),
                cx,
            ));
            fields.push(field(
                "Arguments:",
                "agent-agents-custom-args",
                Input::new(&form.args).small().into_any_element(),
                None,
                cx,
            ));
        }
        fields.push(field(
            "Environment variables:",
            "agent-agents-custom-env",
            Textarea::new(&form.env).into_any_element(),
            form.base.as_ref().map(|(id, _)| copy_env_hint(id)),
            cx,
        ));
        let buttons = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                Button::new("agent-agents-custom-save")
                    .debug_selector(|| "agent-agents-custom-save".into())
                    .small()
                    .primary()
                    .label(crate::locale::text(if form.base.is_some() { "Duplicate" } else { "Add" }))
                    .on_click(cx.listener(|this, _, _, cx| this.agent_save_custom(cx))),
            )
            .child(
                Button::new("agent-agents-custom-cancel")
                    .debug_selector(|| "agent-agents-custom-cancel".into())
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.agents_page() {
                            page.custom = None;
                        }
                        cx.notify();
                    })),
            );
        let title = match &form.base {
            Some((_, name)) => crate::locale::message("Duplicate {name}", "name", name),
            None => "Add Custom Agent".into(),
        };
        form_page(title, fields, form.error.clone(), "agent-agents-custom-error", buttons, cx)
    }

    fn agent_import_view(&self, text: &Entity<TextareaState>, cx: &mut Context<Self>) -> AnyElement {
        let fields = vec![field(
            "acp.json:",
            "agent-agents-import-text",
            Textarea::new(text).into_any_element(),
            Some("Each entry of agent_servers becomes a custom agent. Agents with the same id are skipped."),
            cx,
        )];
        let buttons = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                Button::new("agent-agents-import-run")
                    .debug_selector(|| "agent-agents-import-run".into())
                    .small()
                    .primary()
                    .label("Import")
                    .on_click(cx.listener(|this, _, _, cx| this.agent_import(cx))),
            )
            .child(
                Button::new("agent-agents-import-cancel")
                    .debug_selector(|| "agent-agents-import-cancel".into())
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.agents_page() {
                            page.import = None;
                        }
                        cx.notify();
                    })),
            );
        form_page("Import from acp.json".into(), fields, None, "agent-agents-import-error", buttons, cx)
    }
}

/// A labelled field, with an optional hint under it.
/// The installs found, by version and path; picking one stages its path.
fn installs_button(details: &Details) -> Option<AnyElement> {
    let installs = details.executables.as_ref()?.installs.clone();
    if installs.is_empty() {
        return None;
    }
    let command = details.command.clone();
    Some(
        Button::new("agent-agents-details-installs")
            .debug_selector(|| "agent-agents-details-installs".into())
            .small()
            .outline()
            .dropdown_caret(true)
            .label(crate::locale::text("Installs"))
            .dropdown_menu(move |menu: PopupMenu, _, cx| {
                let current = command.read(cx).value().trim().to_owned();
                installs.iter().fold(menu.scrollable(true), |menu, install| {
                    let (command, path) = (command.clone(), install.path.clone());
                    menu.item(
                        PopupMenuItem::new(install_label(install))
                            .checked(if current.is_empty() { install.auto } else { install.path == current })
                            .on_click(move |_, window, cx| {
                                command.update(cx, |s, cx| s.set_value(path.clone(), window, cx));
                            }),
                    )
                })
            })
            .into_any_element(),
    )
}

/// `2.1.312  /usr/bin/claude  Installed by KaryoForge`.
fn install_label(install: &AgentExecutable) -> String {
    let mut label = match &install.version {
        Some(version) => format!("{version}  {}", install.path),
        None => install.path.clone(),
    };
    for (applies, note) in [(install.managed, "Installed by KaryoForge"), (install.auto, "Auto-detected")] {
        if applies {
            label.push_str("  ");
            label.push_str(&crate::locale::text(note));
        }
    }
    label
}

pub(super) fn field(
    label: &'static str,
    selector: &'static str,
    child: AnyElement,
    hint: Option<&'static str>,
    cx: &App,
) -> AnyElement {
    let p = *theme::palette(cx);
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(crate::locale::text(label)))
        .child(div().debug_selector(move || selector.into()).child(child))
        .when_some(hint, |d, hint| {
            d.child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(crate::locale::text(hint)))
        })
        .into_any_element()
}

/// A form in place of the list: its title, fields, error and buttons.
pub(super) fn form_page(
    title: String,
    fields: Vec<AnyElement>,
    error: Option<String>,
    error_selector: &'static str,
    buttons: Div,
    cx: &App,
) -> AnyElement {
    let p = *theme::palette(cx);
    div()
        .id("agent-agents-form")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap_2()
        .p_3()
        .child(div().text_color(p.fg_strong).child(title))
        .children(fields)
        .when_some(error, |d, error| {
            d.child(
                div()
                    .debug_selector(move || error_selector.into())
                    .text_size(metrics::fs_small())
                    .text_color(p.danger)
                    .child(error),
            )
        })
        .child(buttons)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_search_matches_every_word_of_name_or_id() {
        let agent: AgentProvider = serde_json::from_value(serde_json::json!({
            "id": "codex", "name": "Codex", "command": "codex", "program": "codex", "args": [],
            "defaultProgram": "codex", "defaultArgs": [], "loginHint": null, "commandOverridden": false,
            "commandEditable": true, "commandReadOnlyReason": null, "installed": false, "env": {},
            "config": [], "commands": [], "source": { "kind": "builtin" }
        }))
        .unwrap();
        assert!(matches(&agent, "") && matches(&agent, "COD") && matches(&agent, "codex co"));
        assert!(!matches(&agent, "codex claude"));
        assert!(!runnable(&agent));
        assert!(runnable(&AgentProvider { command_overridden: true, ..agent.clone() }));
        assert_eq!(provider_status(&agent), "Not found on PATH");
    }

    #[test]
    fn custom_agent_ids_are_slugs() {
        assert_eq!(slug("My Agent 2"), "my-agent-2");
        assert_eq!(slug("  --Fancy__name!! "), "fancy-name");
        assert_eq!(slug("!!!"), "");
    }

    #[test]
    fn environment_lines_need_a_name_and_an_equals_sign() {
        let env = parse_env("A=1\n\n B_2 = x=y \n").unwrap();
        assert_eq!(env.get("A").map(String::as_str), Some("1"));
        assert_eq!(env.get("B_2").map(String::as_str), Some("x=y"));
        assert_eq!(parse_env("B_2=x=y").unwrap().get("B_2").map(String::as_str), Some("x=y"));
        assert_eq!(parse_env("NOVALUE").unwrap_err(), "Expected NAME=value: NOVALUE");
        assert!(parse_env("1A=b").is_err());
        assert!(parse_env("A-B=c").is_err());
        assert_eq!(format_env(&parse_env("B=2\nA=1").unwrap()), "A=1\nB=2");
    }

    #[test]
    fn environment_values_are_read_back_as_they_are() {
        for value in [
            "C:\\a;D:\\b",
            "-----BEGIN-----\nkey=\n-----END-----\n",
            "a\r\nb",
            " x ",
            "'x'",
            "\"x\"",
            "it's\n\"a\"",
            "'x",
            "\"",
            "''a\n''",
            "C:\\dir\\",
            "",
        ] {
            let env = BTreeMap::from([("A".to_owned(), value.to_owned()), ("B".to_owned(), "2".to_owned())]);
            assert_eq!(parse_env(&format_env(&env)).unwrap(), env, "{value:?}");
        }
        let plain = BTreeMap::from([("A".to_owned(), "{\"a\": \"it's\"}".to_owned())]);
        assert_eq!(format_env(&plain), "A={\"a\": \"it's\"}");
        // Not a quoted value: text follows the closing quote, or there is none.
        assert_eq!(parse_env("A=\"x\" y\nB=1").unwrap()["A"], "\"x\" y");
        assert_eq!(parse_env("A='x\nB=1").unwrap()["A"], "'x");
        assert_eq!(parse_env("A = 'x\ny' \nB=1").unwrap()["A"], "x\ny");
        assert_eq!(parse_env("1A='x\ny'\nB=1").unwrap_err(), "Expected NAME=value: 1A='x\ny'");
    }

    #[test]
    fn import_and_update_texts() {
        let o = |name: &str, saved: bool, reason: &str| AcpImportOutcome {
            name: name.into(),
            id: name.into(),
            saved,
            reason: reason.into(),
        };
        assert_eq!(import_notice(&[]), "Imported nothing from acp.json.");
        assert_eq!(
            import_notice(&[o("a", true, ""), o("b", true, ""), o("c", false, "already exists")]),
            "Imported a, b from acp.json. Skipped c (already exists)."
        );
        let (text, bad) = update_text(&Update::Done(AgentCliUpdateResult::Error { code: "EACCES".into() }));
        assert!(bad && text.contains("EACCES"), "{text}");
        let (text, bad) = update_text(&Update::Done(AgentCliUpdateResult::Current { current: "1.0.0".into() }));
        assert!(!bad && text == "Installed: 1.0.0 \u{b7} No newer npm release.");
    }
}
