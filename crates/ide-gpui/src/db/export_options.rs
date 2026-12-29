//! CSV of the rows currently loaded, with an explicit spreadsheet-safe mode.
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
        if !self.escape && !self.null_marker && !self.utf16 {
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
        row(columns.iter().map(|s| Some(s.as_str())).collect());
        for cells in rows {
            row(cells.iter().map(|s| s.as_deref()).collect())
        }
        if self.utf16 {
            std::iter::once(0xfeff).chain(out.encode_utf16()).flat_map(u16::to_le_bytes).collect()
        } else {
            out.into_bytes()
        }
    }
}

pub(super) fn bar<T: 'static>(
    opts: Options,
    result: Option<&QueryResult>,
    cx: &Context<T>,
    get: fn(&mut T) -> &mut Options,
    save: fn(&mut T, &mut Window, &mut Context<T>),
) -> AnyElement {
    let count = result.map_or(0, |r| r.rows.len());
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
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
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
