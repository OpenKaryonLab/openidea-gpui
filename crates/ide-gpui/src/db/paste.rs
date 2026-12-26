//! Copy as SQL INSERT writes one statement per row; pasting one into a new row reads its named values back. The
//! statement is never run.

use ide_db::sql::quote_ident;
use ide_db::{DbDriver, DbRowEdit};
use std::collections::HashMap;

/// What a pasted text is for a new row.
#[derive(Debug, PartialEq)]
pub enum Pasted {
    /// Not an `INSERT INTO table (…)`: pasted as it is.
    Text,
    /// Such a statement, but malformed, of another table, or with columns the table doesn't have.
    Invalid,
    Row(HashMap<String, Option<String>>),
}

/// Copy as SQL INSERT: a statement for each of `rows`.
pub fn inserts(
    driver: DbDriver,
    schema: &str,
    table: &str,
    columns: &[String],
    binary: &[String],
    rows: &[Vec<Option<String>>],
) -> String {
    rows.iter()
        .filter_map(|row| {
            let values = columns
                .iter()
                .zip(row)
                .map(|(column, value)| ide_db::CellValue { column: column.clone(), value: value.clone() })
                .collect();
            ide_db::sql::edit_statement(driver, schema, table, &DbRowEdit::Insert { values }, binary).ok()
        })
        .map(|statement| statement + ";")
        .collect::<Vec<_>>()
        .join("\n")
}

struct Cursor<'a> {
    rest: &'a str,
    driver: DbDriver,
}

fn word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$')
}

impl Cursor<'_> {
    fn skip_space(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn take(&mut self, c: char) -> bool {
        self.skip_space();
        self.rest.strip_prefix(c).map(|rest| self.rest = rest).is_some()
    }

    fn keyword(&mut self, word: &str) -> bool {
        self.skip_space();
        let found = self.rest.get(..word.len()).is_some_and(|w| w.eq_ignore_ascii_case(word))
            && !self.rest[word.len()..].starts_with(word_char);
        if found {
            self.rest = &self.rest[word.len()..];
        }
        found
    }

    /// The first `len` bytes, taken.
    fn cut(&mut self, len: usize) -> String {
        let (head, rest) = self.rest.split_at(len);
        self.rest = rest;
        head.to_owned()
    }

    /// The text up to the closing `close`, which is written twice inside it.
    fn quoted(&mut self, close: char, escape: bool) -> Option<String> {
        let mut out = String::new();
        let mut chars = self.rest.char_indices().skip(1).peekable();
        while let Some((i, c)) = chars.next() {
            if c == close {
                if chars.next_if(|(_, next)| *next == close).is_none() {
                    self.rest = &self.rest[i + c.len_utf8()..];
                    return Some(out);
                }
                out.push(close);
            } else if c == '\\' && escape {
                out.push(chars.next().map(|(_, c)| c).filter(|c| *c == '\\' || *c == close)?);
            } else {
                out.push(c);
            }
        }
        None
    }

    fn ident(&mut self) -> Option<String> {
        use DbDriver::*;
        self.skip_space();
        let clickhouse = self.driver == Clickhouse;
        match self.rest.chars().next()? {
            '"' if self.driver != Mysql => self.quoted('"', clickhouse),
            '`' if matches!(self.driver, Mysql | Clickhouse | Sqlite) => self.quoted('`', clickhouse),
            '[' if matches!(self.driver, Sqlite | SqlServer) => self.quoted(']', false),
            c if c.is_ascii_alphabetic() || c == '_' => {
                let len = self.rest.find(|c| !word_char(c)).unwrap_or(self.rest.len());
                Some(self.cut(len))
            }
            _ => None,
        }
    }

    /// A name of up to three parts: catalog, schema and table.
    fn name(&mut self) -> Option<Vec<String>> {
        let mut parts = vec![self.ident()?];
        while self.take('.') {
            parts.push(self.ident()?);
        }
        (parts.len() <= 3).then_some(parts)
    }

    fn value(&mut self) -> Option<Option<String>> {
        if self.keyword("NULL") {
            return Some(None);
        }
        let backslash = matches!(self.driver, DbDriver::Mysql | DbDriver::Clickhouse | DbDriver::Snowflake);
        let hex = |digits: &str| digits.len().is_multiple_of(2) && digits.bytes().all(|b| b.is_ascii_hexdigit());
        if self.rest.starts_with('\'') {
            return self.quoted('\'', backslash).map(Some);
        }
        if self.rest.starts_with("X'") || self.rest.starts_with("x'") {
            self.rest = &self.rest[1..];
            let digits = self.quoted('\'', false).filter(|d| hex(d))?;
            return Some(Some(format!("0x{digits}")));
        }
        let len = self.rest.find(|c: char| !word_char(c) && !matches!(c, '.' | '+' | '-')).unwrap_or(self.rest.len());
        let literal = &self.rest[..len];
        let binary = self.driver == DbDriver::SqlServer && literal.strip_prefix("0x").is_some_and(hex);
        let number = literal.contains(|c: char| c.is_ascii_digit())
            && literal.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-' | b'e' | b'E'))
            && literal.parse::<f64>().is_ok_and(f64::is_finite);
        (binary || number).then(|| Some(self.cut(len)))
    }

    /// `(item, item, …)`, at least one.
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        if !self.take('(') {
            return None;
        }
        let mut items = vec![item(self)?];
        while !self.take(')') {
            if !self.take(',') {
                return None;
            }
            items.push(item(self)?);
        }
        Some(items)
    }
}

/// Reads `text` as one INSERT into `schema`.`table`, whose columns are `available`.
pub fn read_insert(text: &str, driver: DbDriver, schema: &str, table: &str, available: &[String]) -> Pasted {
    let mut c = Cursor { rest: text, driver };
    if !c.keyword("INSERT") || !c.keyword("INTO") {
        return Pasted::Text;
    }
    let Some(name) = c.name() else { return Pasted::Text };
    c.skip_space();
    if !c.rest.starts_with('(') {
        return Pasted::Text;
    }
    let own = |part: &String, name: &str| part == name;
    let same = match name.as_slice() {
        [t] => own(t, table),
        [s, t] => own(s, schema) && own(t, table),
        _ => false,
    };
    let row = |c: &mut Cursor| {
        let columns = c.list(Cursor::ident)?;
        let values = c.keyword("VALUES").then(|| c.list(Cursor::value))??;
        c.take(';');
        c.skip_space();
        if !c.rest.is_empty() || columns.len() != values.len() {
            return None;
        }
        let mut row = HashMap::new();
        for (column, value) in columns.into_iter().zip(values) {
            if !available.contains(&column) || row.insert(column, value).is_some() {
                return None;
            }
        }
        Some(row)
    };
    match same.then(|| row(&mut c)).flatten() {
        Some(row) => Pasted::Row(row),
        None => Pasted::Invalid,
    }
}

/// Copy Reference of a column: `schema.table.column`, quoted where a name needs it.
pub fn column_reference(driver: DbDriver, schema: &str, table: &str, column: &str) -> String {
    let plain = |name: &str| {
        let mut chars = name.chars();
        chars.next().is_some_and(|c| c.is_ascii_lowercase() || c == '_')
            && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
    };
    [schema, table, column]
        .into_iter()
        .filter(|name| !name.is_empty())
        .map(|name| if plain(name) { name.to_owned() } else { quote_ident(driver, name) })
        .collect::<Vec<_>>()
        .join(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    #[test]
    fn a_copied_row_comes_back_whole_in_every_dialect() {
        let columns = names(&["id", "odd ]\"` name", "note", "data"]);
        let row = vec![Some("1".to_owned()), None, Some("it's a \\ path;\n(x)".to_owned()), Some("0xCAFE".to_owned())];
        for driver in [
            DbDriver::Sqlite,
            DbDriver::Mysql,
            DbDriver::Postgres,
            DbDriver::SqlServer,
            DbDriver::Oracle,
            DbDriver::Snowflake,
        ] {
            let text = inserts(driver, "main", "t", &columns, &names(&["data"]), std::slice::from_ref(&row));
            let Pasted::Row(read) = read_insert(&text, driver, "main", "t", &columns) else {
                panic!("{driver:?}: {text}")
            };
            for (column, value) in columns.iter().zip(&row) {
                assert_eq!(&read[column], value, "{driver:?}: {text}");
            }
        }
    }

    #[test]
    fn other_statements_and_tables_are_refused_and_plain_text_is_left_alone() {
        let columns = names(&["a", "b"]);
        let read = |text: &str| read_insert(text, DbDriver::Sqlite, "main", "t", &columns);
        for text in ["", "a\tb", "INSERT INTO t VALUES (1)", "insert coin", "SELECT 1"] {
            assert_eq!(read(text), Pasted::Text, "{text}");
        }
        for text in [
            "INSERT INTO other (a) VALUES (1)",
            "INSERT INTO x.t (a) VALUES (1)",
            "INSERT INTO t (a, a) VALUES (1, 2)",
            "INSERT INTO t (c) VALUES (1)",
            "INSERT INTO t (a, b) VALUES (1)",
            "INSERT INTO t (a) VALUES (1), (2)",
            "INSERT INTO t (a) VALUES (1); DELETE FROM t",
            "INSERT INTO t (a) VALUES (random())",
            "INSERT INTO t (a) VALUES ('x)",
        ] {
            assert_eq!(read(text), Pasted::Invalid, "{text}");
        }
        let row = HashMap::from([("a".to_owned(), Some("-1.5e3".to_owned())), ("b".to_owned(), None)]);
        assert_eq!(read("insert into main.t (a, \"b\") values (-1.5e3, null)"), Pasted::Row(row));
    }

    #[test]
    fn a_reference_quotes_only_what_needs_it() {
        assert_eq!(column_reference(DbDriver::Postgres, "public", "customer", "name"), "public.customer.name");
        assert_eq!(column_reference(DbDriver::Mysql, "shop", "Order", "a b"), "shop.`Order`.`a b`");
        assert_eq!(column_reference(DbDriver::Sqlite, "", "t", "x"), "t.x");
    }
}
