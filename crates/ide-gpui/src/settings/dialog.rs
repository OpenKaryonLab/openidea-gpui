//! The dialog itself: the kit's settings layout (sidebar with search, the page on display) over the
//! registered [`PageSpec`]s, and the Reset / Cancel / Apply / OK row bound to a [`Draft`].

use super::{Draft, Opt, PageScope, PageSpec};
use crate::backend::Backend;
use crate::locale::text as tr;
use crate::theme::metrics;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::setting::{
    NumberFieldOptions, SelectIndex, SettingField, SettingGroup, SettingItem, SettingPage, SettingSection, Settings,
    SettingsState,
};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_workspace::SettingsScope;
use serde_json::Value as Json;

/// The dialog's body: the pages and the button row.
pub struct SettingsView {
    pub draft: Entity<Draft>,
    pub state: Entity<SettingsState>,
    pages: Vec<PageSpec>,
    _draft: Subscription,
}

impl SettingsView {
    pub fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let draft = cx.new(|_| Draft::new(backend));
        let state = cx.new(|cx| SettingsState::new(window, cx));
        let pages = super::pages(cx);
        let sub = cx.observe(&draft, |_, _, cx| cx.notify());
        Self { draft, state, pages, _draft: sub }
    }

    pub fn pages(&self) -> &[PageSpec] {
        &self.pages
    }

    /// Shows the page with the id `id`.
    pub fn select(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(page_ix) = self.pages.iter().position(|p| p.id == id) else { return false };
        self.state.update(cx, |s, cx| s.set_selected_index(SelectIndex { page_ix, group_ix: None }, cx));
        true
    }

    /// The id of the page on display.
    pub fn selected(&self, cx: &App) -> Option<SharedString> {
        self.pages.get(self.state.read(cx).selected_index().page_ix).map(|p| p.id.clone())
    }

    /// Types `query` into the search box, as the user would.
    pub fn search(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        let query = SharedString::from(query.to_owned());
        self.state.update(cx, |s, cx| s.set_query(query, window, cx));
    }

    fn page(&self, spec: &PageSpec, narrow: bool) -> SettingPage {
        let scope = if spec.project_scope { PageScope::Chosen } else { PageScope::Global };
        let mut page = SettingPage::new(page_title(&spec.title)).resettable(true);
        if spec.project_scope {
            let draft = self.draft.clone();
            page = page.title_suffix(move |_, cx| scope_switch(&draft, cx));
        }
        // The page title and keywords find every option of the page.
        let mut words = vec![spec.title.clone(), page_title(&spec.title)];
        words.extend(spec.keywords.iter().cloned());
        for (gi, section) in spec.sections.iter().enumerate() {
            let mut group = SettingGroup::new();
            if let Some(title) = &section.title {
                group = group.title(tr(title));
            }
            for (oi, option) in section.options.iter().enumerate() {
                let mut item_words = words.clone();
                item_words.extend(section.title.iter().flat_map(|t| [t.clone(), tr(t)]));
                let id = format!("{}-{gi}-{oi}", spec.id);
                item_words.extend(search_words(option));
                let field = item(&self.draft, option, scope, id).keywords(item_words);
                group = group.item(if narrow { field.layout(Axis::Vertical) } else { field });
            }
            page = page.group(group);
        }
        page
    }

    fn render_settings(&self, narrow: bool) -> Settings {
        let mut settings = Settings::new("ide-settings")
            .state(&self.state)
            .sidebar_width(px(if narrow { 176. } else { 230. }))
            .small();
        let mut i = 0;
        while i < self.pages.len() {
            let group = self.pages[i].group.clone();
            let run: Vec<&PageSpec> = self.pages[i..].iter().take_while(|p| p.group == group).collect();
            i += run.len();
            let pages = run.into_iter().map(|p| self.page(p, narrow));
            settings = if group.is_empty() {
                settings.pages(pages)
            } else {
                settings.section(SettingSection::new(tr(&group)).pages(pages))
            };
        }
        settings
    }
}

/// What the search matches in `option`: its texts as written and as shown in the current language.
fn search_words(option: &Opt) -> Vec<SharedString> {
    let mut texts = option.search_texts();
    texts.extend(option.hint_text().cloned());
    let shown: Vec<SharedString> = texts.iter().map(|word| tr(word)).collect();
    texts.into_iter().chain(shown).collect()
}

/// The choices of a select as shown: fixed labels translated, the stored values untouched.
fn choices(options: &[(SharedString, SharedString)], translate: bool) -> Vec<(SharedString, SharedString)> {
    options
        .iter()
        .map(|(v, l)| {
            (v.clone(), if translate || v.as_ref() == crate::theme::THEME_SCHEME { tr(l) } else { l.clone() })
        })
        .collect()
}

/// A page title may have its own Russian text where the menu's word for the same English is a verb.
fn page_title(title: &str) -> SharedString {
    crate::locale::text_in_context("settings page", title)
}

/// Global / This project, for pages that store per project.
fn scope_switch(draft: &Entity<Draft>, cx: &App) -> AnyElement {
    let d = draft.read(cx);
    let (scope, has_project) = (d.scope(), d.has_project());
    let button = |id: &'static str, label: &'static str, value: SettingsScope| {
        let draft = draft.clone();
        Button::new(id)
            .label(tr(label))
            .xsmall()
            .when(scope == value, |b| b.primary())
            .when(scope != value, |b| b.ghost())
            .disabled(value == SettingsScope::Project && !has_project)
            .on_click(move |_, _, cx| draft.update(cx, |d, cx| d.set_scope(value, cx)))
    };
    div()
        .flex()
        .gap_1()
        .child(button("settings-scope-global", "Global", SettingsScope::Global))
        .child(button("settings-scope-project", "This project", SettingsScope::Project))
        .into_any_element()
}

fn as_str(v: &Json) -> SharedString {
    match v {
        Json::String(s) => s.clone().into(),
        Json::Null => SharedString::default(),
        other => other.to_string().into(),
    }
}

const PAIR_SEPARATORS: &[char] = &[';', '='];
const LIST_SEPARATORS: &[char] = &[','];

/// Backslashes are plain text except in a run right before a separator or the end of an entry: there
/// each pair stands for one backslash, and an odd one left over escapes the separator (as on a Windows
/// command line). So `\\server\share` and `C:\jdk` stay as typed.
fn backslash_run(chars: &[char], i: usize) -> usize {
    chars[i..].iter().take_while(|&&c| c == '\\').count()
}

fn escape(text: &str, separators: &[char]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' {
            let n = backslash_run(&chars, i);
            let next = chars.get(i + n);
            let doubled = next.is_none_or(|n| separators.contains(n));
            out.extend(std::iter::repeat_n('\\', if doubled { 2 * n } else { n }));
            i += n;
            continue;
        }
        if separators.contains(&c) {
            out.push('\\');
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Splits at each `sep` that no backslash escapes; the pieces keep their escapes.
fn split_unescaped<'a>(text: &'a str, sep: char, separators: &[char]) -> Vec<&'a str> {
    let chars: Vec<char> = text.chars().collect();
    let offsets: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    let (mut parts, mut start, mut i) = (Vec::new(), 0, 0);
    while i < chars.len() {
        if chars[i] == '\\' {
            let n = backslash_run(&chars, i);
            i += n;
            if n % 2 == 1 && chars.get(i).is_some_and(|c| separators.contains(c)) {
                i += 1;
            }
            continue;
        }
        if chars[i] == sep {
            parts.push(&text[start..offsets[i]]);
            start = offsets[i] + 1;
        }
        i += 1;
    }
    parts.push(&text[start..]);
    parts
}

fn unescape(text: &str, separators: &[char]) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '\\' {
            out.push(chars[i]);
            i += 1;
            continue;
        }
        let n = backslash_run(&chars, i);
        i += n;
        match chars.get(i) {
            Some(c) if separators.contains(c) => {
                out.extend(std::iter::repeat_n('\\', n / 2));
                if n % 2 == 1 {
                    out.push(*c);
                    i += 1;
                }
            }
            // An odd backslash at the end was typed, not written by `escape`: keep it.
            None => out.extend(std::iter::repeat_n('\\', n / 2 + n % 2)),
            Some(_) => out.extend(std::iter::repeat_n('\\', n)),
        }
    }
    out
}

fn join_list(v: &Json) -> SharedString {
    v.as_array()
        .map(|a| a.iter().map(|x| escape(&as_str(x), LIST_SEPARATORS)).collect::<Vec<_>>().join(", "))
        .unwrap_or_default()
        .into()
}

/// `a, b,,c ` → `["a", "b", "c"]`; `\,` stands for a comma in an entry, `\\` for a backslash before a
/// comma or at the end of an entry; other backslashes are kept.
pub fn split_list(text: &str) -> Json {
    let items = split_unescaped(text, ',', LIST_SEPARATORS).into_iter().map(str::trim).filter(|s| !s.is_empty());
    Json::Array(items.map(|s| Json::String(unescape(s, LIST_SEPARATORS))).collect())
}

fn join_pairs(v: &Json) -> SharedString {
    v.as_object()
        .map(|m| {
            let pair = |(k, v): (&String, &Json)| {
                format!("{}={}", escape(k, PAIR_SEPARATORS), escape(&as_str(v), PAIR_SEPARATORS))
            };
            m.iter().map(pair).collect::<Vec<_>>().join("; ")
        })
        .unwrap_or_default()
        .into()
}

/// `A=1; B = 2;;C` → `{"A": "1", "B": "2", "C": ""}`; `\;` and `\=` stand for those characters in a
/// name or value, `\\` for a backslash before a separator or at the end; other backslashes are kept.
pub fn split_pairs(text: &str) -> Json {
    Json::Object(
        split_unescaped(text, ';', PAIR_SEPARATORS)
            .into_iter()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|pair| {
                let parts = split_unescaped(pair, '=', PAIR_SEPARATORS);
                let value = parts.get(1).map_or("", |_| &pair[parts[0].len() + 1..]);
                (unescape(parts[0].trim(), PAIR_SEPARATORS), Json::String(unescape(value.trim(), PAIR_SEPARATORS)))
            })
            .filter(|(k, _)| !k.is_empty())
            .collect(),
    )
}

fn item(draft: &Entity<Draft>, option: &Opt, scope: PageScope, id: String) -> SettingItem {
    let get = |key: &SharedString| {
        let (draft, key) = (draft.clone(), key.clone());
        move |cx: &App| draft.read(cx).get(&key, scope)
    };
    let put = |key: &SharedString| {
        let (draft, key) = (draft.clone(), key.clone());
        move |value: Json, cx: &mut App| draft.update(cx, |d, cx| d.set(&key, value, scope, cx))
    };
    let default = |key: &SharedString| default_of(key);
    let with_hint = |item: SettingItem, hint: &Option<SharedString>| match hint {
        Some(h) => item.description(tr(h)),
        None => item,
    };
    match option {
        Opt::Toggle { key, label, hint } => {
            let (get, put) = (get(key), put(key));
            let field = SettingField::checkbox(
                move |cx| get(cx).as_bool().unwrap_or(false),
                move |v, cx| put(Json::Bool(v), cx),
            )
            .default_value(default(key).as_bool().unwrap_or(false));
            with_hint(SettingItem::new(tr(label), field), hint)
        }
        Opt::Number { key, label, min, max, step, integer, hint } => {
            let (get, put, integer) = (get(key), put(key), *integer);
            // A key without a default (a per-language override) shows unset as 0 and stores 0 as unset.
            let optional = default(key).is_null();
            let options = NumberFieldOptions { min: *min, max: *max, step: *step };
            let field = SettingField::number_input(
                options,
                move |cx| get(cx).as_f64().unwrap_or(0.),
                move |v, cx| {
                    let value = if optional && v == 0. {
                        Json::Null
                    } else if integer {
                        Json::from(v.round() as i64)
                    } else {
                        Json::from(v)
                    };
                    put(value, cx)
                },
            )
            .default_value(default(key).as_f64().unwrap_or(0.));
            with_hint(SettingItem::new(tr(label), field), hint)
        }
        Opt::Select { key, label, options, translate, hint } => {
            let (get, put) = (get(key), put(key));
            // As for numbers: the empty choice of a key without a default stores unset.
            let optional = default(key).is_null();
            let field = SettingField::scrollable_dropdown(
                choices(options, *translate),
                move |cx| as_str(&get(cx)),
                move |v, cx| put(if optional && v.is_empty() { Json::Null } else { Json::String(v.to_string()) }, cx),
            )
            .default_value(as_str(&default(key)));
            with_hint(SettingItem::new(tr(label), field), hint)
        }
        Opt::Text { key, label, hint } => {
            let (get, put) = (get(key), put(key));
            let field =
                SettingField::input(move |cx| as_str(&get(cx)), move |v, cx| put(Json::String(v.to_string()), cx))
                    .default_value(as_str(&default(key)));
            with_hint(SettingItem::new(tr(label), field), hint)
        }
        Opt::List { key, label, hint } => {
            let (get, put) = (get(key), put(key));
            // Re-joining while the user types would eat a trailing ", ": only write a changed list.
            let current = get.clone();
            let field = SettingField::input(
                move |cx| join_list(&get(cx)),
                move |v, cx| {
                    let list = split_list(&v);
                    if list != current(cx) {
                        put(list, cx)
                    }
                },
            )
            .default_value(join_list(&default(key)));
            with_hint(SettingItem::new(tr(label), field), hint)
        }
        Opt::Pairs { key, label, hint } => {
            let (get, put) = (get(key), put(key));
            let current = get.clone();
            let field = SettingField::input(
                move |cx| join_pairs(&get(cx)),
                move |v, cx| {
                    let map = split_pairs(&v);
                    if map != current(cx) {
                        put(map, cx)
                    }
                },
            )
            .default_value(join_pairs(&default(key)));
            with_hint(SettingItem::new(tr(label), field), hint)
        }
        Opt::Custom { label, render, .. } => {
            let (draft, render) = (draft.clone(), render.clone());
            let field = SettingField::render(move |_, window, cx| {
                div().id(SharedString::from(id.clone())).w_full().child(render(&draft, scope, window, cx))
            });
            SettingItem::new(tr(label), field).layout(Axis::Vertical)
        }
    }
}

/// The built-in default of `key`.
fn default_of(key: &str) -> Json {
    thread_local! {
        static DEFAULTS: Json = serde_json::to_value(ide_core::settings::Settings::default()).unwrap_or_default();
    }
    DEFAULTS.with(|d| d.pointer(&super::pointer(key)).cloned().unwrap_or(Json::Null))
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let draft = self.draft.read(cx);
        let (modified, applying, error) = (draft.modified(), draft.applying(), draft.error().map(str::to_owned));
        let theme = cx.theme();
        let reset = {
            let draft = self.draft.clone();
            Button::new("settings-reset")
                .label(tr("Reset"))
                .ghost()
                .small()
                .disabled(!modified || applying)
                .on_click(move |_, _, cx| draft.update(cx, |d, cx| d.reset(cx)))
        };
        let cancel = Button::new("settings-cancel")
            .label(tr("Cancel"))
            .small()
            .on_click(|_, window, cx| window.close_dialog(cx));
        let apply = {
            let draft = self.draft.clone();
            Button::new("settings-apply")
                .label(tr("Apply"))
                .small()
                .disabled(!modified || applying)
                .on_click(move |_, window, cx| crate::plugins::settings::apply(&draft, false, window, cx).detach())
        };
        let ok = {
            let draft = self.draft.clone();
            Button::new("settings-ok")
                .label(tr("OK"))
                .primary()
                .small()
                .disabled(applying)
                .on_click(move |_, window, cx| crate::plugins::settings::apply(&draft, true, window, cx).detach())
        };
        div()
            .key_context("SettingsDialog")
            .flex()
            .flex_col()
            .w_full()
            .h(px(600.).min((window.viewport_size().height - px(130.)).max(px(190.))))
            .child(div().flex_1().min_h_0().child(self.render_settings(window.viewport_size().width < px(760.))))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .pt_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(reset)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(metrics::fs_small())
                            .text_color(theme.danger)
                            .truncate()
                            .when_some(error, |d, e| d.child(e)),
                    )
                    .child(cancel)
                    .child(apply)
                    .child(ok),
            )
    }
}

/// Opens the dialog, at the page `page` if given.
pub fn open(backend: Backend, page: Option<&str>, window: &mut Window, cx: &mut App) {
    if let (Some(page), Some(view)) = (page, current(cx))
        && view.read(cx).draft.read(cx).backend().window == backend.window
        && view.update(cx, |v, cx| v.select(page, cx))
    {
        return;
    }
    let view = cx.new(|cx| SettingsView::new(backend, window, cx));
    if let Some(page) = page {
        view.update(cx, |v, cx| v.select(page, cx));
    }
    let focus = view.read(cx).state.read(cx).search_focus(cx);
    cx.set_global(OpenSettingsView(Some(view.downgrade())));
    window.open_dialog(cx, move |dialog, window, _| {
        dialog
            .title(tr("Settings"))
            .width(px(940.).min((window.viewport_size().width - px(28.)).max(px(260.))))
            .child(view.clone())
            .on_close(|_, _, cx| {
                cx.set_global(OpenSettingsView(None));
            })
    });
    window.focus(&focus, cx);
}

/// The Settings dialog on display, if any (for tests and for features that open it at a page).
#[derive(Default)]
pub struct OpenSettingsView(pub Option<WeakEntity<SettingsView>>);

impl Global for OpenSettingsView {}

/// The Settings view on display.
pub fn current(cx: &App) -> Option<Entity<SettingsView>> {
    cx.try_global::<OpenSettingsView>()?.0.as_ref()?.upgrade()
}

trait SearchFocus {
    fn search_focus(&self, cx: &App) -> FocusHandle;
}

impl SearchFocus for SettingsState {
    fn search_focus(&self, cx: &App) -> FocusHandle {
        use gpui_kit::Focusable as _;
        self.focus_handle(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::prelude::v1::test;

    fn j(text: &str) -> Json {
        serde_json::from_str(text).unwrap()
    }

    struct English;

    impl Drop for English {
        fn drop(&mut self) {
            crate::locale::set("en");
        }
    }

    #[test]
    fn a_russian_settings_window_translates_what_is_shown_and_keeps_what_is_stored() {
        let _restore = English;
        let select = Opt::select("terminal.cursorShape", "Cursor shape", &[("block", "Block"), ("bar", "Vertical")]);
        let Opt::Select { options, translate, .. } = &select else { unreachable!() };
        crate::locale::set("ru");
        let shown = choices(options, *translate);
        assert_eq!(shown[0], (SharedString::from("block"), SharedString::from("Блок")));
        assert_eq!(shown[1].0.as_ref(), "bar");
        assert!(search_words(&select).iter().any(|w| w.as_ref() == "Вертикальная черта"));
        let fonts = Opt::select_owned("editor.fontFamily", "Font", vec![("Block".into(), "Block".into())]);
        let Opt::Select { options, translate, .. } = &fonts else { unreachable!() };
        assert_eq!(choices(options, *translate)[0].1.as_ref(), "Block", "a font named like a choice is data");
        assert_eq!(tr("Nothing added").as_ref(), "Ничего не добавлено");
        assert_eq!(tr("Add").as_ref(), "Добавить");
        assert_eq!(crate::locale::message("Detected: {name}", "name", "gcc {name}"), "Найдено: gcc {name}");
        crate::locale::set("en");
        assert_eq!(choices(options, true)[0].1.as_ref(), "Block");
        assert_eq!(choices(&[("bar".into(), "Vertical".into())], true)[0].1.as_ref(), "Vertical");
        assert_eq!(tr("Nothing added").as_ref(), "Nothing added");
        assert!(search_words(&select).iter().all(|w| w.as_ref() != "Вертикальная черта"));
    }

    /// Names, samples and units that read the same in Russian.
    #[rustfmt::skip]
    const SAME_IN_RUSSIAN: &[&str] = &[
        "Markdown",
        "PascalCase",
        "SCREAMING_SNAKE_CASE",
        "camelCase",
        "kebab-case",
        "snake_case",
        ".NET", "Android", "Android SDK", "Composer", "Docker", "Docker Compose", "JRE", "Laravel Pint", "Maven", "PHP", "PHP-CS-Fixer",
        "composer.json", "yappi", "Cargo Check", "C/C++", "CMake", "Classic Mac OS (\\r)", "Clippy", "Detekt", "English", "Epytext",
        "GOEXPERIMENT", "GOPATH", "GOROOT", "Git", "Go", "Go SDK", "Google", "Gradle", "Gradle JVM", "HTTP",
        "HotSwap", "IntelliJ IDEA", "Pixel 8", "Pixel 9 Pro XL", "Pixel Tablet",
        "Theme.DeviceDefault", "Theme.DeviceDefault.Light", "Theme.Material", "Theme.Material.Light",
        "Theme.Material.Light.NoActionBar", "Theme.Material.NoActionBar", "JDKs", "Java", "NAME=value; NAME2=value", "NumPy", "OS", "KaryoForge",
        "Python", "Python › Black", "Python › Ruff", "RuboCop", "Ruby", "Ruby SDK", "Rust", "Rustfmt", "SDK",
        "SDKs", "SOCKS", "Swift", "TODO", "TypeScript", "Unittests", "Unity", "Windows (\\r\\n)", "Wrapper", "Xcode",
        "amd64", "android", "arm", "arm64", "cProfile", "cgo", "darwin", "freebsd", "ios", "js", "linux",
        "py-spy", "pytest", "reStructuredText", "riscv64", "wasip1", "wasm", "windows", "Русский",
    ];

    /// Every text of the registered pages as the window shows it now.
    fn shown(specs: &[PageSpec]) -> Vec<String> {
        let mut out = Vec::new();
        for spec in specs {
            out.push(page_title(&spec.title).to_string());
            for section in &spec.sections {
                out.extend(section.title.iter().map(|t| tr(t).to_string()));
                for option in &section.options {
                    out.push(tr(option.label()).to_string());
                    out.extend(option.hint_text().map(|h| tr(h).to_string()));
                    if let Opt::Select { options, translate, .. } = option {
                        out.extend(choices(options, *translate).into_iter().map(|(_, l)| l.to_string()));
                    }
                }
            }
        }
        out
    }

    fn sources(specs: &[PageSpec]) -> Vec<String> {
        let mut out = Vec::new();
        for spec in specs {
            out.push(spec.title.to_string());
            for section in &spec.sections {
                out.extend(section.title.iter().map(|t| t.to_string()));
                for option in &section.options {
                    out.push(option.label().to_string());
                    out.extend(option.hint_text().map(|h| h.to_string()));
                    if let Opt::Select { options, .. } = option {
                        out.extend(options.iter().map(|(_, l)| l.to_string()));
                    }
                }
            }
        }
        out
    }

    #[gpui_kit::test]
    fn the_registered_pages_hold_english_and_follow_the_language(cx: &mut gpui_kit::TestAppContext) {
        let _restore = English;
        crate::locale::set("ru");
        let specs = cx.update(crate::settings::pages);
        let baked: Vec<String> = sources(&specs)
            .into_iter()
            .filter(|t| t.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c)) && t != "Русский")
            .collect();
        assert!(baked.is_empty(), "specs must hold English, translated when shown: {baked:?}");

        let russian = shown(&specs);
        crate::locale::set("en");
        let english = shown(&specs);
        assert_eq!(english, sources(&specs), "English again after the switch back");
        // The labels of an owned list are data, such as the installed fonts.
        let options = specs.iter().flat_map(|s| &s.sections).flat_map(|s| &s.options);
        let data: Vec<&str> = options
            .filter_map(|o| match o {
                Opt::Select { options, translate: false, .. } => Some(options),
                _ => None,
            })
            .flatten()
            .map(|(_, label)| label.as_ref())
            .collect();
        let missing: std::collections::BTreeSet<&str> =
            russian.iter().zip(&english).filter(|(r, e)| r == e).map(|(_, e)| e.as_str()).collect();
        let forgotten: Vec<_> = missing
            .into_iter()
            .filter(|t| t.contains(char::is_alphabetic) && !SAME_IN_RUSSIAN.contains(t) && !data.contains(t))
            .collect();
        assert!(forgotten.is_empty(), "add these to data/ru.json: {forgotten:#?}");
        crate::locale::set("ru");
        assert_eq!(shown(&specs), russian, "the same Russian every time");
    }

    #[test]
    fn separators_inside_values_survive_an_edit() {
        let env = j(r#"{"PATH": "C:\\a;C:\\b", "A": "1=2"}"#);
        let text = join_pairs(&env).to_string() + "; NEW=1";
        assert_eq!(split_pairs(&text), j(r#"{"PATH": "C:\\a;C:\\b", "A": "1=2", "NEW": "1"}"#));
        let list = j(r#"["a,b", "c\\d"]"#);
        assert_eq!(split_list(&join_list(&list)), list);
        assert_eq!(split_pairs("A=1; B = 2;;C"), j(r#"{"A": "1", "B": "2", "C": ""}"#));
    }

    #[test]
    fn plain_backslashes_are_kept_as_typed() {
        assert_eq!(split_pairs(r"JAVA_HOME=C:\jdk"), j(r#"{"JAVA_HOME": "C:\\jdk"}"#));
        assert_eq!(join_pairs(&j(r#"{"JAVA_HOME": "C:\\jdk"}"#)), r"JAVA_HOME=C:\jdk");
        assert_eq!(split_list(r"C:\Java\jdk, a"), j(r#"["C:\\Java\\jdk", "a"]"#));
        assert_eq!(split_list(r"\.gen"), j(r#"["\\.gen"]"#));
        let tricky = j(r#"{"A": "x\\", "B": "\\;\\\\;y"}"#);
        assert_eq!(split_pairs(&join_pairs(&tricky)), tricky);
    }

    #[test]
    fn a_network_path_keeps_both_leading_backslashes() {
        assert_eq!(split_list(r"\\server\share, b"), j(r#"["\\\\server\\share", "b"]"#));
        assert_eq!(split_pairs(r"ROOT=\\server\share"), j(r#"{"ROOT": "\\\\server\\share"}"#));
        let list = j(r#"["\\\\server\\share", "a\\\\", "b\\,c"]"#);
        assert_eq!(join_list(&list), r"\\server\share, a\\\\, b\\\,c");
        assert_eq!(split_list(&join_list(&list)), list);
        let pairs = j(r#"{"\\\\h\\k": "\\\\server\\share", "D": "C:\\dir\\"}"#);
        assert_eq!(split_pairs(&join_pairs(&pairs)), pairs);
    }
}
