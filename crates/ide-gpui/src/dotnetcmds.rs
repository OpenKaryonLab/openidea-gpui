//! .NET commands on solutions, projects and T4 templates: `dotnet format`, `dotnet publish`, EF Core migrations,
//! `t4` and user secrets. They stream into the Build window; Publish and the EF Core commands ask in one dialog.

use crate::build::Job;
use crate::dialog;
use crate::locale::{message, messages, text};
use crate::prompt::Level;
use crate::quick::{Item, ItemRun};
use crate::theme::{self, metrics};
use crate::workspace::{ToolId, Workspace};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_host::ops;
use ide_run::dotnet::{ProjectOptions, PublishProfile};
use ide_sdk::dotnet::EfProblem;
use std::path::{Path, PathBuf};

actions!(
    dotnet,
    [
        DotnetFormat,
        DotnetFormatVerify,
        DotnetPublish,
        RunT4Template,
        AddMigration,
        RemoveMigration,
        ListMigrations,
        UpdateDatabase,
        ManageUserSecrets,
    ]
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Format,
    Verify,
    Publish,
    Secrets,
    AddMigration,
    RemoveMigration,
    ListMigrations,
    UpdateDatabase,
    T4,
}

fn is_solution(path: &Path) -> bool {
    has_extension(path, &["sln", "slnx"])
}

fn is_project(path: &Path) -> bool {
    has_extension(path, &["csproj", "fsproj", "vbproj"])
}

fn has_extension(path: &Path, all: &[&str]) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| all.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

impl Command {
    pub fn title(self) -> &'static str {
        match self {
            Self::Format => "Run dotnet format",
            Self::Verify => "Verify dotnet format (No Changes)",
            Self::Publish => "Publish .NET Project\u{2026}",
            Self::Secrets => "Manage User Secrets",
            Self::AddMigration => "Add Migration\u{2026}",
            Self::RemoveMigration => "Remove Last Migration\u{2026}",
            Self::ListMigrations => "List Migrations\u{2026}",
            Self::UpdateDatabase => "Update Database\u{2026}",
            Self::T4 => "Run T4 Template",
        }
    }

    /// `dotnet format` has no F# support.
    fn takes(self, path: &Path) -> bool {
        match self {
            Self::Format | Self::Verify => is_solution(path) || has_extension(path, &["csproj", "vbproj"]),
            Self::T4 => has_extension(path, &["tt"]),
            _ => is_project(path),
        }
    }

    fn is_ef(self) -> bool {
        matches!(self, Self::AddMigration | Self::RemoveMigration | Self::ListMigrations | Self::UpdateDatabase)
    }

    /// The words after `dotnet ef`; `value` is the migration's name or the one to update to.
    fn ef_args(self, value: &str) -> Vec<String> {
        let words: &[&str] = match self {
            Self::AddMigration => &["migrations", "add", value],
            Self::RemoveMigration => &["migrations", "remove"],
            Self::UpdateDatabase if value.is_empty() => &["database", "update"],
            Self::UpdateDatabase => &["database", "update", value],
            _ => &["migrations", "list"],
        };
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    fn ok_label(self) -> &'static str {
        match self {
            Self::Publish => "Publish",
            Self::AddMigration => "Add",
            Self::RemoveMigration => "Remove",
            Self::UpdateDatabase => "Update",
            _ => "List",
        }
    }
}

/// The commands the project tree offers for a file, in menu order; the EF Core ones go into a submenu.
pub const COMMANDS: &[Command] = &[
    Command::T4,
    Command::Format,
    Command::Verify,
    Command::Publish,
    Command::Secrets,
    Command::AddMigration,
    Command::RemoveMigration,
    Command::ListMigrations,
    Command::UpdateDatabase,
];

/// The context menu rows of a solution, project or template: `base + i` runs `COMMANDS[i]`.
pub fn menu_rows(path: &Path, base: usize) -> Vec<crate::ctxpop::Row> {
    use crate::ctxpop::Row;
    let row = |(i, c): (usize, &Command)| Row::item(base + i, c.title());
    let taken = || COMMANDS.iter().enumerate().filter(|(_, c)| c.takes(path));
    let mut rows: Vec<Row> = taken().filter(|(_, c)| !c.is_ef()).map(row).collect();
    let ef: Vec<Row> = taken().filter(|(_, c)| c.is_ef()).map(row).collect();
    if !ef.is_empty() {
        rows.push(Row::Sub { label: "Entity Framework Core".into(), rows: ef });
    }
    rows
}

/// EF names a class after the migration, so it has to be an identifier.
fn valid_migration(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// Where `t4` writes the output of `template` whose text is `source`: next to it, with the extension of its
/// `<#@ output extension="…" #>` directive. (`dotnet-t4` ignores the directive's `file`.)
fn t4_output(template: &Path, source: &str) -> PathBuf {
    static DIRECTIVE: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)<#@\s*output\b[^#]*?\bextension\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap()
    });
    let found = DIRECTIVE.captures(source).and_then(|c| c.get(1).or_else(|| c.get(2))).map_or("", |m| m.as_str());
    let extension = found.trim().trim_start_matches('.');
    let stem = template.file_stem().unwrap_or_default().to_string_lossy();
    template.with_file_name(format!("{stem}.{}", if extension.is_empty() { "txt" } else { extension }))
}

/// What the dialog holds of the Publish options.
#[derive(Clone, Debug, Default, PartialEq)]
struct Publish {
    configuration: String,
    framework: String,
    runtime: String,
    self_contained: bool,
    output: String,
}

/// What follows `dotnet publish <project>`: a profile brings its own runtime and folder.
fn publish_options(profile: Option<&PublishProfile>, p: &Publish) -> Vec<String> {
    let mut out = Vec::new();
    let mut flag = |name: &str, value: &str| {
        if !value.trim().is_empty() {
            out.extend([name.to_owned(), value.trim().to_owned()]);
        }
    };
    if let Some(profile) = profile {
        flag("--configuration", &profile.configuration);
        flag("--framework", &profile.framework);
        // MSBuild splits a `-p` value at `;` and decodes `%xx`.
        let name = profile.name.replace('%', "%25").replace(';', "%3B");
        out.insert(0, format!("-p:PublishProfile={name}"));
        return out;
    }
    flag("--configuration", &p.configuration);
    flag("--framework", &p.framework);
    flag("--runtime", &p.runtime);
    flag("--output", &p.output);
    if !p.runtime.trim().is_empty() {
        // Explicit either way: SDK 7 and older made a runtime-specific publish self-contained.
        out.push(if p.self_contained { "--self-contained" } else { "--no-self-contained" }.into());
    }
    out
}

pub enum DotnetEvent {
    Close,
    Run(Job),
}

impl EventEmitter<DotnetEvent> for DotnetDialog {}

/// The Publish and EF Core dialog of one project.
pub struct DotnetDialog {
    command: Command,
    project: PathBuf,
    options: ProjectOptions,
    /// Publish: the chosen profile, `None` for the options below.
    profile: Option<usize>,
    /// EF Core: which of `options.startups` runs the migrations.
    startup: usize,
    framework: String,
    /// The migration's name, or the one to update to.
    pub name: Entity<InputState>,
    pub configuration: Entity<InputState>,
    pub runtime: Entity<InputState>,
    pub output: Entity<InputState>,
    pub context: Entity<InputState>,
    pub extra: Entity<InputState>,
    self_contained: bool,
    skip_build: bool,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

/// The EF Core choices kept while the app runs, so the next command starts from them.
#[derive(Clone, Default)]
struct EfChoices {
    startup: Option<PathBuf>,
    context: String,
    configuration: String,
}

#[derive(Default)]
struct Remembered(std::collections::HashMap<PathBuf, EfChoices>);

impl Global for Remembered {}

impl DotnetDialog {
    pub fn new(
        command: Command,
        project: PathBuf,
        options: ProjectOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let kept = cx.default_global::<Remembered>().0.get(&project).cloned().filter(|_| command.is_ef());
        let kept = kept.unwrap_or_default();
        let startup = options.startups.iter().position(|s| kept.startup.as_deref() == Some(&*s.path)).unwrap_or(0);
        let mut field = |placeholder: &str, value: &str| {
            let (placeholder, value) = (text(placeholder), value.to_owned());
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let update = command == Command::UpdateDatabase;
        let name = field(if update { "The latest migration (0 reverts all)" } else { "" }, "");
        let configuration =
            field("The project's default", if command.is_ef() { &kept.configuration } else { "Release" });
        let runtime = field("Portable", "");
        let output = field(if command.is_ef() { "Migrations" } else { "The project's publish folder" }, "");
        let context = field("The project's only DbContext", &kept.context);
        let extra = field("--verbose", "");
        let subscriptions = [&name, &configuration, &runtime, &output, &context, &extra]
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| match event {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => this.submit(cx),
                    _ => {}
                })
            })
            .into();
        let mut this = Self {
            command,
            project,
            options,
            profile: None,
            startup,
            framework: String::new(),
            name,
            configuration,
            runtime,
            output,
            context,
            extra,
            self_contained: false,
            skip_build: false,
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        this.profile = (command == Command::Publish && !this.options.profiles.is_empty()).then_some(0);
        this.framework = this.default_framework();
        this
    }

    /// The first field, or the dialog itself.
    pub fn first_focus(&self, cx: &App) -> FocusHandle {
        match self.command {
            Command::AddMigration | Command::UpdateDatabase => self.name.focus_handle(cx),
            _ => self.focus.clone(),
        }
    }

    pub fn command(&self) -> Command {
        self.command
    }

    fn startup_path(&self) -> PathBuf {
        // Without an application referencing it, the project runs its own migrations (or says why not).
        self.options.startups.get(self.startup).map_or_else(|| self.project.clone(), |s| s.path.to_path_buf())
    }

    fn frameworks(&self) -> &[String] {
        match self.options.startups.get(self.startup).filter(|_| self.command.is_ef()) {
            Some(startup) => &startup.frameworks,
            None => &self.options.frameworks,
        }
    }

    /// `dotnet` needs one named only when the project (or, for EF Core, either project) targets several.
    fn default_framework(&self) -> String {
        let all = self.frameworks();
        let several = all.len() > 1 || (self.command.is_ef() && self.options.frameworks.len() > 1);
        all.first().filter(|_| several).cloned().unwrap_or_default()
    }

    fn value(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().trim().to_owned()
    }

    fn name_error(&self, cx: &App) -> Option<&'static str> {
        let name = Self::value(&self.name, cx);
        (self.command == Command::AddMigration && !name.is_empty() && !valid_migration(&name))
            .then_some("Use letters, digits and underscores")
    }

    pub fn can_submit(&self, cx: &App) -> bool {
        self.command != Command::AddMigration || valid_migration(&Self::value(&self.name, cx))
    }

    /// What OK runs in the Build window.
    pub fn job(&self, cx: &App) -> Job {
        let value = |input| Self::value(input, cx);
        if self.command == Command::Publish {
            let publish = Publish {
                configuration: value(&self.configuration),
                framework: self.framework.clone(),
                runtime: value(&self.runtime),
                self_contained: self.self_contained,
                output: value(&self.output),
            };
            let profile = self.profile.and_then(|i| self.options.profiles.get(i));
            return Job::DotnetPublish { file: self.project.clone(), options: publish_options(profile, &publish) };
        }
        let mut args = self.command.ef_args(&value(&self.name));
        let (context, output) = (value(&self.context), value(&self.output));
        if !context.is_empty() {
            args.extend(["--context".into(), context]);
        }
        if self.command == Command::AddMigration && !output.is_empty() {
            args.extend(["--output-dir".into(), output]);
        }
        args.extend(ide_run::import::split_args(&value(&self.extra)));
        Job::DotnetEf {
            file: self.project.clone(),
            startup: self.startup_path(),
            framework: self.framework.clone(),
            configuration: value(&self.configuration),
            build: !self.skip_build,
            args,
        }
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        if !self.can_submit(cx) {
            return;
        }
        if self.command.is_ef() {
            let kept = EfChoices {
                startup: Some(self.startup_path()),
                context: Self::value(&self.context, cx),
                configuration: Self::value(&self.configuration, cx),
            };
            cx.default_global::<Remembered>().0.insert(self.project.clone(), kept);
        }
        cx.emit(DotnetEvent::Run(self.job(cx)));
    }

    pub fn choose_profile(&mut self, profile: Option<usize>, cx: &mut Context<Self>) {
        self.profile = profile;
        cx.notify();
    }

    pub fn choose_startup(&mut self, startup: usize, cx: &mut Context<Self>) {
        self.startup = startup;
        self.framework = self.default_framework();
        cx.notify();
    }

    /// Enter runs the command from the dialog itself; a field, button or checkbox keeps its own Enter.
    fn on_key(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if e.keystroke.key == "enter" && self.focus.is_focused(window) {
            cx.stop_propagation();
            self.submit(cx);
        }
    }

    /// A drop-down of `choices` showing the one at `current`.
    fn choice(
        &self,
        id: &'static str,
        choices: Vec<SharedString>,
        current: usize,
        set: fn(&mut Self, usize, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> AnyElement {
        let view = cx.weak_entity();
        Button::new(id)
            .debug_selector(move || id.into())
            .label(choices.get(current).cloned().unwrap_or_default())
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu: PopupMenu, _, _| {
                for (i, label) in choices.iter().enumerate() {
                    let view = view.clone();
                    menu =
                        menu.item(PopupMenuItem::new(label.clone()).checked(i == current).on_click(move |_, _, cx| {
                            view.update(cx, |this, cx| set(this, i, cx)).ok();
                        }));
                }
                menu
            })
            .into_any_element()
    }
}

impl Render for DotnetDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let row = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(div().w(px(130.)).flex_none().text_color(p.fg_muted).child(text(label)))
                .child(div().flex_1().min_w_0().child(control))
        };
        let input = |state: &Entity<InputState>| Input::new(state).small().into_any_element();
        let under = |line: Div| line.pl(px(138.));
        let file =
            |path: &Path| SharedString::from(path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        let ef = self.command.is_ef();
        let mut body = div().flex().flex_col().gap_2().child(row("Project", file(&self.project).into_any_element()));

        match self.command {
            Command::AddMigration => body = body.child(row("Migration name", input(&self.name))),
            Command::UpdateDatabase => body = body.child(row("Target migration", input(&self.name))),
            Command::RemoveMigration => {
                body = body
                    .child(dialog::hint("Deletes the files of the last migration and reverts the model snapshot.", cx))
            }
            _ => {}
        }
        if let Some(error) = self.name_error(cx) {
            body = body.child(
                under(div())
                    .debug_selector(|| "dotnet-name-error".into())
                    .text_size(metrics::fs_small())
                    .text_color(p.danger)
                    .child(text(error)),
            );
        }
        if ef && self.options.startups.len() > 1 {
            let all = self.options.startups.iter().map(|s| file(&s.path)).collect();
            let set = |this: &mut Self, i: usize, cx: &mut Context<Self>| this.choose_startup(i, cx);
            body = body.child(row("Startup project", self.choice("dotnet-startup", all, self.startup, set, cx)));
        }
        if self.command == Command::Publish && !self.options.profiles.is_empty() {
            let mut all: Vec<SharedString> = self.options.profiles.iter().map(|p| p.name.clone().into()).collect();
            all.push(text("None"));
            let current = self.profile.unwrap_or(all.len() - 1);
            let set = |this: &mut Self, i: usize, cx: &mut Context<Self>| {
                let profile = (i < this.options.profiles.len()).then_some(i);
                this.choose_profile(profile, cx)
            };
            body = body.child(row("Publish profile", self.choice("dotnet-profile", all, current, set, cx)));
        }
        let profile = self.profile.and_then(|i| self.options.profiles.get(i));
        if let Some(folder) = profile.map(|p| &p.directory).filter(|d| !d.is_empty()) {
            body = body.child(under(dialog::hint(folder.clone(), cx)));
        }
        if self.options.hidden_profiles > 0 && self.command == Command::Publish {
            body = body.child(under(dialog::hint("Profiles for a server or a container are not listed.", cx)));
        }
        if profile.is_none() {
            body = body.child(row("Configuration", input(&self.configuration)));
            if self.frameworks().len() > 1 {
                let all: Vec<SharedString> = self.frameworks().iter().map(|f| f.clone().into()).collect();
                let current = self.frameworks().iter().position(|f| *f == self.framework).unwrap_or(0);
                let set = |this: &mut Self, i: usize, cx: &mut Context<Self>| {
                    this.framework = this.frameworks().get(i).cloned().unwrap_or_default();
                    cx.notify();
                };
                body = body.child(row("Target framework", self.choice("dotnet-framework", all, current, set, cx)));
            }
        }
        if self.command == Command::Publish && profile.is_none() {
            let on = cx.listener(|this, on: &bool, _, cx| {
                this.self_contained = *on;
                cx.notify();
            });
            body = body
                .child(row("Target runtime", input(&self.runtime)))
                .child(
                    under(div()).child(
                        Checkbox::new("dotnet-self-contained")
                            .label(text("Self-contained"))
                            .checked(self.self_contained)
                            .disabled(Self::value(&self.runtime, cx).is_empty())
                            .on_click(on),
                    ),
                )
                .child(row("Output folder", input(&self.output)));
        }
        if ef {
            body = body.child(row("DbContext", input(&self.context)));
            if self.command == Command::AddMigration {
                body = body.child(row("Migrations folder", input(&self.output)));
            }
            let on = cx.listener(|this, on: &bool, _, cx| {
                this.skip_build = *on;
                cx.notify();
            });
            body = body.child(row("Additional arguments", input(&self.extra))).child(
                under(div()).child(
                    Checkbox::new("dotnet-skip-build")
                        .label(text("Skip building the startup project"))
                        .checked(self.skip_build)
                        .on_click(on),
                ),
            );
        }
        let ok = Button::new("dotnet-ok").small().label(text(self.command.ok_label())).disabled(!self.can_submit(cx));
        let ok = if self.command == Command::RemoveMigration { ok.danger() } else { ok.primary() };
        let buttons = vec![
            Button::new("dotnet-cancel")
                .small()
                .label(text("Cancel"))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(DotnetEvent::Close)))
                .into_any_element(),
            div()
                .debug_selector(|| "dotnet-ok".into())
                .child(ok.on_click(cx.listener(|this, _, _, cx| this.submit(cx))))
                .into_any_element(),
        ];
        let weak = cx.weak_entity();
        dialog::modal(
            "dotnet-dialog",
            self.command.title().trim_end_matches('\u{2026}'),
            px(500.),
            &self.focus,
            body,
            buttons,
            move |_, cx| {
                weak.update(cx, |_, cx| cx.emit(DotnetEvent::Close)).ok();
            },
            cx,
        )
        .on_key_down(cx.listener(Self::on_key))
    }
}

/// Runs `command` on `path`; without one, on the active editor's file when the command takes it, else on the project's
/// only solution or project, else the one picked from a list.
pub fn run(
    ws: &mut Workspace,
    command: Command,
    path: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let editing = ws.active_editor(cx).map(|v| v.read(cx).path.clone());
    if let Some(path) = path.or(editing).filter(|p| command.takes(p)) {
        return on_file(ws, command, path, window, cx);
    }
    if command == Command::T4 {
        return ws.notify(Level::Info, text("Open a T4 template (.tt) first"), cx);
    }
    let Some(root) = ws.project().map(|p| p.root.clone()) else { return };
    let found = ws.backend().call(cx, |host, w| async move { ops::run::run_dotnet_projects(&host, &w).await });
    cx.spawn_in(window, async move |this, cx| {
        let found = found.await.unwrap_or_default();
        this.update_in(cx, |ws, window, cx| {
            let paths: Vec<PathBuf> = found.iter().map(|p| p.to_path_buf()).filter(|p| command.takes(p)).collect();
            match &paths[..] {
                [] => ws.notify(Level::Info, text("No .NET project found"), cx),
                [only] => on_file(ws, command, only.clone(), window, cx),
                _ => {
                    let weak = cx.weak_entity();
                    let items = paths.iter().map(|path| {
                        let (weak, chosen) = (weak.clone(), path.clone());
                        Item {
                            label: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                            detail: path.strip_prefix(&root).unwrap_or(path).display().to_string(),
                            path: path.clone(),
                            pos: None,
                            find: None,
                            run: Some(ItemRun::new(move |window, cx| {
                                weak.update(cx, |ws, cx| on_file(ws, command, chosen.clone(), window, cx)).ok();
                            })),
                            pinned: false,
                        }
                    });
                    let (title, items) = (text(command.title()).to_string(), items.collect());
                    ws.quick().clone().update(cx, |q, cx| q.pick(title, items, window, cx));
                }
            }
        })
        .ok();
    })
    .detach();
}

fn on_file(ws: &mut Workspace, command: Command, path: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) {
    if ws.backend().host.require_trust(&ws.backend().window).is_err() {
        return ws.notify(Level::Warning, text("Trust this project to run .NET commands"), cx);
    }
    match command {
        Command::Format => start(ws, Job::DotnetFormat { file: path, verify: false }, window, cx),
        Command::Verify => start(ws, Job::DotnetFormat { file: path, verify: true }, window, cx),
        Command::T4 => run_t4(ws, path, window, cx),
        Command::Secrets => user_secrets(ws, path, window, cx),
        Command::Publish => open_dialog(ws, command, path, window, cx),
        _ => {
            let file = path.clone();
            let problem = ws
                .backend()
                .call_trusted(cx, move |host, w| async move { ops::sdk::sdk_dotnet_ef_problem(&host, &w, file).await });
            cx.spawn_in(window, async move |this, cx| {
                let problem = problem.await;
                this.update_in(cx, |ws, window, cx| match problem {
                    Ok(None) => open_dialog(ws, command, path, window, cx),
                    Ok(Some(problem)) => offer_ef(ws, problem, &path, cx),
                    Err(e) => {
                        ws.notify(Level::Error, message("Could not run dotnet ef: {error}", "error", &e.message), cx)
                    }
                })
                .ok();
            })
            .detach();
        }
    }
}

/// `dotnet ef` is a separate tool: offers the command that brings it, in the Run window.
fn offer_ef(ws: &mut Workspace, problem: EfProblem, project: &Path, cx: &mut Context<Workspace>) {
    let (body, label, args): (_, _, &[&str]) = match problem {
        EfProblem::NotRestored => {
            ("dotnet-ef is not restored. Run {command} to use EF Core migrations.", "Restore", &["tool", "restore"])
        }
        EfProblem::NotInstalled => (
            "dotnet-ef is not installed. Run {command} to use EF Core migrations.",
            "Install",
            &["tool", "install", "--global", "dotnet-ef"],
        ),
    };
    let command = format!("dotnet {}", args.join(" "));
    let config = ide_run::RunConfig {
        id: format!("dotnet:{}", args[1]),
        name: command.clone(),
        kind: "shell".into(),
        command: "dotnet".into(),
        args: args.iter().map(|a| (*a).to_owned()).collect(),
        cwd: project.parent().map(|d| d.to_path_buf().into()),
        env: Default::default(),
        detected: true,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    };
    let this = cx.weak_entity();
    let run = std::rc::Rc::new(move |_: &mut Window, cx: &mut App| {
        this.update(cx, |ws, cx| ws.run_config(config.clone(), cx)).ok();
    });
    let body = message(body, "command", &command);
    ws.overlay().clone().update(cx, |o, cx| o.offer(Level::Warning, body, vec![(label, run)], cx));
}

fn open_dialog(ws: &mut Workspace, command: Command, path: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) {
    let file = path.clone();
    let options = ws
        .backend()
        .call(cx, move |host, w| async move { ops::run::run_dotnet_project_options(&host, &w, file).await });
    cx.spawn_in(window, async move |this, cx| {
        let options = options.await;
        this.update_in(cx, |ws, window, cx| {
            let options = match options {
                Ok(options) => options,
                Err(e) => return ws.notify(Level::Error, e.message, cx),
            };
            let dialog = cx.new(|cx| DotnetDialog::new(command, path, options, window, cx));
            cx.subscribe_in(&dialog, window, |ws, _, event: &DotnetEvent, window, cx| {
                ws.close_dialog(window, cx);
                if let DotnetEvent::Run(job) = event {
                    start(ws, job.clone(), window, cx);
                }
            })
            .detach();
            let focus = dialog.read(cx).first_focus(cx);
            ws.show_dialog(dialog.into(), Some(focus), window, cx);
        })
        .ok();
    })
    .detach();
}

/// Saves the open files, then runs `job` in the Build window and opens the file it made.
fn start(ws: &mut Workspace, job: Job, window: &mut Window, cx: &mut Context<Workspace>) {
    if ws.build().read(cx).is_running() {
        return ws.notify(Level::Info, text("A build is running"), cx);
    }
    let editors = ws.editors().clone();
    if !editors.read(cx).to_save(cx).is_empty() {
        let weak = cx.weak_entity();
        return editors.update(cx, |e, cx| {
            e.save_all_then(
                move |window, cx| {
                    weak.update(cx, |ws, cx| launch(ws, job, window, cx)).ok();
                },
                cx,
            )
        });
    }
    launch(ws, job, window, cx)
}

fn launch(ws: &mut Workspace, job: Job, window: &mut Window, cx: &mut Context<Workspace>) {
    ws.show_tool(ToolId::Build, cx);
    let (done, ended) = futures::channel::oneshot::channel();
    let build = ws.build().clone();
    build.update(cx, |b, cx| {
        b.run_job(
            job.clone(),
            Box::new(move |ok, _| {
                done.send(ok).ok();
            }),
            cx,
        )
    });
    cx.spawn_in(window, async move |this, cx| {
        if ended.await != Ok(true) {
            return;
        }
        let made = match job {
            Job::T4 { file } => {
                let read = file.clone();
                let source = cx.background_spawn(async move { std::fs::read(read).unwrap_or_default() }).await;
                Some(t4_output(&file, &String::from_utf8_lossy(&source)))
            }
            Job::DotnetEf { file, args, .. } if args.first().is_some_and(|a| a == "migrations") && args[1] == "add" => {
                let name = args[2].clone();
                let Ok(found) = this.update(cx, |ws, cx| {
                    ws.backend()
                        .call(cx, move |host, _| async move { ops::run::run_dotnet_migration(&host, file, name).await })
                }) else {
                    return;
                };
                found.await.ok().flatten().map(|p| p.to_path_buf())
            }
            _ => None,
        };
        let Some(made) = made.filter(|p| p.is_file()) else { return };
        this.update_in(cx, |ws, window, cx| ws.open_file(made, None, window, cx)).ok();
    })
    .detach();
}

fn run_t4(ws: &mut Workspace, file: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) {
    let tools = ws.backend().call(cx, |host, w| async move { ops::tools::tools_list(&host, &w).await });
    cx.spawn_in(window, async move |this, cx| {
        let tools = tools.await.unwrap_or_default();
        this.update_in(cx, |ws, window, cx| {
            let missing = tools.iter().any(|t| t.name == "t4" && t.status == ide_tools::ToolStatus::Missing);
            if !missing {
                return start(ws, Job::T4 { file }, window, cx);
            }
            let body = text("Running T4 templates needs the .NET tool dotnet-t4.").to_string();
            ws.tool_prompts().clone().update(cx, |t, cx| t.offer_tool("t4".to_owned(), Level::Warning, body, cx));
        })
        .ok();
    })
    .detach();
}

/// Opens the project's `secrets.json`, which lives outside the project; asks before adding a `UserSecretsId`.
fn user_secrets(ws: &mut Workspace, project: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) {
    let editors = ws.editors().clone();
    if editors.read(cx).to_save(cx).is_empty() {
        return open_secrets(project, false, window, cx);
    }
    // An unsaved project file or Directory.Build.props counts too, and `init` rewrites it.
    let weak = cx.weak_entity();
    editors.update(cx, |e, cx| {
        e.save_all_then(
            move |window, cx| {
                weak.update(cx, |_, cx| open_secrets(project, false, window, cx)).ok();
            },
            cx,
        )
    });
}

fn open_secrets(project: PathBuf, init: bool, window: &mut Window, cx: &mut Context<Workspace>) {
    cx.spawn_in(window, async move |this, cx| {
        let file = project.clone();
        let answer = this.update(cx, |ws, cx| {
            ws.backend().call_trusted(cx, move |host, w| async move {
                match ops::sdk::sdk_dotnet_user_secrets_id(&host, &w, file, init).await? {
                    Some(id) => ops::sdk::sdk_dotnet_user_secrets(&host, &w, id).await.map(Some),
                    None => Ok(None),
                }
            })
        });
        let Ok(answer) = answer else { return };
        let answer = answer.await;
        this.update_in(cx, |ws, window, cx| match answer {
            Ok(Some(secrets)) => ws.open_file(secrets.to_path_buf(), None, window, cx),
            Ok(None) => ask_init(ws, project, window, cx),
            Err(e) => {
                ws.notify(Level::Error, message("Could not open the user secrets: {error}", "error", &e.message), cx)
            }
        })
        .ok();
    })
    .detach();
}

fn ask_init(ws: &mut Workspace, project: PathBuf, window: &mut Window, cx: &mut Context<Workspace>) {
    let name = project.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let weak = cx.weak_entity();
    let prompt = crate::prompt::Prompt {
        title: text("Initialize User Secrets").to_string(),
        body: messages(
            "{project} has no UserSecretsId. dotnet user-secrets init adds one to the project file.",
            &[("project", &name)],
        ),
        input: None,
        choices: vec![
            crate::prompt::Choice::new("Initialize", move |_, window, cx| {
                weak.update(cx, |_, cx| open_secrets(project, true, window, cx)).ok();
            })
            .primary(),
            crate::prompt::Choice::cancel(),
        ],
    };
    ws.overlay().clone().update(cx, |o, cx| o.ask(prompt, window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn commands_follow_the_kind_of_file() {
        let offered = |path: &str| {
            COMMANDS.iter().filter(|c| c.takes(Path::new(path))).map(|c| c.title()).collect::<Vec<_>>().join("|")
        };
        assert_eq!(offered("/p/App.slnx"), "Run dotnet format|Verify dotnet format (No Changes)");
        assert_eq!(offered("/p/App.tt"), "Run T4 Template");
        assert_eq!(offered("/p/App.cs"), "");
        assert!(offered("/p/App.csproj").starts_with("Run dotnet format|"));
        assert!(offered("/p/App.fsproj").starts_with("Publish .NET Project\u{2026}|Manage User Secrets|Add Migration"));
    }

    #[test]
    fn publish_options_follow_the_profile_or_the_fields() {
        let fields = Publish {
            configuration: "Release".into(),
            runtime: "linux-x64".into(),
            output: " out ".into(),
            ..Default::default()
        };
        let all = ["--configuration", "Release", "--runtime", "linux-x64", "--output", "out", "--no-self-contained"];
        assert_eq!(publish_options(None, &fields), all);
        let portable = Publish { self_contained: true, ..Default::default() };
        assert!(publish_options(None, &portable).is_empty(), "self-contained needs a runtime");
        let profile = PublishProfile { name: "a;b%".into(), configuration: "Debug".into(), ..Default::default() };
        assert_eq!(
            publish_options(Some(&profile), &fields),
            ["-p:PublishProfile=a%3Bb%25", "--configuration", "Debug"]
        );
    }

    #[test]
    fn t4_writes_next_to_the_template_with_the_directives_extension() {
        let at = |source: &str| t4_output(Path::new("/p/Model.tt"), source);
        assert_eq!(at("<#@ output extension=\".gen.cs\" #>"), Path::new("/p/Model.gen.cs"));
        assert_eq!(at("<#@ template #>\n<#@ Output Extension='sql' encoding=\"utf-8\" #>"), Path::new("/p/Model.sql"));
        assert_eq!(at("text"), Path::new("/p/Model.txt"));
    }

    #[test]
    fn migration_names_are_identifiers() {
        assert!(["Init", "_a1", "Änderung"].iter().all(|n| valid_migration(n)));
        assert!(["", "1a", "a b", "a-b"].iter().all(|n| !valid_migration(n)));
        assert_eq!(Command::UpdateDatabase.ef_args(""), ["database", "update"]);
        assert_eq!(Command::UpdateDatabase.ef_args("0"), ["database", "update", "0"]);
    }
}
