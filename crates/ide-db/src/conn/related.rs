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
        let details = Self::table_details_on(&pool, None, schema, table).await?;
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
        let mut predicates = Vec::new();
        for (i, k) in key.iter().enumerate() {
            if !details.columns.iter().any(|c| c.name == k.column) {
                return Err(IdeError::invalid("Key column changed. Refresh the table."));
            }
            let param = if d == DbDriver::Postgres { format!("${}", i + 1) } else { "?".into() };
            predicates.push(format!("{} = {param}", text(&k.column)));
        }
        let fields = details.columns.iter().map(|c| text(&c.name)).collect::<Vec<_>>().join(", ");
        let max = limit.clamp(1, 10000) as usize;
        let statement = format!("SELECT {fields} FROM {name} WHERE {} LIMIT {}", predicates.join(" AND "), max + 1);
        let start = Instant::now();
        let mut conn = Held::acquire(&pool).await?;
        conn.apply_context(None).await?;
        macro_rules! fetch_bound {
            ($conn:expr) => {{
                let mut query = sqlx::query(sqlx::AssertSqlSafe(statement.clone()));
                for k in key {
                    query = query.bind(k.value.as_deref());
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
