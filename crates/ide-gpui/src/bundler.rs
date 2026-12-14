//! A Gemfile's bundle: `bundle check` on the project Ruby when the Gemfile opens and after it or its lock file
//! is saved, a banner with Install gems (`bundle install`, a cancellable status bar task) and Ignore when gems
//! are missing, and the version Gemfile.lock resolved for the gem on each `gem` line.

use crate::backend::{Backend, BackendEvent};
use gpui_kit::*;
use ide_core::{IdeEvent, TaskId};
use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A Gemfile (`Gemfile`, `gems.rb`).
pub fn is_gemfile(path: &Path) -> bool {
    matches!(path.file_name().and_then(|n| n.to_str()), Some("Gemfile" | "gems.rb"))
}

/// Only the project's own Gemfile may run: the project's trust does not cover another folder's Ruby code.
fn in_project(gemfile: &Path, root: &Path) -> bool {
    let canonical = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    canonical(gemfile).starts_with(canonical(root))
}

fn lock_of(gemfile: &Path) -> PathBuf {
    match gemfile.file_name().and_then(|n| n.to_str()) {
        Some("gems.rb") => gemfile.with_file_name("gems.locked"),
        _ => gemfile.with_file_name("Gemfile.lock"),
    }
}

/// The versions a lock file resolved: the `specs:` entries of its GEM, GIT and PATH sections (`    name (1.2.3)`,
/// platform suffixes dropped).
pub fn locked_versions(lock: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut in_specs = false;
    for line in lock.lines() {
        if !line.starts_with(' ') {
            in_specs = false;
            continue;
        }
        if line.trim() == "specs:" {
            in_specs = true;
            continue;
        }
        let Some(spec) = line.strip_prefix("    ").filter(|s| in_specs && !s.starts_with(' ')) else { continue };
        if let Some((name, rest)) = spec.split_once(" (")
            && let Some(version) = rest.strip_suffix(')')
        {
            let version = version.split('-').next().unwrap_or(version);
            out.entry(name.to_owned()).or_insert_with(|| version.to_owned());
        }
    }
    out
}

/// The gem a Gemfile line declares: `gem "name"`, `gem 'name', "~> 1.0"`, indented in a group.
pub fn gem_on_line(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix("gem")?;
    let rest = rest.strip_prefix(['(', ' ', '\t'])?.trim_start();
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let name = rest[1..].split(quote).next()?;
    (!name.is_empty()).then_some(name)
}

/// The locked version of each `gem` line of `text`: (0-based row, version).
pub fn line_versions(text: &str, locked: &BTreeMap<String, String>) -> Vec<(u32, String)> {
    text.lines()
        .enumerate()
        .filter_map(|(row, line)| Some((row as u32, locked.get(gem_on_line(line)?)?.clone())))
        .collect()
}

/// `bundle` of the project Ruby and the environment that puts that Ruby first on PATH.
fn bundle_command(root: &Path, settings: &ide_core::settings::Settings) -> (PathBuf, BTreeMap<String, String>) {
    let mut env = BTreeMap::new();
    let found = ide_sdk::ruby::debug_environment(root, root, settings, &mut env);
    let bundle = found.into_iter().find(|(name, _)| *name == "bundle").map_or_else(|| PathBuf::from("bundle"), |f| f.1);
    (bundle, env)
}

fn command(bundle: &Path, env: &BTreeMap<String, String>, root: &Path, gemfile: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(bundle);
    c.args(args).current_dir(root).envs(env).env("BUNDLE_GEMFILE", gemfile).stdin(Stdio::null());
    ide_core::process::prepare(&mut c);
    c
}

#[derive(Clone, Debug, Default)]
pub struct Check {
    /// `bundle check` failed: gems are missing. Its first line says which.
    pub missing: Option<String>,
    /// The versions of the lock file.
    pub locked: BTreeMap<String, String>,
}

pub enum BundleEvent {
    /// Installing failed; the text tells the user.
    Failed(String),
}

impl EventEmitter<BundleEvent> for Bundle {}

pub struct Bundle {
    backend: Backend,
    gemfile: PathBuf,
    check: Option<Check>,
    checking: Option<Task<()>>,
    installing: bool,
    pub ignored: bool,
    _events: Subscription,
}

impl Bundle {
    pub fn new(backend: Backend, gemfile: PathBuf, cx: &mut Context<Self>) -> Self {
        let lock = lock_of(&gemfile);
        let watched = [gemfile.clone(), lock];
        let events = cx.subscribe(&backend.events.clone(), move |this, _, event: &BackendEvent, cx| match event {
            BackendEvent::Ide(IdeEvent::SettingsChanged { key })
                if key.is_empty() || key == "settings.toml" || key.starts_with("languages.ruby") =>
            {
                this.recheck(cx)
            }
            BackendEvent::Ide(IdeEvent::ProjectTrustChanged { trusted: true, .. }) => this.recheck(cx),
            BackendEvent::Ide(IdeEvent::FsChanged { created, modified, removed, .. })
                if created.iter().chain(modified).chain(removed).any(|p| watched.iter().any(|w| **p == *w)) =>
            {
                this.recheck(cx)
            }
            _ => {}
        });
        let mut this =
            Self { backend, gemfile, check: None, checking: None, installing: false, ignored: false, _events: events };
        this.recheck(cx);
        this
    }

    pub fn check(&self) -> Option<&Check> {
        self.check.as_ref()
    }

    pub fn busy(&self) -> bool {
        self.checking.is_some() || self.installing
    }

    /// What the banner says, while gems are missing and nothing is installing them.
    pub fn banner(&self) -> Option<&str> {
        self.check.as_ref()?.missing.as_deref().filter(|_| !self.ignored && !self.installing)
    }

    pub fn ignore(&mut self, cx: &mut Context<Self>) {
        self.ignored = true;
        cx.notify();
    }

    /// Runs `bundle check` again (the Gemfile was saved, the project Ruby changed).
    pub fn recheck(&mut self, cx: &mut Context<Self>) {
        let gemfile = self.gemfile.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let root = host.project(&w)?.root.clone();
            let settings = ide_host::ops::project::settings_get(&host, &w);
            tokio::task::spawn_blocking(move || {
                if !in_project(&gemfile, &root) {
                    return Ok(Check::default());
                }
                let (bundle, env) = bundle_command(&root, &settings);
                let dir = gemfile.parent().unwrap_or(&root).to_path_buf();
                let out = command(&bundle, &env, &dir, &gemfile, &["check", "--dry-run"]).output();
                let missing = match out {
                    Ok(o) if o.status.success() => None,
                    Ok(o) => {
                        let text = [o.stdout, o.stderr].concat();
                        let text = String::from_utf8_lossy(&text);
                        let first = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("Resolving"));
                        Some(first.unwrap_or("The bundle's gems are not installed").to_owned())
                    }
                    Err(e) => Some(format!("Cannot run {}: {e}", bundle.display())),
                };
                let locked =
                    std::fs::read_to_string(lock_of(&gemfile)).map(|t| locked_versions(&t)).unwrap_or_default();
                Ok(Check { missing, locked })
            })
            .await
            .unwrap_or_else(|e| Err(ide_core::IdeError::internal(e.to_string())))
        });
        self.checking = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(check) => this.check = Some(check),
                    Err(e) => tracing::debug!("bundle check: {}", e.message),
                }
                this.checking = None;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Runs `bundle install` as a cancellable status bar task, then checks again.
    pub fn install(&mut self, cx: &mut Context<Self>) {
        if self.installing {
            return;
        }
        self.installing = true;
        cx.notify();
        let gemfile = self.gemfile.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            let root = host.project(&w)?.root.clone();
            let settings = ide_host::ops::project::settings_get(&host, &w);
            let sink = host.window_sink(&w);
            tokio::task::spawn_blocking(move || {
                if !in_project(&gemfile, &root) {
                    return Ok(None);
                }
                let (bundle, env) = bundle_command(&root, &settings);
                let dir = gemfile.parent().unwrap_or(&root).to_path_buf();
                let id = TaskId::next();
                let progress = move |message: Option<String>, done: bool| IdeEvent::Task {
                    id,
                    title: "Installing gems".into(),
                    message,
                    fraction: None,
                    done,
                    cancellable: !done,
                };
                let mut c = command(&bundle, &env, &dir, &gemfile, &["install"]);
                // Its own process group, so Cancel also stops the compilers a native extension runs.
                ide_core::process::own_group(&mut c);
                let mut child = c
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .map_err(|e| ide_core::IdeError::internal(format!("Cannot run {}: {e}", bundle.display())))?;
                // The task shows once Bundler runs: a failed start leaves no task behind.
                sink.emit(progress(Some("bundle install".into()), false));
                let child_id = child.id();
                let cancelled = Arc::new(AtomicBool::new(false));
                let flag = cancelled.clone();
                let _cancel = ide_core::task::on_cancel(id, move || {
                    flag.store(true, Ordering::SeqCst);
                    ide_core::process::kill_tree_of(child_id);
                });
                let errors = Arc::new(Mutex::new(Vec::<String>::new()));
                let stderr = child.stderr.take().map(|err| {
                    let errors = errors.clone();
                    std::thread::spawn(move || {
                        for line in BufReader::new(err).lines().map_while(Result::ok) {
                            errors.lock().unwrap().push(line);
                        }
                    })
                });
                if let Some(out) = child.stdout.take() {
                    for line in BufReader::new(out).lines().map_while(Result::ok) {
                        let line = line.trim().to_owned();
                        if !line.is_empty() {
                            sink.emit(progress(Some(line), false));
                        }
                    }
                }
                let status = child.wait();
                if let Some(t) = stderr {
                    let _ = t.join();
                }
                sink.emit(progress(None, true));
                if cancelled.load(Ordering::SeqCst) {
                    return Ok(None);
                }
                Ok(match status {
                    Ok(s) if s.success() => None,
                    _ => {
                        let lines = errors.lock().unwrap();
                        let tail: Vec<&str> = lines.iter().rev().take(6).rev().map(String::as_str).collect();
                        Some(format!("bundle install failed:\n{}", tail.join("\n")))
                    }
                })
            })
            .await
            .unwrap_or_else(|e| Err(ide_core::IdeError::internal(e.to_string())))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.installing = false;
                match result {
                    Ok(None) => {}
                    Ok(Some(failure)) => cx.emit(BundleEvent::Failed(failure)),
                    Err(e) => cx.emit(BundleEvent::Failed(e.message)),
                }
                this.recheck(cx);
            })
            .ok();
        })
        .detach();
    }
}

/// The banner above a Gemfile whose gems are not installed.
pub fn banner(bundle: &Entity<Bundle>, cx: &mut Context<crate::editor::DocView>) -> Option<AnyElement> {
    use gpui_kit::component::Sizable as _;
    use gpui_kit::component::button::Button;
    let missing = bundle.read(cx).banner()?.to_owned();
    let p = *crate::theme::palette(cx);
    let (install, ignore) = (bundle.clone(), bundle.clone());
    Some(
        div()
            .debug_selector(|| "bundler-banner".into())
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .py_1()
            .bg(p.feedback_warning)
            .child(crate::icons::icon("warning", px(16.), cx))
            .child(
                div()
                    .id("bundler-banner-text")
                    .flex_1()
                    .child("Gems required by the project are not installed")
                    .tooltip(crate::theme::tooltip(missing)),
            )
            .child(
                Button::new("bundler-install")
                    .small()
                    .label("Install gems")
                    .on_click(move |_, _, cx| install.update(cx, |b, cx| b.install(cx))),
            )
            .child(
                Button::new("bundler-ignore")
                    .small()
                    .label("Ignore")
                    .on_click(move |_, _, cx| ignore.update(cx, |b, cx| b.ignore(cx))),
            )
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::{gem_on_line, line_versions, locked_versions};

    /// Bundler is readied like every child (on Windows: no console window): it gets the environment overlay.
    #[cfg(unix)]
    #[test]
    fn bundler_runs_prepared() {
        use std::os::unix::fs::PermissionsExt as _;
        ide_core::process::set_env_overlay(vec![("OPENIDEA_TEST_PREPARED".into(), Some("yes".into()))]);
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("bundle");
        std::fs::write(&bundle, "#!/bin/sh\necho \"prepared=$OPENIDEA_TEST_PREPARED\"\n").unwrap();
        std::fs::set_permissions(&bundle, std::fs::Permissions::from_mode(0o755)).unwrap();
        let gemfile = dir.path().join("Gemfile");
        let out = super::command(&bundle, &Default::default(), dir.path(), &gemfile, &["check"]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "prepared=yes");
    }

    const LOCK: &str = "GEM
  remote: https://rubygems.org/
  specs:
    ast (2.4.2)
    debug (1.9.2)
      irb (~> 1.10)
      reline (>= 0.3.8)
    nokogiri (1.16.0-x86_64-linux)
      racc (~> 1.4)
    rake (13.2.1)

PLATFORMS
  ruby

DEPENDENCIES
  debug
  rake (~> 13.0)

BUNDLED WITH
   2.5.22
";

    #[test]
    fn the_lock_files_versions_reach_the_gem_lines() {
        let locked = locked_versions(LOCK);
        assert_eq!(locked.get("debug").map(String::as_str), Some("1.9.2"));
        assert_eq!(locked.get("nokogiri").map(String::as_str), Some("1.16.0"));
        assert!(!locked.contains_key("irb"), "a dependency's requirement is no spec");
        let gemfile = "source \"https://rubygems.org\"\n\ngem \"rake\", \"~> 13.0\"\ngroup :test do\n  gem 'debug'\n  gem \"missing\"\nend\n# gem \"ast\"\n";
        assert_eq!(line_versions(gemfile, &locked), [(2, "13.2.1".to_owned()), (4, "1.9.2".to_owned())]);
        assert_eq!(gem_on_line("gem(\"x\")"), Some("x"));
        assert_eq!(gem_on_line("gemspec"), None);
    }
}
