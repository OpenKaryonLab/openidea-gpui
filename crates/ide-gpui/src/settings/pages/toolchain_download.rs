//! The SDK registry discovers rustup toolchains and Go's module-cache toolchains.
//! Let those managers verify their own downloads. Never run a project script or shell.
use super::{Draft, forget_detected};
use crate::locale::{message, text as tr};
use crate::settings::{Opt, PageScope};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_core::{IdeError, IdeResult, process};
use ide_sdk::SdkKind;
use ide_workspace::SettingsScope;
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Manager {
    Go,
    Rustup,
}

impl Manager {
    fn kind(self) -> SdkKind {
        match self {
            Self::Go => SdkKind::Go,
            Self::Rustup => SdkKind::Rust,
        }
    }
    fn key(self) -> &'static str {
        match self {
            Self::Go => "languages.go.goroot",
            Self::Rustup => "languages.rust.toolchain",
        }
    }
    fn executable(self) -> &'static str {
        match self {
            Self::Go => "go",
            Self::Rustup => "rustup",
        }
    }
    fn label(self) -> &'static str {
        match self {
            Self::Go => "Download Go SDK",
            Self::Rustup => "Download Rust Toolchain",
        }
    }
    fn version(self, value: &str) -> IdeResult<String> {
        let value = value.trim();
        if self == Self::Rustup && matches!(value, "stable" | "beta" | "nightly") {
            return Ok(value.into());
        }
        let digits = if self == Self::Go { value.strip_prefix("go").unwrap_or(value) } else { value };
        let valid = digits.split('.').count() == 3
            && digits.starts_with("1.")
            && digits.split('.').all(|s| {
                !s.is_empty()
                    && s.len() <= 4
                    && s.bytes().all(|b| b.is_ascii_digit())
                    && (s.len() == 1 || !s.starts_with('0'))
            });
        if !valid {
            return Err(IdeError::invalid(match self {
                Self::Go => "Enter a full Go version such as 1.24.2.",
                Self::Rustup => "Enter stable, beta, nightly or a Rust release such as 1.85.1.",
            }));
        }
        Ok(if self == Self::Go { format!("go{digits}") } else { digits.to_owned() })
    }
    fn confirmation(self, version: &str) -> String {
        match self {
            Self::Go => message(
                "Download {version} with Go 1.21+ into the Go toolchain cache and select its GOROOT?",
                "version",
                version,
            ),
            Self::Rustup => message(
                "Install or update Rust {version} with rustup (minimal profile) and select its bin folder?",
                "version",
                version,
            ),
        }
    }
    fn program(self) -> IdeResult<PathBuf> {
        let path = process::host_var_os("PATH").unwrap_or_default();
        // A relative PATH component would make the choice depend on the current project.
        let absolute = std::env::join_paths(std::env::split_paths(&path).filter(|p| p.is_absolute()))
            .map_err(|e| IdeError::invalid(e.to_string()))?;
        process::find_executable(self.executable(), &absolute).ok_or_else(|| {
            IdeError::unavailable(match self {
                Self::Go => "This download requires Go 1.21 or newer on PATH. Get Go from go.dev/dl.",
                Self::Rustup => "This download requires rustup on PATH. Get rustup from rustup.rs.",
            })
        })
    }
    fn command(self, program: &Path, dir: &Path, version: &str, locate: bool) -> std::process::Command {
        let mut cmd = std::process::Command::new(program);
        process::host_env(&mut cmd);
        process::prepare(&mut cmd);
        cmd.current_dir(dir).stdin(Stdio::null());
        match self {
            Self::Go => {
                cmd.env_remove("GOROOT").env("GOFLAGS", "").env("GOWORK", "off").env("GOTOOLCHAIN", version).args([
                    "env",
                    "GOROOT",
                    "GOVERSION",
                ]);
            }
            Self::Rustup if locate => {
                cmd.args(["which", "--toolchain", version, "rustc"]);
            }
            Self::Rustup => {
                cmd.args(["toolchain", "install", version, "--profile", "minimal", "--no-self-update"]);
            }
        }
        cmd
    }
    fn installed_path(self, version: &str, output: &str) -> IdeResult<PathBuf> {
        let mut lines = output.lines();
        let found = PathBuf::from(lines.next().unwrap_or_default());
        let (path, binary) = match self {
            Self::Go => {
                if lines.next() != Some(version) {
                    return Err(IdeError::invalid(
                        "Go returned a different release. Check that Go 1.21+ is installed.",
                    ));
                }
                (found.clone(), found.join("bin").join(format!("go{}", std::env::consts::EXE_SUFFIX)))
            }
            Self::Rustup => (found.parent().unwrap_or(Path::new("")).to_path_buf(), found),
        };
        if !path.is_absolute() || !binary.is_file() || lines.next().is_some() {
            return Err(IdeError::invalid("The toolchain manager did not report an installed SDK path."));
        }
        Ok(path)
    }
    async fn install(self, dir: &Path, version: &str) -> IdeResult<PathBuf> {
        let program = self.program()?;
        let output = run(self.command(&program, dir, version, false)).await?;
        let located =
            if self == Self::Rustup { run(self.command(&program, dir, version, true)).await? } else { output };
        self.installed_path(version, &located)
    }
}

async fn run(cmd: std::process::Command) -> IdeResult<String> {
    let mut cmd = tokio::process::Command::from(cmd);
    cmd.kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(900), cmd.output())
        .await
        .map_err(|_| IdeError::unavailable("Toolchain download timed out."))??;
    if !output.status.success() {
        let detail = String::from_utf8_lossy(&output.stderr);
        let message = detail.lines().rev().find(|s| !s.trim().is_empty()).unwrap_or("Download failed");
        return Err(IdeError::unavailable(format!(
            "{} ({})",
            message.chars().take(360).collect::<String>(),
            output.status
        )));
    }
    String::from_utf8(output.stdout).map_err(|_| IdeError::invalid("Invalid toolchain path encoding."))
}

pub(super) fn option(manager: Manager) -> Opt {
    Opt::custom(manager.label(), &["download", "install", "rustup", "go sdk"], move |draft, scope, window, cx| {
        let draft = draft.clone();
        window
            .use_keyed_state(manager.label(), cx, |window, cx| {
                let version = cx.new(|cx| match manager {
                    Manager::Go => InputState::new(window, cx).placeholder(tr("Version, e.g. 1.24.2")),
                    Manager::Rustup => InputState::new(window, cx).default_value("stable"),
                });
                Download { draft, scope, manager, version, confirm: None, running: false, message: None }
            })
            .into_any_element()
    })
}

struct Download {
    draft: Entity<Draft>,
    scope: PageScope,
    manager: Manager,
    version: Entity<InputState>,
    confirm: Option<String>,
    running: bool,
    message: Option<(bool, String)>,
}

impl Download {
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        match self.manager.version(&self.version.read(cx).value()) {
            Ok(version) => self.confirm = Some(version),
            Err(e) => self.message = Some((true, tr(&e.message).to_string())),
        }
        cx.notify()
    }

    fn install(&mut self, cx: &mut Context<Self>) {
        // This is the only path to a manager process. The initial button only asks.
        let Some(version) = self.confirm.take() else { return };
        let manager = self.manager;
        let draft = self.draft.read(cx);
        let backend = draft.backend().clone();
        let scope = match self.scope {
            PageScope::Chosen if draft.scope() == SettingsScope::Project => PageScope::Project,
            PageScope::Chosen => PageScope::Global,
            other => other,
        };
        let original = draft.get(manager.key(), scope);
        let dir = backend.dirs.data.clone();
        let result = backend.call(cx, move |host, window| async move {
            host.require_trust_if_project(&window)?;
            if host.configured_registries_only() {
                return Err(IdeError::unavailable(
                    "Toolchain downloads are disabled while only configured registries are allowed.",
                ));
            }
            manager.install(&dir, &version).await
        });
        self.running = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = result.await;
            if result.is_ok() {
                cx.update(|cx| forget_detected(manager.kind(), cx));
            }
            this.update(cx, |this, cx| {
                this.running = false;
                this.message = Some(match result {
                    Ok(path) => {
                        let changed = this.draft.update(cx, |d, cx| {
                            if d.get(manager.key(), scope) != original {
                                return false;
                            }
                            d.set(
                                manager.key(),
                                serde_json::Value::String(path.to_string_lossy().into_owned()),
                                scope,
                                cx,
                            );
                            true
                        });
                        (
                            false,
                            tr(if changed {
                                "Downloaded. Click Apply to use the SDK."
                            } else {
                                "Downloaded. Kept the newer SDK selection."
                            })
                            .to_string(),
                        )
                    }
                    Err(e) => (true, tr(&e.message).to_string()),
                });
                cx.notify()
            })
            .ok();
        })
        .detach();
    }
}

impl Render for Download {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut column = div().flex().flex_col().gap_1();
        if let Some(version) = &self.confirm {
            return column.child(self.manager.confirmation(version)).child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        Button::new("confirm-toolchain")
                            .small()
                            .primary()
                            .label(tr("Download and Select"))
                            .on_click(cx.listener(|this, _, _, cx| this.install(cx))),
                    )
                    .child(Button::new("cancel-toolchain").small().outline().label(tr("Cancel")).on_click(
                        cx.listener(|this, _, _, cx| {
                            this.confirm = None;
                            cx.notify()
                        }),
                    )),
            );
        }
        let label = self.manager.label();
        column = column.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(184.)).child(Input::new(&self.version).small().disabled(self.running)))
                .child(
                    Button::new(label)
                        .debug_selector(move || label.to_owned())
                        .small()
                        .outline()
                        .label(tr(if self.running { "Downloading…" } else { label }))
                        .disabled(self.running)
                        .on_click(cx.listener(|this, _, _, cx| this.ask(cx))),
                ),
        );
        if let Some((error, message)) = &self.message {
            let color = if *error { cx.theme().danger } else { cx.theme().muted_foreground };
            column = column.child(div().text_color(color).child(message.clone()));
        }
        column
    }
}

#[cfg(test)]
mod tests {
    use super::Manager::{Go, Rustup};
    use std::path::Path;

    #[test]
    fn only_versions_and_rust_channels_can_reach_the_managers() {
        assert_eq!(Go.version("1.24.2").unwrap(), "go1.24.2");
        assert_eq!(Go.version("go1.24.2").unwrap(), "go1.24.2");
        assert_eq!(Rustup.version("1.85.1").unwrap(), "1.85.1");
        for name in ["stable", "beta", "nightly"] {
            assert_eq!(Rustup.version(name).unwrap(), name);
            assert!(Go.version(name).is_err())
        }
        for value in
            ["", "--version", "--profile", "1.2.3+auto", "1.2.3 && echo", "1.02.3", "go1.23.1/../x", "1.2.3\n4"]
        {
            assert!(Go.version(value).is_err() && Rustup.version(value).is_err(), "{value}");
        }
    }

    #[test]
    fn download_commands_do_not_use_a_shell_or_project_overrides() {
        let dir = Path::new("IDE data");
        let go = Go.command(Path::new("go"), dir, "go1.24.2", false);
        assert_eq!(go.get_current_dir(), Some(dir));
        assert_eq!(go.get_args().collect::<Vec<_>>(), ["env", "GOROOT", "GOVERSION"]);
        let env =
            |k: &str| go.get_envs().find(|(key, _)| *key == k).and_then(|(_, value)| value).and_then(|v| v.to_str());
        assert_eq!(env("GOTOOLCHAIN"), Some("go1.24.2"));
        assert_eq!(env("GOWORK"), Some("off"));
        assert_eq!(env("GOROOT"), None);
        let rust = Rustup.command(Path::new("rustup"), dir, "stable", false);
        assert_eq!(
            rust.get_args().collect::<Vec<_>>(),
            ["toolchain", "install", "stable", "--profile", "minimal", "--no-self-update"]
        );
    }

    #[test]
    fn require_matching_go_release_and_an_existing_binary_before_selecting() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("go sdk");
        let output = format!("{}\ngo1.24.2\n", root.display());
        assert!(Go.installed_path("go1.24.2", &output).is_err());
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin").join(format!("go{}", std::env::consts::EXE_SUFFIX)), b"").unwrap();
        assert_eq!(Go.installed_path("go1.24.2", &output).unwrap(), root);
        assert!(Go.installed_path("go1.24.3", &output).is_err());
        assert!(Rustup.installed_path("stable", "relative/bin/rustc").is_err());
    }
}
