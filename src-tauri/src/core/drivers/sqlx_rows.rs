//! The parts of running a query that PostgreSQL, MySQL and SQLite share.
use super::Page;

/// Adds paging to a SELECT. Anything else runs as it is.
pub fn paged(sql: &str, page: Page) -> String {
    let sql = sql.trim();
    match (page.number, page.size) {
        (Some(number), Some(size)) if size > 0 && starts_with(sql, "SELECT") => format!(
            "SELECT * FROM ({}) AS __sqlmate_q LIMIT {size} OFFSET {}",
            sql.trim_end_matches(';'),
            number.saturating_mul(size)
        ),
        _ => sql.to_string(),
    }
}

pub fn counted(sql: &str, page: Page) -> Option<String> {
    let sql = sql.trim();
    (page.number.is_some() && starts_with(sql, "SELECT"))
        .then(|| format!("SELECT COUNT(*) FROM ({}) AS __sqlmate_count_q", sql.trim_end_matches(';')))
}

pub fn starts_with(sql: &str, word: &str) -> bool {
    sql.trim_start().get(..word.len()).is_some_and(|start| start.eq_ignore_ascii_case(word))
}

/// Runs any SQL on a pool and collects its rows.
macro_rules! run_sql {
    ($pool:expr, $sql:expr, $page:expr, $values:path) => {{
        let (pool, sql, page): (_, &str, Page) = ($pool, $sql, $page);
        let start = std::time::Instant::now();
        let mut total_count = None;
        if let Some(count) = sqlx_rows::counted(sql, page) {
            if let Ok(row) = sqlx::query(AssertSqlSafe(count)).fetch_one(pool).await {
                total_count = Some(row.get::<i64, _>(0) as u64);
            }
        }
        let mut stream = sqlx::raw_sql(AssertSqlSafe(sqlx_rows::paged(sql, page))).fetch_many(pool);
        let (mut rows, mut columns, mut affected_rows) = (Vec::new(), Vec::new(), 0);
        while let Some(next) = futures::StreamExt::next(&mut stream).await {
            match next? {
                sqlx::Either::Left(result) => affected_rows += result.rows_affected(),
                sqlx::Either::Right(row) => {
                    if columns.is_empty() {
                        columns = row.columns().iter().map(|column| column.name().to_string()).collect();
                    }
                    rows.push($values(&row));
                }
            }
        }
        // An empty result has no row to read the column names from.
        if columns.is_empty()
            && (sqlx_rows::starts_with(sql, "SELECT") || sqlx_rows::starts_with(sql, "WITH"))
        {
            if let Ok(statement) = pool.prepare(AssertSqlSafe(sql).into_sql_str()).await {
                columns = statement.columns().iter().map(|column| column.name().to_string()).collect();
            }
        }
        Ok(QueryResult {
            columns,
            rows,
            affected_rows,
            execution_time_ms: start.elapsed().as_millis() as u64,
            total_count,
            page: page.number,
            page_size: page.size,
            has_more: None,
        })
    }};
}

/// Runs a SELECT on a connection that already refuses writes.
macro_rules! run_read_only {
    ($connection:expr, $sql:expr, $page:expr, $values:path) => {{
        let page: Page = $page;
        let start = std::time::Instant::now();
        let sql = sqlx_rows::paged($sql, page);
        let rows = sqlx::query(AssertSqlSafe(sql.as_str())).fetch_all($connection).await?;
        let columns = match rows.first() {
            Some(row) => row.columns().iter().map(|column| column.name().to_string()).collect(),
            None => Executor::prepare($connection, AssertSqlSafe(sql.as_str()).into_sql_str())
                .await?
                .columns()
                .iter()
                .map(|column| column.name().to_string())
                .collect(),
        };
        Ok(QueryResult {
            columns,
            rows: rows.iter().map(|row| $values(row)).collect(),
            affected_rows: 0,
            execution_time_ms: start.elapsed().as_millis() as u64,
            total_count: None,
            page: page.number,
            page_size: page.size,
            has_more: None,
        })
    }};
}

/// The table tab: one page, and whether there is another.
macro_rules! browse_table {
    ($driver:expr, $browse:expr, $dialect:expr) => {{
        let mut result = $driver.query(&$browse.sql($dialect)?, Page::default(), false).await?;
        let size = $browse.page_size() as usize;
        result.has_more = Some(result.rows.len() > size);
        result.rows.truncate(size);
        Ok(result)
    }};
}

pub(super) use {browse_table, run_read_only, run_sql};
