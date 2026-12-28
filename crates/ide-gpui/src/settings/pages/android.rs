//! Languages & Frameworks › Android: the SDK the project's builds and terminals get as `ANDROID_HOME`,
//! which one that is now, and what it lacks.

use super::cmake::{PageView, part, remember};
use crate::android::preview;
use crate::backend::BackendEvent;
use crate::locale::{message, messages, text};
use crate::settings::{Draft, Opt, PageSpec, Section, groups};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _};
use gpui_kit::*;
use ide_core::IdeEvent;
use ide_host::android_env::AndroidSdkStatus;
use ide_host::ops;
use ide_host::ops::android_preview::AndroidPreviewStatus;

const SDK: &str = "languages.android.sdk";

pub(super) fn page() -> PageSpec {
    let devices: Vec<_> =
        preview::DEVICES.iter().enumerate().map(|(i, d)| (if i == 0 { "" } else { d.id }, d.name)).collect();
    let themes: Vec<(&str, &str)> =
        std::iter::once(("", "Theme of the application")).chain(preview::THEMES.iter().copied()).collect();
    PageSpec::new("languages.android", groups::LANGUAGES, "Android")
        .order(56)
        .keywords(&["android_home", "android_sdk_root", "adb", "platform-tools", "sdkmanager", "gradle"])
        .project_scope()
        .section(Section::new(
            "Android SDK",
            vec![
                Opt::text(SDK, "Android SDK location").hint(
                    "Gradle, runs and new terminals of an Android project get this folder as ANDROID_HOME, with its platform-tools on PATH. Leave empty to use sdk.dir of local.properties, else ANDROID_HOME, else the default folder.",
                ),
                part("SDK in use", SdkView::render_status),
            ],
        ))
        .section(Section::new(
            "Layout and Compose preview",
            vec![
                Opt::select("languages.android.previewDevice", "Device", &devices),
                Opt::select("languages.android.previewTheme", "Theme", &themes),
                part("Preview engine", EngineView::render_status),
            ],
        ))
}

/// The SDK the open project resolves to. Asked again when the setting is applied, the SDK or the
/// project's trust changes, and when the window gets the focus: an edited `local.properties` or a
/// run of `sdkmanager` happens outside it.
pub struct SdkView {
    draft: Entity<Draft>,
    /// `None` until the first answer; the last one shows while the next is on its way.
    answer: Option<Result<AndroidSdkStatus, String>>,
    request: usize,
    _subs: Vec<Subscription>,
}

impl PageView for SdkView {
    const KEY: &'static str = "android-sdk-status";

    fn new(draft: Entity<Draft>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        remember(cx);
        let events = draft.read(cx).backend().events.clone();
        let subs = vec![
            cx.subscribe(&events, |this: &mut Self, _, event, cx| {
                if let BackendEvent::Ide(
                    IdeEvent::AndroidSdkChanged { .. }
                    | IdeEvent::ProjectTrustChanged { .. }
                    | IdeEvent::SettingsChanged { .. },
                ) = event
                {
                    this.ask(cx);
                }
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.ask(cx);
                }
            }),
        ];
        let mut this = Self { draft, answer: None, request: 0, _subs: subs };
        this.ask(cx);
        this
    }
}

impl Render for SdkView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl SdkView {
    fn ask(&mut self, cx: &mut Context<Self>) {
        self.request += 1;
        let request = self.request;
        let backend = self.draft.read(cx).backend().clone();
        if backend.host.project(&backend.window).is_err() {
            return;
        }
        let task = backend.call(cx, |host, w| async move { ops::build::android_sdk_status(&host, &w).await });
        cx.spawn(async move |this, cx| {
            let answer = task.await.map_err(|e| e.message);
            let _ = this.update(cx, |this, cx| {
                if this.request == request {
                    this.answer = Some(answer);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Whether the value on the page is the one the project uses: not the user's setting when the project has its own.
    fn is_this_setting(&self, cx: &App) -> bool {
        let draft = self.draft.read(cx);
        let host = &draft.backend().host;
        draft.scope() != ide_workspace::SettingsScope::Global
            || host.project(&draft.backend().window).is_ok_and(|p| {
                p.settings.own().languages.android.sdk == host.global_settings.own().languages.android.sdk
            })
    }

    fn render_status(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let backend = self.draft.read(cx).backend();
        if backend.host.project(&backend.window).is_err() {
            return div().text_color(muted).child(text("Open a project to see its SDK.")).into_any_element();
        }
        let status = match &self.answer {
            None => return div().text_color(muted).child(text("Detecting…")).into_any_element(),
            Some(answer) => answer.clone(),
        };
        let shown = lines(&status, self.is_this_setting(cx));
        let command = status.ok().and_then(|s| s.install_command);
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .children(shown.sdk.map(|sdk| div().debug_selector(|| "android-sdk".into()).w_full().truncate().child(sdk)))
            .children(shown.source.map(|source| div().w_full().text_color(muted).child(source)))
            .children(
                shown.problems.into_iter().map(|p| {
                    div().debug_selector(|| "android-sdk-problem".into()).w_full().text_color(warning).child(p)
                }),
            )
            .children(command.map(|command| {
                let copied = command.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(div().min_w_0().font_family(cx.theme().mono_font_family.clone()).child(command))
                    .child(
                        Button::new("android-sdk-copy")
                            .debug_selector(|| "android-sdk-copy".into())
                            .label(text("Copy"))
                            .ghost()
                            .small()
                            .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone()))),
                    )
            }))
            .child(
                Button::new("android-sdk-check")
                    .debug_selector(|| "android-sdk-check".into())
                    .label(text("Check Again"))
                    .small()
                    .on_click(cx.listener(|this, _, _, cx| this.ask(cx))),
            )
            .into_any_element()
    }

    /// What the page shows (for tests).
    #[cfg(feature = "test-support")]
    pub fn shown(&self, cx: &App) -> Option<(Option<String>, Option<String>, Vec<String>)> {
        let shown = lines(self.answer.as_ref()?, self.is_this_setting(cx));
        Some((shown.sdk, shown.source, shown.problems))
    }
}

/// The engine and the JDK that draw layouts, and the pictures kept.
pub struct EngineView {
    draft: Entity<Draft>,
    answer: Option<Result<AndroidPreviewStatus, String>>,
}

impl PageView for EngineView {
    const KEY: &'static str = "android-preview-engine";

    fn new(draft: Entity<Draft>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        remember(cx);
        let mut this = Self { draft, answer: None };
        this.ask(false, cx);
        this
    }
}

impl Render for EngineView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl EngineView {
    /// Asks for the status, after removing the kept pictures with `clear`.
    fn ask(&mut self, clear: bool, cx: &mut Context<Self>) {
        let backend = self.draft.read(cx).backend().clone();
        let task = backend.call(cx, move |host, w| async move {
            if clear {
                ops::android_preview::android_preview_clear_cache(&host, &w).await?;
            }
            ops::android_preview::android_preview_status(&host, &w, None).await
        });
        cx.spawn(async move |this, cx| {
            let answer = task.await.map_err(|e| e.message);
            let _ = this.update(cx, |this, cx| {
                this.answer = Some(answer);
                cx.notify();
            });
        })
        .detach();
    }

    fn render_status(&mut self, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let status = match &self.answer {
            None => return div().text_color(muted).child(text("Detecting…")).into_any_element(),
            Some(Err(e)) => return div().text_color(cx.theme().warning).child(e.clone()).into_any_element(),
            Some(Ok(status)) => status,
        };
        let engine = if status.engine_installed {
            message("Android's layoutlib {version} is installed.", "version", &status.engine_version)
        } else {
            text("Not installed: the preview of a layout offers to download it.").to_string()
        };
        let jdk = match (&status.jdk_home, &status.jdk_error) {
            (Some(home), _) => message("Runs on the JDK in {path}", "path", &home.to_path_buf().display().to_string()),
            (None, Some(e)) => e.clone(),
            (None, None) => text("JDK 21 or newer is required").to_string(),
        };
        let size = format!("{:.1} MB", status.cache_bytes as f64 / (1024. * 1024.));
        let kept =
            messages("Pictures kept: {count}, {size}", &[("count", &status.cache_files.to_string()), ("size", &size)]);
        div()
            .debug_selector(|| "android-preview-engine".into())
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .child(div().w_full().child(engine))
            .child(div().w_full().text_color(muted).child(jdk))
            .child(
                div().flex().items_center().gap_2().child(div().text_color(muted).child(kept)).child(
                    Button::new("android-preview-clear")
                        .debug_selector(|| "android-preview-clear".into())
                        .label(text("Clear"))
                        .small()
                        .disabled(status.cache_files == 0 || !status.trusted)
                        .on_click(cx.listener(|this, _, _, cx| this.ask(true, cx))),
                ),
            )
            .into_any_element()
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Lines {
    sdk: Option<String>,
    source: Option<String>,
    problems: Vec<String>,
}

/// The texts for `status`; `this_setting`: whether an SDK of the setting comes from the value on the page.
fn lines(status: &Result<AndroidSdkStatus, String>, this_setting: bool) -> Lines {
    let status = match status {
        Ok(status) => status,
        Err(e) => {
            return Lines {
                problems: vec![message("Couldn't look up the Android SDK: {error}", "error", e)],
                ..Lines::default()
            };
        }
    };
    let Some(path) = &status.path else {
        let missing = text(
            "No Android SDK was found. Choose its folder, or install it with Android Studio or the Android command-line tools.",
        );
        return Lines { problems: vec![missing.to_string()], ..Lines::default() };
    };
    let mut source = match status.source.as_deref() {
        Some("setting") if this_setting => text("This setting").to_string(),
        Some("setting") => text("The project's own setting").to_string(),
        Some("localProperties") => text("sdk.dir in local.properties").to_string(),
        Some("environment") => status.variable.clone().unwrap_or_else(|| "ANDROID_HOME".to_owned()),
        _ => text("Default location").to_string(),
    };
    if !status.applied {
        source.push_str(" · ");
        source.push_str(&text("Not applied yet: needs a trusted Android project and, after a change, a Gradle sync"));
    }
    let mut problems = Vec::new();
    if let Some(gradle) = &status.gradle_path {
        problems.push(message("Gradle uses the sdk.dir of local.properties instead: {path}", "path", gradle));
    }
    if !status.missing.is_empty() {
        let packages = status.missing.join(", ");
        problems.push(if status.install_command.is_some() {
            message("The Android SDK lacks {packages}. Install with:", "packages", &packages)
        } else {
            message("The Android SDK lacks {packages}.", "packages", &packages)
        });
    }
    Lines { sdk: Some(path.clone()), source: Some(source), problems }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn found() -> AndroidSdkStatus {
        AndroidSdkStatus {
            path: Some("/sdk".into()),
            source: Some("environment".into()),
            variable: Some("ANDROID_SDK_ROOT".into()),
            applied: true,
            gradle_path: None,
            missing: Vec::new(),
            install_command: None,
        }
    }

    #[test]
    fn a_found_sdk_says_where_it_comes_from() {
        let shown = lines(&Ok(found()), true);
        assert_eq!((shown.sdk.as_deref(), shown.source.as_deref()), (Some("/sdk"), Some("ANDROID_SDK_ROOT")));
        assert!(shown.problems.is_empty());
        let setting = AndroidSdkStatus { source: Some("setting".into()), variable: None, ..found() };
        assert_eq!(lines(&Ok(setting.clone()), true).source.as_deref(), Some("This setting"));
        assert_eq!(lines(&Ok(setting), false).source.as_deref(), Some("The project's own setting"));
    }

    #[test]
    fn an_sdk_the_project_does_not_get_yet_says_so() {
        let shown = lines(&Ok(AndroidSdkStatus { applied: false, ..found() }), true);
        assert!(shown.source.unwrap().starts_with("ANDROID_SDK_ROOT · Not applied yet"));
    }

    #[test]
    fn problems_name_gradles_sdk_and_the_missing_packages() {
        let status = AndroidSdkStatus {
            gradle_path: Some("/other".into()),
            missing: vec!["platform-tools".into(), "platforms;android-36".into()],
            install_command: Some("sdkmanager …".into()),
            ..found()
        };
        let problems = lines(&Ok(status), true).problems;
        assert!(problems[0].ends_with("/other"), "{problems:?}");
        assert_eq!(problems[1], "The Android SDK lacks platform-tools, platforms;android-36. Install with:");
    }

    #[test]
    fn a_failed_lookup_is_not_a_missing_sdk() {
        let none = AndroidSdkStatus { path: None, source: None, applied: false, ..found() };
        assert!(lines(&Ok(none), true).problems[0].starts_with("No Android SDK was found"));
        assert_eq!(lines(&Err("no".into()), true).problems, ["Couldn't look up the Android SDK: no"]);
    }
}
