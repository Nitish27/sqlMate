//! SQL text that differs between engines: quoting, literals, and the clauses of a table tab.
use crate::core::{
    connection_manager::ConnectionManager, postgres_table, DatabaseType, FilterConfig,
};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Postgres,
    MySql,
    Sqlite,
    DuckDb,
}

impl Dialect {
    pub async fn of(manager: &ConnectionManager, id: &Uuid) -> Result<Self> {
        let db_type = manager.get_config(id).await?.db_type;
        Self::of_type(&db_type)
    }

    pub fn of_type(db_type: &DatabaseType) -> Result<Self> {
        match db_type {
            DatabaseType::Postgres => Ok(Self::Postgres),
            DatabaseType::MySql => Ok(Self::MySql),
            DatabaseType::Sqlite => Ok(Self::Sqlite),
            DatabaseType::DuckDb => Ok(Self::DuckDb),
            DatabaseType::SqlServer | DatabaseType::ClickHouse => {
                bail!("This is not available for a read-only preview connection")
            }
            DatabaseType::Redis | DatabaseType::MongoDb => bail!("This connection does not use SQL."),
        }
    }

    pub fn identifier(self, name: &str) -> String {
        match self {
            Self::MySql => format!("`{}`", name.replace('`', "``")),
            _ => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    }

    /// `table` is the name the sidebar uses, which includes the schema where engines have them.
    pub fn table(self, table: &str) -> String {
        match self {
            Self::Postgres => postgres_table::sql(table),
            Self::DuckDb => {
                let (schema, name) = duckdb_table(table);
                postgres_table::encode(&schema, &name)
            },
            _ => self.identifier(table),
        }
    }

    pub fn string(self, text: &str) -> String {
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

    pub fn bytes(self, bytes: &[u8]) -> String {
        if self == Self::DuckDb {
            let escaped: String = bytes.iter().map(|byte| format!("\\x{byte:02X}")).collect();
            return format!("'{escaped}'::BLOB");
        }
        format!("X'{}'", hex(bytes))
    }

    /// Statements around SQL exports, matching what `mysqldump` writes.
    pub fn script_header(self) -> &'static str {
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

    pub fn script_footer(self) -> &'static str {
        match self {
            Self::MySql => "\n/*!40014 SET FOREIGN_KEY_CHECKS=@OLD_FOREIGN_KEY_CHECKS */;\n\
                /*!40101 SET SQL_MODE=@OLD_SQL_MODE */;\n\
                /*!40103 SET TIME_ZONE=@OLD_TIME_ZONE */;\n",
            _ => "",
        }
    }
}

/// Schema and name of a DuckDB table. Names without quotes come from tabs saved by older versions.
pub fn duckdb_table(reference: &str) -> (String, String) {
    postgres_table::qualified_parts(reference).unwrap_or_else(|| {
        let (schema, name) = reference.split_once('.').unwrap_or(("main", reference));
        (schema.into(), name.into())
    })
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn where_clause(filters: &[FilterConfig], dialect: Dialect) -> String {
    if filters.is_empty() {
        return String::new();
    }

    let conditions: Vec<String> = filters
        .iter()
        .filter(|f| f.enabled)
        .map(|f| {
            let col = dialect.identifier(&f.column);
            // DuckDB has no LIKE for numbers and dates.
            let text = match dialect {
                Dialect::DuckDb => format!("CAST({col} AS VARCHAR)"),
                _ => col.clone(),
            };

            let val = &f.value;
            let quote_value = |value: &str| {
                let escaped = if matches!(dialect, Dialect::Sqlite | Dialect::DuckDb) {
                    value.replace('\'', "''")
                } else {
                    value.replace('\\', "\\\\").replace('\'', "''")
                };
                if dialect == Dialect::Postgres {
                    format!("E'{}'", escaped)
                } else {
                    format!("'{}'", escaped)
                }
            };

            match f.operator.as_str() {
                "=" => format!("{} = {}", col, quote_value(val)),
                "!=" => format!("{} != {}", col, quote_value(val)),
                ">" => format!("{} > {}", col, quote_value(val)),
                "<" => format!("{} < {}", col, quote_value(val)),
                ">=" => format!("{} >= {}", col, quote_value(val)),
                "<=" => format!("{} <= {}", col, quote_value(val)),
                "Contains" | "LIKE" => {
                    format!("{} LIKE {}", text, quote_value(&format!("%{}%", val)))
                }
                "Starts With" | "ILIKE" => {
                    if matches!(dialect, Dialect::Postgres | Dialect::DuckDb) && f.operator == "ILIKE" {
                        format!("{} ILIKE {}", text, quote_value(&format!("{}%", val)))
                    } else {
                        format!("{} LIKE {}", text, quote_value(&format!("{}%", val)))
                    }
                }
                "Ends With" => format!("{} LIKE {}", text, quote_value(&format!("%{}", val))),
                "IN" => {
                    let values = val
                        .split(',')
                        .map(str::trim)
                        .filter(|item| !item.is_empty())
                        .map(|item| quote_value(item.trim_matches('\'')))
                        .collect::<Vec<_>>();
                    if values.is_empty() {
                        "1 = 0".to_string()
                    } else {
                        format!("{} IN ({})", col, values.join(", "))
                    }
                }
                "IS NULL" => format!("{} IS NULL", col),
                "IS NOT NULL" => format!("{} IS NOT NULL", col),
                _ => format!("{} = {}", col, quote_value(val)),
            }
        })
        .collect();

    if conditions.is_empty() {
        return String::new();
    }

    format!("WHERE {}", conditions.join(" AND "))
}

/// The primary key comes last, so that pages never overlap.
pub fn browse_order_clause(
    sort_column: Option<&str>,
    sort_direction: Option<&str>,
    primary_keys: &[String],
    dialect: Dialect,
) -> String {
    let mut terms = Vec::new();
    if let Some(column) = sort_column.filter(|column| !column.is_empty()) {
        let direction = if sort_direction == Some("DESC") {
            "DESC"
        } else {
            "ASC"
        };
        terms.push(format!("{} {direction}", dialect.identifier(column)));
    }
    for column in primary_keys {
        if sort_column != Some(column.as_str()) {
            terms.push(format!("{} ASC", dialect.identifier(column)));
        }
    }
    if terms.is_empty() {
        String::new()
    } else {
        format!("ORDER BY {}", terms.join(", "))
    }
}

fn seek_predicate(value: &Value, primary_key: &str, dialect: Dialect) -> Result<String> {
    // JSON integers are the only cursors accepted here. Strings need bound parameters
    // and collation-specific ordering before they can be used safely.
    let literal = match value {
        Value::Number(value) if value.is_i64() || value.is_u64() => value.to_string(),
        _ => {
            return Err(anyhow!(
                "This primary-key value cannot be used as a page cursor"
            ))
        }
    };
    Ok(format!(
        "{} > {literal}",
        dialect.identifier(primary_key)
    ))
}

fn with_seek_predicate(where_clause: String, predicate: Option<String>) -> String {
    match predicate {
        Some(predicate) if where_clause.is_empty() => format!("WHERE {predicate}"),
        Some(predicate) => format!("{where_clause} AND {predicate}"),
        None => where_clause,
    }
}

/// One page of a table tab.
#[derive(Clone, Debug, Default)]
pub struct Browse {
    pub table: String,
    pub limit: u32,
    pub offset: u32,
    pub filters: Vec<FilterConfig>,
    pub sort_column: Option<String>,
    pub sort_direction: Option<String>,
    pub primary_keys: Vec<String>,
    /// The last primary key of the previous page. Faster than an offset, and stable when rows
    /// are added.
    pub seek_after: Option<Value>,
}

impl Browse {
    pub fn page_size(&self) -> u32 {
        self.limit.clamp(1, 1000)
    }

    /// Asks for one row more than a page, which tells whether another page exists.
    pub fn sql(&self, dialect: Dialect) -> Result<String> {
        if self.seek_after.is_some() && (self.sort_column.is_some() || self.primary_keys.len() != 1) {
            return Err(anyhow!("Keyset paging requires one primary key and default sort"));
        }
        let seek = self
            .seek_after
            .as_ref()
            .map(|value| seek_predicate(value, &self.primary_keys[0], dialect))
            .transpose()?;
        Ok(format!(
            "SELECT * FROM {} {} {} LIMIT {} OFFSET {}",
            dialect.table(&self.table),
            with_seek_predicate(where_clause(&self.filters, dialect), seek),
            browse_order_clause(
                self.sort_column.as_deref(),
                self.sort_direction.as_deref(),
                &self.primary_keys,
                dialect,
            ),
            self.page_size() + 1,
            if self.seek_after.is_some() { 0 } else { self.offset }
        ))
    }
}

pub fn count_sql(table: &str, filters: &[FilterConfig], dialect: Dialect) -> String {
    format!("SELECT COUNT(*) FROM {} {}", dialect.table(table), where_clause(filters, dialect))
}

pub fn create_database_sql(name: &str, dialect: Dialect) -> Result<String> {
    if name.trim().is_empty() || name.contains('\0') {
        return Err(anyhow!("Database name cannot be empty or contain a NUL character"));
    }
    Ok(format!("CREATE DATABASE {}", dialect.identifier(name)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn filter(operator: &str, value: &str) -> FilterConfig {
        FilterConfig {
            id: "1".into(),
            column: "id".into(),
            operator: operator.into(),
            value: value.into(),
            enabled: true,
        }
    }

    #[test]
    fn database_creation_quotes_names_as_single_identifiers() {
        assert_eq!(
            create_database_sql("shop\"; DROP DATABASE prod; --", Dialect::Postgres).unwrap(),
            "CREATE DATABASE \"shop\"\"; DROP DATABASE prod; --\""
        );
        assert_eq!(
            create_database_sql("shop`; DROP DATABASE prod; --", Dialect::MySql).unwrap(),
            "CREATE DATABASE `shop``; DROP DATABASE prod; --`"
        );
        assert!(create_database_sql("", Dialect::Postgres).is_err());
        assert!(create_database_sql("bad\0name", Dialect::MySql).is_err());
    }

    #[test]
    fn table_browse_uses_primary_key_as_stable_tie_breaker() {
        let keys = vec!["id".to_string()];
        assert_eq!(browse_order_clause(None, None, &keys, Dialect::MySql), "ORDER BY `id` ASC");
        assert_eq!(
            browse_order_clause(Some("name"), Some("DESC"), &keys, Dialect::Postgres),
            "ORDER BY \"name\" DESC, \"id\" ASC"
        );
        assert_eq!(
            browse_order_clause(Some("id"), Some("DESC"), &keys, Dialect::Sqlite),
            "ORDER BY \"id\" DESC"
        );
        assert_eq!(
            with_seek_predicate("WHERE \"status\" = 1".into(), Some("\"id\" > 9".into())),
            "WHERE \"status\" = 1 AND \"id\" > 9"
        );
        assert_eq!(seek_predicate(&json!(9), "id", Dialect::Sqlite).unwrap(), "\"id\" > 9");
        assert!(seek_predicate(&json!("9 OR 1=1"), "id", Dialect::MySql).is_err());
    }

    #[test]
    fn filters_keep_values_inside_their_literals() {
        for (filter, dialect, expected) in [
            (filter("IN", "1, 2); DELETE FROM users; --"), Dialect::MySql, "WHERE `id` IN ('1', '2); DELETE FROM users; --')"),
            (filter("=", "\\' OR 1=1 --"), Dialect::MySql, "WHERE `id` = '\\\\'' OR 1=1 --'"),
            (filter("=", "a\\b"), Dialect::Sqlite, "WHERE \"id\" = 'a\\b'"),
            (filter("IN", "  ,  "), Dialect::Postgres, "WHERE 1 = 0"),
            (filter("=", "a\\' OR 1=1 --"), Dialect::DuckDb, "WHERE \"id\" = 'a\\'' OR 1=1 --'"),
            (filter("Contains", "x"), Dialect::DuckDb, "WHERE CAST(\"id\" AS VARCHAR) LIKE '%x%'"),
        ] {
            assert_eq!(where_clause(&[filter], dialect), expected);
        }
    }

    #[test]
    fn duckdb_names_keep_dots_and_quotes_and_accept_the_older_form() {
        let table = |name| Dialect::DuckDb.table(name);
        assert_eq!(table("\"my.schema\".\"a \"\"b\"\".c\""), "\"my.schema\".\"a \"\"b\"\".c\"");
        assert_eq!(table("archive.orders"), "\"archive\".\"orders\"");
        assert_eq!(table("orders"), "\"main\".\"orders\"");
    }
}
