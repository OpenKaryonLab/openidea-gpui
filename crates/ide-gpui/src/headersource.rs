//! Navigate › Switch Header/Source (F10) and the header/source pairs of Related Symbol, as the web editor
//! (`src/editor/navigation/headerSource.ts`): clangd's `textDocument/switchSourceHeader` first, else the
//! nearest file of the same name with the other kind of extension.

use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const HEADERS: &[&str] = &["h", "hh", "hpp", "hxx", "h++", "cuh"];
pub const SOURCES: &[&str] = &["c", "cc", "cpp", "cxx", "c++", "m", "mm", "cu"];

pub const NOT_FOUND: &str = "No header or source file found";

/// Whether `path` is a C-family header or source file, the files the action works in.
pub fn applies(path: &Path) -> bool {
    counterpart_names(path).is_some()
}

/// The file names whose stem matches `path`'s on the other side (header ↔ source), with the group
/// Related Symbol shows them in.
pub fn counterpart_names(path: &Path) -> Option<(Vec<String>, &'static str)> {
    let stem = path.file_stem()?.to_str()?;
    let ext = path.extension()?.to_str()?.to_lowercase();
    if stem.is_empty() {
        return None;
    }
    let (others, group) = if HEADERS.contains(&ext.as_str()) {
        (SOURCES, "Source")
    } else if SOURCES.contains(&ext.as_str()) {
        (HEADERS, "Header")
    } else {
        return None;
    };
    Some((others.iter().map(|e| format!("{stem}.{e}")).collect(), group))
}

/// The counterparts of `path` among `candidates`: those in its own folder when there are any (the pair to
/// switch to), else all of them, nearest folders first.
pub fn rank(path: &Path, candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut unique: Vec<PathBuf> = Vec::new();
    for c in candidates {
        if c != path && !unique.contains(&c) {
            unique.push(c);
        }
    }
    let dir = path.parent();
    let local: Vec<PathBuf> = unique.iter().filter(|c| c.parent() == dir).cloned().collect();
    if !local.is_empty() {
        return local;
    }
    let shared = |c: &Path| path.components().zip(c.components()).take_while(|(a, b)| a == b).count();
    unique.sort_by(|a, b| shared(b).cmp(&shared(a)).then_with(|| a.cmp(b)));
    unique
}

/// The project's files that pair with `path`, ranked; empty for a file that is neither a header nor a source.
pub async fn counterparts(host: &Arc<ide_host::Host>, window: &str, path: &Path) -> Vec<PathBuf> {
    let Some((names, _)) = counterpart_names(path) else { return Vec::new() };
    let mut found = Vec::new();
    for name in names {
        if let Ok(paths) = ide_host::ops::nav::find_files_named(host, window, name).await {
            found.extend(paths.into_iter().map(|p| p.to_path_buf()));
        }
    }
    rank(path, found)
}

/// Switch Header/Source: clangd's answer, else the nearest counterpart by name.
pub async fn switch(
    host: Arc<ide_host::Host>,
    window: Arc<str>,
    request: ide_core::RequestId,
    doc: ide_core::DocId,
    path: PathBuf,
) -> ide_core::IdeResult<Option<PathBuf>> {
    let asked = ide_host::ops::lsp::lsp_switch_source_header(&host, &window, request, doc).await;
    if let Ok(Some(found)) = asked {
        return Ok(Some(PathBuf::from(found)));
    }
    Ok(counterparts(&host, &window, &path).await.into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_header_pairs_with_sources_and_a_source_with_headers() {
        let (names, group) = counterpart_names(Path::new("/p/src/lib.cpp")).unwrap();
        assert_eq!(group, "Header");
        assert!(names.contains(&"lib.h".to_owned()) && names.contains(&"lib.hpp".to_owned()));
        let (names, group) = counterpart_names(Path::new("/p/include/Lib.HH")).unwrap();
        assert_eq!(group, "Source");
        assert!(names.contains(&"Lib.cpp".to_owned()) && names.contains(&"Lib.mm".to_owned()));
        assert!(counterpart_names(Path::new("/p/main.rs")).is_none());
        assert!(counterpart_names(Path::new("/p/Makefile")).is_none());
        assert!(!applies(Path::new("/p/.h")));
    }

    #[test]
    fn the_same_folder_wins_else_the_nearest_folders_come_first() {
        let p = |s: &str| PathBuf::from(s);
        let found = vec![p("/p/include/lib.h"), p("/p/src/lib.h"), p("/p/src/lib.h"), p("/p/src/lib.cpp")];
        assert_eq!(rank(Path::new("/p/src/lib.cpp"), found), vec![p("/p/src/lib.h")]);
        let found = vec![p("/p/other/deep/lib.h"), p("/p/include/lib.h"), p("/p/src/x/lib.h")];
        assert_eq!(
            rank(Path::new("/p/src/lib.cpp"), found),
            vec![p("/p/src/x/lib.h"), p("/p/include/lib.h"), p("/p/other/deep/lib.h")]
        );
    }
}
