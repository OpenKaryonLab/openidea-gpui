//! CSV of the loaded page or a fresh read-only stream, with an explicit spreadsheet-safe mode.
use super::*;
use gpui_kit::component::Selectable as _;

#[derive(Clone, Copy, Default)]
pub(super) struct Options {
    pub open: bool,
    pub null_marker: bool,
    pub utf16: bool,
    pub escape: bool,
}

impl Options {
    pub fn bytes(self, columns: &[String], rows: &[Vec<Option<String>>]) -> Vec<u8> {
        self.batch(columns, rows, true)
    }

    fn batch(self, columns: &[String], rows: &[Vec<Option<String>>], first: bool) -> Vec<u8> {
        if first && !self.escape && !self.null_marker && !self.utf16 {
            return to_csv(columns, rows).into_bytes();
        }
        let field = |s: &str| {
            let formula = s.trim_start().starts_with(['=', '+', '-', '@']) || s.starts_with(['\t', '\r', '\n']);
            if self.escape && formula && !s.parse::<f64>().is_ok_and(f64::is_finite) {
                format!("'{s}")
            } else {
                s.to_owned()
            }
        };
        let mut out = String::new();
        let mut row = |cells: Vec<Option<&str>>| {
            for (i, c) in cells.into_iter().enumerate() {
                if i > 0 {
                    out.push(',')
                }
                match c {
                    None if self.null_marker => out.push_str("\\N"),
                    Some("\\N") if self.null_marker => out.push_str("\"\\N\""),
                    Some(s) => out.push_str(&csv_field(Some(&field(s)))),
                    None => {}
                }
            }
            out.push('\n')
        };
        if first {
            row(columns.iter().map(|s| Some(s.as_str())).collect());
        }
        for cells in rows {
            row(cells.iter().map(|s| s.as_deref()).collect())
        }
        if self.utf16 {
            first.then_some(0xfeff).into_iter().chain(out.encode_utf16()).flat_map(u16::to_le_bytes).collect()
        } else {
            out.into_bytes()
        }
    }
}

use ide_core::{CancellationToken, IdeError, IdeResult};
use tokio::io::AsyncWriteExt as _;

#[derive(Default)]
pub(super) struct Job {
    cancel: Option<CancellationToken>,
    status: Option<String>,
}

impl Job {
    pub fn active(&self) -> bool {
        self.cancel.is_some()
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.cancel();
        }
    }
}

async fn stream(
    db: &ide_db::DbManager,
    id: &str,
    sql: String,
    options: Options,
    path: PathBuf,
    cancel: CancellationToken,
) -> IdeResult<usize> {
    let dir = path.parent().ok_or_else(|| IdeError::invalid("Missing export folder"))?.to_owned();
    let (file, temp) = tokio::task::spawn_blocking(move || tempfile::NamedTempFile::new_in(dir))
        .await
        .map_err(|e| IdeError::internal(e.to_string()))??
        .into_parts();
    let file = std::sync::Arc::new(tokio::sync::Mutex::new(tokio::fs::File::from_std(file)));
    let mut first = true;
    let count = db
        .export_query(id, sql, &cancel, |columns, rows| {
            let names = columns.into_iter().map(|c| c.name).collect::<Vec<_>>();
            let data = options.batch(&names, &rows, std::mem::take(&mut first));
            let file = file.clone();
            async move {
                file.lock().await.write_all(&data).await?;
                Ok(())
            }
        })
        .await?;
    let mut file =
        std::sync::Arc::try_unwrap(file).map_err(|_| IdeError::internal("Export still writing"))?.into_inner();
    file.flush().await?;
    file.sync_all().await?;
    drop(file);
    tokio::task::spawn_blocking(move || {
        if cancel.is_cancelled() {
            return Err(IdeError::cancelled());
        }
        temp.persist(path).map_err(|e| IdeError::from(e.error))?;
        Ok(count)
    })
    .await
    .map_err(|e| IdeError::internal(e.to_string()))?
}

pub(super) fn status<T: 'static>(job: &Job, cx: &Context<T>, get: fn(&mut T) -> &mut Job) -> Option<AnyElement> {
    let message = job.status.clone()?;
    let busy = job.cancel.is_some();
    Some(
        div()
            .flex()
            .gap_2()
            .items_center()
            .px_2()
            .child(message)
            .child(
                Button::new("csv-status")
                    .debug_selector(|| "csv-status".into())
                    .small()
                    .label(if busy { "Cancel export" } else { "Dismiss" })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let job = get(this);
                        if let Some(cancel) = &job.cancel {
                            cancel.cancel();
                            job.status = Some("Cancelling export…".into());
                        } else {
                            job.status = None;
                        }
                        cx.notify();
                    })),
            )
            .into_any_element(),
    )
}

pub(super) fn bar<T: 'static>(
    opts: Options,
    all: Option<(&Backend, &DataSource, String)>,
    job: fn(&mut T) -> &mut Job,
    result: Option<&QueryResult>,
    cx: &Context<T>,
    get: fn(&mut T) -> &mut Options,
    save: fn(&mut T, &mut Window, &mut Context<T>),
) -> AnyElement {
    let count = result.map_or(0, |r| r.rows.len());
    let all = all
        .filter(|(_, source, sql)| ide_db::DbManager::can_export_query(source.driver, sql))
        .map(|(backend, source, sql)| (backend.clone(), source.id.clone(), sql));
    let scope = if result.is_some_and(|r| r.has_more) { "Loaded page only" } else { "Loaded rows" };
    div()
        .id("csv-options")
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .child(format!("{scope} · {count}"))
        .children(
            [("NULL as \\N", opts.null_marker), ("UTF-16 LE", opts.utf16), ("Escape formulas", opts.escape)]
                .into_iter()
                .enumerate()
                .map(|(i, (label, on))| {
                    Button::new(label).small().ghost().label(label).selected(on).on_click(cx.listener(
                        move |this, _, _, cx| {
                            let options = get(this);
                            match i {
                                0 => options.null_marker = !on,
                                1 => options.utf16 = !on,
                                _ => options.escape = !on,
                            }
                            cx.notify()
                        },
                    ))
                }),
        )
        .child(
            Button::new("save-csv")
                .debug_selector(|| "save-csv".into())
                .small()
                .primary()
                .label(if opts.utf16 { "Save UTF-16 LE" } else { "Save UTF-8" })
                .on_click(cx.listener(move |this, _, window, cx| {
                    get(this).open = false;
                    save(this, window, cx);
                    cx.notify()
                })),
        )
        .when_some(all, |d, (backend, id, sql)| {
            d.child(
                Button::new("save-all-csv")
                    .debug_selector(|| "save-all-csv".into())
                    .small()
                    .label("All rows · rerun SELECT read-only")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if job(this).cancel.is_some() {
                            return;
                        }
                        get(this).open = false;
                        let cancel = CancellationToken::new();
                        *job(this) = Job { cancel: Some(cancel.clone()), status: Some("Exporting all rows…".into()) };
                        cx.notify();
                        let (backend, id, sql) = (backend.clone(), id.clone(), sql.clone());
                        let data = backend.dirs.data.clone();
                        let last = crate::session::ui_load::<PathBuf>(&data, EXPORT_KEY).filter(|d| d.is_dir());
                        let asked = cx.prompt_for_new_path(&last.unwrap_or_else(dirs_home), Some("all-rows.csv"));
                        cx.spawn_in(window, async move |this, cx| {
                            let status = if let Ok(Ok(Some(path))) = asked.await {
                                let folder = path.parent().map(Path::to_owned);
                                let token = cancel.clone();
                                let task = cx.update(|_, cx| {
                                    backend.call_trusted(cx, move |host, w| async move {
                                        let db = host.project(&w)?.db.clone();
                                        stream(&db, &id, sql, opts, path, token).await
                                    })
                                });
                                let Ok(task) = task else { return };
                                let result = task.await;
                                Some(match result {
                                    Ok(n) => {
                                        crate::session::ui_store(&data, EXPORT_KEY, &folder);
                                        format!("Exported {n} rows")
                                    }
                                    Err(_) if cancel.is_cancelled() => "Export cancelled".to_owned(),
                                    Err(e) => format!("Export failed: {}", e.message),
                                })
                            } else {
                                None
                            };
                            this.update(cx, |this, cx| {
                                let job = job(this);
                                job.cancel = None;
                                job.status = status;
                                cx.notify();
                            })
                            .ok();
                        })
                        .detach();
                    })),
            )
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{Options, to_csv};

    #[test]
    fn encoding_null_and_spreadsheet_options_do_not_change_plain_csv() {
        let headings = vec!["name".into(), "value".into(), "note".into()];
        let rows = vec![
            vec![Some("é,\"a\"\n".into()), None, Some("  =1+1".into())],
            vec![Some("-12".into()), Some("\\N".into()), Some("@x".into())],
        ];
        assert_eq!(Options::default().bytes(&headings, &rows), to_csv(&headings, &rows).as_bytes());
        let bytes =
            Options { utf16: true, escape: true, null_marker: true, ..Default::default() }.bytes(&headings, &rows);
        assert!(bytes.starts_with(&[255, 254]));
        let decoded = String::from_utf16(
            &bytes[2..].chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(decoded, "name,value,note\n\"é,\"\"a\"\"\n\",\\N,'  =1+1\n-12,\"\\N\",'@x\n");
    }
}
