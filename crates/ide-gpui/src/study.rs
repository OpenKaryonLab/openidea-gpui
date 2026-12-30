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
mod dot;
mod inspector;
mod pages;
mod slurm;
mod stream;
actions!(study, [NewStudy, PreviewDot, PreviewRecords, OpenRecords, SlurmJobs, GenomeBrowser, VariantFilter]);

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
    let upper = name.to_ascii_uppercase();
    !name.is_empty()
        && name.len() <= 96
        && name.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
        && !matches!(upper.as_str(), "CON" | "NUL" | "PRN" | "AUX")
        && !matches!(upper.as_bytes(), [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9'])
}

const STUDIES: [(&str, &str); 4] = [
    ("Blank study with notebook", "empty"),
    ("Study with a Nextflow example", "flow"),
    ("Study with a Snakemake example", "snake"),
    ("Study with an R table example", "counts"),
];

impl Workspace {
    pub fn new_study(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.project().filter(|p| p.trusted) else { return };
        if self.backend.host.remote_link().is_some() {
            return self
                .overlay()
                .update(cx, |o, cx| o.notify(Level::Info, "Open a local project to create a study", cx));
        }
        let root = p.root.clone();
        let items = TEMPLATES
            .iter()
            .map(|(label, file, _)| Item::new(*label).detail(format!("New folder / {file}")))
            .chain(STUDIES.iter().map(|(label, _)| Item::new(*label).detail("README, data folder and notebook")))
            .collect();
        let weak = cx.weak_entity();
        self.chooser().update(cx, |c, cx| {
            c.show(
                "New Study from Template",
                "Select a local template",
                items,
                false,
                move |picked, window, cx| {
                    let Picked::Item(i) = picked else { return };
                    let (label,file,content,example)=if let Some(&(label,file,content))=TEMPLATES.get(i){
                        (label,file,content,None)
                    } else {
                        let (label,example)=STUDIES[i-TEMPLATES.len()];
                        (label,"README.md","",Some(example))
                    };
                    let (target, root) = (weak.clone(), root.clone());
                    let prompt = Prompt {
                        title: label.into(),
                        body: if example.is_some() {
                            "Create a new study folder, including notes, data and an unexecuted notebook. Choose its name.".into()
                        } else {format!("Create {file} in a new project subfolder. Choose its name.")},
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
                                        let dir = root.join(&name);
                                        let task = ws.backend.call_trusted(cx, move |host, w| async move {
                                            if host.project_root(&w)? != root {
                                                return Err(ide_core::IdeError::invalid("The project changed"));
                                            }
                                            let path = dir.join(file);
                                            if let Some(example)=example {
                                                return host.blocking(move || {
                                                    let request=ide_scaffold::CreateRequest {
                                                        generator:"scientific-study".into(),location:root.into(),name,git:false,
                                                        values:[("example".to_string(),example.to_string())].into(),tool_dirs:Vec::new(),
                                                    };
                                                    let dir=ide_scaffold::create(&request,&ide_core::CancellationToken::new(),&|_|{})?;
                                                    Ok(dir.join("README.md"))
                                                }).await;
                                            }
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
        if d.state.read(cx).text().len() > 4_000_000 {
            return self.overlay().update(cx, |o, cx| o.notify(Level::Warning, "DOT file exceeds 4 MB", cx));
        }
        let text = d.text(cx);
        let id = doc.entity_id();
        let key = format!("dot-{id:?}");
        let title = format!("{} · Diagram", d.path.file_name().unwrap_or_default().to_string_lossy());
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { Graph::parse(&text) }).await;
            this.update(cx, |this, cx| {
                if this.active_editor(cx).is_none_or(|active| active.entity_id() != id) {
                    return;
                }
                this.show_graph(&key, title, result, cx);
            })
            .ok();
        })
        .detach();
    }

    fn show_graph(&mut self, key: &str, title: String, result: Result<Graph, &'static str>, cx: &mut Context<Self>) {
        match result {
            Ok(graph) => self.editors().update(cx, |area, cx| {
                if let Some(view) = area.extra(key).and_then(|v| v.downcast::<Graph>().ok()) {
                    view.update(cx, |g, cx| {
                        *g = graph;
                        cx.notify()
                    });
                    area.open_extra_beside(key, title, "db-table", |_| view.into(), cx);
                } else {
                    area.open_extra_beside(key, title, "db-table", |cx| cx.new(|_| graph).into(), cx)
                }
            }),
            Err(why) => self.overlay().update(cx, |o, cx| o.notify(Level::Warning, why, cx)),
        }
    }
}

#[derive(Default)]
struct Graph {
    zoom: i8,
    names: Vec<String>,
    edges: Vec<(usize, usize)>,
    levels: Vec<usize>,
}
const SIMPLE: &str = "Preview supports simple digraph pipelines with node names and -> edges";
impl Render for Graph {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let mut nodes = div().relative().flex_none();
        let mut ports = Vec::new();
        let mut lanes = vec![0; self.names.len()];
        let scale = 1.25_f32.powi(i32::from(self.zoom));
        let width = 156. * scale;
        for (i, name) in self.names.iter().enumerate() {
            let level = self.levels[i];
            let x = 16. + lanes[level] as f32 * (width + 16. * scale);
            lanes[level] += 1;
            let y = 12. + level as f32 * 84. * scale;
            let tip = name.clone();
            ports.push((x + width / 2., y));
            nodes = nodes.child(
                div()
                    .absolute()
                    .id(("node", i))
                    .tooltip(move |window, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx)
                    })
                    .text_size(px(13. * scale))
                    .left(px(x))
                    .top(px(y))
                    .w(px(width))
                    .h(px(36. * scale))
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
                    line.move_to(at(x, y + 36. * scale));
                    line.line_to(at(x, y + 48. * scale));
                    line.line_to(at(tx, ty - 12. * scale));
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
        let w = 32. + lanes.iter().max().copied().unwrap_or(1) as f32 * (width + 16. * scale);
        let h = 24. + 84. * scale * (1 + self.levels.iter().max().copied().unwrap_or(0)) as f32;
        let control = |id: &'static str, label: &'static str, delta: i8| {
            Button::new(id).small().label(label).on_click(cx.listener(move |this, _, _, cx| {
                this.zoom = if delta == 0 { 0 } else { (this.zoom + delta).clamp(-4, 4) };
                cx.notify();
            }))
        };
        let toolbar = div()
            .flex()
            .gap_2()
            .items_center()
            .p_2()
            .child(control("zoom-less", "−", -1))
            .child(control("zoom-default", "Actual size", 0))
            .child(control("zoom-more", "+", 1))
            .child(format!("{:.0}% · {} nodes · {} edges", scale * 100., self.names.len(), self.edges.len()));
        div()
            .debug_selector(|| "study-graph".into())
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .child(toolbar)
            .child(
                div()
                    .id("study-graph")
                    .min_h_0()
                    .flex_1()
                    .overflow_scroll()
                    .child(nodes.w(px(w)).h(px(h)).child(lines)),
            )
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
        for s in ["a [image=\"foo\"]", "a [label=<b>]", "a [label=\"open]"] {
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
        assert!(!folder("com1"));
        assert!(!folder("NUL"));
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
