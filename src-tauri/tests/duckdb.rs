//! DuckDB needs no server, so these tests always run.
use serde_json::{json, Map, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::execution_policy::SafetyMode;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::query_parameters::ParameterValue;
use sqlmate_db_lib::core::row_commit::{
    commit_row_changes, MutationKind, RowMutation, RowMutationBatch,
};
use sqlmate_db_lib::core::tab_session::{self, QueryEvent, QueryRun, TransactionState};
use sqlmate_db_lib::core::{ConnectionConfig, FilterConfig, SidebarItemType};
use sqlmate_db_lib::exporter::exporter::{export_tables, ExportOptions};
use sqlmate_db_lib::importer::csv_importer::{import_csv_file, preview_csv, CsvImportOptions};
use sqlmate_db_lib::importer::sql_importer::{import_sql_file, SqlImportOptions};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

struct Shop {
    manager: ConnectionManager,
    id: Uuid,
    dir: tempfile::TempDir,
}

const ITEMS: &str = "\"main\".\"items\"";
const SETUP: &str = "CREATE TABLE items (id INTEGER PRIMARY KEY, name VARCHAR, price DECIMAL(10, 2));
    INSERT INTO items VALUES (1, 'lamp', 12.50), (2, 'desk', 99.00), (3, 'chair', 45.25);";

fn config(id: Uuid, path: &Path, mode: SafetyMode) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": id, "name": "shop", "db_type": "DuckDb", "database": path, "ssl_enabled": false,
        "ssh_enabled": false, "safety_mode": mode, "environment": "local"
    }))
    .unwrap()
}

impl Shop {
    async fn open(sql: &str, mode: SafetyMode) -> Self {
        let dir = tempfile::tempdir().unwrap();
        duckdb::Connection::open(dir.path().join("shop.duckdb")).unwrap().execute_batch(sql).unwrap();
        let shop = Self { manager: ConnectionManager::new(), id: Uuid::new_v4(), dir };
        shop.manager.connect(config(shop.id, &shop.path(), mode), None).await.unwrap();
        shop
    }

    fn path(&self) -> PathBuf {
        self.dir.path().join("shop.duckdb")
    }

    fn file(&self, name: &str) -> String {
        self.dir.path().join(name).to_str().unwrap().to_string()
    }

    async fn rows(&self, sql: &str) -> Vec<Vec<Value>> {
        QueryEngine::execute_query(&self.manager, &self.id, sql, None, None).await.unwrap().rows
    }

    async fn run(&self, tab: Uuid, sql: &str) -> Ran {
        self.run_with(tab, sql, None, false, CancellationToken::new()).await
    }

    async fn run_with(
        &self, tab: Uuid, sql: &str, parameters: Option<&[ParameterValue]>, read_only: bool,
        token: CancellationToken,
    ) -> Ran {
        let ran = Mutex::new(Ran::default());
        let run = QueryRun {
            connection_id: self.id, session_id: tab, query_id: Uuid::new_v4(), sql, parameters, read_only,
        };
        let result = QueryEngine::execute_query_streaming(&self.manager, &run, &token, &|event| {
            let mut ran = ran.lock().unwrap();
            match event {
                QueryEvent::Metadata(metadata) => ran.columns = metadata.columns,
                QueryEvent::Batch(batch) => ran.rows.extend(batch.rows),
                QueryEvent::Complete(complete) => {
                    ran.affected = complete.affected_rows;
                    ran.truncated = complete.truncated;
                }
                QueryEvent::Session(status) => {
                    ran.state = status.state;
                    ran.notice = status.notice;
                }
            }
            Ok(())
        })
        .await;
        let mut ran = ran.into_inner().unwrap();
        ran.error = result.err().map(|error| error.to_string());
        ran
    }
}

#[derive(Default, Debug)]
struct Ran {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
    affected: u64,
    truncated: bool,
    state: TransactionState,
    notice: Option<String>,
    error: Option<String>,
}

fn filter(column: &str, operator: &str, value: &str) -> FilterConfig {
    FilterConfig {
        id: "1".into(), column: column.into(), operator: operator.into(), value: value.into(), enabled: true,
    }
}

#[tokio::test]
async fn a_tab_keeps_its_transaction_and_can_roll_it_back() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let (tab, other) = (Uuid::new_v4(), Uuid::new_v4());

    assert_eq!(shop.run(tab, "BEGIN").await.state, TransactionState::Open);
    let updated = shop.run(tab, "UPDATE items SET price = 0").await;
    assert_eq!((updated.affected, updated.state), (3, TransactionState::Open));
    assert!(updated.columns.is_empty());
    let count = "SELECT count(*) FROM items WHERE price = 0";
    assert_eq!(shop.run(tab, count).await.rows, [[json!(3)]]);
    assert_eq!(shop.run(other, count).await.rows, [[json!(0)]]);
    assert_eq!(shop.run(tab, "ROLLBACK").await.state, TransactionState::Idle);
    assert_eq!(shop.run(tab, count).await.rows, [[json!(0)]]);

    shop.run(tab, "BEGIN; DELETE FROM items WHERE id = 3").await;
    let finished = tab_session::finish(&shop.manager, &shop.id, &tab, true).await;
    assert_eq!((finished.session.state, finished.error), (TransactionState::Idle, None));
    assert_eq!(shop.rows("SELECT count(*) FROM items").await, [[json!(2)]]);
}

#[tokio::test]
async fn a_failed_transaction_is_reported_and_cannot_be_committed() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let tab = Uuid::new_v4();
    shop.run(tab, "BEGIN").await;
    shop.run(tab, "UPDATE items SET price = 0").await;
    let failed = shop.run(tab, "INSERT INTO items VALUES (1, 'again', 1)").await;
    assert!(failed.error.unwrap().contains("Duplicate key"));
    assert_eq!(failed.state, TransactionState::Failed);
    let finished = tab_session::finish(&shop.manager, &shop.id, &tab, true).await;
    assert!(finished.error.unwrap().contains("cannot be committed"));
    let finished = tab_session::finish(&shop.manager, &shop.id, &tab, false).await;
    assert_eq!((finished.session.state, finished.error), (TransactionState::Idle, None));
    assert_eq!(shop.rows("SELECT count(*) FROM items WHERE price = 0").await, [[json!(0)]]);
}

#[tokio::test]
async fn closing_the_tab_or_the_connection_rolls_back() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let tab = Uuid::new_v4();
    shop.run(tab, "BEGIN; DELETE FROM items").await;
    shop.manager.close_tab_session(&shop.id, &tab).await;
    assert_eq!(shop.rows("SELECT count(*) FROM items").await, [[json!(3)]]);
    shop.run(tab, "BEGIN; DELETE FROM items").await;
    shop.manager.disconnect(&shop.id).await.unwrap();
    // The file is free again for other programs, and for this one.
    let connection = duckdb::Connection::open(shop.path()).unwrap();
    let count: i64 = connection.query_row("SELECT count(*) FROM items", [], |row| row.get(0)).unwrap();
    assert_eq!(count, 3);
}

#[tokio::test]
async fn temporary_tables_and_settings_last_for_the_tab() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let tab = Uuid::new_v4();
    shop.run(tab, "CREATE TEMP TABLE picked AS SELECT id FROM items WHERE id > 1").await;
    assert_eq!(shop.run(tab, "SELECT count(*) FROM picked").await.rows, [[json!(2)]]);
    assert!(shop.run(Uuid::new_v4(), "SELECT * FROM picked").await.error.is_some());
}

#[tokio::test]
async fn every_kind_of_read_is_shown() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let tab = Uuid::new_v4();
    for (sql, columns, rows) in [
        ("SELECT id, name FROM items ORDER BY id DESC;", json!(["id", "name"]), 3),
        ("-- a note\nWITH cheap AS (SELECT * FROM items WHERE price < 50) SELECT * FROM cheap", json!(["id", "name", "price"]), 2),
        ("FROM items SELECT name", json!(["name"]), 3),
        ("SELECT 1 AS a, 2 AS a", json!(["a", "a"]), 1),
        ("SELECT a.id, b.id FROM items a JOIN items b USING (id)", json!(["id", "id"]), 3),
        ("SELECT * FROM items WHERE false", json!(["id", "name", "price"]), 0),
        ("SELECT 1 /* a /* nested */ comment */", json!(["1"]), 1),
        ("INSERT INTO items VALUES (4, 'rug', 5) RETURNING id, price", json!(["id", "price"]), 1),
        ("SELECT 1 AS first; SELECT 2 AS second; UPDATE items SET price = 5 WHERE id = 4", json!(["second"]), 1),
    ] {
        let ran = shop.run(tab, sql).await;
        assert_eq!(ran.error, None, "{sql}");
        assert_eq!(json!(ran.columns), columns, "{sql}");
        assert_eq!(ran.rows.len(), rows, "{sql}");
    }
    for sql in ["DESCRIBE items", "SUMMARIZE items", "SHOW TABLES", "EXPLAIN SELECT * FROM items", "PRAGMA table_info('items')", "VALUES (1), (2)"] {
        let ran = shop.run(tab, sql).await;
        assert_eq!(ran.error, None, "{sql}");
        assert!(!ran.rows.is_empty(), "{sql}");
    }
    let ordered = shop.run(tab, "SELECT id FROM items ORDER BY name").await;
    assert_eq!(json!(ordered.rows), json!([[3], [2], [1], [4]]));
    assert!(shop.run(tab, "SELECT missing FROM items").await.error.unwrap().contains("missing"));
    assert!(shop.run(tab, "SELEC 1").await.error.unwrap().contains("SELEC"));
}

#[tokio::test]
async fn values_are_exact_and_never_blank() {
    let shop = Shop::open("SELECT 1", SafetyMode::Silent).await;
    let ran = shop
        .run(
            Uuid::new_v4(),
            "SELECT 9007199254740993::BIGINT, 170141183460469231731687303715884105727::HUGEINT,
                0.1::FLOAT, 0.1::DOUBLE, 'nan'::DOUBLE, '-inf'::FLOAT, 1.10::DECIMAL(5, 2),
                DATE '2026-01-02', TIMESTAMP '2026-01-02 03:04:05.678901', TIME '01:02:03',
                INTERVAL 3 DAY, '\\x00\\xFF'::BLOB, [1, 2], {'a': 'b'}, MAP {'k': 1},
                'a'::ENUM('a', 'b'), '6f6b4c1e-2d5f-4a39-9f54-5b7d2f0f7a11'::UUID, NULL::INTEGER,
                '101'::BIT, 'infinity'::DATE, true, ['it''s', 'x, y']",
        )
        .await;
    assert_eq!(ran.error, None);
    assert_eq!(
        json!(ran.rows[0]),
        json!([
            "9007199254740993", "170141183460469231731687303715884105727", 0.1, 0.1, "NaN", "-Infinity", "1.10",
            "2026-01-02", "2026-01-02 03:04:05.678901", "01:02:03", "3 days", "0x00ff", "[1, 2]", "{'a': b}", "{k=1}",
            "a", "6f6b4c1e-2d5f-4a39-9f54-5b7d2f0f7a11", null, "101", "infinity", true, "['it\\'s', 'x, y']"
        ])
    );
}

#[tokio::test]
async fn large_results_stop_at_the_display_limit_and_keep_their_order() {
    let shop = Shop::open("SELECT 1", SafetyMode::Silent).await;
    let sql = "SELECT i FROM range(3000000) t(i) ORDER BY i DESC";
    for setup in ["SELECT 1", "SET preserve_insertion_order = false"] {
        let tab = Uuid::new_v4();
        shop.run(tab, setup).await;
        let ran = shop.run(tab, sql).await;
        assert!(ran.truncated);
        assert_eq!(ran.rows.len(), 10_000);
        assert_eq!(ran.rows[0], [json!(2_999_999)], "{setup}");
        assert_eq!(ran.rows[9_999], [json!(2_990_000)], "{setup}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_query_stops_and_leaves_the_tab_usable() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let tab = Uuid::new_v4();
    let token = CancellationToken::new();
    let start = Instant::now();
    let stop = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        token.cancel();
    };
    let slow = "SELECT count(*) FROM range(10000000) a(x), range(10000000) b(y) WHERE (x * y) % 7 = 3";
    let (ran, ()) = tokio::join!(shop.run_with(tab, slow, None, false, token.clone()), stop);
    assert_eq!(ran.error, None);
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
    assert_eq!(shop.run(tab, "SELECT 1").await.rows, [[json!(1)]]);
}

#[tokio::test]
async fn parameters_and_plans_cannot_change_data() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let tab = Uuid::new_v4();
    let values = [ParameterValue::Integer(1), ParameterValue::Text("desk".into())];
    let sql = "SELECT name, price FROM items WHERE id > ? AND name = ?";
    let ran = shop.run_with(tab, sql, Some(&values), true, CancellationToken::new()).await;
    assert_eq!(ran.error, None);
    assert_eq!(json!(ran.rows), json!([["desk", "99.00"]]));
    let sneaky = "WITH x AS (SELECT ?) DELETE FROM items";
    let ran = shop.run_with(tab, sneaky, Some(&values[..1]), true, CancellationToken::new()).await;
    assert!(ran.error.unwrap().to_lowercase().contains("read-only"));

    let plan = QueryEngine::explain_query(&shop.manager, &shop.id, "SELECT * FROM items WHERE id = 1").await.unwrap();
    assert_eq!(plan.database_type, "DuckDb");
    assert!(plan.plan.is_array() || plan.plan.is_object(), "{}", plan.plan);
    assert!(QueryEngine::explain_query(&shop.manager, &shop.id, "DELETE FROM items").await.is_err());
    assert_eq!(shop.rows("SELECT count(*) FROM items").await, [[json!(3)]]);
}

#[tokio::test]
async fn safe_mode_is_enforced_by_the_database() {
    let shop = Shop::open(SETUP, SafetyMode::Safe).await;
    let tab = Uuid::new_v4();
    std::fs::write(shop.file("secret.csv"), "a\n1\n").unwrap();
    let secret = shop.file("secret.csv");
    // `read_only` is off here, so only the database can refuse.
    for sql in [
        "DELETE FROM items".to_string(),
        "CREATE TABLE extra (id INTEGER)".to_string(),
        format!("SELECT * FROM read_csv('{secret}')"),
        format!("COPY items TO '{}'", shop.file("out.csv")),
        format!("ATTACH '{}'", shop.file("other.duckdb")),
        "SET enable_external_access = true".to_string(),
        "LOAD httpfs".to_string(),
    ] {
        assert!(shop.run(tab, &sql).await.error.is_some(), "{sql}");
    }
    assert!(QueryEngine::execute_read_only_query(&shop.manager, &shop.id, "DELETE FROM items", None, None).await.is_err());
    assert_eq!(shop.rows("SELECT count(*) FROM items").await, [[json!(3)]]);

    shop.manager.set_safety_mode(&shop.id, SafetyMode::Silent).await.unwrap();
    assert_eq!(shop.run(tab, "DELETE FROM items WHERE id = 1").await.affected, 1);
    assert_eq!(shop.run(tab, &format!("SELECT * FROM read_csv('{secret}')")).await.rows, [[json!(1)]]);

    shop.run(tab, "BEGIN; DELETE FROM items").await;
    assert!(shop.manager.set_safety_mode(&shop.id, SafetyMode::Safe).await.is_err());
    shop.run(tab, "ROLLBACK").await;
    shop.manager.set_safety_mode(&shop.id, SafetyMode::Safe).await.unwrap();
    assert!(shop.run(tab, "DELETE FROM items").await.error.is_some());
    assert_eq!(shop.rows("SELECT count(*) FROM items").await, [[json!(2)]]);
}

#[tokio::test]
async fn one_file_is_shared_by_several_connections() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let second = Uuid::new_v4();
    shop.manager.connect(config(second, &shop.path(), SafetyMode::Alert), None).await.unwrap();
    shop.run(Uuid::new_v4(), "DELETE FROM items WHERE id = 1").await;
    let count = "SELECT count(*) FROM items";
    let seen = QueryEngine::execute_query(&shop.manager, &second, count, None, None).await.unwrap();
    assert_eq!(seen.rows, [[json!(2)]]);

    let third = config(Uuid::new_v4(), &shop.path(), SafetyMode::Safe);
    let error = shop.manager.connect(third.clone(), None).await.unwrap_err().to_string();
    assert!(error.contains("different write protection"), "{error}");
    shop.manager.test_connection(third, None).await.unwrap();

    let error = shop.manager.set_safety_mode(&second, SafetyMode::Safe).await.unwrap_err().to_string();
    assert!(error.contains("different write protection"), "{error}");
    QueryEngine::execute_query(&shop.manager, &second, count, None, None).await.unwrap();

    shop.manager.disconnect(&shop.id).await.unwrap();
    shop.manager.set_safety_mode(&second, SafetyMode::Safe).await.unwrap();
    QueryEngine::execute_query(&shop.manager, &second, count, None, None).await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn opening_and_closing_at_the_same_time_is_safe() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let path = shop.path();
    let mut tasks = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let path = path.clone();
        tasks.spawn(async move {
            let manager = ConnectionManager::new();
            let id = Uuid::new_v4();
            for _ in 0..10 {
                manager.connect(config(id, &path, SafetyMode::Silent), None).await.unwrap();
                let sql = "UPDATE items SET name = name WHERE id = -1";
                QueryEngine::execute_query(&manager, &id, sql, None, None).await.unwrap();
                manager.disconnect(&id).await.unwrap();
            }
        });
    }
    shop.manager.disconnect(&shop.id).await.unwrap();
    while let Some(result) = tasks.join_next().await {
        result.unwrap();
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_file_is_refused() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let tab = Uuid::new_v4();
    shop.run(tab, "SELECT 1").await;
    std::fs::copy(shop.path(), shop.file("copy.duckdb")).unwrap();
    std::fs::rename(shop.file("copy.duckdb"), shop.path()).unwrap();
    assert!(shop.run(tab, "DELETE FROM items").await.error.unwrap().contains("replaced"));
    assert!(QueryEngine::get_tables(&shop.manager, &shop.id).await.is_err());
    shop.manager.connect(config(shop.id, &shop.path(), SafetyMode::Silent), None).await.unwrap();
    assert!(QueryEngine::get_tables(&shop.manager, &shop.id).await.is_ok());
}

#[tokio::test]
async fn the_sidebar_and_structure_describe_the_file() {
    let shop = Shop::open(
        "CREATE SCHEMA archive; CREATE TABLE archive.\"odd.\"\"name\" (id INTEGER);
         CREATE TABLE customers (region INTEGER, id INTEGER, email VARCHAR NOT NULL DEFAULT 'none' UNIQUE, PRIMARY KEY (region, id));
         CREATE TABLE orders (id INTEGER PRIMARY KEY, region INTEGER, customer INTEGER, total DOUBLE CHECK (total >= 0),
            FOREIGN KEY (region, customer) REFERENCES customers (region, id));
         CREATE INDEX by_total ON orders (total, region);
         CREATE VIEW big AS SELECT * FROM orders WHERE total > 100;
         COMMENT ON TABLE orders IS 'All orders';",
        SafetyMode::Silent,
    )
    .await;
    let (manager, id) = (&shop.manager, &shop.id);
    shop.run(Uuid::new_v4(), &format!("ATTACH '{}' AS other; CREATE TABLE other.hidden (id INTEGER)", shop.file("other.duckdb"))).await;
    let items: Vec<_> = QueryEngine::get_sidebar_items(manager, id).await.unwrap().into_iter()
        .map(|item| (item.schema.unwrap(), item.name, matches!(item.item_type, SidebarItemType::View)))
        .collect();
    let item = |schema: &str, name: &str, view| (schema.to_string(), name.to_string(), view);
    assert_eq!(items, [
        item("archive", "odd.\"name", false), item("main", "big", true),
        item("main", "customers", false), item("main", "orders", false),
    ]);

    let orders = QueryEngine::get_table_structure(manager, id, "\"main\".\"orders\"").await.unwrap();
    assert!(orders.columns[0].is_primary_key && !orders.columns[1].is_primary_key);
    assert_eq!(orders.foreign_keys.len(), 1);
    assert_eq!(orders.foreign_keys[0].source_columns, ["region", "customer"]);
    assert_eq!(orders.foreign_keys[0].target_table, "\"main\".\"customers\"");
    assert_eq!(orders.foreign_keys[0].target_columns, ["region", "id"]);
    assert_eq!(orders.indexes[0].name, "by_total");
    assert_eq!(orders.indexes[0].columns, ["total", "region"]);
    assert!(orders.constraints.iter().any(|constraint| constraint.constraint_type == "CHECK"));
    let customers = QueryEngine::get_table_structure(manager, id, "customers").await.unwrap();
    assert!(!customers.columns[2].is_nullable);
    assert_eq!(customers.columns[2].default_value.as_deref(), Some("'none'"));
    for table in ["\"archive\".\"odd.\"\"name\"", "\"main\".\"big\""] {
        assert!(!QueryEngine::get_table_structure(manager, id, table).await.unwrap().columns.is_empty());
        assert_eq!(QueryEngine::get_table_count(manager, id, table, vec![]).await.unwrap(), 0);
    }
    let metadata = QueryEngine::get_table_metadata(manager, id, "\"main\".\"orders\"").await.unwrap();
    assert_eq!(metadata.comment.as_deref(), Some("All orders"));
    assert_eq!(QueryEngine::get_sql_completion_columns(manager, id, "orders", None).await.unwrap().len(), 4);
    let ai = QueryEngine::get_ai_schema_tables(manager, id).await.unwrap();
    assert_eq!(ai.len(), 4);
    assert!(ai.iter().find(|table| table.name == "customers").unwrap().columns[1].is_primary_key);
}

#[tokio::test]
async fn the_grid_filters_sorts_and_pages() {
    let shop = Shop::open(SETUP, SafetyMode::Safe).await;
    let page = |filters: Vec<FilterConfig>, sort: Option<(&str, &str)>, limit, offset, seek| {
        let sort = sort.map(|(column, direction)| (column.to_string(), direction.to_string()));
        let (column, direction) = sort.unzip();
        QueryEngine::get_table_data(
            &shop.manager, &shop.id, ITEMS, limit, offset, filters, column, direction, vec!["id".into()], seek,
        )
    };
    let ids = |result: sqlmate_db_lib::core::QueryResult| {
        json!(result.rows.iter().map(|row| row[0].clone()).collect::<Vec<_>>())
    };
    for (filters, expected) in [
        (vec![filter("price", ">", "40")], json!([2, 3])),
        (vec![filter("price", "Contains", ".2")], json!([3])),
        (vec![filter("id", "IN", "1, 3")], json!([1, 3])),
        (vec![filter("name", "Starts With", "d")], json!([2])),
        (vec![filter("name", "=", "o'; DROP TABLE items; --")], json!([])),
        (vec![filter("name", "IS NOT NULL", ""), filter("price", "<=", "12.5")], json!([1])),
    ] {
        let count = QueryEngine::get_table_count(&shop.manager, &shop.id, ITEMS, filters.clone()).await.unwrap();
        let result = page(filters, None, 100, 0, None).await.unwrap();
        assert_eq!(count as usize, result.rows.len());
        assert_eq!(ids(result), expected);
    }
    assert_eq!(ids(page(vec![], Some(("price", "DESC")), 100, 0, None).await.unwrap()), json!([2, 3, 1]));
    let first = page(vec![], None, 2, 0, None).await.unwrap();
    assert_eq!(first.has_more, Some(true));
    assert_eq!(ids(first), json!([1, 2]));
    let last = page(vec![], None, 2, 2, Some(json!(2))).await.unwrap();
    assert_eq!(last.has_more, Some(false));
    assert_eq!(ids(last), json!([3]));
}

fn change(kind: MutationKind, original: Option<Value>, values: Option<Value>) -> RowMutation {
    let map = |value: Value| -> Map<String, Value> { serde_json::from_value(value).unwrap() };
    RowMutation { kind, original: original.map(map), values: values.map(map) }
}

#[tokio::test]
async fn rows_of_every_type_can_be_edited_from_what_the_grid_shows() {
    let shop = Shop::open(
        "CREATE TABLE kinds (id HUGEINT PRIMARY KEY, f FLOAT, d DOUBLE, dec DECIMAL(20, 4), day DATE,
            moment TIMESTAMP, atz TIMESTAMPTZ, t TIME, i INTERVAL, b BOOLEAN, e ENUM('a', 'b'), u UUID,
            list INTEGER[], words VARCHAR[], s STRUCT(a INTEGER, b VARCHAR), m MAP(VARCHAR, INTEGER), bits BIT);
         INSERT INTO kinds VALUES (170141183460469231731687303715884105727, 0.1, 0.30000000000000004, 12345.6789,
            '2026-01-02', '2026-01-02 03:04:05.678901', '2026-01-02 03:04:05.678901+02', '01:02:03.5', INTERVAL 3 DAY,
            true, 'a', '6f6b4c1e-2d5f-4a39-9f54-5b7d2f0f7a11', [1, 2], ['it''s', 'x, y', NULL, ''], {'a': 1, 'b': 'x''y'}, MAP {'k': 1}, '101');",
        SafetyMode::Silent,
    )
    .await;
    let table = "\"main\".\"kinds\"";
    let load = || QueryEngine::get_table_data(
        &shop.manager, &shop.id, table, 10, 0, vec![], None, None, vec!["id".into()], None,
    );
    let grid = load().await.unwrap();
    let row: Map<String, Value> = grid.columns.iter().cloned().zip(grid.rows[0].clone()).collect();
    let row = Value::Object(row);
    let commit = |changes| {
        let batch = RowMutationBatch { table_name: table.into(), primary_key_columns: vec!["id".into()], changes };
        commit_row_changes(&shop.manager, &shop.id, batch)
    };
    // Every column is compared with its original value and written again.
    let mut same = row.clone();
    same.as_object_mut().unwrap().remove("id");
    commit(vec![change(MutationKind::Update, Some(row.clone()), Some(same))]).await.unwrap();
    assert_eq!(load().await.unwrap().rows, grid.rows);

    let next = json!({ "dec": "99999999999999.0001", "list": "[3, 4]", "b": false, "day": null, "words": "['new']" });
    commit(vec![change(MutationKind::Update, Some(row.clone()), Some(next.clone()))]).await.unwrap();
    let changed = load().await.unwrap();
    let mut expected = row.as_object().unwrap().clone();
    expected.extend(next.as_object().unwrap().clone());
    expected["words"] = json!("[new]");
    let changed: Map<String, Value> = changed.columns.iter().cloned().zip(changed.rows[0].clone()).collect();
    assert_eq!(changed, expected);

    // The first change is undone when a later one no longer matches.
    let insert = change(MutationKind::Insert, None, Some(json!({ "id": "5", "s": "{'a': 7, 'b': z}" })));
    let stale = change(MutationKind::Update, Some(row), Some(json!({ "dec": "1" })));
    let error = commit(vec![insert.clone(), stale]).await.unwrap_err().to_string();
    assert!(error.contains("Row conflict"), "{error}");
    assert_eq!(load().await.unwrap().rows.len(), 1);
    commit(vec![insert, change(MutationKind::Delete, Some(Value::Object(changed)), None)]).await.unwrap();
    let left = load().await.unwrap();
    assert_eq!((left.rows.len(), &left.rows[0][0], &left.rows[0][14]), (1, &json!("5"), &json!("{'a': 7, 'b': z}")));
    let error = commit(vec![change(MutationKind::Insert, None, Some(json!({ "id": "many" })))]).await;
    assert!(error.is_err());
}

#[tokio::test]
async fn exports_can_be_imported_again_without_loss() {
    let shop = Shop::open(
        "CREATE SCHEMA archive;
         CREATE TABLE archive.mixed (id BIGINT PRIMARY KEY, f FLOAT, d DOUBLE, dec DECIMAL(30, 5), note VARCHAR, data BLOB,
            moment TIMESTAMPTZ, words VARCHAR[], s STRUCT(a INTEGER, b VARCHAR), ok BOOLEAN, twice BIGINT GENERATED ALWAYS AS (id * 2));
         INSERT INTO archive.mixed BY NAME SELECT 1 AS id, 0.1 AS f, 'nan' AS d, 1234567890123456789012345.12345 AS dec,
            'O''Brien\n\\ \"x\", é' AS note, '\\x00\\xFF''a'::BLOB AS data, '2026-01-02 03:04:05+02' AS moment, ['a''b', NULL] AS words,
            {'a': 1, 'b': 'x'} AS s, true AS ok;
         INSERT INTO archive.mixed (id) SELECT i FROM range(2, 2100) t(i);",
        SafetyMode::Silent,
    )
    .await;
    let table = "\"archive\".\"mixed\"".to_string();
    let all = "SELECT * FROM archive.mixed ORDER BY id";
    let before = shop.rows(all).await;
    assert_eq!(before.len(), 2099);
    let export = |format: &str, path: String| ExportOptions {
        tables: vec![table.clone()], output_path: path, format: format.into(), include_schema: true, include_data: true,
    };
    for format in ["sql", "csv", "json", "parquet"] {
        let done = Mutex::new(0);
        let options = export(format, shop.file(&format!("out.{format}")));
        export_tables(&|progress| *done.lock().unwrap() = progress.rows_exported, &shop.manager, &shop.id, "x", &options)
            .await
            .unwrap();
    }
    let parquet = shop.file("out.parquet");
    assert_eq!(shop.rows(&format!("SELECT * FROM '{parquet}' ORDER BY id")).await, before);
    let json: Value = serde_json::from_slice(&std::fs::read(shop.file("out.json")).unwrap()).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 2099);
    assert_eq!(json[0]["note"], json!("O'Brien\n\\ \"x\", é"));
    assert_eq!(json[0]["dec"], json!("1234567890123456789012345.12345"));
    assert_eq!((&json[0]["f"], &json[0]["twice"], &json[1]["note"]), (&json!(0.1), &json!(2), &Value::Null));

    shop.run(Uuid::new_v4(), "DROP TABLE archive.mixed").await;
    let options = SqlImportOptions { file_path: shop.file("out.sql"), execute_in_transaction: true, stop_on_error: true };
    import_sql_file(&|_| {}, &shop.manager, &shop.id, "x", &options).await.unwrap();
    assert_eq!(shop.rows(all).await, before);

    shop.manager.set_safety_mode(&shop.id, SafetyMode::Safe).await.unwrap();
    for (format, allowed) in [("csv", true), ("parquet", false)] {
        let options = export(format, shop.file(&format!("safe.{format}")));
        let result = export_tables(&|_| {}, &shop.manager, &shop.id, "x", &options).await;
        assert_eq!(result.is_ok(), allowed, "{format}");
        assert_eq!(Path::new(&options.output_path).exists(), allowed);
    }
}

#[tokio::test]
async fn csv_files_import_completely_or_not_at_all() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let import = |name: &str, table: &str, create: bool, rows: String| {
        let path = shop.file(name);
        std::fs::write(&path, rows).unwrap();
        let (manager, id, table) = (&shop.manager, &shop.id, table.to_string());
        async move {
            let preview = preview_csv(path.clone(), ',', true, 0).await.unwrap();
            let options = CsvImportOptions {
                file_path: path, table_name: table, create_table_if_missing: create,
                column_mapping: Default::default(), has_header: true, delimiter: ',', skip_rows: 0, batch_size: 500,
                preview_file_size: preview.file_size, preview_modified_ns: preview.modified_ns,
            };
            import_csv_file(&|_| {}, manager, id, "x", &options).await
        }
    };
    let rows = |last: &str| {
        let mut text = "id,name,price\n".to_string();
        (10..2510).for_each(|id| text.push_str(&format!("{id},\"name, {id}\",1.5\n")));
        text + last
    };
    import("good.csv", ITEMS, false, rows("")).await.unwrap();
    assert_eq!(shop.rows("SELECT count(*), sum(price) FROM items WHERE id >= 10").await, [[json!(2500), json!("3750.00")]]);
    shop.run(Uuid::new_v4(), "DELETE FROM items").await;
    assert!(import("bad.csv", ITEMS, false, rows("oops,x,1\n")).await.is_err());
    assert_eq!(shop.rows("SELECT count(*) FROM items").await, [[json!(0)]]);
    import("new.csv", "fresh", true, "a,b\n1,x\n".into()).await.unwrap();
    assert_eq!(shop.rows("SELECT * FROM fresh").await, [[json!("1"), json!("x")]]);
}

#[tokio::test]
async fn a_failed_sql_import_saves_nothing() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let path = shop.file("dump.sql");
    std::fs::write(&path, "INSERT INTO items VALUES (7, $$a;b$$, 1);\nDELETE FROM items WHERE id = 1;\nINSERT INTO items VALUES (2, 'x', 1);").unwrap();
    let mut options = SqlImportOptions { file_path: path, execute_in_transaction: true, stop_on_error: true };
    let error = import_sql_file(&|_| {}, &shop.manager, &shop.id, "x", &options).await.unwrap_err().to_string();
    assert!(error.contains("Line 3") && error.contains("Nothing was saved"), "{error}");
    assert_eq!(shop.rows("SELECT count(*) FROM items").await, [[json!(3)]]);
    options.execute_in_transaction = false;
    let error = import_sql_file(&|_| {}, &shop.manager, &shop.id, "x", &options).await.unwrap_err().to_string();
    assert!(error.contains("2 earlier statements were already applied"), "{error}");
    assert_eq!(shop.rows("SELECT name FROM items WHERE id = 7").await, [[json!("a;b")]]);
}

#[tokio::test]
#[ignore = "benchmark"]
async fn benchmark_csv_import_and_export() {
    let shop = Shop::open("CREATE TABLE items (id INTEGER PRIMARY KEY, name VARCHAR, price DECIMAL(10, 2))", SafetyMode::Silent).await;
    let path = shop.file("big.csv");
    let mut text = "id,name,price\n".to_string();
    (0..200_000).for_each(|id| text.push_str(&format!("{id},name {id},1.5\n")));
    std::fs::write(&path, text).unwrap();
    let preview = preview_csv(path.clone(), ',', true, 0).await.unwrap();
    let options = CsvImportOptions {
        file_path: path, table_name: ITEMS.into(), create_table_if_missing: false,
        column_mapping: Default::default(), has_header: true, delimiter: ',', skip_rows: 0, batch_size: 500,
        preview_file_size: preview.file_size, preview_modified_ns: preview.modified_ns,
    };
    let start = Instant::now();
    import_csv_file(&|_| {}, &shop.manager, &shop.id, "x", &options).await.unwrap();
    println!("import of 200,000 rows: {:?}", start.elapsed());
    let options = ExportOptions {
        tables: vec![ITEMS.into()], output_path: shop.file("out.csv"), format: "csv".into(), include_schema: false, include_data: true,
    };
    let start = Instant::now();
    export_tables(&|_| {}, &shop.manager, &shop.id, "x", &options).await.unwrap();
    println!("export of 200,000 rows: {:?}", start.elapsed());
}

#[tokio::test]
async fn comments_nest_the_way_the_editor_expects() {
    let shop = Shop::open(SETUP, SafetyMode::Silent).await;
    let nested = QueryEngine::execute_query(
        &shop.manager, &shop.id, "SELECT 1 /* a /* b */ c */", None, None,
    ).await;
    assert!(nested.is_ok(), "{nested:?}");
}
