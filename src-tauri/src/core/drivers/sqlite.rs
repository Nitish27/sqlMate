use super::sqlx_rows::{self, browse_table, run_read_only, run_sql};
use super::{explain_statement, group_foreign_keys, set_foreign_key_actions, table_or_view, Driver, Page, SqlDriver};
use crate::core::dialect::{count_sql, Browse, Dialect};
use crate::core::{cell_values, AiSchemaTable, FilterConfig, QueryResult, SidebarItem, SidebarItemType, TableColumnStructure, TableConstraintStructure, TableIndexStructure, TableMetadata, TableStructure};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use sqlx::{AssertSqlSafe, Column, ConnectOptions, Executor, Row, SqlSafeStr, Statement};
use std::collections::BTreeMap;

pub struct Sqlite {
    pub pool: sqlx::SqlitePool,
    pub path: String,
}

impl Sqlite {
    /// A read-only file handle is a stronger guard than any setting on a writable one.
    async fn read_only(&self, feature: &str) -> Result<sqlx::SqliteConnection> {
        if self.path == ":memory:" {
            return Err(anyhow!("{feature} unavailable for in-memory SQLite databases"));
        }
        let options = sqlx::sqlite::SqliteConnectOptions::new().filename(&self.path).read_only(true);
        Ok(options.connect().await?)
    }
}

#[async_trait]
impl Driver for Sqlite {
    async fn databases(&self) -> Result<Vec<String>> {
        // Usually only "main", but a session can attach more.
        let rows = sqlx::query("PRAGMA database_list").fetch_all(&self.pool).await?;
        Ok(rows.iter().filter_map(|row| row.try_get(1).ok()).collect())
    }

    async fn create_database(&self, _name: &str) -> Result<()> {
        Err(anyhow!("Creation of new databases in SQLite is not supported via this command. Please create a new connection for a different SQLite file."))
    }
}

#[async_trait]
impl SqlDriver for Sqlite {

    async fn tables(&self) -> Result<Vec<String>> {
        let sql = "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'";
        Ok(sqlx::query_scalar(sql).fetch_all(&self.pool).await?)
    }

    async fn table_data(&self, browse: &Browse) -> Result<QueryResult> {
        browse_table!(self, browse, Dialect::Sqlite)
    }

    async fn count(&self, table: &str, filters: &[FilterConfig]) -> Result<u64> {
        let sql = count_sql(table, filters, Dialect::Sqlite);
        let count: i64 = sqlx::query_scalar(AssertSqlSafe(sql)).fetch_one(&self.pool).await?;
        Ok(count as u64)
    }

    async fn query(&self, sql: &str, page: Page, read_only: bool) -> Result<QueryResult> {
        if !read_only {
            return run_sql!(&self.pool, sql, page, cell_values::sqlite_row);
        }
        let mut connection = self.read_only("Read-only SQL is").await?;
        run_read_only!(&mut connection, sql, page, cell_values::sqlite_row)
    }

    async fn explain(&self, sql: &str) -> Result<Value> {
        let sql = explain_statement("EXPLAIN QUERY PLAN", sql)?;
        let mut connection = self.read_only("Query plans are").await?;
        let rows = sqlx::query(AssertSqlSafe(sql)).fetch_all(&mut connection).await?;
        let steps = rows.iter().map(|row| {
            Ok(serde_json::json!({
                "id": row.try_get::<i64, _>(0)?,
                "parent": row.try_get::<i64, _>(1)?,
                "detail": row.try_get::<String, _>(3)?,
            }))
        });
        Ok(Value::Array(steps.collect::<Result<_>>()?))
    }

    async fn metadata(&self, _table: &str) -> Result<TableMetadata> {
        // SQLite has no simple way to ask for the size of one table.
        let unknown = || Some("Unknown".to_string());
        Ok(TableMetadata { total_size: unknown(), data_size: unknown(), index_size: unknown(), comment: None })
    }

    async fn ai_tables(&self) -> Result<Vec<AiSchemaTable>> {
        let rows = sqlx::query(
            "SELECT name, type FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name;",
        )
        .fetch_all(&self.pool)
        .await?;

        let mut tables = Vec::new();

        for row in rows {
            let table_name: String = row.get(0);
            let table_type: String = row.get(1);
            let pragma_sql =
                format!("PRAGMA table_info(\"{}\")", table_name.replace('"', "\"\""));
            let col_rows = sqlx::query(AssertSqlSafe(pragma_sql.as_str())).fetch_all(&self.pool).await?;
            let columns = col_rows
                .into_iter()
                .map(|col_row| TableColumnStructure {
                    name: col_row.get("name"),
                    data_type: col_row.get("type"),
                    is_nullable: col_row.get::<i64, _>("notnull") == 0,
                    default_value: col_row.get("dflt_value"),
                    is_primary_key: col_row.get::<i64, _>("pk") > 0,
                    comment: None,
                    ..Default::default()
                })
                .collect();

            tables.push(AiSchemaTable {
                name: table_name,
                schema: None,
                item_type: table_or_view(&table_type),
                columns,
            });
        }

        Ok(tables)
    }

    async fn structure(&self, table: &str) -> Result<TableStructure> {
        // Fetch columns
        let col_sql = format!(
            "PRAGMA table_info(\"{}\")",
            table.replace("\"", "\"\"")
        );
        let col_rows = sqlx::query(AssertSqlSafe(col_sql.as_str())).fetch_all(&self.pool).await?;
        let columns = col_rows
            .into_iter()
            .map(|row| TableColumnStructure {
                name: row.get("name"),
                data_type: row.get("type"),
                is_nullable: row.get::<i32, _>("notnull") == 0,
                default_value: row.get("dflt_value"),
                is_primary_key: row.get::<i32, _>("pk") > 0,
                comment: None,
                full_type: row.get("type"),
                default_sql: row.get("dflt_value"),
                ..Default::default()
            })
            .collect();

        // Fetch indexes
        let idx_list_sql = format!(
            "PRAGMA index_list(\"{}\")",
            table.replace("\"", "\"\"")
        );
        let idx_list_rows = sqlx::query(AssertSqlSafe(idx_list_sql.as_str())).fetch_all(&self.pool).await?;
        let mut indexes = Vec::new();
        for row in idx_list_rows {
            let name: String = row.get("name");
            let unique: i32 = row.get("unique");
            let origin: String = row.get("origin");

            // Get columns for this index
            let idx_info_sql =
                format!("PRAGMA index_info(\"{}\")", name.replace("\"", "\"\""));
            let idx_info_rows = sqlx::query(AssertSqlSafe(idx_info_sql.as_str())).fetch_all(&self.pool).await?;
            let cols: Vec<String> = idx_info_rows
                .into_iter()
                .filter_map(|r| r.try_get("name").ok())
                .collect();

            indexes.push(TableIndexStructure {
                name,
                columns: cols,
                is_unique: unique > 0,
                index_type: "btree".to_string(),
                is_primary: origin == "pk",
                constraint: None,
            });
        }

        // Fetch constraints (foreign keys)
        let fk_sql = format!(
            "PRAGMA foreign_key_list(\"{}\")",
            table.replace("\"", "\"\"")
        );
        let fk_rows = sqlx::query(AssertSqlSafe(fk_sql.as_str())).fetch_all(&self.pool).await?;
        let mut constraints = Vec::new();
        let mut fk_columns = Vec::new();
        let mut target_primary_keys = BTreeMap::<String, Vec<String>>::new();
        let mut actions = Vec::new();
        for row in fk_rows {
            let id: i64 = row.get("id");
            let position: i64 = row.get("seq");
            let target_table: String = row.get("table");
            let source_column: String = row.get("from");
            let mut target_column: String =
                row.try_get::<Option<String>, _>("to")?.unwrap_or_default();
            if target_column.is_empty() {
                if !target_primary_keys.contains_key(&target_table) {
                    let target_sql = format!(
                        "PRAGMA table_info(\"{}\")",
                        target_table.replace('"', "\"\"")
                    );
                    let target_rows = sqlx::query(AssertSqlSafe(target_sql.as_str())).fetch_all(&self.pool).await?;
                    let mut primary: Vec<(i32, String)> = target_rows
                        .into_iter()
                        .filter_map(|target_row| {
                            let order: i32 = target_row.get("pk");
                            (order > 0).then(|| (order, target_row.get("name")))
                        })
                        .collect();
                    primary.sort_by_key(|(order, _)| *order);
                    target_primary_keys.insert(
                        target_table.clone(),
                        primary.into_iter().map(|(_, name)| name).collect(),
                    );
                }
                target_column = target_primary_keys[&target_table]
                    .get(position as usize)
                    .cloned()
                    .unwrap_or_default();
            }
            let name = format!("fk_{table}_{id}");
            constraints.push(TableConstraintStructure {
                name: name.clone(),
                constraint_type: "FOREIGN KEY".to_string(),
                definition: format!(
                    "{} -> {}({})",
                    source_column, target_table, target_column
                ),
            });
            let on_update: String = row.get("on_update");
            let on_delete: String = row.get("on_delete");
            actions.push((name.clone(), (Some(on_update), Some(on_delete))));
            fk_columns.push((name, source_column, target_table, target_column));
        }
        let mut foreign_keys = group_foreign_keys(fk_columns);
        set_foreign_key_actions(&mut foreign_keys, actions);

        Ok(TableStructure {
            columns,
            indexes,
            constraints,
            foreign_keys,
        })
    }

    async fn apply_ddl(&self, statements: &[String]) -> Result<()> {
        let mut transaction = self.pool.begin().await?;
        for sql in statements {
            transaction.execute(sqlx::raw_sql(AssertSqlSafe(sql.as_str()))).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn sidebar(&self) -> Result<Vec<SidebarItem>> {
        let mut items = Vec::new();
        let sql = "SELECT name, type FROM sqlite_master WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%' ORDER BY name;";
        let rows = sqlx::query(sql).fetch_all(&self.pool).await?;
        for row in rows {
            let name: String = row.get(0);
            let item_type_str: String = row.get(1);
            let item_type = if item_type_str == "view" {
                SidebarItemType::View
            } else {
                SidebarItemType::Table
            };
            items.push(SidebarItem {
                name,
                item_type,
                schema: None,
                routine: None,
            });
        }
        Ok(items)
    }

    async fn completion_columns(&self, table: &str, _schema: Option<&str>) -> Result<Vec<String>> {
        let sql = format!("PRAGMA table_info({})", Dialect::Sqlite.identifier(table));
        let rows = sqlx::query(AssertSqlSafe(sql)).fetch_all(&self.pool).await?;
        Ok(rows.iter().map(|row| row.get("name")).collect())
    }
}
