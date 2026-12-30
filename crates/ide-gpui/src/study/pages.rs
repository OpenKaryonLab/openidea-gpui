//! A single page and one forward-only decoder per open tab.
use super::stream::{SIZE, Stream};
use super::*;
use gpui_kit::component::Disableable as _;
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

struct Pages {
    path: PathBuf,
    reader: Option<Stream>,
    stop: Option<Arc<AtomicBool>>,
    rows: Vec<Vec<String>>,
    more: bool,
    offset: usize,
    error: Option<String>,
}

impl Drop for Pages {
    fn drop(&mut self) {
        if let Some(flag) = &self.stop {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

impl Pages {
    fn load(&mut self, start: usize, cx: &mut Context<Self>) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.stop = Some(stop.clone());
        let path = self.path.clone();
        let reader = self.reader.take().filter(|s| start != 0 && s.offset == start);
        self.error = None;
        cx.spawn(async move |this, cx| {
            let flag = stop.clone();
            let result = cx
                .background_spawn(async move {
                    let mut stream = match reader {
                        Some(r) => r,
                        None => Stream::open(&path)?,
                    };
                    let (rows, more) = stream.read(start, &flag)?;
                    Ok::<_, String>((rows, more, stream))
                })
                .await;
            this.update(cx, |this, cx| {
                if !this.stop.as_ref().is_some_and(|s| Arc::ptr_eq(s, &stop)) {
                    return;
                }
                this.stop = None;
                match result {
                    Ok((rows, more, stream)) => {
                        this.offset = start;
                        this.rows = rows;
                        this.more = more;
                        this.reader = more.then_some(stream);
                    }
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for Pages {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let busy = self.stop.is_some();
        let info = if busy {
            "Reading…".to_string()
        } else if self.rows.is_empty() {
            "No records".into()
        } else {
            format!("Rows {}–{} · up to 12 fields, 100 characters each", self.offset + 1, self.offset + self.rows.len())
        };
        let bar = div()
            .flex()
            .gap_2()
            .items_center()
            .child(
                Button::new("record-prev")
                    .small()
                    .label("Previous")
                    .disabled(busy || self.offset == 0)
                    .on_click(cx.listener(|this, _, _, cx| this.load(this.offset.saturating_sub(SIZE), cx))),
            )
            .child(
                Button::new("record-next")
                    .debug_selector(|| "record-next".into())
                    .small()
                    .label("Next")
                    .disabled(busy || !self.more)
                    .on_click(cx.listener(|this, _, _, cx| this.load(this.offset + SIZE, cx))),
            )
            .child(Button::new("record-stop").small().label(if busy { "Cancel" } else { "Reload" }).on_click(
                cx.listener(|this, _, _, cx| {
                    if let Some(stop) = this.stop.take() {
                        stop.store(true, Ordering::Relaxed);
                        this.error = Some("Cancelled".into());
                        cx.notify();
                    } else {
                        this.load(0, cx);
                    }
                }),
            ))
            .child(info);
        let body = div().id(("records-scroll", self.offset)).flex_1().min_h_0().overflow_scroll().children(
            self.rows.iter().enumerate().map(|(i, row)| {
                div()
                    .flex()
                    .gap_2()
                    .py_1()
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().flex_none().w(px(76.)).child((self.offset + i + 1).to_string()))
                    .children(row.iter().map(|v| div().flex_none().w(px(224.)).truncate().child(v.clone())))
            }),
        );
        div()
            .debug_selector(|| "record-view".into())
            .size_full()
            .flex()
            .flex_col()
            .gap_2()
            .bg(p.island)
            .text_color(p.fg)
            .p_2()
            .child(bar)
            .children(self.error.as_ref().map(|e| div().text_color(p.warning).child(e.clone())))
            .child(body)
    }
}

impl Workspace {
    pub fn choose_records(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.backend.host.remote_link().is_some() {
            return self
                .overlay()
                .update(cx, |o, cx| o.notify(Level::Info, "Open a local project to browse data files", cx));
        }
        let Some(root) = self.project().filter(|p| p.trusted).map(|p| p.root.clone()) else {
            return;
        };
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open data file (plain or gzip)".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await
                && let Some(path) = paths.into_iter().next()
            {
                this.update(cx, |this, cx| {
                    if this.project().is_some_and(|p| p.trusted && p.root == root) {
                        this.open_pages(path, cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    pub(super) fn open_pages(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let key = format!("records-file-{path:?}");
        let title = format!("{} · Records", path.file_name().unwrap_or_default().to_string_lossy());
        self.editors().update(cx, |area, cx| {
            area.open_extra_beside(
                &key,
                title,
                "db-table",
                |cx| {
                    cx.new(|cx| {
                        let mut pages = Pages {
                            path,
                            reader: None,
                            stop: None,
                            rows: Vec::new(),
                            more: false,
                            offset: 0,
                            error: None,
                        };
                        pages.load(0, cx);
                        pages
                    })
                    .into()
                },
                cx,
            )
        });
    }
}
