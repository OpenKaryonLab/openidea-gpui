//! Preview a JetBrains settings export entirely in memory. No entry is extracted or interpreted
//! as a destination. The caller stages selected categories in the normal Settings draft.

use ide_core::{IdeError, IdeResult};
use quick_xml::{Reader, XmlVersion, events::Event};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

#[derive(Default, Debug)]
pub struct Preview {
    pub shortcuts: BTreeMap<String, Vec<String>>,
    pub editor: BTreeMap<&'static str, serde_json::Value>,
    pub templates: BTreeMap<String, Template>,
    pub skipped: Vec<String>,
}

#[derive(Default, Debug)]
pub struct Template {
    pub group: String,
    pub abbrev: String,
    pub description: String,
    pub body: String,
    pub contexts: Vec<String>,
    pub variables: Vec<Variable>,
}

#[derive(Debug)]
pub struct Variable {
    pub name: String,
    pub expression: String,
    pub default_value: String,
    pub skip_if_defined: bool,
}

const MAX_ENTRY: u64 = 4 << 20;
const MAX_TOTAL: u64 = 32 << 20;

pub fn preview(path: &Path) -> IdeResult<Preview> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 64 << 20 {
        return Err(IdeError::invalid("Choose a settings.zip file of at most 64 MiB."));
    }
    let invalid = || IdeError::invalid("Invalid or unsafe settings.zip archive.");
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|_| invalid())?;
    if zip.is_empty() || zip.len() > 4096 {
        return Err(invalid());
    }
    let mut remaining = MAX_TOTAL;
    let mut out = Preview::default();
    // The editor font settings win over a colour scheme's font, and only the active scheme's counts.
    let (mut editor_font, mut schemes, mut active) = (BTreeMap::new(), Vec::new(), None);
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|_| invalid())?;
        let name = entry.name().map_err(|_| invalid())?.into_owned();
        if name.contains(['\\', ':'])
            || name.split('/').any(|s| s == "..")
            || name.len() > 1024
            || entry.enclosed_name().is_none()
            || entry.is_symlink()
        {
            return Err(invalid());
        }
        if entry.is_dir() {
            continue;
        }
        let mut parts = name.rsplit('/');
        let filename = parts.next().unwrap_or_default();
        let dir = parts.next().unwrap_or_default();
        if !(filename.ends_with(".xml") || filename.ends_with(".icls"))
            || !matches!(dir, "templates" | "keymaps" | "colors" | "options" | "")
        {
            out.skipped.push(name);
            continue;
        }
        let limit = remaining.min(MAX_ENTRY);
        let mut xml = String::new();
        if entry.size() > limit || entry.take(limit + 1).read_to_string(&mut xml).is_err() || xml.len() as u64 > limit {
            out.skipped.push(format!("{name} (too large or not text)"));
            continue;
        }
        remaining -= xml.len() as u64;
        // A file is taken whole or not at all.
        let mut part = Preview::default();
        let Ok(scheme) = parse(&name, &xml, out.templates.len() + out.skipped.len(), &mut part) else {
            out.skipped.push(format!("{name} (invalid XML)"));
            continue;
        };
        for (id, keys) in part.shortcuts {
            let list = out.shortcuts.entry(id).or_default();
            for k in keys {
                if !list.contains(&k) {
                    list.push(k);
                }
            }
        }
        if name == "options/colors.scheme.xml" {
            active = scheme;
        } else if name.starts_with("colors/") {
            schemes.push((name, scheme, part.editor));
        } else {
            editor_font.extend(part.editor);
        }
        out.templates.extend(part.templates);
        out.skipped.extend(part.skipped);
    }
    // Without the active scheme's name, a lone scheme is the one in use.
    let lone = schemes.len() == 1;
    for (name, scheme, font) in schemes {
        if (lone && active.is_none()) || (active.is_some() && scheme == active) {
            out.editor.extend(font);
        } else if !font.is_empty() {
            let why =
                if active.is_some() { "not the active colour scheme" } else { "the active colour scheme is unknown" };
            out.skipped.push(format!("{name} ({why})"));
        }
    }
    out.editor.extend(editor_font);
    Ok(out)
}

/// Only the editor font settings and colour schemes name the editor font; other `options/*.xml`
/// files (console, terminal, presentation) use the same option names for their own fonts.
fn font_file(path: &str) -> bool {
    path == "options/editor-font.xml" || path.starts_with("colors/")
}

/// Parses one file into `out`. Returns the colour scheme the file names: its own for a scheme, the active one
/// for `options/colors.scheme.xml`.
fn parse(path: &str, xml: &str, seen: usize, out: &mut Preview) -> IdeResult<Option<String>> {
    let invalid = || IdeError::invalid(format!("Invalid settings XML in {path}."));
    let mut reader = Reader::from_str(xml);
    let mut depth: usize = 0;
    let mut group = String::from("Imported");
    let mut action = String::new();
    let mut template = None;
    let mut recognized = false;
    let mut root = false;
    let mut scheme = None;
    loop {
        let event = reader.read_event().map_err(|_| invalid())?;
        match event {
            Event::Start(ref tag) | Event::Empty(ref tag) => {
                if depth == 0 && std::mem::replace(&mut root, true) {
                    return Err(invalid());
                }
                if depth > 64 || seen + out.templates.len() + out.skipped.len() > 8192 {
                    return Err(invalid());
                }
                let name = tag.local_name().as_ref().to_owned();
                let mut attrs = BTreeMap::new();
                for a in tag.attributes() {
                    let a = a.map_err(|_| invalid())?;
                    let value = a.normalized_value(XmlVersion::Implicit1_0).map_err(|_| invalid())?;
                    attrs.insert(a.key.local_name().as_ref().to_owned(), value.into_owned());
                }
                let attr = |key: &str| attrs.get(key).map(String::as_str).unwrap_or("");
                // The group and action names are repeated in the preview for each child.
                // Bound both so one long attribute cannot multiply the archive's memory footprint.
                if attr("id").len() > 512 || attr("group").len() > 512 || attr("name").len() > 1024 {
                    return Err(invalid());
                }
                match name.as_str() {
                    "action" => action = attr("id").to_owned(),
                    "keyboard-shortcut" => {
                        let id = action_id(&action);
                        let keys = shortcut(attr("first-keystroke"), attr("second-keystroke"));
                        if let (Some(id), Some(keys)) = (id, keys) {
                            let list = out.shortcuts.entry(id.into()).or_default();
                            if list.len() >= 128 {
                                return Err(invalid());
                            }
                            if !list.contains(&keys) {
                                list.push(keys);
                            }
                        } else {
                            out.skipped.push(format!("{path} · {action} (unsupported shortcut)"));
                        }
                        recognized = true;
                    }
                    "templateSet" if !attr("group").is_empty() => group = attr("group").to_owned(),
                    "scheme" if depth == 0 && path.starts_with("colors/") => scheme = Some(attr("name").to_owned()),
                    "global_color_scheme" if path == "options/colors.scheme.xml" => {
                        scheme = Some(attr("name").to_owned());
                        recognized = true;
                    }
                    "template" => {
                        recognized = true;
                        if attr("name").is_empty() || attr("value").is_empty() || attr("deactivated") == "true" {
                            out.skipped.push(format!("{path} · {} (inactive or incomplete template)", attr("name")));
                        } else {
                            template = Some(Template {
                                group: group.clone(),
                                abbrev: attr("name").into(),
                                description: attr("description").into(),
                                body: attr("value").into(),
                                ..Template::default()
                            });
                        }
                    }
                    "variable" => {
                        if let Some(t) = &mut template {
                            if t.variables.len() >= 512 {
                                return Err(invalid());
                            }
                            t.variables.push(Variable {
                                name: attr("name").into(),
                                expression: attr("expression").into(),
                                default_value: attr("defaultValue").into(),
                                skip_if_defined: attr("alwaysStopAt") == "false",
                            });
                        }
                    }
                    "option" if template.is_some() => {
                        if attr("value") == "true"
                            && let Some(t) = &mut template
                        {
                            if t.contexts.len() >= 512 {
                                return Err(invalid());
                            }
                            let context = attr("name").to_ascii_lowercase();
                            t.contexts.push(match context.as_str() {
                                "other" | "everywhere" => "any".into(),
                                "js" => "javascript".into(),
                                "ts" => "typescript".into(),
                                _ => context,
                            });
                        }
                    }
                    "option" if font_file(path) => {
                        let value = attr("value").trim();
                        match attr("name") {
                            "FONT_FAMILY" | "EDITOR_FONT_NAME" | "EDITOR_FONT_FAMILY"
                                if !value.is_empty() && value.len() <= 256 =>
                            {
                                out.editor.insert("editor.fontFamily", value.into());
                                recognized = true;
                            }
                            "FONT_SIZE" | "EDITOR_FONT_SIZE" => {
                                if let Some(size) = value.parse::<f32>().ok().filter(|s| (6.0..=72.0).contains(s)) {
                                    out.editor.insert("editor.fontSize", size.into());
                                } else {
                                    out.skipped.push(format!("{path} · invalid font size"));
                                }
                                recognized = true;
                            }
                            _ => {}
                        }
                    }
                    _ => {}
                }
                if matches!(event, Event::Start(_)) {
                    depth += 1;
                } else if name == "template" {
                    finish_template(&mut template, out);
                }
            }
            Event::End(tag) => {
                depth = depth.checked_sub(1).ok_or_else(invalid)?;
                match tag.local_name().as_ref() {
                    "template" => finish_template(&mut template, out),
                    "action" => action.clear(),
                    _ => {}
                }
            }
            Event::DocType(_) => return Err(invalid()),
            Event::Eof if depth == 0 && root => break,
            Event::Eof => return Err(invalid()),
            _ => {}
        }
    }
    if !recognized {
        out.skipped.push(path.to_owned());
    }
    Ok(scheme)
}

fn finish_template(template: &mut Option<Template>, out: &mut Preview) {
    if let Some(mut t) = template.take() {
        if t.contexts.is_empty() {
            t.contexts.push("any".into());
        }
        let hash = blake3::hash(format!("{}\0{}", t.group, t.abbrev).as_bytes());
        out.templates.insert(format!("jetbrains-{hash}"), t);
    }
}

/// This app's action (`keymapOverrides` id) for an IDEA action id.
pub fn action_id(action: &str) -> Option<&'static str> {
    Some(match action {
        "SaveAll" | "SaveDocument" => "file.save",
        "OpenFile" => "file.openProject",
        "ShowSettings" => "file.settings",
        "CloseContent" => "editor.closeTab",
        "ReopenClosedTab" => "editor.reopenClosedTab",
        "GotoAction" => "navigate.findAction",
        "GotoClass" => "navigate.gotoClass",
        "GotoFile" => "navigate.gotoFile",
        "GotoSymbol" => "navigate.gotoSymbol",
        "GotoLine" => "navigate.gotoLine",
        "GotoDeclaration" => "navigate.declaration",
        "GotoImplementation" => "navigate.implementation",
        "GotoTypeDeclaration" => "navigate.typeDeclaration",
        "RecentFiles" => "navigate.recentFiles",
        "RecentLocations" => "navigate.recentLocations",
        "Find" => "find.inFile",
        "Replace" => "find.replaceInFile",
        "FindInPath" => "find.inPath",
        "ReplaceInPath" => "find.replaceInPath",
        "FindUsages" => "find.usages",
        "ShowIntentionActions" => "code.showIntentions",
        "ReformatCode" => "code.reformat",
        "OptimizeImports" => "code.optimizeImports",
        "CommentByLineComment" => "code.commentLine",
        "CommentByBlockComment" => "code.commentBlock",
        "RenameElement" => "refactor.rename",
        "EditorDuplicate" => "code.duplicateLine",
        "EditorJoinLines" => "code.joinLines",
        "EditorToggleCase" => "code.toggleCase",
        "EditorIncreaseFontSize" => "editor.increaseFontSize",
        "EditorDecreaseFontSize" => "editor.decreaseFontSize",
        "EditorResetFontSize" => "editor.resetFontSize",
        "ActivateTerminalToolWindow" => "toolwindow.terminal",
        "ConsoleView.ClearAll" => "console.clearAll",
        _ => return None,
    })
}

fn shortcut(first: &str, second: &str) -> Option<String> {
    let stroke = |s: &str| {
        let lower = s.to_ascii_lowercase();
        let mut parts = lower.split_whitespace();
        let key = parts.next_back()?;
        let mut keys = Vec::new();
        for modifier in parts {
            keys.push(
                match modifier {
                    "ctrl" | "control" => "Ctrl",
                    "meta" | "cmd" | "command" => "Meta",
                    "alt" | "option" => "Alt",
                    "shift" => "Shift",
                    _ => return None,
                }
                .to_owned(),
            );
        }
        keys.push(match key {
            "slash" => "/".into(),
            "back_slash" => "\\".into(),
            "comma" => ",".into(),
            "minus" => "-".into(),
            "period" => ".".into(),
            "equals" => "=".into(),
            "open_bracket" => "[".into(),
            "close_bracket" => "]".into(),
            "semicolon" => ";".into(),
            "back_space" => "Backspace".into(),
            "page_up" => "PageUp".into(),
            "page_down" => "PageDown".into(),
            "enter" | "space" | "tab" | "up" | "down" | "left" | "right" | "delete" | "escape" | "home" | "end" => {
                format!("{}{}", key[..1].to_ascii_uppercase(), &key[1..])
            }
            _ if key.len() == 1 && key.is_ascii()
                || key.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n)) =>
            {
                key.to_ascii_uppercase()
            }
            _ => return None,
        });
        Some(keys.join("+"))
    };
    let first = stroke(first)?;
    Some(if second.is_empty() { first } else { format!("{first} {}", stroke(second)?) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn archive(entries: &[(&str, &str)]) -> tempfile::NamedTempFile {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let mut zip = zip::ZipWriter::new(&mut file);
        for (name, text) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        file
    }

    #[test]
    fn lists_shortcuts_editor_and_templates_without_extracting() {
        let file = archive(&[
            (
                "keymaps/custom.xml",
                r#"<keymap><action id="GotoFile"><keyboard-shortcut first-keystroke="control shift N"/></action><action id="EditorDuplicate"><keyboard-shortcut first-keystroke="control D"/></action><action id="Unknown"><keyboard-shortcut first-keystroke="alt X"/></action></keymap>"#,
            ),
            ("options/editor-font.xml", r#"<application><option name="FONT_SIZE" value="17"/></application>"#),
            (
                "templates/group.xml",
                r#"<templateSet group="Rust"><template name="out" value="println!(&quot;$END$&quot;);"><variable name="arg"/><context><option name="RUST" value="true"/></context></template></templateSet>"#,
            ),
            ("plugins.txt", "ignore"),
        ]);
        let plan = preview(file.path()).unwrap();
        assert_eq!(plan.shortcuts["navigate.gotoFile"], ["Ctrl+Shift+N"]);
        assert_eq!(plan.shortcuts["code.duplicateLine"], ["Ctrl+D"]);
        assert_eq!(plan.editor["editor.fontSize"], 17.0);
        let t = plan.templates.values().next().unwrap();
        assert_eq!(t.body, "println!(\"$END$\");");
        assert_eq!(t.contexts, ["rust"]);
        assert_eq!(t.variables[0].name, "arg");
        assert_eq!(plan.skipped.len(), 2);
        assert_eq!(preview(file.path()).unwrap().templates.keys().next(), plan.templates.keys().next());
    }

    #[test]
    fn rejects_unsafe_paths_and_skips_broken_or_oversized_xml() {
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("settings.zip");
        std::fs::write(&broken, "bad").unwrap();
        assert!(preview(&broken).is_err());
        assert!(preview(archive(&[("../outside.xml", "<app/>")]).path()).is_err());
        let big = format!("<application>{}</application>", " ".repeat(MAX_ENTRY as usize));
        let keymap =
            r#"<keymap><action id="GotoFile"><keyboard-shortcut first-keystroke="control shift N"/></action><bad"#;
        let plan = preview(
            archive(&[
                ("options/a.xml", "<unclosed>"),
                ("options/b.xml", "<!DOCTYPE xml><app/>"),
                ("options/c.xml", &big),
                ("keymaps/k.xml", keymap),
                ("options/editor-font.xml", r#"<application><option name="FONT_SIZE" value="15"/></application>"#),
            ])
            .path(),
        )
        .unwrap();
        assert_eq!(plan.editor["editor.fontSize"], 15.0);
        assert!(plan.shortcuts.is_empty(), "a broken file is not taken in part");
        for name in ["options/a.xml", "options/b.xml", "options/c.xml", "keymaps/k.xml"] {
            assert!(plan.skipped.iter().any(|s| s.starts_with(name)), "{name} is listed");
        }
    }

    #[test]
    fn the_editor_font_wins_over_schemes_and_only_the_active_scheme_counts() {
        let font = r#"<application><component name="DefaultFont"><option name="FONT_SIZE" value="15"/><option name="FONT_FAMILY" value="Iosevka"/></component></application>"#;
        let scheme = |name: &str, size: &str| {
            format!(
                r#"<scheme name="{name}"><option name="EDITOR_FONT_SIZE" value="{size}"/><option name="EDITOR_FONT_NAME" value="{name} Mono"/></scheme>"#
            )
        };
        let (light, dark) = (scheme("Light", "11"), scheme("Dark", "13"));
        let active = r#"<application><component name="EditorColorsManagerImpl"><global_color_scheme name="Dark"/></component></application>"#;
        let plan = preview(archive(&[("options/editor-font.xml", font), ("colors/Dark.icls", &dark)]).path()).unwrap();
        assert_eq!(plan.editor["editor.fontSize"], 15.0);
        assert_eq!(plan.editor["editor.fontFamily"], "Iosevka");
        let plan = preview(
            archive(&[
                ("colors/Dark.icls", &dark),
                ("colors/Light.icls", &light),
                ("options/colors.scheme.xml", active),
            ])
            .path(),
        )
        .unwrap();
        assert_eq!(plan.editor["editor.fontSize"], 13.0);
        assert_eq!(plan.editor["editor.fontFamily"], "Dark Mono");
        assert_eq!(plan.skipped, ["colors/Light.icls (not the active colour scheme)"]);
        let plan = preview(archive(&[("colors/Dark.icls", &dark), ("colors/Light.icls", &light)]).path()).unwrap();
        assert!(plan.editor.is_empty(), "{:?}", plan.editor);
    }

    #[test]
    fn font_keys_come_only_from_the_editor_font_and_schemes() {
        let font = |size: &str| {
            format!(
                r#"<application><component><option name="FONT_SIZE" value="{size}"/><option name="FONT_FAMILY" value="Console {size}"/></component></application>"#
            )
        };
        let (console, terminal) = (font("21"), font("9"));
        let plan = preview(
            archive(&[("options/console-font.xml", &console), ("options/terminal-font.xml", &terminal)]).path(),
        )
        .unwrap();
        assert!(plan.editor.is_empty());
        let scheme = r#"<scheme name="Dark"><option name="EDITOR_FONT_SIZE" value="13"/><option name="EDITOR_FONT_NAME" value="Fira Code"/></scheme>"#;
        let plan =
            preview(archive(&[("options/console-font.xml", &console), ("colors/Dark.icls", scheme)]).path()).unwrap();
        assert_eq!(plan.editor["editor.fontSize"], 13.0);
        assert_eq!(plan.editor["editor.fontFamily"], "Fira Code");
    }
}
