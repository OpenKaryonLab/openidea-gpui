//! YAML code intelligence on `fixtures/yaml` with the real yaml-language-server and its
//! SchemaStore schemas: diagnostics, completion, hover, the Structure view, Reformat Code and
//! navigation, through the `ops` the app's commands call.
//!
//! `#[ignore]`d: they need yaml-language-server on the PATH (the version in
//! `.github/tool-versions.env`, `npm i -g yaml-language-server@<version>`) and network access to
//! the schemas. `cargo test -p ide-host --test yaml_e2e -- --ignored`

mod common;

use ide_core::{DocId, IdeEvent, Pos, Range, RequestId};
use ide_host::{Host, HostConfig, ops};
use ide_lsp::types::{FormatOptions, GotoKind, HighlightKind};
use std::collections::BTreeSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WINDOW: &str = "main";
/// The first answer waits for the server to start and SchemaStore's catalog to download.
const WARM_UP: Duration = Duration::from_secs(60);

type Events = Arc<Mutex<Vec<IdeEvent>>>;

struct Yaml {
    host: Arc<Host>,
    root: PathBuf,
    events: Events,
    _tmp: tempfile::TempDir,
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// With `YAML_LANGUAGE_SERVER` set (CI sets it from `.github/tool-versions.env`), the server on the
/// PATH must be that version, so the suite does not pass against another one.
fn check_server_version() {
    static CHECKED: std::sync::Once = std::sync::Once::new();
    CHECKED.call_once(|| {
        let Ok(pinned) = std::env::var("YAML_LANGUAGE_SERVER") else { return };
        let out = std::process::Command::new("yaml-language-server")
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .output()
            .expect("yaml-language-server is not on the PATH");
        let found = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        assert_eq!(found, pinned, "yaml-language-server on the PATH is not the pinned version");
    });
}

fn utf16_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

impl Yaml {
    /// A copy of the fixture with `files` added, open in a fresh host.
    async fn start(files: &[(&str, &str)]) -> Self {
        Self::start_in("yaml", files).await
    }

    /// [`Self::start`] with the project copy at `folder` in a fresh temporary folder.
    async fn start_in(folder: &str, files: &[(&str, &str)]) -> Self {
        check_server_version();
        // yaml-language-server matches SchemaStore globs (`**/.github/workflows/*.yml`) without
        // dot segments, so the copy must not live under a `.tmpXYZ` folder.
        let tmp = tempfile::Builder::new().prefix("yaml-e2e-").tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let root = base.join(folder);
        let dotted = base
            .components()
            .filter_map(|c| c.as_os_str().to_str())
            .find(|c| c.starts_with('.') && *c != "." && *c != "..");
        assert!(dotted.is_none(), "the temporary folder {} is under a dot-folder", base.display());
        copy_dir(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/yaml"), &root);
        for (path, text) in files {
            let path = root.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let events: Events = Arc::default();
        let host = Arc::new(Host::new(HostConfig {
            sink_for: Box::new({
                let events = events.clone();
                move |_| {
                    let events = events.clone();
                    Arc::new(move |e: IdeEvent| events.lock().unwrap().push(e))
                }
            }),
            ..common::host_config(&base.join("app"))
        }));
        host.trust.decide(&root, true, false).unwrap();
        host.open_project(WINDOW, &root).unwrap();
        Yaml { host, root, events, _tmp: tmp }
    }

    fn fail(&self, check: &str, message: impl std::fmt::Display) -> ! {
        let servers = ops::lsp::lsp_servers(&self.host, WINDOW).unwrap_or_default();
        let servers: Vec<String> = servers.iter().map(|s| format!("{} ({:?})", s.name, s.status)).collect();
        panic!("yaml — {check}: {message}\nservers: {servers:?}")
    }

    /// Retries `f` until it succeeds; on timeout, fails with its last answer.
    async fn retry<T, D: std::fmt::Debug, F: Future<Output = Result<T, D>>>(
        &self,
        check: &str,
        mut f: impl FnMut() -> F,
    ) -> T {
        let deadline = Instant::now() + WARM_UP;
        loop {
            let last = match f().await {
                Ok(v) => return v,
                Err(last) => last,
            };
            if Instant::now() > deadline {
                self.fail(check, format_args!("timed out after {WARM_UP:?}; last answer: {last:?}"));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    async fn doc(&self, file: &str) -> (DocId, String) {
        let info = ops::doc::doc_open(&self.host, WINDOW, self.root.join(file)).await.unwrap();
        let info = ops::doc::doc_snapshot(&self.host, WINDOW, info.id).await.unwrap();
        (info.id, info.text)
    }

    /// `word` on the first line of `file` containing `line` (the `nth` match of the word there).
    async fn at(&self, file: &str, line: &str, word: &str) -> (DocId, Pos) {
        let (doc, text) = self.doc(file).await;
        let (n, content) = text
            .lines()
            .enumerate()
            .find(|(_, l)| l.contains(line))
            .unwrap_or_else(|| panic!("{file}: no line containing {line:?}"));
        let col = content.find(word).unwrap_or_else(|| panic!("{file}: {word:?} not on {content:?}"));
        (doc, Pos::new(n as u32, utf16_len(&content[..col])))
    }

    fn line_of(text: &str, line: &str) -> u32 {
        text.lines().position(|l| l.contains(line)).unwrap_or_else(|| panic!("no line containing {line:?}")) as u32
    }

    /// The latest diagnostics of `file` contain one whose message contains `message`.
    async fn diagnostic(&self, file: &str, message: &str) -> ide_core::Diagnostic {
        let _ = self.doc(file).await;
        let path = self.root.join(file);
        self.retry("diagnostics", || async {
            let events = self.events.lock().unwrap();
            let latest = events.iter().rev().find_map(|e| match e {
                IdeEvent::Diagnostics { path: p, items, .. } if **p == *path => Some(items.clone()),
                _ => None,
            });
            match latest {
                Some(items) => match items.iter().find(|d| d.message.contains(message)) {
                    Some(d) => Ok(d.clone()),
                    None => Err(items.iter().map(|d| d.message.clone()).collect::<Vec<_>>()),
                },
                None => Err(vec![]),
            }
        })
        .await
    }

    /// Diagnostics of `file` once the server has published them, with none containing `message`.
    async fn no_diagnostic(&self, file: &str, message: &str) {
        let _ = self.doc(file).await;
        let path = self.root.join(file);
        let items = self
            .retry("diagnostics published", || async {
                let events = self.events.lock().unwrap();
                events
                    .iter()
                    .rev()
                    .find_map(|e| match e {
                        IdeEvent::Diagnostics { path: p, items, .. } if **p == *path => Some(items.clone()),
                        _ => None,
                    })
                    .ok_or("none yet")
            })
            .await;
        // A second publication may follow the schema download; give it a moment.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let events = self.events.lock().unwrap();
        let latest = events
            .iter()
            .rev()
            .find_map(|e| match e {
                IdeEvent::Diagnostics { path: p, items, .. } if **p == *path => Some(items.clone()),
                _ => None,
            })
            .unwrap_or(items);
        if let Some(d) = latest.iter().find(|d| d.message.contains(message)) {
            self.fail("no diagnostic", format_args!("{file} reports {:?}", d.message));
        }
    }

    async fn completion(&self, doc: DocId, pos: Pos) -> Vec<String> {
        ops::lsp::lsp_completion(&self.host, WINDOW, RequestId(3), doc, pos, None, ops::Channel::new(|_| {}))
            .await
            .map(|l| l.items.into_iter().map(|i| i.label).collect())
            .unwrap_or_default()
    }

    async fn hover(&self, doc: DocId, pos: Pos) -> String {
        match ops::lsp::lsp_hover(&self.host, WINDOW, RequestId(2), doc, pos).await {
            Ok(Some(h)) => h.contents.value,
            _ => String::new(),
        }
    }

    /// Types `insert` at the end of `doc`.
    async fn append(&self, doc: DocId, insert: &str) {
        let snap = ops::doc::doc_snapshot(&self.host, WINDOW, doc).await.unwrap();
        let at = utf16_len(&snap.text);
        let change = ide_core::TextChange { from: at, to: at, insert: insert.into() };
        let changes = ide_core::ChangeSet { changes: vec![change] };
        ops::doc::doc_edit(&self.host, WINDOW, doc, snap.version, changes).await.unwrap();
    }

    async fn outline(&self, file: &str) -> Result<Vec<ide_core::OutlineItem>, String> {
        let (doc, _) = self.doc(file).await;
        ops::doc::doc_outline(&self.host, WINDOW, doc).await.map_err(|e| format!("{e:?}"))
    }

    async fn definition(&self, doc: DocId, pos: Pos) -> Vec<(String, Range)> {
        ops::lsp::lsp_goto(&self.host, WINDOW, doc, pos, GotoKind::Definition)
            .await
            .map(|found| {
                found
                    .into_iter()
                    .map(|l| {
                        let path = Path::new(&*l.path).strip_prefix(&self.root).unwrap_or(&l.path).to_path_buf();
                        (path.to_string_lossy().replace('\\', "/"), l.range)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

fn outline_names(items: &[ide_core::OutlineItem], out: &mut BTreeSet<String>) {
    for item in items {
        out.insert(item.name.clone());
        outline_names(&item.children, out);
    }
}

const BROKEN_WORKFLOW: &str = "name: Lint\non: push\njobs:\n  lint:\n    runs-on: ubuntu-latest\n    timeout-minutes: soon\n    steps:\n      - run: echo lint\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server and network access to SchemaStore"]
async fn schema_diagnostics_completion_and_hover() {
    let y = Yaml::start(&[(".github/workflows/lint.yml", BROKEN_WORKFLOW)]).await;

    let d = y.diagnostic(".github/workflows/lint.yml", "Incorrect type").await;
    assert_eq!(d.range.start.line, 5, "the type error is on `timeout-minutes: soon`: {d:?}");
    y.no_diagnostic(".github/workflows/ci.yml", "Incorrect type").await;

    let (doc, pos) = y.at(".github/workflows/ci.yml", "runs-on: ubuntu-latest", "runs-on").await;
    let shown = y
        .retry("hover", || async { Some(y.hover(doc, pos).await).filter(|h| h.contains("GitHub Workflow")).ok_or(()) })
        .await;
    assert!(shown.contains("machine to run the job on"), "{shown}");

    // A key typed at job level is completed from the workflow schema.
    let (doc, text) = y.doc(".github/workflows/ci.yml").await;
    let line = Yaml::line_of(&text, "name: Build");
    let version = ops::doc::doc_snapshot(&y.host, WINDOW, doc).await.unwrap().version;
    let start: usize = text.lines().take(line as usize + 1).map(|l| l.len() + 1).sum();
    let at = utf16_len(&text[..start]);
    let change = ide_core::TextChange { from: at, to: at, insert: "    ti\n".into() };
    ops::doc::doc_edit(&y.host, WINDOW, doc, version, ide_core::ChangeSet { changes: vec![change] }).await.unwrap();
    let labels = y
        .retry("completion", || async {
            let labels = y.completion(doc, Pos::new(line + 1, 6)).await;
            if labels.iter().any(|l| l == "timeout-minutes") { Ok(labels) } else { Err(labels) }
        })
        .await;
    assert!(labels.iter().any(|l| l == "timeout-minutes"), "{labels:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server and network access to the Compose schema"]
async fn compose_schema_reports_a_wrong_type() {
    let y = Yaml::start(&[("compose.yaml", "services:\n  web:\n    image: nginx\n    ports: 80\n")]).await;
    let d = y.diagnostic("compose.yaml", "Incorrect type").await;
    assert_eq!(d.range.start.line, 3, "{d:?}");
    y.no_diagnostic("docker-compose.yml", "Incorrect type").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn structure_and_formatting() {
    let y = Yaml::start(&[("messy.yaml", "# kept\nroot:\n    child:   1\n    list:\n    -   a\n")]).await;

    let (doc, _) = y.doc(".github/workflows/ci.yml").await;
    let shown = y
        .retry("structure", || async {
            let mut names = BTreeSet::new();
            if let Ok(items) = ops::doc::doc_outline(&y.host, WINDOW, doc).await {
                outline_names(&items, &mut names);
            }
            if ["jobs", "build", "test", "steps", "runs-on"].iter().all(|n| names.contains(*n)) {
                Ok(names)
            } else {
                Err(names)
            }
        })
        .await;
    assert!(shown.contains("release"), "{shown:?}");

    let (doc, before) = y.doc("messy.yaml").await;
    let options = FormatOptions { tab_size: 2, insert_spaces: true, on_save: false, tool: None };
    let formatted = y
        .retry("format", || async {
            match ops::lsp::lsp_format(&y.host, WINDOW, doc, None, options.clone()).await {
                Ok(edits) if !edits.is_empty() => {
                    let mut document = ide_text::Document::new(&before);
                    document.apply_edits(&edits).map(|_| document.text()).map_err(|e| format!("{e:?}"))
                }
                other => Err(format!("{other:?}")),
            }
        })
        .await;
    assert_eq!(formatted, "# kept\nroot:\n  child: 1\n  list:\n    - a\n");
}

fn names(line: u32, col: u32, len: u32) -> Range {
    Range::new(Pos::new(line, col), Pos::new(line, col + len))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn anchors_and_aliases_navigate_highlight_and_rename() {
    let y = Yaml::start(&[]).await;
    // `defaults: &defaults` on line 1, `<<: *defaults` on lines 6 and 10.
    let anchor = names(1, 11, 8);
    let aliases = [names(6, 7, 8), names(10, 7, 8)];

    let (doc, pos) = y.at("config.yaml", "<<: *defaults", "defaults").await;
    assert_eq!(y.definition(doc, pos).await, vec![("config.yaml".to_owned(), anchor)], "the alias names its anchor");

    let pos = Pos::new(anchor.start.line, anchor.start.col + 2);
    let shown = ops::lsp::lsp_document_highlights(&y.host, WINDOW, doc, pos).await.unwrap();
    let shown: Vec<_> = shown.into_iter().map(|h| (h.range, h.kind)).collect();
    assert_eq!(
        shown,
        vec![(anchor, HighlightKind::Write), (aliases[0], HighlightKind::Read), (aliases[1], HighlightKind::Read)]
    );

    let partial = ops::Channel::new(|_| {});
    let usages =
        ops::lsp::lsp_references(&y.host, WINDOW, RequestId(4), doc, pos, false, true, false, partial).await.unwrap();
    let usages: Vec<_> = usages.locations.into_iter().map(|l| l.range).collect();
    assert_eq!(usages, aliases.to_vec(), "Find Usages lists the aliases");

    // Rename is the server's: the anchor and both aliases change together.
    let (doc, before) = y.doc("config.yaml").await;
    let renamed = y
        .retry("rename", || async {
            let renamed = ops::lsp::lsp_rename(&y.host, WINDOW, RequestId(5), doc, aliases[1].start, "base".into())
                .await
                .map_err(|e| format!("{e:?}"))?;
            let edits: Vec<_> = renamed
                .edit
                .files
                .into_iter()
                .flat_map(|f| match f {
                    ide_core::FileEdit::Edit { edits, .. } => edits,
                    _ => Vec::new(),
                })
                .collect();
            if edits.is_empty() { Err("no edits".to_owned()) } else { Ok(edits) }
        })
        .await;
    let mut document = ide_text::Document::new(&before);
    document.apply_edits(&renamed).unwrap();
    let after = document.text();
    assert!(after.contains("defaults: &base\n") && after.matches("<<: *base\n").count() == 2, "{after}");
}

const CLOUDFORMATION: &str = "AWSTemplateFormatVersion: \"2010-09-09\"\nResources:\n  Bucket:\n    Type: AWS::S3::Bucket\nOutputs:\n  Name:\n    Value: !Ref Bucket\n  Arn:\n    Value: !GetAtt Bucket.Arn\n  Url:\n    Value: !Sub \"https://${Bucket}.s3.amazonaws.com\"\n";

const BROKEN_DEPLOYMENT: &str = "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: api\nspec:\n  replicas: two\n  selector:\n    matchLabels:\n      app: api\n  template:\n    metadata:\n      labels:\n        app: api\n    spec:\n      containers:\n        - name: api\n          image: api:1\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server and network access to the Kubernetes schema"]
async fn custom_tags_and_kubernetes_schema_by_content() {
    let y = Yaml::start(&[("infra/template.yaml", CLOUDFORMATION), ("k8s/api.yaml", BROKEN_DEPLOYMENT)]).await;
    y.no_diagnostic(".gitlab-ci.yml", "Unresolved tag").await;
    y.no_diagnostic("infra/template.yaml", "Unresolved tag").await;

    let d = y.diagnostic("k8s/api.yaml", "Incorrect type").await;
    assert_eq!(d.range.start.line, 5, "`replicas: two`: {d:?}");
    let (doc, pos) = y.at("k8s/deployment.yaml", "replicas: 2", "replicas").await;
    let shown = y
        .retry("hover from the Kubernetes schema", || async {
            Some(y.hover(doc, pos).await).filter(|h| h.contains("desired pods")).ok_or(())
        })
        .await;
    assert!(!shown.is_empty());
}

fn child<'a>(items: &'a [ide_core::OutlineItem], name: &str) -> Option<&'a ide_core::OutlineItem> {
    items.iter().find(|i| i.name == name)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn structure_has_a_node_per_document_and_names_sequence_items() {
    let y = Yaml::start(&[]).await;
    let documents = y
        .retry("documents", || async {
            let items = y.outline("k8s/deployment.yaml").await?;
            let names: Vec<String> = items.iter().map(|i| i.name.clone()).collect();
            if names == ["Deployment web", "Service web"] { Ok(items) } else { Err(format!("{names:?}")) }
        })
        .await;
    let replicas = child(&documents[0].children, "spec").and_then(|s| child(&s.children, "replicas"));
    assert_eq!(replicas.and_then(|r| r.detail.as_deref()), Some("2"), "{documents:#?}");
    assert_eq!(documents[1].range.start.line, 18, "the Service starts after `---`");

    let steps = y
        .retry("steps", || async {
            let items = y.outline(".github/workflows/ci.yml").await?;
            let steps = child(&items, "jobs")
                .and_then(|j| child(&j.children, "build"))
                .and_then(|b| child(&b.children, "steps"))
                .map(|s| s.children.iter().map(|i| i.name.clone()).collect::<Vec<_>>());
            if steps.as_ref().is_some_and(|s| s.iter().any(|n| n == "Build")) {
                Ok(steps)
            } else {
                Err(format!("{steps:?}"))
            }
        })
        .await;
    assert_eq!(steps.unwrap(), ["0", "Build"], "the unnamed checkout step keeps its index");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server and network access to SchemaStore"]
async fn workflow_jobs_navigate_complete_and_link_local_actions() {
    let y = Yaml::start(&[]).await;
    const CI: &str = ".github/workflows/ci.yml";
    let (_, text) = y.doc(CI).await;
    let build = names(Yaml::line_of(&text, "  build:"), 2, 5);

    let (doc, pos) = y.at(CI, "needs: [build, test]", "build").await;
    assert_eq!(y.definition(doc, pos).await, vec![(CI.to_owned(), build)], "`needs` names the job");

    let partial = ops::Channel::new(|_| {});
    let usages = ops::lsp::lsp_references(&y.host, WINDOW, RequestId(6), doc, build.start, false, true, false, partial)
        .await
        .unwrap();
    let lines: Vec<u32> = usages.locations.iter().map(|l| l.range.start.line).collect();
    assert_eq!(lines, [Yaml::line_of(&text, "needs: build"), pos.line], "Find Usages of the job lists its `needs`");

    let (doc, pos) = y.at(CI, "uses: ./.github/actions/publish", "./").await;
    let found = y.definition(doc, Pos::new(pos.line, pos.col + 4)).await;
    assert_eq!(found, vec![(".github/actions/publish/action.yml".to_owned(), Range::default())]);

    // A new job's `needs: [` offers the other jobs.
    let (doc, text) = y.doc(CI).await;
    let version = ops::doc::doc_snapshot(&y.host, WINDOW, doc).await.unwrap().version;
    let at = utf16_len(&text);
    let insert = "  lint:\n    runs-on: ubuntu-latest\n    needs: [build, ";
    let change = ide_core::TextChange { from: at, to: at, insert: insert.into() };
    ops::doc::doc_edit(&y.host, WINDOW, doc, version, ide_core::ChangeSet { changes: vec![change] }).await.unwrap();
    let end = Pos::new(text.lines().count() as u32 + 2, 19);
    let labels = y
        .retry("needs completion", || async {
            let labels = y.completion(doc, end).await;
            if labels.iter().any(|l| l == "test") { Ok(labels) } else { Err(labels) }
        })
        .await;
    assert!(labels.iter().any(|l| l == "release"), "{labels:?}");
    assert!(!labels.iter().any(|l| l == "build" || l == "lint"), "listed and own jobs are left out: {labels:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn gitlab_jobs_navigate_complete_and_link_includes() {
    let y = Yaml::start(&[
        ("ci/main.gitlab-ci.yml", "include:\n  - local: /ci/lint.yml\n  - remote: https://example.com/x.yml\n"),
        ("ci/lint.yml", "lint:\n  script: [cargo clippy]\n"),
    ])
    .await;
    const CI: &str = ".gitlab-ci.yml";
    let (_, text) = y.doc(CI).await;
    let rust = names(Yaml::line_of(&text, ".rust:"), 0, 5);
    let build = names(Yaml::line_of(&text, "build:"), 0, 5);

    let (doc, pos) = y.at(CI, "extends: .rust", ".rust").await;
    assert_eq!(y.definition(doc, pos).await, vec![(CI.to_owned(), rust)], "`extends` names the hidden job");
    let (doc, pos) = y.at(CI, "!reference [build, script]", "build").await;
    assert_eq!(y.definition(doc, pos).await, vec![(CI.to_owned(), build)], "`!reference` names its job");
    let (doc, pos) = y.at(CI, "needs: [build]", "build").await;
    assert_eq!(y.definition(doc, pos).await, vec![(CI.to_owned(), build)]);

    let partial = ops::Channel::new(|_| {});
    let usages = ops::lsp::lsp_references(&y.host, WINDOW, RequestId(7), doc, build.start, false, true, false, partial)
        .await
        .unwrap();
    let lines: Vec<u32> = usages.locations.iter().map(|l| l.range.start.line).collect();
    assert_eq!(lines, [Yaml::line_of(&text, "needs: [build]"), Yaml::line_of(&text, "!reference")]);

    let (doc, pos) = y.at("ci/main.gitlab-ci.yml", "local: /ci/lint.yml", "lint").await;
    assert_eq!(y.definition(doc, pos).await, vec![("ci/lint.yml".to_owned(), Range::default())]);
    let (doc, pos) = y.at("ci/main.gitlab-ci.yml", "remote:", "example").await;
    assert!(y.definition(doc, pos).await.iter().all(|(path, _)| !path.ends_with("x.yml")));

    // `extends:` offers the hidden job too; `needs:` only real jobs.
    let (doc, text) = y.doc(CI).await;
    let lines = text.lines().count() as u32;
    y.append(doc, "lint:\n  extends: ").await;
    let extends = y.completion(doc, Pos::new(lines + 1, 11)).await;
    assert!(extends.iter().any(|l| l == ".rust") && extends.iter().any(|l| l == "build"), "{extends:?}");
    y.append(doc, "\n  needs: [").await;
    let needs = y.completion(doc, Pos::new(lines + 2, 10)).await;
    assert!(needs.iter().any(|l| l == "test") && !needs.iter().any(|l| l == ".rust"), "{needs:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn compose_services_navigate_and_complete() {
    let y = Yaml::start(&[(
        "stack.yml",
        "services:\n  app:\n    image: app\n    networks: [front]\nnetworks:\n  front:\n",
    )])
    .await;
    const COMPOSE: &str = "docker-compose.yml";
    let (_, text) = y.doc(COMPOSE).await;
    let db = names(Yaml::line_of(&text, "  db:"), 2, 2);

    let (doc, pos) = y.at(COMPOSE, "      - db", "db").await;
    assert_eq!(y.definition(doc, pos).await, vec![(COMPOSE.to_owned(), db)], "`depends_on` names the service");
    let partial = ops::Channel::new(|_| {});
    let usages = ops::lsp::lsp_references(&y.host, WINDOW, RequestId(8), doc, db.start, false, true, false, partial)
        .await
        .unwrap();
    assert_eq!(usages.locations.iter().map(|l| l.range).collect::<Vec<_>>(), [names(pos.line, 8, 2)]);

    // Compose content under another name, a network this time.
    let (doc, pos) = y.at("stack.yml", "networks: [front]", "front").await;
    assert_eq!(y.definition(doc, pos).await, vec![("stack.yml".to_owned(), names(5, 2, 5))]);

    let (doc, text) = y.doc(COMPOSE).await;
    y.append(doc, "  cache:\n    image: redis\n    depends_on:\n      - ").await;
    let offered = y.completion(doc, Pos::new(text.lines().count() as u32 + 3, 8)).await;
    assert!(offered.iter().any(|l| l == "web") && offered.iter().any(|l| l == "db"), "{offered:?}");
    assert!(!offered.iter().any(|l| l == "cache"), "not the service itself: {offered:?}");
}

const PETSTORE: &str = "openapi: 3.0.3\ninfo:\n  title: Store\n  version: '1'\npaths:\n  /pets:\n    get:\n      respones:\n        default:\n          $ref: common.yaml#/Error\n  /owners:\n    $ref: '#/paths/~1pets'\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn openapi_refs_navigate_within_and_across_files() {
    let y = Yaml::start(&[
        ("api/petstore.yaml", PETSTORE),
        ("api/common.yaml", "Error:\n  type: object\nPet:\n  $ref: openapi.yaml#/components/schemas/Pet\n"),
    ])
    .await;
    const SPEC: &str = "api/openapi.yaml";
    let (_, text) = y.doc(SPEC).await;
    let pet = names(Yaml::line_of(&text, "    Pet:"), 4, 3);

    let (doc, pos) = y.at(SPEC, "$ref: \"#/components/schemas/Pet\"", "Pet").await;
    assert_eq!(y.definition(doc, pos).await, vec![(SPEC.to_owned(), pet)], "a local `$ref` names the component");
    let partial = ops::Channel::new(|_| {});
    let usages = ops::lsp::lsp_references(&y.host, WINDOW, RequestId(9), doc, pet.start, false, true, false, partial)
        .await
        .unwrap();
    let found: Vec<_> = usages
        .locations
        .iter()
        .map(|l| {
            (
                Path::new(&*l.path).strip_prefix(&y.root).unwrap_or(&l.path).to_string_lossy().replace('\\', "/"),
                l.range.start.line,
            )
        })
        .collect();
    assert_eq!(found, [(SPEC.to_owned(), pos.line), ("api/common.yaml".to_owned(), 3)], "the other file's `$ref` too");

    let (doc, pos) = y.at("api/petstore.yaml", "common.yaml#/Error", "Error").await;
    assert_eq!(y.definition(doc, pos).await, vec![("api/common.yaml".to_owned(), names(0, 0, 5))]);
    let (doc, pos) = y.at("api/petstore.yaml", "#/paths/~1pets", "pets").await;
    assert_eq!(y.definition(doc, pos).await, vec![("api/petstore.yaml".to_owned(), names(5, 2, 5))]);
    let (doc, pos) = y.at("api/common.yaml", "openapi.yaml#/components", "components").await;
    assert_eq!(y.definition(doc, pos).await, vec![(SPEC.to_owned(), pet)], "a fragment's `$ref` too");
}

/// A spec named other than `openapi.yaml` gets the OpenAPI schema by its `openapi:` key.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server and network access to schemastore.org and spec.openapis.org"]
async fn openapi_schema_by_content() {
    let y = Yaml::start(&[("api/petstore.yaml", PETSTORE)]).await;
    let d = y.diagnostic("api/petstore.yaml", "respones").await;
    assert_eq!(d.range.start.line, 7, "{d:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn helm_values_follow_the_charts_schema() {
    let y = Yaml::start(&[("charts/web/values-prod.yaml", "replicaCount: one\nimage:\n  tag: 2\n")]).await;
    y.no_diagnostic("charts/web/values.yaml", "Incorrect type").await;
    let d = y.diagnostic("charts/web/values-prod.yaml", "\"integer\"").await;
    assert_eq!(d.range.start.line, 0, "{d:?}");
    let d = y.diagnostic("charts/web/values-prod.yaml", "\"string\"").await;
    assert_eq!(d.range.start.line, 2, "{d:?}");
    let (doc, pos) = y.at("charts/web/values.yaml", "replicaCount: 1", "replicaCount").await;
    let hover = y.hover(doc, pos).await;
    assert!(hover.contains("How many pods run"), "{hover}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn reformat_keeps_comments_and_documents_and_a_selection_says_it_cannot() {
    let text = "# Settings\nfirst:\n    a:   1   # why\n---\nsecond:\n    b:    2\n";
    let y = Yaml::start(&[("indented.yaml", text)]).await;
    let (doc, before) = y.doc("indented.yaml").await;
    let options = FormatOptions { tab_size: 2, insert_spaces: true, on_save: false, tool: None };
    let formatted = y
        .retry("format", || async {
            match ops::lsp::lsp_format(&y.host, WINDOW, doc, None, options.clone()).await {
                Ok(edits) if !edits.is_empty() => {
                    let mut document = ide_text::Document::new(&before);
                    document.apply_edits(&edits).map(|_| document.text()).map_err(|e| format!("{e:?}"))
                }
                other => Err(format!("{other:?}")),
            }
        })
        .await;
    assert_eq!(formatted, "# Settings\nfirst:\n  a: 1 # why\n---\nsecond:\n  b: 2\n");
    // Re-indenting only some lines of a block would change what the YAML means.
    let selection = Range::new(Pos::new(4, 0), Pos::new(5, 10));
    let refused = ops::lsp::lsp_format(&y.host, WINDOW, doc, Some(selection), options).await.unwrap_err();
    assert!(refused.message.contains("doesn't support range formatting"), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server"]
async fn a_per_file_choice_masks_only_that_file_in_a_global_schema() {
    use ide_host::ops::yaml::{SchemaChoice, choose_schema};
    let file = "deploy/ci.yaml";
    let sibling = "deploy/prod.yaml";
    let y = Yaml::start(&[
        (file, "replicas: one\n"),
        (sibling, "replicas: two\n"),
        ("deploy.json", r#"{"type":"object","properties":{"replicas":{"type":"integer"}}}"#),
    ])
    .await;
    ops::project::settings_set(
        &y.host,
        WINDOW,
        ide_workspace::SettingsScope::Global,
        "jsonSchemas".into(),
        serde_json::json!([{"name":"Deploy","schema":"deploy.json","files":["deploy/*.yaml"]}]).to_string(),
    )
    .unwrap();
    y.diagnostic(file, "Incorrect type").await;
    let path = y.root.join(file);
    choose_schema(&y.host, WINDOW, &path, SchemaChoice::NoSchema).unwrap();
    y.no_diagnostic(file, "Incorrect type").await;
    y.diagnostic(sibling, "Incorrect type").await;
    choose_schema(&y.host, WINDOW, &path, SchemaChoice::Automatic).unwrap();
    y.diagnostic(file, "Incorrect type").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server and network access to SchemaStore"]
async fn a_schema_chosen_for_a_file_replaces_the_one_it_has() {
    use ide_host::ops::yaml::{SchemaChoice, choose_schema, chosen_schema, schemas};
    let file = ".github/workflows/lint.yml";
    let y = Yaml::start(&[(file, BROKEN_WORKFLOW)]).await;
    y.diagnostic(file, "Incorrect type").await;
    let (doc, _) = y.doc(file).await;
    let workflow = y
        .retry("schemas", || async {
            let found = schemas(&y.host, WINDOW, doc, false).await.ok().flatten().unwrap_or_default();
            found.into_iter().find(|s| s.label() == "GitHub Workflow").ok_or(())
        })
        .await;
    let all = schemas(&y.host, WINDOW, doc, true).await.unwrap().unwrap();
    assert!(all.first().is_some_and(|s| s.uri == workflow.uri && s.used_for_current_file), "{:?}", all.first());
    assert!(all.iter().any(|s| s.label().contains("GitLab")), "the list holds the SchemaStore catalog: {}", all.len());

    let path = y.root.join(file);
    let published = |message: &'static str, present: bool| {
        let (y, path) = (&y, path.clone());
        async move {
            y.retry("diagnostics after the choice", || async {
                let events = y.events.lock().unwrap();
                let latest = events.iter().rev().find_map(|e| match e {
                    IdeEvent::Diagnostics { path: p, items, .. } if **p == *path => Some(items.clone()),
                    _ => None,
                });
                let messages: Vec<_> = latest.unwrap_or_default().into_iter().map(|d| d.message).collect();
                if messages.iter().any(|m| m.contains(message)) == present { Ok(()) } else { Err(messages) }
            })
            .await
        }
    };
    choose_schema(&y.host, WINDOW, &path, SchemaChoice::NoSchema).unwrap();
    assert_eq!(chosen_schema(&y.host, WINDOW, &path).as_deref(), Some(ide_lsp::NO_SCHEMA_URL));
    published("Incorrect type", false).await;
    let none = y
        .retry("no schema", || async {
            let found = schemas(&y.host, WINDOW, doc, false).await.ok().flatten();
            found.filter(Vec::is_empty).ok_or(())
        })
        .await;
    assert!(none.is_empty());

    let name = workflow.label();
    choose_schema(&y.host, WINDOW, &path, SchemaChoice::Schema { name, uri: workflow.uri.clone() }).unwrap();
    published("Incorrect type", true).await;
    choose_schema(&y.host, WINDOW, &path, SchemaChoice::Automatic).unwrap();
    assert_eq!(chosen_schema(&y.host, WINDOW, &path), None);
    let settings = ops::project::settings_get(&y.host, WINDOW);
    assert!(settings.json_schemas.is_empty(), "{:?}", settings.json_schemas);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs yaml-language-server and network access to SchemaStore"]
async fn under_a_dot_folder_a_schema_is_chosen_in_the_status_bar() {
    use ide_host::ops::yaml::{SchemaChoice, choose_schema, schemas};
    let file = ".github/workflows/lint.yml";
    let y = Yaml::start_in(".dotfiles/ci", &[(file, BROKEN_WORKFLOW)]).await;
    // SchemaStore's `**/.github/workflows/*.yml` does not reach into `.dotfiles`.
    y.no_diagnostic(file, "Incorrect type").await;
    let (doc, _) = y.doc(file).await;
    let found =
        y.retry("schemas", || async { schemas(&y.host, WINDOW, doc, false).await.ok().flatten().ok_or(()) }).await;
    assert!(found.is_empty(), "{found:?}");
    let all = schemas(&y.host, WINDOW, doc, true).await.unwrap().unwrap();
    let workflow = all.into_iter().find(|s| s.label() == "GitHub Workflow").expect("the catalog lists the schema");
    let path = y.root.join(file);
    choose_schema(&y.host, WINDOW, &path, SchemaChoice::Schema { name: workflow.label(), uri: workflow.uri }).unwrap();
    let d = y.diagnostic(file, "Incorrect type").await;
    assert_eq!(d.range.start.line, 5, "{d:?}");
}
