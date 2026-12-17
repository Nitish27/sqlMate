use super::sqlx_rows::{self, browse_table, run_read_only, run_sql};
use super::{explain_statement, group_foreign_keys, set_foreign_key_actions, table_or_view, Driver, Page, SqlDriver};
use crate::core::dialect::{count_sql, create_database_sql, Browse, Dialect};
use crate::core::{cell_values, postgres_table, AiSchemaTable, FilterConfig, QueryResult, SidebarItem, SidebarItemType, SidebarRoutine, TableColumnStructure, TableConstraintStructure, TableIndexStructure, TableMetadata, TableStructure};
use anyhow::{anyhow, Result};
use async_trait::async_trait;
use serde_json::Value;
use sqlx::{AssertSqlSafe, Column, Executor, Row, SqlSafeStr, Statement};
use sqlx::postgres::types::Oid;
use std::collections::BTreeMap;

pub struct Postgres {
    pub pool: sqlx::PgPool,
}

#[async_trait]
impl Driver for Postgres {
    async fn databases(&self) -> Result<Vec<String>> {
        // Databases that refuse connections are listed too, as other clients do.
        let sql = "SELECT datname::text FROM pg_database WHERE datistemplate = false ORDER BY datname";
        Ok(sqlx::query_scalar(sql).fetch_all(&self.pool).await?)
    }

    async fn create_database(&self, name: &str) -> Result<()> {
        let sql = create_database_sql(name, Dialect::Postgres)?;
        sqlx::query(AssertSqlSafe(sql)).execute(&self.pool).await?;
        Ok(())
    }
}

#[async_trait]
impl SqlDriver for Postgres {

    async fn tables(&self) -> Result<Vec<String>> {
        let sql = "SELECT table_schema::text, table_name::text FROM information_schema.tables WHERE table_schema NOT IN ('information_schema', 'pg_catalog') AND table_type = 'BASE TABLE' ORDER BY table_schema, table_name";
        let rows = sqlx::query(sql).fetch_all(&self.pool).await?;
        Ok(rows.iter().map(|row| postgres_table::encode(row.get(0), row.get(1))).collect())
    }

    async fn table_data(&self, browse: &Browse) -> Result<QueryResult> {
        browse_table!(self, browse, Dialect::Postgres)
    }

    async fn count(&self, table: &str, filters: &[FilterConfig]) -> Result<u64> {
        let sql = count_sql(table, filters, Dialect::Postgres);
        let count: i64 = sqlx::query_scalar(AssertSqlSafe(sql)).fetch_one(&self.pool).await?;
        Ok(count as u64)
    }

    async fn query(&self, sql: &str, page: Page, read_only: bool) -> Result<QueryResult> {
        if !read_only {
            return run_sql!(&self.pool, sql, page, cell_values::postgres_row);
        }
        let mut tx = self.pool.begin().await?;
        tx.execute("SET TRANSACTION READ ONLY").await?;
        run_read_only!(&mut *tx, sql, page, cell_values::postgres_row)
    }

    async fn explain(&self, sql: &str) -> Result<Value> {
        let sql = explain_statement("EXPLAIN (FORMAT JSON)", sql)?;
        let mut tx = self.pool.begin().await?;
        tx.execute("SET TRANSACTION READ ONLY").await?;
        Ok(sqlx::query_scalar(AssertSqlSafe(sql)).fetch_one(&mut *tx).await?)
    }

    async fn metadata(&self, table: &str) -> Result<TableMetadata> {
        let sql = r#"
            SELECT 
                pg_size_pretty(pg_total_relation_size($1::text::regclass)) as total_size,
                pg_size_pretty(pg_relation_size($1::text::regclass)) as data_size,
                pg_size_pretty(pg_indexes_size($1::text::regclass)) as index_size,
                obj_description($1::text::regclass, 'pg_class') as comment
        "#;
        let row = sqlx::query(sql).bind(postgres_table::sql(table)).fetch_one(&self.pool).await?;

        Ok(TableMetadata {
            total_size: row.try_get(0).ok(),
            data_size: row.try_get(1).ok(),
            index_size: row.try_get(2).ok(),
            comment: row.try_get(3).ok(),
        })
    }

    async fn ai_tables(&self) -> Result<Vec<AiSchemaTable>> {
        let sql = r#"
            SELECT
                c.table_schema,
                c.table_name,
                t.table_type,
                c.column_name,
                c.data_type,
                c.is_nullable,
                c.column_default,
                (pk.column_name IS NOT NULL) AS is_primary
            FROM information_schema.columns c
            JOIN information_schema.tables t
              ON c.table_schema = t.table_schema
             AND c.table_name = t.table_name
            LEFT JOIN (
                SELECT
                    kcu.table_schema,
                    kcu.table_name,
                    kcu.column_name
                FROM information_schema.table_constraints tc
                JOIN information_schema.key_column_usage kcu
                  ON tc.constraint_name = kcu.constraint_name
                 AND tc.table_schema = kcu.table_schema
                 AND tc.table_name = kcu.table_name
                WHERE tc.constraint_type = 'PRIMARY KEY'
            ) pk
              ON pk.table_schema = c.table_schema
             AND pk.table_name = c.table_name
             AND pk.column_name = c.column_name
            WHERE c.table_schema NOT IN ('information_schema', 'pg_catalog')
            ORDER BY c.table_schema, c.table_name, c.ordinal_position;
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
                is_primary_key: row.get(7),
                comment: None,
                ..Default::default()
            });
        }

        Ok(tables.into_values().collect())
    }

    async fn structure(&self, table: &str) -> Result<TableStructure> {
        let (schema, table_name) = postgres_table::parts(table);
        // Fetch columns. The information_schema fields keep their older meaning; the catalog
        // fields give the exact type, default and attributes the structure editor needs.
        let col_sql = r#"
            SELECT
                c.column_name,
                c.data_type,
                c.is_nullable,
                c.column_default,
                EXISTS (
                    SELECT 1 FROM information_schema.key_column_usage kcu
                    JOIN information_schema.table_constraints tc
                      ON kcu.constraint_name = tc.constraint_name
                     AND kcu.table_schema = tc.table_schema
                     AND kcu.table_name = tc.table_name
                    WHERE kcu.table_schema = c.table_schema
                      AND kcu.table_name = c.table_name
                      AND kcu.column_name = c.column_name
                      AND tc.constraint_type = 'PRIMARY KEY'
                ) as is_primary,
                format_type(a.atttypid, a.atttypmod),
                pg_get_expr(d.adbin, d.adrelid),
                col_description(a.attrelid, a.attnum),
                a.attidentity::text,
                a.attgenerated::text
            FROM information_schema.columns c
            JOIN pg_namespace n ON n.nspname = c.table_schema
            JOIN pg_class t ON t.relnamespace = n.oid AND t.relname = c.table_name
            JOIN pg_attribute a ON a.attrelid = t.oid AND a.attname = c.column_name
            LEFT JOIN pg_attrdef d ON d.adrelid = a.attrelid AND d.adnum = a.attnum
            WHERE c.table_name = $1 AND c.table_schema = $2
            ORDER BY c.ordinal_position;
        "#;
        let col_rows = sqlx::query(col_sql)
            .bind(&table_name)
            .bind(&schema)
            .fetch_all(&self.pool)
            .await?;
        let columns = col_rows
            .into_iter()
            .map(|row| {
                let identity: String = row.get(8);
                let generated = !row.get::<String, _>(9).is_empty();
                let extra = match (identity.as_str(), generated) {
                    (_, true) => Some("generated".to_string()),
                    ("a", _) => Some("identity always".to_string()),
                    ("d", _) => Some("identity by default".to_string()),
                    _ => None,
                };
                TableColumnStructure {
                    name: row.get(0),
                    data_type: row.get(1),
                    is_nullable: row.get::<String, _>(2) == "YES",
                    default_value: row.get(3),
                    is_primary_key: row.get(4),
                    comment: row.get(7),
                    full_type: row.get(5),
                    // A generated column keeps its expression in pg_attrdef; it is not a default.
                    default_sql: if generated { None } else { row.get(6) },
                    locked: generated.then(|| "Generated columns cannot be changed here.".to_string()),
                    extra,
                    ..Default::default()
                }
            })
            .collect();

        // Fetch indexes, with their columns in index order. An expression is shown as its text.
        let idx_sql = r#"
            SELECT
                i.relname,
                ix.indisunique,
                ix.indisprimary,
                am.amname,
                con.conname,
                COALESCE(array_agg(pg_get_indexdef(ix.indexrelid, k.position::int, true) ORDER BY k.position)
                    FILTER (WHERE k.position <= ix.indnkeyatts), ARRAY[]::text[])
            FROM pg_index ix
            JOIN pg_class t ON t.oid = ix.indrelid
            JOIN pg_namespace n ON n.oid = t.relnamespace
            JOIN pg_class i ON i.oid = ix.indexrelid
            JOIN pg_am am ON am.oid = i.relam
            LEFT JOIN pg_constraint con ON con.conindid = ix.indexrelid AND con.conrelid = t.oid
                AND con.contype IN ('p', 'u', 'x')
            CROSS JOIN LATERAL generate_series(1, ix.indnatts) AS k(position)
            WHERE t.relname = $1 AND n.nspname = $2
            GROUP BY i.relname, ix.indisunique, ix.indisprimary, am.amname, con.conname, ix.indnkeyatts
            ORDER BY i.relname;
        "#;
        let idx_rows = sqlx::query(idx_sql)
            .bind(&table_name)
            .bind(&schema)
            .fetch_all(&self.pool)
            .await?;
        let indexes = idx_rows
            .into_iter()
            .map(|row| TableIndexStructure {
                name: row.get(0),
                is_unique: row.get(1),
                is_primary: row.get(2),
                index_type: row.get(3),
                constraint: row.get(4),
                columns: row.get(5),
            })
            .collect();

        // Fetch constraints
        let cons_sql = r#"
            SELECT 
                constraint_name, 
                constraint_type
            FROM information_schema.table_constraints 
            WHERE table_name = $1 AND table_schema = $2;
        "#;
        let cons_rows = sqlx::query(cons_sql)
            .bind(&table_name)
            .bind(&schema)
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
            SELECT c.conname, source_column.attname, target.relname, target_column.attname, target_schema.nspname
            FROM pg_constraint c
            JOIN pg_class source ON source.oid = c.conrelid
            JOIN pg_namespace source_schema ON source_schema.oid = source.relnamespace
            JOIN pg_class target ON target.oid = c.confrelid
            JOIN pg_namespace target_schema ON target_schema.oid = target.relnamespace
            JOIN unnest(c.conkey, c.confkey) WITH ORDINALITY
              AS columns(source_number, target_number, position) ON true
            JOIN pg_attribute source_column
              ON source_column.attrelid = source.oid AND source_column.attnum = columns.source_number
            JOIN pg_attribute target_column
              ON target_column.attrelid = target.oid AND target_column.attnum = columns.target_number
            WHERE c.contype = 'f' AND source_schema.nspname = $2 AND source.relname = $1
            ORDER BY c.conname, columns.position
        "#).bind(&table_name).bind(&schema).fetch_all(&self.pool).await?;
        let mut foreign_keys = group_foreign_keys(
            fk_rows
                .into_iter()
                .map(|row| (row.get(0), row.get(1), postgres_table::encode(row.get(4), row.get(2)), row.get(3))),
        );
        let action_rows = sqlx::query(r#"
            SELECT c.conname, c.confupdtype::text, c.confdeltype::text
            FROM pg_constraint c
            JOIN pg_class source ON source.oid = c.conrelid
            JOIN pg_namespace source_schema ON source_schema.oid = source.relnamespace
            WHERE c.contype = 'f' AND source_schema.nspname = $2 AND source.relname = $1
        "#).bind(&table_name).bind(&schema).fetch_all(&self.pool).await?;
        let actions = action_rows.into_iter().map(|row| {
            let action = |code: String| postgres_action(&code).map(str::to_string);
            (row.get::<String, _>(0), (action(row.get(1)), action(row.get(2))))
        });
        set_foreign_key_actions(&mut foreign_keys, actions);

        Ok(TableStructure {
            columns,
            indexes,
            constraints,
            foreign_keys,
        })
    }

    async fn apply_ddl(&self, statements: &[String]) -> Result<()> {
        // PostgreSQL changes structure inside a transaction, so a failure undoes every statement.
        let mut transaction = self.pool.begin().await?;
        transaction.execute(sqlx::raw_sql("SET LOCAL lock_timeout = '5s'")).await?;
        for sql in statements {
            transaction.execute(sqlx::raw_sql(AssertSqlSafe(sql.as_str()))).await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    async fn sidebar(&self) -> Result<Vec<SidebarItem>> {
        let mut items = Vec::new();
        // Discovery uses schema visibility; PostgreSQL still checks permissions when using an object.
        let rows = sqlx::query(
            r#"
            WITH visible_schemas AS (
                SELECT oid, nspname::text AS schema_name
                FROM pg_catalog.pg_namespace
                WHERE nspname <> 'information_schema'
                  AND pg_catalog.left(nspname::text, 3) <> 'pg_'
                  AND pg_catalog.has_schema_privilege(oid, 'USAGE')
            )
            SELECT c.relname::text AS name, s.schema_name,
                   CASE WHEN c.relkind IN ('v', 'm') THEN 'view' ELSE 'table' END AS kind,
                   NULL::oid AS routine_oid, NULL::text AS routine_arguments,
                   NULL::text AS routine_database
            FROM pg_catalog.pg_class c
            JOIN visible_schemas s ON s.oid = c.relnamespace
            WHERE c.relkind IN ('r', 'p', 'f', 'v', 'm')
            UNION ALL
            SELECT p.proname::text, s.schema_name,
                   CASE WHEN p.prokind = 'p' THEN 'procedure' ELSE 'function' END,
                   p.oid, pg_catalog.pg_get_function_identity_arguments(p.oid),
                   pg_catalog.current_database()::text
            FROM pg_catalog.pg_proc p
            JOIN visible_schemas s ON s.oid = p.pronamespace
            ORDER BY name, schema_name, kind, routine_arguments, routine_oid
            "#,
        )
        .fetch_all(&self.pool)
        .await?;
        for row in rows {
            let item_type = match row.try_get::<&str, _>("kind")? {
                "table" => SidebarItemType::Table,
                "view" => SidebarItemType::View,
                "function" => SidebarItemType::Function,
                "procedure" => SidebarItemType::Procedure,
                _ => return Err(anyhow!("Unexpected PostgreSQL sidebar object kind")),
            };
            let routine = if let Some(Oid(oid)) = row.try_get("routine_oid")? {
                Some(SidebarRoutine {
                    oid,
                    arguments: row.try_get("routine_arguments")?,
                    database: row.try_get("routine_database")?,
                })
            } else {
                None
            };
            items.push(SidebarItem {
                name: row.try_get("name")?,
                item_type,
                schema: Some(row.try_get("schema_name")?),
                routine,
            });
        }
        Ok(items)
    }

    async fn completion_columns(&self, table: &str, schema: Option<&str>) -> Result<Vec<String>> {
        let sql = "SELECT column_name::text FROM information_schema.columns WHERE table_schema = $1 AND table_name = $2 ORDER BY ordinal_position";
        Ok(sqlx::query_scalar(sql)
            .bind(schema.unwrap_or("public"))
            .bind(table)
            .fetch_all(&self.pool)
            .await?)
    }
}

/// The SQL words for a foreign-key action code in `pg_constraint`.
fn postgres_action(code: &str) -> Option<&'static str> {
    Some(match code {
        "a" => "NO ACTION",
        "r" => "RESTRICT",
        "c" => "CASCADE",
        "n" => "SET NULL",
        "d" => "SET DEFAULT",
        _ => return None,
    })
}
