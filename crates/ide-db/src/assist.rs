//! Editing help for a query console that needs only the text and the catalog: Expand Column List, the column each
//! value of an INSERT goes to, and the ORDER BY field of the table editor. Offsets are UTF-8 bytes.

use crate::{CompletionModel, CompletionTable, DbDriver, SortKey, sql};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Word,
    Quoted,
    Number,
    Text,
    Punct,
}

#[derive(Clone, Copy, Debug)]
struct Token<'a> {
    kind: Kind,
    from: usize,
    to: usize,
    text: &'a str,
    /// The `(` this token is inside, by token index.
    parent: Option<usize>,
}

impl Token<'_> {
    fn is(&self, words: &[&str]) -> bool {
        self.kind == Kind::Word && words.iter().any(|w| self.text.eq_ignore_ascii_case(w))
    }

    fn punct(&self, c: &str) -> bool {
        self.kind == Kind::Punct && self.text == c
    }

    fn is_name(&self) -> bool {
        self.kind == Kind::Quoted || self.kind == Kind::Word && !self.is(KEYWORDS)
    }
}

/// Words that end a table reference, so they are never its alias; also the names that need quotes.
const KEYWORDS: &[&str] = &[
    "all",
    "and",
    "as",
    "asc",
    "between",
    "by",
    "case",
    "check",
    "column",
    "create",
    "cross",
    "default",
    "delete",
    "desc",
    "distinct",
    "drop",
    "else",
    "end",
    "except",
    "exists",
    "fetch",
    "for",
    "foreign",
    "from",
    "full",
    "grant",
    "group",
    "having",
    "in",
    "index",
    "inner",
    "insert",
    "intersect",
    "into",
    "is",
    "join",
    "key",
    "lateral",
    "left",
    "like",
    "limit",
    "natural",
    "not",
    "null",
    "offset",
    "on",
    "or",
    "order",
    "outer",
    "primary",
    "references",
    "right",
    "select",
    "set",
    "table",
    "then",
    "to",
    "top",
    "union",
    "unique",
    "update",
    "user",
    "using",
    "values",
    "when",
    "where",
    "window",
    "with",
];

/// The end of the text quoted from `from` (at the opening quote) up to `close`; a doubled `close` stands for itself.
fn quoted_end(text: &str, from: usize, close: char, backslash: bool) -> usize {
    let mut chars = text[from..].char_indices().skip(1).peekable();
    while let Some((i, c)) = chars.next() {
        if backslash && c == '\\' {
            chars.next();
        } else if c == close {
            if chars.peek().is_some_and(|(_, n)| *n == close) {
                chars.next();
            } else {
                return from + i + c.len_utf8();
            }
        }
    }
    text.len()
}

/// `$tag$ … $tag$` of PostgreSQL starting at `from`.
fn dollar_end(text: &str, from: usize) -> Option<usize> {
    let rest = &text[from..];
    let tag_len = rest[1..].find('$')? + 2;
    let tag = &rest[..tag_len];
    let name = &tag[1..tag_len - 1];
    if name.starts_with(|c: char| c.is_ascii_digit()) || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(rest[tag_len..].find(tag).map_or(text.len(), |i| from + tag_len + i + tag_len))
}

fn lex(text: &str, driver: DbDriver) -> Vec<Token<'_>> {
    let mysql = driver == DbDriver::Mysql;
    let mut out: Vec<Token> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut at = 0;
    while let Some(c) = text[at..].chars().next() {
        let rest = &text[at..];
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        if rest.starts_with("--") || mysql && c == '#' {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        if rest.starts_with("/*") {
            at += rest.find("*/").map_or(rest.len(), |i| i + 2);
            continue;
        }
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '@' || c == '#';
        let (kind, to) = match c {
            '\'' => (Kind::Text, quoted_end(text, at, '\'', mysql)),
            '"' if mysql => (Kind::Text, quoted_end(text, at, '"', true)),
            '"' => (Kind::Quoted, quoted_end(text, at, '"', false)),
            '`' => (Kind::Quoted, quoted_end(text, at, '`', false)),
            '[' if matches!(driver, DbDriver::SqlServer | DbDriver::Sqlite) => {
                (Kind::Quoted, quoted_end(text, at, ']', false))
            }
            '$' if driver == DbDriver::Postgres && dollar_end(text, at).is_some() => {
                (Kind::Text, dollar_end(text, at).unwrap_or(text.len()))
            }
            c if c.is_ascii_digit() => {
                (Kind::Number, at + rest.find(|c: char| !(word(c) || c == '.')).unwrap_or(rest.len()))
            }
            c if word(c) => (Kind::Word, at + rest.find(|c: char| !word(c)).unwrap_or(rest.len())),
            c => (Kind::Punct, at + c.len_utf8()),
        };
        let token = Token { kind, from: at, to, text: &text[at..to], parent: open.last().copied() };
        if token.punct(")") {
            open.pop();
            out.push(Token { parent: open.last().copied(), ..token });
        } else {
            if token.punct("(") {
                open.push(out.len());
            }
            if token.punct(";") {
                open.clear();
            }
            out.push(token);
        }
        at = to;
    }
    out
}

/// The name a token stands for, folded as the server folds an unquoted one.
fn name_of(token: &Token, driver: DbDriver) -> String {
    if token.kind == Kind::Quoted {
        let close = token.text.chars().next().map_or('"', |c| if c == '[' { ']' } else { c });
        let inner = &token.text[1..];
        let inner = inner.strip_suffix(close).unwrap_or(inner);
        return inner.replace(&format!("{close}{close}"), &close.to_string());
    }
    match driver {
        DbDriver::Postgres => token.text.to_lowercase(),
        DbDriver::Oracle | DbDriver::Snowflake => token.text.to_uppercase(),
        _ => token.text.to_owned(),
    }
}

fn same(a: &str, b: &str, driver: DbDriver) -> bool {
    match driver {
        DbDriver::Sqlite | DbDriver::Mysql | DbDriver::SqlServer => a.eq_ignore_ascii_case(b),
        _ => a == b,
    }
}

/// `name` as it is written in a statement: quoted only when the server would read it as something else.
pub fn written(name: &str, driver: DbDriver) -> String {
    let folded = match driver {
        DbDriver::Postgres => !name.contains(char::is_uppercase),
        DbDriver::Oracle | DbDriver::Snowflake => !name.contains(char::is_lowercase),
        _ => true,
    };
    let simple = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if folded && simple && !KEYWORDS.iter().any(|k| k.eq_ignore_ascii_case(name)) {
        name.to_owned()
    } else {
        sql::quote_ident(driver, name)
    }
}

fn find_table<'a>(
    model: &'a CompletionModel,
    schema: Option<&str>,
    name: &str,
    driver: DbDriver,
) -> Option<&'a CompletionTable> {
    let schema = schema.unwrap_or(&model.default_schema);
    let mut found = model
        .tables
        .iter()
        .filter(|t| same(&t.name, name, driver) && (schema.is_empty() || same(&t.schema, schema, driver)));
    let table = found.next()?;
    (found.next().is_none() && !table.columns.is_empty()).then_some(table)
}

struct TableRef {
    schema: Option<String>,
    name: String,
    /// The token that names the reference in the query: its alias, else its table.
    owner: usize,
}

/// The tokens of the statement around `at`, as a range of indexes.
fn statement(tokens: &[Token], at: usize) -> (usize, usize) {
    let start = tokens[..at].iter().rposition(|t| t.punct(";")).map_or(0, |i| i + 1);
    let end = tokens[at..].iter().position(|t| t.punct(";")).map_or(tokens.len(), |i| at + i);
    (start, end)
}

const SET_OPERATORS: &[&str] = &["union", "intersect", "except", "minus"];
const AFTER_FROM: &[&str] = &[
    "where",
    "group",
    "having",
    "order",
    "limit",
    "offset",
    "fetch",
    "window",
    "for",
    "union",
    "intersect",
    "except",
    "minus",
    "qualify",
];

/// The FROM items at `level` (token indexes after FROM); `None` when one of them is not a plain table.
fn table_refs(tokens: &[Token], level: &[usize], qualified: bool, driver: DbDriver) -> Option<Vec<TableRef>> {
    let mut refs = Vec::new();
    let mut i = 0;
    let get = |i: usize| level.get(i).map(|&t| &tokens[t]);
    loop {
        // A name, and its schema before it.
        let first = get(i).filter(|t| t.is_name())?;
        let (mut schema, mut name, mut owner) = (None, name_of(first, driver), level[i]);
        i += 1;
        if get(i).is_some_and(|t| t.punct(".")) {
            let second = get(i + 1).filter(|t| t.is_name())?;
            schema = Some(name);
            (name, owner) = (name_of(second, driver), level[i + 1]);
            i += 2;
        }
        let explicit = get(i).is_some_and(|t| t.is(&["as"]));
        i += usize::from(explicit);
        if get(i).is_some_and(|t| t.is_name()) {
            owner = level[i];
            i += 1;
        } else if explicit {
            return None;
        }
        // A function call, or an alias that renames the columns.
        if get(i).is_some_and(|t| t.punct("(") || t.punct(".")) {
            return None;
        }
        refs.push(TableRef { schema, name, owner });
        if get(i).is_some_and(|t| t.is(&["on"])) {
            while get(i).is_some_and(|t| {
                !t.punct(",") && !t.is(&["join", "inner", "left", "right", "full", "cross", "natural"])
            }) {
                i += 1;
            }
        } else if get(i).is_some_and(|t| t.is(&["using"])) {
            // USING merges columns, which a list of both tables' columns would undo.
            if !qualified {
                return None;
            }
            i += 3;
        }
        let Some(next) = get(i) else { return Some(refs) };
        if !next.punct(",") {
            loop {
                let t = get(i)?;
                if t.is(&["join"]) {
                    break;
                }
                if !t.is(&["inner", "left", "right", "full", "outer", "cross", "natural"])
                    || t.is(&["natural"]) && !qualified
                {
                    return None;
                }
                i += 1;
            }
        }
        i += 1;
    }
}

/// The names `WITH` defines in the statement `tokens`.
fn ctes(tokens: &[Token], driver: DbDriver) -> Vec<String> {
    if !tokens.iter().any(|t| t.is(&["with"])) {
        return Vec::new();
    }
    let mut names = Vec::new();
    for (i, t) in tokens.iter().enumerate() {
        if !t.is_name() {
            continue;
        }
        let mut next = i + 1;
        if tokens.get(next).is_some_and(|t| t.punct("(")) {
            next += tokens[next..].iter().position(|t| t.punct(")")).map_or(tokens.len(), |n| n + 1);
        }
        if tokens.get(next).is_some_and(|t| t.is(&["as"]))
            && tokens.get(next + 1).is_some_and(|t| t.punct("(") || t.is(&["not", "materialized"]))
        {
            names.push(name_of(t, driver));
        }
    }
    names
}

/// A replacement of `from..to` by `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Replace {
    pub from: usize,
    pub to: usize,
    pub text: String,
}

/// Expand Column List: the columns the `*` at the caret stands for. `None` when there is no such star, or a table of
/// its FROM is not in `model`, so nothing would be dropped or merged unseen.
pub fn expand_star(text: &str, caret: usize, driver: DbDriver, model: &CompletionModel) -> Option<Replace> {
    let tokens = lex(text, driver);
    let star = tokens.iter().position(|t| t.punct("*") && t.from <= caret && caret <= t.to)?;
    let (start, end) = statement(&tokens, star);
    let parent = tokens[star].parent;
    let level: Vec<usize> = (start..end).filter(|&i| tokens[i].parent == parent).collect();
    let here = level.iter().position(|&i| i == star)?;
    let from = level[..here].iter().rposition(|&i| tokens[i].is(SET_OPERATORS)).map_or(0, |i| i + 1);
    let to = level[here..].iter().position(|&i| tokens[i].is(SET_OPERATORS)).map_or(level.len(), |i| here + i);
    let (level, here) = (&level[from..to], here - from);
    let tok = |i: usize| &tokens[level[i]];

    let select = (0..here).rev().find(|&i| tok(i).is(&["select"]))?;
    let from = (select..level.len()).find(|&i| tok(i).is(&["from"]))?;
    if from < here || !(tok(here + 1).punct(",") || here + 1 == from) {
        return None;
    }
    let before = tok(here - 1);
    let qualifier = before.punct(".").then(|| here.checked_sub(2)).flatten().map(tok);
    if before.punct(".") {
        if !qualifier.is_some_and(Token::is_name) || here >= 3 && tok(here - 3).punct(".") {
            return None;
        }
    } else if !(before.punct(",") || before.is(&["select", "distinct", "all"])) {
        return None;
    }
    let until = (from + 1..level.len()).find(|&i| tok(i).is(AFTER_FROM)).unwrap_or(level.len());
    let refs = table_refs(&tokens, &level[from + 1..until], qualifier.is_some(), driver)?;
    let ctes = ctes(&tokens[start..end], driver);
    if refs.iter().any(|r| r.schema.is_none() && ctes.iter().any(|c| same(c, &r.name, driver))) {
        return None;
    }
    let owner = |r: &TableRef| name_of(&tokens[r.owner], driver);
    let wanted: Vec<&TableRef> = match qualifier {
        Some(q) => {
            let q = name_of(q, driver);
            let found: Vec<_> = refs.iter().filter(|r| same(&owner(r), &q, driver)).collect();
            if found.len() != 1 {
                return None;
            }
            found
        }
        None => refs.iter().collect(),
    };
    for (i, a) in wanted.iter().enumerate() {
        if wanted[..i].iter().any(|b| same(&owner(a), &owner(b), driver)) {
            return None;
        }
    }
    let mut names: Vec<String> = Vec::new();
    for r in wanted {
        let table = find_table(model, r.schema.as_deref(), &r.name, driver)?;
        let prefix = match qualifier {
            Some(q) => Some(q.text),
            None => (refs.len() > 1).then(|| tokens[r.owner].text),
        };
        for column in &table.columns {
            let name = written(&column.name, driver);
            // The first name keeps the qualifier already in the text.
            names.push(match prefix.filter(|_| qualifier.is_none() || !names.is_empty()) {
                Some(p) => format!("{p}.{name}"),
                None => name,
            });
        }
    }
    Some(Replace { from: tokens[star].from, to: tokens[star].to, text: names.join(", ") })
}

/// The column each value of the INSERT statements goes to, as `(offset of the value, column)`: the values of every
/// VALUES row and the expressions of an INSERT … SELECT. Without a column list the table's columns in `model` count.
pub fn insert_columns(text: &str, driver: DbDriver, model: Option<&CompletionModel>) -> Vec<(usize, String)> {
    let tokens = lex(text, driver);
    let mut out = Vec::new();
    for insert in 0..tokens.len() {
        if !tokens[insert].is(&["insert", "replace"]) || !tokens.get(insert + 1).is_some_and(|t| t.is(&["into"])) {
            continue;
        }
        let end = statement(&tokens, insert).1;
        let mut i = insert + 2;
        let Some(first) = tokens[..end].get(i).filter(|t| t.is_name()) else { continue };
        let (mut schema, mut name) = (None, name_of(first, driver));
        i += 1;
        if tokens[..end].get(i).is_some_and(|t| t.punct(".")) {
            let Some(second) = tokens[..end].get(i + 1).filter(|t| t.is_name()) else { continue };
            schema = Some(name);
            name = name_of(second, driver);
            i += 2;
        }
        let listed = tokens[..end].get(i).is_some_and(|t| t.punct("("))
            && !tokens[..end].get(i + 1).is_some_and(|t| t.is(&["select", "with"]));
        let columns: Vec<String> = if listed {
            let list = i;
            let inner = (list + 1..end).take_while(|&t| !(tokens[t].punct(")") && tokens[t].parent != Some(list)));
            let names: Vec<String> = inner
                .clone()
                .filter(|&t| tokens[t].kind != Kind::Punct && tokens[t].parent == Some(list))
                .map(|t| name_of(&tokens[t], driver))
                .collect();
            i = inner.last().unwrap_or(list) + 2;
            names
        } else {
            let table = model.and_then(|m| find_table(m, schema.as_deref(), &name, driver));
            let Some(table) = table else { continue };
            table.columns.iter().map(|c| c.name.clone()).collect()
        };
        let level = tokens[insert].parent;
        while i < end && !tokens[i].is(&["values", "value", "select"]) {
            i += 1;
        }
        let Some(verb) = tokens[..end].get(i) else { continue };
        if verb.is(&["select"]) {
            let list = verb.parent;
            let mut item = i + 1;
            while tokens[..end].get(item).is_some_and(|t| t.is(&["distinct", "all"])) {
                item += 1;
            }
            let stop = (item..end)
                .find(|&t| tokens[t].parent == list && (tokens[t].is(&["from"]) || tokens[t].is(AFTER_FROM)))
                .unwrap_or(end);
            let items = split_items(&tokens, item, stop, list);
            // A star stands for an unknown number of columns.
            let star = |&(from, to): &(usize, usize)| tokens[to - 1].punct("*") && (from + 1 == to || to >= from + 3);
            if !items.iter().any(star) {
                out.extend(items.iter().zip(&columns).map(|((from, _), c)| (tokens[*from].from, c.clone())));
            }
            continue;
        }
        let mut row = i + 1;
        while tokens[..end].get(row).is_some_and(|t| t.punct("(") && t.parent == level) {
            let close = (row + 1..end).find(|&t| tokens[t].punct(")") && tokens[t].parent == level).unwrap_or(end);
            let items = split_items(&tokens, row + 1, close, Some(row));
            out.extend(items.iter().zip(&columns).map(|((from, _), c)| (tokens[*from].from, c.clone())));
            row = close + 1;
            if tokens[..end].get(row).is_some_and(|t| t.punct(",")) {
                row += 1;
            }
        }
    }
    out
}

/// The comma-separated, non-empty items of tokens `from..to` inside `parent`, as token ranges.
fn split_items(tokens: &[Token], from: usize, to: usize, parent: Option<usize>) -> Vec<(usize, usize)> {
    let mut items = Vec::new();
    let mut start = from;
    let commas = (from..to).filter(|&i| tokens[i].punct(",") && tokens[i].parent == parent);
    for end in commas.chain([to]) {
        if start < end {
            items.push((start, end));
        }
        start = end + 1;
    }
    items
}

/// The ORDER BY field of the table editor: column names, each with ASC or DESC, separated by commas.
pub fn order_by(text: &str, driver: DbDriver) -> Result<Vec<SortKey>, String> {
    let tokens = lex(text, driver);
    let skip = if tokens.len() > 1 && tokens[0].is(&["order"]) && tokens[1].is(&["by"]) { 2 } else { 0 };
    let wrong = || "ORDER BY takes column names, each with ASC or DESC, separated by commas".to_owned();
    let mut keys = Vec::new();
    let mut rest = &tokens[skip..];
    while let [column, tail @ ..] = rest {
        if !matches!(column.kind, Kind::Word | Kind::Quoted) {
            return Err(wrong());
        }
        let (descending, tail) = match tail {
            [d, tail @ ..] if d.is(&["desc"]) => (true, tail),
            [d, tail @ ..] if d.is(&["asc"]) => (false, tail),
            tail => (false, tail),
        };
        keys.push(SortKey { column: name_of(column, driver), descending });
        rest = match tail {
            [] => tail,
            [comma, tail @ ..] if comma.punct(",") && !tail.is_empty() => tail,
            _ => return Err(wrong()),
        };
    }
    Ok(keys)
}

/// The statement that drops a table or view.
pub fn drop_statement(driver: DbDriver, schema: &str, name: &str, kind: crate::DbTableKind, cascade: bool) -> String {
    let what = match kind {
        crate::DbTableKind::Table => "TABLE",
        crate::DbTableKind::View => "VIEW",
        crate::DbTableKind::MaterializedView => "MATERIALIZED VIEW",
    };
    format!("DROP {what} {}{}", sql::qualified(driver, schema, name), if cascade { " CASCADE" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CompletionColumn, DbTableKind};

    fn table(schema: &str, name: &str, columns: &[&str]) -> CompletionTable {
        let column = |name: &&str| CompletionColumn {
            name: (*name).to_owned(),
            data_type: "text".into(),
            nullable: true,
            primary_key: false,
            has_default: false,
            comment: None,
        };
        CompletionTable {
            schema: schema.into(),
            name: name.into(),
            kind: DbTableKind::Table,
            columns: columns.iter().map(column).collect(),
        }
    }

    fn model() -> CompletionModel {
        CompletionModel {
            default_schema: "main".into(),
            tables: vec![
                table("main", "users", &["id", "email", "name", "created_at"]),
                table("main", "products", &["id", "title"]),
                table("main", "big_orders", &["id", "user_id", "total"]),
                table("main", "orders", &["id", "user_id"]),
            ],
            foreign_keys: Vec::new(),
        }
    }

    fn expand_in(sql: &str, driver: DbDriver, model: &CompletionModel) -> Option<String> {
        let caret = sql.find('|').expect("a caret");
        let text = sql.replacen('|', "", 1);
        let r = expand_star(&text, caret, driver, model)?;
        Some(format!("{}{}{}", &text[..r.from], r.text, &text[r.to..]))
    }

    fn expand(sql: &str) -> Option<String> {
        expand_in(sql, DbDriver::Sqlite, &model())
    }

    #[test]
    fn a_star_becomes_the_columns_in_catalog_order() {
        assert_eq!(expand("SELECT |* FROM users").unwrap(), "SELECT id, email, name, created_at FROM users");
        assert_eq!(
            expand("select distinct *| from main.products;").unwrap(),
            "select distinct id, title from main.products;"
        );
    }

    #[test]
    fn a_join_qualifies_each_side_with_the_name_in_the_query() {
        let from = " FROM users AS \"User Info\" JOIN products p ON p.id = \"User Info\".id";
        assert_eq!(
            expand(&format!("SELECT *|{from}")).unwrap(),
            format!(
                "SELECT \"User Info\".id, \"User Info\".email, \"User Info\".name, \"User Info\".created_at, p.id, p.title{from}"
            )
        );
        assert_eq!(expand(&format!("SELECT 1, p.|*, 2{from}")).unwrap(), format!("SELECT 1, p.id, p.title, 2{from}"));
        let from = " FROM products p JOIN big_orders b ON p.id = b.id, products q";
        assert_eq!(
            expand(&format!("SELECT *|{from}")).unwrap(),
            format!("SELECT p.id, p.title, b.id, b.user_id, b.total, q.id, q.title{from}")
        );
    }

    #[test]
    fn a_star_belongs_to_its_own_query_block() {
        let sql = "SELECT * FROM users; SELECT * FROM orders WHERE EXISTS (SELECT *| FROM products)";
        assert_eq!(expand(sql).unwrap(), sql.replace("*|", "id, title"));
        assert_eq!(
            expand("SELECT id, name FROM users UNION ALL SELECT *| FROM products").unwrap(),
            "SELECT id, name FROM users UNION ALL SELECT id, title FROM products"
        );
        assert_eq!(
            expand("INSERT INTO users (id, name) SELECT *| FROM products").unwrap(),
            "INSERT INTO users (id, name) SELECT id, title FROM products"
        );
    }

    #[test]
    fn names_are_quoted_as_the_dialect_needs_and_found_in_the_default_schema() {
        let mut m = model();
        m.default_schema = "other".into();
        m.tables.push(table("other", "users", &["order", "Full Name"]));
        let pg = |sql| expand_in(sql, DbDriver::Postgres, &m);
        assert_eq!(pg("SELECT u.*| FROM users u").unwrap(), "SELECT u.\"order\", u.\"Full Name\" FROM users u");
        assert_eq!(
            expand_in("SELECT *| FROM users", DbDriver::Mysql, &m).unwrap(),
            "SELECT `order`, `Full Name` FROM users"
        );
        m.default_schema = String::new();
        assert_eq!(expand_in("SELECT *| FROM users", DbDriver::Sqlite, &m), None, "two tables fit");
        m.default_schema = "missing".into();
        assert_eq!(expand_in("SELECT *| FROM users", DbDriver::Sqlite, &m), None);
    }

    #[test]
    fn what_the_catalog_cannot_answer_is_left_alone() {
        for sql in [
            "SELECT COUNT(*|) FROM users",
            "SELECT 2 *| 3 FROM users",
            "SELECT '*|' FROM users",
            "SELECT /* *| */ id FROM users",
            "SELECT *| FROM missing",
            "SELECT *| FROM users JOIN missing ON true",
            "SELECT *| FROM users JOIN",
            "SELECT *| FROM users JOIN (SELECT id FROM products) ON true",
            "SELECT *| FROM users u JOIN products u ON true",
            "SELECT *| FROM users AS u(a, b, c, d)",
            "WITH users AS (SELECT id FROM products) SELECT *| FROM users",
            "SELECT x.*| FROM users u",
            "SELECT *| FROM users JOIN orders USING (id)",
            "SELECT *| FROM users NATURAL JOIN orders",
            "SELECT *| EXCLUDE (name) FROM users",
            "SELECT *| FROM (SELECT * FROM users) u",
            "SELECT *| FROM users()",
            "SELECT *| FROM users() u",
            "SELECT *|",
            "*|",
        ] {
            assert_eq!(expand(sql), None, "{sql}");
        }
    }

    fn hints(sql: &str) -> Vec<(String, String)> {
        let text = |at: usize| sql[at..].split([',', ')', ' ']).next().unwrap_or_default().to_owned();
        insert_columns(sql, DbDriver::Sqlite, Some(&model())).into_iter().map(|(at, c)| (text(at), c)).collect()
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| ((*a).to_owned(), (*b).to_owned())).collect()
    }

    #[test]
    fn insert_values_name_their_columns() {
        assert_eq!(
            hints("INSERT INTO users (id, \"name\") VALUES (1, 'Ann'), (2, upper('b, c'));"),
            pairs(&[("1", "id"), ("'Ann'", "name"), ("2", "id"), ("upper('b", "name")])
        );
        // The table's own columns without a list; the values typed so far.
        assert_eq!(hints("insert into main.products values (7, 'x')"), pairs(&[("7", "id"), ("'x'", "title")]));
        assert_eq!(hints("INSERT INTO products VALUES (7, "), pairs(&[("7", "id")]));
        assert_eq!(hints("INSERT INTO missing VALUES (7)"), []);
        assert_eq!(hints("INSERT INTO products"), []);
        assert_eq!(hints("INSERT INTO products ("), []);
    }

    #[test]
    fn insert_select_names_the_columns_of_its_expressions() {
        assert_eq!(
            hints("INSERT INTO products (id, title) SELECT id, max(name, 'a') FROM users"),
            pairs(&[("id", "id"), ("max(name", "title")])
        );
        assert_eq!(hints("INSERT INTO products SELECT * FROM users"), []);
        assert_eq!(hints("INSERT INTO products SELECT u.*, 1 FROM users u"), []);
    }

    #[test]
    fn order_by_reads_columns_and_directions() {
        let key = |column: &str, descending| SortKey { column: column.into(), descending };
        assert_eq!(order_by("", DbDriver::Sqlite), Ok(vec![]));
        assert_eq!(
            order_by("name desc, \"Full Name\", id ASC", DbDriver::Sqlite),
            Ok(vec![key("name", true), key("Full Name", false), key("id", false)])
        );
        assert_eq!(order_by("ORDER BY Id", DbDriver::Postgres), Ok(vec![key("id", false)]));
        for bad in ["name,", "lower(name)", "1; drop table t", "name desc desc", "3"] {
            assert!(order_by(bad, DbDriver::Sqlite).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_drop_names_the_kind_of_the_object() {
        let drop = |kind, cascade| drop_statement(DbDriver::Postgres, "public", "a\"b", kind, cascade);
        assert_eq!(drop(DbTableKind::Table, false), "DROP TABLE \"public\".\"a\"\"b\"");
        assert_eq!(drop(DbTableKind::MaterializedView, true), "DROP MATERIALIZED VIEW \"public\".\"a\"\"b\" CASCADE");
    }
}
