//! Streaming local record pages. No extraction directory and no retained index.
use super::{Records, format_of, snippet};
use flate2::read::MultiGzDecoder;
use std::{
    fs::File,
    io::{BufRead, BufReader, Read},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) const SIZE: usize = 100;
const MAX_LINE: usize = 1024 * 1024;
type Rows = Vec<Vec<String>>;

#[derive(Clone, Copy)]
enum Kind {
    Record(Records),
    Csv,
    Log,
}

pub(super) struct Stream {
    input: BufReader<Box<dyn Read + Send>>,
    kind: Kind,
    ahead: Option<String>,
    pub offset: usize,
}

impl Stream {
    pub fn open(path: &Path) -> Result<Self, String> {
        let compressed =
            path.extension().is_some_and(|ext| ["gz", "bgz", "bgzf"].iter().any(|e| ext.eq_ignore_ascii_case(e)));
        let name = if compressed { path.with_extension("") } else { path.to_owned() };
        let kind = match name.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
            "csv" => Kind::Csv,
            "log" => Kind::Log,
            _ => Kind::Record(format_of(&name).ok_or("Choose a supported record file, CSV, TSV or log")?),
        };
        if !path.is_file() {
            return Err("Choose a regular file".into());
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        let source: Box<dyn Read + Send> =
            if compressed { Box::new(MultiGzDecoder::new(file)) } else { Box::new(file) };
        Ok(Self { input: BufReader::new(source), kind, ahead: None, offset: 0 })
    }

    fn line(&mut self, stop: &AtomicBool) -> Result<Option<String>, String> {
        if stop.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if let Some(s) = self.ahead.take() {
            return Ok(Some(s));
        }
        let mut line = String::new();
        let n = self.input.by_ref().take((MAX_LINE + 1) as u64).read_line(&mut line).map_err(|e| e.to_string())?;
        if n > MAX_LINE {
            return Err("Line exceeds the 1 MiB preview limit".into());
        }
        if n == 0 {
            return Ok(None);
        }
        if line.ends_with('\n') {
            line.pop();
            if line.ends_with('\r') {
                line.pop();
            }
        }
        Ok(Some(line))
    }

    fn next_row(&mut self, stop: &AtomicBool) -> Result<Option<Vec<String>>, String> {
        while let Some(line) = self.line(stop)? {
            if line.is_empty() && !matches!(self.kind, Kind::Log) {
                continue;
            }
            let row = match self.kind {
                Kind::Log => vec![snippet(&line)],
                Kind::Csv => {
                    let mut row = Vec::new();
                    let mut field = String::new();
                    let mut quoted = false;
                    let mut chunk = line;
                    let mut size = chunk.len();
                    loop {
                        let mut chars = chunk.chars().peekable();
                        while let Some(c) = chars.next() {
                            match c {
                                '"' if quoted && chars.peek() == Some(&'"') => {
                                    chars.next();
                                    field.push('"');
                                }
                                '"' => quoted = !quoted,
                                ',' if !quoted => {
                                    if row.len() < 12 {
                                        row.push(snippet(&field));
                                    }
                                    field.clear();
                                }
                                _ => field.push(c),
                            }
                        }
                        if !quoted {
                            break;
                        }
                        chunk = self.line(stop)?.ok_or("Unterminated quoted CSV field")?;
                        size += chunk.len() + 1;
                        if size > MAX_LINE {
                            return Err("CSV record exceeds 1 MiB".into());
                        }
                        field.push('\n');
                    }
                    if row.len() < 12 {
                        row.push(snippet(&field));
                    }
                    row
                }
                Kind::Record(Records::Table) => {
                    if line.starts_with('#') {
                        continue;
                    }
                    line.split('\t').take(12).map(snippet).collect()
                }
                Kind::Record(Records::Fasta) => {
                    let id = line.strip_prefix('>').filter(|id| !id.trim().is_empty()).ok_or("Invalid FASTA header")?;
                    let mut n = 0u64;
                    while let Some(s) = self.line(stop)? {
                        if s.starts_with('>') {
                            self.ahead = Some(s);
                            break;
                        }
                        n += s.chars().filter(|c| !c.is_whitespace()).count() as u64;
                    }
                    if n == 0 {
                        return Err("Empty FASTA record".into());
                    }
                    vec![snippet(id), n.to_string()]
                }
                Kind::Record(Records::Fastq) => {
                    let id = line.strip_prefix('@').filter(|id| !id.trim().is_empty()).ok_or("Invalid FASTQ header")?;
                    let mut part = || self.line(stop)?.ok_or_else(|| "Incomplete FASTQ record".to_string());
                    let (seq, plus, q) = (part()?, part()?, part()?);
                    if !plus.starts_with('+')
                        || !seq.is_ascii()
                        || !q.is_ascii()
                        || seq.is_empty()
                        || seq.len() != q.len()
                    {
                        return Err("Invalid four-line FASTQ record".into());
                    }
                    vec![snippet(id), seq.len().to_string()]
                }
            };
            self.offset += 1;
            return Ok(Some(row));
        }
        Ok(None)
    }

    pub fn read(&mut self, offset: usize, stop: &AtomicBool) -> Result<(Rows, bool), String> {
        while self.offset < offset {
            self.next_row(stop)?.ok_or("File changed. Reload the preview.")?;
        }
        let mut rows = Vec::new();
        while rows.len() < SIZE {
            let Some(row) = self.next_row(stop)? else { return Ok((rows, false)) };
            rows.push(row);
        }
        // Skip trailing metadata before advertising a next page.
        while let Some(line) = self.line(stop)? {
            if line.is_empty() && !matches!(self.kind, Kind::Log)
                || line.starts_with('#') && matches!(self.kind, Kind::Record(Records::Table))
            {
                continue;
            }
            self.ahead = Some(line);
            break;
        }
        Ok((rows, self.ahead.is_some()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compression, write::GzEncoder};
    use std::io::Write;
    #[test]
    fn concatenated_gzip_reaches_the_second_page_and_honours_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.tsv.bgz");
        let mut file = File::create(&path).unwrap();
        for i in 0..2 {
            let mut out = GzEncoder::new(&mut file, Compression::fast());
            for n in 0..75 {
                writeln!(out, "{}\ttest", 75 * i + n).unwrap();
            }
            out.finish().unwrap();
        }
        drop(file);
        let mut stream = Stream::open(&path).unwrap();
        let stop = AtomicBool::new(false);
        let (page, more) = stream.read(0, &stop).unwrap();
        assert_eq!(page.len(), 100);
        assert!(more);
        let (last, more) = stream.read(100, &stop).unwrap();
        assert_eq!(last[0][0], "100");
        assert_eq!(last.len(), 50);
        assert!(!more);
        stop.store(true, Ordering::Relaxed);
        assert_eq!(Stream::open(&path).unwrap().read(100, &stop).unwrap_err(), "Cancelled");
    }

    #[test]
    fn csv_preserves_quoted_delimiters_and_rejects_unbounded_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.csv");
        std::fs::write(&path, "1,\"two,\nlines\",3\n").unwrap();
        let stop = AtomicBool::new(false);
        assert_eq!(Stream::open(&path).unwrap().read(0, &stop).unwrap().0[0], ["1", "two,\nlines", "3"]);
        std::fs::write(&path, "x".repeat(MAX_LINE + 1)).unwrap();
        assert!(Stream::open(&path).unwrap().read(0, &stop).is_err());
    }
}
