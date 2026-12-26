//! Pull Docker Image in Show Context Actions (Alt+Enter), on an image name in a Dockerfile or a Compose file.

use crate::compose;
use gpui_kit::component::input::{CodeActionProvider, EditorState};
use gpui_kit::*;
use regex::{Captures, Regex};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

/// Pulls an image; one the file does not settle is asked for first.
#[derive(Clone, Debug, PartialEq, Eq, Action, serde::Serialize, serde::Deserialize)]
#[action(namespace = services, no_json)]
pub struct PullImage {
    pub reference: String,
    /// `linux/amd64`, when the file names one.
    pub platform: Option<String>,
    /// False when the name or the platform holds a variable without a known value: they are a suggestion to confirm.
    pub resolved: bool,
}

/// `Dockerfile`, `Dockerfile.dev`, `web.dockerfile`, `Containerfile`.
pub fn is_dockerfile(path: &Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    let named = |base: &str| name == base || name.starts_with(&format!("{base}."));
    let suffixed = [".dockerfile", ".containerfile"].iter().any(|s| name.ends_with(s));
    (named("dockerfile") || named("containerfile") || suffixed) && !name.ends_with("ignore")
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

/// A variable's value; `None` when it is not known, `Some(None)` when it is not set.
type Value = Option<Option<String>>;

static VARIABLE: LazyLock<Regex> = LazyLock::new(|| regex(r"\$(?:(\w+)|\{(\w+)(?:(:?[-+])([^{}$]*))?\})"));

/// `text` with its variables replaced; those without a known value stay as written.
fn expand(text: &str, lookup: &dyn Fn(&str) -> Value) -> String {
    let replaced = VARIABLE.replace_all(text, |c: &Captures| {
        let raw = c[0].to_owned();
        let name = c.get(1).or(c.get(2)).map_or("", |m| m.as_str());
        let Some(value) = lookup(name) else { return raw };
        let (operator, word) = (c.get(3).map_or("", |m| m.as_str()), c.get(4).map_or("", |m| m.as_str()));
        let set = value.as_ref().is_some_and(|v| !operator.starts_with(':') || !v.is_empty());
        match (operator.ends_with('+'), set) {
            (true, true) => word.to_owned(),
            (true, false) => String::new(),
            (false, true) => value.unwrap_or_default(),
            (false, false) if operator.is_empty() => raw,
            (false, false) => word.to_owned(),
        }
    });
    replaced.into_owned()
}

fn unquote(text: &str) -> String {
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| regex(r#""([^"]*)"|'([^']*)'"#));
    QUOTED.replace_all(text, "$1$2").into_owned()
}

/// Set by the builder, to the platform of the daemon unless the build asks for another one.
static PLATFORM_ARG: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^(?:BUILD|TARGET)(?:PLATFORM|OS|OSVERSION|ARCH|VARIANT)$"));
/// The builder's own platform, which is the one the daemon pulls anyway.
static USUAL_PLATFORM: LazyLock<Regex> =
    LazyLock::new(|| regex(r"^\$(?:(?:BUILD|TARGET)PLATFORM|\{(?:BUILD|TARGET)PLATFORM\b[^{}]*\})$"));
/// The options (group 1), the image (2) and the name of the stage (3).
static FROM: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^\s*FROM\s+((?:--\S+\s+)*)(\S+)(?:\s+AS\s+(\S+))?"));

fn from(instruction: &str) -> Option<Captures<'_>> {
    FROM.captures(instruction).filter(|c| !c[2].starts_with("--"))
}

/// Whether `name` is one of `stages`, or can become one (`build-$TARGETARCH`) once its variables are known.
fn names_stage(name: &str, stages: &[String]) -> bool {
    static ANY: LazyLock<Regex> = LazyLock::new(|| regex(r"\$(?:\w+|\{[^}]*\})"));
    let parts: Vec<String> = ANY.split(name).map(regex::escape).collect();
    if parts[0].is_empty() {
        return false;
    }
    Regex::new(&format!("(?i)^{}$", parts.join(".*"))).is_ok_and(|r| stages.iter().any(|s| r.is_match(s)))
}

/// The terminators of the heredocs `instruction` opens, and whether tabs may precede them.
fn heredocs(instruction: &str) -> Vec<(String, bool)> {
    static OPENS: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^\s*(?:ONBUILD\s+)?(?:RUN|COPY|ADD)\s"));
    static WORD: LazyLock<Regex> =
        LazyLock::new(|| regex(r#"(?:\d*<<-?[ \t]+)?(?:"(?:\\.|[^"\\])*"|'[^']*'|\\(?:.|$)|[^\s"'\\])+"#));
    static HEREDOC: LazyLock<Regex> = LazyLock::new(|| regex(r"^\d*<<(-?)[ \t]*([^<]+)$"));
    // An unclosed quote is left over; Docker reads no heredoc then.
    if !OPENS.is_match(instruction) || !WORD.replace_all(instruction, "").trim().is_empty() {
        return Vec::new();
    }
    WORD.find_iter(instruction)
        .filter_map(|w| HEREDOC.captures(w.as_str()).map(|c| (c[2].replace(['"', '\'', '\\'], ""), !c[1].is_empty())))
        .filter(|(end, _)| !end.is_empty())
        .collect()
}

/// The escape character an `# escape=` directive at the top of the file sets.
fn escape_character(lines: &[&str]) -> char {
    static DIRECTIVE: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^\s*#\s*(syntax|check|escape)\s*=(.+)$"));
    let directives = lines.iter().map_while(|l| DIRECTIVE.captures(l));
    let escape = directives.filter(|c| c[1].eq_ignore_ascii_case("escape")).map(|c| c[2].trim().to_owned()).next();
    if escape.as_deref() == Some("`") { '`' } else { '\\' }
}

/// The instructions with their continuation lines joined, at the row they start on; heredoc text is left out.
fn instructions(lines: &[&str]) -> Vec<(usize, String)> {
    let escape = escape_character(lines);
    let continued = |line: &str| -> Option<String> {
        let body = line.trim_end_matches([' ', '\t']).strip_suffix(escape)?;
        (!body.ends_with(escape)).then(|| body.to_owned())
    };
    let mut out = Vec::new();
    let mut open: Option<(usize, String)> = None;
    let mut i = 0;
    while i < lines.len() {
        let (line, row) = (lines[i], i);
        i += 1;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let (_, text) = open.get_or_insert((row, String::new()));
        if let Some(body) = continued(line) {
            text.push_str(&body);
            continue;
        }
        text.push_str(line);
        for (end, tabs) in heredocs(text) {
            let ends = |l: &&str| (if tabs { l.trim_start_matches('\t') } else { l }) == end;
            match lines[i..].iter().position(ends) {
                Some(at) => i += at + 1,
                None => break,
            }
        }
        out.extend(open.take());
    }
    out.extend(open);
    out
}

/// The values of the `ARG`s before the first stage: the only ones `FROM` can use.
fn global_args(instructions: &[String]) -> HashMap<String, Value> {
    static ARG: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^\s*ARG\s+(.*)$"));
    static ONE: LazyLock<Regex> = LazyLock::new(|| regex(r#"(\w+)(?:=((?:"[^"]*"|'[^']*'|[^\s"'])*))?(?:\s+|$)"#));
    let mut args: HashMap<String, Value> = HashMap::new();
    for instruction in instructions.iter().take_while(|i| from(i).is_none()) {
        let Some(declared) = ARG.captures(instruction) else { continue };
        for one in ONE.captures_iter(&declared[1]) {
            let value = match one.get(2) {
                None => Some(None),
                Some(v) => {
                    let v = expand(&unquote(v.as_str()), &|name| lookup(&args, name));
                    (!v.contains('$')).then_some(Some(v))
                }
            };
            args.insert(one[1].to_owned(), value);
        }
    }
    args
}

fn lookup(args: &HashMap<String, Value>, name: &str) -> Value {
    if PLATFORM_ARG.is_match(name) { None } else { args.get(name).cloned().unwrap_or(Some(None)) }
}

fn known(platform: String) -> Option<String> {
    (!platform.is_empty() && !platform.contains('$')).then_some(platform)
}

/// The image named at byte `offset` of a Dockerfile: of a `FROM`, or of a `COPY --from=` that names no stage.
fn in_dockerfile(text: &str, offset: usize) -> Option<PullImage> {
    let start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    let row = text[..start].matches('\n').count();
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let (line, column) = (lines[row], offset - start);
    let before = line.get(..column)?;
    if line.trim_start().starts_with('#') {
        return None;
    }
    let word_start = before.rfind(char::is_whitespace).map_or(0, |at| at + 1);
    let word = line[word_start..].split_whitespace().next().filter(|_| !line[word_start..].starts_with([' ', '\t']))?;
    let mut above: Vec<String> =
        instructions(&lines).into_iter().take_while(|(at, _)| *at <= row).map(|(_, text)| text).collect();
    let current = above.pop()?;
    let stages: Vec<String> =
        above.iter().filter_map(|i| from(i)).filter_map(|c| c.get(3).map(|m| m.as_str().to_owned())).collect();

    static COPY: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)^\s*(?:ONBUILD\s+)?COPY\s"));
    if COPY.is_match(&current) {
        let reference = unquote(word.strip_prefix("--from=")?);
        // Docker expands no variables here; a number is the index of a stage.
        let none = reference.is_empty()
            || reference == "scratch"
            || reference.contains('$')
            || reference.bytes().all(|b| b.is_ascii_digit());
        if column < word_start + "--from=".len() || none || names_stage(&reference, &stages) {
            return None;
        }
        return Some(PullImage { reference, platform: None, resolved: true });
    }

    let found = from(&current).filter(|c| &c[2] == word)?;
    // The name of the stage, which can be the image's too.
    if line[..word_start].split_whitespace().next_back().is_some_and(|w| w.eq_ignore_ascii_case("as")) {
        return None;
    }
    let args = global_args(&above);
    let value = |name: &str| lookup(&args, name);
    let reference = expand(&unquote(word), &value);
    if reference.is_empty() || reference == "scratch" || names_stage(&reference, &stages) {
        return None;
    }
    static PLATFORM: LazyLock<Regex> = LazyLock::new(|| regex(r"(?i)--platform=(\S+)"));
    let platform = PLATFORM.captures(&found[1]).map(|c| unquote(&c[1])).unwrap_or_default();
    let platform = expand(&platform, &value);
    let settled = USUAL_PLATFORM.is_match(&platform) || !platform.contains('$');
    Some(PullImage { resolved: !reference.contains('$') && settled, reference, platform: known(platform) })
}

/// The image of a service at byte `offset` of a Compose file. Its variables come from the environment and `.env`, which
/// can override a default.
fn in_compose(text: &str, offset: usize) -> Option<PullImage> {
    let written = compose::image_at(text, offset)?;
    let expanded = |text: &str| expand(text, &|_| Some(None));
    let reference = expanded(&written.image);
    if reference.is_empty() || reference.contains(char::is_whitespace) {
        return None;
    }
    let platform = written.platform.clone().unwrap_or_default();
    let resolved = !written.image.contains('$') && !platform.contains('$') && !written.platform_unknown;
    Some(PullImage { reference, platform: known(expanded(&platform)), resolved })
}

/// The image named at byte `offset` of the file `path` with `text`.
pub fn image_at(path: &Path, text: &str, offset: usize) -> Option<PullImage> {
    if is_dockerfile(path) {
        return in_dockerfile(text, offset);
    }
    in_compose(text, offset).filter(|_| compose::is_compose(path, text))
}

/// Offers Pull Docker Image on the name.
pub struct PullIntention {
    pub path: PathBuf,
}

impl PullIntention {
    pub fn applies(path: &Path) -> bool {
        is_dockerfile(path) || compose::is_yaml(path)
    }
}

impl CodeActionProvider for PullIntention {
    fn id(&self) -> SharedString {
        "docker-pull-image".into()
    }

    fn code_actions(
        &self,
        state: Entity<EditorState>,
        range: std::ops::Range<usize>,
        _: &mut Window,
        cx: &mut App,
    ) -> Task<Result<Vec<lsp_types::CodeAction>>> {
        let image = range.is_empty().then(|| image_at(&self.path, &state.read(cx).text().to_string(), range.start));
        let action = image.flatten().map(|image| lsp_types::CodeAction {
            title: crate::locale::text("Pull Docker Image").to_string(),
            data: serde_json::to_value(image).ok(),
            ..Default::default()
        });
        Task::ready(Ok(action.into_iter().collect()))
    }

    fn perform_code_action(
        &self,
        _: Entity<EditorState>,
        action: lsp_types::CodeAction,
        _: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<Result<()>> {
        if let Some(image) = action.data.and_then(|d| serde_json::from_value::<PullImage>(d).ok()) {
            window.dispatch_action(Box::new(image), cx);
        }
        Task::ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn at(path: &str, marked: &str) -> Option<PullImage> {
        let offset = marked.find('|').unwrap();
        image_at(Path::new(path), &marked.replacen('|', "", 1), offset)
    }

    fn image(reference: &str, platform: Option<&str>) -> Option<PullImage> {
        Some(PullImage { reference: reference.into(), platform: platform.map(Into::into), resolved: true })
    }

    fn unsettled(reference: &str, platform: Option<&str>) -> Option<PullImage> {
        image(reference, platform).map(|i| PullImage { resolved: false, ..i })
    }

    #[test]
    fn the_image_of_a_dockerfile_is_read_with_its_arguments() {
        let (amd, arm) = (Some("linux/amd64"), Some("linux/arm64"));
        for (text, want) in [
            ("FROM |nginx:1.27", image("nginx:1.27", None)),
            ("FROM nginx:1.27|", image("nginx:1.27", None)),
            ("from r.example.com:5000/a/b:1@sha256:0a|b AS x", image("r.example.com:5000/a/b:1@sha256:0ab", None)),
            ("FROM \\\r\n  # base\r\n  ngi|nx \\\r\n  AS web\r\n", image("nginx", None)),
            ("FROM --platform=linux/amd64 ng|inx", image("nginx", amd)),
            ("FROM --platform=\"linux/amd64\" \"ng|inx\"", image("nginx", amd)),
            ("ARG P=linux/arm64\nFROM --platform=$P ng|inx", image("nginx", arm)),
            ("ARG P\nFROM --platform=$P ng|inx", unsettled("nginx", None)),
            ("FROM --platform=$BUILDPLATFORM ng|inx", image("nginx", None)),
            ("FROM ng|inx AS nginx", image("nginx", None)),
            ("FROM ba|se\nFROM alpine AS base", image("base", None)),
            ("FROM alpine\nCOPY --from=ngi|nx:1 /etc /etc", image("nginx:1", None)),
            ("FROM alpine\nCOPY --from=\"ngi|nx\" /etc /etc", image("nginx", None)),
            ("ARG V=\"3.12\" X\nARG TAG=$V-slim\nFROM python:${T|AG}", image("python:3.12-slim", None)),
            ("ARG V\nFROM python:${V:-3}|", image("python:3", None)),
            ("ARG V=1\nFROM python:3${V:+-slim}|", image("python:3-slim", None)),
            ("ARG V\nFROM python:$V|", unsettled("python:$V", None)),
            ("ARG A\nARG B=$A-x\nFROM python:${B:-3}|", unsettled("python:${B:-3}", None)),
            ("ARG V\nFROM alpine AS build\nFROM $V|", unsettled("$V", None)),
            ("FROM app:${TARGETARCH}|", unsettled("app:${TARGETARCH}", None)),
            ("FROM alpine\nARG V=1\nFROM python:$V|", unsettled("python:$V", None)),
        ] {
            assert_eq!(at("/p/Dockerfile", text), want, "{text}");
        }
        for text in [
            "FR|OM nginx",
            "FROM --platform=linux/|amd64 nginx",
            "FROM --platform=linux/amd|64",
            "FROM nginx AS ngi|nx",
            "FROM alpine AS Base\nFROM ba|se",
            "FROM alpine AS b-arm64\nFROM b-${TARGETARCH}|",
            "FROM scr|atch",
            "FROM nginx\n# ng|inx",
            "FROM nginx\nRUN ng|inx",
            "FROM nginx\nRUN <<EOF\nFROM ngi|nx\nEOF",
            "FROM alpine AS build\nFROM alpine\nCOPY --from=bui|ld /a /a",
            "FROM alpine AS build\nFROM alpine\nCOPY --from=\"bui|ld\" /a /a",
            "FROM alpine\nCOPY --from=scr|atch /a /a",
            "FROM alpine\nFROM alpine\nCOPY --from=0| /a /a",
            "FROM alpine\nCOPY --fr|om=nginx /a /a",
            "FROM nginx\n|\n",
        ] {
            assert_eq!(at("/p/Dockerfile", text), None, "{text}");
        }
    }

    #[test]
    fn the_image_of_a_compose_service_is_read_with_its_platform() {
        for (text, want) in [
            ("services:\n  db:\n    image: post|gres:16 # db\n", image("postgres:16", None)),
            ("services:\r\n  db:\r\n    image: \"postgres:16|\"\r\n", image("postgres:16", None)),
            ("services:\n  db:\n    image: &pg post|gres\n", image("postgres", None)),
            (
                "services:\n  db:\n    platform: linux/amd64\n    image: my|sql:8\n",
                image("mysql:8", Some("linux/amd64")),
            ),
            ("services:\n  db:\n    image: pg:${V:-16}|\n", unsettled("pg:16", None)),
            ("services:\n  db:\n    image: pg|\n    platform: *p\n", unsettled("pg", None)),
            ("services:\n  db:\n    <<: *base\n    image: pg|\n", unsettled("pg", None)),
            (
                "services:\n  db:\n    <<: *base\n    image: pg|\n    platform: linux/arm64\n",
                image("pg", Some("linux/arm64")),
            ),
            (
                "services:\n  db:\n    image: pg|\n    platform: ${P:-linux/amd64}\n",
                unsettled("pg", Some("linux/amd64")),
            ),
            ("services:\n  db:\n    image: pg:$V|\n    platform: $P\n", unsettled("pg:$V", None)),
        ] {
            assert_eq!(at("/p/compose.yaml", text), want, "{text}");
        }
        for text in [
            "services:\n  db:\n    im|age: postgres\n",
            "services:\n  db:\n    image: *p|g\n",
            "services:\n  db:\n    build: post|gres\n",
            "services:\n  image:\n    build: post|gres\n",
            "services:\n  db:\n    labels:\n      image: post|gres\n",
            "configs:\n  db:\n    image: post|gres\n",
            "services:\n  db:\n    image: postgres # post|gres\n",
            "services:\n  db:\n    image: pg:${V:?set V}|\n",
        ] {
            assert_eq!(at("/p/compose.yaml", text), None, "{text}");
        }
        assert_eq!(at("/p/values.yaml", "image: post|gres\n"), None);
    }
}
