//! Project trust (`features/project-trust`): the question on the first open of a folder and the Trusted Locations
//! dialog. The Restricted-mode banner of the workspace stays the way to trust a project later.

use crate::backend::Backend;
use crate::dialog;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::*;
use ide_host::ops;
use ide_host::trust::TrustDecisions;
use std::path::{Path, PathBuf};

actions!(trust, [ManageTrustedLocations]);

/// The answers of the first-open question, in button order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    TrustProject,
    TrustParent,
    Restricted,
}

impl Decision {
    pub const ALL: [Decision; 3] = [Decision::TrustProject, Decision::TrustParent, Decision::Restricted];

    pub fn label(self) -> &'static str {
        match self {
            Decision::TrustProject => "Trust Project",
            Decision::TrustParent => "Trust Parent Folder",
            Decision::Restricted => "Open in Restricted Mode",
        }
    }
}

/// Records `decision` for the project at `root`. Trust Parent Folder adds the parent as a trusted location only, so
/// removing the location later makes this project and its siblings ask again.
pub async fn decide(host: &ide_host::Host, root: &Path, decision: Decision) -> ide_core::IdeResult<()> {
    match decision {
        Decision::TrustProject => ops::project::project_trust_set(host, root.to_path_buf(), true, false).await,
        Decision::TrustParent => {
            let parent = dunce_parent(root)?;
            host.trust.add_location(&parent)?;
            host.refresh_project_trust().await
        }
        Decision::Restricted => ops::project::project_trust_set(host, root.to_path_buf(), false, false).await,
    }
}

fn dunce_parent(root: &Path) -> ide_core::IdeResult<PathBuf> {
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    root.parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| ide_core::IdeError::invalid(format!("{} has no parent folder", root.display())))
}

/// The text of the first-open question under the path of the project.
pub fn question_body(root: &Path) -> String {
    let parent = root.parent().map(|p| p.display().to_string()).unwrap_or_default();
    crate::locale::message(
        "Loading, running or building a project may run code from its build scripts. Trust Parent Folder trusts \
         every project in {parent}. In Restricted Mode runs, builds and MCP tools stay off until you trust it.",
        "parent",
        &parent,
    )
}

/// Records `root` as a restricted project in the trust file of `data`, unless a decision file is there already.
/// A start that must not ask (a test, a scripted launch) uses it before the project opens.
pub fn record_restricted(data: &Path, root: &Path) {
    let file = data.join("project-trust.json");
    if file.exists() {
        return;
    }
    // The form `TrustStore` compares: `canonicalize` adds `\\?\` on Windows, which no lookup matches.
    let root = dunce::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let decisions = TrustDecisions { restricted: vec![root], ..TrustDecisions::default() };
    if let Ok(bytes) = serde_json::to_vec_pretty(&decisions) {
        std::fs::create_dir_all(data).ok();
        std::fs::write(file, bytes).ok();
    }
}

pub enum QuestionEvent {
    Decided(Decision),
    /// Closed without an answer: the project stays restricted and asks again on its next open.
    Dismissed,
}

impl EventEmitter<QuestionEvent> for TrustQuestion {}

/// "Trust and Open Project?" on the first open of a folder nobody decided about.
pub struct TrustQuestion {
    pub root: PathBuf,
    focus: FocusHandle,
}

impl TrustQuestion {
    pub fn new(root: PathBuf, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { root, focus }
    }

    pub fn answer(&mut self, decision: Decision, cx: &mut Context<Self>) {
        cx.emit(QuestionEvent::Decided(decision));
    }
}

impl Focusable for TrustQuestion {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TrustQuestion {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *crate::theme::palette(cx);
        let buttons = Decision::ALL
            .into_iter()
            .rev()
            .map(|d| {
                let b = Button::new(d.label()).label(crate::locale::text(d.label()));
                let b = if d == Decision::TrustProject { b.primary() } else { b };
                b.debug_selector(move || format!("trust-{d:?}"))
                    .on_click(cx.listener(move |this, _, _, cx| this.answer(d, cx)))
                    .into_any_element()
            })
            .collect();
        let body = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font_family(crate::theme::CODE_FONT)
                    .text_size(crate::theme::metrics::fs_small())
                    .text_color(p.fg_strong)
                    .child(self.root.display().to_string()),
            )
            .child(div().text_color(p.fg_secondary).child(question_body(&self.root)));
        let me = cx.entity().downgrade();
        dialog::modal(
            "trust-question",
            "Trust and Open Project?",
            px(600.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(QuestionEvent::Dismissed)).ok();
            },
            cx,
        )
    }
}

pub enum LocationsEvent {
    Close,
}

impl EventEmitter<LocationsEvent> for TrustedLocations {}

/// Settings › Trusted Locations: the folders whose projects open trusted, and the projects decided one by one.
pub struct TrustedLocations {
    backend: Backend,
    focus: FocusHandle,
    decisions: TrustDecisions,
    error: Option<String>,
}

impl TrustedLocations {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut this = Self { backend, focus, decisions: TrustDecisions::default(), error: None };
        this.refresh(cx);
        this
    }

    pub fn decisions(&self) -> &TrustDecisions {
        &self.decisions
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let task = self.backend.call(cx, |host, _| async move { ops::project::project_trust_list(&host) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(d) => {
                        this.decisions = d;
                        this.error = None;
                    }
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn run(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(std::sync::Arc<ide_host::Host>) -> ide_core::IdeResult<()> + Send + 'static,
        refresh_trust: bool,
    ) {
        let task = self.backend.call(cx, move |host, _| async move {
            f(host.clone())?;
            if refresh_trust {
                host.refresh_project_trust().await?;
            }
            Ok(())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Err(e) = result {
                    this.error = Some(e.message);
                }
                this.refresh(cx);
            })
            .ok();
        })
        .detach();
    }

    pub fn remove_location(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.run(cx, move |host| host.trust.remove_location(&path), true);
    }

    pub fn add_location(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.run(cx, move |host| host.trust.add_location(&path), true);
    }

    /// Moves the project to the restricted list: it opens in Restricted Mode until trusted again.
    pub fn revoke(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.run(cx, move |host| host.trust.decide(&path, false, false), true);
    }

    pub fn trust(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.run(cx, move |host| host.trust.decide(&path, true, false), true);
    }

    fn browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = chosen.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| this.add_location(path, cx)).ok();
            }
        })
        .detach();
    }
}

impl Focusable for TrustedLocations {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TrustedLocations {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *crate::theme::palette(cx);
        let rows = |paths: &[PathBuf],
                    id: &'static str,
                    label: &'static str,
                    cx: &mut Context<Self>,
                    act: fn(&mut Self, PathBuf, &mut Context<Self>)| {
            paths
                .iter()
                .enumerate()
                .map(|(i, path)| {
                    let target = path.clone();
                    dialog::list_row(
                        (id, i),
                        path.display().to_string(),
                        vec![
                            Button::new((id, i))
                                .debug_selector(move || format!("{id}-{i}"))
                                .small()
                                .label(crate::locale::text(label))
                                .on_click(cx.listener(move |this, _, _, cx| act(this, target.clone(), cx)))
                                .into_any_element(),
                        ],
                        cx,
                    )
                    .into_any_element()
                })
                .collect::<Vec<_>>()
        };
        let d = self.decisions.clone();
        let locations = rows(&d.locations, "trust-location", "Remove", cx, Self::remove_location);
        let projects = rows(&d.projects, "trust-project", "Revoke", cx, Self::revoke);
        let restricted = rows(&d.restricted, "trust-restricted", "Trust", cx, Self::trust);
        let empty = |text: &'static str| div().px_2().py_1().text_color(p.fg_muted).child(crate::locale::text(text));
        let body = div()
            .id("trust-list")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(420.))
            .overflow_y_scroll()
            .children(self.error.clone().map(|e| div().text_color(p.danger).child(e)))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(dialog::heading("Trusted locations", cx))
                    .child(
                        Button::new("trust-add-location")
                            .small()
                            .label(crate::locale::text("Add Folder\u{2026}"))
                            .on_click(cx.listener(|this, _, window, cx| this.browse(window, cx))),
                    ),
            )
            .child(dialog::hint(
                "Every project inside a trusted location opens trusted, unless it is a restricted project.",
                cx,
            ))
            .children(locations)
            .children(d.locations.is_empty().then(|| empty("No trusted locations")))
            .child(dialog::heading("Trusted projects", cx))
            .children(projects)
            .children(d.projects.is_empty().then(|| empty("No trusted projects")))
            .when(!d.restricted.is_empty(), |el| {
                el.child(dialog::heading("Restricted projects", cx)).children(restricted)
            });
        let close = cx.entity().downgrade();
        dialog::modal(
            "trusted-locations",
            "Trusted Locations",
            px(620.),
            &self.focus,
            body,
            vec![
                Button::new("trust-close")
                    .primary()
                    .label(crate::locale::text("Close"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(LocationsEvent::Close)))
                    .into_any_element(),
            ],
            move |_, cx| {
                close.update(cx, |_, cx| cx.emit(LocationsEvent::Close)).ok();
            },
            cx,
        )
    }
}

use gpui_kit::prelude::FluentBuilder as _;

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn the_question_names_the_project_and_its_parent() {
        let body = question_body(Path::new("/work/app"));
        assert!(body.contains("every project in /work."));
    }

    #[test]
    fn a_recorded_restriction_never_replaces_the_decisions_there() {
        let t = tempfile::tempdir().unwrap();
        let (data, project) = (t.path().join("data"), t.path().join("p"));
        std::fs::create_dir_all(&project).unwrap();
        record_restricted(&data, &project);
        let status = ide_host::trust::TrustStore::load(&t.path().join("config"), &data).status(&project).unwrap();
        assert!(status.decided && !status.trusted, "the host does not see the restriction: the first open would ask");
        std::fs::write(data.join("project-trust.json"), "{}").unwrap();
        record_restricted(&data, &project);
        assert_eq!(std::fs::read_to_string(data.join("project-trust.json")).unwrap(), "{}");
    }

    #[test]
    fn the_answers_keep_the_order_of_the_buttons() {
        let labels: Vec<_> = Decision::ALL.iter().map(|d| d.label()).collect();
        assert_eq!(labels, ["Trust Project", "Trust Parent Folder", "Open in Restricted Mode"]);
    }
}
