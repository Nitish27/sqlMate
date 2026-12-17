use super::sqlx_rows::{self, browse_table, run_read_only, run_sql};
use super::{explain_statement, group_foreign_keys, set_foreign_key_actions, table_or_view, Driver, Page, SqlDriver};
use crate::core::dialect::{count_sql, create_database_sql, Browse, Dialect};
use crate::core::{cell_values, AiSchemaTable, FilterConfig, QueryResult, SidebarItem, SidebarItemType, TableColumnStructure, TableConstraintStructure, TableIndexStructure, TableMetadata, TableStructure};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use sqlx::{AssertSqlSafe, Column, Connection as _, Executor, Row, SqlSafeStr, Statement};
use std::collections::BTreeMap;

pub struct MySql {
    pub pool: sqlx::MySqlPool,
}

impl MySql {
    async fn names(&self, sql: &'static str) -> Result<Vec<String>> {
        let rows = sqlx::query(sql).fetch_all(&self.pool).await?;
        Ok(rows.iter().filter_map(|row| row.try_get(0).ok()).collect())
    }
}

#[async_trait]
impl Driver for MySql {
    async fn databases(&self) -> Result<Vec<String>> {
        self.names("SHOW DATABASES").await
    }

    async fn create_database(&self, name: &str) -> Result<()> {
        let sql = create_database_sql(name, Dialect::MySql)?;
        sqlx::query(AssertSqlSafe(sql)).execute(&self.pool).await?;
        Ok(())
    }
}

#[async_trait]
impl SqlDriver for MySql {

    async fn tables(&self) -> Result<Vec<String>> {
        self.names("SHOW TABLES").await
    }

    async fn table_data(&self, browse: &Browse) -> Result<QueryResult> {
        browse_table!(self, browse, Dialect::MySql)
    }

    async fn count(&self, table: &str, filters: &[FilterConfig]) -> Result<u64> {
        let sql = count_sql(table, filters, Dialect::MySql);
        let count: i64 = sqlx::query_scalar(AssertSqlSafe(sql)).fetch_one(&self.pool).await?;
        Ok(count as u64)
    }

    async fn query(&self, sql: &str, page: Page, read_only: bool) -> Result<QueryResult> {
        if !read_only {
            return run_sql!(&self.pool, sql, page, cell_values::mysql_row);
        }
        let mut connection = self.pool.acquire().await?;
        connection.execute("SET TRANSACTION READ ONLY").await?;
        let mut tx = connection.begin().await?;
        run_read_only!(&mut *tx, sql, page, cell_values::mysql_row)
    }

    async fn explain(&self, sql: &str) -> Result<Value> {
        let result = self.query(&explain_statement("EXPLAIN", sql)?, Page::default(), true).await?;
        let steps = result.rows.into_iter().map(|values| {
            Value::Object(result.columns.iter().cloned().zip(values).collect())
        });
        Ok(Value::Array(steps.collect()))
    }

    async fn metadata(&self, table: &str) -> Result<TableMetadata> {
        let sql = r#"
            SELECT 
                (DATA_LENGTH + INDEX_LENGTH) as total_size,
                DATA_LENGTH as data_size,
                INDEX_LENGTH as index_size,
                TABLE_COMMENT as comment
            FROM information_schema.TABLES
            WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ?
        "#;
        let row = sqlx::query(sql).bind(table).fetch_one(&self.pool).await?;

        let total: Option<u64> = row.try_get(0).ok();
        let data: Option<u64> = row.try_get(1).ok();
        let index: Option<u64> = row.try_get(2).ok();

        Ok(TableMetadata {
            total_size: total.map(|s| format!("{} KB", s / 1024)),
            data_size: data.map(|s| format!("{} KB", s / 1024)),
            index_size: index.map(|s| format!("{} KB", s / 1024)),
            comment: row.try_get(3).ok(),
        })
    }

    async fn ai_tables(&self) -> Result<Vec<AiSchemaTable>> {
        let sql = r#"
            SELECT
                c.TABLE_SCHEMA,
                c.TABLE_NAME,
                t.TABLE_TYPE,
                c.COLUMN_NAME,
                c.COLUMN_TYPE,
                c.IS_NULLABLE,
                c.COLUMN_DEFAULT,
                c.COLUMN_KEY
            FROM information_schema.COLUMNS c
            JOIN information_schema.TABLES t
              ON c.TABLE_SCHEMA = t.TABLE_SCHEMA
             AND c.TABLE_NAME = t.TABLE_NAME
            WHERE c.TABLE_SCHEMA = DATABASE()
            ORDER BY c.TABLE_NAME, c.ORDINAL_POSITION;
        "#;

        let rows = sqlx::query(sql).fetch_all(&self.pool).await?;
        let mut tables = BTreeMap::new();

        for row in rows {
            let schema: String = row.get(0);
            let table_name: String = row.get(1);
            let table_type: String = row.get(2);
            let key = format!("{}.{}", schema, table_name);

            let entry = tables.entry(key).or_insert_with(|| AiSchemaTable {
                name: table_name.clone(),
                schema: Some(schema.clone()),
                item_type: table_or_view(&table_type),
                columns: Vec::new(),
            });

            entry.columns.push(TableColumnStructure {
                name: row.get(3),
                data_type: row.get(4),
                is_nullable: row.get::<String, _>(5) == "YES",
                default_value: row.get(6),
                is_primary_key: row.get::<String, _>(7) == "PRI",
                comment: None,
                ..Default::default()
            });
        }

        Ok(tables.into_values().collect())
    }

    async fn structure(&self, table: &str) -> Result<TableStructure> {
        let mariadb = sqlx::query_scalar::<_, String>("SELECT VERSION()")
            .fetch_one(&self.pool)
            .await?
            .contains("MariaDB");
        // Fetch columns
        let col_sql = r#"
            SELECT
                COLUMN_NAME,
                COLUMN_TYPE,
                IS_NULLABLE,
                COLUMN_DEFAULT,
                COLUMN_KEY,
                COLUMN_COMMENT,
                EXTRA,
                CHARACTER_SET_NAME,
                COLLATION_NAME,
                DATA_TYPE
            FROM information_schema.COLUMNS
            WHERE TABLE_NAME = ? AND TABLE_SCHEMA = DATABASE()
            ORDER BY ORDINAL_POSITION;
        "#;
        let col_rows = sqlx::query(col_sql)
            .bind(table)
            .fetch_all(&self.pool)
            .await?;
        let columns = col_rows
            .into_iter()
            .map(|row| {
                let column_type: String = row.get(1);
                let default_value: Option<String> = row.get(3);
                let comment: Option<String> = row.get(5);
                let extra: String = row.get(6);
                let data_type: String = row.get(9);
                TableColumnStructure {
                    name: row.get(0),
                    is_nullable: row.get::<String, _>(2) == "YES",
                    is_primary_key: row.get::<String, _>(4) == "PRI",
                    default_sql: mysql_default_sql(default_value.as_deref(), &extra, &data_type, mariadb),
                    locked: mysql_locked(&extra, &data_type),
                    charset: row.get(7),
                    collation: row.get(8),
                    full_type: column_type.clone(),
                    data_type: column_type,
                    default_value,
                    comment: comment.filter(|comment| !comment.is_empty()),
                    extra: (!extra.trim().is_empty()).then(|| extra.trim().to_string()),
                }
            })
            .collect();

        // Fetch indexes, keeping each index's column order and a stable index order.
        let idx_sql = format!("SHOW INDEX FROM `{}`", table.replace("`", "``"));
        let idx_rows = sqlx::query(AssertSqlSafe(idx_sql.as_str())).fetch_all(&self.pool).await?;
        let mut indexes: Vec<TableIndexStructure> = Vec::new();
        for row in idx_rows {
            let name: String = row.get("Key_name");
            let column: Option<String> = row.try_get("Column_name").ok().flatten();
            let expression: Option<String> = row.try_get("Expression").ok().flatten();
            let column = column.or(expression).unwrap_or_default();
            let position = match indexes.iter().position(|index| index.name == name) {
                Some(position) => position,
                None => {
                    let non_unique: i64 = row.try_get::<i64, _>("Non_unique")
                        .or_else(|_| row.try_get::<i32, _>("Non_unique").map(i64::from))?;
                    indexes.push(TableIndexStructure {
                        is_primary: name == "PRIMARY",
                        name: name.clone(),
                        columns: vec![],
                        is_unique: non_unique == 0,
                        index_type: row.get("Index_type"),
                        constraint: None,
                    });
                    indexes.len() - 1
                }
            };
            indexes[position].columns.push(column);
        }
        // Fetch constraints
        let cons_sql = "SELECT CONSTRAINT_NAME, CONSTRAINT_TYPE FROM information_schema.TABLE_CONSTRAINTS WHERE TABLE_NAME = ? AND TABLE_SCHEMA = DATABASE();";
        let cons_rows = sqlx::query(cons_sql)
            .bind(table)
            .fetch_all(&self.pool)
            .await?;
        let constraints = cons_rows
            .into_iter()
            .map(|row| TableConstraintStructure {
                name: row.get(0),
                constraint_type: row.get(1),
                definition: "".to_string(),
            })
            .collect();

        let fk_rows = sqlx::query(r#"
            SELECT CONSTRAINT_NAME, COLUMN_NAME, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME
            FROM information_schema.KEY_COLUMN_USAGE
            WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ?
              AND REFERENCED_TABLE_SCHEMA = DATABASE()
              AND REFERENCED_TABLE_NAME IS NOT NULL
            ORDER BY CONSTRAINT_NAME, ORDINAL_POSITION
        "#).bind(table).fetch_all(&self.pool).await?;
        let mut foreign_keys = group_foreign_keys(
            fk_rows
                .into_iter()
                .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3))),
        );
        let action_rows = sqlx::query(
            "SELECT CONSTRAINT_NAME, UPDATE_RULE, DELETE_RULE FROM information_schema.REFERENTIAL_CONSTRAINTS
             WHERE CONSTRAINT_SCHEMA = DATABASE() AND TABLE_NAME = ?",
        )
        .bind(table)
        .fetch_all(&self.pool)
        .await?;
        set_foreign_key_actions(
            &mut foreign_keys,
            action_rows
                .into_iter()
                .map(|row| (row.get(0), (Some(row.get(1)), Some(row.get(2))))),
        );

        Ok(TableStructure {
            columns,
            indexes,
            constraints,
            foreign_keys,
        })
    }

    async fn apply_ddl(&self, statements: &[String]) -> Result<()> {
        // MySQL cannot roll back structure changes; the planner sends one statement, which the
        // server applies completely or not at all.
        let mut connection = self.pool.acquire().await?;
        connection.execute(sqlx::raw_sql("SET SESSION lock_wait_timeout = 5")).await?;
        let mut result = Ok(());
        for sql in statements {
            if let Err(error) = connection.execute(sqlx::raw_sql(AssertSqlSafe(sql.as_str()))).await {
                result = Err(error.into());
                break;
            }
        }
        connection.execute(sqlx::raw_sql("SET SESSION lock_wait_timeout = DEFAULT")).await?;
        result
    }

    async fn sidebar(&self) -> Result<Vec<SidebarItem>> {
        let mut items = Vec::new();
        // Tables and Views
        let sql = r#"
            SELECT TABLE_NAME, TABLE_TYPE, TABLE_SCHEMA
            FROM information_schema.TABLES
            WHERE TABLE_SCHEMA = DATABASE()
            ORDER BY TABLE_NAME;
        "#;
        let rows = sqlx::query(sql).fetch_all(&self.pool).await?;
        for row in rows {
            let name: String = row.get(0);
            let table_type: String = row.get(1);
            let schema: String = row.get(2);
            let item_type = if table_type == "VIEW" {
                SidebarItemType::View
            } else {
                SidebarItemType::Table
            };
            items.push(SidebarItem {
                name,
                item_type,
                schema: Some(schema),
                routine: None,
            });
        }

        // Routines
        let sql = r#"
            SELECT ROUTINE_NAME, ROUTINE_TYPE, ROUTINE_SCHEMA
            FROM information_schema.ROUTINES
            WHERE ROUTINE_SCHEMA = DATABASE()
            ORDER BY ROUTINE_NAME;
        "#;
        let rows = sqlx::query(sql).fetch_all(&self.pool).await?;
        for row in rows {
            let name: String = row.get(0);
            let routine_type: String = row.get(1);
            let schema: String = row.get(2);
            let item_type = if routine_type == "PROCEDURE" {
                SidebarItemType::Procedure
            } else {
                SidebarItemType::Function
            };
            items.push(SidebarItem {
                name,
                item_type,
                schema: Some(schema),
                routine: None,
            });
        }
        Ok(items)
    }

    async fn completion_columns(&self, table: &str, _schema: Option<&str>) -> Result<Vec<String>> {
        let sql = "SELECT COLUMN_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION";
        Ok(sqlx::query_scalar(sql).bind(table).fetch_all(&self.pool).await?)
    }
}

/// `CURRENT_TIMESTAMP`, with or without parentheses and precision, in either case.
fn is_current_timestamp(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("current_timestamp") else {
        return false;
    };
    rest.is_empty()
        || rest
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|precision| precision.chars().all(|ch| ch.is_ascii_digit()))
}

/// A column's default as SQL text that can be written back into `MODIFY COLUMN`.
///
/// MariaDB already reports SQL text (`'it''s'`, `NULL`, `uuid()`). MySQL reports literals
/// unquoted and marks expressions with `DEFAULT_GENERATED`.
fn mysql_default_sql(default: Option<&str>, extra: &str, data_type: &str, mariadb: bool) -> Option<String> {
    let default = default?;
    if mariadb {
        return (!default.eq_ignore_ascii_case("NULL")).then(|| default.to_string());
    }
    if extra.split_whitespace().any(|token| token.eq_ignore_ascii_case("DEFAULT_GENERATED")) {
        return Some(if is_current_timestamp(default) {
            default.to_string()
        } else {
            format!("({default})")
        });
    }
    let numeric = matches!(
        data_type.to_ascii_lowercase().as_str(),
        "tinyint" | "smallint" | "mediumint" | "int" | "integer" | "bigint" | "decimal" | "numeric"
            | "float" | "double" | "real"
    );
    if (numeric && default.parse::<f64>().is_ok())
        || (data_type.eq_ignore_ascii_case("bit") && default.starts_with("b'"))
        || (matches!(data_type.to_ascii_lowercase().as_str(), "timestamp" | "datetime") && is_current_timestamp(default))
    {
        return Some(default.to_string());
    }
    Some(format!("'{}'", default.replace('\\', "\\\\").replace('\'', "''")))
}

/// Why a column definition cannot be restated exactly, so its type, nullability and default
/// must not be changed: `MODIFY COLUMN` would drop anything we did not read.
fn mysql_locked(extra: &str, data_type: &str) -> Option<String> {
    let spatial = [
        "geometry", "point", "linestring", "polygon", "multipoint", "multilinestring",
        "multipolygon", "geometrycollection", "geomcollection",
    ];
    if spatial.contains(&data_type.to_ascii_lowercase().as_str()) {
        return Some("Spatial columns cannot be changed here.".to_string());
    }
    let lower = extra.to_ascii_lowercase();
    let mut rest = lower.replace("auto_increment", " ").replace("default_generated", " ");
    while let Some(start) = rest.find("on update ") {
        let after = &rest[start + "on update ".len()..];
        let end = after.find(char::is_whitespace).unwrap_or(after.len());
        if !is_current_timestamp(&after[..end]) {
            break;
        }
        rest = format!("{} {}", &rest[..start], &after[end..]);
    }
    let rest = rest.trim();
    if rest.is_empty() {
        None
    } else if rest.contains("generated") || rest.contains("persistent") {
        Some("Generated columns cannot be changed here.".to_string())
    } else {
        Some(format!("This column has attributes SqlMate cannot keep: {}.", extra.trim()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mysql_defaults_become_sql_text() {
        assert_eq!(mysql_default_sql(Some("it's"), "", "varchar", false).as_deref(), Some("'it''s'"));
        assert_eq!(mysql_default_sql(Some(r"C:\new"), "", "varchar", false).as_deref(), Some(r"'C:\\new'"));
        assert_eq!(mysql_default_sql(Some("0"), "", "int", false).as_deref(), Some("0"));
        assert_eq!(mysql_default_sql(Some("0"), "", "varchar", false).as_deref(), Some("'0'"));
        assert_eq!(mysql_default_sql(Some("uuid()"), "DEFAULT_GENERATED", "varchar", false).as_deref(), Some("(uuid())"));
        assert_eq!(
            mysql_default_sql(Some("CURRENT_TIMESTAMP(3)"), "DEFAULT_GENERATED on update CURRENT_TIMESTAMP(3)", "timestamp", false).as_deref(),
            Some("CURRENT_TIMESTAMP(3)")
        );
        assert_eq!(mysql_default_sql(None, "", "text", false), None);
    }

    #[test]
    fn mariadb_defaults_are_already_sql_text() {
        assert_eq!(mysql_default_sql(Some("'it''s'"), "", "varchar", true).as_deref(), Some("'it''s'"));
        assert_eq!(mysql_default_sql(Some("NULL"), "", "text", true), None);
        assert_eq!(mysql_default_sql(Some("current_timestamp(3)"), "", "timestamp", true).as_deref(), Some("current_timestamp(3)"));
    }

    #[test]
    fn only_columns_that_can_be_restated_exactly_are_unlocked() {
        assert_eq!(mysql_locked("auto_increment", "bigint"), None);
        assert_eq!(mysql_locked("DEFAULT_GENERATED on update CURRENT_TIMESTAMP(3)", "timestamp"), None);
        assert_eq!(mysql_locked("on update current_timestamp()", "timestamp"), None);
        assert!(mysql_locked("VIRTUAL GENERATED", "bigint").unwrap().contains("Generated"));
        assert!(mysql_locked("STORED GENERATED", "int").is_some());
        assert!(mysql_locked("INVISIBLE", "int").unwrap().contains("INVISIBLE"));
        assert!(mysql_locked("", "point").is_some());
    }
}
