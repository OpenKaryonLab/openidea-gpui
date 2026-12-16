//! Languages & Frameworks › Ruby (web: `LanguagePages.tsx` `RubyPage`, `LanguageServersPage.tsx`): the interpreter
//! row shared with the status bar item (`languages.ruby.interpreter`; Auto means `.ruby-version`, mise or asdf, else
//! `ruby` on PATH), the language server in use (ruby-lsp, else Solargraph) with Install / Reinstall, and where
//! RuboCop comes from. Writing the interpreter restarts ruby-lsp on it.

use super::sdk_picker;
use crate::locale::Note;
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_core::RequestId;
use ide_host::ops;
use ide_sdk::SdkKind;
use ide_tools::{ToolInfo, ToolStatus};

/// The Ruby language servers in preference order.
pub const SERVERS: [&str; 2] = ["ruby-lsp", "solargraph"];

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.ruby", groups::LANGUAGES, "Ruby")
            .order(70)
            .keywords(&["ruby sdk", "rbenv", "rvm", "chruby", "ruby-lsp", "solargraph", "rubocop", "gems"])
            .project_scope()
            .section(Section::new(
                "Ruby SDK",
                vec![
                    sdk_picker(
                        "Ruby interpreter",
                        SdkKind::Ruby,
                        "languages.ruby.interpreter",
                        "Auto (.ruby-version, mise or asdf, else ruby on PATH)",
                    ),
                    Opt::text("languages.ruby.interpreter", "Interpreter path")
                        .hint("Runs, tests, the console, Bundler and ruby-lsp use this Ruby."),
                ],
            ))
            .section(Section::new(
                "Language Server",
                vec![Opt::custom("Language server", &["ruby-lsp", "solargraph", "install"], servers)],
            ))
            .section(Section::new("RuboCop", vec![Opt::custom("RuboCop", &["rubocop", "lint"], rubocop)])),
    ]
}

/// The server in use: the first installed one in preference order, else the first.
pub fn in_use(tools: &[ToolInfo]) -> Option<&ToolInfo> {
    let known = || SERVERS.iter().filter_map(|n| tools.iter().find(|t| t.name == *n));
    known().find(|t| t.status != ToolStatus::Missing).or_else(|| known().next())
}

/// Where RuboCop comes from for the project at `root`: the bundle's when the Gemfile or its lock names it, else the
/// one ruby-lsp brings.
pub fn rubocop_source(root: Option<&std::path::Path>) -> &'static str {
    let named =
        |f: &str| root.and_then(|r| std::fs::read_to_string(r.join(f)).ok()).is_some_and(|t| t.contains("rubocop"));
    if named("Gemfile.lock") || named("Gemfile") {
        "The project's bundle (bundle exec rubocop), with its .rubocop.yml."
    } else {
        "The one installed with ruby-lsp: add rubocop to the Gemfile to use the project's version."
    }
}

#[derive(Default)]
struct Servers {
    loaded: bool,
    tools: Vec<ToolInfo>,
    installing: Option<String>,
    message: Option<(bool, Note)>,
}

impl Global for Servers {}

fn load(draft: &Entity<Draft>, cx: &mut App) {
    let backend = draft.read(cx).backend().clone();
    let task = backend.call(cx, |host, w| async move { ops::tools::tools_list(&host, &w).await });
    cx.spawn(async move |cx| {
        let tools = task.await.unwrap_or_default();
        cx.update(|cx| {
            let state = cx.default_global::<Servers>();
            state.tools = tools.into_iter().filter(|t| SERVERS.contains(&t.name.as_str())).collect();
            cx.refresh_windows();
        });
    })
    .detach();
}

fn install(draft: &Entity<Draft>, name: String, cx: &mut App) {
    let state = cx.default_global::<Servers>();
    if state.installing.is_some() {
        return;
    }
    state.installing = Some(name.clone());
    state.message = None;
    cx.refresh_windows();
    let backend = draft.read(cx).backend().clone();
    let key = name.clone();
    let task = backend.call(cx, move |host, w| async move {
        let channel = ops::Channel::new(|_| {});
        let info = ops::tools::tools_install(&host, &w, key.clone(), RequestId::next(), channel).await?;
        tokio::spawn(async move { ops::lsp::lsp_restart_named(&host, &key).await });
        Ok(info)
    });
    let draft = draft.clone();
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let state = cx.default_global::<Servers>();
            state.installing = None;
            state.message = Some(match result {
                Ok(info) => (
                    true,
                    match info.version {
                        Some(v) => Note::With(
                            "{name} installed, version {version}",
                            vec![("name", info.display_name), ("version", v)],
                        ),
                        None => Note::With("{name} installed", vec![("name", info.display_name)]),
                    },
                ),
                Err(e) => (
                    false,
                    Note::With("Cannot install {name}: {error}", vec![("name", name.clone()), ("error", e.message)]),
                ),
            });
            load(&draft, cx);
        });
    })
    .detach();
}

fn servers(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    if !cx.default_global::<Servers>().loaded {
        cx.default_global::<Servers>().loaded = true;
        load(draft, cx);
    }
    let theme = cx.theme();
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let state = cx.default_global::<Servers>();
    let (tools, installing, message) = (state.tools.clone(), state.installing.clone(), state.message.clone());
    let used = in_use(&tools).map(|t| t.name.clone());
    let rows = SERVERS.iter().filter_map(|n| tools.iter().find(|t| t.name == *n)).enumerate().map(|(i, t)| {
        let status = match t.status {
            ToolStatus::Missing => crate::locale::text("Not installed").to_string(),
            _ => match t.version.as_deref() {
                Some(v) => crate::locale::message("Installed, version {version}", "version", v),
                None => crate::locale::text("Installed").to_string(),
            },
        };
        let label = if t.status == ToolStatus::Missing { "Install" } else { "Reinstall" };
        let busy = installing.as_deref() == Some(t.name.as_str());
        let (draft, name) = (draft.clone(), t.name.clone());
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().w(px(140.)).child(t.display_name.clone()))
            .child(div().flex_1().text_color(muted).child(if used.as_deref() == Some(t.name.as_str()) {
                crate::locale::message("{status} · in use", "status", &status)
            } else {
                status
            }))
            .child(
                Button::new(("ruby-server-install", i))
                    .label(crate::locale::text(if busy { "Installing…" } else { label }))
                    .small()
                    .ghost()
                    .disabled(installing.is_some() || !t.can_install)
                    .on_click(move |_, _, cx| install(&draft, name.clone(), cx)),
            )
    });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .children(rows)
        .children(message.map(|(ok, note)| div().text_color(if ok { muted } else { danger }).child(note.show())))
        .into_any_element()
}

fn rubocop(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let backend = draft.read(cx).backend().clone();
    let root = backend.host.project(&backend.window).ok().map(|p| p.root.clone());
    div()
        .text_color(cx.theme().muted_foreground)
        .child(crate::locale::text(rubocop_source(root.as_deref())))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn tool(name: &str, status: ToolStatus) -> ToolInfo {
        ToolInfo {
            name: name.into(),
            display_name: name.into(),
            kind: ide_tools::ToolKind::LanguageServer,
            command: name.into(),
            languages: vec!["ruby".into()],
            status,
            path: None,
            version: None,
            install_method: Some("gem".into()),
            can_install: true,
            unavailable_reason: None,
            can_uninstall: false,
            install_hint: None,
            homepage: None,
            custom_error: None,
            default_args: vec![],
            default_initialization_options: None,
            alternatives: vec![],
            companion: false,
        }
    }

    #[test]
    fn the_server_in_use_is_the_first_installed_one() {
        let both_missing = [tool("solargraph", ToolStatus::Missing), tool("ruby-lsp", ToolStatus::Missing)];
        assert_eq!(in_use(&both_missing).map(|t| t.name.as_str()), Some("ruby-lsp"));
        let solargraph = [tool("ruby-lsp", ToolStatus::Missing), tool("solargraph", ToolStatus::Installed)];
        assert_eq!(in_use(&solargraph).map(|t| t.name.as_str()), Some("solargraph"));
    }

    #[test]
    fn rubocop_comes_from_the_bundle_when_it_names_it() {
        let dir = tempfile::tempdir().unwrap();
        assert!(rubocop_source(Some(dir.path())).starts_with("The one installed with ruby-lsp"));
        std::fs::write(dir.path().join("Gemfile"), "gem \"rubocop\", require: false\n").unwrap();
        assert!(rubocop_source(Some(dir.path())).starts_with("The project's bundle"));
    }
}
