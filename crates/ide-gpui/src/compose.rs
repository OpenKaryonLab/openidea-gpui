//! Docker Compose files in the editor: Go to Declaration and completion of the internal references (`depends_on`,
//! `links`, `volumes_from`, `extends.service`, `networks`, `volumes`, `configs`, `secrets`) to the top-level
//! declarations, and the gutter run icons on `services:` (up all) and each service (up it). Schema completion and
//! validation come from `yaml-language-server`. Offsets are bytes into the text.

use ide_run::RunConfig;
use regex::Regex;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

/// The part of a file read to tell whether it is a Compose file.
const SCAN_LIMIT: usize = 64 * 1024;

const TOP_SECTIONS: [&str; 7] = ["version", "name", "networks", "volumes", "configs", "secrets", "include"];

pub fn is_yaml(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("yml") || e.eq_ignore_ascii_case("yaml"))
}

/// `docker-compose.yml`, `compose.prod.yaml`…: a YAML file whose name says Compose.
pub fn is_named(path: &Path) -> bool {
    is_yaml(path)
        && path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.to_ascii_lowercase().contains("compose"))
}

/// Whether `path` holding `text` is a Compose file: by its name, or a YAML file whose top-level keys are Compose's
/// with a `services:` mapping.
pub fn is_compose(path: &Path, text: &str) -> bool {
    is_yaml(path) && (is_named(path) || is_compose_content(text))
}

fn is_compose_content(text: &str) -> bool {
    let mut end = text.len().min(SCAN_LIMIT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut services = false;
    for line in text[..end].lines().take(600).map(|l| l.trim_end_matches('\r')) {
        if line.trim().is_empty() || line.trim_start().starts_with('#') || line.starts_with([' ', '\t']) {
            continue;
        }
        if line == "---" || line == "..." {
            continue;
        }
        let Some((key, _)) = key_of(line) else { return false };
        if key == "services" {
            services = true;
        } else if !TOP_SECTIONS.contains(&key) && !key.starts_with("x-") {
            return false;
        }
    }
    services
}

/// A name declared under one of the top-level sections, with the byte range of the name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declaration {
    pub name: String,
    pub line: usize,
    pub from: usize,
    pub to: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Services,
    Networks,
    Volumes,
    Configs,
    Secrets,
}

impl Section {
    fn of(key: &str) -> Option<Self> {
        Some(match key {
            "services" => Self::Services,
            "networks" => Self::Networks,
            "volumes" => Self::Volumes,
            "configs" => Self::Configs,
            "secrets" => Self::Secrets,
            _ => return None,
        })
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Services => "service",
            Self::Networks => "network",
            Self::Volumes => "volume",
            Self::Configs => "config",
            Self::Secrets => "secret",
        }
    }
}

/// The declarations of a Compose file, by section, in file order.
#[derive(Clone, Debug, Default)]
pub struct Model {
    pub sections: BTreeMap<Section, Vec<Declaration>>,
}

impl Model {
    pub fn get(&self, section: Section, name: &str) -> Option<&Declaration> {
        self.sections.get(&section)?.iter().find(|d| d.name == name)
    }

    pub fn names(&self, section: Section) -> Vec<&str> {
        self.sections.get(&section).map(|d| d.iter().map(|d| d.name.as_str()).collect()).unwrap_or_default()
    }
}

/// `line` up to its `#` comment (one outside quotes, after a blank or at the start).
fn code_of(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut quote = None;
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        match quote {
            Some(q) => {
                if c == b'\\' && q == b'"' {
                    i += 1;
                } else if c == q {
                    quote = None;
                }
            }
            None if c == b'"' || c == b'\'' => quote = Some(c),
            None if c == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()) => return &line[..i],
            None => {}
        }
        i += 1;
    }
    line
}

fn is_name_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-')
}

/// The mapping key at the start of `s` (quoted or plain) followed by `:`, and the byte range of the name in `s`.
fn key_of(s: &str) -> Option<(&str, std::ops::Range<usize>)> {
    let (name, range, rest) = match s.as_bytes().first()? {
        q @ (b'"' | b'\'') => {
            let close = s[1..].find(*q as char)? + 1;
            (&s[1..close], 1..close, &s[close + 1..])
        }
        _ => {
            let end = s.bytes().position(|c| !is_name_byte(c)).unwrap_or(s.len());
            (&s[..end], 0..end, &s[end..])
        }
    };
    if name.is_empty() {
        return None;
    }
    let rest = rest.trim_start_matches([' ', '\t']);
    (rest.starts_with(':') && rest[1..].chars().next().is_none_or(char::is_whitespace)).then_some((name, range))
}

fn indent(s: &str) -> usize {
    s.len() - s.trim_start().len()
}

fn lines(text: &str) -> Vec<&str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect()
}

pub fn parse(text: &str) -> Model {
    let mut model = Model::default();
    let mut section = None;
    let mut child_indent = None;
    let mut offset = 0;
    for (i, raw) in text.split('\n').enumerate() {
        let code = code_of(raw.strip_suffix('\r').unwrap_or(raw));
        if !code.trim().is_empty() {
            let lead = indent(code);
            if lead == 0 {
                section = key_of(code).and_then(|(k, _)| Section::of(k));
                child_indent = None;
            } else if let Some(section) = section {
                let want = *child_indent.get_or_insert(lead);
                if lead == want
                    && let Some((name, range)) = key_of(&code[lead..])
                {
                    let from = offset + lead + range.start;
                    let decl = Declaration { name: name.to_owned(), line: i, from, to: from + name.len() };
                    model.sections.entry(section).or_default().push(decl);
                }
            }
        }
        offset += raw.len() + 1;
    }
    model
}

/// The keys of the mappings that enclose a line indented `target`, outermost first (`services`, `web`,
/// `depends_on`), and the line of the innermost.
fn ancestors(lines: &[&str], line: usize, target: usize) -> (Vec<String>, Option<usize>) {
    let mut path = Vec::new();
    let mut current = target;
    let mut parent = None;
    for i in (0..line).rev() {
        let code = code_of(lines[i]);
        if code.trim().is_empty() {
            continue;
        }
        let lead = indent(code);
        let rest = &code[lead..];
        if let Some(item) = rest.strip_prefix("- ") {
            let item_lead = indent(item);
            if let Some((key, _)) = key_of(&item[item_lead..])
                && lead + 2 + item_lead < current
            {
                path.insert(0, key.to_owned());
                parent.get_or_insert(i);
                current = lead;
            }
            continue;
        }
        if lead < current
            && let Some((key, _)) = key_of(rest)
        {
            path.insert(0, key.to_owned());
            parent.get_or_insert(i);
            current = lead;
            if current == 0 {
                break;
            }
        }
    }
    (path, parent)
}

/// The line holding byte `offset`, and where that line starts.
fn line_at(text: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(text.len());
    let start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    (text[..start].matches('\n').count(), start)
}

/// The name around byte `col` of `code`.
fn word_at(code: &str, col: usize) -> Option<(usize, usize)> {
    let bytes = code.as_bytes();
    let col = col.min(bytes.len());
    let start = (0..col).rev().take_while(|&i| is_name_byte(bytes[i])).last().unwrap_or(col);
    let end = (col..bytes.len()).find(|&i| !is_name_byte(bytes[i])).unwrap_or(bytes.len());
    (start < end).then_some((start, end))
}

/// The item of an inline list (`depends_on: [web, db]`, on one line or several) that byte `col` of line `row` is in: the
/// path of the key holding the list, and the item's text up to `col`.
fn inline_item(lines: &[&str], row: usize, col: usize) -> Option<(Vec<String>, String)> {
    let mut list = String::new();
    for i in (0..=row).rev() {
        let whole = code_of(lines[i]);
        let code = if i == row { &whole[..col.min(whole.len())] } else { whole };
        let lead = indent(code);
        if code[lead..].strip_prefix('-').is_some_and(|r| r.starts_with([' ', '\t'])) {
            return None;
        }
        let Some((key, range)) = key_of(&code[lead..]) else {
            list = format!("{code}\n{list}");
            continue;
        };
        let colon = lead + range.end + code[lead + range.end..].find(':')?;
        let value = code[colon + 1..].trim_start().strip_prefix('[')?;
        list = format!("{value}\n{list}");
        let mut path = ancestors(lines, i, lead).0;
        path.push(key.to_owned());
        // The newline added after the caret's line is not part of the item.
        list.pop();
        return list_item(&list).map(|text| (path, text.trim_start().to_owned()));
    }
    None
}

/// The text of the last item of `list`, a flow sequence without its opening bracket; `None` when the list is closed or
/// holds a nested collection.
fn list_item(list: &str) -> Option<&str> {
    let (mut start, mut quote) = (0, None);
    let mut chars = list.char_indices();
    while let Some((i, c)) = chars.next() {
        match quote {
            Some('"') if c == '\\' => {
                chars.next();
            }
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ',' => start = i + 1,
            None if "[]{}".contains(c) => return None,
            None => {}
        }
    }
    Some(&list[start..])
}

/// Whether `text` is the start of an item: a name, with nothing but an opening quote before it.
fn is_item_name(text: &str) -> bool {
    text.strip_prefix(['"', '\'']).unwrap_or(text).bytes().all(is_name_byte)
}

/// What may stand before a whole name on its line: a list dash, a bracket, a comma or a key (group 1 or 2).
static NAME_START: LazyLock<Regex> = LazyLock::new(|| {
    let key = r#"([A-Za-z0-9._-]+)["']?\s*:"#;
    let places = format!(r"^\s*(?:-\s+)?|(?:^|[^$])[\[{{]\s*|,\s*|{key}\s+");
    Regex::new(&format!(r#"(?:(?:{places})(?:[&!]\S*\s+)*["']?|{key}["'])$"#)).expect("a valid pattern")
});
static NAME_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"^["']?(?:$|[\s,\]}:])"#).expect("a valid pattern"));
/// The end of a key: its colon.
static KEY_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^(?:["']\s*:|\s*:(?:\s|$))"#).expect("a valid pattern"));

/// The section a reference at this place of a service names: `services.<svc>.<key>` with the key of `path[2]`.
fn referenced(path: &[String], value_key: Option<&str>) -> Option<Section> {
    let [top, _, key, ..] = path else { return None };
    if top != "services" || path.len() != 3 {
        return None;
    }
    match (key.as_str(), value_key) {
        ("depends_on" | "links" | "volumes_from", None) => Some(Section::Services),
        ("extends", Some("service")) => Some(Section::Services),
        ("networks", None) => Some(Section::Networks),
        ("volumes", None | Some("source")) => Some(Section::Volumes),
        ("configs", None | Some("source")) => Some(Section::Configs),
        ("secrets", None | Some("source")) => Some(Section::Secrets),
        _ => None,
    }
}

/// The declaration a service, network, volume, config or secret reference at byte `offset` names.
pub fn resolve(text: &str, offset: usize) -> Option<(Declaration, std::ops::Range<usize>)> {
    let all = lines(text);
    let (row, start) = line_at(text, offset);
    let code = code_of(all.get(row)?);
    let col = offset - start;
    if col > code.len() {
        return None;
    }
    let (from, to) = word_at(code, col)?;
    let (word, before, after) = (&code[from..to], &code[..from], &code[to..]);
    let lead = indent(code);
    let inline = inline_item(&all, row, col);
    let item = code[lead..].strip_prefix('-').filter(|r| r.starts_with([' ', '\t'])).map(str::trim_start);
    let target = match item {
        Some(item) if key_of(item).is_some() => lead + 2,
        Some(_) => lead + 1,
        None => lead,
    };
    let (path, parent) = match &inline {
        Some((path, _)) => (path.clone(), None),
        None => ancestors(&all, row, target),
    };
    // Only a whole name is a reference: not a link's alias, a folder of a path or a part of `data-${ENV}`.
    let place = NAME_START.captures(before).filter(|_| NAME_END.is_match(after))?;
    let key = place.get(1).or(place.get(2)).map(|m| m.as_str()).filter(|_| inline.is_none());
    let section = referenced(&path, key)?;
    match &inline {
        Some((_, text)) if !is_item_name(text) => return None,
        Some(_) => {}
        None => {
            // The comma of `- data:/data:ro,z` separates options, and `front: { aliases: [db] }` holds its own list.
            let option = place[0].starts_with(',') && item.is_some_and(|i| !i.starts_with(['[', '{']));
            let nested = before.rfind('[').is_some_and(|at| {
                !before[at..].contains(']') && before[..at].trim_end_matches([' ', '\t']).ends_with(':')
            });
            if option || nested {
                return None;
            }
            // `source` and `target` themselves.
            if key.is_none() && !matches!(path[2].as_str(), "depends_on" | "networks") && KEY_END.is_match(after) {
                return None;
            }
            // With `file`, the service is declared in that file.
            if path[2] == "extends" && siblings(&all, row, parent, lead).any(|k| k == "file") {
                return None;
            }
        }
    }
    let decl = parse(text).get(section, word)?.clone();
    Some((decl, start + from..start + to))
}

/// The other keys of the mapping line `row` is in, indented `lead` under line `parent`.
fn siblings<'a>(
    all: &'a [&'a str],
    row: usize,
    parent: Option<usize>,
    lead: usize,
) -> impl Iterator<Item = &'a str> + 'a {
    let parent_indent = parent.map(|p| indent(code_of(all[p])));
    all.iter()
        .enumerate()
        .skip(parent.map_or(0, |p| p + 1))
        .filter(move |(i, _)| *i != row)
        .map(|(_, l)| code_of(l))
        .filter(|l| !l.trim().is_empty())
        .take_while(move |l| parent_indent.is_none_or(|p| indent(l) > p))
        .filter(move |l| indent(l) == lead)
        .filter_map(move |l| key_of(&l[lead..]).map(|(k, _)| k))
}

/// The scalar that starts at byte `from` of `code`: its range without quotes, anchors and tags. `None` for an alias, a
/// collection and nothing.
fn scalar(code: &str, mut from: usize) -> Option<std::ops::Range<usize>> {
    loop {
        from += indent(&code[from..]);
        if !code[from..].starts_with(['&', '!']) {
            break;
        }
        from += code[from..].find(char::is_whitespace)?;
    }
    let rest = code[from..].trim_end();
    match rest.chars().next()? {
        '*' | '[' | '{' => None,
        q @ ('"' | '\'') => rest[1..].find(q).map(|end| from + 1..from + 1 + end),
        _ => Some(from..from + rest.len()),
    }
}

/// The `image` of a service as written, and the `platform` beside it.
pub struct Image {
    pub image: String,
    pub platform: Option<String>,
    /// The platform is an alias, or can come from a merged mapping.
    pub platform_unknown: bool,
}

/// The image of a service whose name byte `offset` is in.
pub fn image_at(text: &str, offset: usize) -> Option<Image> {
    let all = lines(text);
    let (row, start) = line_at(text, offset);
    let code = code_of(all.get(row)?);
    let (col, lead) = (offset - start, indent(code));
    let value = |code: &str, key: &str| {
        let (_, range) = key_of(&code[lead..]).filter(|(k, _)| *k == key)?;
        let colon = lead + range.end + code[lead + range.end..].find(':')?;
        Some(scalar(code, colon + 1))
    };
    let name = value(code, "image")?.filter(|name| (name.start..=name.end).contains(&col))?;
    let (path, parent) = ancestors(&all, row, lead);
    if path.len() != 2 || path[0] != "services" {
        return None;
    }
    let image = code[name].to_owned();
    let service = all.iter().skip(parent.map_or(0, |p| p + 1)).map(|l| code_of(l));
    let service = service.filter(|l| !l.trim().is_empty()).take_while(|l| indent(l) >= lead);
    let (mut platform, mut merged) = (None, false);
    for line in service.filter(|l| indent(l) == lead) {
        merged |= line[lead..].starts_with("<<:");
        platform = platform.or_else(|| value(line, "platform").map(|v| v.map(|v| line[v].to_owned())));
    }
    let platform_unknown = matches!(platform, Some(None)) || (platform.is_none() && merged);
    Some(Image { image, platform: platform.flatten(), platform_unknown })
}

/// A completion of a reference: the text shown and inserted, and what it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub insert: String,
    pub detail: &'static str,
}

/// The references that complete at byte `offset`, and the byte range they replace.
pub fn complete(text: &str, offset: usize) -> Option<(std::ops::Range<usize>, Vec<Item>)> {
    let all = lines(text);
    let (row, start) = line_at(text, offset);
    let line = all.get(row)?;
    let code = code_of(line);
    let col = offset - start;
    if col > code.len() {
        return None;
    }
    let (before, after) = code.split_at(col);
    let typed = before.len() - before.bytes().rev().take_while(|c| is_name_byte(*c)).count();
    let prefix_start = typed;
    let end = col + after.bytes().take_while(|c| is_name_byte(*c)).count();
    let head = before[..prefix_start].trim_end();
    let lead = indent(before);
    let model = parse(text);
    let range = start + prefix_start..start + end;
    let items = |section: Section, except: Option<&str>, suffix: &str| -> Vec<Item> {
        let mut names: Vec<&str> = model.names(section).into_iter().filter(|n| Some(*n) != except).collect();
        if section == Section::Networks && !names.contains(&"default") {
            names.push("default");
        }
        names
            .into_iter()
            .map(|n| Item { label: n.to_owned(), insert: format!("{n}{suffix}"), detail: section.noun() })
            .collect()
    };
    let inline = inline_item(&all, row, col);
    // `key: <ref>`: `extends.service` and a long-form mount's `source`.
    if let Some(key_part) = head.strip_suffix(':').filter(|_| inline.is_none()) {
        let key_part = key_part.trim_start();
        let key_part = key_part.strip_prefix("- ").map_or(key_part, str::trim_start);
        let (key, _) = key_of(&format!("{key_part}:"))
            .map(|(k, r)| (k.to_owned(), r))
            .filter(|(_, r)| r.end == key_part.len() || key_part.as_bytes().get(r.end) == Some(&b'"'))?;
        let (path, _) = ancestors(&all, row, lead.max(1));
        let section = referenced(&path, Some(&key))?;
        let current = (section == Section::Services).then(|| path[1].as_str());
        return Some((range, items(section, current, "")));
    }
    // `- <ref>` or `[<ref>]`, quoted or not
    let item = match inline {
        Some((_, text)) if !is_item_name(&text) => return None,
        Some((path, _)) => Some(path),
        None => before[lead..]
            .strip_prefix('-')
            .filter(|r| r.starts_with([' ', '\t']) && is_item_name(r.trim_start()))
            .map(|_| ancestors(&all, row, lead + 1).0),
    };
    if let Some(path) = item {
        let section = referenced(&path, None)?;
        let suffix = if section == Section::Volumes && !after[end - col..].starts_with(':') { ":" } else { "" };
        let current = (section == Section::Services).then(|| path[1].as_str());
        return Some((range, items(section, current, suffix)));
    }
    // A key of the long form of `depends_on` or `networks`.
    if head.is_empty() {
        let (path, parent) = ancestors(&all, row, lead);
        let section = referenced(&path, None).filter(|_| matches!(path[2].as_str(), "depends_on" | "networks"))?;
        let siblings: Vec<&str> = siblings(&all, row, parent, lead).collect();
        let colon = after[end - col..].trim_start().starts_with(':');
        let current = path[1].clone();
        let list = items(section, Some(&current), "")
            .into_iter()
            .filter(|i| !siblings.contains(&i.label.as_str()))
            .map(|mut i| {
                if !colon {
                    i.insert = match section {
                        Section::Services => format!("{}:\n{}  condition: service_started", i.label, " ".repeat(lead)),
                        _ => format!("{}:", i.label),
                    };
                }
                i
            })
            .collect();
        return Some((range, list));
    }
    None
}

/// A gutter run icon: its row, and the service it starts (`None`: all of them, on `services:`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub row: u32,
    pub service: Option<String>,
}

pub fn targets(text: &str) -> Vec<Target> {
    let model = parse(text);
    let Some(services) = model.sections.get(&Section::Services) else { return Vec::new() };
    let top = lines(text).iter().position(|l| key_of(code_of(l)).is_some_and(|(k, _)| k == "services"));
    top.map(|row| Target { row: row as u32, service: None })
        .into_iter()
        .chain(services.iter().map(|d| Target { row: d.line as u32, service: Some(d.name.clone()) }))
        .collect()
}

/// What the Run menu of a target says.
pub fn title(service: Option<&str>) -> String {
    match service {
        None => "Compose Up (All Services)".into(),
        Some(s) => format!("Compose Up '{s}'"),
    }
}

/// The temporary Docker Compose configuration a gutter icon runs: `docker compose -f <file> up [<service>]` in the
/// file's folder, in the Run window.
pub fn config(file: &Path, rel: &str, service: Option<&str>) -> Option<RunConfig> {
    let name = file.file_name()?.to_string_lossy().into_owned();
    let mut args = vec!["compose".to_owned(), "-f".into(), name.clone(), "up".into()];
    args.extend(service.map(str::to_owned));
    // Stop takes the Compose project down, as the Docker Compose configuration does.
    let extras = ide_run::RunExtras {
        stop_command: Some(format!("docker compose -f {} down", ide_ssh::shell::quote(&name))),
        ..Default::default()
    };
    Some(RunConfig {
        id: match service {
            Some(s) => format!("docker:compose:{rel}:{s}"),
            None => format!("docker:compose:{rel}"),
        },
        name: match service {
            Some(s) => format!("{rel}: {s}"),
            None => format!("{rel}: Compose Deployment"),
        },
        kind: "docker-compose".into(),
        command: "docker".into(),
        args,
        cwd: Some(file.parent()?.to_path_buf().into()),
        env: Default::default(),
        detected: false,
        is_test: false,
        debug_adapter: None,
        allow_parallel: false,
        extras,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "\
name: demo
services:
  web:
    image: nginx # the front
    depends_on:
      - db
      - \"cache\"
    networks:
      - front
    volumes:
      - data:/var/lib/data
      - ./site:/usr/share/nginx/html
    configs:
      - source: app_config
        target: /etc/app.conf
    secrets:
      - token
  db:
    image: postgres
    extends:
      service: base
    depends_on:
      cache:
        condition: service_healthy
  cache:
    image: redis
  base:
    image: busybox
networks:
  front: {}
volumes:
  data:
configs:
  app_config:
    file: ./app.conf
secrets:
  \"token\":
    file: ./token.txt
";

    /// Inside `word`, where it first occurs in `needle`.
    fn at(needle: &str, word: &str) -> usize {
        FILE.find(needle).unwrap() + needle.find(word).unwrap() + 1
    }

    fn resolved(needle: &str, word: &str) -> Option<(String, usize)> {
        resolve(FILE, at(needle, word)).map(|(d, _)| (d.name, d.line))
    }

    #[test]
    fn declarations_are_read_per_section() {
        let model = parse(FILE);
        assert_eq!(model.names(Section::Services), ["web", "db", "cache", "base"]);
        assert_eq!(model.names(Section::Secrets), ["token"]);
        let db = model.get(Section::Services, "db").unwrap();
        assert_eq!((&FILE[db.from..db.to], db.line), ("db", 17));
        let token = model.get(Section::Secrets, "token").unwrap();
        assert_eq!(&FILE[token.from..token.to], "token");
    }

    #[test]
    fn references_resolve_to_their_declarations() {
        assert_eq!(resolved("- db", "db"), Some(("db".into(), 17)), "depends_on list");
        assert_eq!(resolved("\"cache\"", "cache"), Some(("cache".into(), 24)), "quoted list item");
        assert_eq!(resolved("- front", "front"), Some(("front".into(), 29)), "networks");
        assert_eq!(resolved("data:/var", "data"), Some(("data".into(), 31)), "named volume");
        assert_eq!(resolved("./site:", "site"), None, "a bind mount names no volume");
        assert_eq!(resolved("source: app_config", "app_config"), Some(("app_config".into(), 33)), "a long-form source");
        assert_eq!(resolved("- token", "token"), Some(("token".into(), 36)), "secrets");
        assert_eq!(resolved("service: base", "base"), Some(("base".into(), 26)), "extends.service");
        assert_eq!(resolved("cache:\n        condition", "cache"), Some(("cache".into(), 24)), "long-form depends_on");
        assert_eq!(resolved("image: nginx", "nginx"), None, "an image is no reference");
        assert_eq!(resolved("# the front", "front"), None, "inside a comment");
        let (_, origin) = resolve(FILE, at("- db", "db")).unwrap();
        assert_eq!(&FILE[origin], "db");
    }

    fn labels(text: &str, offset: usize) -> Vec<String> {
        complete(text, offset).map(|(_, items)| items.into_iter().map(|i| i.insert).collect()).unwrap_or_default()
    }

    #[test]
    fn references_complete_from_the_declarations() {
        let text = FILE.replacen("      - db\n", "      - d\n", 1);
        let after_d = text.find("- d\n").unwrap() + 3;
        assert_eq!(labels(&text, after_d), ["db", "cache", "base"], "other services, not web itself");
        let (range, _) = complete(&text, after_d).unwrap();
        assert_eq!(&text[range], "d");
        let net = FILE.find("- front").unwrap() + 2;
        assert_eq!(labels(FILE, net), ["front", "default"]);
        let vol = FILE.find("- data:").unwrap() + 2;
        assert_eq!(labels(FILE, vol), ["data"], "the colon is there already");
        let text = FILE.replacen("      service: base", "      service: ", 1);
        let value = text.find("service: \n").unwrap() + 9;
        assert_eq!(labels(&text, value), ["web", "cache", "base"]);
        let text = FILE.replacen("      cache:\n        condition: service_healthy\n", "      ca\n", 1);
        let key = text.find("      ca\n").unwrap() + 8;
        assert_eq!(
            labels(&text, key),
            [
                "web:\n        condition: service_started",
                "cache:\n        condition: service_started",
                "base:\n        condition: service_started"
            ]
        );
        assert!(complete(FILE, FILE.find("nginx").unwrap() + 2).is_none());
    }

    /// A Compose file whose `web` service has `body`, and where its `|` stood.
    fn marked(body: &str) -> (String, usize) {
        let text = format!(
            "services:\n  db:\n    image: postgres\n  cache:\n    image: redis\n  web:\n    image: nginx\n{body}\nnetworks:\n  \
             front:\nvolumes:\n  data:\nsecrets:\n  token:\nconfigs:\n  site:\n"
        );
        let at = text.find('|').unwrap();
        (text.replacen('|', "", 1), at)
    }

    fn names(body: &str) -> Vec<String> {
        let (text, at) = marked(body);
        complete(&text, at).map(|(_, items)| items.into_iter().map(|i| i.label).collect()).unwrap_or_default()
    }

    #[test]
    fn inline_and_quoted_lists_complete() {
        for (body, want) in [
            ("    depends_on: [d|]", &["db", "cache"][..]),
            ("    depends_on: [d|", &["db", "cache"]),
            ("    depends_on: [db, c|]", &["db", "cache"]),
            ("    links: [\"db:a,b\", c|]", &["db", "cache"]),
            ("    depends_on: [\"d|\"]", &["db", "cache"]),
            ("    depends_on: [\n      db, # first\n      c|\n    ]", &["db", "cache"]),
            ("    depends_on: [\r\n      c|\r\n    ]", &["db", "cache"]),
            ("    depends_on:\n      - \"d|\"", &["db", "cache"]),
            ("    depends_on:\n      - 'd|'", &["db", "cache"]),
            ("    volumes_from: [d|]", &["db", "cache"]),
            ("    networks: [f|]", &["front", "default"]),
            ("    volumes: [d|]", &["data"]),
            ("    secrets: [t|]", &["token"]),
            ("    configs: [s|]", &["site"]),
            ("    command: [\"d|\"]", &[]),
            ("    depends_on: [db] d|", &[]),
            ("    volumes: [data:/d|]", &[]),
            ("    build:\n      networks: [f|]", &[]),
            ("    depends_on: [db]\n    d|", &[]),
            ("    volumes: [{d|}]", &[]),
        ] {
            assert_eq!(names(body), want, "{body}");
        }
        let (text, at) = marked("    depends_on: [\"d|b\"]");
        assert_eq!(&text[complete(&text, at).unwrap().0], "db", "only the name inside the quotes");
        for body in ["    volumes: [d|ata:/x]", "    volumes: [\"d|ata:/x\"]", "    volumes:\n      - d|ata:/x"] {
            let (text, at) = marked(body);
            assert_eq!(labels(&text, at), ["data"], "keeps the volume's own colon: {body}");
        }
    }

    #[test]
    fn only_whole_names_where_a_reference_stands_resolve() {
        for (body, want) in [
            ("    depends_on: [d|b, cache]", "db"),
            ("    depends_on: [db, cache|]", "cache"),
            ("    depends_on: [\"ca|che\"]", "cache"),
            ("    depends_on: [\n      db,\n      ca|che,\n    ]", "cache"),
            ("    networks: [fr|ont]", "front"),
            ("    volumes: [da|ta:/var/lib]", "data"),
            ("    depends_on:\n      - d|b", "db"),
            ("    depends_on:\n      - \"d|b\"", "db"),
            ("    depends_on:\n    - d|b", "db"),
            ("    depends_on:\n      d|b:\n        condition: service_healthy", "db"),
            ("    depends_on:\n      \"d|b\":\n        condition: service_healthy", "db"),
            ("    networks:\n      fr|ont", "front"),
            ("    links:\n      - d|b:cache", "db"),
            ("    volumes_from:\n      - d|b:ro", "db"),
            ("    volumes:\n      - da|ta:/data", "data"),
            ("    volumes:\n      - 'da|ta:/data'", "data"),
            ("    volumes:\n      - type: volume\n        source: da|ta\n        target: /data", "data"),
            ("    volumes:\n      - source: \"da|ta\"\n        target: /data", "data"),
            ("    volumes:\n      - { type: volume, source: da|ta, target: /data }", "data"),
            ("    volumes:\n      - { type: volume,\n          source: da|ta }", "data"),
            ("    secrets:\n      - source: tok|en\n        target: key", "token"),
            ("    configs:\n      - si|te # front page", "site"),
            ("    extends:\n      service: d|b", "db"),
            ("    volumes:\n      [\n        da|ta:/data,\n      ]", "data"),
            ("    depends_on:\n      [db, ca|che]", "cache"),
            ("    networks:\n      { default: {}, fr|ont: {} }", "front"),
            ("    volumes:\n      - {\"type\":\"volume\",\"source\":\"da|ta\",\"target\":\"/data\"}", "data"),
            ("    volumes:\n      - type: volume\n        source: &vol da|ta", "data"),
            ("    networks:\n      - &net fr|ont", "front"),
            ("    extends:\n      service: 'd|b'", "db"),
        ] {
            let (text, at) = marked(body);
            assert_eq!(resolve(&text, at).map(|(d, _)| d.name).as_deref(), Some(want), "{body}");
        }
        for body in [
            "    depends|_on: [db]",
            "    depends_on: [mis|sing]",
            "    command: [\"d|b\"]",
            "    volumes: [\"./da|ta:/x\"]",
            "    volumes: [data:/da|ta]",
            "    links: [\"db:ca|che\"]",
            "    volumes:\n      - ./da|ta:/x",
            "    volumes:\n      - da|ta/sub:/x",
            "    volumes:\n      - \"./da|ta:/x\"",
            "    volumes:\n      - data:/da|ta",
            "    volumes:\n      - da|ta${SUFFIX}:/x",
            "    links:\n      - db:ca|che",
            "    volumes:\n      - type: volume\n        source: data\n        target: /da|ta",
            "    volumes:\n      - ./x:/x:ro,da|ta",
            "    volumes:\n      - ./my da|ta:/x",
            "    volumes:\n      - ${da|ta}:/x",
            "    volumes:\n      - type: bind\n        source: ./da|ta",
            "    secrets:\n      - source: token\n        target: tok|en",
            "    volumes:\n      - { source: data, target: /da|ta }",
            "    networks:\n      front: da|ta",
            "    networks:\n      default: { aliases: [fr|ont] }",
            "    extends:\n      file: common.yaml\n      service: d|b",
            "    extends:\n      service: d|b\n      file: common.yaml",
        ] {
            let (text, at) = marked(body);
            assert_eq!(resolve(&text, at), None, "{body}");
        }
    }

    #[test]
    fn compose_files_are_told_by_name_or_content() {
        assert!(is_compose(Path::new("docker-compose.yml"), ""));
        assert!(is_compose(Path::new("deploy/stack.yaml"), FILE));
        assert!(!is_compose(Path::new(".github/workflows/ci.yml"), "name: ci\non: push\njobs:\n  a: {}\n"));
        assert!(!is_compose(Path::new("values.yaml"), "replicas: 2\n"));
    }

    #[test]
    fn the_gutter_runs_all_services_or_one() {
        let found = targets(FILE);
        assert_eq!(found[0], Target { row: 1, service: None });
        assert_eq!(found[1], Target { row: 2, service: Some("web".into()) });
        assert_eq!(found.len(), 5);
        let config = config(Path::new("/p/docker-compose.yml"), "docker-compose.yml", Some("web")).unwrap();
        assert_eq!(
            (config.command.as_str(), config.args.join(" ")),
            ("docker", "compose -f docker-compose.yml up web".into())
        );
        assert_eq!(config.cwd.unwrap().0, Path::new("/p"));
        assert_eq!(config.extras.stop_command.as_deref(), Some("docker compose -f docker-compose.yml down"));
        assert_eq!(title(Some("web")), "Compose Up 'web'");
    }
}
