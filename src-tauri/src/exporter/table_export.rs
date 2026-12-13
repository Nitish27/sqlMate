//! The one path that writes table rows to CSV, JSON or SQL files.
//!
//! PostgreSQL and MySQL render values to text themselves, as their own dump tools do,
//! so no type needs a decoder here. A value that cannot be read stops the export.
//! It is never replaced by NULL.
use crate::core::{connection_manager::ConnectionManager, postgres_table};
use anyhow::{anyhow, Context, Result};
use futures::TryStreamExt;
use serde_json::{Map, Number, Value};
use sqlx::{Column, Row, TypeInfo, ValueRef};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    MySql,
    Sqlite,
}

impl Dialect {
    pub async fn of(manager: &ConnectionManager, id: &Uuid) -> Result<Self> {
        if manager.get_postgres_pools().await.contains_key(id) {
            Ok(Self::Postgres)
        } else if manager.get_mysql_pools().await.contains_key(id) {
            Ok(Self::MySql)
        } else if manager.get_sqlite_pools().await.contains_key(id) {
            Ok(Self::Sqlite)
        } else {
            Err(anyhow!("Connection not found"))
        }
    }

    fn identifier(self, name: &str) -> String {
        match self {
            Self::MySql => format!("`{}`", name.replace('`', "``")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    fn table(self, table: &str) -> String {
        match self {
            Self::Postgres => postgres_table::sql(table),
            _ => self.identifier(table),
        }
    }

    fn string(self, text: &str) -> String {
        let quoted = text.replace('\'', "''");
        match self {
            Self::MySql => format!("'{}'", quoted.replace('\\', "\\\\").replace('\0', "\\0")),
            // SQLite literals end at a NUL byte.
            Self::Sqlite if text.contains('\0') => {
                format!("CAST({} AS TEXT)", self.bytes(text.as_bytes()))
            }
            _ => format!("'{quoted}'"),
        }
    }

    fn bytes(self, bytes: &[u8]) -> String {
        format!("X'{}'", hex(bytes))
    }

    /// Statements around SQL exports, matching what `mysqldump` writes.
    fn script_header(self) -> &'static str {
        match self {
            // Without these, id 0 becomes a new id, TIMESTAMP values shift by the session's
            // time zone, and tables load only in foreign-key order.
            Self::MySql => "/*!40101 SET NAMES utf8mb4 */;\n\
                /*!40103 SET @OLD_TIME_ZONE=@@TIME_ZONE, TIME_ZONE='+00:00' */;\n\
                /*!40101 SET @OLD_SQL_MODE=@@SQL_MODE, SQL_MODE='NO_AUTO_VALUE_ON_ZERO' */;\n\
                /*!40014 SET @OLD_FOREIGN_KEY_CHECKS=@@FOREIGN_KEY_CHECKS, FOREIGN_KEY_CHECKS=0 */;\n\n",
            _ => "",
        }
    }

    fn script_footer(self) -> &'static str {
        match self {
            Self::MySql => "\n/*!40014 SET FOREIGN_KEY_CHECKS=@OLD_FOREIGN_KEY_CHECKS */;\n\
                /*!40101 SET SQL_MODE=@OLD_SQL_MODE */;\n\
                /*!40103 SET TIME_ZONE=@OLD_TIME_ZONE */;\n",
            _ => "",
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Csv,
    Json,
    Sql,
}

impl Format {
    pub fn parse(name: &str) -> Result<Self> {
        match name {
            "csv" => Ok(Self::Csv),
            "json" => Ok(Self::Json),
            "sql" => Ok(Self::Sql),
            _ => Err(anyhow!("Unsupported export format")),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Cell {
    Null,
    Boolean(bool),
    /// Digits as the database wrote them, so no precision is lost.
    Integer(String),
    Float(String),
    Text(String),
    Bytes(Vec<u8>),
}

impl Cell {
    fn into_csv(self) -> String {
        match self {
            Self::Null => String::new(),
            Self::Boolean(value) => value.to_string(),
            Self::Integer(text) | Self::Float(text) | Self::Text(text) => text,
            Self::Bytes(bytes) => format!("0x{}", hex(&bytes)),
        }
    }

    fn into_json(self) -> Value {
        let number = match &self {
            Self::Integer(text) => text
                .parse::<i64>()
                .map(Number::from)
                .or_else(|_| text.parse::<u64>().map(Number::from))
                .ok(),
            Self::Float(text) => text.parse().ok().and_then(Number::from_f64),
            _ => None,
        };
        match (number, self) {
            (Some(number), _) => Value::Number(number),
            (None, Self::Null) => Value::Null,
            (None, Self::Boolean(value)) => Value::Bool(value),
            (None, cell) => Value::String(cell.into_csv()),
        }
    }

    fn into_sql(self, dialect: Dialect) -> String {
        match self {
            Self::Null => "NULL".into(),
            Self::Boolean(value) => value.to_string(),
            Self::Integer(text) => text,
            Self::Float(text) => match text.parse::<f64>() {
                Ok(value) if value.is_finite() => text,
                // SQLite has no name for infinity, but reads an oversized literal as one.
                Ok(value) if dialect == Dialect::Sqlite && value.is_infinite() => {
                    if value > 0.0 { "9e999" } else { "-9e999" }.into()
                }
                _ => dialect.string(&text),
            },
            Self::Text(text) => dialect.string(&text),
            Self::Bytes(bytes) => dialect.bytes(&bytes),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Boolean,
    Integer,
    Float,
    Text,
    Bytes,
}

struct ExportColumn {
    name: String,
    kind: Kind,
    /// The database computes this column and rejects inserted values.
    generated: bool,
    /// PostgreSQL `GENERATED ALWAYS AS IDENTITY`.
    identity_always: bool,
}

async fn postgres_columns(pool: &sqlx::PgPool, table: &str) -> Result<Vec<ExportColumn>> {
    let rows = sqlx::query(
        "SELECT a.attname::text, t.typname::text, a.attgenerated <> '', a.attidentity = 'a'
         FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid
         WHERE a.attrelid = $1::text::regclass AND a.attnum > 0 AND NOT a.attisdropped
         ORDER BY a.attnum",
    )
    .bind(postgres_table::sql(table))
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(ExportColumn {
                name: row.try_get(0)?,
                kind: match row.try_get::<String, _>(1)?.as_str() {
                    "bool" => Kind::Boolean,
                    "int2" | "int4" | "int8" | "oid" => Kind::Integer,
                    "float4" | "float8" => Kind::Float,
                    _ => Kind::Text,
                },
                generated: row.try_get(2)?,
                identity_always: row.try_get(3)?,
            })
        })
        .collect()
}

async fn mysql_columns(pool: &sqlx::MySqlPool, table: &str) -> Result<Vec<ExportColumn>> {
    let rows = sqlx::query(
        "SELECT CAST(COLUMN_NAME AS CHAR), LOWER(CAST(DATA_TYPE AS CHAR)),
            COALESCE(CAST(GENERATION_EXPRESSION AS CHAR), '') <> ''
         FROM information_schema.COLUMNS
         WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION",
    )
    .bind(table)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let data_type: String = row.try_get(1)?;
            let kind = match data_type.as_str() {
                "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "year" => Kind::Integer,
                "float" | "double" => Kind::Float,
                "binary" | "varbinary" | "tinyblob" | "blob" | "mediumblob" | "longblob" | "bit"
                | "geometry" | "point" | "linestring" | "polygon" | "multipoint"
                | "multilinestring" | "multipolygon" | "geometrycollection" | "geomcollection"
                | "vector" => Kind::Bytes,
                _ => Kind::Text,
            };
            Ok(ExportColumn {
                name: row.try_get(0)?,
                kind,
                generated: row.try_get::<i64, _>(2)? != 0,
                identity_always: false,
            })
        })
        .collect()
}

async fn sqlite_columns(pool: &sqlx::SqlitePool, table: &str) -> Result<Vec<ExportColumn>> {
    let rows = sqlx::query("SELECT name, hidden FROM pragma_table_xinfo(?) WHERE hidden <> 1")
        .bind(table)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(ExportColumn {
                name: row.try_get(0)?,
                kind: Kind::Text, // Unused: SQLite types belong to values.
                generated: row.try_get::<i64, _>(1)? != 0,
                identity_always: false,
            })
        })
        .collect()
}

fn text_cell(kind: Kind, text: Option<String>) -> Cell {
    match (kind, text) {
        (_, None) => Cell::Null,
        (Kind::Boolean, Some(text)) => Cell::Boolean(text == "true"),
        (Kind::Integer, Some(text)) => Cell::Integer(text),
        (Kind::Float, Some(text)) => Cell::Float(text),
        (_, Some(text)) => Cell::Text(text),
    }
}

fn postgres_cell(row: &sqlx::postgres::PgRow, i: usize, kind: Kind) -> Result<Cell> {
    Ok(text_cell(kind, row.try_get(i)?))
}

fn mysql_cell(row: &sqlx::mysql::MySqlRow, i: usize, kind: Kind) -> Result<Cell> {
    Ok(match kind {
        Kind::Bytes => row
            .try_get_unchecked::<Option<Vec<u8>>, _>(i)?
            .map_or(Cell::Null, Cell::Bytes),
        // `{:?}` gives the shortest digits that read back as the same value.
        Kind::Float if row.column(i).type_info().name() == "FLOAT" => row
            .try_get::<Option<f32>, _>(i)?
            .map_or(Cell::Null, |value| Cell::Float(format!("{value:?}"))),
        Kind::Float => row
            .try_get::<Option<f64>, _>(i)?
            .map_or(Cell::Null, |value| Cell::Float(format!("{value:?}"))),
        _ => text_cell(kind, row.try_get_unchecked(i)?),
    })
}

fn sqlite_cell(row: &sqlx::sqlite::SqliteRow, i: usize, _: Kind) -> Result<Cell> {
    let raw = row.try_get_raw(i)?;
    if raw.is_null() {
        return Ok(Cell::Null);
    }
    let type_name = raw.type_info().name().to_string();
    Ok(match type_name.as_str() {
        "INTEGER" => Cell::Integer(row.try_get_unchecked::<i64, _>(i)?.to_string()),
        "REAL" => {
            let value: f64 = row.try_get_unchecked(i)?;
            Cell::Float(match value.is_infinite() {
                true if value > 0.0 => "Infinity".into(),
                true => "-Infinity".into(),
                false => format!("{value:?}"),
            })
        }
        "TEXT" => Cell::Text(row.try_get_unchecked(i)?),
        "BLOB" => Cell::Bytes(row.try_get_unchecked(i)?),
        other => return Err(anyhow!("Unsupported SQLite value type {other}")),
    })
}

struct RowWriter<W: Write> {
    output: RowOutput<W>,
    names: Vec<String>,
    first: bool,
}

enum RowOutput<W: Write> {
    Csv(csv::Writer<W>),
    Json(W),
    Sql {
        writer: W,
        prefix: String,
        dialect: Dialect,
    },
}

impl<W: Write> RowWriter<W> {
    fn new(
        format: Format,
        mut writer: W,
        table: &str,
        dialect: Dialect,
        columns: &[ExportColumn],
    ) -> Result<Self> {
        let names: Vec<String> = columns.iter().map(|column| column.name.clone()).collect();
        let output = match format {
            Format::Csv => {
                let mut csv = csv::Writer::from_writer(writer);
                csv.write_record(&names)?;
                RowOutput::Csv(csv)
            }
            Format::Json => {
                writer.write_all(b"[")?;
                RowOutput::Json(writer)
            }
            Format::Sql => {
                let quoted: Vec<_> = names.iter().map(|name| dialect.identifier(name)).collect();
                let overriding = if columns.iter().any(|column| column.identity_always) {
                    " OVERRIDING SYSTEM VALUE"
                } else {
                    ""
                };
                RowOutput::Sql {
                    writer,
                    prefix: format!(
                        "INSERT INTO {} ({}){overriding} VALUES (",
                        dialect.table(table),
                        quoted.join(", ")
                    ),
                    dialect,
                }
            }
        };
        Ok(Self {
            output,
            names,
            first: true,
        })
    }

    fn write(&mut self, cells: Vec<Cell>) -> Result<()> {
        match &mut self.output {
            RowOutput::Csv(writer) => {
                writer.write_record(cells.into_iter().map(Cell::into_csv))?;
            }
            RowOutput::Json(writer) => {
                writer.write_all(if self.first { b"\n" } else { b",\n" })?;
                let row: Map<String, Value> = self
                    .names
                    .iter()
                    .cloned()
                    .zip(cells.into_iter().map(Cell::into_json))
                    .collect();
                serde_json::to_writer(writer, &row)?;
            }
            RowOutput::Sql {
                writer,
                prefix,
                dialect,
            } => {
                let values: Vec<_> = cells
                    .into_iter()
                    .map(|cell| cell.into_sql(*dialect))
                    .collect();
                writeln!(writer, "{prefix}{});", values.join(", "))?;
            }
        }
        self.first = false;
        Ok(())
    }

    fn finish(self) -> Result<()> {
        match self.output {
            RowOutput::Csv(mut writer) => writer.flush()?,
            RowOutput::Json(mut writer) => {
                writer.write_all(if self.first { b"]" } else { b"\n]" })?;
                writer.flush()?;
            }
            RowOutput::Sql { mut writer, .. } => writer.flush()?,
        }
        Ok(())
    }
}

/// Optional `WHERE` and `ORDER BY` clauses, already quoted for the connection's dialect.
#[derive(Default)]
pub struct Selection {
    pub where_clause: String,
    pub order_clause: String,
}

pub async fn write_rows<W: Write>(
    manager: &ConnectionManager,
    id: &Uuid,
    table: &str,
    selection: &Selection,
    format: Format,
    writer: W,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<u64> {
    let dialect = Dialect::of(manager, id).await?;

    macro_rules! export {
        ($pools:ident, $columns:ident, $cell:ident) => {{
            let pool = manager.$pools().await.get(id).cloned();
            let pool = pool.ok_or_else(|| anyhow!("Connection not found"))?;
            let mut columns = $columns(&pool, table).await?;
            if format == Format::Sql {
                columns.retain(|column| !column.generated);
            }
            if columns.is_empty() {
                return Err(anyhow!("Table {table} was not found or has no columns to export"));
            }
            let select: Vec<_> = columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    let name = dialect.identifier(&column.name);
                    let value = match (dialect, column.kind) {
                        (Dialect::Postgres, _) => format!("{name}::text"),
                        (Dialect::MySql, Kind::Integer | Kind::Text) => {
                            format!("CAST({name} AS CHAR)")
                        }
                        _ => name,
                    };
                    // Without a new name, ORDER BY would sort by the text form.
                    format!("{value} AS {}", dialect.identifier(&format!("__sqlmate_{index}")))
                })
                .collect();
            let sql = format!(
                "SELECT {} FROM {} {} {}",
                select.join(", "),
                dialect.table(table),
                selection.where_clause,
                selection.order_clause
            );
            let mut output = RowWriter::new(format, writer, table, dialect, &columns)?;
            let mut rows = 0;
            let mut stream = sqlx::query(&sql).fetch(&pool);
            while let Some(row) = stream.try_next().await? {
                let cells = columns
                    .iter()
                    .enumerate()
                    .map(|(i, column)| {
                        $cell(&row, i, column.kind).with_context(|| {
                            format!("Could not read column {} of {table}", column.name)
                        })
                    })
                    .collect::<Result<Vec<_>>>()?;
                output.write(cells)?;
                rows += 1;
                if rows % 1000 == 0 {
                    progress(rows);
                }
            }
            output.finish()?;
            Ok(rows)
        }};
    }

    match dialect {
        Dialect::Postgres => export!(get_postgres_pools, postgres_columns, postgres_cell),
        Dialect::MySql => export!(get_mysql_pools, mysql_columns, mysql_cell),
        Dialect::Sqlite => export!(get_sqlite_pools, sqlite_columns, sqlite_cell),
    }
}

/// Writes one table to a file. The file appears only once the export has succeeded.
pub async fn export_table(
    manager: &ConnectionManager,
    id: &Uuid,
    table: &str,
    selection: &Selection,
    format: Format,
    file_path: &str,
    progress: &(dyn Fn(u64) + Send + Sync),
) -> Result<u64> {
    let (pending, file) = PendingExport::create(file_path)?;
    let mut writer = BufWriter::new(file);
    let script = match format {
        Format::Sql => Some(Dialect::of(manager, id).await?),
        _ => None,
    };
    if let Some(dialect) = script {
        writer.write_all(dialect.script_header().as_bytes())?;
    }
    let rows = write_rows(manager, id, table, selection, format, &mut writer, progress).await?;
    if let Some(dialect) = script {
        writer.write_all(dialect.script_footer().as_bytes())?;
    }
    writer.flush()?;
    drop(writer);
    pending.commit()?;
    Ok(rows)
}

/// Writes several tables to one SQL script.
pub async fn export_script(
    manager: &ConnectionManager,
    id: &Uuid,
    tables: &[String],
    include_schema: bool,
    include_data: bool,
    file_path: &str,
    progress: &(dyn Fn(&str, u64) + Send + Sync),
) -> Result<()> {
    let dialect = Dialect::of(manager, id).await?;
    if include_schema && dialect == Dialect::Postgres {
        return Err(anyhow!(
            "SqlMate cannot export PostgreSQL table definitions yet. Turn off Include DDL, or use pg_dump --schema-only."
        ));
    }
    let (pending, file) = PendingExport::create(file_path)?;
    let mut writer = BufWriter::new(file);
    writer.write_all(dialect.script_header().as_bytes())?;
    for table in tables {
        if include_schema {
            let definition = table_definition(manager, id, table, dialect).await?;
            write!(writer, "{definition};\n\n")?;
        }
        if include_data {
            write_rows(
                manager, id, table, &Selection::default(), Format::Sql, &mut writer,
                &|rows| progress(table, rows),
            )
            .await?;
            writer.write_all(b"\n")?;
        }
    }
    writer.write_all(dialect.script_footer().as_bytes())?;
    writer.flush()?;
    drop(writer);
    pending.commit()
}

async fn table_definition(
    manager: &ConnectionManager,
    id: &Uuid,
    table: &str,
    dialect: Dialect,
) -> Result<String> {
    if dialect == Dialect::MySql {
        let pool = manager.get_mysql_pools().await.get(id).cloned();
        let pool = pool.ok_or_else(|| anyhow!("Connection not found"))?;
        let row = sqlx::query(&format!("SHOW CREATE TABLE {}", dialect.table(table)))
            .fetch_one(&pool)
            .await?;
        return Ok(row.try_get_unchecked(1)?);
    }
    let pool = manager.get_sqlite_pools().await.get(id).cloned();
    let pool = pool.ok_or_else(|| anyhow!("Connection not found"))?;
    sqlx::query_scalar(
        "SELECT sql FROM sqlite_master WHERE type IN ('table', 'view') AND name = ?",
    )
    .bind(table)
    .fetch_one(&pool)
    .await
    .with_context(|| format!("Could not read the definition of {table}"))
}

struct PendingExport {
    temporary: PathBuf,
    destination: PathBuf,
}

impl PendingExport {
    fn create(file_path: &str) -> Result<(Self, File)> {
        let destination = PathBuf::from(file_path);
        let filename = destination
            .file_name()
            .ok_or_else(|| anyhow!("Invalid export path"))?;
        let temporary = destination.with_file_name(format!(
            ".{}.{}.tmp",
            filename.to_string_lossy(),
            Uuid::new_v4()
        ));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        Ok((
            Self {
                temporary,
                destination,
            },
            file,
        ))
    }

    fn commit(self) -> Result<()> {
        #[cfg(windows)]
        std::fs::copy(&self.temporary, &self.destination)?;
        #[cfg(not(windows))]
        std::fs::rename(&self.temporary, &self.destination)?;
        Ok(())
    }
}

impl Drop for PendingExport {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.temporary);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn columns(names: &[&str]) -> Vec<ExportColumn> {
        names
            .iter()
            .map(|name| ExportColumn {
                name: name.to_string(),
                kind: Kind::Text,
                generated: false,
                identity_always: false,
            })
            .collect()
    }

    #[test]
    fn streamed_table_export_preserves_csv_json_and_sql_values() {
        let row = vec![Cell::Integer("1".into()), Cell::Text("O'Brien".into()), Cell::Null];
        for format in [Format::Csv, Format::Json, Format::Sql] {
            let mut output = Vec::new();
            let mut writer = RowWriter::new(
                format, &mut output, "people", Dialect::MySql, &columns(&["id", "name", "note"]),
            )
            .unwrap();
            writer.write(row.clone()).unwrap();
            writer.finish().unwrap();
            let content = String::from_utf8(output).unwrap();
            match format {
                Format::Csv => assert_eq!(content, "id,name,note\n1,O'Brien,\n"),
                Format::Json => assert_eq!(
                    serde_json::from_str::<Value>(&content).unwrap(),
                    json!([{"id": 1, "name": "O'Brien", "note": null}])
                ),
                Format::Sql => assert_eq!(
                    content,
                    "INSERT INTO `people` (`id`, `name`, `note`) VALUES (1, 'O''Brien', NULL);\n"
                ),
            }
        }
    }

    #[test]
    fn empty_json_export_is_valid() {
        let mut output = Vec::new();
        RowWriter::new(Format::Json, &mut output, "people", Dialect::Sqlite, &columns(&["id"]))
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "[]");
    }

    #[test]
    fn strings_are_escaped_for_the_database_that_reads_them() {
        let text = r"C:\new' --";
        assert_eq!(Dialect::MySql.string(text), r"'C:\\new'' --'");
        assert_eq!(Dialect::Postgres.string(text), r"'C:\new'' --'");
        assert_eq!(Dialect::Sqlite.string("a\0b"), "CAST(X'610062' AS TEXT)");
    }

    #[test]
    fn failed_stream_keeps_the_previous_export_and_removes_partial_file() {
        let path =
            std::env::temp_dir().join(format!("sqlmate-export-abort-{}.json", Uuid::new_v4()));
        std::fs::write(&path, b"previous export").unwrap();
        let (pending, mut file) = PendingExport::create(path.to_str().unwrap()).unwrap();
        let temporary = pending.temporary.clone();
        file.write_all(b"incomplete").unwrap();
        drop(file);
        drop(pending);
        assert_eq!(std::fs::read(&path).unwrap(), b"previous export");
        assert!(!temporary.exists());
        std::fs::remove_file(path).unwrap();
    }
}
