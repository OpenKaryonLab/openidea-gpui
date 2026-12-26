//! Agent skills (`SkillsPage.tsx`, `InstallSkillDialog.tsx`, `skillsModel.ts`): the Skills page of Agent Settings
//! lists every skill the project, the user's folders, plugins and the agents' own folders expose, grouped by where it
//! was found, sets how each may run (Auto, Slash only, Off) for the user or the workspace without touching its
//! `SKILL.md`, shows its path and validation, and opens it. Install Skill… fetches a GitHub source, previews a skill
//! with its files and the static scan's warnings, and installs it for the user or the workspace.

use super::{AgentPanel, AgentPanelEvent, icon_button};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::skill_installer::{
    InstallRemoteSkillRequest, RemoteSkillBrowseResult, RemoteSkillPreview, SkillScanWarningKind,
};
use ide_agent::{AgentSkillOrigin, AgentSkillSource, AgentSkillState, McpScope};
use ide_core::RequestId;
use ide_core::settings::AgentSkillMode;
use ide_host::ops;
use std::collections::{BTreeMap, HashMap, HashSet};

/// The Skills page.
pub struct SkillsPage {
    /// Narrows the list by name, description and path.
    pub search: Entity<InputState>,
    pub tab: SourceTab,
    /// The discovered skills, or why they could not be listed; `None` while they load.
    pub skills: Option<Result<Vec<AgentSkillState>, String>>,
    /// Skills whose details are open, by `source:name`.
    pub expanded: HashSet<String>,
    /// Source groups folded away.
    pub collapsed: HashSet<String>,
    /// Where a skill's mode is written, when chosen; otherwise where its mode came from.
    pub scopes: HashMap<String, McpScope>,
    /// The skill whose mode is being saved.
    pub busy: Option<String>,
    /// The last change's result, and whether it failed.
    pub notice: Option<(String, bool)>,
    /// Install Skill…, while open.
    pub install: Option<InstallForm>,
}

/// Which sources the page lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceTab {
    All,
    Workspace,
    User,
    Plugins,
    AgentFolders,
}

const TABS: [(SourceTab, &str, &str); 5] = [
    (SourceTab::All, "All Sources", "all"),
    (SourceTab::Workspace, "Workspace", "workspace"),
    (SourceTab::User, "User", "user"),
    (SourceTab::Plugins, "Plugins", "plugins"),
    (SourceTab::AgentFolders, "Agent Folders", "agent-folders"),
];

/// Install Skill…: a source, its skills, the chosen one's preview, and where it goes.
pub struct InstallForm {
    pub source: Entity<InputState>,
    pub scope: McpScope,
    /// The source's skills; `Some(None)` while they are fetched.
    pub found: Option<Option<Result<RemoteSkillBrowseResult, String>>>,
    /// The chosen skill's folder in the repository.
    pub selected: Option<String>,
    /// The chosen skill's preview; `Some(None)` while it is fetched.
    pub preview: Option<Option<Result<RemoteSkillPreview, String>>>,
    /// The scan's warnings were reviewed.
    pub reviewed: bool,
    /// Replace a folder of the same name.
    pub overwrite: bool,
    pub installing: bool,
    pub error: Option<String>,
    /// The fetch, preview or install in flight (for Cancel).
    pub request: Option<RequestId>,
}

/// Each source's group: its label and the folders it is read from, in precedence order.
pub const GROUPS: [(AgentSkillSource, &str, &str); 11] = [
    (AgentSkillSource::Workspace, "Workspace", ".agents/skills · .openidea/skills"),
    (AgentSkillSource::User, "User", "~/.agents/skills"),
    (AgentSkillSource::Plugin, "Plugins", "[[contributes.skills]]"),
    (AgentSkillSource::ClaudeWorkspace, "Claude Code", ".claude/skills"),
    (AgentSkillSource::ClaudeUser, "Claude Code", "~/.claude/skills"),
    (AgentSkillSource::GithubWorkspace, "GitHub Copilot", ".github/skills"),
    (AgentSkillSource::CopilotUser, "GitHub Copilot", "~/.copilot/skills · installed plugins"),
    (AgentSkillSource::CodexWorkspace, "Codex", ".codex/skills"),
    (AgentSkillSource::CodexUser, "Codex", "~/.codex/skills"),
    (AgentSkillSource::CursorWorkspace, "Cursor", ".cursor/skills"),
    (AgentSkillSource::CursorUser, "Cursor", "~/.cursor/skills"),
];

fn group(source: AgentSkillSource) -> (&'static str, &'static str) {
    GROUPS.iter().find(|g| g.0 == source).map(|g| (g.1, g.2)).unwrap_or(("Other", ""))
}

/// A stable name for a source, for selectors.
fn source_key(source: AgentSkillSource) -> String {
    format!("{source:?}").to_lowercase()
}

/// Whether `tab` lists skills of `source`.
pub fn in_tab(source: AgentSkillSource, tab: SourceTab) -> bool {
    use AgentSkillSource as S;
    match tab {
        SourceTab::All => true,
        SourceTab::Workspace => matches!(
            source,
            S::Workspace | S::ClaudeWorkspace | S::GithubWorkspace | S::CodexWorkspace | S::CursorWorkspace
        ),
        SourceTab::User => {
            matches!(source, S::User | S::ClaudeUser | S::CopilotUser | S::CodexUser | S::CursorUser)
        }
        SourceTab::Plugins => source == S::Plugin,
        SourceTab::AgentFolders => source.discovered(),
    }
}

/// Whether the search `query` matches the skill's name, description or path.
pub fn skill_matches(state: &AgentSkillState, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    q.is_empty()
        || state.skill.name.to_lowercase().contains(&q)
        || state.skill.description.to_lowercase().contains(&q)
        || state.skill.path.0.to_string_lossy().to_lowercase().contains(&q)
}

pub fn mode_label(mode: AgentSkillMode) -> &'static str {
    match mode {
        AgentSkillMode::Auto => "Auto",
        AgentSkillMode::SlashOnly => "Slash only",
        AgentSkillMode::Off => "Off",
    }
}

/// Where a skill's mode is written unless another scope is chosen: where its mode came from.
fn default_scope(state: &AgentSkillState) -> McpScope {
    match state.origin {
        AgentSkillOrigin::Workspace | AgentSkillOrigin::Trust => McpScope::Workspace,
        _ => McpScope::User,
    }
}

/// A session's view of a skill: its mode after the session's overrides, whether an override changed it, and whether
/// workspace trust keeps it off.
pub fn session_mode(
    state: &AgentSkillState,
    overrides: &BTreeMap<String, AgentSkillMode>,
) -> (AgentSkillMode, bool, bool) {
    if state.origin == AgentSkillOrigin::Trust {
        return (AgentSkillMode::Off, false, true);
    }
    let explicit = overrides.get(&state.skill.name).copied();
    let mode = explicit.unwrap_or(state.mode);
    (mode, explicit.is_some_and(|m| m != state.mode), false)
}

/// The smallest overrides after turning `name` on or off for a session: back to its default removes the override,
/// turning a skill that is off by default on runs it as Auto.
pub fn next_skill_overrides(
    current: &BTreeMap<String, AgentSkillMode>,
    name: &str,
    default: AgentSkillMode,
    enable: bool,
) -> BTreeMap<String, AgentSkillMode> {
    let mut next = current.clone();
    if enable == (default != AgentSkillMode::Off) {
        next.remove(name);
    } else {
        next.insert(name.to_owned(), if enable { AgentSkillMode::Auto } else { AgentSkillMode::Off });
    }
    next
}

fn warning_label(kind: SkillScanWarningKind) -> &'static str {
    match kind {
        SkillScanWarningKind::HiddenUnicode => "Hidden Unicode",
        SkillScanWarningKind::OutOfRootSymlink => "Symlink outside the skill",
        SkillScanWarningKind::ExecutableScript => "Executable script",
        SkillScanWarningKind::AllowedToolsShell => "Shell access in allowed-tools",
    }
}

/// Whether the previewed skill already has a folder in `scope`.
fn already_installed(preview: &RemoteSkillPreview, scope: McpScope) -> bool {
    match scope {
        McpScope::User => preview.already_installed_user,
        McpScope::Workspace => preview.already_installed_workspace,
    }
}

/// Whether Install can go ahead: a preview, its warnings reviewed, and an existing folder only when replacing it.
pub fn can_install(form: &InstallForm) -> bool {
    match &form.preview {
        Some(Some(Ok(preview))) => {
            !form.installing
                && (preview.scan_warnings.is_empty() || form.reviewed)
                && (!already_installed(preview, form.scope) || form.overwrite)
        }
        _ => false,
    }
}

impl AgentPanel {
    pub(super) fn open_skills_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.skills_page.is_none() {
            let search = cx.new(|cx| InputState::new(window, cx).placeholder("Type to search\u{2026}"));
            self._skills_search =
                Some(cx.subscribe(&search, |_, _, _: &gpui_kit::component::input::InputEvent, cx| cx.notify()));
            self.skills_page = Some(SkillsPage {
                search,
                tab: SourceTab::All,
                skills: None,
                expanded: HashSet::new(),
                collapsed: HashSet::new(),
                scopes: HashMap::new(),
                busy: None,
                notice: None,
                install: None,
            });
        }
        self.load_skills(cx);
    }

    fn skills_page_mut(&mut self) -> Option<&mut SkillsPage> {
        self.skills_page.as_mut()
    }

    /// Lists the skills again (Rescan), for the page and the composer's picker.
    pub fn load_skills(&mut self, cx: &mut Context<Self>) {
        let call = self.backend.call(cx, |host, w| async move { ops::agent::agent_skills_list(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                this.skills_listed(result, cx);
            })
            .ok();
        })
        .detach();
    }

    fn skills_listed(&mut self, result: Result<Vec<AgentSkillState>, String>, cx: &mut Context<Self>) {
        if let Ok(skills) = &result {
            self.skills = Some(skills.clone());
        }
        if let Some(page) = self.skills_page_mut() {
            page.skills = Some(result);
        }
        cx.notify();
    }

    /// Sets how `name` may run, in the scope chosen for it.
    pub fn skill_set_mode(&mut self, name: &str, mode: AgentSkillMode, cx: &mut Context<Self>) {
        let Some(page) = self.skills_page.as_mut() else { return };
        let state = page
            .skills
            .as_ref()
            .and_then(|s| s.as_ref().ok())
            .and_then(|s| s.iter().find(|s| s.skill.name == name).cloned());
        let Some(state) = state else { return };
        if state.mode == mode && !page.scopes.contains_key(name) {
            return;
        }
        let scope = page.scopes.get(name).copied().unwrap_or_else(|| default_scope(&state));
        page.busy = Some(name.to_owned());
        page.notice = None;
        let key = name.to_owned();
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_skills_set_mode(&host, &w, key, scope, mode) });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                if let Some(page) = this.skills_page_mut() {
                    page.busy = None;
                }
                match result {
                    Ok(skills) => this.skills_listed(Ok(skills), cx),
                    Err(e) => {
                        if let Some(page) = this.skills_page_mut() {
                            page.notice = Some((e.message, true));
                        }
                        this.load_skills(cx);
                    }
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn skill_open_file(&mut self, state: &AgentSkillState, cx: &mut Context<Self>) {
        cx.emit(AgentPanelEvent::OpenFile { path: state.skill.path.0.join("SKILL.md"), line: None, column: None });
    }

    pub fn skill_open_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source =
            cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo, owner/repo@skill, or GitHub URL"));
        let scope = McpScope::User;
        if let Some(page) = self.skills_page_mut() {
            page.install = Some(InstallForm {
                source,
                scope,
                found: None,
                selected: None,
                preview: None,
                reviewed: false,
                overwrite: false,
                installing: false,
                error: None,
                request: None,
            });
        }
        cx.notify();
    }

    /// Closes Install Skill…, cancelling what it was fetching.
    pub fn skill_close_install(&mut self, cx: &mut Context<Self>) {
        if let Some(request) = self.skills_page_mut().and_then(|p| p.install.take()).and_then(|f| f.request) {
            self.backend
                .call(cx, move |host, _| async move {
                    ops::project::cancel_request(&host, request);
                    Ok(())
                })
                .detach();
        }
        cx.notify();
    }

    fn install_form(&mut self) -> Option<&mut InstallForm> {
        self.skills_page.as_mut()?.install.as_mut()
    }

    /// Lists the skills of the source typed in.
    pub fn skill_fetch(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.install_form() else { return };
        let source = form.source.read(cx).value().trim().to_owned();
        if source.is_empty() {
            form.error = Some("Enter a GitHub repository such as owner/repo or owner/repo@skill".into());
            cx.notify();
            return;
        }
        let request = RequestId::next();
        form.found = Some(None);
        form.selected = None;
        form.preview = None;
        form.error = None;
        form.request = Some(request);
        let call = self
            .backend
            .call(cx, move |host, _| async move { ops::agent::agent_skills_browse(&host, source, request).await });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                let only = result.as_ref().ok().filter(|r| r.skills.len() == 1).map(|r| r.skills[0].subpath.clone());
                let Some(form) = this.install_form().filter(|f| f.request == Some(request)) else { return };
                form.request = None;
                form.found = Some(Some(result));
                if let Some(subpath) = only {
                    this.skill_select(&subpath, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Previews the source's skill in `subpath`.
    pub fn skill_select(&mut self, subpath: &str, cx: &mut Context<Self>) {
        let Some(form) = self.install_form() else { return };
        let Some(Some(Ok(found))) = &form.found else { return };
        let (owner, repo, git_ref) = (found.owner.clone(), found.repo.clone(), found.git_ref.clone());
        let request = RequestId::next();
        form.selected = Some(subpath.to_owned());
        form.preview = Some(None);
        form.reviewed = false;
        form.overwrite = false;
        form.error = None;
        form.request = Some(request);
        let subpath = subpath.to_owned();
        let call = self.backend.call(cx, move |host, w| async move {
            ops::agent::agent_skills_preview(&host, &w, owner, repo, git_ref, subpath, request).await
        });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if let Some(form) = this.install_form().filter(|f| f.request == Some(request)) {
                    form.request = None;
                    form.preview = Some(Some(result));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub fn skill_install(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.install_form() else { return };
        if !can_install(form) {
            return;
        }
        let Some(Some(Ok(preview))) = &form.preview else { return };
        let name = preview.skill_name.clone();
        let input = InstallRemoteSkillRequest {
            owner: preview.owner.clone(),
            repo: preview.repo.clone(),
            git_ref: preview.git_ref.clone(),
            tree_sha: preview.tree_sha.clone(),
            subpath: preview.subpath.clone(),
            scope: form.scope,
            confirm_warnings: !preview.scan_warnings.is_empty(),
            overwrite: form.overwrite,
        };
        let request = RequestId::next();
        form.installing = true;
        form.error = None;
        form.request = Some(request);
        let call = self
            .backend
            .call(cx, move |host, w| async move { ops::agent::agent_skills_install(&host, &w, input, request).await });
        cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(skills) => {
                        if let Some(page) = this.skills_page_mut() {
                            page.install = None;
                            page.notice = Some((format!("Installed {name}."), false));
                        }
                        this.skills_listed(Ok(skills), cx);
                    }
                    Err(e) => {
                        if let Some(form) = this.install_form() {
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

    pub(super) fn skills_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let page = self.skills_page.as_ref()?;
        if let Some(form) = &page.install {
            return Some(self.skill_install_view(form, window, cx));
        }
        let p = *theme::palette(cx);
        let all: &[AgentSkillState] = match &page.skills {
            Some(Ok(skills)) => skills,
            _ => &[],
        };
        let tabs = div().flex().flex_row().flex_wrap().gap_1().children(TABS.iter().map(|&(tab, label, key)| {
            let count = all.iter().filter(|s| in_tab(s.skill.source, tab)).count();
            let selector = format!("agent-skills-tab-{key}");
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .when(page.tab == tab, |b| b.primary())
                .when(page.tab != tab, |b| b.ghost())
                .label(SharedString::from(format!("{label} {count}")))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(page) = this.skills_page_mut() {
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
                    .debug_selector(|| "agent-skills-search".into())
                    .child(Input::new(&page.search).small()),
            )
            .child(
                Button::new("agent-skills-install")
                    .debug_selector(|| "agent-skills-install".into())
                    .small()
                    .label("Install Skill\u{2026}")
                    .on_click(cx.listener(|this, _, window, cx| this.skill_open_install(window, cx))),
            )
            .child(
                icon_button("agent-skills-rescan", "refresh", "Rescan", cx)
                    .on_click(cx.listener(|this, _, _, cx| this.load_skills(cx))),
            );
        let notice = page.notice.as_ref().map(|(text, failed)| {
            div()
                .debug_selector(|| "agent-skills-notice".into())
                .text_size(metrics::fs_small())
                .text_color(if *failed { p.danger } else { p.fg_secondary })
                .child(text.clone())
        });
        let query = page.search.read(cx).value().to_string();
        let mut sections: Vec<AnyElement> = Vec::new();
        for &(source, label, paths) in &GROUPS {
            if !in_tab(source, page.tab) {
                continue;
            }
            let items: Vec<&AgentSkillState> =
                all.iter().filter(|s| s.skill.source == source && skill_matches(s, &query)).collect();
            if items.is_empty() {
                continue;
            }
            let collapsed = page.collapsed.contains(&source_key(source));
            let selector = format!("agent-skills-group-{}", source_key(source));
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
                    .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(label))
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
                        if let Some(page) = this.skills_page_mut()
                            && !page.collapsed.remove(&source_key(source))
                        {
                            page.collapsed.insert(source_key(source));
                        }
                        cx.notify();
                    }))
                    .into_any_element(),
            );
            if !collapsed {
                sections.extend(items.into_iter().map(|state| self.skill_card(state, page, cx)));
            }
        }
        let empty = match &page.skills {
            None => Some(("Loading\u{2026}".to_owned(), false)),
            Some(Err(e)) => Some((e.clone(), true)),
            Some(Ok(skills)) if skills.is_empty() => Some((
                "No skills found in .agents/skills, ~/.agents/skills or the agents' own folders.".to_owned(),
                false,
            )),
            Some(Ok(_)) if sections.is_empty() => Some(("No skills match.".to_owned(), false)),
            Some(Ok(_)) => None,
        };
        Some(
            div()
                .id("agent-skills-page")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(
                    div()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child("SKILL.md folders that agents load. Modes set here never edit the skill's files."),
                )
                .child(tabs)
                .child(toolbar)
                .children(notice)
                .when_some(empty, |d, (text, failed)| {
                    d.child(
                        div()
                            .debug_selector(|| "agent-skills-empty".into())
                            .text_color(if failed { p.danger } else { p.fg_muted })
                            .child(text),
                    )
                })
                .children(sections)
                .into_any_element(),
        )
    }

    fn skill_card(&self, state: &AgentSkillState, page: &SkillsPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let skill = &state.skill;
        let name = skill.name.clone();
        let key = format!("{}:{}", source_key(skill.source), skill.name);
        let expanded = page.expanded.contains(&key);
        let busy = page.busy.as_deref() == Some(name.as_str());
        let locked = state.origin == AgentSkillOrigin::Trust;
        let modes = div().flex().flex_row().gap_1().flex_none().children(
            [(AgentSkillMode::Auto, "auto"), (AgentSkillMode::SlashOnly, "slash"), (AgentSkillMode::Off, "off")].map(
                |(mode, id)| {
                    let selector = format!("agent-skills-mode-{name}-{id}");
                    let name = name.clone();
                    Button::new(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .small()
                        .when(state.mode == mode, |b| b.primary())
                        .when(state.mode != mode, |b| b.ghost())
                        .label(mode_label(mode))
                        .tooltip(SharedString::from(format!("Mode for {name}")))
                        .disabled(busy || (locked && mode != AgentSkillMode::Off))
                        .on_click(cx.listener(move |this, _, _, cx| this.skill_set_mode(&name, mode, cx)))
                },
            ),
        );
        let toggle_key = key.clone();
        let header = div()
            .id(SharedString::from(format!("agent-skills-expand-{name}")))
            .debug_selector({
                let name = name.clone();
                move || format!("agent-skills-expand-{name}")
            })
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .min_w_0()
            .flex_1()
            .cursor_pointer()
            .child(crate::icons::icon(if expanded { "chevron-down" } else { "chevron-right" }, px(12.), cx))
            .child(div().min_w_0().truncate().text_color(p.fg_strong).child(name.clone()))
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(page) = this.skills_page_mut()
                    && !page.expanded.remove(&toggle_key)
                {
                    page.expanded.insert(toggle_key.clone());
                }
                cx.notify();
            }));
        let mut pills = Vec::new();
        if state.origin == AgentSkillOrigin::Workspace {
            pills.push("Workspace setting");
        }
        if locked {
            pills.push("Untrusted workspace");
        }
        if !skill.valid {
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
        let details = expanded.then(|| self.skill_details(state, page, cx));
        let selector = format!("agent-skills-skill-{name}");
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
            .when(!skill.description.is_empty(), |d| {
                d.child(
                    div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(skill.description.clone()),
                )
            })
            .children(details)
            .into_any_element()
    }

    fn skill_details(&self, state: &AgentSkillState, page: &SkillsPage, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let skill = &state.skill;
        let name = skill.name.clone();
        let scope = page.scopes.get(&name).copied().unwrap_or_else(|| default_scope(state));
        let scope_button = |id: &'static str, label: &'static str, this: McpScope| {
            let selector = format!("agent-skills-scope-{name}-{id}");
            let name = name.clone();
            Button::new(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .small()
                .when(scope == this, |b| b.primary())
                .when(scope != this, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(page) = panel.skills_page_mut() {
                        page.scopes.insert(name.clone(), this);
                    }
                    cx.notify();
                }))
        };
        let row = |label: &'static str, value: AnyElement| {
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(div().w(px(96.)).flex_none().text_color(p.fg_muted).child(label))
                .child(div().flex_1().min_w_0().child(value))
        };
        let text = |s: String| div().text_color(p.fg_secondary).child(s).into_any_element();
        let validation = if skill.valid {
            "SKILL.md is valid".to_owned()
        } else if skill.warnings.is_empty() {
            "SKILL.md failed validation".to_owned()
        } else {
            skill.warnings.join("; ")
        };
        let also_in: Vec<String> = skill
            .also_in
            .iter()
            .map(|s| {
                let (label, paths) = group(*s);
                format!("{label} ({paths})")
            })
            .collect();
        let agent_hint = skill.source.discovered().then(|| {
            div().text_color(p.fg_muted).child(
                "The agent finds this folder itself. Off hides the skill from the / menu; the agent may still load it.",
            )
        });
        let open = {
            let state = state.clone();
            Button::new(SharedString::from(format!("agent-skills-open-{name}")))
                .debug_selector({
                    let name = name.clone();
                    move || format!("agent-skills-open-{name}")
                })
                .small()
                .label("Open SKILL.md")
                .on_click(cx.listener(move |this, _, _, cx| this.skill_open_file(&state, cx)))
        };
        let path = skill.path.0.display().to_string();
        div()
            .debug_selector({
                let name = name.clone();
                move || format!("agent-skills-details-{name}")
            })
            .flex()
            .flex_col()
            .gap_1()
            .pt_1()
            .text_size(metrics::fs_small())
            .child(row(
                "Mode applies to",
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .child(scope_button("global", "Global", McpScope::User))
                    .child(scope_button("workspace", "Workspace", McpScope::Workspace))
                    .into_any_element(),
            ))
            .child(row("Path", text(path)))
            .when(!also_in.is_empty(), |d| d.child(row("Also linked in", text(also_in.join(" · ")))))
            .when(!skill.paths.is_empty(), |d| d.child(row("Paths", text(skill.paths.join(", ")))))
            .when(skill.context_fork, |d| {
                d.child(row("Context", text("Runs in a subagent where supported (context: fork)".into())))
            })
            .child(row("Validation", text(validation)))
            .children(agent_hint)
            .child(div().flex().flex_row().gap_1().child(open))
            .into_any_element()
    }

    fn skill_install_view(&self, form: &InstallForm, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let fetching = matches!(form.found, Some(None));
        let scope_button = |id: &'static str, label: &'static str, this: McpScope| {
            Button::new(id)
                .debug_selector(move || id.into())
                .small()
                .when(form.scope == this, |b| b.primary())
                .when(form.scope != this, |b| b.ghost())
                .label(label)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(form) = panel.install_form() {
                        form.scope = this;
                        form.overwrite = false;
                    }
                    cx.notify();
                }))
        };
        let locations = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1()
            .child(scope_button("agent-skills-install-user", "User (~/.agents/skills)", McpScope::User))
            .child(scope_button("agent-skills-install-workspace", "Workspace (.agents/skills)", McpScope::Workspace));
        let label = |text: &'static str| div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(text);
        let source = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "agent-skills-install-source".into())
                    .child(Input::new(&form.source).small()),
            )
            .child(
                Button::new("agent-skills-install-fetch")
                    .debug_selector(|| "agent-skills-install-fetch".into())
                    .small()
                    .label(if fetching { "Fetching\u{2026}" } else { "Fetch" })
                    .disabled(fetching || form.installing)
                    .on_click(cx.listener(|this, _, _, cx| this.skill_fetch(cx))),
            );
        let found: Option<AnyElement> = match &form.found {
            None | Some(None) => None,
            Some(Some(Err(e))) => Some(div().text_color(p.danger).child(e.clone()).into_any_element()),
            Some(Some(Ok(found))) => Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label("Available skills"))
                    .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(format!(
                        "{} skills found in {}/{}@{}{}",
                        found.skills.len(),
                        found.owner,
                        found.repo,
                        found.git_ref,
                        if found.truncated { " (the listing was cut short)" } else { "" }
                    )))
                    .children(found.skills.iter().map(|skill| {
                        let subpath = skill.subpath.clone();
                        let on = form.selected.as_deref() == Some(subpath.as_str());
                        let selector = format!("agent-skills-install-skill-{}", skill.folder_name);
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector)
                            .flex()
                            .flex_row()
                            .gap_2()
                            .px_2()
                            .py_1()
                            .rounded(metrics::control_radius())
                            .cursor_pointer()
                            .when(on, |d| d.bg(p.selected))
                            .hover(|d| d.bg(p.hover))
                            .child(
                                div().flex_1().min_w_0().truncate().text_color(p.fg).child(skill.folder_name.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_muted)
                                    .child(format!("{} files", skill.file_count)),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.skill_select(&subpath, cx)))
                    }))
                    .into_any_element(),
            ),
        };
        let preview: Option<AnyElement> = match &form.preview {
            None => None,
            Some(None) => Some(
                div().text_color(p.fg_muted).child("Scanning SKILL.md and bundled files\u{2026}").into_any_element(),
            ),
            Some(Some(Err(e))) => Some(div().text_color(p.danger).child(e.clone()).into_any_element()),
            Some(Some(Ok(preview))) => Some(self.skill_preview_view(form, preview, cx)),
        };
        let can = can_install(form);
        let buttons = div()
            .flex()
            .flex_row()
            .gap_1()
            .child(
                Button::new("agent-skills-install-run")
                    .debug_selector(|| "agent-skills-install-run".into())
                    .small()
                    .primary()
                    .label(if form.installing { "Installing\u{2026}" } else { "Install" })
                    .disabled(!can)
                    .on_click(cx.listener(|this, _, _, cx| this.skill_install(cx))),
            )
            .child(
                Button::new("agent-skills-install-cancel")
                    .debug_selector(|| "agent-skills-install-cancel".into())
                    .small()
                    .ghost()
                    .label("Cancel")
                    .on_click(cx.listener(|this, _, _, cx| this.skill_close_install(cx))),
            );
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("agent-skills-install-page")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .child(div().text_color(p.fg_strong).child("Install Agent Skill"))
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(
                "Skills install from a GitHub repository. Review the SKILL.md and its files before installing: a skill \
                 can tell the agent to run commands.",
            ))
            .child(label("Skill repository"))
            .child(source)
            .child(label("Install location"))
            .child(locations)
            .children(found)
            .children(preview)
            .when_some(form.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "agent-skills-install-error".into()).text_color(p.danger).child(e))
            }),
            )
            // Install and Cancel stay in view below a long preview, as a dialog's footer would.
            .child(div().flex_none().px_3().py_2().border_t_1().border_color(p.border).child(buttons))
            .into_any_element()
    }

    fn skill_preview_view(
        &self,
        form: &InstallForm,
        preview: &RemoteSkillPreview,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *theme::palette(cx);
        let panel = cx.entity();
        let warnings = (!preview.scan_warnings.is_empty()).then(|| {
            div()
                .debug_selector(|| "agent-skills-install-warnings".into())
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded(metrics::control_radius())
                .border_1()
                .border_color(p.feedback_warning_border)
                .bg(p.feedback_warning)
                .text_size(metrics::fs_small())
                .child(
                    div()
                        .text_color(p.warning)
                        .child(format!("Static security scan found {} warnings", preview.scan_warnings.len())),
                )
                .children(preview.scan_warnings.iter().map(|w| {
                    div().text_color(p.fg_secondary).child(format!(
                        "{}: {} ({})",
                        warning_label(w.kind),
                        w.message,
                        w.file
                    ))
                }))
                .child(
                    div().debug_selector(|| "agent-skills-install-reviewed".into()).child(
                        Checkbox::new("agent-skills-install-reviewed")
                            .checked(form.reviewed)
                            .label("I reviewed these warnings and want to install this skill")
                            .on_click({
                                let panel = panel.clone();
                                move |_, _, cx| {
                                    panel.update(cx, |this, cx| {
                                        if let Some(form) = this.install_form() {
                                            form.reviewed = !form.reviewed;
                                        }
                                        cx.notify();
                                    })
                                }
                            }),
                    ),
                )
        });
        let exists = already_installed(preview, form.scope).then(|| {
            div().debug_selector(|| "agent-skills-install-overwrite".into()).child(
                Checkbox::new("agent-skills-install-overwrite")
                    .checked(form.overwrite)
                    .label(SharedString::from(format!(
                        "Replace existing {} folder in the selected location",
                        preview.skill_name
                    )))
                    .on_click(move |_, _, cx| {
                        panel.update(cx, |this, cx| {
                            if let Some(form) = this.install_form() {
                                form.overwrite = !form.overwrite;
                            }
                            cx.notify();
                        })
                    }),
            )
        });
        let files: Vec<String> = preview
            .files
            .iter()
            .map(|f| {
                let mut line = format!("{} ({} B)", f.path, f.size);
                if f.executable {
                    line.push_str(" · Executable");
                }
                if f.symlink {
                    line.push_str(" · Symlink");
                }
                line
            })
            .collect();
        div()
            .debug_selector(|| "agent-skills-install-preview".into())
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_color(p.fg_strong).child(preview.skill_name.clone()))
            .when(!preview.description.is_empty(), |d| {
                d.child(
                    div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child(preview.description.clone()),
                )
            })
            .children(warnings)
            .children(exists)
            .child(
                div()
                    .text_size(metrics::fs_small())
                    .text_color(p.fg_secondary)
                    .child(format!("Files ({})", files.len())),
            )
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_muted).child(files.join("\n")))
            .child(div().text_size(metrics::fs_small()).text_color(p.fg_secondary).child("SKILL.md"))
            .child(
                div()
                    .p_2()
                    .rounded(metrics::control_radius())
                    .border_1()
                    .border_color(p.border)
                    .text_size(metrics::fs_small())
                    .text_color(p.fg)
                    .child(preview.skill_markdown.clone()),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{AgentSkillMode, AgentSkillSource, BTreeMap, GROUPS, SourceTab, in_tab, next_skill_overrides};

    #[test]
    fn turning_a_skill_on_or_off_keeps_the_overrides_minimal() {
        let none = BTreeMap::new();
        let off = next_skill_overrides(&none, "a", AgentSkillMode::Auto, false);
        assert_eq!(off.get("a"), Some(&AgentSkillMode::Off));
        assert!(next_skill_overrides(&off, "a", AgentSkillMode::Auto, true).is_empty());
        // A Slash-only skill turned back on keeps its own mode.
        let slash = next_skill_overrides(&none, "s", AgentSkillMode::SlashOnly, false);
        assert!(next_skill_overrides(&slash, "s", AgentSkillMode::SlashOnly, true).is_empty());
        // A skill off by default runs as Auto when turned on, and turning it off again drops the override.
        let on = next_skill_overrides(&none, "o", AgentSkillMode::Off, true);
        assert_eq!(on.get("o"), Some(&AgentSkillMode::Auto));
        assert!(next_skill_overrides(&on, "o", AgentSkillMode::Off, false).is_empty());
    }

    #[test]
    fn tabs_group_sources() {
        assert!(in_tab(AgentSkillSource::ClaudeWorkspace, SourceTab::Workspace));
        assert!(!in_tab(AgentSkillSource::ClaudeWorkspace, SourceTab::User));
        assert!(in_tab(AgentSkillSource::CopilotUser, SourceTab::User));
        assert!(in_tab(AgentSkillSource::CodexUser, SourceTab::AgentFolders));
        assert!(!in_tab(AgentSkillSource::Workspace, SourceTab::AgentFolders));
        assert!(in_tab(AgentSkillSource::Plugin, SourceTab::Plugins));
        assert!(GROUPS.iter().all(|g| in_tab(g.0, SourceTab::All)));
    }
}
