//! Enter in YAML where the end of the line says more than `key:` or `-` (`yamlIndent` of the web's `languages.ts`):
//! a list item's key, a comment after the key, a block scalar's header, and a key whose children are already below.

use crate::doccomment::Enter;

/// The end of the code of `line`: where a comment starts, else its trimmed end. And whether a comment was found.
fn code_end(line: &str) -> (usize, bool) {
    let mut quote = None;
    let mut prev = ' ';
    for (i, c) in line.char_indices() {
        match quote {
            Some(q) if c == q && prev != '\\' => quote = None,
            Some(_) => {}
            None if c == '#' && prev.is_whitespace() => return (line[..i].trim_end().len(), true),
            None if matches!(c, '"' | '\'') && matches!(prev, ' ' | '\t' | '[' | '{' | ',') => quote = Some(c),
            None => {}
        }
        prev = c;
    }
    (line.trim_end().len(), false)
}

fn blank(line: &str) -> usize {
    line.len() - line.trim_start_matches([' ', '\t']).len()
}

/// Where the text after the indent and the `- ` markers of list items starts.
fn content(line: &str) -> usize {
    let mut at = blank(line);
    while let Some(rest) = line[at..].strip_prefix('-') {
        let gap = blank(rest);
        if gap == 0 {
            break;
        }
        at += 1 + gap;
    }
    at
}

/// Whether `code` is a mapping key with nothing beside it.
fn is_empty_key(code: &str) -> bool {
    let Some(key) = code.strip_suffix(':').map(str::trim_end) else { return false };
    match key.chars().next() {
        None | Some('{' | '[' | '#' | '|' | '>') => false,
        Some(q @ ('"' | '\'')) => key.len() > 1 && key[1..].find(q) == Some(key.len() - 2),
        Some(_) => !key.contains(": "),
    }
}

/// `key: |`, `- >-`: the header of a block scalar.
fn is_block_header(code: &str) -> bool {
    let Some(at) = code.rfind(['|', '>']) else { return false };
    let before = code[..at].trim_end();
    code[at + 1..].chars().all(|c| matches!(c, '+' | '-' | '1'..='9'))
        && before.len() < at
        && (before.ends_with(':') || before.ends_with('-'))
}

/// The line break for Enter at `caret`, or `None` where the editor's own rule already does it.
pub fn enter(text: &str, caret: usize, unit: &str) -> Option<Enter> {
    let start = text[..caret].rfind('\n').map_or(0, |i| i + 1);
    let end = text[caret..].find('\n').map_or(text.len(), |i| caret + i);
    if !text[caret..end].trim().is_empty() {
        return None;
    }
    let line = &text[start..caret];
    let (code_end, comment) = code_end(line);
    let code = &line[..code_end];
    let at = content(code);
    let indent = if is_empty_key(&code[at..]) {
        let column = line[..at].chars().count();
        // A list of the key may stand in the key's own column.
        let child = text[end..].split('\n').map(str::trim_end).find(|l| {
            let l = l.trim_start();
            !l.is_empty() && !l.starts_with('#')
        });
        let child = child.filter(|l| {
            let of = l[..blank(l)].chars().count();
            of > column || (of == column && l[blank(l)..].starts_with('-') && at == blank(line))
        });
        match child {
            Some(l) => l[..blank(l)].to_owned(),
            None => format!("{}{unit}", line[..at].replace('-', " ")),
        }
    } else if is_block_header(code) {
        format!("{}{unit}", line[..at].replace('-', " "))
    } else if comment {
        line[..blank(line)].to_owned()
    } else {
        return None;
    };
    let insert = format!("\n{indent}");
    Some(Enter { range: caret..end, caret: caret + insert.len(), insert })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(text: &str, unit: &str) -> Option<String> {
        let at = text.find('¦').unwrap();
        let mut text = text.replacen('¦', "", 1);
        let e = enter(&text, at, unit)?;
        text.replace_range(e.range, &e.insert);
        text.insert(e.caret, '¦');
        Some(text)
    }

    #[test]
    fn a_key_without_a_value_opens_a_level() {
        for (from, to) in [
            ("person:¦", "person:\n  ¦"),
            ("数据库:¦", "数据库:\n  ¦"),
            ("\"server:port\":¦", "\"server:port\":\n  ¦"),
            ("items:\n  - - name:¦", "items:\n  - - name:\n        ¦"),
            ("person: # name¦", "person: # name\n  ¦"),
            ("person:\n  address:\n    - addr1:¦", "person:\n  address:\n    - addr1:\n        ¦"),
            ("server:   ¦", "server:   \n  ¦"),
            ("server:   # config¦", "server:   # config\n  ¦"),
            ("items:\n  - name: # user¦", "items:\n  - name: # user\n      ¦"),
        ] {
            assert_eq!(typed(from, "  ").as_deref(), Some(to), "{from}");
        }
        let four = "spring:\n    datasource:";
        assert_eq!(typed(&format!("{four}¦"), "    ").unwrap(), format!("{four}\n        ¦"));
    }

    #[test]
    fn a_new_line_joins_the_children_below() {
        for (from, to) in [
            ("server:¦\n  port: 8080", "server:\n  ¦\n  port: 8080"),
            ("server: # config¦\n    port: 8080", "server: # config\n    ¦\n    port: 8080"),
            ("a:\n  b:¦\n  # note\n    c: 1", "a:\n  b:\n    ¦\n  # note\n    c: 1"),
            ("items:¦\n- a", "items:\n¦\n- a"),
            ("items:¦\n  - a", "items:\n  ¦\n  - a"),
            ("server:¦\nport: 1", "server:\n  ¦\nport: 1"),
            ("- a:¦\n- b", "- a:\n    ¦\n- b"),
        ] {
            assert_eq!(typed(from, "  ").as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn a_comment_does_not_count_as_a_key() {
        for (from, to) in [
            ("server:\n  # database:¦", "server:\n  # database:\n  ¦"),
            ("server: 8080 # port:¦", "server: 8080 # port:\n¦"),
            ("a:\n  port: 8080 # port¦", "a:\n  port: 8080 # port\n  ¦"),
        ] {
            assert_eq!(typed(from, "  ").as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn a_block_scalar_opens_a_level() {
        for (from, to) in [
            ("key: |¦", "key: |\n  ¦"),
            ("description: >-¦", "description: >-\n  ¦"),
            ("a: # b\n  c: | # d¦", "a: # b\n  c: | # d\n    ¦"),
        ] {
            assert_eq!(typed(from, "  ").as_deref(), Some(to), "{from}");
        }
    }

    #[test]
    fn everything_else_is_left_to_the_editor() {
        for no in [
            "name: test¦",
            "server: {}¦",
            "message: 'hello:'¦",
            "message: \"hello # world:\"¦",
            "url: https://example.com:8080¦",
            "server:¦ localhost",
            "---¦",
            "{key:¦",
            "a > b¦",
            "x: a|¦",
        ] {
            assert_eq!(typed(no, "  "), None, "{no}");
        }
    }
}
