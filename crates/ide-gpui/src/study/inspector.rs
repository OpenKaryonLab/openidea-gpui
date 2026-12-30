//! On-demand, cancellable local data views. The worker lifetime is the request lifetime.
use super::*;
use crate::backend::Backend;
use gpui_kit::component::{
    Disableable as _,
    input::{Input, InputState},
};
use gpui_kit::prelude::FluentBuilder as _;
use ide_core::{CancellationToken, IdeError, IdeResult};
use serde::Deserialize;
use std::{path::PathBuf, process::Stdio, time::Duration};

#[derive(Default, Deserialize)]
struct ResultPage {
    status: String,
    rows: Vec<[String; 3]>,
    #[serde(default)]
    total: usize,
    #[serde(default)]
    columns: String,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Mode {
    Genome,
    Variants,
}

impl Mode {
    fn title(self) -> &'static str {
        match self {
            Self::Genome => "Genome Browser",
            Self::Variants => "Variant Filter",
        }
    }
}

#[derive(Clone, Default)]
struct Query {
    values: Vec<String>,
    offset: usize,
}

async fn inspect(
    mode: Mode,
    path: PathBuf,
    q: Query,
    output: Option<PathBuf>,
    cancel: CancellationToken,
) -> IdeResult<ResultPage> {
    let worker = match mode {
        Mode::Genome => include_str!("genome.py"),
        Mode::Variants => include_str!("variants.py"),
    };
    let tmp = tempfile::Builder::new().prefix("kf-view-").tempdir()?;
    let search = std::env::var_os("PATH").unwrap_or_default();
    let python = if cfg!(target_os = "linux") && Path::new("/usr/bin/python3").is_file() {
        PathBuf::from("/usr/bin/python3")
    } else {
        ide_core::process::find_executable(if cfg!(windows) { "python" } else { "python3" }, &search)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| IdeError::unavailable("Install Python 3 to open this view"))?
    };
    let mut command = tokio::process::Command::new(python);
    ide_core::process::prepare(command.as_std_mut());
    command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .current_dir(tmp.path())
        .env("TMPDIR", tmp.path())
        .env("SQLITE_TMPDIR", tmp.path())
        .args(["-I", "-B", "-c", worker])
        .arg(path)
        .args(q.values);
    // Keep ownership of pending exports here. A cancelled worker cannot run
    // Python finally blocks and must not leave a partial file in the project.
    let staging = if let Some(target) = output.as_ref() {
        let parent = target.parent().ok_or_else(|| IdeError::invalid("Missing export folder"))?;
        let name = target.file_name().ok_or_else(|| IdeError::invalid("Missing export name"))?;
        if target.try_exists()? {
            return Err(IdeError::invalid("Choose a new file to export"));
        }
        let dir = tempfile::Builder::new().prefix(".kf-export-").tempdir_in(parent)?;
        let file = dir.path().join(name);
        Some((dir, file))
    } else {
        None
    };
    if mode == Mode::Variants {
        command
            .arg(q.offset.to_string())
            .arg(staging.as_ref().map_or(Path::new(""), |s| s.1.as_path()))
            .arg(tmp.path());
    }
    let out = tokio::select! {
        _=cancel.cancelled()=>return Err(IdeError::cancelled()),
        result=tokio::time::timeout(Duration::from_secs(90),command.output())=>result.map_err(|_|IdeError::unavailable("Data viewer timed out"))??,
    };
    if !out.status.success() {
        return Err(IdeError::invalid(String::from_utf8_lossy(&out.stderr).chars().take(800).collect::<String>()));
    }
    let page = serde_json::from_slice(&out.stdout).map_err(|e| IdeError::invalid(e.to_string()))?;
    if let (Some((_, file)), Some(target)) = (&staging, output) {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        std::fs::hard_link(file, target)?;
    }
    Ok(page)
}

struct Viewer {
    backend: Backend,
    root: PathBuf,
    path: PathBuf,
    mode: Mode,
    fields: Vec<(&'static str, Entity<InputState>)>,
    page: ResultPage,
    applied: Option<Query>,
    selected: Option<usize>,
    stop: Option<CancellationToken>,
    message: String,
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(token) = self.stop.take() {
            token.cancel();
        }
    }
}

impl Viewer {
    fn submit(&mut self, q: Query, output: Option<PathBuf>, cx: &mut Context<Self>) {
        if let Some(old) = self.stop.take() {
            old.cancel();
        }
        let token = CancellationToken::new();
        self.stop = Some(token.clone());
        self.message = "Reading local file…".into();
        let (mode, path, root) = (self.mode, self.path.clone(), self.root.clone());
        let request = q.clone();
        let export = output.is_some();
        let cancel = token.clone();
        let task = self.backend.call_trusted(cx, move |host, w| async move {
            if host.project_root(&w)? != root {
                return Err(IdeError::invalid("Project changed"));
            }
            inspect(mode, path, request, output, cancel).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if token.is_cancelled() {
                    return;
                }
                this.stop = None;
                match result {
                    Ok(page) => {
                        this.message = if export { "Export completed".into() } else { String::new() };
                        this.page = page;
                        this.applied = Some(q);
                        this.selected = None;
                    }
                    Err(e) => this.message = e.message,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        let values = self.fields.iter().map(|(_, i)| i.read(cx).value().trim().to_owned()).collect();
        self.submit(Query { values, offset: 0 }, None, cx);
    }

    fn export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(q) = self.applied.clone() else { return };
        let dialog = cx.prompt_for_new_path(self.path.parent().unwrap_or(&self.root), Some("selection.tsv"));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(target))) = dialog.await {
                this.update(cx, |this, cx| this.submit(q, Some(target), cx)).ok();
            }
        })
        .detach();
    }

    fn zoom(&mut self, larger: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(q) = &self.applied else {
            return;
        };
        let Some((name, range)) = q.values[0].split_once(':') else {
            return;
        };
        let text = range.replace(',', "");
        let Some((a, b)) = text.split_once('-') else {
            return;
        };
        let (Ok(a), Ok(b)) = (a.parse::<u64>(), b.parse::<u64>()) else {
            return;
        };
        let width = if larger { ((b - a + 1) * 2).min(1_000_000) } else { (b - a + 1).div_ceil(2) };
        let left = ((a + b) / 2).saturating_sub((width - 1) / 2).max(1);
        let text = format!("{name}:{left}-{}", left + width - 1);
        self.fields[0].1.update(cx, |s, cx| s.set_value(text, window, cx));
        self.apply(cx);
    }

    fn navigation(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut bar = div().flex().flex_wrap().gap_1();
        let busy = self.stop.is_some();
        if self.mode == Mode::Genome {
            for (id, label, larger) in [("genome-in", "Zoom in", false), ("genome-out", "Zoom out", true)] {
                bar = bar.child(
                    Button::new(id)
                        .small()
                        .label(label)
                        .disabled(busy || self.applied.is_none())
                        .on_click(cx.listener(move |this, _, w, cx| this.zoom(larger, w, cx))),
                );
            }
        } else {
            let at = self.applied.as_ref().map_or(0, |q| q.offset);
            for (id, label, start) in [
                ("vcf-first", "First", 0),
                ("vcf-prev", "Previous", at.saturating_sub(100)),
                ("vcf-next", "Next", at + 100),
            ] {
                bar = bar.child(
                    Button::new(id)
                        .small()
                        .label(label)
                        .disabled(busy || start == at || start >= self.page.total)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(mut q) = this.applied.clone() {
                                q.offset = start;
                                this.submit(q, None, cx);
                            }
                        })),
                );
            }
            bar = bar
                .child(Button::new("vcf-preset").small().label("PASS only").disabled(busy).on_click(cx.listener(
                    |this, _, window, cx| {
                        this.fields[0].1.update(cx, |s, cx| s.set_value("FILTER=PASS", window, cx));
                        this.apply(cx);
                    },
                )))
                .child(
                    Button::new("vcf-save")
                        .debug_selector(|| "vcf-save".into())
                        .small()
                        .label("Export all…")
                        .disabled(busy || self.applied.is_none())
                        .on_click(cx.listener(|this, _, w, cx| this.export(w, cx))),
                );
        }
        bar.into_any_element()
    }
}
impl Render for Viewer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let busy = self.stop.is_some();
        let fields = self.fields.iter().map(|(label, input)| {
            div()
                .flex()
                .gap_1()
                .items_center()
                .child(div().w(px(100.)).child(*label))
                .child(div().flex_1().min_w_0().child(Input::new(input).small()))
        });
        let toolbar = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .child(
                Button::new("inspect-apply")
                    .debug_selector(|| "inspect-apply".into())
                    .small()
                    .label(if self.mode == Mode::Genome { "Query locus" } else { "Apply" })
                    .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
            )
            .child(Button::new("inspect-stop").small().label("Stop").disabled(!busy).on_click(cx.listener(
                |this, _, _, cx| {
                    if let Some(t) = this.stop.take() {
                        t.cancel();
                    }
                    this.message = "Stopped".into();
                    cx.notify();
                },
            )))
            .child(self.navigation(cx));
        let span = self
            .page
            .status
            .split_once(':')
            .and_then(|(_, s)| s.split_whitespace().next())
            .and_then(|s| s.split_once('-'))
            .and_then(|(a, b)| Some((a.parse::<u32>().ok()?, b.parse::<u32>().ok()?)));
        let rows = self.page.rows.iter().enumerate().map(|(i, row)| {
            let text = if self.mode == Mode::Genome {
                format!("{}–{}  {}", row[0], row[1], row[2])
            } else {
                format!("{}   {}", row[0], row[1])
            };
            let mut item = div()
                .debug_selector(move || format!("inspect-row-{i}"))
                .id(("inspect-row", i))
                .cursor_pointer()
                .border_b_1()
                .border_color(p.border)
                .when(self.selected == Some(i), |d| d.bg(p.tab_selected))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.selected = Some(i);
                    cx.notify();
                }));
            if let Some((a, b)) = span {
                let norm = |s: &str| s.parse::<u32>().unwrap_or(a).clamp(a, b) - a;
                let width = (b - a + 1) as f32;
                let left = norm(&row[0]);
                let len = norm(&row[1]).saturating_sub(left) + 1;
                item = item.child(
                    div().relative().h(px(6.)).child(
                        div()
                            .absolute()
                            .left(relative(left as f32 / width))
                            .w(relative(len as f32 / width))
                            .min_w(px(1.))
                            .h(px(5.))
                            .bg(p.accent),
                    ),
                );
            }
            item.child(div().truncate().child(text))
        });
        let mut view = div()
            .debug_selector(|| "study-inspector".into())
            .size_full()
            .flex()
            .flex_col()
            .p_2()
            .gap_1()
            .bg(p.island)
            .text_color(p.fg)
            .child(div().truncate().child(self.path.display().to_string()))
            .children(fields)
            .child(toolbar)
            .child(div().text_color(p.warning).child(self.message.clone()))
            .child(self.page.status.clone());
        if let Some((a, b)) = span {
            view = view.child(
                div()
                    .flex()
                    .justify_between()
                    .children((0..=4).map(|i| div().child((a + (b - a) * i / 4).to_string()))),
            );
        } else if let Some(q) = &self.applied {
            view = view
                .child(div().truncate().child(format!("Applied · {}   Sort · {}", q.values[0], q.values[2])))
                .child(div().id("vcf-columns").max_h(px(48.)).overflow_y_scroll().child(self.page.columns.clone()));
        }
        view.child(
            div()
                .id(("inspect-data", self.applied.as_ref().map_or(0, |q| q.offset)))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .children(rows),
        )
        .when_some(self.selected.and_then(|i| self.page.rows.get(i)), |d, row| {
            d.child(div().id("inspect-detail").max_h(px(120.)).overflow_scroll().child(row[2].clone()))
        })
    }
}

impl Workspace {
    pub fn choose_inspector(&mut self, variants: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(root) = self.project().filter(|p| p.trusted).map(|p| p.root.clone()) else {
            return;
        };
        if self.backend.host.remote_link().is_some() {
            return self
                .overlay()
                .update(cx, |o, cx| o.notify(Level::Info, "Open a local project to inspect data", cx));
        }
        let mode = if variants { Mode::Variants } else { Mode::Genome };
        let dialog = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(mode.title().into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = dialog.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            this.update_in(cx, |this, window, cx| {
                if this.project().is_none_or(|p| !p.trusted || p.root != root) {
                    return;
                }
                let backend = this.backend.clone();
                let title = format!("{} · {}", mode.title(), path.file_name().unwrap_or_default().to_string_lossy());
                let key = format!("{}-{path:?}", mode.title());
                this.editors().update(cx, |area, cx| {
                    area.open_extra(
                        &key,
                        title,
                        "db-table",
                        |cx| {
                            cx.new(|cx| {
                                let labels = if variants {
                                    vec![
                                        ("Condition", "FIELD=value && FIELD>=number"),
                                        ("Columns", "Comma-separated field names"),
                                        ("Sort", "Field name or -field for descending"),
                                    ]
                                } else {
                                    vec![("Locus", "Name:start-end")]
                                };
                                let fields = labels
                                    .into_iter()
                                    .map(|(label, hint)| {
                                        (label, cx.new(|cx| InputState::new(window, cx).placeholder(hint)))
                                    })
                                    .collect();
                                let mut view = Viewer {
                                    backend,
                                    root,
                                    path,
                                    mode,
                                    fields,
                                    page: Default::default(),
                                    selected: None,
                                    applied: None,
                                    stop: None,
                                    message: String::new(),
                                };
                                if variants {
                                    view.apply(cx);
                                }
                                view
                            })
                            .into()
                        },
                        cx,
                    );
                });
            })
            .ok();
        })
        .detach();
    }
}
