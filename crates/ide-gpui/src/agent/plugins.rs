//! Agent plugins (`AgentPluginsPage.tsx`, `pluginsModel.ts`): the Plugins page of Agent Settings lists the plugins
//! each agent harness installed, grouped by harness and scope, turns them on or off in the harness's own
//! configuration, and asks before enabling one whose MCP processes or hooks run commands. Marketplaces… registers
//! marketplace sources (a GitHub repository or a local folder); Install Plugin… browses one, previews a plugin with its
//! capabilities and the static scan's warnings, and installs it for one harness with the user's consent.

use super::mcp::SettingsTab;
use super::memory::entry_key;
use super::{AgentPanel, AgentPanelEvent, icon_button};
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    AgentMarketplaceBrowseResult, AgentMarketplaceCandidate, AgentPluginCapabilities, AgentPluginCatalog,
    AgentPluginFormat, AgentPluginInstallTarget, AgentPluginOrigin, AgentPluginPreview, AgentPluginSource,
    AgentPluginState, InstallAgentPluginRequest, McpScope,
};
use ide_core::{IdeResult, RequestId};
use ide_host::ops;
use std::collections::HashSet;

/// The Plugins page.
pub struct PluginsPage {
    /// Narrows the list by name, description, marketplace and path.
    pub search: Entity<InputState>,
    /// The installed plugins and marketplaces, or why they could not be listed; `None` while they load.
    pub catalog: Option<Result<AgentPluginCatalog, String>>,
    /// Plugins whose details are open, by id.
    pub expanded: HashSet<String>,
    /// Groups folded away, by `source-scope`.
    pub collapsed: HashSet<String>,
    /// The plugin or marketplace being changed.
    pub busy: Option<String>,
    /// The last change's result, and whether it failed.
    pub notice: Option<(String, bool)>,
    /// Marketplaces…, while open.
    pub marketplaces: Option<MarketplacesForm>,
    /// Install Plugin…, while open.
    pub install: Option<InstallForm>,
}

/// Marketplaces…: register a source in a scope, browse or remove one.
pub struct MarketplacesForm {
    pub source: Entity<InputState>,
    pub scope: McpScope,
    pub error: Option<String>,
}

/// Install Plugin…: a source, its plugins, the chosen one's preview, and where it goes.
pub struct InstallForm {
    pub source: Entity<InputState>,
    /// The source's plugins; `Some(None)` while they are listed.
    pub found: Option<Option<Result<AgentMarketplaceBrowseResult, String>>>,
    /// The plugin being previewed, by name.
    pub previewing: Option<String>,
    pub preview: Option<AgentPluginPreview>,
    pub scope: McpScope,
    /// The harness it installs for (`claude`, `copilot`, `codex`, `gemini`).
    pub harness: &'static str,
    /// The bundled MCP servers and hooks may run.
    pub approve: bool,
    /// The scan's warnings were reviewed.
    pub confirm_warnings: bool,
    /// Replace the plugin's folder in the harness's store.
    pub overwrite: bool,
    pub installing: bool,
    pub error: Option<String>,
    /// The listing, preview or install in flight (for Cancel).
    pub request: Option<RequestId>,
}

/// The harnesses a plugin installs for: the id the host takes and its name.
pub const HARNESSES: [(&str, &str); 4] =
    [("claude", "Claude Code"), ("copilot", "GitHub Copilot"), ("codex", "Codex"), ("gemini", "Gemini CLI")];

/// Each harness's group: its label and the store its plugins are installed in.
pub const GROUPS: [(AgentPluginSource, &str, &str); 4] = [
    (AgentPluginSource::CopilotUser, "GitHub Copilot", "~/.copilot/installed-plugins"),
    (AgentPluginSource::ClaudeUser, "Claude Code", "~/.claude/plugins/cache"),
    (AgentPluginSource::CodexUser, "Codex", "~/.codex/plugins/cache"),
    (AgentPluginSource::GeminiUser, "Gemini CLI", "~/.gemini/extensions"),
];

fn group(source: AgentPluginSource) -> (&'static str, &'static str) {
    GROUPS.iter().find(|g| g.0 == source).map(|g| (g.1, g.2)).unwrap_or(("Other", ""))
}

/// Where a group's enablement is kept: the store for the user, the harness's settings for a workspace.
pub fn group_path(source: AgentPluginSource, scope: McpScope) -> &'static str {
    match (scope, source) {
        (McpScope::User, _) => group(source).1,
        (McpScope::Workspace, AgentPluginSource::ClaudeUser) => ".claude/settings.json",
        (McpScope::Workspace, AgentPluginSource::CopilotUser) => ".github/copilot/settings.json",
        (McpScope::Workspace, AgentPluginSource::CodexUser) => ".codex/config.toml",
        (McpScope::Workspace, AgentPluginSource::GeminiUser) => "~/.gemini/extensions/extension-enablement.json",
    }
}

/// A stable name for a group, for selectors.
fn group_key(source: AgentPluginSource, scope: McpScope) -> String {
    let scope = if scope == McpScope::Workspace { "workspace" } else { "user" };
    format!("{}-{scope}", format!("{source:?}").to_lowercase())
}

fn format_label(format: AgentPluginFormat) -> &'static str {
    match format {
        AgentPluginFormat::AgentPluginsV1 => "Agent Plugins 1.0",
        AgentPluginFormat::OpenIdea => ".openidea/plugin.json",
        AgentPluginFormat::Claude => ".claude-plugin",
        AgentPluginFormat::Copilot => ".plugin",
        AgentPluginFormat::Codex => ".codex-plugin",
        AgentPluginFormat::GeminiExtension => "gemini-extension",
    }
}

fn scope_label(scope: McpScope) -> &'static str {
    if scope == McpScope::Workspace { "Workspace" } else { "User" }
}

/// What a plugin bundles, as `2 skills · 1 MCP · 1 hooks`.
pub fn component_summary(cap: &AgentPluginCapabilities) -> String {
    let mut parts = Vec::new();
    for (count, what) in [
        (cap.skill_count as usize, "skills"),
        (cap.mcp_count as usize, "MCP"),
        (cap.rule_count as usize, "rules"),
        (cap.hook_files.len(), "hooks"),
        (cap.subagent_count as usize, "agents"),
    ] {
        if count > 0 {
            parts.push(format!("{count} {what}"));
        }
    }
    parts.join(" · ")
}

/// Whether the search `query` matches the plugin's names, description, marketplace or folder.
pub fn plugin_matches(state: &AgentPluginState, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    let plugin = &state.plugin;
    q.is_empty()
        || plugin.display_name.to_lowercase().contains(&q)
        || plugin.name.to_lowercase().contains(&q)
        || plugin.description.to_lowercase().contains(&q)
        || plugin.marketplace.as_deref().unwrap_or_default().to_lowercase().contains(&q)
        || plugin.root_path.0.to_string_lossy().to_lowercase().contains(&q)
}

/// The preview's install target for `harness`.
pub fn target<'a>(preview: &'a AgentPluginPreview, harness: &str) -> Option<&'a AgentPluginInstallTarget> {
    preview.targets.iter().find(|t| t.harness == harness)
}

/// Whether Install can go ahead: a harness that takes the plugin in the chosen scope, its executable capabilities
/// approved, the scan's warnings reviewed, and an existing folder only when replacing it.
pub fn can_install(form: &InstallForm) -> bool {
    let Some(preview) = &form.preview else { return false };
    let Some(target) = target(preview, form.harness) else { return false };
    !form.installing
        && target.supported
        && (form.scope != McpScope::Workspace || target.workspace_supported)
        && (!target.overwrite_required || form.overwrite)
        && (!preview.capabilities.requires_consent || form.approve)
        && (preview.scan_warnings.is_empty() || form.confirm_warnings)
}

/// The commands a plugin runs when active, for its consent prompt.
fn capability_lines(cap: &AgentPluginCapabilities) -> Vec<String> {
    let mut lines: Vec<String> = cap.stdio_commands.iter().map(|c| format!("MCP: {c}")).collect();
    lines.extend(cap.lsp_commands.iter().map(|c| format!("LSP: {c}")));
    lines.extend(cap.monitor_commands.iter().map(|c| format!("Monitor: {c}")));
    lines.extend(cap.hook_files.iter().map(|h| format!("Hook: {h}")));
    lines
}

impl AgentPanel {
    pub(super) fn open_plugins_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.plugins_page.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Type to search\u{2026}"));
            self._plugins_search =
                Some(cx.subscribe(&search, |_, _, _: &gpui_kit::component::input::InputEvent, cx| cx.notify()));
            self.plugins_page = Some(PluginsPage {
                search,
                catalog: None,
                expanded: HashSet::new(),
                collapsed: HashSet::new(),
                busy: None,
                notice: None,
                marketplaces: None,
                install: None,
            });
        }
        self.load_plugins(cx);
    }

    fn plugins_page_mut(&mut self) -> Option<&mut PluginsPage> {
        self.plugins_page.as_mut()
    }

    /// Lists the plugins and marketplaces again (Rescan).
    pub fn load_plugins(&mut self, cx: &mut Context<Self>) {
        let call = self.backend.call(cx, |host, w| async move { ops::agent::agent_plugins_list(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| this.plugins_listed(result, cx)).ok();
        })
        .detach();
    }

    fn plugins_listed(&mut self, result: Result<AgentPluginCatalog, String>, cx: &mut Context<Self>) {
        if let Some(page) = self.plugins_page_mut() {
            page.catalog = Some(result);
        }
        cx.notify();
    }

    /// The plugins' MCP servers, skills and rules join the other pages and the composer's pickers.
    fn plugins_projected(&mut self, cx: &mut Context<Self>) {
        self.load_mcp(cx);
        self.load_skills(cx);
    }

    /// Runs a change that answers with the new catalog; `done` says what the page reports.
    fn plugins_change(
        &mut self,
        busy: String,
        call: Task<IdeResult<AgentPluginCatalog>>,
        done: impl FnOnce(&AgentPluginCatalog) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.plugins_page_mut() {
            page.busy = Some(busy);
            page.notice = None;
        }
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(page) = this.plugins_page_mut() {
                    page.busy = None;
                }
                match result {
                    Ok(catalog) => {
                        let text = done(&catalog);
                        this.plugins_listed(Ok(catalog), cx);
                        if let Some(page) = this.plugins_page_mut() {
                            page.notice = text.map(|t| (t, false));
                        }
                        this.plugins_projected(cx);
                    }
                    Err(e) => {
                        let message = e.message;
                        match this.plugins_page_mut() {
                            Some(PluginsPage { marketplaces: Some(form), .. }) => form.error = Some(message),
                            Some(page) => page.notice = Some((message, true)),
                            None => {}
                        }
                        this.load_plugins(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn plugin_state(&self, id: &str) -> Option<&AgentPluginState> {
        self.plugins_page.as_ref()?.catalog.as_ref()?.as_ref().ok()?.plugins.iter().find(|s| s.plugin.id == id)
    }

    /// Turns plugin `id` on or off; turning on one whose commands were not approved asks first.
    pub fn plugin_set_enabled(&mut self, id: &str, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.plugin_state(id).cloned() else { return };
        if enabled && state.consent_required {
            self.plugin_review(&state, window, cx);
            return;
        }
        let (key, scope) = (id.to_owned(), state.plugin.scope);
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_plugins_set_enabled(&host, &w, key, scope, enabled, false, None).await
        });
        self.plugins_change(id.to_owned(), call, |_| None, cx);
    }

    /// Asks before enabling a plugin whose MCP processes or hooks run commands, listing them.
    fn plugin_review(&mut self, state: &AgentPluginState, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.entity();
        let plugin = &state.plugin;
        let (id, scope, hash) = (plugin.id.clone(), plugin.scope, plugin.capabilities.capability_hash.clone());
        let name = plugin.display_name.clone();
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| {
                let key = id.clone();
                let call = this.backend.call(cx, move |host, w| async move {
                    ops::agent::agent_plugins_set_enabled(&host, &w, key, scope, true, true, hash).await
                });
                this.plugins_change(id.clone(), call, move |_| Some(format!("Enabled {name}.")), cx);
            })
        };
        let prompt = Prompt {
            title: crate::locale::message("Approve Plugin Capabilities \u{2014} {name}", "name", &plugin.display_name),
            body: crate::locale::message(
                "This agent plugin declares local MCP processes, language servers, background monitors or \
                 lifecycle hooks that execute commands when active. Review its capabilities before enabling:\n\n{capabilities}",
                "capabilities",
                &capability_lines(&plugin.capabilities).join("\n"),
            ),
            input: None,
            choices: vec![Choice::new("Trust & Enable Plugin", run).primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    fn plugin_open_file(&mut self, path: std::path::PathBuf, cx: &mut Context<Self>) {
        cx.emit(AgentPanelEvent::OpenFile { path, line: None, column: None });
    }

    pub fn plugin_open_marketplaces(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo or /path/to/marketplace"));
        if let Some(page) = self.plugins_page_mut() {
            page.marketplaces = Some(MarketplacesForm { source, scope: McpScope::User, error: None });
        }
        cx.notify();
    }

    fn marketplaces_form(&mut self) -> Option<&mut MarketplacesForm> {
        self.plugins_page.as_mut()?.marketplaces.as_mut()
    }

    pub fn plugin_add_marketplace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.marketplaces_form() else { return };
        let source = form.source.read(cx).value().trim().to_owned();
        if source.is_empty() {
            form.error = Some("Enter a marketplace repository or local path".into());
            cx.notify();
            return;
        }
        let scope = form.scope;
        form.error = None;
        let input = form.source.clone();
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_plugins_add_marketplace(&host, &w, scope, source).await
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = call.await;
            this.update_in(cx, |this, window, cx| {
                // The field clears once the source is registered.
                if result.is_ok() {
                    input.update(cx, |f, cx| f.set_value("", window, cx));
                }
                this.plugins_change("marketplace".into(), Task::ready(result), |_| None, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn plugin_remove_marketplace(&mut self, scope: McpScope, source: &str, cx: &mut Context<Self>) {
        let source = source.to_owned();
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_plugins_remove_marketplace(&host, &w, scope, source).await
        });
        self.plugins_change("marketplace".into(), call, |_| None, cx);
    }

    /// Opens Install Plugin…, listing `source`'s plugins when one is given.
    pub fn plugin_open_install(&mut self, source: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| {
            let mut state = InputState::new(window, cx).placeholder("owner/repo or /path/to/plugin");
            if let Some(source) = &source {
                state.set_value(source.clone(), window, cx);
            }
            state
        });
        if let Some(page) = self.plugins_page_mut() {
            page.marketplaces = None;
            page.install = Some(InstallForm {
                source: input,
                found: None,
                previewing: None,
                preview: None,
                scope: McpScope::User,
                harness: "claude",
                approve: false,
                confirm_warnings: false,
                overwrite: false,
                installing: false,
                error: None,
                request: None,
            });
        }
        if source.is_some() {
            self.plugin_browse(cx);
        }
        cx.notify();
    }

    /// Closes Install Plugin…, cancelling what it was fetching.
    pub fn plugin_close_install(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.plugins_page_mut().and_then(|p| p.install.take()).and_then(|f| f.request) {
            self.backend
                .call(cx, move |host, _| async move {
                    ops::project::cancel_request(&host, request);
                    Ok(())
                })
                .detach();
        }
        cx.notify();
    }

    fn plugin_install_form(&mut self) -> Option<&mut InstallForm> {
        self.plugins_page.as_mut()?.install.as_mut()
    }

    /// Lists the plugins of the source typed in: a marketplace, or a single plugin's repository or folder.
    pub fn plugin_browse(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.plugin_install_form() else { return };
        let source = form.source.read(cx).value().trim().to_owned();
        if source.is_empty() {
            form.error = Some("Enter a plugin repository, marketplace or local folder".into());
            cx.notify();
            return;
        }
        let request = RequestId::next();
        form.found = Some(None);
        form.preview = None;
        form.error = None;
        form.request = Some(request);
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_plugins_browse_marketplace(&host, &w, source, request).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if let Some(form) = this.plugin_install_form().filter(|f| f.request == Some(request)) {
                    form.request = None;
                    form.found = Some(Some(result));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Previews `candidate`: its files, capabilities, scan warnings and which harnesses take it.
    pub fn plugin_preview(&mut self, candidate: &AgentMarketplaceCandidate, cx: &mut Context<Self>) {
        let Some(form) = self.plugin_install_form() else { return };
        let request = RequestId::next();
        form.previewing = Some(candidate.name.clone());
        form.error = None;
        form.request = Some(request);
        let (source, marketplace) = (candidate.source_spec.clone(), candidate.marketplace.clone());
        let subpath = Some(candidate.subpath.clone()).filter(|s| !s.is_empty());
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_plugins_preview(&host, &w, source, subpath, marketplace, request).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                let Some(form) = this.plugin_install_form().filter(|f| f.request == Some(request)) else { return };
                form.request = None;
                form.previewing = None;
                match result {
                    Ok(preview) => {
                        form.harness = HARNESSES
                            .iter()
                            .map(|h| h.0)
                            .find(|h| target(&preview, h).is_some_and(|t| t.supported))
                            .unwrap_or("claude");
                        form.approve = false;
                        form.confirm_warnings = false;
                        form.overwrite = false;
                        form.preview = Some(preview);
                    }
                    Err(e) => form.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn plugin_install(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.plugin_install_form() else { return };
        if !can_install(form) {
            return;
        }
        let Some(preview) = &form.preview else { return };
        let name = preview.display_name.clone();
        let input = InstallAgentPluginRequest {
            source_kind: preview.source_kind.clone(),
            owner: preview.owner.clone(),
            repo: preview.repo.clone(),
            git_ref: preview.git_ref.clone(),
            tree_sha: preview.tree_sha.clone(),
            commit_sha: preview.commit_sha.clone(),
            subpath: preview.subpath.clone(),
            local_path: preview.local_path.clone(),
            marketplace: preview.marketplace.clone(),
            marketplace_source: preview.marketplace_source.clone(),
            scope: form.scope,
            harness: form.harness.to_owned(),
            approve_capabilities: form.approve,
            approved_capability_hash: if form.approve { preview.capabilities.capability_hash.clone() } else { None },
            confirm_warnings: form.confirm_warnings,
            overwrite: form.overwrite,
        };
        let request = RequestId::next();
        form.installing = true;
        form.error = None;
        form.request = Some(request);
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_plugins_install(&host, &w, input, request).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(catalog) => {
                        if let Some(page) = this.plugins_page_mut() {
                            page.install = None;
                            page.notice = Some((format!("Installed {name}."), false));
                        }
                        this.plugins_listed(Ok(catalog), cx);
                        this.plugins_projected(cx);
                    }
                    Err(e) => {
                        if let Some(form) = this.plugin_install_form() {
                            form.installing = false;
                            form.request = None;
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

    pub(super) fn plugins_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.plugins_page.as_ref()?;
        if let Some(form) = &page.install {
            return Some(self.plugin_install_view(form, window, cx));
        }
        if let Some(form) = &page.marketplaces {
            return Some(self.plugin_marketplaces_view(page, form, cx));
        }
        let p = *theme::palette(cx);
        let catalog = page.catalog.as_ref().and_then(|c| c.as_ref().ok());
        let link = |id: &'static str, text: String, tab: SettingsTab, cx: &mut Context<Self>| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .ghost()
                .label(SharedString::from(text))
                .on_click(cx.listener(move |this, _, window, cx| this.open_settings(tab, window, cx)))
        };
        let projection = catalog.map(|c| {
            div()
                .debug_selector(|| "agent-plugins-projection".into())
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
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_secondary)
                                .child("Active Bundle Projection"),
                        )
                        .child(
                            Button::new("agent-plugins-marketplaces")
                                .debug_selector(|| "agent-plugins-marketplaces".into())
                                .small()
                                .label(SharedString::from(format!("Marketplaces ({})\u{2026}", c.marketplaces.len())))
                                .on_click(cx.listener(|this, _, window, cx| this.plugin_open_marketplaces(window, cx))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .child(link(
                            "agent-plugins-projection-skills",
                            format!("{} skills \u{2192} Skills", c.projected_skills),
                            SettingsTab::Skills,
                            cx,
                        ))
                        .child(link(
                            "agent-plugins-projection-mcp",
                            format!("{} MCP servers \u{2192} MCP Servers", c.projected_mcp_servers),
                            SettingsTab::Mcp,
                            cx,
                        ))
                        .child(link(
                            "agent-plugins-projection-rules",
                            format!("{} rules \u{2192} Memory", c.projected_rules),
                            SettingsTab::Memory,
                            cx,
                        )),
                )
                .when(!c.marketplaces.is_empty(), |d| {
                    d.child(div().flex().flex_row().flex_wrap().gap_1().children(c.marketplaces.iter().map(|m| {
                        let selector = format!("agent-plugins-browse-{}", entry_key(&m.id));
                        let source = m.source.clone();
                        Button::new(SharedString::from(selector.clone()))
                            .debug_selector(move || selector)
                            .small()
                            .ghost()
                            .label(SharedString::from(format!("Browse {}", m.name)))
                            .tooltip(SharedString::from(m.source.clone()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.plugin_open_install(Some(source.clone()), window, cx)
                            }))
                    })))
                })
        });
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "agent-plugins-search".into())
                    .child(Input::new(&page.search).small()),
            )
            .child(
                Button::new("agent-plugins-install")
                    .debug_selector(|| "agent-plugins-install".into())
                    .small()
                    .label("Install Plugin\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.plugin_open_install(None, window, cx))),
            )
            .child(
                icon_button("agent-plugins-rescan", "refresh", "Rescan", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.load_plugins(cx))),
            );
        let notice = page.notice.as_ref().map(|(text, failed)| {
            div()
                .debug_selector(|| "agent-plugins-notice".into())
                .text_size(metrics::fs_small())
                .text_color(if *failed { p.danger } else { p.fg_secondary })
                .child(text.clone())
        });
        let query = page.search.read(cx).value().to_string();
        let all: &[AgentPluginState] = catalog.map(|c| c.plugins.as_slice()).unwrap_or_default();
        let mut sections: Vec<AnyElement> = Vec::new();
        for &(source, label, _) in &GROUPS {
            for scope in [McpScope::Workspace, McpScope::User] {
                let items: Vec<&AgentPluginState> = all
                    .iter()
                    .filter(|s| s.plugin.source == source && s.plugin.scope == scope && plugin_matches(s, &query))
                    .collect();
                if items.is_empty() {
                    continue;
                }
                let key = group_key(source, scope);
                let collapsed = page.collapsed.contains(&key);
                let selector = format!("agent-plugins-group-{key}");
                sections.push(
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .pt_1()
                        .cursor_pointer()
                        .child(crate::icons::icon(
                            if collapsed { "chevron-right" } else { "chevron-down" },
                            px(12.),
                            cx,
                        ))
                        .child(
                            div()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_secondary)
                                .child(format!("{label} \u{b7} {}", scope_label(scope))),
                        )
                        .child(
                            div()
                                .px_1()
                                .rounded(metrics::control_radius())
                                .border_1()
                                .border_color(p.border)
                                .text_size(metrics::fs_tiny())
                                .text_color(p.fg_secondary)
                                .child(items.len().to_string()),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .child(group_path(source, scope)),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(page) = this.plugins_page_mut()
                                && !page.collapsed.remove(&key)
                            {
                                page.collapsed.insert(key.clone());
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                );
                if !collapsed {
                    sections.extend(items.into_iter().map(|state| self.plugin_card(state, page, cx)));
                }
            }
        }
        let empty = match &page.catalog {
            None => Some(("Loading\u{2026}".to_owned(), false)),
            Some(Err(e)) => Some((e.clone(), true)),
            Some(Ok(_)) if sections.is_empty() && all.is_empty() => Some(("No agent plugins found.".to_owned(), false)),
            Some(Ok(_)) if sections.is_empty() => Some(("No plugins match.".to_owned(), false)),
            Some(Ok(_)) => None,
        };
        Some(
            div()
                .id("agent-plugins-page")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(
                    "Plugins installed by each agent harness, grouped by harness and scope. Changes update the \
                     harness's own configuration without staging or converting plugin files.",
                ))
                .children(projection)
                .child(toolbar)
                .children(notice)
                .when_some(empty, |d, (text, failed)| {
                    d.child(
                        div()
                            .debug_selector(|| "agent-plugins-empty".into())
                            .text_color(if failed { p.danger } else { p.fg_muted })
                            .child(text),
                    )
                })
                .children(sections)
                .into_any_element(),
        )
    }

    fn plugin_card(&self, state: &AgentPluginState, page: &PluginsPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let plugin = &state.plugin;
        let id = plugin.id.clone();
        let key = entry_key(&id);
        let expanded = page.expanded.contains(&id);
        let busy = page.busy.as_deref() == Some(id.as_str());
        let locked = state.origin == AgentPluginOrigin::Trust;
        let review = state.consent_required && !state.enabled;
        let controls: AnyElement = if review {
            let id = id.clone();
            let selector = format!("agent-plugins-review-{key}");
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .label("Review & Enable\u{2026}")
                .disabled(busy || locked)
                .on_click(cx.listener(move |this, _, window, cx| this.plugin_set_enabled(&id, true, window, cx)))
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_row()
                .gap_1()
                .flex_none()
                .children([(true, "on", "On"), (false, "off", "Off")].map(|(on, sel, label)| {
                    let selector = format!("agent-plugins-enable-{key}-{sel}");
                    let id = id.clone();
                    Button::new(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .small()
                        .when(state.enabled == on, |b| b.primary())
                        .when(state.enabled != on, |b| b.ghost())
                        .label(label)
                        .tooltip(SharedString::from(format!("Enable {}", plugin.display_name)))
                        .disabled(busy || locked)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.plugin_state(&id).is_some_and(|s| s.enabled != on) {
                                this.plugin_set_enabled(&id, on, window, cx);
                            }
                        }))
                }))
                .into_any_element()
        };
        let toggle_id = id.clone();
        let header = div()
            .id(SharedString::from(format!("agent-plugins-expand-{key}")))
            .debug_selector({
                let key = key.clone();
                move || format!("agent-plugins-expand-{key}")
            })
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .min_w_0()
            .flex_1()
            .cursor_pointer()
            .child(crate::icons::icon(if expanded { "chevron-down" } else { "chevron-right" }, px(12.), cx))
            .child(div().min_w_0().truncate().text_color(p.fg_strong).child(plugin.display_name.clone()))
            .when_some(plugin.version.clone(), |d, v| {
                d.child(div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!("v{v}")))
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(page) = this.plugins_page_mut()
                    && !page.expanded.remove(&toggle_id)
                {
                    page.expanded.insert(toggle_id.clone());
                }
                cx.notify();
            }));
        let mut pills = Vec::new();
        if locked {
            pills.push("Untrusted workspace");
        }
        if state.consent_required {
            pills.push("Approval required");
        }
        if !plugin.valid {
            pills.push("Invalid");
        }
        let pill = |text: &'static str| {
            div()
                .px_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .text_size(metrics::fs_tiny())
                .text_color(p.fg_secondary)
                .child(text)
        };
        let mut subtitle = component_summary(&plugin.capabilities);
        if plugin.approx_tokens > 0 {
            subtitle = [subtitle, format!("~{}t", plugin.approx_tokens)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" \u{b7} ");
        }
        let subtitle = [subtitle, plugin.description.clone()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        let details = expanded.then(|| self.plugin_details(state, cx));
        let selector = format!("agent-plugins-plugin-{key}");
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(if review { p.feedback_warning_border } else { p.border })
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .child(header)
                    .children(pills.into_iter().map(pill))
                    .child(controls),
            )
            .when(!subtitle.is_empty(), |d| {
                d.child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(subtitle))
            })
            .children(details)
            .into_any_element()
    }

    fn plugin_details(&self, state: &AgentPluginState, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let plugin = &state.plugin;
        let key = entry_key(&plugin.id);
        let row = |label: &'static str, value: String| {
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(div().w(px(96.)).flex_none().text_color(p.fg_muted).child(label))
                .child(div().flex_1().min_w_0().text_color(p.fg_secondary).child(value))
        };
        let cap = &plugin.capabilities;
        let runs = capability_lines(cap);
        let projected: Vec<String> = [
            (cap.skill_count, "skills \u{2192} Skills"),
            (cap.mcp_count, "MCP servers \u{2192} MCP Servers"),
            (cap.rule_count, "rules \u{2192} Memory"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        let also_in: Vec<String> = plugin
            .also_in
            .iter()
            .map(|s| {
                let (label, paths) = group(*s);
                format!("{label} ({paths})")
            })
            .collect();
        let file_button = |id: String, label: &'static str, path: std::path::PathBuf, cx: &mut Context<Self>| {
            Button::new(SharedString::from(id.clone()))
                .debug_selector(move || id)
                .small()
                .label(label)
                .on_click(cx.listener(move |this, _, _, cx| this.plugin_open_file(path.clone(), cx)))
        };
        let readme = plugin
            .readme_path
            .as_ref()
            .map(|path| file_button(format!("agent-plugins-readme-{key}"), "Open README", path.0.clone(), cx));
        let manifest = plugin
            .manifest_path
            .as_ref()
            .map(|path| file_button(format!("agent-plugins-manifest-{key}"), "Open Manifest", path.0.clone(), cx));
        let (harness, _) = group(plugin.source);
        div()
            .debug_selector(move || format!("agent-plugins-details-{key}"))
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .text_size(metrics::fs_small())
            .when_some(plugin.version.clone(), |d, v| d.child(row("Version", v)))
            .when_some(plugin.marketplace.clone(), |d, m| d.child(row("Marketplace", m)))
            .when(!plugin.formats.is_empty(), |d| {
                d.child(row(
                    "Format",
                    plugin.formats.iter().map(|f| format_label(*f)).collect::<Vec<_>>().join(" \u{b7} "),
                ))
            })
            .child(row("Scope", scope_label(plugin.scope).into()))
            .child(row("Path", plugin.root_path.0.display().to_string()))
            .when(!also_in.is_empty(), |d| d.child(row("Also linked in", also_in.join(" \u{b7} "))))
            .when_some(plugin.author.clone(), |d, a| d.child(row("Author", a)))
            .when(!projected.is_empty(), |d| d.child(row("Projected items", projected.join(" \u{b7} "))))
            .when(!runs.is_empty(), |d| d.child(row("Runs", runs.join("\n"))))
            .when(!plugin.warnings.is_empty(), |d| d.child(row("Validation", plugin.warnings.join("; "))))
            .child(div().text_color(p.fg_muted).child(format!("{harness} reads this bundle natively.")))
            .child(div().flex().flex_row().flex_wrap().gap_1().children(readme).children(manifest))
            .into_any_element()
    }

    fn plugin_marketplaces_view(
        &self,
        page: &PluginsPage,
        form: &MarketplacesForm,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let busy = page.busy.is_some();
        let scope_button = |id: &'static str, label: &'static str, this: McpScope| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .when(form.scope == this, |b| b.primary())
                .when(form.scope != this, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(form) = panel.marketplaces_form() {
                        form.scope = this;
                    }
                    cx.notify();
                }))
        };
        let add = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_1()
            .child(scope_button("agent-plugins-marketplace-scope-global", "Global", McpScope::User))
            .child(scope_button("agent-plugins-marketplace-scope-workspace", "Workspace", McpScope::Workspace))
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .debug_selector(|| "agent-plugins-marketplace-source".into())
                    .child(Input::new(&form.source).small()),
            )
            .child(
                Button::new("agent-plugins-marketplace-add")
                    .debug_selector(|| "agent-plugins-marketplace-add".into())
                    .small()
                    .primary()
                    .label("Add")
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.plugin_add_marketplace(window, cx))),
            );
        let marketplaces = page.catalog.as_ref().and_then(|c| c.as_ref().ok()).map(|c| c.marketplaces.as_slice());
        let rows: Vec<AnyElement> = marketplaces
            .unwrap_or_default()
            .iter()
            .map(|m| {
                let key = entry_key(&m.id);
                let (browse, remove) = (
                    format!("agent-plugins-marketplace-browse-{key}"),
                    format!("agent-plugins-marketplace-remove-{key}"),
                );
                let source = m.source.clone();
                let (scope, removed) = (m.scope, m.source.clone());
                div()
                    .debug_selector(move || format!("agent-plugins-marketplace-{key}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().text_color(p.fg_strong).child(m.name.clone()))
                            .child(
                                div().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!(
                                    "{} \u{b7} {}",
                                    scope_label(m.scope),
                                    m.source
                                )),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(browse.clone()))
                            .debug_selector(move || browse)
                            .small()
                            .label("Browse")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.plugin_open_install(Some(source.clone()), window, cx)
                            })),
                    )
                    .when(!m.discovered, |d| {
                        d.child(
                            Button::new(SharedString::from(remove.clone()))
                                .debug_selector(move || remove)
                                .small()
                                .ghost()
                                .label("Remove")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.plugin_remove_marketplace(scope, &removed, cx)
                                })),
                        )
                    })
                    .into_any_element()
            })
            .collect();
        let empty = rows.is_empty().then(|| {
            div()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child("No marketplaces registered yet. Add a GitHub owner/repo or local marketplace folder above.")
        });
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("agent-plugins-marketplaces-page")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .child(div().text_color(p.fg_strong).child("Plugin Marketplaces"))
                    .child(add)
                    .when_some(form.error.clone(), |d, e| {
                        d.child(
                            div()
                                .debug_selector(|| "agent-plugins-marketplaces-error".into())
                                .text_color(p.danger)
                                .child(e),
                        )
                    })
                    .children(rows)
                    .children(empty),
            )
            .child(
                div().flex_none().px_3().py_2().border_t_1().border_color(p.border).child(
                    Button::new("agent-plugins-marketplaces-close")
                        .debug_selector(|| "agent-plugins-marketplaces-close".into())
                        .small()
                        .label("Close")
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(page) = this.plugins_page_mut() {
                                page.marketplaces = None;
                            }
                            cx.notify();
                        })),
                ),
            )
            .into_any_element()
    }

    fn plugin_install_view(&self, form: &InstallForm, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let busy = form.request.is_some();
        let body: Vec<AnyElement> = match &form.preview {
            None => self.plugin_browse_view(form, cx),
            Some(preview) => self.plugin_preview_view(form, preview, cx),
        };
        let mut buttons = div().flex().flex_row().gap_1();
        if form.preview.is_some() {
            buttons = buttons.child(
                Button::new("agent-plugins-install-back")
                    .debug_selector(|| "agent-plugins-install-back".into())
                    .small()
                    .ghost()
                    .label("Back")
                    .disabled(form.installing)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(form) = this.plugin_install_form() {
                            form.preview = None;
                            form.error = None;
                        }
                        cx.notify();
                    })),
            );
        }
        buttons = buttons.child(
            Button::new("agent-plugins-install-cancel")
                .debug_selector(|| "agent-plugins-install-cancel".into())
                .small()
                .ghost()
                .label("Cancel")
                .on_click(cx.listener(|this, _, _, cx| this.plugin_close_install(cx))),
        );
        if form.preview.is_some() {
            buttons = buttons.child(
                Button::new("agent-plugins-install-run")
                    .debug_selector(|| "agent-plugins-install-run".into())
                    .small()
                    .primary()
                    .label(if form.installing { "Installing\u{2026}" } else { "Trust & Install Plugin" })
                    .disabled(!can_install(form) || busy)
                    .on_click(cx.listener(|this, _, _, cx| this.plugin_install(cx))),
            );
        }
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("agent-plugins-install-page")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .child(div().text_color(p.fg_strong).child("Install Agent Plugin"))
                    .children(body)
                    .when_some(form.error.clone(), |d, e| {
                        d.child(
                            div().debug_selector(|| "agent-plugins-install-error".into()).text_color(p.danger).child(e),
                        )
                    }),
            )
            // The buttons stay in view below a long preview, as a dialog's footer would.
            .child(div().flex_none().px_3().py_2().border_t_1().border_color(p.border).child(buttons))
            .into_any_element()
    }

    fn plugin_browse_view(&self, form: &InstallForm, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let busy = form.request.is_some();
        let listing = matches!(form.found, Some(None));
        let source = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "agent-plugins-install-source".into())
                    .child(Input::new(&form.source).small()),
            )
            .child(
                Button::new("agent-plugins-install-browse")
                    .debug_selector(|| "agent-plugins-install-browse".into())
                    .small()
                    .primary()
                    .label(if listing { "Browsing\u{2026}" } else { "Browse" })
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, _, cx| this.plugin_browse(cx))),
            );
        let marketplaces = self
            .plugins_page
            .as_ref()
            .and_then(|page| page.catalog.as_ref())
            .and_then(|c| c.as_ref().ok())
            .map(|c| c.marketplaces.clone())
            .unwrap_or_default();
        let chips = (!marketplaces.is_empty()).then(|| {
            div().flex().flex_row().flex_wrap().gap_1().children(marketplaces.into_iter().map(|m| {
                let selector = format!("agent-plugins-install-marketplace-{}", entry_key(&m.id));
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .ghost()
                    .label(SharedString::from(m.name.clone()))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(form) = this.plugin_install_form() {
                            let input = form.source.clone();
                            input.update(cx, |f, cx| f.set_value(m.source.clone(), window, cx));
                        }
                        this.plugin_browse(cx);
                    }))
            }))
        });
        let found: Option<AnyElement> = match &form.found {
            None | Some(None) | Some(Some(Err(_))) => None,
            Some(Some(Ok(found))) => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!(
                        "{} plugins in {}",
                        found.candidates.len(),
                        found.marketplace_name
                    )))
                    .children(found.candidates.iter().map(|c| {
                        let key = entry_key(&c.name);
                        let candidate = c.clone();
                        let selector = format!("agent-plugins-install-preview-{key}");
                        let previewing = form.previewing.as_deref() == Some(c.name.as_str());
                        let title = match &c.version {
                            Some(v) => format!("{} v{v}", c.display_name),
                            None => c.display_name.clone(),
                        };
                        let installed = match (c.already_installed_workspace, c.already_installed_user) {
                            (true, _) => Some("Installed in the workspace"),
                            (false, true) => Some("Installed for the user"),
                            _ => None,
                        };
                        div()
                            .debug_selector(move || format!("agent-plugins-install-candidate-{key}"))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .p_2()
                            .rounded(metrics::control_radius())
                            .border_1()
                            .border_color(p.border)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().text_color(p.fg_strong).child(title))
                                    .when(!c.description.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_size(metrics::fs_small())
                                                .text_color(p.fg_secondary)
                                                .child(c.description.clone()),
                                        )
                                    })
                                    .when_some(installed, |d, text| {
                                        d.child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(text))
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(selector.clone()))
                                    .debug_selector(move || selector)
                                    .small()
                                    .label(if previewing { "Previewing\u{2026}" } else { "Preview\u{2026}" })
                                    .disabled(busy)
                                    .on_click(cx.listener(move |this, _, _, cx| this.plugin_preview(&candidate, cx))),
                            )
                    }))
                    .into_any_element(),
            ),
        };
        let browse_error = match &form.found {
            Some(Some(Err(e))) => Some(div().text_color(p.danger).child(e.clone()).into_any_element()),
            _ => None,
        };
        let mut out = vec![
            div()
                .text_size(metrics::fs_small())
                .text_color(p.fg_muted)
                .child(
                    "Browse a marketplace or a plugin's repository: a GitHub owner/repo, or a local folder. Review a \
                     plugin's capabilities before installing it: its MCP servers and hooks run commands.",
                )
                .into_any_element(),
            div()
                .text_size(metrics::fs_small())
                .text_color(p.fg_secondary)
                .child("Plugin repository or local folder")
                .into_any_element(),
            source.into_any_element(),
        ];
        out.extend(chips.map(IntoElement::into_any_element));
        out.extend(browse_error);
        out.extend(found);
        out
    }

    fn plugin_preview_view(
        &self,
        form: &InstallForm,
        preview: &AgentPluginPreview,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let p = *theme::palette(cx);
        let panel = cx.entity();
        let label = |text: &'static str| div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text);
        let title = match &preview.version {
            Some(v) => format!("{} v{v}", preview.display_name),
            None => preview.display_name.clone(),
        };
        let scope_button = |id: &'static str, text: &'static str, this: McpScope| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .when(form.scope == this, |b| b.primary())
                .when(form.scope != this, |b| b.ghost())
                .label(text)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(form) = panel.plugin_install_form() {
                        form.scope = this;
                        form.overwrite = false;
                    }
                    cx.notify();
                }))
        };
        let scopes = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .child(scope_button("agent-plugins-install-scope-user", "User", McpScope::User))
            .child(scope_button("agent-plugins-install-scope-workspace", "Workspace", McpScope::Workspace));
        let harnesses = div().flex().flex_row().flex_wrap().gap_1().children(HARNESSES.iter().map(|&(id, name)| {
            let t = target(preview, id);
            let supported = t.is_some_and(|t| t.supported);
            let reason = t.and_then(|t| t.reason.clone()).unwrap_or_else(|| "Unsupported manifest".into());
            let selector = format!("agent-plugins-install-harness-{id}");
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .when(form.harness == id, |b| b.primary())
                .when(form.harness != id, |b| b.ghost())
                .label(name)
                .disabled(!supported)
                .when(!supported, |b| b.tooltip(SharedString::from(reason)))
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(form) = panel.plugin_install_form() {
                        form.harness = id;
                        form.overwrite = false;
                    }
                    cx.notify();
                }))
        }));
        let chosen = target(preview, form.harness);
        let workspace_blocked = form.scope == McpScope::Workspace && chosen.is_some_and(|t| !t.workspace_supported);
        let cap = &preview.capabilities;
        let capabilities = div()
            .debug_selector(|| "agent-plugins-install-capabilities".into())
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(metrics::control_radius())
            .border_1()
            .border_color(if cap.requires_consent || !preview.scan_warnings.is_empty() {
                p.feedback_warning_border
            } else {
                p.border
            })
            .when(cap.requires_consent || !preview.scan_warnings.is_empty(), |d| d.bg(p.feedback_warning))
            .text_size(metrics::fs_small())
            .child(div().text_color(p.fg_secondary).child(format!(
                "{} skills \u{b7} {} MCP servers \u{b7} {} rules \u{b7} {} files",
                cap.skill_count,
                cap.mcp_count,
                cap.rule_count,
                preview.files.len()
            )))
            .children(capability_lines(cap).into_iter().map(|line| div().text_color(p.fg).child(line)))
            .children(
                preview
                    .scan_warnings
                    .iter()
                    .map(|w| div().text_color(p.warning).child(format!("{}: {}", w.file, w.message))),
            );
        let checkbox = |id: &'static str, text: String, checked: bool, flip: fn(&mut InstallForm)| {
            let panel = panel.clone();
            div().debug_selector(move || id.into()).child(
                Checkbox::new(id).checked(checked).label(SharedString::from(text)).on_click(move |_, _, cx| {
                    panel.update(cx, |this, cx| {
                        if let Some(form) = this.plugin_install_form() {
                            flip(form);
                        }
                        cx.notify();
                    })
                }),
            )
        };
        let mut out = vec![
            div()
                .debug_selector(|| "agent-plugins-install-preview".into())
                .flex()
                .flex_col()
                .child(div().text_color(p.fg_strong).child(title))
                .when(!preview.description.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(preview.description.clone()),
                    )
                })
                .when_some(preview.marketplace.clone(), |d, m| {
                    d.child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!("From {m}")))
                })
                .into_any_element(),
            label("Install scope").into_any_element(),
            scopes.into_any_element(),
            label("Target harness").into_any_element(),
            harnesses.into_any_element(),
        ];
        if let Some(reason) = chosen.and_then(|t| t.reason.clone()) {
            out.push(div().text_size(metrics::fs_small()).text_color(p.danger).child(reason).into_any_element());
        }
        if workspace_blocked {
            out.push(
                div()
                    .text_size(metrics::fs_small())
                    .text_color(p.danger)
                    .child("Copilot enables plugins for one repository only when they come from a marketplace.")
                    .into_any_element(),
            );
        }
        out.push(capabilities.into_any_element());
        if cap.requires_consent {
            out.push(
                checkbox(
                    "agent-plugins-install-approve",
                    "Approve bundled MCP server, language server, monitor and lifecycle hook execution".into(),
                    form.approve,
                    |f| f.approve = !f.approve,
                )
                .into_any_element(),
            );
        }
        if !preview.scan_warnings.is_empty() {
            out.push(
                checkbox(
                    "agent-plugins-install-confirm",
                    "Confirm static security scan warnings".into(),
                    form.confirm_warnings,
                    |f| f.confirm_warnings = !f.confirm_warnings,
                )
                .into_any_element(),
            );
        }
        if chosen.is_some_and(|t| t.overwrite_required) {
            out.push(
                checkbox(
                    "agent-plugins-install-overwrite",
                    "Replace the existing plugin directory".into(),
                    form.overwrite,
                    |f| f.overwrite = !f.overwrite,
                )
                .into_any_element(),
            );
        }
        let files: Vec<String> = preview
            .files
            .iter()
            .map(|f| {
                let mut line = format!("{} ({} B)", f.path, f.size);
                if f.executable {
                    line.push_str(" \u{b7} Executable");
                }
                line
            })
            .collect();
        out.push(label("Files").into_any_element());
        out.push(
            div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(files.join("\n")).into_any_element(),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{
        AgentPluginCapabilities, AgentPluginSource, McpScope, capability_lines, component_summary, group_key,
        group_path,
    };
    use core::prelude::v1::test;

    #[test]
    fn summaries_name_only_what_a_plugin_bundles() {
        let mut cap = AgentPluginCapabilities { skill_count: 2, mcp_count: 1, ..Default::default() };
        assert_eq!(component_summary(&cap), "2 skills \u{b7} 1 MCP");
        cap.hook_files = vec!["hooks/hooks.json".into()];
        assert_eq!(component_summary(&cap), "2 skills \u{b7} 1 MCP \u{b7} 1 hooks");
        assert_eq!(component_summary(&AgentPluginCapabilities::default()), "");
    }

    #[test]
    fn every_command_a_plugin_runs_is_listed() {
        let cap = AgentPluginCapabilities {
            stdio_commands: vec!["db: npx db-mcp".into()],
            lsp_commands: vec!["go: gopls serve".into()],
            monitor_commands: vec!["status: tail -F app.log".into()],
            hook_files: vec!["hooks/hooks.json".into()],
            ..Default::default()
        };
        assert_eq!(
            capability_lines(&cap),
            [
                "MCP: db: npx db-mcp",
                "LSP: go: gopls serve",
                "Monitor: status: tail -F app.log",
                "Hook: hooks/hooks.json"
            ]
        );
    }

    #[test]
    fn groups_name_where_enablement_is_kept() {
        assert_eq!(group_path(AgentPluginSource::CopilotUser, McpScope::Workspace), ".github/copilot/settings.json");
        assert_eq!(group_path(AgentPluginSource::ClaudeUser, McpScope::User), "~/.claude/plugins/cache");
        assert_eq!(group_key(AgentPluginSource::CopilotUser, McpScope::Workspace), "copilotuser-workspace");
    }
}
