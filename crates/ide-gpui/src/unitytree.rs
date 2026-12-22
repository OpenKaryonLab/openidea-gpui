//! What a Unity project adds to the Project tree: the assembly name beside each `.asmdef`, and a warning on assets
//! without a `.meta` file.

use ide_vfs::{EntryKind, FileEntry};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const MAX_ASMDEF_BYTES: u64 = 512 * 1024;
const MAX_NAME: usize = 256;

#[derive(Default)]
pub struct Marks {
    /// Assets without a `.meta` file, by folder.
    missing: HashMap<PathBuf, HashSet<String>>,
    names: HashMap<PathBuf, String>,
}

/// Names Unity does not import.
fn skipped_name(name: &str) -> bool {
    name.starts_with('.') || name.ends_with('~') || name.eq_ignore_ascii_case("cvs")
}

fn has_extension(name: &str, extension: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case(extension))
}

fn skipped(e: &FileEntry) -> bool {
    e.hidden || e.ignored || e.excluded || e.kind == EntryKind::Symlink || skipped_name(&e.name)
}

/// Whether Unity imports the folder `dir` of the project `root`, as far as the read folders tell.
fn imported(root: &Path, dir: &Path, read: &HashMap<PathBuf, Vec<FileEntry>>) -> bool {
    let Ok(below) = dir.strip_prefix(root) else { return false };
    if !below.starts_with("Assets") && !below.starts_with("Packages") {
        return false;
    }
    dir.ancestors().take_while(|d| *d != root).all(|d| {
        let name = d.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        let entry = d.parent().and_then(|p| read.get(p)).and_then(|list| list.iter().find(|e| e.name == name));
        !skipped_name(&name) && entry.is_none_or(|e| !skipped(e))
    })
}

impl Marks {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Marks the entries of the folder `dir`, and returns its `.asmdef` files whose names are to be read.
    pub fn folder(&mut self, root: &Path, dir: &Path, read: &HashMap<PathBuf, Vec<FileEntry>>) -> Vec<PathBuf> {
        self.missing.remove(dir);
        self.names.retain(|path, _| path.parent() != Some(dir));
        let Some(entries) = read.get(dir).filter(|_| imported(root, dir, read)) else { return Vec::new() };
        let metas: HashSet<String> = entries
            .iter()
            .filter(|e| e.kind == EntryKind::File && has_extension(&e.name, "meta"))
            .map(|e| e.name.to_lowercase())
            .collect();
        let shown = || {
            entries.iter().filter(|e| !skipped(e) && !has_extension(&e.name, "meta") && !has_extension(&e.name, "tmp"))
        };
        if dir.strip_prefix(root).is_ok_and(|d| d.starts_with("Assets")) {
            let missing: HashSet<String> = shown()
                .filter(|e| !metas.contains(&format!("{}.meta", e.name.to_lowercase())))
                .map(|e| e.name.clone())
                .collect();
            if !missing.is_empty() {
                self.missing.insert(dir.to_path_buf(), missing);
            }
        }
        shown()
            .filter(|e| e.kind == EntryKind::File && has_extension(&e.name, "asmdef") && e.size <= MAX_ASMDEF_BYTES)
            .map(|e| e.path.to_path_buf())
            .collect()
    }

    pub fn set_name(&mut self, path: PathBuf, text: &str) {
        let name = ide_workspace::unity::model::parse_asmdef(text).ok().map(|d| d.name);
        if let Some(name) = name.filter(|n| n.len() <= MAX_NAME) {
            self.names.insert(path, name);
        }
    }

    pub fn missing_meta(&self, path: &Path) -> bool {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else { return false };
        self.missing.get(dir).is_some_and(|names| names.contains(name.to_string_lossy().as_ref()))
    }

    pub fn assembly(&self, path: &Path) -> Option<&str> {
        self.names.get(path).map(String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(dir: &str, names: &[(&str, EntryKind)]) -> (PathBuf, Vec<FileEntry>) {
        let entry = |&(name, kind): &(&str, EntryKind)| FileEntry {
            name: name.into(),
            path: Path::new(dir).join(name).into(),
            kind,
            size: 10,
            mtime_ms: 0.,
            ignored: name == "Ignored",
            excluded: false,
            hidden: name.starts_with('.'),
            target_kind: None,
        };
        (dir.into(), names.iter().map(entry).collect())
    }

    #[test]
    fn assets_without_a_meta_file_are_marked_where_unity_imports_them() {
        use EntryKind::{Dir, File, Symlink};
        let read = HashMap::from([
            listing("/g", &[("Assets", Dir), ("Packages", Dir), ("Docs", Dir)]),
            listing(
                "/g/Assets",
                &[
                    ("A.cs", File),
                    ("B.cs", File),
                    ("b.CS.meta", File),
                    ("C.tmp", File),
                    ("Old~", Dir),
                    (".x", File),
                    ("Ignored", Dir),
                    ("Link", Symlink),
                    ("Art", Dir),
                    ("Art.meta", File),
                ],
            ),
            listing("/g/Assets/Ignored", &[("D.cs", File)]),
            listing("/g/Packages", &[("P.asmdef", File)]),
            listing("/g/Docs", &[("E.md", File), ("E.asmdef", File)]),
        ]);
        let (mut marks, root) = (Marks::default(), Path::new("/g"));
        for dir in ["/g", "/g/Assets", "/g/Assets/Ignored", "/g/Docs"] {
            assert!(marks.folder(root, Path::new(dir), &read).is_empty(), "{dir}");
        }
        let at = |name: &str| marks.missing_meta(&Path::new("/g/Assets").join(name));
        assert!(at("A.cs"));
        for name in ["B.cs", "b.CS.meta", "C.tmp", "Old~", ".x", "Ignored", "Link", "Art", "Ignored/D.cs"] {
            assert!(!at(name), "{name}");
        }
        assert!(!marks.missing_meta(Path::new("/g/Docs/E.md")));

        // A package's files are read for names only.
        let asmdef = PathBuf::from("/g/Packages/P.asmdef");
        assert_eq!(marks.folder(root, Path::new("/g/Packages"), &read), std::slice::from_ref(&asmdef));
        assert!(!marks.missing_meta(&asmdef));
        marks.set_name(asmdef.clone(), "\u{feff}{ // the game\n \"name\": \"Game\", }");
        assert_eq!(marks.assembly(&asmdef), Some("Game"));
        marks.folder(root, Path::new("/g/Packages"), &read);
        assert_eq!(marks.assembly(&asmdef), None, "read again with its folder");
    }
}
