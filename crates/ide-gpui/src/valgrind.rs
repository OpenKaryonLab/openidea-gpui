//! Run with Valgrind Memcheck (CLion's action of that name): the run goes through `valgrind --xml=yes`, and the
//! errors of its XML file become reports of the run's Sanitizers tab, one per error with its stacks.

use std::path::{Path, PathBuf};

use ide_run::RunConfig;

use crate::sanitizers::{Frame, Report, Sanitizer, Trace};

/// The param that names the XML file of a configuration run under Valgrind.
pub const XML_PARAM: &str = "valgrindXml";

/// Configurations whose program Valgrind can run: native binaries the IDE builds or knows.
pub fn supports(config: &RunConfig) -> bool {
    matches!(config.kind.as_str(), "cmake-application" | "meson-application" | "cc" | "program")
        && !config.command.trim().is_empty()
}

/// `config` run under Memcheck, writing its errors to `xml`.
pub fn wrap(mut config: RunConfig, valgrind: &str, xml: &Path) -> RunConfig {
    let program = std::mem::replace(&mut config.command, valgrind.to_owned());
    let mut args = vec![
        "--tool=memcheck".to_owned(),
        "--leak-check=full".to_owned(),
        "--xml=yes".to_owned(),
        format!("--xml-file={}", xml.display()),
        program,
    ];
    args.append(&mut config.args);
    config.args = args;
    config.extras.params.insert(XML_PARAM.into(), xml.to_string_lossy().into_owned());
    config
}

/// The XML file of a run made by [`wrap`].
pub fn xml_of(config: &RunConfig) -> Option<PathBuf> {
    config.extras.params.get(XML_PARAM).map(PathBuf::from)
}

/// The errors of a Memcheck XML file. `root`: the project, whose frames are told apart.
pub fn parse(xml: &str, root: Option<&Path>) -> Vec<Report> {
    elements(xml, "valgrindoutput")
        .first()
        .map(|body| elements(body, "error").into_iter().filter_map(|e| error(e, root)).collect())
        .unwrap_or_default()
}

fn error(body: &str, root: Option<&Path>) -> Option<Report> {
    let mut title = None;
    let mut traces = Vec::new();
    // The text that names the next stack: the error's own first, then each `auxwhat`.
    let mut label: Option<String> = None;
    for (tag, inner) in children(body) {
        match tag {
            "what" => title = Some(unescape(inner)),
            "xwhat" => title = text(inner),
            "auxwhat" => label = Some(unescape(inner)),
            "xauxwhat" => label = text(inner),
            "stack" => {
                let frames: Vec<Frame> =
                    elements(inner, "frame").into_iter().enumerate().map(|(i, f)| frame(i as u32, f, root)).collect();
                let title =
                    label.take().unwrap_or_else(|| if traces.is_empty() { "Stack trace" } else { "Stack" }.into());
                traces.push(Trace { title, frames });
            }
            _ => {}
        }
    }
    let kind = children(body).into_iter().find(|(t, _)| *t == "kind").map(|(_, k)| k.trim().to_owned());
    Some(Report { sanitizer: Sanitizer::Valgrind, title: title?, location: None, traces, summary: kind })
}

fn text(inner: &str) -> Option<String> {
    children(inner).into_iter().find(|(t, _)| *t == "text").map(|(_, v)| unescape(v))
}

fn frame(index: u32, body: &str, root: Option<&Path>) -> Frame {
    let field = |name: &str| children(body).into_iter().find(|(t, _)| *t == name).map(|(_, v)| unescape(v));
    let file = match (field("dir"), field("file")) {
        (Some(dir), Some(file)) => Some(Path::new(&dir).join(file).to_string_lossy().into_owned()),
        (None, file) => file,
        (Some(_), None) => None,
    };
    let project = file.as_deref().is_some_and(|f| crate::sanitizers::in_project(f, root, None));
    Frame {
        index,
        function: field("fn").unwrap_or_default(),
        file,
        line: field("line").and_then(|l| l.trim().parse().ok()),
        col: None,
        module: field("obj"),
        project,
    }
}

/// The direct child elements of `body` in order, as (tag, inner text); Memcheck nests no element in one of its name.
fn children(body: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(open) = rest.find('<') {
        rest = &rest[open + 1..];
        if rest.starts_with(['/', '?', '!']) {
            let Some(end) = rest.find('>') else { break };
            rest = &rest[end + 1..];
            continue;
        }
        let Some(end) = rest.find('>') else { break };
        let head = &rest[..end];
        let tag = head.split_whitespace().next().unwrap_or("").trim_end_matches('/');
        if head.ends_with('/') {
            out.push((tag, ""));
            rest = &rest[end + 1..];
            continue;
        }
        let after = &rest[end + 1..];
        let close = format!("</{tag}>");
        let Some(at) = after.find(&close) else { break };
        out.push((tag, &after[..at]));
        rest = &after[at + close.len()..];
    }
    out
}

/// The bodies of the `name` elements anywhere under `body` that are not inside another `name`.
fn elements<'a>(body: &'a str, name: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{name}"), format!("</{name}>"));
    let mut out = Vec::new();
    let mut rest = body;
    while let Some(at) = rest.find(&open) {
        let tail = &rest[at + open.len()..];
        // `<error>`, not `<errorcounts>`.
        if !tail.starts_with(['>', ' ', '\n', '\t', '\r']) {
            rest = tail;
            continue;
        }
        let Some(start) = tail.find('>') else { break };
        let inner = &tail[start + 1..];
        let Some(end) = inner.find(&close) else { break };
        out.push(&inner[..end]);
        rest = &inner[end + close.len()..];
    }
    out
}

fn unescape(text: &str) -> String {
    text.trim()
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    /// Recorded from valgrind 3.22 on a program with an invalid read, a jump on an uninitialised value and a leak.
    const XML: &str = r#"<?xml version="1.0"?>
<valgrindoutput>
<protocolversion>4</protocolversion>
<tool>memcheck</tool>
<error>
  <unique>0x0</unique>
  <tid>1</tid>
  <kind>InvalidRead</kind>
  <what>Invalid read of size 4</what>
  <stack>
    <frame>
      <ip>0x10918B</ip>
      <obj>/p/build/app</obj>
      <fn>read_past(int*)</fn>
      <dir>/p</dir>
      <file>main.cpp</file>
      <line>5</line>
    </frame>
    <frame>
      <ip>0x1091E2</ip>
      <obj>/p/build/app</obj>
      <fn>main</fn>
      <dir>/p</dir>
      <file>main.cpp</file>
      <line>14</line>
    </frame>
  </stack>
  <auxwhat>Address 0x4e1c0a8 is 0 bytes after a block of size 8 alloc&apos;d</auxwhat>
  <stack>
    <frame>
      <ip>0x4846828</ip>
      <obj>/usr/libexec/valgrind/vgpreload_memcheck-amd64-linux.so</obj>
      <fn>malloc</fn>
    </frame>
  </stack>
</error>
<error>
  <unique>0x1</unique>
  <tid>1</tid>
  <kind>UninitCondition</kind>
  <what>Conditional jump or move depends on uninitialised value(s)</what>
  <stack>
    <frame><ip>0x1091F0</ip><obj>/p/build/app</obj><fn>main</fn><dir>/p</dir><file>main.cpp</file><line>16</line></frame>
  </stack>
</error>
<errorcounts>
  <pair><count>1</count><unique>0x0</unique></pair>
</errorcounts>
<error>
  <unique>0x2</unique>
  <tid>1</tid>
  <kind>Leak_DefinitelyLost</kind>
  <xwhat>
    <text>16 bytes in 1 blocks are definitely lost in loss record 1 of 1</text>
    <leakedbytes>16</leakedbytes>
    <leakedblocks>1</leakedblocks>
  </xwhat>
  <stack>
    <frame><ip>0x4846828</ip><obj>/usr/libexec/valgrind/vgpreload_memcheck-amd64-linux.so</obj><fn>malloc</fn></frame>
    <frame><ip>0x1091C4</ip><obj>/p/build/app</obj><fn>leak()</fn><dir>/p</dir><file>main.cpp</file><line>9</line></frame>
  </stack>
</error>
</valgrindoutput>
"#;

    #[test]
    fn memcheck_errors_become_reports_with_their_stacks() {
        let reports = parse(XML, None);
        let titles: Vec<(&str, Option<&str>)> =
            reports.iter().map(|r| (r.title.as_str(), r.summary.as_deref())).collect();
        assert_eq!(
            titles,
            [
                ("Invalid read of size 4", Some("InvalidRead")),
                ("Conditional jump or move depends on uninitialised value(s)", Some("UninitCondition")),
                ("16 bytes in 1 blocks are definitely lost in loss record 1 of 1", Some("Leak_DefinitelyLost")),
            ]
        );
        let read = &reports[0];
        assert_eq!(read.sanitizer, Sanitizer::Valgrind);
        let traces: Vec<(&str, usize)> = read.traces.iter().map(|t| (t.title.as_str(), t.frames.len())).collect();
        assert_eq!(traces, [("Stack trace", 2), ("Address 0x4e1c0a8 is 0 bytes after a block of size 8 alloc'd", 1)]);
        let top = &read.traces[0].frames[0];
        assert_eq!(
            (top.index, top.function.as_str(), top.file.as_deref().map(Path::new), top.line, top.module.as_deref()),
            (0, "read_past(int*)", Some(Path::new("/p/main.cpp")), Some(5), Some("/p/build/app"))
        );
        let malloc = &read.traces[1].frames[0];
        assert_eq!((malloc.function.as_str(), malloc.file.as_deref(), malloc.line), ("malloc", None, None));
        let leak = &reports[2].traces[0].frames;
        assert_eq!((leak[1].index, leak[1].function.as_str(), leak[1].line), (1, "leak()", Some(9)));
    }

    fn config(kind: &str, command: &str, args: &[&str]) -> RunConfig {
        RunConfig {
            id: "c".into(),
            name: "app".into(),
            kind: kind.into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            cwd: None,
            env: Default::default(),
            detected: false,
            is_test: false,
            debug_adapter: None,
            allow_parallel: false,
            extras: Default::default(),
        }
    }

    #[test]
    fn a_run_goes_through_memcheck_and_names_its_xml_file() {
        let config = config("cmake-application", "/p/build/app", &["--fast"]);
        assert!(supports(&config));
        let config = wrap(config, "valgrind", Path::new("/tmp/v.xml"));
        assert_eq!(config.command, "valgrind");
        assert_eq!(
            config.args,
            ["--tool=memcheck", "--leak-check=full", "--xml=yes", "--xml-file=/tmp/v.xml", "/p/build/app", "--fast"]
        );
        assert_eq!(xml_of(&config), Some(PathBuf::from("/tmp/v.xml")));
        assert!(!supports(&super::tests::config("shell", "ls", &[])));
    }
}
