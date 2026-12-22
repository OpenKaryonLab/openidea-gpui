//! The unsafe-query check of the console: statements that wipe a whole table or more. A DELETE or UPDATE without
//! WHERE, or whose WHERE is always true (`WHERE 1=1`), touches every row of its table; TRUNCATE, DROP TABLE /
//! DATABASE / SCHEMA and ALTER TABLE … DROP COLUMN / PARTITION lose data outright. Such a statement is found inside
//! parentheses, a WITH clause's queries and EXPLAIN ANALYZE (which runs it) too. The console asks before running one.
//!
//! Conditions are evaluated conservatively: anything uncertain (data, functions, collations, dialect differences)
//! counts as not constant, so the check never warns about a statement it cannot prove unsafe. The one exception is
//! a column compared with itself (`id = id`): true on every row but those where it is NULL, which a key never is.

use crate::source::DbDriver;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Word,
    Number,
    Str,
    Quoted,
    Punct,
}

#[derive(Clone, Debug)]
struct Token {
    kind: Kind,
    text: String,
    upper: String,
}

/// Words, numbers, `'strings'`, quoted identifiers and punctuation; comments are dropped. Literals and comments end
/// where [`crate::split`] ends them for `driver`: the check reads the statements it cuts.
fn lex(text: &str, driver: DbDriver) -> Vec<Token> {
    let mysql = driver == DbDriver::Mysql;
    let clickhouse = driver == DbDriver::Clickhouse;
    let snowflake = driver == DbDriver::Snowflake;
    let postgres = driver == DbDriver::Postgres;
    let sqlite = driver == DbDriver::Sqlite;
    let sql_server = driver == DbDriver::SqlServer;
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    let token = |kind, s: String| Token { kind, upper: s.to_uppercase(), text: s };
    // The end of the literal whose quote opens at `from`; `''` stands for one quote, as does `\'` with `escapes`.
    let quoted = |from: usize, quote: char, escapes: bool| {
        let mut i = from + 1;
        while i < chars.len() {
            if escapes && chars[i] == '\\' {
                i += 2;
            } else if chars[i] != quote {
                i += 1;
            } else if chars.get(i + 1) == Some(&quote) {
                i += 2;
            } else {
                return i + 1;
            }
        }
        chars.len()
    };
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c.is_whitespace() || c == ';' {
            i += 1;
        } else if (c == '-'
            && next == Some('-')
            && (!mysql || chars.get(i + 2).is_none_or(|c| *c == ' ' || c.is_ascii_control())))
            || (c == '#' && (mysql || clickhouse))
            || (c == '/' && next == Some('/') && snowflake)
        {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && next == Some('*') {
            let nested = postgres || sql_server;
            let mut depth = 1;
            i += 2;
            while i < chars.len() && depth > 0 {
                let after = chars.get(i + 1);
                if chars[i] == '*' && after == Some(&'/') {
                    depth -= 1;
                    i += 2;
                } else if nested && chars[i] == '/' && after == Some(&'*') {
                    depth += 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
        } else if postgres && matches!(c, 'E' | 'e') && next == Some('\'') {
            let end = quoted(i + 1, '\'', true);
            let literal: String = chars[i + 1..end].iter().collect();
            // Escapes are not evaluated: with one, the literal keeps its prefix and has no constant value.
            let text = if literal.contains('\\') { chars[i..end].iter().collect() } else { literal };
            tokens.push(token(Kind::Str, text));
            i = end;
        } else if c == '\'' {
            let end = quoted(i, c, mysql || clickhouse || snowflake);
            tokens.push(token(Kind::Str, chars[i..end].iter().collect()));
            i = end;
        } else if c == '"' || c == '`' {
            let end = quoted(i, c, clickhouse || (mysql && c == '"'));
            let kind = if mysql && c == '"' { Kind::Str } else { Kind::Quoted };
            tokens.push(token(kind, chars[i..end].iter().collect()));
            i = end;
        } else if c == '[' && (sqlite || sql_server) && chars[i..].contains(&']') {
            let end = if sql_server {
                quoted(i, ']', false)
            } else {
                chars[i..].iter().position(|c| *c == ']').map_or(chars.len(), |n| i + n + 1)
            };
            tokens.push(token(Kind::Quoted, chars[i..end].iter().collect()));
            i = end;
        } else if let Some(end) = (c == '$' && (postgres || snowflake)).then(|| dollar_quoted(&chars, i)).flatten() {
            tokens.push(token(Kind::Str, chars[i..end].iter().collect()));
            i = end;
        } else if c.is_ascii_digit() || (c == '.' && next.is_some_and(|n| n.is_ascii_digit())) {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '.') {
                i += 1;
            }
            tokens.push(token(Kind::Number, chars[start..i].iter().collect()));
        } else if c.is_alphanumeric() || matches!(c, '_' | '$' | '@') || (c == '#' && sql_server) {
            let start = i;
            while i < chars.len()
                && (chars[i].is_alphanumeric()
                    || matches!(chars[i], '_' | '$' | '@')
                    || (chars[i] == '#' && sql_server))
            {
                i += 1;
            }
            tokens.push(token(Kind::Word, chars[start..i].iter().collect()));
        } else {
            let pair: String = [c, next.unwrap_or(' ')].iter().collect();
            let two = matches!(pair.as_str(), "<=" | ">=" | "<>" | "!=" | "::" | "==");
            let s = if two { pair } else { c.to_string() };
            i += s.chars().count();
            tokens.push(token(Kind::Punct, s));
        }
    }
    tokens
}

/// The end of the `$$…$$` or `$tag$…$tag$` string at `from`; `None` when no such string starts there.
fn dollar_quoted(chars: &[char], from: usize) -> Option<usize> {
    let name = chars[from + 1..].iter().take_while(|c| c.is_alphanumeric() || **c == '_').count();
    let tag = chars.get(from..from + name + 2)?;
    if tag[name + 1] != '$' || tag[1].is_numeric() {
        return None;
    }
    let body = from + tag.len();
    let close = chars[body..].windows(tag.len()).position(|w| w == tag);
    Some(close.map_or(chars.len(), |n| body + n + tag.len()))
}

fn is_word(t: Option<&Token>, word: &str) -> bool {
    t.is_some_and(|t| t.kind == Kind::Word && t.upper == word)
}

/// Depth of each token in parentheses (a token's own `(` / `)` counts outside).
fn depths(tokens: &[Token]) -> Vec<usize> {
    let mut depth = 0usize;
    tokens
        .iter()
        .map(|t| {
            if t.text == ")" {
                depth = depth.saturating_sub(1);
            }
            let d = depth;
            if t.text == "(" {
                depth += 1;
            }
            d
        })
        .collect()
}

/// Index of the `)` closing the `(` at `open`.
fn closing(tokens: &[Token], open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, t) in tokens.iter().enumerate().skip(open) {
        if t.text == "(" {
            depth += 1;
        } else if t.text == ")" {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// Whether one pair of parentheses encloses all of `tokens`.
fn wrapped(tokens: &[Token]) -> bool {
    tokens.len() >= 2
        && tokens[0].text == "("
        && tokens[tokens.len() - 1].text == ")"
        && depths(tokens)[1..tokens.len() - 1].iter().all(|d| *d > 0)
}

/// Why `text` (one statement of `driver`'s SQL) needs a confirmation before it runs, as the console says it; `None`
/// when it is safe.
pub fn unsafe_statement(text: &str, driver: DbDriver) -> Option<String> {
    check(&lex(text, driver))
}

const STATEMENT: [&str; 7] = ["DELETE", "UPDATE", "SELECT", "INSERT", "MERGE", "VALUES", "TABLE"];
const AFTER_WHERE: [&str; 6] = ["RETURNING", "ORDER", "LIMIT", "OFFSET", "OPTION", "SETTINGS"];
const DROP_NOT_DATA: [&str; 17] = [
    "CONSTRAINT",
    "INDEX",
    "KEY",
    "PRIMARY",
    "FOREIGN",
    "UNIQUE",
    "CHECK",
    "DEFAULT",
    "NOT",
    "IDENTITY",
    "EXPRESSION",
    "STORED",
    "PERIOD",
    "TRIGGER",
    "RULE",
    "PROJECTION",
    "STATISTICS",
];

fn check(tokens: &[Token]) -> Option<String> {
    if tokens.is_empty() {
        return None;
    }
    if wrapped(tokens) {
        return check(&tokens[1..tokens.len() - 1]);
    }
    if is_word(tokens.first(), "EXPLAIN") {
        return explained(tokens).and_then(check);
    }
    let depth = depths(tokens);
    let mut verb = 0;
    if is_word(tokens.first(), "WITH") {
        let found = tokens
            .iter()
            .enumerate()
            .position(|(i, t)| i > 0 && depth[i] == 0 && t.kind == Kind::Word && STATEMENT.contains(&t.upper.as_str()));
        let end = found.unwrap_or(tokens.len());
        let mut i = 1;
        while i < end {
            if tokens[i].text == "(" && depth[i] == 0 {
                let Some(close) = closing(tokens, i) else { break };
                if (is_word(tokens.get(i - 1), "AS") || is_word(tokens.get(i - 1), "MATERIALIZED"))
                    && let Some(found) = check(&tokens[i + 1..close])
                {
                    return Some(found);
                }
                i = close;
            }
            i += 1;
        }
        verb = found?;
    }
    let v = if tokens[verb].kind == Kind::Word { tokens[verb].upper.as_str() } else { "" };
    match v {
        "TRUNCATE" => return Some("Unsafe query: 'Truncate' statement clears all data in the table".into()),
        "DROP" => {
            let mut i = verb + 1;
            if is_word(tokens.get(i), "TEMPORARY") || is_word(tokens.get(i), "TEMP") {
                i += 1;
            }
            let what = tokens.get(i).filter(|t| t.kind == Kind::Word).map(|t| t.upper.as_str());
            return match what {
                Some("TABLE") => Some("Unsafe query: 'Drop' statement deletes the table with all its data".into()),
                Some("DATABASE") => {
                    Some("Unsafe query: 'Drop' statement deletes the database with all its data".into())
                }
                Some("SCHEMA") => Some("Unsafe query: 'Drop' statement deletes the schema with all its objects".into()),
                _ => None,
            };
        }
        "ALTER" if is_word(tokens.get(verb + 1), "TABLE") => return alter_loses(tokens, &depth),
        "DELETE" | "UPDATE" => {}
        _ => return None,
    }
    let delete = v == "DELETE";
    let at_depth0 = |from: usize, words: &[&str]| {
        (from..tokens.len())
            .find(|&i| depth[i] == 0 && tokens[i].kind == Kind::Word && words.contains(&tokens[i].upper.as_str()))
    };
    let Some(where_at) = at_depth0(verb + 1, &["WHERE"]) else {
        return Some(if delete {
            "Unsafe query: 'Delete' statement without 'where' clears all data in the table".into()
        } else {
            "Unsafe query: 'Update' statement without 'where' updates all rows in the table".into()
        });
    };
    let end = at_depth0(where_at + 1, &AFTER_WHERE).unwrap_or(tokens.len());
    if end == where_at + 1 || evaluate(&tokens[where_at + 1..end]) != Some(true) {
        return None;
    }
    Some(if delete {
        "Unsafe query: 'Delete' statement clears all data in the table because 'where' condition is always true".into()
    } else {
        "Unsafe query: 'Update' statement updates all rows in the table because 'where' condition is always true".into()
    })
}

/// The statement an EXPLAIN runs: `EXPLAIN ANALYZE …` / `EXPLAIN (ANALYZE, …) …`; a plain EXPLAIN only plans it.
fn explained(tokens: &[Token]) -> Option<&[Token]> {
    let mut i = 1;
    let mut analyze = false;
    if tokens.get(1).is_some_and(|t| t.text == "(") {
        let close = closing(tokens, 1)?;
        for option in split(&tokens[2..close], ",") {
            if is_word(option.first(), "ANALYZE") || is_word(option.first(), "ANALYSE") {
                analyze = option.get(1).is_none_or(|s| !matches!(s.upper.as_str(), "FALSE" | "OFF" | "0"));
            }
        }
        i = close + 1;
    }
    while let Some(t) = tokens.get(i).filter(|t| t.kind == Kind::Word) {
        match t.upper.as_str() {
            "ANALYZE" | "ANALYSE" => analyze = true,
            "VERBOSE" => {}
            _ => break,
        }
        i += 1;
    }
    analyze.then(|| &tokens[i..])
}

/// What an ALTER TABLE loses: a column, a partition or the row history; nothing for constraints, defaults, indexes.
fn alter_loses(tokens: &[Token], depth: &[usize]) -> Option<String> {
    for i in 0..tokens.len().saturating_sub(1) {
        if depth[i] != 0 {
            continue;
        }
        let next = &tokens[i + 1];
        let word = if next.kind == Kind::Word { next.upper.as_str() } else { "" };
        if is_word(tokens.get(i), "TRUNCATE") && matches!(word, "PARTITION" | "SUBPARTITION") {
            return Some("Unsafe query: 'Alter' statement clears all data in a partition".into());
        }
        if !is_word(tokens.get(i), "DROP") {
            continue;
        }
        return Some(match word {
            "PARTITION" | "SUBPARTITION" => {
                "Unsafe query: 'Alter' statement drops a partition with all its data".into()
            }
            "SYSTEM" => "Unsafe query: 'Alter' statement deletes the history of all rows".into(),
            w if DROP_NOT_DATA.contains(&w) => continue,
            _ => "Unsafe query: 'Alter' statement drops a column with all its data".into(),
        });
    }
    None
}

/// `tokens` split at depth-0 separators: a punctuation mark, or a word (`OR`, `AND`; an AND closing a BETWEEN stays).
fn split<'a>(tokens: &'a [Token], at: &str) -> Vec<&'a [Token]> {
    let depth = depths(tokens);
    let mut parts = Vec::new();
    let (mut start, mut between) = (0, false);
    for (i, t) in tokens.iter().enumerate() {
        if depth[i] != 0 {
            continue;
        }
        if t.upper == "BETWEEN" && t.kind == Kind::Word {
            between = true;
        } else if t.upper == at {
            if at == "AND" && between {
                between = false;
                continue;
            }
            parts.push(&tokens[start..i]);
            start = i + 1;
        }
    }
    parts.push(&tokens[start..]);
    parts
}

/// A constant value: SQL NULL as `Null`.
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Null,
    Number(f64),
    Str(String),
    Bool(bool),
}

fn value(tokens: &[Token]) -> Option<Value> {
    if wrapped(tokens) {
        return value(&tokens[1..tokens.len() - 1]);
    }
    match tokens {
        [t] => match t.kind {
            Kind::Number => {
                t.text.parse::<f64>().ok().filter(|n| n.is_finite() && t.text.len() <= 15).map(Value::Number)
            }
            Kind::Str
                if t.text.len() > 1 && t.text.starts_with('\'') && t.text.ends_with('\'') && !t.text.contains('\\') =>
            {
                Some(Value::Str(t.text[1..t.text.len() - 1].replace("''", "'")))
            }
            Kind::Word => match t.upper.as_str() {
                "NULL" => Some(Value::Null),
                "TRUE" => Some(Value::Bool(true)),
                "FALSE" => Some(Value::Bool(false)),
                _ => None,
            },
            _ => None,
        },
        [sign, rest @ ..] if sign.text == "-" || sign.text == "+" => match value(rest)? {
            Value::Number(n) => Some(Value::Number(if sign.text == "-" { -n } else { n })),
            Value::Null => Some(Value::Null),
            _ => None,
        },
        _ => None,
    }
}

/// Two operands that are the same column expression (`id = id`); constants and function calls never are.
fn same_operand(a: &[Token], b: &[Token]) -> bool {
    !a.is_empty()
        && a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| x.upper == y.upper)
        && value(a).is_none()
        && !a
            .iter()
            .enumerate()
            .any(|(i, t)| (t.text == "(" && i > 0 && a[i - 1].kind == Kind::Word) || t.upper == "SELECT")
}

/// The constant truth of a condition; `None` when it depends on the rows (or is SQL's unknown).
fn evaluate(tokens: &[Token]) -> Option<bool> {
    let ors: Vec<Option<bool>> = split(tokens, "OR")
        .into_iter()
        .map(|branch| {
            let ands: Vec<Option<bool>> = split(branch, "AND").into_iter().map(term).collect();
            if ands.contains(&Some(false)) {
                Some(false)
            } else if ands.iter().all(|a| *a == Some(true)) {
                Some(true)
            } else {
                None
            }
        })
        .collect();
    if ors.contains(&Some(true)) {
        Some(true)
    } else if ors.iter().all(|o| *o == Some(false)) {
        Some(false)
    } else {
        None
    }
}

fn term(tokens: &[Token]) -> Option<bool> {
    let first = tokens.first()?;
    if is_word(Some(first), "NOT") {
        return term(&tokens[1..]).map(|t| !t);
    }
    if wrapped(tokens) {
        return evaluate(&tokens[1..tokens.len() - 1]);
    }
    let depth = depths(tokens);
    if let Some(is) = (1..tokens.len()).find(|&i| depth[i] == 0 && is_word(tokens.get(i), "IS")) {
        let not = is_word(tokens.get(is + 1), "NOT");
        let rest = &tokens[is + if not { 2 } else { 1 }..];
        if let [what] = rest
            && what.upper == "NULL"
        {
            return value(&tokens[..is]).map(|v| (v == Value::Null) != not);
        }
        return None;
    }
    let op = (1..tokens.len()).find(|&i| {
        depth[i] == 0
            && tokens[i].kind == Kind::Punct
            && matches!(tokens[i].text.as_str(), "=" | "<>" | "!=" | "<" | ">" | "<=" | ">=")
    });
    if let Some(op) = op {
        let (left, right, symbol) = (&tokens[..op], &tokens[op + 1..], tokens[op].text.as_str());
        let holds = |order: std::cmp::Ordering| match symbol {
            "=" => order.is_eq(),
            "<>" | "!=" => order.is_ne(),
            "<" => order.is_lt(),
            ">" => order.is_gt(),
            "<=" => order.is_le(),
            _ => order.is_ge(),
        };
        return match (value(left), value(right)) {
            (Some(Value::Number(a)), Some(Value::Number(b))) => a.partial_cmp(&b).map(holds),
            // Strings compare by collation: only equal or (for equality) differently spelled ones are certain.
            (Some(Value::Str(a)), Some(Value::Str(b))) if a == b => Some(holds(std::cmp::Ordering::Equal)),
            (Some(Value::Str(a)), Some(Value::Str(b)))
                if matches!(symbol, "=" | "<>" | "!=") && a.to_lowercase() != b.to_lowercase() =>
            {
                Some(symbol != "=")
            }
            (Some(Value::Bool(a)), Some(Value::Bool(b))) => Some(holds(a.cmp(&b))),
            (None, None) if same_operand(left, right) => Some(holds(std::cmp::Ordering::Equal)),
            _ => None,
        };
    }
    match value(tokens)? {
        Value::Number(n) => Some(n != 0.0),
        Value::Bool(b) => Some(b),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{DbDriver, unsafe_statement};

    fn flagged(sql: &str) -> bool {
        unsafe_statement(sql, DbDriver::Postgres).is_some()
    }

    #[test]
    fn literals_and_comments_are_read_as_the_statement_splitter_reads_them() {
        for (driver, sql) in [
            (DbDriver::Postgres, r"UPDATE t SET a = E'it\'s WHERE x'"),
            (DbDriver::Postgres, r"UPDATE t SET a = E'\' WHERE id = 1 --'"),
            (DbDriver::Postgres, "UPDATE t SET a = $x$ WHERE id = 1 $x$"),
            (DbDriver::Mysql, r#"UPDATE t SET a = "say \"hi\" WHERE x""#),
            (DbDriver::Mysql, r"UPDATE t SET a = 'it\'s WHERE x'"),
            (DbDriver::SqlServer, "UPDATE t SET [where] = 1"),
            (DbDriver::SqlServer, "/* a /* b */ c */ DELETE FROM t"),
            (DbDriver::Sqlite, "UPDATE [it's] SET [where] = 1"),
            (DbDriver::Sqlite, "UPDATE t SET `where` = 1"),
        ] {
            assert!(unsafe_statement(sql, driver).is_some(), "{driver:?}: {sql}");
        }
        for (driver, sql) in [
            (DbDriver::Mysql, "UPDATE t SET a = 5--1 WHERE id = 3"),
            (DbDriver::SqlServer, "DELETE FROM #temp WHERE id = 3"),
            (DbDriver::Postgres, "UPDATE t SET a = a # 1 WHERE id = 3"),
            (DbDriver::Postgres, r"DELETE FROM t WHERE E'\x41' = 'A'"),
        ] {
            assert_eq!(unsafe_statement(sql, driver), None, "{driver:?}: {sql}");
        }
    }

    #[test]
    fn table_wide_changes_are_flagged() {
        assert_eq!(
            unsafe_statement("DELETE FROM users", DbDriver::Postgres).as_deref(),
            Some("Unsafe query: 'Delete' statement without 'where' clears all data in the table")
        );
        assert!(flagged("update users set name = 'x'"));
        assert!(flagged("DELETE FROM users WHERE 1 = 1"));
        assert!(flagged("delete from t where true"));
        assert!(flagged("DELETE FROM t WHERE id = id"));
        assert!(flagged("DELETE FROM t WHERE (1=1 OR id = 5)"));
        assert!(flagged("DELETE FROM t WHERE 'a' <> 'b'"));
        assert!(flagged("TRUNCATE TABLE t"));
        assert!(flagged("DROP TABLE t"));
        assert!(flagged("drop temporary table t"));
        assert!(flagged("DROP SCHEMA s CASCADE"));
        assert!(flagged("ALTER TABLE t DROP COLUMN c"));
        assert!(flagged("ALTER TABLE t DROP c"));
        assert!(flagged("ALTER TABLE t TRUNCATE PARTITION p1"));
        assert!(flagged("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d"));
        assert!(flagged("EXPLAIN ANALYZE DELETE FROM t"));
        assert!(flagged("(DELETE FROM t)"));
        assert!(flagged("-- clean up\nDELETE FROM t"));
    }

    #[test]
    fn statements_that_depend_on_the_rows_are_not() {
        assert!(!flagged("DELETE FROM users WHERE id = 5"));
        assert!(!flagged("UPDATE t SET a = 1 WHERE a IS NULL"));
        assert!(!flagged("DELETE FROM t WHERE 1 = 0"));
        assert!(!flagged("DELETE FROM t WHERE id = 1 AND 1 = 1"));
        assert!(!flagged("DELETE FROM t WHERE random() = random()"));
        assert!(!flagged("DELETE FROM t WHERE 'a' = 'A'"));
        assert!(!flagged("EXPLAIN DELETE FROM t"));
        assert!(!flagged("SELECT * FROM t"));
        assert!(!flagged("DROP INDEX i"));
        assert!(!flagged("ALTER TABLE t DROP CONSTRAINT c"));
        assert!(!flagged("INSERT INTO t VALUES (1)"));
        assert!(!flagged("DELETE FROM t WHERE name = 'x;y' -- WHERE"));
        assert!(!flagged(""));
    }
}
