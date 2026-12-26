//! Completion in the expressions (`${{ … }}`, `if:`) of GitHub workflows and action files, which the YAML language
//! server knows only as text: contexts, their properties from the file itself, and functions.

use regex::Regex;
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;
use tree_sitter::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum File {
    Workflow,
    Action,
}

pub fn file(path: &Path) -> Option<File> {
    if crate::workflowneeds::applies(path) {
        return Some(File::Workflow);
    }
    path.file_name().is_some_and(|n| n == "action.yml" || n == "action.yaml").then_some(File::Action)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Context(String),
    Property(String),
    /// A function and its parameters.
    Function(&'static str, &'static str),
}

#[derive(Debug, PartialEq, Eq)]
pub struct Completion {
    /// The part of the name typed so far.
    pub range: Range<usize>,
    pub items: Vec<Item>,
}

/// The properties GitHub defines itself, by the path of the object that has them.
const PROPERTIES: [(&str, &str); 5] = [
    (
        "github",
        "action action_path action_ref action_repository action_status actor actor_id api_url base_ref env event \
         event_name event_path graphql_url head_ref job path ref ref_name ref_protected ref_type repository \
         repository_id repository_owner repository_owner_id repositoryUrl retention_days run_attempt run_id run_number \
         secret_source server_url sha token triggering_actor workflow workflow_ref workflow_sha workspace",
    ),
    ("job", "check_run_id container services status workflow_file_path workflow_ref workflow_repository workflow_sha"),
    ("job.container", "id network"),
    ("runner", "arch debug environment name os temp tool_cache"),
    ("strategy", "fail-fast job-index job-total max-parallel"),
];

/// The contexts of the values under a key path, the first match first, from "Context availability" in GitHub's
/// documentation.
static WORKFLOW: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    rows(&[
        (r"^(?:run-name|concurrency)(?:/|$)", "github inputs vars"),
        (r"^env/", "github inputs vars secrets"),
        (r"^on/workflow_call/inputs/[^/]+/default$", "github inputs vars"),
        (r"^on/workflow_call/outputs/[^/]+/value$", "github inputs vars jobs"),
        (r"^jobs/[^/]+/(?:if$|strategy/)", "github inputs vars needs"),
        (r"^jobs/[^/]+/(?:env|secrets)/", "github inputs vars needs strategy matrix secrets"),
        (r"^jobs/[^/]+/defaults/run/", "github inputs vars needs strategy matrix env"),
        (
            r"^jobs/[^/]+/(?:container|services/[^/]+)/credentials/",
            "github inputs vars needs strategy matrix env secrets",
        ),
        (
            r"^jobs/[^/]+/(?:container|services/[^/]+)/env/",
            "github inputs vars needs strategy matrix job runner env secrets",
        ),
        (r"^jobs/[^/]+/environment/url$", "github inputs vars needs strategy matrix job runner env steps"),
        (r"^jobs/[^/]+/outputs/", "github inputs vars needs strategy matrix job runner env secrets steps"),
        (r"^jobs/[^/]+/steps/\d+/if$", "github inputs vars needs strategy matrix job runner env steps"),
        (
            r"^jobs/[^/]+/steps/\d+/(?:continue-on-error|env|name|run|timeout-minutes|with|working-directory)(?:/|$)",
            "github inputs vars needs strategy matrix job runner env secrets steps",
        ),
        (
            r"^jobs/[^/]+/(?:concurrency|container|continue-on-error|environment|name|runs-on|services|timeout-minutes|with)(?:/|$)",
            "github inputs vars needs strategy matrix",
        ),
    ])
});

/// As `WORKFLOW`, from the runner's `action_yaml.json`.
static ACTION: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    const COMPOSITE: &str = "github inputs strategy matrix steps job runner env";
    rows(&[
        (r"^inputs/[^/]+/default$", "github strategy matrix job runner"),
        (r"^outputs/[^/]+/value$", COMPOSITE),
        (r"^runs/steps/\d+/(?:id|uses)$", ""),
        (r"^runs/steps/\d+/", COMPOSITE),
        (r"^runs/(?:args|env)/", "inputs"),
    ])
});

fn rows(rows: &[(&str, &'static str)]) -> Vec<(Regex, &'static str)> {
    rows.iter().map(|(path, contexts)| (Regex::new(path).unwrap(), *contexts)).collect()
}

macro_rules! regex {
    ($name:ident, $re:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($re).unwrap());
    };
}
// The keys whose whole value is an expression.
regex!(CONDITION, r"^jobs/[^/]+/(?:steps/\d+/)?if$|^runs/steps/\d+/if$");
regex!(
    HASH_FILES,
    r"^jobs/[^/]+/steps/\d+/(?:continue-on-error|env|if|name|run|timeout-minutes|with|working-directory)(?:/|$)"
);
regex!(ACTION_HASH_FILES, r"^inputs/[^/]+/default$|^runs/steps/\d+/");
regex!(NAME, r"^[A-Za-z_][\w-]*$");
// The path before the last `.` and the name typed after it.
regex!(
    REFERENCE,
    r"(?:^|[^\w.\])'-])((?:[A-Za-z_][\w-]*(?:\.[A-Za-z_][\w-]*|\[\s*'[^']*'\s*\])*\.)?)([A-Za-z_][\w-]*)?$"
);
regex!(PART, r"\[\s*'([^']*)'\s*\]|([\w-]+)");
regex!(GROUP_START, r"^\s*\{(?:\s|$)");
// The `}` of a group on its own line, and of one that started on this line.
regex!(GROUP_END, r"^\s*\}|^\s*\{\s.*[\s;]\}\s*(?:[>|;&]|$)");
regex!(WRITTEN, r#"(?:\b(?:echo|printf|Write-Output)\s+(?:-\w+\s+)*["']?|^\s*["'])([A-Za-z_][\w-]*)(?:=|<<)"#);
regex!(OUTPUT, r"\bGITHUB_OUTPUT\b");
regex!(ENV, r"\bGITHUB_ENV\b");

const FUNCTIONS: [(&str, &str); 8] = [
    ("case", "predicate, value, …, default"),
    ("contains", "search, item"),
    ("endsWith", "searchString, searchValue"),
    ("format", "string, replaceValue0, …"),
    ("fromJSON", "value"),
    ("join", "array, optionalSeparator"),
    ("startsWith", "searchString, searchValue"),
    ("toJSON", "value"),
];

fn functions(path: &str, file: File) -> Vec<Item> {
    let hash = if file == File::Action { &ACTION_HASH_FILES } else { &HASH_FILES };
    let mut found = FUNCTIONS.to_vec();
    if hash.is_match(path) {
        found.push(("hashFiles", "path, …"));
    }
    if CONDITION.is_match(path) {
        found.extend(["always", "cancelled", "failure", "success"].map(|name| (name, "")));
    }
    found.into_iter().map(|(name, parameters)| Item::Function(name, parameters)).collect()
}

/// Where the expression that `text` ends in starts: after an open `${{`, or at the start of an `if:`.
fn expression_start(text: &str, condition: bool) -> Option<usize> {
    let (mut start, mut quoted, mut marked, mut i) = (None, false, false, 0);
    while let Some(c) = text[i..].chars().next() {
        if start.is_none() {
            if text[i..].starts_with("${{") {
                i += 3;
                (marked, start) = (true, Some(i));
                continue;
            }
        } else if c == '\'' {
            quoted = !quoted;
        } else if !quoted && text[i..].starts_with("}}") {
            start = None;
        }
        i += c.len_utf8();
    }
    if condition && !marked { Some(0) } else { start }
}

/// The path before the last `.` and the length of the name typed after it, at the end of an expression.
fn reference(expression: &str) -> Option<(Vec<String>, usize)> {
    // An odd number of quotes: in a string.
    if expression.matches('\'').count() % 2 == 1 {
        return None;
    }
    let found = REFERENCE.captures(expression)?;
    let part = |c: regex::Captures<'_>| c.get(1).or(c.get(2)).map_or("", |m| m.as_str()).to_owned();
    Some((PART.captures_iter(&found[1]).map(part).collect(), found.get(2).map_or(0, |m| m.len())))
}

/// The names a script writes to the file `variable` names: on the line itself or in a `{ … } >> "$variable"`.
fn written_names(script: &str, variable: &Regex) -> Vec<String> {
    let mut found = Vec::new();
    let mut group: Option<Vec<String>> = None;
    for line in script.lines().filter(|l| !l.trim_start().starts_with('#')) {
        let written: Vec<String> = WRITTEN.captures_iter(line).map(|c| c[1].to_owned()).collect();
        let writes = variable.is_match(line);
        if GROUP_START.is_match(line) {
            group = Some(Vec::new());
        }
        if group.is_some() && GROUP_END.is_match(line) {
            let inside = group.take().unwrap_or_default();
            if writes {
                found.extend(inside.into_iter().chain(written));
            }
        } else if writes {
            found.extend(written);
        } else if let Some(group) = &mut group {
            group.extend(written);
        }
    }
    found
}

/// The mapping, sequence or scalar in a value, past its anchor and tag.
fn value_in(node: Node<'_>) -> Option<Node<'_>> {
    if !matches!(node.kind(), "document" | "block_node" | "flow_node") {
        return Some(node);
    }
    let mut cursor = node.walk();
    let last = node.named_children(&mut cursor).filter(|n| !matches!(n.kind(), "anchor" | "tag" | "comment")).last();
    value_in(last?)
}

fn scalar_text(text: &str, node: Option<Node<'_>>) -> String {
    let Some(node) = node else { return String::new() };
    let source = &text[node.byte_range()];
    match node.kind() {
        "double_quote_scalar" | "single_quote_scalar" => {
            source.get(1..source.len().saturating_sub(1)).unwrap_or_default().to_owned()
        }
        "block_scalar" => source.split_once('\n').map_or("", |(_, body)| body).to_owned(),
        "plain_scalar" => source.to_owned(),
        _ => String::new(),
    }
}

fn key_of(text: &str, pair: Node<'_>) -> Option<String> {
    Some(scalar_text(text, value_in(pair.child_by_field_name("key")?)))
}

/// The pairs of a mapping; the value is `None` after a bare `key:`.
fn pairs<'t>(text: &str, node: Option<Node<'t>>) -> Vec<(String, Option<Node<'t>>)> {
    let Some(node) = node.filter(|n| matches!(n.kind(), "block_mapping" | "flow_mapping")) else { return Vec::new() };
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|n| matches!(n.kind(), "block_mapping_pair" | "flow_pair"))
        .filter_map(|pair| Some((key_of(text, pair)?, pair.child_by_field_name("value").and_then(value_in))))
        .collect()
}

fn is_item(node: Node<'_>) -> bool {
    node.kind() == "block_sequence_item"
        || node.kind() != "comment" && node.is_named() && node.parent().is_some_and(|p| p.kind() == "flow_sequence")
}

fn items(node: Option<Node<'_>>) -> Vec<Option<Node<'_>>> {
    let Some(node) = node.filter(|n| matches!(n.kind(), "block_sequence" | "flow_sequence")) else {
        return Vec::new();
    };
    let mut cursor = node.walk();
    let mut out = Vec::new();
    for item in node.named_children(&mut cursor).filter(|n| is_item(*n)) {
        let inner = if item.kind() == "block_sequence_item" { item.named_child(0) } else { Some(item) };
        out.push(inner.and_then(value_in));
    }
    out
}

/// The keys and item numbers that lead to `node`; `None` inside a key.
fn path_to(text: &str, node: Node<'_>) -> Option<Vec<String>> {
    let mut path = Vec::new();
    let mut at = node;
    loop {
        if is_item(at) {
            let mut index = 0;
            let mut before = at.prev_named_sibling();
            while let Some(b) = before {
                index += is_item(b) as usize;
                before = b.prev_named_sibling();
            }
            path.push(index.to_string());
        }
        let Some(parent) = at.parent() else { break };
        if matches!(parent.kind(), "block_mapping_pair" | "flow_pair") {
            if parent.child_by_field_name("key") == Some(at) {
                return None;
            }
            path.push(key_of(text, parent)?);
        }
        at = parent;
    }
    path.reverse();
    Some(path)
}

/// The path of the scalar `at` is in or after on the same line, and the scalar's text up to `at`; no text after a bare
/// `key:`.
fn scalar_before<'a>(text: &'a str, root: Node<'_>, at: usize) -> Option<(Vec<String>, &'a str)> {
    let line = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let end = line + text[line..at].trim_end().len();
    let scalar_at = |at: usize| {
        let mut node = root.descendant_for_byte_range(at.checked_sub(1)?, at)?;
        loop {
            match node.kind() {
                "plain_scalar" | "double_quote_scalar" | "single_quote_scalar" | "block_scalar" => return Some(node),
                ":" if node.parent().is_some_and(|p| matches!(p.kind(), "block_mapping_pair" | "flow_pair")) => {
                    return Some(node);
                }
                "comment" => return None,
                _ => node = node.parent()?,
            }
        }
    };
    let node = scalar_at(at).or_else(|| scalar_at(end))?;
    let path = path_to(text, node)?;
    let from = match node.kind() {
        ":" => return Some((path, "")),
        "block_scalar" => node.start_byte() + text[node.start_byte()..at].find('\n')? + 1,
        "plain_scalar" => node.start_byte(),
        // After the closing quote.
        _ if node.end_byte() <= at && node.end_byte() - node.start_byte() > 1 => {
            let source = &text[node.byte_range()];
            if source.as_bytes().first() == source.as_bytes().last() {
                return None;
            }
            node.start_byte() + 1
        }
        _ => node.start_byte() + 1,
    };
    Some((path, text.get(from..at)?))
}

/// What the file itself says about the contexts at one place in it.
struct Declarations<'t> {
    text: &'t str,
    root: Option<Node<'t>>,
    path: &'t [String],
    file: File,
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

impl<'t> Declarations<'t> {
    /// The value under `path`, whose steps are keys and item numbers.
    fn at(&self, path: &[&str]) -> Option<Node<'t>> {
        let mut node = self.root;
        for step in path {
            node = if node?.kind().ends_with("sequence") {
                items(node).get(step.parse::<usize>().ok()?).copied()?
            } else {
                pairs(self.text, node).into_iter().find(|(k, _)| k == step)?.1
            };
        }
        node
    }

    fn keys(&self, path: &[&str]) -> Vec<String> {
        pairs(self.text, self.at(path)).into_iter().map(|(k, _)| k).collect()
    }

    /// The job the expression is in, as a path, with `rest` after it.
    fn in_job<'a>(&'a self, rest: &[&'a str]) -> Vec<&'a str> {
        let job = if self.path.first().is_some_and(|p| p == "jobs") { 2.min(self.path.len()) } else { 0 };
        self.path[..job].iter().map(String::as_str).chain(rest.iter().copied()).collect()
    }

    fn inside(&self, path: &[&str]) -> bool {
        self.path.len() >= path.len() && path.iter().zip(self.path).all(|(a, b)| a == b)
    }

    /// The steps that ran before: those above in a step, all of them in what is read after the steps.
    fn steps(&self) -> Vec<Vec<(String, Option<Node<'t>>)>> {
        let list = if self.file == File::Action { vec!["runs", "steps"] } else { self.in_job(&["steps"]) };
        let own = self.inside(&list).then(|| self.path.get(list.len())?.parse().ok()).flatten().unwrap_or(usize::MAX);
        items(self.at(&list)).into_iter().take(own).map(|step| pairs(self.text, step)).collect()
    }

    fn of_step(&self, step: &[(String, Option<Node<'t>>)], key: &str) -> String {
        scalar_text(self.text, step.iter().find(|(k, _)| k == key).and_then(|(_, v)| *v))
    }

    /// The variables of the workflow, the job and the step, but not of the `env:` the expression is in, and the ones
    /// earlier steps set.
    fn env(&self) -> Vec<String> {
        let mut scopes = vec![vec!["env"], self.in_job(&["env"])];
        if let Some(step) = self.path.iter().position(|p| p == "steps") {
            let step = &self.path[..(step + 2).min(self.path.len())];
            scopes.push(step.iter().map(String::as_str).chain(["env"]).collect());
        }
        let mut found: Vec<String> =
            scopes.iter().filter(|scope| !self.inside(scope)).flat_map(|scope| self.keys(scope)).collect();
        found.extend(self.steps().iter().flat_map(|step| written_names(&self.of_step(step, "run"), &ENV)));
        found
    }

    fn matrix(&self) -> Vec<String> {
        let matrix = pairs(self.text, self.at(&self.in_job(&["strategy", "matrix"])));
        let include = matrix.iter().find(|(k, _)| k == "include").and_then(|(_, v)| *v);
        let added = items(include).into_iter().flat_map(|item| pairs(self.text, item)).map(|(k, _)| k);
        let own = matrix.iter().map(|(k, _)| k.clone()).filter(|k| k != "include" && k != "exclude");
        own.chain(added).collect()
    }

    fn needs(&self) -> Vec<String> {
        let needs = self.at(&self.in_job(&["needs"]));
        if needs.is_some_and(|n| n.kind().ends_with("sequence")) {
            return items(needs).into_iter().map(|n| scalar_text(self.text, n)).collect();
        }
        vec![scalar_text(self.text, needs)]
    }

    fn inputs(&self) -> Vec<String> {
        match self.file {
            File::Action => self.keys(&["inputs"]),
            File::Workflow => ["workflow_dispatch", "workflow_call"]
                .iter()
                .flat_map(|event| self.keys(&["on", event, "inputs"]))
                .collect(),
        }
    }

    fn job_outputs(&self, name: &str) -> Vec<String> {
        let job = self.keys(&["jobs"]).into_iter().find(|key| same(key, name));
        job.map(|job| self.keys(&["jobs", &job, "outputs"])).unwrap_or_default()
    }

    /// The properties of the object at `path`.
    fn properties(&self, path: &[&str]) -> Vec<String> {
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        match *path {
            ["env"] => self.env(),
            ["inputs"] => self.inputs(),
            ["jobs"] => self.keys(&["jobs"]),
            ["matrix"] => self.matrix(),
            ["needs"] => self.needs(),
            ["secrets"] => {
                let mut names = list(&["GITHUB_TOKEN"]);
                names.extend(self.keys(&["on", "workflow_call", "secrets"]));
                names
            }
            ["steps"] => self.steps().iter().map(|step| self.of_step(step, "id")).collect(),
            ["steps", _] => list(&["conclusion", "outcome", "outputs"]),
            ["needs" | "jobs", _] => list(&["outputs", "result"]),
            ["github", event] if same(event, "event") => {
                let inputs = self.keys(&["on", "workflow_dispatch"]).iter().any(|k| k == "inputs");
                if inputs { list(&["inputs"]) } else { Vec::new() }
            }
            ["github", event, inputs] if same(event, "event") && same(inputs, "inputs") => {
                self.keys(&["on", "workflow_dispatch", "inputs"])
            }
            ["job", services] if same(services, "services") => self.keys(&self.in_job(&["services"])),
            ["job", services, _] if same(services, "services") => list(&["id", "network", "ports"]),
            ["needs" | "jobs", job, outputs] if same(outputs, "outputs") => self.job_outputs(job),
            ["steps", id, outputs] if same(outputs, "outputs") => {
                let step = self.steps().into_iter().find(|step| same(&self.of_step(step, "id"), id));
                step.map(|step| written_names(&self.of_step(&step, "run"), &OUTPUT)).unwrap_or_default()
            }
            _ => {
                let path = path.join(".").to_ascii_lowercase();
                let known = PROPERTIES.iter().find(|(object, _)| *object == path);
                known.map(|(_, names)| names.split_whitespace().map(str::to_owned).collect()).unwrap_or_default()
            }
        }
    }
}

/// What completes at `at`; with nothing typed yet only when `explicit`ly asked.
pub fn complete(text: &str, at: usize, file: File, explicit: bool) -> Option<Completion> {
    crate::smartkeys::parsed("yaml", text, |tree| {
        let (path, before) = scalar_before(text, tree, at)?;
        let key = path.join("/");
        let rows = if file == File::Action { &ACTION } else { &WORKFLOW };
        let contexts: Vec<&str> = rows.iter().find(|(path, _)| path.is_match(&key))?.1.split_whitespace().collect();
        if contexts.is_empty() {
            return None;
        }
        let start = expression_start(before, CONDITION.is_match(&key))?;
        let (object, typed) = reference(&before[start..])?;
        if typed == 0 && object.is_empty() && !explicit {
            return None;
        }
        let mut cursor = tree.walk();
        let document = tree.named_children(&mut cursor).find(|n| n.kind() == "document");
        let mut items: Vec<Item> = Vec::new();
        if let Some((context, rest)) = object.split_first() {
            let context = context.to_lowercase();
            if !contexts.contains(&context.as_str()) {
                return None;
            }
            let object: Vec<&str> = std::iter::once(context.as_str()).chain(rest.iter().map(String::as_str)).collect();
            let declared = Declarations { text, root: document.and_then(value_in), path: &path, file };
            for name in declared.properties(&object).into_iter().filter(|n| NAME.is_match(n)) {
                let item = Item::Property(name);
                if !items.contains(&item) {
                    items.push(item);
                }
            }
        } else {
            items.extend(contexts.iter().map(|c| Item::Context(c.to_string())));
            items.extend(functions(&key, file));
        }
        (!items.is_empty()).then_some(Completion { range: at - typed..at, items })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORKFLOW: &str = "on:\n  workflow_dispatch:\n    inputs:\n      level: {}\n  workflow_call:\n    secrets:\n      KEY: {}\nenv:\n  TOP: 1\njobs:\n  build:\n    outputs:\n      version: x\n    runs-on: x\n  test:\n    needs: [build]\n    strategy:\n      matrix:\n        os: [a, b]\n        include:\n          - extra: 1\n    services:\n      redis: {}\n    env:\n      JOB: 1\n    steps:\n      - id: first\n        run: |\n          echo \"one=1\" >> $GITHUB_OUTPUT\n          {\n            echo 'two<<EOF'\n          } >> \"$GITHUB_OUTPUT\"\n          echo \"SET=1\" >> $GITHUB_ENV\n      - id: second\n        if: @if\n        run: @run\n      - id: third\n";

    fn names(found: Option<Completion>) -> Vec<String> {
        let name = |item| match item {
            Item::Context(n) | Item::Property(n) => n,
            Item::Function(n, _) => format!("{n}()"),
        };
        found.map(|c| c.items.into_iter().map(name).collect()).unwrap_or_default()
    }

    /// The names offered at `|` in the `run:` (or with `place` `@if`, the `if:`) of the second step.
    fn at(place: &str, value: &str) -> Vec<String> {
        let marked = WORKFLOW.replace(place, value).replace("@if", "true").replace("@run", "make");
        let at = marked.find(value).unwrap() + value.find('|').unwrap();
        let mut text = marked;
        text.remove(at);
        names(complete(&text, at, File::Workflow, false))
    }

    #[test]
    fn properties_come_from_the_file() {
        assert_eq!(at("@run", "echo ${{ steps.| }}"), ["first"]);
        assert_eq!(at("@run", "echo ${{ steps.first.| }}"), ["conclusion", "outcome", "outputs"]);
        assert_eq!(at("@run", "echo ${{ steps.first.outputs.| }}"), ["one", "two"]);
        assert_eq!(at("@run", "echo ${{ needs.| }}"), ["build"]);
        assert_eq!(at("@run", "echo ${{ needs['build'].outputs.v| }}"), ["version"]);
        assert_eq!(at("@run", "echo ${{ matrix.| }}"), ["os", "extra"]);
        assert_eq!(at("@run", "echo ${{ env.| }}"), ["TOP", "JOB", "SET"]);
        assert_eq!(at("@run", "echo ${{ inputs.| }}"), ["level"]);
        assert_eq!(at("@run", "echo ${{ github.event.inputs.| }}"), ["level"]);
        assert_eq!(at("@run", "echo ${{ secrets.| }}"), ["GITHUB_TOKEN", "KEY"]);
        assert_eq!(at("@run", "echo ${{ job.services.| }}"), ["redis"]);
        assert_eq!(at("@run", "echo ${{ runner.o| }}")[4], "os");
    }

    #[test]
    fn contexts_and_functions_are_offered_where_github_allows_them() {
        let run = at("@run", "echo ${{ g| }}");
        assert!(run.contains(&"secrets".into()) && run.contains(&"hashFiles()".into()));
        assert!(!run.contains(&"always()".into()), "{run:?}");
        let condition = at("@if", "a|");
        assert!(condition.contains(&"always()".into()) && !condition.contains(&"secrets".into()), "{condition:?}");
        for none in ["echo g|", "echo ${{ 'g| }}", "echo ${{ a }} g|", "echo ${{ | }}", "\"${{ g }}\" # ${{ g|"] {
            assert_eq!(at("@run", none), [] as [&str; 0], "{none}");
        }
        assert_eq!(at("@if", "secrets.|"), [] as [&str; 0], "no secrets in a condition");
    }

    #[test]
    fn a_block_script_and_a_bare_key_complete_too() {
        let script = at("@run", ">-\n          a\n          ${{ steps.| }}");
        assert_eq!(script, ["first"]);
        let text = "jobs:\n  a:\n    if: \n    steps: []\n";
        let found = names(complete(text, text.find("if: ").unwrap() + 4, File::Workflow, true));
        assert!(found.contains(&"github".into()), "{found:?}");
    }

    #[test]
    fn an_action_knows_its_inputs_and_steps() {
        let text = "inputs:\n  who: {}\nruns:\n  using: composite\n  steps:\n    - id: a\n      run: x\n    - run: echo ${{ inputs. }}\n      if: ${{ steps. }}\n";
        let at = |mark: &str| names(complete(text, text.find(mark).unwrap() + mark.len(), File::Action, false));
        assert_eq!(at("inputs."), ["who"]);
        assert_eq!(at("steps."), ["a"]);
        assert_eq!(file(Path::new("/r/a/action.yml")), Some(File::Action));
        assert_eq!(file(Path::new("/r/.github/workflows/action.yml")), Some(File::Workflow));
        assert_eq!(file(Path::new("/r/a.yml")), None);
    }
}
