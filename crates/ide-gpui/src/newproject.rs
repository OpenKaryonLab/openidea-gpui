//! File › New Project (`features/app/NewProject.tsx`): the generators of `generators/*.toml` on the left, the chosen
//! one's name, location and options on the right with the programs it needs; Create writes the project (trusted) and
//! opens it.

use crate::backend::Backend;
use crate::dialog;
use crate::icons;
use crate::theme::{self, metrics};
use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops::{self, Channel};
use ide_scaffold::{CreateRequest, Field, FieldKind, GeneratorInfo, Requirement, ScaffoldEvent, Values};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

mod options;
mod xcode;

actions!(new_project, [NewProject, EditFileTemplates]);

/// A choice with more options than this is a menu instead of a row of buttons.
const MAX_CHOICE_BUTTONS: usize = 12;

/// The folder of the Ruby `setting` names (`languages.ruby.interpreter`), when it is an existing file.
pub fn ruby_bin(location: &std::path::Path, setting: &str) -> Option<PathBuf> {
    let ruby = ide_sdk::apply::setting_path(location, setting).filter(|p| p.is_file())?;
    ruby.parent().map(std::path::Path::to_path_buf)
}

/// The value a field starts with: its default when that is plain text (templates are filled by the generator).
pub fn initial(field: &Field) -> String {
    match &field.kind {
        FieldKind::Choice { options, .. } if !options.iter().any(|o| o.value == field.default) => {
            options.first().map(|o| o.value.clone()).unwrap_or_default()
        }
        _ if field.default.contains("{{") => String::new(),
        _ => field.default.clone(),
    }
}

/// Whether `field` shows for `values` (a missing value counts as the field's initial one).
pub fn visible(field: &Field, fields: &[Field], values: &Values) -> bool {
    field.visible.iter().all(|(id, allowed)| {
        let value =
            values.get(id).cloned().or_else(|| fields.iter().find(|f| &f.id == id).map(initial)).unwrap_or_default();
        allowed.contains(&value)
    })
}

pub enum NewProjectEvent {
    Close,
    Created(PathBuf),
}

impl EventEmitter<NewProjectEvent> for NewProjectDialog {}

pub struct NewProjectDialog {
    backend: Backend,
    pub generators: Vec<GeneratorInfo>,
    /// The icons plugins bring for their generators.
    icons: Vec<Option<std::sync::Arc<Image>>>,
    pub selected: usize,
    choosing_xcode: bool,
    bundle_subscriptions: Vec<Subscription>,
    name: Entity<InputState>,
    location: Entity<InputState>,
    /// The text fields of the chosen generator.
    inputs: HashMap<String, Entity<InputState>>,
    provider_fields: Vec<Field>,
    options_request: Option<RequestId>,
    pub options_error: Option<String>,
    options_task: Option<Task<()>>,
    server_subscription: Option<Subscription>,
    dependency_filter: Entity<InputState>,
    _filter_subscription: Subscription,
    /// Choices, SDKs, dependency ids and check boxes.
    pub values: Values,
    pub git: bool,
    pub requirements: Option<Vec<Requirement>>,
    pub running: bool,
    pub progress: Vec<String>,
    pub error: Option<String>,
    focus: FocusHandle,
    _requirements: Option<Task<()>>,
    /// The project joins an open .NET solution: one generator, without a solution, SDK pin or repository of its own.
    joins: bool,
}

/// The fields of the .NET generator [`NewProjectDialog::for_solution`] fills itself.
const SOLUTION_FIELDS: [&str; 3] = ["solution", "solution-name", "sdk"];

impl NewProjectDialog {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
        let name = cx.new(|cx| InputState::new(window, cx).default_value("untitled"));
        let location = cx.new(|cx| InputState::new(window, cx).default_value(home.display().to_string()));
        let generators = ops::scaffold::scaffold_catalog();
        let icons = generators
            .iter()
            .map(|g| {
                let svg = g.icon_svg.clone()?;
                Some(std::sync::Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes())))
            })
            .collect();
        let dependency_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::locale::text("Search dependencies")));
        let filter_subscription = cx.subscribe_in(&dependency_filter, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let mut this = Self {
            provider_fields: Vec::new(),
            options_request: None,
            options_error: None,
            options_task: None,
            server_subscription: None,
            dependency_filter,
            _filter_subscription: filter_subscription,
            backend,
            generators,
            icons,
            selected: 0,
            choosing_xcode: false,
            bundle_subscriptions: Vec::new(),
            name,
            location,
            inputs: HashMap::new(),
            values: Values::new(),
            git: false,
            requirements: None,
            running: false,
            progress: Vec::new(),
            error: None,
            focus: cx.focus_handle(),
            _requirements: None,
            joins: false,
        };
        this.select(0, window, cx);
        this.name.update(cx, |n, cx| n.focus(window, cx));
        this
    }

    /// Add New Project of a solution in `dir`: the .NET generator with the templates of `sdk` (empty for any).
    pub fn for_solution(backend: Backend, dir: &Path, sdk: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self::new(backend, window, cx);
        this.joins = true;
        this.select_id("dotnet", window, cx);
        this.git = false;
        this.values.insert("solution".into(), "existing".into());
        if !sdk.is_empty() {
            this.values.insert("sdk".into(), sdk.to_owned());
        }
        this.set_location(&dir.display().to_string(), window, cx);
        this.load_options(false, window, cx);
        this.check_requirements(cx);
        this
    }

    pub fn generator(&self) -> &GeneratorInfo {
        &self.generators[self.selected]
    }

    pub fn select_id(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.generators.iter().position(|g| g.id == id) {
            self.select(i, window, cx);
        }
    }

    pub fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = index.min(self.generators.len().saturating_sub(1));
        self.values.clear();
        self.inputs.clear();
        self.provider_fields.clear();
        self.server_subscription = None;
        self.dependency_filter.update(cx, |input, cx| input.set_value("", window, cx));
        self.error = None;
        let g = self.generator().clone();
        self.git = g.git;
        self.bundle_subscriptions.clear();
        self.choosing_xcode = !g.platforms.is_empty();
        if let Some(platform) = g.platforms.first() {
            self.values.insert("platform".into(), platform.clone());
        }
        for f in &g.fields {
            match &f.kind {
                FieldKind::Text { readonly: true, .. } => {}
                FieldKind::Text { placeholder, .. } => {
                    let shown = if f.default.contains("{{") { placeholder.clone() } else { String::new() };
                    let value = initial(f);
                    let input = cx.new(|cx| InputState::new(window, cx).placeholder(shown).default_value(value));
                    // Only the Initializr URL changes the metadata returned by the current providers.
                    if g.dynamic && f.id == "server" {
                        self.server_subscription =
                            Some(cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                                if matches!(event, InputEvent::Change) {
                                    this.load_options(true, window, cx);
                                }
                            }));
                    }
                    self.inputs.insert(f.id.clone(), input);
                }
                FieldKind::Choice { .. } | FieldKind::Checkbox => {
                    self.values.insert(f.id.clone(), initial(f));
                }
                _ => {}
            }
        }
        if self.choosing_xcode {
            for input in std::iter::once(&self.name).chain(self.inputs.get("org")) {
                self.bundle_subscriptions.push(cx.subscribe_in(input, window, |_, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                }));
            }
        }
        self.load_options(false, window, cx);
        self.check_requirements(cx);
        cx.notify();
    }

    pub fn set_name(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.name.update(cx, |n, cx| n.set_value(name.to_owned(), window, cx));
    }

    pub fn set_location(&mut self, dir: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.location.update(cx, |n, cx| n.set_value(dir.to_owned(), window, cx));
    }

    /// The values sent to the generator: what the fields hold, empty text left to the generator's default.
    pub fn collect(&self, cx: &App) -> Values {
        let mut values = self.values.clone();
        for (id, input) in &self.inputs {
            let v = input.read(cx).value().trim().to_owned();
            if !v.is_empty() {
                values.insert(id.clone(), v);
            }
        }
        values
    }

    /// As [`Self::collect`], without the fields that are hidden: the generator uses their defaults.
    pub fn collect_shown(&self, cx: &App) -> Values {
        let fields = self.fields();
        let all = self.collect(cx);
        let hidden = |id: &String| fields.iter().any(|f| &f.id == id && !visible(f, &fields, &all));
        all.iter().filter(|(id, _)| !hidden(id)).map(|(id, v)| (id.clone(), v.clone())).collect()
    }

    /// Folders searched before `PATH` for the generator's programs: the Ruby generators use the Ruby chosen in
    /// Settings › Languages & Frameworks › Ruby (Auto leaves `PATH` as it is).
    pub fn tool_dirs(&self, cx: &App) -> Vec<PathBuf> {
        if self.generator().group != "Ruby" {
            return Vec::new();
        }
        let Some(settings) = Backend::settings(cx) else { return Vec::new() };
        let location = PathBuf::from(self.location.read(cx).value().trim());
        ruby_bin(&location, &settings.languages.ruby.interpreter).into_iter().collect()
    }

    fn check_requirements(&mut self, cx: &mut Context<Self>) {
        let generator = self.generator().id.clone();
        let values = self.collect(cx);
        let dirs = self.tool_dirs(cx);
        self.requirements = None;
        // Changing an option can trigger a probe of the interpreter typed into the form; the host knows the Go to use.
        let task = if generator == "python" || ide_scaffold::needs_program(&generator, &values, "go") {
            self.backend.call(cx, move |host, w| async move {
                ops::scaffold::scaffold_requirements(&host, &w, generator, values, dirs).await
            })
        } else {
            cx.background_spawn(async move { ide_scaffold::requirements_in(&generator, &values, &dirs) })
        };
        self._requirements = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.requirements = Some(result.unwrap_or_default());
                cx.notify();
            })
            .ok();
        }));
    }

    /// The programs the generator needs that are missing.
    pub fn missing(&self) -> Vec<&Requirement> {
        self.requirements.iter().flatten().filter(|r| !r.satisfied).collect()
    }

    pub fn create(&mut self, cx: &mut Context<Self>) {
        if self.running || self.options_request.is_some() || self.options_error.is_some() {
            return;
        }
        let name = self.name.read(cx).value().trim().to_owned();
        let location = PathBuf::from(self.location.read(cx).value().trim());
        if let Some(e) = ide_scaffold::name_error(&name) {
            self.error = Some(e.to_owned());
            return cx.notify();
        }
        if ide_scaffold::target_taken(&location.join(&name)) {
            self.error = Some(crate::locale::message(
                "{path} already exists and is not empty",
                "path",
                &location.join(&name).display().to_string(),
            ));
            return cx.notify();
        }
        let req = CreateRequest {
            generator: self.generator().id.clone(),
            location: location.into(),
            name,
            git: self.git,
            values: self.collect_shown(cx),
            tool_dirs: self.tool_dirs(cx).into_iter().map(Into::into).collect(),
        };
        self.running = true;
        self.error = None;
        self.progress.clear();
        cx.notify();
        let (tx, mut rx) = futures::channel::mpsc::unbounded::<ScaffoldEvent>();
        let task = self.backend.call(cx, move |host, _| async move {
            let sink = Channel::new(move |e| {
                tx.unbounded_send(e).ok();
            });
            ops::scaffold::scaffold_create(&host, req, RequestId::next(), sink).await
        });
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.next().await {
                let text = match event {
                    ScaffoldEvent::Step { text } => crate::locale::text(&text).to_string(),
                    ScaffoldEvent::Line { text } => text,
                };
                if this
                    .update(cx, |this, cx| {
                        this.progress.push(text);
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let result = task.await;
            this.update(cx, |this, cx| {
                this.running = false;
                match result {
                    Ok(dir) => cx.emit(NewProjectEvent::Created(dir.0)),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn field_row(&self, f: &Field, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = *theme::palette(cx);
        let label = div().w(px(150.)).flex_none().text_color(p.fg_secondary).child(crate::locale::text(&f.label));
        let control: AnyElement = match &f.kind {
            FieldKind::Text { readonly: true, .. } => {
                let mut values = self.collect(cx);
                values.insert("name".into(), self.name.read(cx).value().trim().to_owned());
                for field in &self.generator().fields {
                    if field.id == f.id {
                        break;
                    }
                    values.entry(field.id.clone()).or_insert_with(|| initial(field));
                }
                div()
                    .debug_selector(|| "np-xcode-bundle".into())
                    .child(ide_scaffold::render_template(&f.default, &values))
                    .into_any_element()
            }
            FieldKind::Text { .. } => Input::new(self.inputs.get(&f.id)?).small().into_any_element(),
            FieldKind::Checkbox => {
                let id = f.id.clone();
                let checked = self.values.get(&f.id).is_some_and(|v| v == "true");
                Checkbox::new(SharedString::from(format!("np-field-{}", f.id)))
                    .checked(checked)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        this.values.insert(id.clone(), checked.to_string());
                        this.check_requirements(cx);
                        cx.notify();
                    }))
                    .into_any_element()
            }
            FieldKind::Choice { options, .. } if options.len() > MAX_CHOICE_BUTTONS => self.choice_menu(f, options, cx),
            FieldKind::Choice { options, .. } => {
                let current = self.values.get(&f.id).cloned().unwrap_or_default();
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .children(options.iter().enumerate().map(|(i, o)| {
                        let (id, value) = (f.id.clone(), o.value.clone());
                        let selector = format!("np-choice-{}-{}", f.id, o.value);
                        Button::new(SharedString::from(format!("np-choice-{}-{i}", f.id)))
                            .debug_selector(move || selector.clone())
                            .small()
                            .label(o.label.clone())
                            .when(o.value == current, |b| b.primary())
                            .when(o.value != current, |b| b.ghost())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.choose(&id, &value, cx);
                            }))
                    }))
                    .into_any_element()
            }
            FieldKind::Sdk { sdk, version, min } => self.sdk_picker(f, sdk, *version, min.as_deref(), cx),
            FieldKind::Dependencies { groups } => self.dependencies(f, groups, cx),
        };
        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(label)
                .child(div().flex_1().min_w_0().child(control))
                .when(!f.hint.is_empty(), |d| {
                    d.child(
                        div().text_color(p.fg_muted).text_size(metrics::fs_small()).child(crate::locale::text(&f.hint)),
                    )
                })
                .into_any_element(),
        )
    }
}

impl Render for NewProjectDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let mut list: Vec<AnyElement> = Vec::new();
        let mut group = String::new();
        let xcode = !self.generator().platforms.is_empty();
        let mut listed_xcode = false;
        for (i, g) in self.generators.iter().enumerate() {
            let template = !g.platforms.is_empty();
            if template && std::mem::replace(&mut listed_xcode, true) {
                continue;
            }
            if g.group != group {
                group = g.group.clone();
                list.push(
                    div()
                        .px_2()
                        .pt_2()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .child(group.clone())
                        .into_any_element(),
                );
            }
            let selected = i == self.selected || template && xcode;
            let selector = format!("np-gen-{}", if template { "xcode" } else { &g.id });
            list.push(
                div()
                    .id(("np-gen", i))
                    .debug_selector(move || selector)
                    .h(px(26.))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(metrics::control_radius())
                    .when(selected, |d| d.bg(p.selected))
                    .when(!selected, |d| d.hover(|d| d.bg(p.hover)))
                    .child(match &self.icons[i] {
                        Some(own) => img(own.clone()).size(px(16.)).flex_none().into_any_element(),
                        None => icons::icon(if icons::known(&g.icon) { &g.icon } else { "folder" }, px(16.), cx),
                    })
                    .child(if template { crate::locale::text("Xcode Project").to_string() } else { g.name.clone() })
                    .on_click(cx.listener(move |this, _, window, cx| this.select(i, window, cx)))
                    .into_any_element(),
            );
        }
        let g = self.generator().clone();
        let values = self.collect(cx);
        let all_fields = self.fields();
        let fields: Vec<AnyElement> = all_fields
            .iter()
            .filter(|f| visible(f, &all_fields, &values))
            .filter(|f| !(self.joins && SOLUTION_FIELDS.contains(&f.id.as_str())))
            .filter_map(|f| self.field_row(f, cx))
            .collect();
        let row = |label: &str, control: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(150.)).flex_none().text_color(p.fg_secondary).child(crate::locale::text(label)))
                .child(div().flex_1().min_w_0().child(control))
        };
        let requirements = match &self.requirements {
            None => div()
                .text_color(p.fg_muted)
                .child(crate::locale::text("Checking the programs it needs\u{2026}"))
                .into_any_element(),
            Some(list) if list.is_empty() => div().into_any_element(),
            Some(list) => div()
                .debug_selector(|| "np-requirements".into())
                .flex()
                .flex_col()
                .gap_1()
                .children(list.iter().map(|r| {
                    let program = r.program.clone();
                    let text = match (&r.found, r.satisfied) {
                        (Some(v), true) => format!("{} {v}", r.program),
                        (Some(v), false) => crate::locale::messages(
                            if r.min.is_some() {
                                "{program} {version} is too old (needs {min})"
                            } else {
                                "{program} {version} is too old"
                            },
                            &[("program", &r.program), ("version", v), ("min", r.min.as_deref().unwrap_or_default())],
                        ),
                        (None, _) => crate::locale::message("{program} is not installed", "program", &r.program),
                    };
                    div()
                        .debug_selector(move || format!("np-req-{program}"))
                        .flex()
                        .flex_row()
                        .gap_2()
                        .items_center()
                        .child(icons::icon(if r.satisfied { "success" } else { "error" }, px(14.), cx))
                        .child(div().text_color(if r.satisfied { p.fg } else { p.danger }).child(text))
                        .when(!r.satisfied && !r.hint.is_empty(), |d| {
                            d.child(div().text_color(p.fg_muted).child(crate::locale::text(&r.hint)))
                        })
                }))
                .into_any_element(),
        };
        let blocked = !self.missing().is_empty() || self.options_request.is_some() || self.options_error.is_some();
        let right = if self.choosing_xcode {
            self.xcode_templates(cx)
        } else {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_color(p.fg_muted).child(crate::locale::text(&g.description)))
                .child(row(
                    if xcode { "Product name:" } else { "Name:" },
                    Input::new(&self.name).small().into_any_element(),
                ))
                .child(row("Location:", Input::new(&self.location).small().into_any_element()))
                .when(g.git && !self.joins, |d| {
                    d.child(row(
                        "",
                        Checkbox::new("np-git")
                            .label(crate::locale::text("Create Git repository"))
                            .checked(self.git)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.git = *checked;
                                cx.notify();
                            }))
                            .into_any_element(),
                    ))
                })
                .children(fields)
                .when(self.options_request.is_some(), |d| {
                    d.child(div().text_color(p.fg_muted).child(crate::locale::text("Loading project options…")))
                })
                .when_some(self.options_error.clone(), |d, error| {
                    d.child(div().text_color(p.danger).child(error)).child(
                        Button::new("np-retry")
                            .small()
                            .label(crate::locale::text("Retry"))
                            .on_click(cx.listener(|this, _, window, cx| this.load_options(false, window, cx))),
                    )
                })
        };
        let right = right
            .child(requirements)
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "np-error".into()).text_color(p.danger).child(e))
            })
            .when(self.running, |d| {
                d.child(
                    div()
                        .text_size(metrics::fs_small())
                        .text_color(p.fg_muted)
                        .font_family(theme::CODE_FONT)
                        .children(self.progress.iter().rev().take(4).rev().map(|l| div().child(l.clone()))),
                )
            });
        let body = div()
            .flex()
            .flex_row()
            .gap_3()
            .h(px(440.))
            .when(!self.joins, |d| {
                d.child(
                    div()
                        .id("np-generators")
                        .w(px(200.))
                        .flex_none()
                        .overflow_y_scroll()
                        .border_r_1()
                        .border_color(p.border)
                        .pr_1()
                        .children(list),
                )
            })
            .child(div().id("np-options").flex_1().min_w_0().overflow_y_scroll().child(right));
        let cancel = Button::new("np-cancel")
            .debug_selector(|| "np-cancel".into())
            .small()
            .label(crate::locale::text("Cancel"))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(NewProjectEvent::Close)))
            .into_any_element();
        let create = Button::new("np-create")
            .debug_selector(|| "np-create".into())
            .small()
            .primary()
            .label(crate::locale::text(if self.running { "Creating\u{2026}" } else { "Create" }))
            .disabled(self.running || blocked || (xcode && self.requirements.is_none()))
            .on_click(cx.listener(|this, _, _, cx| this.create(cx)))
            .into_any_element();
        let me = cx.weak_entity();
        dialog::modal(
            "new-project",
            if self.joins { "Add New Project" } else { "New Project" },
            px(820.),
            &self.focus,
            body,
            if xcode { self.xcode_footer(cancel, create, cx) } else { vec![cancel, create] },
            move |_, cx| {
                me.update(cx, |_, cx| cx.emit(NewProjectEvent::Close)).ok();
            },
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn every_generator_shows_its_fields_with_usable_initial_values() {
        for g in ide_scaffold::catalog() {
            for f in &g.fields {
                if let FieldKind::Choice { options, .. } = &f.kind {
                    assert!(options.iter().any(|o| o.value == initial(f)), "{}.{}", g.id, f.id);
                }
            }
        }
    }

    #[test]
    fn generator_text_is_translated_and_icons_exist() {
        crate::locale::set("ru");
        let names = ["TypeScript", "Vue Router", "Pinia", "Vitest", "ESLint", "JDK:", "Tailwind CSS"];
        for g in ide_scaffold::catalog() {
            assert!(icons::known(&g.icon), "{}: {}", g.id, g.icon);
            let texts = g.fields.iter().flat_map(|f| [&f.label, &f.hint]).chain([&g.description]);
            for text in texts.filter(|t| !t.is_empty() && !names.contains(&t.as_str())) {
                assert_ne!(crate::locale::text(text).as_ref(), text, "{}", g.id);
            }
        }
        crate::locale::set("en");
    }
}
