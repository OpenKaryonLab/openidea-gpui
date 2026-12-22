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

/// A requirements line without its trailing comment (`#` at the start or after whitespace).
fn uncommented(line: &str) -> &str {
    let line = line.trim();
    let cut = if line.starts_with('#') {
        0
    } else {
        [" #", "\t#"].iter().filter_map(|m| line.find(m)).min().unwrap_or(line.len())
    };
    line[..cut].trim_end()
}

/// The files `-r` / `--requirement` lines include (`-c` constraints declare nothing).
fn includes(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|line| {
            let line = uncommented(line);
            let rest = ["--requirement", "-r"].iter().find_map(|flag| line.strip_prefix(flag))?;
            let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
            (!rest.is_empty() && !rest.contains("://")).then(|| rest.to_owned())
        })
        .collect()
}

/// What a requirements file declares, with the files it includes.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Declared {
    /// Normalised distribution names: named requirements, `#egg=` names and wheel or sdist file names.
    pub names: BTreeSet<String>,
    /// [`direct_key`]s of the URLs and paths it installs from, to match installed `direct_url.json`s.
    pub refs: BTreeSet<String>,
    /// A file pins hashes (`--hash`, `--require-hashes`): pip then accepts nothing that is not pinned.
    pub hashes: bool,
}

/// A URL or path reduced to what two spellings of the same source share: no `file://`, VCS prefix, revision,
/// fragment, trailing slash or `.git`; a Windows path with `/` and no slash before its drive (`file:///C:/x`).
pub fn direct_key(target: &str) -> String {
    let t = target.trim().split('#').next().unwrap_or_default();
    let decoded;
    let t = if t.contains("://") {
        decoded = percent_decode(t);
        decoded.as_str()
    } else {
        t
    };
    let t = t.strip_prefix("file://").map_or(t, |p| p.strip_prefix("localhost").unwrap_or(p));
    let slashed;
    let t = if cfg!(windows) && !t.contains("://") {
        slashed = t.replace('\\', "/");
        match slashed.as_bytes() {
            [b'/', drive, b':', ..] if drive.is_ascii_alphabetic() => &slashed[1..],
            _ => slashed.as_str(),
        }
    } else {
        t
    };
    let t = match t.split_once('+') {
        Some(("git" | "hg" | "svn" | "bzr", rest)) => rest,
        _ => t,
    };
    let mut t = t;
    // The revision (a branch may hold slashes) follows the first `@` of the path, not the one of `git@host`.
    if let Some((scheme, rest)) = t.split_once("://")
        && let Some(slash) = rest.find('/')
        && let Some(at) = rest[slash..].find('@')
    {
        t = &t[..scheme.len() + 3 + slash + at];
    }
    t.trim_end_matches('/').trim_end_matches(".git").to_owned()
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok())
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The distribution a wheel or sdist file name belongs to.
fn archive_name(file: &str) -> Option<&str> {
    if let Some(stem) = file.strip_suffix(".whl") {
        return stem.split('-').next();
    }
    let stem = [".tar.gz", ".tgz", ".zip", ".tar.bz2"].iter().find_map(|ext| file.strip_suffix(ext))?;
    stem.rsplit_once('-').map(|(name, _)| name)
}

/// The URLs, paths and archives a requirements text installs from rather than names (`-e ./pkg`, `./a.whl`,
/// `git+https://…#egg=x`, and the URL of `name @ url`).
fn targets(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut previous = "";
    for line in text.lines() {
        let continued = previous.trim_end().ends_with('\\');
        previous = line;
        if continued {
            continue;
        }
        let cut = [" #", "\t#", " --", "\t--", " ;", " \\"].iter().filter_map(|m| line.find(m)).min();
        let line = line[..cut.unwrap_or(line.len())].trim();
        let rest =
            ["--editable", "-e"].iter().find_map(|f| line.strip_prefix(f)).map(|r| r.trim_start_matches('=').trim());
        let target = match rest {
            Some(rest) => rest,
            None if line.starts_with(['-', '#']) => continue,
            None => line.split_once(" @ ").map_or(line, |(_, url)| url.trim()),
        };
        let archive = target.rsplit('/').next().is_some_and(|f| archive_name(f).is_some());
        if !target.is_empty() && (rest.is_some() || target.contains("://") || target.contains('/') || archive) {
            out.push(target.to_owned());
        }
    }
    out
}

/// What `text` (the content of `file`) declares, with the files it includes through `-r`. `read` gives the
/// content of an included file; one it cannot read declares nothing.
pub fn declared(file: &Path, text: &str, read: &dyn Fn(&Path) -> Option<String>) -> Declared {
    fn collect(
        file: &Path,
        text: &str,
        read: &dyn Fn(&Path) -> Option<String>,
        seen: &mut HashSet<PathBuf>,
        out: &mut Declared,
    ) {
        let key = dunce::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        if seen.len() >= MAX_INCLUDES || !seen.insert(key) {
            return;
        }
        let dir = file.parent().unwrap_or(Path::new(""));
        out.names.extend(python::requirements("requirements.txt", text).iter().map(|d| normalize(&d.package)));
        out.hashes |= text.lines().map(uncommented).any(|l| l.contains("--hash") || l.contains("--require-hashes"));
        for target in targets(text) {
            let (base, fragment) = target.split_once('#').unwrap_or((&target, ""));
            for part in fragment.split('&') {
                if let Some(egg) = part.strip_prefix("egg=") {
                    out.names.insert(normalize(egg.split('[').next().unwrap_or(egg)));
                }
            }
            if let Some(name) = base.rsplit('/').next().and_then(archive_name) {
                out.names.insert(normalize(name));
            }
            if base.contains("://") {
                out.refs.insert(direct_key(base));
            } else {
                let base = base.strip_suffix(']').and_then(|b| b.rfind('[').map(|i| &b[..i])).unwrap_or(base);
                let path: PathBuf = dir.join(base).components().collect();
                out.refs.insert(direct_key(&dunce::canonicalize(&path).unwrap_or(path).to_string_lossy()));
            }
        }
        for include in includes(text) {
            let path = dir.join(include);
            if let Some(inner) = read(&path) {
                collect(&path, &inner, read, seen, out);
            }
        }
    }
    let mut out = Declared::default();
    collect(file, text, read, &mut HashSet::new(), &mut out);
    out
}

/// What the imports need, as [`classify`] sorts them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Classified {
    pub additions: Vec<SyncAddition>,
    pub choices: Vec<SyncChoice>,
    /// Imports of distributions installed from a local path or URL: not added as a bare name.
    pub manual: Vec<SyncAddition>,
    pub unresolved: Vec<String>,
}

/// What the imports need, given `dists` (module → installed distributions that ship it), the names `declared`
/// and the normalised names of the distributions installed `direct`ly. `imports` are modules, each once. A module
/// is covered when a dotted prefix of it or one of its distributions is declared; a distribution installed from a
/// path or URL is never a choice, and a module that only such ones ship is left to add by hand.
pub fn classify(
    imports: &[String],
    dists: &BTreeMap<String, Vec<String>>,
    declared: &BTreeSet<String>,
    direct: &BTreeSet<String>,
) -> Classified {
    let mut found = Classified::default();
    let mut additions: BTreeMap<String, SyncAddition> = BTreeMap::new();
    let mut manual: BTreeMap<String, SyncAddition> = BTreeMap::new();
    for import in imports {
        let candidates = dists.get(import).map(Vec::as_slice).unwrap_or_default();
        let parts: Vec<&str> = import.split('.').collect();
        let named = (1..=parts.len()).any(|n| declared.contains(&normalize(&parts[..n].join("."))));
        if named || candidates.iter().any(|c| declared.contains(&normalize(c))) {
            continue;
        }
        let add = |map: &mut BTreeMap<String, SyncAddition>, one: &String| {
            map.entry(normalize(one))
                .or_insert_with(|| SyncAddition { package: one.clone(), imports: Vec::new(), declared_in: None })
                .imports
                .push(import.clone())
        };
        let (local, plain): (Vec<&String>, Vec<&String>) =
            candidates.iter().partition(|c| direct.contains(&normalize(c)));
        match plain.as_slice() {
            [] if local.is_empty() => found.unresolved.push(import.clone()),
            [] => local.into_iter().for_each(|one| add(&mut manual, one)),
            [one] => add(&mut additions, one),
            many => found.choices.push(SyncChoice {
                import: import.clone(),
                candidates: many.iter().map(|c| (*c).clone()).collect(),
                declared_in: None,
            }),
        }
    }
    let unresolved = found.unresolved.clone();
    found.unresolved.retain(|n| {
        let parts: Vec<&str> = n.split('.').collect();
        !(1..parts.len()).any(|k| unresolved.contains(&parts[..k].join(".")))
    });
    found.additions = additions.into_values().collect();
    found.manual = manual.into_values().collect();
    found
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
    // A name right after a `\` would continue that line: a blank line ends it.
    let body = text.strip_suffix('\n').unwrap_or(text);
    let body = body.strip_suffix('\r').unwrap_or(body);
    if body.rsplit('\n').next().is_some_and(|l| l.trim_end_matches('\r').ends_with('\\')) {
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
            (
                "/p/requirements/base.txt",
                "Django>=4  # web\n-c constraints.txt\nrequests[socks]==2 ; python_version>'3'\n",
            ),
            ("/p/requirements/constraints.txt", "urllib3<2\n"),
            ("/p/more.txt", "-r requirements.txt\nPyYAML\n"),
        ]);
        let text = "# deps\n-r requirements/base.txt\n--requirement=more.txt\n-c requirements/constraints.txt\nnumpy==1.26 \\\n  --hash=sha256:ab\nFlask_Login\n";
        let found = declared(Path::new("/p/requirements.txt"), text, &read);
        assert_eq!(found.names, set(&["django", "flask-login", "numpy", "pyyaml", "requests"]));
        assert!(found.hashes);
        assert!(!declared(Path::new("/p/r.txt"), "flask # --hash=x\n", &files(&[])).hashes);
        assert!(declared(Path::new("/p/r.txt"), "--require-hashes\n", &files(&[])).hashes);
    }

    #[test]
    fn included_files_may_include_each_other_in_a_cycle() {
        let read = files(&[("/p/a.txt", "-r b.txt\nalpha\n"), ("/p/b.txt", "-r a.txt\nbeta\n")]);
        assert_eq!(declared(Path::new("/p/a.txt"), "-r b.txt\nalpha\n", &read).names, set(&["alpha", "beta"]));
        let none = files(&[]);
        assert_eq!(declared(Path::new("/p/a.txt"), "-r missing.txt\ngamma\n", &none).names, set(&["gamma"]));
    }

    #[test]
    fn urls_paths_and_archives_count_as_declared() {
        let text = "git+https://github.com/org/Tool.git@v1#egg=Tool_X\n\
            -e git+ssh://git@host/org/lib.git#egg=lib\n\
            ./wheels/foo_bar-1.0-py3-none-any.whl\n\
            dist/baz-qux-2.1.tar.gz\n\
            -e ./local/pkg\n\
            named @ https://example.com/x/named.zip\n";
        let found = declared(Path::new("/p/requirements.txt"), text, &files(&[]));
        assert_eq!(found.names, set(&["tool-x", "lib", "foo-bar", "baz-qux", "named"]));
        assert!(found.refs.contains("https://github.com/org/Tool"), "{:?}", found.refs);
        assert!(found.refs.contains("ssh://git@host/org/lib"));
        assert!(found.refs.contains("/p/local/pkg"));
        assert_eq!(direct_key("file:///p/local/pkg/"), "/p/local/pkg");
        assert_eq!(direct_key("git+https://github.com/org/Tool.git@v1#egg=x"), "https://github.com/org/Tool");
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_folder_is_the_same_source_as_its_file_url() {
        assert_eq!(direct_key(r"C:\work\my lib"), direct_key("file:///C:/work/my%20lib"));
        assert_eq!(direct_key(r"C:\work\lib\"), "C:/work/lib");
    }

    #[test]
    fn sources_lose_extras_revisions_and_percent_encoding() {
        let text = "-e ./libs/foo[extra]\n-e git+https://github.com/org/Tool.git@feature/x-1#egg=tool\n\
            lib @ file:///src/my%20lib\n";
        let found = declared(Path::new("/p/requirements.txt"), text, &files(&[]));
        assert!(found.refs.contains("/p/libs/foo"), "{:?}", found.refs);
        assert!(found.refs.contains("https://github.com/org/Tool"), "{:?}", found.refs);
        assert!(found.refs.contains("/src/my lib"), "{:?}", found.refs);
        assert_eq!(direct_key("file:///src/my%20lib"), direct_key("file:///src/my lib"));
    }

    #[test]
    fn a_prefix_of_the_module_that_is_declared_covers_it() {
        let found = classify(&["flask.Flask".to_owned()], &BTreeMap::new(), &set(&["flask"]), &BTreeSet::new());
        assert_eq!(found, Classified::default());
        let found = classify(
            &["google.cloud.storage".to_owned()],
            &BTreeMap::new(),
            &set(&["google-cloud-storage"]),
            &set(&[]),
        );
        assert_eq!(found, Classified::default());
    }

    #[test]
    fn a_distribution_installed_from_a_path_is_never_a_choice() {
        let map =
            dists(&[("m", &["a-local", "b-plain", "c-plain"]), ("n", &["a-local", "b-plain"]), ("o", &["a-local"])]);
        let imports = ["m", "n", "o"].map(String::from).to_vec();
        let found = classify(&imports, &map, &set(&[]), &set(&["a-local"]));
        assert_eq!(found.choices.len(), 1);
        assert_eq!(found.choices[0].candidates, ["b-plain", "c-plain"]);
        let added: Vec<&str> = found.additions.iter().map(|a| a.package.as_str()).collect();
        assert_eq!(added, ["b-plain"]);
        assert_eq!(found.manual.len(), 1);
        assert_eq!(
            (found.manual[0].package.as_str(), found.manual[0].imports.as_slice()),
            ("a-local", ["o".to_owned()].as_slice())
        );
        assert!(found.unresolved.is_empty());
    }

    fn dists(list: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        list.iter().map(|(k, v)| ((*k).to_owned(), v.iter().map(|s| (*s).to_owned()).collect())).collect()
    }

    #[test]
    fn classify_splits_additions_choices_manual_and_unresolved() {
        let imports: Vec<String> = ["_yaml", "google", "missing", "requests", "yaml", "covered", "declared", "mine"]
            .map(String::from)
            .to_vec();
        let map = dists(&[
            ("requests", &["Requests"]),
            ("yaml", &["PyYAML"]),
            ("_yaml", &["PyYAML"]),
            ("google", &["google-x", "google-y"]),
            ("covered", &["Already_There"]),
            ("mine", &["Local_Dist"]),
        ]);
        let found = classify(&imports, &map, &set(&["already-there", "declared"]), &set(&["local-dist"]));
        let added: Vec<(&str, Vec<&str>)> = found
            .additions
            .iter()
            .map(|a| (a.package.as_str(), a.imports.iter().map(String::as_str).collect()))
            .collect();
        assert_eq!(added, [("PyYAML", vec!["_yaml", "yaml"]), ("Requests", vec!["requests"])]);
        assert_eq!(found.choices.len(), 1);
        assert_eq!((found.choices[0].import.as_str(), found.choices[0].candidates.len()), ("google", 2));
        assert_eq!(found.manual.len(), 1);
        assert_eq!(found.manual[0].package, "Local_Dist");
        assert_eq!(found.unresolved, ["missing"]);
    }

    #[test]
    fn an_unresolved_module_is_one_row_with_its_prefix() {
        let imports: Vec<String> =
            ["google.cloud.bigquery", "google.genai", "google.genai.errors", "google.genai.types"]
                .map(String::from)
                .to_vec();
        let found = classify(&imports, &dists(&[]), &set(&[]), &set(&[]));
        assert_eq!(found.unresolved, ["google.cloud.bigquery", "google.genai"]);
    }

    #[test]
    fn a_declared_distribution_covers_only_the_imports_it_provides() {
        let map = dists(&[("google.cloud.storage", &["google-cloud-storage"]), ("google.protobuf", &["protobuf"])]);
        let imports = ["google.cloud.storage".to_owned(), "google.protobuf".to_owned()];
        let found = classify(&imports, &map, &set(&["protobuf"]), &BTreeSet::new());
        let added: Vec<&str> = found.additions.iter().map(|a| a.package.as_str()).collect();
        assert_eq!(added, ["google-cloud-storage"]);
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
    fn a_trailing_continuation_gets_a_blank_line_and_a_rescan_sees_the_name() {
        let names = ["requests".to_owned()];
        for text in ["numpy==1 \\\n", "numpy==1 \\"] {
            let edit = append_edit(text, &names).unwrap();
            let after = format!("{text}{}", edit.new_text);
            assert!(after.contains("\\\n\nrequests") || after.contains("\\\n\n\nrequests"), "{after:?}");
            let found: Vec<String> =
                python::requirements("requirements.txt", &after).into_iter().map(|d| d.package).collect();
            assert_eq!(found, ["numpy", "requests"], "{after:?}");
        }
    }

    #[test]
    fn plain_names_only() {
        assert!(is_plain_name("python-dateutil") && is_plain_name("zope.interface"));
        assert!(!is_plain_name("-e .") && !is_plain_name("a b") && !is_plain_name("") && !is_plain_name("a\nb"));
    }
}
