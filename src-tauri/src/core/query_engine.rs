//! What the rest of the app calls to read a database. The work is done by `drivers`.
use crate::core::dialect::{browse_order_clause, where_clause, Browse, Dialect};
use crate::core::document::{ActionPlan, ApplyReport, CollectionAction, CollectionInfo, CountRequest, DocChangeSet, DocPlan, ExportRequest, FindPage, FindRequest, Packed, SampleResult};
use crate::core::drivers::DocumentDriver;
use crate::core::drivers::Page;
use crate::core::execution_policy::{self, ExecutionPolicy, Operation};
use crate::core::key_value::{KeyAction, KeyChangeSet, KeyPage, KeyPlan, KeyRead, Keyspace, ReadRequest, ScanRequest};
use crate::core::mongo_console::{self, ConsoleRequest as MongoConsoleRequest};
use crate::core::redis_changes;
use crate::core::redis_console::{self, Class, CommandDoc, ConsoleClass, ConsoleReply, ConsoleRequest, MAX_REPLY_LINES};
use crate::core::structure_edit::{self, CreateTable, Plan, StructureChangeSet};
use crate::core::tab_session::{self, Emit, QueryEvent, QueryRun};
use crate::core::{
    connection_manager::ConnectionManager, AiSchemaTable, FilterConfig, QueryPlanResult,
    QueryResult, SidebarItem, StreamingBatch, StreamingComplete, StreamingMetadata, TableMetadata,
    TableStructure,
};
use crate::exporter::table_export::{export_table, Format, Selection};
use anyhow::{anyhow, bail, Result};
use serde_json::Value;
use sqlx::postgres::types::Oid;
use std::collections::HashMap;
use std::future::Future;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) const MAX_QUERY_RESULT_ROWS: u64 = 10_000;

pub struct QueryEngine;

/// Explains a lock timeout, which is what a structure change meets when another session, often
/// a query tab with an open transaction, is using the table.
fn in_use(error: anyhow::Error) -> anyhow::Error {
    let text = error.to_string();
    let lower = text.to_ascii_lowercase();
    if lower.contains("lock timeout") || lower.contains("lock wait timeout") || lower.contains("database is locked") {
        anyhow!("The table is in use by another session, possibly an open transaction in a query tab. Finish it and try again. ({text})")
    } else {
        error
    }
}

impl QueryEngine {
    pub async fn explain_query(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        sql: &str,
    ) -> Result<QueryPlanResult> {
        let database_type = manager.get_config(connection_id).await?.db_type.name().to_string();
        let start = Instant::now();
        let plan = manager.sql_driver(connection_id).await?.explain(sql).await?;
        Ok(QueryPlanResult {
            database_type,
            plan,
            planning_time_ms: start.elapsed().as_millis() as u64,
        })
    }

    /// Runs SQL for a query tab and sends the rows as they arrive.
    pub async fn execute_query_streaming(
        manager: &ConnectionManager,
        run: &QueryRun<'_>,
        token: &CancellationToken,
        emit: Emit<'_>,
    ) -> Result<()> {
        let query_id = run.query_id;
        let config = manager.get_config(&run.connection_id).await?;
        if !config.db_type.is_read_only_preview() {
            return tab_session::run(manager, run, token, emit).await;
        }
        if run.parameters.is_some() {
            return Err(anyhow!("Query parameters are not supported for this connection"));
        }
        let driver = manager.sql_driver(&run.connection_id).await?;
        let result = tokio::select! {
            biased;
            _ = token.cancelled() => return Ok(()),
            result = driver.query(run.sql, Page::default(), true) => result?,
        };
        emit(QueryEvent::Metadata(StreamingMetadata { query_id, columns: result.columns }))?;
        for batch in result.rows.chunks(1000) {
            if token.is_cancelled() {
                return Ok(());
            }
            emit(QueryEvent::Batch(StreamingBatch { query_id, rows: batch.to_vec() }))?;
        }
        emit(QueryEvent::Complete(StreamingComplete {
            query_id,
            execution_time_ms: result.execution_time_ms,
            total_rows: result.rows.len() as u64,
            affected_rows: 0,
            truncated: result.has_more.unwrap_or(false),
        }))
    }

    pub async fn execute_read_only_query(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        sql: &str,
        page: Option<u32>,
        page_size: Option<u32>,
    ) -> Result<QueryResult> {
        let page = Page { number: page, size: page_size };
        manager.sql_driver(connection_id).await?.query(sql, page, true).await
    }

    pub async fn execute_query(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        sql: &str,
        page: Option<u32>,
        page_size: Option<u32>,
    ) -> Result<QueryResult> {
        let page = Page { number: page, size: page_size };
        manager.sql_driver(connection_id).await?.query(sql, page, false).await
    }

    pub async fn create_database(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        db_name: &str,
    ) -> Result<()> {
        manager.driver(connection_id).await?.create_database(db_name).await
    }

    pub async fn get_databases(
        manager: &ConnectionManager,
        connection_id: &Uuid,
    ) -> Result<Vec<String>> {
        manager.driver(connection_id).await?.databases().await
    }

    pub async fn get_tables(
        manager: &ConnectionManager,
        connection_id: &Uuid,
    ) -> Result<Vec<String>> {
        manager.sql_driver(connection_id).await?.tables().await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn get_table_data(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        table_name: &str,
        limit: u32,
        offset: u32,
        filters: Vec<FilterConfig>,
        sort_column: Option<String>,
        sort_direction: Option<String>,
        primary_keys: Vec<String>,
        seek_after: Option<Value>,
    ) -> Result<QueryResult> {
        let browse = Browse {
            table: table_name.to_string(),
            limit,
            offset,
            filters,
            sort_column,
            sort_direction,
            primary_keys,
            seek_after,
        };
        manager.sql_driver(connection_id).await?.table_data(&browse).await
    }

    pub async fn get_table_count(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        table_name: &str,
        filters: Vec<FilterConfig>,
    ) -> Result<u64> {
        manager.sql_driver(connection_id).await?.count(table_name, &filters).await
    }

    pub async fn get_table_metadata(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        table_name: &str,
    ) -> Result<TableMetadata> {
        manager.sql_driver(connection_id).await?.metadata(table_name).await
    }

    pub async fn get_ai_schema_tables(
        manager: &ConnectionManager,
        connection_id: &Uuid,
    ) -> Result<Vec<AiSchemaTable>> {
        manager.sql_driver(connection_id).await?.ai_tables().await
    }

    pub async fn get_table_structure(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        table_name: &str,
    ) -> Result<TableStructure> {
        manager.sql_driver(connection_id).await?.structure(table_name).await
    }

    /// The SQL a set of structure changes would run, read from the table as it is now.
    pub async fn plan_structure_changes(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        set: &StructureChangeSet,
    ) -> Result<Plan> {
        let dialect = Dialect::of(manager, connection_id).await?;
        let live = manager.sql_driver(connection_id).await?.structure(&set.table).await?;
        structure_edit::plan(dialect, &live, set)
    }

    /// Reads the table again and refuses if it changed since the edits started, then plans and
    /// runs the changes, all or nothing where the engine can.
    pub async fn apply_structure_changes(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        set: &StructureChangeSet,
    ) -> Result<()> {
        let dialect = Dialect::of(manager, connection_id).await?;
        let driver = manager.sql_driver(connection_id).await?;
        let live = driver.structure(&set.table).await?;
        if structure_edit::fingerprint(&live) != set.base {
            bail!("The table changed since you started editing. Reload it and make your changes again.");
        }
        let plan = structure_edit::plan(dialect, &live, set)?;
        driver.apply_ddl(&plan.statements).await.map_err(in_use)
    }

    pub async fn plan_create_table(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        spec: &CreateTable,
    ) -> Result<Plan> {
        structure_edit::plan_create(Dialect::of(manager, connection_id).await?, spec)
    }

    /// Creates a table and returns its name as the sidebar names tables.
    pub async fn create_table(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        spec: &CreateTable,
    ) -> Result<String> {
        let plan = Self::plan_create_table(manager, connection_id, spec).await?;
        manager.sql_driver(connection_id).await?.apply_ddl(&plan.statements).await.map_err(in_use)?;
        Ok(plan.table)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn export_table_data(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        table_name: &str,
        filters: Vec<FilterConfig>,
        sort_column: Option<String>,
        sort_direction: Option<String>,
        format: &str,
        file_path: &str,
    ) -> Result<u64> {
        let dialect = Dialect::of(manager, connection_id).await?;
        let selection = Selection {
            where_clause: where_clause(&filters, dialect),
            order_clause: browse_order_clause(
                sort_column.as_deref(), sort_direction.as_deref(), &[], dialect,
            ),
        };
        let format = Format::parse(format)?;
        export_table(manager, connection_id, table_name, &selection, format, file_path, &|_| {})
            .await
    }

    pub async fn get_sidebar_items(
        manager: &ConnectionManager,
        connection_id: &Uuid,
    ) -> Result<Vec<SidebarItem>> {
        manager.sql_driver(connection_id).await?.sidebar().await
    }

    /// The databases of a connection with keys and values, and how many keys each holds.
    pub async fn get_keyspace(manager: &ConnectionManager, connection_id: &Uuid) -> Result<Keyspace> {
        let read = async { manager.key_value_driver(connection_id).await?.keyspace().await };
        manager.until_closed(connection_id, read).await
    }

    pub async fn scan_keys(manager: &ConnectionManager, connection_id: &Uuid, request: &ScanRequest) -> Result<KeyPage> {
        let read = async { manager.key_value_driver(connection_id).await?.scan(request).await };
        manager.until_closed(connection_id, read).await
    }

    pub async fn read_key(manager: &ConnectionManager, connection_id: &Uuid, request: &ReadRequest) -> Result<KeyRead> {
        let read = async { manager.key_value_driver(connection_id).await?.read(request).await };
        manager.until_closed(connection_id, read).await
    }

    /// Not cut short by a disconnect, as other writes: `EXEC` may already be on its way.
    pub async fn apply_key_changes(manager: &ConnectionManager, connection_id: &Uuid, set: &KeyChangeSet) -> Result<()> {
        manager.key_value_driver(connection_id).await?.apply(set).await
    }

    pub async fn apply_key_action(manager: &ConnectionManager, connection_id: &Uuid, action: &KeyAction) -> Result<()> {
        manager.key_value_driver(connection_id).await?.act(action).await
    }

    async fn redis_class(manager: &ConnectionManager, connection_id: &Uuid, args: &[Vec<u8>]) -> Result<Class> {
        let session = manager.redis_session(connection_id).await?;
        let flags = match args.first() {
            Some(name) => session.command_flags(&String::from_utf8_lossy(name)).await,
            None => None,
        };
        Ok(redis_console::classify(args, flags.as_ref()))
    }

    /// Whether a console line reads, writes or is refused, by the server's own command flags.
    pub async fn classify_redis_command(manager: &ConnectionManager, connection_id: &Uuid, line: &str) -> Result<ConsoleClass> {
        let args = redis_console::parse_line(line)?;
        Ok(Self::redis_class(manager, connection_id, &args).await?.into())
    }

    /// Runs one console line. Classified again here, whatever the interface decided: writes need
    /// the safety mode's consent, reads never do, refused commands never run. Stop (through
    /// `active_queries`), closing the tab, switching to Read-only or closing the connection closes
    /// the tab's console connection.
    pub async fn run_redis_command(
        manager: &ConnectionManager,
        policy: &ExecutionPolicy,
        active_queries: &Mutex<HashMap<Uuid, CancellationToken>>,
        connection_id: Uuid,
        request: &ConsoleRequest,
        expected_database: &str,
        approval_token: Option<Uuid>,
    ) -> std::result::Result<ConsoleReply, String> {
        let args = redis_console::parse_line(&request.line).map_err(|e| e.to_string())?;
        if args.is_empty() {
            return Err("Enter a command.".into());
        }
        match Self::redis_class(manager, &connection_id, &args).await.map_err(|e| e.to_string())? {
            Class::Refused(reason) => return Err(reason),
            Class::Read { .. } => {}
            // The guard covers the check, not the wait: a console command can block for ever on
            // its tab's own connection, and must not stop the user from raising protection or
            // switching the sidebar's database meanwhile.
            Class::Write => {
                let operation = Operation::RedisCommand(serde_json::json!({ "db": request.db, "line": request.line }));
                drop(execution_policy::authorize_execution(manager, policy, connection_id, expected_database, &operation, approval_token).await?);
            }
        }
        let session = manager.redis_session(&connection_id).await.map_err(|e| e.to_string())?;
        let token = manager.query_token(&connection_id).await;
        active_queries.lock().await.insert(request.query_id, token.clone());
        let started = Instant::now();
        let reply = tokio::select! {
            reply = session.console_command(request.session_id, request.db, &args) => Some(reply),
            _ = token.cancelled() => None,
        };
        active_queries.lock().await.remove(&request.query_id);
        let Some(reply) = reply else {
            session.close_console(&request.session_id).await;
            return Err("Cancelled".into());
        };
        let elapsed_ms = started.elapsed().as_millis() as u64;
        let (text, truncated) = match reply {
            Ok(value) => redis_console::reply_text(&value, redis_console::raw_reply(&args), MAX_REPLY_LINES),
            Err(error) => {
                // An error reply is shown like any reply, as redis-cli does.
                let server = error.downcast_ref::<redis::RedisError>().and_then(|error| Some(redis_console::error_text(error.code()?, error.detail())));
                (server.ok_or_else(|| error.to_string())?, false)
            }
        };
        Ok(ConsoleReply { text, truncated, elapsed_ms })
    }

    /// One MongoDB console statement on its tab's connection. Writes are authorized on
    /// `{ db, statement }`; Stop goes through `cancel_query` with the request's `query_id` and ends
    /// the statement on the server too.
    pub async fn run_mongo_statement(
        manager: &ConnectionManager,
        policy: &ExecutionPolicy,
        active_queries: &Mutex<HashMap<Uuid, CancellationToken>>,
        connection_id: Uuid,
        request: &MongoConsoleRequest,
        approval_token: Option<Uuid>,
    ) -> std::result::Result<Vec<u8>, String> {
        let statement = mongo_console::parse(&request.statement, &request.db).map_err(|e| e.to_string())?;
        if mongo_console::classify(&statement) != mongo_console::Class::Read {
            // As in the Redis console, the guard covers the check, not the run.
            let operation = Operation::MongoStatement(serde_json::json!({ "db": request.db, "statement": request.statement }));
            drop(execution_policy::authorize_execution(manager, policy, connection_id, "", &operation, approval_token).await?);
        }
        let driver = manager.document_driver(&connection_id).await.map_err(|e| e.to_string())?;
        Self::stoppable(manager, active_queries, connection_id, request.query_id, &*driver, driver.run(request.tab_id, request.query_id, &statement)).await
    }

    /// The next documents of a console tab's open result.
    pub async fn mongo_more(
        manager: &ConnectionManager,
        active_queries: &Mutex<HashMap<Uuid, CancellationToken>>,
        connection_id: Uuid,
        tab_id: Uuid,
        query_id: Uuid,
    ) -> std::result::Result<Vec<u8>, String> {
        let driver = manager.document_driver(&connection_id).await.map_err(|e| e.to_string())?;
        Self::stoppable(manager, active_queries, connection_id, query_id, &*driver, driver.more(tab_id, query_id)).await
    }

    pub async fn mongo_collections(manager: &ConnectionManager, connection_id: &Uuid, db: &str) -> Result<Vec<CollectionInfo>> {
        let read = async { manager.document_driver(connection_id).await?.collections(db).await };
        manager.until_closed(connection_id, read).await
    }

    /// Reads the collections the action touches, so the review shows what will run.
    pub async fn plan_collection_action(manager: &ConnectionManager, connection_id: &Uuid, action: &CollectionAction) -> Result<ActionPlan> {
        let plan = async { manager.document_driver(connection_id).await?.plan_action(action).await };
        manager.until_closed(connection_id, plan).await
    }

    pub async fn mongo_plan_changes(manager: &ConnectionManager, connection_id: &Uuid, set: &DocChangeSet) -> Result<DocPlan> {
        let plan = async { manager.document_driver(connection_id).await?.plan_changes(set).await };
        manager.until_closed(connection_id, plan).await
    }

    /// Saves a documents tab's changes. Not cut short when the connection closes: a write is never
    /// stopped halfway.
    pub async fn mongo_apply_changes(manager: &ConnectionManager, connection_id: &Uuid, set: &DocChangeSet) -> Result<ApplyReport> {
        manager.document_driver(connection_id).await?.apply_changes(set).await
    }

    /// One page of a collection tab. Stop goes through `cancel_query` and ends the find on the
    /// server too.
    pub async fn mongo_find(
        manager: &ConnectionManager,
        active_queries: &Mutex<HashMap<Uuid, CancellationToken>>,
        connection_id: Uuid,
        request: &FindRequest,
    ) -> std::result::Result<FindPage, String> {
        let driver = manager.document_driver(&connection_id).await.map_err(|e| e.to_string())?;
        Self::stoppable(manager, active_queries, connection_id, request.query_id, &*driver, driver.find(request)).await
    }

    /// Stop goes through `cancel_query`, as for a page: an uncapped count can run for minutes.
    pub async fn mongo_count(
        manager: &ConnectionManager,
        active_queries: &Mutex<HashMap<Uuid, CancellationToken>>,
        connection_id: Uuid,
        request: &CountRequest,
    ) -> std::result::Result<Option<u64>, String> {
        let driver = manager.document_driver(&connection_id).await.map_err(|e| e.to_string())?;
        Self::stoppable(manager, active_queries, connection_id, request.query_id, &*driver, driver.count(request)).await
    }

    pub async fn mongo_documents(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        db: &str,
        collection: &str,
        ids: &[Packed],
        projection: Option<&Packed>,
    ) -> Result<Vec<u8>> {
        let read = async { manager.document_driver(connection_id).await?.documents(db, collection, ids, projection).await };
        manager.until_closed(connection_id, read).await
    }

    /// A collection's documents written to a file. Stop goes through `cancel_query`, ends the find
    /// on the server and leaves no file.
    pub async fn mongo_export(
        manager: &ConnectionManager,
        active_queries: &Mutex<HashMap<Uuid, CancellationToken>>,
        connection_id: Uuid,
        request: &ExportRequest,
    ) -> std::result::Result<u64, String> {
        let driver = manager.document_driver(&connection_id).await.map_err(|e| e.to_string())?;
        Self::stoppable(manager, active_queries, connection_id, request.query_id, &*driver, driver.export(request)).await
    }

    pub async fn mongo_sample(manager: &ConnectionManager, connection_id: &Uuid, db: &str, collection: &str) -> Result<SampleResult> {
        let read = async { manager.document_driver(connection_id).await?.sample(db, collection).await };
        manager.until_closed(connection_id, read).await
    }

    /// Runs a read that Stop or closing the connection ends. Stop also asks the server to end
    /// what the read started: dropping the request alone may leave it running there.
    async fn stoppable<T>(
        manager: &ConnectionManager,
        active_queries: &Mutex<HashMap<Uuid, CancellationToken>>,
        connection_id: Uuid,
        query_id: Uuid,
        driver: &dyn DocumentDriver,
        read: impl Future<Output = Result<T>>,
    ) -> std::result::Result<T, String> {
        const KILL_TIME: Duration = Duration::from_secs(5);
        let token = manager.query_token(&connection_id).await;
        active_queries.lock().await.insert(query_id, token.clone());
        let result = tokio::select! {
            result = read => Some(result),
            _ = token.cancelled() => None,
        };
        // `cancel_query` takes the id out before it cancels; closing the connection leaves it in.
        let stopped = active_queries.lock().await.remove(&query_id).is_none();
        match result {
            Some(result) => result.map_err(|e| e.to_string()),
            None if stopped => {
                let _ = tokio::time::timeout(KILL_TIME, driver.kill(query_id)).await;
                Err("Cancelled".into())
            }
            None => Err("The connection was closed".into()),
        }
    }

    /// Not cut short by a disconnect: a step may already be running on the server.
    pub async fn apply_collection_action(manager: &ConnectionManager, connection_id: &Uuid, action: &CollectionAction) -> Result<()> {
        manager.document_driver(connection_id).await?.act(action).await
    }

    pub async fn plan_key_action(manager: &ConnectionManager, connection_id: &Uuid, action: &KeyAction) -> Result<KeyPlan> {
        let session = manager.redis_session(connection_id).await?;
        Ok(redis_changes::plan_action_for(action, session.has_unlink())?.display)
    }

    pub async fn redis_command_docs(manager: &ConnectionManager, connection_id: &Uuid) -> Result<Vec<CommandDoc>> {
        let docs = async { manager.redis_session(connection_id).await?.command_docs().await };
        manager.until_closed(connection_id, docs).await
    }

    pub async fn get_postgres_routine_definition(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        expected_database: &str,
        schema: &str,
        oid: u32,
    ) -> Result<Option<String>> {
        let _guard = manager.execution_guard(connection_id).await;
        let (database, _) = manager.execution_context(connection_id).await?;
        if database != expected_database {
            return Err(anyhow!("The active database changed. Refresh the sidebar and try again."));
        }
        let pool = manager
            .get_postgres_pools()
            .await
            .get(connection_id)
            .cloned()
            .ok_or_else(|| anyhow!("Routine definitions are only available for PostgreSQL"))?;

        sqlx::query_scalar(
            r#"
            SELECT CASE WHEN p.prokind <> 'a' THEN pg_catalog.pg_get_functiondef(p.oid) END
            FROM pg_catalog.pg_proc p
            JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
            WHERE p.oid = $1 AND n.nspname = $2
              AND n.nspname <> 'information_schema'
              AND pg_catalog.left(n.nspname::text, 3) <> 'pg_'
              AND pg_catalog.has_schema_privilege(n.oid, 'USAGE')
            "#,
        )
        .bind(Oid(oid))
        .bind(schema)
        .fetch_optional(&pool)
        .await?
        .ok_or_else(|| anyhow!("Routine not found or its schema is no longer accessible. Refresh the sidebar."))
    }

    pub async fn get_sql_completion_columns(
        manager: &ConnectionManager,
        connection_id: &Uuid,
        table_name: &str,
        schema: Option<&str>,
    ) -> Result<Vec<String>> {
        manager.sql_driver(connection_id).await?.completion_columns(table_name, schema).await
    }
}

#[cfg(test)]
mod tests {
    use super::QueryEngine;
    use crate::core::{connection_manager::ConnectionManager, ConnectionConfig, FilterConfig};
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn sqlite_progress_handler_interrupts_a_cancelled_statement() {
        use sqlx::ConnectOptions;
        use tokio_util::sync::CancellationToken;

        let mut conn = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(":memory:")
            .connect()
            .await
            .unwrap();
        let token = CancellationToken::new();
        {
            let progress_token = token.clone();
            let mut handle = conn.lock_handle().await.unwrap();
            handle.set_progress_handler(1000, move || !progress_token.is_cancelled());
        }
        token.cancel();
        let result = sqlx::query_scalar::<_, i64>(
            "WITH RECURSIVE sequence(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM sequence WHERE n < 1000000) SELECT sum(n) FROM sequence",
        )
        .fetch_one(&mut conn)
        .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn sqlite_browse_keyset_paging_survives_an_insert_before_the_cursor() {
        use sqlx::{ConnectOptions, Executor};

        let id = Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("sqlmate-browse-{id}.db"));
        let mut setup = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        setup
            .execute("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)")
            .await
            .unwrap();
        setup
            .execute("INSERT INTO items VALUES (2, 'second'), (3, 'third'), (4, 'fourth')")
            .await
            .unwrap();
        drop(setup);

        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": id, "name": "test", "db_type": "Sqlite",
            "database": path.to_string_lossy(), "ssl_enabled": false, "ssh_enabled": false,
            "safety_mode": "Silent"
        }))
        .unwrap();
        let manager = ConnectionManager::new();
        manager.connect(config, None).await.unwrap();
        let keys = vec!["id".to_string()];
        let first = QueryEngine::get_table_data(
            &manager,
            &id,
            "items",
            2,
            0,
            vec![],
            None,
            None,
            keys.clone(),
            None,
        )
        .await
        .unwrap();
        assert_eq!(first.has_more, Some(true));
        assert_eq!(first.rows[0][0], json!(2));
        assert_eq!(first.rows[1][0], json!(3));

        QueryEngine::execute_query(
            &manager,
            &id,
            "INSERT INTO items VALUES (1, 'first')",
            None,
            None,
        )
        .await
        .unwrap();
        let second = QueryEngine::get_table_data(
            &manager,
            &id,
            "items",
            2,
            2,
            vec![],
            None,
            None,
            keys,
            Some(json!(3)),
        )
        .await
        .unwrap();
        assert_eq!(second.rows.len(), 1);
        assert_eq!(second.rows[0][0], json!(4));
        assert_eq!(second.has_more, Some(false));

        manager.disconnect(&id).await.unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn sqlite_table_export_streams_rows_and_keeps_empty_csv_headers() {
        use sqlx::{ConnectOptions, Executor};

        let id = Uuid::new_v4();
        let db_path = std::env::temp_dir().join(format!("sqlmate-export-{id}.db"));
        let export_path = std::env::temp_dir().join(format!("sqlmate-export-{id}.csv"));
        let mut setup = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        setup
            .execute("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)")
            .await
            .unwrap();
        setup
            .execute("INSERT INTO items (name) VALUES ('first'), ('second')")
            .await
            .unwrap();
        drop(setup);

        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": id, "name": "test", "db_type": "Sqlite",
            "database": db_path.to_string_lossy(), "ssl_enabled": false, "ssh_enabled": false,
            "safety_mode": "Silent"
        }))
        .unwrap();
        let manager = ConnectionManager::new();
        manager.connect(config, None).await.unwrap();

        let count = QueryEngine::export_table_data(
            &manager,
            &id,
            "items",
            vec![],
            None,
            None,
            "csv",
            export_path.to_str().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(count, 2);
        let csv = std::fs::read_to_string(&export_path).unwrap();
        assert!(csv.starts_with("id,name\n"));
        assert!(csv.contains("1,first\n"));

        let empty_filter = FilterConfig {
            id: "none".into(),
            column: "id".into(),
            operator: "=".into(),
            value: "999".into(),
            enabled: true,
        };
        let count = QueryEngine::export_table_data(
            &manager,
            &id,
            "items",
            vec![empty_filter],
            None,
            None,
            "csv",
            export_path.to_str().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(count, 0);
        assert_eq!(std::fs::read_to_string(&export_path).unwrap(), "id,name\n");

        manager.disconnect(&id).await.unwrap();
        std::fs::remove_file(export_path).unwrap();
        std::fs::remove_file(db_path).unwrap();
    }

    #[tokio::test]
    async fn sqlite_safe_query_reads_but_cannot_write() {
        use sqlx::{ConnectOptions, Executor};

        let id = Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("sqlmate-read-only-{id}.db"));
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true);
        let mut setup = options.connect().await.unwrap();
        setup
            .execute("CREATE TABLE items (id INTEGER PRIMARY KEY, value TEXT)")
            .await
            .unwrap();
        setup
            .execute("INSERT INTO items (value) VALUES ('original')")
            .await
            .unwrap();
        drop(setup);

        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": id,
            "name": "test",
            "db_type": "Sqlite",
            "database": path.to_string_lossy(),
            "ssl_enabled": false,
            "ssh_enabled": false,
            "safety_mode": "Safe"
        }))
        .unwrap();
        let manager = ConnectionManager::new();
        manager.connect(config, None).await.unwrap();

        let result = QueryEngine::execute_read_only_query(
            &manager,
            &id,
            "SELECT value FROM items",
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(result.rows, vec![vec![json!("original")]]);
        let empty = QueryEngine::execute_read_only_query(
            &manager,
            &id,
            "SELECT value FROM items WHERE 1 = 0",
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(empty.columns, vec!["value"]);
        assert!(empty.rows.is_empty());
        assert!(QueryEngine::execute_read_only_query(
            &manager,
            &id,
            "UPDATE items SET value = 'changed'",
            None,
            None
        )
        .await
        .is_err());

        manager.disconnect(&id).await.unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn sqlite_structure_exposes_single_and_composite_foreign_keys() {
        use sqlx::{ConnectOptions, Executor};

        let id = Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("sqlmate-foreign-keys-{id}.db"));
        let mut setup = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        setup
            .execute("CREATE TABLE accounts (id INTEGER PRIMARY KEY)")
            .await
            .unwrap();
        setup
            .execute(
                "CREATE TABLE groups (tenant_id INTEGER, id INTEGER, PRIMARY KEY (tenant_id, id))",
            )
            .await
            .unwrap();
        setup.execute("CREATE TABLE memberships (account_id INTEGER REFERENCES accounts, tenant_id INTEGER, group_id INTEGER, FOREIGN KEY (tenant_id, group_id) REFERENCES groups)").await.unwrap();
        drop(setup);

        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": id, "name": "test", "db_type": "Sqlite",
            "database": path.to_string_lossy(), "ssl_enabled": false,
            "ssh_enabled": false
        }))
        .unwrap();
        let manager = ConnectionManager::new();
        manager.connect(config, None).await.unwrap();

        let structure = QueryEngine::get_table_structure(&manager, &id, "memberships")
            .await
            .unwrap();
        assert!(structure
            .foreign_keys
            .iter()
            .any(|key| key.source_columns == ["account_id"]
                && key.target_table == "accounts"
                && key.target_columns == ["id"]));
        assert!(structure
            .foreign_keys
            .iter()
            .any(|key| key.source_columns == ["tenant_id", "group_id"]
                && key.target_table == "groups"
                && key.target_columns == ["tenant_id", "id"]));

        manager.disconnect(&id).await.unwrap();
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn sqlite_explain_returns_a_plan_without_running_the_statement() {
        use sqlx::{ConnectOptions, Executor};

        let id = Uuid::new_v4();
        let path = std::env::temp_dir().join(format!("sqlmate-explain-{id}.db"));
        let mut setup = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(true)
            .connect()
            .await
            .unwrap();
        setup
            .execute("CREATE TABLE items (id INTEGER PRIMARY KEY, value TEXT)")
            .await
            .unwrap();
        setup
            .execute("INSERT INTO items (value) VALUES ('original')")
            .await
            .unwrap();
        drop(setup);

        let config: ConnectionConfig = serde_json::from_value(json!({
            "id": id, "name": "test", "db_type": "Sqlite",
            "database": path.to_string_lossy(), "ssl_enabled": false,
            "ssh_enabled": false, "safety_mode": "Safe"
        }))
        .unwrap();
        let manager = ConnectionManager::new();
        manager.connect(config, None).await.unwrap();

        let result =
            QueryEngine::explain_query(&manager, &id, "SELECT value FROM items WHERE id = 1;")
                .await
                .unwrap();
        assert_eq!(result.database_type, "Sqlite");
        assert!(result
            .plan
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["detail"].as_str().unwrap().contains("items")));
        assert!(
            QueryEngine::explain_query(&manager, &id, "DELETE FROM items")
                .await
                .is_err()
        );
        let mut check = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .connect()
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM items")
            .fetch_one(&mut check)
            .await
            .unwrap();
        assert_eq!(count, 1);
        drop(check);

        manager.disconnect(&id).await.unwrap();
        std::fs::remove_file(path).unwrap();
    }
}

#[cfg(test)]
mod postgres_json_tests {
    use crate::core::cell_values;
    use serde_json::{json, Value};

    #[tokio::test]
    #[ignore = "requires SQLMATE_TEST_POSTGRES_URL"]
    async fn postgres_json_results_keep_their_content() {
        let url = std::env::var("SQLMATE_TEST_POSTGRES_URL").unwrap();
        let pool = sqlx::PgPool::connect(&url).await.unwrap();
        let row = sqlx::query(
            "SELECT jsonb_build_object('tags', jsonb_build_array('desk', 'lighting')) AS details, json_build_array(1, 2) AS other_details, 'plain text'::text AS label, NULL::jsonb AS missing",
        )
        .fetch_one(&pool)
        .await
        .unwrap();

        let values = cell_values::postgres_row(&row);
        assert_eq!(values[0], json!(r#"{"tags":["desk","lighting"]}"#));
        assert_eq!(values[1], json!("[1,2]"));
        assert_eq!(values[2], json!("plain text"));
        assert_eq!(values[3], Value::Null);
    }
}
