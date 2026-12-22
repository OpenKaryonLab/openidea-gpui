//! Resolve Conflicts in Import Statements: a conflict that holds nothing but Java imports becomes the imports of both
//! sides, each once, without those of the base that either side removed.

use super::merge::{Block, parse};
use std::collections::HashSet;

/// `text` with its comments blanked out (line breaks stay); `None` when a block comment does not end.
fn without_comments(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("//").into_iter().chain(rest.find("/*")).min() {
        out.push_str(&rest[..at]);
        let comment = &rest[at..];
        let len = if comment.starts_with("//") {
            comment.find('\n').unwrap_or(comment.len())
        } else {
            2 + comment[2..].find("*/")? + 2
        };
        out.push(' ');
        out.extend(comment[..len].chars().filter(|c| *c == '\n'));
        rest = &comment[len..];
    }
    out.push_str(rest);
    Some(out)
}

/// One spelling for an import whatever its blanks: `import static a.B.*;`.
fn normalized(statement: &str) -> String {
    let words = statement.split_whitespace().collect::<Vec<_>>().join(" ");
    words.replace(" .", ".").replace(". ", ".").replace(" ;", ";")
}

fn is_name(name: &str) -> bool {
    name.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '$')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

fn is_import(statement: &str) -> bool {
    let statement = normalized(statement);
    let Some(path) = statement.strip_prefix("import ").and_then(|s| s.strip_suffix(';')) else { return false };
    let path = path.strip_prefix("static ").unwrap_or(path);
    let mut parts = path.split('.').collect::<Vec<_>>();
    if parts.len() > 1 && parts.last() == Some(&"*") {
        parts.pop();
    }
    parts.iter().all(|p| is_name(p))
}

/// The statements of `text` when it holds complete imports and blanks alone: comments and any other code are `None`.
fn pure_imports(text: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let end = rest.find(';')? + 1;
        if !is_import(&rest[..end]) {
            return None;
        }
        out.push(rest[..end].to_owned());
        rest = rest[end..].trim_start();
    }
    Some(out)
}

/// The imports of a file up to its first type, and whether `text` ends there still among them.
fn header(text: &str) -> (Vec<String>, bool) {
    let Some(text) = without_comments(text) else { return (Vec::new(), false) };
    let (mut imports, mut rest) = (Vec::new(), text.trim_start());
    while !rest.is_empty() {
        let Some(end) = rest.find(';').map(|i| i + 1) else { return (imports, false) };
        let statement = &rest[..end];
        if is_import(statement) {
            imports.push(normalized(statement));
        } else if statement != ";" && !normalized(statement).starts_with("package ") {
            return (imports, false);
        }
        rest = rest[end..].trim_start();
    }
    (imports, true)
}

/// The blank lines `text` starts and ends with.
fn blank_ends(text: &str) -> (&str, &str) {
    let blank = |l: &&str| l.ends_with('\n') && l.trim().is_empty();
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let len = |n: usize, lines: &[&str]| lines[..n].iter().map(|l| l.len()).sum::<usize>();
    let first = lines.iter().take_while(|l| blank(l)).count();
    if first == lines.len() {
        return (text, "");
    }
    let last = lines.iter().rev().take_while(|l| blank(l)).count();
    (&text[..len(first, &lines)], &text[len(lines.len() - last, &lines)..])
}

fn merged(block: &Block) -> Option<Vec<String>> {
    let sides = [pure_imports(&block.ours)?, pure_imports(&block.theirs)?];
    if sides.iter().all(Vec::is_empty) {
        return None;
    }
    let base = pure_imports(block.base.as_deref()?)?;
    let kept = sides.each_ref().map(|s| s.iter().map(|i| normalized(i)).collect::<HashSet<_>>());
    let removed: HashSet<String> =
        base.iter().map(|i| normalized(i)).filter(|i| kept.iter().any(|side| !side.contains(i))).collect();
    Some(sides.into_iter().flatten().filter(|i| !removed.contains(&normalized(i))).collect())
}

/// The Java file `text` with its import conflicts resolved; `None` when there is none to resolve. A conflict without
/// the base stays, since what a side removed cannot be told.
pub fn resolve(text: &str) -> Option<String> {
    let blocks = parse(text);
    // The text around the conflicts: where each one sits, and what it is made of when conflicts are left out.
    let outside = |to: usize| {
        let (mut out, mut at) = (String::new(), 0);
        for b in blocks.iter().take_while(|b| b.from < to) {
            out.push_str(&text[at..b.from]);
            at = b.to;
        }
        out.push_str(&text[at.min(to)..to]);
        out
    };
    let mut open = true;
    let mut found: Vec<(&Block, Vec<String>)> = Vec::new();
    for block in &blocks {
        open = open && header(&outside(block.from)).1;
        match merged(block).filter(|_| open) {
            Some(imports) => found.push((block, imports)),
            // A conflict in other code before the imports are over: what follows may not be the header any more.
            None => open = open && [&block.ours, &block.theirs].iter().all(|side| header(side).1),
        }
    }
    if found.is_empty() {
        return None;
    }
    let mut seen: HashSet<String> = header(&outside(text.len())).0.into_iter().collect();
    for b in blocks.iter().filter(|b| !found.iter().any(|(f, _)| f == b)) {
        seen.extend([&b.ours, &b.theirs].into_iter().flat_map(|side| header(side).0));
    }
    let (mut out, mut at) = (String::new(), 0);
    for (block, imports) in found {
        out.push_str(&text[at..block.from]);
        at = block.to;
        let imports: Vec<String> = imports.into_iter().filter(|i| seen.insert(normalized(i))).collect();
        if imports.is_empty() {
            continue;
        }
        let (ours, theirs) = (blank_ends(&block.ours), blank_ends(&block.theirs));
        out.push_str(if ours.0.is_empty() { theirs.0 } else { ours.0 });
        let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
        out.push_str(&imports.join(eol));
        out.push_str(eol);
        out.push_str(if ours.1.is_empty() { theirs.1 } else { ours.1 });
    }
    out.push_str(&text[at..]);
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::resolve;

    fn conflict(ours: &str, base: &str, theirs: &str) -> String {
        format!("<<<<<<< HEAD\n{ours}||||||| base\n{base}=======\n{theirs}>>>>>>> side\n")
    }

    #[test]
    fn both_sides_imports_are_kept_once_without_the_removed_ones() {
        let block = conflict(
            "import a.A;\nimport a.Mine;\nimport static a.B.*;\n",
            "import a.A;\nimport a.Old;\n",
            "import a.A;\nimport a.Old;\nimport  a . Theirs ;\nimport b.Kept;\n",
        );
        let text = format!("package p;\n\nimport b.Kept;\n{block}\nclass C {{}}\n");
        assert_eq!(
            resolve(&text).unwrap(),
            "package p;\n\nimport b.Kept;\nimport a.A;\nimport a.Mine;\nimport static a.B.*;\nimport  a . Theirs ;\n\nclass C {}\n"
        );
    }

    #[test]
    fn an_import_two_conflicts_share_is_written_once() {
        let text = format!(
            "{}import m.M;\n{}class C {{}}\n",
            conflict("import a.X;\n", "", "import a.A;\n"),
            conflict("import a.X;\nimport z.Z;\n", "", "import z.Y;\n")
        );
        assert_eq!(
            resolve(&text).unwrap(),
            "import a.X;\nimport a.A;\nimport m.M;\nimport z.Z;\nimport z.Y;\nclass C {}\n"
        );
    }

    #[test]
    fn a_conflict_with_anything_else_stays() {
        let imports = conflict("import a.A;\n", "", "import a.B;\n");
        for text in [
            format!("class C {{\n{imports}}}\n"),
            format!("/* old:\n{imports}*/\nclass C {{}}\n"),
            conflict("import a.A; // why\n", "", "import a.B;\n"),
            conflict("import a.A;\nclass X {}\n", "", "import a.B;\n"),
            conflict("import a..A;\n", "", "import a.B;\n"),
            "<<<<<<< HEAD\nimport a.A;\n=======\nimport a.B;\n>>>>>>> side\n".to_owned(),
        ] {
            assert_eq!(resolve(&text), None, "{text}");
        }
        let code = conflict("int x = 1;\n", "", "int x = 2;\n");
        let text = format!("{imports}class C {{\n{code}}}\n");
        assert_eq!(resolve(&text).unwrap(), format!("import a.A;\nimport a.B;\nclass C {{\n{code}}}\n"));
    }

    #[test]
    fn blank_lines_around_the_imports_and_crlf_stay() {
        let text = conflict("\nimport a.A;\n\n", "", "import a.B;\n") + "class C {}\n";
        assert_eq!(resolve(&text).unwrap(), "\nimport a.A;\nimport a.B;\n\nclass C {}\n");
        assert_eq!(
            resolve(&text.replace('\n', "\r\n")).unwrap(),
            "\r\nimport a.A;\r\nimport a.B;\r\n\r\nclass C {}\r\n"
        );
    }
}
