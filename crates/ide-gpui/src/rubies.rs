//! The project's Ruby as the status bar shows it: the effective interpreter (the configured one, else the
//! install `.ruby-version` or mise / asdf pin, else `ruby` on PATH, as `ide-sdk` resolves it for runs, the
//! debugger and ruby-lsp), the detected Rubies to choose from, and the choice written to
//! `languages.ruby.interpreter`. The host restarts ruby-lsp on that change.

use crate::backend::{Backend, BackendEvent};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_host::ops;
use ide_sdk::{Sdk, SdkKind};
use std::path::{Path, PathBuf};
use std::time::Duration;

const SETTING: &str = "languages.ruby.interpreter";

/// Files that make a folder a Ruby project.
const MARKERS: [&str; 7] = ["Gemfile", "gems.rb", "Rakefile", "rakefile", ".ruby-version", "config.ru", ".rubocop.yml"];

/// Whether `root` is a Ruby project: a marker file or a gemspec.
pub fn is_ruby_project(root: &Path) -> bool {
    MARKERS.iter().any(|m| root.join(m).is_file())
        || std::fs::read_dir(root)
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| e.path().extension().is_some_and(|x| x == "gemspec"))
}

/// A row of the popup; an empty path is Auto (the setting cleared).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub path: PathBuf,
    pub name: String,
    pub detail: Option<String>,
}

/// What the item last resolved for the project.
#[derive(Clone, Debug, Default)]
pub struct Status {
    pub root: PathBuf,
    /// `languages.ruby.interpreter` as written (empty: Auto).
    pub configured: String,
    pub visible: bool,
    /// The Ruby runs use; `None` when there is none.
    pub ruby: Option<PathBuf>,
    /// Its version (`3.3.6`).
    pub version: Option<String>,
    /// The version `.ruby-version` (or mise / asdf) pins.
    pub pinned: Option<String>,
    /// The configured Ruby's executable is gone.
    pub missing: bool,
    pub sdks: Vec<Sdk>,
}

fn same(a: &Path, b: &Path) -> bool {
    a == b || a.canonicalize().ok().is_some_and(|a| b.canonicalize().is_ok_and(|b| a == b))
}

fn home_relative(path: &Path) -> String {
    match dirs::home_dir().and_then(|h| path.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// `3.3.6` satisfies the pins `3.3.6`, `3.3` and `3`.
fn satisfies(version: &str, pin: &str) -> bool {
    version == pin || version.strip_prefix(pin).is_some_and(|rest| rest.starts_with('.'))
}

/// `ruby 3.3.6 (2024-11-05 revision 75015d4c1f) [x86_64-linux]` → `3.3.6`.
pub fn parse_version(out: &str) -> Option<String> {
    let v = out.strip_prefix("ruby ")?.split_whitespace().next()?;
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    Some(v[..end].trim_end_matches('.').to_owned()).filter(|v| !v.is_empty())
}

fn short(version: &str) -> String {
    version.split('.').take(2).collect::<Vec<_>>().join(".")
}

impl Status {
    pub fn shown(&self) -> bool {
        self.visible || !self.configured.trim().is_empty()
    }

    /// A configured Ruby that no longer exists.
    pub fn invalid(&self) -> bool {
        !self.configured.trim().is_empty() && (self.missing || self.ruby.is_none())
    }

    /// Auto resolves to a Ruby other than the pinned version (it is not installed).
    pub fn pin_unmet(&self) -> Option<&str> {
        let pin = self.pinned.as_deref()?;
        let unmet = self.configured.trim().is_empty() && !self.version.as_deref().is_some_and(|v| satisfies(v, pin));
        unmet.then_some(pin)
    }

    /// Auto, then the detected Rubies, each once, plus the current one when detection missed it.
    pub fn choices(&self) -> Vec<Choice> {
        let auto = match &self.pinned {
            Some(pin) => format!("Auto (.ruby-version: {pin})"),
            None => "Auto (ruby on PATH)".into(),
        };
        let mut out = vec![Choice { path: PathBuf::new(), name: auto, detail: None }];
        for sdk in &self.sdks {
            let path = sdk.path.to_path_buf();
            if !out.iter().any(|c| same(&c.path, &path)) {
                out.push(Choice { path, name: sdk.name.clone(), detail: None });
            }
        }
        if let Some(current) = &self.ruby
            && !out.iter().any(|c| same(&c.path, current))
        {
            let name =
                self.version.as_deref().map_or_else(|| current.display().to_string(), |v| format!("Ruby {}", short(v)));
            out.push(Choice { path: current.clone(), name, detail: None });
        }
        let names: Vec<String> = out.iter().map(|c| c.name.clone()).collect();
        for c in out.iter_mut().skip(1) {
            if names.iter().filter(|n| **n == c.name).count() > 1 {
                c.detail = Some(home_relative(&c.path));
            }
        }
        out
    }

    pub fn is_current(&self, choice: &Choice) -> bool {
        if choice.path.as_os_str().is_empty() {
            return self.configured.trim().is_empty();
        }
        !self.configured.trim().is_empty() && self.ruby.as_deref().is_some_and(|r| same(r, &choice.path))
    }

    pub fn label(&self) -> String {
        if self.invalid() {
            return "Invalid Ruby".into();
        }
        if let Some(pin) = self.pin_unmet() {
            return format!("Ruby {pin} not installed");
        }
        let Some(ruby) = &self.ruby else { return "No Ruby".into() };
        if let Some(sdk) = self.sdks.iter().find(|s| same(&s.path, ruby)) {
            return sdk.name.clone();
        }
        self.version.as_deref().map_or_else(|| "Ruby".into(), |v| format!("Ruby {}", short(v)))
    }

    pub fn tooltip(&self) -> String {
        let uses = self.ruby.as_ref().map(|p| format!("; runs use {}", p.display())).unwrap_or_default();
        if self.invalid() {
            return format!("The configured Ruby does not exist: {}{uses}", self.configured.trim());
        }
        if let Some(pin) = self.pin_unmet() {
            return format!("The project pins Ruby {pin}, which is not installed{uses}");
        }
        self.ruby.as_ref().map_or_else(|| "No Ruby".into(), |p| p.display().to_string())
    }

    pub fn warns(&self) -> bool {
        self.ruby.is_none() || self.invalid() || self.pin_unmet().is_some()
    }
}

pub enum RubiesEvent {
    Selected(String),
    Failed(String),
}

impl EventEmitter<RubiesEvent> for Rubies {}

pub struct Rubies {
    backend: Backend,
    status: Option<Status>,
    key: Option<(PathBuf, bool)>,
    /// Detection runs every Ruby: kept until something may have changed.
    detected: Option<Vec<Sdk>>,
    refresh: Option<Task<()>>,
    _subscription: Subscription,
}

/// The version `ruby --version` prints in `cwd` (the project, where an rbenv or asdf shim picks its pin), within five
/// seconds: a wrapper that hangs is killed.
pub fn probe_version(ruby: &Path, cwd: Option<&Path>) -> Option<String> {
    let mut command = std::process::Command::new(ruby);
    command.arg("--version");
    if let Some(dir) = cwd.filter(|d| d.is_dir()) {
        command.current_dir(dir);
    }
    let (ok, out) = ide_tools::run_quiet(command, Duration::from_secs(5))?;
    ok.then(|| parse_version(&out)).flatten()
}

async fn version_of(ruby: PathBuf, root: PathBuf) -> Option<String> {
    tokio::task::spawn_blocking(move || probe_version(&ruby, Some(&root))).await.ok()?
}

impl Rubies {
    pub fn new(backend: Backend, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&backend.events.clone(), |this, _, event: &BackendEvent, cx| {
            let BackendEvent::Ide(event) = event else { return };
            match event {
                IdeEvent::SettingsChanged { .. } => this.schedule(cx),
                IdeEvent::FsChanged { created, modified, removed, .. } => {
                    // The project's own markers: not the Gemfiles of the gems `bundle install --path` unpacks.
                    let root = this.key.as_ref().map(|(root, _)| root.clone());
                    let marker = |p: &ide_core::IpcPath| {
                        p.parent().is_some_and(|d| root.as_deref() == Some(d))
                            && p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|n| MARKERS.contains(&n) || n == ".tool-versions" || n == "mise.toml")
                    };
                    if created.iter().chain(modified).chain(removed).any(marker) {
                        this.detected = None;
                        this.schedule(cx);
                    }
                }
                _ => {}
            }
        });
        Self { backend, status: None, key: None, detected: None, refresh: None, _subscription: subscription }
    }

    pub fn status(&self) -> Option<&Status> {
        self.status.as_ref().filter(|s| s.shown() && self.key.as_ref().is_some_and(|(root, _)| *root == s.root))
    }

    /// Follows the window's project; called with every render of the status bar.
    pub fn sync(&mut self, root: Option<&Path>, trusted: bool, cx: &mut Context<Self>) {
        let key = root.map(|r| (r.to_path_buf(), trusted));
        if key == self.key {
            return;
        }
        self.key = key;
        self.status = None;
        self.detected = None;
        self.refresh = None;
        self.start(Duration::ZERO, cx);
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        self.start(Duration::from_millis(300), cx);
    }

    /// Resolves the Ruby again now, detecting the installs anew.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.detected = None;
        self.start(Duration::ZERO, cx);
    }

    fn start(&mut self, delay: Duration, cx: &mut Context<Self>) {
        let Some((root, true)) = self.key.clone() else { return };
        let detected = self.detected.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let settings = crate::backend::effective_settings(&host, &w);
            let configured = settings.languages.ruby.interpreter.clone();
            let visible = is_ruby_project(&root);
            if !visible && configured.trim().is_empty() {
                return Ok(Status { root, configured, visible, ..Default::default() });
            }
            let (ruby, pinned, missing) = {
                let root = root.clone();
                let configured = configured.clone();
                tokio::task::spawn_blocking(move || {
                    let missing = ide_sdk::apply::setting_path(&root, &configured).is_some_and(|p| !p.is_file());
                    let ruby = ide_sdk::apply::ruby_interpreter(&root, &settings).filter(|p| p.is_file());
                    (ruby, ide_sdk::ruby::pinned_ruby_version(&root), missing)
                })
                .await
                .unwrap_or_default()
            };
            let version = match &ruby {
                Some(r) => version_of(r.clone(), root.clone()).await,
                None => None,
            };
            let sdks = match detected {
                Some(sdks) => sdks,
                None => ops::sdk::sdk_detect(&host, &w, SdkKind::Ruby).await?,
            };
            Ok(Status { root, configured, visible, ruby, version, pinned, missing, sdks })
        });
        self.refresh = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(status) if this.key.as_ref().is_some_and(|(root, _)| *root == status.root) => {
                        if status.shown() {
                            this.detected = Some(status.sdks.clone());
                        }
                        this.status = Some(status);
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!("cannot resolve the project Ruby: {}", e.message),
                }
                this.refresh = None;
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn busy(&self) -> bool {
        self.refresh.is_some()
    }

    /// Makes `ruby` the project Ruby; an empty path is Auto.
    pub fn select(&mut self, ruby: PathBuf, cx: &mut Context<Self>) {
        let Some((root, _)) = self.key.clone() else { return };
        let value = match ruby.strip_prefix(&root) {
            Ok(rel) if !rel.as_os_str().is_empty() => rel.to_string_lossy().replace('\\', "/"),
            _ => ruby.to_string_lossy().into_owned(),
        };
        let name = if ruby.as_os_str().is_empty() {
            "Auto".to_owned()
        } else {
            self.status
                .as_ref()
                .and_then(|s| s.sdks.iter().find(|sdk| same(&sdk.path, &ruby)).map(|sdk| sdk.name.clone()))
                .unwrap_or_else(|| ruby.display().to_string())
        };
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let json = serde_json::to_string(&value).unwrap_or_default();
            ops::project::settings_set(&host, &w, ide_workspace::SettingsScope::Project, SETTING.into(), json)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    cx.emit(RubiesEvent::Selected(format!("Project Ruby: {name}")));
                    this.start(Duration::ZERO, cx);
                }
                Err(e) => cx.emit(RubiesEvent::Failed(format!("Cannot select the Ruby: {}", e.message))),
            })
            .ok();
        })
        .detach();
    }

    /// Adds a Ruby the user picked: a `ruby` executable or an install folder with `bin/ruby`.
    pub fn add(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let ruby = if path.is_dir() { path.join("bin/ruby") } else { path.clone() };
        let root = self.key.as_ref().map(|(root, _)| root.clone());
        let task = cx.background_spawn(async move {
            let version = probe_version(&ruby, root.as_deref());
            (ruby, version)
        });
        cx.spawn(async move |this, cx| {
            let (ruby, version) = task.await;
            this.update(cx, |this, cx| match version {
                Some(_) => this.select(ruby, cx),
                None => cx.emit(RubiesEvent::Failed(format!("{} is not a Ruby that can run.", path.display()))),
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn sdk(path: &str, name: &str, version: &str) -> Sdk {
        Sdk {
            path: PathBuf::from(path).into(),
            name: name.into(),
            version: Some(version.into()),
            source: "rbenv".into(),
            home: None,
            extra: None,
        }
    }

    #[test]
    fn the_label_names_the_ruby_the_pin_it_misses_or_an_invalid_choice() {
        let base = Status {
            visible: true,
            ruby: Some("/r/3.3.6/bin/ruby".into()),
            version: Some("3.3.6".into()),
            sdks: vec![
                sdk("/r/3.3.6/bin/ruby", "Ruby 3.3 (rbenv)", "3.3.6"),
                sdk("/usr/bin/ruby", "Ruby 3.0", "3.0.2"),
            ],
            ..Default::default()
        };
        assert_eq!(base.label(), "Ruby 3.3 (rbenv)");
        assert!(!base.warns());
        let pinned = Status { pinned: Some("3.3".into()), ..base.clone() };
        assert_eq!(pinned.label(), "Ruby 3.3 (rbenv)", "3.3.6 satisfies the pin 3.3");
        let unmet = Status { pinned: Some("3.2".into()), ..base.clone() };
        assert_eq!(unmet.label(), "Ruby 3.2 not installed");
        assert!(unmet.warns() && unmet.tooltip().contains("/r/3.3.6/bin/ruby"));
        let gone = Status { configured: "/gone/bin/ruby".into(), missing: true, ruby: None, ..base.clone() };
        assert_eq!(gone.label(), "Invalid Ruby");
        let other = Status { ruby: Some("/opt/ruby/bin/ruby".into()), version: Some("3.4.1".into()), ..base.clone() };
        assert_eq!(other.label(), "Ruby 3.4");

        let choices = base.choices();
        let names: Vec<&str> = choices.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Auto (ruby on PATH)", "Ruby 3.3 (rbenv)", "Ruby 3.0"]);
        assert!(base.is_current(&choices[0]) && !base.is_current(&choices[1]), "Auto is chosen");
        let chosen = Status { configured: "/r/3.3.6/bin/ruby".into(), ..base };
        assert!(!chosen.is_current(&choices[0]) && chosen.is_current(&choices[1]));
    }

    #[test]
    fn versions_come_from_ruby_dash_dash_version() {
        assert_eq!(
            parse_version("ruby 3.3.6 (2024-11-05 revision 75015d4c1f) [x86_64-linux]\n").as_deref(),
            Some("3.3.6")
        );
        assert_eq!(parse_version("ruby 3.5.0preview1 (2025-04-18) [arm64-darwin24]").as_deref(), Some("3.5.0"));
        assert_eq!(parse_version("jruby 9.4"), None);
    }
}
