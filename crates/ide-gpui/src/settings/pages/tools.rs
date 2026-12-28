//! Tools › Terminal, System Settings › HTTP Proxy and Settings Sync (web: `pages/tools.tsx`,
//! `pages/proxy.tsx`, `pages/SettingsSync.tsx`). A new terminal tab starts with the terminal
//! settings and open tabs take the view options at once; the proxy applies to the next request
//! once written; automatic sync runs on startup and after a change (`settingsync.rs`).

use crate::locale::Note;
use crate::settings::rows::{Codec, Column, KEEPING_RECORDS, rows_with};
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_host::ops::settings_sync::{SettingsSyncMode, SettingsSyncResult};
use serde_json::Value as Json;

pub(super) fn pages(cx: &App) -> Vec<PageSpec> {
    let font = crate::backend::Backend::settings(cx).map(|s| s.terminal.font_family).unwrap_or_default();
    let fonts = super::font_families(cx, &[&font]);
    vec![
        PageSpec::new("tools.terminal", groups::TOOLS, "Terminal")
            .order(10)
            .keywords(&["shell", "terminal font", "start directory", "environment variables"])
            .project_scope()
            .section(Section::new(
                "Project Settings",
                vec![
                    Opt::text("terminal.startDirectory", "Start directory").hint("Empty: the project root."),
                    Opt::pairs("terminal.env", "Environment variables").hint("NAME=value; NAME2=value"),
                ],
            ))
            .section(Section::new(
                "Application Settings",
                vec![
                    Opt::text("terminal.shellPath", "Shell path")
                        .hint("Empty: the login shell. Applies to new tabs; not in an untrusted project."),
                    Opt::toggle("terminal.shellIntegration", "Shell integration")
                        .hint("New bash, zsh and fish tabs report their working directory and command status."),
                    Opt::toggle("terminal.useProjectSdks", "Use the project's SDKs")
                        .hint("New tabs find the JDK, Maven, Node.js, Go and other SDKs selected in the settings first."),
                    Opt::toggle("terminal.mouseReporting", "Mouse reporting")
                        .hint("Clicks and the wheel go to programs that ask for them; Shift keeps them for selection."),
                    Opt::toggle("terminal.copyOnSelection", "Copy to clipboard on selection"),
                    Opt::select(
                        "terminal.cursorShape",
                        "Cursor shape",
                        &[("block", "Block"), ("underline", "Underline"), ("bar", "Vertical")],
                    ),
                    Opt::int("terminal.scrollbackLines", "Scrollback lines", 0, MAX_SCROLLBACK as i64)
                        .hint("Lines kept above the screen; applies to open terminals."),
                ],
            ))
            .section(Section::new(
                "Font",
                vec![
                    Opt::toggle("terminal.useEditorFont", "Use the editor font"),
                    Opt::select_owned("terminal.fontFamily", "Font", fonts),
                    Opt::float("terminal.fontSize", "Size", 6., 72., 1.),
                    Opt::float("terminal.lineHeight", "Line height", 0.5, 3., 0.1)
                        .hint("Font, size and line height apply when the editor font is off."),
                ],
            )),
        PageSpec::new("tools.database", groups::TOOLS, "Database")
            .order(15)
            .keywords(&["data grid", "query results", "heatmap", "table color mapping", "zebra", "stripes"])
            .project_scope()
            .section(Section::new(
                "Data Editor and Viewer",
                vec![
                    Opt::toggle("database.alternateRowColors", "Alternate row colors"),
                    Opt::select(
                        "database.tableColorMapping",
                        "Table color mapping",
                        &[("off", "Off"), ("sequential", "Sequential"), ("diverging", "Diverging")],
                    )
                    .hint("Shades numbers by where they lie between the lowest and the highest value."),
                    Opt::select(
                        "database.tableColorMappingScope",
                        "Color range",
                        &[("column", "Each Column Independently"), ("table", "Whole Table")],
                    ),
                    Opt::toggle("database.colorBooleanColumns", "Color boolean columns"),
                ],
            )),
        PageSpec::new("tools.agents", groups::TOOLS, "Agents")
            .order(16)
            .keywords(&["agent", "idle", "timeout", "claude", "codex", "copilot", "mcp", "tools"])
            .section(Section::plain(vec![
                Opt::int("agents.idleReleaseMinutes", "Stop idle resumable agents after (minutes)", 0, 1440)
                    .hint("A stopped agent resumes with your next message. 0 keeps idle agents running."),
            ]))
            .section(Section::new(
                "IDE tools for agents (MCP)",
                vec![
                    Opt::select(
                        "mcpServer.toolProfile",
                        "Offer",
                        &[("all", "All IDE tools"), ("ideOnly", "Only tools agents don't have")],
                    )
                    .hint("Without the file, text search, shell and Git tools that agents bring themselves."),
                    Opt::toggle("mcpServer.contextualTools", "Leave out tools the project has no use for")
                        .hint("Dev container tools without a devcontainer.json, HTTP tools without .http files."),
                ],
            )),
        PageSpec::new("tools.externalTools", groups::TOOLS, "External Tools")
            .order(20)
            .keywords(&["external tools", "macros", "program", "arguments", "working directory"])
            .section(Section::plain(vec![rows_with(
                "Tools",
                "externalTools",
                &[
                    ("name", "Name"),
                    ("program", "Program"),
                    ("arguments", "Arguments: $FilePath$, $FileDir$, $FileName$, $LineNumber$…"),
                    ("workingDirectory", "Working directory, e.g. $ProjectFileDir$"),
                ],
                &["external tool", "program", "$FilePath$", "$ProjectFileDir$", "$FileDir$"],
                KEEPING_RECORDS,
            )])),
        PageSpec::new("tools.ssh", groups::TOOLS, "SSH Configurations")
            .order(30)
            .keywords(&["ssh", "remote host", "private key", "sftp"])
            .section(Section::plain(vec![rows_with(
                "SSH configurations",
                "ssh.configs",
                SSH_COLUMNS,
                &["ssh host", "port", "user name", "key file"],
                SSH,
            )])),
        PageSpec::new("general.proxy", groups::APPEARANCE, "System Settings › HTTP Proxy")
            .order(12)
            .keywords(&["proxy", "http proxy", "socks", "no proxy"])
            .section(Section::plain(vec![
                Opt::select(
                    "proxy.mode",
                    "Proxy",
                    &[
                        ("none", "No proxy"),
                        ("auto", "Auto-detect proxy settings"),
                        ("manual", "Manual proxy configuration"),
                    ],
                ),
                Opt::select("proxy.kind", "Type", &[("http", "HTTP"), ("socks", "SOCKS")]),
                Opt::text("proxy.host", "Host name"),
                Opt::int("proxy.port", "Port number", 0, 65_535),
                Opt::text("proxy.noProxy", "No proxy for").hint("Comma-separated hosts; * matches any characters."),
                Opt::toggle("proxy.authenticate", "Proxy authentication"),
                Opt::text("proxy.login", "Login")
                    .hint("The password is kept in the system's saved passwords; a new host, port or login forgets it."),
                Opt::custom("Password", &["proxy password"], |draft, _, window, cx| {
                    let draft = draft.clone();
                    window
                        .use_keyed_state("settings-proxy-password", cx, |window, cx| {
                            PasswordField::new(draft, window, cx)
                        })
                        .into_any_element()
                }),
            ])),
        PageSpec::new("tools.remoteDevelopment", groups::TOOLS, "Remote Development")
            .keywords(&["ssh", "container", "backend"])
            .section(Section::plain(vec![Opt::select(
                "general.closeRemoteWindow",
                "When closing a remote window",
                &[("ask", "Ask"), ("keep", "Keep backend running"), ("stop", "Stop backend")],
            )])),
        PageSpec::new("tools.settingsSync", groups::TOOLS, "Settings Sync")
            .order(90)
            .keywords(&["sync", "repository", "backup settings", "share settings", "WebDAV"])
            .section(Section::plain(vec![
                Opt::toggle("settingsSync.useWebdav", "Use WebDAV instead of Git")
                    .hint("Switching keeps the Git repository and WebDAV account."),
                Opt::text("settingsSync.repository", "Repository URL")
                    .hint("A Git repository the settings are pushed to and pulled from; empty turns sync off. No login or token in the URL: git's credential helper or SSH keys sign in."),
                Opt::text("settingsSync.repositoryFolder", "Repository folder")
                    .hint("The folder of the repository the settings are kept in, such as openidea; empty for its root, and for a Gist, which has no folders. Files outside the folder stay as they are."),
                Opt::text("settingsSync.webdavUrl", "WebDAV URL")
                    .hint("HTTPS file URL or folder ending in /. Apply before checking the connection."),
                Opt::text("settingsSync.webdavLogin", "WebDAV login"),
                Opt::custom("WebDAV password", &["check connection"], webdav_password),
                Opt::toggle("settingsSync.auto", "Sync automatically")
                    .hint("On startup and a few seconds after a setting changes; Sync Now answers a first-sync question."),
            ]))
            .section(Section::new(
                "Categories",
                vec![
                    Opt::toggle("settingsSync.appearance", "UI settings and themes"),
                    Opt::toggle("settingsSync.editor", "Code settings: editor, code style, inspections"),
                    Opt::toggle("settingsSync.keymaps", "Keymaps"),
                    Opt::toggle("settingsSync.templates", "Templates"),
                    Opt::toggle("settingsSync.other", "System settings"),
                ],
            ))
            .section(Section::plain(vec![Opt::custom("Sync now", &["sync now", "push settings"], render_sync)]))
            .section(Section::plain(vec![Opt::custom(
                "Import and Export Settings",
                &["export settings", "import settings", "profile", "backup", "KaryoForge"],
                super::profiles::render,
            )])),
    ]
}

const MAX_SCROLLBACK: u32 = crate::term::MAX_SCROLLBACK;

const SSH_COLUMNS: &[Column] = &[
    ("name", "Name"),
    ("host", "Host"),
    ("port", "Port (22)"),
    ("user", "User name"),
    ("keyFile", "Private key file; empty: ~/.ssh/config and the agent"),
    ("startDirectory", "Start directory of a session; empty: the home folder"),
];

/// SSH configurations as rows. A row keeps the id (deployment servers name it), the authentication and the
/// saved-password choice of the configuration it shows; a key file makes it a key pair configuration.
pub const SSH: Codec = Codec { read: read_ssh, write: write_ssh };

fn ssh_cells(item: &Json) -> Vec<String> {
    let text = |f: &str| item.get(f).and_then(Json::as_str).unwrap_or_default().to_owned();
    let port = item.get("port").and_then(Json::as_u64).map(|p| p.to_string()).unwrap_or_default();
    vec![text("name"), text("host"), port, text("user"), text("keyFile"), text("startDirectory")]
}

fn read_ssh(value: &Json, _: &[Column]) -> Vec<Vec<String>> {
    value.as_array().into_iter().flatten().map(ssh_cells).collect()
}

/// An id no earlier configuration had: ids key saved secrets and server links, so a deleted one must not return.
fn new_ssh_id(taken: &[String]) -> String {
    let mut now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros());
    loop {
        let id = format!("ssh-{now:x}");
        if !taken.contains(&id) {
            return id;
        }
        now += 1;
    }
}

fn write_ssh(rows: Vec<Vec<String>>, _: &[Column], current: &Json) -> Json {
    let mut old: Vec<Option<&Json>> = current.as_array().into_iter().flatten().map(Some).collect();
    let mut taken: Vec<String> =
        old.iter().flatten().filter_map(|c| c.get("id").and_then(Json::as_str)).map(str::to_owned).collect();
    let configs = rows
        .into_iter()
        .map(|row| {
            let same = old.iter_mut().find(|c| c.is_some_and(|c| ssh_cells(c) == row)).and_then(Option::take);
            if let Some(same) = same {
                return same.clone();
            }
            // Another start directory is the same configuration: servers that use it keep it.
            let moved = old.iter_mut().find(|c| c.is_some_and(|c| ssh_cells(c)[..5] == row[..row.len().min(5)]));
            if let Some(moved) = moved.and_then(Option::take) {
                let mut moved = moved.clone();
                moved["startDirectory"] = row.get(5).map(|d| d.trim()).unwrap_or_default().into();
                return moved;
            }
            let cell = |i: usize| row.get(i).map(|s| s.trim().to_owned()).unwrap_or_default();
            let id = new_ssh_id(&taken);
            taken.push(id.clone());
            let key = cell(4);
            let auth = if key.is_empty() { "openSsh" } else { "keyPair" };
            let name = if cell(0).is_empty() { cell(1) } else { cell(0) };
            serde_json::json!({
                "id": id,
                "name": name,
                "host": cell(1),
                "port": cell(2).parse::<u16>().ok(),
                "user": cell(3),
                "auth": auth,
                "keyFile": key,
                "saveSecret": true,
                "startDirectory": cell(5),
            })
        })
        .collect();
    Json::Array(configs)
}

/// The proxy password, masked; written with Apply like the other options, never into settings.toml.
pub struct PasswordField {
    draft: Entity<Draft>,
    input: Entity<InputState>,
    _subs: Vec<Subscription>,
}

const PASSWORD_KEY: &str = "proxy.password";

impl PasswordField {
    fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let saved = draft.read(cx).get(PASSWORD_KEY, PageScope::Global).as_str().unwrap_or_default().to_owned();
        let input = cx.new(|cx| InputState::new(window, cx).masked(true).default_value(saved));
        let subs = vec![
            cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = Json::String(input.read(cx).value().to_string());
                    this.draft.update(cx, |d, cx| d.set(PASSWORD_KEY, value, PageScope::Global, cx));
                }
            }),
            // Reset and Cancel put the saved password back.
            cx.observe_in(&draft, window, |this, draft, window, cx| {
                let want = draft.read(cx).get(PASSWORD_KEY, PageScope::Global).as_str().unwrap_or_default().to_owned();
                if &*this.input.read(cx).value() != want.as_str() {
                    this.input.update(cx, |i, cx| i.set_value(want, window, cx));
                }
            }),
        ];
        Self { draft, input, _subs: subs }
    }
}

impl Render for PasswordField {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().w(px(240.)).debug_selector(|| "settings-proxy-password".to_owned()).child(Input::new(&self.input).small())
    }
}

/// The last Sync Now: running, or its outcome.
#[derive(Default)]
struct SyncState {
    running: bool,
    message: Option<(bool, crate::locale::Note)>,
    /// The repository has settings this machine never synced: merge or replace.
    needs_choice: bool,
    /// The repository that asked for the choice.
    repository: String,
    review: Option<String>,
}

impl SyncState {
    fn choice_pending(&self, current: &str) -> bool {
        self.needs_choice && self.repository == current
    }
}

impl Global for SyncState {}

fn current_repository(cx: &App) -> String {
    crate::backend::Backend::settings(cx)
        .map(|s| ide_host::ops::settings_sync::destination(&s.settings_sync))
        .unwrap_or_default()
}

/// Passwords never enter Draft, the settings layer or the sync payload. A changed account gets
/// a fresh masked input. Only an explicit connection check can save it to the credential store.
fn webdav_password(draft: &Entity<Draft>, _: PageScope, window: &mut Window, cx: &mut App) -> AnyElement {
    let current = current_repository(cx);
    let d = draft.read(cx);
    if current.is_empty() || d.saved("settingsSync.useWebdav", PageScope::Global) != true || d.modified() {
        return div().child(crate::locale::text("Enable WebDAV and apply the URL and login first.")).into_any_element();
    }
    let backend = d.backend().clone();
    let input = window.use_keyed_state(SharedString::from(format!("webdav-password-{current}")), cx, |window, cx| {
        InputState::new(window, cx).masked(true).placeholder(crate::locale::text("Empty uses the saved password"))
    });
    let running = cx.default_global::<SyncState>().running;
    div()
        .flex()
        .flex_wrap()
        .gap_2()
        .child(div().w(px(230.)).child(Input::new(&input).small()))
        .child(
            Button::new("webdav-check")
                .label(crate::locale::text("Check Connection and Save"))
                .small()
                .disabled(running)
                .on_click(move |_, window, cx| {
                    let password = input.read(cx).value().to_string();
                    input.update(cx, |i, cx| i.set_value("", window, cx));
                    let expected = current.clone();
                    let state = cx.default_global::<SyncState>();
                    state.running = true;
                    state.message = None;
                    cx.refresh_windows();
                    let check = backend.call(cx, move |host, _| async move {
                        tokio::task::spawn_blocking(move || {
                            ide_host::ops::settings_sync::webdav::check(&host, &expected, &password)
                        })
                        .await
                        .map_err(|_| ide_core::IdeError::invalid("WebDAV check failed."))?
                    });
                    cx.spawn(async move |cx| {
                        let result = check.await;
                        cx.update(|cx| {
                            let state = cx.default_global::<SyncState>();
                            state.running = false;
                            state.message = Some(match result {
                                Ok(true) => (true, Note::Fixed("Connected to WebDAV.")),
                                Ok(false) => {
                                    (true, Note::Fixed("Server reachable. Sync Now will try to create the file."))
                                }
                                Err(e) => (false, Note::Error(e.message)),
                            });
                            cx.refresh_windows();
                        });
                    })
                    .detach();
                }),
        )
        .into_any_element()
}

fn render_sync(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let current = current_repository(cx);
    let state = cx.default_global::<SyncState>();
    let (running, message, needs_choice) = (state.running, state.message.clone(), state.choice_pending(&current));
    let d = draft.read(cx);
    // Sync works on what is saved: Apply first.
    let unsaved = d.modified() || d.applying();
    let configured = !current.is_empty();
    let theme = cx.theme();
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let button = |id: &'static str, label: &'static str, mode: Option<SettingsSyncMode>| {
        let draft = draft.clone();
        Button::new(id)
            .debug_selector(move || id.to_owned())
            .label(crate::locale::text(label))
            .small()
            .disabled(running || !configured || unsaved)
            .on_click(move |_, _, cx| sync(&draft, mode, cx))
    };
    let mut row = div().flex().items_center().gap_2().flex_wrap();
    if needs_choice {
        row = row
            .child(button("settings-sync-merge", "Merge", Some(SettingsSyncMode::Merge)).primary())
            .child(button("settings-sync-pull", "Use Repository Settings", Some(SettingsSyncMode::ReplaceLocal)))
            .child(button("settings-sync-push", "Use This Computer's Settings", Some(SettingsSyncMode::ReplaceRemote)));
    } else {
        row = row.child(button("settings-sync-now", "Sync Now", None));
    }
    let note = if running {
        Some((muted, crate::locale::text("Syncing…").to_string()))
    } else if unsaved {
        Some((muted, crate::locale::text("Apply your changes first.").to_string()))
    } else {
        message.map(|(ok, note)| (if ok { muted } else { danger }, note.show()))
    };
    row.children(note.map(|(color, text)| div().text_color(color).child(text))).into_any_element()
}

fn sync(draft: &Entity<Draft>, mode: Option<SettingsSyncMode>, cx: &mut App) {
    let repository = current_repository(cx);
    let state = cx.default_global::<SyncState>();
    if mode.is_some() && !state.choice_pending(&repository) {
        state.needs_choice = false;
        state.message = Some((false, Note::Fixed("The settings repository changed: sync again.")));
        cx.refresh_windows();
        return;
    }
    let review = state.review.take();
    state.running = true;
    cx.refresh_windows();
    let backend = draft.read(cx).backend().clone();
    let expected = repository.clone();
    let task = backend.call(cx, move |host, _| async move {
        let host2 = host.clone();
        tokio::task::spawn_blocking(move || {
            ide_host::ops::settings_sync::sync_native_reviewed(&host2, &expected, mode, review.as_deref())
        })
        .await
        .map_err(|e| ide_core::IdeError::invalid(e.to_string()))?
    });
    let draft = draft.clone();
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let state = cx.default_global::<SyncState>();
            state.running = false;
            state.needs_choice = false;
            match result {
                Ok((SettingsSyncResult { needs_choice: true, overwritten, .. }, review)) => {
                    state.review = review;
                    state.needs_choice = true;
                    state.repository = repository;
                    state.message = Some(if overwritten.is_empty() {
                        (true, Note::Fixed("Choose how to combine local and remote settings."))
                    } else {
                        (
                            false,
                            Note::With(
                                "Conflicting changes in {settings}. Merge keeps local values.",
                                vec![("settings", overwritten.join(", "))],
                            ),
                        )
                    });
                }
                Ok((result, _)) => {
                    let text = if result.overwritten.is_empty() {
                        Note::Fixed("Settings synced.")
                    } else {
                        Note::With(
                            "Settings synced; this computer's values replaced: {settings}",
                            vec![("settings", result.overwritten.join(", "))],
                        )
                    };
                    state.message = Some((true, text));
                    crate::settingsync::synced(cx);
                    if result.settings_changed {
                        let backend = draft.read(cx).backend().clone();
                        draft.update(cx, |d, cx| {
                            d.reload();
                            cx.notify();
                        });
                        backend.emit(ide_core::IdeEvent::SettingsChanged { key: "settings.toml".into() });
                    }
                }
                Err(e) => state.message = Some((false, Note::Error(e.message))),
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    #[test]
    fn ssh_rows_keep_the_configurations_they_show_and_new_ones_get_a_free_id() {
        let current = serde_json::json!([
            {"id": "ssh-1", "name": "prod", "host": "p.example", "port": 2222, "user": "deploy", "auth": "password",
             "keyFile": "", "saveSecret": false},
            {"id": "ssh-2", "name": "old", "host": "o.example", "port": null, "user": "", "auth": "openSsh",
             "keyFile": "", "saveSecret": true},
        ]);
        let mut rows = read_ssh(&current, SSH_COLUMNS);
        assert_eq!(rows[0], ["prod", "p.example", "2222", "deploy", "", ""]);
        rows.remove(1);
        rows.push(["", "new.example", "2200", "me", "~/.ssh/id_ed25519"].map(str::to_owned).to_vec());
        rows.push(["agent", "a.example", "x", "", ""].map(str::to_owned).to_vec());
        let written = write_ssh(rows, SSH_COLUMNS, &current);
        let configs: Vec<ide_core::remote_settings::SshConfiguration> = serde_json::from_value(written).unwrap();
        assert_eq!(configs[0], serde_json::from_value(current[0].clone()).unwrap(), "the shown one is kept whole");
        let new = &configs[1];
        assert_eq!((new.name.as_str(), new.port), ("new.example", Some(2200)));
        assert!(
            new.id.starts_with("ssh-") && !["ssh-1", "ssh-2"].contains(&new.id.as_str()),
            "a deleted id is not reused"
        );
        assert_eq!(new.auth, ide_core::remote_settings::SshAuth::KeyPair);
        assert_ne!(configs[2].id, new.id);
        assert_eq!(configs[2].port, None, "not a port: the default");
        assert_eq!(configs[2].auth, ide_core::remote_settings::SshAuth::OpenSsh);
    }

    #[test]
    fn a_new_start_directory_keeps_the_ssh_configuration() {
        let current = serde_json::json!([
            {"id": "ssh-1", "name": "prod", "host": "p.example", "port": 2222, "user": "deploy", "auth": "password",
             "keyFile": "", "saveSecret": false},
        ]);
        let mut rows = read_ssh(&current, SSH_COLUMNS);
        rows[0][5] = "/srv/app".into();
        let written = write_ssh(rows, SSH_COLUMNS, &current);
        assert_eq!(written[0]["id"], "ssh-1");
        assert_eq!(written[0]["auth"], "password");
        assert_eq!(written[0]["startDirectory"], "/srv/app");
    }

    #[test]
    fn a_pending_choice_belongs_to_the_repository_that_asked() {
        let state = SyncState { needs_choice: true, repository: "a.git".into(), ..Default::default() };
        assert!(state.choice_pending("a.git"));
        assert!(!state.choice_pending("b.git"));
    }
}
