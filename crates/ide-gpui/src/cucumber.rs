//! Cucumber: Go to Declaration on a `.feature` step leads to its step definitions and on a definition's pattern to the
//! steps it matches; a step no definition matches is a problem, whose quick fix writes a pending definition into the
//! project's step file.

mod python;
mod steps;
#[cfg(test)]
mod tests;

use crate::backend::BackendEvent;
use crate::editor::DocView;
use crate::lsp::{Intel, IntelEvent, Slot, pos_at};
use gpui_kit::component::input::{CodeActionProvider, EditorState, Rope};
use gpui_kit::*;
use ide_core::{Diagnostic, IdeEvent, IdeResult, Location, Severity};
use ide_host::{Host, ops};
use std::collections::HashSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use steps::{Definition, Step};
pub(crate) use steps::{Section, words_of};

/// The producer of the problems, as the inspection profile names it.
pub const PRODUCER: &str = "cucumber-undefined-step";
const INSPECTION: &str = "builtin:cucumber-undefined-step";
const DELAY: Duration = Duration::from_millis(300);

struct Source<T> {
    path: PathBuf,
    text: String,
    items: Vec<T>,
}

/// The project's steps and step definitions.
#[derive(Default)]
struct Sources {
    definitions: Vec<Source<Definition>>,
    features: Vec<Source<Step>>,
}

#[derive(Default)]
struct Held {
    /// Counts the changes, so that a scan begun before one is not kept.
    changes: u64,
    sources: Option<Arc<Sources>>,
}

/// The sources of one window, scanned once and kept until one of them changes.
#[derive(Clone, Default)]
pub struct Index(Arc<Mutex<Held>>);

impl Index {
    async fn sources(&self, host: &Arc<Host>, window: &Arc<str>) -> IdeResult<Arc<Sources>> {
        let changes = {
            let held = self.0.lock().unwrap();
            if let Some(sources) = &held.sources {
                return Ok(sources.clone());
            }
            held.changes
        };
        let (host, window) = (host.clone(), window.clone());
        let scan = tokio::task::spawn_blocking(move || {
            let mut out = Sources::default();
            for s in ops::bdd::cucumber_sources(&host, &window)? {
                let path = s.path.to_path_buf();
                if s.feature {
                    out.features.push(Source { items: steps::feature_steps(&s.text), path, text: s.text });
                } else {
                    let items = steps::definitions(&s.text, &path);
                    if !items.is_empty() {
                        out.definitions.push(Source { items, path, text: s.text });
                    }
                }
            }
            Ok::<_, ide_core::IdeError>(Arc::new(out))
        });
        let found = scan.await.map_err(|e| ide_core::IdeError::internal(e.to_string()))??;
        let mut held = self.0.lock().unwrap();
        if held.changes == changes {
            held.sources = Some(found.clone());
        }
        Ok(found)
    }

    fn forget(&self) {
        let mut held = self.0.lock().unwrap();
        held.changes += 1;
        held.sources = None;
    }

    fn knows(&self, paths: &[PathBuf]) -> bool {
        let held = self.0.lock().unwrap();
        held.sources.as_ref().is_some_and(|s| {
            let known: HashSet<&Path> = s.definitions.iter().map(|d| d.path.as_path()).collect();
            paths.iter().any(|p| known.contains(p.as_path()))
        })
    }

    fn is_empty(&self) -> bool {
        self.0.lock().unwrap().sources.is_none()
    }
}

pub fn is_feature(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("feature"))
}

fn is_script(path: &Path) -> bool {
    const SCRIPTS: [&str; 11] = ["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts", "java", "kt", "py"];
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| SCRIPTS.contains(&e))
}

/// Forgets the index when files that hold steps or definitions changed, and tells the editors.
pub fn files_changed(intel: &mut Intel, event: &IdeEvent, cx: &mut Context<Intel>) {
    let IdeEvent::FsChanged { created, modified, removed, .. } = event else { return };
    let index = intel.cucumber.clone();
    let all = || created.iter().chain(modified).chain(removed);
    if all().any(|p| is_feature(p)) {
        index.forget();
        return cx.emit(IntelEvent::Cucumber);
    }
    let scripts: Vec<PathBuf> = all().filter(|p| is_script(p)).map(|p| p.to_path_buf()).collect();
    if scripts.is_empty() {
        return;
    }
    if index.is_empty() {
        // Nothing is kept yet, but a scan may be under way.
        return index.forget();
    }
    if index.knows(&scripts) {
        index.forget();
        return cx.emit(IntelEvent::Cucumber);
    }
    let Some(backend) = intel.backend() else { return };
    let task = backend.call(cx, move |host, w| async move {
        let look = tokio::task::spawn_blocking(move || ops::bdd::cucumber_sources_for(&host, &w, scripts));
        look.await.map_err(|e| ide_core::IdeError::internal(e.to_string()))?
    });
    cx.spawn(async move |this, cx| {
        if task.await.is_ok_and(|found| !found.is_empty()) {
            index.forget();
            this.update(cx, |_, cx| cx.emit(IntelEvent::Cucumber)).ok();
        }
    })
    .detach();
}

/// The places Go to Declaration at byte `offset` leads to, with the step or pattern it was asked on. `None` leaves the
/// question to the language server.
pub async fn navigate(
    index: &Index,
    host: &Arc<Host>,
    window: &Arc<str>,
    path: &Path,
    text: &str,
    offset: usize,
) -> Option<(Vec<Location>, Range<usize>)> {
    let place = |path: &Path, text: &str, from: usize, to: usize| {
        let rope = Rope::from(text);
        let range = ide_core::Range::new(pos_at(&rope, from), pos_at(&rope, to));
        Location { path: path.to_path_buf().into(), range, uri: None }
    };
    let (found, origin): (Vec<Location>, _) = if is_feature(path) {
        let step = steps::feature_steps(text).into_iter().find(|s| (s.from..s.to).contains(&offset))?;
        let sources = index.sources(host, window).await.ok()?;
        let matching = sources.definitions.iter().flat_map(|s| s.items.iter().map(move |d| (s, d)));
        let found = matching.filter(|(_, d)| d.matches(&step)).map(|(s, d)| place(&s.path, &s.text, d.from, d.to));
        (found.collect(), step.from..step.to)
    } else {
        let definition = steps::definitions(text, path).into_iter().find(|d| (d.from..d.to).contains(&offset))?;
        let sources = index.sources(host, window).await.ok()?;
        let all = sources.features.iter().flat_map(|s| s.items.iter().map(move |step| (s, step)));
        let found =
            all.filter(|(_, step)| definition.matches(step)).map(|(s, x)| place(&s.path, &s.text, x.from, x.to));
        (found.collect(), definition.from..definition.to)
    };
    (!found.is_empty()).then_some((found, origin))
}

/// Whether Go to Declaration in the file may be about a step.
pub fn may_navigate(path: &Path, text: &Rope) -> bool {
    is_feature(path)
        || is_script(path) && {
            let text = text.to_string();
            ["Given(", "When(", "Then(", "Step(", "@given(", "@when(", "@then(", "@step(", "Given<", "When<", "Then<"]
                .iter()
                .any(|call| text.contains(call))
        }
}

#[derive(Default)]
pub struct Check {
    slot: Slot,
    task: Option<Task<()>>,
    /// The undefined steps of the text with this stamp: each with the keyword its definition begins with.
    found: (u64, Vec<(Step, &'static str)>),
}

/// Looks for undefined steps once the text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !is_feature(&view.path) {
        return;
    }
    let Some(provider) = view.provider() else { return };
    let slot = view.cucumber.slot.clone();
    view.cucumber.task = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        let asked = this.update(cx, |v, cx| {
            let text = v.text(cx);
            let of = crate::pyintent::stamp(&text);
            let index = v.intel.read(cx).cucumber.clone();
            let task = provider.ask(&slot, text.len(), cx, |host, w, _, _| async move {
                let sources = index.sources(&host, &w).await?;
                let all = steps::feature_steps(&text);
                // A project without definitions keeps them somewhere this scan does not look.
                let checked = if sources.definitions.is_empty() { 0 } else { all.len() };
                let defined = |step: &Step| sources.definitions.iter().any(|s| s.items.iter().any(|d| d.matches(step)));
                let rope = Rope::from(text.as_str());
                let undefined = (0..checked).filter(|i| !defined(&all[*i])).map(|i| {
                    let step = all[i].clone();
                    let range = ide_core::Range::new(pos_at(&rope, step.from), pos_at(&rope, step.to));
                    (range, step, steps::defining_keyword(&all, i))
                });
                Ok(undefined.collect::<Vec<_>>())
            });
            (of, task)
        });
        let Ok((of, task)) = asked else { return };
        let Ok(found) = task.await else { return };
        this.update(cx, |v, cx| {
            if crate::pyintent::stamp(&v.text(cx)) != of || (found.is_empty() && v.cucumber.found.1.is_empty()) {
                return;
            }
            let problems = found
                .iter()
                .map(|(range, step, _)| Diagnostic {
                    range: *range,
                    severity: Severity::Warning,
                    message: format!("Undefined step reference: {}", step.text),
                    source: Some("Cucumber".into()),
                    code: None,
                    unnecessary: false,
                    deprecated: false,
                    server: None,
                })
                .collect();
            v.cucumber.found = (of, found.into_iter().map(|(_, step, keyword)| (step, keyword)).collect());
            let path = v.path.clone();
            v.intel.clone().update(cx, |i, cx| i.publish(path, PRODUCER, problems, cx));
        })
        .ok();
    }));
}

/// The project's definitions may be read now, or are others.
pub fn on_event(view: &mut DocView, event: &BackendEvent, cx: &mut Context<DocView>) {
    if let BackendEvent::Ide(IdeEvent::ProjectRootsChanged { .. }) = event
        && is_feature(&view.path)
    {
        view.intel.read(cx).cucumber.forget();
        schedule(view, false, cx);
    }
}

/// The file a definition for a step of `feature` goes to: the step file named like the feature, else the one with the most
/// definitions.
fn definition_file<'a>(sources: &'a Sources, feature: &Path) -> Option<&'a Path> {
    // `cart.steps.ts`, `CartSteps.java`, `cart_stepdefs.kt` and pytest-bdd's `test_cart.py` all name the `cart` feature's.
    let stem = |path: &Path| {
        let name = path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
        let name: String =
            name.split('.').next().unwrap_or_default().chars().filter(char::is_ascii_alphanumeric).collect();
        let name = ["stepdefinitions", "stepdefs", "steps"].iter().find_map(|s| name.strip_suffix(s)).unwrap_or(&name);
        name.strip_prefix("test").filter(|rest| !rest.is_empty()).unwrap_or(name).to_owned()
    };
    let wanted = stem(feature);
    let all = &sources.definitions;
    let named = all.iter().find(|s| stem(&s.path) == wanted);
    named.or_else(|| all.iter().rev().max_by_key(|s| s.items.len())).map(|s| s.path.as_path())
}

/// Appends a pending definition of `step` to the project's step file and shows it.
fn create_definition(
    view: &mut DocView,
    step: Step,
    keyword: &'static str,
    window: &mut Window,
    cx: &mut Context<DocView>,
) {
    let feature = view.path.clone();
    let intel = view.intel.clone();
    let index = intel.read(cx).cucumber.clone();
    view.ask(
        move |host, w, _, _, _| async move {
            let sources = index.sources(&host, &w).await?;
            let Some(target) = definition_file(&sources, &feature).map(Path::to_path_buf) else { return Ok(None) };
            let info = ops::doc::doc_open(&host, &w, target.clone()).await?;
            ops::doc::doc_close(&host, &w, info.id).await?;
            let style = steps::style_of(&target, &info.text);
            let snippet = steps::snippet(keyword, &step.matched, style);
            let (insertions, line, cols) = steps::insertions(&info.text, keyword, &snippet, style);
            let rope = Rope::from(info.text.as_str());
            let edits = insertions
                .into_iter()
                .map(|i| {
                    let at = pos_at(&rope, i.at);
                    ide_core::TextEdit { range: ide_core::Range::new(at, at), new_text: i.text }
                })
                .collect();
            let edit = ide_core::WorkspaceEdit {
                files: vec![ide_core::FileEdit::Edit { path: target.clone().into(), edits, version: None }],
                preconditions: Vec::new(),
            };
            ops::lsp::apply_workspace_edit(&host, &w, edit).await?;
            Ok(Some((target, ide_core::Pos { line, col: cols.start })))
        },
        move |_, found, _, cx| {
            if let Some((target, at)) = found {
                intel.update(cx, |i, cx| i.open(target, Some(at), cx));
            }
        },
        window,
        cx,
    );
}

pub struct Fix {
    view: WeakEntity<DocView>,
}

impl Fix {
    pub fn install(view: WeakEntity<DocView>, path: &Path, state: &mut EditorState) {
        if is_feature(path) {
            state.lsp_mut().code_action_providers.push(std::rc::Rc::new(Fix { view }));
        }
    }
}

impl CodeActionProvider for Fix {
    fn id(&self) -> SharedString {
        PRODUCER.into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let of = crate::pyintent::stamp(&state.read(cx).text().to_string());
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            // Show Quick Fixes asks from inside the view's own update: it is read once that is over.
            let found = cx.update(|cx| {
                let v = view.upgrade()?.read(cx);
                let profile = crate::inspections::profile_of(&v.backend.effective());
                let off = profile.get(INSPECTION).is_some_and(|o| o.enabled == Some(false));
                (!off && v.cucumber.found.0 == of).then(|| v.cucumber.found.1.clone())
            });
            let here = found.into_iter().flatten().filter(|(s, _)| s.from <= range.end && range.start <= s.to);
            Ok(here
                .map(|(step, _)| lsp_types::CodeAction {
                    title: crate::locale::messages("Create step definition '{step}'", &[("step", &step.text)])
                        .to_string(),
                    kind: Some(lsp_types::CodeActionKind::QUICKFIX),
                    is_preferred: Some(true),
                    data: Some(serde_json::json!([of, step.from])),
                    ..Default::default()
                })
                .collect())
        })
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let chosen = action.data.and_then(|d| serde_json::from_value::<(u64, usize)>(d).ok());
        let view = self.view.clone();
        // The list is run from inside the view's own update.
        window.defer(cx, move |window, cx| {
            view.update(cx, |v, cx| {
                let found = chosen.filter(|(of, _)| *of == v.cucumber.found.0);
                let step = found.and_then(|(_, from)| v.cucumber.found.1.iter().find(|(s, _)| s.from == from).cloned());
                if let Some((step, keyword)) = step {
                    create_definition(v, step, keyword, window, cx);
                }
            })
            .ok();
        });
        Task::ready(Ok(()))
    }
}
