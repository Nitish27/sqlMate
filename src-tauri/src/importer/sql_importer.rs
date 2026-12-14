use crate::core::connection_manager::ConnectionManager;
use crate::core::AppState;
use crate::core::dialect::Dialect;
use crate::importer::sql_splitter::{SqlReader, Statement};
use crate::importer::ImportProgress;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use sqlx::{AssertSqlSafe, Connection, Executor};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, State};
use uuid::Uuid;

#[derive(Deserialize, Serialize, Debug)]
pub struct SqlImportOptions {
    pub file_path: String,
    /// All or nothing. Not available for MySQL, which commits schema changes immediately.
    pub execute_in_transaction: bool,
    /// Always the case inside a transaction.
    #[serde(default)]
    pub stop_on_error: bool,
}

#[tauri::command]
pub async fn import_sql_dump(
    app_handle: AppHandle,
    state: State<'_, AppState>,
    connection_id: Uuid,
    import_id: String,
    options: SqlImportOptions,
    expected_database: String,
    approval_token: Option<Uuid>,
) -> Result<(), String> {
    let operation = crate::core::execution_policy::Operation::SqlImport(
        serde_json::to_value(&options).map_err(|e| e.to_string())?,
    );
    let guard = crate::authorize_execution(
        &state,
        connection_id,
        &expected_database,
        &operation,
        approval_token,
    )
    .await?;
    let manager = state.connection_manager.clone();

    tokio::spawn(async move {
        let _guard = guard;
        let emit = |progress: ImportProgress| {
            let _ = app_handle.emit("import-progress", progress);
        };
        let result = import_sql_file(
            &emit,
            &manager,
            &connection_id,
            &import_id,
            &options,
        )
        .await;

        if let Err(e) = result {
            let _ = emit(ImportProgress {
                    import_id: import_id.clone(),
                    rows_processed: 0,
                    total_rows: None,
                    percentage: None,
                    status: "error".to_string(),
                    error: Some(e.to_string()),
                },
            );
        }
    });

    Ok(())
}

/// One connection for the whole file, because dumps set session options that later
/// statements rely on and that must not reach the app's other queries.
enum Session {
    Postgres(sqlx::PgConnection),
    MySql(sqlx::MySqlConnection),
    Sqlite {
        connection: sqlx::pool::PoolConnection<sqlx::Sqlite>,
        foreign_keys: i64,
    },
    DuckDb(std::sync::Arc<crate::core::duckdb_database::DuckDbSession>),
}

impl Session {
    async fn open(manager: &ConnectionManager, id: &Uuid, dialect: Dialect) -> Result<Self> {
        let missing = || anyhow!("Connection not found");
        Ok(match dialect {
            Dialect::Postgres => {
                let pool = manager.get_postgres_pools().await.get(id).cloned();
                Self::Postgres(pool.ok_or_else(missing)?.acquire().await?.detach())
            }
            Dialect::MySql => {
                let pool = manager.get_mysql_pools().await.get(id).cloned();
                Self::MySql(pool.ok_or_else(missing)?.acquire().await?.detach())
            }
            Dialect::DuckDb => Self::DuckDb(manager.duckdb(id).await?.session()?),
            Dialect::Sqlite => {
                // An in-memory database lives in its only connection, so it is borrowed.
                let pool = manager.get_sqlite_pools().await.get(id).cloned();
                let mut connection = pool.ok_or_else(missing)?.acquire().await?;
                let foreign_keys = sqlx::query_scalar("PRAGMA foreign_keys")
                    .fetch_one(&mut *connection)
                    .await?;
                Self::Sqlite {
                    connection,
                    foreign_keys,
                }
            }
        })
    }

    async fn execute(&mut self, sql: &str) -> Result<()> {
        match self {
            Self::Postgres(connection) => {
                connection.execute(sqlx::raw_sql(AssertSqlSafe(sql))).await?;
            }
            Self::MySql(connection) => match connection.execute(sqlx::raw_sql(AssertSqlSafe(sql))).await {
                Err(sqlx::Error::Database(error)) if is_empty_mysql_query(&*error) => {}
                result => {
                    result?;
                }
            },
            Self::Sqlite { connection, .. } => {
                connection.execute(sqlx::raw_sql(AssertSqlSafe(sql))).await?;
            }
            Self::DuckDb(session) => {
                let sql = sql.to_string();
                session.run(move |connection| Ok(connection.execute_batch(&sql)?)).await?;
            }
        }
        Ok(())
    }

    /// Sends the rows that follow a `COPY ... FROM stdin` statement.
    async fn copy<R: BufRead>(&mut self, sql: &str, reader: &mut SqlReader<R>) -> Result<()> {
        const CHUNK: usize = 64 * 1024;
        let Self::Postgres(connection) = self else {
            bail!("COPY is only available for PostgreSQL");
        };
        let mut copy = match connection.copy_in_raw(sql).await {
            Ok(copy) => copy,
            Err(error) => {
                // The rows still have to be read, or they would be taken for statements.
                while reader.copy_row()?.is_some() {}
                return Err(error.into());
            }
        };
        let mut chunk = Vec::with_capacity(CHUNK);
        loop {
            let done = match reader.copy_row() {
                Ok(Some(row)) => {
                    chunk.extend_from_slice(row);
                    false
                }
                Ok(None) => true,
                Err(error) => {
                    copy.abort(error.to_string()).await.ok();
                    return Err(error);
                }
            };
            if done || chunk.len() >= CHUNK {
                if let Err(error) = copy.send(std::mem::take(&mut chunk)).await {
                    while !done && reader.copy_row()?.is_some() {}
                    return Err(error.into());
                }
            }
            if done {
                copy.finish().await?;
                return Ok(());
            }
        }
    }

    /// Discards the dump's session settings, and any transaction it left open.
    async fn close(self) {
        match self {
            Self::Postgres(connection) => {
                connection.close().await.ok();
            }
            Self::MySql(connection) => {
                connection.close().await.ok();
            }
            Self::DuckDb(session) => drop(session),
            Self::Sqlite {
                mut connection,
                foreign_keys,
            } => {
                let restore = format!(
                    "PRAGMA foreign_keys = {foreign_keys}; PRAGMA writable_schema = OFF;"
                );
                connection.execute(sqlx::raw_sql("ROLLBACK")).await.ok();
                connection.execute(sqlx::raw_sql(AssertSqlSafe(restore.as_str()))).await.ok();
            }
        }
    }
}

/// MySQL rejects a comment-only statement, such as `/*!99999 ... */` on an older server.
fn is_empty_mysql_query(error: &(dyn sqlx::error::DatabaseError + 'static)) -> bool {
    error
        .try_downcast_ref::<sqlx::mysql::MySqlDatabaseError>()
        .is_some_and(|error| error.number() == 1065)
}

#[derive(PartialEq)]
enum TransactionControl {
    None,
    Begin,
    Commit,
    Rollback,
}

fn transaction_control(words: &[String]) -> TransactionControl {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["begin", ..] | ["start", "transaction", ..] => TransactionControl::Begin,
        ["commit", "prepared", ..] => TransactionControl::None,
        ["commit" | "end", ..] => TransactionControl::Commit,
        ["rollback", "to" | "prepared", ..]
        | ["rollback", "work" | "transaction", "to", ..] => TransactionControl::None,
        ["rollback" | "abort", ..] => TransactionControl::Rollback,
        _ => TransactionControl::None,
    }
}

fn plural(count: u64, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

pub async fn import_sql_file(
    emit: &(dyn Fn(ImportProgress) + Send + Sync),
    manager: &ConnectionManager,
    connection_id: &Uuid,
    import_id: &str,
    options: &SqlImportOptions,
) -> Result<()> {
    let dialect = Dialect::of(manager, connection_id).await?;
    if options.execute_in_transaction && dialect == Dialect::MySql {
        bail!("MySQL commits schema changes immediately, so an import cannot be one transaction.");
    }
    let file = File::open(&options.file_path)?;
    let size = file.metadata()?.len();
    let mut reader = SqlReader::new(BufReader::with_capacity(256 * 1024, file), dialect);
    let report = |executed: u64, percentage: f32, status: &str| {
        emit(ImportProgress {
            import_id: import_id.to_string(),
            rows_processed: executed,
            total_rows: (status == "complete").then_some(executed),
            percentage: Some(percentage),
            status: status.to_string(),
            error: None,
        })
    };

    let mut session = Session::open(manager, connection_id, dialect).await?;
    let result = run_statements(&mut session, &mut reader, dialect, options, &|executed, bytes| {
        report(executed, (bytes as f32 / size.max(1) as f32 * 100.0).min(99.0), "processing")
    })
    .await;
    session.close().await;
    report(result?, 100.0, "complete");
    Ok(())
}

async fn run_statements<R: BufRead>(
    session: &mut Session,
    reader: &mut SqlReader<R>,
    dialect: Dialect,
    options: &SqlImportOptions,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<u64> {
    let transaction = options.execute_in_transaction;
    let mut started = false;
    let mut file_transaction_open = false;
    let mut executed = 0u64;
    let mut failed = 0u64;
    let mut first_error = None;
    let mut last_report = Instant::now();

    let stopped = |error: anyhow::Error, executed: u64| {
        if transaction {
            anyhow!("{error} Nothing was saved.")
        } else if executed == 0 {
            anyhow!("{error} No statements were applied.")
        } else {
            let verb = if executed == 1 { "was" } else { "were" };
            anyhow!("{error} {} {verb} already applied.", plural(executed, "earlier statement"))
        }
    };

    loop {
        let statement = match reader.next_statement() {
            Ok(Some(statement)) => statement,
            Ok(None) => break,
            Err(error) => return Err(stopped(error, executed)),
        };
        let control = transaction_control(&statement.words);
        if transaction {
            match control {
                // The whole import is already one transaction.
                TransactionControl::Begin | TransactionControl::Commit => continue,
                TransactionControl::Rollback => {
                    let error = anyhow!(
                        "Line {}: the file contains ROLLBACK, so it cannot run as a single transaction. Turn that option off to import it.",
                        statement.line
                    );
                    return Err(stopped(error, executed));
                }
                TransactionControl::None => {}
            }
            // SQLite ignores PRAGMA foreign_keys inside a transaction, and dumps start with it.
            let pragma = dialect == Dialect::Sqlite
                && statement.words.first().is_some_and(|word| word == "pragma");
            if !started && !pragma {
                session.execute("BEGIN").await?;
                started = true;
            }
        }

        match run_statement(session, reader, &statement).await {
            Ok(()) => {
                executed += 1;
                match control {
                    TransactionControl::Begin => file_transaction_open = true,
                    TransactionControl::Commit | TransactionControl::Rollback => {
                        file_transaction_open = false
                    }
                    TransactionControl::None => {}
                }
            }
            Err(error) => {
                let error = anyhow!("Line {}: {error}.", statement.line);
                if transaction || options.stop_on_error {
                    return Err(stopped(error, executed));
                }
                failed += 1;
                first_error.get_or_insert(error);
            }
        }
        if last_report.elapsed() >= Duration::from_millis(100) {
            progress(executed, reader.bytes_read);
            last_report = Instant::now();
        }
    }

    if started {
        session
            .execute("COMMIT")
            .await
            .map_err(|error| stopped(anyhow!("The import could not be committed: {error}."), 0))?;
    }
    if let Some(error) = first_error {
        bail!(
            "{} failed and {} succeeded. First error: {error}",
            plural(failed, "statement"),
            executed
        );
    }
    if file_transaction_open && dialect != Dialect::MySql {
        bail!("The file starts a transaction but never commits it, so those changes were not saved.");
    }
    Ok(executed)
}

async fn run_statement<R: BufRead>(
    session: &mut Session,
    reader: &mut SqlReader<R>,
    statement: &Statement,
) -> Result<()> {
    if statement.copies_rows {
        session.copy(&statement.sql, reader).await
    } else {
        session.execute(&statement.sql).await
    }
}
