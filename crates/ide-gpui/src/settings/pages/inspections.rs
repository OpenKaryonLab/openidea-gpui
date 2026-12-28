//! Editor › Inspections (web: `InspectionsBody.tsx`, `inspectionsModel.ts`): the profile in effect, its copies, import
//! and export, and the inspections it turns on and off. All of it is staged in the dialog's [`Draft`] until Apply.

use crate::inspections::{self, BUILTINS, Profile};
use crate::locale::{message, text as tr};
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use crate::theme::metrics;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::settings::{CustomInspectionProfile, InspectionLevel, InspectionOverride, InspectionSettings};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::BTreeMap;

const LEVELS: &[(InspectionLevel, &str)] = &[
    (InspectionLevel::Error, "Error"),
    (InspectionLevel::Warning, "Warning"),
    (InspectionLevel::WeakWarning, "Weak Warning"),
    (InspectionLevel::ServerProblem, "Server Problem"),
    (InspectionLevel::Typo, "Typo"),
    (InspectionLevel::None, "No highlighting"),
];

pub(super) fn page() -> PageSpec {
    PageSpec::new("editor.inspections", groups::EDITOR, "Inspections")
        .order(40)
        .keywords(&["inspection profile", "severity", "squiggle", "highlighting level", "lint"])
        .section(Section::plain(vec![Opt::custom(
            "Inspection profile",
            &[
                "disable inspection",
                "language server",
                "duplicate profile",
                "delete profile",
                "export profile",
                "import profile",
                "profile description",
                "reset to empty",
            ],
            |draft, _, window, cx| {
                let draft = draft.clone();
                window
                    .use_keyed_state("settings-inspections", cx, |window, cx| InspectionsView::new(draft, window, cx))
                    .into_any_element()
            },
        )]))
}

/// TOML has no null: unset fields are left out.
fn without_nulls(value: Json) -> Json {
    match value {
        Json::Object(map) => {
            Json::Object(map.into_iter().filter(|(_, v)| !v.is_null()).map(|(k, v)| (k, without_nulls(v))).collect())
        }
        other => other,
    }
}

/// The parts of the inspection settings and the layer each is kept in.
const PARTS: [(&str, PageScope); 7] = [
    ("profile", PageScope::Project),
    ("default", PageScope::Global),
    ("project", PageScope::Project),
    ("defaultDescription", PageScope::Global),
    ("projectDescription", PageScope::Project),
    ("ideProfiles", PageScope::Global),
    ("projectProfiles", PageScope::Project),
];

fn load(draft: &Draft) -> InspectionSettings {
    let mut settings = InspectionSettings::default();
    for (part, scope) in PARTS {
        // A part no file spells right keeps its default, and does not take the others with it.
        let mut value = serde_json::to_value(&settings).unwrap_or_default();
        value[part] = draft.get(&format!("inspections.{part}"), scope);
        if let Ok(read) = serde_json::from_value(value) {
            settings = read;
        }
    }
    settings
}

fn store(draft: &mut Draft, settings: &InspectionSettings, cx: &mut Context<Draft>) {
    let before = serde_json::to_value(load(draft)).unwrap_or_default();
    let after = serde_json::to_value(settings).unwrap_or_default();
    for (part, scope) in PARTS.into_iter().filter(|(part, _)| before[*part] != after[*part]) {
        draft.set(&format!("inspections.{part}"), without_nulls(after[part].clone()), scope, cx);
    }
}

/// The profile in effect: `default`, `project`, or a copy as `ide:<key>` / `project:<key>`. One that is gone reads as
/// Default.
fn current(s: &InspectionSettings, has_project: bool) -> String {
    let there = profiles(s, has_project).into_iter().any(|(id, _)| id == s.profile);
    if there { s.profile.clone() } else { "default".into() }
}

/// The profiles to choose from, by id and name: the project's first, then the IDE's.
fn profiles(s: &InspectionSettings, has_project: bool) -> Vec<(String, String)> {
    let copies = |level: &str, map: &BTreeMap<String, CustomInspectionProfile>| {
        let mut copies: Vec<_> = map.iter().map(|(key, p)| (format!("{level}:{key}"), name_of(key, p))).collect();
        copies.sort_by_key(|(_, name)| name.to_lowercase());
        copies
    };
    let mut out = Vec::new();
    if has_project {
        out.push(("project".to_owned(), "Project Default".to_owned()));
        out.extend(copies("project", &s.project_profiles));
    }
    out.push(("default".to_owned(), "Default".to_owned()));
    out.extend(copies("ide", &s.ide_profiles));
    out
}

fn name_of(key: &str, profile: &CustomInspectionProfile) -> String {
    let name = profile.name.trim();
    if name.is_empty() { key.to_owned() } else { name.to_owned() }
}

fn label_of(s: &InspectionSettings, id: &str) -> String {
    profiles(s, true).into_iter().find(|(own, _)| own == id).map_or_else(|| id.to_owned(), |(_, name)| name)
}

fn custom<'a>(s: &'a mut InspectionSettings, id: &str) -> Option<&'a mut CustomInspectionProfile> {
    match id.split_once(':')? {
        ("ide", key) => s.ide_profiles.get_mut(key),
        ("project", key) => s.project_profiles.get_mut(key),
        _ => None,
    }
}

fn overrides<'a>(s: &'a mut InspectionSettings, id: &str) -> Option<&'a mut Profile> {
    match id {
        "default" => Some(&mut s.default),
        "project" => Some(&mut s.project),
        _ => custom(s, id).map(|p| &mut p.overrides),
    }
}

fn description<'a>(s: &'a mut InspectionSettings, id: &str) -> Option<&'a mut String> {
    match id {
        "default" => Some(&mut s.default_description),
        "project" => Some(&mut s.project_description),
        _ => custom(s, id).map(|p| &mut p.description),
    }
}

/// `name`, numbered when a profile of the level has it.
fn free_name(s: &InspectionSettings, level: &str, name: &str) -> String {
    let own = |id: &str| id == level || id.starts_with(&format!("{level}:")) || (level == "ide" && id == "default");
    let taken: Vec<String> = profiles(s, true).into_iter().filter(|(id, _)| own(id)).map(|(_, name)| name).collect();
    let numbered = (2..).map(|i| format!("{name} {i}"));
    std::iter::once(name.to_owned()).chain(numbered).find(|n| !taken.contains(n)).unwrap_or_default()
}

/// Adds a profile at `level` (`ide`, `project`) and selects it.
fn add(s: &mut InspectionSettings, level: &str, mut profile: CustomInspectionProfile) {
    profile.name = free_name(s, level, profile.name.trim());
    let mut slug = String::new();
    for c in profile.name.to_lowercase().chars() {
        match c {
            c if c.is_ascii_alphanumeric() => slug.push(c),
            _ if slug.ends_with('-') || slug.is_empty() => {}
            _ => slug.push('-'),
        }
    }
    let slug = Some(slug.trim_end_matches('-')).filter(|s| !s.is_empty()).unwrap_or("profile").to_owned();
    let map = if level == "project" { &mut s.project_profiles } else { &mut s.ide_profiles };
    let numbered = (2..).map(|i| format!("{slug}-{i}"));
    let key = std::iter::once(slug.clone()).chain(numbered).find(|k| !map.contains_key(k)).unwrap_or(slug);
    s.profile = format!("{level}:{key}");
    map.insert(key, profile);
}

fn level_of(id: &str) -> &'static str {
    if id.starts_with("project") { "project" } else { "ide" }
}

fn duplicate(s: &mut InspectionSettings, id: &str) {
    copy_to(s, id, level_of(id));
}

/// Copies the profile; one that goes to the other level keeps its name there when that is free.
fn copy_to(s: &mut InspectionSettings, id: &str, level: &str) {
    let label = label_of(s, id);
    let name = if level == level_of(id) || !id.contains(':') { format!("{label} copy") } else { label };
    let copy = CustomInspectionProfile {
        name,
        description: description(s, id).cloned().unwrap_or_default(),
        overrides: overrides(s, id).cloned().unwrap_or_default(),
    };
    add(s, level, copy);
}

/// Deletes a copy; the default of its level takes its place.
fn delete(s: &mut InspectionSettings, id: &str) {
    match id.split_once(':') {
        Some(("project", key)) => {
            s.project_profiles.remove(key);
            s.profile = "project".into();
        }
        Some((_, key)) => {
            s.ide_profiles.remove(key);
            s.profile = "default".into();
        }
        None => {}
    }
}

/// The overrides under which no inspection runs: those that are on by default are turned off, `listed` and the ones
/// `profile` knows; one that is off by default stays unset. A structural search is the profile's own and is kept.
fn emptied(listed: &[Row], profile: &Profile) -> Profile {
    let ids = listed.iter().map(|r| r.id.as_str()).chain(profile.keys().map(String::as_str));
    let mut out = Profile::new();
    for id in ids.filter(|id| inspections::enabled_by_default(id)) {
        let structural = profile.get(id).and_then(|o| o.structural.clone());
        out.insert(id.to_owned(), InspectionOverride { enabled: Some(false), structural, ..Default::default() });
    }
    out
}

const FORMAT: &str = "openidea.inspection-profile";

/// A profile as Export Profile writes it.
#[derive(Serialize, Deserialize)]
struct ProfileFile {
    format: String,
    version: Json,
    #[serde(default)]
    name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overrides: Option<Json>,
}

fn exported(s: &mut InspectionSettings, id: &str) -> String {
    let file = ProfileFile {
        format: FORMAT.into(),
        version: 1.into(),
        name: label_of(s, id),
        description: description(s, id).map(|d| d.trim().to_owned()).unwrap_or_default(),
        overrides: Some(without_nulls(serde_json::to_value(overrides(s, id)).unwrap_or_default())),
    };
    serde_json::to_string_pretty(&file).unwrap_or_default() + "\n"
}

fn imported(text: &str) -> Result<CustomInspectionProfile, String> {
    let json: Json = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|_| tr("The file is not valid JSON.").to_string())?;
    let file = serde_json::from_value::<ProfileFile>(json).ok().filter(|f| f.format == FORMAT);
    let file = file.ok_or_else(|| tr("The file is not a KaryoForge inspection profile.").to_string())?;
    if file.version != 1 {
        let version = file.version.to_string();
        return Err(message("Unsupported inspection profile version {version}.", "version", &version));
    }
    if file.name.trim().is_empty() {
        return Err(tr("The profile has no name.").to_string());
    }
    let Some(Json::Object(overrides)) = file.overrides else {
        return Err(tr("The profile has no inspection overrides.").to_string());
    };
    // An override this version does not understand is left out, as one in the settings is.
    let read = overrides.into_iter().filter_map(|(id, o)| Some((id, serde_json::from_value(o).ok()?))).collect();
    let (name, description) = (file.name.trim().to_owned(), file.description.trim().to_owned());
    Ok(CustomInspectionProfile { name, description, overrides: read })
}

struct Row {
    id: String,
    name: String,
    group: String,
}

/// Inspections to list: the checks the IDE runs, the project's language servers, and any the profile already mentions.
fn rows(draft: &Draft, profile: &Profile) -> Vec<Row> {
    let row = |id: String, name: &str, group: &str| Row { id, name: name.to_owned(), group: group.to_owned() };
    let mut rows: Vec<Row> = BUILTINS.iter().map(|b| row(b.id.to_owned(), b.name, b.group)).collect();
    let backend = draft.backend();
    let mut servers: Vec<String> = backend
        .host
        .project(&backend.window)
        .map(|p| p.lsp.servers().into_iter().map(|s| s.name).collect())
        .unwrap_or_default();
    servers.extend(profile.keys().filter_map(|k| k.strip_prefix("lsp:").map(str::to_owned)));
    servers.sort();
    servers.dedup();
    rows.extend(servers.iter().map(|server| row(format!("lsp:{server}"), server, "Language servers")));
    for (id, item) in profile {
        if item.structural.is_some()
            && let Some(name) = id.strip_prefix("structural:")
        {
            rows.push(row(id.clone(), name, "Structural search"));
        }
    }
    rows
}

/// The level an inspection is shown at; `None`: as reported.
fn level(profile: &Profile, id: &str) -> Option<InspectionLevel> {
    let builtin = || BUILTINS.iter().find(|b| b.id == id).and_then(|b| b.level);
    let own = profile.get(id).and_then(|o| o.severity).or_else(builtin);
    // A code of a language server takes the server's.
    own.or_else(|| level(profile, id.rsplit_once(':').map(|(server, _)| server).filter(|s| s.contains(':'))?))
}

fn level_name(level: Option<InspectionLevel>) -> &'static str {
    level.and_then(|l| LEVELS.iter().find(|(v, _)| *v == l)).map_or("As reported", |(_, name)| name)
}

pub struct InspectionsView {
    draft: Entity<Draft>,
    name: Entity<InputState>,
    description: Entity<InputState>,
    /// The profile the two fields show.
    shown: String,
    /// `Some(None)`: those as reported.
    severity: Option<Option<InspectionLevel>>,
    group: Option<String>,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

impl InspectionsView {
    fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Name")));
        let description = cx.new(|cx| InputState::new(window, cx).placeholder(tr("Profile description")));
        let subs = vec![
            cx.observe_in(&draft, window, |this, _, window, cx| {
                this.sync(window, cx);
                cx.notify();
            }),
            cx.subscribe(&name, |this, input, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    let name = input.read(cx).value().trim().to_owned();
                    this.rename(name, cx);
                }
            }),
            cx.subscribe(&description, |this, input, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    let text = input.read(cx).value().to_string();
                    this.edit(cx, |s, id| {
                        if let Some(own) = self::description(s, id) {
                            *own = text;
                        }
                    });
                }
            }),
        ];
        let (shown, severity) = (String::new(), None);
        let mut view = Self { draft, name, description, shown, severity, group: None, error: None, _subs: subs };
        view.sync(window, cx);
        view
    }

    fn state(&self, cx: &App) -> (InspectionSettings, String) {
        let draft = self.draft.read(cx);
        let settings = load(draft);
        let id = current(&settings, draft.has_project());
        (settings, id)
    }

    /// The fields follow the profile, and a Reset of the dialog.
    fn sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (mut settings, id) = self.state(cx);
        let name = label_of(&settings, &id);
        let text = description(&mut settings, &id).cloned().unwrap_or_default();
        let switched = self.shown != id;
        let typed = self.name.read(cx).value().trim().to_owned();
        // A name being typed that is empty or taken is not in the settings.
        if switched || (self.error.is_none() && typed != name) {
            self.name.update(cx, |s, cx| s.set_value(name, window, cx));
            self.error = None;
        }
        if self.description.read(cx).value() != text.as_str() {
            self.description.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        self.shown = id;
    }

    /// Changes the staged settings; `change` gets the id of the profile in effect.
    fn edit(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut InspectionSettings, &str)) {
        let (mut settings, id) = self.state(cx);
        change(&mut settings, &id);
        self.draft.update(cx, |d, cx| store(d, &settings, cx));
    }

    fn rename(&mut self, name: String, cx: &mut Context<Self>) {
        let (mut settings, id) = self.state(cx);
        if id != self.shown || label_of(&settings, &id) == name {
            self.error = None;
            return cx.notify();
        }
        let Some(own) = custom(&mut settings, &id) else { return };
        own.name = String::new();
        self.error = if name.is_empty() {
            Some(tr("Profile name cannot be empty").to_string())
        } else if free_name(&settings, level_of(&id), &name) != name {
            Some(message("A profile named '{name}' already exists.", "name", &name))
        } else {
            None
        };
        if self.error.is_none() {
            self.edit(cx, |s, id| {
                if let Some(own) = custom(s, id) {
                    own.name = name;
                }
            });
        }
        cx.notify();
    }

    fn change(&mut self, id: &str, cx: &mut Context<Self>, change: impl FnOnce(&mut InspectionOverride)) {
        self.edit(cx, |s, profile| {
            let Some(profile) = overrides(s, profile) else { return };
            let entry = profile.entry(id.to_owned()).or_default();
            change(entry);
            if entry.enabled == Some(inspections::enabled_by_default(id)) {
                entry.enabled = None;
            }
            // An override left empty goes away.
            if *entry == InspectionOverride::default() {
                profile.remove(id);
            }
        });
    }

    fn import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let asked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("Import Inspection Profile")),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = asked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let read = cx.background_spawn(async move { std::fs::read_to_string(path) }).await;
            this.update_in(cx, |this, window, cx| {
                match read.map_err(|e| e.to_string()).and_then(|text| imported(&text)) {
                    Ok(profile) => this.add_imported(profile, window, cx),
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// An imported profile is one of the IDE's; asks what becomes of one with its name.
    fn add_imported(&mut self, profile: CustomInspectionProfile, window: &mut Window, cx: &mut Context<Self>) {
        let (settings, _) = self.state(cx);
        let same = settings.ide_profiles.iter().find(|(key, p)| name_of(key, p) == profile.name);
        let Some(key) = same.map(|(key, _)| key.clone()) else {
            return self.edit(cx, |s, _| add(s, "ide", profile));
        };
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let button = |id: &'static str, label: &str, overwrite: bool| {
                let (view, profile, key) = (view.clone(), profile.clone(), key.clone());
                Button::new(id).debug_selector(move || id.into()).label(tr(label)).small().on_click(
                    move |_, window, cx| {
                        let (profile, key) = (profile.clone(), key.clone());
                        view.update(cx, |view, cx| {
                            view.edit(cx, |s, _| {
                                if overwrite {
                                    s.profile = format!("ide:{key}");
                                    s.ide_profiles.insert(key, profile);
                                } else {
                                    add(s, "ide", profile);
                                }
                            })
                        });
                        window.close_dialog(cx);
                    },
                )
            };
            alert
                .title(tr("Import Inspection Profile"))
                .description(message("A profile named '{name}' already exists.", "name", &profile.name))
                .footer(
                    DialogFooter::new()
                        .child(button("profile-overwrite", "Overwrite", true))
                        .child(button("profile-keep-both", "Keep Both", false).primary()),
                )
                // Escape imports nothing.
                .on_ok(|_, _, _| true)
        });
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (mut settings, id) = self.state(cx);
        let name = label_of(&settings, &id).replace(['/', '\\', ':', '*', '?', '"', '<', '>', '|'], "_");
        let text = exported(&mut settings, &id);
        let dir = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_else(std::env::temp_dir);
        let asked = cx.prompt_for_new_path(&dir, Some(&format!("{name}.json")));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = asked.await else { return };
            let written = cx.background_spawn(async move { std::fs::write(path, text) }).await;
            this.update(cx, |this, cx| {
                this.error =
                    written.err().map(|e| message("Cannot export the inspection profile: {e}", "e", &e.to_string()));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn ask_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (settings, id) = self.state(cx);
        let label = label_of(&settings, &id);
        let view = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (view, id) = (view.clone(), id.clone());
            alert
                .title(tr("Delete Profile"))
                .description(message("Delete inspection profile '{name}'?", "name", &label))
                .ok_text(tr("Delete"))
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .cancel_text(tr("Cancel"))
                .on_ok(move |_, _, cx| {
                    view.update(cx, |view, cx| view.edit(cx, |s, _| delete(s, &id)));
                    true
                })
        });
    }

    fn header(&self, settings: &InspectionSettings, id: &str, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        let choices = profiles(settings, self.draft.read(cx).has_project());
        let shown = |id: &str, label: &str| {
            if id.contains(':') { SharedString::from(label.to_owned()) } else { tr(label) }
        };
        let label = shown(id, &label_of(settings, id));
        let choose = {
            let (view, id) = (view.clone(), id.to_owned());
            Button::new("inspection-profile")
                .debug_selector(|| "inspection-profile".into())
                .label(label)
                .small()
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for (own, label) in &choices {
                        let (view, chosen) = (view.clone(), own.clone());
                        let item = PopupMenuItem::new(shown(own, label)).checked(*own == id);
                        menu = menu.item(item.on_click(move |_, _, cx| {
                            let chosen = chosen.clone();
                            view.update(cx, |view, cx| view.edit(cx, |s, _| s.profile = chosen));
                        }));
                    }
                    menu
                })
        };
        let copy = id.contains(':');
        let has_project = self.draft.read(cx).has_project();
        let project_level = level_of(id) == "project";
        let actions = Button::new("inspection-profile-actions")
            .debug_selector(|| "inspection-profile-actions".into())
            .child(crate::icons::icon("settings", metrics::ICON, cx))
            .tooltip(tr("Profile actions"))
            .small()
            .ghost()
            .dropdown_menu(move |menu, _, _| {
                let item = |label: &str, run: fn(&mut Self, &mut Window, &mut Context<Self>)| {
                    let view = view.clone();
                    PopupMenuItem::new(tr(label))
                        .on_click(move |_, window, cx| view.update(cx, |view, cx| run(view, window, cx)))
                };
                let to_ide = item("Copy to IDE", |view, _, cx| view.edit(cx, |s, id| copy_to(s, id, "ide")));
                let to_project =
                    item("Copy to Project", |view, _, cx| view.edit(cx, |s, id| copy_to(s, id, "project")));
                menu.item(item("Duplicate", |view, _, cx| view.edit(cx, duplicate)))
                    .item(if project_level { to_ide } else { to_project.disabled(!has_project) })
                    .item(item("Delete\u{2026}", Self::ask_delete).disabled(!copy))
                    .separator()
                    .item(item("Import Profile\u{2026}", Self::import))
                    .item(item("Export Profile\u{2026}", Self::export))
                    .separator()
                    .item(item("Restore Defaults", |view, _, cx| {
                        view.edit(cx, |s, id| {
                            overrides(s, id).into_iter().for_each(|o| o.retain(|_, o| o.structural.is_some()));
                        })
                    }))
                    .item(item("Reset to Empty", |view, _, cx| {
                        let (mut settings, id) = view.state(cx);
                        let own = overrides(&mut settings, &id).cloned().unwrap_or_default();
                        let empty = emptied(&rows(view.draft.read(cx), &own), &own);
                        view.edit(cx, |s, id| {
                            if let Some(own) = overrides(s, id) {
                                *own = empty;
                            }
                        })
                    }))
            });
        let muted = cx.theme().muted_foreground;
        let hint = "Default and its copies are kept with the IDE, Project Default and its copies with the project.";
        let line = || div().flex().items_center().gap_2().w_full().min_w_0();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(line().child(choose).child(actions))
            .child(div().text_size(metrics::fs_small()).text_color(muted).child(tr(hint)))
            .when(copy, |d| d.child(line().child(Input::new(&self.name).small())))
            .child(line().child(Input::new(&self.description).small()))
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "inspection-error".into()).text_color(cx.theme().danger).child(e))
            })
    }

    fn filters(&self, groups: Vec<String>, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        let severities: Vec<(Option<Option<InspectionLevel>>, &str)> = std::iter::once((None, "All severities"))
            .chain(LEVELS.iter().map(|(level, name)| (Some(Some(*level)), *name)))
            .chain([(Some(None), "As reported")])
            .collect();
        let now = severities.iter().find(|(s, _)| *s == self.severity).map_or("All severities", |(_, name)| name);
        let severity = {
            let (view, chosen) = (view.clone(), self.severity);
            Button::new("inspection-severity-filter")
                .debug_selector(|| "inspection-severity-filter".into())
                .label(tr(now))
                .tooltip(tr("Severity filter"))
                .small()
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for (severity, name) in severities.clone() {
                        let view = view.clone();
                        let item = PopupMenuItem::new(tr(name)).checked(severity == chosen);
                        menu = menu.item(item.on_click(move |_, _, cx| {
                            view.update(cx, |view, cx| {
                                view.severity = severity;
                                cx.notify();
                            })
                        }));
                    }
                    menu
                })
        };
        let group = {
            let chosen = self.group.clone();
            Button::new("inspection-group-filter")
                .label(tr(chosen.as_deref().unwrap_or("All groups")))
                .tooltip(tr("Group filter"))
                .small()
                .dropdown_caret(true)
                .dropdown_menu(move |mut menu, _, _| {
                    for group in std::iter::once(None).chain(groups.iter().cloned().map(Some)) {
                        let view = view.clone();
                        let item = PopupMenuItem::new(tr(group.as_deref().unwrap_or("All groups")));
                        menu = menu.item(item.checked(group == chosen).on_click(move |_, _, cx| {
                            let group = group.clone();
                            view.update(cx, |view, cx| {
                                view.group = group;
                                cx.notify();
                            })
                        }));
                    }
                    menu
                })
        };
        div().flex().flex_wrap().gap_2().child(severity).child(group)
    }

    fn row(&self, i: usize, row: Row, profile: &Profile, cx: &mut Context<Self>) -> Stateful<Div> {
        let Row { id, name, .. } = row;
        let enabled = profile.get(&id).and_then(|o| o.enabled).unwrap_or_else(|| inspections::enabled_by_default(&id));
        let toggle = {
            let id = id.clone();
            cx.listener(move |this, checked: &bool, _, cx| {
                let checked = *checked;
                this.change(&id, cx, |o| o.enabled = Some(checked));
            })
        };
        let menu = {
            let (view, id) = (cx.entity(), id.clone());
            move |mut menu: gpui_kit::component::menu::PopupMenu, _: &mut Window, _: &mut Context<_>| {
                for (value, label) in LEVELS {
                    let (view, id, value) = (view.clone(), id.clone(), *value);
                    menu = menu.item(PopupMenuItem::new(tr(label)).on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| view.change(&id, cx, |o| o.severity = Some(value)));
                    }));
                }
                menu
            }
        };
        let name = if id.starts_with("builtin:") { tr(&name).to_string() } else { name };
        let selector = format!("inspection-{id}");
        div()
            .id(("inspection-row", i))
            .debug_selector(move || selector.clone())
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .child(Checkbox::new(("inspection-on", i)).checked(enabled).on_click(toggle))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(
                Button::new(("inspection-level", i))
                    .label(tr(level_name(level(profile, &id))))
                    .small()
                    .ghost()
                    .dropdown_caret(true)
                    .dropdown_menu(menu),
            )
    }
}

impl Render for InspectionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (mut settings, id) = self.state(cx);
        let profile = overrides(&mut settings, &id).cloned().unwrap_or_default();
        let mut rows = rows(self.draft.read(cx), &profile);
        let mut groups: Vec<String> = Vec::new();
        for row in &rows {
            if !groups.contains(&row.group) {
                groups.push(row.group.clone());
            }
        }
        // A group that is gone no longer hides the others.
        self.group = self.group.take().filter(|g| groups.contains(g));
        rows.retain(|r| self.group.as_ref().is_none_or(|g| *g == r.group));
        rows.retain(|r| self.severity.is_none_or(|s| s == level(&profile, &r.id)));

        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);
        let mut list = div().flex().flex_col().w_full().border_1().border_color(border).rounded(px(6.));
        if rows.is_empty() {
            list = list.child(div().p_2().text_color(muted).child(tr("Nothing to show")));
        }
        let mut group = String::new();
        for (i, row) in rows.into_iter().enumerate() {
            if row.group != group {
                group = row.group.clone();
                let title = div().px_2().pt_2().pb_1().text_size(metrics::fs_small()).text_color(muted);
                list = list.child(title.child(tr(&group)));
            }
            list = list.child(self.row(i, row, &profile, cx));
        }
        let header = self.header(&settings, &id, cx);
        div().flex().flex_col().w_full().gap_2().child(header).child(self.filters(groups, cx)).child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::prelude::v1::test;

    fn strict() -> CustomInspectionProfile {
        let error = InspectionOverride { severity: Some(InspectionLevel::Error), ..Default::default() };
        CustomInspectionProfile {
            name: "Strict".into(),
            description: "Team rules".into(),
            overrides: BTreeMap::from([("lsp:ruff".to_owned(), error)]),
        }
    }

    #[test]
    fn an_exported_profile_is_imported_as_it_was() {
        let mut s = InspectionSettings::default();
        add(&mut s, "ide", strict());
        assert_eq!(s.profile, "ide:strict");
        let text = exported(&mut s, "ide:strict");
        let expected = json!({
            "format": "openidea.inspection-profile", "version": 1, "name": "Strict", "description": "Team rules",
            "overrides": { "lsp:ruff": { "severity": "error" } },
        });
        assert_eq!(serde_json::from_str::<Json>(&text).unwrap(), expected);
        assert_eq!(imported(&format!("\u{feff}{text}")).unwrap(), strict());

        // An override of a later version does not keep the others out.
        let more = text.replace("\"overrides\": {", "\"overrides\": { \"x\": { \"severity\": \"loud\" },");
        assert_eq!(imported(&more).unwrap(), strict());
    }

    #[test]
    fn a_file_that_is_no_profile_says_why() {
        for (text, why) in [
            ("{", "The file is not valid JSON."),
            ("[]", "The file is not a KaryoForge inspection profile."),
            (r#"{"format":"x","version":1}"#, "The file is not a KaryoForge inspection profile."),
            (r#"{"format":"openidea.inspection-profile","version":2}"#, "Unsupported inspection profile version 2."),
            (r#"{"format":"openidea.inspection-profile","version":1,"name":" "}"#, "The profile has no name."),
            (
                r#"{"format":"openidea.inspection-profile","version":1,"name":"a","overrides":[]}"#,
                "The profile has no inspection overrides.",
            ),
        ] {
            assert_eq!(imported(text).unwrap_err(), why, "{text}");
        }
    }

    #[test]
    fn copies_have_names_and_keys_of_their_own() {
        let mut s = InspectionSettings { default_description: "D".into(), ..Default::default() };
        duplicate(&mut s, "default");
        duplicate(&mut s, "default");
        assert_eq!(s.profile, "ide:default-copy-2");
        assert_eq!(s.ide_profiles["default-copy-2"].name, "Default copy 2");
        assert_eq!(s.ide_profiles["default-copy-2"].description, "D");
        duplicate(&mut s, "project");
        assert_eq!(s.project_profiles["project-default-copy"].name, "Project Default copy");
        let ids: Vec<String> = profiles(&s, false).into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, ["default", "ide:default-copy", "ide:default-copy-2"]);
        // Without the project, its profile is not in effect.
        assert_eq!(
            (current(&s, true).as_str(), current(&s, false).as_str()),
            ("project:project-default-copy", "default")
        );
        copy_to(&mut s, "ide:default-copy", "project");
        assert_eq!(s.project_profiles["default-copy"].name, "Default copy");
        delete(&mut s, "project:project-default-copy");
        delete(&mut s, "project:default-copy");
        assert_eq!((s.profile.as_str(), s.project_profiles.len()), ("project", 0));
        // A built-in name is never taken twice.
        add(&mut s, "ide", CustomInspectionProfile { name: "Default".into(), ..Default::default() });
        assert_eq!(label_of(&s, &s.profile), "Default 2");
    }

    #[test]
    fn an_empty_profile_runs_nothing() {
        let own = Profile::from([(
            "lsp:ruff:F401".to_owned(),
            InspectionOverride { enabled: Some(true), ..Default::default() },
        )]);
        let listed: Vec<Row> =
            BUILTINS.iter().map(|b| Row { id: b.id.into(), name: b.name.into(), group: b.group.into() }).collect();
        let empty = emptied(&listed, &own);
        assert_eq!(empty["lsp:ruff:F401"].enabled, Some(false));
        for b in BUILTINS {
            assert!(!inspections::is_on(&empty, b.producer), "{}", b.id);
            // One that is off by default needs no override.
            assert_eq!(empty.contains_key(b.id), b.enabled, "{}", b.id);
        }
    }

    #[test]
    fn a_code_is_shown_at_the_level_of_its_server() {
        let profile = strict().overrides;
        assert_eq!(level(&profile, "lsp:ruff"), Some(InspectionLevel::Error));
        assert_eq!(level(&profile, "lsp:ruff:F401"), Some(InspectionLevel::Error));
        assert_eq!(level(&profile, "lsp:gopls"), None);
        assert_eq!(level(&profile, "builtin:spelling"), Some(InspectionLevel::Typo));
    }
}
