//! One database connection for each query tab.
//!
//! `BEGIN`, `SET` and temporary tables belong to a connection, so the statements of a tab must
//! all use the same one. The shared pool gives no such promise. The transaction state shown to
//! the user is always asked from the database, never guessed from the SQL text.
use crate::core::cell_values;
use crate::core::connection_manager::ConnectionManager;
use crate::core::drivers::duckdb;
use crate::core::duckdb_database::DuckDbSession;
use crate::core::query_engine::MAX_QUERY_RESULT_ROWS;
use crate::core::query_parameters::ParameterValue;
use crate::core::{StreamingBatch, StreamingComplete, StreamingMetadata};
use anyhow::{anyhow, bail, Result};
use futures::stream::BoxStream;
use futures::StreamExt;
use serde::Serialize;
use serde_json::Value;
use sqlx::error::DatabaseError;
use sqlx::{
    AssertSqlSafe, Column, Connection as _, Database, Either, Executor, MySqlConnection, MySqlPool,
    PgConnection, PgPool, Row, SqlSafeStr, SqliteConnection, SqlitePool, Statement,
};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const BATCH_ROWS: usize = 1000;
/// Reading this many rows without a pause would hold up the other work of the app.
const YIELD_ROWS: u64 = 256;
/// How long a database may take to answer a question about its own state.
const STATE_TIMEOUT: Duration = Duration::from_secs(5);
/// Checking deferred constraints can make a COMMIT slow.
const COMMIT_TIMEOUT: Duration = Duration::from_secs(60);
/// A server connection used this recently is not checked again before its next statement.
const FRESH: Duration = Duration::from_secs(1);

const LOST_TRANSACTION: &str = "The connection to the database was lost while a transaction was open. The database rolled the transaction back, so none of its changes were saved. Run it again from the start.";
const RECONNECTED: &str = "The database had closed this tab's connection, so a new connection was opened. Session settings and temporary tables were reset.";
const ENDED: &str = "The database ended the open transaction because of this error or cancellation. Its earlier changes were rolled back.";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransactionState {
    #[default]
    Idle,
    Open,
    /// PostgreSQL and DuckDB: an error happened, and the transaction can only be rolled back.
    Failed,
}

#[derive(Clone, Debug, Serialize)]
pub struct SessionStatus {
    pub connection_id: Uuid,
    pub session_id: Uuid,
    pub state: TransactionState,
    pub notice: Option<String>,
}

#[derive(Clone, Debug)]
pub enum QueryEvent {
    Metadata(StreamingMetadata),
    Batch(StreamingBatch),
    Complete(StreamingComplete),
    Session(SessionStatus),
}

pub type Emit<'a> = &'a (dyn Fn(QueryEvent) -> Result<()> + Send + Sync);

#[derive(Clone, Copy)]
pub struct QueryRun<'a> {
    pub connection_id: Uuid,
    /// The query tab.
    pub session_id: Uuid,
    pub query_id: Uuid,
    pub sql: &'a str,
    pub parameters: Option<&'a [ParameterValue]>,
    /// The database must refuse writes, and the result may stop at the display limit.
    pub read_only: bool,
}

#[derive(Debug, Serialize)]
pub struct Finished {
    pub session: SessionStatus,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct TabSession {
    state: std::sync::Mutex<TransactionState>,
    live: tokio::sync::Mutex<Option<Live>>,
}

impl TabSession {
    pub fn state(&self) -> TransactionState {
        *self.state.lock().unwrap()
    }

    fn set_state(&self, state: TransactionState) {
        *self.state.lock().unwrap() = state;
    }

    /// Ends the session. The database rolls back whatever was not committed.
    pub async fn close(&self) {
        // A query that ignores its cancellation must not hold up the caller for ever.
        if let Ok(mut live) = tokio::time::timeout(STATE_TIMEOUT, self.live.lock()).await {
            if let Some(live) = live.take() {
                let _ = tokio::time::timeout(Duration::from_secs(2), live.backend.close()).await;
            }
        }
        self.set_state(TransactionState::Idle);
    }
}

struct Live {
    backend: Backend,
    last_used: Instant,
}

enum Backend {
    Postgres { connection: PgConnection, process: i32, pool: PgPool },
    MySql { connection: MySqlConnection, process: u64, pool: MySqlPool },
    Sqlite { connection: SqliteConnection, path: PathBuf, file: Option<FileId> },
    DuckDb(Arc<DuckDbSession>),
    /// An in-memory database exists only inside the single connection of its pool.
    SqliteMemory(SqlitePool),
}

pub type FileId = (u64, u64);

#[cfg(unix)]
pub fn file_id(path: &Path) -> Option<FileId> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|file| (file.dev(), file.ino()))
}

/// Windows does not let another program replace a database file that is open.
#[cfg(not(unix))]
pub fn file_id(_: &Path) -> Option<FileId> {
    None
}

impl Backend {
    async fn open(manager: &ConnectionManager, id: &Uuid) -> Result<Self> {
        if let Some(pool) = manager.get_postgres_pools().await.remove(id) {
            let mut connection = PgConnection::connect_with(&pool.connect_options()).await?;
            let process = sqlx::query_scalar("SELECT pg_backend_pid()")
                .fetch_one(&mut connection)
                .await?;
            return Ok(Self::Postgres { connection, process, pool });
        }
        if let Some(pool) = manager.get_mysql_pools().await.remove(id) {
            let mut connection = MySqlConnection::connect_with(&pool.connect_options()).await?;
            let process = sqlx::query_scalar("SELECT CONNECTION_ID()")
                .fetch_one(&mut connection)
                .await?;
            return Ok(Self::MySql { connection, process, pool });
        }
        if let Some(pool) = manager.get_sqlite_pools().await.remove(id) {
            let path = sqlite_path(manager, id).await?;
            if path == Path::new(":memory:") {
                return Ok(Self::SqliteMemory(pool));
            }
            let connection = SqliteConnection::connect_with(&pool.connect_options()).await?;
            let file = file_id(&path);
            return Ok(Self::Sqlite { connection, path, file });
        }
        Ok(Self::DuckDb(manager.duckdb(id).await?.session()?))
    }

    /// False when the server has gone away, or the database file was replaced.
    async fn is_usable(&mut self, last_used: Instant) -> bool {
        if !matches!(self, Self::Sqlite { .. } | Self::DuckDb(_)) && last_used.elapsed() < FRESH {
            return true;
        }
        let alive = async {
            match self {
                Self::Postgres { connection, .. } => connection.ping().await.is_ok(),
                Self::MySql { connection, .. } => connection.ping().await.is_ok(),
                Self::Sqlite { path, file, .. } => file_id(path) == *file,
                Self::SqliteMemory(pool) => !pool.is_closed(),
                Self::DuckDb(session) => session.database.is_current(),
            }
        };
        tokio::time::timeout(STATE_TIMEOUT, alive).await.unwrap_or(false)
    }

    async fn execute(&mut self, sql: &'static str) -> Result<()> {
        match self {
            Self::Postgres { connection, .. } => {
                connection.execute(sqlx::raw_sql(sql)).await?;
            }
            Self::MySql { connection, .. } => {
                connection.execute(sqlx::raw_sql(sql)).await?;
            }
            Self::Sqlite { connection, .. } => {
                connection.execute(sqlx::raw_sql(sql)).await?;
            }
            Self::SqliteMemory(pool) => {
                pool.execute(sqlx::raw_sql(sql)).await?;
            }
            Self::DuckDb(session) => {
                session.run(move |connection| Ok(connection.execute_batch(sql)?)).await?;
            }
        }
        Ok(())
    }

    async fn transaction_state(&mut self) -> Result<TransactionState> {
        match self {
            Self::Postgres { connection, .. } => postgres_state(connection).await,
            Self::MySql { connection, .. } => mysql_state(connection).await,
            Self::Sqlite { connection, .. } => sqlite_state(connection).await,
            Self::SqliteMemory(pool) => sqlite_state(&mut *pool.acquire().await?).await,
            Self::DuckDb(session) => session.run(duckdb_state).await,
        }
    }

    async fn close(self) {
        let _ = match self {
            Self::Postgres { connection, .. } => connection.close().await,
            Self::MySql { connection, .. } => connection.close().await,
            Self::Sqlite { connection, .. } => connection.close().await,
            // The pool stays open for the rest of the app, so end the transaction by hand.
            Self::SqliteMemory(ref pool) => pool.execute("ROLLBACK").await.map(|_| ()),
            // Closing it ends its transaction. That can wait for a query that is just stopping.
            Self::DuckDb(session) => {
                tokio::task::spawn_blocking(move || drop(session)).await.ok();
                Ok(())
            }
        };
    }
}

async fn sqlite_path(manager: &ConnectionManager, id: &Uuid) -> Result<PathBuf> {
    let path = manager.get_config(id).await?.database;
    Ok(path.ok_or_else(|| anyhow!("SQLite path is missing"))?.into())
}

fn database_error(error: &sqlx::Error) -> Option<&dyn DatabaseError> {
    error.as_database_error()
}

/// Inside a transaction `now()` stays at the moment of `BEGIN`. Otherwise the statement is its
/// own transaction and both times are equal. Only the simple protocol guarantees that.
async fn postgres_state(connection: &mut PgConnection) -> Result<TransactionState> {
    for attempt in 0.. {
        let probe = sqlx::raw_sql("SELECT now() = statement_timestamp()");
        let error = match connection.fetch_one(probe).await {
            Ok(row) if row.try_get::<bool, _>(0)? => return Ok(TransactionState::Idle),
            Ok(_) => return Ok(TransactionState::Open),
            Err(error) => error,
        };
        match database_error(&error).and_then(|error| error.code()).as_deref() {
            Some("25P02") => return Ok(TransactionState::Failed),
            // A cancel request for the previous statement can arrive late and hit this one.
            Some("57014") if attempt < 3 => {}
            _ => return Err(error.into()),
        }
    }
    unreachable!()
}

/// A savepoint survives only inside a transaction. This needs no privileges, and works the same
/// on MySQL and MariaDB.
async fn mysql_state(connection: &mut MySqlConnection) -> Result<TransactionState> {
    const NO_SUCH_SAVEPOINT: u16 = 1305;
    const INTERRUPTED: u16 = 1317;
    for attempt in 0.. {
        let probe = async {
            connection.execute(sqlx::raw_sql("SAVEPOINT sqlmate_state")).await?;
            connection.execute(sqlx::raw_sql("RELEASE SAVEPOINT sqlmate_state")).await
        };
        let Err(error) = probe.await else {
            return Ok(TransactionState::Open);
        };
        let number = database_error(&error)
            .and_then(|error| error.try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>())
            .map(|error| error.number());
        match number {
            Some(NO_SUCH_SAVEPOINT) => return Ok(TransactionState::Idle),
            // `KILL QUERY` for the previous statement can arrive late and hit this one.
            Some(INTERRUPTED) if attempt < 3 => {}
            // A prepared XA transaction refuses savepoints, and is not finished.
            Some(_) => return Ok(TransactionState::Open),
            None => return Err(error.into()),
        }
    }
    unreachable!()
}

/// SQLite refuses `BEGIN` inside a transaction. A plain `BEGIN` takes no locks.
async fn sqlite_state(connection: &mut SqliteConnection) -> Result<TransactionState> {
    match connection.execute(sqlx::raw_sql("BEGIN")).await {
        Ok(_) => {
            connection.execute(sqlx::raw_sql("ROLLBACK")).await?;
            Ok(TransactionState::Idle)
        }
        Err(error)
            if database_error(&error)
                .is_some_and(|error| error.message().contains("within a transaction")) =>
        {
            Ok(TransactionState::Open)
        }
        Err(error) => Err(error.into()),
    }
}

/// Outside a transaction every statement gets a transaction number of its own.
fn duckdb_state(connection: &::duckdb::Connection) -> Result<TransactionState> {
    let number = || connection.query_row("SELECT txid_current()", [], |row| row.get::<_, i64>(0));
    match number().and_then(|first| Ok(first == number()?)) {
        Ok(true) => Ok(TransactionState::Open),
        Ok(false) => Ok(TransactionState::Idle),
        Err(error) if error.to_string().contains("transaction is aborted") => Ok(TransactionState::Failed),
        Err(error) => Err(error.into()),
    }
}

/// True for a single successful statement that can neither open nor end a transaction, which
/// saves asking the database and keeps `ROW_COUNT()` and `SHOW WARNINGS` intact.
fn keeps_state(sql: &str) -> bool {
    let sql = sql.trim().trim_end_matches(';');
    let word = sql.split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("");
    !sql.contains(';')
        && ["SELECT", "INSERT", "UPDATE", "DELETE", "REPLACE", "WITH", "SHOW", "EXPLAIN"]
            .iter()
            .any(|known| word.eq_ignore_ascii_case(known))
}

#[derive(Default)]
struct Totals {
    has_columns: bool,
    rows: u64,
    affected: u64,
    truncated: bool,
    /// The statement was stopped at the display limit, with rows still on their way.
    stopped: bool,
}

/// Cancels a statement while its remaining rows are read and thrown away. Not reading would stall
/// every other connection of an SSH tunnel, including the one that carries the cancel request.
async fn stop<T>(mut stream: BoxStream<'_, T>, cancel: impl Future<Output = ()> + Send) {
    let mut discarded = 0_u64;
    let discard = async {
        // Rows can be ready without a pause, and then nothing else would get a turn.
        while stream.next().await.is_some() {
            discarded += 1;
            if discarded % YIELD_ROWS == 0 {
                tokio::task::yield_now().await;
            }
        }
        std::future::pending::<()>().await
    };
    tokio::select! {
        biased;
        _ = cancel => {}
        _ = discard => {}
    }
}

/// Sends rows to the tab as they arrive. Returns `None` when the query was cancelled.
async fn pump<DB: Database>(
    mut stream: BoxStream<'_, Result<Either<DB::QueryResult, DB::Row>, sqlx::Error>>,
    values: fn(&DB::Row) -> Vec<Value>,
    affected: fn(&DB::QueryResult) -> u64,
    cancel: impl Future<Output = ()> + Send,
    run: &QueryRun<'_>,
    token: &CancellationToken,
    emit: Emit<'_>,
) -> Result<Option<Totals>> {
    let mut totals = Totals::default();
    let mut batch = Vec::new();
    let mut shown = 0;
    loop {
        let next = tokio::select! {
            biased;
            _ = token.cancelled() => {
                stop(stream, cancel).await;
                return Ok(None);
            }
            next = stream.next() => next,
        };
        let row = match next {
            None => break,
            Some(Err(_)) if token.is_cancelled() => return Ok(None),
            Some(Err(error)) => return Err(error.into()),
            Some(Ok(Either::Left(result))) => {
                totals.affected += affected(&result);
                continue;
            }
            Some(Ok(Either::Right(row))) => row,
        };
        if !totals.has_columns {
            totals.has_columns = true;
            let columns = row.columns().iter().map(|c| c.name().to_string()).collect();
            emit(QueryEvent::Metadata(StreamingMetadata { query_id: run.query_id, columns }))?;
        }
        totals.rows += 1;
        if shown >= MAX_QUERY_RESULT_ROWS {
            totals.truncated = true;
            // Only database-enforced read-only queries may stop early. The server is told, or the
            // connection would first have to receive every remaining row.
            if run.read_only {
                totals.stopped = true;
                stop(stream, cancel).await;
                break;
            }
            if totals.rows % YIELD_ROWS == 0 {
                tokio::task::yield_now().await;
            }
            continue;
        }
        batch.push(values(&row));
        shown += 1;
        if batch.len() >= BATCH_ROWS {
            let rows = std::mem::take(&mut batch);
            emit(QueryEvent::Batch(StreamingBatch { query_id: run.query_id, rows }))?;
            // Gives the interface time to draw.
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    if !batch.is_empty() {
        emit(QueryEvent::Batch(StreamingBatch { query_id: run.query_id, rows: batch }))?;
    }
    Ok(Some(totals))
}

macro_rules! stream {
    ($db:ty, $result:ty, $values:path, $connection:expr, $cancel:expr, $run:expr, $token:expr, $emit:expr) => {{
        let connection = $connection;
        let stream = match $run.parameters {
            Some(values) => {
                let mut query = sqlx::query::<$db>(AssertSqlSafe($run.sql));
                for value in values {
                    query = match value {
                        ParameterValue::Text(value) => query.bind(value.clone()),
                        ParameterValue::Integer(value) => query.bind(*value),
                        ParameterValue::Float(value) => query.bind(*value),
                        ParameterValue::Boolean(value) => query.bind(*value),
                        ParameterValue::Null => query.bind(Option::<String>::None),
                    };
                }
                query.fetch(&mut *connection).map(|row| row.map(Either::Right)).boxed()
            }
            None => sqlx::raw_sql(AssertSqlSafe($run.sql)).fetch_many(&mut *connection),
        };
        let affected: fn(&$result) -> u64 = |result| result.rows_affected();
        let totals = pump::<$db>(stream, $values, affected, $cancel, $run, $token, $emit).await?;
        // An empty result has no row to read the column names from.
        let word = $run.sql.trim_start().get(..6).unwrap_or("").to_ascii_uppercase();
        if totals.as_ref().is_some_and(|totals| !totals.has_columns)
            && (word == "SELECT" || word.starts_with("WITH"))
        {
            let sql = AssertSqlSafe($run.sql).into_sql_str();
            if let Ok(statement) = connection.prepare(sql).await {
                let columns = statement.columns().iter().map(|c| c.name().to_string()).collect();
                let query_id = $run.query_id;
                $emit(QueryEvent::Metadata(StreamingMetadata { query_id, columns }))?;
            }
        }
        totals
    }};
}

async fn stream_sqlite(
    connection: &mut SqliteConnection,
    run: &QueryRun<'_>,
    token: &CancellationToken,
    emit: Emit<'_>,
) -> Result<Option<Totals>> {
    let watched = token.clone();
    connection
        .lock_handle()
        .await?
        .set_progress_handler(1000, move || !watched.is_cancelled());
    let result = async {
        Ok(stream!(
            sqlx::Sqlite,
            sqlx::sqlite::SqliteQueryResult,
            cell_values::sqlite_row,
            &mut *connection,
            async {},
            run,
            token,
            emit
        ))
    }
    .await;
    // Waits for the statement to stop, so that the state can be read.
    connection.lock_handle().await?.remove_progress_handler();
    result
}

impl Backend {
    /// `guarded` runs the statement in its own read-only transaction.
    async fn stream(
        &mut self,
        run: &QueryRun<'_>,
        guarded: bool,
        token: &CancellationToken,
        emit: Emit<'_>,
    ) -> Result<Option<Totals>> {
        let run = &QueryRun { read_only: guarded, ..*run };
        match self {
            Self::Postgres { connection, process, pool } => {
                use sqlx::postgres::PgQueryResult;
                use sqlx::Postgres;
                if guarded {
                    let mut tx = connection.begin().await?;
                    tx.execute("SET TRANSACTION READ ONLY").await?;
                    let totals = stream!(Postgres, PgQueryResult, cell_values::postgres_row, &mut *tx,
                        cancel_postgres(pool, *process), run, token, emit);
                    tx.rollback().await.ok(); // The state is checked again after a cancellation.
                    return Ok(totals);
                }
                Ok(stream!(Postgres, PgQueryResult, cell_values::postgres_row, &mut *connection,
                    cancel_postgres(pool, *process), run, token, emit))
            }
            Self::MySql { connection, process, pool } => {
                use sqlx::mysql::MySqlQueryResult;
                use sqlx::MySql;
                if guarded {
                    connection.execute("SET TRANSACTION READ ONLY").await?;
                    let mut tx = connection.begin().await?;
                    let totals = stream!(MySql, MySqlQueryResult, cell_values::mysql_row, &mut *tx,
                        cancel_mysql(pool, *process), run, token, emit);
                    tx.rollback().await.ok(); // The state is checked again after a cancellation.
                    return Ok(totals);
                }
                Ok(stream!(MySql, MySqlQueryResult, cell_values::mysql_row, &mut *connection,
                    cancel_mysql(pool, *process), run, token, emit))
            }
            Self::Sqlite { connection, .. } => stream_sqlite(connection, run, token, emit).await,
            Self::SqliteMemory(pool) => {
                stream_sqlite(&mut *pool.acquire().await?, run, token, emit).await
            }
            Self::DuckDb(session) => run_duckdb(session, run, token, emit).await,
        }
    }
}

async fn run_duckdb(
    session: &Arc<DuckDbSession>,
    run: &QueryRun<'_>,
    token: &CancellationToken,
    emit: Emit<'_>,
) -> Result<Option<Totals>> {
    let sql = run.sql.to_string();
    let parameters = run.parameters.unwrap_or_default().to_vec();
    let guarded = run.read_only;
    let output = session
        .run_until(token, move |connection| {
            let script = || duckdb::run_script(connection, &sql, &parameters);
            if guarded { duckdb::read_only(connection, script) } else { script() }
        })
        .await?;
    let Some(output) = output else {
        return Ok(None);
    };
    let totals = Totals {
        has_columns: !output.columns.is_empty(),
        rows: output.rows.len() as u64 + u64::from(output.truncated),
        affected: output.affected,
        truncated: output.truncated,
        stopped: false,
    };
    let query_id = run.query_id;
    if totals.has_columns {
        emit(QueryEvent::Metadata(StreamingMetadata { query_id, columns: output.columns }))?;
    }
    let mut rows = output.rows.into_iter();
    loop {
        let batch: Vec<_> = rows.by_ref().take(BATCH_ROWS).collect();
        if batch.is_empty() {
            return Ok(Some(totals));
        }
        emit(QueryEvent::Batch(StreamingBatch { query_id, rows: batch }))?;
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn cancel_postgres(pool: &PgPool, process: i32) {
    let cancel = sqlx::query("SELECT pg_cancel_backend($1)").bind(process).execute(pool);
    let _ = tokio::time::timeout(Duration::from_secs(2), cancel).await;
}

async fn cancel_mysql(pool: &MySqlPool, process: u64) {
    let kill = sqlx::raw_sql(AssertSqlSafe(format!("KILL QUERY {process}"))).execute(pool);
    let _ = tokio::time::timeout(Duration::from_secs(2), kill).await;
}

/// A read-only file handle is a stronger guard than any setting on a writable one.
async fn run_sqlite_read_only(
    manager: &ConnectionManager,
    run: &QueryRun<'_>,
    token: &CancellationToken,
    emit: Emit<'_>,
) -> Result<Option<Totals>> {
    let path = sqlite_path(manager, &run.connection_id).await?;
    if path == Path::new(":memory:") {
        bail!("Read-only SQL, including parameterized SELECT, is unavailable for in-memory SQLite databases");
    }
    let options = sqlx::sqlite::SqliteConnectOptions::new().filename(path).read_only(true);
    let mut connection = SqliteConnection::connect_with(&options).await?;
    let totals = stream_sqlite(&mut connection, run, token, emit).await;
    connection.close().await.ok();
    totals
}

/// Runs SQL on the tab's own connection and reports what happened to its transaction.
pub async fn run(
    manager: &ConnectionManager,
    run: &QueryRun<'_>,
    token: &CancellationToken,
    emit: Emit<'_>,
) -> Result<()> {
    let start = Instant::now();
    let session = manager.tab_session(&run.connection_id, &run.session_id).await;
    let mut live = tokio::select! {
        _ = token.cancelled() => return Ok(()),
        live = session.live.lock() => live,
    };
    let report = |notice: Option<&str>| {
        emit(QueryEvent::Session(SessionStatus {
            connection_id: run.connection_id,
            session_id: run.session_id,
            state: session.state(),
            notice: notice.map(str::to_string),
        }))
    };

    let before = session.state();
    let mut notice = None;
    let is_sqlite = manager.get_sqlite_pools().await.contains_key(&run.connection_id);
    let result = if is_sqlite && run.read_only && before == TransactionState::Idle {
        run_sqlite_read_only(manager, run, token, emit).await
    } else {
        if let Some(current) = live.as_mut() {
            if !current.backend.is_usable(current.last_used).await {
                *live = None;
                session.set_state(TransactionState::Idle);
                if before != TransactionState::Idle {
                    report(None)?;
                    bail!(LOST_TRANSACTION);
                }
                notice = Some(RECONNECTED);
            }
        }
        if live.is_none() {
            let backend = tokio::select! {
                _ = token.cancelled() => return Ok(()),
                backend = Backend::open(manager, &run.connection_id) => backend?,
            };
            *live = Some(Live { backend, last_used: Instant::now() });
        }
        let current = live.as_mut().expect("opened above");
        // A read-only transaction cannot be nested in the user's open transaction, and without
        // it a SELECT would not see the user's own changes.
        let guarded = run.read_only && before == TransactionState::Idle;
        let result = current.backend.stream(run, guarded, token, emit).await;

        let settled = matches!(&result, Ok(Some(totals)) if !totals.stopped) && keeps_state(run.sql);
        if !settled {
            let state =
                tokio::time::timeout(STATE_TIMEOUT, current.backend.transaction_state()).await;
            let Ok(Ok(state)) = state else {
                *live = None;
                session.set_state(TransactionState::Idle);
                report(None)?;
                if before != TransactionState::Idle {
                    bail!(LOST_TRANSACTION);
                }
                return match result {
                    Err(error) => Err(error),
                    Ok(_) if token.is_cancelled() => Ok(()),
                    Ok(_) => Err(anyhow!("The connection to the database was lost. The last statement may not have finished.")),
                };
            };
            session.set_state(state);
            if before != TransactionState::Idle
                && state == TransactionState::Idle
                && !matches!(&result, Ok(Some(_)))
                && !run.sql.to_ascii_lowercase().contains("commit")
            {
                notice = Some(ENDED);
            }
        }
        current.last_used = Instant::now();
        result
    };
    report(notice)?;
    let Some(totals) = result? else {
        return Ok(());
    };
    emit(QueryEvent::Complete(StreamingComplete {
        query_id: run.query_id,
        execution_time_ms: start.elapsed().as_millis() as u64,
        total_rows: totals.rows,
        affected_rows: totals.affected,
        truncated: totals.truncated,
    }))
}

/// The tab's Commit and Roll back buttons.
pub async fn finish(
    manager: &ConnectionManager,
    connection_id: &Uuid,
    session_id: &Uuid,
    commit: bool,
) -> Finished {
    let session = manager.tab_session(connection_id, session_id).await;
    let result = end_transaction(&session, commit).await;
    Finished {
        session: SessionStatus {
            connection_id: *connection_id,
            session_id: *session_id,
            state: session.state(),
            notice: None,
        },
        error: result.err().map(|error| error.to_string()),
    }
}

async fn end_transaction(session: &TabSession, commit: bool) -> Result<()> {
    let Ok(mut live) = session.live.try_lock() else {
        bail!("A query is still running in this tab. Wait for it, or stop it first.");
    };
    let Some(current) = live.as_mut().filter(|_| session.state() != TransactionState::Idle) else {
        bail!("This tab has no open transaction.");
    };
    if commit && session.state() == TransactionState::Failed {
        bail!("A statement in this transaction failed, so it cannot be committed. Roll back and run it again.");
    }
    let (sql, limit) = if commit { ("COMMIT", COMMIT_TIMEOUT) } else { ("ROLLBACK", STATE_TIMEOUT) };
    let result = tokio::time::timeout(limit, current.backend.execute(sql))
        .await
        .unwrap_or_else(|_| Err(anyhow!("The database did not answer {sql} in time.")));
    let state = tokio::time::timeout(STATE_TIMEOUT, current.backend.transaction_state()).await;
    let Ok(Ok(state)) = state else {
        *live = None;
        session.set_state(TransactionState::Idle);
        if commit {
            bail!("The connection was lost during COMMIT. Check your data: the changes may or may not have been saved.");
        }
        return Ok(()); // A lost connection rolls back too.
    };
    current.last_used = Instant::now();
    session.set_state(state);
    result
}

#[cfg(test)]
mod tests {
    use super::keeps_state;

    #[test]
    fn only_plain_statements_skip_the_state_check() {
        for sql in ["SELECT 1", "update t set v = 1;", "  WITH a AS (SELECT 1) SELECT * FROM a", "(SELECT 1)"] {
            assert_eq!(keeps_state(sql), !sql.starts_with('('), "{sql}");
        }
        for sql in [
            "BEGIN", "SELECT 1; COMMIT", "/* note */ COMMIT", "-- SELECT\nROLLBACK", "SET autocommit = 0",
            "CREATE TABLE t (id INT)", "CALL p()", "", "SELECTED",
        ] {
            assert!(!keeps_state(sql), "{sql}");
        }
    }
}
