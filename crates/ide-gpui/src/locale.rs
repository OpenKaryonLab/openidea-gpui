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
    messages(source, &[(name, value)])
}

/// [`message`] with several values, substituted in one pass so no value is read as a placeholder.
pub fn messages(source: &str, values: &[(&str, &str)]) -> String {
    let translated = text(source);
    let (mut out, mut rest) = (String::new(), translated.as_ref());
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let hit = values.iter().find(|(name, _)| after.strip_prefix(name).is_some_and(|r| r.starts_with('}')));
        out.push_str(&rest[..open]);
        match hit {
            Some((name, value)) => {
                out.push_str(value);
                rest = &after[name.len() + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out + rest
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
        fn words(text: &str) -> BTreeMap<String, usize> {
            let mut found = BTreeMap::new();
            let mut rest = text;
            while let Some(open) = rest.find('{') {
                rest = &rest[open + 1..];
                if let Some(close) = rest.find('}')
                    && !rest[..close].is_empty()
                    && rest[..close].chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    *found.entry(rest[..close].to_owned()).or_default() += 1;
                }
            }
            found
        }
        for (english, russian) in catalog() {
            assert_eq!(words(english), words(russian), "{english}");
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
