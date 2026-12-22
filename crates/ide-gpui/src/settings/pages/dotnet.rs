//! Languages & Frameworks › .NET (web: `DotnetPage.tsx`): the SDK `dotnet` resolves in the project folder, the
//! `global.json` it reads and the installed SDKs. Choosing a version writes `sdk.version` to the project's `global.json`
//! at once: it is a project file, not a setting.

use crate::locale::{message, messages, text};
use crate::settings::{Draft, Opt, PageScope, PageSpec, Section, groups};
use gpui_kit::component::button::Button;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_host::ops;
use ide_sdk::Sdk;
use ide_sdk::dotnet::DotnetStatus;

pub(super) fn pages() -> Vec<PageSpec> {
    vec![
        PageSpec::new("languages.dotnet", groups::LANGUAGES, ".NET")
            .order(57)
            .keywords(&["dotnet", "sdk", "global.json", "c#", "csharp", "f#", "fsharp", "visual basic"])
            .section(Section::plain(vec![
                Opt::custom("SDK in use", &["dotnet --version"], in_use),
                Opt::custom("SDK version", &["pin", "global.json"], version)
                    .hint("Written to sdk.version in the project's global.json; its other settings are kept. dotnet applies the file's rollForward to it."),
                Opt::custom("Installed SDKs", &["dotnet --list-sdks"], installed),
            ])),
        PageSpec::new("languages.unity", groups::LANGUAGES, "Unity")
            .order(60)
            .keywords(&["unity editor", "refresh assets", "auto refresh", "save", "play mode"])
            .project_scope()
            .section(Section::plain(vec![
                Opt::toggle("languages.unity.refreshOnSave", "Refresh Unity assets after saving a file").hint(
                    "The connected Unity Editor imports changes under Assets and Packages and compiles, unless Auto Refresh is off in its preferences.",
                ),
            ])),
    ]
}

/// What `dotnet` last said about the open project (`answer` is `None` while it is asked).
#[derive(Default)]
struct State {
    /// The settings window and project asked about: opening the window again asks again.
    asked: Option<(EntityId, std::path::PathBuf)>,
    answer: Option<Result<DotnetStatus, String>>,
    /// Why pinning failed.
    error: Option<String>,
}

impl Global for State {}

fn root(draft: &Entity<Draft>, cx: &App) -> Option<std::path::PathBuf> {
    let backend = draft.read(cx).backend().clone();
    Some(backend.host.project(&backend.window).ok()?.root.clone())
}

/// Asks `dotnet` about the project, after pinning `pin` when given.
fn load(draft: &Entity<Draft>, pin: Option<String>, cx: &mut App) {
    let asked = root(draft, cx).map(|root| (draft.entity_id(), root));
    *cx.default_global::<State>() = State { asked: asked.clone(), answer: None, error: None };
    let backend = draft.read(cx).backend().clone();
    let task = backend.call(cx, move |host, w| async move {
        let pinned = match pin {
            Some(version) => ops::sdk::sdk_dotnet_pin(&host, &w, version).await.err().map(|e| e.message),
            None => None,
        };
        Ok((ops::sdk::sdk_dotnet_status(&host, &w).await, pinned))
    });
    cx.spawn(async move |cx| {
        let Ok((status, error)) = task.await else { return };
        cx.update(|cx| {
            let state = cx.default_global::<State>();
            if state.asked == asked {
                (state.answer, state.error) = (Some(status.map_err(|e| e.message)), error);
            }
            cx.refresh_windows();
        });
    })
    .detach();
}

/// The status of the open project, asking for it the first time the window shows it.
fn status(draft: &Entity<Draft>, cx: &mut App) -> Option<Result<DotnetStatus, String>> {
    let asked = Some((draft.entity_id(), root(draft, cx)?));
    if cx.default_global::<State>().asked != asked {
        load(draft, None, cx);
    }
    cx.default_global::<State>().answer.clone()
}

/// The folder an SDK is under (`/usr/share/dotnet` of `/usr/share/dotnet/sdk/10.0.100`).
fn sdk_root(sdk: &Sdk) -> String {
    sdk.path.ancestors().nth(2).unwrap_or(&sdk.path).display().to_string()
}

/// What keeps the project from using the SDK it asks for.
fn problems(status: &DotnetStatus) -> Vec<String> {
    if !status.found {
        return vec![text("dotnet was not found on PATH.").to_string()];
    }
    let mut out = Vec::new();
    let file = status.global_json.as_ref();
    let error = file.and_then(|f| f.error.as_deref());
    if let Some(error) = error {
        let line = "global.json is not valid JSON, so dotnet ignores it or fails to start: {error}";
        out.push(message(line, "error", error));
    }
    if let Some(pinned) = missing(status) {
        out.push(message("global.json asks for {version}, which is not installed.", "version", pinned));
        if let Some(effective) = &status.effective {
            out.push(message("dotnet rolls forward to {version}.", "version", effective));
        }
    }
    // An unreadable global.json is the reason already given.
    if status.effective.is_none() && error.is_none() {
        out.push(
            text(if status.sdks.is_empty() {
                "dotnet lists no SDK. Install the .NET SDK."
            } else {
                "No installed SDK satisfies global.json."
            })
            .to_string(),
        );
    }
    out
}

/// The pinned version when it is not installed.
fn missing(status: &DotnetStatus) -> Option<&str> {
    let pinned = status.global_json.as_ref()?.version.as_deref()?;
    let installed = status.sdks.iter().any(|s| s.version.as_deref() == Some(pinned));
    (!installed && !status.sdks.is_empty()).then_some(pinned)
}

fn in_use(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let answer = status(draft, cx);
    let error = cx.default_global::<State>().error.clone();
    let theme = cx.theme();
    let (muted, danger) = (theme.muted_foreground, theme.danger);
    let (shown, mut notes) = match &answer {
        None if root(draft, cx).is_none() => (text("Open a project to see its .NET SDK.").to_string(), Vec::new()),
        None => (text("Detecting…").to_string(), Vec::new()),
        Some(Ok(status)) => (status.effective.clone().unwrap_or_else(|| text("None").to_string()), problems(status)),
        Some(Err(e)) => (text("None").to_string(), vec![e.clone()]),
    };
    notes.extend(error);
    let file = answer.as_ref().and_then(|a| a.as_ref().ok()).and_then(|s| s.global_json.as_ref());
    let source = file.map(|f| match f.in_project {
        true => f.path.display().to_string(),
        false => messages(
            "{path}, from a parent folder. Choosing a version creates global.json in the project folder, which replaces it.",
            &[("path", &f.path.display().to_string())],
        ),
    });
    let policy = file.and_then(|f| f.roll_forward.as_deref()).map(|p| format!("rollForward: {p}"));
    let draft = draft.clone();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div().flex().items_center().gap_2().child(div().debug_selector(|| "dotnet-sdk".into()).child(shown)).child(
                Button::new("dotnet-refresh")
                    .label(text("Refresh"))
                    .small()
                    .on_click(move |_, _, cx| load(&draft, None, cx)),
            ),
        )
        .children(source.into_iter().chain(policy).map(|line| div().text_color(muted).child(line)))
        .children(notes.into_iter().map(|line| div().text_color(danger).child(line)))
        .into_any_element()
}

fn version(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let answer = status(draft, cx).and_then(Result::ok);
    let file = answer.as_ref().and_then(|s| s.global_json.as_ref());
    let pinned = file.and_then(|f| f.version.clone()).unwrap_or_default();
    // The first root listing a version is the one `dotnet` takes it from.
    let mut choices: Vec<String> = Vec::new();
    for version in answer.iter().flat_map(|s| &s.sdks).filter_map(|s| s.version.clone()) {
        if !choices.contains(&version) {
            choices.push(version);
        }
    }
    let shown = match answer.as_ref().and_then(missing) {
        Some(version) => message("{version} (not installed)", "version", version),
        None if pinned.is_empty() => text("Not pinned").to_string(),
        None => pinned.clone(),
    };
    let broken = file.is_some_and(|f| f.error.is_some());
    let draft = draft.clone();
    Button::new("dotnet-version")
        .debug_selector(|| "dotnet-version".into())
        .label(shown)
        .small()
        .outline()
        .dropdown_caret(true)
        .disabled(choices.is_empty() || broken)
        .dropdown_menu(move |mut menu: PopupMenu, _, _| {
            for version in choices.clone() {
                let draft = draft.clone();
                let checked = version == pinned;
                menu = menu.item(PopupMenuItem::new(version.clone()).checked(checked).on_click(move |_, _, cx| {
                    load(&draft, Some(version.clone()), cx);
                }));
            }
            menu
        })
        .into_any_element()
}

fn installed(draft: &Entity<Draft>, _: PageScope, _: &mut Window, cx: &mut App) -> AnyElement {
    let sdks = status(draft, cx).and_then(Result::ok).map(|s| s.sdks).unwrap_or_default();
    let muted = cx.theme().muted_foreground;
    let row = |sdk: &Sdk| {
        let version = sdk.version.clone().unwrap_or_default();
        div().flex().gap_2().child(version).child(div().min_w_0().truncate().text_color(muted).child(sdk_root(sdk)))
    };
    div()
        .flex()
        .flex_col()
        .children(sdks.iter().map(row))
        .when(sdks.is_empty(), |d| d.text_color(muted).child(text("None")))
        .into_any_element()
}

/// Pins `version` as choosing it in the picker does, for tests.
#[cfg(feature = "test-support")]
pub fn pin_for_test(draft: &Entity<Draft>, version: &str, cx: &mut App) {
    load(draft, Some(version.to_owned()), cx);
}

/// The SDK the page shows and what it warns about, for tests.
#[cfg(feature = "test-support")]
pub fn shown_for_test(cx: &App) -> Option<(Option<String>, Vec<String>)> {
    let status = cx.try_global::<State>()?.answer.as_ref()?.as_ref().ok()?;
    Some((status.effective.clone(), problems(status)))
}
