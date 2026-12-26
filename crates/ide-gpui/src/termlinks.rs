//! Places in terminal output that a pattern alone doesn't tell: rows of results grouped under their file (upstream
//! `features/terminal/groupedLinks.ts`) and names without an extension (`Makefile:12`) or scripts in a shell's error
//! (`run.sh: line 12:`), which are links only when the file exists. Columns are char indexes of the line.

use crate::links::{FileTarget, Link};
use regex::Regex;
use std::sync::LazyLock;

// Lines looked through for the file above a row, and how many of them in a row may be a message's own.
const MAX_GROUP_LINES: usize = 1000;
const MAX_MESSAGE_LINES: usize = 60;

macro_rules! regex {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
    };
}

regex!(INDENTED_ROW, r"^(\s+)(\d+):(\d+)\s");
// `12:text`, or `12:5:text` with columns.
regex!(FLAT_ROW, r"^(\d+):(?:(\d+):)?");
// A log's `10:32:07` is no row, and in `12:10:32:07 text` it is the text.
regex!(TIME, r"^\d\d:\d\d:\d\d(?:[^\w]|$)");
regex!(ROW_TIME, r"^\d\d:\d\d:\d\d(?:[^:\d]|$)");
// Matches, the context (`11-text`) and function (`9=text`) lines around them and the separator of groups.
regex!(FLAT_GROUP, r"^(?:\d+[:=-]|--$)");
// An indented line, or the last line of an ESLint message with the rule after it: `text  no-undef`.
regex!(MESSAGE_END, r"^\s+\S|\s{2}\S+$");
// What ESLint and Stylelint, and Ruff, print after the results.
regex!(SUMMARY, r"^(?:✖|Found \d+ error)");
// `/w/app $ cat notes.txt`: a prompt with its directory reads as a path with spaces.
regex!(PROMPT, r"[$%#>❯➜]\s");
regex!(EXTENSION, r"\.[A-Za-z]\w*$");
regex!(EARLIER_EXTENSION, r"\.[A-Za-z]\w*[,;]?\s");
regex!(DRIVE, r"^[A-Za-z]:");

/// The path `text` consists of. Without an extension it may as well be a folder, a branch or a word.
fn header_path(text: &str) -> Option<&str> {
    let path = text.strip_suffix(':').unwrap_or(text);
    if !EXTENSION.is_match(path) || path.starts_with('"') || PROMPT.is_match(path) {
        return None;
    }
    // `Running src/a.ts` is a sentence, `https://a.dev` a URL.
    let first = path.split(['\\', '/']).next().unwrap_or_default();
    if first.contains(char::is_whitespace) || DRIVE.replace(path, "").contains(':') {
        return None;
    }
    // A path may hold spaces when only its last word has an extension: not `/etc/a.conf near b.c`.
    let spaced = !EARLIER_EXTENSION.is_match(path) && !path.contains(['\'', '"', '<', '>']);
    (!path.contains(char::is_whitespace) || spaced).then_some(path)
}

/// The file above an indented row. ESLint prints a message of several lines as it is, so any text may be between.
fn indented_header(above: &mut dyn FnMut() -> Option<String>) -> Option<String> {
    let (mut message_lines, mut next_is_row) = (0, true);
    for _ in 0..MAX_GROUP_LINES {
        if message_lines > MAX_MESSAGE_LINES {
            break;
        }
        let before = above()?;
        if SUMMARY.is_match(&before) {
            return None;
        }
        if next_is_row {
            let path = header_path(&before);
            // Not the end of a message: a file whose name isn't recognized, or other output.
            if path.is_some() || !MESSAGE_END.is_match(&before) {
                return path.map(str::to_owned);
            }
        }
        next_is_row = INDENTED_ROW.is_match(&before);
        message_lines = if next_is_row { 0 } else { message_lines + 1 };
    }
    None
}

fn flat_header(above: &mut dyn FnMut() -> Option<String>) -> Option<String> {
    for _ in 0..MAX_GROUP_LINES {
        let before = above()?;
        if !FLAT_GROUP.is_match(&before) {
            return header_path(&before).map(str::to_owned);
        }
    }
    None
}

/// The location at the start of `text`, a row of results grouped under their file; `above` returns the line before the
/// last one it returned. Such a row has only the line and column:
///
/// ```text
/// /w/src/app.ts                      src/app.ts
///   12:5  error  Unexpected any      12:const app = createApp();
/// ```
pub fn grouped(text: &str, above: &mut dyn FnMut() -> Option<String>) -> Option<Link> {
    let (start, line, col, path) = if let Some(m) = INDENTED_ROW.captures(text) {
        (m[1].chars().count(), m[2].to_owned(), Some(m[3].to_owned()), indented_header(above)?)
    } else {
        let m = FLAT_ROW.captures(text).filter(|_| !ROW_TIME.is_match(text))?;
        let timed = TIME.is_match(&text[m[1].len() + 1..]);
        let col = m.get(2).filter(|_| !timed).map(|c| c.as_str().to_owned());
        (0, m[1].to_owned(), col, flat_header(above)?)
    };
    let end = start + line.len() + col.as_ref().map_or(0, |c| c.len() + 1);
    let target = FileTarget { path, line: line.parse().ok(), col: col.and_then(|c| c.parse().ok()), by_name: false };
    Some(Link::File { start, end, target })
}

/// Whether `raw` may name a file.
fn is_plausible(raw: &str, quoted: bool) -> bool {
    regex!(URL, r"(?i)^(?:[a-z][a-z0-9+.-]*://|(?:mailto|javascript|data):)");
    regex!(REMOTE, r"^[\w.-]+@[\w.-]+:");
    regex!(CLOCK, r"^\d+(?::\d{2}){0,2}$");
    !raw.is_empty()
        && raw.len() <= 512
        && raw != "."
        && raw != ".."
        && !raw.starts_with('-')
        && !(quoted && raw.chars().filter(|c| c.is_whitespace()).count() > 6)
        && raw.contains(|c: char| c.is_alphanumeric() || c == '_')
        && ![&*URL, &*REMOTE, &*CLOCK].iter().any(|re| re.is_match(raw))
}

/// `text[from..to]` without the punctuation around it and a `flag=` / `KEY=` in front (byte offsets).
fn trim_token(text: &str, from: usize, to: usize) -> (usize, usize) {
    regex!(FLAG, r"^(?:--?[\w-]+|[A-Za-z_]\w*)=");
    let (mut start, mut end) = (from, to);
    if let Some(flag) = FLAG.find(&text[start..end]).filter(|m| start + m.end() < end) {
        start += flag.end();
    }
    while let Some(c) = text[start..end].chars().next().filter(|c| "\"'`([{<".contains(*c)) {
        start += c.len_utf8();
    }
    while let Some(c) = text[start..end].chars().next_back() {
        let token = &text[start..end];
        let closes = |open: char| token.matches(c).count() > token.matches(open).count();
        let drop = match c {
            '"' | '\'' | '`' | '}' | '>' | ',' | ';' | '!' | '?' => true,
            ':' => !(token.len() == 2 && DRIVE.is_match(token)),
            '.' => token != "." && token != "..",
            ')' => closes('('),
            ']' => closes('['),
            _ => false,
        };
        if !drop {
            break;
        }
        end -= c.len_utf8();
    }
    (start, end)
}

/// Files `text` names with their line in a way too common in prose for a link without checking the disk, leaving out
/// what is in `links` already: the line of a name without an extension, and of a script in a shell's error.
pub fn located(text: &str, links: &[Link]) -> Vec<Link> {
    // `Makefile:12`, `bin/deploy:3:5`, and `Makefile:12:CC=gcc` from `grep -n`.
    regex!(LOCATION, r"^(.+?):(\d+)(?::(\d+))?(?::|$)");
    // After a script's path: `: line 12:` from bash and ksh, `: 12:` from dash.
    regex!(SHELL_LINE, r"^(: (?:line )?(\d+)):(?:\s|$)");
    regex!(QUOTED, r#"'([^'"`\r\n]{1,256})'|"([^'"`\r\n]{1,256})"|`([^'"`\r\n]{1,256})`"#);
    regex!(WORD, r"\S+");
    if text.len() > 4000 || !text.contains(':') {
        return Vec::new();
    }
    let mut out: Vec<Link> = Vec::new();
    let mut add = |start: usize, end: usize, path: &str, line: &str, col: Option<&str>| {
        let (start, end) = (text[..start].chars().count(), text[..end].chars().count());
        let taken = |l: &Link| start < l.range().1 && end > l.range().0;
        let target = FileTarget {
            path: path.to_owned(),
            line: line.parse().ok(),
            col: col.and_then(|c| c.parse().ok()),
            by_name: false,
        };
        let link = Link::File { start, end, target };
        if !links.iter().any(taken) && !out.contains(&link) {
            out.push(link);
        }
    };
    let mut located_in = |start: usize, end: usize, quoted: bool| {
        let token = &text[start..end];
        let at = LOCATION.captures(token).filter(|_| is_plausible(token, quoted));
        if let Some(m) = at.filter(|m| is_plausible(&m[1], quoted)) {
            let last = m.get(3).or(m.get(2)).map_or(0, |g| g.end());
            add(start, start + last, &m[1], &m[2], m.get(3).map(|c| c.as_str()));
        }
        let shell = SHELL_LINE.captures(&text[end..]).filter(|_| !quoted && is_plausible(token, false));
        if let Some(m) = shell {
            add(start, end + m[1].len(), token, &m[2], None);
        }
    };
    for m in QUOTED.captures_iter(text) {
        let inner = m.get(1).or(m.get(2)).or(m.get(3)).unwrap();
        let trimmed = inner.as_str().trim();
        let start = inner.start() + (inner.len() - inner.as_str().trim_start().len());
        located_in(start, start + trimmed.len(), true);
    }
    for m in WORD.find_iter(text) {
        let (start, end) = trim_token(text, m.start(), m.end());
        located_in(start, end, false);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `text path line [col]` of every line of `output` that has a grouped location.
    fn locations(output: &str) -> Vec<String> {
        let lines: Vec<&str> = output.split('\n').collect();
        let row = |(i, text): (usize, &&str)| {
            let mut above = lines[..i].iter().rev().map(|l| (*l).to_owned());
            let Link::File { start, end, target } = grouped(text, &mut || above.next())? else { return None };
            let shown: String = text.chars().skip(start).take(end - start).collect();
            let col = target.col.map(|c| format!(" {c}")).unwrap_or_default();
            Some(format!("{shown} {} {}{col}", target.path, target.line.unwrap()))
        };
        lines.iter().enumerate().filter_map(row).collect()
    }

    #[test]
    fn linter_results_under_their_file() {
        let eslint = "\n/w/src/app.js\n   1:7  warning  'a' is assigned a value but never used  no-unused-vars\n  12:1  error    'foo' is not defined                    no-undef\n\n/w/src/my dir/b.js\n  3:1  error  'foo' is not defined  no-undef\n\n✖ 3 problems (2 errors, 1 warning)\n  0 errors and 1 warning potentially fixable with the `--fix` option.\n";
        assert_eq!(
            locations(eslint),
            ["1:7 /w/src/app.js 1 7", "12:1 /w/src/app.js 12 1", "3:1 /w/src/my dir/b.js 3 1"]
        );
        let stylelint = "\nsrc/a.css\n  1:12  ✖  Expected \"#FFFFFF\" to be    color-hex-length\n           \"#FFF\"\n  6:2   ✖  Empty block                 block-no-empty";
        assert_eq!(locations(stylelint), ["1:12 src/a.css 1 12", "6:2 src/a.css 6 2"]);
        assert_eq!(locations("src/a.py:\n  1:8 F401 [*] `os` imported but unused"), ["1:8 src/a.py 1 8"]);
        let long = |n: usize| format!("a.js\n  5:3  error  x\n{}end  rule\n  6:1  error  y", "text\n".repeat(n - 1));
        assert_eq!((locations(&long(60)).len(), locations(&long(61)).len()), (2, 1));
    }

    #[test]
    fn search_results_under_their_file() {
        let rg = "src/app.js\n2-var b = 2\n3:foo(b);\n--\n20:\n21-\n\nsrc/my dir/b.js\n2:5:var b = 2\n\nREADME.md\n7:see 12:30\n";
        assert_eq!(locations(rg), ["3 src/app.js 3", "20 src/app.js 20", "2:5 src/my dir/b.js 2 5", "7 README.md 7"]);
        assert_eq!(
            locations("app.log\n5:10:32:07 started\n12:10:32:07 started\n7: 80: x"),
            ["5 app.log 5", "12 app.log 12", "7 app.log 7"]
        );
        assert_eq!(locations("src/a.js\n10=function foo() {\n12:  bar();"), ["12 src/a.js 12"]);
        assert_eq!(locations("C:\\w\\my app\\a.js\n  1:7  error  x"), ["1:7 C:\\w\\my app\\a.js 1 7"]);
        assert_eq!(locations("src/组件/列表.vue\n3:x"), ["3 src/组件/列表.vue 3"]);
        assert_eq!(locations(&format!("src/a.ts\n{}", "1:x\n".repeat(1200))).len(), 1000);
    }

    #[test]
    fn other_output_above_a_row_is_no_file() {
        for output in [
            "12:5:x",
            "Running tests in src/a.ts\n12:x",
            "Building\n12:x",
            "Results:\n  12:5  x",
            "/w/app $ cat notes.txt\n12:x",
            "~/w/app$ grep -n x notes.txt\n12:x",
            "/w/app\n12:x",
            "origin/main\n  10:32  x",
            "\"src/\\347\\273\\204.js\"\n1:x",
            "~/bin/tool.sh notes.txt\n12:x",
            "https://a.dev/x.js\n  12:5  x",
            "src/a.ts:3\n  12:5  x",
            "src/app/\n12:x",
            "12/24/2026\n12:x",
            "1.2.3\n12:x",
            "src/a.ts\n10:32:07 started",
            "src/a.ts\n\n12:x",
            "src/a.ts\n\n  12:5  x",
            "src/a.ts\nfound:\n12:x",
            "src/a.ts\n12 x\n  12: x",
        ] {
            assert_eq!(locations(output), [] as [&str; 0], "{output}");
        }
        for header in ["/w/bin/cli", "/w/Bob's files/b.js", "/w/C# demo/b.js", "my dir/b.py:", "~/w $ uptime"] {
            let output = format!("/w/a.js\n  1:7  error  x  r\n\n{header}\n  3:1  error  y  r");
            assert_eq!(locations(&output), ["1:7 /w/a.js 1 7"], "{header}");
        }
    }

    fn files(line: &str) -> Vec<(String, String, u32, Option<u32>)> {
        let file = |l: Link| match l {
            Link::File { start, end, target } => {
                let shown = line.chars().skip(start).take(end - start).collect();
                Some((shown, target.path, target.line.unwrap(), target.col))
            }
            _ => None,
        };
        located(line, &crate::links::find_links(line)).into_iter().filter_map(file).collect()
    }

    fn file(shown: &str, path: &str, line: u32, col: Option<u32>) -> Vec<(String, String, u32, Option<u32>)> {
        vec![(shown.to_owned(), path.to_owned(), line, col)]
    }

    #[test]
    fn a_name_without_an_extension_has_its_line() {
        assert_eq!(files("Dockerfile:12"), file("Dockerfile:12", "Dockerfile", 12, None));
        assert_eq!(files("./bin/deploy:3:5: not found"), file("./bin/deploy:3:5", "./bin/deploy", 3, Some(5)));
        assert_eq!(files(r"C:\p\Makefile:7"), file(r"C:\p\Makefile:7", r"C:\p\Makefile", 7, None));
        assert!(files("\"my dir/Makefile:7\"").contains(&file("my dir/Makefile:7", "my dir/Makefile", 7, None)[0]));
        for line in ["make: *** [Makefile:12: build] Error 2", "make: *** [Makefile:12] Error 2", "Makefile:12:CC=gcc"]
        {
            assert_eq!(files(line), file("Makefile:12", "Makefile", 12, None), "{line}");
        }
        assert_eq!(files("22:10 22:10:05 https://a.dev:80 ws://a.dev:80 git@a.dev:22 a.rs:10:2 Makefile:12th"), []);
    }

    #[test]
    fn a_script_has_the_line_of_a_shells_error() {
        let bash = "./build.sh: line 12: nosuch: command not found";
        assert_eq!(files(bash), file("./build.sh: line 12", "./build.sh", 12, None));
        assert_eq!(files("deploy: line 3: [: a: integer expected"), file("deploy: line 3", "deploy", 3, None));
        let dash = "app-1  | /srv/run.sh: 7: nosuch: not found";
        assert_eq!(files(dash), file("/srv/run.sh: 7", "/srv/run.sh", 7, None));
        for line in [
            "a.sh: line 3",
            "a.sh: 3 errors, b.sh: 12:30:05, c.sh: line 4th: x, d.sh line 5: x",
            "-bash: line 1: x, https://a.dev/run.sh: line 2: x",
        ] {
            assert_eq!(files(line), [], "{line}");
        }
    }
}
