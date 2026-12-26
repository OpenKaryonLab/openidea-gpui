//! `.editorconfig` files. Completion: `root` above the first section, the properties the IDE applies
//! (`ide_workspace::editorconfig`) inside one, and the values of each after its `=`. Inspections: values the IDE does not
//! read, properties a later line of the same section overrides, and `root` inside a section.

use crate::compose::Item;
use crate::editor::DocView;
use crate::locale::{message, messages, text as tr};
use crate::pyintent::{Carried, stamp};
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use ide_core::{Diagnostic, Pos, Severity};
use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::time::Duration;

pub const INVALID_VALUE: &str = "editorconfig-invalid-value";
pub const DUPLICATE_PROPERTY: &str = "editorconfig-duplicate-property";
pub const MISPLACED_ROOT: &str = "editorconfig-misplaced-root";
pub const PRODUCERS: [&str; 3] = [INVALID_VALUE, DUPLICATE_PROPERTY, MISPLACED_ROOT];
const DELAY: Duration = Duration::from_millis(300);

pub fn applies(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == ".editorconfig")
}

const FLAG: &[&str] = &["true", "false"];

/// Every charset the IDE reads.
const CHARSETS: &[&str] = &[
    "utf-8",
    "utf-8-bom",
    "latin1",
    "utf-16le",
    "utf-16be",
    "gbk",
    "gb18030",
    "big5",
    "shift_jis",
    "euc-kr",
    "windows-1252",
    "iso-8859-1",
    "iso-8859-15",
    "koi8-r",
];

/// The properties the IDE applies, with their usual values.
const PROPERTIES: [(&str, &[&str]); 8] = [
    ("indent_style", &["space", "tab"]),
    ("indent_size", &["2", "4", "8", "tab"]),
    ("tab_width", &["2", "4", "8"]),
    ("end_of_line", &["lf", "crlf", "cr"]),
    ("charset", CHARSETS),
    ("trim_trailing_whitespace", FLAG),
    ("insert_final_newline", FLAG),
    ("max_line_length", &["off"]),
];

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '-')
}

fn is_section(line: &str) -> bool {
    line.trim().starts_with('[') && line.trim().ends_with(']')
}

fn key_of(line: &str) -> Option<String> {
    let (key, _) = line.split_once(['=', ':'])?;
    let key = key.trim();
    (!key.is_empty() && key.chars().all(is_word)).then(|| key.to_lowercase())
}

/// What completes at byte `offset`, and the byte range it replaces: the whole word there.
pub fn complete(text: &str, offset: usize) -> Option<(Range<usize>, Vec<Item>)> {
    let start = text.get(..offset)?.rfind('\n').map_or(0, |i| i + 1);
    let end = text[offset..].find('\n').map_or(text.len(), |i| offset + i);
    let (before, after) = (&text[start..offset], &text[offset..end]);
    let word = offset - (before.len() - before.trim_end_matches(is_word).len());
    let range = word..offset + (after.len() - after.trim_start_matches(is_word).len());
    let lead = text[start..word].trim();

    let above: Vec<&str> = text[..start].lines().rev().take_while(|l| !is_section(l)).collect();
    let in_section = text[..start].lines().any(is_section);
    let item = |label: &str, insert: String| Item { label: label.to_owned(), insert, detail: "" };
    if lead.is_empty() {
        let below = text[end..].lines().skip(1).take_while(|l| !is_section(l));
        let set: Vec<String> = above.into_iter().chain(below).filter_map(key_of).collect();
        let names: Vec<&str> =
            if in_section { PROPERTIES.iter().map(|(name, _)| *name).collect() } else { vec!["root"] };
        // After a name with nothing behind it goes the separator.
        let bare = text[range.end..end].trim().is_empty();
        let insert = |name: &str| if bare { format!("{name} = ") } else { name.to_owned() };
        let left = names.into_iter().filter(|n| !set.iter().any(|s| s == n));
        let items: Vec<Item> = left.map(|n| item(n, insert(n))).collect();
        let range = range.start..if bare { end } else { range.end };
        return (!items.is_empty()).then_some((range, items));
    }
    let key = lead.strip_suffix(['=', ':'])?.trim_end();
    if key.is_empty() || !key.chars().all(is_word) {
        return None;
    }
    let mut values = match in_section {
        true => PROPERTIES.iter().find(|(name, _)| key.eq_ignore_ascii_case(name))?.1.to_vec(),
        false if key.eq_ignore_ascii_case("root") => FLAG.to_vec(),
        false => return None,
    };
    if in_section {
        values.push("unset");
    }
    // A value typed in full needs no list: Enter goes on to the next line.
    let typed = &text[word..offset];
    if values.iter().any(|v| v.eq_ignore_ascii_case(typed)) {
        return None;
    }
    Some((range, values.into_iter().map(|v| item(v, v.to_owned())).collect()))
}

struct Property<'t> {
    /// From 0.
    line: usize,
    /// Lower-cased.
    key: String,
    name: &'t str,
    value: &'t str,
    /// Byte offsets of the property in the text.
    range: Range<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fix {
    Remove,
    MoveToTop,
}

struct Problem {
    producer: &'static str,
    message: String,
    range: Range<usize>,
    line: usize,
    fix: Option<Fix>,
}

/// `root` above the first section, where nothing else is read, then the properties of each section.
fn blocks(text: &str) -> Vec<Vec<Property<'_>>> {
    let mut out = vec![Vec::new()];
    let mut start = 0;
    for (line, raw) in text.split('\n').enumerate() {
        let at = start + raw.len() - raw.trim_start().len();
        start += raw.len() + 1;
        let own = raw.trim();
        if own.is_empty() || own.starts_with(['#', ';']) {
            continue;
        }
        // A header the IDE can't read (`[*.py] # Python`) still parts what was meant as two sections.
        if own.starts_with('[') {
            out.push(Vec::new());
            continue;
        }
        let Some((name, value)) = own.split_once(['=', ':']) else { continue };
        let (name, value) = (name.trim_end(), value.trim_start());
        let key = name.to_lowercase();
        if name.is_empty() || (out.len() == 1 && key != "root") {
            continue;
        }
        let property = Property { line, key, name, value, range: at..at + own.len() };
        out.last_mut().expect("the block above the first section").push(property);
    }
    out
}

fn valid(key: &str, value: &str, in_section: bool) -> bool {
    let word = value.to_lowercase();
    let word = word.as_str();
    if !in_section {
        return FLAG.contains(&word);
    }
    let digits = word.strip_prefix('+').unwrap_or(word);
    let number = digits.bytes().all(|b| b.is_ascii_digit()).then(|| digits.parse::<u32>().ok()).flatten();
    word == "unset"
        || match key {
            "indent_style" => matches!(word, "space" | "tab"),
            "indent_size" => word == "tab" || number.is_some_and(|n| (1..=256).contains(&n)),
            "tab_width" => number.is_some_and(|n| (1..=256).contains(&n)),
            "end_of_line" => matches!(word, "lf" | "crlf" | "cr"),
            "charset" => CHARSETS.contains(&word),
            "trim_trailing_whitespace" | "insert_final_newline" => FLAG.contains(&word),
            "max_line_length" => word == "off" || number.is_some(),
            _ => true,
        }
}

fn problems(text: &str) -> Vec<Problem> {
    let all = blocks(text);
    let top_root = all[0].last();
    let last_root = all[1..].iter().flatten().rfind(|p| p.key == "root").map(|p| p.line);
    // Only a fix that keeps the value the file ends with: no second or unfinished `root` goes to the top.
    let root_fix = |p: &Property<'_>| match top_root {
        Some(top) => top.value.eq_ignore_ascii_case(p.value).then_some(Fix::Remove),
        None => (Some(p.line) == last_root && valid("root", p.value, false)).then_some(Fix::MoveToTop),
    };
    let mut out = Vec::new();
    for (block, properties) in all.iter().enumerate() {
        let last: HashMap<&str, usize> = properties.iter().map(|p| (p.key.as_str(), p.line)).collect();
        for p in properties {
            let (line, range, in_section) = (p.line, p.range.clone(), block > 0);
            if in_section && p.key == "root" {
                if !p.value.is_empty() {
                    out.push(Problem {
                        producer: MISPLACED_ROOT,
                        message: message("'{name}' has no effect inside a section", "name", p.name),
                        range,
                        line,
                        fix: root_fix(p),
                    });
                }
                continue;
            }
            let winner = last[p.key.as_str()];
            if winner != line {
                out.push(Problem {
                    producer: DUPLICATE_PROPERTY,
                    message: messages(
                        "'{name}' is set again on line {line}, which overrides this value",
                        &[("name", p.name), ("line", &(winner + 1).to_string())],
                    ),
                    range: range.start..range.start + p.name.len(),
                    line,
                    fix: Some(Fix::Remove),
                });
            }
            // Nothing after the separator yet: the value is still being typed.
            if p.value.is_empty() || valid(&p.key, p.value, in_section) {
                continue;
            }
            let comment = p.value.char_indices().zip(p.value.chars().skip(1)).find_map(|((i, c), next)| {
                (c.is_whitespace() && matches!(next, '#' | ';')).then(|| p.value[..i].trim_end())
            });
            out.push(Problem {
                producer: INVALID_VALUE,
                message: if comment.is_some_and(|value| valid(&p.key, value, in_section)) {
                    message(
                        "The comment is read as part of the value of '{name}'. Put it on its own line",
                        "name",
                        p.name,
                    )
                } else {
                    messages("Invalid value '{value}' for '{name}'", &[("value", p.value), ("name", p.name)])
                },
                range: range.end - p.value.len()..range.end,
                line,
                fix: None,
            });
        }
    }
    out
}

fn diagnostic(text: &str, p: &Problem) -> Diagnostic {
    let start = text[..p.range.start].rfind('\n').map_or(0, |i| i + 1);
    let pos = |at: usize| Pos { line: p.line as u32, col: text[start..at].encode_utf16().count() as u32 };
    Diagnostic {
        range: ide_core::Range { start: pos(p.range.start), end: pos(p.range.end) },
        severity: Severity::Warning,
        message: p.message.clone(),
        source: Some("EditorConfig".into()),
        code: None,
        unnecessary: false,
        deprecated: false,
        server: None,
    }
}

/// Checks the file again once its text has rested (`now`: at once).
pub fn schedule(view: &mut DocView, now: bool, cx: &mut Context<DocView>) {
    if !applies(&view.path) {
        return;
    }
    view.editorconfig = Some(cx.spawn(async move |this, cx| {
        if !now {
            cx.background_executor().timer(DELAY).await;
        }
        this.update(cx, |v, cx| {
            let text = v.text(cx);
            let found = problems(&text);
            for producer in PRODUCERS {
                let items = found.iter().filter(|p| p.producer == producer).map(|p| diagnostic(&text, p)).collect();
                let path = v.path.clone();
                v.intel.clone().update(cx, |i, cx| i.publish(path, producer, items, cx));
            }
        })
        .ok();
    }));
}

/// The edit of `fix` for the property at `range`: its line goes with the break after it (before it, on the last one).
fn edits(text: &str, range: &Range<usize>, fix: Fix) -> Vec<(usize, usize, String)> {
    let start = text[..range.start].rfind('\n').map_or(0, |i| i + 1);
    let line = match text[range.end..].find('\n') {
        Some(i) => start..range.end + i + 1,
        None => start.saturating_sub(1)..text.len(),
    };
    let removal = (line.start, line.end, String::new());
    match fix {
        Fix::Remove => vec![removal],
        Fix::MoveToTop => vec![(0, 0, format!("{}\n\n", &text[range.clone()])), removal],
    }
}

/// The fixes of the problems on the lines of `at`, of the inspections `on` keeps.
fn fixes(text: &str, at: Range<usize>, on: impl Fn(&str) -> bool) -> Vec<(Fix, Carried)> {
    let line_of = |at: usize| text[..at].matches('\n').count();
    let lines = line_of(at.start)..=line_of(at.end);
    let hit = |p: &Problem| lines.contains(&p.line) && on(p.producer);
    let found = problems(text).into_iter().filter(hit);
    found
        .filter_map(|p| {
            let fix = p.fix?;
            let edits = edits(text, &p.range, fix);
            let caret = match fix {
                Fix::Remove => edits[0].0,
                Fix::MoveToTop => p.range.len(),
            };
            Some((fix, Carried { stamp: stamp(text), edits, select: (caret, caret), also: None }))
        })
        .collect()
}

/// The quick fixes in Show Context Actions (Alt+Enter).
pub struct Fixes {
    pub backend: crate::backend::Backend,
}

impl CodeActionProvider for Fixes {
    fn id(&self) -> SharedString {
        "editorconfig-fixes".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let text = state.read(cx).text().to_string();
        let profile = match self.backend.host.project(&self.backend.window) {
            Ok(project) => project.settings.read_effective(crate::inspections::profile_of),
            Err(_) => self.backend.host.global_settings.read_effective(crate::inspections::profile_of),
        };
        let on = |producer: &str| {
            let id = crate::inspections::producer_id(producer);
            profile.get(&id).and_then(|o| o.enabled) != Some(false)
        };
        let actions = fixes(&text, range, on).into_iter().map(|(fix, carried)| lsp_types::CodeAction {
            title: tr(match fix {
                Fix::Remove => "Remove property",
                Fix::MoveToTop => "Move to the top of the file",
            })
            .to_string(),
            kind: Some(lsp_types::CodeActionKind::QUICKFIX),
            data: serde_json::to_value(carried).ok(),
            ..Default::default()
        });
        Task::ready(Ok(actions.collect()))
    }

    fn perform_code_action(
        &self,
        state: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        crate::pyintent::perform(state, action, window, cx);
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// `line: underlined text — message` of each problem.
    fn found(text: &str) -> Vec<String> {
        problems(text).iter().map(|p| format!("{}: {} — {}", p.line + 1, &text[p.range.clone()], p.message)).collect()
    }

    #[test]
    fn values_the_ide_does_not_read_are_reported() {
        let cases: &[(&str, &[&str], &[&str])] = &[
            ("indent_style", &["space", "tab", "Tab", "unset"], &["spaces", "2"]),
            ("indent_size", &["2", "3", "tab", "256", "unset"], &["0", "257", "-2", "2px", "2.5", "space"]),
            ("tab_width", &["4", "UNSET"], &["tab", "0"]),
            ("end_of_line", &["lf", "crlf", "cr"], &["\\n", "native"]),
            ("charset", &["utf-8", "UTF-8", "utf-8-bom", "latin1", "GBK"], &["utf8", "ascii"]),
            ("trim_trailing_whitespace", &["true", "FALSE"], &["yes", "1"]),
            ("insert_final_newline", &["true", "false"], &["on"]),
            ("max_line_length", &["off", "120", "1000"], &["none", "-1", "99999999999"]),
        ];
        for (key, accepted, rejected) in cases {
            for value in *accepted {
                assert_eq!(found(&format!("[*]\n{key} = {value}")), [""; 0], "{key} {value}");
            }
            for value in *rejected {
                let expected = format!("2: {value} — Invalid value '{value}' for '{key}'");
                assert_eq!(found(&format!("[*]\n{key} = {value}")), [expected]);
            }
        }
        let other = "[*]\nquote_type = whatever\nij_java_x = 1 # y\nindent_style =\nindent_size\n= 4\nroot =";
        assert_eq!(found(other), [""; 0]);
        assert_eq!(
            found("[*]\nindent_size = 4\t; four"),
            ["2: 4\t; four — The comment is read as part of the value of 'indent_size'. Put it on its own line"]
        );
        assert_eq!(found("root: yes\nindent_style = spaces\n[*]"), ["1: yes — Invalid value 'yes' for 'root'"]);
    }

    #[test]
    fn a_property_set_again_in_its_section_is_reported() {
        assert_eq!(
            found("[*]\n  Indent_Size = 2\nindent_size: 3\n# indent_size = 9\nindent_size = 4"),
            [
                "2: Indent_Size — 'Indent_Size' is set again on line 5, which overrides this value",
                "3: indent_size — 'indent_size' is set again on line 5, which overrides this value",
            ]
        );
        assert_eq!(found("[*]\nindent_size = 2\n[*.py] # Python\nindent_size = 4\n[*]\nindent_size = 8"), [""; 0]);
        assert_eq!(
            found("indent_size = 2\nindent_size = 4\nroot = false\nroot = true\n[*]"),
            ["3: root — 'root' is set again on line 4, which overrides this value"]
        );
    }

    #[test]
    fn fixes_remove_the_line_or_move_root_to_the_top() {
        let fixed = |marked: &str| {
            let at = marked.find('|').unwrap();
            let text = marked.replacen('|', "", 1);
            let found = fixes(&text, at..at, |_| true);
            assert!(found.len() < 2);
            found.first().map(|(fix, carried)| {
                let edits: Vec<_> = carried.edits.iter().map(|(a, b, t)| (*a..*b, t.clone())).collect();
                (*fix, crate::actions::splice(&text, &edits))
            })
        };
        let removed = |text: &str| Some((Fix::Remove, text.to_owned()));
        assert_eq!(fixed("[*]\ntab_width = 2|\ntab_width = 4\n"), removed("[*]\ntab_width = 4\n"));
        assert_eq!(fixed("root = true\n[*]\ntab_width = 2\nroot| = true"), removed("root = true\n[*]\ntab_width = 2"));
        assert_eq!(
            fixed("# Style\n[*]\ntab_width = 2\n|root = true"),
            Some((Fix::MoveToTop, "root = true\n\n# Style\n[*]\ntab_width = 2".to_owned()))
        );
        for text in ["root = false\n[*]\n|root = true", "[*]\n|root = tru", "[*]\n|root = false\n[a]\nroot = true"] {
            assert_eq!(fixed(text), None, "{text}");
        }
        assert!(fixes("[*]\ntab_width = 2\ntab_width = 4", 5..5, |p| p != DUPLICATE_PROPERTY).is_empty());
    }

    /// The labels offered at `|` and the text after taking the first that starts with what is typed.
    fn at(marked: &str) -> (Vec<String>, String) {
        let offset = marked.find('|').unwrap();
        let text = marked.replacen('|', "", 1);
        let Some((range, items)) = complete(&text, offset) else { return (Vec::new(), text) };
        let typed = &text[range.start..offset];
        let first = items.iter().find(|i| i.label.starts_with(typed)).map_or("", |i| &i.insert);
        let done = format!("{}{first}{}", &text[..range.start], &text[range.end..]);
        (items.into_iter().map(|i| i.label).collect(), done)
    }

    #[test]
    fn names_are_those_the_section_lacks() {
        assert_eq!(at("|"), (vec!["root".into()], "root = ".into()));
        let (names, done) = at("root = true\n[*]\nindent_style = tab\nend|\ncharset = utf-8\n[*.md]\ntab_width = 2\n");
        assert_eq!(
            names,
            [
                "indent_size",
                "tab_width",
                "end_of_line",
                "trim_trailing_whitespace",
                "insert_final_newline",
                "max_line_length"
            ]
        );
        assert!(done.contains("\nend_of_line = \ncharset"), "{done}");
        assert_eq!(at("[*]\nend|_x = lf").1, "[*]\nend_of_line = lf");
        assert!(at("root = true\n|\n").0.is_empty());
    }

    #[test]
    fn values_belong_to_their_property() {
        assert_eq!(
            at("[*]\nindent_style = |"),
            (vec!["space".into(), "tab".into(), "unset".into()], "[*]\nindent_style = space".into())
        );
        assert_eq!(at("[*]\ncharset=utf-8-|").1, "[*]\ncharset=utf-8-bom");
        assert_eq!(at("root = t|").1, "root = true");
        for none in ["[*]\nindent_style = tab|", "[*]\nother = |", "indent_style = |", "# in|", "[*|]"] {
            assert!(at(none).0.is_empty(), "{none}");
        }
    }

    /// Every charset offered is one the IDE reads.
    #[test]
    fn the_offered_values_apply() {
        let dir = tempfile::tempdir().unwrap();
        let read = ide_workspace::editorconfig::EditorConfig::new();
        for charset in PROPERTIES[4].1 {
            read.clear();
            std::fs::write(dir.path().join(".editorconfig"), format!("root = true\n[*]\ncharset = {charset}\n"))
                .unwrap();
            let props = read.resolve(&dir.path().join("a.txt")).unwrap();
            assert_eq!(props.charset.as_deref(), Some(*charset));
        }
    }
}
