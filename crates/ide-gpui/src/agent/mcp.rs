//! MCP servers (`McpServersPage.tsx`, `McpPicker.tsx`, `mcpModel.ts`): the Agent Settings page that lists the
//! built-in IDE server and the Global (`settings.toml`) and Project (`.openidea/settings.toml`) servers, adds and
//! edits them as fields or JSON, tests them, approves Project servers written outside KaryoForge, and imports the
//! servers other agents' configs declare; and the composer's picker that turns servers on or off for one session.
//! Agent Settings' tabs and their switching live here too.

use super::AgentPanel;
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Selectable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    McpExternalSource, McpImportSelection, McpKeyValue, McpProbeResult, McpScope, McpServer, McpServerInput,
    McpTransport,
};
use ide_core::IdeResult;
use ide_host::ops;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// The built-in IDE server's name in per-session overrides.
pub const IDE_SERVER: &str = "openidea";

/// The tabs of Agent Settings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    Agents,
    Providers,
    Skills,
    Memory,
    Plugins,
    Mcp,
    Rules,
}

/// The MCP Servers page.
pub struct McpPage {
    /// `None` while the list is read.
    pub servers: Option<Result<Vec<McpServer>, String>>,
    /// Whether the built-in IDE server runs (Settings › Tools › MCP Server).
    pub ide_enabled: bool,
    pub show_tools: bool,
    pub browser: Option<super::mcp_catalog::Browser>,
    saving_tool: bool,
    /// Test results by server id; `None` while a test runs.
    pub probes: HashMap<String, Option<McpProbeResult>>,
    pub form: Option<McpForm>,
    pub discover: Option<Discover>,
    /// The last outcome, and whether it is an error.
    pub notice: Option<(String, bool)>,
}

/// Add or Configure, as fields or as a `mcpServers` JSON snippet.
pub struct McpForm {
    /// The server being configured; `None` when adding.
    pub editing: Option<McpServer>,
    pub scope: McpScope,
    pub transport: McpTransport,
    pub json: bool,
    pub name: Entity<InputState>,
    pub command: Entity<InputState>,
    pub args: Entity<InputState>,
    pub url: Entity<InputState>,
    pub agents: Entity<InputState>,
    pub env: Entity<TextareaState>,
    pub headers: Entity<TextareaState>,
    pub raw: Entity<TextareaState>,
    pub error: Option<String>,
    pub saving: bool,
}

/// Servers found in other agents' configs, to import.
pub struct Discover {
    /// `None` while the scan runs.
    pub sources: Option<Result<Vec<McpExternalSource>, String>>,
    /// Chosen servers as (source id, name).
    pub chosen: BTreeSet<(String, String)>,
    pub scope: McpScope,
    pub overwrite: bool,
}

/// Splits a command line into arguments; single or double quotes keep spaces.
pub fn split_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut started = false;
    let mut quote: Option<char> = None;
    for ch in text.trim().chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started || !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => current.push(ch),
        }
    }
    if started || !current.is_empty() {
        out.push(current);
    }
    out
}

/// Joins arguments so that [`split_args`] reads them back.
pub fn join_args(args: &[String]) -> String {
    args.iter().map(|a| quote_arg(a)).collect::<Vec<_>>().join(" ")
}

/// One argument as [`split_args`] reads it: in double quotes, or single quotes when it holds double ones; with both,
/// its runs of double quotes go in single quotes next to the rest in double quotes (adjacent quoted parts join).
fn quote_arg(a: &str) -> String {
    if !a.is_empty() && !a.chars().any(|c| c.is_whitespace() || c == '"' || c == '\'') {
        return a.to_owned();
    }
    if !a.contains('"') {
        return format!("\"{a}\"");
    }
    if !a.contains('\'') {
        return format!("'{a}'");
    }
    let mut out = String::new();
    let mut rest = a;
    while !rest.is_empty() {
        let quotes = rest.starts_with('"');
        let end = rest.find(|c: char| (c == '"') != quotes).unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        if quotes {
            out.push('\'');
            out.push_str(run);
            out.push('\'');
        } else {
            out.push('"');
            out.push_str(run);
            out.push('"');
        }
        rest = tail;
    }
    out
}

/// `KEY=value` (or `Name: value`) lines; blank lines and lines without a name are skipped.
pub fn parse_pairs(text: &str) -> Vec<McpKeyValue> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter_map(|line| {
            let at = match (line.find('='), line.find(':')) {
                (Some(e), Some(c)) => Some(e.min(c)),
                (e, c) => e.or(c),
            };
            let (name, value) = match at {
                Some(i) => (line[..i].trim(), line[i + 1..].trim()),
                None => (line, ""),
            };
            (!name.is_empty()).then(|| McpKeyValue { name: name.to_owned(), value: value.to_owned() })
        })
        .collect()
}

/// One `name{sep}value` line per pair.
pub fn format_pairs(pairs: &[McpKeyValue], sep: &str) -> String {
    pairs.iter().map(|kv| format!("{}{sep}{}", kv.name, kv.value)).collect::<Vec<_>>().join("\n")
}

/// Agent ids separated by commas or spaces, without repeats.
pub fn parse_agents(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == ',' || c.is_whitespace()).filter(|p| !p.is_empty()) {
        if !out.iter().any(|a| a == part) {
            out.push(part.to_owned());
        }
    }
    out
}

/// What a server runs or connects to.
pub fn endpoint(server: &McpServer) -> String {
    match server.transport {
        McpTransport::Stdio => {
            server.command.iter().cloned().chain(server.args.iter().cloned()).collect::<Vec<_>>().join(" ")
        }
        t => format!("{} \u{b7} {}", transport_label(t), server.url.as_deref().unwrap_or_default()),
    }
}

/// Everything a server would run or send, for the approval prompt.
pub fn definition_text(server: &McpServer) -> String {
    let pairs = |label: &str, items: &[McpKeyValue]| {
        let label = crate::locale::text(label);
        items.iter().map(|kv| format!("\n{label} {}={}", kv.name, kv.value)).collect::<String>()
    };
    let mut text = crate::locale::message(
        "\u{201c}{name}\u{201d} comes from this project's files and has not been approved.\n",
        "name",
        &server.name,
    );
    match server.transport {
        McpTransport::Stdio => {
            text += &format!("\n{} {}", crate::locale::text("Command:"), server.command.as_deref().unwrap_or_default());
            for arg in &server.args {
                text += &format!("\n{} {arg}", crate::locale::text("Arg:"));
            }
            text += &pairs("Env:", &server.env);
        }
        t => {
            text += &format!("\n{}: {}", transport_label(t), server.url.as_deref().unwrap_or_default());
            text += &pairs("Header:", &server.headers);
        }
    }
    text
}

pub fn transport_label(t: McpTransport) -> &'static str {
    match t {
        McpTransport::Stdio => "STDIO",
        McpTransport::Http => "HTTP",
        McpTransport::Sse => "SSE",
    }
}

/// What a test found: the server, its version, the time it took and its tools; or why it failed.
pub fn probe_summary(probe: &McpProbeResult) -> String {
    if !probe.ok {
        return probe.error.clone().unwrap_or_else(|| "Connection failed".to_owned());
    }
    let server = [probe.server_name.as_deref(), probe.server_version.as_deref()]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let head = if server.is_empty() {
        format!("Connected in {} ms", probe.duration_ms)
    } else {
        format!("Connected to {server} in {} ms", probe.duration_ms)
    };
    match probe.tools.len() {
        0 => format!("{head}, no tools advertised by this server."),
        n => {
            let names = probe.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ");
            format!("{head} \u{b7} {n} {}: {names}", if n == 1 { "tool" } else { "tools" })
        }
    }
}

/// A server as the `mcpServers` JSON snippet Edit as JSON starts from (a sample one when adding).
pub fn server_json(server: Option<&McpServer>) -> String {
    use serde_json::{Map, Value, json};
    let Some(server) = server else {
        let sample = json!({ "mcpServers": { "my-mcp-server": {
            "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "."]
        } } });
        return serde_json::to_string_pretty(&sample).unwrap_or_default();
    };
    let pairs = |kv: &[McpKeyValue]| Value::Object(kv.iter().map(|p| (p.name.clone(), json!(p.value))).collect());
    let mut entry = Map::new();
    match server.transport {
        McpTransport::Stdio => {
            entry.insert("type".into(), json!("stdio"));
            entry.insert("command".into(), json!(server.command.clone().unwrap_or_default()));
            if !server.args.is_empty() {
                entry.insert("args".into(), json!(server.args));
            }
            if !server.env.is_empty() {
                entry.insert("env".into(), pairs(&server.env));
            }
        }
        t => {
            entry.insert("type".into(), json!(if t == McpTransport::Http { "http" } else { "sse" }));
            entry.insert("url".into(), json!(server.url.clone().unwrap_or_default()));
            if !server.headers.is_empty() {
                entry.insert("headers".into(), pairs(&server.headers));
            }
        }
    }
    if !server.enabled {
        entry.insert("disabled".into(), json!(true));
    }
    if !server.agents.is_empty() {
        entry.insert("agents".into(), json!(server.agents));
    }
    serde_json::to_string_pretty(&json!({ "mcpServers": { server.name.clone(): entry } })).unwrap_or_default()
}

/// What Import from Project reports, by how many servers it added.
pub fn import_notice(added: usize) -> String {
    match added {
        0 => "No new MCP servers in the project's .mcp.json or .vscode/mcp.json.".to_owned(),
        1 => "Imported 1 MCP server from the project.".to_owned(),
        n => format!("Imported {n} MCP servers from the project."),
    }
}

/// Whether a server limited to `agents` serves `provider` (`foo-acp` counts as `foo`).
pub fn matches_agent(agents: &[String], provider: &str) -> bool {
    let norm = |id: &str| id.strip_suffix("-acp").unwrap_or(id).to_owned();
    agents.is_empty() || agents.iter().any(|a| a.trim() == provider || norm(a.trim()) == norm(provider))
}

/// The level a session's server comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ide,
    Project,
    Global,
}

/// Why a server can't be turned on for a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locked {
    IdeOff,
    Unapproved,
}

/// A server as one session sees it.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionItem {
    pub name: String,
    pub level: Level,
    pub detail: String,
    /// On by the settings for this agent.
    pub default_on: bool,
    /// On for this session.
    pub on: bool,
    /// The session differs from the settings.
    pub overridden: bool,
    pub locked: Option<Locked>,
}

/// The servers a session of `provider` gets: the IDE's own, then Project servers (which hide Global ones of the same
/// name), then Global ones, each on by its settings unless `overrides` says otherwise.
pub fn session_items(
    servers: &[McpServer],
    ide_enabled: bool,
    provider: &str,
    overrides: &BTreeMap<String, bool>,
) -> Vec<SessionItem> {
    let ide_override = overrides.get(IDE_SERVER).copied();
    let mut items = vec![SessionItem {
        name: IDE_SERVER.to_owned(),
        level: Level::Ide,
        detail: "Built-in IDE tools".to_owned(),
        default_on: ide_enabled,
        on: ide_enabled && ide_override.unwrap_or(true),
        overridden: ide_enabled && ide_override.is_some_and(|o| o != ide_enabled),
        locked: (!ide_enabled).then_some(Locked::IdeOff),
    }];
    let mut seen: BTreeSet<&str> = BTreeSet::from([IDE_SERVER]);
    let ordered = servers
        .iter()
        .filter(|s| s.scope == McpScope::Workspace)
        .chain(servers.iter().filter(|s| s.scope == McpScope::User));
    for srv in ordered {
        if !seen.insert(srv.name.as_str()) {
            continue;
        }
        let project = srv.scope == McpScope::Workspace;
        let default_on = !srv.unapproved && srv.enabled && matches_agent(&srv.agents, provider);
        let explicit = overrides.get(&srv.name).copied();
        items.push(SessionItem {
            name: srv.name.clone(),
            level: if project { Level::Project } else { Level::Global },
            detail: endpoint(srv),
            default_on,
            on: !srv.unapproved && explicit.unwrap_or(default_on),
            overridden: !srv.unapproved && explicit.is_some_and(|e| e != default_on),
            locked: srv.unapproved.then_some(Locked::Unapproved),
        });
    }
    items
}

/// Servers on for the session, and those that could be.
pub fn session_counts(items: &[SessionItem]) -> (usize, usize) {
    let open: Vec<_> = items.iter().filter(|i| i.locked.is_none()).collect();
    (open.iter().filter(|i| i.on).count(), open.len())
}

/// The session's overrides once `name` is turned `on`: an override equal to the default is dropped.
pub fn next_overrides(
    current: &BTreeMap<String, bool>,
    name: &str,
    default_on: bool,
    on: bool,
) -> BTreeMap<String, bool> {
    let mut next = current.clone();
    if on == default_on {
        next.remove(name);
    } else {
        next.insert(name.to_owned(), on);
    }
    next
}

impl AgentPanel {
    /// Opens Agent Settings on `tab`, reading what it shows.
    pub fn open_settings(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        self.import = None;
        self.automations_page = None;
        self.settings = Some(tab);
        match tab {
            SettingsTab::Mcp if self.mcp.is_none() => {
                self.mcp = Some(McpPage {
                    servers: None,
                    ide_enabled: false,
                    show_tools: false,
                    browser: None,
                    saving_tool: false,
                    probes: HashMap::new(),
                    form: None,
                    discover: None,
                    notice: None,
                });
                self.load_mcp(cx);
            }
            SettingsTab::Agents => self.open_agents_page(window, cx),
            SettingsTab::Providers => self.open_providers_page(cx),
            SettingsTab::Skills => self.open_skills_page(window, cx),
            SettingsTab::Memory => self.open_memory_page(window, cx),
            SettingsTab::Plugins => self.open_plugins_page(window, cx),
            SettingsTab::Rules if self.rules.is_none() => self.load_rules(window, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Opens Agent Settings, or closes it.
    pub fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            self.close_settings(cx);
        } else {
            self.open_settings(SettingsTab::Agents, window, cx);
        }
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.settings = None;
        self.agents = None;
        self.skills_page = None;
        self.memory_page = None;
        self.plugins_page = None;
        self.rules = None;
        self.mcp = None;
        cx.notify();
    }

    /// Reads the servers and whether the IDE's own runs, for the page and the composer's picker.
    pub(super) fn load_mcp(&mut self, cx: &mut Context<Self>) {
        let call = self.backend.call(cx, |host, w| async move {
            let servers = ops::agent::agent_mcp_list(&host, &w)?;
            Ok((servers, crate::backend::effective_settings(&host, &w).mcp_server.enabled))
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((servers, ide)) => {
                        this.mcp_catalog = Some((servers.clone(), ide));
                        if let Some(page) = this.mcp.as_mut() {
                            page.servers = Some(Ok(servers));
                            page.ide_enabled = ide;
                        }
                    }
                    Err(e) => {
                        if let Some(page) = this.mcp.as_mut() {
                            page.servers = Some(Err(e.message));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs a change that answers with the new list; `notice` says what it did, from the lists before and after.
    pub(super) fn mcp_change(
        &mut self,
        call: Task<IdeResult<Vec<McpServer>>>,
        notice: impl FnOnce(&[McpServer], &[McpServer]) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let before = this.mcp_servers().to_vec();
                match result {
                    Ok(servers) => {
                        let text = notice(&before, &servers);
                        let ide = this.mcp_catalog.as_ref().is_some_and(|c| c.1);
                        this.mcp_catalog = Some((servers.clone(), ide));
                        if let Some(page) = this.mcp.as_mut() {
                            page.servers = Some(Ok(servers));
                            if let Some(text) = text {
                                page.notice = Some((text, false));
                            }
                        }
                    }
                    Err(e) => {
                        if let Some(page) = this.mcp.as_mut() {
                            page.notice = Some((e.message, true));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The servers the page lists.
    pub fn mcp_servers(&self) -> &[McpServer] {
        match self.mcp.as_ref().and_then(|p| p.servers.as_ref()) {
            Some(Ok(servers)) => servers,
            _ => self.mcp_catalog.as_ref().map_or(&[], |c| &c.0),
        }
    }

    /// Turns a server on or off; turning on a Project server written outside KaryoForge approves it.
    pub fn mcp_set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let id = id.to_owned();
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_mcp_set_enabled(&host, &w, id, enabled) });
        self.mcp_change(call, |_, _| None, cx);
    }

    /// Asks with the whole definition, then approves and enables a Project server a repository brought along.
    pub fn mcp_approve(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.mcp_servers().iter().find(|s| s.id == id).cloned() else { return };
        let body = definition_text(&server);
        let panel = cx.entity();
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| this.mcp_set_enabled(&server.id, true, cx))
        };
        let prompt = Prompt {
            title: "Approve Project MCP Server".into(),
            body,
            input: None,
            choices: vec![Choice::new("Approve and Enable", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Asks, then deletes a server from its settings file.
    pub fn mcp_remove(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(server) = self.mcp_servers().iter().find(|s| s.id == id).cloned() else { return };
        let file = if server.scope == McpScope::Workspace { ".openidea/settings.toml" } else { "settings.toml" };
        let panel = cx.entity();
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| {
                let id = server.id.clone();
                let call =
                    this.backend.call(cx, move |host, w| async move { ops::agent::agent_mcp_remove(&host, &w, id) });
                this.mcp_change(call, |_, _| None, cx);
            })
        };
        let prompt = Prompt {
            title: "Delete MCP Server".into(),
            body: crate::locale::messages(
                "Delete \u{201c}{name}\u{201d} from {file}?",
                &[("name", &self.mcp_name(id)), ("file", file)],
            ),
            input: None,
            choices: vec![Choice::new("Delete", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn mcp_name(&self, id: &str) -> String {
        self.mcp_servers().iter().find(|s| s.id == id).map_or_else(|| id.to_owned(), |s| s.name.clone())
    }

    /// Connects to a server and lists its tools.
    pub fn mcp_test(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(page) = self.mcp.as_mut() else { return };
        page.probes.insert(id.to_owned(), None);
        let key = id.to_owned();
        let id = id.to_owned();
        let call = self
            .backend
            .call_trusted(cx, move |host, w| async move { ops::agent::agent_mcp_test(&host, &w, id).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let probe = result.unwrap_or_else(|e| McpProbeResult {
                    ok: false,
                    server_name: None,
                    server_version: None,
                    protocol_version: None,
                    tools: Vec::new(),
                    duration_ms: 0,
                    error: Some(e.message),
                });
                if let Some(page) = this.mcp.as_mut() {
                    page.probes.insert(key, Some(probe));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Copies the servers of the project's `.mcp.json` and `.vscode/mcp.json`; they stay off until turned on.
    pub fn mcp_import_project(&mut self, cx: &mut Context<Self>) {
        let call = self.backend.call(cx, |host, w| async move { ops::agent::agent_mcp_import(&host, &w) });
        self.mcp_change(call, |before, after| Some(import_notice(after.len().saturating_sub(before.len()))), cx);
    }

    /// Opens Add (`server` = `None`) or Configure, as fields or JSON.
    pub fn mcp_open_form(
        &mut self,
        server: Option<McpServer>,
        json: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = |value: String, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder(placeholder);
                state.set_value(value, window, cx);
                state
            })
        };
        let area =
            |value: String, placeholder: &'static str, rows: usize, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let mut state = TextareaState::new(window, cx).auto_grow(rows, 14).placeholder(placeholder);
                    state.set_value(value, window, cx);
                    state
                })
            };
        let s = server.as_ref();
        let form = McpForm {
            scope: s.map_or(McpScope::User, |s| s.scope),
            transport: s.map_or(McpTransport::Stdio, |s| s.transport),
            json,
            name: input(s.map(|s| s.name.clone()).unwrap_or_default(), "my-mcp-server", window, cx),
            command: input(s.and_then(|s| s.command.clone()).unwrap_or_default(), "npx", window, cx),
            args: input(s.map(|s| join_args(&s.args)).unwrap_or_default(), "-y @scope/server", window, cx),
            url: input(s.and_then(|s| s.url.clone()).unwrap_or_default(), "https://example.com/mcp", window, cx),
            agents: input(s.map(|s| s.agents.join(", ")).unwrap_or_default(), "All agents", window, cx),
            env: area(s.map(|s| format_pairs(&s.env, "=")).unwrap_or_default(), "KEY=value", 2, window, cx),
            headers: area(
                s.map(|s| format_pairs(&s.headers, ": ")).unwrap_or_default(),
                "Authorization: Bearer \u{2026}",
                2,
                window,
                cx,
            ),
            raw: area(server_json(s), "{ \"mcpServers\": { \u{2026} } }", 8, window, cx),
            editing: server,
            error: None,
            saving: false,
        };
        if let Some(page) = self.mcp.as_mut() {
            page.discover = None;
            page.form = Some(form);
        }
        cx.notify();
    }

    /// Saves the form: its fields, or its JSON.
    pub fn mcp_save_form(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.mcp.as_mut().and_then(|p| p.form.as_mut()) else { return };
        let text = |s: &Entity<InputState>| s.read(cx).value().trim().to_owned();
        let name = text(&form.name);
        let agents = parse_agents(&text(&form.agents));
        let scope = form.scope;
        let call = if form.json {
            let raw = form.raw.read(cx).value().to_string();
            let fallback =
                Some(name).filter(|n| !n.is_empty()).or_else(|| form.editing.as_ref().map(|s| s.name.clone()));
            self.backend.call(cx, move |host, w| async move {
                ops::agent::agent_mcp_save_json(&host, &w, scope, raw, fallback, agents)
            })
        } else {
            let (command, url) = (text(&form.command), text(&form.url));
            let missing = match form.transport {
                _ if name.is_empty() => Some("Enter a name for the server."),
                McpTransport::Stdio if command.is_empty() => Some("Enter the command that starts the server."),
                McpTransport::Http | McpTransport::Sse if url.is_empty() => Some("Enter the server's URL."),
                _ => None,
            };
            if let Some(missing) = missing {
                form.error = Some(missing.to_owned());
                cx.notify();
                return;
            }
            let stdio = form.transport == McpTransport::Stdio;
            let input = McpServerInput {
                id: form.editing.as_ref().map(|s| s.id.clone()),
                name,
                scope,
                transport: form.transport,
                enabled: form.editing.as_ref().is_none_or(|s| s.enabled),
                command: stdio.then_some(command),
                args: if stdio { split_args(&text(&form.args)) } else { Vec::new() },
                env: if stdio { parse_pairs(&form.env.read(cx).value()) } else { Vec::new() },
                url: (!stdio).then_some(url),
                headers: if stdio { Vec::new() } else { parse_pairs(&form.headers.read(cx).value()) },
                agents,
            };
            self.backend.call(cx, move |host, w| async move { ops::agent::agent_mcp_save(&host, &w, input) })
        };
        form.saving = true;
        form.error = None;
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(page) = this.mcp.as_mut() else { return };
                match result {
                    Ok(servers) => {
                        page.form = None;
                        page.servers = Some(Ok(servers.clone()));
                        let ide = this.mcp_catalog.as_ref().is_some_and(|c| c.1);
                        this.mcp_catalog = Some((servers, ide));
                    }
                    Err(e) => {
                        if let Some(form) = page.form.as_mut() {
                            form.saving = false;
                            form.error = Some(e.message);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Looks for the servers other agents' configs declare.
    pub fn mcp_discover(&mut self, cx: &mut Context<Self>) {
        let Some(page) = self.mcp.as_mut() else { return };
        page.form = None;
        page.discover =
            Some(Discover { sources: None, chosen: BTreeSet::new(), scope: McpScope::User, overwrite: false });
        let call =
            self.backend.call(cx, |host, w| async move { ops::agent::agent_mcp_discover_sources(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(d) = this.mcp.as_mut().and_then(|p| p.discover.as_mut()) {
                    d.sources = Some(result.map_err(|e| e.message));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Imports the chosen discovered servers into the chosen scope.
    pub fn mcp_import_selected(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.mcp.as_mut().and_then(|p| p.discover.take()) else { return };
        let selections: Vec<McpImportSelection> = d
            .chosen
            .iter()
            .map(|(source_id, name)| McpImportSelection { source_id: source_id.clone(), name: name.clone() })
            .collect();
        let (scope, overwrite) = (d.scope, d.overwrite);
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_mcp_import_selected(&host, &w, scope, selections, overwrite).await
        });
        self.mcp_change(
            call,
            move |before, after| {
                let added = after.len().saturating_sub(before.len());
                Some(match added {
                    0 => "Selected MCP servers are already configured in that scope.".to_owned(),
                    1 => "Imported 1 MCP server.".to_owned(),
                    n => format!("Imported {n} MCP servers."),
                })
            },
            cx,
        );
    }

    /// The MCP overrides of the shown task, or of the next new task.
    pub fn mcp_overrides(&self) -> BTreeMap<String, bool> {
        match self.selected.as_deref().and_then(|id| self.task(id)) {
            Some(task) => task.mcp_overrides.clone(),
            None => self.new_mcp.clone(),
        }
    }

    /// The servers the shown task, or the next new one, gets.
    pub fn session_mcp(&self) -> Option<Vec<SessionItem>> {
        let (servers, ide) = self.mcp_catalog.as_ref()?;
        let provider = match self.selected.as_deref().and_then(|id| self.task(id)) {
            Some(task) => task.provider.clone(),
            None => self.provider.clone().unwrap_or_default(),
        };
        Some(session_items(servers, *ide, &provider, &self.mcp_overrides()))
    }

    /// Sets the session's MCP overrides: the shown task's (it reloads when idle), or the next new task's.
    pub fn set_session_mcp(&mut self, overrides: BTreeMap<String, bool>, cx: &mut Context<Self>) {
        match self.selected.clone() {
            Some(task) => {
                let call = self.backend.call(cx, move |host, w| async move {
                    ops::agent::agent_set_mcp_overrides(&host, &w, task, overrides)
                });
                self.after(
                    call,
                    |this, task, cx| this.apply(ide_agent::AgentEvent::Task { task: Box::new(task) }, cx),
                    cx,
                );
            }
            None => self.new_mcp = overrides,
        }
        cx.notify();
    }

    /// Turns `name` on or off for the session.
    pub fn toggle_session_mcp(&mut self, name: &str, cx: &mut Context<Self>) {
        let Some(item) = self.session_mcp().into_iter().flatten().find(|i| i.name == name) else { return };
        if item.locked.is_some() {
            return;
        }
        let next = next_overrides(&self.mcp_overrides(), name, item.default_on, !item.on);
        self.set_session_mcp(next, cx);
    }

    /// The composer's MCP button label: how many servers the session gets.
    pub fn mcp_button_label(&self) -> String {
        match self.session_mcp() {
            Some(items) => {
                let (on, all) = session_counts(&items);
                format!("MCP {on}/{all}")
            }
            None => "MCP".to_owned(),
        }
    }

    /// The rows of the composer's MCP picker.
    pub(super) fn mcp_picker_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let Some(items) = self.session_mcp() else {
            return vec![div().px_2().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()];
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut level = None;
        for item in &items {
            if level != Some(item.level) {
                level = Some(item.level);
                rows.push(
                    div()
                        .px_2()
                        .pt_1()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(match item.level {
                            Level::Ide => "IDE",
                            Level::Project => "Project",
                            Level::Global => "Global",
                        })
                        .into_any_element(),
                );
            }
            let selector = format!("agent-mcp-session-{}", item.name);
            let name = item.name.clone();
            let detail = match item.locked {
                Some(Locked::IdeOff) => "Off in Settings".to_owned(),
                Some(Locked::Unapproved) => "Approve\u{2026}".to_owned(),
                None if item.overridden => "Session".to_owned(),
                None => String::new(),
            };
            let locked = item.locked;
            rows.push(
                div()
                    .id(SharedString::from(selector.clone()))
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
                    .child(div().w(px(14.)).flex_none().child(if item.on { "\u{2713}" } else { "" }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_color(if locked.is_some() { p.fg_muted } else { p.fg })
                                    .child(item.name.clone()),
                            )
                            .when(!item.detail.is_empty(), |d| {
                                d.child(
                                    div()
                                        .truncate()
                                        .text_size(metrics::fs_small())
                                        .text_color(p.fg_muted)
                                        .child(item.detail.clone()),
                                )
                            }),
                    )
                    .child(div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(detail))
                    .on_click(cx.listener(move |this, _, window, cx| match locked {
                        None => this.toggle_session_mcp(&name, cx),
                        Some(_) => {
                            this.picker = None;
                            this.select(None, cx);
                            this.open_settings(SettingsTab::Mcp, window, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }
        let overridden = items.iter().any(|i| i.overridden);
        rows.push(
            div()
                .flex()
                .flex_row()
                .gap_1()
                .px_1()
                .pt_1()
                .child(
                    Button::new("agent-mcp-session-reset")
                        .debug_selector(|| "agent-mcp-session-reset".into())
                        .small()
                        .ghost()
                        .label("Reset to Defaults")
                        .disabled(!overridden)
                        .on_click(cx.listener(|this, _, _, cx| this.set_session_mcp(BTreeMap::new(), cx))),
                )
                .child(
                    Button::new("agent-mcp-session-settings")
                        .debug_selector(|| "agent-mcp-session-settings".into())
                        .small()
                        .ghost()
                        .label("MCP Connections\u{2026}")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.picker = None;
                            this.select(None, cx);
                            this.open_settings(SettingsTab::Mcp, window, cx);
                        })),
                )
                .into_any_element(),
        );
        rows
    }

    /// Agent Settings with its tabs, while open in place of the task list.
    pub(super) fn settings_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let tab = self.settings?;
        let p = *theme::palette(cx);
        let tab_button = |id: &'static str, label: &'static str, this: SettingsTab, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .ghost()
                .selected(tab == this)
                .label(label)
                .on_click(cx.listener(move |panel, _, window, cx| panel.open_settings(this, window, cx)))
        };
        let tabs = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .px_3()
            .pt_2()
            .child(tab_button("agent-settings-tab-agents", "Agents", SettingsTab::Agents, cx))
            .child(tab_button("agent-settings-tab-providers", "Providers", SettingsTab::Providers, cx))
            .child(tab_button("agent-settings-tab-skills", "Skills", SettingsTab::Skills, cx))
            .child(tab_button("agent-settings-tab-memory", "Memory", SettingsTab::Memory, cx))
            .child(tab_button("agent-settings-tab-plugins", "Plugins", SettingsTab::Plugins, cx))
            .child(tab_button("agent-settings-tab-mcp", "MCP Servers", SettingsTab::Mcp, cx))
            .child(tab_button("agent-settings-tab-rules", "Command Rules", SettingsTab::Rules, cx));
        let body = match tab {
            SettingsTab::Agents => self.agents_view(window, cx),
            SettingsTab::Providers => self.providers_view(cx),
            SettingsTab::Skills => self.skills_view(window, cx),
            SettingsTab::Memory => self.memory_view(window, cx),
            SettingsTab::Plugins => self.plugins_view(window, cx),
            SettingsTab::Mcp => self.mcp_view(window, cx),
            SettingsTab::Rules => self.rules_view(cx),
        }
        .unwrap_or_else(|| div().flex_1().p_3().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element());
        Some(div().flex_1().min_h_0().flex().flex_col().child(tabs).child(body).into_any_element())
    }

    fn mcp_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.mcp.as_ref()?;
        if let Some(browser) = &page.browser {
            return Some(self.mcp_registry_view(browser, cx));
        }
        if page.form.is_some() {
            return self.mcp_form_view(window, cx);
        }
        if page.discover.is_some() {
            return self.mcp_discover_view(cx);
        }
        let p = *theme::palette(cx);
        let toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .child(
                Button::new("agent-mcp-add")
                    .debug_selector(|| "agent-mcp-add".into())
                    .small()
                    .primary()
                    .label("Add Server\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.mcp_open_form(None, false, window, cx))),
            )
            .child(
                Button::new("agent-mcp-add-json")
                    .debug_selector(|| "agent-mcp-add-json".into())
                    .small()
                    .ghost()
                    .label("Add from JSON\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.mcp_open_form(None, true, window, cx))),
            )
            .child(
                Button::new("agent-mcp-import-project")
                    .debug_selector(|| "agent-mcp-import-project".into())
                    .small()
                    .ghost()
                    .label("Import from Project")
                    .tooltip("Copy the servers of the project's .mcp.json and .vscode/mcp.json; they stay off until turned on")
                    .on_click(cx.listener(|this, _, _, cx| this.mcp_import_project(cx))),
            )
            .child(
                Button::new("agent-mcp-browse")
                    .debug_selector(|| "agent-mcp-browse".into())
                    .small()
                    .ghost()
                    .label("Browse Registry…")
                    .on_click(cx.listener(|this, _, window, cx| this.browse_mcp(window, cx))),
            )
            .child(
                Button::new("agent-mcp-discover")
                    .debug_selector(|| "agent-mcp-discover".into())
                    .small()
                    .ghost()
                    .label("Import from Agents\u{2026}")
                    .tooltip("Servers other agents' configs declare")
                    .on_click(cx.listener(|this, _, _, cx| this.mcp_discover(cx))),
            );
        let notice = page.notice.clone().map(|(text, error)| {
            div()
                .debug_selector(|| "agent-mcp-notice".into())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .child(div().flex_1().text_color(if error { p.danger } else { p.fg }).child(text))
                .child(super::icon_button("agent-mcp-notice-close", "close", "Dismiss", cx).on_click(cx.listener(
                    |this, _, _, cx| {
                        if let Some(page) = this.mcp.as_mut() {
                            page.notice = None;
                        }
                        cx.notify();
                    },
                )))
        });
        let ide = self.mcp_card(
            "agent-mcp-ide".into(),
            IDE_SERVER.into(),
            vec!["Built-in IDE".into(), "All agents".into()],
            "KaryoForge's code intelligence, diagnostics, refactorings and run configurations.".into(),
            if page.ide_enabled {
                "Enabled"
            } else {
                "Off \u{2014} turn on in Settings \u{203a} Tools \u{203a} MCP Server"
            }
            .into(),
            None,
            Vec::new(),
            cx,
        );
        let servers: Vec<AnyElement> = match &page.servers {
            None => vec![div().text_color(p.fg_muted).child("Loading\u{2026}").into_any_element()],
            Some(Err(e)) => vec![div().text_color(p.danger).child(e.clone()).into_any_element()],
            Some(Ok(servers)) => {
                let mut out = Vec::new();
                for (scope, title, empty) in [
                    (McpScope::Workspace, "Project (.openidea/settings.toml)", "No Project servers"),
                    (McpScope::User, "Global (settings.toml)", "No Global servers"),
                ] {
                    out.push(
                        div()
                            .pt_2()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_muted)
                            .child(title)
                            .into_any_element(),
                    );
                    if scope == McpScope::Workspace {
                        out.push(
                            div()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child("Servers added to the settings file outside KaryoForge stay off until turned on here.")
                                .into_any_element(),
                        );
                    }
                    let listed: Vec<&McpServer> = servers.iter().filter(|s| s.scope == scope).collect();
                    if listed.is_empty() {
                        out.push(div().text_color(p.fg_muted).child(empty).into_any_element());
                    }
                    for srv in listed {
                        out.push(self.mcp_server_card(srv, servers, page, cx));
                    }
                }
                out
            }
        };
        Some(
            div()
                .id("agent-mcp")
                .debug_selector(|| "agent-mcp".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(
                    div()
                        .text_color(p.fg_muted)
                        .child("MCP servers give agents tools for files, databases, APIs and more."),
                )
                .child(toolbar)
                .children(notice)
                .child(ide)
                .child(
                    Button::new("agent-ide-tools")
                        .debug_selector(|| "agent-ide-tools".into())
                        .small()
                        .ghost()
                        .label(if page.show_tools { "Hide built-in tools" } else { "Choose built-in tools…" })
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(page) = this.mcp.as_mut() {
                                page.show_tools = !page.show_tools;
                                cx.notify();
                            }
                        })),
                )
                .when(page.show_tools, |d| d.child(self.builtin_tools(page.saving_tool, cx)))
                .children(servers)
                .into_any_element(),
        )
    }

    fn builtin_tools(&self, saving: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let host = &self.backend.host;
        let disabled = host.global_settings.effective().mcp_server.disabled_tools;
        let mut list = div()
            .flex()
            .flex_col()
            .gap_1()
            .child("Applies to all clients. Project trust and confirmation rules still apply.");
        for (area, group) in ide_host::mcp::tool_groups(host) {
            list = list.child(div().pt_2().text_color(p.fg_strong).child(area));
            for tool in group {
                let name = tool.name;
                let selector = format!("agent-ide-tool-{name}");
                let on = !disabled.contains(&name);
                let label = format!("{} {name}", if on { "✓" } else { "○" });
                list = list.child(
                    Button::new(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .small()
                        .ghost()
                        .label(label)
                        .tooltip(tool.description)
                        .disabled(saving)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let Some(page) = this.mcp.as_mut().filter(|p| !p.saving_tool) else { return };
                            page.saving_tool = true;
                            let call = crate::mcp::set_tool_enabled(&this.backend, name.clone(), !on, cx);
                            cx.spawn(async move |this, cx| {
                                let result = call.await;
                                this.update(cx, |this, cx| {
                                    if let Some(page) = this.mcp.as_mut() {
                                        page.saving_tool = false;
                                        page.notice = result.err().map(|e| (e.message, true));
                                    }
                                    cx.notify();
                                })
                                .ok();
                            })
                            .detach();
                            cx.notify();
                        })),
                );
            }
        }
        list.into_any_element()
    }

    fn mcp_server_card(
        &self,
        srv: &McpServer,
        all: &[McpServer],
        page: &McpPage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut pills = vec![transport_label(srv.transport).to_owned()];
        let other = if srv.scope == McpScope::Workspace { McpScope::User } else { McpScope::Workspace };
        if all.iter().any(|s| s.scope == other && s.name == srv.name) {
            pills.push(
                if srv.scope == McpScope::Workspace { "Overrides Global" } else { "Overridden by Project" }.into(),
            );
        }
        if srv.unapproved {
            pills.push("Needs Approval".into());
        }
        if let Some(plugin) = srv.plugin_name.as_ref().or(srv.plugin_id.as_ref()) {
            pills.push(format!("from plugin {plugin}"));
        }
        pills.push(if srv.agents.is_empty() { "All agents".to_owned() } else { srv.agents.join(", ") });
        let probe = page.probes.get(&srv.id);
        let status = match probe {
            Some(None) => "Testing connection\u{2026}".to_owned(),
            Some(Some(probe)) => probe_summary(probe),
            None if srv.unapproved => "Needs approval".to_owned(),
            None if srv.enabled => "Enabled".to_owned(),
            None => "Disabled".to_owned(),
        };
        let failed = probe.and_then(|p| p.as_ref()).map(|p| !p.ok);
        let mut actions = Vec::new();
        if srv.plugin_id.is_none() {
            let id = srv.id.clone();
            let on = srv.enabled && !srv.unapproved;
            let unapproved = srv.unapproved;
            let selector = format!("agent-mcp-toggle-{}", srv.id);
            actions.push(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .when(srv.unapproved, |b| b.primary())
                    .when(!srv.unapproved, |b| b.ghost())
                    .label(if on { "Disable" } else { "Enable" })
                    .when(srv.unapproved, |b| b.tooltip("Approve this Project server and turn it on"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if unapproved { this.mcp_approve(&id, window, cx) } else { this.mcp_set_enabled(&id, !on, cx) }
                    }))
                    .into_any_element(),
            );
            let (id, selector) = (srv.id.clone(), format!("agent-mcp-test-{}", srv.id));
            actions.push(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .ghost()
                    .label(if failed == Some(true) { "Retry Connection" } else { "Test Connection" })
                    .disabled(probe.is_some_and(Option::is_none))
                    .on_click(cx.listener(move |this, _, _, cx| this.mcp_test(&id, cx)))
                    .into_any_element(),
            );
            let (server, selector) = (srv.clone(), format!("agent-mcp-edit-{}", srv.id));
            actions.push(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .ghost()
                    .label("Configure\u{2026}")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.mcp_open_form(Some(server.clone()), false, window, cx)
                    }))
                    .into_any_element(),
            );
            let (server, selector) = (srv.clone(), format!("agent-mcp-json-{}", srv.id));
            actions.push(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .ghost()
                    .label("Edit as JSON\u{2026}")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.mcp_open_form(Some(server.clone()), true, window, cx)
                    }))
                    .into_any_element(),
            );
            let (id, selector) = (srv.id.clone(), format!("agent-mcp-remove-{}", srv.id));
            actions.push(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .ghost()
                    .label("Delete Server")
                    .on_click(cx.listener(move |this, _, window, cx| this.mcp_remove(&id, window, cx)))
                    .into_any_element(),
            );
        }
        self.mcp_card(
            format!("agent-mcp-server-{}", srv.id),
            srv.name.clone(),
            pills,
            endpoint(srv),
            status,
            failed,
            actions,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn mcp_card(
        &self,
        selector: String,
        name: String,
        pills: Vec<String>,
        detail: String,
        status: String,
        failed: Option<bool>,
        actions: Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let status_selector = format!("{selector}-status");
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(div().mr_1().text_color(p.fg_strong).child(name))
                    .children(pills.into_iter().map(|pill| {
                        div()
                            .px_1()
                            .rounded(metrics::control_radius())
                            .border_1()
                            .border_color(p.border)
                            .text_size(metrics::fs_tiny())
                            .text_color(p.fg_secondary)
                            .child(pill)
                    })),
            )
            .when(!detail.is_empty(), |d| {
                d.child(div().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(detail))
            })
            .child(
                div()
                    .debug_selector(move || status_selector)
                    .text_size(metrics::fs_small())
                    .text_color(match failed {
                        Some(true) => p.danger,
                        _ => p.fg_secondary,
                    })
                    .child(status),
            )
            .when(!actions.is_empty(), |d| d.child(div().flex().flex_row().flex_wrap().gap_1().children(actions)))
            .into_any_element()
    }

    fn mcp_form_view(&self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let form = self.mcp.as_ref()?.form.as_ref()?;
        let p = *theme::palette(cx);
        let editing = form.editing.is_some();
        let field = |label: &'static str, selector: &'static str, child: AnyElement, hint: Option<&'static str>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(label))
                .child(div().debug_selector(move || selector.into()).child(child))
                .when_some(hint, |d, hint| {
                    d.child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(hint))
                })
        };
        let choice = |id: &'static str, label: &'static str, on: bool, disabled: bool| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .label(label)
                .disabled(disabled)
                .map(|b| if on { b.primary() } else { b.ghost() })
        };
        let set = |f: fn(&mut McpForm)| {
            cx.listener(move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
                if let Some(form) = this.mcp.as_mut().and_then(|p| p.form.as_mut()) {
                    f(form);
                }
                cx.notify();
            })
        };
        let mode = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(choice("agent-mcp-form-mode-form", "Form", !form.json, false).on_click(set(|f| f.json = false)))
            .child(choice("agent-mcp-form-mode-json", "JSON", form.json, false).on_click(set(|f| f.json = true)));
        let scope = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .child(
                choice("agent-mcp-form-scope-user", "User (Global settings)", form.scope == McpScope::User, editing)
                    .on_click(set(|f| f.scope = McpScope::User)),
            )
            .child(
                choice(
                    "agent-mcp-form-scope-workspace",
                    "Workspace (.openidea/settings.toml)",
                    form.scope == McpScope::Workspace,
                    editing,
                )
                .on_click(set(|f| f.scope = McpScope::Workspace)),
            );
        let mut fields: Vec<AnyElement> =
            vec![field("Scope:", "agent-mcp-form-scope", scope.into_any_element(), None).into_any_element()];
        if form.json {
            fields.push(
                field(
                    "JSON:",
                    "agent-mcp-form-json",
                    Textarea::new(&form.raw).into_any_element(),
                    Some("Accepts mcpServers, servers, or a single server JSON object."),
                )
                .into_any_element(),
            );
        } else {
            let transport = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .gap_1()
                .child(
                    choice(
                        "agent-mcp-form-transport-stdio",
                        "stdio (Local Command)",
                        form.transport == McpTransport::Stdio,
                        false,
                    )
                    .on_click(set(|f| f.transport = McpTransport::Stdio)),
                )
                .child(
                    choice(
                        "agent-mcp-form-transport-http",
                        "http (Streamable HTTP)",
                        form.transport == McpTransport::Http,
                        false,
                    )
                    .on_click(set(|f| f.transport = McpTransport::Http)),
                )
                .child(
                    choice(
                        "agent-mcp-form-transport-sse",
                        "sse (Server-Sent Events)",
                        form.transport == McpTransport::Sse,
                        false,
                    )
                    .on_click(set(|f| f.transport = McpTransport::Sse)),
                );
            fields.push(
                field("Name:", "agent-mcp-form-name", Input::new(&form.name).small().into_any_element(), None)
                    .into_any_element(),
            );
            fields.push(
                field("Type:", "agent-mcp-form-transport", transport.into_any_element(), None).into_any_element(),
            );
            if form.transport == McpTransport::Stdio {
                fields.push(
                    field(
                        "Command:",
                        "agent-mcp-form-command",
                        Input::new(&form.command).small().into_any_element(),
                        None,
                    )
                    .into_any_element(),
                );
                fields.push(
                    field("Arguments:", "agent-mcp-form-args", Input::new(&form.args).small().into_any_element(), None)
                        .into_any_element(),
                );
                fields.push(
                    field(
                        "Environment variables:",
                        "agent-mcp-form-env",
                        Textarea::new(&form.env).into_any_element(),
                        Some("One KEY=VALUE entry per line."),
                    )
                    .into_any_element(),
                );
            } else {
                fields.push(
                    field("URL:", "agent-mcp-form-url", Input::new(&form.url).small().into_any_element(), None)
                        .into_any_element(),
                );
                fields.push(
                    field(
                        "HTTP headers:",
                        "agent-mcp-form-headers",
                        Textarea::new(&form.headers).into_any_element(),
                        Some("One Header: Value entry per line."),
                    )
                    .into_any_element(),
                );
            }
        }
        fields.push(
            field(
                "Agents:",
                "agent-mcp-form-agents",
                Input::new(&form.agents).small().into_any_element(),
                Some("Leave empty to enable for all agents, or list agent ids separated by commas."),
            )
            .into_any_element(),
        );
        Some(
            div()
                .id("agent-mcp-form")
                .debug_selector(|| "agent-mcp-form".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_3()
                .p_3()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().text_color(p.fg_strong).child(if editing {
                            "Configure MCP Server"
                        } else {
                            "Add MCP Server"
                        }))
                        .child(mode),
                )
                .child(
                    div()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child("Configure via structured fields or paste a standard mcpServers JSON snippet."),
                )
                .children(fields)
                .when_some(form.error.clone(), |d, e| {
                    d.child(div().debug_selector(|| "agent-mcp-form-error".into()).text_color(p.danger).child(e))
                })
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .child(
                            Button::new("agent-mcp-form-save")
                                .debug_selector(|| "agent-mcp-form-save".into())
                                .small()
                                .primary()
                                .label(if editing { "Save" } else { "Add" })
                                .disabled(form.saving)
                                .on_click(cx.listener(|this, _, _, cx| this.mcp_save_form(cx))),
                        )
                        .child(
                            Button::new("agent-mcp-form-cancel")
                                .debug_selector(|| "agent-mcp-form-cancel".into())
                                .small()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(page) = this.mcp.as_mut() {
                                        page.form = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }

    fn mcp_discover_view(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.mcp.as_ref()?;
        let d = page.discover.as_ref()?;
        let p = *theme::palette(cx);
        let configured = |scope: McpScope, name: &str| {
            self.mcp_servers().iter().any(|s| s.scope == scope && s.name == name && s.plugin_id.is_none())
        };
        let entity = cx.entity();
        let entity = &entity;
        let body: Vec<AnyElement> = match &d.sources {
            None => vec![div().text_color(p.fg_muted).child("Looking for MCP configs\u{2026}").into_any_element()],
            Some(Err(e)) => vec![div().text_color(p.danger).child(e.clone()).into_any_element()],
            Some(Ok(sources)) if sources.iter().all(|s| s.servers.is_empty()) => vec![
                div()
                    .debug_selector(|| "agent-mcp-discover-empty".into())
                    .text_color(p.fg_muted)
                    .child("No MCP servers found in other agents' configs.")
                    .into_any_element(),
            ],
            Some(Ok(sources)) => sources
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.servers.is_empty())
                .flat_map(|(si, src)| {
                    let head = div()
                        .pt_2()
                        .flex()
                        .flex_col()
                        .child(div().text_color(p.fg_strong).child(src.label.clone()))
                        .child(
                            div()
                                .truncate()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child(src.path.0.display().to_string()),
                        )
                        .into_any_element();
                    let rows = src.servers.iter().enumerate().map(move |(i, srv)| {
                        let key = (src.id.clone(), srv.name.clone());
                        let chosen = d.chosen.contains(&key);
                        let panel = entity.clone();
                        let selector = format!("agent-mcp-discover-{si}-{i}");
                        let mut tags = vec![transport_label(srv.transport).to_owned()];
                        if configured(McpScope::User, &srv.name) {
                            tags.push("In Global".into());
                        }
                        if configured(McpScope::Workspace, &srv.name) {
                            tags.push("In Project".into());
                        }
                        if !srv.env_keys.is_empty() {
                            tags.push(format!("{} env", srv.env_keys.len()));
                        }
                        if !srv.header_keys.is_empty() {
                            tags.push(format!("{} headers", srv.header_keys.len()));
                        }
                        div()
                            .debug_selector(move || selector.clone())
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                Checkbox::new(SharedString::from(format!("agent-mcp-discover-check-{si}-{i}")))
                                    .checked(chosen)
                                    .label(srv.name.clone())
                                    .on_click(move |_, _, cx| {
                                        let key = key.clone();
                                        panel.update(cx, |this, cx| {
                                            if let Some(d) = this.mcp.as_mut().and_then(|p| p.discover.as_mut())
                                                && !d.chosen.remove(&key)
                                            {
                                                d.chosen.insert(key);
                                            }
                                            cx.notify();
                                        })
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_muted)
                                    .child(tags.join(" \u{b7} ")),
                            )
                            .into_any_element()
                    });
                    std::iter::once(head).chain(rows).collect::<Vec<_>>()
                })
                .collect(),
        };
        let count = d.chosen.len();
        let scope_button = |id: &'static str, label: &'static str, scope: McpScope, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .map(|b| if d.scope == scope { b.primary() } else { b.ghost() })
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(d) = this.mcp.as_mut().and_then(|p| p.discover.as_mut()) {
                        d.scope = scope;
                    }
                    cx.notify();
                }))
        };
        Some(
            div()
                .id("agent-mcp-discover-page")
                .debug_selector(|| "agent-mcp-discover-page".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(div().text_color(p.fg_strong).child("Import MCP Servers from Agent Configs"))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .child(scope_button("agent-mcp-discover-scope-user", "Into Global", McpScope::User, cx))
                        .child(scope_button(
                            "agent-mcp-discover-scope-workspace",
                            "Into Project",
                            McpScope::Workspace,
                            cx,
                        ))
                        .child(
                            Checkbox::new("agent-mcp-discover-overwrite")
                                .checked(d.overwrite)
                                .label("Overwrite existing")
                                .on_click({
                                    let panel = cx.entity();
                                    move |_, _, cx| {
                                        panel.update(cx, |this, cx| {
                                            if let Some(d) = this.mcp.as_mut().and_then(|p| p.discover.as_mut()) {
                                                d.overwrite = !d.overwrite;
                                            }
                                            cx.notify();
                                        })
                                    }
                                }),
                        ),
                )
                .children(body)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap_1()
                        .pt_2()
                        .child(
                            Button::new("agent-mcp-import-selected")
                                .debug_selector(|| "agent-mcp-import-selected".into())
                                .small()
                                .primary()
                                .label(if count > 0 {
                                    format!("Import Selected ({count})")
                                } else {
                                    "Import Selected".into()
                                })
                                .disabled(count == 0)
                                .on_click(cx.listener(|this, _, _, cx| this.mcp_import_selected(cx))),
                        )
                        .child(
                            Button::new("agent-mcp-discover-close")
                                .debug_selector(|| "agent-mcp-discover-close".into())
                                .small()
                                .ghost()
                                .label("Cancel")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(page) = this.mcp.as_mut() {
                                        page.discover = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argument_with_both_quotes_and_a_space_survives_a_save() {
        let args = vec![r#"say "it's" now"#.to_owned(), "plain".to_owned(), String::new(), "a'b".to_owned()];
        assert_eq!(split_args(&join_args(&args)), args);
    }
    use core::prelude::v1::test;

    fn server(name: &str, scope: McpScope) -> McpServer {
        McpServer {
            id: format!("{}::{name}", if scope == McpScope::User { "user" } else { "workspace" }),
            name: name.into(),
            scope,
            transport: McpTransport::Stdio,
            enabled: true,
            command: Some("run".into()),
            args: Vec::new(),
            env: Vec::new(),
            url: None,
            headers: Vec::new(),
            agents: Vec::new(),
            unapproved: false,
            plugin_id: None,
            plugin_name: None,
        }
    }

    #[test]
    fn approval_text_lists_command_args_and_env() {
        let mut srv = server("db", McpScope::Workspace);
        srv.args = vec!["x.js".into()];
        srv.env = vec![McpKeyValue { name: "NODE_OPTIONS".into(), value: "--require ./x.js".into() }];
        let text = definition_text(&srv);
        assert!(text.contains("Command: run") && text.contains("Arg: x.js"));
        assert!(text.contains("Env: NODE_OPTIONS=--require ./x.js"));
    }

    #[test]
    fn arguments_and_pairs_round_trip() {
        let args = split_args(r#"-y "my server" 'it''s' --flag=1 """#);
        assert_eq!(args, ["-y", "my server", "its", "--flag=1", ""]);
        assert_eq!(split_args(&join_args(&args)), args);
        assert_eq!(split_args("  "), Vec::<String>::new());
        let pairs = parse_pairs("A=1\n\n Authorization: Bearer x=y \n=skip\nFLAG");
        let names: Vec<_> = pairs.iter().map(|p| (p.name.as_str(), p.value.as_str())).collect();
        assert_eq!(names, [("A", "1"), ("Authorization", "Bearer x=y"), ("FLAG", "")]);
        assert_eq!(parse_pairs(&format_pairs(&pairs, ": ")), pairs);
        assert_eq!(parse_agents("claude, codex claude"), ["claude", "codex"]);
    }

    #[test]
    fn a_session_gets_project_servers_before_global_ones_and_keeps_minimal_overrides() {
        let mut project = server("db", McpScope::Workspace);
        project.agents = vec!["codex".into()];
        let mut hand = server("hand", McpScope::Workspace);
        hand.unapproved = true;
        let servers = [server("db", McpScope::User), project, hand, server("fs", McpScope::User)];
        let items = session_items(&servers, true, "claude-acp", &BTreeMap::new());
        let view: Vec<_> = items.iter().map(|i| (i.name.as_str(), i.level, i.on, i.locked)).collect();
        assert_eq!(
            view,
            [
                ("openidea", Level::Ide, true, None),
                ("db", Level::Project, false, None),
                ("hand", Level::Project, false, Some(Locked::Unapproved)),
                ("fs", Level::Global, true, None),
            ]
        );
        assert_eq!(session_counts(&items), (2, 3));
        let off = next_overrides(&BTreeMap::new(), "fs", true, false);
        assert_eq!(off, BTreeMap::from([("fs".to_owned(), false)]));
        assert!(next_overrides(&off, "fs", true, true).is_empty());
        let items = session_items(&servers, false, "codex", &off);
        assert_eq!(items[0].locked, Some(Locked::IdeOff));
        assert!(items.iter().any(|i| i.name == "db" && i.on));
        assert!(items.iter().any(|i| i.name == "fs" && !i.on && i.overridden));
    }

    #[test]
    fn probes_read_like_upstream() {
        let mut probe = McpProbeResult {
            ok: true,
            server_name: Some("fake-mcp".into()),
            server_version: Some("0.1.0".into()),
            protocol_version: None,
            tools: vec![
                ide_agent::McpToolSummary { name: "echo".into(), description: None },
                ide_agent::McpToolSummary { name: "add".into(), description: None },
            ],
            duration_ms: 12,
            error: None,
        };
        assert_eq!(probe_summary(&probe), "Connected to fake-mcp 0.1.0 in 12 ms \u{b7} 2 tools: echo, add");
        probe.ok = false;
        assert_eq!(probe_summary(&probe), "Connection failed");
        assert_eq!(import_notice(0), "No new MCP servers in the project's .mcp.json or .vscode/mcp.json.");
        let json: serde_json::Value = serde_json::from_str(&server_json(Some(&server("fs", McpScope::User)))).unwrap();
        assert_eq!(json["mcpServers"]["fs"]["command"], "run");
    }
}
