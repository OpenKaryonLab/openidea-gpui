//! The property or array element at the caret of a JSON file (`jsonPathAt` of the web's `copyReference.ts`), for Copy
//! Reference (`servers[0].port`) and Copy JSON Pointer (`/servers/0/port`).

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Name(String),
    Index(usize),
}

pub fn is_json(language: &str) -> bool {
    matches!(language, "json" | "jsonc")
}

struct Level {
    array: bool,
    index: usize,
    step: Option<Step>,
    done: bool,
}

/// The end of the string that opens at `from`, at the latest the end of its line.
fn string_end(text: &str, from: usize) -> usize {
    let bytes = text.as_bytes();
    let mut i = from + 1;
    while i < bytes.len() {
        match bytes[i] {
            b'\n' => return i,
            b'\\' if bytes.get(i + 1).is_some_and(|&b| b != b'\n') => i += 1,
            b if b == bytes[from] => return i + 1,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// The end of the token at `from`: blanks, a comment, a string, a sign or a bare word.
fn token_end(text: &str, from: usize) -> usize {
    let rest = &text[from..];
    let until = |f: fn(char) -> bool| rest.find(f).map_or(text.len(), |i| from + i);
    match rest.as_bytes()[0] {
        b'"' | b'\'' => string_end(text, from),
        b'{' | b'}' | b'[' | b']' | b':' | b',' => from + 1,
        b'/' if rest.starts_with("//") => until(|c| c == '\n'),
        b'/' if rest.starts_with("/*") => rest[2..].find("*/").map_or(text.len(), |i| from + i + 4),
        b'/' => from + 1,
        _ if rest.starts_with(char::is_whitespace) => until(|c| !c.is_whitespace()),
        _ => until(|c| c.is_whitespace() || "\"'{}[]:,/".contains(c)),
    }
}

fn name(token: &str) -> String {
    if token.starts_with('"')
        && let Ok(name) = serde_json::from_str(token)
    {
        return name;
    }
    // An unclosed string, a bad escape or a JSON5 name: as written.
    match token.chars().next().filter(|c| matches!(c, '"' | '\'')) {
        Some(q) => token[1..].strip_suffix(q).unwrap_or(&token[1..]).to_owned(),
        None => token.to_owned(),
    }
}

/// The way from the root to the entry at `offset`: on its name or value, or right after its comma at a line end;
/// between entries, to the object or array around them. Empty at the root. Allows comments, JSON5 names and a
/// document that is still being typed.
pub fn at(text: &str, offset: usize) -> Vec<Step> {
    let mut open: Vec<Level> = Vec::new();
    let mut from = 0;
    while from <= offset && from < text.len() {
        let to = token_end(text, from);
        let token = &text[from..to];
        let parent = open.last_mut();
        let here = offset < to;
        match token.chars().next().unwrap_or(' ') {
            c if c.is_whitespace() || c == '/' => {
                let seen = &token[..(offset - from).min(token.len())];
                if let Some(p) = parent.filter(|p| p.done && seen.contains('\n')) {
                    p.step = None;
                }
            }
            ',' => {
                let ends_line = || text[to..].chars().next().is_none_or(char::is_whitespace);
                if here || (offset == to && ends_line()) {
                    break;
                }
                if let Some(p) = parent {
                    (p.index, p.step, p.done) = (p.index + 1, None, false);
                }
            }
            '}' | ']' => {
                open.pop();
                if offset <= to {
                    break;
                }
            }
            ':' => {}
            c => {
                let opens = matches!(c, '{' | '[');
                if let Some(p) = parent {
                    if p.array {
                        p.step = Some(Step::Index(p.index));
                    }
                    // A name follows an entry; before a colon, it also ends an entry that has no value yet.
                    let colon = || text[to..].trim_start().starts_with(':');
                    let names = !p.array && !opens && (p.step.is_none() || p.done || colon());
                    if names {
                        p.step = Some(Step::Name(name(token)));
                    }
                    p.done = !names;
                }
                if here || (offset == to && !opens) {
                    break;
                }
                if opens {
                    open.push(Level { array: c == '[', index: 0, step: None, done: false });
                }
            }
        }
        from = to;
    }
    open.into_iter().filter_map(|l| l.step).collect()
}

/// `servers[0].port`; `$[0].port` when the root is an array.
pub fn reference(path: &[Step]) -> String {
    let text: String = path
        .iter()
        .map(|s| match s {
            Step::Name(name) => format!(".{name}"),
            Step::Index(i) => format!("[{i}]"),
        })
        .collect();
    match path.first() {
        Some(Step::Index(_)) => format!("${text}"),
        _ => text.trim_start_matches('.').to_owned(),
    }
}

/// `/servers/0/port` (RFC 6901).
pub fn pointer(path: &[Step]) -> String {
    path.iter()
        .map(|s| match s {
            Step::Name(name) => format!("/{}", name.replace('~', "~0").replace('/', "~1")),
            Step::Index(i) => format!("/{i}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference and the pointer at `|`.
    fn read(text: &str) -> (String, String) {
        let offset = text.find('|').unwrap();
        let path = at(&text.replacen('|', "", 1), offset);
        (reference(&path), pointer(&path))
    }

    #[test]
    fn a_name_and_its_value_have_the_path_of_the_property() {
        for text in [
            "{\"servers\": [{\"po|rt\": 80}]}",
            "{\"servers\": [{\"port\": 8|0}]}",
            "{\"servers\": [{\"port\": 80|}]}",
            "{\"servers\": [{\"port\": 80,|\n\"a\": 1}]}",
            "{\n  // \"a\": {\n  servers: [{'port': /* , */ 8|0}]}",
            "{\"servers\": [{\"port\": |",
        ] {
            assert_eq!(read(text), ("servers[0].port".into(), "/servers/0/port".into()), "{text}");
        }
        assert_eq!(read("[1, {\"a\": |2}]").0, "$[1].a");
        assert_eq!(read("{\"a\": [1, 2, 3|]}").0, "a[2]");
    }

    #[test]
    fn between_entries_it_is_the_container() {
        assert_eq!(read("{\"a\": {\"b\": 1,\n|\n\"c\": 2}}").0, "a");
        assert_eq!(read("{\"a\": {\"b\": 1\n|}}").0, "a");
        assert_eq!(read("{\"a\": 1}\n|"), (String::new(), String::new()));
        assert_eq!(read("|{\"a\": 1}").0, "");
    }

    #[test]
    fn names_are_unescaped_and_pointers_escaped() {
        assert_eq!(read("{\"a\\u002fb~\": |1}"), ("a/b~".into(), "/a~1b~0".into()));
        assert_eq!(read("{\"a\\\"]\": {\"x\": |1}}").0, "a\"].x");
    }
}
