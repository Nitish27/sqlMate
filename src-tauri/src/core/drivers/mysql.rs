use super::sqlx_rows::{self, browse_table, run_read_only, run_sql};
use super::{explain_statement, group_foreign_keys, table_or_view, Driver, Page};
use crate::core::dialect::{count_sql, create_database_sql, Browse, Dialect};
use crate::core::{cell_values, AiSchemaTable, FilterConfig, QueryResult, SidebarItem, SidebarItemType, TableColumnStructure, TableConstraintStructure, TableIndexStructure, TableMetadata, TableStructure};
use anyhow::Result;
use async_trait::async_trait;
use serde_json::Value;
use sqlx::{AssertSqlSafe, Column, Connection as _, Executor, Row, SqlSafeStr, Statement};
use std::collections::{BTreeMap, HashMap};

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
        // Fetch columns
        let col_sql = r#"
            SELECT 
                COLUMN_NAME, 
                COLUMN_TYPE, 
                IS_NULLABLE, 
                COLUMN_DEFAULT, 
                COLUMN_KEY,
                COLUMN_COMMENT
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
            .map(|row| TableColumnStructure {
                name: row.get(0),
                data_type: row.get(1),
                is_nullable: row.get::<String, _>(2) == "YES",
                default_value: row.get(3),
                is_primary_key: row.get::<String, _>(4) == "PRI",
                comment: row.get(5),
                ..Default::default()
            })
            .collect();

        // Fetch indexes
        let idx_sql = format!("SHOW INDEX FROM `{}`", table.replace("`", "``"));
        let idx_rows = sqlx::query(AssertSqlSafe(idx_sql.as_str())).fetch_all(&self.pool).await?;

        // Group by index name
        let mut indexes_map: HashMap<String, TableIndexStructure> =
            HashMap::new();
        for row in idx_rows {
            let name: String = row.get("Key_name");
            let column: String = row.get("Column_name");
            let non_unique: i32 = row.get("Non_unique");

            let entry = indexes_map
                .entry(name.clone())
                .or_insert(TableIndexStructure {
                    name: name.clone(),
                    columns: vec![],
                    is_unique: non_unique == 0,
                    index_type: row.get("Index_type"),
                    ..Default::default()
                });
            entry.columns.push(column);
        }
        let indexes = indexes_map.into_values().collect();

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
        let foreign_keys = group_foreign_keys(
            fk_rows
                .into_iter()
                .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3))),
        );

        Ok(TableStructure {
            columns,
            indexes,
            constraints,
            foreign_keys,
        })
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
