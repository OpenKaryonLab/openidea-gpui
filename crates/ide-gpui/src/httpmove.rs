//! Refactor › Move (F6) in an `.http` file: requests go to another request file, which may not exist yet. The card is the
//! one of `pymove`; this computes the edit and what it changes for other requests.

use crate::javadlg::Next;
use crate::locale::{message, messages};
use crate::templatehl::script_open;
use ide_core::error::ErrorKind;
use ide_core::{DocId, FileEdit, IdeResult, Pos, Range, TextEdit, WorkspaceEdit};
use ide_host::Host;
use ide_http::parse::HttpRequestBlock;
use regex::Regex;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;
use std::sync::LazyLock;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a constant pattern")
}

static FILE_VARIABLE: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*@\s*([\p{L}\p{N}_.-]+)\s*=(.*)$"));
static IMPORT: LazyLock<Regex> = LazyLock::new(|| regex(r"^\s*import\s+(\S+\.(?i:http|rest))\s*$"));
static VARIABLE: LazyLock<Regex> = LazyLock::new(|| regex(r"\{\{\s*([^{}\s]+)\s*\}\}"));
/// `< file`, `> file`, `>> file` and `>>! file`. A `<> file` is not relative to the request file.
static FILE_LINE: LazyLock<Regex> = LazyLock::new(|| regex(r"^(\s*(?:>>!?|<|>)\s+)(\S(?:.*\S)?)(\s*)$"));

fn separator(line: &str) -> bool {
    line.trim_start().starts_with("###")
}

fn blank(line: &str) -> bool {
    line.trim().is_empty()
}

/// A `###` block with a request or `run` lines: what the card lists and moves.
#[derive(Clone, Debug)]
pub struct Block {
    /// The line of its `###`, or of the start of the file for a first block without one.
    first: usize,
    /// The line after its last one.
    end: usize,
    separated: bool,
    /// Its name, else its request or `run` line.
    pub written: String,
    /// What `run #name` finds it by.
    name: Option<String>,
    /// The targets of its `run` lines, `#name` or a path.
    runs: Vec<String>,
    /// Lines that belong to the file and stay: `@name = value` and `import`, with the comments above them.
    stays: BTreeSet<usize>,
    /// Lines inside a `{% … %}` script.
    script: HashSet<usize>,
    run_lines: HashSet<usize>,
}

impl Block {
    /// Whether a line of `rows` is in it.
    pub fn touches(&self, rows: &std::ops::RangeInclusive<usize>) -> bool {
        self.first <= *rows.end() && *rows.start() < self.end
    }
}

/// The file of a `run` line without its `(@name=value, …)`, as `ide_http` reads it.
fn run_target(written: &str) -> &str {
    let Some(open) = written.rfind("(@").filter(|_| written.ends_with(')')) else { return written };
    let named = |part: &str| {
        let pair = part.trim().strip_prefix('@').and_then(|p| p.split_once('='));
        pair.is_some_and(|(name, _)| !name.trim().is_empty())
    };
    if written[open + 1..written.len() - 1].split(',').all(named) { written[..open].trim_end() } else { written }
}

/// The blocks of the file by their first and end line.
fn spans(lines: &[&str]) -> Vec<(usize, usize)> {
    let mut starts: Vec<usize> = (0..lines.len()).filter(|n| separator(lines[*n])).collect();
    if starts.first() != Some(&0) {
        starts.insert(0, 0);
    }
    let ends = starts.iter().skip(1).copied().chain([lines.len()]);
    starts.iter().copied().zip(ends).collect()
}

pub fn blocks(text: &str, parsed: &[HttpRequestBlock]) -> Vec<Block> {
    let lines: Vec<&str> = text.split('\n').collect();
    let block = |(first, end): (usize, usize)| {
        let entries: Vec<_> = parsed.iter().filter(|b| (first..end).contains(&(b.line as usize))).collect();
        let request = entries.iter().find(|b| b.kind == "request");
        let runs: Vec<_> = entries.iter().filter(|b| b.kind == "run").collect();
        let written = match request {
            Some(r) => r.name.clone().unwrap_or_else(|| format!("{} {}", r.method, r.url)),
            None => format!("run {}", runs.first()?.url),
        };
        let script = script_lines(&lines, first, end);
        Some(Block {
            first,
            end,
            separated: separator(lines[first]),
            written,
            name: request.and_then(|r| r.name.clone()),
            runs: runs.iter().map(|b| run_target(&b.url).to_owned()).collect(),
            stays: file_lines(&lines, first, request.map_or(end, |r| r.line as usize), &script),
            script,
            run_lines: runs.iter().map(|b| b.line as usize).collect(),
        })
    };
    spans(&lines).into_iter().filter_map(block).collect()
}

fn script_lines(lines: &[&str], first: usize, end: usize) -> HashSet<usize> {
    let (mut found, mut inside) = (HashSet::new(), false);
    for (n, line) in lines.iter().enumerate().take(end).skip(first) {
        let open = if inside { Some(0) } else { script_open(line).map(|(at, _)| at) };
        if let Some(at) = open {
            found.insert(n);
            inside = !line[at..].contains("%}");
        }
    }
    found
}

/// The lines above the request line (`until`) that apply to the whole file.
fn file_lines(lines: &[&str], first: usize, until: usize, script: &HashSet<usize>) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let comment = |line: &str| {
        let line = line.trim_start();
        line.strip_prefix("//").or_else(|| line.strip_prefix('#')).map(|rest| rest.trim_start().to_owned())
    };
    for n in first..until {
        if script.contains(&n) || !(FILE_VARIABLE.is_match(lines[n]) || IMPORT.is_match(lines[n])) {
            continue;
        }
        found.insert(n);
        for up in (first..n).rev() {
            // `# @name` and other tags are the request's.
            if separator(lines[up]) || comment(lines[up]).is_none_or(|rest| rest.starts_with('@')) {
                break;
            }
            found.insert(up);
        }
        // One blank line keeps them apart from what follows.
        if n + 1 < until && blank(lines[n + 1]) {
            found.insert(n + 1);
        }
    }
    found
}

/// The `@name = value` lines the requests of the file read, by name: the line and the value. A later one wins.
fn file_variables<'a>(lines: &[&'a str], parsed: &[HttpRequestBlock]) -> BTreeMap<&'a str, (usize, &'a str)> {
    let mut found = BTreeMap::new();
    for (first, end) in spans(lines) {
        let request = parsed.iter().find(|b| b.kind == "request" && (first..end).contains(&(b.line as usize)));
        let script = script_lines(lines, first, end);
        for n in (first..request.map_or(end, |r| r.line as usize)).filter(|n| !script.contains(n)) {
            if let Some(c) = FILE_VARIABLE.captures(lines[n]) {
                let (name, value) = (c.get(1), c.get(2));
                found.insert(name.map_or("", |m| m.as_str()), (n, value.map_or("", |m| m.as_str()).trim()));
            }
        }
    }
    found
}

fn variables_in(text: &str) -> impl Iterator<Item = &str> {
    VARIABLE.captures_iter(text).filter_map(|c| c.get(1)).map(|m| m.as_str())
}

fn absolute(path: &str) -> bool {
    let drive = path.as_bytes().get(1) == Some(&b':') && path.as_bytes()[0].is_ascii_alphabetic();
    path.starts_with(['/', '\\']) || drive
}

fn normalize(path: &str) -> Vec<&str> {
    // `//server/share` starts with two empty parts.
    let leading = if path.starts_with("//") { 2 } else { 1 };
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            ".." if parts.len() > leading => {
                parts.pop();
            }
            "." | ".." => {}
            _ if !part.is_empty() || parts.len() < leading => parts.push(part),
            _ => {}
        }
    }
    parts
}

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `written`, relative to the folder `from`, as the same file is written relative to the folder `to`.
fn rebase(written: &str, from: &str, to: &str) -> String {
    if absolute(written) || written.starts_with("{{") {
        return written.to_owned();
    }
    let joined = format!("{from}/{}", written.replace('\\', "/"));
    let (target, base) = (normalize(&joined), normalize(to));
    let most = base.len().min(target.len().saturating_sub(1));
    let same = (0..most).take_while(|i| base[*i] == target[*i]).count();
    // Another Windows drive.
    if same == 0 {
        return target.join("/");
    }
    let up = "../".repeat(base.len() - same);
    format!("{}{}", if up.is_empty() { "./" } else { &up }, target[same..].join("/"))
}

/// The absolute path of what was typed as the destination: relative to `root`, or absolute.
pub fn destination(root: &str, typed: &str) -> String {
    let written = typed.trim().replace('\\', "/");
    let path = if absolute(&written) { written } else { format!("{root}/{written}") };
    normalize(&path).join("/")
}

/// Why the move of `chosen` requests cannot be submitted yet.
pub fn problem(root: &str, source: &str, typed: &str, chosen: usize) -> Option<&'static str> {
    let name = typed.trim().rsplit(['/', '\\']).next().unwrap_or_default();
    let request_file = name.rsplit_once('.').is_some_and(|(stem, extension)| {
        !stem.is_empty() && (extension.eq_ignore_ascii_case("http") || extension.eq_ignore_ascii_case("rest"))
    });
    if chosen == 0 {
        Some("Select the requests to move")
    } else if !request_file {
        Some("The destination must be a .http or .rest file")
    } else if destination(root, typed) == destination(root, source) {
        Some("The destination is the file itself")
    } else {
        None
    }
}

/// A request file: its absolute path with `/`, its text and what it holds.
pub struct Source<'a> {
    pub path: &'a str,
    pub text: &'a str,
    pub parsed: &'a [HttpRequestBlock],
}

#[derive(Debug)]
pub struct Plan {
    pub source: Vec<TextEdit>,
    pub target: Vec<TextEdit>,
    /// What the move changes for other requests, to confirm first.
    pub problems: Vec<String>,
}

/// The block as the destination holds it: with a `###`, without the file's own lines, paths rewritten. The paths that
/// start with a variable are left as written and go to `variable_paths`.
fn moved_text<'a>(
    lines: &[&'a str],
    block: &Block,
    from: &str,
    to: &str,
    variable_paths: &mut BTreeSet<&'a str>,
) -> String {
    let mut body: Vec<String> = Vec::new();
    let first = block.first + usize::from(block.separated);
    for (n, &line) in lines.iter().enumerate().take(block.end).skip(first) {
        if block.stays.contains(&n) {
            continue;
        }
        let rewritten = if from == to || block.script.contains(&n) {
            None
        } else if block.run_lines.contains(&n) {
            line.split_once("run").and_then(|(indent, rest)| {
                let target = run_target(rest.trim());
                let at = indent.len() + 3 + (rest.len() - rest.trim_start().len());
                let path = (!target.starts_with('#')).then(|| rebase(target, from, to))?;
                Some(format!("{}{path}{}", &line[..at], &line[at + target.len()..]))
            })
        } else {
            FILE_LINE.captures(line).and_then(|c| {
                let path = c.get(2)?.as_str();
                if path.starts_with("{{") {
                    variable_paths.insert(path);
                    return None;
                }
                Some(format!("{}{}{}", &c[1], rebase(path, from, to), &c[3]))
            })
        };
        body.push(rewritten.unwrap_or_else(|| line.to_owned()));
    }
    let from = body.iter().position(|l| !blank(l)).unwrap_or(body.len());
    let to = body.iter().rposition(|l| !blank(l)).map_or(from, |i| i + 1);
    let head = if block.separated { lines[block.first] } else { "###" };
    std::iter::once(head).chain(body[from..to].iter().map(String::as_str)).collect::<Vec<_>>().join("\n")
}

/// The edits that move `blocks` of `source` to the end of `target`.
pub fn plan(source: &Source, blocks: &[Block], target: &Source) -> Plan {
    let lines: Vec<&str> = source.text.split('\n').collect();
    let target_lines: Vec<&str> = target.text.split('\n').collect();
    let (from, to) = (folder(source.path), folder(target.path));
    let file = file_name(target.path);
    let mut variable_paths = BTreeSet::new();
    let moved: Vec<String> = blocks.iter().map(|b| moved_text(&lines, b, from, to, &mut variable_paths)).collect();
    let mut problems: Vec<String> = Vec::new();

    // The `@name = value` lines the moved requests read, and those that these read.
    let defined = file_variables(&lines, source.parsed);
    let present = file_variables(&target_lines, target.parsed);
    let (mut needed, mut undefined): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
    let mut open: Vec<&str> = moved.iter().rev().map(String::as_str).collect();
    while let Some(text) = open.pop() {
        for name in variables_in(text) {
            match defined.get_key_value(name) {
                Some((&name, &(_, value))) if !needed.contains(&name) => {
                    needed.push(name);
                    open.push(value);
                }
                None if !undefined.contains(&name) => undefined.push(name),
                _ => {}
            }
        }
    }
    let mut copied: Vec<(usize, &str)> = Vec::new();
    for name in needed.iter().copied() {
        let (line, value) = defined[name];
        match present.get(name) {
            None => copied.push((line, name)),
            Some((_, there)) if *there != value => problems.push(messages(
                "@{name} has another value in {file}: the moved requests will use that one",
                &[("name", name), ("file", file)],
            )),
            _ => {}
        }
    }
    // A file variable hides the values scripts set, and the environment's when none is selected.
    for name in undefined.iter().copied().filter(|name| present.contains_key(name)) {
        problems.push(messages(
            "The moved requests read {name}, which {file} defines as @{name}",
            &[("name", name), ("file", file)],
        ));
    }
    for path in variable_paths.iter().copied() {
        let value = variables_in(path).next().and_then(|name| defined.get(name)).map(|(_, value)| *value);
        if !value.is_some_and(absolute) {
            problems
                .push(messages("{path} is not rewritten for the folder of {file}", &[("path", path), ("file", file)]));
        }
    }
    copied.sort_unstable();
    for (_, name) in copied.iter().copied() {
        if variables_in(target.text).any(|used| used == name) {
            problems.push(messages(
                "Requests in {file} already use the variable {name} and will read the added @{name}",
                &[("name", name), ("file", file)],
            ));
        }
    }
    run_problems(source, blocks, target, &mut problems);

    let variables: Vec<&str> = copied.iter().map(|(line, _)| lines[*line].trim()).collect();
    let own: Vec<usize> = present.values().map(|(line, _)| *line).collect();
    Plan { source: removal(&lines, blocks), target: insertion(&target_lines, &moved, &variables, &own), problems }
}

/// `run #name` looks in its own file and in the files that one imports.
fn run_problems(source: &Source, moved: &[Block], target: &Source, problems: &mut Vec<String>) {
    let (from, to) = (folder(source.path), folder(target.path));
    let (here, file) = (file_name(source.path), file_name(target.path));
    let all = self::blocks(source.text, source.parsed);
    let kept: Vec<&Block> = all.iter().filter(|b| moved.iter().all(|m| m.first != b.first)).collect();
    let there = self::blocks(target.text, target.parsed);
    let named = |name: &Option<String>| name.as_ref().map(|n| format!("#{n}"));
    let moved_names: HashSet<String> = moved.iter().filter_map(|b| named(&b.name)).collect();
    let kept_names: HashSet<String> = kept.iter().filter_map(|b| named(&b.name)).collect();
    let target_names: HashSet<String> = there.iter().filter_map(|b| named(&b.name)).collect();
    let resolves = |dir: &str, written: &str, path: &str| normalize(&format!("{dir}/{written}")).join("/") == path;
    let imports = |text: &str, dir: &str, path: &str| {
        text.split('\n').filter_map(|line| IMPORT.captures(line)).any(|c| resolves(dir, &c[1], path))
    };
    let mut seen = HashSet::new();
    let imported = imports(source.text, from, target.path);
    for run in kept.iter().flat_map(|b| &b.runs).filter(|run| seen.insert(run.as_str())) {
        if !imported && moved_names.contains(run) && !kept_names.contains(run) {
            problems.push(messages(
                "run {run} stays in {file} and will not find the moved request",
                &[("run", run.as_str()), ("file", here)],
            ));
        }
    }
    let imports_source = imports(target.text, to, source.path);
    seen.clear();
    for run in moved.iter().flat_map(|b| &b.runs).filter(|run| seen.insert(run.as_str())) {
        let values = [("run", run.as_str()), ("file", file)];
        if !run.starts_with('#') {
            if resolves(from, run, target.path) {
                problems.push(message("run {run} is moved into the file it runs", "run", run));
            }
        } else if moved_names.contains(run) {
        } else if target_names.contains(run) {
            problems.push(messages("run {run} is moved and will find the request of {file} instead", &values));
        } else if !imports_source {
            problems.push(messages("run {run} is moved and will not find its request in {file}", &values));
        }
    }
    for name in moved.iter().filter_map(|b| b.name.as_deref()) {
        if target_names.contains(&format!("#{name}")) {
            problems.push(messages("{file} already has a request named {name}", &[("name", name), ("file", file)]));
        }
    }
}

fn replace(start: (usize, usize), end: (usize, usize), new_text: String) -> TextEdit {
    let pos = |(line, col): (usize, usize)| Pos { line: line as u32, col: col as u32 };
    TextEdit { range: Range { start: pos(start), end: pos(end) }, new_text }
}

fn width(line: &str) -> usize {
    line.encode_utf16().count()
}

fn removal(lines: &[&str], blocks: &[Block]) -> Vec<TextEdit> {
    let (mut gone, mut edits) = (BTreeSet::new(), Vec::new());
    for block in blocks {
        gone.extend((block.first..block.end).filter(|n| !block.stays.contains(n)));
        // Without a `###` above them, the lines that stay would join the request before.
        if block.separated && !block.stays.is_empty() {
            gone.remove(&block.first);
            let line = lines[block.first];
            if line.trim() != "###" {
                edits.push(replace((block.first, 0), (block.first, width(line)), "###".into()));
            }
        }
    }
    // Nothing after the moved requests: the blank lines above them go too.
    if gone.contains(&(lines.len() - 1)) {
        for n in (0..lines.len()).rev() {
            if !gone.contains(&n) && !blank(lines[n]) {
                break;
            }
            gone.insert(n);
        }
    }
    let mut n = 0;
    while n < lines.len() {
        let start = n;
        while gone.contains(&n) {
            n += 1;
        }
        if n > start {
            let end = if n < lines.len() { (n, 0) } else { (n - 1, width(lines[n - 1])) };
            edits.push(replace((start, 0), end, String::new()));
        }
        n += 1;
    }
    edits
}

/// `own` are the lines of the variables the file has.
fn insertion(lines: &[&str], moved: &[String], variables: &[&str], own: &[usize]) -> Vec<TextEdit> {
    let filled = |end: usize| lines[..end].iter().rposition(|l| !blank(l)).map_or(0, |i| i + 1);
    let mut end = filled(lines.len());
    // A new request file ends in a bare `###`: the moved requests bring their own.
    if end > 0 && lines[end - 1].trim() == "###" {
        end = filled(end - 1);
    }
    let text = format!("{}\n", moved.join("\n\n"));
    let last = (lines.len() - 1, width(lines[lines.len() - 1]));
    let block = variables.join("\n");
    if end == 0 {
        let above = if variables.is_empty() { String::new() } else { format!("{block}\n\n") };
        return vec![replace((0, 0), last, above + &text)];
    }
    let mut edits = Vec::new();
    if !variables.is_empty() {
        // Next to the file's own variables, when those come before its first `###`.
        let first = lines.iter().position(|l| separator(l)).unwrap_or(lines.len());
        let (line, gap) = match own.iter().filter(|line| **line < first).max() {
            Some(line) => (*line, ""),
            None => (0, if blank(lines[0]) { "" } else { "\n" }),
        };
        edits.push(replace((line, 0), (line, 0), format!("{block}\n{gap}")));
    }
    edits.push(replace((end - 1, width(lines[end - 1])), last, format!("\n\n{text}")));
    edits
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The requests of the document; an error when it does not parse.
pub(crate) async fn list(host: &Host, window: &str, doc: DocId) -> IdeResult<Vec<Block>> {
    let project = host.project(window)?;
    ide_host::ops::blocking(move || {
        let text = project.documents.text_snapshot(doc)?.text;
        Ok(blocks(&text, &ide_http::parse::requests(&text)?))
    })
    .await
}

/// Moves the requests `chosen` by their place in the list. `confirmed` are the problems already shown.
pub(crate) async fn submit(
    host: &Host,
    window: &str,
    doc: DocId,
    source: String,
    chosen: Vec<usize>,
    typed: String,
    confirmed: Option<String>,
) -> IdeResult<Next> {
    let project = host.project(window)?;
    ide_host::ops::blocking(move || {
        let documents = &project.documents;
        let root = slashed(&project.root);
        let (path, target) = (destination(&root, &source), destination(&root, &typed));
        let text = documents.text_snapshot(doc)?.text;
        let parsed = ide_http::parse::requests(&text)?;
        let found = match ide_workspace::file_moves::read_text(documents, Path::new(&target)) {
            Ok(text) => Some(text),
            Err(e) if e.kind == ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        let there = found.as_deref().unwrap_or_default();
        let (target_parsed, unreadable) = match ide_http::parse::requests(there) {
            Ok(parsed) => (parsed, None),
            Err(e) => (Vec::new(), Some(e.message)),
        };
        let all = blocks(&text, &parsed);
        let picked: Vec<Block> = chosen.iter().filter_map(|i| all.get(*i).cloned()).collect();
        let mut plan = plan(
            &Source { path: &path, text: &text, parsed: &parsed },
            &picked,
            &Source { path: &target, text: there, parsed: &target_parsed },
        );
        if let Some(error) = unreadable {
            let values = [("file", file_name(&target)), ("error", error.as_str())];
            let text = messages("{file} has an error, so its requests cannot run: {error}", &values);
            plan.problems.insert(0, text);
        }
        let shown = plan.problems.join("\n");
        if !plan.problems.is_empty() && confirmed.as_ref() != Some(&shown) {
            return Ok(Next::Confirm(plan.problems, shown));
        }
        let create = FileEdit::Create { path: Path::new(&target).into(), overwrite: false };
        let mut files: Vec<FileEdit> = found.is_none().then_some(create).into_iter().collect();
        for (path, edits) in [(&target, plan.target), (&path, plan.source)] {
            files.push(FileEdit::Edit { path: Path::new(path).into(), edits, version: None });
        }
        let mut edit = WorkspaceEdit { files, preconditions: Vec::new() };
        documents.prepare_workspace_edit(&mut edit)?;
        Ok(Next::Apply(edit))
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    const A: &str = "/p/api/a.http";
    const B: &str = "/p/api/b.http";

    fn apply(text: &str, edits: &[TextEdit]) -> String {
        let mut doc = ide_text::Document::new(text);
        doc.apply_edits(edits).unwrap();
        doc.text()
    }

    fn parse(text: &str) -> Vec<HttpRequestBlock> {
        ide_http::parse::requests(text).unwrap()
    }

    /// The two files after the move of the requests written `labels`, and what is asked.
    fn move_to(paths: [&str; 2], source: &str, labels: &[&str], target: &str) -> (String, String, Vec<String>) {
        let (here, there) = (parse(source), parse(target));
        let mut picked = blocks(source, &here);
        picked.retain(|b| labels.contains(&b.written.as_str()));
        assert_eq!(picked.len(), labels.len(), "{source}");
        let plan = plan(
            &Source { path: paths[0], text: source, parsed: &here },
            &picked,
            &Source { path: paths[1], text: target, parsed: &there },
        );
        (apply(source, &plan.source), apply(target, &plan.target), plan.problems)
    }

    fn moved(source: &str, labels: &[&str], target: &str) -> (String, String, Vec<String>) {
        move_to([A, B], source, labels, target)
    }

    fn asked(source: &str, labels: &[&str], target: &str) -> Vec<String> {
        moved(source, labels, target).2
    }

    const THREE: &str = "### one\nGET /1\n\n### two\nPOST /2\nA: b\n\n{\"x\": 1}\n\n> {%\nclient.log('###');\n%}\n\n### three\nGET /3\n";
    const TWO: &str = "### two\nPOST /2\nA: b\n\n{\"x\": 1}\n\n> {%\nclient.log('###');\n%}\n";

    #[test]
    fn requests_and_run_blocks_are_listed() {
        let text = "GET /0\n\n###\n# only a note\n\n### named\nGET /1\n\n###\nrun ./x.http\nrun #named\n";
        let found: Vec<_> = blocks(text, &parse(text)).iter().map(|b| (b.written.clone(), b.first, b.end)).collect();
        assert_eq!(found, [("GET /0".into(), 0, 2), ("named".into(), 5, 8), ("run ./x.http".into(), 8, 12)]);
    }

    #[test]
    fn requests_move_whole_and_in_order() {
        let (source, target, problems) = moved(THREE, &["two"], "");
        assert_eq!((source.as_str(), target.as_str()), ("### one\nGET /1\n\n### three\nGET /3\n", TWO));
        assert!(problems.is_empty(), "{problems:?}");

        let (source, target, _) = moved(THREE, &["three", "one"], "### old\nGET /old\n\n\n");
        assert_eq!(source, TWO);
        assert_eq!(target, "### old\nGET /old\n\n### one\nGET /1\n\n### three\nGET /3\n");

        let (source, target, _) = moved("### one\nGET /1\n\n###\nGET /2", &["one", "GET /2"], "");
        assert_eq!((source.as_str(), target.as_str()), ("", "### one\nGET /1\n\n###\nGET /2\n"));

        let (source, target, _) = moved("GET /0\n\n###\nGET /1\n", &["GET /0"], "### old\nGET /old\n\n###\n");
        assert_eq!((source.as_str(), target.as_str()), ("###\nGET /1\n", "### old\nGET /old\n\n###\nGET /0\n"));
    }

    #[test]
    fn the_lines_of_the_file_stay_and_its_variables_are_copied() {
        let source = "import ./auth.http\n# Where the service runs\n@host = {{scheme}}://localhost\n@scheme = http\n@other = 1\n\n# @name list\nGET {{host}}/1\n\n### two\nGET /2\n";
        let (left, target, problems) = moved(source, &["list"], "@mine = 2\n\n### old\nGET /old\n");
        assert_eq!(left, source.replace("# @name list\nGET {{host}}/1\n\n", ""));
        let wanted = "@host = {{scheme}}://localhost\n@scheme = http\n@mine = 2\n\n### old\nGET /old\n\n###\n# @name list\nGET {{host}}/1\n";
        assert_eq!(target, wanted);
        assert!(problems.is_empty(), "{problems:?}");

        // A `###` stays above the variables that stay.
        let (left, target, _) = moved("### one\nPOST /1\n\nbody\n\n### two\n@id = 7\nGET /{{id}}\n", &["two"], "");
        assert_eq!(left, "### one\nPOST /1\n\nbody\n\n###\n@id = 7\n");
        assert_eq!(target, "@id = 7\n\n### two\nGET /{{id}}\n");

        // Script and body lines are the request's.
        let text = "### one\n< {%\n@a = 1\nimport x.http\n%}\nPOST /1\n\n@b = 2\n";
        let (left, target, _) = moved(text, &["one"], "");
        assert_eq!((left.as_str(), target.as_str()), ("", text));
    }

    #[test]
    fn variables_that_change_are_asked_about() {
        let request = "GET {{host}}/{{id}}/{{same}}/{{env}}/{{$uuid}}";
        let source = format!("@host = a\n@id = 1\n@same = s\n\n{request}\n");
        let (_, target, problems) = moved(&source, &[request], "@host = b\n@same = s\n\nGET {{host}}/{{id}}\n");
        assert_eq!(
            problems,
            [
                "@host has another value in b.http: the moved requests will use that one",
                "Requests in b.http already use the variable id and will read the added @id",
            ]
        );
        assert!(target.starts_with("@host = b\n@id = 1\n@same = s\n"), "{target}");
        assert_eq!(
            asked("### one\nGET /{{token}}/{{$uuid}}\n", &["one"], "@token = old\n"),
            ["The moved requests read token, which b.http defines as @token"]
        );
    }

    #[test]
    fn run_lines_that_lose_their_request_are_asked_about() {
        let source = "### login\nGET /login\n\n### flow\nrun #login (@a=1)\nrun #list\n\n### list\nGET /list\n";
        let flow = "run #login (@a=1)";
        let none: [&str; 0] = [];
        assert_eq!(asked(source, &["login"], ""), ["run #login stays in a.http and will not find the moved request"]);
        assert_eq!(
            asked(source, &[flow], "### list\nGET /x\n"),
            [
                "run #login is moved and will not find its request in b.http",
                "run #list is moved and will find the request of b.http instead",
            ]
        );
        assert_eq!(asked(&format!("import b.http\n\n{source}"), &["login"], ""), none);
        assert_eq!(asked(source, &[flow], "import ./a.http\n"), none);
        assert_eq!(asked(source, &["login", "list", flow], ""), none);
        assert_eq!(
            asked(source, &["list", flow, "login"], "### list\nGET /x\n"),
            ["b.http already has a request named list"]
        );
        assert_eq!(
            asked("###\nrun ./b.http\n", &["run ./b.http"], ""),
            ["run ./b.http is moved into the file it runs"]
        );
    }

    #[test]
    fn relative_paths_are_rewritten_for_another_folder() {
        let source = "### one\n< ./pre.js\nrun ../flows/x.http (@a=1)\nPOST /1\n\n< ./body one.json\n< /abs.json\n< {{file}}\n> {%\n< ./text\n%}\n> check.js\n>>! ../out.json\n<> 2026.json\n";
        let wanted = "### one\n< ../../api/pre.js\nrun ../../flows/x.http (@a=1)\nPOST /1\n\n< ../../api/body one.json\n< /abs.json\n< {{file}}\n> {%\n< ./text\n%}\n> ../../api/check.js\n>>! ../../out.json\n<> 2026.json\n";
        let far = "/p/tests/http/b.http";
        assert_eq!(move_to([A, far], source, &["one"], "").1, wanted);
        assert_eq!(moved(source, &["one"], "").1, source);

        let source = "@data = ./fixtures\n@abs = /data\n\n### one\nPOST /1\n\n< {{data}}/a.json\n< {{abs}}/a.json\n< {{env}}/a.json\n";
        assert!(asked(source, &["one"], "").is_empty());
        assert_eq!(
            move_to([A, "/p/b.http"], source, &["one"], "").2,
            [
                "{{data}}/a.json is not rewritten for the folder of b.http",
                "{{env}}/a.json is not rewritten for the folder of b.http",
            ]
        );
        assert_eq!(rebase("./a/b.json", "/p/x", "/p/x/a"), "./b.json");
        assert_eq!(rebase("..\\b.json", "C:/p/x", "C:/p/y"), "../b.json");
        assert_eq!(rebase("b.json", "C:/p", "D:/p"), "C:/p/b.json");
    }

    #[test]
    fn the_destination_is_another_request_file() {
        assert_eq!(destination("/p", " api/../b.http "), "/p/b.http");
        assert_eq!(destination("/p", "/other/b.http"), "/other/b.http");
        assert_eq!(destination("/p", "\\\\srv\\share\\b.http"), "//srv/share/b.http");
        let check = |typed: &str, chosen: usize| problem("/p", "a.http", typed, chosen);
        assert_eq!(check("b.http", 0), Some("Select the requests to move"));
        for typed in ["b.txt", "dir/.http", ""] {
            assert_eq!(check(typed, 1), Some("The destination must be a .http or .rest file"));
        }
        assert_eq!(check("./a.http", 1), Some("The destination is the file itself"));
        assert_eq!(check("b.REST", 1), None);
    }
}
