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

/// Substitute only after translation. Braces and non-ASCII characters in the value are literal.
pub fn message(source: &str, name: &str, value: &str) -> String {
    text(source).replace(&format!("{{{name}}}"), value)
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
    fn catalog_is_complete_for_message_parameters() {
        for (english, russian) in catalog() {
            for token in ["{file}", "{count}"] {
                assert_eq!(english.matches(token).count(), russian.matches(token).count(), "{english}");
            }
            assert!(!russian.trim().is_empty(), "{english}");
        }
    }
}
