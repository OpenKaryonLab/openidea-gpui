//! Clickable places in run output: compiler diagnostics, stack frames and URLs, found with the patterns of
//! `src/features/run/links.ts`. Columns are char indexes of the scanned line; lines and columns of a target are 1-based as printed.

use regex::Regex;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileTarget {
    /// As printed: relative, absolute or (JVM frames) the file under its package directory.
    pub path: String,
    pub line: Option<u32>,
    pub col: Option<u32>,
    /// A JVM frame names a file that several packages may share: look it up in the project, not against the run directory.
    pub by_name: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    Url {
        start: usize,
        end: usize,
        url: String,
    },
    File {
        start: usize,
        end: usize,
        target: FileTarget,
    },
    /// A class a JVM logger printed (`loggerlinks`).
    Class {
        start: usize,
        end: usize,
        name: String,
    },
    /// Text a plugin made clickable: runs its command.
    Plugin {
        start: usize,
        end: usize,
        tooltip: Option<String>,
        run: crate::plugins::ui::RunCommand,
    },
}

impl Link {
    pub fn range(&self) -> (usize, usize) {
        match self {
            Link::Url { start, end, .. }
            | Link::File { start, end, .. }
            | Link::Class { start, end, .. }
            | Link::Plugin { start, end, .. } => (*start, *end),
        }
    }
}

/// CJK and full-width punctuation, and curly quotes: Chinese and Japanese text goes on after a URL without a space, so
/// the URL ends there. Letters are left out, as a path may hold them.
macro_rules! cjk_punctuation {
    () => {
        r"\u{2018}-\u{201f}\u{3000}-\u{3003}\u{3008}-\u{301f}\u{ff01}-\u{ff0f}\u{ff1a}-\u{ff20}\u{ff3b}-\u{ff40}\u{ff5b}-\u{ff65}"
    };
}
pub(crate) use cjk_punctuation;
static URL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(concat!(r#"(?-u:\b)https?://[^\s<>"'`"#, cjk_punctuation!(), "]+")).unwrap());
/// Node prints ES modules this way, spaces and other characters percent-encoded. A bare `?` or `#` starts a query or a
/// hash, no part of the file.
static FILE_URL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(r#"(?-u:\b)file://(/(?:[A-Za-z]:/)?[^\s:?#<>"'`"#, cjk_punctuation!(), r"]+):(\d+)(?::(\d+))?"))
        .unwrap()
});
/// `<string>`, `<stdin>` and `<frozen …>` name no file.
static PYTHON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"File "([^"<>]+)", line (\d+)"#).unwrap());
/// `in /abs/x.php on line 12`: PHP messages.
static ON_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" on line (\d+)").unwrap());
static IN_ABSOLUTE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r" in (?:[A-Za-z]:)?[\\/]").unwrap());
static SPACED_PATH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^[^'"<>]*\.[A-Za-z]\w*$"#).unwrap());
static INNER_EXTENSION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\.[A-Za-z]\w*[,;]?\s").unwrap());
/// rustc's `--> path:line:col` (`:::` for a second file) and a panic's `panicked at path:line:col:`: the path runs
/// up to the position, spaces included.
static RUSTC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"^(?:\s*(?:-->|:::)\s+|.*\bpanicked at (?:'.*', |".*", )?)(.+\.[A-Za-z][A-Za-z0-9_]{0,9}):(\d+):(\d+):?\s*$"#,
    )
    .unwrap()
});
static JVM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(([A-Za-z0-9_$.-]+\.(?:java|kt|kts|scala|groovy|clj)):(\d+)\)").unwrap());
static NODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\.[A-Za-z][A-Za-z0-9_]{0,9}):(\d+):(\d+)").unwrap());
static GENERIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(\.[A-Za-z][A-Za-z0-9_]{0,9})(?::\[?(\d+)(?::(\d+)|,(\d+)\])?|\((\d+)(?:,(\d+))?\))").unwrap()
});

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}
fn is_slash(c: char) -> bool {
    c == '/' || c == '\\'
}
fn is_jvm_class(c: char) -> bool {
    is_word(c) || c == '$'
}
fn is_jvm_method(c: char) -> bool {
    is_word(c) || "$<>-".contains(c)
}
fn is_path_seg(c: char) -> bool {
    is_word(c) || ".@+-".contains(c)
}
/// A letter of any alphabet, a combining mark included (macOS keeps an accent apart from its letter).
fn is_letter(c: char) -> bool {
    c.is_alphanumeric() || ('\u{300}'..='\u{36f}').contains(&c)
}
/// Where the name that ends at `end` starts. After a separator a name may hold any letters and balanced brackets
/// (`app/(shop)/[...slug]/page.tsx`); the first name of a path is plain ASCII, as Chinese text and `[tag]` prefixes run
/// into a path without a space.
fn name_start(t: &[char], end: usize, min: usize) -> usize {
    let mut openers = Vec::new();
    let mut start = end;
    let mut at = end;
    // File names are at most 255 bytes long.
    while at > min.max(end.saturating_sub(255)) {
        match t[at - 1] {
            ']' => openers.push('['),
            ')' => openers.push('('),
            c @ ('[' | '(') => {
                if openers.pop() != Some(c) {
                    break;
                }
            }
            c if is_path_seg(c) || is_letter(c) => {}
            // `[id=integer]` (SvelteKit), `(home,search)` (Expo Router)
            '=' | ',' if !openers.is_empty() => {}
            _ => break,
        }
        at -= 1;
        if openers.is_empty() {
            start = at;
        }
    }
    // `turbopack:///[project]/src/a.ts`, `webpack://(rsc)/src/a.ts`: a bundler's label, not a folder.
    let label = start < end
        && matches!(t[start], '[' | '(')
        && (t[..start].ends_with(&[':', '/', '/', '/']) || t[..start].ends_with(&[':', '/', '/']));
    if start < end && start > min && is_slash(t[start - 1]) && !label {
        return start;
    }
    let mut start = end;
    while start > min && is_path_seg(t[start - 1]) {
        start -= 1;
    }
    start
}
fn is_generic_block(c: char) -> bool {
    is_word(c) || "/.~-".contains(c)
}

/// The class `com.acme.Foo` of a frame `com.acme.Foo.bar(` whose paren is at `paren`.
fn jvm_class_before(t: &[char], paren: usize) -> Option<String> {
    let mut method = paren;
    while method > 0 && is_jvm_method(t[method - 1]) {
        method -= 1;
    }
    if method == paren || method == 0 || t[method - 1] != '.' {
        return None;
    }
    let dot = method - 1;
    let (mut pos, mut class) = (dot, dot);
    loop {
        let mut i = pos;
        while i > 0 && is_jvm_class(t[i - 1]) {
            i -= 1;
        }
        if i == pos {
            break;
        }
        class = i;
        if i > 0 && t[i - 1] == '.' {
            pos = i - 1;
        } else {
            break;
        }
    }
    (class < dot).then(|| t[class..dot].iter().collect())
}

/// The leftmost start (>= `min`) of a path whose extension dot is at `dot`.
fn path_start(t: &[char], dot: usize, min: usize) -> Option<usize> {
    let seg = name_start(t, dot, min);
    if seg == dot {
        return None;
    }
    if t[seg] == '.' {
        let mut stem = seg + 1;
        while stem < dot && t[stem] == '.' {
            stem += 1;
        }
        return (stem < dot).then_some(stem);
    }
    let mut pos = seg;
    while pos > min && is_slash(t[pos - 1]) {
        let slash = pos - 1;
        let s = name_start(t, slash, min);
        if s < slash {
            pos = s;
            continue;
        }
        if slash >= min + 2 && t[slash - 1] == ':' && t[slash - 2].is_ascii_alphabetic() {
            pos = slash - 2;
        } else if t[slash] == '/' {
            pos = if slash > min && t[slash - 1] == '~' { slash - 1 } else { slash };
        }
        break;
    }
    Some(pos)
}

/// The path of a `file://` URL; `None` when an escape in it is broken.
fn decode_path(path: &str) -> Option<String> {
    let mut out = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(b) = bytes.next() {
        let mut digit = || (bytes.next()? as char).to_digit(16);
        out.push(if b == b'%' { (digit()? * 16 + digit()?) as u8 } else { b });
    }
    let path = String::from_utf8(out).ok()?;
    // `file:///C:/x` is the Windows path `C:/x`.
    Some(match path.strip_prefix('/').filter(|p| is_drive(p) && p[2..].starts_with('/')) {
        Some(windows) => windows.to_owned(),
        None => path,
    })
}

/// Where the path that ends `text` starts, after ` in `; `None` when `text` ends in none (`in Command line code`).
fn trailing_path(text: &str) -> Option<usize> {
    // A folder name may hold ` in ` too, so an absolute path is tried first. It may hold spaces when only its last word
    // has an extension: not `/etc/a.conf near b.c`.
    if let Some(m) = IN_ABSOLUTE.find_iter(text).last() {
        let start = m.start() + 4;
        let path = &text[start..];
        let whole = !path.contains(char::is_whitespace) && !path.ends_with(':')
            || SPACED_PATH.is_match(path) && !INNER_EXTENSION.is_match(path);
        if whole && !path.chars().skip(2).any(|c| c == ':') {
            return Some(start);
        }
    }
    let start = text.rfind(" in ")? + 4;
    let path = &text[start..];
    (!path.contains(char::is_whitespace) && SPACED_PATH.is_match(path) && !path.contains("://")).then_some(start)
}

fn trim_url(url: &str) -> &str {
    let open = url.matches('(').count();
    let mut close = url.matches(')').count();
    let mut end = url.len();
    while let Some(last) = url[..end].chars().next_back() {
        if ".,;:!?'\"".contains(last) {
            end -= 1;
        } else if last == ')' && open < close {
            close -= 1;
            end -= 1;
        } else {
            break;
        }
    }
    &url[..end]
}

fn num(m: Option<regex::Match>) -> Option<u32> {
    m.and_then(|m| m.as_str().parse().ok())
}

fn has_at(t: &[char], i: usize, s: &str) -> bool {
    s.chars().enumerate().all(|(k, c)| t.get(i + k) == Some(&c))
}

fn push(links: &mut Vec<Link>, link: Link) {
    let (s, e) = link.range();
    if links.iter().all(|l| l.range().1 <= s || l.range().0 >= e) {
        links.push(link);
    }
}

/// Finds non-overlapping links in `text`; earlier (more specific) patterns win. Long lines have none.
pub fn find_links(text: &str) -> Vec<Link> {
    if text.len() > 4000 {
        return Vec::new();
    }
    let (colon, paren, dot) = (text.contains(':'), text.contains('('), text.contains('.'));
    let python = text.contains("File \"");
    let on_line = text.contains(" on line ");
    if !colon && !paren && !python && !on_line {
        return Vec::new();
    }
    let t: Vec<char> = text.chars().collect();
    let mut b2c = vec![0usize; text.len() + 1];
    for (c, (b, ch)) in text.char_indices().enumerate() {
        for k in 0..ch.len_utf8() {
            b2c[b + k] = c;
        }
    }
    b2c[text.len()] = t.len();
    let mut links: Vec<Link> = Vec::new();

    if colon && text.contains("://") {
        for m in URL.find_iter(text) {
            let url = trim_url(m.as_str());
            let start = b2c[m.start()];
            push(&mut links, Link::Url { start, end: start + url.chars().count(), url: url.to_owned() });
        }
    }
    if colon && text.contains("file:///") {
        for m in FILE_URL.captures_iter(text) {
            let all = m.get(0).unwrap();
            // Cut short: `10:30/x.mjs`.
            if text[all.end()..].starts_with(|c: char| is_word(c) || c == '/') {
                continue;
            }
            let Some(path) = decode_path(&m[1]) else { continue };
            let target = FileTarget { path, line: num(m.get(2)), col: num(m.get(3)), by_name: false };
            push(&mut links, Link::File { start: b2c[all.start()], end: b2c[all.end()], target });
        }
    }
    if python {
        for m in PYTHON.captures_iter(text) {
            let all = m.get(0).unwrap();
            let target = FileTarget { path: m[1].to_owned(), line: num(m.get(2)), col: None, by_name: false };
            push(&mut links, Link::File { start: b2c[all.start()], end: b2c[all.end()], target });
        }
    }
    if colon && let Some(m) = RUSTC.captures(text) {
        let (path, col) = (m.get(1).unwrap(), m.get(3).unwrap());
        let target =
            FileTarget { path: path.as_str().to_owned(), line: num(m.get(2)), col: num(Some(col)), by_name: false };
        push(&mut links, Link::File { start: b2c[path.start()], end: b2c[col.end()], target });
    }
    if paren && colon && dot {
        for m in JVM.captures_iter(text) {
            let all = m.get(0).unwrap();
            let paren_at = b2c[all.start()];
            let file = &m[1];
            let class = jvm_class_before(&t, paren_at);
            let pkg = class.as_deref().and_then(|c| c.rfind('.').map(|i| c[..i].replace('.', "/")));
            let path = pkg.map_or_else(|| file.to_owned(), |p| format!("{p}/{file}"));
            let target = FileTarget { path, line: num(m.get(2)), col: None, by_name: true };
            push(&mut links, Link::File { start: paren_at + 1, end: b2c[all.end()] - 1, target });
        }
    }
    if colon && dot {
        let mut min = 0;
        for m in NODE.captures_iter(text) {
            let all = m.get(0).unwrap();
            let (dot_at, end) = (b2c[all.start()], b2c[all.end()]);
            let ext_end = dot_at + m[1].chars().count();
            let Some(ps) = path_start(&t, dot_at, min) else { continue };
            let (mut start, mut file_from) = (ps, ps);
            if ps >= min + 7 && has_at(&t, ps - 7, "file://") {
                start = ps - 7;
            } else if t[ps] == '/' && ps + 1 < dot_at && ps >= min + 6 && has_at(&t, ps - 6, "file://") {
                start = ps - 6;
                file_from = ps + 1;
            }
            min = end;
            let target = FileTarget {
                path: t[file_from..ext_end].iter().collect(),
                line: num(m.get(2)),
                col: num(m.get(3)),
                by_name: false,
            };
            push(&mut links, Link::File { start, end, target });
        }
    }
    if dot && (colon || paren) {
        let mut min = 0;
        for m in GENERIC.captures_iter(text) {
            let all = m.get(0).unwrap();
            let (dot_at, end) = (b2c[all.start()], b2c[all.end()]);
            let ext_end = dot_at + m[1].chars().count();
            let Some(ps) = path_start(&t, dot_at, min) else { continue };
            min = end;
            if ps > 0 && is_generic_block(t[ps - 1]) {
                continue;
            }
            let target = FileTarget {
                path: t[ps..ext_end].iter().collect(),
                line: num(m.get(2).or(m.get(5))),
                col: num(m.get(3).or(m.get(4)).or(m.get(6))),
                by_name: false,
            };
            push(&mut links, Link::File { start: ps, end, target });
        }
    }
    // Last: `in /abs/x.php(3) : eval()'d code on line 1` is line 3 of the file.
    if on_line {
        let mut from = 0;
        for m in ON_LINE.captures_iter(text) {
            let all = m.get(0).unwrap();
            if let Some(at) = trailing_path(&text[from..all.start()]) {
                let path = text[from + at..all.start()].to_owned();
                let target = FileTarget { path, line: num(m.get(1)), col: None, by_name: false };
                push(&mut links, Link::File { start: b2c[from + at], end: b2c[all.end()], target });
            }
            from = all.end();
        }
    }
    links.sort_by_key(|l| l.range().0);
    links
}

/// `path` joined onto `base`, `.` and `..` resolved; an absolute path (or `file://`) stays. `\` in `path` is a
/// separator too, as tools on Windows print it; there a drive (`C:`) or a share (`\\host\share`) starts a path.
pub fn join_path(base: &Path, path: &str) -> PathBuf {
    // The project may be on a Windows host: its paths are written with `/`.
    let remote_windows = !cfg!(windows) && ide_core::host_path::is_windows(base);
    let joined = join(&base.to_string_lossy(), path, cfg!(windows) || remote_windows);
    PathBuf::from(if remote_windows { joined.replace('\\', "/") } else { joined })
}

fn join(base: &str, path: &str, windows: bool) -> String {
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("file://").unwrap_or(&path);
    let base = if windows { base.replace('\\', "/") } else { base.to_owned() };
    let (base_prefix, _, base_rest) = root(&base, windows);
    let (prefix, rooted, rest) = root(path, windows);
    let (prefix, full) = match (rooted, prefix) {
        (false, _) => (base_prefix, format!("{base_rest}/{rest}")),
        (true, "") => (base_prefix, rest.to_owned()),
        // Opening a share signs in to its server: output must not lead to one the project isn't on.
        (true, share) if share.starts_with("//") && !share.eq_ignore_ascii_case(base_prefix) => {
            ("", format!("{}/{rest}", &share[1..]))
        }
        (true, prefix) => (prefix, rest.to_owned()),
    };
    let mut out: Vec<&str> = Vec::new();
    for seg in full.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    let sep = if windows { "\\" } else { "/" };
    format!("{}{sep}{}", prefix.replace('/', sep), out.join(sep))
}

/// The prefix of the `/`-separated `path` (on Windows its drive `C:` or share `//host/share`), whether it is rooted,
/// and the rest after the root.
fn root(path: &str, windows: bool) -> (&str, bool, &str) {
    if windows {
        // `/C:/x`, the path of a `file:///C:/x` URI
        let path = path.strip_prefix('/').filter(|p| is_drive(p)).unwrap_or(path);
        if let Some(unc) = path.strip_prefix("//") {
            let end = unc.match_indices('/').nth(1).map_or(unc.len(), |(i, _)| i);
            return (&path[..2 + end], true, &unc[end..]);
        }
        if is_drive(path) {
            return (&path[..2], true, &path[2..]);
        }
    }
    match path.strip_prefix('/') {
        Some(rest) => ("", true, rest),
        None => ("", false, path),
    }
}

fn is_drive(path: &str) -> bool {
    let b = path.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

/// Of `paths`, the files named as `target` ends, the one whose folders `target` names too, else the first. Folders
/// are compared with `/`, whichever separator the paths and the tool use.
pub fn best_match(paths: Vec<PathBuf>, target: &str) -> Option<PathBuf> {
    let target = target.replace('\\', "/");
    let shared = |p: &PathBuf| {
        let path = p.to_string_lossy().replace('\\', "/");
        path.rsplit('/').zip(target.rsplit('/')).take_while(|(a, b)| a == b).count()
    };
    // The first of equals: `max_by_key` takes the last.
    paths.into_iter().rev().max_by_key(shared)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(text: &str) -> FileTarget {
        match find_links(text).into_iter().next() {
            Some(Link::File { target, .. }) => target,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn a_path_of_another_machine_is_the_file_whose_folders_match_most() {
        let paths =
            ["/p/packages/a/src/x.test.ts", "/p/packages/b/src/x.test.ts", "/p/src/x.test.ts"].map(PathBuf::from);
        let best = |target: &str| best_match(paths.to_vec(), target);
        assert_eq!(best("/home/runner/app/packages/b/src/x.test.ts").as_ref(), Some(&paths[1]));
        assert_eq!(best("C:\\agent\\packages\\b\\src\\x.test.ts").as_ref(), Some(&paths[1]));
        assert_eq!(best("/elsewhere/x.test.ts").as_ref(), Some(&paths[0]), "nothing tells them apart");
        assert_eq!(best_match(Vec::new(), "x.test.ts"), None);
    }

    #[test]
    fn diagnostics_of_common_toolchains() {
        let t = file("src/main.rs:12:5: error");
        assert_eq!((t.path.as_str(), t.line, t.col), ("src/main.rs", Some(12), Some(5)));
        let t = file("  File \"app/run.py\", line 7, in <module>");
        assert_eq!((t.path.as_str(), t.line), ("app/run.py", Some(7)));
        let t = file("a/b.cs(14,3): error CS1002");
        assert_eq!((t.path.as_str(), t.line, t.col), ("a/b.cs", Some(14), Some(3)));
    }

    #[test]
    fn folders_may_have_names_in_any_alphabet() {
        for (text, path) in [
            ("src/\u{7ec4}\u{4ef6}/App.tsx:12", "src/\u{7ec4}\u{4ef6}/App.tsx"),
            ("/home/Jose\u{301}/\u{44f}.js:3", "/home/Jose\u{301}/\u{44f}.js"),
            ("\u{5728}src/a.ts:3\u{884c}", "src/a.ts"),
        ] {
            assert_eq!(file(text).path, path);
        }
    }

    #[test]
    fn a_rustc_position_links_its_whole_path_with_spaces() {
        let text = "  --> /tmp/my dir/hello.rs:3:5";
        let Some(Link::File { start, end, target }) = find_links(text).into_iter().next() else { panic!("no link") };
        assert_eq!((target.path.as_str(), target.line, target.col), ("/tmp/my dir/hello.rs", Some(3), Some(5)));
        assert_eq!((start, end), (6, text.chars().count()));
        let t = file(r"   --> C:\my src\hello.rs:12:1");
        assert_eq!((t.path.as_str(), t.line, t.col), (r"C:\my src\hello.rs", Some(12), Some(1)));
        let t = file("thread 'tests::b' panicked at /tmp/my dir/t.rs:9:5:");
        assert_eq!((t.path.as_str(), t.line, t.col), ("/tmp/my dir/t.rs", Some(9), Some(5)));
        let t = file("  ::: /tmp/my dir/other.rs:7:1");
        assert_eq!(t.path, "/tmp/my dir/other.rs");
        // The old panic format has the message before the path; a time is no position.
        let text = "thread 'main' panicked at 'boom: 1:2:3', src/main.rs:3:5";
        let t = file(text);
        assert_eq!((t.path.as_str(), t.line), ("src/main.rs", Some(3)));
        let Some(Link::File { start, .. }) = find_links(text).into_iter().next() else { panic!("no link") };
        assert_eq!(start, text.find("src/main.rs").unwrap());
        assert!(find_links("   --> Finished at 12:30:45").is_empty());
    }

    #[test]
    fn a_jvm_frame_names_its_package_and_only_the_file_is_linked() {
        let text = "\tat com.acme.Order.pay(Order.kt:22)";
        let links = find_links(text);
        let [Link::File { start, end, target }] = links.as_slice() else { panic!("{links:?}") };
        assert_eq!(&text[*start..*end], "Order.kt:22");
        assert_eq!((target.path.as_str(), target.line, target.by_name), ("com/acme/Order.kt", Some(22), true));
    }

    #[test]
    fn urls_lose_trailing_punctuation_and_win_over_paths() {
        let text = "see https://example.com/a.js:1:2, then";
        let found = find_links(text);
        let [Link::Url { start, end, url }] = found.as_slice() else { panic!() };
        assert_eq!(url, "https://example.com/a.js:1:2");
        assert_eq!(&text[*start..*end], url.as_str());
    }

    /// The path, line and column of every file link, and the text it covers.
    fn files(text: &str) -> Vec<(String, u32, Option<u32>, String)> {
        let covered = |s: usize, e: usize| text.chars().skip(s).take(e - s).collect::<String>();
        find_links(text)
            .into_iter()
            .filter_map(|l| match l {
                Link::File { start, end, target } => Some((target.path, target.line?, target.col, covered(start, end))),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_url_ends_at_chinese_and_japanese_punctuation() {
        for (text, url) in [
            ("\u{8bbf}\u{95ee}http://localhost:5173/\u{ff0c}\u{6309} q", "http://localhost:5173/"),
            ("http://localhost:5173\u{3002}", "http://localhost:5173"),
            ("http://localhost/\u{6587}\u{6863}/a.html\u{ff09}", "http://localhost/\u{6587}\u{6863}/a.html"),
        ] {
            let found = find_links(text);
            let [Link::Url { url: got, .. }] = found.as_slice() else { panic!("{text}: {found:?}") };
            assert_eq!(got, url);
        }
    }

    #[test]
    fn folder_names_keep_their_brackets() {
        for path in [
            "./app/[id]/page.tsx",
            "app/(shop)/cart/page.tsx",
            "/w/app/[[...slug]]/page.tsx",
            "src/app/@modal/(..)(..)photo/[id]/page.tsx",
            "src/routes/[year=integer]-[slug]/+page.ts",
            "app/(home,search)/[user].tsx",
            "pages/posts/[...slug].vue",
            r"app\(shop)\[id]\page.tsx",
            r"C:\w\app\[id]\page.tsx",
            "app/[\u{7f16}\u{53f7}]/page.tsx",
        ] {
            for text in [format!("{path}:3:5"), format!("    at Page ({path}:3:5)"), format!("{path}(3,5): error")] {
                let found = files(&text);
                assert_eq!(found.len(), 1, "{text}: {found:?}");
                assert_eq!((found[0].0.as_str(), found[0].1, found[0].2), (path, 3, Some(5)), "{text}");
            }
        }
    }

    #[test]
    fn brackets_around_or_against_a_path_are_no_part_of_it() {
        for (text, path) in [
            ("(src/a.ts:1:2)", "src/a.ts"),
            ("[vite]src/a.ts:1:2", "src/a.ts"),
            ("x(src/a.ts:1:2)", "src/a.ts"),
            ("(see) src/a.ts:1:2", "src/a.ts"),
            ("[ERROR]/w/a.ts:1:2", "/w/a.ts"),
            ("ok)/w/a.ts:1:2", "/w/a.ts"),
            ("a/b(/w/a.ts:1:2", "/w/a.ts"),
            ("a/(b]/w/a.ts:1:2", "/w/a.ts"),
            ("at Page (turbopack:///[project]/app/[id]/page.tsx:1:2)", "/app/[id]/page.tsx"),
            ("at Page (webpack://(rsc)/app/[id]/page.tsx:1:2)", "/app/[id]/page.tsx"),
        ] {
            let found = files(text);
            assert_eq!(found.len(), 1, "{text}: {found:?}");
            assert_eq!((found[0].0.as_str(), found[0].1, found[0].2), (path, 1, Some(2)), "{text}");
        }
    }

    #[test]
    fn a_file_url_is_one_link_with_its_path_decoded() {
        for (url, path) in [
            ("file:///Users/me/My%20Project/index.mjs", "/Users/me/My Project/index.mjs"),
            ("file:///w/%5Bx%5D%20(%C3%A9)%25/index.mjs", "/w/[x] (\u{e9})%/index.mjs"),
            ("file:///C:/Users/me/My%20Project/index.mjs", "C:/Users/me/My Project/index.mjs"),
            ("file:///w/my%20app/server", "/w/my app/server"),
        ] {
            let link = (path.to_owned(), 3, Some(9), format!("{url}:3:9"));
            assert_eq!(files(&format!("    at {url}:3:9")), std::slice::from_ref(&link));
            assert_eq!(files(&format!("    at async run ({url}:3:9)")), [link]);
            assert_eq!(files(&format!("{url}:3")), [(path.to_owned(), 3, None, format!("{url}:3"))]);
        }
        assert!(files("https://example.org/?u=file:///a%20b/x.mjs:1:2").is_empty());
        assert!(files("file:///w/a.mjs?t=170:3:9").is_empty());
        assert_eq!(files("file:///w/10:30/x.mjs:3:9")[0].0, "30/x.mjs");
        assert_eq!(files("file:///w/100%/a.mjs:1:2")[0].0, "/a.mjs");
    }

    #[test]
    fn a_line_named_after_the_path_is_its_location() {
        for (text, link, path, line) in [
            ("Warning: Undefined variable $x in /w/b.php on line 2", "/w/b.php on line 2", "/w/b.php", 2),
            ("  thrown in /w/my dir/b.php on line 5", "/w/my dir/b.php on line 5", "/w/my dir/b.php", 5),
            ("Undefined variable $q in /w/tool on line 3", "/w/tool on line 3", "/w/tool", 3),
            ("unexpected token in src/bad.php on line 7", "src/bad.php on line 7", "src/bad.php", 7),
            ("Warning: x in C:\\my dir\\b.php on line 4", "C:\\my dir\\b.php on line 4", "C:\\my dir\\b.php", 4),
            (
                "x in /w/work in progress/b.php on line 5",
                "/w/work in progress/b.php on line 5",
                "/w/work in progress/b.php",
                5,
            ),
            ("error in /w/a.php: bad include in b.php on line 6", "b.php on line 6", "b.php", 6),
        ] {
            assert_eq!(files(text), [(path.to_owned(), line, None, link.to_owned())], "{text}");
        }
        let places = |text: &str| files(text).into_iter().map(|f| (f.0, f.1)).collect::<Vec<_>>();
        assert_eq!(
            places("called in /w/b.php on line 6 and defined in /w/c.php on line 5"),
            [("/w/b.php".to_owned(), 6), ("/w/c.php".to_owned(), 5)]
        );
        assert_eq!(places("x in /w/b.php(3) : eval()'d code on line 1"), [("/w/b.php".to_owned(), 3)]);
        for text in [
            "  File \"<string>\", line 1, in <module>",
            "Warning: Undefined variable $z in Command line code on line 1",
            "a mistake in the file on line 3",
            "syntax error in /etc/app.conf near 'x' on line 3",
            "syntax error in /etc/app.conf near foo.bar on line 3",
            "syntax error in /etc/app.conf: unexpected end on line 3",
            "Error in phar:///w/tool.phar/src/a.php on line 3",
            "see /w/b.php on line",
        ] {
            assert!(find_links(text).is_empty(), "{text}");
        }
    }

    #[test]
    fn plain_text_and_long_lines_have_no_links() {
        assert!(find_links("hello world").is_empty());
        assert!(find_links(&format!("{}a.rs:1:1", "x".repeat(5000))).is_empty());
    }

    #[test]
    fn paths_are_joined_and_normalised() {
        assert_eq!(join("/p/q/", "../r/./a.rs", false), "/p/r/a.rs");
        assert_eq!(join("/p", "file:///x/y.rs", false), "/x/y.rs");
        assert_eq!(join("/p", "src\\a.rs", false), "/p/src/a.rs");
        assert_eq!(join_path(Path::new("/p/q"), "../a.rs"), Path::new("/p/a.rs"));
    }

    #[test]
    fn windows_paths_keep_their_drive_or_share() {
        assert_eq!(join(r"C:\proj", "src", true), r"C:\proj\src");
        assert_eq!(join(r"C:\proj\", "", true), r"C:\proj");
        assert_eq!(join(r"C:\proj\q", r"..\r\.\a.rs", true), r"C:\proj\r\a.rs");
        assert_eq!(join(r"C:\proj", "src/main.rs", true), r"C:\proj\src\main.rs");
        assert_eq!(join(r"C:\proj", r"D:\other\a.rs", true), r"D:\other\a.rs");
        assert_eq!(join(r"C:\proj", "file:///D:/x/y.rs", true), r"D:\x\y.rs");
        assert_eq!(join(r"C:\proj", r"\x.rs", true), r"C:\x.rs");
        assert_eq!(join(r"C:\", "..", true), r"C:\");
        assert_eq!(join(r"\\host\share\p", r"..\..\a.rs", true), r"\\host\share\a.rs");
        assert_eq!(join(r"\\host\share\p", r"\\HOST\share\a.rs", true), r"\\HOST\share\a.rs");
    }

    #[test]
    fn a_path_of_a_windows_host_is_joined_onto_its_drive() {
        let base = Path::new("C:/proj/web");
        for (path, joined) in [
            ("src/a.ts", "C:/proj/web/src/a.ts"),
            (r"src\a.ts", "C:/proj/web/src/a.ts"),
            (r"..\b.ts", "C:/proj/b.ts"),
            (r"C:\other\c.ts", "C:/other/c.ts"),
            ("file:///D:/x/y.rs", "D:/x/y.rs"),
        ] {
            assert_eq!(join_path(base, path), Path::new(joined), "{path}");
        }
    }

    #[test]
    fn output_does_not_lead_to_a_share_the_project_is_not_on() {
        assert_eq!(join(r"C:\proj", r"\\evil\share\a.rs", true), r"\evil\share\a.rs");
        assert_eq!(join(r"\\host\share\p", "//host/other/a.rs", true), r"\host\other\a.rs");
    }

    #[test]
    fn a_file_found_by_name_is_the_one_in_the_folders_the_output_names() {
        let found = vec![PathBuf::from(r"C:\p\a\main.rs"), PathBuf::from(r"C:\p\b\main.rs")];
        assert_eq!(best_match(found.clone(), "b/main.rs"), Some(found[1].clone()));
        assert_eq!(best_match(found.clone(), r"b\main.rs"), Some(found[1].clone()));
        assert_eq!(best_match(found.clone(), "c/main.rs"), Some(found[0].clone()));
        let found = vec![PathBuf::from("/p/a/main.rs"), PathBuf::from("/p/b/main.rs")];
        assert_eq!(best_match(found.clone(), "b/main.rs"), Some(found[1].clone()));
        assert_eq!(best_match(Vec::new(), "b/main.rs"), None);
    }

    /// The real platform: on Windows a run directory or a tree folder keeps its drive.
    #[cfg(windows)]
    #[test]
    fn a_windows_path_is_joined_onto_its_drive() {
        assert_eq!(join_path(Path::new(r"C:\proj"), "src/a.rs"), Path::new(r"C:\proj\src\a.rs"));
    }
}
