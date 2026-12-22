//! Syntax search, replacements, duplicate groups and Java analyses in the Inspection window.
//! A run owns its preview. Editing a field, switching tools or cancelling invalidates that run.
use crate::backend::Backend;
use crate::inspect::{self, Scope};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;
use ide_analysis::{DuplicateOptions, StructuralQuery, java, structural::TypeCondition};
use ide_core::inspection_settings::{InspectionLevel, InspectionOverride, StructuralInspection};
use ide_core::{FileEdit, IdeError, LanguageId, Pos, Range, RequestId, WorkspaceEdit};
use ide_host::ops::{
    self, Channel,
    analysis::{self, StructuralEvent},
};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

mod render;
actions!(
    structural,
    [SearchStructurally, ReplaceStructurally, LocateDuplicates, PackageCycles, DataFlowTo, DataFlowFrom, GoVetProject]
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Search,
    Replace,
    Duplicates,
    Cycles,
    GoVet,
    Sources,
    Consumers,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Search => "Search Structurally",
            Self::Replace => "Replace Structurally",
            Self::Duplicates => "Locate Duplicates",
            Self::Cycles => "Java Package Cycles",
            Self::GoVet => "Check Project with go vet",
            Self::Sources => "Data Flow to Here",
            Self::Consumers => "Data Flow from Here",
        }
    }
    fn structural(self) -> bool {
        matches!(self, Self::Search | Self::Replace)
    }
}

#[derive(Clone)]
pub struct Hit {
    pub path: PathBuf,
    pub range: Range,
    pub label: String,
    pub content: String,
    pub replacement: Option<String>,
    pub depth: usize,
    pub heading: Option<String>,
}

#[derive(Default)]
struct Results {
    hits: Vec<Hit>,
    edit: WorkspaceEdit,
    summary: String,
}

enum AfterLanguages {
    Run,
    Save,
}

fn preferred_language(
    languages: &[analysis::StructuralLanguage],
    current: &LanguageId,
    restricted: bool,
) -> Result<LanguageId, String> {
    let Some(first) = languages.first() else {
        return Err("No syntax languages are available. Check installed languages and retry.".into());
    };
    if languages.iter().any(|l| &l.id == current) {
        return Ok(current.clone());
    }
    if restricted {
        return Err(format!("The inspection language {current} is unavailable. Restore its syntax support and retry."));
    }
    Ok(languages.iter().find(|l| l.id.as_str() == "rust").unwrap_or(first).id.clone())
}

async fn go_vet_results(
    host: &ide_host::Host,
    window: &str,
    request: RequestId,
    active: Option<PathBuf>,
) -> Result<Results, IdeError> {
    let report = analysis::go_vet_project(host, window, request, active.map(Into::into)).await?;
    let mut results = Results::default();
    let (mut problems, mut modules, mut failed) = (0, 0, 0);
    for m in report.modules {
        let heading = if m.rel_path == "." { m.module } else { format!("{}  ·  {}", m.module, m.rel_path) };
        let mut rows: Vec<(PathBuf, Range, String)> =
            m.error.iter().map(|e| (m.dir.join("go.mod"), Range::default(), e.clone())).collect();
        rows.extend(
            m.findings.iter().map(|f| (f.path.to_path_buf(), f.range, format!("{}  ·  {}", f.message, f.analyzer))),
        );
        problems += m.findings.len();
        modules += usize::from(!m.findings.is_empty());
        failed += usize::from(m.error.is_some());
        for (i, (path, range, label)) in rows.into_iter().enumerate() {
            results.hits.push(Hit {
                path,
                range,
                content: label.clone(),
                label,
                replacement: None,
                depth: 0,
                heading: (i == 0).then(|| heading.clone()),
            });
        }
    }
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if problems > 0 {
        parts.push(format!("{} in {}", plural(problems, "problem"), plural(modules, "module")));
    }
    if failed > 0 {
        parts.push(format!("{} failed", plural(failed, "module")));
    }
    let summary = if parts.is_empty() { "No problems found".to_owned() } else { parts.join(" · ") };
    results.summary = match (report.cancelled, problems + failed) {
        (false, _) => summary,
        (true, 0) => "Cancelled".into(),
        (true, _) => format!("Cancelled · {summary}"),
    };
    Ok(results)
}

pub struct Panel {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    root: PathBuf,
    pub mode: Mode,
    pub pattern: Entity<InputState>,
    pub replacement: Entity<InputState>,
    pub capture: Entity<InputState>,
    pub expression_type: Entity<InputState>,
    pub threshold: Entity<InputState>,
    pub rule: Entity<InputState>,
    pub severity: InspectionLevel,
    pub language: LanguageId,
    languages: Vec<analysis::StructuralLanguage>,
    loading_languages: bool,
    after_languages: Option<AfterLanguages>,
    scopes: Vec<Scope>,
    pub scope: Scope,
    pub options: DuplicateOptions,
    pub exclude_tests: bool,
    caret: Option<(PathBuf, Pos)>,
    request: Option<RequestId>,
    task: Option<Task<()>>,
    saving: bool,
    awaiting_save: bool,
    applying: bool,
    pub error: Option<String>,
    results: Results,
    disabled: HashSet<usize>,
    selected: usize,
    page: usize,
    restrict: Option<HashSet<(PathBuf, Range)>>,
    _subscriptions: Vec<Subscription>,
}

pub fn show(ws: &mut Workspace, mode: Mode, window: &mut Window, cx: &mut Context<Workspace>) {
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let active = ws.active_editor(cx);
    let mut language = LanguageId::new("rust");
    let caret = active.map(|v| {
        let v = v.read(cx);
        language = LanguageId::new(&v.language);
        let state = v.state.read(cx);
        (v.path.clone(), crate::lsp::pos_at(state.text(), state.cursor()))
    });
    let scopes = inspect::scope_choices(&root, caret.as_ref().map(|(p, _)| p.as_path()), ws.in_repo(cx));
    let me = cx.weak_entity();
    let panel = cx.new(|cx| Panel::new(me, ws.backend().clone(), mode, scopes, caret, language, window, cx));
    ws.inspection().update(cx, |p, cx| {
        p.stop(cx);
        p.analysis = Some(panel.clone());
        cx.notify()
    });
    ws.open_tool(ToolId::Inspection, window, cx);
    if mode.structural() {
        panel.read(cx).pattern.clone().update(cx, |s, cx| s.focus(window, cx));
    } else if mode != Mode::Duplicates {
        // The run reads the workspace, which is being updated here.
        window.defer(cx, move |_, cx| panel.update(cx, |p, cx| p.run(cx)));
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(id) = self.request.take() {
            self.backend.host.cancel_request(id);
        }
    }
}

impl Panel {
    // The launch parameters belong to the caller. GPUI also supplies the window and entity context.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        workspace: WeakEntity<Workspace>,
        backend: Backend,
        mode: Mode,
        scopes: Vec<Scope>,
        caret: Option<(PathBuf, Pos)>,
        language: LanguageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut input = |hint: &'static str, value: &str| {
            cx.new(|cx| InputState::new(window, cx).placeholder(hint).default_value(value.to_string()))
        };
        let pattern = input("Search template, e.g. $e$.unwrap()", "");
        let replacement = input("Replacement (empty deletes matches)", "");
        let threshold = input("Minimum tokens", "60");
        let capture = input("Capture, e.g. r", "");
        let expression_type = input("Declared type (optional)", "");
        let rule = input("Inspection name", "");
        let subscriptions = [&pattern, &replacement, &threshold, &capture, &expression_type]
            .into_iter()
            .map(|i| {
                cx.subscribe_in(i, window, |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => this.clear(cx),
                    InputEvent::PressEnter { .. } => this.run(cx),
                    _ => {}
                })
            })
            .collect();
        let root = backend.host.project(&backend.window).map(|p| p.root.clone()).unwrap_or_default();
        let mut panel = Self {
            workspace,
            backend,
            root,
            mode,
            pattern,
            replacement,
            threshold,
            capture,
            expression_type,
            rule,
            severity: InspectionLevel::Warning,
            language,
            languages: vec![],
            loading_languages: false,
            after_languages: None,
            scopes,
            scope: Scope::Project,
            caret,
            options: DuplicateOptions::default(),
            exclude_tests: false,
            request: None,
            task: None,
            saving: false,
            awaiting_save: false,
            applying: false,
            results: Results::default(),
            disabled: HashSet::new(),
            selected: 0,
            page: 0,
            error: None,
            restrict: None,
            _subscriptions: subscriptions,
        };
        if mode.structural() {
            panel.load_languages(cx);
        }
        panel
    }

    fn load_languages(&mut self, cx: &mut Context<Self>) {
        if self.loading_languages {
            return;
        }
        self.loading_languages = true;
        self.error = None;
        let task = self.backend.call(cx, |host, _| async move { analysis::structural_languages(&host).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading_languages = false;
                let pending = this.after_languages.take();
                let resolved = result.map_err(|e| e.message).and_then(|langs| {
                    let selected = preferred_language(&langs, &this.language, this.restrict.is_some())?;
                    Ok((langs, selected))
                });
                match resolved {
                    Ok((langs, selected)) => {
                        this.languages = langs;
                        this.language = selected;
                        match pending {
                            Some(AfterLanguages::Run) => this.run(cx),
                            Some(AfterLanguages::Save) => this.save(cx),
                            None => {}
                        }
                    }
                    Err(message) => this.error = Some(message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // Enter and inspection fixes can request a preview before the selector has loaded.
    fn wait_for_languages(&mut self, action: AfterLanguages, cx: &mut Context<Self>) -> bool {
        if !self.mode.structural() || !self.languages.is_empty() {
            return false;
        }
        self.after_languages = Some(action);
        self.load_languages(cx);
        cx.notify();
        true
    }

    pub fn hits(&self) -> &[Hit] {
        &self.results.hits
    }
    pub fn running(&self) -> bool {
        self.loading_languages || self.request.is_some() || self.applying || self.saving
    }
    pub fn summary(&self) -> &str {
        &self.results.summary
    }
    pub fn checked(&self, i: usize) -> bool {
        !self.disabled.contains(&i)
    }
    pub fn toggle(&mut self, i: usize, cx: &mut Context<Self>) {
        if !self.disabled.remove(&i) {
            self.disabled.insert(i);
        }
        cx.notify()
    }
    pub fn open(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if !self.backend.host.project(&self.backend.window).is_ok_and(|p| p.root == self.root) {
            self.clear(cx);
            self.error = Some("The project changed. Reopen the analysis.".into());
            return;
        }
        let Some(hit) = self.hits().get(i) else { return };
        let (path, range) = (hit.path.clone(), hit.range);
        self.selected = i;
        self.workspace.update(cx, |ws, cx| ws.show_document("", Some(path), Some(range), true, window, cx)).ok();
        cx.notify()
    }

    /// The duplicate the selected one is compared with, and the selected one: the first of the group with the
    /// selection, or with the second while the first is selected.
    pub fn duplicate_pair(&self) -> Option<(&Hit, &Hit)> {
        if self.mode != Mode::Duplicates {
            return None;
        }
        let first = self.hits().get(..=self.selected)?.iter().rposition(|h| h.heading.is_some())?;
        let other = self.selected.max(first + 1);
        let other = self.hits().get(other).filter(|h| h.heading.is_none())?;
        Some((&self.hits()[first], other))
    }

    /// Opens the pair of the selected duplicate in the diff viewer.
    pub fn show_diff(&mut self, cx: &mut Context<Self>) {
        let Some((a, b)) = self.duplicate_pair() else { return };
        let name = |h: &Hit| format!("{}:{}", h.label, h.range.start.line + 1);
        let (path, sides, names) = (b.path.clone(), (a.content.clone(), b.content.clone()), (name(a), name(b)));
        self.workspace.update(cx, |ws, cx| ws.open_texts_diff(path, sides, names, cx)).ok();
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.request.take() {
            self.backend.host.cancel_request(id);
        }
        self.task = None;
        self.after_languages = None;
        self.disabled.clear();
        self.selected = 0;
        self.page = 0;
        self.results = Results::default();
        self.error = None;
        cx.notify()
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.applying || self.saving {
            return;
        }
        // The run ends with the modules it finished, and its result says it was cancelled.
        if self.mode == Mode::GoVet {
            if let Some(id) = self.request {
                self.backend.host.cancel_request(id);
            }
            if std::mem::take(&mut self.awaiting_save) {
                cx.notify();
            }
            return;
        }
        self.clear(cx);
        self.results.summary = "Cancelled".into();
        if self.restrict.is_some() {
            let current = cx.entity();
            self.workspace
                .update(cx, |ws, cx| {
                    ws.inspection().update(cx, |inspection, cx| {
                        if inspection.analysis.as_ref() == Some(&current) {
                            inspection.analysis = None;
                            cx.notify()
                        }
                    });
                })
                .ok();
        }
    }

    fn query(&self, cx: &App) -> StructuralQuery {
        let ty = self.expression_type.read(cx).value().trim().to_owned();
        StructuralQuery {
            pattern: self.pattern.read(cx).value().to_string(),
            language: self.language.clone(),
            replacement: (self.mode == Mode::Replace).then(|| self.replacement.read(cx).value().to_string()),
            max_matches: 1000,
            condition: (self.language.as_str() == "java" && !ty.is_empty())
                .then(|| TypeCondition { capture: self.capture.read(cx).value().trim().into(), expression_type: ty }),
        }
    }

    pub(crate) fn fix(
        &mut self,
        query: StructuralQuery,
        targets: HashSet<(PathBuf, Range)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.language = query.language;
        self.pattern.update(cx, |s, cx| s.set_value(query.pattern, window, cx));
        self.replacement.update(cx, |s, cx| s.set_value(query.replacement.unwrap_or_default(), window, cx));
        if let Some(condition) = query.condition {
            self.capture.update(cx, |s, cx| s.set_value(condition.capture, window, cx));
            self.expression_type.update(cx, |s, cx| s.set_value(condition.expression_type, window, cx));
        }
        self.restrict = Some(targets);
        cx.defer_in(window, |this, _, cx| this.run(cx));
    }

    pub fn run(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::GoVet && !self.applying && !self.saving && self.request.is_none() {
            let editors = self.workspace.read_with(cx, |w, _| w.editors().clone()).ok();
            if let Some(editors) = editors.filter(|e| !e.read(cx).to_save(cx).is_empty()) {
                let me = cx.weak_entity();
                self.awaiting_save = true;
                cx.notify();
                let then = move |_: &mut Window, cx: &mut App| {
                    me.update(cx, |p, cx| {
                        if std::mem::take(&mut p.awaiting_save) {
                            p.start(cx)
                        }
                    })
                    .ok();
                };
                return editors.update(cx, |e, cx| e.save_all_then(then, cx));
            }
        }
        self.start(cx)
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        if self.applying || self.saving || self.wait_for_languages(AfterLanguages::Run, cx) {
            return;
        }
        self.clear(cx);
        let (mode, scope, exclude, caret) = (self.mode, self.scope.clone(), self.exclude_tests, self.caret.clone());
        let mut options = self.options.clone();
        if mode == Mode::Duplicates {
            let Ok(n) = self.threshold.read(cx).value().trim().parse::<u32>() else {
                self.error = Some("Enter a token count of at least 5".into());
                return;
            };
            if n < 5 {
                self.error = Some("Minimum length is 5 tokens".into());
                return;
            }
            options.min_tokens = n;
        }
        let query = self.query(cx);
        let id = RequestId::next();
        self.request = Some(id);
        let restrict = self.restrict.clone();
        let root = self.root.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            if host.project(&w)?.root != root {
                return Err(IdeError::invalid("The project changed. Reopen the analysis."));
            }
            if mode == Mode::GoVet {
                return go_vet_results(&host, &w, id, caret.map(|(path, _)| path)).await;
            }
            let scope = if let Some(targets) = &restrict {
                let paths = targets.iter().map(|(p, _)| p.clone()).collect::<HashSet<_>>();
                ide_search::SearchScope::Files { paths: paths.into_iter().map(Into::into).collect() }
            } else {
                inspect::search_scope(&host, &w, scope).await?
            };
            let mut results = Results::default();
            if mode.structural() {
                analysis::structural_validate(&host, query.clone()).await?;
                let incoming = Arc::new(Mutex::new((vec![], None)));
                let store = incoming.clone();
                let sink = Channel::new(move |event| {
                    let mut output = store.lock().unwrap();
                    match event {
                        StructuralEvent::File { file } => output.0.push(file),
                        StructuralEvent::Done { summary } => output.1 = Some(summary),
                    }
                });
                analysis::structural_search(&host, &w, id, scope, query, sink).await?;
                let (mut files, summary) = std::mem::take(&mut *incoming.lock().unwrap());
                let summary = summary.ok_or_else(IdeError::cancelled)?;
                if summary.cancelled {
                    return Err(IdeError::cancelled());
                }
                if let Some(targets) = restrict {
                    for f in &mut files {
                        f.matches.retain(|m| targets.contains(&(f.path.to_path_buf(), m.range)));
                    }
                    files.retain(|f| !f.matches.is_empty());
                }
                files.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
                for f in &files {
                    for (i, m) in f.matches.iter().enumerate() {
                        results.hits.push(Hit {
                            path: f.path.to_path_buf(),
                            range: m.range,
                            label: m.line_text.trim().into(),
                            content: m.text.clone(),
                            replacement: m.replacement.clone(),
                            depth: 0,
                            heading: (i == 0).then(|| f.rel_path.clone()),
                        });
                    }
                }
                results.summary = format!("{} matches in {} files", results.hits.len(), files.len());
                if summary.limit_hit {
                    results.summary.push_str(" · result limit reached")
                }
                if summary.unknown_types > 0 {
                    results.summary.push_str(&format!(
                        " · {} skipped, Java type unresolved in the available source",
                        summary.unknown_types
                    ));
                }
                if mode == Mode::Replace && !files.is_empty() {
                    results.edit = analysis::structural_preview(&host, &w, files).await?;
                }
            } else if mode == Mode::Duplicates {
                let report = analysis::analysis_locate_duplicates(&host, &w, id, scope, options).await?;
                if report.cancelled {
                    return Err(IdeError::cancelled());
                }
                results.summary = format!("{} duplicate groups in {} scanned files", report.groups.len(), report.files);
                if report.truncated {
                    results.summary.push_str(" · result limit reached")
                }
                for (n, group) in report.groups.into_iter().enumerate() {
                    for (i, f) in group.fragments.into_iter().enumerate() {
                        results.hits.push(Hit {
                            path: f.path.into_path_buf(),
                            range: f.range,
                            label: f.rel_path,
                            content: f.text,
                            replacement: None,
                            depth: 0,
                            heading: (i == 0)
                                .then(|| format!("Group {} · {} tokens · {} lines", n + 1, group.tokens, group.lines)),
                        });
                    }
                }
            } else {
                let kind = if mode == Mode::Cycles {
                    java::Analysis::Cycles
                } else {
                    let (path, caret) =
                        caret.ok_or_else(|| IdeError::invalid("Place the caret on a value in a Java editor"))?;
                    java::Analysis::Flow { path, caret, forward: mode == Mode::Consumers }
                };
                let report = analysis::java_analysis(&host, &w, id, scope, exclude, kind).await?;
                results.summary = if mode == Mode::Cycles {
                    format!(
                        "{} cyclic package groups · {} unresolved or external names",
                        report.groups.len() - usize::from(report.unresolved > 0),
                        report.unresolved
                    )
                } else {
                    format!("Local assignments and direct calls only · {} unresolved steps", report.unresolved)
                };
                if report.truncated {
                    results.summary.push_str(" · step limit reached")
                }
                for g in report.groups {
                    for (i, s) in g.steps.into_iter().enumerate() {
                        results.hits.push(Hit {
                            path: s.path,
                            range: s.range,
                            label: format!("{}  ·  {}", s.label, s.rel),
                            content: s.label,
                            replacement: None,
                            depth: s.depth,
                            heading: (i == 0).then(|| g.title.clone()),
                        });
                    }
                }
            }
            Ok(results)
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.request != Some(id) {
                    return;
                }
                this.request = None;
                match result {
                    Ok(results) => this.results = results,
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify()
            })
            .ok();
        }));
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        if self.wait_for_languages(AfterLanguages::Save, cx) || self.running() {
            return;
        }
        let name = self.rule.read(cx).value().trim().to_string();
        if name.is_empty() || name.contains(['.', '\n']) {
            self.error = Some("Enter an inspection name without periods or line breaks".into());
            return cx.notify();
        }
        let query = self.query(cx);
        let item = InspectionOverride {
            enabled: Some(true),
            severity: Some(self.severity),
            structural: Some(StructuralInspection {
                pattern: query.pattern.clone(),
                language: query.language.to_string(),
                replacement: query.replacement.clone(),
                capture: query.condition.as_ref().map(|c| c.capture.clone()),
                expression_type: query.condition.as_ref().map(|c| c.expression_type.clone()),
            }),
            ..Default::default()
        };
        let root = self.root.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            if host.project(&w)?.root != root {
                return Err(IdeError::invalid("The project changed. Reopen the analysis."));
            }
            analysis::structural_validate(&host, query).await?;
            let profile = host.project(&w)?.settings.effective().inspections;
            let id = format!("structural:{name}");
            if profile.active().contains_key(&id) {
                return Err(IdeError::invalid("An inspection with this name already exists"));
            }
            use ide_workspace::SettingsScope;
            let (layer, key) = match profile.profile.as_str() {
                "project" => (SettingsScope::Project, format!("inspections.project.{id}")),
                "default" => (SettingsScope::Global, format!("inspections.default.{id}")),
                custom => {
                    let Some((level, key)) = custom.split_once(':') else {
                        return Err(IdeError::invalid("Unknown inspection profile"));
                    };
                    let (layer, map) = if level == "project" {
                        (SettingsScope::Project, "projectProfiles")
                    } else {
                        (SettingsScope::Global, "ideProfiles")
                    };
                    (layer, format!("inspections.{map}.{key}.overrides.{id}"))
                }
            };
            ops::project::settings_set(&host, &w, layer, key, serde_json::json!(item).to_string())?;
            Ok(name)
        });
        self.saving = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.saving = false;
                match result {
                    Ok(name) => this.results.summary = format!("Saved {name} · Run Inspect Code to find occurrences"),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify()
            })
            .ok();
        })
        .detach()
    }

    pub fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running() || self.mode != Mode::Replace {
            return;
        }
        let mut edit = self.results.edit.clone();
        let mut index = 0;
        edit.files.retain_mut(|file| {
            let FileEdit::Edit { edits, .. } = file else { return false };
            edits.retain(|_| {
                let keep = self.checked(index);
                index += 1;
                keep
            });
            !edits.is_empty()
        });
        if edit.files.is_empty() {
            return;
        }
        edit.preconditions.retain(|p| edit.files.iter().any(|f| matches!(f,FileEdit::Edit{path,..} if path==&p.path)));
        let n = edit.files.len();
        if edit.preconditions.len() != n {
            self.error = Some("The matched paths changed. Preview the replacement again.".into());
            return cx.notify();
        }
        let Some(first) = self.hits().iter().enumerate().find(|(i, _)| self.checked(*i)).map(|(_, h)| h.path.clone())
        else {
            return;
        };
        // Ensure the first affected editor hears WorkspaceEditApplied, so even a
        // search performed with no tabs open can be undone with one keystroke.
        let panel = cx.weak_entity();
        self.applying = true;
        self.error = None;
        cx.notify();
        self.workspace
            .update(cx, |ws, cx| {
                ws.open_file(first.clone(), None, window, cx);
                let timeout = panel.clone();
                ws.when_synced_or(
                    first,
                    window,
                    cx,
                    move |_, _, cx| {
                        panel.update(cx, |p, cx| p.commit(edit.clone(), n, cx)).ok();
                    },
                    move |cx| {
                        timeout
                            .update(cx, |p, cx| {
                                p.applying = false;
                                p.error = Some("Could not open the first match. Run the search again.".into());
                                cx.notify()
                            })
                            .ok();
                    },
                );
            })
            .ok();
    }

    fn commit(&mut self, edit: WorkspaceEdit, n: usize, cx: &mut Context<Self>) {
        let root = self.root.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            if host.project(&w)?.root != root {
                return Err(IdeError::invalid("The project changed. Run the search again."));
            }
            ops::lsp::apply_workspace_edit(&host, &w, edit).await
        });
        self.applying = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.applying = false;
                match result {
                    Ok(()) => {
                        this.clear(cx);
                        this.results.summary = format!("Replaced in {n} files · Undo restores all changes");
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify()
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod language_tests {
    use super::{analysis::StructuralLanguage, preferred_language};
    use ide_core::LanguageId;

    #[test]
    fn selection_waits_for_available_languages_and_never_retargets_a_fix() {
        let make = |id: &str| StructuralLanguage { id: LanguageId::new(id), name: id.into() };
        let text = LanguageId::new("plaintext");
        assert!(preferred_language(&[], &text, false).is_err());
        let langs = [make("java"), make("rust")];
        assert_eq!(preferred_language(&langs, &text, false).unwrap().as_str(), "rust");
        assert_eq!(preferred_language(&langs[..1], &text, false).unwrap().as_str(), "java");
        assert_eq!(preferred_language(&langs, &langs[0].id, false).unwrap(), langs[0].id);
        assert!(preferred_language(&langs, &text, true).is_err());
    }
}
