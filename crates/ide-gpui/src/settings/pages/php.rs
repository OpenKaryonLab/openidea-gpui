//! Languages & Frameworks › PHP (web: `LanguagePages.tsx` `PhpPage`): the language level, formatter and folders the
//! language server indexes, the project's PHPStan and Pint configurations, and the `php` that runs scripts, tests and
//! tools, on this machine or in a run target. Writing a `languages.php.*` key reconfigures the language servers.

use super::sdk_picker;
use crate::locale::Note;
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::*;
use ide_core::remote_settings::RunTargetKind;
use ide_host::ops;
use ide_sdk::SdkKind;
use serde_json::Value as Json;
use std::path::PathBuf;

const INTERPRETER: &str = "languages.php.interpreter";
const RUN_TARGET: &str = "languages.php.runTarget";

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.php", groups::LANGUAGES, "PHP")
            .order(58)
            .keywords(&["composer", "phpunit", "intelephense", "xdebug", "laravel", "pint", "phpstan", "php-cs-fixer"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::select(
                    "languages.php.languageLevel",
                    "PHP language level",
                    &[
                        ("", "Auto (from composer.json)"),
                        ("8.5", "8.5"),
                        ("8.4", "8.4"),
                        ("8.3", "8.3"),
                        ("8.2", "8.2"),
                        ("8.1", "8.1"),
                        ("8.0", "8.0"),
                        ("7.4", "7.4"),
                        ("7.3", "7.3"),
                        ("7.2", "7.2"),
                        ("7.1", "7.1"),
                        ("7.0", "7.0"),
                        ("5.6", "5.6"),
                    ],
                )
                .hint("The PHP version Intelephense checks the code against. Auto uses config.platform.php, else the lowest version require.php allows."),
                Opt::select(
                    "languages.php.formatter",
                    "Reformat with",
                    &[
                        ("auto", "Auto"),
                        ("phpCsFixer", "PHP-CS-Fixer"),
                        ("pint", "Laravel Pint"),
                        ("languageServer", "Language server"),
                    ],
                )
                .hint("Auto uses PHP-CS-Fixer when the project has its configuration, else Laravel Pint when it has pint.json, else the language server."),
                Opt::list("languages.php.includePaths", "Include paths")
                    .hint("Folders outside the project whose classes and functions Intelephense indexes too. Absolute, or relative to the project."),
                Opt::list("languages.php.stubs", "Additional stubs")
                    .hint("Intelephense stub sets loaded on top of its defaults, such as wordpress."),
            ]))
            .section(Section::new(
                "Composer",
                vec![
                    Opt::text("languages.php.composerJson", "composer.json")
                        .hint("Read for the Auto language level and the ext-* stubs. Empty: found automatically."),
                ],
            ))
            .section(Section::new(
                "Quality Tools",
                vec![
                    Opt::text("languages.php.phpstanConfig", "PHPStan configuration file")
                        .hint("Empty: phpstan.neon, phpstan.neon.dist or phpstan.dist.neon in the project root."),
                    Opt::text("languages.php.pintConfig", "Laravel Pint configuration file")
                        .hint("Empty: the pint.json next to the vendor folder."),
                ],
            ))
            .section(Section::new(
                "CLI Interpreter",
                vec![
                    Opt::custom("Run in target", &["docker", "compose", "ssh", "run target"], run_target),
                    sdk_picker("PHP interpreter", SdkKind::Php, INTERPRETER, "Default (php on PATH)"),
                    Opt::text(INTERPRETER, "Interpreter path")
                        .hint("Runs PHP scripts, PHPUnit, Composer and artisan, and the PHP-based language servers."),
                    Opt::custom("PHP version", &["xdebug", "version"], version),
                ],
            )),
    ]
}

/// The run targets the settings `draft` shows define: id, name and whether PHP runs in a container there.
fn targets(draft: &Draft, scope: PageScope) -> Vec<(String, String, bool)> {
    let list = draft.get("runTargets", scope);
    let targets: Vec<ide_core::remote_settings::RunTarget> = serde_json::from_value(list).unwrap_or_default();
    targets
        .into_iter()
        .map(|t| (t.id, t.name, matches!(t.kind, RunTargetKind::Docker | RunTargetKind::Compose)))
        .collect()
}

fn text(draft: &Draft, key: &str, scope: PageScope) -> String {
    draft.get(key, scope).as_str().unwrap_or_default().trim().to_owned()
}

fn run_target(draft: &Entity<Draft>, scope: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let current = text(draft.read(cx), RUN_TARGET, scope);
    let mut choices = vec![
        (String::new(), crate::locale::text("Default run target").to_string()),
        ("local".to_owned(), crate::locale::text("Local machine").to_string()),
    ];
    choices.extend(targets(draft.read(cx), scope).into_iter().map(|(id, name, _)| (id, name)));
    let shown = choices.iter().find(|(id, _)| *id == current).map_or(current.clone(), |(_, name)| name.clone());
    let draft = draft.clone();
    Button::new("php-run-target")
        .debug_selector(|| "php-run-target".into())
        .label(shown)
        .small()
        .outline()
        .dropdown_caret(true)
        .dropdown_menu(move |mut menu: PopupMenu, _, _| {
            for (id, name) in choices.clone() {
                let draft = draft.clone();
                let checked = id == current;
                menu = menu.item(PopupMenuItem::new(name).checked(checked).on_click(move |_, _, cx| {
                    draft.update(cx, |d, cx| d.set(RUN_TARGET, Json::String(id.clone()), scope, cx));
                }));
            }
            menu
        })
        .into_any_element()
}

/// The PHP a row asked about.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Asked {
    /// The interpreter at this path; empty: the `php` on `PATH`.
    Local(String),
    /// The PHP of a Docker or Compose run target, by id.
    Container(String),
}

/// The PHP the page last asked about, and its version and Xdebug (`None` while it is read).
#[derive(Default)]
struct Version {
    asked: Option<Asked>,
    answer: Option<Result<(String, Option<String>), Note>>,
}

impl Global for Version {}

/// The PHP that runs the project's scripts, as the page shows it.
fn asked(draft: &Draft, scope: PageScope) -> Asked {
    let id = match text(draft, RUN_TARGET, scope).as_str() {
        "local" => String::new(),
        "" => text(draft, "run.defaultTarget", scope),
        id => id.to_owned(),
    };
    match targets(draft, scope).into_iter().find(|(t, _, container)| *container && !id.is_empty() && *t == id) {
        Some((id, ..)) => Asked::Container(id),
        None => Asked::Local(text(draft, INTERPRETER, scope)),
    }
}

fn load(draft: &Entity<Draft>, what: Asked, refresh: bool, cx: &mut App) {
    *cx.default_global::<Version>() = Version { asked: Some(what.clone()), answer: None };
    let backend = draft.read(cx).backend().clone();
    let wanted = what.clone();
    let task = backend.call(cx, move |host, w| async move {
        match what {
            Asked::Container(id) => {
                let php = ops::sdk::sdk_container_php(&host, &w, id, refresh).await?;
                Ok((php.php_version, php.xdebug))
            }
            Asked::Local(path) => {
                let php = PathBuf::from(if path.is_empty() { "php".to_owned() } else { path });
                let found = ops::sdk::sdk_php_xdebug(&host, &w, php, None).await?;
                Ok((found.php_version, found.xdebug))
            }
        }
    });
    cx.spawn(async move |cx| {
        let answer = task.await.map_err(|e| Note::Error(e.message));
        cx.update(|cx| {
            let state = cx.default_global::<Version>();
            if state.asked.as_ref() == Some(&wanted) {
                state.answer = Some(answer);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

fn version(draft: &Entity<Draft>, scope: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let what = asked(draft.read(cx), scope);
    if cx.default_global::<Version>().asked.as_ref() != Some(&what) {
        load(draft, what.clone(), false, cx);
    }
    let theme = cx.theme();
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let (shown, color) = match &cx.default_global::<Version>().answer {
        None if matches!(what, Asked::Container(_)) => {
            (crate::locale::text("Starting the run target's PHP…").to_string(), muted)
        }
        None => (crate::locale::text("Detecting…").to_string(), muted),
        Some(Ok((version, Some(xdebug)))) => (
            crate::locale::messages("PHP {version}, Xdebug {xdebug}", &[("version", version), ("xdebug", xdebug)]),
            muted,
        ),
        Some(Ok((version, None))) => {
            (crate::locale::message("PHP {version}, Xdebug is not installed", "version", version), muted)
        }
        Some(Err(e)) => (e.show(), danger),
    };
    let draft = draft.clone();
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().debug_selector(|| "php-version".into()).min_w_0().truncate().text_color(color).child(shown))
        .child(
            Button::new("php-version-refresh")
                .debug_selector(|| "php-version-refresh".into())
                .label(crate::locale::text("Refresh"))
                .small()
                .on_click(move |_, _, cx| load(&draft, what.clone(), true, cx)),
        )
        .into_any_element()
}

/// The version text the page shows, for tests.
#[cfg(feature = "test-support")]
pub fn version_for_test(cx: &App) -> Option<Result<(String, Option<String>), String>> {
    cx.try_global::<Version>()?.answer.clone().map(|a| a.map_err(|e| e.show()))
}
