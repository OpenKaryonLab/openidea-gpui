//! A CSV or TSV file too large for the editor, as a read-only table: rows are read as they are asked for, a page at a
//! time, and the pages before the one shown are kept.

use crate::backend::Backend;
use crate::db::Grid;
use crate::locale;
use crate::theme::{self, metrics};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use ide_core::{IdeError, IdeResult};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek as _, SeekFrom, Take};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

/// Rows of a page.
pub const PAGE: usize = 500;
/// How much of the file decides its encoding.
const HEAD: u64 = 1024 * 1024;
/// A record longer than this is an unclosed quote, not a row.
const LONGEST: usize = 16 * 1024 * 1024;

pub fn tab_key(path: &Path) -> String {
    format!("csv-preview:{}", path.display())
}

fn separator(path: &Path) -> Option<u8> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "csv" => Some(b','),
        "tsv" => Some(b'\t'),
        _ => None,
    }
}

/// Whether `path` is a table the editor refuses for its size.
pub fn opens(path: &Path) -> bool {
    separator(path).is_some() && path.metadata().is_ok_and(|m| m.is_file() && m.len() > ide_vfs::MAX_OPEN_SIZE)
}

type Row = Vec<Option<String>>;

/// Reads the records of a file in order (RFC 4180, as the Data view of the editor reads them).
struct Records<R> {
    text: io::Bytes<BufReader<R>>,
    separator: u8,
    /// A byte read past the last record.
    next: Option<u8>,
}

impl<R: Read> Records<R> {
    fn new(text: R, separator: u8) -> Self {
        Self { text: BufReader::new(text).bytes(), separator, next: None }
    }

    fn byte(&mut self) -> io::Result<Option<u8>> {
        match self.next.take() {
            Some(b) => Ok(Some(b)),
            None => self.text.next().transpose(),
        }
    }

    fn record(&mut self) -> io::Result<Option<Row>> {
        let (mut row, mut field, mut size) = (Row::new(), Vec::new(), 0);
        let (mut quoted, mut started) = (false, false);
        let text = |field: &mut Vec<u8>| Some(String::from_utf8_lossy(&std::mem::take(field)).into_owned());
        loop {
            let Some(b) = self.byte()? else {
                if started {
                    row.push(text(&mut field));
                }
                return Ok(started.then_some(row));
            };
            size += 1;
            if size > LONGEST {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "a quoted field does not end"));
            }
            match b {
                b'"' if quoted => match self.byte()? {
                    Some(b'"') => field.push(b'"'),
                    after => (quoted, self.next) = (false, after),
                },
                _ if quoted => field.push(b),
                b'"' if field.is_empty() => (quoted, started) = (true, true),
                b'\r' | b'\n' => {
                    if b == b'\r' {
                        self.next = self.byte()?.filter(|b| *b != b'\n');
                    }
                    // Empty lines are no rows.
                    if started {
                        row.push(text(&mut field));
                        return Ok(Some(row));
                    }
                }
                b if b == self.separator => {
                    row.push(text(&mut field));
                    started = true;
                }
                b => {
                    field.push(b);
                    started = true;
                }
            }
        }
    }

    fn page(&mut self) -> io::Result<Vec<Row>> {
        let mut rows = Vec::new();
        while rows.len() < PAGE {
            let Some(row) = self.record()? else { break };
            rows.push(row);
        }
        Ok(rows)
    }
}

type Text = ide_vfs::DecodedReader<Take<File>>;

/// The text of `path`, whose encoding its beginning decides: reading gigabytes to tell takes too long.
fn open(path: &Path) -> IdeResult<Text> {
    let mut head = Vec::new();
    File::open(path)?.take(HEAD).read_to_end(&mut head)?;
    // Up to a line end, so that no character is cut.
    let sample = head.iter().rposition(|b| *b == b'\n').map_or(head.len(), |i| i + 1) as u64;
    let mut limits = [sample, u64::MAX].into_iter();
    let reader = || {
        let mut file = File::open(path)?;
        file.seek(SeekFrom::Start(0))?;
        Ok(file.take(limits.next().unwrap_or(u64::MAX)))
    };
    ide_vfs::decode_stream(reader, None)?.ok_or_else(|| IdeError::invalid("The file is binary"))
}

pub struct CsvPreview {
    backend: Backend,
    pub path: PathBuf,
    size: u64,
    grid: Entity<Grid>,
    records: Option<Arc<Mutex<Records<Text>>>>,
    pages: Vec<Vec<Row>>,
    pub page: usize,
    /// The last page was read.
    ended: bool,
    pub loading: bool,
    pub error: Option<String>,
}

impl CsvPreview {
    pub fn new(backend: Backend, path: PathBuf, cx: &mut Context<Self>) -> Self {
        let grid = cx.new(|cx| Grid::new(backend.clone(), ide_db::DbDriver::Sqlite, false, cx));
        let mut this = Self {
            backend,
            size: path.metadata().map_or(0, |m| m.len()),
            path,
            grid,
            records: None,
            pages: Vec::new(),
            page: 0,
            ended: false,
            loading: false,
            error: None,
        };
        this.read(cx);
        this
    }

    pub fn grid(&self) -> &Entity<Grid> {
        &self.grid
    }

    /// Reads the page after the last one and shows it.
    fn read(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let (path, records) = (self.path.clone(), self.records.clone());
        let task = self.backend.call(cx, move |host, _| async move {
            host.blocking(move || {
                let records = match records {
                    Some(records) => records,
                    None => {
                        let separator = separator(&path).unwrap_or(b',');
                        Arc::new(Mutex::new(Records::new(open(&path)?, separator)))
                    }
                };
                let page = records.lock().unwrap_or_else(PoisonError::into_inner).page()?;
                Ok((records, page))
            })
            .await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok((records, page)) => {
                        this.records = Some(records);
                        this.ended = page.len() < PAGE;
                        if !page.is_empty() || this.pages.is_empty() {
                            this.pages.push(page);
                            this.show(this.pages.len() - 1, cx);
                        }
                    }
                    Err(e) => (this.error, this.ended) = (Some(e.message), true),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn show(&mut self, page: usize, cx: &mut Context<Self>) {
        self.page = page;
        let rows = &self.pages[page];
        let columns = self.pages.iter().flatten().map(Vec::len).max().unwrap_or(0);
        self.grid.update(cx, |g, cx| g.set_page(columns, rows, page * PAGE, cx));
        cx.notify();
    }

    fn has_next(&self) -> bool {
        !self.loading && (self.page + 1 < self.pages.len() || !self.ended)
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        match self.page + 1 {
            page if page < self.pages.len() => self.show(page, cx),
            _ if self.has_next() => self.read(cx),
            _ => {}
        }
        cx.notify();
    }

    pub fn previous(&mut self, cx: &mut Context<Self>) {
        if self.page > 0 {
            self.show(self.page - 1, cx);
        }
    }
}

impl Focusable for CsvPreview {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.grid.read(cx).focus_handle(cx)
    }
}

impl Render for CsvPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *theme::palette(cx);
        let first = self.page * PAGE + 1;
        let shown = self.pages.get(self.page).map_or(0, Vec::len);
        let rows = locale::messages(
            "Rows {first}\u{2013}{last}",
            &[("first", &first.to_string()), ("last", &(first + shown - usize::from(shown > 0)).to_string())],
        );
        let size = format!("{:.1} MB", self.size as f64 / 1_000_000.);
        let button = |id: &'static str, label: &str, on: bool| {
            Button::new(id).debug_selector(move || id.into()).small().ghost().label(locale::text(label)).disabled(!on)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.island)
            .text_color(p.fg)
            .text_size(metrics::fs_ui())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1()
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().flex_1().min_w_0().truncate().text_color(p.fg_muted).child(locale::message(
                        "The file is too large for the editor ({size}): it is shown as a read-only table.",
                        "size",
                        &size,
                    )))
                    .child(div().text_color(p.fg_muted).child(rows))
                    .child(
                        button("csv-previous", "Previous", self.page > 0)
                            .on_click(cx.listener(|this, _, _, cx| this.previous(cx))),
                    )
                    .child(
                        button("csv-next", "Next", self.has_next())
                            .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                    ),
            )
            .when_some(self.error.clone(), |d, e| {
                d.child(div().debug_selector(|| "csv-error".into()).px_3().py_1().text_color(p.danger).child(e))
            })
            .child(div().flex_1().min_h_0().child(self.grid.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    fn rows(text: &str) -> Vec<Vec<String>> {
        let mut records = Records::new(text.as_bytes(), b',');
        let rows = records.page().unwrap();
        rows.into_iter().map(|r| r.into_iter().map(Option::unwrap).collect()).collect()
    }

    #[test]
    fn records_keep_quoted_separators_quotes_and_line_ends() {
        assert_eq!(
            rows("a,\"b,1\"\r\n\"x\"\"y\",\"two\r\nlines\"\n\n,\rlast,"),
            [vec!["a", "b,1"], vec!["x\"y", "two\r\nlines"], vec!["", ""], vec!["last", ""]]
        );
        assert!(rows("").is_empty());
        assert_eq!(rows("\"\""), [[""]]);
    }

    #[test]
    fn the_beginning_decides_the_encoding_and_a_page_holds_whole_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("t.csv");
        let text: String = (0..90_000).map(|i| format!("{i},\u{00e9}t\u{00e9} \u{20ac}\n")).collect();
        assert!(text.len() as u64 > HEAD);
        std::fs::write(&path, &text).unwrap();
        let mut records = Records::new(open(&path).unwrap(), b',');
        let mut count = 0;
        loop {
            let page = records.page().unwrap();
            for row in &page {
                assert_eq!(*row, [Some(count.to_string()), Some("\u{00e9}t\u{00e9} \u{20ac}".to_owned())]);
                count += 1;
            }
            if page.len() < PAGE {
                break;
            }
        }
        assert_eq!(count, 90_000);
        let utf16: Vec<u8> =
            std::iter::once(0xfeff).chain("a,\u{00e9}\n".encode_utf16()).flat_map(u16::to_le_bytes).collect();
        std::fs::write(&path, utf16).unwrap();
        let page = Records::new(open(&path).unwrap(), b',').page().unwrap();
        assert_eq!(page, [[Some("a".to_owned()), Some("\u{00e9}".to_owned())]]);
    }
}
