//! SQL files must import exactly as their database's own client would import them.
//! Fixtures are unmodified output of pg_dump, mysqldump, mariadb-dump and sqlite3 .dump.
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::importer::sql_importer::{import_sql_file, SqlImportOptions};
use std::path::PathBuf;
use uuid::Uuid;

struct Db {
    manager: ConnectionManager,
    id: Uuid,
    dir: tempfile::TempDir,
}

impl Db {
    async fn open(mut config: Value, password: &str) -> Self {
        let id = Uuid::new_v4();
        config.as_object_mut().unwrap().extend(
            json!({ "id": id, "name": "import", "ssl_enabled": false, "ssh_enabled": false,
                "safety_mode": "Silent" })
            .as_object()
            .unwrap()
            .clone(),
        );
        let manager = ConnectionManager::new();
        manager
            .connect(serde_json::from_value(config).unwrap(), Some(password.into()))
            .await
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        Self { manager, id, dir }
    }

    async fn postgres() -> Self {
        assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
        let config = json!({ "db_type": "Postgres", "host": "127.0.0.1", "port": 15433,
            "username": "sqlmate_smoke", "database": "sqlmate_smoke" });
        Self::open(config, "sqlmate-smoke-only").await
    }

    /// Dumped triggers name root as their definer, so root has to import them.
    async fn mysql(port: u16) -> Self {
        assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
        let config = json!({ "db_type": "MySql", "host": "127.0.0.1", "port": port,
            "username": "root", "database": "sqlmate_smoke" });
        Self::open(config, "disposable-root-only").await
    }

    async fn sqlite() -> Self {
        Self::open(json!({ "db_type": "Sqlite", "database": ":memory:" }), "").await
    }

    async fn run(&self, sql: &str) -> Vec<Vec<Value>> {
        QueryEngine::execute_query(&self.manager, &self.id, sql, None, None)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"))
            .rows
    }

    async fn import_path(&self, path: PathBuf, transaction: bool, stop: bool) -> anyhow::Result<()> {
        let options: SqlImportOptions = serde_json::from_value(json!({
            "file_path": path, "execute_in_transaction": transaction, "stop_on_error": stop
        }))?;
        import_sql_file(&|_| {}, &self.manager, &self.id, "test", &options).await
    }

    async fn import_fixture(&self, name: &str, transaction: bool) -> anyhow::Result<()> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name);
        self.import_path(path, transaction, true).await
    }

    async fn import(&self, sql: &str, transaction: bool, stop: bool) -> anyhow::Result<()> {
        let path = self.dir.path().join("import.sql");
        std::fs::write(&path, sql)?;
        self.import_path(path, transaction, stop).await
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn pg_dump_files_import_without_running_their_data() {
    let db = Db::postgres().await;
    db.run("DROP SCHEMA IF EXISTS dump_fixture CASCADE").await;
    db.run("CREATE TABLE IF NOT EXISTS public.dump_victim (id int)").await;
    db.import_fixture("pg_dump.sql", true).await.unwrap();

    assert_eq!(
        db.run("SELECT body FROM dump_fixture.notes ORDER BY id").await,
        [
            [json!("it's fine; DROP TABLE public.dump_victim; --")],
            [json!("line one\n-- line two\n\\.\nC:\\new\ttab")],
            [Value::Null],
            [json!("$$ ; $$")],
        ]
    );
    assert_eq!(db.run("SELECT dump_fixture.two(2)").await, [[json!(2)]]);
    db.run("UPDATE dump_fixture.notes SET body = 'x' WHERE id = 3").await;
    assert_eq!(
        db.run("SELECT body FROM dump_fixture.notes WHERE id = 3").await,
        [[json!("x;")]]
    );
    assert_eq!(db.run("SELECT count(*) FROM public.dump_victim").await, [[json!(0)]]);
    // pg_dump clears search_path. That must not reach the app's other queries.
    for _ in 0..6 {
        assert_eq!(db.run("SELECT current_schema()::text").await, [[json!("public")]]);
    }
    db.run("DROP SCHEMA dump_fixture CASCADE").await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn mysqldump_files_import_without_running_their_data() {
    for (port, fixture) in [(13308, "mysqldump.sql"), (13307, "mariadb-dump.sql")] {
        let db = Db::mysql(port).await;
        db.run("DROP TABLE IF EXISTS dump_notes").await;
        db.run("CREATE TABLE IF NOT EXISTS dump_victim (id INT)").await;
        db.import_fixture(fixture, false).await.unwrap();

        assert_eq!(
            db.run("SELECT body, HEX(raw) FROM dump_notes ORDER BY id").await,
            [
                [json!("it's fine; DROP TABLE dump_victim; -- "), json!("00FF27")],
                [json!("line one\n-- line two\n/* ; */\nC:\\new\ttab\\"), Value::Null],
                [Value::Null, Value::Null],
                [json!("\"`; DROP TABLE dump_victim; `\""), json!("")],
            ],
            "{fixture}"
        );
        db.run("UPDATE dump_notes SET body = 'x' WHERE id = 3").await;
        assert_eq!(
            db.run("SELECT body FROM dump_notes WHERE id = 3").await,
            [[json!("x;")]]
        );
        assert_eq!(db.run("SELECT COUNT(*) FROM dump_victim").await, [[json!(0)]]);
        for _ in 0..6 {
            assert_eq!(db.run("SELECT @@foreign_key_checks").await, [[json!(1)]]);
        }
        db.run("DROP TABLE dump_notes").await;
    }
}

#[tokio::test]
async fn sqlite_dump_files_import_without_running_their_data() {
    let db = Db::sqlite().await;
    db.run("CREATE TABLE dump_victim (id INTEGER)").await;
    db.import_fixture("sqlite_dump.sql", true).await.unwrap();
    assert_eq!(
        db.run("SELECT body FROM notes ORDER BY id").await,
        [
            [json!("it's fine; DROP TABLE dump_victim; --")],
            [json!("line one\n-- line two\nC:\\")],
            [Value::Null],
        ]
    );
    assert_eq!(
        db.run("SELECT name FROM sqlite_master WHERE type = 'trigger'").await,
        [[json!("notes_bump")]]
    );
    assert_eq!(db.run("SELECT count(*) FROM dump_victim").await, [[json!(0)]]);
    assert_eq!(db.run("PRAGMA foreign_keys").await, [[json!(1)]]);
}

const PARTLY_BROKEN: &str =
    "CREATE TABLE kept (id INTEGER);\nINSERT INTO kept VALUES (1);\nINSERT INTO missing VALUES (1);\nINSERT INTO kept VALUES (2);";

#[tokio::test]
async fn a_failed_transactional_import_saves_nothing() {
    let db = Db::sqlite().await;
    let error = db.import(PARTLY_BROKEN, true, true).await.unwrap_err().to_string();
    assert!(error.contains("Line 3"), "{error}");
    assert!(error.contains("Nothing was saved"), "{error}");
    let tables = db.run("SELECT count(*) FROM sqlite_master").await;
    assert_eq!(tables, [[json!(0)]]);
    // The connection is usable again.
    db.run("CREATE TABLE kept (id INTEGER)").await;
}

#[tokio::test]
async fn import_errors_say_what_was_already_applied() {
    let db = Db::sqlite().await;
    let error = db.import(PARTLY_BROKEN, false, true).await.unwrap_err().to_string();
    assert!(error.contains("Line 3"), "{error}");
    assert!(error.contains("2 earlier statements were already applied"), "{error}");
    assert_eq!(db.run("SELECT count(*) FROM kept").await, [[json!(1)]]);

    let db = Db::sqlite().await;
    let error = db.import(PARTLY_BROKEN, false, false).await.unwrap_err().to_string();
    assert!(error.contains("1 statement failed"), "{error}");
    assert_eq!(db.run("SELECT count(*) FROM kept").await, [[json!(2)]]);
}

#[tokio::test]
async fn an_unfinished_string_is_reported_and_never_executed() {
    let db = Db::sqlite().await;
    db.run("CREATE TABLE victim (id INTEGER)").await;
    let error = db
        .import("INSERT INTO victim VALUES ('open;\nDROP TABLE victim;\n", true, true)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("Line 1"), "{error}");
    assert_eq!(db.run("SELECT count(*) FROM victim").await, [[json!(0)]]);
}

#[tokio::test]
async fn a_transactional_import_refuses_a_file_that_rolls_back() {
    let db = Db::sqlite().await;
    let error = db
        .import("BEGIN; CREATE TABLE a (id INTEGER); ROLLBACK;", true, true)
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("ROLLBACK"), "{error}");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn rows_after_a_failed_copy_are_still_not_statements() {
    let db = Db::postgres().await;
    let victim = format!("copy_victim_{}", Uuid::new_v4().simple());
    let sql = format!(
        "CREATE TABLE {victim} (id int);\n\
         COPY missing_table FROM stdin;\n1; DROP TABLE {victim};\n\\.\n\
         COPY {victim} FROM stdin;\nnot a number; DROP TABLE {victim};\n\\.\n\
         COPY {victim} FROM stdin;\n7\n\\.\n"
    );
    let error = db.import(&sql, false, false).await.unwrap_err().to_string();
    assert!(error.contains("2 statements failed and 2 succeeded"), "{error}");
    assert!(error.contains("Line 2"), "{error}");
    assert_eq!(db.run(&format!("SELECT id FROM {victim}")).await, [[json!(7)]]);
}

/// Run with: cargo test --release --test sql_import -- --ignored large_import --nocapture
#[tokio::test]
#[ignore = "benchmark"]
async fn large_import_benchmark() {
    let db = Db::sqlite().await;
    let mut sql = String::from("CREATE TABLE big (id INTEGER PRIMARY KEY, body TEXT);\n");
    for id in 0..400_000 {
        sql.push_str(&format!("INSERT INTO big VALUES ({id}, 'it''s row {id}; {}');\n", "x".repeat(100)));
    }
    let start = std::time::Instant::now();
    db.import(&sql, true, true).await.unwrap();
    println!("{} MB in {:?}", sql.len() / 1_000_000, start.elapsed());
    assert_eq!(db.run("SELECT count(*) FROM big").await, [[json!(400_000)]]);
}
