//! Show Bytecode: the class files a source file compiled to (Gradle, Maven or IDEA output folders, matched by the
//! class file's `SourceFile` attribute, so `Foo.kt` finds `FooKt` and every class it declares) and their `javap`
//! disassembly.

use ide_core::{IdeError, IdeResult};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::SystemTime;

/// Build files that make their folder a module.
const MODULE_MARKERS: [&str; 4] = ["build.gradle.kts", "build.gradle", "pom.xml", "build.sbt"];
const LANGUAGES: [&str; 4] = ["java", "kotlin", "groovy", "scala"];

/// The folder of the build file nearest to `source` inside `root`, or `root`.
pub fn module_of(source: &Path, root: &Path) -> PathBuf {
    let mut dir = source.parent();
    while let Some(d) = dir.filter(|d| d.starts_with(root)) {
        if MODULE_MARKERS.iter().any(|m| d.join(m).is_file()) {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    root.to_path_buf()
}

/// The class output folders of a module: Gradle `build/classes/<language>/<source set>`, Maven `target/classes` and
/// `target/test-classes`, IDEA `out/production|test/<module>`.
pub fn output_dirs(module: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let classes = module.join("build/classes");
    for language in LANGUAGES {
        out.extend(sub_dirs(&classes.join(language)));
    }
    out.extend(["target/classes", "target/test-classes"].map(|d| module.join(d)).into_iter().filter(|d| d.is_dir()));
    for kind in ["production", "test"] {
        out.extend(sub_dirs(&module.join("out").join(kind)));
    }
    out
}

/// The source set `source` belongs to in `module`: the folder under its `src` (`main`, `test`, `commonMain`).
pub fn source_set(source: &Path, module: &Path) -> Option<String> {
    let mut parts = source.strip_prefix(module).ok()?.components();
    if parts.next()?.as_os_str() != "src" {
        return None;
    }
    let set = parts.next()?.as_os_str().to_str()?.to_owned();
    parts.next().map(|_| set)
}

/// The output folders of [`output_dirs`] that the source set of `source` compiles to (Gradle's folder of the same
/// name, Maven's and IDEA's test or main one); all of them for a source outside `src/<set>`.
pub fn output_dirs_of(module: &Path, source: &Path) -> Vec<PathBuf> {
    let all = output_dirs(module);
    let Some(set) = source_set(source, module) else { return all };
    let name = |d: &Path| d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let test = set == "test";
    all.into_iter()
        .filter(|d| {
            if d.starts_with(module.join("build/classes")) {
                name(d) == set
            } else if d.starts_with(module.join("target")) {
                (name(d) == "test-classes") == test
            } else {
                d.parent().is_some_and(|p| name(p) == if test { "test" } else { "production" })
            }
        })
        .collect()
}

fn sub_dirs(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> =
        std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
    dirs.sort();
    dirs
}

/// The package a Java / Kotlin / Groovy / Scala source declares (`package a.b`, with or without `;`).
pub fn package_of(text: &str) -> Option<String> {
    let mut in_block = false;
    for line in text.lines() {
        let mut l = line.trim();
        if in_block {
            match l.find("*/") {
                Some(end) => {
                    in_block = false;
                    l = l[end + 2..].trim();
                }
                None => continue,
            }
        }
        if l.starts_with("/*") {
            if !l.contains("*/") {
                in_block = true;
            }
            continue;
        }
        if l.is_empty() || l.starts_with("//") || l.starts_with('@') {
            continue;
        }
        let rest = l.strip_prefix("package ")?;
        let name: String =
            rest.chars().take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.' || *c == '`').collect();
        return Some(name.replace('`', ""));
    }
    None
}

/// The class files compiled from `source` (its package folder in each output folder, `SourceFile` = its name), outer
/// classes before their inner ones.
pub fn classes_of(source: &Path, text: &str, outputs: &[PathBuf]) -> Vec<PathBuf> {
    let Some(name) = source.file_name().and_then(|n| n.to_str()) else { return Vec::new() };
    let package = package_of(text).unwrap_or_default();
    let mut found = Vec::new();
    for out in outputs {
        let dir = package.split('.').filter(|p| !p.is_empty()).fold(out.clone(), |d, p| d.join(p));
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "class")
                && std::fs::read(&path).ok().and_then(|b| source_file(&b)).as_deref() == Some(name)
            {
                found.push(path);
            }
        }
    }
    found.sort_by_key(|p| {
        let stem = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        (stem.matches('$').count(), stem)
    });
    found
}

/// Whether `source` changed after its newest class file was written.
pub fn outdated(source: &Path, classes: &[PathBuf]) -> bool {
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let newest = classes.iter().filter_map(|c| modified(c)).max().unwrap_or(SystemTime::UNIX_EPOCH);
    modified(source).is_some_and(|s| s > newest)
}

/// The `SourceFile` attribute of a class file.
pub fn source_file(bytes: &[u8]) -> Option<String> {
    let mut r = Reader { bytes, at: 0 };
    if r.u4()? != 0xCAFE_BABE {
        return None;
    }
    r.skip(4)?;
    let count = r.u2()? as usize;
    let mut utf8: Vec<Option<String>> = vec![None; count];
    let mut i = 1;
    while i < count {
        let tag = r.u1()?;
        match tag {
            1 => {
                let len = r.u2()? as usize;
                let raw = r.take(len)?;
                utf8[i] = Some(String::from_utf8_lossy(raw).into_owned());
            }
            3 | 4 => r.skip(4)?,
            5 | 6 => {
                r.skip(8)?;
                i += 1;
            }
            7 | 8 | 16 | 19 | 20 => r.skip(2)?,
            9 | 10 | 11 | 12 | 17 | 18 => r.skip(4)?,
            15 => r.skip(3)?,
            _ => return None,
        }
        i += 1;
    }
    r.skip(6)?;
    let interfaces = r.u2()? as usize;
    r.skip(interfaces * 2)?;
    for _ in 0..2 {
        let members = r.u2()?;
        for _ in 0..members {
            r.skip(6)?;
            skip_attributes(&mut r)?;
        }
    }
    let attributes = r.u2()?;
    for _ in 0..attributes {
        let name = r.u2()? as usize;
        let len = r.u4()? as usize;
        if utf8.get(name)?.as_deref() == Some("SourceFile") && len == 2 {
            return utf8.get(r.u2()? as usize)?.clone();
        }
        r.skip(len)?;
    }
    None
}

fn skip_attributes(r: &mut Reader) -> Option<()> {
    let count = r.u2()?;
    for _ in 0..count {
        r.skip(2)?;
        let len = r.u4()? as usize;
        r.skip(len)?;
    }
    Some(())
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let slice = self.bytes.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(slice)
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        self.take(n).map(|_| ())
    }

    fn u1(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    fn u2(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    fn u4(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }
}

/// `javap` of the JDK at `jdk_home` (else the one on `PATH`) over `classes`: members of every visibility, their code
/// and line numbers.
pub fn disassemble(jdk_home: Option<&Path>, classes: &[PathBuf]) -> IdeResult<String> {
    if classes.is_empty() {
        return Err(IdeError::not_found("No class files"));
    }
    let exe = if cfg!(windows) { "javap.exe" } else { "javap" };
    let javap = jdk_home.map(|h| h.join("bin").join(exe)).filter(|p| p.is_file()).unwrap_or_else(|| PathBuf::from(exe));
    let mut command = Command::new(&javap);
    command.args(["-c", "-p", "-l", "-constants"]).args(classes).env_remove("JAVA_TOOL_OPTIONS");
    let output = ide_core::process::prepare(&mut command)
        .output()
        .map_err(|e| IdeError::unavailable(format!("Cannot run {}: {e}", javap.display())))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(IdeError::unavailable(format!("javap failed: {}", err.trim())));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `javap` is readied like every child (on Windows: no console window): it gets the environment overlay.
    #[cfg(unix)]
    #[test]
    fn javap_runs_prepared() {
        use std::os::unix::fs::PermissionsExt as _;
        ide_core::process::set_env_overlay(vec![("OPENIDEA_TEST_PREPARED".into(), Some("yes".into()))]);
        let jdk = tempfile::tempdir().unwrap();
        let javap = jdk.path().join("bin/javap");
        std::fs::create_dir_all(javap.parent().unwrap()).unwrap();
        std::fs::write(&javap, "#!/bin/sh\necho \"prepared=$OPENIDEA_TEST_PREPARED\"\n").unwrap();
        std::fs::set_permissions(&javap, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = disassemble(Some(jdk.path()), &[PathBuf::from("A.class")]).unwrap();
        assert_eq!(out.trim(), "prepared=yes");
    }

    #[test]
    fn the_package_comes_after_comments_and_annotations() {
        assert_eq!(package_of("// x\n/* a\n b */\n@file:JvmName(\"A\")\npackage a.b.c\n").as_deref(), Some("a.b.c"));
        assert_eq!(package_of("package `in`.x;\nclass A {}").as_deref(), Some("in.x"));
        assert_eq!(package_of("class A {}"), None);
    }

    #[test]
    fn a_module_is_the_folder_of_the_nearest_build_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("app/src/main/kotlin")).unwrap();
        std::fs::write(root.join("app/build.gradle.kts"), "").unwrap();
        std::fs::create_dir_all(root.join("build/classes/kotlin/main")).unwrap();
        std::fs::create_dir_all(root.join("build/classes/java/test")).unwrap();
        let source = root.join("app/src/main/kotlin/A.kt");
        assert_eq!(module_of(&source, root), root.join("app"));
        assert_eq!(module_of(&root.join("Top.kt"), root), root);
        assert_eq!(output_dirs(root), [root.join("build/classes/java/test"), root.join("build/classes/kotlin/main")]);
    }

    #[test]
    fn a_source_sees_only_the_outputs_of_its_source_set() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for d in ["build/classes/kotlin/main", "build/classes/kotlin/test", "target/classes", "target/test-classes"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let main = root.join("src/main/kotlin/shop/Helpers.kt");
        let test = root.join("src/test/kotlin/shop/Helpers.kt");
        assert_eq!(source_set(&main, root).as_deref(), Some("main"));
        assert_eq!(output_dirs_of(root, &main), [root.join("build/classes/kotlin/main"), root.join("target/classes")]);
        assert_eq!(
            output_dirs_of(root, &test),
            [root.join("build/classes/kotlin/test"), root.join("target/test-classes")]
        );
        assert_eq!(output_dirs_of(root, &root.join("Script.kt")).len(), 4);
    }

    /// A class file `javac` wrote, with `SourceFile` = `Prices.java` after a field and a method with code.
    #[test]
    fn the_source_file_attribute_is_read_past_fields_and_methods() {
        let Some(javac) = crate::working_javac() else { return };
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("Prices.java");
        std::fs::write(&src, "class Prices { long n = 1L; double d = 2.0; int f() { return 1; } class Inner {} }")
            .unwrap();
        let ok = Command::new(javac).arg("-d").arg(dir.path()).arg(&src).env_remove("JAVA_TOOL_OPTIONS").status();
        assert!(ok.unwrap().success());
        let outer = std::fs::read(dir.path().join("Prices.class")).unwrap();
        assert_eq!(source_file(&outer).as_deref(), Some("Prices.java"));
        let found = classes_of(&src, "class Prices {}", &[dir.path().to_path_buf()]);
        let names: Vec<_> = found.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, ["Prices.class", "Prices$Inner.class"]);
        assert!(!outdated(&src, &found));
        let text = disassemble(None, &found).unwrap();
        assert!(text.contains("int f();") && text.contains("iconst_1") && text.contains("LineNumberTable"), "{text}");
        assert!(source_file(b"\xca\xfe\xba\xbe\0\0").is_none());
    }
}
