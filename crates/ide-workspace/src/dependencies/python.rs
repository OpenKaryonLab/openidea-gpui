//! Python requirements in requirements files, `pyproject.toml` and `Pipfile`. Whether one is
//! satisfied is up to the interpreter (`ide-sdk`): markers and PEP 440 depend on it.
use super::ManifestDependency;
use std::path::Path;
use toml_edit::{Document, Item};

/// `requirements.txt`, `requirements-dev.txt`, `dev-requirements.txt`.
pub fn is_requirements_file(name: &str) -> bool {
    name.strip_suffix(".txt").is_some_and(|stem| {
        stem.match_indices("requirements").any(|(at, _)| at == 0 || stem[..at].ends_with(['-', '_', '.']))
    })
}

/// A `.txt` in a `requirements` folder (`requirements/base.txt`) that isn't a constraints file.
fn in_requirements_folder(path: &Path) -> bool {
    path.parent().and_then(Path::file_name).is_some_and(|dir| dir == "requirements")
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".txt"))
            .is_some_and(|stem| !stem.is_empty() && !stem.contains("constraints"))
}

/// Whether the file at `path` lists pip requirements by its name or folder. The folder of the project or
/// workspace member that has it, `root`, is not a `requirements` folder.
pub fn is_requirements_path(path: &Path, root: Option<&Path>) -> bool {
    path.file_name().and_then(|n| n.to_str()).is_some_and(is_requirements_file)
        || path.parent() != root && in_requirements_folder(path)
}

/// Whether every line can be pip's: a `requirements` folder may hold specifications in prose instead.
fn reads_as_requirements(text: &str) -> bool {
    logical_lines(text).iter().all(|(line, _)| {
        let line = strip_comment(line).trim_start();
        if let Some(option) = line.strip_prefix('-') {
            return option.strip_prefix('-').unwrap_or(option).starts_with(|c: char| c.is_ascii_alphabetic());
        }
        // `--hash` and other options of the requirement, not a dash in a sentence.
        let options = line.match_indices(" --").find(|(at, _)| line[at + 3..].starts_with(|c: char| c.is_alphabetic()));
        let requirement = options.map_or(line, |(at, _)| &line[..at]);
        if named(requirement).is_none() {
            // Nothing, or an environment variable, an archive, a path or a URL.
            return line.is_empty()
                || requirement.starts_with("${")
                || requirement.contains(['/', '\\'])
                || ARCHIVES.iter().any(|ext| requirement.to_ascii_lowercase().ends_with(ext));
        }
        let rest = requirement.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || "-_.".contains(c));
        let rest = rest.trim_start();
        rest.is_empty() || rest.starts_with(['[', '(', '@', ';', '<', '>', '=', '!', '~'])
    })
}

/// The requirements of a manifest, by file name; `requirement` is the PEP 508 string
/// and `from..to` its UTF-16 span.
pub fn requirements(file_name: &str, text: &str) -> Vec<ManifestDependency> {
    if file_name == "pyproject.toml" {
        pyproject(text)
    } else if file_name == "Pipfile" {
        pipfile(text)
    } else if is_requirements_file(file_name) {
        requirements_txt(text)
    } else {
        Vec::new()
    }
}

/// [`requirements`] of the manifest at `path` in the project or workspace member at `root`; a file known only by
/// its `requirements` folder counts when it does not hold prose.
pub fn requirements_of(path: &Path, root: Option<&Path>, text: &str) -> Vec<ManifestDependency> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !is_requirements_file(name) && is_requirements_path(path, root) && reads_as_requirements(text) {
        return requirements_txt(text);
    }
    requirements(name, text)
}

const ARCHIVES: [&str; 11] =
    [".whl", ".zip", ".tar", ".tar.gz", ".tgz", ".tar.bz2", ".tbz", ".tar.xz", ".txz", ".tar.lz", ".tlz"];

/// The distribution name a requirement starts with, if it names one (not a URL, path or archive).
fn named(requirement: &str) -> Option<ManifestDependency> {
    let end = requirement
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.')))
        .unwrap_or(requirement.len());
    let name = requirement[..end].trim_end_matches(['.', '-', '_']);
    let rest = requirement[end..].trim_start();
    if name.is_empty()
        || !name.as_bytes()[0].is_ascii_alphanumeric()
        || rest.starts_with([':', '/', '\\'])
        || !rest.starts_with('@') && ARCHIVES.iter().any(|ext| requirement.to_ascii_lowercase().ends_with(ext))
        || requirement.contains("://") && !rest.starts_with(['@', '['])
    {
        return None;
    }
    Some(ManifestDependency { package: name.to_owned(), requirement: requirement.to_owned(), from: 0, to: 0 })
}

fn utf16(text: &str, byte: usize) -> u32 {
    text[..byte].encode_utf16().count() as u32
}

/// pip's logical lines: a line ending in `\` continues on the next, except a comment line.
/// Each comes with the byte offset in `text` of every byte it keeps.
fn logical_lines(text: &str) -> Vec<(String, Vec<usize>)> {
    let mut out = Vec::new();
    let mut joined = String::new();
    let mut origin = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let comment = body.trim_start().starts_with('#');
        let continued = body.ends_with('\\') && !comment;
        let kept = if continued { &body[..body.len() - 1] } else { body };
        joined.push_str(kept);
        origin.extend(start..start + kept.len());
        start += line.len();
        if !continued {
            out.push((std::mem::take(&mut joined), std::mem::take(&mut origin)));
        }
    }
    if !joined.is_empty() {
        out.push((joined, origin));
    }
    out
}

/// The line without its comment: `#` at the start or after whitespace.
fn strip_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let cut = (0..bytes.len())
        .find(|&i| bytes[i] == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()))
        .unwrap_or(line.len());
    line[..cut].trim_end()
}

fn requirements_txt(text: &str) -> Vec<ManifestDependency> {
    let mut out = Vec::new();
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        let line_start = start;
        start += line.len();
        let body = line.trim_end_matches(['\n', '\r']);
        // A comment starts the line or follows whitespace; per-requirement options (`--hash`) follow ` -`.
        let cut = [" #", "\t#", " --", "\t--", " \\"].iter().filter_map(|m| body.find(m)).min().unwrap_or(body.len());
        let content = body[..cut].trim_end();
        let lead = content.len() - content.trim_start().len();
        let requirement = content.trim_start();
        if requirement.is_empty() || requirement.starts_with(['#', '-']) || is_continuation(text, line_start) {
            continue;
        }
        if let Some(mut dep) = named(requirement) {
            dep.from = utf16(text, line_start + lead);
            dep.to = utf16(text, line_start + lead + requirement.len());
            out.push(dep);
        }
    }
    out
}

/// The previous physical line ends with `\`: this one continues it (its options). A blank line ends it, as in pip.
fn is_continuation(text: &str, line_start: usize) -> bool {
    let before = &text[..line_start];
    let before = before.strip_suffix('\n').unwrap_or(before);
    before.strip_suffix('\r').unwrap_or(before).ends_with('\\')
}

fn pyproject(text: &str) -> Vec<ManifestDependency> {
    let Ok(doc) = text.parse::<Document<String>>() else { return Vec::new() };
    let mut arrays = Vec::new();
    if let Some(project) = doc.get("project").and_then(Item::as_table_like) {
        arrays.extend(project.get("dependencies"));
        if let Some(extras) = project.get("optional-dependencies").and_then(Item::as_table_like) {
            arrays.extend(extras.iter().map(|(_, item)| item));
        }
    }
    // PEP 735 groups; `{ include-group = "…" }` entries aren't strings and are skipped.
    if let Some(groups) = doc.get("dependency-groups").and_then(Item::as_table_like) {
        arrays.extend(groups.iter().map(|(_, item)| item));
    }
    let mut out = Vec::new();
    for value in arrays.into_iter().filter_map(Item::as_array).flat_map(|a| a.iter()) {
        let (Some(requirement), Some(span)) = (value.as_str(), value.span()) else { continue };
        let Some(raw) = text.get(span.clone()) else { continue };
        let delimiter = if raw.starts_with("\"\"\"") || raw.starts_with("'''") { 3 } else { 1 };
        if let Some(mut dep) = named(requirement.trim()) {
            dep.from = utf16(text, span.start + delimiter);
            dep.to = utf16(text, span.end - delimiter);
            out.push(dep);
        }
    }
    out.sort_unstable_by_key(|d| d.from);
    out
}

/// `[packages]` and `[dev-packages]` entries with a version (`"*"` or a specifier); the span is the
/// package name. Entries from git, a path or an index are not named requirements and are skipped.
fn pipfile_names_index(doc: &Document<String>) -> bool {
    let mut pypi_names = Vec::new();
    if let Some(item) = doc.get("source") {
        let Some(sources) = item.as_array_of_tables() else { return true };
        for source in sources.iter() {
            let url = source.get("url").and_then(Item::as_str).unwrap_or_default().trim_end_matches('/');
            let pypi = url.eq_ignore_ascii_case("https://pypi.org/simple")
                || url.eq_ignore_ascii_case("https://pypi.python.org/simple");
            if !pypi {
                return true;
            }
            if let Some(name) = source.get("name").and_then(Item::as_str) {
                pypi_names.push(name);
            }
        }
    }
    let is_pypi = |index: &str| {
        index.eq_ignore_ascii_case("pypi") || pypi_names.iter().any(|name| name.eq_ignore_ascii_case(index))
    };
    ["packages", "dev-packages"].iter().any(|section| {
        doc.get(section).and_then(Item::as_table_like).is_some_and(|packages| {
            packages.iter().any(|(_, item)| {
                item.as_table_like()
                    .and_then(|table| table.get("index"))
                    .is_some_and(|v| v.as_str().is_none_or(|index| !is_pypi(index)))
            })
        })
    })
}

fn string_span(text: &str, item: &Item) -> Option<(u32, u32)> {
    let span = item.span()?;
    let raw = text.get(span.clone())?;
    let delimiter = if raw.starts_with("\"\"\"") || raw.starts_with("'''") { 3 } else { 1 };
    if raw.len() < delimiter * 2 {
        return None;
    }
    Some((utf16(text, span.start + delimiter), utf16(text, span.end - delimiter)))
}

/// Only query the public registry for plain entries from an unambiguous PyPI manifest.
/// Keep install diagnostics on package names, but edit just the version string.
pub fn pipfile_versions(text: &str) -> Vec<ManifestDependency> {
    let Ok(doc) = text.parse::<Document<String>>() else { return Vec::new() };
    if pipfile_names_index(&doc) {
        return Vec::new();
    }
    let mut result = Vec::new();
    for section in ["packages", "dev-packages"] {
        let Some(table) = doc.get(section).and_then(Item::as_table_like) else { continue };
        for (name, entry) in table.iter() {
            if super::pypi::project_url(name).is_none() {
                continue;
            }
            let value = if let Some(fields) = entry.as_table_like() {
                if fields.iter().any(|(key, _)| !matches!(key, "index" | "version" | "extras" | "markers")) {
                    continue;
                }
                let Some(version) = fields.get("version") else { continue };
                version
            } else {
                entry
            };
            let Some(spec) = value.as_str() else { continue };
            if !spec.bytes().all(|b| b.is_ascii_alphanumeric() || b" .*!=~<>+-_".contains(&b)) {
                continue;
            }
            let Some((from, to)) = string_span(text, value) else { continue };
            result.push(ManifestDependency { package: name.into(), requirement: spec.into(), from, to });
        }
    }
    result
}

/// Avoid changing the meaning of ranges or exclusions. Only suggest updating stable exact pins.
pub fn pipfile_update(spec: &str, versions: &[String]) -> Option<super::DependencyUpdate> {
    fn stable(v: &str) -> Option<Vec<u64>> {
        let mut parts = v
            .split('.')
            .map(|s| if s.bytes().all(|b| b.is_ascii_digit()) { s.parse::<u64>().ok() } else { None })
            .collect::<Option<Vec<_>>>()?;
        while parts.last() == Some(&0) {
            parts.pop();
        }
        Some(parts)
    }
    let current = stable(spec.strip_prefix("==")?)?;
    let (version, latest) = versions.iter().filter_map(|s| Some((stable(s)?, s))).max_by(|a, b| a.0.cmp(&b.0))?;
    (version > current).then(|| super::DependencyUpdate { latest: latest.clone(), replacement: format!("=={latest}") })
}

#[test]
fn pipfile_versions_only_edit_public_specifiers() {
    let text = "# 🐍\n[packages]\ndemo = {version='==1.0', extras=['x'], index='pypi'}\nlocal={path='.'}\n[dev-packages]\npytest='*'\n";
    let items = pipfile_versions(text);
    assert_eq!(items.len(), 2);
    let at = &items[0];
    let units: Vec<_> = text.encode_utf16().collect();
    assert_eq!(String::from_utf16(&units[at.from as usize..at.to as usize]).unwrap(), "==1.0");
    assert!(pipfile_versions(&text.replace("pypi", "custom")).is_empty());
    assert!(pipfile_versions(&format!("[[source]]\nurl='https://example.org/simple'\n{text}")).is_empty());
    let versions = ["2.0rc1", "1.10.0", "1.9.9"].map(String::from);
    assert_eq!(pipfile_update("==1.9", &versions).unwrap().replacement, "==1.10.0");
    for spec in ["*", ">=1.0", "==1.10", "==1.0.*", "!=2.0"] {
        assert!(pipfile_update(spec, &versions).is_none());
    }
}

fn pipfile(text: &str) -> Vec<ManifestDependency> {
    let Ok(doc) = text.parse::<Document<String>>() else { return Vec::new() };
    let mut out = Vec::new();
    for section in ["packages", "dev-packages"] {
        let Some(table) = doc.get(section).and_then(Item::as_table_like) else { continue };
        for (name, item) in table.iter() {
            let version = match item.as_str() {
                Some(version) => version,
                None => {
                    let Some(entry) = item.as_table_like() else { continue };
                    if entry.iter().any(|(key, _)| !matches!(key, "version" | "extras")) {
                        continue;
                    }
                    let Some(version) = entry.get("version").and_then(Item::as_str) else { continue };
                    version
                }
            };
            let version = version.trim();
            let requirement = match version {
                "*" => name.to_owned(),
                v if v.starts_with(['<', '>', '=', '!', '~']) => format!("{name}{v}"),
                _ => continue,
            };
            let Some(span) = table.get_key_value(name).and_then(|(key, _)| key.span()) else { continue };
            if let Some(mut dep) = named(&requirement) {
                dep.from = utf16(text, span.start);
                dep.to = utf16(text, span.end);
                out.push(dep);
            }
        }
    }
    out.sort_unstable_by_key(|d| d.from);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(deps: &[ManifestDependency], text: &str) -> Vec<(String, String)> {
        let units: Vec<u16> = text.encode_utf16().collect();
        deps.iter()
            .map(|d| {
                let span = String::from_utf16(&units[d.from as usize..d.to as usize]).unwrap();
                assert_eq!(span, d.requirement, "span matches the requirement");
                (d.package.clone(), d.requirement.clone())
            })
            .collect()
    }

    #[test]
    fn requirements_txt_keeps_named_requirements_only() {
        let text = "# 中文 😀 comment\n\
            Django>=4.2,<5 # web\n\
            typing_extensions\n\
            requests[socks]==2.31.0 ; python_version >= \"3.8\"\n\
            -r base.txt\n\
            --index-url https://pypi.org/simple\n\
            -e ./local\n\
            ./pkg\n\
            /abs/path\n\
            https://example.com/x.tar.gz\n\
            foo-1.0-py3-none-any.whl\n\
            pkg @ https://example.com/pkg.zip\n\
            numpy==1.26.4 \\\n    --hash=sha256:abc \\\n    --hash=sha256:def\n\
            \n   \n\
            black --config-settings=x=y\n";
        let deps = requirements("requirements.txt", text);
        assert_eq!(
            names(&deps, text),
            [
                ("Django", "Django>=4.2,<5"),
                ("typing_extensions", "typing_extensions"),
                ("requests", "requests[socks]==2.31.0 ; python_version >= \"3.8\""),
                ("pkg", "pkg @ https://example.com/pkg.zip"),
                ("numpy", "numpy==1.26.4"),
                ("black", "black"),
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
    }

    #[test]
    fn requirements_files_by_name() {
        for path in [
            "/p/requirements.txt",
            "/p/requirements-dev.txt",
            "/p/dev-requirements.txt",
            "/p/test_requirements.txt",
            "/p/requirements/base.txt",
            "/p/requirements/dev-requirements.txt",
        ] {
            assert_eq!(requirements_of(Path::new(path), None, "django\n").len(), 1, "{path}");
        }
        for path in [
            "/p/constraints.txt",
            "/p/myrequirements.txt",
            "/p/dev-requirements.in",
            "/p/requirements/constraints.txt",
            "/p/requirements/base.in",
            "/p/requirements/old/base.txt",
            "/p/dev-requirements/base.txt",
        ] {
            assert!(requirements_of(Path::new(path), None, "django\n").is_empty(), "{path}");
        }
        let own = Path::new("/w/requirements");
        assert!(requirements_of(&own.join("notes.txt"), Some(own), "django\n").is_empty(), "the project's own folder");
        assert!(requirements_of(Path::new("/p/notes.txt"), None, "django\n").is_empty());
    }

    #[test]
    fn prose_in_a_requirements_folder_is_no_manifest() {
        let count = |text: &str| requirements_of(Path::new("/p/requirements/login.txt"), None, text).len();
        for prose in [
            "Overview\n\nThe user signs in with an email.\n",
            "Security\n--------\n",
            "Overview\n- sign in\n",
            "Overview:\nSecurity\n",
            "Overview\n* sign in\n",
            "Login - user signs in\nLogout -- user signs out\n",
            "Overview\n\u{6982}\u{8ff0}\n",
        ] {
            assert_eq!(count(prose), 0, "{prose}");
        }
        let text = "# Base\n-r common.txt\n--no-binary :all:\n-e .\n./libs/own\nown-1.0.tar.gz\n${OWN_PACKAGE}\n\
            git+https://example.com/a.git#egg=a\n\
            django >= 5 ; python_version > '3.9'  # web\nuvicorn[standard]\nflask (>=3)\n\
            pip @ https://example.com/pip.whl\nattrs==25.1.0 \\\n    --hash=sha256:0\n";
        assert_eq!(count(text), 5);
        // A file called requirements needs no such proof.
        let named = requirements_of(Path::new("/p/requirements.txt"), None, "django\nnot a requirement\n");
        assert_eq!(named.len(), 2);
    }

    #[test]
    fn pyproject_project_extras_and_groups() {
        let text = r#"[build-system]
requires = ["setuptools"]

[project]
name = "demo"
dependencies = [
  "flask>=3",   # 注释
  'PyYAML',
  "local @ file:///tmp/x",
]

[project.optional-dependencies]
test = ["pytest>=8; python_version>='3.9'"]

[dependency-groups]
dev = ["ruff", { include-group = "test" }]

[tool.poetry.dependencies]
ignored = "^1"
"#;
        let deps = requirements("pyproject.toml", text);
        assert_eq!(
            names(&deps, text),
            [
                ("flask", "flask>=3"),
                ("PyYAML", "PyYAML"),
                ("local", "local @ file:///tmp/x"),
                ("pytest", "pytest>=8; python_version>='3.9'"),
                ("ruff", "ruff"),
            ]
            .map(|(a, b)| (a.to_owned(), b.to_owned()))
        );
        assert!(requirements("pyproject.toml", "[project\n").is_empty());
    }

    #[test]
    fn pipfile_packages_and_dev_packages() {
        let text = r#"[[source]]
url = "https://pypi.org/simple"

[packages]
requests = "*"
flask = ">=3"
rich = {version = "~=13.0", extras = ["jupyter"]}
local = {path = "."}
vcs = {git = "https://example.com/x.git"}
pinned = {version = "==1", markers = "sys_platform == 'win32'"}

[dev-packages]
pytest = "==8.0.0"
"#;
        let deps = requirements("Pipfile", text);
        let units: Vec<u16> = text.encode_utf16().collect();
        let found: Vec<(String, String, String)> = deps
            .iter()
            .map(|d| {
                let at = String::from_utf16(&units[d.from as usize..d.to as usize]).unwrap();
                (d.package.clone(), d.requirement.clone(), at)
            })
            .collect();
        let want =
            [("requests", "requests"), ("flask", "flask>=3"), ("rich", "rich~=13.0"), ("pytest", "pytest==8.0.0")];
        assert_eq!(found.len(), want.len(), "{found:?}");
        for ((package, requirement, at), (name, want)) in found.iter().zip(want) {
            assert_eq!((package.as_str(), requirement.as_str(), at.as_str()), (name, want, name));
        }
    }
}
