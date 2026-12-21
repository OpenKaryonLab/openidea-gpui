//! Plugins (`features/plugins`): the plugin host every window shares, the Plugins page (installed plugins and the
//! marketplace, Install from Disk, Import IntelliJ Theme), plugin commands in Find Action, and plugin themes.

pub mod console;
pub mod content;
pub mod decorations;
pub mod events;
pub mod prompts;
pub mod requests;
pub mod settings;
pub mod status;
pub mod ui;
pub mod view;
pub mod when;
mod window;

use crate::backend::{Backend, BackendEvent, EVERY_WINDOW, Tagged};
use crate::theme::{self, metrics};
use futures::channel::mpsc::UnboundedSender;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use ide_extension::Risk;
use ide_host::Host;
use ide_host::plugins::{
    ActiveTheme, CommandDecl, Consent, InstallPreview, MarketPlugin, PackageFile, PluginEvent, PluginHost, PluginInfo,
    PluginStatus, PluginsSnapshot, ThemeDef, ThemeKind,
};
use ide_plugin::Limits;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

actions!(plugins, [ShowPlugins, RunPluginCommand, InstallPluginFromDisk, ImportIntellijTheme]);

/// The name Find Action dispatches for a plugin command; the command itself is [`choose_command`]'s.
pub const RUN_COMMAND: &str = "plugins::RunPluginCommand";

/// The key of the Plugins tab.
pub const TAB_KEY: &str = "plugins";

const EVENT_FLUSH: Duration = Duration::from_millis(250);
const TICKS_PER_SUPERVISION: u32 = 20;
const STARTUP_FINISHED_DELAY: Duration = Duration::from_millis(1500);
const MARKET_REFRESH: Duration = Duration::from_secs(24 * 60 * 60);

/// Starts the plugin host over `<data>/plugins` for `host`: plugin events reach the window they are for (or
/// every window), plugin languages join the projects, and installed plugins load in the background.
pub fn start_host(data: &Path, host: &Arc<Host>, tx: UnboundedSender<Tagged>) -> IdeResult<Arc<PluginHost>> {
    // Buffer a single notification so installing between the empty check and
    // recv_timeout cannot lose a wake. The sender dies with the plugin host.
    let (wake, changes) = std::sync::mpsc::sync_channel(1);
    let projects = Arc::downgrade(host);
    let sink = move |client: Option<&str>, event: PluginEvent| {
        if matches!(event, PluginEvent::CommandsChanged) {
            let _ = wake.try_send(());
        }
        if matches!(event, PluginEvent::LanguagesChanged)
            && let Some(projects) = projects.upgrade()
        {
            projects.plugin_languages_changed();
        }
        let label: Arc<str> = client.unwrap_or(EVERY_WINDOW).into();
        tx.unbounded_send((label, BackendEvent::Plugin(Box::new(event)))).ok();
    };
    let plugins = Arc::new(PluginHost::new(data.join("plugins"), Arc::new(sink), Limits::default())?);
    host.set_plugin_host(&plugins);
    host.languages.attach_plugins(plugins.language_store().clone());
    ide_language::set_external_syntax(Some(plugins.syntax_provider()));
    ide_run::set_external_detection(Some(plugins.run_detection()));
    ide_run::java_agent::set_java_agent_source(Some(plugins.java_agents()));
    plugins.set_workspace(Some(Arc::new(ide_host::plugins::HostWorkspace(Arc::downgrade(host)))));
    plugins.set_default_market_url(Some(ide_host::plugins::OFFICIAL_MARKET_INDEX.into()));
    plugins.set_downloads(host.global_settings.effective().tool_downloads);
    plugins.use_credential_store();
    ide_host::plugins::set_editor_providers(Some(&plugins));
    let trust = Arc::downgrade(host);
    plugins.set_project_policy(Arc::new(move |root| {
        trust.upgrade().is_some_and(|h| h.trust.trusted(root).unwrap_or(false))
    }));
    let loader = Arc::downgrade(&plugins);
    std::thread::Builder::new()
        .name("plugin-load".into())
        .spawn(move || {
            let Some(host) = loader.upgrade() else { return };
            host.load_all();
            drop(host);
            std::thread::sleep(STARTUP_FINISHED_DELAY);
            let Some(host) = loader.upgrade() else { return };
            host.startup_finished();
            host.warm_component_cache();
            drop(host);
            let mut market_due = std::time::Instant::now() + Duration::from_secs(60);
            let mut ticks = 0;
            loop {
                let Some(host) = loader.upgrade() else { return };
                let loaded = host.has_plugins();
                drop(host);
                if loaded {
                    std::thread::sleep(EVENT_FLUSH);
                } else {
                    ticks = 0;
                    match changes.recv_timeout(market_due.saturating_duration_since(std::time::Instant::now())) {
                        Ok(()) => continue,
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                let Some(host) = loader.upgrade() else { return };
                if loaded {
                    ticks += 1;
                    if ticks == TICKS_PER_SUPERVISION {
                        host.tick(); // Includes flush_events.
                        ticks = 0;
                    } else {
                        host.flush_events();
                    }
                }
                if std::time::Instant::now() >= market_due {
                    market_due = std::time::Instant::now() + MARKET_REFRESH;
                    if host.market_url().is_some()
                        && let Err(e) = host.refresh_market()
                    {
                        tracing::info!("plugin marketplace: {e}");
                    }
                }
            }
        })
        .map_err(|e| IdeError::internal(e.to_string()))?;
    Ok(plugins)
}

/// A command a live plugin contributes, as Find Action lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginCommand {
    pub plugin: String,
    pub plugin_name: String,
    pub decl: CommandDecl,
}

impl PluginCommand {
    pub fn title(&self) -> String {
        self.decl.title.clone()
    }

    /// What Find Action hands back when it is chosen.
    pub fn args(&self) -> Value {
        serde_json::json!({ "plugin": self.plugin, "command": self.decl.id })
    }
}

/// The commands of the live plugins, and the one Find Action chose last.
#[derive(Default)]
struct Commands {
    list: Vec<PluginCommand>,
    chosen: Option<(String, String)>,
}

impl Global for Commands {}

/// The commands live plugins contribute now.
pub fn commands(cx: &App) -> Vec<PluginCommand> {
    cx.try_global::<Commands>().map(|c| c.list.clone()).unwrap_or_default()
}

/// Reads the plugins' commands and their selected theme again.
pub fn refresh(plugins: &PluginHost, cx: &mut App) {
    let snapshot = plugins.list(None);
    let list = commands_of(&snapshot);
    cx.default_global::<Commands>().list = list;
    ui::set(&snapshot, cx);
    console::refresh(plugins, cx);
    decorations::refresh(plugins, cx);
    apply_theme(snapshot.active_theme.as_ref(), cx);
    theme::set_plugin_schemes(themes_of(&snapshot), cx);
}

/// The themes `snapshot`'s live plugins contribute, in plugin order.
fn themes_of(snapshot: &PluginsSnapshot) -> Vec<theme::PluginTheme> {
    let themes = snapshot.ui.iter().filter(|c| c.point == ide_host::plugins::THEMES);
    themes.filter_map(|c| Some(plugin_theme(&c.plugin_id, serde_json::from_value(c.decl.clone()).ok()?))).collect()
}

fn plugin_theme(plugin: &str, def: ThemeDef) -> theme::PluginTheme {
    theme::PluginTheme {
        reference: theme_ref(plugin, &def.id),
        name: def.name,
        dark: def.kind != ThemeKind::Light,
        tokens: def.tokens,
        background: def.background_image.map(|i| {
            let own = ide_core::settings::BackgroundImageSettings::default();
            ide_core::settings::BackgroundImageSettings {
                path: i.path,
                opacity: i.opacity.unwrap_or(own.opacity),
                fill: i.fill.unwrap_or(own.fill),
                anchor: i.anchor.unwrap_or(own.anchor),
            }
        }),
    }
}

/// The commands of `snapshot`'s live plugins, in plugin order.
pub fn commands_of(snapshot: &PluginsSnapshot) -> Vec<PluginCommand> {
    let names: BTreeMap<&str, &str> = snapshot.plugins.iter().map(|p| (p.id.as_str(), p.name.as_str())).collect();
    snapshot
        .ui
        .iter()
        .filter(|c| c.point == ide_host::plugins::COMMANDS)
        .filter_map(|c| {
            let decl: CommandDecl = serde_json::from_value(c.decl.clone()).ok()?;
            let plugin_name = names.get(c.plugin_id.as_str()).copied().unwrap_or(&c.plugin_id).to_owned();
            Some(PluginCommand { plugin: c.plugin_id.clone(), plugin_name, decl })
        })
        .collect()
}

/// Find Action chose the plugin command `args` (`{plugin, command}`); [`RunPluginCommand`] runs it.
pub fn choose_command(args: Option<Value>, cx: &mut App) {
    let chosen = args.and_then(|a| Some((a["plugin"].as_str()?.to_owned(), a["command"].as_str()?.to_owned())));
    cx.default_global::<Commands>().chosen = chosen;
}

/// The command [`choose_command`] was given, once.
pub fn take_command(cx: &mut App) -> Option<(String, String)> {
    cx.default_global::<Commands>().chosen.take()
}

/// The selected plugin theme becomes the palette's when the appearance setting names it.
pub fn apply_theme(active: Option<&ActiveTheme>, cx: &mut App) {
    theme::set_plugin_theme(active.map(|a| plugin_theme(&a.plugin_id, a.theme.clone())), cx);
}

/// How the appearance setting names a plugin theme.
pub fn theme_ref(plugin: &str, theme: &str) -> String {
    format!("plugin:{plugin}/{theme}")
}

/// The consent an install gives: what it asks for, and of the optional capabilities those already granted or of low risk.
pub fn consent_for(preview: &InstallPreview) -> Consent {
    Consent {
        optional: preview
            .capabilities
            .iter()
            .filter(|c| c.optional && (c.granted || c.risk == Risk::Low))
            .map(|c| c.id.clone())
            .collect(),
        signer_change: preview.signer_changed,
        package: (!preview.digest.is_empty()).then(|| preview.digest.clone()),
    }
}

/// The consent to run an installed plugin as it is; its optional capabilities as in [`consent_for`].
pub fn consent_to_run(plugin: &PluginInfo) -> Consent {
    let optional = plugin.capabilities.iter().filter(|c| c.optional && (c.granted || c.risk == Risk::Low));
    Consent { optional: optional.map(|c| c.id.clone()).collect(), ..Consent::default() }
}

fn asked_lines(capabilities: &[ide_extension::CapabilityInfo]) -> Vec<String> {
    let mut lines = vec!["It asks for:".to_owned()];
    lines.extend(capabilities.iter().map(|c| {
        let optional = match (c.optional, c.granted || c.risk == Risk::Low) {
            (false, _) => "",
            (true, true) => " (optional)",
            (true, false) => " (optional, not granted)",
        };
        format!("\u{2022} {}{optional}: {}", c.id, c.description)
    }));
    lines
}

/// What the question before a waiting plugin runs says.
pub fn run_text(plugin: &PluginInfo) -> String {
    let mut lines = vec![plugin.description.clone()];
    if !plugin.capabilities.is_empty() {
        lines.extend(asked_lines(&plugin.capabilities));
    }
    lines.retain(|l| !l.is_empty());
    lines.join("\n")
}

/// What the install question says about `preview`.
pub fn consent_text(preview: &InstallPreview) -> String {
    let mut lines = Vec::new();
    if !preview.description.is_empty() {
        lines.push(preview.description.clone());
    }
    if let Some(old) = &preview.replaces {
        lines.push(format!("Replaces version {old}."));
    }
    if preview.unsigned {
        lines.push("The package is not signed by a publisher the marketplace trusts.".into());
    }
    if preview.signer_changed {
        lines.push("The package is signed by another key than the installed copy.".into());
    }
    if preview.capabilities.is_empty() {
        lines.push(if preview.has_code { "It asks for no permissions." } else { "It holds no code." }.into());
    } else {
        lines.extend(asked_lines(&preview.capabilities));
    }
    lines.extend(preview.warnings.iter().map(|w| format!("Warning: {w}")));
    lines.join("\n")
}

/// OpenIDEA token ← IntelliJ `ui` keys, first present wins (`intellijTheme.ts`).
const UI_KEYS: &[(&str, &[&str])] = &[
    ("--bg-app", &["Panel.background"]),
    ("--bg-frame", &["MainWindow.background", "MainToolbar.background", "Panel.background"]),
    ("--bg-island", &["ToolWindow.background", "Panel.background"]),
    ("--bg-elev", &["ToolWindow.background", "SidePanel.background"]),
    ("--bg-popup", &["Popup.background", "PopupMenu.background"]),
    ("--bg-floating-toolbar", &["Toolbar.Floating.background"]),
    ("--bg-backdrop", &["Popup.background"]),
    ("--bg-hover", &["List.hoverBackground", "Tree.hoverBackground"]),
    ("--bg-selected", &["List.selectionBackground", "Tree.selectionBackground"]),
    ("--bg-selected-strong", &["List.selectionBackground"]),
    ("--bg-tree-selected", &["Tree.selectionBackground", "List.selectionBackground"]),
    ("--bg-tree-selected-inactive", &["Tree.selectionInactiveBackground", "List.selectionInactiveBackground"]),
    ("--bg-input", &["TextField.background"]),
    ("--bg-field", &["TextField.background"]),
    ("--bg-dialog", &["Dialog.background", "Panel.background"]),
    ("--border", &["Borders.color"]),
    ("--border-popup", &["Popup.borderColor", "Popup.Border.color"]),
    ("--border-strong", &["Component.borderColor", "Borders.ContrastBorderColor"]),
    ("--border-window", &["Borders.ContrastBorderColor", "Component.borderColor"]),
    ("--fg", &["Label.foreground"]),
    ("--fg-emphasis", &["Label.foreground"]),
    ("--fg-strong", &["Label.selectedForeground", "Label.foreground"]),
    ("--fg-secondary", &["Label.infoForeground", "Component.infoForeground"]),
    ("--fg-muted", &["Label.infoForeground", "Component.infoForeground"]),
    ("--fg-subtle", &["Label.disabledForeground"]),
    ("--fg-faint", &["Label.disabledForeground"]),
    ("--accent", &["Button.default.startBackground", "Button.default.background", "Component.focusColor"]),
    ("--fg-on-accent", &["Button.default.foreground"]),
    ("--fg-button-primary", &["Button.default.foreground"]),
    ("--focus-ring-soft", &["Component.focusColor"]),
    ("--link", &["Link.activeForeground", "Hyperlink.linkColor"]),
    ("--link-hover", &["Link.hoverForeground", "Link.activeForeground"]),
    ("--danger", &["Component.errorFocusColor"]),
    ("--warning", &["Component.warningFocusColor"]),
    ("--bg-tooltip", &["ToolTip.background"]),
    ("--fg-tooltip", &["ToolTip.foreground"]),
    ("--border-tooltip", &["ToolTip.borderColor"]),
    ("--bg-button", &["Button.startBackground", "Button.background"]),
    ("--border-button", &["Button.startBorderColor", "Button.borderColor"]),
    ("--bg-checkbox", &["Checkbox.Background.Default"]),
    ("--border-checkbox", &["Checkbox.Border.Default"]),
    ("--bg-tab-selected", &["EditorTabs.underlinedTabBackground", "EditorTabs.selectedBackground"]),
    ("--border-tab-selected", &["EditorTabs.underlinedBorderColor", "EditorTabs.underlineColor"]),
    ("--bg-tab-selected-inactive", &["EditorTabs.inactiveUnderlinedTabBackground"]),
    (
        "--border-tab-selected-inactive",
        &["EditorTabs.inactiveUnderlinedTabBorderColor", "EditorTabs.inactiveUnderlineColor"],
    ),
    ("--bg-tab-hover", &["EditorTabs.hoverBackground"]),
    ("--border-editor-tabs", &["EditorTabs.borderColor"]),
    ("--bg-toolbar-hover", &["ActionButton.hoverBackground"]),
    ("--bg-toolbar-pressed", &["ActionButton.pressedBackground"]),
    ("--bg-stripe-hover", &["ToolWindow.Button.hoverBackground"]),
    ("--bg-stripe-selected", &["ToolWindow.Button.selectedBackground"]),
    ("--scrollbar-thumb", &["ScrollBar.Mac.thumbColor", "ScrollBar.thumbColor"]),
    ("--scrollbar-thumb-hover", &["ScrollBar.Mac.hoverThumbColor", "ScrollBar.hoverThumbColor"]),
    ("--bg-progress-track", &["ProgressBar.trackColor"]),
    ("--bg-counter", &["Counter.background"]),
    ("--fg-counter", &["Counter.foreground"]),
    ("--bg-search-match", &["SearchMatch.startBackground", "SearchMatch.endBackground"]),
    ("--bg-list-match", &["SearchMatch.startBackground", "SearchMatch.endBackground"]),
    ("--fg-completion-match", &["CompletionPopup.matchForeground"]),
    ("--bg-toggle-on", &["ToggleButton.onBackground"]),
    ("--fg-toggle-on", &["ToggleButton.onForeground"]),
    ("--bg-toggle-off", &["ToggleButton.offBackground"]),
    ("--fg-toggle-off", &["ToggleButton.offForeground"]),
    ("--border-toggle", &["ToggleButton.borderColor"]),
    ("--bg-toggle-knob", &["ToggleButton.buttonColor"]),
    ("--bg-feedback-info", &["Banner.infoBackground"]),
    ("--border-feedback-info", &["Banner.infoBorderColor"]),
    ("--bg-feedback-error", &["Banner.errorBackground"]),
    ("--border-feedback-error", &["Banner.errorBorderColor"]),
    ("--bg-feedback-warning", &["Banner.warningBackground"]),
    ("--border-feedback-warning", &["Banner.warningBorderColor"]),
    ("--bg-feedback-success", &["Banner.successBackground"]),
    ("--border-feedback-success", &["Banner.successBorderColor"]),
];

/// `List.selectionBackground`-style keys of a nested `ui` object.
fn flatten(value: &Value, prefix: &str, out: &mut BTreeMap<String, String>) {
    let Some(map) = value.as_object() else { return };
    for (k, v) in map {
        let key = if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") };
        match v {
            Value::String(s) => {
                out.insert(key, s.clone());
            }
            Value::Object(_) => flatten(v, &key, out),
            _ => {}
        }
    }
}

/// An IntelliJ colour (`#rrggbb`, `#rrggbbaa`, or a name from `colors`) as CSS hex.
fn resolve_color(value: &str, named: &BTreeMap<String, String>, depth: u32) -> Option<String> {
    let hex = value.trim().trim_start_matches('#');
    if matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Some(format!("#{}", hex.to_ascii_lowercase()));
    }
    let next = named.get(value)?;
    (depth < 8).then(|| resolve_color(next, named, depth + 1)).flatten()
}

/// A short id of `name` (`My Theme!` → `my-theme`).
pub fn slug(name: &str) -> String {
    let mut out = String::new();
    for c in name.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let out: String = out.trim_matches('-').chars().take(48).collect();
    if out.is_empty() { "imported".into() } else { out }
}

/// An IntelliJ `.theme.json` (comments removed) as an OpenIDEA theme; unmapped keys keep the base's colours.
pub fn convert_intellij_theme(json: &str) -> IdeResult<ThemeDef> {
    let src: Value =
        serde_json::from_str(json).map_err(|e| IdeError::invalid(format!("not an IntelliJ theme: {e}")))?;
    if !src.is_object() {
        return Err(IdeError::invalid("not an IntelliJ theme"));
    }
    let name = src["name"].as_str().unwrap_or("Imported Theme").to_owned();
    let named: BTreeMap<String, String> = src["colors"]
        .as_object()
        .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect())
        .unwrap_or_default();
    let mut ui = BTreeMap::new();
    flatten(&src["ui"], "", &mut ui);
    let lookup = |key: &str| {
        let last = &key[key.rfind('.').map_or(0, |i| i + 1)..];
        ui.get(key).or_else(|| ui.get(&format!("*.{last}"))).and_then(|v| resolve_color(v, &named, 0))
    };
    let tokens = UI_KEYS
        .iter()
        .filter_map(|(token, keys)| keys.iter().find_map(|k| lookup(k)).map(|c| ((*token).to_owned(), c)))
        .collect();
    let dark = src["dark"].as_bool().unwrap_or(true);
    Ok(ThemeDef {
        id: slug(&name),
        name,
        kind: if dark { ThemeKind::Dark } else { ThemeKind::Light },
        tokens,
        background_image: None,
    })
}

fn toml_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// An OpenIDEA theme plugin (`intellij.<name>`) with every theme of an IntelliJ theme plugin or file.
pub fn intellij_theme_package(
    source: &ide_host::plugins::intellij::IntellijThemeSource,
) -> IdeResult<(String, Vec<PackageFile>)> {
    let mut themes: Vec<ThemeDef> = Vec::new();
    for file in &source.themes {
        let mut theme = convert_intellij_theme(&file.theme)?;
        let base = theme.id.clone();
        let mut n = 2;
        while themes.iter().any(|t| t.id == theme.id) {
            theme.id = format!("{}-{n}", &base[..base.len().min(44)]);
            n += 1;
        }
        themes.push(theme);
    }
    if themes.is_empty() {
        return Err(IdeError::invalid("the plugin has no themes"));
    }
    let id = format!("intellij.{}", slug(source.plugin_id.as_deref().unwrap_or(&source.name)));
    let version = source
        .version
        .as_deref()
        .and_then(|v| {
            let nums: Vec<u64> =
                v.trim().trim_start_matches('v').split('.').take(3).map_while(|p| p.parse().ok()).collect();
            (!nums.is_empty())
                .then(|| format!("{}.{}.{}", nums[0], nums.get(1).unwrap_or(&0), nums.get(2).unwrap_or(&0)))
        })
        .unwrap_or_else(|| "1.0.0".into());
    let authors = source.vendor.iter().map(|v| toml_string(v)).collect::<Vec<_>>().join(", ");
    let mut manifest = format!(
        "id = {}\nname = {}\nversion = {}\ndescription = {}\nauthors = [{authors}]\nengines.openidea = \"^1.0\"\n",
        toml_string(&id),
        toml_string(&source.name),
        toml_string(&version),
        toml_string(&format!("{}, imported from an IntelliJ theme plugin.", source.name)),
    );
    let mut files = Vec::new();
    for theme in &themes {
        let path = format!("themes/{}.theme.json", theme.id);
        manifest.push_str(&format!("\n[[contributes.themes]]\npath = {}\n", toml_string(&path)));
        let text = serde_json::to_string_pretty(theme).map_err(|e| IdeError::internal(e.to_string()))? + "\n";
        files.push(PackageFile { path, text });
    }
    files.insert(0, PackageFile { path: "plugin.toml".into(), text: manifest });
    Ok((id, files))
}

/// An imported theme: its plugin, its first theme, and the plugin's name.
pub struct Imported {
    pub plugin: String,
    pub theme: String,
    pub name: String,
}

/// Converts the IntelliJ theme plugin or `.theme.json` at `path` into an OpenIDEA theme plugin and installs it.
pub fn import_intellij_theme(plugins: &PluginHost, path: &Path) -> IdeResult<Imported> {
    let source = ide_host::plugins::intellij::read_source(path)?;
    let (id, files) = intellij_theme_package(&source)?;
    let theme = files
        .iter()
        .find_map(|f| f.path.strip_prefix("themes/")?.strip_suffix(".theme.json"))
        .unwrap_or_default()
        .to_owned();
    let dir = plugins.stage_package(&id, &files)?;
    let info = plugins.install_from_dir(&dir, &Consent::default())?;
    Ok(Imported { plugin: info.id, theme, name: info.name })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageTab {
    Installed,
    Marketplace,
}

pub enum PluginsEvent {
    /// Ask about installing the package at this path, then install it.
    Install(PathBuf),
    /// The installed plugins changed: commands and themes are read again.
    Changed,
    /// Install from Disk… or Import IntelliJ Theme… asks for a path.
    Pick { theme: bool },
    /// Ask whether this plugin, which waits for consent, may run.
    Review(Box<PluginInfo>),
}

impl EventEmitter<PluginsEvent> for PluginsPage {}

/// The Plugins page, in an editor tab.
pub struct PluginsPage {
    backend: Backend,
    pub tab: PageTab,
    pub snapshot: Option<PluginsSnapshot>,
    /// The marketplace listing, or why it could not be read.
    pub market: Option<Result<Vec<MarketPlugin>, String>>,
    pub error: Option<String>,
    /// A change in flight: the plugin it is about.
    pub busy: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
}

impl PluginsPage {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            backend,
            tab: PageTab::Installed,
            snapshot: None,
            market: None,
            error: None,
            busy: None,
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
        };
        this.refresh(cx);
        this
    }

    /// Reads the installed plugins again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else {
            self.error = Some("The plugin host is not running.".into());
            return;
        };
        let task = cx.background_spawn(async move { plugins.list(None) });
        cx.spawn(async move |this, cx| {
            let snapshot = task.await;
            this.update(cx, |this, cx| {
                this.snapshot = Some(snapshot);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn show(&mut self, tab: PageTab, cx: &mut Context<Self>) {
        self.tab = tab;
        if tab == PageTab::Marketplace && self.market.is_none() {
            self.load_market(false, cx);
        }
        cx.notify();
    }

    fn load_market(&mut self, refresh: bool, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        let task = cx.background_spawn(async move { plugins.market_listing(refresh) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.market = Some(result.map_err(|e| e.message));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Runs `work` on the plugin host for plugin `id`, then reads the list again.
    fn change(
        &mut self,
        id: &str,
        work: impl FnOnce(&PluginHost) -> IdeResult<()> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(plugins) = self.backend.plugins() else { return };
        self.busy = Some(id.to_owned());
        self.error = None;
        cx.notify();
        let task = cx.background_spawn(async move { work(&plugins) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                if let Err(e) = result {
                    this.error = Some(e.message);
                }
                this.refresh(cx);
                cx.emit(PluginsEvent::Changed);
            })
            .ok();
        })
        .detach();
    }

    /// Enable or Disable: the plugin's commands come and go without a restart.
    pub fn set_enabled(&mut self, id: &str, enabled: bool, cx: &mut Context<Self>) {
        let owned = id.to_owned();
        self.change(id, move |p| p.set_enabled(&owned, enabled), cx);
    }

    pub fn uninstall(&mut self, id: &str, cx: &mut Context<Self>) {
        let owned = id.to_owned();
        self.change(id, move |p| p.uninstall(&owned), cx);
    }

    /// Uses theme `theme` of plugin `plugin`: the host selects it and the appearance setting names it.
    pub fn use_theme(&mut self, plugin: &str, theme: &str, cx: &mut Context<Self>) {
        use_theme(&self.backend, plugin, theme, cx);
    }

    /// Downloads a marketplace plugin, then asks about installing it.
    pub fn install_market(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(plugins) = self.backend.plugins() else { return };
        self.busy = Some(id.to_owned());
        cx.notify();
        let owned = id.to_owned();
        let task = cx.background_spawn(async move { plugins.download_market_plugin(&owned) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.busy = None;
                match result {
                    Ok(path) => cx.emit(PluginsEvent::Install(path)),
                    Err(e) => this.error = Some(e.message),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn installed(&self, plugin: &PluginInfo, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let busy = self.busy.as_deref() == Some(plugin.id.as_str());
        let themes: Vec<(String, String)> = self
            .snapshot
            .iter()
            .flat_map(|s| s.ui.iter())
            .filter(|c| c.plugin_id == plugin.id && c.point == "themes")
            .map(|c| (c.key.clone(), c.decl["name"].as_str().unwrap_or(&c.key).to_owned()))
            .collect();
        let active = self.snapshot.as_ref().and_then(|s| s.active_theme.as_ref()).filter(|a| a.plugin_id == plugin.id);
        let (id, enabled) = (plugin.id.clone(), plugin.enabled);
        let settings = settings::page_id(&plugin.id, None, false, cx);
        let waiting = plugin.enabled && plugin.status == PluginStatus::NeedsConsent;
        let toggle_id = format!("plugin-toggle-{}", plugin.id);
        let remove_id = format!("plugin-uninstall-{}", plugin.id);
        let status = if let Some(error) = &plugin.error {
            Some((error.clone(), p.danger))
        } else if waiting {
            Some((crate::locale::text("Waiting for your permission").to_string(), p.warning))
        } else if !plugin.enabled {
            Some(("Disabled".to_owned(), p.fg_muted))
        } else {
            None
        };
        div()
            .id(SharedString::from(format!("plugin-{}", plugin.id)))
            .flex()
            .flex_row()
            .items_start()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .items_center()
                            .child(div().text_color(p.fg_strong).child(plugin.name.clone()))
                            .child(
                                div()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_muted)
                                    .child(plugin.version.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(plugin.description.clone()),
                    )
                    .children(
                        status.map(|(text, color)| div().text_size(metrics::fs_small()).text_color(color).child(text)),
                    )
                    .when(!themes.is_empty() && plugin.enabled, |d| {
                        d.child(div().flex().flex_row().flex_wrap().gap_1().children(themes.into_iter().map(
                            |(key, name)| {
                                let in_use = active.is_some_and(|a| a.theme.id == key);
                                let selector = format!("plugin-theme-{}-{key}", plugin.id);
                                let (plugin, theme) = (plugin.id.clone(), key.clone());
                                Button::new(SharedString::from(selector.clone()))
                                    .debug_selector(move || selector)
                                    .small()
                                    .label(if in_use { format!("{name} (in use)") } else { format!("Use {name}") })
                                    .disabled(in_use)
                                    .on_click(cx.listener(move |this, _, _, cx| this.use_theme(&plugin, &theme, cx)))
                            },
                        )))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_1()
                    .flex_none()
                    .when(waiting, |d| {
                        let (selector, asked) = (format!("plugin-review-{}", plugin.id), plugin.clone());
                        d.child(
                            Button::new(SharedString::from(selector.clone()))
                                .debug_selector(move || selector)
                                .small()
                                .primary()
                                .label(crate::locale::text("Review Permissions\u{2026}"))
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(PluginsEvent::Review(Box::new(asked.clone())))
                                })),
                        )
                    })
                    .children(settings.map(|page| {
                        let selector = format!("plugin-settings-{}", plugin.id);
                        Button::new(SharedString::from(selector.clone()))
                            .debug_selector(move || selector)
                            .small()
                            .label(crate::locale::text("Settings"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                crate::settings::open(this.backend.clone(), Some(&page), window, cx)
                            }))
                    }))
                    .child(
                        Button::new(SharedString::from(toggle_id.clone()))
                            .debug_selector(move || toggle_id)
                            .small()
                            .label(if enabled { "Disable" } else { "Enable" })
                            .disabled(busy)
                            .on_click(cx.listener({
                                let id = id.clone();
                                move |this, _, _, cx| this.set_enabled(&id, !enabled, cx)
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(remove_id.clone()))
                            .debug_selector(move || remove_id)
                            .small()
                            .label("Uninstall")
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.uninstall(&id, cx))),
                    ),
            )
            .into_any_element()
    }

    fn offered(&self, plugin: &MarketPlugin, cx: &mut Context<Self>) -> AnyElement {
        let p = *theme::palette(cx);
        let entry = &plugin.entry;
        let busy = self.busy.as_deref() == Some(entry.id.as_str());
        let selector = format!("market-install-{}", entry.id);
        let id = entry.id.clone();
        let label = match &plugin.installed {
            Some(_) if plugin.is_update() => "Update",
            Some(_) => "Installed",
            None => "Install",
        };
        div()
            .flex()
            .flex_row()
            .items_start()
            .gap_3()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(div().text_color(p.fg_strong).child(entry.name.clone()))
                            .child(
                                div()
                                    .text_size(metrics::fs_small())
                                    .text_color(p.fg_muted)
                                    .child(entry.version.clone()),
                            ),
                    )
                    .child(
                        div()
                            .text_size(metrics::fs_small())
                            .text_color(p.fg_secondary)
                            .child(entry.description.clone()),
                    ),
            )
            .child(
                Button::new(SharedString::from(selector.clone()))
                    .debug_selector(move || selector)
                    .small()
                    .label(label)
                    .disabled(busy || !plugin.compatible || (plugin.installed.is_some() && !plugin.is_update()))
                    .on_click(cx.listener(move |this, _, _, cx| this.install_market(&id, cx))),
            )
            .into_any_element()
    }
}

/// Selects theme `theme` of `plugin` and names it in the appearance setting, so the IDE takes its colours.
pub fn use_theme(backend: &Backend, plugin: &str, theme: &str, cx: &mut App) {
    let Some(plugins) = backend.plugins() else { return };
    let (host, window) = (backend.host.clone(), backend.window.to_string());
    let (plugin, theme) = (plugin.to_owned(), theme.to_owned());
    let task = cx.background_spawn(async move {
        let active = plugins.set_theme(Some((&plugin, &theme)))?;
        let value = serde_json::to_string(&theme_ref(&plugin, &theme)).unwrap_or_default();
        let global = ide_workspace::SettingsScope::Global;
        // As the built-in theme picker: an explicit choice ends "Sync with OS", or the OS theme would win.
        ide_host::ops::project::settings_set(&host, &window, global, "appearance.syncWithOs".into(), "false".into())?;
        ide_host::ops::project::settings_set(&host, &window, global, "appearance.theme".into(), value)?;
        Ok::<_, IdeError>(active)
    });
    cx.spawn(async move |cx| {
        if let Ok(active) = task.await {
            cx.update(|cx| {
                apply_theme(active.as_ref(), cx);
                // With the editor's font and colour scheme, which are not part of the appearance settings.
                if let Some(settings) = Backend::settings(cx) {
                    let system_dark = cx.window_appearance() == WindowAppearance::Dark;
                    theme::set_setting(theme::Setting::from_settings(&settings), system_dark, cx);
                }
            });
        }
    })
    .detach();
}

impl Focusable for PluginsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PluginsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let tab_button = |id: &'static str, label: &'static str, tab: PageTab, current: PageTab| {
            Button::new(id).debug_selector(move || id.into()).small().label(label).when(tab == current, |b| b.primary())
        };
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(p.border)
            .child(
                tab_button("plugins-installed", "Installed", PageTab::Installed, self.tab)
                    .on_click(cx.listener(|this, _, _, cx| this.show(PageTab::Installed, cx))),
            )
            .child(
                tab_button("plugins-marketplace", "Marketplace", PageTab::Marketplace, self.tab)
                    .on_click(cx.listener(|this, _, _, cx| this.show(PageTab::Marketplace, cx))),
            )
            .child(div().flex_1())
            .child(
                Button::new("plugins-install-disk")
                    .debug_selector(|| "plugins-install-disk".into())
                    .small()
                    .label("Install from Disk\u{2026}")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PluginsEvent::Pick { theme: false }))),
            )
            .child(
                Button::new("plugins-import-theme")
                    .debug_selector(|| "plugins-import-theme".into())
                    .small()
                    .label("Import IntelliJ Theme\u{2026}")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(PluginsEvent::Pick { theme: true }))),
            );
        let empty = |text: &str| div().p_4().text_color(p.fg_muted).child(text.to_owned()).into_any_element();
        let rows: Vec<AnyElement> = match self.tab {
            PageTab::Installed => match &self.snapshot {
                None => vec![empty("Loading\u{2026}")],
                Some(s) if s.plugins.is_empty() => vec![empty("No plugins installed")],
                Some(s) => s.plugins.clone().iter().map(|pl| self.installed(pl, cx)).collect(),
            },
            PageTab::Marketplace => match &self.market {
                None => vec![empty("Loading the marketplace\u{2026}")],
                Some(Err(e)) => vec![empty(&format!("Could not read the marketplace: {e}"))],
                Some(Ok(list)) if list.is_empty() => vec![empty("The marketplace lists no plugins")],
                Some(Ok(list)) => list.clone().iter().map(|pl| self.offered(pl, cx)).collect(),
            },
        };
        div()
            .id("plugins-page")
            .key_context("PluginsPage")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_size(metrics::fs_ui())
            .text_color(p.fg)
            .child(header)
            .children(self.error.clone().map(|e| {
                div()
                    .debug_selector(|| "plugins-error".into())
                    .px_3()
                    .py_1()
                    .bg(p.feedback_error)
                    .text_color(p.fg_strong)
                    .child(e)
            }))
            .child(
                div()
                    .id("plugins-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn an_install_grants_only_low_risk_or_granted_optional_capabilities() {
        let cap = |id: &str, risk: &str, optional: bool, granted: bool| serde_json::json!({"id": id, "risk": risk, "description": "", "optional": optional, "granted": granted});
        let preview: InstallPreview = serde_json::from_value(serde_json::json!({
            "id": "p", "name": "P", "version": "1", "description": "", "authors": [], "hasCode": true,
            "capabilities": [
                cap("low", "low", true, false),
                cap("high", "high", true, false),
                cap("kept", "high", true, true),
                cap("needed", "high", false, false),
            ],
            "contributions": [], "warnings": [], "replaces": null, "unsigned": false, "publisher": null,
            "signerChanged": false, "needsConsent": true,
        }))
        .unwrap();
        assert_eq!(consent_for(&preview).optional, ["low", "kept"]);
        assert!(consent_text(&preview).contains("high (optional, not granted"));
    }

    #[test]
    fn converts_an_intellij_theme() {
        let json = r##"{
            "name": "Night Owl!", "dark": true,
            "colors": {"base": "#0B2942", "fg": "base2", "base2": "#D6DEEB"},
            "ui": {
                "*": {"background": "base"},
                "Label": {"foreground": "fg"},
                "List": {"selectionBackground": "#1D3B53FF"},
                "Button": {"default": {"startBackground": "#7E57C2"}}
            }
        }"##;
        let theme = convert_intellij_theme(json).unwrap();
        assert_eq!(theme.id, "night-owl");
        assert_eq!(theme.kind, ThemeKind::Dark);
        assert_eq!(theme.tokens["--bg-frame"], "#0b2942", "a `*.background` wildcard applies");
        assert_eq!(theme.tokens["--fg"], "#d6deeb", "named colours resolve through each other");
        assert_eq!(theme.tokens["--bg-selected"], "#1d3b53ff");
        assert_eq!(theme.tokens["--accent"], "#7e57c2");
        assert!(convert_intellij_theme("[1]").is_err());
    }

    #[test]
    fn packages_imported_themes() {
        let source = ide_host::plugins::intellij::IntellijThemeSource {
            name: "Night Owl".into(),
            plugin_id: Some("com.example.NightOwl".into()),
            version: Some("v2.3".into()),
            vendor: Some("Example \"Ltd\"".into()),
            themes: vec![ide_host::plugins::intellij::IntellijThemeFile {
                id: "night".into(),
                theme: r#"{"name": "Night", "dark": false, "ui": {}}"#.into(),
                editor_scheme: None,
            }],
        };
        let (id, files) = intellij_theme_package(&source).unwrap();
        assert_eq!(id, "intellij.com-example-nightowl");
        assert_eq!(files[0].path, "plugin.toml");
        let manifest: toml::Value = toml::from_str(&files[0].text).unwrap();
        assert_eq!(manifest["version"].as_str(), Some("2.3.0"));
        assert_eq!(manifest["authors"][0].as_str(), Some("Example \"Ltd\""));
        assert_eq!(manifest["contributes"]["themes"][0]["path"].as_str(), Some("themes/night.theme.json"));
        let theme = ThemeDef::parse(&files[1].text).unwrap();
        assert_eq!(theme.kind, ThemeKind::Light);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("My  Theme!"), "my-theme");
        assert_eq!(slug("!!!"), "imported");
    }
}
