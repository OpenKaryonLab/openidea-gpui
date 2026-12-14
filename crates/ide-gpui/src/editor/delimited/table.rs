//! Keep original field spelling and each record terminator, including CRLF.
//! Only a field explicitly edited by the user is re-encoded.
#[derive(Debug)]
pub(super) struct Table {
    pub rows: Vec<Vec<String>>,
    ends: Vec<String>,
    sep: char,
}

impl Table {
    pub fn parse(text: &str, sep: char) -> Result<Self, &'static str> {
        let mut table = Self { rows: Vec::new(), ends: Vec::new(), sep };
        let bytes = text.as_bytes();
        let mut cursor = 0;
        loop {
            let mut row = vec![];
            loop {
                let start = cursor;
                if bytes.get(cursor) == Some(&b'"') {
                    cursor += 1;
                    loop {
                        match bytes.get(cursor) {
                            None => return Err("Unclosed quoted field"),
                            Some(b'"') if bytes.get(cursor + 1) == Some(&b'"') => cursor += 2,
                            Some(b'"') => {
                                cursor += 1;
                                break;
                            }
                            _ => cursor += 1,
                        }
                    }
                } else {
                    while let Some(&ch) = bytes.get(cursor) {
                        if ch == sep as u8 || matches!(ch, b'\r' | b'\n') {
                            break;
                        }
                        if ch == b'"' {
                            return Err("Unexpected quote in field");
                        }
                        cursor += 1;
                    }
                }
                row.push(text[start..cursor].to_owned());
                if bytes.get(cursor) != Some(&(sep as u8)) {
                    break;
                }
                cursor += 1;
            }
            if table.rows.first().is_some_and(|prev| prev.len() != row.len()) {
                return Err("Rows have different column counts");
            }
            table.rows.push(row);
            let ending = match bytes.get(cursor) {
                None => "",
                Some(b'\r') if bytes.get(cursor + 1) == Some(&b'\n') => "\r\n",
                Some(b'\r') => "\r",
                Some(b'\n') => "\n",
                _ => return Err("Unexpected text after a closing quote"),
            };
            table.ends.push(ending.to_owned());
            cursor += ending.len();
            if cursor == bytes.len() {
                break;
            }
        }
        Ok(table)
    }

    pub fn value(&self, r: usize, c: usize) -> String {
        let raw = &self.rows[r][c];
        raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')).map_or_else(|| raw.clone(), |s| s.replace("\"\"", "\""))
    }

    pub fn set(&mut self, r: usize, c: usize, value: String) {
        if self.value(r, c) == value {
            return;
        }
        let quoted = self.rows[r][c].starts_with('"');
        self.rows[r][c] =
            if quoted || value.contains([self.sep, '\r', '\n', '"']) || value.is_empty() && self.rows[r].len() == 1 {
                format!("\"{}\"", value.replace('"', "\"\""))
            } else {
                value
            };
    }

    pub fn insert(&mut self, r: usize) {
        let newline = self.ends.iter().find(|s| !s.is_empty()).cloned().unwrap_or_else(|| "\n".into());
        let n = self.rows[0].len();
        self.rows.insert(r + 1, if n == 1 { vec!["\"\"".into()] } else { vec![String::new(); n] });
        self.ends.insert(r, newline);
    }

    pub fn delete(&mut self, r: usize) {
        if self.rows.len() == 1 {
            self.rows[0] = vec![String::new()];
            self.ends[0].clear();
        } else {
            self.rows.remove(r);
            self.ends.remove(r.min(self.ends.len() - 2));
        }
    }

    pub fn delete_column(&mut self, c: usize) {
        for row in &mut self.rows {
            if row.len() > 1 {
                row.remove(c);
                // A final empty one-field row would otherwise collapse into the
                // preceding record terminator when the document is parsed again.
                if row.len() == 1 && row[0].is_empty() {
                    row[0] = r#""""#.into();
                }
            }
        }
    }

    pub fn move_column(&mut self, from: usize, to: usize) {
        for row in &mut self.rows {
            let value = row.remove(from);
            row.insert(to, value);
        }
    }

    pub fn text(&self) -> String {
        let sep = self.sep.to_string();
        let mut out = String::new();
        for (row, end) in self.rows.iter().zip(&self.ends) {
            out.push_str(&row.join(&sep));
            out.push_str(end);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_field_spelling_crlf_and_multiline_cells() {
        let text = "id,\"x,x\",note,\r\n1,\"a\"\"b\",\"hello\r\nthere\",\r\n";
        let mut t = Table::parse(text, ',').unwrap();
        assert_eq!(t.value(1, 1), "a\"b");
        assert_eq!(t.value(1, 2), "hello\r\nthere");
        assert_eq!(t.text(), text);
        t.set(1, 3, "new,\"name\"".into());
        t.move_column(3, 0);
        assert_eq!(t.text(), ",id,\"x,x\",note\r\n\"new,\"\"name\"\"\",1,\"a\"\"b\",\"hello\r\nthere\"\r\n");
    }

    #[test]
    fn an_edited_quoted_field_stays_quoted() {
        let mut t = Table::parse("id,code\n1,\"007\"\n", ',').unwrap();
        t.set(1, 1, "008".into());
        t.set(1, 0, "2".into());
        assert_eq!(t.text(), "id,code\n2,\"008\"\n");
    }

    #[test]
    fn tsv_insert_delete_and_empty_fields() {
        let mut t = Table::parse("\tβ\r\n2\t", '\t').unwrap();
        t.insert(1);
        assert_eq!(t.text(), "\tβ\r\n2\t\r\n\t");
        t.set(2, 1, "x\ty".into());
        t.delete(0);
        assert_eq!(t.text(), "2\t\r\n\t\"x\ty\"");
        t.delete(1);
        assert_eq!(t.text(), "2\t");
    }

    #[test]
    fn deleting_a_column_keeps_the_final_empty_record() {
        let mut table = Table::parse("a,b\nc,", ',').unwrap();
        table.delete_column(0);
        assert_eq!(Table::parse(&table.text(), ',').unwrap().rows.len(), 2);
    }

    #[test]
    fn bad_quotes_and_ragged_rows_are_never_rewritten() {
        for s in ["a,\"b", "\"a\"b", "a,b\n1", "x\""] {
            assert!(Table::parse(s, ',').is_err());
        }
    }
}
