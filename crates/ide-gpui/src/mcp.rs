//! The IDE's MCP server in the native window (`features/mcp`): a tool call that changes the project asks here first
//! (Allow / Deny); the server follows the `mcpServer.enabled` setting, switched in Tools and shown in the status bar.

use crate::backend::Backend;
use crate::dialog;
use crate::theme::{self, metrics};
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::IdeResult;
use ide_core::event::McpUiRequest;
use ide_host::Host;
use ide_host::mcp::service as mcp;
use ide_workspace::SettingsScope;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

actions!(mcp, [ToggleMcpServer]);

static ON: AtomicBool = AtomicBool::new(false);

/// Whether the server was last turned on (the check mark of Tools › MCP Server).
pub fn is_on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Whether the IDE settings turn the server on.
pub fn enabled(backend: &Backend) -> bool {
    backend.host.global_settings.read_effective(|s| s.mcp_server.enabled)
}

/// Whether the status bar has a server to ask about. The server of a remote window follows the settings of the
/// other machine, which this one does not see.
pub fn watched(backend: &Backend) -> bool {
    backend.is_remote() || enabled(backend)
}

/// At start: the server follows the settings.
pub fn startup(host: &Arc<Host>) {
    ON.store(host.global_settings.effective().mcp_server.enabled, Ordering::Relaxed);
    host.mcp.apply(host);
}

/// Turns the server on or off (`mcpServer.enabled`); turning it off closes the clients' connections.
pub fn set_enabled(backend: &Backend, on: bool, cx: &App) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move {
        ide_host::ops::project::settings_set(
            &host,
            &w,
            SettingsScope::Global,
            "mcpServer.enabled".into(),
            on.to_string(),
        )
        .map(|_| ON.store(on, Ordering::Relaxed))
    })
}

/// Changes discovery and invocation for existing clients without restarting the server.
pub fn set_tool_enabled(backend: &Backend, name: String, on: bool, cx: &App) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move {
        let mut disabled = host.global_settings.effective().mcp_server.disabled_tools;
        disabled.retain(|n| n != &name);
        if !on {
            disabled.push(name);
            disabled.sort();
        }
        ide_host::ops::project::settings_set(
            &host,
            &w,
            SettingsScope::Global,
            "mcpServer.disabledTools".into(),
            serde_json::json!(disabled).to_string(),
        )
        .map(|_| ())
    })
}

/// The server's state for the status bar: listening port, or why it is off.
pub fn status(backend: &Backend, cx: &App) -> Task<IdeResult<mcp::McpServerStatus>> {
    backend.call(cx, |host, w| async move { mcp::mcp_server_status(&host, &w) })
}

/// Tells the host this window shows the requests of its project (or no longer does).
pub fn set_ready(backend: &Backend, ready: bool, cx: &App) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move { mcp::mcp_ui_ready(&host, &w, ready) })
}

/// The answer to request `id`; `error` goes back to the client in place of the result.
pub fn respond(backend: &Backend, id: u32, allow: bool, error: Option<String>, cx: &App) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move { mcp::mcp_respond(&host, &w, id, allow, error) })
}

/// Like [`respond`], with a value for requests that ask for one (the debug session started).
pub fn respond_with(
    backend: &Backend,
    id: u32,
    allow: bool,
    error: Option<String>,
    value: Option<String>,
    cx: &App,
) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move { mcp::mcp_respond_with(&host, &w, id, allow, error, value) })
}

/// The run configuration of the agent tab `name` (`run_command`): the shell line runs with the terminal's shell and
/// environment, on the target the user approved (`agentConfig.ts`).
pub fn agent_config(
    name: &str,
    command: &str,
    cwd: ide_core::IpcPath,
    env: &BTreeMap<String, String>,
    target: &ide_core::event::McpAgentRunTarget,
    terminal: &ide_core::workflow_settings::TerminalSettings,
) -> ide_run::RunConfig {
    let mut all = terminal.env.clone();
    all.extend(env.clone());
    let mut extras = ide_run::RunExtras::default();
    extras.params.insert(ide_host::mcp::AGENT_PARAM.into(), name.to_owned());
    extras.params.insert(ide_host::mcp::SHELL_PARAM.into(), terminal.shell_path.clone());
    extras.params.insert(ide_host::mcp::TARGET_PARAM.into(), serde_json::to_string(target).unwrap_or_default());
    ide_run::RunConfig {
        id: format!("mcp-agent:{name}"),
        name: name.to_owned(),
        kind: "shell".into(),
        command: command.to_owned(),
        args: Vec::new(),
        cwd: Some(cwd),
        env: all,
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: true,
        extras,
    }
}

/// The projects the server holds without a window, for the status bar.
pub fn background_projects(backend: &Backend, cx: &App) -> Task<IdeResult<Vec<ide_host::mcp::McpBackgroundProject>>> {
    backend.call(cx, |host, _| async move { mcp::mcp_background_projects(&host) })
}

/// Unloads a background project.
pub fn unload_background(backend: &Backend, root: ide_core::IpcPath, cx: &App) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, _| async move { mcp::mcp_unload_background_project(&host, root).await })
}

/// The focused editor as the server reports it: the selection in lines and UTF-16 columns, and its text up to 65536
/// UTF-16 units.
pub fn focused_editor(path: &std::path::Path, text: &str, sel: std::ops::Range<usize>) -> ide_host::mcp::FocusedEditor {
    let at = |offset: usize| {
        let offset = offset.min(text.len());
        let before = &text[..offset];
        let line = before.matches('\n').count() as u32;
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        ide_core::Pos { line, col: before[start..].encode_utf16().count() as u32 }
    };
    let selected: String = text
        .get(sel.clone())
        .unwrap_or_default()
        .chars()
        .scan(0usize, |units, c| {
            *units += c.len_utf16();
            (*units <= 65536).then_some(c)
        })
        .collect();
    ide_host::mcp::FocusedEditor {
        path: path.to_path_buf().into(),
        selection: ide_core::text::Range::new(at(sel.start), at(sel.end)),
        selected_text: selected,
        agent_fallback: false,
    }
}

/// Tells the host which files the window has open, and the focused editor's selection.
pub fn report_editors(
    backend: &Backend,
    paths: Vec<std::path::PathBuf>,
    focused: Option<ide_host::mcp::FocusedEditor>,
    window_focused: bool,
    cx: &App,
) -> Task<IdeResult<()>> {
    backend.call(cx, move |host, w| async move {
        ide_host::mcp::mcp_set_open_editors(&host, &w, paths.into_iter().map(Into::into).collect())?;
        ide_host::mcp::mcp_set_focused_editor(&host, &w, focused, window_focused)
    })
}

pub enum ConfirmEvent {
    Answer(u32, bool),
}

/// The Allow / Deny dialog of one tool call.
pub struct Confirm {
    pub id: u32,
    pub client: String,
    pub tool: String,
    pub subject: String,
    pub project: String,
    pub detail: Option<String>,
    focus: FocusHandle,
}

impl EventEmitter<ConfirmEvent> for Confirm {}

impl Confirm {
    /// `None` for a request that is not a confirmation.
    pub fn new(id: u32, request: &McpUiRequest, cx: &mut Context<Self>) -> Option<Self> {
        let McpUiRequest::Confirm { client, tool, subject, project, detail, .. } = request else { return None };
        Some(Self {
            id,
            client: client.clone(),
            tool: tool.clone(),
            subject: subject.clone(),
            project: project.clone(),
            detail: detail.clone(),
            focus: cx.focus_handle(),
        })
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Confirm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let client =
            if self.client.is_empty() { crate::locale::text("An MCP client").to_string() } else { self.client.clone() };
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(div().child(crate::locale::messages(
                "{client} wants to run the tool \u{201c}{tool}\u{201d}.",
                &[("client", &client), ("tool", &self.tool)],
            )))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(p.fg_strong).child(self.subject.clone()))
            .when_some(self.detail.clone(), |d, detail| {
                d.child(
                    div()
                        .debug_selector(|| "mcp-confirm-detail".into())
                        .p_2()
                        .rounded(metrics::control_radius())
                        .bg(p.island)
                        .font_family(theme::CODE_FONT)
                        .text_size(metrics::fs_small())
                        .children(detail.lines().map(|l| div().child(l.to_owned())).collect::<Vec<_>>()),
                )
            })
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(crate::locale::message(
                "Project: {project}",
                "project",
                &self.project,
            )));
        let id = self.id;
        let deny = Button::new("mcp-deny")
            .debug_selector(|| "mcp-deny".into())
            .small()
            .label(crate::locale::text("Deny"))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfirmEvent::Answer(id, false))))
            .into_any_element();
        let allow = Button::new("mcp-allow")
            .debug_selector(|| "mcp-allow".into())
            .small()
            .primary()
            .label(crate::locale::text("Allow"))
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(ConfirmEvent::Answer(id, true))))
            .into_any_element();
        let me = cx.weak_entity();
        dialog::modal(
            "mcp-confirm",
            crate::locale::text("Allow the MCP Tool Call?"),
            px(460.),
            &self.focus,
            body,
            vec![deny, allow],
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(ConfirmEvent::Answer(id, false))).ok();
            },
            cx,
        )
    }
}
