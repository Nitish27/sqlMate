//! Values must survive display, editing, export and import without changing.
//! Server tests need the disposable smoke Compose stack and SQLMATE_SMOKE=1.
use serde_json::{json, Map, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::row_commit::{
    commit_row_changes, MutationKind, RowMutation, RowMutationBatch,
};
use sqlmate_db_lib::core::{ConnectionConfig, DatabaseType};
use sqlmate_db_lib::exporter::exporter::{export_tables, ExportOptions};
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

    /// Runs the Export dialog's code path and returns the file's content.
    async fn export(&self, table: &str, format: &str) -> anyhow::Result<String> {
        let path = self._dir.path().join(format!("{}.{format}", name("export")));
        let options: ExportOptions = serde_json::from_value(json!({
            "tables": [table], "output_path": path, "format": format,
            "include_schema": false, "include_data": true
        }))?;
        export_tables(&|_| {}, &self.manager, &self.id, "test", &options).await?;
        Ok(std::fs::read_to_string(path)?)
    }

    /// Executes a whole SQL file the way the database's own client would.
    async fn run_script(&self, sql: &str) {
        if let Some(pool) = self.manager.get_postgres_pools().await.get(&self.id) {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.unwrap();
        }
        if let Some(pool) = self.manager.get_mysql_pools().await.get(&self.id) {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.unwrap();
        }
        if let Some(pool) = self.manager.get_sqlite_pools().await.get(&self.id) {
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(pool).await.unwrap();
        }
    }

    /// Exports to SQL, empties the table, runs the file, and expects identical rows.
    async fn assert_sql_round_trip(&self, table: &str, snapshot: &str) {
        let before = self.run(snapshot).await;
        let sql = self.export(table, "sql").await.unwrap();
        self.run(&format!("DELETE FROM {table}")).await;
        self.run_script(&sql).await;
        assert_eq!(self.run(snapshot).await, before, "{sql}");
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

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn postgres_sql_export_round_trips_every_common_type() {
    let db = Db::server(POSTGRES).await;
    let table = name("round_trip");
    db.run_script(&format!(
        r#"CREATE TYPE {table}_mood AS ENUM ('ok', 'it''s bad');
        CREATE TABLE {table} (
            id int GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            doubled int GENERATED ALWAYS AS (small * 2) STORED,
            small smallint, big bigint, r real, d double precision, n numeric, b boolean,
            t text, c char(5), j jsonb, ints int[], texts text[], u uuid, ip inet, p point,
            m money, iv interval, ts timestamp, tz timestamptz, dt date, tm time, ttz timetz,
            bits bit varying, raw bytea, mood {table}_mood, span int4range, "odd ""name" text
        );
        INSERT INTO {table} (small, big, r, d, n, b, t, c, j, ints, texts, u, ip, p, m, iv, ts, tz,
            dt, tm, ttz, bits, raw, mood, span, "odd ""name") VALUES
        (-7, 9223372036854775807, 0.1, 1e300, 123456789012345678901234567890.123456789, true,
         E'it''s \\ a; DROP TABLE x; --\n\ttab', 'ab', '{{"a": [1, "x''y"]}}', '{{1,NULL,3}}',
         '{{"a,b","c\"d",NULL}}', 'a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11', '10.0.0.0/8', '(1.5,-2)',
         '1234.56', '1 year 2 mons 3 days 04:05:06.000007', '2026-01-02 03:04:05.000006',
         '2026-01-02 03:04:05.000006+05:30', '2026-01-02', '03:04:05.000006', '03:04:05+02',
         '1011', '\x00ff5c27', 'it''s bad', '[1,5)', ''),
        (0, 0, 'NaN', '-Infinity', 'NaN', false, '', '', 'null', '{{}}', '{{}}', NULL, NULL, NULL,
         NULL, NULL, 'infinity', '-infinity', 'infinity', NULL, NULL, '', '', NULL, 'empty', 'NULL'),
        (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL,
         NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);"#
    ))
    .await;
    db.assert_sql_round_trip(&table, &format!("SELECT x::text FROM {table} x ORDER BY id"))
        .await;

    let csv = db.export(&table, "csv").await.unwrap();
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader.headers().unwrap().clone();
    let first = reader.records().next().unwrap().unwrap();
    let field = |column: &str| &first[headers.iter().position(|h| h == column).unwrap()];
    assert_eq!(field("id"), "1");
    assert_eq!(field("doubled"), "-14");
    assert_eq!(field("r"), "0.1");
    assert_eq!(field("j"), r#"{"a": [1, "x'y"]}"#);
    assert_eq!(field("ints"), "{1,NULL,3}");

    let rows: Value = serde_json::from_str(&db.export(&table, "json").await.unwrap()).unwrap();
    assert_eq!(rows[0]["big"], json!(9223372036854775807_i64));
    assert_eq!(rows[0]["small"], json!(-7));
    assert_eq!(rows[0]["b"], json!(true));
    assert_eq!(rows[0]["r"], json!(0.1));
    assert_eq!(rows[1]["r"], json!("NaN"));
    assert_eq!(rows[1]["t"], json!(""));
    assert_eq!(rows[2]["t"], Value::Null);
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn mysql_sql_export_round_trips_every_common_type() {
    for server in [MYSQL, MARIADB] {
        let db = Db::server(server).await;
        let table = name("round_trip");
        db.run_script(&format!(
            r#"CREATE TABLE {table} (
                id INT UNSIGNED AUTO_INCREMENT PRIMARY KEY, ti TINYINT(1), tu TINYINT UNSIGNED,
                big BIGINT UNSIGNED, f FLOAT, d DOUBLE, n DECIMAL(60,20), t TEXT,
                cs VARCHAR(20) COLLATE utf8mb4_bin, j JSON, e ENUM('a','it''s'), s SET('x','y'),
                dt DATE, dm DATETIME(6), ts TIMESTAMP(6) NULL, tm TIME(3), y YEAR, b BIT(10),
                fixed BINARY(16), raw BLOB, pt POINT, doubled INT GENERATED ALWAYS AS (ti * 2) STORED,
                `odd ``name` TEXT);
            INSERT INTO {table} (ti, tu, big, f, d, n, t, cs, j, e, s, dt, dm, ts, tm, y, b, fixed, raw, pt, `odd ``name`) VALUES
            (2, 200, 18446744073709551615, 0.1, 1e300, 1234567890123456789012345678901234567890.12345678901234567891,
             'it''s C:\\new\\0; DROP TABLE x; --\n# tab\t☃', 'Käse', '{{"a": "x''y\\n"}}', 'it''s', 'x,y',
             '2026-01-02', '2026-01-02 03:04:05.000006', '2026-01-02 03:04:05.000006', '-120:30:01.250', 2026,
             b'1000000001', X'A0EEBC999C0B4EF8BB6D6BB9BD380A11', X'00FF5C27', POINT(1.5, -2), ''),
            (0, 0, 0, 0, 0, 0, '', '', 'null', NULL, '', NULL, NULL, NULL, '00:00:00', NULL, 0, NULL, '', NULL, 'NULL'),
            (NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL);"#
        ))
        .await;
        let columns = [
            "id", "ti", "tu", "big", "f + 0e0", "d", "n", "HEX(t)", "HEX(cs)", "j", "e", "s", "dt",
            "dm", "ts", "tm", "y", "HEX(b)", "HEX(fixed)", "HEX(raw)", "ST_AsText(pt)", "doubled",
            "HEX(`odd ``name`)",
        ]
        .map(|column| format!("IFNULL(CAST({column} AS CHAR), '<null>')"))
        .join(", '|', ");
        db.assert_sql_round_trip(
            &table,
            &format!("SELECT CONCAT({columns}) FROM {table} ORDER BY id"),
        )
        .await;

        let rows: Value = serde_json::from_str(&db.export(&table, "json").await.unwrap()).unwrap();
        assert_eq!(rows[0]["id"], json!(1));
        assert_eq!(rows[0]["ti"], json!(2));
        assert_eq!(rows[0]["big"], json!(u64::MAX));
        assert_eq!(rows[0]["f"], json!(0.1));
        assert_eq!(rows[0]["raw"], json!("0x00ff5c27"));
        assert_eq!(rows[0]["cs"], json!("Käse"));
        assert_eq!(rows[0]["tm"], json!("-120:30:01.250"));
        assert_eq!(rows[2]["ti"], Value::Null);
    }
}

#[tokio::test]
async fn sqlite_sql_export_round_trips_every_storage_class() {
    let db = Db::sqlite().await;
    db.run_script(
        r#"CREATE TABLE mixed (id INTEGER PRIMARY KEY, a INTEGER, b, c REAL, d BOOLEAN, e DATETIME,
            f TEXT, twice INTEGER GENERATED ALWAYS AS (id * 2) VIRTUAL);
        INSERT INTO mixed (id, a, b, c, d, e, f) VALUES
            (1, 9223372036854775807, X'00FF', 0.1, 1, '2026-01-02 03:04:05', 'it''s C:\new; DROP TABLE x; --'),
            (2, 'text in an integer column', 7, 1e300, 0, 1767323045, ''),
            (3, -9223372036854775808, 9e999, 1, 5, NULL, 'a' || char(0) || 'b'),
            (4, NULL, NULL, NULL, NULL, NULL, NULL);"#,
    )
    .await;
    db.assert_sql_round_trip(
        "mixed",
        "SELECT id, quote(a), quote(b), quote(c), quote(d), quote(e), hex(f), typeof(f), twice FROM mixed ORDER BY id",
    )
    .await;
    let rows: Value = serde_json::from_str(&db.export("mixed", "json").await.unwrap()).unwrap();
    assert_eq!(rows[0]["a"], json!(i64::MAX));
    assert_eq!(rows[0]["b"], json!("0x00ff"));
    assert_eq!(rows[1]["a"], json!("text in an integer column"));
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn postgres_schema_export_is_refused_instead_of_writing_a_comment() {
    let db = Db::server(POSTGRES).await;
    let table = name("no_ddl");
    db.run(&format!("CREATE TABLE {table} (id int)")).await;
    let path = db._dir.path().join("schema.sql");
    std::fs::write(&path, "previous export").unwrap();
    let options: ExportOptions = serde_json::from_value(json!({
        "tables": [table], "output_path": path, "format": "sql",
        "include_schema": true, "include_data": true
    }))
    .unwrap();
    let error = export_tables(&|_| {}, &db.manager, &db.id, "test", &options).await.unwrap_err();
    assert!(error.to_string().contains("pg_dump"), "{error}");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "previous export");
}

#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn filtered_grid_export_sorts_by_value_not_by_text() {
    for server in [POSTGRES, MYSQL, MARIADB] {
        let db = Db::server(server).await;
        let table = name("sorted");
        db.run(&format!("CREATE TABLE {table} (id INT PRIMARY KEY)")).await;
        db.run(&format!("INSERT INTO {table} VALUES (1), (9), (10), (100)")).await;
        let path = db._dir.path().join("sorted.csv");
        let filter = serde_json::from_value(json!({
            "id": "f", "column": "id", "operator": ">", "value": "1", "enabled": true
        }))
        .unwrap();
        let rows = QueryEngine::export_table_data(
            &db.manager, &db.id, &table, vec![filter], Some("id".into()), Some("DESC".into()),
            "csv", path.to_str().unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(rows, 3);
        assert_eq!(std::fs::read_to_string(path).unwrap(), "id\n100\n10\n9\n");
    }
}

/// Case-sensitive (`_bin`) text is common, and must never be mistaken for binary data.
#[tokio::test]
#[ignore = "requires the smoke Compose stack"]
async fn mysql_text_and_binary_columns_are_told_apart() {
    for server in [MYSQL, MARIADB] {
        let db = Db::server(server).await;
        let table = name("collations");
        db.run(&format!(
            "CREATE TABLE {table} (id INT PRIMARY KEY,
               a VARCHAR(20) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin,
               b TEXT CHARACTER SET utf8mb4 COLLATE utf8mb4_bin,
               c CHAR(3) CHARACTER SET latin1 COLLATE latin1_bin,
               d VARBINARY(20), e BLOB)"
        ))
        .await;
        db.run(&format!("INSERT INTO {table} VALUES (1, 'Café', 'naïve', 'abc', 'raw', 'raw')"))
            .await;
        let row = db.grid(&table, "id").await.1.remove(0);
        assert_eq!(
            row[1..],
            [json!("Café"), json!("naïve"), json!("abc"), json!("0x726177"), json!("0x726177")]
        );
    }
}
