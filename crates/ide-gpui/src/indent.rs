//! The indent of a file: `.editorconfig`, then what the file already uses, then Code Style
//! (web `effectiveIndent`, editor/core/cm/setup.ts).

use ide_core::settings::Settings;
use ide_workspace::editorconfig::{EditorConfigProps, IndentStyle};

/// YAML: a line that ends in `key:` or `-` opens a level (the language service has no rule for it).
/// Svelte: so does an opening or branch tag of a block; a branch or closing tag after the caret goes back one.
pub fn install_rules(cx: &mut gpui_kit::App) {
    use gpui_kit::base::input::{IndentationRules, LanguageConfig};
    let rules = IndentationRules::new(regex::Regex::new(r"(:|-)\s*$").unwrap(), regex::Regex::new(r"a^").unwrap());
    gpui_kit::component::input::set_language_config("yaml", LanguageConfig::default().indentation_rules(rules), cx);
    let rules = IndentationRules::new(
        regex::Regex::new(r"[({\[]\s*$|\{\s*[#:](?:if|each|await|key|snippet|else|then|catch)\b.*\}\s*$").unwrap(),
        regex::Regex::new(r"^\s*(?:[})\]]|\{\s*[:/][a-z])").unwrap(),
    );
    gpui_kit::component::input::set_language_config("svelte", LanguageConfig::default().indentation_rules(rules), cx);
}

/// A Svelte branch or closing tag (`{:else}`, `{/if}`) just completed at `at`, alone on its line, takes the indent of
/// the tag that opens its block. Returns the blank span to replace and the new indent.
pub fn dedent_svelte(text: &str, at: usize) -> Option<(std::ops::Range<usize>, String)> {
    static TAG: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\{\s*([#:/])([a-z]+)").unwrap());
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = text[at..].find('\n').map_or(text.len(), |i| at + i);
    let content = text[line..end].trim();
    if !(content.starts_with("{:") || content.starts_with("{/")) || !content.ends_with('}') {
        return None;
    }
    let tag = TAG.captures(content)?;
    let (sigil, name) = (tag.get(1)?.as_str(), tag.get(2)?.as_str());
    if !matches!(name, "if" | "each" | "await" | "key" | "snippet" | "else" | "then" | "catch") {
        return None;
    }
    let mut open: Vec<(usize, &str)> = Vec::new();
    for tag in TAG.captures_iter(&text[..line]) {
        let (Some(whole), Some(name)) = (tag.get(0), tag.get(2)) else { continue };
        match &tag[1] {
            "#" => open.push((whole.start(), name.as_str())),
            // An unclosed block inside this one ends with it.
            "/" => {
                if let Some(i) = open.iter().rposition(|(_, n)| *n == name.as_str()) {
                    open.truncate(i);
                }
            }
            _ => {}
        }
    }
    let (from, _) = match sigil {
        "/" => open.iter().rfind(|(_, n)| *n == name),
        _ => open.last(),
    }?;
    let from = text[..*from].rfind('\n').map_or(0, |i| i + 1);
    let blank = |line: &str| line.len() - line.trim_start_matches([' ', '\t']).len();
    let indent = &text[from..from + blank(&text[from..])];
    let span = line..line + blank(&text[line..end]);
    (indent != &text[span.clone()]).then(|| (span, indent.to_string()))
}

/// The typing rules of a language definition's `[editing]` table. The editor keeps them by grammar name, so a
/// language that borrows another one's grammar keeps the rules of that grammar.
pub fn install_editing(host: &ide_host::Host, language: &str, grammar: &str, cx: &mut gpui_kit::App) {
    let Some(config) = host.languages.get(&ide_core::LanguageId::new(language)) else { return };
    let borrowed = grammar != language && host.languages.get(&ide_core::LanguageId::new(grammar)).is_some();
    if borrowed || config.editing == Default::default() {
        return;
    }
    gpui_kit::component::input::set_language_config(grammar, editing_rules(&config), cx);
}

fn editing_rules(config: &ide_language::LanguageConfig) -> gpui_kit::base::input::LanguageConfig {
    use gpui_kit::base::input::{AutoClosingPair, IndentationRules, LanguageConfig, SyntaxContext};
    let any = |list: &[String]| list.iter().map(|s| regex::escape(s)).collect::<Vec<_>>().join("|");
    let editing = &config.editing;
    let mut rules = LanguageConfig::default().quote_prefixes(editing.string_prefixes.clone());

    // The longest first: the third quote of `"""` completes that pair rather than opening another `"`.
    let mut pairs = editing.pairs.clone();
    pairs.sort_by_key(|p| std::cmp::Reverse(p.len()));
    let code = [SyntaxContext::String, SyntaxContext::Comment];
    let quotes = pairs.into_iter().map(|p| AutoClosingPair::new(p.clone(), p).not_in(code));
    let own = rules.auto_closing_pairs.take().unwrap_or_default();
    let quotes: Vec<_> = quotes.filter(|q| !own.contains(q)).collect();
    rules = rules.auto_closing_pairs(quotes.into_iter().chain(own));

    if config.ui_mode.is_some() {
        return rules;
    }
    if !editing.indent_after.is_empty() {
        // Strings are stepped over whole, and a line comment may follow the end of the code.
        let comment = config.line_comment.as_deref().filter(|c| !c.is_empty());
        let (other, tail) = match comment {
            Some(c) => {
                let first = regex::escape(&c[..c.chars().next().map_or(0, char::len_utf8)]);
                let second = c.chars().nth(1).map(|s| regex::escape(&s.to_string()));
                let alone = second.map_or(String::new(), |s| format!("|{first}[^\"'{s}]"));
                (format!("[^\"'{first}]{alone}"), format!("(?:{}.*)?", regex::escape(c)))
            }
            None => ("[^\"']".to_owned(), String::new()),
        };
        let string = r#""(?:[^"\\]|\\.)*"|'(?:[^'\\]|\\.)*'"#;
        let opens = format!(r"[({{\[]\s*$|^(?:{string}|{other})*?(?:{})\s*{tail}$", any(&editing.indent_after));
        if let (Ok(opens), Ok(closes)) = (regex::Regex::new(&opens), regex::Regex::new(r"^\s*[})\]]")) {
            rules = rules.indentation_rules(IndentationRules::new(opens, closes));
        }
    }
    if !editing.dedent_after.is_empty()
        && let Ok(ends) = regex::Regex::new(&format!(r"^\s*(?:{})\b(?:.*[^,\\\s])?\s*$", any(&editing.dedent_after)))
    {
        rules = rules.dedent_after(ends);
    }
    rules
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Indent {
    pub tab_size: usize,
    pub insert_spaces: bool,
    /// Indent width when it differs from the tab size.
    pub indent_size: Option<usize>,
}

impl Indent {
    /// The text one indent level inserts.
    pub fn unit(&self) -> String {
        if self.insert_spaces { " ".repeat(self.indent_size.unwrap_or(self.tab_size).max(1)) } else { "\t".into() }
    }

    /// The width of one level, which is what the editor's tab size means for spaces.
    pub fn width(&self) -> usize {
        self.indent_size.unwrap_or(self.tab_size).max(1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Detected {
    pub insert_spaces: bool,
    pub size: Option<usize>,
}

/// Indentation found in the text (the first 4000 lines): tabs against spaces, then the commonest step.
pub fn detect(text: &str) -> Option<Detected> {
    let (mut tabs, mut spaces, mut n, mut prev) = (0, 0, 0, 0usize);
    let mut deltas = std::collections::BTreeMap::<usize, usize>::new();
    for line in text.split('\n').take(4000) {
        if line.trim().is_empty() {
            continue;
        }
        n += 1;
        let lead = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
        if lead.starts_with('\t') {
            tabs += 1;
        } else if lead.len() >= 2 {
            spaces += 1;
        }
        if !lead.contains('\t') {
            let d = lead.len() as isize - prev as isize;
            if (2..=8).contains(&d) {
                *deltas.entry(d as usize).or_default() += 1;
            }
            prev = lead.len();
        }
    }
    if n < 2 || (tabs == 0 && spaces == 0) {
        return None;
    }
    if tabs > spaces {
        return Some(Detected { insert_spaces: false, size: None });
    }
    let size = deltas.iter().fold(None::<(usize, usize)>, |best, (&d, &c)| match best {
        Some((_, bc)) if bc >= c => best,
        _ => Some((d, c)),
    });
    Some(Detected { insert_spaces: true, size: size.map(|(d, _)| d) })
}

/// The step and style a language definition (`languages/*.toml`) gives.
pub fn convention(host: &ide_host::Host, language: &str) -> Option<(usize, bool)> {
    let config = host.languages.get(&ide_core::LanguageId::new(language))?;
    config.indent.map(|i| (i.tab_size as usize, i.insert_spaces))
}

pub fn effective(
    settings: &Settings,
    language: &str,
    known: Option<(usize, bool)>,
    editorconfig: Option<&EditorConfigProps>,
    detected: Option<Detected>,
) -> Indent {
    let editor = &settings.editor;
    let style = &editor.code_style;
    let lang = style.languages.get(language);
    let mut base = Indent {
        tab_size: lang.and_then(|l| l.tab_size).map_or(known.map_or(editor.tab_size as usize, |k| k.0), |t| t as usize),
        insert_spaces: lang.and_then(|l| l.use_tab).map_or(known.map_or(editor.insert_spaces, |k| k.1), |tab| !tab),
        indent_size: None,
    };
    base.indent_size = lang.and_then(|l| l.indent).map(|i| i as usize).filter(|i| *i != base.tab_size);
    if let (Some(d), true) = (detected, style.detect_indents) {
        base = if d.insert_spaces {
            Indent {
                tab_size: d.size.or(base.indent_size).unwrap_or(base.tab_size),
                insert_spaces: true,
                indent_size: None,
            }
        } else {
            Indent { insert_spaces: false, indent_size: None, ..base }
        };
    }
    match editorconfig {
        Some(ec) if style.editorconfig => Indent {
            tab_size: ec.indent_size.or(ec.tab_width).map_or(base.tab_size, |v| v as usize),
            insert_spaces: ec.indent_style.map_or(base.insert_spaces, |s| s == IndentStyle::Space),
            indent_size: None,
        },
        _ => base,
    }
}

/// The closing bracket just typed at `close` on an otherwise blank line takes the indent of the line that
/// holds its opener. Returns the blank span to replace and the new indent.
/// shortcut: brackets in strings and comments count, as for a plain scan; upgrade with the syntax tree.
pub fn dedent_close(text: &str, close: usize) -> Option<(std::ops::Range<usize>, String)> {
    let c = *text.as_bytes().get(close)?;
    let open = match c {
        b'}' => b'{',
        b')' => b'(',
        b']' => b'[',
        _ => return None,
    };
    let line = text[..close].rfind('\n').map_or(0, |i| i + 1);
    if !text[line..close].chars().all(|c| c == ' ' || c == '\t') {
        return None;
    }
    let mut depth = 0usize;
    let at = text.as_bytes()[..close].iter().rposition(|&b| {
        if b == c {
            depth += 1;
        } else if b == open {
            if depth == 0 {
                return true;
            }
            depth -= 1;
        }
        false
    })?;
    let from = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let indent = &text[from..from + (text[from..].len() - text[from..].trim_start_matches([' ', '\t']).len())];
    (indent != &text[line..close]).then(|| (line..close, indent.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_without_code_style_uses_its_convention() {
        let settings = Settings::default();
        let known = |l: &str| match l {
            "go" => Some((4, false)),
            "yaml" => Some((2, true)),
            "rust" => Some((4, true)),
            _ => None,
        };
        let got = |l: &str| {
            let i = effective(&settings, l, known(l), None, None);
            (i.tab_size, i.insert_spaces)
        };
        assert_eq!(got("yaml"), (2, true));
        assert_eq!(got("go"), (4, false));
        assert_eq!(got("rust"), (4, true));
        assert_eq!(got("unknown"), (settings.editor.tab_size as usize, settings.editor.insert_spaces));
    }

    #[test]
    fn detects_the_step_and_the_style() {
        let two = "a {\n  b {\n    c\n  }\n}\n";
        assert_eq!(detect(two), Some(Detected { insert_spaces: true, size: Some(2) }));
        let tabs = "a {\n\tb\n\tc\n}\n";
        assert_eq!(detect(tabs), Some(Detected { insert_spaces: false, size: None }));
        assert_eq!(detect("a\nb\n"), None);
    }

    #[test]
    fn editorconfig_wins_over_detected_and_code_style() {
        let settings = Settings::default();
        let detected = Some(Detected { insert_spaces: true, size: Some(2) });
        assert_eq!(effective(&settings, "rust", None, None, None).tab_size, 4);
        assert_eq!(effective(&settings, "rust", None, None, detected).tab_size, 2);
        let ec = EditorConfigProps { indent_style: Some(IndentStyle::Tab), indent_size: Some(8), ..Default::default() };
        let got = effective(&settings, "rust", None, Some(&ec), detected);
        assert_eq!((got.tab_size, got.insert_spaces, got.unit().as_str()), (8, false, "\t"));
    }

    #[test]
    fn closing_brace_on_a_blank_line_takes_the_indent_of_its_opener() {
        let t = "fn a() {\n    if x {\n        y();\n        }";
        let close = t.len() - 1;
        assert_eq!(dedent_close(t, close), Some((t.len() - 9..close, "    ".to_string())));
        assert_eq!(dedent_close("fn a() {\n    }", 13), Some((9..13, String::new())));
        assert_eq!(dedent_close("x = {\n  a: 1 }", 13), None);
        assert_eq!(dedent_close("{\n}", 2), None);
    }
}
