//! Offers what a language server is missing, as the web version does (`features/tools/missing.ts`, `jdk.ts`):
//! an install balloon for a server the host reports `missing`, a JDK download for one that "needs JDK N or newer".
//! The host restarts the servers itself once the tool or JDK is there.

use crate::backend::Backend;
use crate::lsp::{Intel, IntelEvent};
use crate::mutes::{self, Topic};
use crate::prompt::{Level, Overlay};
use futures::StreamExt as _;
use gpui_kit::*;
use ide_core::event::ServerStatus;
use ide_core::{IdeEvent, RequestId, TaskId};
use ide_host::ops;
use ide_run::RunConfig;
use ide_tools::{InstallEvent, ToolInfo, ToolKind, ToolStatus};
use std::collections::HashSet;
use std::rc::Rc;

const VENDOR: &str = "temurin";
/// The host's message when a `.swiftlint.yml` asks for SwiftLint and it is not installed.
const SWIFTLINT_MISSING: &str = "swiftlint was not found";

/// The tool the balloon for the missing server `name` offers, or `None` when the web version stays quiet.
pub fn installable<'a>(tools: &'a [ToolInfo], name: &str, offered: &HashSet<String>) -> Option<&'a ToolInfo> {
    let tool = tools.iter().find(|t| t.name == name)?;
    if !tool.can_install || tool.status != ToolStatus::Missing || tool.companion {
        return None;
    }
    let position = tool.alternatives.iter().position(|n| n == name).unwrap_or(0);
    if tool.alternatives[..position].iter().any(|n| offered.contains(n)) {
        return None;
    }
    let served = tools.iter().any(|t| {
        t.name != name
            && t.kind == tool.kind
            && t.status != ToolStatus::Missing
            && t.languages.iter().any(|l| tool.languages.contains(l))
    });
    // ESLint adds to the language's server and is reported missing only below an ESLint configuration.
    (!served || name == "eslint" || tool.kind == ToolKind::Formatter).then_some(tool)
}

/// The JDK a start error asks for ("jdtls needs JDK 25 or newer"): its version, and whether it is for the language server.
pub fn jdk_need(message: &str) -> Option<(u32, bool)> {
    let rest = &message[message.find("needs JDK ")? + "needs JDK ".len()..];
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    rest[end..].starts_with(" or newer").then_some(())?;
    let version = rest[..end].parse().ok()?;
    Some((version, message.contains("jdtls") || message.to_lowercase().contains("language server jdk")))
}

/// A Gradle failure a JDK the build's Gradle supports fixes: jdtls's import refusal or a launch without any Java.
pub fn gradle_jdk_failure(message: &str) -> bool {
    (message.contains("Can't use Java ") && message.contains(" to import Gradle project"))
        || message.contains("Unable to locate a Java Runtime")
        || toolchain_need(message).is_some()
}

/// jdtls's own text for a Gradle import that failed in the build: the cause may be a toolchain JDK no one installed.
const PHASED_FAILURE: [&str; 3] =
    ["The supplied phased action failed", "Could not run phased build action", "No locally installed toolchains match"];

/// The JDK a Gradle toolchain lookup could not find ("... matching: {languageVersion=17, ...}").
pub fn toolchain_need(message: &str) -> Option<u32> {
    let rest = &message[message.find("Cannot find a Java installation")?..];
    let rest = &rest[rest.find("languageVersion=")? + "languageVersion=".len()..];
    rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
}

pub struct ToolPrompts {
    backend: Backend,
    overlay: Entity<Overlay>,
    prompted: HashSet<String>,
    offered: HashSet<String>,
    running: HashSet<String>,
    _intel: Subscription,
}

impl ToolPrompts {
    pub fn new(backend: Backend, overlay: Entity<Overlay>, intel: &Entity<Intel>, cx: &mut Context<Self>) -> Self {
        let _intel = cx.subscribe(intel, |this, _, event: &IntelEvent, cx| match event {
            IntelEvent::Unavailable { name, status, message } => {
                this.on_unavailable(name, *status, message.as_deref(), cx);
            }
            IntelEvent::Warning { name, message, install_tool } => {
                this.on_warning(name, message, install_tool, cx);
            }
            _ => {}
        });
        Self { backend, overlay, prompted: HashSet::new(), offered: HashSet::new(), running: HashSet::new(), _intel }
    }

    fn on_unavailable(&mut self, name: &str, status: ServerStatus, message: Option<&str>, cx: &mut Context<Self>) {
        match status {
            ServerStatus::Missing if self.prompted.insert(name.to_owned()) => self.offer_install(name.to_owned(), cx),
            ServerStatus::Misconfigured => {
                let Some((version, language_server)) = message.and_then(jdk_need) else { return };
                if self.prompted.insert(format!("{name}:{version}")) {
                    self.offer_jdk(name, version, language_server, message.unwrap_or_default(), cx);
                }
            }
            _ => {}
        }
    }

    /// Shows a warning of a running server once: per tool to install, else per message.
    fn on_warning(&mut self, name: &str, message: &str, install_tool: &str, cx: &mut Context<Self>) {
        let what = if install_tool.is_empty() { message } else { install_tool };
        if !self.prompted.insert(format!("warning:{name}:{what}")) {
            return;
        }
        let text = format!("{name}: {message}");
        if install_tool.is_empty() {
            self.overlay.update(cx, |o, cx| o.notify(Level::Warning, text, cx));
        } else {
            self.offer_tool(install_tool.to_owned(), Level::Warning, text, cx);
        }
    }

    fn offer_install(&mut self, name: String, cx: &mut Context<Self>) {
        let list = self.backend.call(cx, |host, w| async move { ops::tools::tools_list(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let Ok(tools) = list.await else { return };
            this.update(cx, |this, cx| {
                let Some(tool) = installable(&tools, &name, &this.offered) else { return };
                this.offered.insert(name.clone());
                let langs =
                    if tool.languages.is_empty() { "these files".to_owned() } else { tool.languages.join(", ") };
                let how = tool.install_method.clone().unwrap_or_default();
                let why = if name == "eslint" { "this project has an ESLint configuration, and " } else { "" };
                let text = format!(
                    "{} is not installed: {why}code insight for {langs} needs {}. Install it via {how}?",
                    tool.display_name, tool.command
                );
                let this_entity = cx.weak_entity();
                let (display, key) = (tool.display_name.clone(), name.clone());
                let install: Handler = Rc::new(move |_, cx| {
                    let (key, display) = (key.clone(), display.clone());
                    this_entity.update(cx, |this, cx| this.install(key, display, cx)).ok();
                });
                let topic = Topic { key: format!("install:{name}"), name: format!("Install {}", tool.display_name) };
                let actions = vec![("Install", install)];
                mutes::offer(&this.overlay, &this.backend, topic, Level::Warning, text, actions, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Shows `text` with a "Download JDK" action when it is a failure a JDK fixes: the version comes from
    /// the message ("needs JDK N or newer"), else from the Gradle version of the project.
    pub fn notify(&mut self, level: Level, text: String, cx: &mut Context<Self>) {
        let named = jdk_need(&text)
            .filter(|(_, language_server)| !language_server)
            .map(|(v, _)| v)
            .or_else(|| toolchain_need(&text));
        // The host lints Swift files below a `.swiftlint.yml` and says once when `swiftlint` is missing.
        if text.contains(SWIFTLINT_MISSING) {
            return self.offer_tool("swiftlint".to_owned(), level, text, cx);
        }
        if named.is_none() && !gradle_jdk_failure(&text) && !PHASED_FAILURE.iter().any(|m| text.contains(m)) {
            return self.overlay.update(cx, |o, cx| o.notify(level, text, cx));
        }
        let toolchain_only = named.is_none() && PHASED_FAILURE.iter().any(|m| text.contains(m));
        let toolchain = toolchain_only || toolchain_need(&text).is_some();
        let needed = self.backend.call(cx, move |host, w| async move {
            match toolchain_only {
                true => ops::tools::gradle_toolchain_missing(&host, &w).await,
                false => ops::tools::gradle_jdk_needed(&host, &w).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let version = match named {
                Some(v) => Some(v),
                None => needed.await.ok().flatten(),
            };
            this.update(cx, |this, cx| {
                let Some(version) = version else {
                    return this.overlay.update(cx, |o, cx| o.notify(level, text, cx));
                };
                if toolchain && !this.prompted.insert(format!("toolchain:{version}")) {
                    return;
                }
                let text = if toolchain {
                    format!("{text}\nThis build needs JDK {version}.")
                } else {
                    format!("{text}\nThis project's Gradle runs on JDK {version}.")
                };
                this.offer_download(level, text, version, cx);
            })
            .ok();
        })
        .detach();
    }

    /// `text` with an Install action for the registry tool `name`, or alone when it cannot be installed here.
    pub(crate) fn offer_tool(&mut self, name: String, level: Level, text: String, cx: &mut Context<Self>) {
        let list = self.backend.call(cx, |host, w| async move { ops::tools::tools_list(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let tools = list.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                let tool = tools.iter().find(|t| t.name == name && t.can_install && t.status == ToolStatus::Missing);
                let Some(display) = tool.map(|t| t.display_name.clone()) else {
                    return this.overlay.update(cx, |o, cx| o.notify(level, text, cx));
                };
                let this_entity = cx.weak_entity();
                let install: Handler = Rc::new(move |_, cx| {
                    let (name, display) = (name.clone(), display.clone());
                    this_entity.update(cx, |this, cx| this.install(name, display, cx)).ok();
                });
                this.overlay.update(cx, |o, cx| o.offer(level, text, vec![("Install", install)], cx));
            })
            .ok();
        })
        .detach();
    }

    fn offer_download(&mut self, level: Level, text: String, version: u32, cx: &mut Context<Self>) {
        let this_entity = cx.weak_entity();
        let download: Handler = Rc::new(move |_, cx| {
            this_entity.update(cx, |this, cx| this.download_jdk(version, false, cx)).ok();
        });
        self.overlay.update(cx, |o, cx| o.offer(level, text, vec![("Download JDK", download)], cx));
    }

    /// Once per project open: a toolchain JDK the Gradle build asks for and none installed has, before any
    /// server fails on it (kotlin-lsp only logs "No locally installed toolchains match").
    pub fn check_toolchain(&mut self, cx: &mut Context<Self>) {
        self.prompted.retain(|k| !k.starts_with("toolchain:"));
        let missing =
            self.backend.call(cx, |host, w| async move { ops::tools::gradle_toolchain_missing(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let Some(version) = missing.await.ok().flatten() else { return };
            this.update(cx, |this, cx| {
                if this.prompted.insert(format!("toolchain:{version}")) {
                    let text = format!(
                        "Gradle project sync cannot work: the build asks for a toolchain JDK {version} and none is installed, so the Java and Kotlin language servers cannot import it.\nThis build needs JDK {version}."
                    );
                    this.offer_download(Level::Warning, text, version, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn offer_jdk(&mut self, name: &str, version: u32, language_server: bool, message: &str, cx: &mut Context<Self>) {
        let text = format!("{name} needs JDK {version} to run. {message}");
        let this_entity = cx.weak_entity();
        let download: Handler = Rc::new(move |_, cx| {
            this_entity.update(cx, |this, cx| this.download_jdk(version, language_server, cx)).ok();
        });
        let topic = Topic { key: format!("jdk:{name}:{version}"), name: format!("JDK {version} for {name}") };
        let actions = vec![("Download JDK", download)];
        mutes::offer(&self.overlay, &self.backend, topic, Level::Warning, text, actions, cx);
    }

    /// Progress of a long job in the status bar's background tasks.
    fn progress(
        backend: &Backend,
        id: TaskId,
        title: &str,
        message: Option<String>,
        fraction: Option<f32>,
        done: bool,
    ) {
        backend.emit(IdeEvent::Task { id, title: title.to_owned(), message, fraction, done, cancellable: false });
    }

    fn track(
        &self,
        id: TaskId,
        title: String,
        mut rx: futures::channel::mpsc::UnboundedReceiver<InstallEvent>,
        cx: &mut Context<Self>,
    ) {
        let backend = self.backend.clone();
        cx.spawn(async move |_, _| {
            Self::progress(&backend, id, &title, None, None, false);
            while let Some(event) = rx.next().await {
                let (message, fraction) = match event {
                    InstallEvent::Line { text } => (text, None),
                    InstallEvent::Progress { fraction, message } => (message, fraction.map(|f| f as f32)),
                };
                Self::progress(&backend, id, &title, Some(message), fraction, false);
            }
        })
        .detach();
    }

    pub fn install(&mut self, name: String, display: String, cx: &mut Context<Self>) {
        if !self.running.insert(name.clone()) {
            return;
        }
        let (id, title) = (TaskId::next(), format!("Installing {display}"));
        let (tx, rx) = futures::channel::mpsc::unbounded();
        self.track(id, title.clone(), rx, cx);
        let key = name.clone();
        let task = self.backend.call(cx, move |host, w| async move {
            let channel = ops::Channel::new(move |e| {
                tx.unbounded_send(e).ok();
            });
            let info = ops::tools::tools_install(&host, &w, key.clone(), RequestId::next(), channel).await?;
            // A server that was missing stays down until restarted; the restart waits for it to be ready.
            tokio::spawn(async move { ops::lsp::lsp_restart_named(&host, &key).await });
            Ok(info)
        });
        self.finish(
            (id, title),
            name,
            task,
            |info| match info.version {
                Some(v) => format!("{} installed, version {v}", info.display_name),
                None => format!("{} installed", info.display_name),
            },
            display,
            cx,
        );
    }

    /// Whether a download or install named `key` (`jdk:21`) is running.
    pub fn is_running(&self, key: &str) -> bool {
        self.running.contains(key)
    }

    pub fn download_jdk(&mut self, version: u32, _language_server: bool, cx: &mut Context<Self>) {
        let key = format!("jdk:{version}");
        if !self.running.insert(key.clone()) {
            return;
        }
        let (id, title) = (TaskId::next(), format!("Downloading JDK {version}"));
        let (tx, rx) = futures::channel::mpsc::unbounded();
        self.track(id, title.clone(), rx, cx);
        let task = self.backend.call(cx, move |host, w| async move {
            let _ = &w;
            let channel = ops::Channel::new(move |e| {
                tx.unbounded_send(e).ok();
            });
            ops::tools::jdk_download(&host, VENDOR.into(), version, None, RequestId::next(), channel).await
        });
        let what = format!("JDK {version}");
        self.finish(
            (id, title),
            key,
            task,
            |sdk| format!("{} downloaded. Gradle and the Java language server use it from now on.", sdk.name),
            what,
            cx,
        );
    }

    fn finish<T: Send + 'static>(
        &self,
        (id, title): (TaskId, String),
        key: String,
        task: Task<ide_core::IdeResult<T>>,
        done: impl FnOnce(T) -> String + 'static,
        what: String,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.running.remove(&key);
                cx.notify();
                if key.starts_with("jdk:") && result.is_ok() {
                    crate::settings::pages::forget_detected(ide_sdk::SdkKind::Jdk, cx);
                }
                Self::progress(&this.backend, id, &title, None, Some(1.), true);
                let (level, text) = match result {
                    Ok(value) => (Level::Info, done(value)),
                    Err(e) => (Level::Error, format!("Failed to install {what}: {}", e.message)),
                };
                this.overlay.update(cx, |o, cx| o.notify(level, text, cx));
            })
            .ok();
        })
        .detach();
    }
}

/// What a button of an install offer does.
pub type Handler = Rc<dyn Fn(&mut Window, &mut App)>;

/// What a tool prompt does once the tool is installed.
type Then = Rc<dyn Fn(&mut crate::workspace::Workspace, &mut Context<crate::workspace::Workspace>)>;

/// The Run configuration of an install command a coverage or profiler plan names. `bundle` and `gem` run as a Ruby
/// configuration, so that launching puts the project's Ruby first (see `apply_to_run_configs`).
pub fn install_config(tool: &str, command: String, args: Vec<String>, cwd: Option<ide_core::IpcPath>) -> RunConfig {
    let ruby = matches!(command.as_str(), "bundle" | "gem");
    RunConfig {
        id: format!("install-{tool}"),
        name: format!("Install {tool}"),
        kind: if ruby { "ruby" } else { "shell" }.into(),
        command,
        args,
        cwd,
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras: Default::default(),
    }
}

/// Whether an install that ended with `exit` lets the run that needed it go on.
pub fn installed(exit: Option<&crate::run::Exit>) -> bool {
    exit.is_some_and(|e| !e.stopped && e.code == Some(0))
}

/// The balloon for a tool a run needs: Install runs `install` in the Run tool window and, once it succeeded, `then`
/// starts the run again; Open Download Page opens `homepage`.
pub fn offer_install_then(
    w: &mut crate::workspace::Workspace,
    text: String,
    install: Option<RunConfig>,
    homepage: Option<String>,
    then: Then,
    cx: &mut Context<crate::workspace::Workspace>,
) {
    let mut actions: Vec<(&'static str, Handler)> = Vec::new();
    if let Some(config) = install {
        let run = w.run_bar().read(cx).run().clone();
        let weak = cx.entity().downgrade();
        actions.push((
            "Install",
            Rc::new(move |_, cx| {
                let (weak, then, config) = (weak.clone(), then.clone(), config.clone());
                weak.update(cx, |w, cx| w.show_tool(crate::workspace::ToolId::Run, cx)).ok();
                run.update(cx, |r, cx| {
                    r.start_then(
                        config,
                        move |_, exit, cx| {
                            if installed(exit.as_ref()) {
                                weak.update(cx, |w, cx| then(w, cx)).ok();
                            }
                        },
                        cx,
                    )
                })
            }),
        ));
    }
    if let Some(url) = homepage {
        actions.push(("Open Download Page", Rc::new(move |_, cx| cx.open_url(&url))));
    }
    w.overlay().update(cx, |o, cx| o.offer(Level::Warning, text, actions, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn tool(name: &str, status: ToolStatus, alternatives: &[&str]) -> ToolInfo {
        ToolInfo {
            name: name.into(),
            display_name: name.into(),
            kind: ToolKind::LanguageServer,
            command: name.into(),
            languages: vec!["go".into()],
            status,
            path: None,
            version: None,
            install_method: Some("go install".into()),
            can_install: true,
            unavailable_reason: None,
            can_uninstall: false,
            install_hint: None,
            homepage: None,
            custom_error: None,
            default_args: vec![],
            default_initialization_options: None,
            alternatives: alternatives.iter().map(|a| (*a).to_owned()).collect(),
            companion: false,
        }
    }

    #[test]
    fn a_missing_server_is_offered_once_and_a_served_language_stays_quiet() {
        let tools = [tool("gopls", ToolStatus::Missing, &[])];
        assert!(installable(&tools, "gopls", &HashSet::new()).is_some());
        let mut with_fallback =
            [tool("a", ToolStatus::Missing, &["a", "b"]), tool("b", ToolStatus::Missing, &["a", "b"])];
        let offered: HashSet<String> = ["a".to_owned()].into();
        assert!(installable(&with_fallback, "b", &offered).is_none(), "a fallback of an offered server is quiet");
        with_fallback[1].status = ToolStatus::OnPath;
        assert!(installable(&with_fallback, "a", &HashSet::new()).is_none(), "an installed alternative serves go");
        assert!(installable(&tools, "nope", &HashSet::new()).is_none());
    }

    #[test]
    fn a_missing_eslint_is_offered_next_to_an_installed_server() {
        let tools = [tool("eslint", ToolStatus::Missing, &[]), tool("vtsls", ToolStatus::OnPath, &[])];
        assert!(installable(&tools, "eslint", &HashSet::new()).is_some());
        let other = [tool("oxlint", ToolStatus::Missing, &[]), tool("vtsls", ToolStatus::OnPath, &[])];
        assert!(installable(&other, "oxlint", &HashSet::new()).is_none());
    }

    #[test]
    fn gradle_failures_a_jdk_fixes_are_recognised() {
        assert!(gradle_jdk_failure("jdtls: Can't use Java 25.0.5.1 and Gradle 8.10 to import Gradle project gshop"));
        assert!(gradle_jdk_failure("Cannot run: Unable to locate a Java Runtime"));
        assert!(!gradle_jdk_failure("Cannot run: command not found: gradle"));
        let cause = "Cannot find a Java installation on your machine (Mac OS X 15 aarch64) matching: {languageVersion=17, vendor=any}";
        assert_eq!(toolchain_need(cause), Some(17));
        assert!(gradle_jdk_failure(cause));
    }

    #[test]
    fn the_jdk_version_is_read_from_the_start_error() {
        assert_eq!(jdk_need("jdtls needs JDK 25 or newer to run (found JDK 8, 17)"), Some((25, true)));
        assert_eq!(jdk_need("This project targets Java 21: it needs JDK 21 or newer (found 17)."), Some((21, false)));
        assert_eq!(jdk_need("gopls was not found on PATH"), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_bundle_install_runs_with_the_project_ruby() {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("ruby-4.0/bin");
        std::fs::create_dir_all(&bin).unwrap();
        for name in ["ruby", "bundle"] {
            std::fs::write(bin.join(name), "#!/bin/sh\n").unwrap();
        }
        let mut settings = ide_core::settings::Settings::default();
        settings.languages.ruby.interpreter = bin.join("ruby").to_string_lossy().into_owned();
        let args = ["add", "simplecov"].map(String::from).to_vec();
        let mut config = install_config("simplecov", "bundle".into(), args, None);
        ide_sdk::apply::apply_to_run_configs(std::slice::from_mut(&mut config), tmp.path(), &settings);
        assert_eq!(config.command, bin.join("bundle").to_string_lossy());
        assert!(config.env["PATH"].starts_with(&*bin.to_string_lossy()), "{:?}", config.env);
        let pip = install_config("coverage", "python3".into(), vec![], None);
        assert_eq!(pip.kind, "shell");
    }
}
