use serde_json::{json, Map, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::data_compare::{get_comparison_rows, PrimaryKeyRange};
use sqlmate_db_lib::core::dialect::Dialect;
use sqlmate_db_lib::core::execution_policy::{ExecutionPolicy, Operation, SafetyMode};
use sqlmate_db_lib::core::postgres_table;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::query_parameters::{
    compile_query, ParameterValue, QueryParameter,
};
use sqlmate_db_lib::core::relationships::get_relationships;
use sqlmate_db_lib::core::row_commit::{
    commit_row_changes, MutationKind, RowMutation, RowMutationBatch,
};
use sqlmate_db_lib::core::schema_snapshot::{
    get_schema_snapshot, get_schema_snapshot_with_options,
};
use sqlmate_db_lib::core::{ConnectionConfig, DatabaseType, SidebarItemType};
use uuid::Uuid;

fn smoke_config(database_type: DatabaseType, port: u16) -> ConnectionConfig {
    serde_json::from_value(json!({
        "id": Uuid::new_v4(),
        "name": "Disposable smoke test",
        "db_type": database_type,
        "host": "127.0.0.1",
        "port": port,
        "username": "sqlmate_smoke",
        "database": "sqlmate_smoke",
        "ssl_enabled": false,
        "ssh_enabled": false,
        "safety_mode": "Safe"
    }))
    .unwrap()
}

fn update(id: i64, old_label: &str, new_label: &str) -> RowMutation {
    RowMutation {
        kind: MutationKind::Update,
        original: Some(Map::from_iter([
            ("id".to_string(), json!(id)),
            ("label".to_string(), json!(old_label)),
        ])),
        values: Some(Map::from_iter([("label".to_string(), json!(new_label))])),
    }
}

fn batch(table: &str, changes: Vec<RowMutation>) -> RowMutationBatch {
    RowMutationBatch {
        table_name: table.to_string(),
        primary_key_columns: vec!["id".to_string()],
        changes,
    }
}

async fn run_smoke(database_type: DatabaseType, port: u16) {
    assert_eq!(
        std::env::var("SQLMATE_SMOKE").as_deref(),
        Ok("1"),
        "Set SQLMATE_SMOKE=1 only after starting the disposable smoke Compose stack"
    );

    let config = smoke_config(database_type.clone(), port);
    let reconnect_config = config.clone();
    let id = config.id;
    let manager = ConnectionManager::new();
    assert!(manager
        .test_connection(config.clone(), Some("incorrect-smoke-password".to_string()))
        .await
        .is_err());
    manager
        .test_connection(config.clone(), Some("sqlmate-smoke-only".to_string()))
        .await
        .unwrap();
    manager
        .connect(config, Some("sqlmate-smoke-only".to_string()))
        .await
        .unwrap();

    let table = format!("smoke_items_{}", Uuid::new_v4().simple());
    QueryEngine::execute_query(
        &manager,
        &id,
        &format!("CREATE TABLE {table} (id BIGINT PRIMARY KEY, label VARCHAR(100) NOT NULL)"),
        None,
        None,
    )
    .await
    .unwrap();
    QueryEngine::execute_query(
        &manager,
        &id,
        &format!("INSERT INTO {table} (id, label) VALUES (1, 'original'), (2, 'second')"),
        None,
        None,
    )
    .await
    .unwrap();

    let references = format!("smoke_references_{}", Uuid::new_v4().simple());
    QueryEngine::execute_query(
        &manager,
        &id,
        &format!("CREATE TABLE {references} (id BIGINT PRIMARY KEY, item_id BIGINT NOT NULL, FOREIGN KEY (item_id) REFERENCES {table}(id))"),
        None,
        None,
    )
    .await
    .unwrap();
    let structure = QueryEngine::get_table_structure(&manager, &id, &references)
        .await
        .unwrap();
    let foreign_target = if matches!(&database_type, DatabaseType::Postgres) {
        postgres_table::encode("public", &table)
    } else {
        table.clone()
    };
    assert!(structure
        .foreign_keys
        .iter()
        .any(|key| key.source_columns == ["item_id"]
            && key.target_table == foreign_target
            && key.target_columns == ["id"]));

    let relationships = get_relationships(&manager, &id).await.unwrap();
    assert!(relationships
        .iter()
        .any(|edge| edge.source_table == references
            && edge.source_columns == ["item_id"]
            && edge.target_table == table
            && edge.target_columns == ["id"]));

    let snapshot = get_schema_snapshot(&manager, &id).await.unwrap();
    assert_eq!(snapshot.database, "sqlmate_smoke");
    let snapshot_table = snapshot
        .tables
        .iter()
        .find(|entry| entry.name == table)
        .unwrap();
    let label = snapshot_table
        .columns
        .iter()
        .find(|column| column.name == "label")
        .unwrap();
    assert!(!label.is_nullable);
    let data_type = label.data_type.to_lowercase();
    assert!(data_type.contains("varchar") || data_type.contains("character varying"));
    assert!(data_type.contains("100"));
    assert!(
        snapshot_table
            .columns
            .iter()
            .find(|column| column.name == "id")
            .unwrap()
            .is_primary_key
    );
    let compared = get_comparison_rows(
        &manager,
        &id,
        snapshot_table.schema.clone(),
        table.clone(),
        1,
        None,
    )
    .await
    .unwrap();
    assert_eq!(compared.primary_key, ["id"]);
    assert_eq!(compared.columns, ["id", "label"]);
    assert_eq!(compared.rows, [vec![Some("1".into()), Some("original".into())]]);
    assert!(compared.has_more);
    let ranged = get_comparison_rows(
        &manager,
        &id,
        snapshot_table.schema.clone(),
        table.clone(),
        1,
        Some(PrimaryKeyRange {
            column: "id".into(),
            lower: Some("2".into()),
            upper: Some("2".into()),
        }),
    )
    .await
    .unwrap();
    assert_eq!(ranged.rows.len(), 1);
    assert_eq!(ranged.rows[0][0].as_deref(), Some("2"));
    assert!(!ranged.has_more);
    if matches!(&database_type, DatabaseType::MySql) {
        let unsigned_table = format!("smoke_unsigned_{}", Uuid::new_v4().simple());
        let setup = format!("CREATE TABLE {unsigned_table} (id BIGINT UNSIGNED PRIMARY KEY)");
        QueryEngine::execute_query(&manager, &id, &setup, None, None)
            .await
            .unwrap();
        let insert = format!("INSERT INTO {unsigned_table} VALUES (1), (18446744073709551614), (18446744073709551615)");
        QueryEngine::execute_query(&manager, &id, &insert, None, None)
            .await
            .unwrap();
        let high = get_comparison_rows(
            &manager,
            &id,
            None,
            unsigned_table.clone(),
            2,
            Some(PrimaryKeyRange {
                column: "id".into(),
                lower: Some(u64::MAX.to_string()),
                upper: None,
            }),
        )
        .await
        .unwrap();
        assert_eq!(high.rows, [vec![Some(u64::MAX.to_string())]]);
        assert!(!high.has_more);
        let cleanup = format!("DROP TABLE {unsigned_table}");
        QueryEngine::execute_query(&manager, &id, &cleanup, None, None)
            .await
            .unwrap();
    }
    if matches!(&database_type, DatabaseType::Postgres) {
        let schema = format!("smoke_schema_{}", Uuid::new_v4().simple());
        QueryEngine::execute_query(
            &manager,
            &id,
            &format!("CREATE SCHEMA {schema}"),
            None,
            None,
        )
        .await
        .unwrap();
        QueryEngine::execute_query(
            &manager,
            &id,
            &format!("CREATE TABLE {schema}.{table} (id BIGINT PRIMARY KEY, label TEXT NOT NULL)"),
            None,
            None,
        )
        .await
        .unwrap();
        let qualified = postgres_table::encode(&schema, &table);
        let public = postgres_table::encode("public", &table);
        QueryEngine::execute_query(&manager, &id,
            &format!("INSERT INTO {qualified} VALUES (1, 'schema-specific')"), None, None).await.unwrap();
        let tables = QueryEngine::get_tables(&manager, &id).await.unwrap();
        assert!(tables.contains(&qualified) && tables.contains(&public));
        assert_eq!(QueryEngine::get_table_count(&manager, &id, &qualified, vec![]).await.unwrap(), 1);
        assert_eq!(QueryEngine::get_table_count(&manager, &id, &public, vec![]).await.unwrap(), 2);
        let structure = QueryEngine::get_table_structure(&manager, &id, &qualified).await.unwrap();
        assert_eq!(structure.columns[1].data_type, "text");
        QueryEngine::execute_query(&manager, &id,
            &format!("COMMENT ON TABLE {qualified} IS 'schema-specific table'"), None, None).await.unwrap();
        let metadata = QueryEngine::get_table_metadata(&manager, &id, &qualified).await.unwrap();
        assert_eq!(metadata.comment.as_deref(), Some("schema-specific table"));
        let data = QueryEngine::get_table_data(&manager, &id, &qualified, 10, 0, vec![], None, None, vec![], None).await.unwrap();
        assert_eq!(data.rows[0][1], json!("schema-specific"));
        commit_row_changes(&manager, &id, batch(&qualified, vec![update(1, "schema-specific", "changed")])).await.unwrap();
        let data = QueryEngine::get_table_data(&manager, &id, &qualified, 10, 0, vec![], None, None, vec![], None).await.unwrap();
        assert_eq!(data.rows[0][1], json!("changed"));
        let output = std::env::temp_dir().join(format!("sqlmate-schema-export-{}.sql", Uuid::new_v4()));
        let exported = QueryEngine::export_table_data(&manager, &id, &qualified, vec![], None, None, "sql", output.to_str().unwrap()).await.unwrap();
        let sql = std::fs::read_to_string(&output).unwrap();
        std::fs::remove_file(output).unwrap();
        assert_eq!(exported, 1);
        assert!(sql.starts_with(&format!("INSERT INTO {qualified}")) && sql.contains("'changed'"));
        // The public fixture is checked below and must retain its original value.
        QueryEngine::execute_query(
            &manager,
            &id,
            &format!("CREATE TABLE {schema}.{references} (item_id BIGINT REFERENCES {schema}.{table}(id))"),
            None,
            None,
        )
        .await
        .unwrap();
        let relationships = get_relationships(&manager, &id).await.unwrap();
        assert!(relationships
            .iter()
            .any(|edge| edge.source_schema.as_deref() == Some(&schema)
                && edge.source_table == references
                && edge.target_schema.as_deref() == Some(&schema)
                && edge.target_table == table));
        let snapshot = get_schema_snapshot(&manager, &id).await.unwrap();
        let same_name: Vec<_> = snapshot
            .tables
            .iter()
            .filter(|entry| entry.name == table)
            .collect();
        assert_eq!(same_name.len(), 2);
        assert!(same_name
            .iter()
            .any(|entry| entry.schema.as_deref() == Some("public")));
        assert!(same_name
            .iter()
            .any(|entry| entry.schema.as_deref() == Some(&schema)));
        QueryEngine::execute_query(
            &manager,
            &id,
            &format!("DROP SCHEMA {schema} CASCADE"),
            None,
            None,
        )
        .await
        .unwrap();
    }

    let policy = ExecutionPolicy::default();
    let read_sql = format!("SELECT label FROM {table} WHERE id = 1");
    let read = Operation::Sql(read_sql.clone());
    policy
        .authorize(
            SafetyMode::Safe,
            id,
            "sqlmate_smoke",
            "sqlmate_smoke",
            &read,
            None,
        )
        .await
        .unwrap();
    let rows = QueryEngine::execute_read_only_query(&manager, &id, &read_sql, None, None)
        .await
        .unwrap();
    assert_eq!(rows.rows[0][0], Value::String("original".to_string()));
    let template = format!("SELECT label FROM {table} WHERE id = :id OR id = :id");
    let parameter = QueryParameter {
        name: "id".into(),
        value: ParameterValue::Integer(1),
    };
    match database_type {
        DatabaseType::Postgres => {
            let compiled =
                compile_query(&template, &[parameter], Dialect::Postgres).unwrap();
            assert_eq!(compiled.values.len(), 1);
            let pools = manager.get_postgres_pools().await;
            let row: (String,) = sqlx::query_as(sqlx::AssertSqlSafe(compiled.sql.as_str()))
                .bind(1_i64)
                .fetch_one(pools.get(&id).unwrap())
                .await
                .unwrap();
            assert_eq!(row.0, "original");
        }
        DatabaseType::MySql => {
            let compiled = compile_query(&template, &[parameter], Dialect::MySql).unwrap();
            assert_eq!(compiled.values.len(), 2);
            let pools = manager.get_mysql_pools().await;
            let row: (String,) = sqlx::query_as(sqlx::AssertSqlSafe(compiled.sql.as_str()))
                .bind(1_i64)
                .bind(1_i64)
                .fetch_one(pools.get(&id).unwrap())
                .await
                .unwrap();
            assert_eq!(row.0, "original");
        }
        DatabaseType::Sqlite
        | DatabaseType::DuckDb
        | DatabaseType::SqlServer
        | DatabaseType::ClickHouse
        | DatabaseType::Redis
        | DatabaseType::MongoDb => unreachable!("this smoke test covers PostgreSQL and MariaDB"),
    }
    assert!(QueryEngine::execute_read_only_query(
        &manager,
        &id,
        &format!("UPDATE {table} SET label = 'blocked' WHERE id = 1"),
        None,
        None,
    )
    .await
    .is_err());

    let edit_batch = batch(&table, vec![update(1, "original", "edited")]);
    let write = Operation::RowChanges(serde_json::to_value(&edit_batch).unwrap());
    assert!(policy
        .authorize(
            SafetyMode::Safe,
            id,
            "sqlmate_smoke",
            "sqlmate_smoke",
            &write,
            None
        )
        .await
        .is_err());
    assert!(policy
        .authorize(
            SafetyMode::Alert,
            id,
            "sqlmate_smoke",
            "sqlmate_smoke",
            &write,
            None
        )
        .await
        .is_err());
    let token = policy
        .prepare(SafetyMode::Alert, id, "sqlmate_smoke", write.clone())
        .await
        .unwrap();
    policy
        .authorize(
            SafetyMode::Alert,
            id,
            "sqlmate_smoke",
            "sqlmate_smoke",
            &write,
            Some(token),
        )
        .await
        .unwrap();
    assert!(policy
        .authorize(
            SafetyMode::Alert,
            id,
            "sqlmate_smoke",
            "sqlmate_smoke",
            &write,
            Some(token),
        )
        .await
        .is_err());

    let plan = QueryEngine::explain_query(&manager, &id, &read_sql)
        .await
        .unwrap();
    assert!(plan.plan.as_array().is_some_and(|steps| !steps.is_empty()));

    assert_eq!(
        commit_row_changes(&manager, &id, edit_batch).await.unwrap(),
        1
    );
    let conflict = batch(
        &table,
        vec![
            update(1, "edited", "rolled back"),
            update(2, "stale", "never saved"),
        ],
    );
    assert!(commit_row_changes(&manager, &id, conflict).await.is_err());
    let result = QueryEngine::execute_query(
        &manager,
        &id,
        &format!("SELECT label FROM {table} WHERE id = 1"),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(result.rows[0][0], Value::String("edited".to_string()));
    let second = QueryEngine::execute_query(
        &manager,
        &id,
        &format!("SELECT label FROM {table} WHERE id = 2"),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(second.rows[0][0], Value::String("second".to_string()));

    manager.disconnect(&id).await.unwrap();
    assert!(manager.get_config(&id).await.is_err());
    manager
        .connect(reconnect_config, Some("sqlmate-smoke-only".to_string()))
        .await
        .unwrap();
    assert!(manager.get_config(&id).await.is_ok());
    manager.disconnect(&id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable smoke Compose stack and SQLMATE_SMOKE=1"]
async fn postgres_release_smoke() {
    run_smoke(DatabaseType::Postgres, 15433).await;
}

#[tokio::test]
#[ignore = "requires the disposable smoke Compose stack and SQLMATE_SMOKE=1"]
async fn postgres_snapshot_marks_only_plain_migration_candidates() {
    assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
    let config = smoke_config(DatabaseType::Postgres, 15433);
    let id = config.id;
    let manager = ConnectionManager::new();
    manager
        .connect(config, Some("sqlmate-smoke-only".to_string()))
        .await
        .unwrap();
    let pool = manager.get_postgres_pools().await.get(&id).unwrap().clone();
    let schema = format!("smoke_migration_{}", Uuid::new_v4().simple());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"CREATE SCHEMA {schema};
        CREATE DOMAIN {schema}."text" AS text;
        CREATE TABLE {schema}.plain (
            id integer PRIMARY KEY,
            note text,
            custom {schema}."text",
            limited varchar(15),
            defaulted text DEFAULT 'review',
            alternate text COLLATE "C",
            generated integer GENERATED ALWAYS AS (id + 1) STORED,
            checked integer CHECK (checked > 0),
            indexed text,
            expression_key text
        );
        CREATE INDEX ON {schema}.plain (indexed);
        CREATE INDEX ON {schema}.plain (lower(expression_key));
        CREATE TABLE {schema}.family (id integer) PARTITION BY RANGE (id);
        CREATE TABLE {schema}.child PARTITION OF {schema}.family FOR VALUES FROM (1) TO (100);
        CREATE TABLE {schema}.ancestor (id integer);
        CREATE TABLE {schema}.descendant () INHERITS ({schema}.ancestor);"#
    )))
    .execute(&pool)
    .await
    .unwrap();

    let snapshot = get_schema_snapshot_with_options(&manager, &id, true)
        .await
        .unwrap();
    let table = |name: &str| {
        snapshot
            .tables
            .iter()
            .find(|table| table.schema.as_deref() == Some(schema.as_str()) && table.name == name)
            .unwrap()
    };
    assert_eq!(table("plain").migration_standalone, Some(true));
    for name in ["family", "child", "ancestor", "descendant"] {
        assert_eq!(table(name).migration_standalone, Some(false));
    }
    let candidates: Vec<_> = table("plain")
        .columns
        .iter()
        .filter_map(|column| {
            column
                .migration_type
                .as_deref()
                .map(|ty| (column.name.as_str(), ty))
        })
        .collect();
    assert_eq!(candidates, vec![("note", "text")]);

    sqlx::raw_sql(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .execute(&pool)
        .await
        .unwrap();
    manager.disconnect(&id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable smoke Compose stack and SQLMATE_SMOKE=1"]
async fn postgres_sidebar_lists_relations_and_routines() {
    assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
    let config = smoke_config(DatabaseType::Postgres, 15433);
    let id = config.id;
    let manager = ConnectionManager::new();
    manager
        .connect(config, Some("sqlmate-smoke-only".to_string()))
        .await
        .unwrap();

    let schema = format!("smoke_sidebar_{}", Uuid::new_v4().simple());
    let private_schema = format!("{schema}_private");
    let role = format!("{schema}_reader");
    let pool = manager.get_postgres_pools().await.get(&id).unwrap().clone();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "CREATE SCHEMA {schema};
         CREATE SCHEMA {private_schema};
         CREATE ROLE {role} LOGIN PASSWORD 'sidebar-smoke-only';
         GRANT USAGE ON SCHEMA {schema} TO {role};
         CREATE TABLE {schema}.products (id integer PRIMARY KEY);
         CREATE VIEW {schema}.product_ids AS SELECT id FROM {schema}.products;
         CREATE MATERIALIZED VIEW {schema}.product_cache AS SELECT id FROM {schema}.products;
         CREATE TABLE {private_schema}.hidden (id integer);
         CREATE FUNCTION {private_schema}.hidden_fn() RETURNS integer LANGUAGE sql AS 'SELECT 3';
         CREATE FUNCTION {schema}.sample_id() RETURNS integer LANGUAGE sql AS 'SELECT 1';
         CREATE FUNCTION {schema}.sample_id(value integer) RETURNS integer LANGUAGE sql AS 'SELECT value + 42';
         CREATE PROCEDURE {schema}.sample_proc() LANGUAGE sql AS 'SELECT 1';
         CREATE AGGREGATE {schema}.sample_count(bigint) (SFUNC = int8pl, STYPE = bigint, INITCOND = '0');
         REVOKE EXECUTE ON ALL ROUTINES IN SCHEMA {schema} FROM PUBLIC;"
    )))
    .execute(&pool)
    .await
    .unwrap();

    let mut reader = smoke_config(DatabaseType::Postgres, 15433);
    let reader_id = reader.id;
    reader.username = Some(role.clone());
    manager
        .connect(reader, Some("sidebar-smoke-only".to_string()))
        .await
        .unwrap();
    let items = QueryEngine::get_sidebar_items(&manager, &reader_id)
        .await
        .unwrap();
    for (name, kind) in [
        ("products", SidebarItemType::Table),
        ("product_ids", SidebarItemType::View),
        ("product_cache", SidebarItemType::View),
        ("sample_id", SidebarItemType::Function),
        ("sample_proc", SidebarItemType::Procedure),
    ] {
        assert!(
            items.iter().any(|item| {
                item.schema.as_deref() == Some(schema.as_str())
                    && item.name == name
                    && std::mem::discriminant(&item.item_type) == std::mem::discriminant(&kind)
            }),
            "missing sidebar item {schema}.{name}"
        );
    }
    assert!(!items.iter().any(|item| {
        matches!(
            item.schema.as_deref(),
            Some("pg_catalog" | "information_schema")
        ) || item.schema.as_deref() == Some(private_schema.as_str())
    }));

    let reader_pool = manager
        .get_postgres_pools()
        .await
        .get(&reader_id)
        .unwrap()
        .clone();
    let error = sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(format!("SELECT id FROM {schema}.products")))
        .fetch_all(&reader_pool)
        .await
        .unwrap_err();
    assert_eq!(
        error.as_database_error().unwrap().code().as_deref(),
        Some("42501")
    );

    let routine = |name: &str, arguments: &str| {
        items
            .iter()
            .find(|item| {
                item.name == name
                    && item.schema.as_deref() == Some(schema.as_str())
                    && item.routine.as_ref().is_some_and(|routine| routine.arguments == arguments)
            })
            .unwrap()
            .routine
            .as_ref()
            .unwrap()
    };
    for (name, args, ddl, body) in [
        ("sample_id", "", "CREATE OR REPLACE FUNCTION", "SELECT 1"),
        ("sample_id", "value integer", "CREATE OR REPLACE FUNCTION", "SELECT value + 42"),
        ("sample_proc", "", "CREATE OR REPLACE PROCEDURE", "SELECT 1"),
    ] {
        let item = routine(name, args);
        assert_eq!(item.database, "sqlmate_smoke");
        let definition = QueryEngine::get_postgres_routine_definition(
            &manager, &reader_id, &item.database, &schema, item.oid,
        )
        .await
        .unwrap()
        .unwrap();
        assert!(definition.starts_with(ddl) && definition.contains(body));
    }
    let aggregate = routine("sample_count", "bigint");
    assert!(QueryEngine::get_postgres_routine_definition(
        &manager, &reader_id, &aggregate.database, &schema, aggregate.oid,
    )
    .await
    .unwrap()
    .is_none());
    let item = routine("sample_id", "");
    assert!(QueryEngine::get_postgres_routine_definition(
        &manager, &reader_id, "postgres", &schema, item.oid,
    )
    .await
    .is_err());
    let private_oid = QueryEngine::get_sidebar_items(&manager, &id)
        .await
        .unwrap()
        .into_iter()
        .find(|item| item.name == "hidden_fn" && item.schema.as_deref() == Some(private_schema.as_str()))
        .unwrap()
        .routine
        .unwrap()
        .oid;
    assert!(QueryEngine::get_postgres_routine_definition(
        &manager, &reader_id, &item.database, &private_schema, private_oid,
    )
    .await
    .is_err());

    manager.disconnect(&reader_id).await.unwrap();
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP SCHEMA {schema}, {private_schema} CASCADE; DROP ROLE {role};"
    )))
    .execute(&pool)
    .await
    .unwrap();
    manager.disconnect(&id).await.unwrap();
}

#[tokio::test]
#[ignore = "requires the disposable smoke Compose stack and SQLMATE_SMOKE=1"]
async fn mariadb_release_smoke() {
    run_smoke(DatabaseType::MySql, 13307).await;
}

#[tokio::test]
#[ignore = "requires the disposable smoke Compose stack and SQLMATE_SMOKE=1"]
async fn mysql_release_smoke() {
    run_smoke(DatabaseType::MySql, 13308).await;
}

#[tokio::test]
#[ignore = "requires the disposable smoke Compose stack and SQLMATE_SMOKE=1"]
async fn mariadb_nullable_datetime_grid_edit() {
    assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
    let config = smoke_config(DatabaseType::MySql, 13307);
    let id = config.id;
    let manager = ConnectionManager::new();
    manager
        .connect(config, Some("sqlmate-smoke-only".to_string()))
        .await
        .unwrap();
    let table = format!("smoke_datetime_{}", Uuid::new_v4().simple());
    QueryEngine::execute_query(
        &manager,
        &id,
        &format!("CREATE TABLE {table} (id BIGINT PRIMARY KEY, deleted_at DATETIME NULL)"),
        None,
        None,
    )
    .await
    .unwrap();
    QueryEngine::execute_query(
        &manager,
        &id,
        &format!("INSERT INTO {table} VALUES (300263, '2026-02-09 06:40:14')"),
        None,
        None,
    )
    .await
    .unwrap();
    let before = QueryEngine::execute_query(
        &manager,
        &id,
        &format!("SELECT id, deleted_at FROM {table} WHERE id = 300263"),
        None,
        None,
    )
    .await
    .unwrap();
    let original = Map::from_iter([
        ("id".to_string(), before.rows[0][0].clone()),
        ("deleted_at".to_string(), before.rows[0][1].clone()),
    ]);
    assert_eq!(
        commit_row_changes(
            &manager,
            &id,
            batch(
                &table,
                vec![RowMutation {
                    kind: MutationKind::Update,
                    original: Some(original),
                    values: Some(Map::from_iter([("deleted_at".to_string(), Value::Null)])),
                }]
            )
        )
        .await
        .unwrap(),
        1
    );
    let after = QueryEngine::execute_query(
        &manager,
        &id,
        &format!("SELECT deleted_at FROM {table} WHERE id = 300263"),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(after.rows[0][0], Value::Null);
    manager.disconnect(&id).await.unwrap();
}
