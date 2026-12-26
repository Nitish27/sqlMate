//! One module for each database engine, behind one interface.
//!
//! Code outside this folder asks a driver to do something. What an engine can do at all is written
//! once, in `src/shared/engines.json`, which the interface reads too.
mod clickhouse;
pub mod duckdb;
mod mongodb;
mod mysql;
mod postgres;
mod redis;
mod sql_server;
mod sqlite;
mod sqlx_rows;

use crate::core::dialect::Browse;
use crate::core::document::{
    ActionPlan, ApplyReport, CollectionAction, CollectionInfo, CountRequest, DocChangeSet, DocPlan, ExportRequest, FindPage, FindRequest, Packed, SampleResult, ServerInfo,
};
use crate::core::key_value::{KeyAction, KeyChangeSet, KeyPage, KeyRead, Keyspace, ReadRequest, ScanRequest};
use crate::core::mongo_console::Statement;
use crate::core::{
    connection_manager::ConnectionManager, read_only_sql::validate_read_only_sql, AiSchemaTable,
    DatabaseType, FilterConfig, ForeignKeyStructure, QueryResult, SidebarItem, SidebarItemType,
    TableMetadata, TableStructure,
};
use anyhow::{anyhow, bail, Result};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;
use uuid::Uuid;

/// What kind of data an engine holds. The interface picks its screens from this.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum EngineModel {
    Sql,
    KeyValue,
    Document,
}

/// What the interface may offer for an engine.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Capabilities {
    pub model: EngineModel,
    /// False for a preview, which always runs in Safe mode.
    pub writes: bool,
    pub filters: bool,
    pub explain: bool,
    pub parameters: bool,
    /// Import files and export tables.
    pub transfer: bool,
    /// Compare schemas and data, and draw the relationship map.
    pub compare: bool,
    pub ai: bool,
    pub create_database: bool,
    pub ssh: bool,
    /// Tables are named with their schema.
    pub schemas: bool,
    /// A local file instead of a server.
    pub file: bool,
    /// Read and write Parquet files.
    pub parquet: bool,
}

impl DatabaseType {
    pub fn capabilities(&self) -> Capabilities {
        static ENGINES: LazyLock<HashMap<String, Capabilities>> = LazyLock::new(|| {
            serde_json::from_str(include_str!("../../../../src/shared/engines.json"))
                .expect("checked by a test")
        });
        ENGINES[self.name()]
    }

    pub fn name(&self) -> &'static str {
        match self {
            Self::Postgres => "Postgres",
            Self::MySql => "MySql",
            Self::Sqlite => "Sqlite",
            Self::DuckDb => "DuckDb",
            Self::SqlServer => "SqlServer",
            Self::ClickHouse => "ClickHouse",
            Self::Redis => "Redis",
            Self::MongoDb => "MongoDb",
        }
    }
}

/// Rows to skip and to return, for callers that show one page of a SELECT.
#[derive(Clone, Copy, Debug, Default)]
pub struct Page {
    pub number: Option<u32>,
    pub size: Option<u32>,
}

/// What every engine does, whatever kind of data it holds.
#[async_trait]
pub trait Driver: Send + Sync {
    async fn databases(&self) -> Result<Vec<String>>;

    async fn create_database(&self, _name: &str) -> Result<()> {
        bail!("This engine cannot create a database from here")
    }
}

/// Engines with tables and SQL.
#[async_trait]
pub trait SqlDriver: Driver {
    async fn sidebar(&self) -> Result<Vec<SidebarItem>>;

    /// Tables only, named the way the other functions expect.
    async fn tables(&self) -> Result<Vec<String>>;

    async fn structure(&self, table: &str) -> Result<TableStructure>;

    /// Column names for a table the user typed, with or without its schema.
    async fn completion_columns(&self, table: &str, schema: Option<&str>) -> Result<Vec<String>>;

    async fn metadata(&self, _table: &str) -> Result<TableMetadata> {
        Ok(TableMetadata { total_size: None, data_size: None, index_size: None, comment: None })
    }

    async fn ai_tables(&self) -> Result<Vec<AiSchemaTable>> {
        bail!("AI assistance is not available for this engine")
    }

    async fn table_data(&self, browse: &Browse) -> Result<QueryResult>;

    async fn count(&self, table: &str, filters: &[FilterConfig]) -> Result<u64>;

    /// Runs SQL outside any tab. With `read_only` the database itself refuses writes.
    async fn query(&self, sql: &str, page: Page, read_only: bool) -> Result<QueryResult>;

    async fn explain(&self, _sql: &str) -> Result<Value> {
        bail!("Query plans are not available for this engine")
    }

    /// Runs structure changes planned by `structure_edit`, all or nothing where the engine can.
    async fn apply_ddl(&self, _statements: &[String]) -> Result<()> {
        bail!("Structure changes are not available for this engine")
    }
}

/// Engines with keys and values instead of tables.
#[async_trait]
pub trait KeyValueDriver: Driver {
    async fn keyspace(&self) -> Result<Keyspace>;

    /// One page of keys with their type, time to live and size.
    async fn scan(&self, request: &ScanRequest) -> Result<KeyPage>;

    /// One page of a key's value. Never reads a whole collection at once.
    async fn read(&self, request: &ReadRequest) -> Result<KeyRead>;

    /// Saves changes to one key, all or none, and only if the key still holds what they expect.
    async fn apply(&self, set: &KeyChangeSet) -> Result<()>;

    /// Creates, renames or deletes keys.
    async fn act(&self, action: &KeyAction) -> Result<()>;
}

/// Engines with databases of collections of documents.
#[async_trait]
pub trait DocumentDriver: Driver {
    /// The server signed in to, as found when connecting.
    fn server(&self) -> ServerInfo;

    /// The collections and views of a database, sorted by name.
    async fn collections(&self, db: &str) -> Result<Vec<CollectionInfo>>;

    /// What `act` would run now, for the review.
    async fn plan_action(&self, action: &CollectionAction) -> Result<ActionPlan>;

    /// Creates, drops or empties collections, or drops a database.
    async fn act(&self, action: &CollectionAction) -> Result<()>;

    /// What saving these document changes would run now, for the review.
    async fn plan_changes(&self, set: &DocChangeSet) -> Result<DocPlan>;

    /// Plans again from what the server says now, then runs each step. A step the server refuses
    /// is reported for its documents and the rest still run; nothing is retried.
    async fn apply_changes(&self, set: &DocChangeSet) -> Result<ApplyReport>;

    /// One page of a collection tab, as the grid shows it.
    async fn find(&self, request: &FindRequest) -> Result<FindPage>;

    /// How many documents match. None when a capped count ran out of time.
    async fn count(&self, request: &CountRequest) -> Result<Option<u64>>;

    /// Documents by `_id`, whole or with the tab's projection, framed as `mongo_query::Frames` describes.
    async fn documents(&self, db: &str, collection: &str, ids: &[Packed], projection: Option<&Packed>) -> Result<Vec<u8>>;

    /// What up to 1,000 documents say about the collection's fields.
    async fn sample(&self, db: &str, collection: &str) -> Result<SampleResult>;

    /// Every document the request finds, streamed to its file; the number written. A stopped or
    /// failed export leaves no file behind.
    async fn export(&self, request: &ExportRequest) -> Result<u64>;

    /// Stops on the server what the request with this id started.
    async fn kill(&self, query_id: Uuid) -> Result<()>;

    /// One console statement, framed as a header and documents. A find or aggregate keeps its
    /// cursor for the tab's More, closing the tab's earlier one.
    async fn run(&self, tab: Uuid, query_id: Uuid, statement: &Statement) -> Result<Vec<u8>>;

    /// The next documents of the tab's open result. `query_id` is this More's, for Stop.
    async fn more(&self, tab: Uuid, query_id: Uuid) -> Result<Vec<u8>>;
}

const NOT_SQL: &str = "This connection does not use SQL.";

impl ConnectionManager {
    /// The driver for any connection, for what every engine can do.
    pub async fn driver(&self, id: &Uuid) -> Result<Box<dyn Driver + '_>> {
        let config = self.get_config(id).await.map_err(|_| anyhow!("Connection not found"))?;
        match config.db_type.capabilities().model {
            EngineModel::Sql => Ok(self.sql_driver(id).await?),
            EngineModel::KeyValue => Ok(self.key_value_driver(id).await?),
            EngineModel::Document => Ok(self.document_driver(id).await?),
        }
    }

    /// The driver for a connection with documents. Refuses every other kind.
    pub async fn document_driver(&self, id: &Uuid) -> Result<Box<dyn DocumentDriver + '_>> {
        let config = self.get_config(id).await.map_err(|_| anyhow!("Connection not found"))?;
        match config.db_type {
            DatabaseType::MongoDb => Ok(Box::new(mongodb::MongoDb { session: self.mongo_session(id).await? })),
            _ => bail!("This connection does not hold documents."),
        }
    }

    /// The driver for a connection with keys and values. Refuses every other kind.
    pub async fn key_value_driver(&self, id: &Uuid) -> Result<Box<dyn KeyValueDriver + '_>> {
        let config = self.get_config(id).await.map_err(|_| anyhow!("Connection not found"))?;
        match config.db_type {
            DatabaseType::Redis => Ok(Box::new(redis::Redis { session: self.redis_session(id).await? })),
            _ => bail!("This connection does not hold keys and values."),
        }
    }

    /// The driver for a connection with tables and SQL. Refuses every other kind.
    pub async fn sql_driver(&self, id: &Uuid) -> Result<Box<dyn SqlDriver + '_>> {
        let missing = || anyhow!("Connection not found");
        let config = self.get_config(id).await.map_err(|_| missing())?;
        if config.db_type.capabilities().model != EngineModel::Sql {
            bail!(NOT_SQL);
        }
        Ok(match config.db_type {
            DatabaseType::Postgres => Box::new(postgres::Postgres {
                pool: self.get_postgres_pools().await.remove(id).ok_or_else(missing)?,
            }),
            DatabaseType::MySql => Box::new(mysql::MySql {
                pool: self.get_mysql_pools().await.remove(id).ok_or_else(missing)?,
            }),
            DatabaseType::Sqlite => Box::new(sqlite::Sqlite {
                pool: self.get_sqlite_pools().await.remove(id).ok_or_else(missing)?,
                path: config.database.ok_or_else(|| anyhow!("SQLite path is missing"))?,
            }),
            DatabaseType::DuckDb => Box::new(duckdb::DuckDb {
                database: self.duckdb(id).await?,
                path: config.database.unwrap_or_default(),
            }),
            DatabaseType::SqlServer => Box::new(sql_server::SqlServer {
                manager: self,
                id: *id,
                database: config.database,
            }),
            DatabaseType::ClickHouse => Box::new(clickhouse::ClickHouse {
                session: self.clickhouse_session(id).await?,
                database: config.database,
            }),
            DatabaseType::Redis | DatabaseType::MongoDb => bail!(NOT_SQL),
        })
    }
}

fn explain_statement(prefix: &str, sql: &str) -> Result<String> {
    validate_read_only_sql(sql).map_err(anyhow::Error::msg)?;
    Ok(format!("{prefix} {}", sql.trim().trim_end_matches(';').trim_end()))
}

fn table_or_view(table_type: &str) -> SidebarItemType {
    if table_type.eq_ignore_ascii_case("VIEW") {
        SidebarItemType::View
    } else {
        SidebarItemType::Table
    }
}

fn require_no_filters(filters: &[FilterConfig]) -> Result<()> {
    if filters.iter().any(|filter| filter.enabled) {
        bail!("Filters are not available for this engine. Use a SELECT in the editor.");
    }
    Ok(())
}

fn group_foreign_keys(
    columns: impl IntoIterator<Item = (String, String, String, String)>,
) -> Vec<ForeignKeyStructure> {
    let mut keys = BTreeMap::<String, ForeignKeyStructure>::new();
    let mut incomplete = BTreeSet::new();
    for (name, source_column, target_table, target_column) in columns {
        if target_column.is_empty() {
            incomplete.insert(name);
            continue;
        }
        let key = keys
            .entry(name.clone())
            .or_insert_with(|| ForeignKeyStructure {
                name,
                source_columns: Vec::new(),
                target_table,
                target_columns: Vec::new(),
                ..Default::default()
            });
        key.source_columns.push(source_column);
        key.target_columns.push(target_column);
    }
    keys.retain(|name, _| !incomplete.contains(name));
    keys.into_values().collect()
}

/// Adds `ON UPDATE` and `ON DELETE` actions, by constraint name, to grouped foreign keys.
fn set_foreign_key_actions(
    keys: &mut [ForeignKeyStructure],
    actions: impl IntoIterator<Item = (String, (Option<String>, Option<String>))>,
) {
    let actions: HashMap<String, (Option<String>, Option<String>)> = actions.into_iter().collect();
    for key in keys {
        if let Some((on_update, on_delete)) = actions.get(&key.name) {
            key.on_update = on_update.clone();
            key.on_delete = on_delete.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINES: [DatabaseType; 8] = [
        DatabaseType::Postgres, DatabaseType::MySql, DatabaseType::Sqlite, DatabaseType::DuckDb,
        DatabaseType::SqlServer, DatabaseType::ClickHouse, DatabaseType::Redis, DatabaseType::MongoDb,
    ];

    #[test]
    fn every_engine_declares_every_capability() {
        for engine in &ENGINES {
            let can = engine.capabilities();
            let model = match engine {
                DatabaseType::Redis => EngineModel::KeyValue,
                DatabaseType::MongoDb => EngineModel::Document,
                _ => EngineModel::Sql,
            };
            assert_eq!(can.model, model, "{}", engine.name());
            assert_eq!(engine.is_read_only_preview(), !can.writes, "{}", engine.name());
            assert!(!(can.ssh && can.file), "{}", engine.name());
        }
    }

    #[test]
    fn the_document_model_is_named_document() {
        assert_eq!(serde_json::from_str::<EngineModel>("\"document\"").unwrap(), EngineModel::Document);
    }

    #[test]
    fn incomplete_composite_reference_is_not_navigable() {
        let column = |source: &str, target: &str| {
            ("fk".to_string(), source.to_string(), "tenants".to_string(), target.to_string())
        };
        assert!(group_foreign_keys([column("tenant_id", "id"), column("region_id", "")]).is_empty());
        let keys = group_foreign_keys([column("tenant_id", "id"), column("region_id", "region")]);
        assert_eq!(keys[0].target_columns, ["id", "region"]);
    }

    #[test]
    fn explain_runs_one_select_only() {
        assert_eq!(
            explain_statement("EXPLAIN (FORMAT JSON)", " SELECT * FROM items; ").unwrap(),
            "EXPLAIN (FORMAT JSON) SELECT * FROM items"
        );
        for sql in ["DELETE FROM items", "SELECT * FROM items; DELETE FROM items", "SELECT * INTO copy FROM items", "EXPLAIN ANALYZE SELECT 1"] {
            assert!(explain_statement("EXPLAIN", sql).is_err(), "{sql}");
        }
    }
}
