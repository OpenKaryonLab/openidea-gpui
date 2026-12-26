//! English source strings are the fallback and catalog keys. The Russian catalog lives in
//! data/ru.json. Translate at render time, never when constructing actions or settings keys.
use gpui_kit::{Menu, MenuItem, SharedString};
use std::{cell::Cell, collections::BTreeMap, sync::OnceLock};

thread_local! {
    static RUSSIAN: Cell<bool> = const { Cell::new(false) };
}

pub fn set(locale: &str) -> bool {
    let russian = locale.split(['-', '_']).next().is_some_and(|s| s.eq_ignore_ascii_case("ru"));
    gpui_kit::component::set_locale(if russian { "ru" } else { "en" });
    RUSSIAN.replace(russian) != russian
}

/// The language in effect, as a BCP 47 tag.
pub fn tag() -> &'static str {
    if RUSSIAN.get() { "ru" } else { "en" }
}

fn catalog() -> &'static BTreeMap<String, String> {
    static RU: OnceLock<BTreeMap<String, String>> = OnceLock::new();
    RU.get_or_init(|| {
        serde_json::from_str(include_str!("../data/ru.json")).expect("bundled Russian translation catalog")
    })
}

pub fn text(source: &str) -> SharedString {
    if RUSSIAN.get() {
        let key = source.strip_suffix('…').unwrap_or(source);
        if let Some(value) = catalog().get(key) {
            return if key == source { value.clone().into() } else { format!("{value}…").into() };
        }
    }
    source.to_owned().into()
}

/// The English texts shown as `translated`, so a search can find an action by its English name too.
pub fn sources(translated: &str) -> &'static [String] {
    static EN: OnceLock<BTreeMap<&'static str, Vec<String>>> = OnceLock::new();
    if !RUSSIAN.get() {
        return &[];
    }
    let english = EN.get_or_init(|| {
        let mut by_text: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for (source, value) in catalog() {
            by_text.entry(value).or_default().push(source.clone());
        }
        by_text
    });
    english.get(translated).map_or(&[], Vec::as_slice)
}

/// Substitute only after translation. Braces and non-ASCII characters in the value are literal.
pub fn message(source: &str, name: &str, value: &str) -> String {
    messages(source, &[(name, value)])
}

/// As [`message`] for several placeholders, filled in one pass so a value never meets a later placeholder.
pub fn messages(source: &str, values: &[(&str, &str)]) -> String {
    let template = text(source);
    let mut out = String::with_capacity(template.len());
    let mut rest: &str = &template;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match values.iter().find(|(name, _)| rest[1..].strip_prefix(name).is_some_and(|r| r.starts_with('}'))) {
            Some((name, value)) => {
                out.push_str(value);
                rest = &rest[name.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The `{source} ({context})` entry when the catalog has one: the same English word, another Russian one.
pub fn text_in_context(context: &str, source: &str) -> SharedString {
    let own = format!("{source} ({context})");
    let translated = text(&own);
    if translated.as_ref() == own { text(source) } else { translated }
}

/// A status kept in English and translated each time it is shown, so a language switch reaches it.
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    Fixed(&'static str),
    With(&'static str, Vec<(&'static str, String)>),
    /// A sentence of an error: the app's own fixed ones are in the catalog, anything else shows as it is.
    Error(String),
}

impl Note {
    pub fn show(&self) -> String {
        match self {
            Note::Fixed(source) => text(source).to_string(),
            Note::With(source, values) => {
                let values: Vec<(&str, &str)> = values.iter().map(|(n, v)| (*n, v.as_str())).collect();
                messages(source, &values)
            }
            Note::Error(message) => text(message).to_string(),
        }
    }
}

pub fn menus(menus: &mut [Menu]) {
    fn translate(menu: &mut Menu) {
        menu.name = text(&menu.name);
        for item in &mut menu.items {
            match item {
                MenuItem::Action { name, .. } => *name = text(name),
                MenuItem::Submenu(submenu) => translate(submenu),
                _ => {}
            }
        }
    }
    if RUSSIAN.get() {
        menus.iter_mut().for_each(translate);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_changes_only_display_text_and_restores_the_english_fallback() {
        set("en");
        let actions = || crate::keymap::keymap_actions().into_iter().map(|a| a.id).collect::<Vec<_>>();
        let original = actions();
        set("ru-RU");
        assert_eq!(text("Settings…").as_ref(), "Настройки…");
        assert_eq!(text("Trusted Locations…").as_ref(), "Доверенные каталоги…");
        assert_eq!(text("Set Background Image…").as_ref(), "Выбрать фон…");
        for &(_, label, _) in &crate::toolbar::WIDGETS {
            assert_ne!(text(label).as_ref(), label);
        }
        assert_eq!(text("Unmapped entry").as_ref(), "Unmapped entry");
        assert_eq!(
            message("Save changes to {file}?", "file", "ёж-{file}.rs"),
            "Сохранить изменения в файле «ёж-{file}.rs»?"
        );
        let menus = crate::menus::menus();
        let file = menus.iter().find(|m| m.name.as_ref() == "Файл").unwrap();
        assert!(file.items.iter().any(|i| matches!(i, MenuItem::Action { name, action, .. }
            if name.as_ref() == "Сохранить всё" && action.as_any().is::<crate::workspace::SaveAll>())));
        assert_eq!(actions(), original);
        set("en");
        assert_eq!(text("Settings…").as_ref(), "Settings…");
        assert_eq!(text("File").as_ref(), "File");
    }

    #[test]
    fn every_main_menu_entry_has_a_russian_text() {
        /// Names that read the same in Russian.
        #[rustfmt::skip]
        const SAME_IN_RUSSIAN: &[&str] = &[
            ".NET", "Subversion", "KaryoForge GPUI", "CMake", "Flutter", "Flutter Doctor", "Git", "GitHub Actions", "GitLab", "Logcat",
            "Pod Install", "Pod Update", "Pub Get", "Pub Outdated", "Pub Upgrade", "TODO", "Unity", "Vim", "Xcode",
        ];
        fn labels(menu: &Menu, out: &mut Vec<String>) {
            out.push(menu.name.to_string());
            for item in &menu.items {
                match item {
                    MenuItem::Action { name, .. } => out.push(name.to_string()),
                    MenuItem::Submenu(menu) => labels(menu, out),
                    _ => {}
                }
            }
        }
        set("en");
        let mut all = Vec::new();
        crate::menus::menus().iter().for_each(|m| labels(m, &mut all));
        set("ru");
        let missing: Vec<_> =
            all.iter().filter(|t| text(t).as_ref() == t.as_str() && !SAME_IN_RUSSIAN.contains(&t.as_str())).collect();
        set("en");
        assert!(missing.is_empty(), "add these to data/ru.json: {missing:?}");
    }

    #[test]
    fn every_tool_window_and_search_tab_has_a_russian_title() {
        const SAME_IN_RUSSIAN: &[&str] =
            &["Git", "TODO", "GitHub Actions", "Gradle", "Maven", "sbt", "Cargo", "Logcat"];
        set("ru");
        let tools = crate::workspace::ToolId::ALL.into_iter().map(|t| (t.label(), t.title()));
        let tabs = crate::everywhere::TABS.into_iter().map(|(_, label)| (label, text(label)));
        let missing: Vec<_> = tools
            .chain(tabs)
            .filter(|(english, shown)| shown.as_ref() == *english && !SAME_IN_RUSSIAN.contains(english))
            .map(|(english, _)| english)
            .collect();
        set("en");
        assert!(missing.is_empty(), "add these to data/ru.json: {missing:?}");
    }

    #[test]
    fn several_placeholders_are_filled_in_one_pass() {
        set("en");
        assert_eq!(
            messages("Remove {shortcut} from {action}", &[("shortcut", "{action}"), ("action", "Run")]),
            "Remove {action} from Run"
        );
        assert_eq!(messages("{unknown} {", &[("name", "x")]), "{unknown} {");
    }

    #[test]
    fn catalog_is_complete_for_message_parameters() {
        for (english, russian) in catalog() {
            let names = |text: &str| {
                let mut names: Vec<String> = text
                    .split('{')
                    .skip(1)
                    .filter_map(|rest| rest.split_once('}'))
                    .map(|(name, _)| name.to_owned())
                    .filter(|name| !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                    .collect();
                names.sort();
                names
            };
            assert_eq!(names(english), names(russian), "{english}");
            assert!(!russian.ends_with('…'), "{english}: text() adds the ellipsis");
            assert!(!russian.trim().is_empty(), "{english}");
        }
    }

    #[test]
    fn message_values_stay_literal() {
        set("ru");
        assert_eq!(message("Delete {name}?", "name", "{name}"), "Удалить {name}?");
        assert_eq!(message("Delete {name}?", "name", "Cancel"), "Удалить Cancel?");
        assert_eq!(
            messages("Rebase {branch} onto {target}?", &[("branch", "{target}"), ("target", "{branch}")]),
            "Перебазировать {target} на {branch}?"
        );
        set("en");
        assert_eq!(message("Delete {name}?", "name", "a"), "Delete a?");
    }
}
