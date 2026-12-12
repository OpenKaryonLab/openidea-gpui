//! Import Sessions (`ImportSessionsDialog.tsx`, `store.ts` importExternalSessions / forkExternalSessions): the sessions
//! of the project that agent CLIs ran outside OpenIDEA (a terminal, another editor), listed newest first with a
//! filter, and imported as tasks or forked into a copy, one after another. A session another app has open is only
//! forked, so the two never write to the same session.

use super::{AgentPanel, icon_button};
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_agent::ExternalSession;
use ide_host::ops;
use std::collections::BTreeSet;
use std::path::Path;

/// Number of additional matching sessions revealed per page.
pub const LISTED_MAX: usize = 50;

/// The import page, while open in place of the task list.
pub struct ImportState {
    /// `None` while the scan runs; `Err` when it failed.
    pub sessions: Option<Result<Vec<ExternalSession>, String>>,
    pub filter: Entity<InputState>,
    pub limit: usize,
    pub source: Option<String>,
    project: std::sync::Weak<ide_host::Project>,
    request: std::sync::Arc<()>,
    pub failure: Option<String>,
    /// Chosen sessions by key, and the row the keyboard is on.
    pub chosen: BTreeSet<String>,
    pub lead: Option<String>,
    /// While a batch runs: (done, total, forking).
    pub progress: Option<(usize, usize, bool)>,
    pub focus: FocusHandle,
    _filter: Subscription,
}

/// Resolve the window once on the worker. If the user switched projects while this request
/// waited, do not send session identifiers to the new project's agent.
fn history_agents(
    host: &ide_host::Host,
    window: &str,
    expected: &std::sync::Weak<ide_host::Project>,
) -> ide_core::IdeResult<std::sync::Arc<ide_agent::AgentManager>> {
    let project = host.project(window)?;
    if !expected.ptr_eq(&std::sync::Arc::downgrade(&project)) {
        return Err(ide_core::IdeError::invalid("Project changed. Reopen Import Sessions."));
    }
    project.require_trust()?;
    Ok(project.agents.clone())
}

/// `provider:session`, the key a session is chosen by.
pub fn key(s: &ExternalSession) -> String {
    format!("{}:{}", s.provider, s.session_id)
}

/// Where a session ran, relative to the project; empty at the project root.
pub fn folder(cwd: Option<&str>, root: Option<&Path>) -> String {
    let Some(cwd) = cwd else { return String::new() };
    match root {
        Some(root) if Path::new(cwd) == root => String::new(),
        Some(root) => Path::new(cwd).strip_prefix(root).map_or_else(|_| cwd.to_owned(), |p| p.display().to_string()),
        None => cwd.to_owned(),
    }
}

/// The sessions matching `query` (title, folder or id), newest first as the backend lists them, and how many matched.
pub fn matching<'a>(
    sessions: &'a [ExternalSession],
    query: &str,
    root: Option<&Path>,
    limit: usize,
) -> (Vec<&'a ExternalSession>, usize) {
    let q = query.trim().to_lowercase();
    let all: Vec<&ExternalSession> = sessions
        .iter()
        .filter(|s| {
            q.is_empty()
                || s.title.to_lowercase().contains(&q)
                || folder(s.cwd.as_deref(), root).to_lowercase().contains(&q)
                || s.session_id.to_lowercase().contains(&q)
        })
        .collect();
    let count = all.len();
    (all.into_iter().take(limit).collect(), count)
}

/// The labels of Import and Fork for `n` chosen sessions.
pub fn run_labels(n: usize) -> (String, String) {
    if n > 1 { (format!("Import {n}"), format!("Fork {n}")) } else { ("Import".into(), "Fork".into()) }
}

impl AgentPanel {
    /// Opens the import page and scans for sessions (every time, so sessions started meanwhile show), or closes it.
    pub fn toggle_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.import.take().is_some() {
            cx.notify();
            return;
        }
        self.close_settings(cx);
        self.automations_page = None;
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter sessions"));
        let sub = cx.subscribe_in(&filter, window, |this, _, e: &InputEvent, window, cx| match e {
            InputEvent::PressEnter { .. } => this.run_import(None, window, cx),
            InputEvent::Change => {
                if let Some(import) = this.import.as_mut() {
                    import.limit = LISTED_MAX;
                    import.chosen.clear();
                    import.lead = None;
                    import.failure = None;
                }
                cx.notify();
            }
            _ => {}
        });
        filter.update(cx, |f, cx| f.focus(window, cx));
        let Ok(project) = self.backend.host.project(&self.backend.window) else { return };
        self.import = Some(ImportState {
            limit: LISTED_MAX,
            source: None,
            project: std::sync::Arc::downgrade(&project),
            request: Default::default(),
            failure: None,
            sessions: None,
            filter,
            chosen: BTreeSet::new(),
            lead: None,
            progress: None,
            focus: cx.focus_handle(),
            _filter: sub,
        });
        self.load_history(None, cx);
    }

    fn current_import(&self, request: &std::sync::Arc<()>) -> bool {
        self.import.as_ref().is_some_and(|i| {
            std::sync::Arc::ptr_eq(&i.request, request)
                && self
                    .backend
                    .host
                    .project(&self.backend.window)
                    .is_ok_and(|p| i.project.ptr_eq(&std::sync::Arc::downgrade(&p)) && p.require_trust().is_ok())
        })
    }

    pub fn load_history(&mut self, source: Option<String>, cx: &mut Context<Self>) {
        let Some(import) = self.import.as_mut().filter(|i| i.progress.is_none()) else { return };
        import.request = Default::default();
        let request = import.request.clone();
        import.source = source.clone();
        import.sessions = None;
        import.limit = LISTED_MAX;
        import.failure = None;
        import.chosen.clear();
        import.lead = None;
        let expected = import.project.clone();
        let call = self.backend.call_trusted(cx, move |host, w| async move {
            let agents = history_agents(&host, &w, &expected)?;
            if let Some(provider) = source {
                agents.listed_sessions(&provider).await
            } else {
                ops::blocking(move || Ok(agents.external_sessions())).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = call.await.map_err(|e| e.message);
            this.update(cx, |this, cx| {
                if this.current_import(&request)
                    && let Some(import) = this.import.as_mut()
                {
                    import.sessions = Some(result);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn project_root(&self) -> Option<std::path::PathBuf> {
        self.import.as_ref()?.project.upgrade().map(|p| p.root.clone())
    }

    /// The listed sessions (the batch's own while it runs).
    pub fn import_rows(&self, cx: &App) -> Vec<ExternalSession> {
        let Some(import) = &self.import else { return Vec::new() };
        if !self.current_import(&import.request) {
            return Vec::new();
        }
        let Some(Ok(sessions)) = &import.sessions else { return Vec::new() };
        let query = import.filter.read(cx).value().to_string();
        let root = self.project_root();
        matching(sessions, &query, root.as_deref(), import.limit).0.into_iter().cloned().collect()
    }

    /// The sessions an Import or Fork would take: the chosen ones listed, else the lead row.
    pub fn import_chosen(&self, cx: &App) -> Vec<ExternalSession> {
        let Some(import) = &self.import else { return Vec::new() };
        let rows = self.import_rows(cx);
        let chosen: Vec<ExternalSession> = rows.iter().filter(|s| import.chosen.contains(&key(s))).cloned().collect();
        if !chosen.is_empty() {
            return chosen;
        }
        let lead = import.lead.as_ref().and_then(|l| rows.iter().find(|s| key(s) == *l)).or(rows.first());
        lead.cloned().into_iter().collect()
    }

    /// Chooses row `index`: alone, toggled in (`toggle`), or the run from the lead to it (`extend`).
    pub fn choose_session(&mut self, index: usize, toggle: bool, extend: bool, cx: &mut Context<Self>) {
        let rows = self.import_rows(cx);
        let Some(import) = self.import.as_mut() else { return };
        if import.progress.is_some() {
            return;
        }
        let Some(row) = rows.get(index) else { return };
        let k = key(row);
        if extend && let Some(from) = import.lead.as_ref().and_then(|l| rows.iter().position(|s| key(s) == *l)) {
            let (a, b) = if from <= index { (from, index) } else { (index, from) };
            import.chosen = rows[a..=b].iter().map(key).collect();
        } else if toggle {
            if !import.chosen.remove(&k) {
                import.chosen.insert(k.clone());
            }
            import.lead = Some(k);
        } else {
            import.chosen = BTreeSet::from([k.clone()]);
            import.lead = Some(k);
        }
        cx.notify();
    }

    /// Chooses every listed session.
    pub fn choose_all_sessions(&mut self, cx: &mut Context<Self>) {
        let rows = self.import_rows(cx);
        if let Some(import) = self.import.as_mut().filter(|i| i.progress.is_none()) {
            import.chosen = rows.iter().map(key).collect();
            cx.notify();
        }
    }

    fn move_import_lead(&mut self, down: bool, extend: bool, cx: &mut Context<Self>) {
        let rows = self.import_rows(cx);
        let Some(import) = &self.import else { return };
        if rows.is_empty() {
            return;
        }
        let at = import.lead.as_ref().and_then(|l| rows.iter().position(|s| key(s) == *l));
        let next = match (at, down) {
            (None, _) => 0,
            (Some(i), true) => (i + 1).min(rows.len() - 1),
            (Some(i), false) => i.saturating_sub(1),
        };
        if extend {
            let k = key(&rows[next]);
            if let Some(import) = self.import.as_mut() {
                import.chosen.insert(k.clone());
                if let Some(i) = at {
                    import.chosen.insert(key(&rows[i]));
                }
                import.lead = Some(k);
            }
            cx.notify();
        } else {
            self.choose_session(next, false, false, cx);
        }
    }

    /// Imports (or with `fork` forks) the chosen sessions one after another; `None` forks when one is in use. A single
    /// session's task opens; failures are reported together once the batch ends.
    pub fn run_import(&mut self, fork: Option<bool>, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.import_chosen(cx);
        let root = self.project_root();
        let Some(import) = self.import.as_mut() else { return };
        if chosen.is_empty() || import.progress.is_some() || !matches!(import.sessions, Some(Ok(_))) {
            return;
        }
        let in_use = chosen.iter().any(|s| s.in_use);
        let fork = fork.unwrap_or(in_use);
        if in_use && !fork {
            return;
        }
        let listed = import.source.is_some();
        if listed && fork {
            return;
        }
        let request = import.request.clone();
        let expected = import.project.clone();
        import.failure = None;
        let total = chosen.len();
        import.chosen = chosen.iter().map(key).collect();
        import.progress = Some((0, total, fork));
        cx.spawn_in(window, async move |this, cx| {
            let mut failures = Vec::new();
            let mut opened = None;
            for (done, s) in chosen.into_iter().enumerate() {
                let (provider, session) = (s.provider.clone(), s.session_id.clone());
                let cwd = s.cwd.clone().or_else(|| root.as_ref().map(|r| r.display().to_string())).unwrap_or_default();
                let call = this.update(cx, |this, cx| {
                    if !this.current_import(&request) {
                        return None;
                    }
                    let expected = expected.clone();
                    Some(this.backend.call_trusted(cx, move |host, w| async move {
                        let agents = history_agents(&host, &w, &expected)?;
                        if listed {
                            agents.import_listed_session(&provider, &session).await
                        } else if fork {
                            ops::blocking(move || agents.fork_session(&provider, &session, Path::new(&cwd))).await
                        } else {
                            agents.import_local_session(provider, session).await
                        }
                    }))
                });
                let Ok(Some(call)) = call else { return };
                let result = call.await;
                let success = result.is_ok();
                match result {
                    Ok(task) => opened = Some(task.id),
                    Err(e) => failures.push(format!("{}: {}", s.title, e.message)),
                }
                let gone = this
                    .update(cx, |this, cx| {
                        if !this.current_import(&request) {
                            return true;
                        }
                        let Some(import) = this.import.as_mut() else { return true };
                        if success {
                            import.chosen.remove(&key(&s));
                            if let Some(Ok(rows)) = import.sessions.as_mut() {
                                rows.retain(|row| key(row) != key(&s));
                            }
                        }
                        import.progress = Some((done + 1, total, fork));
                        cx.notify();
                        false
                    })
                    .unwrap_or(true);
                if gone {
                    break;
                }
            }
            this.update(cx, |this, cx| {
                if !this.current_import(&request) {
                    return;
                }
                if !failures.is_empty() {
                    let head = if failures.len() == 1 {
                        "A session could not be imported"
                    } else {
                        "Some sessions could not be imported"
                    };
                    if let Some(import) = this.import.as_mut() {
                        import.progress = None;
                        import.failure = Some(format!("{head}: {}", failures.join("; ")));
                    }
                } else {
                    this.import = None;
                    if total == 1
                        && let Some(id) = opened
                    {
                        this.select(Some(id), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The import page, while open.
    pub(super) fn import_view(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let import = self.import.as_ref()?;
        if !self.current_import(&import.request) {
            return None;
        }
        let p = *theme::palette(cx);
        let root = self.project_root();
        let query = import.filter.read(cx).value().to_string();
        let busy = import.progress.is_some();
        let shown = matches!(import.sessions, Some(Ok(_)));
        let (rows, matched) = match &import.sessions {
            Some(Ok(sessions)) => {
                let (rows, count) = matching(sessions, &query, root.as_deref(), import.limit);
                (rows.into_iter().cloned().collect::<Vec<_>>(), count)
            }
            _ => (Vec::new(), 0),
        };
        let chosen = self.import_chosen(cx);
        let lead = import.lead.clone().or_else(|| rows.first().map(key));
        let in_use = chosen.iter().any(|s| s.in_use);
        let (import_label, fork_label) = run_labels(chosen.len());
        let now = super::now_ms();
        let body: Vec<AnyElement> = match &import.sessions {
            None => vec![div().p_3().text_color(p.fg_muted).child("Looking for sessions\u{2026}").into_any_element()],
            Some(Err(e)) => vec![
                div()
                    .debug_selector(|| "agent-import-error".into())
                    .p_3()
                    .text_color(p.danger)
                    .child(e.clone())
                    .into_any_element(),
            ],
            Some(Ok(_)) if rows.is_empty() => vec![
                div()
                    .debug_selector(|| "agent-import-empty".into())
                    .p_3()
                    .text_color(p.fg_muted)
                    .child(if query.trim().is_empty() { "No sessions from other apps" } else { "No matching sessions" })
                    .into_any_element(),
            ],
            Some(Ok(_)) => rows
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    let k = key(s);
                    let selector = format!("agent-import-{i}");
                    let picked = import.chosen.contains(&k) || (import.chosen.is_empty() && lead.as_ref() == Some(&k));
                    let provider = self
                        .providers
                        .iter()
                        .find(|pr| pr.id == s.provider)
                        .map_or(s.provider.clone(), |pr| pr.name.clone());
                    let place = folder(s.cwd.as_deref(), root.as_deref());
                    let age = crate::nav::ago(((now - s.updated_ms).max(0.) / 1000.) as u64);
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector)
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_1()
                        .cursor_pointer()
                        .when(picked, |d| d.bg(p.selected))
                        .when(!picked, |d| d.hover(|d| d.bg(p.hover)))
                        .child(div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(provider))
                        .child(div().flex_1().min_w_0().truncate().text_color(p.fg_strong).child(s.title.clone()))
                        .when(!place.is_empty(), |d| {
                            d.child(
                                div()
                                    .min_w_0()
                                    .max_w(relative(0.22))
                                    .truncate()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_muted)
                                    .child(place),
                            )
                        })
                        .when(s.in_use, |d| {
                            let mark = format!("agent-import-in-use-{i}");
                            d.child(
                                div()
                                    .debug_selector(move || mark)
                                    .flex_none()
                                    .px_1()
                                    .rounded(metrics::control_radius())
                                    .bg(p.feedback_warning)
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_strong)
                                    .child("In use"),
                            )
                        })
                        .child(div().flex_none().text_size(metrics::fs_small()).text_color(p.fg_muted).child(age))
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            let m = e.modifiers();
                            let toggle = m.secondary(cx);
                            this.choose_session(i, toggle, m.shift, cx);
                            if e.click_count() > 1 {
                                this.run_import(None, window, cx);
                            }
                        }))
                        .into_any_element()
                })
                .collect(),
        };
        let hint = match import.progress {
            Some((done, total, fork)) => Some(format!(
                "{} {} of {total}\u{2026}",
                if fork { "Forking" } else { "Importing" },
                (done + 1).min(total)
            )),
            None if shown && in_use => {
                Some("Another app has this session open. Fork copies it so both can continue.".to_owned())
            }
            None if rows.len() < matched => Some(format!("{} of {matched}", rows.len())),
            None => None,
        };
        let focus = import.focus.clone();
        let filter_focused = import.filter.read(cx).focus_handle(cx).contains_focused(window, cx);
        let can_run = !busy && shown && !chosen.is_empty();
        Some(
            div()
                .id("agent-import")
                .debug_selector(|| "agent-import".into())
                .track_focus(&focus)
                .on_key_down(cx.listener(move |this, e: &KeyDownEvent, window, cx| {
                    let k = &e.keystroke;
                    match k.key.as_str() {
                        "up" | "down" => this.move_import_lead(k.key == "down", k.modifiers.shift, cx),
                        "enter" if !filter_focused => this.run_import(None, window, cx),
                        "escape" => this.toggle_import(window, cx),
                        "a" if k.modifiers.secondary(cx) && !filter_focused => this.choose_all_sessions(cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                }))
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .child(div().flex_1().child(Input::new(&import.filter).cleanable(true).disabled(busy)))
                        .child(
                            icon_button("agent-import-close", "close", "Close", cx)
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_import(window, cx))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .px_2()
                        .gap_1()
                        .child(
                            Button::new("agent-history-local")
                                .small()
                                .debug_selector(|| "agent-history-local".into())
                                .label("Local history")
                                .when(import.source.is_none(), |b| b.primary())
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| this.load_history(None, cx))),
                        )
                        .children(self.providers.iter().filter(|p| p.installed).map(|provider| {
                            let id = provider.id.clone();
                            let selector = format!("agent-history-{id}");
                            Button::new(SharedString::from(selector.clone()))
                                .small()
                                .debug_selector(move || selector)
                                .label(provider.name.clone())
                                .when(import.source.as_ref() == Some(&id), |b| b.primary())
                                .tooltip("Ask this agent for its saved sessions")
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| this.load_history(Some(id.clone()), cx)))
                        })),
                )
                .child(
                    div()
                        .id("agent-import-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                if let Some(import) = &this.import {
                                    window.focus(&import.focus, cx);
                                }
                            }),
                        )
                        .children(body),
                )
                .when(rows.len() < matched, |d| {
                    d.child(
                        Button::new("agent-import-more")
                            .debug_selector(|| "agent-import-more".into())
                            .small()
                            .ghost()
                            .label(format!("Show {} more", LISTED_MAX.min(matched - rows.len())))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(import) = &mut this.import {
                                    import.limit += LISTED_MAX;
                                    cx.notify();
                                }
                            })),
                    )
                })
                .when_some(import.failure.clone(), |d, e| d.child(div().px_2().text_color(p.danger).child(e)))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_1()
                        .border_t_1()
                        .border_color(p.border)
                        .child(
                            Button::new("agent-import-select-all")
                                .debug_selector(|| "agent-import-select-all".into())
                                .small()
                                .ghost()
                                .label("Select All")
                                .disabled(busy || rows.is_empty())
                                .on_click(cx.listener(|this, _, _, cx| this.choose_all_sessions(cx))),
                        )
                        .child(
                            div()
                                .debug_selector(|| "agent-import-hint".into())
                                .flex_1()
                                .min_w(px(80.))
                                .text_size(metrics::fs_small())
                                .text_color(p.fg_muted)
                                .children(hint),
                        )
                        .child(
                            Button::new("agent-import-fork")
                                .debug_selector(|| "agent-import-fork".into())
                                .small()
                                .when(in_use, |b| b.primary())
                                .when(!in_use, |b| b.ghost())
                                .label(fork_label)
                                .tooltip("Copy the session into a new task; the original stays as it is")
                                .disabled(!can_run || import.source.is_some())
                                .on_click(cx.listener(|this, _, window, cx| this.run_import(Some(true), window, cx))),
                        )
                        .child(
                            Button::new("agent-import-run")
                                .debug_selector(|| "agent-import-run".into())
                                .small()
                                .when(!in_use, |b| b.primary())
                                .when(in_use, |b| b.ghost())
                                .label(import_label)
                                .tooltip(if in_use {
                                    "Another app has a chosen session open: fork it instead"
                                } else {
                                    "Continue the session as a task"
                                })
                                .disabled(!can_run || in_use)
                                .on_click(cx.listener(|this, _, window, cx| this.run_import(Some(false), window, cx))),
                        ),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn session(id: &str, title: &str, cwd: Option<&str>) -> ExternalSession {
        ExternalSession {
            provider: "claude".into(),
            session_id: id.into(),
            title: title.into(),
            cwd: cwd.map(Into::into),
            updated_ms: 0.,
            in_use: false,
        }
    }

    #[test]
    fn sessions_match_title_folder_or_id() {
        let root = Path::new("/p");
        let all = [
            session("aaa", "Fix the parser", Some("/p")),
            session("bbb", "Write docs", Some("/p/docs")),
            session("ccc", "Other", None),
        ];
        let titles =
            |q: &str| matching(&all, q, Some(root), LISTED_MAX).0.iter().map(|s| s.title.clone()).collect::<Vec<_>>();
        assert_eq!(titles(""), ["Fix the parser", "Write docs", "Other"]);
        assert_eq!(titles("PARSER"), ["Fix the parser"]);
        assert_eq!(titles("docs"), ["Write docs"]);
        assert_eq!(titles("ccc"), ["Other"]);
        assert_eq!(folder(Some("/p"), Some(root)), "");
        assert_eq!(folder(Some("/p/docs"), Some(root)), "docs");
        assert_eq!(run_labels(1), ("Import".to_owned(), "Fork".to_owned()));
        assert_eq!(run_labels(3).0, "Import 3");
        let many: Vec<ExternalSession> = (0..60).map(|i| session(&i.to_string(), "t", None)).collect();
        assert_eq!(matching(&many, "", None, LISTED_MAX).0.len(), LISTED_MAX);
        assert_eq!(matching(&many, "", None, LISTED_MAX).1, 60);
    }
}
