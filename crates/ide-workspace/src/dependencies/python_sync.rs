//! Syncing a `requirements.txt` with what the project's Python files import: which requirements
//! the file already declares (its own and those of the files it includes), how imports map to
//! distributions, and the edit that appends the new ones.
use super::{SyncAddition, SyncChoice, python};
use ide_core::{Pos, Range, TextEdit};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// The most files one requirements file pulls in through `-r`.
const MAX_INCLUDES: usize = 64;

/// A distribution name as PEP 503 compares it.
pub fn normalize(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

/// The files `-r` / `--requirement` lines include (`-c` constraints declare nothing).
fn includes(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            let cut = [" #", "\t#"].iter().filter_map(|m| line.find(m)).min().unwrap_or(line.len());
            let line = line[..cut].trim_end();
            let rest = ["--requirement", "-r"].iter().find_map(|flag| line.strip_prefix(flag))?;
            let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
            (!rest.is_empty() && !rest.contains("://")).then(|| rest.to_owned())
        })
        .collect()
}

/// The normalised names `text` (the content of `file`) declares, with those of the files it includes.
/// `read` gives the content of an included file; one it cannot read declares nothing.
pub fn declared(file: &Path, text: &str, read: &dyn Fn(&Path) -> Option<String>) -> BTreeSet<String> {
    fn collect(
        file: &Path,
        text: &str,
        read: &dyn Fn(&Path) -> Option<String>,
        seen: &mut HashSet<PathBuf>,
        out: &mut BTreeSet<String>,
    ) {
        let key = dunce::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        if seen.len() >= MAX_INCLUDES || !seen.insert(key) {
            return;
        }
        out.extend(python::requirements("requirements.txt", text).iter().map(|d| normalize(&d.package)));
        for include in includes(text) {
            let path = file.parent().unwrap_or(Path::new("")).join(include);
            if let Some(inner) = read(&path) {
                collect(&path, &inner, read, seen, out);
            }
        }
    }
    let mut out = BTreeSet::new();
    collect(file, text, read, &mut HashSet::new(), &mut out);
    out
}

/// What the imports need, given `dists` (import name → installed distributions providing it) and the names
/// `declared`: a distribution to add, an import several distributions could provide, and an import nothing
/// installed provides. Imports whose requirement is declared are covered.
pub fn classify(
    imports: &[String],
    dists: &BTreeMap<String, Vec<String>>,
    declared: &BTreeSet<String>,
) -> (Vec<SyncAddition>, Vec<SyncChoice>, Vec<String>) {
    let mut additions: BTreeMap<String, SyncAddition> = BTreeMap::new();
    let mut choices = Vec::new();
    let mut unresolved = Vec::new();
    for import in imports {
        let candidates = dists.get(import).map(Vec::as_slice).unwrap_or_default();
        if declared.contains(&normalize(import)) || candidates.iter().any(|c| declared.contains(&normalize(c))) {
            continue;
        }
        match candidates {
            [] => unresolved.push(import.clone()),
            [one] => additions
                .entry(normalize(one))
                .or_insert_with(|| SyncAddition { package: one.clone(), imports: Vec::new() })
                .imports
                .push(import.clone()),
            many => choices.push(SyncChoice { import: import.clone(), candidates: many.to_vec() }),
        }
    }
    (additions.into_values().collect(), choices, unresolved)
}

/// Whether `name` is a plain distribution name that is safe to write as a requirement line.
pub fn is_plain_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The edit that appends `names` as lines at the end of `text`, in its line ending style and keeping
/// whether it ends with a newline. `None` when there is nothing to append.
pub fn append_edit(text: &str, names: &[String]) -> Option<TextEdit> {
    if names.is_empty() {
        return None;
    }
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let line = text.matches('\n').count() as u32;
    let last_line = text.rfind('\n').map_or(text, |last| &text[last + 1..]);
    let end = Pos { line, col: last_line.encode_utf16().count() as u32 };
    let mut new_text = String::new();
    if !text.is_empty() && !text.ends_with('\n') {
        new_text.push_str(eol);
    }
    new_text.push_str(&names.join(eol));
    if text.is_empty() || text.ends_with('\n') {
        new_text.push_str(eol);
    }
    Some(TextEdit { range: Range { start: end, end }, new_text })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn files(list: &[(&str, &str)]) -> impl Fn(&Path) -> Option<String> {
        let map: HashMap<PathBuf, String> = list.iter().map(|(p, t)| (PathBuf::from(p), (*t).to_owned())).collect();
        move |path: &Path| map.get(path).cloned()
    }

    fn set(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn names_compare_as_pep_503() {
        assert_eq!(normalize("Typing_Extensions"), "typing-extensions");
        assert_eq!(normalize("zope.interface"), "zope-interface");
        assert_eq!(normalize("a-_.b"), "a-b");
    }

    #[test]
    fn declared_covers_pins_markers_extras_and_included_files() {
        let read = files(&[
            ("/p/requirements/base.txt", "Django>=4  # web\n-c constraints.txt\nrequests[socks]==2 ; python_version>'3'\n"),
            ("/p/requirements/constraints.txt", "urllib3<2\n"),
            ("/p/more.txt", "-r requirements.txt\nPyYAML\n"),
        ]);
        let text = "# deps\n-r requirements/base.txt\n--requirement=more.txt\n-c requirements/constraints.txt\nnumpy==1.26 \\\n  --hash=sha256:ab\nFlask_Login\n";
        let found = declared(Path::new("/p/requirements.txt"), text, &read);
        assert_eq!(found, set(&["django", "flask-login", "numpy", "pyyaml", "requests"]));
    }

    #[test]
    fn included_files_may_include_each_other_in_a_cycle() {
        let read = files(&[("/p/a.txt", "-r b.txt\nalpha\n"), ("/p/b.txt", "-r a.txt\nbeta\n")]);
        assert_eq!(declared(Path::new("/p/a.txt"), "-r b.txt\nalpha\n", &read), set(&["alpha", "beta"]));
        let none = files(&[]);
        assert_eq!(declared(Path::new("/p/a.txt"), "-r missing.txt\ngamma\n", &none), set(&["gamma"]));
    }

    fn dists(list: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        list.iter().map(|(k, v)| ((*k).to_owned(), v.iter().map(|s| (*s).to_owned()).collect())).collect()
    }

    #[test]
    fn classify_splits_additions_choices_and_unresolved() {
        let imports: Vec<String> =
            ["_yaml", "google", "missing", "requests", "yaml", "covered", "declared"].map(String::from).to_vec();
        let map = dists(&[
            ("requests", &["Requests"]),
            ("yaml", &["PyYAML"]),
            ("_yaml", &["PyYAML"]),
            ("google", &["google-x", "google-y"]),
            ("covered", &["Already_There"]),
        ]);
        let (additions, choices, unresolved) = classify(&imports, &map, &set(&["already-there", "declared"]));
        let added: Vec<(&str, Vec<&str>)> =
            additions.iter().map(|a| (a.package.as_str(), a.imports.iter().map(String::as_str).collect())).collect();
        assert_eq!(added, [("PyYAML", vec!["_yaml", "yaml"]), ("Requests", vec!["requests"])]);
        assert_eq!(choices.len(), 1);
        assert_eq!((choices[0].import.as_str(), choices[0].candidates.len()), ("google", 2));
        assert_eq!(unresolved, ["missing"]);
    }

    #[test]
    fn appended_lines_keep_the_line_ending_style() {
        let names = ["requests".to_owned(), "yaml".to_owned()];
        let apply = |text: &str| {
            let edit = append_edit(text, &names).unwrap();
            assert_eq!(edit.range.start, edit.range.end);
            let lines: Vec<&str> = text.split('\n').collect();
            let (line, col) = (edit.range.start.line as usize, edit.range.start.col as usize);
            assert_eq!(line, lines.len() - 1);
            assert_eq!(col, lines[line].encode_utf16().count());
            format!("{text}{}", edit.new_text)
        };
        assert_eq!(apply("flask\n"), "flask\nrequests\nyaml\n");
        assert_eq!(apply("flask"), "flask\nrequests\nyaml");
        assert_eq!(apply("# 中文 😀\r\nflask\r\n"), "# 中文 😀\r\nflask\r\nrequests\r\nyaml\r\n");
        assert_eq!(apply(""), "requests\nyaml\n");
        assert_eq!(apply("flask # 😀"), "flask # 😀\nrequests\nyaml");
        assert!(append_edit("x\n", &[]).is_none());
    }

    #[test]
    fn plain_names_only() {
        assert!(is_plain_name("python-dateutil") && is_plain_name("zope.interface"));
        assert!(!is_plain_name("-e .") && !is_plain_name("a b") && !is_plain_name("") && !is_plain_name("a\nb"));
    }
}
