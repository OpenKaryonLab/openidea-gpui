//! YAML from the syntax tree, for what yaml-language-server does not answer: anchors and
//! aliases (its definition lands on the anchored value, not the name; it has no highlights
//! or usages), the names of a dialect (GitHub Actions and GitLab CI jobs, Docker Compose
//! services, networks, volumes, configs and secrets, OpenAPI components) and its local links
//! (`uses: ./…`, `include: local`, `$ref: common.yaml#/Pet`), and the key path at a position
//! for Copy Reference.

use super::blocking;
use crate::Host;
use ide_core::settings::JsonSchemaMapping;
use ide_core::{DocId, IdeResult, Location, Pos, Range};
use ide_language::{YamlAnchor, YamlDialect, YamlKeyStep, YamlName, YamlNameKind, YamlNames};
use ide_lsp::types::{CompletionItem, CompletionKind, Highlight, HighlightKind, References};
use ide_lsp::{NO_SCHEMA_URL, YamlSchema};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What the syntax tree knows at a position of a YAML document.
enum Found {
    Anchor(YamlAnchor),
    Name(YamlNames, YamlName),
    /// A local link as written, resolved by [`resolve`] once the tree is let go.
    Link(YamlDialect, String),
    Path(PathBuf, Range),
}

/// The dialect of the YAML file at `path`, from its location; Compose also by its content.
fn dialect(path: &Path, text: &str) -> Option<YamlDialect> {
    let path = path.to_string_lossy().replace('\\', "/");
    if !path.ends_with(".yml") && !path.ends_with(".yaml") {
        return None;
    }
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
    if dir.ends_with("/.github/workflows") {
        return Some(YamlDialect::GithubWorkflow);
    }
    let gitlab =
        name.ends_with(".gitlab-ci.yml") || name.ends_with(".gitlab-ci.yaml") || name.starts_with(".gitlab-ci.");
    if gitlab || dir.contains("/.gitlab/ci") {
        return Some(YamlDialect::GitlabCi);
    }
    if ide_lsp::is_named_compose_file(Path::new(&path)) {
        return Some(YamlDialect::Compose);
    }
    // A spec, or a file a spec's `$ref`s point into.
    let spec = text.lines().any(|l| l.starts_with("openapi:") || l.starts_with("swagger:"));
    if spec || text.lines().any(has_ref_key) {
        return Some(YamlDialect::OpenApi);
    }
    ide_lsp::is_compose_content(text).then_some(YamlDialect::Compose)
}

/// Whether `line` holds a `$ref` key: `$ref: …`, `- $ref: …`, `{$ref: …}`, quoted or not; not
/// `$ref:` in a comment or inside another value.
fn has_ref_key(line: &str) -> bool {
    let mut rest = line.trim_start();
    while let Some(item) = rest.strip_prefix('-').filter(|r| r.is_empty() || r.starts_with([' ', '\t'])) {
        rest = item.trim_start();
    }
    let is_key = |s: &str| ["$ref:", "'$ref':", "\"$ref\":"].iter().any(|k| s.starts_with(k));
    if is_key(rest) {
        return true;
    }
    // Flow mappings (`schema: {$ref: …}`): a key follows `{` or `,`.
    let code = rest.split(" #").next().unwrap_or_default();
    code.contains('{') && code.match_indices(['{', ',']).any(|(at, _)| is_key(code[at + 1..].trim_start()))
}

/// The keys whose values name jobs, for completion.
fn job_keys(dialect: YamlDialect) -> &'static [&'static str] {
    match dialect {
        YamlDialect::GithubWorkflow => &["needs"],
        YamlDialect::GitlabCi => &["extends", "needs", "dependencies", "job", "on_stop", "stage"],
        YamlDialect::Compose | YamlDialect::OpenApi => &[],
    }
}

const MAX_LINKED_BYTES: u64 = 4 << 20;

/// The text of the regular file `path` when it is no larger than [`MAX_LINKED_BYTES`]: a link may
/// name a device or a pipe.
fn read_linked(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_LINKED_BYTES {
        return None;
    }
    std::fs::read_to_string(path).ok()
}

/// The text of YAML file `path`: as open in the editor, else as saved.
fn text_of(project: &crate::Project, path: &Path) -> Option<String> {
    match project.documents.by_path(path) {
        Some(doc) => project.documents.text_snapshot(doc).ok().map(|s| s.text.to_string()),
        None => read_linked(path),
    }
}

/// Where a local link of `dialect` in `file` leads, as its tool resolves it: GitHub Actions
/// from the repository root (the folder holding `.github`), a folder by its `action.yml`;
/// GitLab CI from the repository root (the project's `root` outside a repository); an
/// OpenAPI `$ref` from `file`'s folder, then its JSON Pointer within the target.
fn resolve(
    dialect: YamlDialect,
    project: &crate::Project,
    syntax: &ide_language::Syntax,
    file: &Path,
    written: &str,
) -> Option<(PathBuf, Range)> {
    if dialect == YamlDialect::OpenApi {
        let (relative, pointer) = written.split_once('#').unwrap_or((written, ""));
        let (relative, pointer) =
            (ide_language::decode_uri_component(relative), ide_language::decode_uri_component(pointer));
        let target = if relative.is_empty() { file.to_path_buf() } else { file.parent()?.join(relative) };
        let text = text_of(project, &target)?;
        let yaml = ide_core::LanguageId::new("yaml");
        let range = syntax.with_parsed(&yaml, &text, &|| false, |t| t.yaml_pointer(&pointer)).ok()??;
        return Some((target, range));
    }
    Some((local_target(dialect, &project.root, file, written)?, Range::default()))
}

/// The file a repository-local link of a CI file leads to: a GitHub Actions `uses: ./…` from
/// the repository root (the folder holding `.github`), a folder by its `action.yml`; a GitLab
/// CI `include: local` from the repository root (`root` outside a repository), with or without
/// a leading `/`. None for a target outside the repository, links followed.
fn local_target(dialect: YamlDialect, root: &Path, file: &Path, written: &str) -> Option<PathBuf> {
    let (repository, target) = match dialect {
        YamlDialect::GithubWorkflow => {
            let repository = file.parent()?.parent()?.parent()?;
            let target = repository.join(written.trim_start_matches("./"));
            let target = if target.is_file() {
                target
            } else {
                ["action.yml", "action.yaml"].into_iter().map(|f| target.join(f)).find(|f| f.is_file())?
            };
            (repository, target)
        }
        YamlDialect::GitlabCi => {
            let repository = file.ancestors().skip(1).find(|d| d.join(".git").exists()).unwrap_or(root);
            (repository, repository.join(written.trim_start_matches('/')))
        }
        YamlDialect::Compose | YamlDialect::OpenApi => return None,
    };
    let inside = dunce::canonicalize(&target).ok()?.starts_with(dunce::canonicalize(repository).ok()?);
    (inside && target.is_file()).then_some(target)
}

/// `links`: also resolve a local link, which reads its target.
async fn found_at(host: &Host, window: &str, doc: DocId, pos: Pos, links: bool) -> Option<(PathBuf, Found)> {
    let project = host.project(window).ok()?;
    let syntax = host.syntax();
    blocking(move || {
        let snap = project.documents.text_snapshot(doc)?;
        if snap.large || snap.language.as_str() != "yaml" {
            return Ok(None);
        }
        let path = project.documents.identity(doc)?.0;
        let dialect = dialect(&path, &snap.text);
        let found = project
            .syntax
            .with_parsed(doc, &snap.language, snap.version, &snap.text, &|| false, |t| {
                if let Some(anchor) = t.yaml_anchor_at(pos) {
                    return Some(Found::Anchor(anchor));
                }
                let names = t.yaml_names(dialect?);
                if let Some(name) = names.at(pos).cloned() {
                    return Some(Found::Name(names, name));
                }
                Some(Found::Link(dialect?, names.path_at(pos)?.to_owned()))
            })
            .ok()
            .flatten();
        let found = match found {
            Some(Found::Link(dialect, written)) if links => {
                resolve(dialect, &project, &syntax, &path, &written).map(|(target, range)| Found::Path(target, range))
            }
            found => found,
        };
        Ok(found.map(|found| (path, found)))
    })
    .await
    .ok()
    .flatten()
}

pub(crate) async fn definition(host: &Host, window: &str, doc: DocId, pos: Pos) -> Option<Vec<Location>> {
    let (path, found) = found_at(host, window, doc, pos, true).await?;
    Some(match found {
        Found::Anchor(anchor) => vec![Location::file(path, anchor.definition)],
        Found::Name(names, name) => {
            let here: Vec<Location> =
                names.declarations_of(&name).map(|d| Location::file(path.clone(), d.range)).collect();
            if here.is_empty() && name.kind == YamlNameKind::Job && dialect(&path, "") == Some(YamlDialect::GitlabCi) {
                return Some(included_declarations(host, window, path, names.paths, name.name).await);
            }
            here
        }
        Found::Path(target, range) => vec![Location::file(target, range)],
        Found::Link(..) => return None,
    })
}

/// The declarations of job `name` in the files GitLab CI file `file` includes.
async fn included_declarations(
    host: &Host,
    window: &str,
    file: PathBuf,
    paths: Vec<(String, Range)>,
    name: String,
) -> Vec<Location> {
    let Ok(project) = host.project(window) else { return Vec::new() };
    let syntax = host.syntax();
    blocking(move || {
        let jobs = included_jobs(&project, &syntax, &file, &paths);
        Ok(jobs.into_iter().filter(|(_, j)| j.name == name).map(|(f, j)| Location::file(f, j.range)).collect())
    })
    .await
    .unwrap_or_default()
}

pub(crate) async fn highlights(host: &Host, window: &str, doc: DocId, pos: Pos) -> Option<Vec<Highlight>> {
    let (definitions, uses) = match found_at(host, window, doc, pos, false).await?.1 {
        Found::Anchor(anchor) => (vec![anchor.definition], anchor.aliases),
        Found::Name(names, name) => (
            names.declarations_of(&name).map(|d| d.range).collect(),
            names.references_of(&name).map(|r| r.range).collect(),
        ),
        Found::Path(..) | Found::Link(..) => return None,
    };
    let written = definitions.into_iter().map(|range| Highlight { range, kind: HighlightKind::Write });
    Some(written.chain(uses.into_iter().map(|range| Highlight { range, kind: HighlightKind::Read })).collect())
}

pub(crate) async fn references(
    host: &Host,
    window: &str,
    doc: DocId,
    pos: Pos,
    include_declaration: bool,
    project_wide: bool,
) -> Option<References> {
    let (path, found) = found_at(host, window, doc, pos, false).await?;
    let mut elsewhere = Vec::new();
    let (definitions, uses): (Vec<Range>, Vec<Range>) = match found {
        Found::Anchor(anchor) => (vec![anchor.definition], anchor.aliases),
        Found::Name(names, name) => {
            if project_wide && name.kind == YamlNameKind::Component {
                elsewhere = incoming_refs(host, window, path.clone(), name.name.clone()).await;
            }
            (
                names.declarations_of(&name).map(|d| d.range).collect(),
                names.references_of(&name).map(|r| r.range).collect(),
            )
        }
        Found::Path(..) | Found::Link(..) => return None,
    };
    let definitions = definitions.into_iter().filter(|_| include_declaration);
    let mut locations: Vec<Location> = definitions.chain(uses).map(|r| Location::file(path.clone(), r)).collect();
    locations.extend(elsewhere);
    Some(References { locations, ..Default::default() })
}

/// The `$ref`s of `text`, the YAML file `file`, to component `pointer` of the file `target`.
fn refs_to(syntax: &ide_language::Syntax, file: &Path, text: &str, target: &Path, pointer: &str) -> Vec<Range> {
    let yaml = ide_core::LanguageId::new("yaml");
    let names = syntax.with_parsed(&yaml, text, &|| false, |t| t.yaml_names(YamlDialect::OpenApi)).unwrap_or_default();
    let same = |a: &Path, b: &Path| {
        a == b || dunce::canonicalize(a).ok().zip(dunce::canonicalize(b).ok()).is_some_and(|(a, b)| a == b)
    };
    names
        .paths
        .into_iter()
        .filter(|(written, _)| {
            let Some((relative, to)) = written.split_once('#') else { return false };
            let relative = ide_language::decode_uri_component(relative);
            ide_language::decode_uri_component(to) == pointer
                && !relative.is_empty()
                && file.parent().is_some_and(|d| same(&d.join(&relative), target))
        })
        .map(|(_, range)| range)
        .collect()
}

/// The `$ref`s in the project's other YAML files to component `pointer` of the file `target`.
async fn incoming_refs(host: &Host, window: &str, target: PathBuf, pointer: String) -> Vec<Location> {
    let Ok(project) = host.project(window) else { return Vec::new() };
    let syntax = host.syntax();
    blocking(move || {
        let found = std::sync::Mutex::new(Vec::new());
        ide_vfs::walk_files(&project.root, &project.search_excludes_in(&project.root), |file| {
            let yaml = file.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e, "yaml" | "yml"));
            if !yaml || file == target {
                return;
            }
            let Some(text) = text_of(&project, file).filter(|t| t.contains("$ref")) else { return };
            let ranges = refs_to(&syntax, file, &text, &target, &pointer);
            if let Ok(mut found) = found.lock() {
                found.extend(ranges.into_iter().map(|r| Location::file(file.to_path_buf(), r)));
            }
        });
        let mut found = found.into_inner().unwrap_or_default();
        found.sort_by(|a, b| (&a.path, a.range.start).cmp(&(&b.path, b.range.start)));
        Ok(found)
    })
    .await
    .unwrap_or_default()
}

/// Job names where a value names jobs (`needs`; GitLab CI's `extends`, `dependencies` and
/// `!reference [`): the jobs other than the one holding `pos` and the ones already in the list
/// being edited; a GitLab CI file's also from its local includes. GitLab's hidden jobs (`.rust`)
/// only where a template goes: `extends` and `!reference`.
pub(crate) async fn completion(host: &Host, window: &str, doc: DocId, pos: Pos) -> Vec<CompletionItem> {
    let Ok(project) = host.project(window) else { return Vec::new() };
    let syntax = host.syntax();
    blocking(move || {
        let snap = project.documents.text_snapshot(doc)?;
        let path = project.documents.identity(doc)?.0;
        let Some(dialect) = dialect(&path, &snap.text).filter(|_| !snap.large && snap.language.as_str() == "yaml")
        else {
            return Ok(Vec::new());
        };
        if dialect == YamlDialect::Compose {
            return Ok(compose_completion(&syntax, &snap.language, &snap.text, pos));
        }
        let included = || {
            let names = syntax
                .with_parsed(&snap.language, &snap.text, &|| false, |t| t.yaml_names(dialect))
                .unwrap_or_default();
            included_jobs(&project, &syntax, &path, &names.paths)
                .into_iter()
                .map(|(_, job)| job.name)
                .collect::<Vec<_>>()
        };
        let included = if dialect == YamlDialect::GitlabCi { included() } else { Vec::new() };
        Ok(job_completion(&syntax, &snap.language, &snap.text, pos, dialect, &included))
    })
    .await
    .unwrap_or_default()
}

/// [`completion`] in `text`, with `included`: the jobs of the files it includes.
fn job_completion(
    syntax: &ide_language::Syntax,
    language: &ide_core::LanguageId,
    text: &str,
    pos: Pos,
    dialect: YamlDialect,
    included: &[String],
) -> Vec<CompletionItem> {
    let Some(entry) = entry_word(text, pos, job_keys(dialect)) else { return Vec::new() };
    let templates = dialect == YamlDialect::GithubWorkflow || matches!(entry.key, "extends" | "!reference");
    // The line being typed (`needs: [build, `) can break the tree around it: index the
    // jobs without it.
    let without: String = text
        .split('\n')
        .enumerate()
        .map(|(n, l)| if n == pos.line as usize { "" } else { l })
        .collect::<Vec<_>>()
        .join("\n");
    let names = syntax.with_parsed(language, &without, &|| false, |t| t.yaml_names(dialect)).unwrap_or_default();
    if entry.key == "stage" {
        return stage_items(&names, &entry);
    }
    let jobs: Vec<&YamlName> = names.declarations.iter().filter(|d| d.kind == YamlNameKind::Job).collect();
    let own = jobs.iter().rposition(|j| j.range.start.line <= pos.line);
    let mut seen = std::collections::HashSet::new();
    let local = jobs.iter().enumerate().filter(|(i, _)| Some(*i) != own).map(|(_, j)| j.name.as_str());
    let own = own.map(|i| jobs[i].name.as_str());
    local
        .chain(included.iter().map(String::as_str).filter(|j| Some(*j) != own))
        .filter(|j| templates || !j.starts_with('.'))
        .filter(|j| !entry.listed.iter().any(|l| l == *j) && seen.insert(*j))
        .map(|j| {
            let mut item = name_item(j, YamlNameKind::Job, entry.word.range);
            item.insert_text = yaml_scalar(j, entry.context);
            item.filter_text = (item.insert_text != j).then(|| j.to_owned());
            item
        })
        .collect()
}

/// The stages a job can be in: the ones the file lists, else GitLab's own, and the two every pipeline has.
fn stage_items(names: &YamlNames, entry: &Entry<'_>) -> Vec<CompletionItem> {
    let mut stages: Vec<&str> =
        names.declarations.iter().filter(|d| d.kind == YamlNameKind::Stage).map(|d| d.name.as_str()).collect();
    if stages.is_empty() {
        stages = vec!["build", "test", "deploy"];
    }
    let item = |stage: &str| {
        let mut item = name_item(stage, YamlNameKind::Stage, entry.word.range);
        item.insert_text = yaml_scalar(stage, entry.context);
        item.filter_text = (item.insert_text != stage).then(|| stage.to_owned());
        item
    };
    std::iter::once(".pre").chain(stages).chain([".post"]).map(item).collect()
}

/// Where a completed value goes, for how it must be written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScalarContext {
    /// A block value or item: `needs: x`, `- x`.
    Block,
    /// An entry of a flow sequence: `[a, x`.
    Flow,
    /// After an opening quote the user typed.
    Quoted(char),
}

/// `value` written as a YAML string scalar where `context` puts it: plain when YAML reads it back
/// as that same string, else single-quoted; inside quotes, escaped for them.
fn yaml_scalar(value: &str, context: ScalarContext) -> String {
    match context {
        ScalarContext::Quoted('\'') => return value.replace('\'', "''"),
        ScalarContext::Quoted(_) => {
            let json = serde_json::Value::String(value.to_owned()).to_string();
            return json[1..json.len() - 1].to_owned();
        }
        ScalarContext::Block | ScalarContext::Flow => {}
    }
    let flow = context == ScalarContext::Flow;
    let reserved = ["true", "false", "yes", "no", "on", "off", "null", "~", "y", "n"];
    let plain = !value.is_empty()
        && !value.starts_with([
            '-', '?', ':', ',', '[', ']', '{', '}', '#', '&', '*', '!', '|', '>', '\'', '"', '%', '@', '`', ' ',
        ])
        && !value.ends_with([' ', ':'])
        && !value.contains(": ")
        && !value.contains(" #")
        && !(flow && value.contains([',', '[', ']', '{', '}']))
        && !reserved.contains(&value.to_ascii_lowercase().as_str())
        && value.parse::<f64>().is_err()
        && !value.contains(['\n', '\t']);
    if plain { value.to_owned() } else { format!("'{}'", value.replace('\'', "''")) }
}

/// The word being typed in a list of job names, see [`entry_word`].
struct Entry<'k> {
    word: YamlName,
    /// The other entries of the list being edited.
    listed: Vec<String>,
    key: &'k str,
    context: ScalarContext,
}

/// The word being typed at `pos` when it is an entry of one of `keys`: after `key:`, inside
/// `key: [a, `, or on a `- ` item of a block list under `key:`; also the first entry of
/// `!reference [`. Its range ends at `pos`; with it, the other entries of its list and the key.
fn entry_word<'k>(text: &str, pos: Pos, keys: &[&'k str]) -> Option<Entry<'k>> {
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let line = *lines.get(pos.line as usize)?;
    let at = byte_of(line, pos.col)?;
    let head = &line[..at];
    let word =
        head.len() - head.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '/')).len();
    let mut before = &head[..at - word];
    let range = Range::new(Pos::new(pos.line, pos.col - utf16(&head[at - word..])), pos);
    let word = YamlName { kind: ide_language::YamlNameKind::Job, name: head[at - word..].to_owned(), range };
    let quote = before.chars().next_back().filter(|c| matches!(c, '\'' | '"'));
    if quote.is_some() {
        before = &before[..before.len() - 1];
    }
    let context = |flow: bool| match quote {
        Some(q) => ScalarContext::Quoted(q),
        None if flow => ScalarContext::Flow,
        None => ScalarContext::Block,
    };
    let indent = |l: &str| l.len() - l.trim_start().len();
    let trimmed = before.trim_start();
    // `- job: build` in a `needs` list.
    let trimmed = trimmed.strip_prefix("- ").map(str::trim_start).filter(|t| t.starts_with("job:")).unwrap_or(trimmed);
    if keys.contains(&"extends") && trimmed.trim_end().ends_with("!reference [") {
        return Some(Entry { word, listed: Vec::new(), key: "!reference", context: context(true) });
    }
    let key = |line: &str| keys.iter().copied().find(|k| line.strip_prefix(k).is_some_and(|r| r.starts_with(':')));
    let unquote = |e: &str| e.trim().trim_matches(['"', '\'']).to_owned();
    if let Some(found) = key(trimmed) {
        let rest = trimmed[found.len() + 1..].trim_start();
        if rest.is_empty() {
            return Some(Entry { word, listed: Vec::new(), key: found, context: context(false) });
        }
        let entries = rest.strip_prefix('[')?.trim_end();
        if !entries.is_empty() && !entries.ends_with(',') {
            return None;
        }
        let mut listed: Vec<String> = entries.split(',').map(unquote).filter(|e| !e.is_empty()).collect();
        let after = line[at..].split(']').next().unwrap_or_default();
        listed.extend(after.split(',').skip(1).map(unquote).filter(|e| !e.is_empty()));
        return Some(Entry { word, listed, key: found, context: context(true) });
    }
    if trimmed.trim_end() != "-" {
        return None;
    }
    // Up past the list's other items, blank lines and comments to the key that holds it.
    let item = indent(line);
    let is_item = |l: &str| l.trim_start().starts_with('-') && indent(l) == item;
    let skipped = |l: &str| {
        let content = l.trim_start();
        content.is_empty() || content.starts_with('#')
    };
    for (n, above) in lines[..pos.line as usize].iter().enumerate().rev() {
        let content = above.trim_start();
        if skipped(above) || is_item(above) {
            continue;
        }
        let found = key(content).filter(|k| content.trim_end().len() == k.len() + 1)?;
        if indent(above) > item {
            return None;
        }
        // The list's other items, above and below the one being typed.
        let mut listed = Vec::new();
        for (m, other) in lines.iter().enumerate().skip(n + 1) {
            if m == pos.line as usize || skipped(other) {
                continue;
            }
            if !is_item(other) {
                if indent(other) > item {
                    continue;
                }
                break;
            }
            let value = other.trim_start()[1..].trim();
            let value = value.strip_prefix("job:").unwrap_or(value).split(" #").next().unwrap_or_default();
            listed.push(unquote(value));
        }
        return Some(Entry { word, listed, key: found, context: context(false) });
    }
    None
}

/// The jobs declared in the files `paths` (a GitLab CI file's `include: local` paths) include,
/// and in the files those include in turn, each file read once.
fn included_jobs(
    project: &crate::Project,
    syntax: &ide_language::Syntax,
    file: &Path,
    paths: &[(String, Range)],
) -> Vec<(PathBuf, YamlName)> {
    const MAX_FILES: usize = 64;
    let yaml = ide_core::LanguageId::new("yaml");
    let mut seen = std::collections::HashSet::from([dunce::canonicalize(file).unwrap_or_else(|_| file.to_owned())]);
    let mut queue: std::collections::VecDeque<PathBuf> = paths
        .iter()
        .filter_map(|(written, _)| local_target(YamlDialect::GitlabCi, &project.root, file, written))
        .collect();
    let mut jobs = Vec::new();
    while let Some(target) = queue.pop_front() {
        let canonical = dunce::canonicalize(&target).unwrap_or_else(|_| target.clone());
        if seen.len() >= MAX_FILES || !seen.insert(canonical) {
            continue;
        }
        let Some(text) = text_of(project, &target) else { continue };
        let names =
            syntax.with_parsed(&yaml, &text, &|| false, |t| t.yaml_names(YamlDialect::GitlabCi)).unwrap_or_default();
        queue.extend(
            names.paths.iter().filter_map(|(w, _)| local_target(YamlDialect::GitlabCi, &project.root, &target, w)),
        );
        let declared = names.declarations.into_iter().filter(|d| d.kind == YamlNameKind::Job);
        jobs.extend(declared.map(|d| (target.clone(), d)));
    }
    jobs
}

/// Compose names where a service setting names them: a `depends_on`, `links`,
/// `volumes_from`, `networks`, `volumes`, `configs` or `secrets` entry, `extends.service`
/// and a `source:` of the last three. A service is not offered to itself.
fn compose_completion(
    syntax: &ide_language::Syntax,
    language: &ide_core::LanguageId,
    text: &str,
    pos: Pos,
) -> Vec<CompletionItem> {
    let Some(line) = text.split('\n').nth(pos.line as usize) else { return Vec::new() };
    let Some(at) = byte_of(line, pos.col) else { return Vec::new() };
    let head = &line[..at];
    let word = head.len() - head.trim_end_matches(|c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.')).len();
    let start = Pos::new(pos.line, pos.col - utf16(&head[at - word..]));
    // An empty entry gets a stand-in value, an unclosed `[` its bracket, so the tree has the entry.
    let unclosed = head.matches('[').count() > head.matches(']').count() && !line[at..].contains(']');
    let stand_in = format!("{}{}", if word == 0 { "x" } else { "" }, if unclosed { "]" } else { "" });
    let offset = text.split('\n').take(pos.line as usize).map(|l| l.len() + 1).sum::<usize>() + at;
    let text = format!("{}{stand_in}{}", &text[..offset], &text[offset..]);
    let (steps, names) = syntax
        .with_parsed(language, &text, &|| false, |t| (t.yaml_key_steps(start), t.yaml_names(YamlDialect::Compose)))
        .unwrap_or_default();
    let Some(steps) = steps else { return Vec::new() };
    let keys: Vec<Option<&str>> = steps.iter().map(YamlKeyStep::key).collect();
    // The long forms name a service or network by a key: `depends_on: {db: {condition: …}}`.
    let at_key = word > 0 && line[at..].trim_end_matches('\r').starts_with(':');
    let (service, kind) = match keys.as_slice() {
        [Some("services"), Some(service), Some(setting), None] if *setting != "extends" => {
            (*service, YamlNameKind::of_compose_setting(setting))
        }
        [Some("services"), Some(service), Some(setting @ ("depends_on" | "networks")), Some(_)] if at_key => {
            (*service, YamlNameKind::of_compose_setting(setting))
        }
        [Some("services"), Some(service), Some("extends"), Some("service")] => (*service, Some(YamlNameKind::Service)),
        [
            Some("services"),
            Some(service),
            Some(setting @ ("volumes" | "configs" | "secrets")),
            None,
            Some("source"),
        ] => (*service, YamlNameKind::of_compose_setting(setting)),
        _ => return Vec::new(),
    };
    let Some(kind) = kind else { return Vec::new() };
    let mut seen = std::collections::HashSet::new();
    names
        .declarations
        .iter()
        .filter(|d| d.kind == kind && !(kind == YamlNameKind::Service && d.name == service))
        .filter(|d| seen.insert(d.name.clone()))
        .map(|d| name_item(&d.name, kind, Range::new(start, pos)))
        .collect()
}

fn name_item(id: &str, kind: YamlNameKind, replace: Range) -> CompletionItem {
    CompletionItem {
        label: id.to_owned(),
        label_detail: None,
        label_description: Some(kind.label().into()),
        detail: None,
        kind: Some(CompletionKind::Reference),
        documentation: None,
        sort_text: None,
        filter_text: None,
        preselect: false,
        deprecated: false,
        insert_text: id.to_owned(),
        is_snippet: false,
        replace_range: Some(replace),
        replace_range_tab: None,
        additional_edits: Vec::new(),
        commit_characters: Vec::new(),
        command: None,
        data: None,
        server: super::lsp::PLUGIN_SERVER,
        distance: None,
    }
}

#[cfg(test)]
pub(crate) fn tests_item(id: &str) -> CompletionItem {
    name_item(id, YamlNameKind::Job, Range::default())
}

fn utf16(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// UTF-16 column → byte offset within one line.
fn byte_of(line: &str, col: u32) -> Option<usize> {
    let mut units = 0;
    for (byte, c) in line.char_indices() {
        if units == col {
            return Some(byte);
        }
        units += c.len_utf16() as u32;
    }
    (units == col).then_some(line.len())
}

/// The key path at `pos` in `text`, the editor's text of YAML document `doc`
/// (`jobs.build.steps[0].uses`); none in other languages and outside any key. An edit the
/// host has not received yet is read from `text`; else the document's tree is reused.
pub fn key_path(host: &Host, window: &str, doc: DocId, text: &str, pos: Pos) -> IdeResult<Option<String>> {
    let project = host.project(window)?;
    let snap = project.documents.text_snapshot(doc)?;
    if snap.large || snap.language.as_str() != "yaml" {
        return Ok(None);
    }
    let path = if snap.text == text {
        project.syntax.with_parsed(doc, &snap.language, snap.version, &snap.text, &|| false, |t| t.yaml_key_path(pos))
    } else {
        host.syntax().with_parsed(&snap.language, text, &|| false, |t| t.yaml_key_path(pos))
    };
    Ok(path.ok().flatten())
}

/// The schemas yaml-language-server validates the document with (`all`: every schema it knows,
/// the document's first); `None` when the server does not serve it or is not running yet.
pub async fn schemas(host: &Host, window: &str, doc: DocId, all: bool) -> IdeResult<Option<Vec<YamlSchema>>> {
    let project = host.project(window)?;
    project.lsp.yaml_schemas(doc, all).await
}

/// A schema picked for one file in the status bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SchemaChoice {
    /// What the file's name and content give (SchemaStore, Settings › JSON Schema Mappings).
    Automatic,
    /// Validated against nothing.
    NoSchema,
    Schema {
        name: String,
        uri: String,
    },
}

/// The workspace project holding `path`, else the window's project folder: the servers read the
/// settings of that project for the file.
fn owner(root: &Path, path: &Path) -> PathBuf {
    let members = ide_workspace::workspace::Workspace::load(root).ok().flatten().map(|w| w.projects);
    let member = members.into_iter().flatten().filter(|p| path.starts_with(p)).max_by_key(|p| p.components().count());
    member.unwrap_or_else(|| root.to_path_buf())
}

/// A picker choice belongs to the file. Ordinary mappings (including legacy exact matches) are automatic.
pub fn chosen_schema(host: &Host, window: &str, path: &Path) -> Option<String> {
    let project = host.project(window).ok()?;
    let owner = owner(&project.root, path);
    let rel = project_relative(&owner, path)?;
    let member;
    let store = if owner == project.root {
        &project.settings
    } else {
        member = project.settings.for_project(&owner);
        &member
    };
    store.layer(ide_workspace::SettingsScope::Project).files.schema_overrides.remove(&rel)
}

const OVERRIDES: &str = "files.schemaOverrides";

/// Store only the choice in the project. Writing `jsonSchemas` here would replace the entire inherited array.
pub fn choose_schema(host: &Arc<Host>, window: &str, path: &Path, choice: SchemaChoice) -> IdeResult<()> {
    let project = host.project(window)?;
    let owner = owner(&project.root, path);
    let rel =
        project_relative(&owner, path).ok_or_else(|| ide_core::IdeError::invalid("The file is outside the project"))?;
    let value = match choice {
        SchemaChoice::Automatic => serde_json::Value::Null,
        SchemaChoice::NoSchema => serde_json::Value::String(NO_SCHEMA_URL.into()),
        SchemaChoice::Schema { uri, .. } => serde_json::Value::String(uri),
    };
    let store = project.settings.for_project(&owner);
    if value.is_null() {
        clear_legacy_choice(&store, &rel)?;
    }
    store.set_map_entry(ide_workspace::SettingsScope::Project, OVERRIDES, &rel, value)?;
    for open in host.projects().into_iter().filter(|p| p.root == owner || Arc::ptr_eq(p, &project)) {
        if open.root == owner {
            open.settings.reload();
        }
        let lsp = open.lsp.clone();
        host.runtime.spawn(async move { lsp.reconfigure().await });
    }
    host.window_sink(window).emit(ide_core::IdeEvent::SettingsChanged { key: OVERRIDES.into() });
    Ok(())
}

/// Older versions saved a choice as a project mapping that names exactly this file. Automatic takes
/// the file out of the project's own mappings, and the key out once none are left, so inherited
/// mappings apply again.
fn clear_legacy_choice(store: &ide_workspace::SettingsStore, rel: &str) -> IdeResult<()> {
    let own = store.layer(ide_workspace::SettingsScope::Project).json_schemas;
    let exact = literal_glob(rel);
    if !own.iter().any(|m| m.files.iter().any(|f| f.trim() == exact)) {
        return Ok(());
    }
    let kept = with_choice(own, &exact, &SchemaChoice::Automatic);
    let value = if kept.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::to_value(kept).map_err(|e| ide_core::IdeError::internal(e.to_string()))?
    };
    store.set(ide_workspace::SettingsScope::Project, "jsonSchemas", value).map(drop)
}

fn project_relative(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    if !is_relative_file(rel) {
        return None;
    }
    Some(rel.to_str()?.replace('\\', "/"))
}

fn is_relative_file(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Only server file patterns need escaping. The picker stores literal paths.
fn literal_glob(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '(' | ')' | '!' | '+' | '@' | '|') {
            out.extend(['[', c, ']']);
        } else {
            out.push(c);
        }
    }
    out
}

/// Build the YAML server's mappings from the effective array and the per-file choices. Other matching
/// schemas must exclude that file, as yaml-language-server otherwise applies all of them.
pub(crate) fn apply_overrides(settings: &mut ide_core::settings::Settings) {
    for (path, uri) in &settings.files.schema_overrides {
        if uri.trim().is_empty() || !is_relative_file(Path::new(path)) {
            continue;
        }
        let rel = literal_glob(path);
        let choice = SchemaChoice::Schema { name: String::new(), uri: uri.clone() };
        settings.json_schemas = with_choice(std::mem::take(&mut settings.json_schemas), &rel, &choice);
        let exclude = format!("!{rel}");
        for mapping in &mut settings.json_schemas {
            if mapping.schema.trim() != uri && !mapping.files.contains(&exclude) {
                mapping.files.push(exclude.clone());
            }
        }
    }
}

/// `mappings` with `rel` taken out of each (a mapping left without files goes) and put in the
/// mapping of the chosen schema.
fn with_choice(mappings: Vec<JsonSchemaMapping>, rel: &str, choice: &SchemaChoice) -> Vec<JsonSchemaMapping> {
    let mut out: Vec<JsonSchemaMapping> = mappings
        .into_iter()
        .filter_map(|mut m| {
            let before = m.files.len();
            m.files.retain(|f| f.trim() != rel);
            let emptied =
                m.files.len() < before && m.files.iter().all(|f| f.trim().is_empty() || f.trim().starts_with('!'));
            (!emptied).then_some(m)
        })
        .collect();
    let (name, uri) = match choice {
        SchemaChoice::Automatic => return out,
        SchemaChoice::NoSchema => ("No JSON Schema".to_owned(), NO_SCHEMA_URL.to_owned()),
        SchemaChoice::Schema { name, uri } => (name.clone(), uri.clone()),
    };
    match out.iter_mut().find(|m| m.schema.trim() == uri) {
        Some(m) => {
            m.files.retain(|f| f.trim().strip_prefix('!') != Some(rel));
            m.files.push(rel.to_owned());
        }
        None => out.push(JsonSchemaMapping { name, schema: uri, files: vec![rel.to_owned()] }),
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        ScalarContext, SchemaChoice, apply_overrides, compose_completion, dialect, entry_word, has_ref_key,
        job_completion, literal_glob, local_target, owner, read_linked, refs_to, with_choice, yaml_scalar,
    };
    use ide_core::settings::JsonSchemaMapping;
    use ide_core::{Pos, Range};
    use ide_language::YamlDialect;
    use std::path::Path;

    #[test]
    fn workflows_by_their_folder() {
        assert_eq!(dialect(Path::new("/r/.github/workflows/ci.yml"), ""), Some(YamlDialect::GithubWorkflow));
        assert_eq!(dialect(Path::new("/r/.github/workflows/ci.yaml"), ""), Some(YamlDialect::GithubWorkflow));
        assert_eq!(dialect(Path::new("/r/.github/actions/publish/action.yml"), ""), None);
        assert_eq!(dialect(Path::new("/r/.github/workflows/sub/ci.yml"), ""), None);
        assert_eq!(dialect(Path::new("/r/ci.yml"), ""), None);
        assert_eq!(dialect(Path::new("/r/.gitlab-ci.yml"), ""), Some(YamlDialect::GitlabCi));
        assert_eq!(dialect(Path::new("/r/deploy.gitlab-ci.yml"), ""), Some(YamlDialect::GitlabCi));
        assert_eq!(dialect(Path::new("/r/.gitlab/ci/lint.yml"), ""), Some(YamlDialect::GitlabCi));
        assert_eq!(dialect(Path::new("/r/.gitlab/issue_templates/bug.md"), ""), None);
        assert_eq!(dialect(Path::new("/r/docker-compose.yml"), ""), Some(YamlDialect::Compose));
        let stack = "services:\n  db:\n    image: postgres\n";
        assert_eq!(dialect(Path::new("/r/stack.yml"), stack), Some(YamlDialect::Compose));
        assert_eq!(dialect(Path::new("/r/pets.yaml"), "openapi: 3.1.0\n"), Some(YamlDialect::OpenApi));
        let fragment = "Pet:\n  properties:\n    owner:\n      $ref: '#/Owner'\n";
        assert_eq!(dialect(Path::new("/r/common.yaml"), fragment), Some(YamlDialect::OpenApi));
    }

    #[test]
    fn a_ref_elsewhere_than_a_key_does_not_make_an_openapi_file() {
        let compose = "# $ref: see the API spec\nservices:\n  db:\n    image: postgres\n";
        assert_eq!(dialect(Path::new("/r/docker-compose.yml"), compose), Some(YamlDialect::Compose));
        assert_eq!(dialect(Path::new("/r/stack.yml"), compose), Some(YamlDialect::Compose));
        assert_eq!(dialect(Path::new("/r/notes.yaml"), "text: use $ref: x\n"), None);
        for line in ["$ref: a.yaml", "  - $ref: '#/A'", "\"$ref\": x", "schema: {$ref: \"#/A\"}", "x: {a: 1, $ref: b}"]
        {
            assert!(has_ref_key(line), "{line}");
        }
        for line in ["# $ref: x", "  description: see $ref: here", "a: b # {$ref: x}"] {
            assert!(!has_ref_key(line), "{line}");
        }
    }

    #[test]
    fn local_links_stay_in_the_repository() {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let (app, shared) = (base.join("app"), base.join("shared"));
        std::fs::create_dir_all(app.join(".git")).unwrap();
        std::fs::create_dir_all(app.join(".github/workflows")).unwrap();
        std::fs::create_dir_all(app.join("ci")).unwrap();
        std::fs::create_dir_all(shared.join("action")).unwrap();
        std::fs::write(shared.join("ci.yml"), "a: 1\n").unwrap();
        std::fs::write(shared.join("action/action.yml"), "name: x\n").unwrap();
        std::fs::write(app.join("ci/lint.yml"), "a: 1\n").unwrap();
        let gitlab = app.join(".gitlab-ci.yml");
        let gl = |w: &str| local_target(YamlDialect::GitlabCi, &app, &gitlab, w);
        assert_eq!(gl("/ci/lint.yml"), Some(app.join("ci/lint.yml")));
        assert_eq!(gl("../shared/ci.yml"), None);
        let workflow = app.join(".github/workflows/ci.yml");
        let gh = |w: &str| local_target(YamlDialect::GithubWorkflow, &app, &workflow, w);
        assert_eq!(gh("./../shared/action"), None);
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(shared.join("ci.yml"), app.join("ci/linked.yml")).unwrap();
            assert_eq!(gl("/ci/linked.yml"), None, "a link out of the repository");
        }
    }

    #[test]
    fn a_job_name_is_written_as_the_string_it_is() {
        assert_eq!(yaml_scalar("build", ScalarContext::Block), "build");
        assert_eq!(yaml_scalar("build: linux", ScalarContext::Block), "'build: linux'");
        assert_eq!(yaml_scalar("a,b", ScalarContext::Block), "a,b");
        assert_eq!(yaml_scalar("a,b", ScalarContext::Flow), "'a,b'");
        assert_eq!(yaml_scalar("true", ScalarContext::Flow), "'true'");
        assert_eq!(yaml_scalar("1.0", ScalarContext::Block), "'1.0'");
        assert_eq!(yaml_scalar("it's", ScalarContext::Block), "it's");
        assert_eq!(yaml_scalar("#it's", ScalarContext::Block), "'#it''s'");
        assert_eq!(yaml_scalar("it's", ScalarContext::Quoted('\'')), "it''s");
        assert_eq!(yaml_scalar("say \"hi\"", ScalarContext::Quoted('"')), "say \\\"hi\\\"");
    }

    #[test]
    fn job_completion_leaves_out_only_the_entries_of_its_own_list() {
        let syntax = ide_language::Syntax::new();
        let yaml = ide_core::LanguageId::new("yaml");
        let text = "build:\n  script: [make]\n'build: linux':\n  script: [make]\ntest:\n  needs: [build]\n  script:\n    - !reference [\n";
        let offered = |text: &str, line: u32, col: u32| {
            let items = job_completion(&syntax, &yaml, text, Pos::new(line, col), YamlDialect::GitlabCi, &[]);
            items.into_iter().map(|i| (i.label, i.insert_text)).collect::<Vec<_>>()
        };
        let labels = |items: Vec<(String, String)>| items.into_iter().map(|(l, _)| l).collect::<Vec<_>>();
        assert_eq!(labels(offered(text, 7, 18)), ["build", "build: linux"], "`needs` lists build, not `!reference`");
        let block =
            "build:\n  script: [make]\n'build: linux':\n  script: [make]\ntest:\n  needs:\n    - build\n    - \n";
        assert_eq!(offered(block, 7, 6), [("build: linux".to_owned(), "'build: linux'".to_owned())]);
        let below = "a:\n  script: [x]\nb:\n  script: [x]\nc:\n  script: [x]\ntest:\n  needs:\n    - \n    - b\n";
        assert_eq!(labels(offered(below, 8, 6)), ["a", "c"], "an item below the one being typed");
        let flow = "a:\n  script: [x]\nb:\n  script: [x]\ntest:\n  needs: [, b]\n";
        assert_eq!(labels(offered(flow, 5, 10)), ["a"]);
        let included = ["lint".to_owned(), "test".to_owned()];
        let items = job_completion(&syntax, &yaml, flow, Pos::new(5, 10), YamlDialect::GitlabCi, &included);
        let names: Vec<_> = items.into_iter().map(|i| i.label).collect();
        assert_eq!(names, ["a", "lint"], "an included job, not the job itself");
    }

    #[test]
    fn stages_and_the_jobs_other_gitlab_keys_name_complete() {
        let syntax = ide_language::Syntax::new();
        let yaml = ide_core::LanguageId::new("yaml");
        let offered = |text: &str, line: u32, col: u32| {
            let items = job_completion(&syntax, &yaml, text, Pos::new(line, col), YamlDialect::GitlabCi, &[]);
            items.into_iter().map(|i| i.insert_text).collect::<Vec<_>>()
        };
        let text = "stages: [build, 'a: b']\nlint:\n  script: x\ntest:\n  stage: \n";
        assert_eq!(offered(text, 4, 9), [".pre", "build", "'a: b'", ".post"]);
        assert_eq!(offered("test:\n  stage: t\n", 1, 10), [".pre", "build", "test", "deploy", ".post"]);
        let text = "stages: [build]\nlint:\n  script: x\ntest:\n  needs:\n    - job: \n  environment:\n    on_stop: \n";
        assert_eq!(offered(text, 5, 11), ["lint"], "no stage among the jobs");
        assert_eq!(offered(text, 7, 13), ["lint"]);
    }

    #[test]
    fn a_literal_path_escapes_glob_characters() {
        assert_eq!(literal_glob("ci/config.yml"), "ci/config.yml");
        assert_eq!(literal_glob("config[1].yaml"), "config[[]1[]].yaml");
        assert_eq!(literal_glob("!settings.yaml"), "[!]settings.yaml");
        assert_eq!(literal_glob("a*b?{c}.yaml"), "a[*]b[?][{]c[}].yaml");
    }

    #[test]
    fn needs_entries_where_a_job_id_goes() {
        let word = |text: &str, line: u32, col: u32| {
            entry_word(text, Pos::new(line, col), &["needs"]).map(|e| (e.word.name, e.word.range))
        };
        let r = |line, from, to| Range::new(Pos::new(line, from), Pos::new(line, to));
        assert_eq!(word("    needs: bu", 0, 13), Some(("bu".into(), r(0, 11, 13))));
        assert_eq!(word("    needs: ", 0, 11), Some((String::new(), r(0, 11, 11))));
        assert_eq!(word("    needs: [build, te", 0, 21), Some(("te".into(), r(0, 19, 21))));
        assert_eq!(word("    needs: [", 0, 12), Some((String::new(), r(0, 12, 12))));
        let block = "    needs:\n      - build\n      # next\n      - t";
        assert_eq!(word(block, 3, 9), Some(("t".into(), r(3, 8, 9))));
        assert_eq!(word("    runs-on: ub", 0, 15), None);
        assert_eq!(word("    steps:\n      - u", 1, 9), None);
        assert_eq!(word("    needs: build x", 0, 18), None);
        let listed = entry_word("    needs: [build, 'test', ", Pos::new(0, 27), &["needs"]).unwrap().listed;
        assert_eq!(listed, ["build", "test"]);
        let gitlab = ["extends", "needs", "dependencies"];
        let key = |text: &str, line: u32, col: u32| {
            entry_word(text, Pos::new(line, col), &gitlab).map(|e| (e.word.name, e.key))
        };
        assert_eq!(key("  extends: .ru", 0, 14), Some((".ru".into(), "extends")));
        assert_eq!(key("  dependencies:\n    - bu", 1, 8), Some(("bu".into(), "dependencies")));
        assert_eq!(key("    - !reference [bu", 0, 20), Some(("bu".into(), "!reference")));
        assert_eq!(key("  needs:\n    - job: bu", 1, 13), None, "a `job:` entry is not a bare item");
    }

    #[test]
    fn compose_names_where_a_setting_names_them() {
        let syntax = ide_language::Syntax::new();
        let yaml = ide_core::LanguageId::new("yaml");
        let base = "services:\n  web:\n    image: x\n  db:\n    image: y\nnetworks:\n  front:\nvolumes:\n  data:\n";
        let offered = |extra: &str, line: u32, col: u32| {
            let text = base.replacen("    image: x\n", &format!("    image: x\n{extra}"), 1);
            let items = compose_completion(&syntax, &yaml, &text, Pos::new(line, col));
            items.into_iter().map(|i| i.label).collect::<Vec<_>>()
        };
        assert_eq!(offered("    depends_on:\n      - \n", 4, 8), ["db"], "not the service itself");
        assert_eq!(offered("    depends_on:\n      - d\n", 4, 9), ["db"]);
        assert_eq!(offered("    networks: [\n", 3, 15), ["front"]);
        assert_eq!(offered("    volumes:\n      - source: \n", 4, 16), ["data"]);
        assert_eq!(offered("    extends:\n      service: \n", 4, 15), ["db"]);
        assert!(offered("    environment:\n      - \n", 4, 8).is_empty());
        assert_eq!(offered("    depends_on:\n      d: {condition: service_healthy}\n", 4, 7), ["db"], "the long form");
        assert_eq!(offered("    networks:\n      fr:\n        aliases: [w]\n", 4, 8), ["front"]);
    }

    #[test]
    fn a_link_reads_only_a_regular_file_of_a_sane_size() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("common.yaml");
        std::fs::write(&small, "Pet: {}\n").unwrap();
        assert_eq!(read_linked(&small).as_deref(), Some("Pet: {}\n"));
        let big = dir.path().join("big.yaml");
        std::fs::File::create(&big).unwrap().set_len(super::MAX_LINKED_BYTES + 1).unwrap();
        assert_eq!(read_linked(&big), None);
        assert_eq!(read_linked(dir.path()), None);
        assert_eq!(read_linked(Path::new("/dev/zero")), None);
    }

    #[test]
    fn a_choice_overrides_one_file_and_keeps_inherited_schema_patterns_active() {
        let config = tempfile::tempdir().unwrap();
        std::fs::write(
            config.path().join("settings.toml"),
            "[[jsonSchemas]]\nname = \"Deploy\"\nschema = \"deploy.json\"\nfiles = [\"deploy/*.yaml\"]\n",
        )
        .unwrap();
        let project = tempfile::tempdir().unwrap();
        let store = ide_workspace::SettingsStore::load(config.path(), Some(project.path()));
        let mut effective = store.effective();
        effective.files.schema_overrides.insert("deploy/ci[1].yaml".into(), "ci.json".into());
        effective.files.schema_overrides.insert("../outside.yml".into(), "ignored.json".into());
        apply_overrides(&mut effective);
        assert_eq!(effective.json_schemas.len(), 2);
        assert_eq!(effective.json_schemas[0].files, ["deploy/*.yaml", "!deploy/ci[[]1[]].yaml"]);
        assert_eq!(effective.json_schemas[1].files, ["deploy/ci[[]1[]].yaml"]);
        assert_eq!(store.effective().json_schemas[0].files, ["deploy/*.yaml"]);
    }

    #[test]
    fn a_file_belongs_to_the_deepest_workspace_project_holding_it() {
        let dir = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(dir.path()).unwrap();
        let (app, api) = (base.join("app"), base.join("api"));
        std::fs::create_dir_all(&api).unwrap();
        std::fs::create_dir_all(app.join("svc")).unwrap();
        ide_workspace::workspace::Workspace::attach(&app, "w", vec![app.clone(), api.clone(), app.join("svc")])
            .unwrap();
        assert_eq!(owner(&app, &api.join("config.yaml")), api);
        assert_eq!(owner(&app, &app.join("svc/config.yaml")), app.join("svc"));
        assert_eq!(owner(&app, &app.join("ci.yml")), app);
    }

    #[test]
    fn refs_to_a_component_from_another_file() {
        let syntax = ide_language::Syntax::new();
        let text = "Pet:\n  $ref: ./openapi.yaml#/components/schemas/Pet\nDog:\n  $ref: openapi.yaml#/components/schemas/Dog\nOwn:\n  $ref: '#/Pet'\n";
        let (file, target) = (Path::new("/r/api/common.yaml"), Path::new("/r/api/openapi.yaml"));
        let lines =
            |pointer| refs_to(&syntax, file, text, target, pointer).iter().map(|r| r.start.line).collect::<Vec<_>>();
        let encoded = "E:\n  $ref: 'common%20types.yaml#/My%20Error'\n";
        let to = |target: &str, pointer: &str| refs_to(&syntax, file, encoded, Path::new(target), pointer).len();
        assert_eq!(to("/r/api/common types.yaml", "/My Error"), 1, "a percent-encoded URI reference");
        assert_eq!(lines("/components/schemas/Pet"), [1]);
        assert_eq!(lines("/components/schemas/Dog"), [3]);
        assert!(refs_to(&syntax, file, text, Path::new("/r/other.yaml"), "/components/schemas/Pet").is_empty());
    }

    #[test]
    fn a_chosen_schema_lifts_the_exclusion_of_the_file_from_its_mapping() {
        let mapping = |files: &[&str]| JsonSchemaMapping {
            name: "Mine".into(),
            schema: "schemas/app.json".into(),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
        };
        let mine = SchemaChoice::Schema { name: "Mine".into(), uri: "schemas/app.json".into() };
        let picked = with_choice(vec![mapping(&["*.yml", "!ci.yml"])], "ci.yml", &mine);
        assert_eq!(picked, [mapping(&["*.yml", "ci.yml"])]);
    }

    #[test]
    fn a_chosen_schema_moves_the_file_between_mappings() {
        let mapping = |name: &str, schema: &str, files: &[&str]| JsonSchemaMapping {
            name: name.into(),
            schema: schema.into(),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
        };
        let user = mapping("Mine", "schemas/app.json", &["config/*.yaml", "ci.yml"]);
        let none = with_choice(vec![user.clone()], "ci.yml", &SchemaChoice::NoSchema);
        assert_eq!(
            none,
            [
                mapping("Mine", "schemas/app.json", &["config/*.yaml"]),
                mapping("No JSON Schema", super::NO_SCHEMA_URL, &["ci.yml"])
            ]
        );
        let workflow = SchemaChoice::Schema {
            name: "GitHub Workflow".into(),
            uri: "https://json.schemastore.org/github-workflow.json".into(),
        };
        let picked = with_choice(none, "ci.yml", &workflow);
        assert_eq!(
            picked,
            [
                mapping("Mine", "schemas/app.json", &["config/*.yaml"]),
                mapping("GitHub Workflow", "https://json.schemastore.org/github-workflow.json", &["ci.yml"]),
            ]
        );
        let other = with_choice(picked.clone(), "release.yml", &workflow);
        assert_eq!(other[1].files, ["ci.yml", "release.yml"]);
        assert_eq!(
            with_choice(picked, "ci.yml", &SchemaChoice::Automatic),
            [mapping("Mine", "schemas/app.json", &["config/*.yaml"])]
        );
    }
}
