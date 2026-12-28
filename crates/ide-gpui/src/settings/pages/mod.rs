//! The built-in pages, registered the first time the Settings window opens. Each module mirrors a
//! page group of the web version (`features/settings/pages/`) and lists the options the native app
//! acts on.

mod actions_on_save;
pub mod android;
mod appearance;
mod build;
pub mod cmake;
mod code_style;
pub mod dotnet;
mod editor;
pub mod files;
mod go;
mod import;
mod inspections;
mod java;
mod markdown;
pub mod php;
pub mod postfix;
mod profiles;
mod python;
pub mod quick_lists;
mod ruby;
pub mod run_targets;
mod rust;
pub mod servers;
mod swift;
pub mod templates;
mod toolchain_download;
mod tools;
mod typescript;
mod updates;
mod vcs;

use super::{Draft, Registry};
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_sdk::{Sdk, SdkKind};
use serde_json::Value as Json;

#[derive(Default)]
struct Loaded;

impl Global for Loaded {}

/// Registers the built-in pages once; a feature's own [`register`](super::register) call of the
/// same id, before or after, wins.
pub(super) fn ensure_builtins(cx: &mut App) {
    if cx.has_global::<Loaded>() {
        return;
    }
    cx.set_global(Loaded);
    super::on_applied(cx, |_, _, cx| super::keymap::sync(cx));
    super::on_applied(cx, |keys, _, cx| {
        if keys.iter().any(|k| k == "languages.java.addedJdks") {
            forget_detected(SdkKind::Jdk, cx);
        }
    });
    let mut builtins = Vec::new();
    builtins.extend(appearance::pages(cx));
    builtins.push(quick_lists::page());
    builtins.push(super::keymap::page(cx));
    builtins.extend(editor::pages(cx));
    builtins.extend(code_style::pages());
    builtins.extend(files::pages());
    builtins.extend(templates::pages());
    builtins.extend(postfix::pages());
    builtins.extend(vcs::pages());
    builtins.extend(build::pages());
    builtins.extend(cmake::pages());
    builtins.push(run_targets::page());
    builtins.extend(java::pages());
    builtins.extend(rust::pages());
    builtins.push(swift::page());
    builtins.push(android::page());
    builtins.push(servers::page());
    builtins.extend(go::pages());
    builtins.extend(typescript::pages());
    builtins.extend(dotnet::pages());
    builtins.extend(php::pages());
    builtins.extend(python::pages());
    builtins.extend(ruby::pages());
    builtins.push(markdown::page());
    builtins.extend(tools::pages(cx));
    builtins.push(actions_on_save::page());
    builtins.push(import::page());
    builtins.push(updates::page());
    let registry = cx.default_global::<Registry>();
    for page in builtins {
        if !registry.pages.iter().any(|p| p.id == page.id) {
            registry.pages.push(page);
        }
    }
}

/// The font families the text system knows, sorted, with `current` kept even if it is not installed.
pub(crate) fn font_families(cx: &App, current: &[&str]) -> Vec<(gpui_kit::SharedString, gpui_kit::SharedString)> {
    let mut names = cx.text_system().all_font_names();
    names.extend(current.iter().filter(|c| !c.is_empty()).map(|c| (*c).to_owned()));
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();
    names.into_iter().filter(|n| !n.starts_with('.')).map(|n| (n.clone().into(), n.into())).collect()
}

/// The SDKs found on this machine, by kind; detection runs once, off the UI thread.
#[derive(Default)]
struct Detected {
    /// Kind, the detection that fills it, and its SDKs once found.
    entries: Vec<(SdkKind, u64, Option<Vec<Sdk>>)>,
    next: u64,
}

impl Global for Detected {}

/// Supply an empty JDK scan for this test application, independent of the host's installations.
#[cfg(feature = "test-support")]
pub fn no_detected_jdks_for_test(cx: &mut App) {
    let cache = cx.default_global::<Detected>();
    cache.entries.retain(|(kind, _, _)| *kind != SdkKind::Jdk);
    cache.entries.push((SdkKind::Jdk, 0, Some(Vec::new())));
}

/// The detected SDKs of `kind`: `None` while the first detection runs (and starts it).
pub(crate) fn detected(kind: SdkKind, root: Option<std::path::PathBuf>, cx: &mut App) -> Option<Vec<Sdk>> {
    let cache = cx.default_global::<Detected>();
    if let Some((_, _, list)) = cache.entries.iter().find(|(k, _, _)| *k == kind) {
        return list.clone();
    }
    cache.next += 1;
    let run = cache.next;
    cache.entries.push((kind, run, None));
    cx.spawn(async move |cx| {
        let sdks = cx
            .background_executor()
            .spawn(async move {
                let mut sdks = ide_sdk::detect(kind, root.as_deref());
                if kind == SdkKind::Jdk {
                    sdks.retain(|sdk| java::has_compiler(&sdk.path));
                }
                sdks
            })
            .await;
        cx.update(|cx| {
            // A detection started before the SDKs were forgotten does not fill the new slot.
            let cache = cx.default_global::<Detected>();
            if let Some(entry) = cache.entries.iter_mut().find(|(k, r, _)| *k == kind && *r == run) {
                entry.2 = Some(sdks);
            }
            cx.refresh_windows();
        });
    })
    .detach();
    None
}

/// A picker of the detected SDKs of `kind` for the path setting `key` (its first entry, empty,
/// is `default`). The path can be typed in a text option of the same key as well.
pub(super) fn sdk_picker(
    label: &'static str,
    kind: SdkKind,
    key: &'static str,
    default: &'static str,
) -> crate::settings::Opt {
    crate::settings::Opt::custom(label, &["sdk", "toolchain", "detected"], move |draft, scope, _, cx| {
        let backend = draft.read(cx).backend().clone();
        // Python discovery probes project-local virtual environments. Match the host's sdk_detect
        // trust check here too, before starting the background scan or reading its cached result.
        if kind == SdkKind::Python && backend.host.require_trust_if_project(&backend.window).is_err() {
            return div()
                .text_color(cx.theme().muted_foreground)
                .child(crate::locale::text("Trust this project to detect Python interpreters."))
                .into_any_element();
        }
        let root = backend.host.project(&backend.window).ok().map(|p| p.root.clone());
        let sdks = detected(kind, root, cx);
        let current = draft.read(cx).get(key, scope);
        let current = current.as_str().unwrap_or_default().to_owned();
        let default = crate::locale::text(default);
        let shown = if current.is_empty() {
            default.to_string()
        } else {
            sdks.iter().flatten().find(|s| s.path.to_string_lossy() == current).map_or(current.clone(), sdk_label)
        };
        let muted = cx.theme().muted_foreground;
        let draft = draft.clone();
        let menu = move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let mut choices = vec![(default.to_string(), String::new())];
            choices.extend(sdks.iter().flatten().map(|s| (sdk_label(s), s.path.to_string_lossy().into_owned())));
            for (label, path) in choices {
                let draft = draft.clone();
                let checked = path == current;
                menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(move |_, _, cx| {
                    draft.update(cx, |d: &mut Draft, cx| d.set(key, Json::String(path.clone()), scope, cx));
                }));
            }
            menu
        };
        div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                Button::new(SharedString::from(format!("sdk-{key}")))
                    .label(shown)
                    .small()
                    .outline()
                    .dropdown_caret(true)
                    .dropdown_menu(menu),
            )
            .when(sdks_pending(kind, cx), |row| {
                row.child(div().text_color(muted).child(crate::locale::text("Detecting…")))
            })
            .into_any_element()
    })
}

/// The Java versions Download JDK offers (Temurin's long-term releases).
pub const DOWNLOADABLE_JDKS: [u32; 5] = [25, 21, 17, 11, 8];

/// Download JDK: a menu of Java versions; the chosen one downloads into the app's JDK folder, which every
/// JDK picker lists once it is there.
pub(super) fn jdk_download() -> crate::settings::Opt {
    crate::settings::Opt::custom("Download JDK", &["download jdk", "temurin", "install jdk"], |draft, _, _, cx| {
        let window = draft.read(cx).backend().window.clone();
        let menu = move |mut menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            for version in DOWNLOADABLE_JDKS {
                let window = window.clone();
                menu = menu.item(
                    PopupMenuItem::new(crate::locale::message(
                        "JDK {version} (Eclipse Temurin)",
                        "version",
                        &version.to_string(),
                    ))
                    .on_click(move |_, _, cx| download_jdk(&window, version, cx)),
                );
            }
            menu
        };
        Button::new("sdk-download-jdk")
            .debug_selector(|| "sdk-download-jdk".into())
            .label(crate::locale::text("Download JDK\u{2026}"))
            .small()
            .outline()
            .dropdown_caret(true)
            .dropdown_menu(menu)
            .into_any_element()
    })
}

/// Downloads JDK `version` with the progress and result of the workspace window `window` (the backend's window id).
pub fn download_jdk(window: &str, version: u32, cx: &mut App) {
    let workspaces = crate::workspace::Workspace::open_windows(cx);
    let ws = workspaces
        .iter()
        .filter_map(|w| w.upgrade())
        .find(|w| &*w.read(cx).backend().window == window)
        .or_else(|| workspaces.iter().find_map(|w| w.upgrade()));
    if let Some(ws) = ws {
        let prompts = ws.read(cx).tool_prompts().clone();
        prompts.update(cx, |p, cx| p.download_jdk(version, false, cx));
    }
}

/// Drops the detected SDKs of `kind`: the next picker detects them again (a JDK was added from disk).
pub(crate) fn forget_detected(kind: SdkKind, cx: &mut App) {
    cx.default_global::<Detected>().entries.retain(|(k, _, _)| *k != kind);
    cx.refresh_windows();
}

fn sdks_pending(kind: SdkKind, cx: &App) -> bool {
    cx.try_global::<Detected>().is_some_and(|d| d.entries.iter().any(|(k, _, list)| *k == kind && list.is_none()))
}

pub(crate) fn sdk_label(sdk: &Sdk) -> String {
    let version = sdk.version.as_deref().filter(|v| !sdk.name.contains(*v));
    let name = match version {
        Some(v) => format!("{} {v}", sdk.name),
        None => sdk.name.clone(),
    };
    let source = if sdk.source == "JAVA_HOME" { " (JAVA_HOME)" } else { "" };
    format!("{name}{source} — {}", sdk.path.to_string_lossy())
}
