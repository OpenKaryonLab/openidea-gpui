//! Names a YAML dialect declares and refers to, from the syntax tree: GitHub Actions jobs
//! and their `needs`; GitLab CI jobs and their `extends`, `needs`, `dependencies` and
//! `!reference`s; Docker Compose services, networks, volumes, configs and secrets and the
//! service settings that name them; OpenAPI components and the `$ref`s to them; and the
//! local files a file points at (`uses: ./…`, `include: local`, `$ref: common.yaml#/Pet`).
use super::ParsedTree;
use super::lines::LineIndex;
use ide_core::{Pos, Range};
use tree_sitter::Node;

/// The YAML dialects whose names are indexed; the caller tells them apart by path and content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum YamlDialect {
    /// `.github/workflows/*.yml`
    GithubWorkflow,
    /// `.gitlab-ci.yml` and the files it includes
    GitlabCi,
    /// `compose.yaml`, `docker-compose.yml` and Compose content under other names
    Compose,
    /// OpenAPI 3 and Swagger 2 specs and the files their `$ref`s point into
    OpenApi,
}

/// Sections of a spec whose keys are named components: OpenAPI 3's under `components`,
/// Swagger 2's at the top level.
const SWAGGER_SECTIONS: [&str; 4] = ["definitions", "parameters", "responses", "securityDefinitions"];

/// Compose's top-level sections and the kind of name each declares.
const COMPOSE_SECTIONS: [(&str, YamlNameKind); 5] = [
    ("services", YamlNameKind::Service),
    ("networks", YamlNameKind::Network),
    ("volumes", YamlNameKind::Volume),
    ("configs", YamlNameKind::Config),
    ("secrets", YamlNameKind::Secret),
];

/// Top-level keys of a GitLab CI file that are not jobs.
const GITLAB_KEYWORDS: [&str; 11] = [
    "after_script",
    "before_script",
    "cache",
    "default",
    "image",
    "include",
    "services",
    "spec",
    "stages",
    "variables",
    "workflow",
];

/// What a name names; a reference resolves to the declarations of its kind only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum YamlNameKind {
    Job,
    /// A stage of a GitLab CI pipeline.
    Stage,
    Service,
    Network,
    Volume,
    Config,
    Secret,
    /// An OpenAPI component, named by its JSON Pointer (`/components/schemas/Pet`).
    Component,
}

impl YamlNameKind {
    /// The Compose kind a service setting names (`depends_on` a service, `networks` a network).
    pub fn of_compose_setting(setting: &str) -> Option<Self> {
        Some(match setting {
            "depends_on" | "links" | "volumes_from" | "extends" => Self::Service,
            "networks" => Self::Network,
            "volumes" => Self::Volume,
            "configs" => Self::Config,
            "secrets" => Self::Secret,
            _ => return None,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Job => "job",
            Self::Stage => "stage",
            Self::Service => "service",
            Self::Network => "network",
            Self::Volume => "volume",
            Self::Config => "config",
            Self::Secret => "secret",
            Self::Component => "component",
        }
    }
}

/// One occurrence of a name: its value without quotes and the range of that value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YamlName {
    pub kind: YamlNameKind,
    pub name: String,
    pub range: Range,
}

/// The names of one file, in document order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct YamlNames {
    pub declarations: Vec<YamlName>,
    pub references: Vec<YamlName>,
    /// Local paths as written (`./.github/actions/publish`), for the caller to resolve.
    pub paths: Vec<(String, Range)>,
}

impl YamlNames {
    /// The declaration or reference holding `pos` (its end included).
    pub fn at(&self, pos: ide_core::Pos) -> Option<&YamlName> {
        let holds = |n: &&YamlName| n.range.start <= pos && pos <= n.range.end;
        self.declarations.iter().find(holds).or_else(|| self.references.iter().find(holds))
    }

    /// The local path holding `pos`.
    pub fn path_at(&self, pos: ide_core::Pos) -> Option<&str> {
        self.paths.iter().find(|(_, r)| r.start <= pos && pos <= r.end).map(|(p, _)| p.as_str())
    }

    pub fn declarations_of<'a>(&'a self, name: &'a YamlName) -> impl Iterator<Item = &'a YamlName> + 'a {
        self.declarations.iter().filter(move |d| d.kind == name.kind && d.name == name.name)
    }

    pub fn references_of<'a>(&'a self, name: &'a YamlName) -> impl Iterator<Item = &'a YamlName> + 'a {
        self.references.iter().filter(move |d| d.kind == name.kind && d.name == name.name)
    }
}

/// A JSON Pointer token for `key`: `~` as `~0`, `/` as `~1`.
/// `text` with its `%XX` escapes decoded, as a URI reference's path or fragment is read; as
/// written when an escape is malformed or decodes to invalid UTF-8.
pub fn decode_uri_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()));
            let hex = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
            let Some(byte) = hex else { return text.to_owned() };
            out.push(byte);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_owned())
}

fn pointer_token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

impl ParsedTree<'_> {
    /// The key a JSON Pointer (`/components/schemas/Pet`; `~1` for `/`, `~0` for `~`, a number
    /// for a sequence item) names in the first document: the range of the key, or of the item.
    /// The empty pointer names the document's start.
    pub fn yaml_pointer(&self, pointer: &str) -> Option<Range> {
        if self.grammar != "yaml" {
            return None;
        }
        let index = Index { text: self.text, lines: LineIndex::new(self.text) };
        let root = self.tree.root_node();
        let mut cursor = root.walk();
        let document = root.named_children(&mut cursor).find(|d| d.kind() == "document")?;
        if pointer.is_empty() {
            return Some(Range::new(index.range(document).start, index.range(document).start));
        }
        let mut cursor = document.walk();
        let mut node = document.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_node" | "flow_node"))?;
        let mut found = None;
        for token in pointer.strip_prefix('/')?.split('/') {
            let token = token.replace("~1", "/").replace("~0", "~");
            if let Some(mapping) = index.mapping(node) {
                let (_, range, value) = index.pairs(mapping).into_iter().find(|(k, _, _)| *k == token)?;
                found = Some(range);
                node = value?;
            } else {
                let item = *index.sequence_items(node)?.get(token.parse::<usize>().ok()?)?;
                found = Some(index.range(item));
                node = item;
            }
        }
        found
    }

    pub fn yaml_names(&self, dialect: YamlDialect) -> YamlNames {
        let mut names = YamlNames::default();
        if self.grammar != "yaml" {
            return names;
        }
        let index = Index { text: self.text, lines: LineIndex::new(self.text) };
        let root = self.tree.root_node();
        let mut cursor = root.walk();
        for document in root.named_children(&mut cursor).filter(|d| d.kind() == "document") {
            let Some(top) = index.document_mapping(document) else { continue };
            match dialect {
                YamlDialect::GithubWorkflow => index.workflow(top, &mut names),
                YamlDialect::GitlabCi => index.gitlab(document, top, &mut names),
                YamlDialect::Compose => index.compose(top, &mut names),
                YamlDialect::OpenApi => index.openapi(document, top, &mut names),
            }
        }
        names
    }
}

struct Index<'a> {
    text: &'a str,
    lines: LineIndex<'a>,
}

impl<'a> Index<'a> {
    fn range(&self, node: Node<'_>) -> Range {
        self.lines.range(node.start_byte(), node.end_byte())
    }

    fn document_mapping<'t>(&self, document: Node<'t>) -> Option<Node<'t>> {
        let mut cursor = document.walk();
        let body = document.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_node" | "flow_node"))?;
        self.mapping(body)
    }

    /// The mapping a `block_node` / `flow_node` holds (past anchors and tags).
    fn mapping<'t>(&self, node: Node<'t>) -> Option<Node<'t>> {
        if matches!(node.kind(), "block_mapping" | "flow_mapping") {
            return Some(node);
        }
        let mut cursor = node.walk();
        node.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_mapping" | "flow_mapping"))
    }

    /// The key, its range and the value of each pair of `mapping` with a plain or quoted key.
    fn pairs<'t>(&self, mapping: Node<'t>) -> Vec<(String, Range, Option<Node<'t>>)> {
        let mut cursor = mapping.walk();
        mapping
            .named_children(&mut cursor)
            .filter(|p| matches!(p.kind(), "block_mapping_pair" | "flow_pair"))
            .filter_map(|p| {
                let key = p.child_by_field_name("key")?;
                let (name, range) = self.scalar(key)?;
                Some((name, range, p.child_by_field_name("value")))
            })
            .collect()
    }

    fn value_of<'t>(&self, mapping: Node<'t>, key: &str) -> Option<Node<'t>> {
        self.pairs(mapping).into_iter().find(|(k, _, _)| k == key).and_then(|(_, _, v)| v)
    }

    /// A scalar's value without quotes, and the range of that value (inside the quotes).
    fn scalar(&self, node: Node<'_>) -> Option<(String, Range)> {
        let node = if node.kind() == "flow_node" {
            let mut cursor = node.walk();
            let scalars = ["plain_scalar", "double_quote_scalar", "single_quote_scalar"];
            node.named_children(&mut cursor).find(|n| scalars.contains(&n.kind()))?
        } else {
            node
        };
        let raw = &self.text[node.byte_range()];
        if raw.contains('\n') {
            return None;
        }
        let inner = |value: String| (value, self.lines.range(node.start_byte() + 1, node.end_byte() - 1));
        match node.kind() {
            "plain_scalar" => Some((raw.to_owned(), self.range(node))),
            "double_quote_scalar" if raw.len() >= 2 => serde_json::from_str::<String>(raw).ok().map(inner),
            "single_quote_scalar" if raw.len() >= 2 => Some(inner(raw[1..raw.len() - 1].replace("''", "'"))),
            _ => None,
        }
    }

    /// The items of a sequence value (block or flow), or the value itself when it is not one.
    fn items<'t>(&self, value: Node<'t>) -> Vec<Node<'t>> {
        let mut cursor = value.walk();
        let sequence =
            value.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_sequence" | "flow_sequence"));
        let Some(sequence) = sequence else { return vec![value] };
        let mut cursor = sequence.walk();
        sequence
            .named_children(&mut cursor)
            .filter(|n| n.kind() != "comment")
            .filter_map(|item| {
                if item.kind() != "block_sequence_item" {
                    return Some(item);
                }
                let mut cursor = item.walk();
                item.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_node" | "flow_node"))
            })
            .collect()
    }

    /// Every item of a sequence value, an empty one (`-` alone) as its item node; none when the
    /// value is not a sequence.
    fn sequence_items<'t>(&self, value: Node<'t>) -> Option<Vec<Node<'t>>> {
        let mut cursor = value.walk();
        let sequence =
            value.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_sequence" | "flow_sequence"))?;
        let mut cursor = sequence.walk();
        let items = sequence.named_children(&mut cursor).filter(|n| n.kind() != "comment").map(|item| {
            if item.kind() != "block_sequence_item" {
                return item;
            }
            let mut cursor = item.walk();
            item.named_children(&mut cursor).find(|n| matches!(n.kind(), "block_node" | "flow_node")).unwrap_or(item)
        });
        Some(items.collect())
    }

    /// Each scalar of a value that is a scalar or a sequence of scalars.
    fn scalars(&self, value: Node<'_>) -> Vec<(String, Range)> {
        self.items(value).into_iter().filter_map(|n| self.scalar(n)).collect()
    }

    /// A reference to `kind` by the scalar `node`; with `split`, to the part before the
    /// first `:` (`db:database` in `links`), and none when `skip` holds for that part.
    fn named(&self, kind: YamlNameKind, node: Node<'_>, split: bool, names: &mut YamlNames) {
        let Some((value, range)) = self.scalar(node) else { return };
        let name = if split { value.split(':').next().unwrap_or_default() } else { &value };
        if name.is_empty() {
            return;
        }
        let end = Pos::new(range.start.line, range.start.col + name.encode_utf16().count() as u32);
        names.references.push(YamlName {
            kind,
            name: name.to_owned(),
            range: Range::new(range.start, end.min(range.end)),
        });
    }

    fn compose(&self, top: Node<'_>, names: &mut YamlNames) {
        for (section, kind) in COMPOSE_SECTIONS {
            let Some(declared) = self.value_of(top, section).and_then(|v| self.mapping(v)) else { continue };
            for (name, range, _) in self.pairs(declared) {
                names.declarations.push(YamlName { kind, name, range });
            }
        }
        let Some(services) = self.value_of(top, "services").and_then(|v| self.mapping(v)) else { return };
        for (_, _, service) in self.pairs(services) {
            let Some(service) = service.and_then(|s| self.mapping(s)) else { continue };
            for (setting, _, value) in self.pairs(service) {
                let Some(value) = value else { continue };
                if setting == "network_mode" {
                    if let Some((mode, range)) = self.scalar(value)
                        && let Some(name) = mode.strip_prefix("service:")
                    {
                        let start = Pos::new(range.start.line, range.start.col + 8);
                        let kind = YamlNameKind::Service;
                        names.references.push(YamlName {
                            kind,
                            name: name.to_owned(),
                            range: Range::new(start, range.end),
                        });
                    }
                    continue;
                }
                let Some(kind) = YamlNameKind::of_compose_setting(&setting) else { continue };
                if setting == "extends" {
                    // `extends: {file: other.yml, service: x}` names a service of the other file.
                    let local = self.mapping(value).filter(|m| self.value_of(*m, "file").is_none());
                    if let Some(service) = local.and_then(|m| self.value_of(m, "service")) {
                        self.named(kind, service, false, names);
                    }
                    continue;
                }
                // `depends_on: {db: {condition: …}}`, `networks: {front: {aliases: …}}`
                if let Some(mapping) = self.mapping(value) {
                    for (name, range, _) in self.pairs(mapping) {
                        names.references.push(YamlName { kind, name, range });
                    }
                    continue;
                }
                for item in self.items(value) {
                    match self.mapping(item) {
                        // `- source: data` (a volume only when its type is one), `- source: token`
                        Some(entry) => {
                            let kind_matches = kind != YamlNameKind::Volume
                                || self
                                    .value_of(entry, "type")
                                    .and_then(|t| self.scalar(t))
                                    .is_none_or(|(t, _)| t == "volume");
                            if let (true, Some(source)) = (kind_matches, self.value_of(entry, "source")) {
                                self.named(kind, source, false, names);
                            }
                        }
                        None => match setting.as_str() {
                            // `- data:/var/lib/db` names a volume; a path (`./x:/y`, `/x:/y`) does not.
                            "volumes" => {
                                let named = self
                                    .scalar(item)
                                    .is_some_and(|(v, _)| v.contains(':') && !v.starts_with(['.', '/', '~', '$']));
                                if named {
                                    self.named(kind, item, true, names);
                                }
                            }
                            "volumes_from" => {
                                if self.scalar(item).is_some_and(|(v, _)| !v.starts_with("container:")) {
                                    self.named(kind, item, true, names);
                                }
                            }
                            "links" => self.named(kind, item, true, names),
                            _ => self.named(kind, item, false, names),
                        },
                    }
                }
            }
        }
    }

    fn openapi(&self, document: Node<'_>, top: Node<'_>, names: &mut YamlNames) {
        let mut sections: Vec<(String, Node<'_>)> = Vec::new();
        if let Some(components) = self.value_of(top, "components").and_then(|c| self.mapping(c)) {
            for (section, _, value) in self.pairs(components) {
                sections.extend(value.map(|v| (format!("/components/{}", pointer_token(&section)), v)));
            }
        }
        for section in SWAGGER_SECTIONS {
            sections.extend(self.value_of(top, section).map(|v| (format!("/{section}"), v)));
        }
        for (prefix, value) in sections {
            let Some(mapping) = self.mapping(value) else { continue };
            for (name, range, _) in self.pairs(mapping) {
                let name = format!("{prefix}/{}", pointer_token(&name));
                names.declarations.push(YamlName { kind: YamlNameKind::Component, name, range });
            }
        }
        // Every `$ref` of the document: one to a component of this file is a reference to it,
        // any other (another file, a pointer to a path or an example) a link.
        let mut cursor = document.walk();
        'walk: loop {
            let node = cursor.node();
            if matches!(node.kind(), "block_mapping_pair" | "flow_pair")
                && let Some(key) = node.child_by_field_name("key")
                && self.scalar(key).is_some_and(|(k, _)| k == "$ref")
                && let Some((target, range)) = node.child_by_field_name("value").and_then(|v| self.scalar(v))
            {
                let local = target
                    .strip_prefix('#')
                    .map(decode_uri_component)
                    .filter(|p| names.declarations.iter().any(|d| d.name == *p));
                match local {
                    Some(name) => {
                        names.references.push(YamlName { kind: YamlNameKind::Component, name, range });
                    }
                    None => names.paths.push((target, range)),
                }
            }
            if cursor.goto_first_child() {
                continue;
            }
            loop {
                if cursor.goto_next_sibling() {
                    continue 'walk;
                }
                if !cursor.goto_parent() || cursor.node() == document {
                    break 'walk;
                }
            }
        }
    }

    fn job_reference(&self, node: Node<'_>, names: &mut YamlNames) {
        if let Some((name, range)) = self.scalar(node) {
            names.references.push(YamlName { kind: YamlNameKind::Job, name, range });
        }
    }

    fn gitlab(&self, document: Node<'_>, top: Node<'_>, names: &mut YamlNames) {
        for (key, range, value) in self.pairs(top) {
            if key == "include" {
                if let Some(value) = value {
                    self.gitlab_includes(value, names);
                }
                continue;
            }
            if key == "stages" {
                let stages = value.map(|v| self.scalars(v)).unwrap_or_default();
                let stage = |(name, range)| YamlName { kind: YamlNameKind::Stage, name, range };
                names.declarations.extend(stages.into_iter().map(stage));
            }
            if GITLAB_KEYWORDS.contains(&key.as_str()) {
                continue;
            }
            names.declarations.push(YamlName { kind: YamlNameKind::Job, name: key, range });
            let Some(job) = value.and_then(|j| self.mapping(j)) else { continue };
            for (key, _, value) in self.pairs(job) {
                let Some(value) = value else { continue };
                match key.as_str() {
                    "extends" | "dependencies" => {
                        self.items(value).into_iter().for_each(|item| self.job_reference(item, names))
                    }
                    "needs" => self.gitlab_needs(value, names),
                    "rules" => {
                        let rules = self.items(value).into_iter().filter_map(|rule| self.mapping(rule));
                        rules
                            .filter_map(|rule| self.value_of(rule, "needs"))
                            .for_each(|needs| self.gitlab_needs(needs, names));
                    }
                    "stage" => {
                        if let Some((name, range)) = self.scalar(value) {
                            names.references.push(YamlName { kind: YamlNameKind::Stage, name, range });
                        }
                    }
                    "environment" => {
                        if let Some(job) = self.mapping(value).and_then(|e| self.value_of(e, "on_stop")) {
                            self.job_reference(job, names);
                        }
                    }
                    _ => {}
                }
            }
        }
        self.gitlab_tags(document, names);
    }

    fn gitlab_needs(&self, value: Node<'_>, names: &mut YamlNames) {
        for item in self.items(value) {
            match self.mapping(item) {
                // `- job: build`; one from another project or pipeline is not ours.
                Some(entry) => {
                    let foreign = ["project", "pipeline"].iter().any(|k| self.value_of(entry, k).is_some());
                    if let (false, Some(job)) = (foreign, self.value_of(entry, "job")) {
                        self.job_reference(job, names);
                    }
                }
                None => self.job_reference(item, names),
            }
        }
    }

    /// `!reference [job, key, …]` anywhere in `document` refers to `job`.
    fn gitlab_tags(&self, document: Node<'_>, names: &mut YamlNames) {
        let mut cursor = document.walk();
        'walk: loop {
            let node = cursor.node();
            if node.kind() == "tag"
                && &self.text[node.byte_range()] == "!reference"
                && let Some(tagged) = node.parent()
                && let Some(job) = self.items(tagged).into_iter().next().filter(|first| *first != tagged)
            {
                self.job_reference(job, names);
            }
            if cursor.goto_first_child() {
                continue;
            }
            loop {
                if cursor.goto_next_sibling() {
                    continue 'walk;
                }
                if !cursor.goto_parent() || cursor.node() == document {
                    break 'walk;
                }
            }
        }
    }

    /// `include: path`, `include: [paths]`, `- local: path`; remote, project and template
    /// includes and globs are left out.
    fn gitlab_includes(&self, value: Node<'_>, names: &mut YamlNames) {
        for item in self.items(value) {
            let local = match self.mapping(item) {
                Some(entry) => self.value_of(entry, "local").and_then(|l| self.scalar(l)),
                None => self.scalar(item).filter(|(p, _)| !p.contains("://")),
            };
            if let Some((path, range)) = local.filter(|(p, _)| !p.contains('*')) {
                names.paths.push((path, range));
            }
        }
    }

    fn workflow(&self, top: Node<'_>, names: &mut YamlNames) {
        let Some(jobs) = self.value_of(top, "jobs").and_then(|v| self.mapping(v)) else { return };
        for (id, range, job) in self.pairs(jobs) {
            names.declarations.push(YamlName { kind: YamlNameKind::Job, name: id, range });
            let Some(job) = job.and_then(|j| self.mapping(j)) else { continue };
            if let Some(needs) = self.value_of(job, "needs") {
                for (name, range) in self.scalars(needs) {
                    names.references.push(YamlName { kind: YamlNameKind::Job, name, range });
                }
            }
            // A reusable workflow called by the job, and the actions of its steps.
            let steps = self.value_of(job, "steps").map(|s| self.items(s)).unwrap_or_default();
            let uses = std::iter::once(Some(job)).chain(steps.into_iter().map(|s| self.mapping(s)));
            for (path, range) in uses.flatten().filter_map(|m| self.value_of(m, "uses")).filter_map(|u| self.scalar(u))
            {
                if path.starts_with("./") {
                    names.paths.push((path, range));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{YamlDialect, YamlNames};
    use crate::Syntax;
    use ide_core::{LanguageId, Pos, Range};

    fn names(text: &str, dialect: YamlDialect) -> YamlNames {
        Syntax::new().with_parsed(&LanguageId::new("yaml"), text, &|| false, |t| t.yaml_names(dialect)).unwrap()
    }

    fn r(line: u32, start: u32, end: u32) -> Range {
        Range::new(Pos::new(line, start), Pos::new(line, end))
    }

    const WORKFLOW: &str = "on: push\njobs:\n  build:\n    runs-on: x\n    steps:\n      - uses: ./.github/actions/publish\n      - uses: actions/checkout@v4\n  \"test\":\n    needs: build\n  release:\n    needs: [build, 'test']\n    uses: ./.github/workflows/reusable.yml\n  deploy:\n    needs:\n      - release\n      # last\n      - \"test\"\n";

    #[test]
    fn workflow_jobs_and_their_needs() {
        let found = names(WORKFLOW, YamlDialect::GithubWorkflow);
        let declared: Vec<_> = found.declarations.iter().map(|d| (d.name.as_str(), d.range)).collect();
        assert_eq!(
            declared,
            [("build", r(2, 2, 7)), ("test", r(7, 3, 7)), ("release", r(9, 2, 9)), ("deploy", r(12, 2, 8))]
        );
        let referenced: Vec<_> = found.references.iter().map(|d| (d.name.as_str(), d.range)).collect();
        assert_eq!(
            referenced,
            [
                ("build", r(8, 11, 16)),
                ("build", r(10, 12, 17)),
                ("test", r(10, 20, 24)),
                ("release", r(14, 8, 15)),
                ("test", r(16, 9, 13)),
            ]
        );
        let at = found.at(Pos::new(10, 21)).unwrap();
        assert_eq!(found.declarations_of(at).map(|d| d.range).collect::<Vec<_>>(), [r(7, 3, 7)]);
        assert_eq!(found.references_of(at).count(), 2);
    }

    #[test]
    fn workflow_local_actions_and_reusable_workflows() {
        let found = names(WORKFLOW, YamlDialect::GithubWorkflow);
        let paths: Vec<_> = found.paths.iter().map(|(p, r)| (p.as_str(), *r)).collect();
        assert_eq!(
            paths,
            [("./.github/actions/publish", r(5, 14, 39)), ("./.github/workflows/reusable.yml", r(11, 10, 42))]
        );
        assert_eq!(found.path_at(Pos::new(5, 20)), Some("./.github/actions/publish"));
        assert_eq!(found.path_at(Pos::new(6, 20)), None);
    }

    const GITLAB: &str = "include:\n  - local: /ci/lint.yml\n  - remote: https://x/y.yml\n  - '/ci/*.yml'\n  - /ci/deploy.yml\nstages: [build]\n.rust:\n  image: rust\nbuild:\n  extends: .rust\n  script:\n    - cargo build\ntest:\n  extends: [.rust]\n  needs:\n    - build\n    - job: lint\n    - project: other/repo\n      job: build\n  dependencies: [build]\n  script:\n    - !reference [build, script]\n";

    #[test]
    fn gitlab_jobs_and_every_reference_form() {
        let found = names(GITLAB, YamlDialect::GitlabCi);
        let declared: Vec<_> = found.declarations.iter().map(|d| (d.name.as_str(), d.range.start.line)).collect();
        assert_eq!(
            declared,
            [("build", 5), (".rust", 6), ("build", 8), ("test", 12)],
            "a stage and the jobs; keywords are not jobs"
        );
        let referenced: Vec<_> = found.references.iter().map(|d| (d.name.as_str(), d.range)).collect();
        assert_eq!(
            referenced,
            [
                (".rust", r(9, 11, 16)),
                (".rust", r(13, 12, 17)),
                ("build", r(15, 6, 11)),
                ("lint", r(16, 11, 15)),
                ("build", r(19, 17, 22)),
                ("build", r(21, 18, 23)),
            ],
            "a job from another project is not ours"
        );
        let paths: Vec<_> = found.paths.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["/ci/lint.yml", "/ci/deploy.yml"]);
    }

    #[test]
    fn gitlab_stages_and_the_jobs_other_keys_name() {
        let text = "stages:\n  - build\n  - 'end to end'\nbuild:\n  stage: build\ne2e:\n  stage: 'end to end'\n  rules:\n    - needs: [build]\n  environment:\n    on_stop: stop\nstop:\n  stage: gone\n";
        let found = names(text, YamlDialect::GitlabCi);
        let target = |line, col| {
            let name = found.at(Pos::new(line, col)).unwrap();
            found.declarations_of(name).map(|d| d.range.start.line).collect::<Vec<_>>()
        };
        assert_eq!(target(4, 10), [1], "the stage and not the job of the name");
        assert_eq!(target(6, 14), [2]);
        assert_eq!(target(8, 16), [3], "the job and not the stage of the name");
        assert_eq!(target(10, 14), [11]);
        assert!(target(12, 11).is_empty());
    }

    const COMPOSE: &str = "services:\n  web:\n    depends_on:\n      - db\n    links: [\"cache:redis\"]\n    networks: [front]\n    volumes:\n      - data:/srv\n      - ./src:/src\n      - type: volume\n        source: logs\n        target: /logs\n      - type: bind\n        source: ./tmp\n        target: /tmp\n    secrets: [token]\n    configs:\n      - source: nginx\n        target: /etc/nginx.conf\n  db:\n    extends:\n      service: base\n    networks:\n      back:\n        aliases: [database]\n    volumes_from: [\"web:ro\", \"container:x\"]\n    network_mode: \"service:web\"\n  other:\n    extends: {file: base.yml, service: web}\n    depends_on:\n      db: {condition: service_healthy}\nnetworks:\n  front:\n  back:\nvolumes:\n  data:\n  logs:\nsecrets:\n  token:\n    file: ./token\nconfigs:\n  nginx:\n    file: ./nginx.conf\n";

    #[test]
    fn compose_declarations_and_every_reference_form() {
        use super::YamlNameKind as K;
        let found = names(COMPOSE, YamlDialect::Compose);
        let declared: Vec<_> = found.declarations.iter().map(|d| (d.kind, d.name.as_str())).collect();
        assert_eq!(
            declared,
            [
                (K::Service, "web"),
                (K::Service, "db"),
                (K::Service, "other"),
                (K::Network, "front"),
                (K::Network, "back"),
                (K::Volume, "data"),
                (K::Volume, "logs"),
                (K::Config, "nginx"),
                (K::Secret, "token"),
            ]
        );
        let referenced: Vec<_> = found.references.iter().map(|d| (d.kind, d.name.as_str(), d.range)).collect();
        assert_eq!(
            referenced,
            [
                (K::Service, "db", r(3, 8, 10)),
                (K::Service, "cache", r(4, 13, 18)),
                (K::Network, "front", r(5, 15, 20)),
                (K::Volume, "data", r(7, 8, 12)),
                (K::Volume, "logs", r(10, 16, 20)),
                (K::Secret, "token", r(15, 14, 19)),
                (K::Config, "nginx", r(17, 16, 21)),
                (K::Service, "base", r(21, 15, 19)),
                (K::Network, "back", r(23, 6, 10)),
                (K::Service, "web", r(25, 20, 23)),
                (K::Service, "web", r(26, 27, 30)),
                (K::Service, "db", r(30, 6, 8)),
            ],
            "paths, bind mounts, other files' services and `container:` are not names"
        );
    }

    const SPEC: &str = "openapi: 3.0.3\npaths:\n  /pets/{id}:\n    get:\n      parameters:\n        - $ref: '#/components/parameters/Id'\n      responses:\n        \"200\":\n          content:\n            application/json:\n              schema: {$ref: \"#/components/schemas/Pet\"}\n        default:\n          $ref: common.yaml#/Error\n  /pets:\n    $ref: '#/paths/~1pets~1{id}'\ncomponents:\n  schemas:\n    Pet:\n      type: object\n    a/b~c:\n      type: string\n  parameters:\n    Id:\n      in: path\n";

    #[test]
    fn openapi_components_and_their_refs() {
        let found = names(SPEC, YamlDialect::OpenApi);
        let declared: Vec<_> = found.declarations.iter().map(|d| (d.name.as_str(), d.range.start.line)).collect();
        assert_eq!(
            declared,
            [("/components/schemas/Pet", 17), ("/components/schemas/a~1b~0c", 19), ("/components/parameters/Id", 22)]
        );
        let referenced: Vec<_> = found.references.iter().map(|d| (d.name.as_str(), d.range)).collect();
        assert_eq!(
            referenced,
            [("/components/parameters/Id", r(5, 17, 43)), ("/components/schemas/Pet", r(10, 30, 54))]
        );
        let links: Vec<_> = found.paths.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(links, ["common.yaml#/Error", "#/paths/~1pets~1{id}"]);
    }

    #[test]
    fn json_pointers_with_escapes_and_indexes() {
        let pointer = |p: &str| {
            Syntax::new().with_parsed(&LanguageId::new("yaml"), SPEC, &|| false, |t| t.yaml_pointer(p)).unwrap()
        };
        assert_eq!(pointer("/components/schemas/Pet"), Some(r(17, 4, 7)));
        assert_eq!(pointer("/components/schemas/a~1b~0c"), Some(r(19, 4, 9)));
        assert_eq!(pointer("/paths/~1pets~1{id}/get"), Some(r(3, 4, 7)));
        assert_eq!(pointer("/paths/~1pets~1{id}/get/parameters/0").map(|r| r.start), Some(Pos::new(5, 10)));
        assert_eq!(pointer(""), Some(r(0, 0, 0)));
        assert_eq!(pointer("/components/schemas/Dog"), None);
        assert_eq!(pointer("/paths/~1pets~1{id}/get/parameters/3"), None);
    }

    #[test]
    fn json_pointers_keep_empty_items_and_do_not_index_scalars() {
        let text = "examples:\n  -\n  - second\nvalue: 1\nflow: [a, b]\n";
        let pointer = |p: &str| {
            Syntax::new().with_parsed(&LanguageId::new("yaml"), text, &|| false, |t| t.yaml_pointer(p)).unwrap()
        };
        assert_eq!(pointer("/examples/0").map(|r| r.start), Some(Pos::new(1, 2)), "the empty first item");
        assert_eq!(pointer("/examples/1").map(|r| r.start), Some(Pos::new(2, 4)));
        assert_eq!(pointer("/examples/2"), None);
        assert_eq!(pointer("/value/0"), None, "a scalar has no items");
        assert_eq!(pointer("/flow/1"), Some(r(4, 10, 11)));
    }

    #[test]
    fn percent_encoded_local_refs_name_their_component() {
        let text = "openapi: 3.0.3\nx:\n  $ref: '#/components/schemas/My%20Pet'\ncomponents:\n  schemas:\n    My Pet:\n      type: object\n";
        let found = names(text, YamlDialect::OpenApi);
        let referenced: Vec<_> = found.references.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(referenced, ["/components/schemas/My Pet"]);
        assert_eq!(super::decode_uri_component("common%20types.yaml"), "common types.yaml");
        assert_eq!(super::decode_uri_component("100%"), "100%", "not an escape");
    }
}
