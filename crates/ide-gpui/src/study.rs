//! Optional local study starters and a bounded viewer for simple directed DOT pipelines.
use crate::{
    chooser::{Item, Picked},
    prompt::{Choice, Level, Prompt},
    theme,
    workspace::Workspace,
};
use gpui_kit::component::{Sizable as _, button::Button};
use gpui_kit::*;
use std::path::Path;
mod pages;
mod stream;
actions!(study, [NewStudy, PreviewDot, PreviewRecords, OpenRecords]);

pub fn is_dot(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("dot") || e.eq_ignore_ascii_case("gv"))
}
pub(crate) fn preview_button() -> impl IntoElement {
    Button::new("preview-dot")
        .small()
        .label("Preview DOT Pipeline")
        .on_click(|_, window, cx| window.dispatch_action(Box::new(PreviewDot), cx))
}

const TEMPLATES: [(&str, &str, &str); 6] = [
    (
        "Research notes",
        "README.md",
        "# Research notes\n\n## Question\n\n## Data sources\n\n## Methods\n\n## Results\n\n## Limitations\n",
    ),
    (
        "Notebook",
        "analysis.ipynb",
        r##"{"cells":[{"cell_type":"markdown","id":"intro","metadata":{},"source":["# Analysis"]},{"cell_type":"code","id":"analysis","execution_count":null,"metadata":{},"outputs":[],"source":[]}],"metadata":{"kernelspec":{"display_name":"Python 3","language":"python","name":"python3"}},"nbformat":4,"nbformat_minor":5}
"##,
    ),
    (
        "Pipeline diagram",
        "pipeline.dot",
        "digraph study {\n  input -> validate;\n  validate -> analysis;\n  analysis -> report;\n}\n",
    ),
    ("R analysis", "analysis.R", "# Local analysis\nvalues <- c(1, 2, 3)\nsummary(values)\n"),
    (
        "Snakemake",
        "Snakefile",
        "rule summary:\n    output: \"summary.txt\"\n    run:\n        with open(output[0], \"w\") as report:\n            report.write(\"Study notes\\n\")\n",
    ),
    ("Nextflow", "main.nf", "nextflow.enable.dsl=2\n\nworkflow {\n    Channel.of('Study notes').view()\n}\n"),
];

fn folder(name: &str) -> bool {
    !name.is_empty() && name.len() <= 96 && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}

impl Workspace {
    pub fn new_study(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.project().filter(|p| p.trusted) else { return };
        if self.backend.host.remote_link().is_some() {
            return self
                .overlay()
                .update(cx, |o, cx| o.notify(Level::Info, "Open a local project to create a study", cx));
        }
        let root = p.root.clone();
        let items =
            TEMPLATES.iter().map(|(label, file, _)| Item::new(*label).detail(format!("New folder / {file}"))).collect();
        let weak = cx.weak_entity();
        self.chooser().update(cx, |c, cx| {
            c.show(
                "New Study from Template",
                "Select a local template",
                items,
                false,
                move |picked, window, cx| {
                    let Picked::Item(i) = picked else { return };
                    let (label, file, content) = TEMPLATES[i];
                    let (target, root) = (weak.clone(), root.clone());
                    let prompt = Prompt {
                        title: label.into(),
                        body: format!("Create {file} in a new project subfolder. Choose its name."),
                        input: Some("study".into()),
                        choices: vec![
                            Choice::new("Create", move |value, window, cx| {
                                target
                                    .update(cx, |ws, cx| {
                                        let name = value.unwrap_or_default();
                                        if !folder(&name) {
                                            return ws.overlay().update(cx, |o, cx| {
                                                o.notify(
                                                    Level::Error,
                                                    "Use letters, numbers, underscores or hyphens",
                                                    cx,
                                                )
                                            });
                                        }
                                        if !ws.project().is_some_and(|p| p.root == root && p.trusted) {
                                            return;
                                        }
                                        let dir = root.join(name);
                                        let task = ws.backend.call_trusted(cx, move |host, w| async move {
                                            if host.project_root(&w)? != root {
                                                return Err(ide_core::IdeError::invalid("The project changed"));
                                            }
                                            let path = dir.join(file);
                                            host.blocking(move || {
                                                std::fs::create_dir(dir)
                                                    .map_err(|e| ide_core::IdeError::invalid(e.to_string()))
                                            })
                                            .await?;
                                            ide_host::ops::fs::fs_create_project_file(
                                                &host,
                                                &w,
                                                path.clone(),
                                                ide_core::IpcBytes(content.as_bytes().to_vec()),
                                            )
                                            .await?;
                                            Ok(path)
                                        });
                                        cx.spawn_in(window, async move |this, cx| {
                                            let result = task.await;
                                            this.update_in(cx, |ws, window, cx| match result {
                                                Ok(path) if ws.project().is_some_and(|p| path.starts_with(&p.root)) => {
                                                    ws.open_file(path, None, window, cx)
                                                }
                                                Err(e) => ws
                                                    .overlay()
                                                    .update(cx, |o, cx| o.notify(Level::Error, e.message, cx)),
                                                _ => {}
                                            })
                                            .ok();
                                        })
                                        .detach();
                                    })
                                    .ok();
                            })
                            .primary(),
                            Choice::cancel(),
                        ],
                    };
                    weak.update(cx, |ws, cx| ws.overlay().update(cx, |o, cx| o.ask(prompt, window, cx))).ok();
                },
                window,
                cx,
            )
        });
    }

    pub fn preview_dot(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active_editor(cx) else { return };
        let d = doc.read(cx);
        if !is_dot(&d.path) {
            return;
        }
        let result = if d.state.read(cx).text().len() > 65536 {
            Err("Preview supports up to 64 KiB")
        } else {
            Graph::parse(&d.text(cx))
        };
        let key = format!("dot-{:?}", doc.entity_id());
        let title = format!("{} · Diagram", d.path.file_name().unwrap_or_default().to_string_lossy());
        match result {
            Ok(graph) => self.editors().update(cx, |area, cx| {
                if let Some(view) = area.extra(&key).and_then(|v| v.downcast::<Graph>().ok()) {
                    view.update(cx, |g, cx| {
                        *g = graph;
                        cx.notify()
                    });
                    area.open_extra_beside(&key, title, "db-table", |_| view.into(), cx);
                } else {
                    area.open_extra_beside(&key, title, "db-table", |cx| cx.new(|_| graph).into(), cx)
                }
            }),
            Err(why) => self.overlay().update(cx, |o, cx| o.notify(Level::Warning, why, cx)),
        }
    }
}

#[derive(Default)]
struct Graph {
    names: Vec<String>,
    edges: Vec<(usize, usize)>,
    levels: Vec<usize>,
}
const SIMPLE: &str = "Preview supports simple digraph pipelines with node names and -> edges";
// Split only outside quoted text. Labels can contain separators, URL-like text,
// and escaped quotes. There is deliberately no HTML or external resource loader.
fn statements(body: &str) -> Result<Vec<&str>, &'static str> {
    let mut parts = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let mut start = 0;
        let mut quote = false;
        let mut escaped = false;
        for (i, c) in line.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            match c {
                '\\' if quote => escaped = true,
                '"' => quote = !quote,
                ';' if !quote => {
                    parts.push(line[start..i].trim());
                    start = i + 1;
                }
                '/' if !quote && line[i..].starts_with("//") => {
                    parts.push(line[start..i].trim());
                    start = line.len();
                    break;
                }
                _ => {}
            }
        }
        if quote {
            return Err(SIMPLE);
        }
        parts.push(line[start..].trim());
    }
    parts.retain(|p| !p.is_empty());
    Ok(parts)
}

fn node_label(attrs: &str) -> Result<String, &'static str> {
    let value = attrs
        .trim()
        .strip_suffix(']')
        .and_then(|a| a.trim().strip_prefix("label"))
        .and_then(|a| a.trim().strip_prefix('='))
        .map(str::trim)
        .ok_or(SIMPLE)?;
    let value = value.strip_prefix('"').and_then(|s| s.strip_suffix('"')).ok_or(SIMPLE)?;
    let mut text = String::new();
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '\\' => match chars.next() {
                Some(c @ ('"' | '\\')) => text.push(c),
                _ => return Err(SIMPLE),
            },
            '"' => return Err(SIMPLE),
            c => text.push(c),
        }
    }
    if text.is_empty() || text.len() > 128 || text.chars().any(char::is_control) {
        return Err(SIMPLE);
    }
    Ok(text)
}

impl Graph {
    fn parse(s: &str) -> Result<Self, &'static str> {
        let (prefix, body) = s.trim().strip_suffix('}').and_then(|v| v.split_once('{')).ok_or(SIMPLE)?;
        let mut words = prefix.split_whitespace();
        if words.next() != Some("digraph") || words.count() > 1 {
            return Err(SIMPLE);
        }
        let mut g = Graph::default();
        let mut labels = std::collections::HashMap::new();
        for st in statements(body)? {
            let (st, label) = if let Some((head, attrs)) = st.split_once('[') {
                if head.contains("->") {
                    return Err("Only node labels are supported");
                }
                (head.trim(), Some(node_label(attrs)?))
            } else {
                (st, None)
            };
            let mut last = None;
            for name in st.split("->").map(str::trim) {
                let name = name.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(name);
                if name.is_empty()
                    || name.len() > 96
                    || !name.chars().all(|c| c.is_alphanumeric() || matches!(c, '_' | ' ' | '.' | '-'))
                {
                    return Err(SIMPLE);
                }
                let i = if let Some(i) = g.names.iter().position(|v| v == name) {
                    i
                } else {
                    if g.names.len() >= 128 {
                        return Err("Preview supports up to 128 nodes");
                    }
                    g.names.push(name.to_owned());
                    g.names.len() - 1
                };
                if let Some(from) = last {
                    if g.edges.len() >= 256 {
                        return Err("Preview supports up to 256 edges");
                    }
                    g.edges.push((from, i))
                }
                last = Some(i);
            }
            if let (Some(i), Some(label)) = (last, label) {
                labels.insert(i, label);
            }
        }
        for (i, label) in labels {
            g.names[i] = label;
        }
        if g.names.is_empty() {
            return Err(SIMPLE);
        }
        g.levels = vec![0; g.names.len()];
        for _ in 0..g.names.len() {
            let mut changed = false;
            for &(a, b) in &g.edges {
                if g.levels[b] <= g.levels[a] {
                    g.levels[b] = g.levels[a] + 1;
                    changed = true
                }
            }
            if !changed {
                return Ok(g);
            }
        }
        Err("Pipeline preview requires an acyclic graph")
    }
}

impl Render for Graph {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let mut nodes = div().relative().flex_none();
        let mut ports = Vec::new();
        let mut lanes = vec![0; self.names.len()];
        let width = 156.;
        for (i, name) in self.names.iter().enumerate() {
            let level = self.levels[i];
            let x = 16. + lanes[level] as f32 * (width + 16.);
            lanes[level] += 1;
            let y = 12. + level as f32 * 84.;
            ports.push((x + width / 2., y));
            nodes = nodes.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top(px(y))
                    .w(px(width))
                    .h(px(36.))
                    .rounded_md()
                    .border_1()
                    .border_color(p.border)
                    .bg(p.tab_selected)
                    .px_2()
                    .py_1()
                    .truncate()
                    .child(name.clone()),
            );
        }
        let edges = self.edges.clone();
        let lines = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let at = |x: f32, y: f32| point(bounds.left() + px(x), bounds.top() + px(y));
                for (a, b) in edges {
                    let (x, y) = ports[a];
                    let (tx, ty) = ports[b];
                    let mut line = PathBuilder::stroke(px(1.5));
                    line.move_to(at(x, y + 36.));
                    line.line_to(at(x, y + 48.));
                    line.line_to(at(tx, ty - 12.));
                    line.line_to(at(tx, ty));
                    line.move_to(at(tx - 5., ty - 6.));
                    line.line_to(at(tx, ty));
                    line.line_to(at(tx + 5., ty - 6.));
                    if let Ok(path) = line.build() {
                        window.paint_path(path, p.accent)
                    }
                }
            },
        )
        .absolute()
        .size_full();
        let w = 32. + lanes.iter().max().copied().unwrap_or(1) as f32 * (width + 16.);
        let h = 84. * (1 + self.levels.iter().max().copied().unwrap_or(0)) as f32;
        div()
            .id("study-graph")
            .debug_selector(|| "study-graph".into())
            .size_full()
            .overflow_scroll()
            .bg(p.island)
            .text_color(p.fg)
            .child(div().p_2().child(format!("Snapshot · {} nodes · {} edges", self.names.len(), self.edges.len())))
            .child(nodes.w(px(w)).h(px(h)).child(lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn labels_do_not_change_edges_or_activate_links() {
        let g = Graph::parse(
            r#"digraph {
            # first stage
            a -> b; a [label="One; // literal"]; // comment
            b [label="Two \"quoted\""];
        }"#,
        )
        .unwrap();
        assert_eq!(g.names, ["One; // literal", "Two \"quoted\""]);
        assert_eq!(g.edges, [(0, 1)]);
        for s in ["a [image=\"foo\"]", "a [label=<b>]", "a [label=\"open]", "a -> b [label=\"edge\"]"] {
            assert!(Graph::parse(&format!("digraph {{ {s} }}")).is_err());
        }
    }

    #[test]
    fn layout_branches_and_rejects_cycles_and_invalid_folder_names() {
        let g = Graph::parse("digraph x { input -> one -> out; input -> two -> out; }").unwrap();
        assert_eq!(g.levels, [0, 1, 2, 1]);
        assert!(Graph::parse("digraph { a -> b -> a }").is_err());
        assert!(Graph::parse("digraph { a -> }").is_err());
        assert!(folder("notes_2"));
        assert!(!folder("../x"));
    }
}

// Keep the in-memory snapshot for unsaved and remote buffers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Records {
    Fasta,
    Fastq,
    Table,
}

fn format_of(path: &Path) -> Option<Records> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "fa" | "fasta" | "faa" | "fna" => Some(Records::Fasta),
        "fq" | "fastq" => Some(Records::Fastq),
        "bed" | "vcf" | "gff" | "gff3" | "gtf" | "tsv" | "tab" => Some(Records::Table),
        _ => None,
    }
}
pub fn supports_records(path: &Path) -> bool {
    format_of(path).is_some()
}
pub(crate) fn records_button() -> impl IntoElement {
    Button::new("preview-records")
        .debug_selector(|| "preview-records".into())
        .small()
        .label("Preview records")
        .on_click(|_, window, cx| window.dispatch_action(Box::new(PreviewRecords), cx))
}

const SAMPLE: usize = 64 * 1024;
const RECORD_LIMIT: usize = 100;
fn snippet(s: &str) -> String {
    let mut chars = s.chars();
    let mut text = chars.by_ref().take(100).collect::<String>();
    if chars.next().is_some() {
        text.push('…');
    }
    text
}

struct RecordView {
    rows: Vec<Vec<String>>,
    limited: bool,
    kind: Records,
}
impl RecordView {
    fn parse(kind: Records, input: &str, partial: bool) -> Result<Self, &'static str> {
        let mut rows = Vec::new();
        let mut lines = input.lines().peekable();
        while rows.len() < RECORD_LIMIT {
            let Some(line) = lines.next() else { break };
            if line.is_empty() {
                continue;
            }
            match kind {
                Records::Table => {
                    if line.starts_with('#') {
                        continue;
                    }
                    rows.push(line.split('\t').take(12).map(snippet).collect());
                }
                Records::Fasta => {
                    let id = line
                        .strip_prefix('>')
                        .filter(|id| !id.trim().is_empty())
                        .ok_or("Expected a FASTA header starting with >")?;
                    let mut n = 0;
                    while let Some(s) = lines.next_if(|s| !s.starts_with('>')) {
                        n += s.chars().filter(|c| !c.is_whitespace()).count();
                    }
                    if partial && lines.peek().is_none() {
                        break;
                    }
                    if n == 0 {
                        return Err("Empty FASTA record");
                    }
                    rows.push(vec![snippet(id), n.to_string()]);
                }
                Records::Fastq => {
                    let id = line
                        .strip_prefix('@')
                        .filter(|id| !id.trim().is_empty())
                        .ok_or("Expected a FASTQ header starting with @")?;
                    let (Some(seq), Some(plus), Some(quality)) = (lines.next(), lines.next(), lines.next()) else {
                        if partial {
                            break;
                        }
                        return Err("Incomplete FASTQ record");
                    };
                    if !plus.starts_with('+')
                        || !seq.is_ascii()
                        || !quality.is_ascii()
                        || seq.is_empty()
                        || seq.len() != quality.len()
                    {
                        return Err("Expected four FASTQ lines with matching sequence and quality lengths");
                    }
                    rows.push(vec![snippet(id), seq.len().to_string()]);
                }
            }
        }
        let limited = partial || lines.next().is_some();
        if rows.is_empty() {
            return Err("No complete records in the first 64 KiB");
        }
        Ok(Self { rows, limited, kind })
    }
}
impl Render for RecordView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let scope = if self.limited { "Sample · first 64 KiB / 100 rows" } else { "Snapshot" };
        let label = match self.kind {
            Records::Table => "Tab-separated · first 12 fields",
            Records::Fastq => "FASTQ · ID and length",
            Records::Fasta => "FASTA · ID and length",
        };
        div()
            .id("record-view")
            .debug_selector(|| "record-view".into())
            .size_full()
            .overflow_scroll()
            .bg(p.island)
            .text_color(p.fg)
            .p_2()
            .child(div().py_2().child(format!("{label} · {scope} · {} records", self.rows.len())))
            .children(self.rows.iter().enumerate().map(|(i, row)| {
                div()
                    .flex()
                    .gap_2()
                    .py_1()
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().flex_none().w(px(42.)).child((i + 1).to_string()))
                    .children(row.iter().map(|v| div().flex_none().w(px(224.)).truncate().child(v.clone())))
            }))
    }
}
impl Workspace {
    pub fn preview_records(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active_editor(cx) else { return };
        let d = doc.read(cx);
        let Some(kind) = format_of(&d.path) else { return };
        if !d.is_dirty()
            && self.backend.host.remote_link().is_none()
            && self.project().is_some_and(|p| p.trusted && d.path.starts_with(&p.root))
        {
            return self.open_pages(d.path.clone(), cx);
        }
        let text = d.state.read(cx).text();
        let partial = text.len() > SAMPLE;
        let mut end = text.len().min(SAMPLE);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let sample = text.slice(0..end).to_string();
        let input = if partial { sample.rsplit_once('\n').map_or("", |(complete, _)| complete) } else { &sample };
        let title = format!("{} · Records", d.path.file_name().unwrap_or_default().to_string_lossy());
        let key = format!("records-{:?}", doc.entity_id());
        match RecordView::parse(kind, input, partial) {
            Ok(snapshot) => self.editors().update(cx, |area, cx| {
                if let Some(view) = area.extra(&key).and_then(|v| v.downcast::<RecordView>().ok()) {
                    view.update(cx, |view, cx| {
                        *view = snapshot;
                        cx.notify();
                    });
                    area.open_extra_beside(&key, title, "db-table", |_| view.into(), cx);
                } else {
                    area.open_extra_beside(&key, title, "db-table", |cx| cx.new(|_| snapshot).into(), cx)
                }
            }),
            Err(why) => self.overlay().update(cx, |o, cx| o.notify(Level::Warning, why, cx)),
        }
    }
}

#[cfg(test)]
mod record_tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn bounded_record_samples_never_count_partial_records() {
        let r = RecordView::parse(Records::Fasta, ">one\r\nAB\nC\n>two\nDE\n", true).unwrap();
        assert_eq!(r.rows, [["one", "3"]]);
        assert!(r.limited);
        assert!(RecordView::parse(Records::Fastq, "@one\nABC\n+\n!!", false).is_err());
        assert_eq!(RecordView::parse(Records::Fastq, "@one\nABC\n+\n!!!", false).unwrap().rows, [["one", "3"]]);
        let table = RecordView::parse(Records::Table, &"1\t2\n".repeat(200), false).unwrap();
        assert!(table.limited);
        assert_eq!(table.rows.len(), 100);
    }
}
