//! Query tabs keep their own database session, and never wait for each other.
//! Server tests need the disposable smoke Compose stack and SQLMATE_SMOKE=1.
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::execution_policy::SafetyMode;
use sqlmate_db_lib::core::tab_session::{
    self, QueryEvent, QueryRun, SessionStatus, TransactionState,
};
use sqlmate_db_lib::core::{ConnectionConfig, DatabaseType};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const POSTGRES: (DatabaseType, u16) = (DatabaseType::Postgres, 15433);
const MARIADB: (DatabaseType, u16) = (DatabaseType::MySql, 13307);
const MYSQL: (DatabaseType, u16) = (DatabaseType::MySql, 13308);

async fn connect(manager: &ConnectionManager, mut config: Value) -> Uuid {
    let id = Uuid::new_v4();
    config.as_object_mut().unwrap().extend(
        json!({ "id": id, "name": "sessions", "ssl_enabled": false, "ssh_enabled": false,
            "safety_mode": "Silent" })
        .as_object()
        .unwrap()
        .clone(),
    );
    let config: ConnectionConfig = serde_json::from_value(config).unwrap();
    manager
        .connect(config, Some("sqlmate-smoke-only".into()))
        .await
        .unwrap();
    id
}

async fn server(manager: &ConnectionManager, (db_type, port): (DatabaseType, u16)) -> Uuid {
    assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
    connect(
        manager,
        json!({ "db_type": db_type, "host": "127.0.0.1", "port": port,
            "username": "sqlmate_smoke", "database": "sqlmate_smoke" }),
    )
    .await
}

async fn sqlite(manager: &ConnectionManager, dir: &tempfile::TempDir) -> Uuid {
    let path = dir.path().join(format!("{}.db", Uuid::new_v4().simple()));
    std::fs::File::create(&path).unwrap();
    connect(manager, json!({ "db_type": "Sqlite", "database": path })).await
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_slow_query_does_not_hold_up_other_connections() {
    let manager = Arc::new(ConnectionManager::new());
    let dir = tempfile::tempdir().unwrap();
    for (slow_server, slow_sql) in [(POSTGRES, "SELECT pg_sleep(2)"), (MYSQL, "SELECT SLEEP(2)")] {
        let slow = server(&manager, slow_server).await;
        let fast = sqlite(&manager, &dir).await;
        let running = {
            let manager = manager.clone();
            tokio::spawn(async move {
                QueryEngine::execute_query(&manager, &slow, slow_sql, None, None).await
            })
        };
        tokio::time::sleep(Duration::from_millis(300)).await;
        let start = Instant::now();
        QueryEngine::execute_query(&manager, &fast, "SELECT 1", None, None)
            .await
            .unwrap();
        QueryEngine::get_tables(&manager, &slow).await.unwrap();
        assert!(!running.is_finished());
        assert!(start.elapsed() < Duration::from_millis(700), "{slow_sql}: waited {:?}", start.elapsed());
        running.await.unwrap().unwrap();
    }
}

/// What one press of Run shows the user.
#[derive(Default, Debug)]
struct Ran {
    rows: Vec<Vec<Value>>,
    columns: Vec<String>,
    completed: bool,
    session: Option<SessionStatus>,
    error: Option<String>,
}

impl Ran {
    fn state(&self) -> TransactionState {
        self.session.as_ref().expect("no session status").state
    }
    fn notice(&self) -> &str {
        self.session.as_ref().and_then(|s| s.notice.as_deref()).unwrap_or("")
    }
}

struct Tab<'a> {
    manager: &'a ConnectionManager,
    connection: Uuid,
    id: Uuid,
}

impl<'a> Tab<'a> {
    fn new(manager: &'a ConnectionManager, connection: Uuid) -> Self {
        Self { manager, connection, id: Uuid::new_v4() }
    }

    async fn run_with(&self, sql: &str, read_only: bool, token: CancellationToken) -> Ran {
        let ran = Mutex::new(Ran::default());
        let run = QueryRun {
            connection_id: self.connection,
            session_id: self.id,
            query_id: Uuid::new_v4(),
            sql,
            parameters: None,
            read_only,
        };
        let result = QueryEngine::execute_query_streaming(self.manager, &run, &token, &|event| {
            let mut ran = ran.lock().unwrap();
            match event {
                QueryEvent::Metadata(metadata) => ran.columns = metadata.columns,
                QueryEvent::Batch(batch) => ran.rows.extend(batch.rows),
                QueryEvent::Complete(_) => ran.completed = true,
                QueryEvent::Session(status) => ran.session = Some(status),
            }
            Ok(())
        })
        .await;
        let mut ran = ran.into_inner().unwrap();
        ran.error = result.err().map(|error| error.to_string());
        ran
    }

    async fn run(&self, sql: &str) -> Ran {
        self.run_with(sql, false, CancellationToken::new()).await
    }

    async fn ok(&self, sql: &str) -> Ran {
        let ran = self.run(sql).await;
        assert_eq!(ran.error, None, "{sql}");
        assert!(ran.completed, "{sql}");
        ran
    }

    async fn value(&self, table: &str) -> Value {
        self.ok(&format!("SELECT v FROM {table}")).await.rows[0][0].clone()
    }
}

fn name() -> String {
    format!("s_{}", Uuid::new_v4().simple())
}

/// Every engine that has transactions, with one table holding one row.
async fn engines(manager: &ConnectionManager, dir: &tempfile::TempDir) -> Vec<(&'static str, Uuid, String)> {
    let mut all = vec![
        ("postgres", server(manager, POSTGRES).await),
        ("mysql", server(manager, MYSQL).await),
        ("mariadb", server(manager, MARIADB).await),
        ("sqlite", sqlite(manager, dir).await),
        ("memory", connect(manager, json!({ "db_type": "Sqlite", "database": ":memory:" })).await),
    ];
    let mut engines = Vec::new();
    for (engine, id) in all.drain(..) {
        let table = name();
        let tab = Tab::new(manager, id);
        tab.ok(&format!("CREATE TABLE {table} (id INTEGER PRIMARY KEY, v INTEGER)")).await;
        tab.ok(&format!("INSERT INTO {table} VALUES (1, 1)")).await;
        engines.push((engine, id, table));
    }
    engines
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn rollback_sent_on_its_own_restores_the_value() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    for (engine, id, table) in engines(&manager, &dir).await {
        let tab = Tab::new(&manager, id);
        assert_eq!(tab.ok("SELECT 1").await.state(), TransactionState::Idle, "{engine}");
        assert_eq!(tab.ok("BEGIN").await.state(), TransactionState::Open, "{engine}");
        let update = tab.ok(&format!("UPDATE {table} SET v = 2")).await;
        assert_eq!(update.state(), TransactionState::Open, "{engine}");
        assert_eq!(tab.value(&table).await, json!(2), "{engine}: the tab sees its own change");
        assert_eq!(tab.ok("ROLLBACK").await.state(), TransactionState::Idle, "{engine}");
        assert_eq!(tab.value(&table).await, json!(1), "{engine}");

        tab.ok("BEGIN").await;
        tab.ok(&format!("UPDATE {table} SET v = 3")).await;
        assert_eq!(tab.ok("COMMIT").await.state(), TransactionState::Idle, "{engine}");
        assert_eq!(Tab::new(&manager, id).value(&table).await, json!(3), "{engine}");
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn another_tab_does_not_see_or_end_an_open_transaction() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    for (engine, id, table) in engines(&manager, &dir).await {
        if engine == "memory" {
            continue; // An in-memory database has a single connection.
        }
        let (writer, other) = (Tab::new(&manager, id), Tab::new(&manager, id));
        writer.ok("BEGIN").await;
        writer.ok(&format!("UPDATE {table} SET v = 9")).await;
        assert_eq!(other.value(&table).await, json!(1), "{engine}");
        other.run("ROLLBACK").await;
        assert_eq!(writer.value(&table).await, json!(9), "{engine}");
        // The grid and sidebar use the pool, and must not be blocked by the tab.
        QueryEngine::get_tables(&manager, &id).await.unwrap();

        // Closing the tab gives up the transaction, and its locks.
        manager.close_tab_session(&id, &writer.id).await;
        other.ok(&format!("UPDATE {table} SET v = 5")).await;
        assert_eq!(other.value(&table).await, json!(5), "{engine}");
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn buttons_commit_and_roll_back() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    for (engine, id, table) in engines(&manager, &dir).await {
        let tab = Tab::new(&manager, id);
        for (commit, expected) in [(false, 1), (true, 2)] {
            tab.ok("BEGIN").await;
            tab.ok(&format!("UPDATE {table} SET v = 2")).await;
            assert_eq!(manager.open_transactions(&id).await, [tab.id], "{engine}");
            let status = tab_session::finish(&manager, &id, &tab.id, commit).await;
            assert_eq!(status.error, None, "{engine}");
            assert_eq!(status.session.state, TransactionState::Idle, "{engine}");
            assert_eq!(tab.value(&table).await, json!(expected), "{engine}");
        }
        let status = tab_session::finish(&manager, &id, &tab.id, true).await;
        assert!(status.error.unwrap().contains("no open transaction"), "{engine}");
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_failed_postgres_transaction_is_reported_and_cannot_be_committed() {
    let manager = ConnectionManager::new();
    let id = server(&manager, POSTGRES).await;
    let tab = Tab::new(&manager, id);
    tab.ok("BEGIN").await;
    let failed = tab.run("SELECT * FROM missing_table").await;
    assert!(failed.error.is_some());
    assert_eq!(failed.state(), TransactionState::Failed);
    let commit = tab_session::finish(&manager, &id, &tab.id, true).await;
    assert!(commit.error.unwrap().contains("Roll back"));
    let rollback = tab_session::finish(&manager, &id, &tab.id, false).await;
    assert_eq!(rollback.session.state, TransactionState::Idle);
    tab.ok("SELECT 1").await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn other_ways_to_open_and_close_a_transaction_are_noticed() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    for (engine, id, table) in engines(&manager, &dir).await {
        let tab = Tab::new(&manager, id);
        let script = format!("BEGIN; UPDATE {table} SET v = 4");
        assert_eq!(tab.ok(&script).await.state(), TransactionState::Open, "{engine}");
        assert_eq!(tab.ok("ROLLBACK").await.state(), TransactionState::Idle, "{engine}");
        assert_eq!(tab.ok("-- note\nBEGIN").await.state(), TransactionState::Open, "{engine}");
        assert_eq!(tab.ok("ROLLBACK;").await.state(), TransactionState::Idle, "{engine}");
        if engine.starts_with('m') && engine != "memory" {
            tab.ok("START TRANSACTION").await;
            let ddl = tab.ok(&format!("CREATE TABLE {} (id INT)", name())).await;
            assert_eq!(ddl.state(), TransactionState::Idle, "{engine}: DDL commits");
            assert_eq!(tab.ok("SET autocommit = 0").await.state(), TransactionState::Open, "{engine}");
            assert_eq!(tab.ok("SET autocommit = 1").await.state(), TransactionState::Idle, "{engine}");
        }
        assert_eq!(tab.value(&table).await, json!(1), "{engine}");
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn session_settings_and_temporary_tables_last_for_the_tab() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    for (engine, id, _) in engines(&manager, &dir).await {
        let tab = Tab::new(&manager, id);
        let temporary = name();
        tab.ok(&format!("CREATE TEMPORARY TABLE {temporary} (v INTEGER)")).await;
        tab.ok(&format!("INSERT INTO {temporary} VALUES (7)")).await;
        assert_eq!(tab.value(&temporary).await, json!(7), "{engine}");
        let empty = tab.ok(&format!("SELECT v AS name FROM {temporary} WHERE v = 0")).await;
        assert_eq!(empty.columns, ["name"], "{engine}");
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_lost_connection_never_hides_a_lost_transaction() {
    let manager = ConnectionManager::new();
    for (engine, kill) in [
        (POSTGRES, "SELECT pg_terminate_backend({})"),
        (MYSQL, "KILL {}"),
        (MARIADB, "KILL {}"),
    ] {
        let own_id = if matches!(engine.0, DatabaseType::Postgres) {
            "SELECT pg_backend_pid()"
        } else {
            "SELECT CONNECTION_ID()"
        };
        let id = server(&manager, engine).await;
        let (tab, admin) = (Tab::new(&manager, id), Tab::new(&manager, id));

        let backend = tab.ok(own_id).await.rows[0][0].to_string();
        tab.ok("BEGIN").await;
        admin.ok(&kill.replace("{}", &backend)).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let lost = tab.run("SELECT 1").await;
        assert!(lost.error.as_deref().unwrap().contains("transaction"), "{:?}", lost.error);
        assert_eq!(lost.state(), TransactionState::Idle);

        // Without a transaction the tab reconnects, and says that it did.
        let backend = tab.ok(own_id).await.rows[0][0].to_string();
        admin.ok(&kill.replace("{}", &backend)).await;
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(tab.ok("SELECT 1").await.notice().contains("new connection"));
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_cancelled_query_leaves_the_tab_usable_and_its_state_correct() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    for (engine, id, table) in engines(&manager, &dir).await {
        if engine == "memory" {
            continue;
        }
        let (slow, expected) = match engine {
            "postgres" => ("SELECT pg_sleep(20)", TransactionState::Failed),
            "sqlite" => (
                "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM c) SELECT count(*) FROM c",
                TransactionState::Open,
            ),
            _ => ("SELECT SLEEP(20)", TransactionState::Open),
        };
        let tab = Tab::new(&manager, id);
        tab.ok("BEGIN").await;
        tab.ok(&format!("UPDATE {table} SET v = 6")).await;
        let token = CancellationToken::new();
        let start = Instant::now();
        let (cancelled, ()) = tokio::join!(tab.run_with(slow, false, token.clone()), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            token.cancel();
        });
        assert!(start.elapsed() < Duration::from_secs(4), "{engine}: {:?}", start.elapsed());
        assert!(!cancelled.completed, "{engine}");
        assert_eq!(cancelled.state(), expected, "{engine}");
        tab.ok("ROLLBACK").await;
        assert_eq!(tab.value(&table).await, json!(1), "{engine}");
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn safe_mode_waits_for_the_transaction_to_end_and_then_blocks_writes() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    for (engine, id, table) in engines(&manager, &dir).await {
        let tab = Tab::new(&manager, id);
        tab.ok("BEGIN").await;
        let refused = manager.set_safety_mode(&id, SafetyMode::Safe).await;
        assert!(refused.unwrap_err().to_string().contains("transaction"), "{engine}");
        tab.ok("ROLLBACK").await;
        manager.set_safety_mode(&id, SafetyMode::Safe).await.unwrap();
        if engine == "memory" {
            continue; // Read-only SQL is not available for in-memory databases.
        }
        let write = tab
            .run_with(&format!("UPDATE {table} SET v = 8"), true, CancellationToken::new())
            .await;
        assert!(write.error.is_some(), "{engine}");
        let read = tab
            .run_with(&format!("SELECT v FROM {table}"), true, CancellationToken::new())
            .await;
        assert_eq!((read.error.clone(), read.rows[0][0].clone()), (None, json!(1)), "{engine}");
        assert_eq!(read.state(), TransactionState::Idle, "{engine}");
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn a_huge_safe_mode_result_stops_at_the_display_limit() {
    let manager = ConnectionManager::new();
    for engine in [POSTGRES, MYSQL, MARIADB] {
        let id = server(&manager, engine).await;
        let tab = Tab::new(&manager, id);
        let table = name();
        tab.ok(&format!("CREATE TABLE {table} (v INTEGER)")).await;
        let values = vec!["(1)"; 500].join(",");
        tab.ok(&format!("INSERT INTO {table} VALUES {values}")).await;
        // 125 million rows: far more than could be read before the time limit below.
        let sql = format!("SELECT a.v, repeat('x', 200) FROM {table} a, {table} b, {table} c");
        let start = Instant::now();
        let ran = tab.run_with(&sql, true, CancellationToken::new()).await;
        println!("stopped after {:?}", start.elapsed());
        assert_eq!((ran.error.clone(), ran.rows.len()), (None, 10_000));
        assert_eq!(ran.state(), TransactionState::Idle);
        tab.ok("SELECT 1").await;
        assert!(start.elapsed() < Duration::from_secs(5), "took {:?}", start.elapsed());
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn disconnecting_stops_a_running_query() {
    let manager = Arc::new(ConnectionManager::new());
    for (engine, slow) in [(POSTGRES, "SELECT pg_sleep(20)"), (MYSQL, "SELECT SLEEP(20)")] {
        let id = server(&manager, engine).await;
        let tab_id = Uuid::new_v4();
        let running = {
            let manager = manager.clone();
            tokio::spawn(async move {
                let _guard = manager.execution_guard(&id).await;
                let token = manager.query_token(&id).await;
                Tab { manager: &manager, connection: id, id: tab_id }.run_with(slow, false, token).await
            })
        };
        tokio::time::sleep(Duration::from_millis(400)).await;
        let start = Instant::now();
        manager.disconnect(&id).await.unwrap();
        assert!(start.elapsed() < Duration::from_secs(4), "waited {:?}", start.elapsed());
        assert!(!running.await.unwrap().completed);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_sqlite_file_is_opened_again() {
    let manager = ConnectionManager::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.db");
    std::fs::File::create(&path).unwrap();
    let id = connect(&manager, json!({ "db_type": "Sqlite", "database": path })).await;
    let tab = Tab::new(&manager, id);
    tab.ok("CREATE TABLE old (v INTEGER)").await;

    let replacement = dir.path().join("new.db");
    std::fs::File::create(&replacement).unwrap();
    let other = connect(&manager, json!({ "db_type": "Sqlite", "database": replacement })).await;
    Tab::new(&manager, other).ok("CREATE TABLE fresh (v INTEGER)").await;
    manager.disconnect(&other).await.unwrap();
    std::fs::rename(&replacement, &path).unwrap();

    let after = tab.ok("SELECT * FROM fresh").await;
    assert!(after.notice().contains("new connection"));
}
