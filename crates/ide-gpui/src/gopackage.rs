//! The package clause of a new Go file: the package of the files next to it, else of its folder.

use std::path::Path;

/// How likely the build leaves a file out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Excluded {
    /// It has no build constraint.
    No,
    Constrained,
    /// An `ignore` or `tools` constraint, which no build satisfies.
    Always,
}

/// `text` without the blanks and comments in front, or none for a comment that doesn't end.
fn after_comments(mut text: &str) -> Option<&str> {
    loop {
        text = text.trim_start();
        text = if let Some(comment) = text.strip_prefix("//") {
            &comment[comment.find('\n')?..]
        } else if let Some(comment) = text.strip_prefix("/*") {
            &comment[comment.find("*/")? + 2..]
        } else {
            return Some(text);
        };
    }
}

fn is_identifier(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The package a Go file declares, without a test file's `_test`.
fn clause(text: &str) -> Option<(String, Excluded)> {
    let rest = after_comments(text)?;
    let name = rest.strip_prefix("package").filter(|r| r.starts_with(char::is_whitespace))?.trim_start();
    let name = &name[..name.find(|c| !is_identifier(c)).unwrap_or(name.len())];
    if name.is_empty() || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let constraint = text[..text.len() - rest.len()].lines().find_map(|line| {
        let line = line.strip_prefix("//")?;
        let line =
            line.strip_prefix("go:build").or_else(|| line.trim_start_matches([' ', '\t']).strip_prefix("+build"));
        line.filter(|l| l.starts_with([' ', '\t'])).map(str::trim)
    });
    let excluded = match constraint {
        None => Excluded::No,
        Some("ignore" | "tools") => Excluded::Always,
        Some(_) => Excluded::Constrained,
    };
    Some((name.strip_suffix("_test").unwrap_or(name).to_owned(), excluded))
}

/// The clause that speaks for the Go files of `dir`. A file with a build constraint may be a script
/// (`//go:build ignore`, `package main`) or a tools list, so the file least likely left out of the build decides.
fn sibling(dir: &Path) -> Option<(String, Excluded)> {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.ends_with(".go"))
        .collect();
    names.sort_by_key(|n| (n.ends_with("_test.go"), n.clone()));
    let mut best: Option<(String, Excluded)> = None;
    for name in names {
        let found = std::fs::read_to_string(dir.join(name)).ok().and_then(|text| clause(&text));
        if let Some(found) = found.filter(|f| best.as_ref().is_none_or(|b| f.1 < b.1)) {
            let sure = found.1 == Excluded::No;
            best = Some(found);
            if sure {
                break;
            }
        }
    }
    best
}

const KEYWORDS: &str = "break case chan const continue default defer else fallthrough for func go goto if import \
     interface map package range return select struct switch type var";

/// `name` as a package name, if it can be one.
fn as_package(name: &str) -> Option<String> {
    let name: String = name.to_lowercase().chars().filter(|c| is_identifier(*c)).collect();
    let valid = !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && !KEYWORDS.split_whitespace().any(|k| k == name);
    valid.then_some(name)
}

/// `(foo, v3)` of a go.mod's `module example.com/foo/v3`.
fn versioned_module(go_mod: &str) -> Option<(&str, &str)> {
    let path = go_mod.lines().find_map(|l| l.trim().strip_prefix("module").filter(|r| r.starts_with([' ', '\t'])))?;
    let path = path.split_whitespace().next()?.trim_matches(['"', '`']);
    let (module, version) = path.rsplit_once('/')?;
    let digits = version.strip_prefix('v')?;
    let numbered = !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit());
    // The host alone is no name.
    module.rsplit_once('/').filter(|_| numbered).map(|(_, name)| (name, version))
}

/// The package of a new Go file in `dir`: that of the files there, `main` under `cmd/`, else the folder's name. A
/// folder of a command's own packages (`cmd/app/config`, anything under `cmd/app/internal`) goes by its name too, and
/// the folder of a module's major version (`foo/v3` with its own go.mod) by the module's.
pub fn of_folder(dir: &Path, project: &Path) -> String {
    if let Some((name, _)) = sibling(dir) {
        return name;
    }
    let below: Vec<_> = dir
        .strip_prefix(project)
        .unwrap_or(dir)
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    let folder = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let go_mod = std::fs::read_to_string(dir.join("go.mod")).unwrap_or_default();
    let module = versioned_module(&go_mod).filter(|(_, version)| *version == folder).map(|(name, _)| name);
    let parents = &below[..below.len().saturating_sub(1)];
    if let Some(cmd) = parents.iter().rposition(|n| n == "cmd") {
        // `internal` packages are only there to be imported.
        let internal = below[cmd + 1..].iter().any(|n| n == "internal");
        // Whether a folder in between holds a command; a script the build ignores doesn't make it one.
        let in_command = dir
            .ancestors()
            .skip(1)
            .take(parents.len() - cmd - 1)
            .filter_map(sibling)
            .any(|(name, excluded)| name == "main" && excluded < Excluded::Always);
        // `cmd/app/v2` with its own go.mod is the command's next version.
        if !internal && (!in_command || module.is_some()) {
            return "main".into();
        }
    }
    module.and_then(as_package).or_else(|| as_package(&folder)).unwrap_or_else(|| "main".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GEN: &str = "//go:build ignore\n\npackage main\n";

    /// The package for `folder` of a project with `files`.
    fn package(folder: &str, files: &[(&str, &str)]) -> String {
        let project = tempfile::tempdir().unwrap();
        for (file, text) in files {
            let path = project.path().join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        of_folder(&project.path().join(folder), project.path())
    }

    #[test]
    fn the_files_next_to_it_that_the_build_uses_decide() {
        let rows: &[(&[(&str, &str)], &str)] = &[
            (&[("gen.go", GEN), ("store.go", "package storage\n")], "storage"),
            (&[("gen.go", "// +build ignore\n\npackage main\n"), ("store.go", "package storage\n")], "storage"),
            (&[("deps.go", "//go:build tools\n\npackage tools\n"), ("main.go", "package main\n")], "main"),
            (&[("gen.go", GEN), ("store_unix.go", "//go:build unix\n\npackage storage\n")], "storage"),
            (
                &[
                    ("main_linux.go", "//go:build linux\n\npackage main\n"),
                    ("tools.go", "//go:build tools\n\npackage tools\n"),
                ],
                "main",
            ),
            (&[("magefile.go", "//go:build mage\n\npackage main\n"), ("store.go", "package storage\n")], "storage"),
            (
                &[
                    ("store.go", "//go:build !tools\n\npackage storage\n"),
                    ("zz_mage.go", "//go:build mage\n\npackage main\n"),
                ],
                "storage",
            ),
            (&[("gen.go", GEN), ("store_test.go", "package storage_test\n")], "storage"),
            (&[("a.go", GEN), ("b.go", GEN)], "main"),
            (&[("a.go", ""), ("store.go", "package storage\n")], "storage"),
            (&[("a.go", "package storage\n\n//go:build ignore\n"), ("b.go", "package other\n")], "storage"),
            (&[("a_test.go", "package x_test\n"), ("b.go", "package storage\n")], "storage"),
            (&[("doc.go", "/*\nStore implements the\npackage used by servers.\n*/\npackage storage\n")], "storage"),
            (&[("a.go", "// Copyright\r\n/* a **/ /* b */ package storage\r\n")], "storage"),
            (&[("a.go", "/* open\npackage broken\n"), ("b.go", "package storage\n")], "storage"),
            (&[("README.md", "package docs\n")], "store"),
        ];
        for (files, expected) in rows {
            let files: Vec<_> = files.iter().map(|(f, t)| (format!("store/{f}"), *t)).collect();
            let files: Vec<_> = files.iter().map(|(f, t)| (f.as_str(), *t)).collect();
            assert_eq!(package("store", &files), *expected, "{files:?}");
        }
    }

    #[test]
    fn a_folder_without_go_files_gives_its_name() {
        for (folder, expected) in [
            ("internal/store", "store"),
            ("cmd/server", "main"),
            ("pkg/http-util", "httputil"),
            ("cmd/app/internal/config", "config"),
            ("cmd/app/internal", "internal"),
            ("cmd/internal/flags", "flags"),
            ("cmd/tools/lint", "main"),
            ("internal/cmd/app", "main"),
            ("cmd/app/internal/cmd/gen", "main"),
            ("cmd/internals/app", "main"),
            // Keywords can't name a package.
            ("internal/type", "main"),
            ("Default", "main"),
            ("types", "types"),
            ("string", "string"),
        ] {
            assert_eq!(package(folder, &[]), expected, "{folder}");
        }
    }

    #[test]
    fn the_folders_of_a_command_go_by_their_names() {
        let files = [("cmd/app/main.go", "package main\n"), ("cmd/root.go", "package cmd\n")];
        for (folder, expected) in
            [("cmd/app/config", "config"), ("cmd/app/config/yaml", "yaml"), ("cmd/app", "main"), ("cmd/server", "main")]
        {
            assert_eq!(package(folder, &files), expected, "{folder}");
        }
        assert_eq!(package("cmd/tools/lint", &[("cmd/tools/gen.go", GEN)]), "main");
        let next = [("cmd/app/main.go", "package main\n"), ("cmd/app/v2/go.mod", "module example.com/cmd/app/v2\n")];
        assert_eq!(package("cmd/app/v2", &next), "main");
    }

    #[test]
    fn a_major_version_folder_is_named_after_its_module() {
        for (folder, go_mod, expected) in [
            ("foo/v3", "module example.com/foo/v3\n\ngo 1.24\n", "foo"),
            ("v2", "// Deprecated: use v3\r\nmodule example.com/http-util/v2 // v2\r\n", "httputil"),
            ("foo/v10", "module \"example.com/foo/v10\"", "foo"),
            // The folder name stays when the module path gives no usable name.
            ("type/v2", "module example.com/type/v2\n", "v2"),
            ("v2", "module example.com/2fa/v2\n", "v2"),
            ("v2", "module example.com/v2\n", "v2"),
            // Without a module of its own the folder is an API version.
            ("api/v2", "", "v2"),
            ("api/v2", "module example.com/api\n", "v2"),
            ("api/v2", "module example.com/api/v3\n", "v2"),
            ("client", "module example.com/foo/v3\n", "client"),
            ("v2", "module v2\n", "v2"),
        ] {
            assert_eq!(package(folder, &[(&format!("{folder}/go.mod"), go_mod)]), expected, "{folder} {go_mod}");
        }
    }
}
