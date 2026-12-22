//! Bound, read-only navigation. Prepared statements use binary protocols on
//! PostgreSQL/MySQL, so ask those servers for the text representation explicitly.
use super::*;
use crate::{CellValue, DbManager, TablePage, sql};

impl DbManager {
    pub async fn related_page(
        &self,
        id: &str,
        schema: &str,
        table: &str,
        key: &[CellValue],
        limit: u32,
    ) -> IdeResult<TablePage> {
        if key.is_empty() || key.iter().any(|k| k.value.is_none()) {
            return Err(IdeError::invalid("No related rows for a NULL or missing key"));
        }
        let pool = self.pool(id).await?;
        let details = Box::pin(Self::table_details_on(&pool, None, schema, table)).await?;
        let d = pool.driver();
        let name = sql::qualified(d, schema, table);
        let text = |s: &str| {
            let column = sql::quote_ident(d, s);
            match d {
                DbDriver::Postgres => format!("CAST({column} AS TEXT)"),
                DbDriver::Mysql => format!("CAST({column} AS CHAR)"),
                _ => column,
            }
        };
        let start = Instant::now();
        let mut conn = Held::acquire(&pool).await?;
        conn.apply_context(None).await?;
        // The bound value is cast to the column's type, never the column to text, so its index is used.
        let pg_types: Vec<(String, String)> = match &mut conn {
            Held::Postgres(c) => sqlx::query_as(
                "SELECT attname::text, format_type(atttypid, -1) FROM pg_attribute \
                 WHERE attrelid = CAST(format('%I.%I', CAST($1 AS TEXT), CAST($2 AS TEXT)) AS regclass) \
                 AND attnum > 0 AND NOT attisdropped",
            )
            .bind(schema)
            .bind(table)
            .fetch_all(&mut ****c)
            .await
            .map_err(db_err)?,
            _ => Vec::new(),
        };
        let mut predicates = Vec::new();
        let mut values = Vec::new();
        for (i, k) in key.iter().enumerate() {
            let Some(column) = details.columns.iter().find(|c| c.name == k.column) else {
                return Err(IdeError::invalid("Key column changed. Refresh the table."));
            };
            let param = if d == DbDriver::Postgres { format!("${}", i + 1) } else { "?".into() };
            let pg_type = pg_types.iter().find(|(name, _)| *name == k.column).map(|(_, t)| t.as_str());
            let binary = binary_type(&column.data_type, false);
            let value = k.value.as_deref().unwrap_or_default();
            let column = sql::quote_ident(d, &k.column);
            let bytes = unhex(value);
            match (d, pg_type) {
                (DbDriver::Postgres, Some(t)) => match bytes.filter(|_| t == "bytea") {
                    Some(b) => {
                        values.push(Bound::Bytes(b));
                        predicates.push(format!("{column} = {param}"));
                    }
                    None => {
                        values.push(Bound::Text(value));
                        predicates.push(format!("{column} = CAST({param} AS {t})"));
                    }
                },
                // SQLite stores what it is given, and the grid shows a UTF-8 BLOB and TEXT alike: match either.
                (DbDriver::Sqlite, _) if binary || bytes.is_some() => {
                    values.push(Bound::Text(value));
                    values.push(Bound::Bytes(bytes.unwrap_or_else(|| value.as_bytes().to_vec())));
                    predicates.push(format!("{column} IN (?, ?)"));
                }
                (DbDriver::Mysql, _) if binary && bytes.is_some() => {
                    values.push(Bound::Bytes(bytes.unwrap_or_default()));
                    predicates.push(format!("{column} = {param}"));
                }
                _ => {
                    values.push(Bound::Text(value));
                    predicates.push(format!("{column} = {param}"));
                }
            }
        }
        let fields = details.columns.iter().map(|c| text(&c.name)).collect::<Vec<_>>().join(", ");
        let max = limit.clamp(1, 10000) as usize;
        let statement = format!("SELECT {fields} FROM {name} WHERE {} LIMIT {}", predicates.join(" AND "), max + 1);
        macro_rules! fetch_bound {
            ($conn:expr) => {{
                let mut query = sqlx::query(sqlx::AssertSqlSafe(statement.clone()));
                for v in &values {
                    query = match v {
                        Bound::Text(s) => query.bind(*s),
                        Bound::Bytes(b) => query.bind(b.as_slice()),
                    };
                }
                query
                    .fetch_all(&mut **$conn)
                    .await
                    .map_err(db_err)?
                    .iter()
                    .map(|r| (0..details.columns.len()).map(|i| cell(r, i, Cells::Display)).collect())
                    .collect::<Vec<Vec<Option<String>>>>()
            }};
        }
        let mut rows = match &mut conn {
            Held::Sqlite(c) => fetch_bound!(c),
            Held::Postgres(c) => fetch_bound!(&mut ***c),
            Held::Mysql(c) => fetch_bound!(&mut ***c),
            _ => return Err(IdeError::invalid("Related rows require SQLite, PostgreSQL or MySQL")),
        };
        let has_more = rows.len() > max;
        rows.truncate(max);
        let columns = details
            .columns
            .iter()
            .map(|c| ResultColumn { name: c.name.clone(), type_name: c.data_type.clone() })
            .collect();
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.;
        let result = QueryResult {
            statement,
            columns,
            rows,
            affected: None,
            has_more,
            elapsed_ms,
            execution_ms: elapsed_ms,
            truncated: Vec::new(),
        };
        Ok(TablePage { result, details, offset: 0. })
    }
}

enum Bound<'a> {
    Text(&'a str),
    Bytes(Vec<u8>),
}

/// `0x…` as result grids show bytes, or `\x…` as PostgreSQL writes `bytea`.
fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits = text.strip_prefix("0x").or_else(|| text.strip_prefix("\\x"))?;
    if digits.len() % 2 != 0 {
        return None;
    }
    (0..digits.len()).step_by(2).map(|i| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok()).collect()
}
