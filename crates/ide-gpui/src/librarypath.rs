//! Where the document of a library class lies under External Libraries: the servers open classes as
//! `jdt://` and `jar:` documents or as files of their own cache, the tree lists the entries of archives.

use crate::detekt::percent_decode as decode;
use ide_lsp::types::LibrarySourceOrigin;
use std::path::{Path, PathBuf};

/// `/C:/x` (a drive path inside a URI) as `C:/x`.
fn uri_path(path: &str) -> &str {
    let drive = path.as_bytes();
    if drive.len() > 3 && drive[0] == b'/' && drive[1].is_ascii_alphabetic() && &drive[2..4] == b":/" {
        &path[1..]
    } else {
        path
    }
}

fn parent(path: &str, levels: usize) -> &str {
    (0..levels).fold(path, |p, _| p.rsplit_once('/').map_or("", |(dir, _)| dir))
}

fn without_extension(entry: &str) -> &str {
    let name = entry.rfind('/').map_or(0, |i| i + 1);
    entry[name..].rfind('.').map_or(entry, |dot| &entry[..name + dot])
}

/// The class `stem` (an entry without its extension) of `jar` in its jar: the binary one for a `-sources.jar`.
/// `archives`: the archive roots (`<jar>!`) External Libraries lists.
fn jar_candidates(jar: &str, stem: &str, archives: &[PathBuf]) -> Vec<String> {
    let binary = jar.strip_suffix("-sources.jar").map_or_else(|| jar.to_owned(), |b| format!("{b}.jar"));
    let mut candidates = vec![format!("{binary}!/{stem}.class")];
    let archives: Vec<String> = archives.iter().map(|a| a.to_string_lossy().replace('\\', "/")).collect();
    // Gradle caches the binary and the sources jar in separate hash directories of one version.
    let version = parent(jar, 2);
    if jar != binary && parent(version, 3).ends_with("/files-2.1") && !archives.contains(&format!("{binary}!")) {
        let name = binary.rsplit('/').next().unwrap_or_default();
        for root in archives.iter().filter(|r| r.ends_with(&format!("/{name}!")) && parent(r, 2) == version) {
            candidates.push(format!("{root}/{stem}.class"));
        }
    }
    // JDK 8: `<home>/jre/lib/rt.jar` with its sources in `<home>/src.zip`.
    if jar.ends_with("/rt.jar") {
        candidates.push(format!("{}/src.zip!/{stem}.java", parent(jar, 3)));
    }
    candidates
}

/// The paths a library document `uri` may have under External Libraries, most specific first: jdtls's
/// `jdt://contents/…` classes, `jar:` entries and decompiled `file:` classes. Empty for anything else.
pub fn entry_paths(uri: &str, archives: &[PathBuf]) -> Vec<String> {
    let base = uri.split(['?', '#']).next().unwrap_or_default();
    if let Some(rest) = base.strip_prefix("file:") {
        let path = decode(rest.strip_prefix("//").unwrap_or(rest));
        return if path.ends_with(".class") { vec![uri_path(&path).to_owned()] } else { Vec::new() };
    }
    if let Some(rest) = base.strip_prefix("jar:") {
        let rest = rest.strip_prefix("file:").unwrap_or(rest);
        let Some((jar, entry)) = rest.strip_prefix("//").unwrap_or(rest).split_once("!/") else { return Vec::new() };
        let (jar, entry) = (decode(jar), decode(entry));
        let jar = uri_path(&jar);
        let exact = format!("{jar}!/{entry}");
        let others = jar_candidates(jar, without_extension(&entry), archives);
        return std::iter::once(exact.clone()).chain(others.into_iter().filter(|p| *p != exact)).collect();
    }
    // jdt://contents/<jar or module>/<package>/<Class.class>?=<project>/<escaped jar path><package(Class.class
    let Some(rest) = base.strip_prefix("jdt://contents/") else { return Vec::new() };
    let segments: Vec<String> = rest.split('/').map(decode).collect();
    let [module, package, file] = segments.as_slice() else { return Vec::new() };
    let class = file.strip_suffix(".class").or_else(|| file.strip_suffix(".java")).unwrap_or(file);
    let stem = if package.is_empty() { class.to_owned() } else { format!("{}/{class}", package.replace('.', "/")) };
    let query = decode(uri.split('?').nth(1).unwrap_or_default());
    let Some((_, handle)) = query.split_once('/') else { return Vec::new() };
    let handle = handle.replace('\\', "");
    let jar = uri_path(handle.split(['<', '(', '`', '=']).next().unwrap_or_default());
    if jar.is_empty() {
        return Vec::new();
    }
    // JDK 9 and later: `<home>/lib/jrt-fs.jar`, with the sources per module in `<home>/lib/src.zip`.
    if jar.ends_with("/jrt-fs.jar") {
        return vec![format!("{}/src.zip!/{module}/{stem}.java", parent(jar, 1))];
    }
    jar_candidates(jar, &stem, archives)
}

/// The paths a file of java-analyzer's cache may have under External Libraries. A class with a binary
/// jar is its `.class` there, before the entry of the sources. The image of JDK 9 and later is not
/// listed, so its entry in `src.zip` is used.
pub fn origin_paths(origin: &LibrarySourceOrigin) -> Vec<String> {
    let archive = origin.archive.replace('\\', "/");
    let archive = archive.trim_end_matches('/');
    let entry = origin.entry.trim_start_matches('/');
    let is = |path: &str, extensions: &[&str]| {
        Path::new(path).extension().is_some_and(|x| extensions.iter().any(|e| x.eq_ignore_ascii_case(e)))
    };
    // The stub of a class directory names the directory, which the tree lists as a folder.
    let separator = if is(archive, &["jar", "zip"]) { "!/" } else { "/" };
    let exact = format!("{archive}{separator}{entry}");
    match origin.binary_archive.as_ref().map(|b| b.replace('\\', "/")).filter(|b| is(b, &["jar"])) {
        Some(binary) => vec![format!("{binary}!/{}.class", without_extension(entry)), exact],
        None => vec![exact],
    }
}

/// The kind of the archive entry `path`. Reads the archive.
fn archive_kind(path: &Path) -> Option<ide_vfs::EntryKind> {
    let (archive, entry) = ide_vfs::split_archive_path(path)?;
    let (dir, name) = entry.rsplit_once('/').unwrap_or(("", &entry));
    ide_vfs::read_archive_dir(&archive, dir).ok()?.into_iter().find(|e| e.name == name).map(|e| e.kind)
}

/// Whether `path` is on disk or in its archive.
pub fn exists(path: &Path) -> bool {
    if ide_vfs::is_archive_path(path) { archive_kind(path).is_some() } else { path.exists() }
}

/// Whether `path` is a folder inside an archive.
pub fn is_archive_dir(path: &Path) -> bool {
    archive_kind(path) == Some(ide_vfs::EntryKind::Dir)
}

/// A class or a library's Java source, which opens as the Java server's document of it: the file itself is no
/// file a server knows, so nothing in it can be navigated.
pub fn opens_through_server(path: &Path) -> bool {
    let uri = ide_core::is_virtual_uri(&path.to_string_lossy());
    let is = |ext: &str| path.extension().is_some_and(|e| e.eq_ignore_ascii_case(ext));
    !uri && (is("class") || is_library_source(path))
}

/// A Java source in a library archive (`src.zip`, a sources jar).
pub fn is_library_source(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "java") && ide_vfs::is_archive_path(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_documents_name_their_archive_entry() {
        let m2 = "/Users/me/.m2/repository/org/springframework/boot/spring-boot/4.1.1";
        let escaped = m2.replace('/', "%5C%2F");
        let boot = format!(
            "jdt://contents/spring-boot-4.1.1.jar/org.springframework.boot/SpringApplication.class?=demo/{escaped}%5C%2Fspring-boot-4.1.1.jar%3Corg.springframework.boot%28SpringApplication.class"
        );
        let class = format!("{m2}/spring-boot-4.1.1.jar!/org/springframework/boot/SpringApplication.class");
        let cases: [(&str, &[&str]); 9] = [
            (&boot, &[&class]),
            (
                "jdt://contents/a.jar//C.class?=p/%5C/g%5C/files-2.1%5C/a.jar%3C%28C.class",
                &["/g/files-2.1/a.jar!/C.class"],
            ),
            (
                "jdt://contents/java.base/java.lang/String.class?=p/%5C/jdk%5C/lib%5C/jrt-fs.jar%60java.base=/javadoc_location=/x=/%3Cjava.lang%28String.class",
                &["/jdk/lib/src.zip!/java.base/java/lang/String.java"],
            ),
            (
                "jdt://contents/rt.jar/java.lang/String.class?=p/%5C/jdk8%5C/jre%5C/lib%5C/rt.jar%3Cjava.lang%28String.class",
                &["/jdk8/jre/lib/rt.jar!/java/lang/String.class", "/jdk8/src.zip!/java/lang/String.java"],
            ),
            ("jdt://contents/a.jar/p/C.class?=x/%5C/C:%5C/m2%5C/a.jar%3Cp%28C.class", &["C:/m2/a.jar!/p/C.class"]),
            ("jar:///home/me/a-1.0.jar!/org/x/Y.class", &["/home/me/a-1.0.jar!/org/x/Y.class"]),
            (
                "jar:file:///m2/my%20lib/a-1.0-sources.jar!/org/x/Y.kt",
                &["/m2/my lib/a-1.0-sources.jar!/org/x/Y.kt", "/m2/my lib/a-1.0.jar!/org/x/Y.class"],
            ),
            ("file:///lib/classes/p/C.class", &["/lib/classes/p/C.class"]),
            ("untitled:Untitled-1", &[]),
        ];
        for (uri, expected) in cases {
            assert_eq!(entry_paths(uri, &[]), expected, "{uri}");
        }
        assert!(entry_paths("/jdk/lib/src.zip!/java.base/java/lang/String.java", &[]).is_empty());
    }

    #[test]
    fn a_gradle_sources_jar_finds_the_binary_jar_of_its_version() {
        let gradle = "/home/me/.gradle/caches/modules-2/files-2.1/org.example/a/1.0";
        let uri = format!("jar:file://{gradle}/s/a-1.0-sources.jar!/org/x/Y.java");
        let sources = format!("{gradle}/s/a-1.0-sources.jar!/org/x/Y.java");
        let beside = format!("{gradle}/s/a-1.0.jar!/org/x/Y.class");
        let binary = format!("{gradle}/b/a-1.0.jar!");
        let found = entry_paths(&uri, &[PathBuf::from(&binary)]);
        assert_eq!(found, [sources.clone(), beside.clone(), format!("{binary}/org/x/Y.class")]);
        for other in [binary.replace("/1.0/", "/2.0/"), binary.replace("/a/", "/b/"), format!("{gradle}/b/b-1.0.jar!")]
        {
            assert_eq!(entry_paths(&uri, &[PathBuf::from(other)]), [sources.clone(), beside.clone()]);
        }
    }

    #[test]
    fn a_cached_source_leads_to_its_class_and_its_source() {
        let origin = |archive: &str, entry: &str, binary: Option<&str>| {
            origin_paths(&LibrarySourceOrigin {
                archive: archive.into(),
                entry: entry.into(),
                binary_archive: binary.map(str::to_owned),
            })
        };
        assert_eq!(
            origin("/jdk21/lib/src.zip", "java.base/java/util/List.java", Some("/jdk21/lib/modules")),
            ["/jdk21/lib/src.zip!/java.base/java/util/List.java"]
        );
        assert_eq!(
            origin("/g/s1/a-1.0-sources.jar", "org/x/Y.java", Some("/g/b2/a-1.0.jar")),
            ["/g/b2/a-1.0.jar!/org/x/Y.class", "/g/s1/a-1.0-sources.jar!/org/x/Y.java"]
        );
        assert_eq!(origin("/m2/a-1.0.jar", "org/x/Y.class", None), ["/m2/a-1.0.jar!/org/x/Y.class"]);
        assert_eq!(origin(r"C:\p\classes\", "/org/x/Y.class", None), ["C:/p/classes/org/x/Y.class"]);
    }
}
