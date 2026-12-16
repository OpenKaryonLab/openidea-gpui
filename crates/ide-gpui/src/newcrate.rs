//! New Cargo Crate (project tree › New): a library or binary member made with `cargo new` inside the workspace the
//! clicked folder belongs to. The plan (what is created, how `Cargo.toml` changes, or why it cannot be) is read again in
//! the background after every edit; Create is off while it refuses.

use crate::backend::Backend;
use crate::theme;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::radio::{Radio, RadioGroup};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops;
use ide_sdk::cargo_crate::{CrateField, CrateKind, CratePlan, CrateRejection, CrateRequest, Previewed};
use std::path::PathBuf;

actions!(cargo_crate, [NewCargoCrate]);

pub enum NewCrateEvent {
    /// Create was pressed: the window runs it, so the result still lands if the dialog is closed meanwhile.
    Create(CrateRequest),
}

impl EventEmitter<NewCrateEvent> for NewCrateDialog {}

pub struct NewCrateDialog {
    backend: Backend,
    workspace: PathBuf,
    pub name: Entity<InputState>,
    pub location: Entity<InputState>,
    pub kind: CrateKind,
    /// The packages `cargo metadata` lists, read once when the dialog opens (nothing while the project is restricted).
    taken: Vec<String>,
    /// The plan for the current inputs once it is read.
    pub plan: Option<CratePlan>,
    /// Why creating failed, with what exists now.
    pub error: Option<String>,
    busy: bool,
    planning: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl NewCrateDialog {
    /// `folder` is the clicked folder inside `workspace`.
    pub fn new(
        backend: Backend,
        workspace: PathBuf,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let at = ide_sdk::cargo_crate::default_parent(&workspace, &folder);
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name"));
        let location =
            cx.new(|cx| InputState::new(window, cx).placeholder("Location").default_value(at.display().to_string()));
        let subscriptions = [&name, &location]
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => this.replan(cx),
                    InputEvent::PressEnter { .. } => this.create(cx),
                    _ => {}
                })
            })
            .into();
        let mut this = Self {
            backend,
            workspace,
            name,
            location,
            kind: CrateKind::Library,
            taken: Vec::new(),
            plan: None,
            error: None,
            busy: false,
            planning: None,
            _subscriptions: subscriptions,
        };
        this.replan(cx);
        let workspace = this.workspace.clone();
        let names = this
            .backend
            .call(cx, move |host, w| async move { ops::build::cargo_crate_names(&host, &w, workspace).await });
        cx.spawn(async move |this, cx| {
            if let Ok(names) = names.await {
                this.update(cx, |this, cx| {
                    this.taken = names;
                    this.replan(cx);
                })
                .ok();
            }
        })
        .detach();
        this
    }

    fn request(&self, cx: &App) -> CrateRequest {
        CrateRequest {
            workspace: self.workspace.clone(),
            folder: self.folder(cx),
            name: self.name.read(cx).value().trim().to_owned(),
            kind: self.kind,
            taken: self.taken.clone(),
            previewed: None,
        }
    }

    fn folder(&self, cx: &App) -> PathBuf {
        let location = PathBuf::from(self.location.read(cx).value().trim());
        let location = if location.is_absolute() { location } else { self.workspace.join(location) };
        location.join(self.name.read(cx).value().trim())
    }

    pub fn can_create(&self) -> bool {
        !self.busy && self.planning.is_none() && self.plan.as_ref().is_some_and(|p| p.rejection.is_none())
    }

    /// No plan is being read: [`Self::plan`] answers the current inputs.
    pub fn ready(&self) -> bool {
        self.planning.is_none()
    }

    pub fn busy(&self) -> bool {
        self.busy
    }

    pub fn set_kind(&mut self, kind: CrateKind, cx: &mut Context<Self>) {
        self.kind = kind;
        self.replan(cx);
    }

    /// Reads the plan for the current inputs; one still running is dropped, so an older answer never shows.
    pub fn replan(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let request = self.request(cx);
        let call =
            self.backend.call(cx, move |host, w| async move { ops::build::cargo_crate_plan(&host, &w, request).await });
        self.planning = Some(cx.spawn(async move |this, cx| {
            let result = call.await;
            this.update(cx, |this, cx| {
                this.planning = None;
                this.plan = Some(result.unwrap_or_else(|e| CratePlan {
                    rejection: Some(CrateRejection { field: CrateField::Location, message: e.message }),
                    ..Default::default()
                }));
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Asks the window to make the crate as previewed; it answers through [`Self::failed`] when that does not work.
    pub fn create(&mut self, cx: &mut Context<Self>) {
        let Some(plan) = self.plan.as_ref().filter(|_| self.can_create()) else { return };
        let previewed = Previewed { manifest: plan.manifest_text.clone(), changes: !plan.manifest_preview.is_empty() };
        let request = CrateRequest { previewed: Some(previewed), ..self.request(cx) };
        self.busy = true;
        self.error = None;
        cx.emit(NewCrateEvent::Create(request));
        cx.notify();
    }

    /// Creating failed: the message stays here, and the plan is read again from what is on disk now.
    pub fn failed(&mut self, message: String, cx: &mut Context<Self>) {
        self.busy = false;
        self.replan(cx);
        self.error = Some(message);
    }
}

impl Render for NewCrateDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let label =
            |text: &'static str| div().w(px(90.)).flex_none().text_color(p.fg_muted).child(crate::locale::text(text));
        let row = || div().flex().flex_row().flex_wrap().items_center().gap_1();
        let (family, size) = theme::code_font();
        let rejection = self.plan.as_ref().and_then(|p| p.rejection.as_ref());
        let under = |field: CrateField, id: &'static str| {
            rejection.filter(|r| r.field == field).map(|r| {
                div().debug_selector(move || id.into()).pl(px(94.)).text_color(p.danger).child(r.message.clone())
            })
        };
        let kinds = RadioGroup::horizontal("newcrate-kind")
            .children(
                [("Library", 0usize), ("Binary", 1)]
                    .map(|(text, i)| Radio::new(("newcrate-kind-choice", i)).label(crate::locale::text(text))),
            )
            .selected_index(Some(self.kind as usize))
            .on_click(cx.listener(|this, i: &usize, _, cx| {
                this.set_kind(if *i == 0 { CrateKind::Library } else { CrateKind::Binary }, cx)
            }));
        let folder = self.folder(cx);
        let preview = self.plan.as_ref().filter(|p| p.rejection.is_none()).map(|plan| match &plan.covered_by {
            Some(pattern) => div().child(crate::locale::message(
                "Cargo.toml stays as it is: {pattern} covers this folder",
                "pattern",
                pattern,
            )),
            None => div().flex().flex_col().font_family(family).text_size(px(size)).children(
                plan.manifest_preview
                    .iter()
                    .map(|line| div().when(line.starts_with('+'), |d| d.text_color(p.success)).child(line.clone())),
            ),
        });
        div()
            .flex()
            .flex_col()
            .gap_2()
            .w(px(580.))
            .child(row().flex_nowrap().child(label("Name")).child(div().flex_1().child(Input::new(&self.name))))
            .children(under(CrateField::Name, "newcrate-name-error"))
            .child(row().child(label("Type")).child(kinds))
            .child(row().flex_nowrap().child(label("Location")).child(div().flex_1().child(Input::new(&self.location))))
            .children(under(CrateField::Location, "newcrate-location-error"))
            .child(
                div()
                    .debug_selector(|| "newcrate-folder".into())
                    .pl(px(94.))
                    .text_size(theme::metrics::fs_small())
                    .text_color(p.fg_muted)
                    .child(crate::locale::message("Crate folder: {path}", "path", &folder.display().to_string())),
            )
            .when_some(preview, |d, preview| {
                d.child(
                    div()
                        .debug_selector(|| "newcrate-preview".into())
                        .pl(px(94.))
                        .text_size(theme::metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(preview),
                )
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().debug_selector(|| "newcrate-error".into()).text_color(p.danger).child(error))
            })
    }
}
