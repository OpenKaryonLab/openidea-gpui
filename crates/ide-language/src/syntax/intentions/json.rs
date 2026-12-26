//! IDEA's "Sort properties alphabetically" on the JSON object at the caret; with a selection, also on the objects
//! inside that object that the selection touches. A comment moves with its property; commas, line breaks and blank
//! lines keep their places.

use super::{Ask, Intention};
use std::ops::Range;

struct Property {
    name: String,
    /// Its text with the comment lines right above it, up to the value and block comments before the comma.
    range: Range<usize>,
    /// The comment that ends its line, from after the comma (or the end of `range`); empty when there is none.
    tail: Range<usize>,
    /// That comment is a `//` one, or ends with one.
    cuts_line: bool,
    /// The objects in its value, those in arrays included.
    children: Vec<Object>,
}

struct Object {
    range: Range<usize>,
    properties: Vec<Property>,
    /// A `//` comment stands between a value and its comma, so another value can't take that place.
    fixed: bool,
}

/// Deeper nesting is left alone rather than followed on the stack.
const MAX_DEPTH: usize = 200;

/// Reads a JSON text, which may have comments, trailing commas and JSON5 names; `None` on a syntax error.
struct Reader<'a> {
    text: &'a str,
    at: usize,
    depth: usize,
}

impl<'a> Reader<'a> {
    fn peek(&self) -> Option<u8> {
        self.text.as_bytes().get(self.at).copied()
    }

    fn space(&mut self) -> &'a str {
        let rest = &self.text[self.at..];
        let space = &rest[..rest.len() - rest.trim_start().len()];
        self.at += space.len();
        space
    }

    fn comment(&mut self) -> Option<&'a str> {
        let rest = &self.text[self.at..];
        let len = if rest.starts_with("//") {
            rest.find('\n').unwrap_or(rest.len())
        } else {
            rest.strip_prefix("/*")?.find("*/")? + 4
        };
        self.at += len;
        Some(&rest[..len])
    }

    fn trivia(&mut self) {
        self.space();
        while self.comment().is_some() {
            self.space();
        }
    }

    /// `Some("")` when no string starts here.
    fn string(&mut self) -> Option<&'a str> {
        let from = self.at;
        let Some(quote @ (b'"' | b'\'')) = self.peek() else { return Some("") };
        self.at += 1;
        loop {
            match self.peek()? {
                b'\n' => return None,
                b'\\' => self.at += 2,
                c => {
                    self.at += 1;
                    if c == quote {
                        return self.text.get(from..self.at);
                    }
                }
            }
        }
    }

    fn word(&mut self) -> &'a str {
        let rest = &self.text[self.at..];
        let end = rest.find(|c: char| c.is_whitespace() || "\"'{}[]:,/".contains(c)).unwrap_or(rest.len());
        self.at += end;
        &rest[..end]
    }

    /// Moves past the comments that end the current line, or stays when more follows on it; whether one is a `//`
    /// comment.
    fn line_end(&mut self) -> bool {
        let start = self.at;
        let (mut end, mut line_comment) = (start, false);
        loop {
            if self.space().contains('\n') || self.at == self.text.len() {
                self.at = end;
                return line_comment;
            }
            let Some(comment) = self.comment() else {
                self.at = start;
                return false;
            };
            line_comment = comment.starts_with("//");
            end = self.at;
        }
    }

    /// Moves to the next token and returns where the comments right above it start.
    fn lead(&mut self) -> usize {
        let mut lead = None;
        loop {
            // A blank line cuts a comment off from what follows.
            if self.space().matches('\n').count() > 1 {
                lead = None;
            }
            let start = self.at;
            if self.comment().is_none() {
                return lead.unwrap_or(start);
            }
            lead = lead.or(Some(start));
        }
    }

    fn value(&mut self, objects: &mut Vec<Object>) -> Option<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        match self.peek() {
            Some(b'{') => objects.push(self.object()?),
            Some(b'[') => {
                self.at += 1;
                self.trivia();
                while self.peek()? != b']' {
                    self.value(objects)?;
                    self.trivia();
                    match self.peek()? {
                        b',' => self.at += 1,
                        b']' => {}
                        _ => return None,
                    }
                    self.trivia();
                }
                self.at += 1;
            }
            _ => {
                if self.string()?.is_empty() && self.word().is_empty() {
                    return None;
                }
            }
        }
        self.depth -= 1;
        Some(())
    }

    fn object(&mut self) -> Option<Object> {
        let start = self.at;
        let (mut properties, mut fixed) = (Vec::new(), false);
        self.at += 1;
        self.line_end();
        loop {
            let from = self.lead();
            if self.peek()? == b'}' {
                break;
            }
            let mut token = self.string()?;
            if token.is_empty() {
                token = self.word();
            }
            if token.is_empty() {
                return None;
            }
            self.trivia();
            if self.peek()? != b':' {
                return None;
            }
            self.at += 1;
            self.trivia();
            let mut children = Vec::new();
            self.value(&mut children)?;
            // Block comments before the comma, or without one on the value's line, belong to the value.
            let (mut to, mut same_line) = (self.at, self.at);
            let (mut line_ended, mut line_comment) = (false, false);
            loop {
                line_ended |= self.space().contains('\n');
                let Some(comment) = self.comment() else { break };
                to = self.at;
                line_comment |= comment.starts_with("//");
                if !line_ended && !line_comment {
                    same_line = to;
                }
            }
            let comma = match self.peek()? {
                b',' => {
                    self.at += 1;
                    fixed |= line_comment;
                    true
                }
                b'}' => {
                    to = same_line;
                    self.at = to;
                    false
                }
                _ => return None,
            };
            let tail = self.at;
            let cuts_line = self.line_end();
            properties.push(Property {
                name: name_of(token),
                range: from..to,
                tail: tail..self.at,
                cuts_line,
                children,
            });
            if !comma {
                self.trivia();
                break;
            }
        }
        self.at += 1;
        Some(Object { range: start..self.at, properties, fixed })
    }
}

fn name_of(token: &str) -> String {
    match token.as_bytes()[0] {
        // An escape JSON does not have: the name as written.
        b'"' => serde_json::from_str(token).unwrap_or_else(|_| token[1..token.len() - 1].to_owned()),
        b'\'' => token[1..token.len() - 1].to_owned(),
        _ => token.to_owned(),
    }
}

/// The outermost objects of `text`.
fn objects(text: &str) -> Option<Vec<Object>> {
    let mut reader = Reader { text, at: 0, depth: 0 };
    let mut roots = Vec::new();
    reader.trivia();
    while reader.at < text.len() {
        reader.value(&mut roots)?;
        reader.trivia();
    }
    Some(roots)
}

fn children(object: &Object) -> Vec<&Object> {
    object.properties.iter().flat_map(|p| &p.children).collect()
}

/// The object at `at`, or with a selection every object it touches inside the one around it.
fn targets<'a>(roots: &'a [Object], at: &Range<usize>) -> Vec<&'a Object> {
    fn touched<'a>(objects: &[&'a Object], at: &Range<usize>, found: &mut Vec<&'a Object>) {
        for object in objects.iter().filter(|o| o.range.start <= at.end && o.range.end >= at.start) {
            found.push(object);
            touched(&children(object), at, found);
        }
    }
    let mut around: Option<&Object> = None;
    let mut inside: Vec<&Object> = roots.iter().collect();
    // Between two braces the caret belongs to the object on its right; right after a root, to that root.
    while let Some(next) = inside.iter().copied().find(|o| {
        let open = at.is_empty() && around.is_some();
        o.range.start <= at.start && if open { at.end < o.range.end } else { at.end <= o.range.end }
    }) {
        around = Some(next);
        inside = children(next);
    }
    let mut found: Vec<&Object> = around.into_iter().collect();
    if !at.is_empty() {
        touched(&inside, at, &mut found);
    }
    found
}

/// The properties of `object` in name order (IDEA's: case-sensitive, by UTF-16 unit), or `None` when they stay.
fn sorted<'a>(text: &str, object: &'a Object) -> Option<Vec<&'a Property>> {
    let in_order = |a: &Property, b: &Property| a.name.encode_utf16().le(b.name.encode_utf16());
    if object.fixed || object.properties.windows(2).all(|w| in_order(&w[0], &w[1])) {
        return None;
    }
    let mut order: Vec<&Property> = object.properties.iter().collect();
    order.sort_by(|a, b| a.name.encode_utf16().cmp(b.name.encode_utf16()));
    // A `//` comment must not swallow what follows its new place on the line.
    let ends_line = |p: &Property| {
        let rest = &text[p.tail.end..];
        let line = rest.split('\n').next().unwrap_or(rest);
        line.trim().is_empty()
    };
    order.iter().zip(&object.properties).all(|(p, place)| !p.cuts_line || ends_line(place)).then_some(order)
}

/// The edits that sort `targets` among `objects` and the objects in them.
fn changes<'a>(
    text: &str,
    objects: impl Iterator<Item = &'a Object>,
    targets: &[&Object],
) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    for object in objects {
        let order = targets.iter().any(|t| std::ptr::eq(*t, object)).then(|| sorted(text, object)).flatten();
        for (i, place) in object.properties.iter().enumerate() {
            let moved = order.as_ref().map_or(place, |o| o[i]);
            let nested = changes(text, moved.children.iter(), targets);
            if std::ptr::eq(moved, place) {
                out.extend(nested);
                continue;
            }
            let (mut insert, mut at) = (String::new(), moved.range.start);
            for (range, new) in nested {
                insert += &text[at..range.start];
                insert += &new;
                at = range.end;
            }
            insert += &text[at..moved.range.end];
            insert += &text[place.range.end..place.tail.start];
            insert += &text[moved.tail.clone()];
            out.push((place.range.start..place.tail.end, insert));
        }
    }
    out
}

/// Where `at` is after `edits`; inside a replaced range, at its start or its `end`.
fn mapped(at: usize, edits: &[(Range<usize>, String)], end: bool) -> usize {
    let (mut added, mut removed) = (0, 0);
    for (range, insert) in edits.iter().take_while(|(r, _)| r.start < at || (r.start == at && !r.is_empty() && end)) {
        if at < range.end && !end {
            return range.start + added - removed;
        }
        added += insert.len();
        removed += range.len();
        if at < range.end {
            return range.end + added - removed;
        }
    }
    at + added - removed
}

pub fn find(ask: &Ask, out: &mut Vec<Intention>) {
    let Some(roots) = objects(ask.text) else { return };
    let targets = targets(&roots, &ask.selection);
    if !targets.iter().any(|o| sorted(ask.text, o).is_some()) {
        return;
    }
    let edits = changes(ask.text, roots.iter(), &targets);
    let mut intention = ask.offer("Sort properties alphabetically", Vec::new());
    intention.select = if let Some(caret) = ask.caret() {
        // At the same place in the property it was on.
        let object = targets[0];
        let on = object.properties.iter().find(|p| p.range.start <= caret && caret <= p.range.end);
        let moved = on.zip(sorted(ask.text, object)).and_then(|(on, order)| {
            let place = &object.properties[order.iter().position(|p| std::ptr::eq(*p, on))?];
            Some(mapped(place.range.start, &edits, false) + caret - on.range.start)
        });
        let at = moved.unwrap_or_else(|| mapped(caret, &edits, false));
        at..at
    } else {
        // A selection grows to the properties replaced around its ends.
        mapped(ask.selection.start, &edits, false)..mapped(ask.selection.end, &edits, true)
    };
    intention.edits = edits;
    out.push(intention);
}

#[cfg(test)]
mod tests {
    use super::super::testing::{run, text};

    fn sort(marked: &str) -> Option<String> {
        text("json", marked, "Sort properties alphabetically")
    }

    #[track_caller]
    fn sorts(marked: &str, to: &str) {
        assert_eq!(sort(marked).as_deref(), Some(to), "{marked}");
    }

    #[test]
    fn the_object_at_the_caret_is_sorted_and_those_around_and_inside_it_stay() {
        sorts(
            "{\n  \"z\": {\n    \"d\": { \"y\": 1, \"x\": 2 },\n    |\"c\": [1, 2]\n  },\n  \"a\": 1\n}\n",
            "{\n  \"z\": {\n    \"c\": [1, 2],\n    \"d\": { \"y\": 1, \"x\": 2 }\n  },\n  \"a\": 1\n}\n",
        );
        sorts(r#"{"b": |{"d": 1, "c": 2}, "a": 3}"#, r#"{"b": {"c": 2, "d": 1}, "a": 3}"#);
        sorts(r#"{"b": {"d": 1, "c": 2}|, "a": 3}"#, r#"{"a": 3, "b": {"d": 1, "c": 2}}"#);
        sorts(r#"{"b": 1, "a": 2}|"#, r#"{"a": 2, "b": 1}"#);
    }

    #[test]
    fn every_object_the_selection_touches_is_sorted() {
        sorts(
            r#"|{"b": [{"d": 1, "c": {"f": 1, "e": 2}}], "a": 3}|"#,
            r#"{"a": 3, "b": [{"c": {"e": 2, "f": 1}, "d": 1}]}"#,
        );
        sorts(
            r#"{"b": {"d": 1, |"c": 2}, "a": {"f|": 1, "e": 2}, "0": {"h": 1, "g": 2}}"#,
            r#"{"0": {"h": 1, "g": 2}, "a": {"e": 2, "f": 1}, "b": {"c": 2, "d": 1}}"#,
        );
        sorts(r#"|[{"b": 1, "a": 2}, {"d": 1, "c": 2}]|"#, r#"[{"a": 2, "b": 1}, {"c": 2, "d": 1}]"#);
    }

    #[test]
    fn names_compare_case_sensitively_and_unescaped() {
        sorts(r#"{|"b": 1, "B": 2, "é": 3, "a10": 4, "a2": 5}"#, r#"{"B": 2, "a10": 4, "a2": 5, "b": 1, "é": 3}"#);
        sorts(r#"{|"b": 1, "\u0061": 2}"#, r#"{"\u0061": 2, "b": 1}"#);
        sorts(r#"{|"b": 1, "a": "first", "a": "last"}"#, r#"{"a": "first", "a": "last", "b": 1}"#);
        sorts("{|presets: ['it\\'s'], $env: {}, 'a': +1.5}", "{$env: {}, 'a': +1.5, presets: ['it\\'s']}");
    }

    #[test]
    fn comments_move_with_their_property_and_blank_lines_stay() {
        sorts(
            r#"{ // server
  // the port,
  // not the proxy's
  |"port": 80, // default
  /* name */ "host": "a//b", /* public */
  "debug": false // "last": 1
  // end
}"#,
            r#"{ // server
  "debug": false, // "last": 1
  /* name */ "host": "a//b", /* public */
  // the port,
  // not the proxy's
  "port": 80 // default
  // end
}"#,
        );
        sorts(
            "{\n  // settings\n\n  |\"b\": 1,\n\n  // about a\n  \"a\": 2,\n}",
            "{\n  // settings\n\n  // about a\n  \"a\": 2,\n\n  \"b\": 1,\n}",
        );
        sorts(r#"{|"b": 1 /* one */, /* two */ "a": 2 /* 2 */ }"#, r#"{/* two */ "a": 2 /* 2 */, "b": 1 /* one */ }"#);
        sorts("{ |\"b\": 1, /* http://b */\n  \"a\": 2 }", "{ \"a\": 2,\n  \"b\": 1 /* http://b */ }");
    }

    #[test]
    fn it_is_not_offered_where_it_would_break_or_change_nothing() {
        for marked in [
            "{ |\"b\": 1, // one\n  \"a\": 2 }",
            "{\n  |\"b\": 1 // one\n  , \"a\": 2\n}",
            r#"{|"a": 1, "b": 2}"#,
            "{|}",
            r#"[|1, {"b": 1, "a": 2}]"#,
            "|",
            r#"{|"b": 1 "a": 2}"#,
            r#"{|"b": 1, "a": }"#,
            r#"{|"b": 1, "a": 2"#,
            r#"{|"b": "1, "a": 2}"#,
            r#"{|"b" 1}"#,
        ] {
            assert_eq!(sort(marked), None, "{marked}");
        }
    }

    #[test]
    fn the_caret_and_the_selection_stay_on_what_was_sorted() {
        let after = run("json", "{\n  \"bb\": 1,\n  \"c\": tr|ue,\n  \"a\": 2\n}", "Sort").unwrap();
        assert_eq!(after, "{\n  \"a\": 2,\n  \"bb\": 1,\n  \"c\": tr|ue\n}");
        let after = run("json", "{\n  \"|port|\": 1,\n  \"host\": 2,\n  \"zone\": 3\n}", "Sort").unwrap();
        assert_eq!(after, "{\n  |\"host\": 2,|\n  \"port\": 1,\n  \"zone\": 3\n}");
        assert!(run("jsonc", r#"|{"b": 1, "a": {"d": 1, "c": 2}}|"#, "Sort").unwrap().ends_with("}|"));
    }
}
