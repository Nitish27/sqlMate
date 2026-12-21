use super::{explain_statement, sqlx_rows, table_or_view, Driver, Page, SqlDriver};
use crate::core::dialect::{count_sql, duckdb_table, Browse, Dialect};
use crate::core::duckdb_database::DuckDbDatabase;
use crate::core::query_engine::MAX_QUERY_RESULT_ROWS;
use crate::core::query_parameters::ParameterValue;
use crate::core::{
    cell_values, postgres_table, read_only_sql::validate_read_only_sql, AiSchemaTable, FilterConfig,
    ForeignKeyStructure, QueryResult, SidebarItem, SidebarItemType, TableColumnStructure,
    TableConstraintStructure, TableIndexStructure, TableMetadata, TableStructure,
};
use crate::importer::sql_splitter::SqlReader;
use anyhow::{bail, Result};
use async_trait::async_trait;
use duckdb::types::{Value as Cell, ValueRef};
use duckdb::{params, params_from_iter, Connection};
use serde_json::Value;
use std::sync::Arc;
use std::time::Instant;

pub struct DuckDb {
    pub database: Arc<DuckDbDatabase>,
    pub path: String,
}

#[derive(Debug, Default)]
pub struct Output {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Value>>,
    pub affected: u64,
    pub truncated: bool,
}

/// Runs every statement, and returns the last result that has rows to show.
pub fn run_script(connection: &Connection, sql: &str, parameters: &[ParameterValue]) -> Result<Output> {
    let mut shown = Output::default();
    let mut affected = 0;
    for statement in statements(sql) {
        let output = run_statement(connection, &statement, parameters)?;
        affected += output.affected;
        if !output.columns.is_empty() {
            shown = output;
        }
    }
    Ok(Output { affected, ..shown })
}

fn statements(sql: &str) -> Vec<String> {
    let mut reader = SqlReader::new(sql.as_bytes(), Dialect::DuckDb);
    let mut statements = Vec::new();
    loop {
        match reader.next_statement() {
            Ok(Some(statement)) => statements.push(statement.sql),
            Ok(None) => return statements,
            // DuckDB explains what is wrong, and runs nothing of a script it cannot read.
            Err(_) => return vec![sql.to_string()],
        }
    }
}

fn first_word(sql: &str) -> String {
    let mut reader = SqlReader::new(sql.as_bytes(), Dialect::DuckDb);
    let statement = reader.next_statement().ok().flatten();
    statement.and_then(|statement| statement.words.into_iter().next()).unwrap_or_default()
}

fn bind(parameters: &[ParameterValue]) -> Vec<Cell> {
    let cell = |value: &ParameterValue| match value {
        ParameterValue::Text(value) => Cell::Text(value.clone()),
        ParameterValue::Integer(value) => Cell::BigInt(*value),
        ParameterValue::Float(value) => Cell::Double(*value),
        ParameterValue::Boolean(value) => Cell::Boolean(*value),
        ParameterValue::Null => Cell::Null,
    };
    parameters.iter().map(cell).collect()
}

fn run_statement(connection: &Connection, sql: &str, parameters: &[ParameterValue]) -> Result<Output> {
    let word = first_word(sql);
    let reads = matches!(
        word.as_str(),
        "select" | "with" | "from" | "values" | "table" | "pivot" | "unpivot" | "show" | "describe" | "desc" | "summarize"
    );
    if reads {
        if let Some(query) = displayable(connection, sql, parameters) {
            return collect(connection, &query, parameters);
        }
    }
    let mut output = collect(connection, sql, parameters)?;
    // Changes answer with a single number, and other commands with nothing.
    let returns_rows = sql.to_ascii_lowercase().contains("returning");
    if !reads && !returns_rows && (output.columns == ["Count"] || output.columns == ["Success"]) {
        let count = output.rows.first().and_then(|row| row[0].as_u64()).unwrap_or(0);
        output = Output { affected: count, ..Output::default() };
    }
    Ok(output)
}

/// The query with a row limit, and with DuckDB itself writing out every type that has no exact
/// JSON form. `None` when the statement cannot be part of another query.
fn displayable(connection: &Connection, sql: &str, parameters: &[ParameterValue]) -> Option<String> {
    let sql = sql.trim().trim_end_matches(';');
    let describe = |query: String| -> duckdb::Result<Vec<(String, String)>> {
        connection
            .prepare(&query)?
            .query_map(params_from_iter(bind(parameters)), |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    };
    let mut columns = describe(format!("DESCRIBE SELECT * FROM (\n{sql}\n)")).ok()?;
    // In there a second `id` is called `id_1`.
    if columns.iter().any(|(name, _)| name.ends_with(|last: char| last.is_ascii_digit())) {
        let original = describe(format!("DESCRIBE {sql}")).unwrap_or_default();
        if original.len() == columns.len() {
            columns = original;
        }
    }
    let quote = |name: &str| Dialect::DuckDb.identifier(name);
    let values: Vec<_> = columns
        .iter()
        .enumerate()
        .map(|(index, (name, data_type))| match data_type.as_str() {
            "BOOLEAN" | "TINYINT" | "SMALLINT" | "INTEGER" | "BIGINT" | "UTINYINT" | "USMALLINT"
            | "UINTEGER" | "UBIGINT" | "FLOAT" | "DOUBLE" | "VARCHAR" | "BLOB" => {
                format!("c{index} AS {}", quote(name))
            }
            _ => format!("CAST(c{index} AS VARCHAR) AS {}", quote(name)),
        })
        .collect();
    let names: Vec<_> = (0..columns.len()).map(|index| format!("c{index}")).collect();
    Some(format!(
        "SELECT {} FROM (\n{sql}\n) AS sqlmate_result({}) LIMIT {}",
        values.join(", "),
        names.join(", "),
        MAX_QUERY_RESULT_ROWS + 1
    ))
}

fn collect(connection: &Connection, sql: &str, parameters: &[ParameterValue]) -> Result<Output> {
    let mut statement = connection.prepare(sql)?;
    let mut cursor = statement.query(params_from_iter(bind(parameters)))?;
    let columns = cursor.as_ref().map(|statement| statement.column_names()).unwrap_or_default();
    let mut output = Output { columns, ..Output::default() };
    while let Some(row) = cursor.next()? {
        if output.rows.len() as u64 == MAX_QUERY_RESULT_ROWS {
            output.truncated = true;
            break;
        }
        let values = (0..output.columns.len()).map(|index| row.get_ref(index).map(json_value));
        output.rows.push(values.collect::<duckdb::Result<_>>()?);
    }
    Ok(output)
}

fn json_value(value: ValueRef<'_>) -> Value {
    match value {
        ValueRef::Null => Value::Null,
        ValueRef::Boolean(value) => Value::Bool(value),
        ValueRef::TinyInt(value) => Value::from(value),
        ValueRef::SmallInt(value) => Value::from(value),
        ValueRef::Int(value) => Value::from(value),
        ValueRef::BigInt(value) => cell_values::signed(value),
        ValueRef::UTinyInt(value) => Value::from(value),
        ValueRef::USmallInt(value) => Value::from(value),
        ValueRef::UInt(value) => Value::from(value),
        ValueRef::UBigInt(value) => cell_values::unsigned(value),
        ValueRef::Float(value) => cell_values::single(value),
        ValueRef::Double(value) => cell_values::double(value),
        ValueRef::Text(value) => Value::String(String::from_utf8_lossy(value).into_owned()),
        ValueRef::Blob(value) => cell_values::hex(value),
        ValueRef::HugeInt(value) => Value::String(value.to_string()),
        ValueRef::UHugeInt(value) => Value::String(value.to_string()),
        ValueRef::Decimal(value) => Value::String(value.to_string()),
        // Only the few statements that cannot be wrapped, such as INSERT ... RETURNING.
        ValueRef::Enum(..) => match value.to_owned() {
            Cell::Enum(text) => Value::String(text),
            _ => cell_values::unreadable("ENUM"),
        },
        ValueRef::Timestamp(unit, value) => {
            chrono::DateTime::from_timestamp_micros(unit.to_micros(value))
                .map(|time| Value::String(time.naive_utc().to_string()))
                .unwrap_or_else(|| cell_values::unreadable("TIMESTAMP"))
        }
        ValueRef::Date32(days) => chrono::NaiveDate::from_ymd_opt(1970, 1, 1)
            .and_then(|epoch| epoch.checked_add_signed(chrono::Duration::days(days.into())))
            .map(|date| Value::String(date.to_string()))
            .unwrap_or_else(|| cell_values::unreadable("DATE")),
        other => cell_values::unreadable(&other.data_type().to_string()),
    }
}

/// Runs work that the database refuses to turn into a change.
pub fn read_only<T>(connection: &Connection, work: impl FnOnce() -> Result<T>) -> Result<T> {
    connection.execute_batch("BEGIN TRANSACTION READ ONLY")?;
    let result = work();
    connection.execute_batch("ROLLBACK").ok();
    result
}

/// DuckDB lists are read as JSON text.
fn names(json: Option<String>) -> Vec<String> {
    json.and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default()
}

fn structure(connection: &Connection, table: &str) -> Result<TableStructure> {
    let (schema, name) = duckdb_table(table);
    let place = [&schema, &name];
    let mut constraints = Vec::new();
    let mut foreign_keys = Vec::new();
    let mut primary_key = Vec::new();
    let mut query = connection.prepare(
        "SELECT constraint_name, constraint_type, constraint_text,
            to_json(constraint_column_names)::VARCHAR, referenced_table,
            to_json(referenced_column_names)::VARCHAR
         FROM duckdb_constraints()
         WHERE database_name = current_database() AND schema_name = ? AND table_name = ?
         ORDER BY constraint_index",
    )?;
    let mut rows = query.query(place)?;
    while let Some(row) = rows.next()? {
        let constraint_type: String = row.get(1)?;
        let definition: String = row.get(2)?;
        let constraint_name = row.get::<_, Option<String>>(0)?.unwrap_or_else(|| definition.clone());
        let columns = names(row.get(3)?);
        match constraint_type.as_str() {
            "PRIMARY KEY" => primary_key = columns,
            "FOREIGN KEY" => foreign_keys.push(ForeignKeyStructure {
                name: constraint_name.clone(),
                source_columns: columns,
                // DuckDB does not allow references to another schema.
                target_table: postgres_table::encode(&schema, &row.get::<_, Option<String>>(4)?.unwrap_or_default()),
                target_columns: names(row.get(5)?),
                ..Default::default()
            }),
            _ => {}
        }
        constraints.push(TableConstraintStructure { name: constraint_name, constraint_type, definition });
    }

    let columns = connection
        .prepare(
            "SELECT column_name, data_type, is_nullable, column_default, comment FROM duckdb_columns()
             WHERE database_name = current_database() AND schema_name = ? AND table_name = ?
             ORDER BY column_index",
        )?
        .query_map(place, |row| {
            let name: String = row.get(0)?;
            Ok(TableColumnStructure {
                is_primary_key: primary_key.contains(&name),
                name,
                data_type: row.get(1)?,
                is_nullable: row.get(2)?,
                default_value: row.get(3)?,
                comment: row.get(4)?,
                full_type: row.get(1)?,
                default_sql: row.get(3)?,
                ..Default::default()
            })
        })?
        .collect::<duckdb::Result<Vec<_>>>()?;
    if columns.is_empty() {
        bail!("Table not found: {table}");
    }

    let indexes = connection
        .prepare(
            "SELECT index_name, is_unique, expressions FROM duckdb_indexes()
             WHERE database_name = current_database() AND schema_name = ? AND table_name = ?
             ORDER BY index_name",
        )?
        .query_map(place, |row| {
            let expressions: String = row.get::<_, Option<String>>(2)?.unwrap_or_default();
            let expressions = expressions.trim_start_matches('[').trim_end_matches(']');
            Ok(TableIndexStructure {
                name: row.get(0)?,
                columns: expressions.split(", ").map(|name| name.trim_matches(['\'', '"']).to_string()).collect(),
                is_unique: row.get(1)?,
                index_type: "ART".to_string(),
                ..Default::default()
            })
        })?
        .collect::<duckdb::Result<Vec<_>>>()?;
    Ok(TableStructure { columns, indexes, constraints, foreign_keys })
}

fn ai_tables(connection: &Connection) -> Result<Vec<AiSchemaTable>> {
    let mut query = connection.prepare(
        "SELECT c.schema_name, c.table_name, t.table_type, c.column_name, c.data_type, c.is_nullable,
            c.column_default, coalesce(list_contains(k.constraint_column_names, c.column_name), false)
         FROM duckdb_columns() c
         JOIN information_schema.tables t ON t.table_catalog = c.database_name
            AND t.table_schema = c.schema_name AND t.table_name = c.table_name
         LEFT JOIN duckdb_constraints() k ON k.database_name = c.database_name
            AND k.schema_name = c.schema_name AND k.table_name = c.table_name
            AND k.constraint_type = 'PRIMARY KEY'
         WHERE c.database_name = current_database() AND NOT c.internal
         ORDER BY c.schema_name, c.table_name, c.column_index",
    )?;
    let mut rows = query.query([])?;
    let mut tables: Vec<AiSchemaTable> = Vec::new();
    while let Some(row) = rows.next()? {
        let (schema, name): (String, String) = (row.get(0)?, row.get(1)?);
        if tables.last().is_none_or(|last| last.name != name || last.schema.as_ref() != Some(&schema)) {
            let item_type = table_or_view(&row.get::<_, String>(2)?);
            tables.push(AiSchemaTable { name, schema: Some(schema), item_type, columns: Vec::new() });
        }
        if let Some(table) = tables.last_mut() {
            table.columns.push(TableColumnStructure {
                name: row.get(3)?,
                data_type: row.get(4)?,
                is_nullable: row.get(5)?,
                default_value: row.get(6)?,
                is_primary_key: row.get(7)?,
                comment: None,
                ..Default::default()
            });
        }
    }
    Ok(tables)
}

#[async_trait]
impl Driver for DuckDb {
    async fn databases(&self) -> Result<Vec<String>> {
        Ok(vec![self.path.clone()])
    }
}

#[async_trait]
impl SqlDriver for DuckDb {

    async fn apply_ddl(&self, statements: &[String]) -> Result<()> {
        let statements = statements.to_vec();
        self.database
            .run(move |connection| {
                connection.execute_batch("BEGIN TRANSACTION")?;
                for sql in &statements {
                    if let Err(error) = connection.execute_batch(sql) {
                        connection.execute_batch("ROLLBACK").ok();
                        return Err(error.into());
                    }
                }
                connection.execute_batch("COMMIT")?;
                Ok(())
            })
            .await
    }

    async fn sidebar(&self) -> Result<Vec<SidebarItem>> {
        self.database
            .run(|connection| {
                let mut query = connection.prepare(
                    "SELECT table_schema, table_name, table_type FROM information_schema.tables
                     WHERE table_catalog = current_database()
                        AND table_schema NOT IN ('information_schema', 'pg_catalog')
                     ORDER BY table_schema, table_name",
                )?;
                let items = query.query_map([], |row| {
                    Ok(SidebarItem {
                        schema: row.get(0)?,
                        name: row.get(1)?,
                        item_type: table_or_view(&row.get::<_, String>(2)?),
                        routine: None,
                    })
                })?;
                Ok(items.collect::<duckdb::Result<_>>()?)
            })
            .await
    }

    async fn tables(&self) -> Result<Vec<String>> {
        Ok(self.sidebar().await?.into_iter()
            .filter(|item| matches!(item.item_type, SidebarItemType::Table))
            .map(|item| postgres_table::encode(item.schema.as_deref().unwrap_or("main"), &item.name))
            .collect())
    }

    async fn structure(&self, table: &str) -> Result<TableStructure> {
        let table = table.to_string();
        self.database.run(move |connection| structure(connection, &table)).await
    }

    async fn completion_columns(&self, table: &str, schema: Option<&str>) -> Result<Vec<String>> {
        let (schema, table) = (schema.unwrap_or("main").to_string(), table.to_string());
        self.database
            .run(move |connection| {
                let mut query = connection.prepare(
                    "SELECT column_name FROM duckdb_columns() WHERE database_name = current_database()
                        AND schema_name = ? AND table_name = ? ORDER BY column_index",
                )?;
                let columns = query.query_map([schema, table], |row| row.get(0))?;
                Ok(columns.collect::<duckdb::Result<_>>()?)
            })
            .await
    }

    async fn metadata(&self, table: &str) -> Result<TableMetadata> {
        let (schema, name) = duckdb_table(table);
        self.database
            .run(move |connection| {
                // DuckDB does not report the size of a table without reading all its blocks.
                let comment = connection
                    .query_row(
                        "SELECT comment FROM duckdb_tables() WHERE database_name = current_database()
                            AND schema_name = ? AND table_name = ?",
                        params![schema, name],
                        |row| row.get(0),
                    )
                    .unwrap_or(None);
                Ok(TableMetadata { total_size: None, data_size: None, index_size: None, comment })
            })
            .await
    }

    async fn ai_tables(&self) -> Result<Vec<AiSchemaTable>> {
        self.database.run(ai_tables).await
    }

    async fn table_data(&self, browse: &Browse) -> Result<QueryResult> {
        sqlx_rows::browse_table!(self, browse, Dialect::DuckDb)
    }

    async fn count(&self, table: &str, filters: &[FilterConfig]) -> Result<u64> {
        let sql = count_sql(table, filters, Dialect::DuckDb);
        let count: i64 = self.database
            .run(move |connection| Ok(connection.query_row(&sql, [], |row| row.get(0))?))
            .await?;
        Ok(count as u64)
    }

    async fn query(&self, sql: &str, page: Page, guarded: bool) -> Result<QueryResult> {
        if guarded {
            validate_read_only_sql(sql).map_err(anyhow::Error::msg)?;
        }
        let count = sqlx_rows::counted(sql, page).filter(|_| !guarded);
        let sql = sqlx_rows::paged(sql, page);
        self.database
            .run(move |connection| {
                let start = Instant::now();
                let total_count = count.and_then(|count| {
                    connection.query_row(&count, [], |row| row.get::<_, i64>(0)).ok()
                });
                let run = || run_script(connection, &sql, &[]);
                let output = if guarded { read_only(connection, run)? } else { run()? };
                Ok(QueryResult {
                    columns: output.columns,
                    rows: output.rows,
                    affected_rows: output.affected,
                    execution_time_ms: start.elapsed().as_millis() as u64,
                    total_count: total_count.map(|count| count as u64),
                    page: page.number,
                    page_size: page.size,
                    has_more: output.truncated.then_some(true),
                })
            })
            .await
    }

    async fn explain(&self, sql: &str) -> Result<Value> {
        let sql = explain_statement("EXPLAIN (FORMAT JSON)", sql)?;
        self.database
            .run(move |connection| {
                let plan: String = read_only(connection, || {
                    Ok(connection.query_row(&sql, [], |row| row.get("explain_value"))?)
                })?;
                Ok(serde_json::from_str(&plan)?)
            })
            .await
    }
}
