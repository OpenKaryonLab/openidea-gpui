//! Classes a JVM logger printed in the Run and Debug consoles, `com.acme.OrderService` or shortened as Logback and Log4j
//! do, `c.a.OrderService`. They become links only once the pointer is on their line and the project turned out to have
//! them: looking names up while output streams in would slow a busy console down.

use crate::backend::Backend;
use crate::links::Link;
use crate::workspace::Workspace;
use gpui_kit::{AnyWindowHandle, App, Task, WeakEntity};
use ide_core::{IdeResult, Pos};
use ide_host::{Host, ops};
use regex::Regex;
use std::path::PathBuf;
use std::sync::LazyLock;

/// A lower-case package, in full or shortened, and a class.
static CLASS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:^|[^\p{L}\p{M}\p{N}_$./\\-])((?:[\p{Ll}_][\p{L}\p{M}\p{N}_$]*\.)+\p{Lu}[\p{L}\p{M}\p{N}_$]*)")
        .unwrap()
});
static LEVEL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:TRACE|DEBUG|INFO|WARN|WARNING|ERROR|FATAL)\b").unwrap());
static FRAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*at\s").unwrap());
static PACKAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*package\s+([\w.`]+)").unwrap());
static COMMENTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)/\*.*?\*/|//[^\n]*").unwrap());

/// The classes a log line names where `links`, its other links, leave room; not looked up yet.
pub fn find(text: &str, links: &[Link]) -> Vec<Link> {
    // A stack frame links its file already.
    if text.len() > 4000 || !LEVEL.is_match(text) || FRAME.is_match(text) {
        return Vec::new();
    }
    let chars = |to: usize| text[..to].chars().count();
    let mut found = Vec::new();
    // The character before a name may end the name before it, so a match does not consume what follows.
    let mut from = 0;
    while let Some(m) = CLASS.captures_at(text, from).and_then(|c| c.get(1)) {
        from = m.end();
        let (start, end) = (chars(m.start()), chars(m.end()));
        if links.iter().all(|l| end <= l.range().0 || l.range().1 <= start) {
            found.push(Link::Class { start, end, name: m.as_str().to_owned() });
        }
    }
    found
}

/// The files that can declare the class `name`. Each segment of its package is a prefix, but a package written in full
/// is only itself.
async fn files(host: &Host, window: &str, name: &str) -> IdeResult<Vec<(PathBuf, String)>> {
    let outer = name.split('$').next().unwrap_or(name);
    let Some((package, class)) = outer.rsplit_once('.') else { return Ok(Vec::new()) };
    let (mut exact, mut shortened) = (Vec::new(), Vec::new());
    for ext in ["java", "kt", "scala", "groovy"] {
        for path in ops::nav::find_files_named(host, window, format!("{class}.{ext}")).await? {
            let Ok(text) = ops::fs::fs_read_text(host, window, path.0.clone()).await else { continue };
            let declared = declared_package(&text);
            if declared == package {
                exact.push((path.0, text));
            } else if shortens(package, &declared) {
                shortened.push((path.0, text));
            }
        }
    }
    Ok(if exact.is_empty() { shortened } else { exact })
}

fn declared_package(text: &str) -> String {
    // Comments first: a commented-out `package` line is not the file's package.
    let head = &text[..text.floor_char_boundary(20_000)];
    let code = COMMENTS.replace_all(head, "");
    PACKAGE.captures(&code).map(|m| m[1].replace('`', "")).unwrap_or_default()
}

fn shortens(short: &str, full: &str) -> bool {
    short.split('.').count() == full.split('.').count()
        && short.split('.').zip(full.split('.')).all(|(s, f)| f.starts_with(s))
}

/// The line that declares the class, the innermost named one of `Outer$Inner`; the first line when it isn't found.
fn class_line(text: &str, name: &str) -> u32 {
    let class = name.rsplit('.').next().unwrap_or(name);
    let declared =
        class.split('$').rev().filter(|n| n.starts_with(|c: char| c.is_alphabetic() || c == '_')).find_map(|name| {
            let name = regex::escape(name);
            let declaration = format!(
                r"(?m)^[^/*\n]*\b(?:class|interface|object|enum|record|trait)\s+{name}(?:[^\p{{L}}\p{{N}}_]|$)"
            );
            Some(Regex::new(&declaration).ok()?.find(text)?.start())
        });
    declared.map_or(0, |at| text[..at].matches('\n').count() as u32)
}

/// Those of `classes` that the project has.
pub fn known(classes: Vec<Link>, backend: &Backend, cx: &App) -> Task<Vec<Link>> {
    let found = backend.call(cx, move |host, w| async move {
        let mut known = Vec::new();
        for link in classes {
            if let Link::Class { name, .. } = &link
                && !files(&host, &w, name).await?.is_empty()
            {
                known.push(link);
            }
        }
        Ok(known)
    });
    cx.background_executor().spawn(async move { found.await.unwrap_or_default() })
}

/// Goes to the class, or asks which one when a shortened name means several.
pub fn open(
    name: String,
    focus: bool,
    workspace: &WeakEntity<Workspace>,
    window: Option<AnyWindowHandle>,
    backend: &Backend,
    cx: &mut App,
) {
    let class = name.clone();
    let found = backend.call(cx, move |host, w| async move {
        let files = files(&host, &w, &class).await?;
        Ok(files.into_iter().map(|(path, text)| (path, Pos::new(class_line(&text, &class), 0))).collect::<Vec<_>>())
    });
    let workspace = workspace.clone();
    cx.spawn(async move |cx| {
        let Ok(mut places) = found.await else { return };
        cx.update(|cx| {
            if places.len() == 1 {
                let (path, pos) = places.remove(0);
                return crate::run::show(workspace, window, path, Some(pos), focus, cx);
            }
            let Some(workspace) = workspace.upgrade().filter(|_| !places.is_empty()) else { return };
            let root = workspace.read(cx).project().map(|p| p.root.clone());
            let item = |(path, pos): (PathBuf, Pos)| {
                let shown = root.as_ref().and_then(|r| path.strip_prefix(r).ok()).unwrap_or(&path);
                crate::quick::Item {
                    label: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                    detail: shown.parent().unwrap_or(shown).display().to_string(),
                    pos: Some(pos),
                    path,
                    find: None,
                    run: None,
                    pinned: false,
                }
            };
            let items = places.into_iter().map(item).collect();
            let intel = workspace.read(cx).intel().clone();
            intel.update(cx, |i, cx| i.pick_items("Choose Target File", items, cx));
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(text: &str) -> Vec<String> {
        let links = crate::links::find_links(text);
        let chars: Vec<char> = text.chars().collect();
        let found = find(text, &links).into_iter().map(|l| (l.range(), l));
        found
            .map(|((s, e), l)| {
                let Link::Class { name, .. } = l else { panic!("{l:?}") };
                assert_eq!(chars[s..e].iter().collect::<String>(), name, "the range is the name");
                name
            })
            .collect()
    }

    #[test]
    fn a_log_line_names_its_loggers_class() {
        assert_eq!(names("12:00:01.123 [main] INFO  c.a.o.OrderService - saved"), ["c.a.o.OrderService"]);
        assert_eq!(names("10:00 \u{416} WARN com.acme.Outer$Inner: slow"), ["com.acme.Outer$Inner"]);
        assert_eq!(names("ERROR a.One b.Two"), ["a.One", "b.Two"]);
        assert!(names("c.a.o.OrderService - saved").is_empty(), "no level, no log line");
        assert!(names("INFO OrderService saved").is_empty(), "no package");
        assert!(names("INFO /srv/com.acme.OrderService started").is_empty(), "part of a path");
        assert!(names("\tat com.acme.Error.info(Error.java:4)").is_empty(), "a frame links its file");
    }

    #[test]
    fn a_package_is_shortened_segment_by_segment() {
        assert!(shortens("c.a.orders", "com.acme.orders"));
        assert!(!shortens("c.a", "com.acme.orders"));
        assert!(!shortens("o.a.orders", "com.acme.orders"));
        assert_eq!(declared_package("// package a.b\n/* package c; */\npackage com.`in`.x;\n"), "com.in.x");
    }

    #[test]
    fn the_innermost_named_class_is_shown() {
        let text =
            "package a;\n// class Inner\nclass Outer {\n  static final class Inner {}\n  class InnerMost {}\n}\n";
        assert_eq!(class_line(text, "a.Outer"), 2);
        assert_eq!(class_line(text, "a.Outer$Inner"), 3);
        assert_eq!(class_line(text, "a.Outer$1"), 2, "an anonymous class is in the class around it");
        assert_eq!(class_line(text, "a.Missing"), 0);
    }
}
