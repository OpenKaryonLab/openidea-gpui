//! Agent memory (`MemoryPage.tsx`, `memoryModel.ts`): the Memory page of Agent Settings lists the instruction files,
//! path-scoped rules and agents' cross-session auto-memories, grouped by where they were found. It sets how each loads
//! (Auto, Always, Off) for the user or the workspace without touching the file, sets the auto-memory policy and resets
//! an agent's learned notes, adds a new instruction or rule file, promotes an auto-memory note into `AGENTS.md`, and
//! deletes a note.

use super::agents::{field, form_page};
use super::{AgentPanel, AgentPanelEvent, icon_button};
use crate::prompt::{Choice, Prompt};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::{
    AgentMemoryCatalog, AgentMemoryCreateTarget, AgentMemoryKind, AgentMemoryOrigin, AgentMemorySource,
    AgentMemoryState, CreateAgentMemoryInput, McpScope, PromoteAgentMemoryInput,
};
use ide_core::IdeResult;
use ide_core::settings::{AgentMemoryMode, AutoMemoryMode};
use ide_host::ops;
use std::collections::{HashMap, HashSet};

/// The Memory page.
pub struct MemoryPage {
    /// Narrows the list by title, description and path.
    pub search: Entity<InputState>,
    pub tab: MemoryTab,
    /// What was found, or why it could not be read; `None` while it loads.
    pub catalog: Option<Result<AgentMemoryCatalog, String>>,
    /// Entries whose details are open, by id.
    pub expanded: HashSet<String>,
    /// Source groups folded away.
    pub collapsed: HashSet<String>,
    /// Where an entry's mode is written, when chosen; otherwise where its mode came from.
    pub scopes: HashMap<String, McpScope>,
    /// Where the auto-memory policy is written, when chosen.
    pub policy_scope: Option<McpScope>,
    /// The entry (or `auto`) being saved.
    pub busy: Option<String>,
    /// The last change's result, and whether it failed.
    pub notice: Option<(String, bool)>,
    /// Add Memory…, while open.
    pub create: Option<CreateForm>,
    /// Promote to AGENTS.md…, while open.
    pub promote: Option<PromoteForm>,
}

/// Which entries the page lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryTab {
    All,
    Instructions,
    Auto,
    Workspace,
    User,
    AgentFolders,
}

const TABS: [(MemoryTab, &str, &str); 6] = [
    (MemoryTab::All, "All Sources", "all"),
    (MemoryTab::Instructions, "Instructions & Rules", "instructions"),
    (MemoryTab::Auto, "Auto Memory", "auto"),
    (MemoryTab::Workspace, "Workspace", "workspace"),
    (MemoryTab::User, "User", "user"),
    (MemoryTab::AgentFolders, "Agent Folders", "agent-folders"),
];

/// Add Memory…: where, which format, and the file's text.
pub struct CreateForm {
    pub scope: McpScope,
    pub target: AgentMemoryCreateTarget,
    pub name: Entity<InputState>,
    pub description: Entity<InputState>,
    pub paths: Entity<InputState>,
    pub content: Entity<TextareaState>,
    pub saving: bool,
    pub error: Option<String>,
}

/// Promote to AGENTS.md…: the note, the section it goes under, and whether the note is removed.
pub struct PromoteForm {
    pub id: String,
    pub title: String,
    pub heading: Entity<InputState>,
    pub remove: bool,
    pub saving: bool,
    pub error: Option<String>,
}

/// Each source's group: its title and the files it is read from, in order.
pub const GROUPS: [(AgentMemorySource, &str, &str); 12] = [
    (AgentMemorySource::Workspace, "Workspace", "AGENTS.md · AGENTS.override.md"),
    (AgentMemorySource::ClaudeWorkspace, "Claude Code", "CLAUDE.md · CLAUDE.local.md · .claude/rules"),
    (AgentMemorySource::ClaudeUser, "Claude Code (User)", "~/.claude/CLAUDE.md · ~/.claude/rules"),
    (AgentMemorySource::ClaudeAuto, "Claude Code (Auto Memory)", "~/.claude/projects/\u{2026}/memory"),
    (AgentMemorySource::GithubWorkspace, "GitHub Copilot", ".github/copilot-instructions.md · .github/instructions"),
    (
        AgentMemorySource::CopilotUser,
        "GitHub Copilot (User)",
        "~/.copilot/copilot-instructions.md · ~/.copilot/instructions",
    ),
    (AgentMemorySource::CodexUser, "Codex (User)", "~/.codex/AGENTS.md"),
    (AgentMemorySource::CodexAuto, "Codex (Auto Memory)", "~/.codex/memories"),
    (AgentMemorySource::CursorWorkspace, "Cursor", ".cursor/rules · .cursorrules"),
    (AgentMemorySource::GeminiWorkspace, "Gemini CLI", "GEMINI.md"),
    (AgentMemorySource::GeminiUser, "Gemini CLI (User)", "~/.gemini/GEMINI.md"),
    (AgentMemorySource::HermesAuto, "Hermes Agent (Auto Memory)", "~/.hermes/memories"),
];

fn group_title(source: AgentMemorySource) -> &'static str {
    GROUPS.iter().find(|g| g.0 == source).map(|g| g.1).unwrap_or("Other")
}

/// A stable name for a source, for selectors.
fn source_key(source: AgentMemorySource) -> String {
    format!("{source:?}").to_lowercase()
}

/// A stable name for an entry, for selectors: its id with `::` and path separators made plain.
pub fn entry_key(id: &str) -> String {
    id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect()
}

/// Whether `tab` lists `state`.
pub fn in_tab(state: &AgentMemoryState, tab: MemoryTab) -> bool {
    use AgentMemorySource as S;
    let (source, kind) = (state.entry.source, state.entry.kind);
    match tab {
        MemoryTab::All => true,
        MemoryTab::Instructions => matches!(kind, AgentMemoryKind::Instruction | AgentMemoryKind::Rule),
        MemoryTab::Auto => kind == AgentMemoryKind::AutoNote,
        MemoryTab::Workspace => source.is_workspace(),
        MemoryTab::User => matches!(source, S::ClaudeUser | S::CopilotUser | S::CodexUser | S::GeminiUser),
        MemoryTab::AgentFolders => source != S::Workspace,
    }
}

/// Whether the search `query` matches the entry's title, description or path.
pub fn memory_matches(state: &AgentMemoryState, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    let e = &state.entry;
    q.is_empty()
        || e.title.to_lowercase().contains(&q)
        || e.description.to_lowercase().contains(&q)
        || e.path.0.to_string_lossy().to_lowercase().contains(&q)
}

pub fn mode_label(mode: AgentMemoryMode) -> &'static str {
    match mode {
        AgentMemoryMode::Auto => "Auto",
        AgentMemoryMode::Always => "Always",
        AgentMemoryMode::Off => "Off",
    }
}

pub fn auto_label(mode: AutoMemoryMode) -> &'static str {
    match mode {
        AutoMemoryMode::Inherit => "Inherit",
        AutoMemoryMode::ReadWrite => "Read & Write",
        AutoMemoryMode::ReadOnly => "Read Only",
        AutoMemoryMode::Off => "Off",
    }
}

fn kind_label(kind: AgentMemoryKind) -> &'static str {
    match kind {
        AgentMemoryKind::Instruction => "Instruction",
        AgentMemoryKind::Rule => "Rule",
        AgentMemoryKind::AutoNote => "Auto Memory",
    }
}

/// Where an entry's mode is written unless another scope is chosen: where its mode came from.
fn default_scope(state: &AgentMemoryState) -> McpScope {
    match state.origin {
        AgentMemoryOrigin::Workspace | AgentMemoryOrigin::Trust => McpScope::Workspace,
        _ => McpScope::User,
    }
}

/// The formats Add Memory… writes, with whether they need a name, in `scope`.
pub fn targets(scope: McpScope) -> Vec<(AgentMemoryCreateTarget, &'static str, &'static str)> {
    let mut all = vec![
        (
            AgentMemoryCreateTarget::AgentsMd,
            "agents-md",
            match scope {
                McpScope::Workspace => "AGENTS.md",
                McpScope::User => "AGENTS.md (~/.codex)",
            },
        ),
        (AgentMemoryCreateTarget::ClaudeRule, "claude-rule", "Claude Rule (.claude/rules)"),
        (AgentMemoryCreateTarget::CopilotInstruction, "copilot", "Copilot Instruction (*.instructions.md)"),
    ];
    if scope == McpScope::Workspace {
        all.push((AgentMemoryCreateTarget::CursorRule, "cursor-rule", "Cursor Rule (.cursor/rules)"));
    }
    all
}

/// Comma-separated globs, trimmed, without empty ones.
pub fn split_paths(text: &str) -> Vec<String> {
    text.split(',').map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned).collect()
}

impl AgentPanel {
    pub(super) fn open_memory_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.memory_page.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Type to search\u{2026}"));
            self._memory_search =
                Some(cx.subscribe(&search, |_, _, _: &gpui_kit::component::input::InputEvent, cx| cx.notify()));
            self.memory_page = Some(MemoryPage {
                search,
                tab: MemoryTab::All,
                catalog: None,
                expanded: HashSet::new(),
                collapsed: HashSet::new(),
                scopes: HashMap::new(),
                policy_scope: None,
                busy: None,
                notice: None,
                create: None,
                promote: None,
            });
        }
        self.load_memory_page(cx);
    }

    fn memory_page_mut(&mut self) -> Option<&mut MemoryPage> {
        self.memory_page.as_mut()
    }

    /// Reads the catalog again (Rescan), for the page and the composer's picker.
    pub fn load_memory_page(&mut self, cx: &mut Context<Self>) {
        let call = self.backend.call(cx, |host, w| async move { ops::agent::agent_memory_list(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| this.memory_listed(result, cx)).ok();
        })
        .detach();
    }

    fn memory_listed(&mut self, result: Result<AgentMemoryCatalog, String>, cx: &mut Context<Self>) {
        if let Ok(catalog) = &result {
            self.memory = Some(catalog.clone());
        }
        if let Some(page) = self.memory_page_mut() {
            page.catalog = Some(result);
        }
        cx.notify();
    }

    /// Runs a change that answers with the new catalog; `done` says what the page reports.
    fn memory_change(
        &mut self,
        busy: String,
        call: Task<IdeResult<AgentMemoryCatalog>>,
        done: impl FnOnce(&mut Self) -> Option<String> + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(page) = self.memory_page_mut() {
            page.busy = Some(busy);
            page.notice = None;
        }
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(page) = this.memory_page_mut() {
                    page.busy = None;
                }
                match result {
                    Ok(catalog) => {
                        let text = done(this);
                        this.memory_listed(Ok(catalog), cx);
                        if let Some(page) = this.memory_page_mut() {
                            page.notice = text.map(|t| (t, false));
                        }
                    }
                    Err(e) => {
                        if let Some(page) = this.memory_page_mut() {
                            page.notice = Some((e.message, true));
                        }
                        this.load_memory_page(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn memory_state(&self, id: &str) -> Option<&AgentMemoryState> {
        self.memory_page.as_ref()?.catalog.as_ref()?.as_ref().ok()?.entries.iter().find(|s| s.entry.id == id)
    }

    /// Sets how entry `id` loads, in the scope chosen for it.
    pub fn memory_set_mode(&mut self, id: &str, mode: AgentMemoryMode, cx: &mut Context<Self>) {
        let Some(state) = self.memory_state(id).cloned() else { return };
        let Some(page) = self.memory_page.as_ref() else { return };
        if state.mode == mode && !page.scopes.contains_key(id) {
            return;
        }
        let scope = page.scopes.get(id).copied().unwrap_or_else(|| default_scope(&state));
        let (key, agents) = (id.to_owned(), state.agents.clone());
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_memory_set_mode(&host, &w, key, scope, mode, agents).await
        });
        self.memory_change(id.to_owned(), call, |_| None, cx);
    }

    /// Sets the auto-memory policy for every agent, in the chosen scope.
    pub fn memory_set_auto(&mut self, mode: AutoMemoryMode, cx: &mut Context<Self>) {
        let Some(page) = self.memory_page.as_ref() else { return };
        let scope = page.policy_scope.unwrap_or_else(|| policy_scope(page));
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_memory_set_auto(&host, &w, scope, None, mode).await
        });
        self.memory_change("auto".into(), call, |_| None, cx);
    }

    /// Deletes the learned notes of `provider`, after asking.
    pub fn memory_reset_provider(&mut self, provider: &str, label: &str, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.entity();
        let (provider, name) = (provider.to_owned(), label.to_owned());
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| {
                let (key, name) = (provider.clone(), name.clone());
                let call = this.backend.call(cx, move |host, w| async move {
                    ops::agent::agent_memory_reset_provider(&host, &w, key).await
                });
                this.memory_change(
                    format!("reset:{provider}"),
                    call,
                    move |_| Some(format!("Reset {name}'s memory.")),
                    cx,
                );
            })
        };
        let prompt = Prompt {
            title: crate::locale::message("Reset {agent}'s Memory", "agent", label),
            body: crate::locale::message(
                "Delete the notes {agent} has learned in its auto-memory? This can't be undone.",
                "agent",
                label,
            ),
            input: None,
            choices: vec![Choice::new("Reset", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    /// Deletes an auto-memory note's file, after asking.
    pub fn memory_delete(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(state) = self.memory_state(id).cloned() else { return };
        let panel = cx.entity();
        let (key, title) = (id.to_owned(), state.entry.title.clone());
        let run = move |_: Option<String>, _: &mut Window, cx: &mut App| {
            panel.update(cx, |this, cx| {
                let (id, title) = (key.clone(), title.clone());
                let call = this
                    .backend
                    .call(cx, move |host, w| async move { ops::agent::agent_memory_delete(&host, &w, id).await });
                this.memory_change(key.clone(), call, move |_| Some(format!("Deleted {title}.")), cx);
            })
        };
        let prompt = Prompt {
            title: crate::locale::message("Delete {name}", "name", &state.entry.title),
            body: crate::locale::message("Delete the file {path}?", "path", &state.entry.path.0.display().to_string()),
            input: None,
            choices: vec![Choice::new("Delete", run).danger().primary(), Choice::cancel()],
        };
        self.overlay.update(cx, |o, cx| o.ask(prompt, window, cx));
    }

    pub fn memory_open_file(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(state) = self.memory_state(id) {
            cx.emit(AgentPanelEvent::OpenFile { path: state.entry.path.0.clone(), line: None, column: None });
        }
    }

    pub fn memory_open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let form = CreateForm {
            scope: McpScope::Workspace,
            target: AgentMemoryCreateTarget::AgentsMd,
            name: input("Conventions", window, cx),
            description: input("Short summary", window, cx),
            paths: input("src/**/*.rs, docs/**", window, cx),
            content: cx.new(|cx| TextareaState::new(window, cx).auto_grow(6, 16)),
            saving: false,
            error: None,
        };
        if let Some(page) = self.memory_page_mut() {
            page.promote = None;
            page.create = Some(form);
        }
        cx.notify();
    }

    fn memory_create(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.memory_page.as_mut().and_then(|p| p.create.as_mut()) else { return };
        let name = form.name.read(cx).value().trim().to_owned();
        let content = form.content.read(cx).value().to_string();
        let error = if content.trim().is_empty() {
            Some("Write the text the agents should load.")
        } else if form.target != AgentMemoryCreateTarget::AgentsMd && name.is_empty() {
            Some("A rule or instruction file needs a name.")
        } else {
            None
        };
        if let Some(error) = error {
            form.error = Some(error.into());
            cx.notify();
            return;
        }
        let description = form.description.read(cx).value().trim().to_owned();
        let input = CreateAgentMemoryInput {
            scope: form.scope,
            target: form.target,
            name,
            description: (!description.is_empty()).then_some(description),
            paths: split_paths(&form.paths.read(cx).value()),
            content,
        };
        form.saving = true;
        form.error = None;
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_memory_create(&host, &w, input).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(catalog) => {
                        if let Some(page) = this.memory_page_mut() {
                            page.create = None;
                            page.notice = Some(("Added the memory file.".into(), false));
                        }
                        this.memory_listed(Ok(catalog), cx);
                    }
                    Err(e) => {
                        if let Some(form) = this.memory_page_mut().and_then(|p| p.create.as_mut()) {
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

    pub fn memory_open_promote(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(title) = self.memory_state(id).map(|s| s.entry.title.clone()) else { return };
        let heading = cx.new(|cx| InputState::new(window, cx).placeholder("Section heading (optional)"));
        if let Some(page) = self.memory_page_mut() {
            page.create = None;
            page.promote =
                Some(PromoteForm { id: id.to_owned(), title, heading, remove: false, saving: false, error: None });
        }
        cx.notify();
    }

    fn memory_promote(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.memory_page.as_mut().and_then(|p| p.promote.as_mut()) else { return };
        let heading = form.heading.read(cx).value().trim().to_owned();
        let input = PromoteAgentMemoryInput {
            source_id: form.id.clone(),
            heading: (!heading.is_empty()).then_some(heading),
            remove_source: form.remove,
        };
        let title = form.title.clone();
        form.saving = true;
        form.error = None;
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_memory_promote(&host, &w, input).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(catalog) => {
                        if let Some(page) = this.memory_page_mut() {
                            page.promote = None;
                            page.notice = Some((format!("Promoted {title} to AGENTS.md."), false));
                        }
                        this.memory_listed(Ok(catalog), cx);
                    }
                    Err(e) => {
                        if let Some(form) = this.memory_page_mut().and_then(|p| p.promote.as_mut()) {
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

    pub(super) fn memory_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.memory_page.as_ref()?;
        if let Some(form) = &page.create {
            return Some(self.memory_create_view(form, window, cx));
        }
        if let Some(form) = &page.promote {
            return Some(self.memory_promote_view(form, cx));
        }
        let p = *theme::palette(cx);
        let catalog = page.catalog.as_ref().and_then(|c| c.as_ref().ok());
        let entries: &[AgentMemoryState] = catalog.map(|c| c.entries.as_slice()).unwrap_or(&[]);
        let tabs = div().flex().flex_row().flex_wrap().gap_1().children(TABS.iter().map(|&(tab, label, key)| {
            let count = entries.iter().filter(|s| in_tab(s, tab)).count();
            let selector = format!("agent-memory-tab-{key}");
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .when(page.tab == tab, |b| b.primary())
                .when(page.tab != tab, |b| b.ghost())
                .label(SharedString::from(format!("{label} {count}")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(page) = this.memory_page_mut() {
                        page.tab = tab;
                    }
                    cx.notify();
                }))
        }));
        let toolbar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "agent-memory-search".into())
                    .child(Input::new(&page.search).small()),
            )
            .child(
                Button::new("agent-memory-add")
                    .debug_selector(|| "agent-memory-add".into())
                    .small()
                    .label("Add Memory\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.memory_open_create(window, cx))),
            )
            .child(
                icon_button("agent-memory-rescan", "refresh", "Rescan", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.load_memory_page(cx))),
            );
        let notice = page.notice.as_ref().map(|(text, failed)| {
            div()
                .debug_selector(|| "agent-memory-notice".into())
                .text_size(metrics::fs_small())
                .text_color(if *failed { p.danger } else { p.fg_secondary })
                .child(text.clone())
        });
        let policy = catalog.map(|c| self.memory_policy_view(c, page, cx));
        let query = page.search.read(cx).value().to_string();
        let mut sections: Vec<AnyElement> = Vec::new();
        for &(source, title, paths) in &GROUPS {
            let items: Vec<&AgentMemoryState> = entries
                .iter()
                .filter(|s| s.entry.source == source && in_tab(s, page.tab) && memory_matches(s, &query))
                .collect();
            if items.is_empty() {
                continue;
            }
            let key = source_key(source);
            let collapsed = page.collapsed.contains(&key);
            let selector = format!("agent-memory-group-{key}");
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
                    .child(crate::icons::icon(if collapsed { "chevron-right" } else { "chevron-down" }, px(12.), cx))
                    .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(title))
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
                        div().min_w_0().truncate().text_size(metrics::fs_small()).text_color(p.fg_muted).child(paths),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(page) = this.memory_page_mut()
                            && !page.collapsed.remove(&key)
                        {
                            page.collapsed.insert(key.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if !collapsed {
                sections.extend(items.into_iter().map(|state| self.memory_card(state, page, cx)));
            }
        }
        let empty = match &page.catalog {
            None => Some(("Loading\u{2026}".to_owned(), false)),
            Some(Err(e)) => Some((e.clone(), true)),
            Some(Ok(c)) if c.entries.is_empty() => {
                Some(("No instruction files, rules, or auto-memories found.".to_owned(), false))
            }
            Some(Ok(_)) if sections.is_empty() => Some(("Nothing matches.".to_owned(), false)),
            Some(Ok(_)) => None,
        };
        Some(
            div()
                .id("agent-memory-page")
                .debug_selector(|| "agent-memory-page".into())
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(
                    "Instructions, path-scoped rules, and cross-session auto-memories across agents. Modes set here \
                     never modify tracked repository files.",
                ))
                .children(policy)
                .child(tabs)
                .child(toolbar)
                .children(notice)
                .when_some(empty, |d, (text, failed)| {
                    d.child(
                        div()
                            .debug_selector(|| "agent-memory-empty".into())
                            .text_color(if failed { p.danger } else { p.fg_muted })
                            .child(text),
                    )
                })
                .children(sections)
                .into_any_element(),
        )
    }

    /// Cross-Session Auto-Memory: the policy for every agent, and each agent's notes with Reset.
    fn memory_policy_view(
        &self,
        catalog: &AgentMemoryCatalog,
        page: &MemoryPage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let busy = page.busy.as_deref() == Some("auto");
        let scope = page.policy_scope.unwrap_or_else(|| policy_scope(page));
        let scope_button = |id: &'static str, label: &'static str, this: McpScope| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .when(scope == this, |b| b.primary())
                .when(scope != this, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(page) = panel.memory_page_mut() {
                        page.policy_scope = Some(this);
                    }
                    cx.notify();
                }))
        };
        let scopes = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(scope_button("agent-memory-auto-scope-global", "Global", McpScope::User))
            .child(scope_button("agent-memory-auto-scope-workspace", "Workspace", McpScope::Workspace));
        let modes = div().flex().flex_row().flex_wrap().gap_1().children(
            [
                (AutoMemoryMode::Inherit, "inherit"),
                (AutoMemoryMode::ReadWrite, "read-write"),
                (AutoMemoryMode::ReadOnly, "read-only"),
                (AutoMemoryMode::Off, "off"),
            ]
            .map(|(mode, id)| {
                let selector = format!("agent-memory-auto-{id}");
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .when(catalog.auto_memory == mode, |b| b.primary())
                    .when(catalog.auto_memory != mode, |b| b.ghost())
                    .label(auto_label(mode))
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| this.memory_set_auto(mode, cx)))
            }),
        );
        let chips = catalog.providers.iter().filter(|a| a.supports_auto_control).map(|a| {
            let on = a.mode != AutoMemoryMode::Off;
            let mut text = format!("{} · {}", a.label, auto_label(a.mode));
            if a.note_count > 0 {
                text.push_str(&format!(" · {} notes", a.note_count));
            }
            let reset =
                (a.supports_reset && (a.note_count > 0 || a.rollout_count > 0)).then(|| {
                    let (provider, label) = (a.provider.clone(), a.label.clone());
                    let selector = format!("agent-memory-reset-{}", a.provider);
                    Button::new(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .small()
                        .ghost()
                        .label("Reset")
                        .disabled(page.busy.as_deref() == Some(&format!("reset:{}", a.provider)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.memory_reset_provider(&provider, &label, window, cx)
                        }))
                });
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .child(div().size(px(6.)).rounded_full().bg(if on { p.success } else { p.fg_muted }))
                .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text))
                .children(reset)
        });
        div()
            .debug_selector(|| "agent-memory-policy".into())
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
                    .child(div().flex_1().text_color(p.fg_strong).child("Cross-Session Auto-Memory"))
                    .when(catalog.auto_memory_origin == AgentMemoryOrigin::Workspace, |d| {
                        d.child(
                            div()
                                .px_1()
                                .rounded(metrics::control_radius())
                                .border_1()
                                .border_color(p.border)
                                .text_size(metrics::fs_tiny())
                                .text_color(p.fg_secondary)
                                .child("Workspace"),
                        )
                    })
                    .child(scopes),
            )
            .child(modes)
            .child(div().flex().flex_row().flex_wrap().gap_1().children(chips))
            .into_any_element()
    }

    fn memory_card(&self, state: &AgentMemoryState, page: &MemoryPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let entry = &state.entry;
        let key = entry_key(&entry.id);
        let expanded = page.expanded.contains(&entry.id);
        let busy = page.busy.as_deref() == Some(entry.id.as_str());
        let locked = state.origin == AgentMemoryOrigin::Trust;
        let modes = div().flex().flex_row().gap_1().flex_none().children(
            [(AgentMemoryMode::Auto, "auto"), (AgentMemoryMode::Always, "always"), (AgentMemoryMode::Off, "off")].map(
                |(mode, name)| {
                    let selector = format!("agent-memory-mode-{key}-{name}");
                    let id = entry.id.clone();
                    Button::new(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .small()
                        .when(state.mode == mode, |b| b.primary())
                        .when(state.mode != mode, |b| b.ghost())
                        .label(mode_label(mode))
                        .tooltip(SharedString::from(format!("Mode for {}", entry.title)))
                        .disabled(busy || (locked && mode != AgentMemoryMode::Off))
                        .on_click(cx.listener(move |this, _, _, cx| this.memory_set_mode(&id, mode, cx)))
                },
            ),
        );
        let toggle = entry.id.clone();
        let header = div()
            .id(SharedString::from(format!("agent-memory-expand-{key}")))
            .debug_selector({
                let key = key.clone();
                move || format!("agent-memory-expand-{key}")
            })
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .min_w_0()
            .flex_1()
            .cursor_pointer()
            .child(crate::icons::icon(if expanded { "chevron-down" } else { "chevron-right" }, px(12.), cx))
            .child(div().min_w_0().truncate().text_color(p.fg_strong).child(entry.title.clone()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(page) = this.memory_page_mut()
                    && !page.expanded.remove(&toggle)
                {
                    page.expanded.insert(toggle.clone());
                }
                cx.notify();
            }));
        let mut pills = vec![kind_label(entry.kind).to_owned(), format!("~{} tokens", entry.approx_tokens)];
        if let Some(category) = &entry.category {
            pills.push(category.clone());
        }
        if state.origin == AgentMemoryOrigin::Workspace {
            pills.push("Workspace setting".into());
        }
        if locked {
            pills.push("Untrusted workspace".into());
        }
        if !entry.valid {
            pills.push("Warning".into());
        }
        let pill = |text: String| {
            div()
                .px_1()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.border)
                .text_size(metrics::fs_tiny())
                .text_color(p.fg_secondary)
                .child(text)
        };
        let details = expanded.then(|| self.memory_details(state, page, cx));
        let selector = format!("agent-memory-entry-{key}");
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
                    .child(header)
                    .children(pills.into_iter().map(pill))
                    .child(modes),
            )
            .when(!entry.description.is_empty(), |d| {
                d.child(
                    div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(entry.description.clone()),
                )
            })
            .children(details)
            .into_any_element()
    }

    fn memory_details(&self, state: &AgentMemoryState, page: &MemoryPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let entry = &state.entry;
        let key = entry_key(&entry.id);
        let scope = page.scopes.get(&entry.id).copied().unwrap_or_else(|| default_scope(state));
        let scope_button = |name: &'static str, label: &'static str, this: McpScope| {
            let selector = format!("agent-memory-scope-{key}-{name}");
            let id = entry.id.clone();
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .when(scope == this, |b| b.primary())
                .when(scope != this, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(page) = panel.memory_page_mut() {
                        page.scopes.insert(id.clone(), this);
                    }
                    cx.notify();
                }))
        };
        let scopes = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(scope_button("global", "Global", McpScope::User))
            .child(scope_button("workspace", "Workspace", McpScope::Workspace))
            .into_any_element();
        let row = |label: &'static str, value: AnyElement| {
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(div().w(px(96.)).flex_none().text_color(p.fg_muted).child(label))
                .child(div().flex_1().min_w_0().child(value))
        };
        let text = |s: String| div().text_color(p.fg_secondary).child(s).into_any_element();
        let validation = if entry.warnings.is_empty() { "Valid".to_owned() } else { entry.warnings.join("; ") };
        let also_in: Vec<&str> = entry.also_in.iter().map(|s| group_title(*s)).collect();
        let button = |name: &str, label: &'static str| {
            let selector = format!("agent-memory-{name}-{key}");
            Button::new(SharedString::from(selector.clone())).debug_selector(move || selector).small().label(label)
        };
        let id = entry.id.clone();
        let mut actions = vec![
            button("open", "Open in Editor")
                .on_click(cx.listener(move |this, _, _, cx| this.memory_open_file(&id, cx)))
                .into_any_element(),
        ];
        if entry.kind == AgentMemoryKind::AutoNote {
            let id = entry.id.clone();
            actions.push(
                button("promote", "Promote to AGENTS.md\u{2026}")
                    .on_click(cx.listener(move |this, _, window, cx| this.memory_open_promote(&id, window, cx)))
                    .into_any_element(),
            );
        }
        if entry.writable {
            let id = entry.id.clone();
            actions.push(
                button("delete", "Delete")
                    .ghost()
                    .on_click(cx.listener(move |this, _, window, cx| this.memory_delete(&id, window, cx)))
                    .into_any_element(),
            );
        }
        div()
            .debug_selector({
                let key = key.clone();
                move || format!("agent-memory-details-{key}")
            })
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .text_size(metrics::fs_small())
            .child(row("Mode applies to", scopes))
            .child(row("Path", text(entry.path.0.display().to_string())))
            .when(!also_in.is_empty(), |d| d.child(row("Also linked in", text(also_in.join(" · ")))))
            .when(!entry.paths.is_empty(), |d| d.child(row("Paths", text(entry.paths.join(", ")))))
            .when_some(entry.plugin_name.clone().or(entry.plugin_id.clone()), |d, plugin| {
                d.child(row("Plugin", text(plugin)))
            })
            .child(row("Validation", text(validation)))
            .child(div().flex().flex_row().flex_wrap().gap_1().children(actions))
            .into_any_element()
    }

    fn memory_create_view(&self, form: &CreateForm, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let scope_button = |id: &'static str, label: &'static str, this: McpScope| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .when(form.scope == this, |b| b.primary())
                .when(form.scope != this, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(form) = panel.memory_page_mut().and_then(|p| p.create.as_mut()) {
                        form.scope = this;
                        if this == McpScope::User && form.target == AgentMemoryCreateTarget::CursorRule {
                            form.target = AgentMemoryCreateTarget::AgentsMd;
                        }
                    }
                    cx.notify();
                }))
        };
        let scopes = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(scope_button("agent-memory-create-workspace", "Workspace", McpScope::Workspace))
            .child(scope_button("agent-memory-create-global", "Global", McpScope::User))
            .into_any_element();
        let formats = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .children(targets(form.scope).into_iter().map(|(target, key, label)| {
                let selector = format!("agent-memory-create-format-{key}");
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .when(form.target == target, |b| b.primary())
                    .when(form.target != target, |b| b.ghost())
                    .label(label)
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        if let Some(form) = panel.memory_page_mut().and_then(|p| p.create.as_mut()) {
                            form.target = target;
                        }
                        cx.notify();
                    }))
            }))
            .into_any_element();
        let named = form.target != AgentMemoryCreateTarget::AgentsMd;
        let mut fields = vec![
            field("Scope", "agent-memory-create-scope", scopes, None, cx),
            field("Format", "agent-memory-create-format", formats, None, cx),
        ];
        if named {
            fields.push(field(
                "Name",
                "agent-memory-create-name",
                Input::new(&form.name).small().into_any_element(),
                None,
                cx,
            ));
            fields.push(field(
                "Description",
                "agent-memory-create-description",
                Input::new(&form.description).small().into_any_element(),
                None,
                cx,
            ));
            fields.push(field(
                "Paths",
                "agent-memory-create-paths",
                Input::new(&form.paths).small().into_any_element(),
                Some("Comma-separated globs; the rule loads only for matching files."),
                cx,
            ));
        }
        fields.push(field(
            "Content",
            "agent-memory-create-content",
            Textarea::new(&form.content).into_any_element(),
            Some(if named { "Written below the file's front matter." } else { "Appended to AGENTS.md." }),
            cx,
        ));
        let buttons = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                Button::new("agent-memory-create-save")
                    .debug_selector(|| "agent-memory-create-save".into())
                    .small()
                    .primary()
                    .label("Create")
                    .disabled(form.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.memory_create(cx))),
            )
            .child(
                Button::new("agent-memory-create-cancel")
                    .debug_selector(|| "agent-memory-create-cancel".into())
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.memory_page_mut() {
                            page.create = None;
                        }
                        cx.notify();
                    })),
            );
        form_page("Add Memory".into(), fields, form.error.clone(), "agent-memory-create-error", buttons, cx)
    }

    fn memory_promote_view(&self, form: &PromoteForm, cx: &mut Context<Self>) -> AnyElement {
        let panel = cx.entity();
        let fields = vec![
            field(
                "Section heading (optional)",
                "agent-memory-promote-heading",
                Input::new(&form.heading).small().into_any_element(),
                Some("The note is appended to the workspace's AGENTS.md, under this heading."),
                cx,
            ),
            div()
                .debug_selector(|| "agent-memory-promote-remove".into())
                .child(
                    Checkbox::new("agent-memory-promote-remove")
                        .checked(form.remove)
                        .label("Remove original auto-memory note after promoting")
                        .on_click(move |_, _, cx| {
                            panel.update(cx, |this, cx| {
                                if let Some(form) = this.memory_page_mut().and_then(|p| p.promote.as_mut()) {
                                    form.remove = !form.remove;
                                }
                                cx.notify();
                            })
                        }),
                )
                .into_any_element(),
        ];
        let buttons = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                Button::new("agent-memory-promote-run")
                    .debug_selector(|| "agent-memory-promote-run".into())
                    .small()
                    .primary()
                    .label("Promote")
                    .disabled(form.saving)
                    .on_click(cx.listener(|this, _, _, cx| this.memory_promote(cx))),
            )
            .child(
                Button::new("agent-memory-promote-cancel")
                    .debug_selector(|| "agent-memory-promote-cancel".into())
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(page) = this.memory_page_mut() {
                            page.promote = None;
                        }
                        cx.notify();
                    })),
            );
        form_page(
            format!("Promote {} to AGENTS.md", form.title),
            fields,
            form.error.clone(),
            "agent-memory-promote-error",
            buttons,
            cx,
        )
    }
}

/// Where the auto-memory policy is written unless another scope is chosen: where it came from.
fn policy_scope(page: &MemoryPage) -> McpScope {
    match page.catalog.as_ref().and_then(|c| c.as_ref().ok()).map(|c| c.auto_memory_origin) {
        Some(AgentMemoryOrigin::Workspace | AgentMemoryOrigin::Trust) => McpScope::Workspace,
        _ => McpScope::User,
    }
}

#[cfg(test)]
mod tests {
    use super::{McpScope, entry_key, split_paths, targets};
    use core::prelude::v1::test;

    #[test]
    fn rule_paths_are_split_on_commas() {
        assert_eq!(split_paths(" src/**/*.rs, ,docs/** "), ["src/**/*.rs", "docs/**"]);
        assert!(split_paths("").is_empty());
    }

    #[test]
    fn cursor_rules_are_offered_only_in_the_workspace() {
        assert_eq!(targets(McpScope::Workspace).len(), 4);
        assert_eq!(targets(McpScope::User).len(), 3);
    }

    #[test]
    fn entry_keys_are_plain() {
        assert_eq!(entry_key("workspace::AGENTS.md"), "workspace__AGENTS.md");
        assert_eq!(entry_key("claudeAuto::proj/memory/a b.md"), "claudeAuto__proj_memory_a_b.md");
    }
}
