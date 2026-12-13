//! Values must survive display, editing, export and import without changing.
//! Server tests need the disposable smoke Compose stack and SQLMATE_SMOKE=1.
use serde_json::{json, Map, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::row_commit::{
    commit_row_changes, MutationKind, RowMutation, RowMutationBatch,
};
use sqlmate_db_lib::core::{ConnectionConfig, DatabaseType};
use uuid::Uuid;

const POSTGRES: (DatabaseType, u16) = (DatabaseType::Postgres, 15433);
const MARIADB: (DatabaseType, u16) = (DatabaseType::MySql, 13307);
const MYSQL: (DatabaseType, u16) = (DatabaseType::MySql, 13308);

struct Db {
    manager: ConnectionManager,
    id: Uuid,
    _dir: tempfile::TempDir,
}

impl Db {
    async fn server((db_type, port): (DatabaseType, u16)) -> Self {
        assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
        Self::open(json!({
            "db_type": db_type, "host": "127.0.0.1", "port": port,
            "username": "sqlmate_smoke", "database": "sqlmate_smoke"
        }))
        .await
    }

    async fn sqlite() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        std::fs::File::create(&path).unwrap();
        let mut db = Self::open(json!({ "db_type": "Sqlite", "database": path })).await;
        db._dir = dir;
        db
    }

    async fn open(mut config: Value) -> Self {
        let id = Uuid::new_v4();
        config.as_object_mut().unwrap().extend(
            json!({ "id": id, "name": "fidelity", "ssl_enabled": false, "ssh_enabled": false,
                "safety_mode": "Silent" })
            .as_object()
            .unwrap()
            .clone(),
        );
        let config: ConnectionConfig = serde_json::from_value(config).unwrap();
        let manager = ConnectionManager::new();
        manager
            .connect(config, Some("sqlmate-smoke-only".into()))
            .await
            .unwrap();
        Self {
            manager,
            id,
            _dir: tempfile::tempdir().unwrap(),
        }
    }

    async fn run(&self, sql: &str) -> Vec<Vec<Value>> {
        QueryEngine::execute_query(&self.manager, &self.id, sql, None, None)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"))
            .rows
    }

    /// Rows as the grid loads them, after JavaScript has parsed the numbers.
    async fn grid(&self, table: &str, key: &str) -> (Vec<String>, Vec<Vec<Value>>) {
        let page = QueryEngine::get_table_data(
            &self.manager, &self.id, table, 100, 0, vec![], None, None, vec![key.into()], None,
        )
        .await
        .unwrap();
        let rows = page
            .rows
            .into_iter()
            .map(|row| row.into_iter().map(through_javascript).collect())
            .collect();
        (page.columns, rows)
    }

    async fn update(
        &self,
        table: &str,
        columns: &[String],
        row: &[Value],
        column: &str,
        value: Value,
    ) -> anyhow::Result<u64> {
        commit_row_changes(
            &self.manager,
            &self.id,
            RowMutationBatch {
                table_name: table.into(),
                primary_key_columns: vec!["id".into()],
                changes: vec![RowMutation {
                    kind: MutationKind::Update,
                    original: Some(columns.iter().cloned().zip(row.iter().cloned()).collect()),
                    values: Some(Map::from_iter([(column.to_string(), value)])),
                }],
            },
        )
        .await
    }
}

/// JavaScript has only doubles, so integers beyond 2^53 lose their last digits.
fn through_javascript(value: Value) -> Value {
    match value.as_f64() {
        Some(number) if value.is_i64() || value.is_u64() => {
            serde_json::from_str(&format!("{number:.0}")).unwrap()
        }
        _ => value,
    }
}

fn name(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

async fn large_keys_edit_only_their_own_row(db: Db) {
    let table = name("big_keys");
    db.run(&format!(
        "CREATE TABLE {table} (id BIGINT PRIMARY KEY, label VARCHAR(50), ref BIGINT)"
    ))
    .await;
    db.run(&format!(
        "INSERT INTO {table} VALUES (9007199254740992, 'same', 1), (9007199254740993, 'same', 1)"
    ))
    .await;
    let (columns, rows) = db.grid(&table, "id").await;
    db.update(&table, &columns, &rows[1], "label", json!("edited"))
        .await
        .unwrap();
    db.update(&table, &columns, &rows[0], "ref", json!("9223372036854775807"))
        .await
        .unwrap();
    let text = if db.manager.get_mysql_pools().await.contains_key(&db.id) {
        "CHAR"
    } else {
        "TEXT"
    };
    let stored = db
        .run(&format!(
            "SELECT CAST(id AS {text}), label, CAST(ref AS {text}) FROM {table} ORDER BY id"
        ))
        .await;
    assert_eq!(
        stored,
        [
            [json!("9007199254740992"), json!("same"), json!("9223372036854775807")],
            [json!("9007199254740993"), json!("edited"), json!("1")],
        ]
    );
}

#[tokio::test]
async fn sqlite_large_keys_edit_only_their_own_row() {
    large_keys_edit_only_their_own_row(Db::sqlite().await).await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn postgres_large_keys_edit_only_their_own_row() {
    large_keys_edit_only_their_own_row(Db::server(POSTGRES).await).await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn mysql_large_keys_edit_only_their_own_row() {
    large_keys_edit_only_their_own_row(Db::server(MYSQL).await).await;
    large_keys_edit_only_their_own_row(Db::server(MARIADB).await).await;
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn mysql_unsigned_keys_above_the_signed_range_can_be_edited() {
    for server in [MYSQL, MARIADB] {
        let db = Db::server(server).await;
        let table = name("unsigned_keys");
        db.run(&format!(
            "CREATE TABLE {table} (id BIGINT UNSIGNED PRIMARY KEY, label VARCHAR(50))"
        ))
        .await;
        db.run(&format!(
            "INSERT INTO {table} VALUES (18446744073709551614, 'same'), (18446744073709551615, 'same')"
        ))
        .await;
        let (columns, rows) = db.grid(&table, "id").await;
        db.update(&table, &columns, &rows[0], "label", json!("edited"))
            .await
            .unwrap();
        let labels = db.run(&format!("SELECT label FROM {table} ORDER BY id")).await;
        assert_eq!(labels, [[json!("edited")], [json!("same")]]);
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn mysql_large_decimal_keys_edit_only_their_own_row() {
    for server in [MYSQL, MARIADB] {
        let db = Db::server(server).await;
        let table = name("decimal_keys");
        db.run(&format!(
            "CREATE TABLE {table} (id DECIMAL(20,0) PRIMARY KEY, label VARCHAR(50))"
        ))
        .await;
        db.run(&format!(
            "INSERT INTO {table} VALUES (90071992547409920, 'same'), (90071992547409921, 'same')"
        ))
        .await;
        let (columns, rows) = db.grid(&table, "id").await;
        db.update(&table, &columns, &rows[1], "label", json!("edited"))
            .await
            .unwrap();
        let labels = db.run(&format!("SELECT label FROM {table} ORDER BY id")).await;
        assert_eq!(labels, [[json!("same")], [json!("edited")]]);
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn mysql_values_are_shown_not_blanked() {
    for server in [MYSQL, MARIADB] {
        let db = Db::server(server).await;
        let table = name("shown");
        db.run(&format!(
            "CREATE TABLE {table} (id INT PRIMARY KEY, f FLOAT, d DOUBLE, j JSON, dt DATETIME(6), u BIGINT UNSIGNED, n DECIMAL(40,2), t TINYINT(1), b BIT(3), z DATETIME)"
        ))
        .await;
        db.run(&format!(
            "INSERT INTO {table} VALUES (1, 0.1, 0.25, '{{\"a\": 1}}', '2026-01-02 03:04:05.000006', 18446744073709551615, 12345678901234567890123456789012345678.25, 2, 5, NULL)"
        ))
        .await;
        let read_only = QueryEngine::execute_read_only_query(
            &db.manager, &db.id, &format!("SELECT * FROM {table}"), None, None,
        )
        .await
        .unwrap()
        .rows;
        for rows in [db.grid(&table, "id").await.1, read_only] {
            let row = &rows[0];
            assert_eq!(row[1], json!(0.1));
            assert_eq!(row[2], json!(0.25));
            assert_eq!(row[3].as_str().unwrap().replace(' ', ""), r#"{"a":1}"#);
            assert!(row[4].as_str().unwrap().contains("03:04:05.000006"), "{}", row[4]);
            assert_eq!(row[5], json!("18446744073709551615"));
            assert_eq!(row[6], json!("12345678901234567890123456789012345678.25"));
            assert_eq!(row[7], json!(2));
            assert_eq!(row[8], json!(5));
            assert_eq!(row[9], Value::Null);
        }
    }
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn postgres_unsupported_values_are_never_shown_as_null() {
    let db = Db::server(POSTGRES).await;
    let table = name("shown");
    db.run(&format!(
        "CREATE TABLE {table} (id int PRIMARY KEY, r real, b bit(3), n numeric, nan numeric, inf float8, ts timestamp, tz timestamptz, inf_ts timestamp, inf_d date)"
    ))
    .await;
    db.run(&format!(
        "INSERT INTO {table} VALUES (1, 0.1, '101', 123456789012345678901234567890123456789012.5, 'NaN', 'Infinity', '2026-01-02 03:04:05.000006', '2026-01-02 03:04:05.000006+00', 'infinity', '-infinity')"
    ))
    .await;
    let row = db.grid(&table, "id").await.1.remove(0);
    assert_eq!(row[1], json!(0.1));
    assert_eq!(row[2], json!("101"));
    assert_eq!(row[3], json!("123456789012345678901234567890123456789012.5"));
    assert_eq!(row[4], json!("NaN"));
    assert_eq!(row[5], json!("Infinity"));
    for (index, value) in row.iter().enumerate() {
        assert!(!value.is_null(), "column {index} is not NULL in the database");
    }
    assert!(row[6].as_str().unwrap().contains("05.000006"));
    assert!(row[7].as_str().unwrap().contains("05.000006"));
    assert_eq!(row[8], json!("infinity"));
    assert_eq!(row[9], json!("-infinity"));
}
