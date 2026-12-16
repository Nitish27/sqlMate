//! The structure editor changes tables from what the structure readers report, so they must report
//! each table exactly. Server tests need the disposable smoke Compose stack and SQLMATE_SMOKE=1.
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::{
    ConnectionConfig, DatabaseType, TableColumnStructure, TableIndexStructure, TableStructure,
};
use uuid::Uuid;

const POSTGRES: (DatabaseType, u16) = (DatabaseType::Postgres, 15433);

struct Db {
    manager: ConnectionManager,
    id: Uuid,
    _dir: tempfile::TempDir,
}

impl Db {
    async fn server((db_type, port): (DatabaseType, u16)) -> Self {
        assert_eq!(std::env::var("SQLMATE_SMOKE").as_deref(), Ok("1"));
        Self::open(
            json!({
                "db_type": db_type, "host": "127.0.0.1", "port": port,
                "username": "sqlmate_smoke", "database": "sqlmate_smoke"
            }),
            tempfile::tempdir().unwrap(),
        )
        .await
    }

    async fn sqlite() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.db");
        std::fs::File::create(&path).unwrap();
        Self::open(json!({ "db_type": "Sqlite", "database": path }), dir).await
    }

    async fn open(mut config: Value, dir: tempfile::TempDir) -> Self {
        let id = Uuid::new_v4();
        config.as_object_mut().unwrap().extend(
            json!({ "id": id, "name": "structure", "ssl_enabled": false, "ssh_enabled": false,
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
        Self { manager, id, _dir: dir }
    }

    async fn run(&self, sql: &str) {
        QueryEngine::execute_query(&self.manager, &self.id, sql, None, None)
            .await
            .unwrap_or_else(|error| panic!("{sql}: {error}"));
    }

    async fn structure(&self, table: &str) -> TableStructure {
        QueryEngine::get_table_structure(&self.manager, &self.id, table)
            .await
            .unwrap()
    }
}

fn unique(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}

fn column<'a>(structure: &'a TableStructure, name: &str) -> &'a TableColumnStructure {
    structure
        .columns
        .iter()
        .find(|column| column.name == name)
        .unwrap_or_else(|| panic!("no column {name}"))
}

fn index<'a>(structure: &'a TableStructure, name: &str) -> &'a TableIndexStructure {
    structure
        .indexes
        .iter()
        .find(|index| index.name == name)
        .unwrap_or_else(|| panic!("no index {name} in {:?}", structure.indexes))
}

#[tokio::test]
#[ignore = "requires SQLMATE_SMOKE=1 and the smoke Compose stack"]
async fn postgres_reports_exact_types_defaults_comments_indexes_and_actions() {
    let db = Db::server(POSTGRES).await;
    let (parent, table) = (unique("parent"), unique("child"));
    db.run(&format!("CREATE TABLE {parent} (id integer PRIMARY KEY)")).await;
    db.run(&format!(
        "CREATE TABLE {table} (
            id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
            name varchar(255) NOT NULL DEFAULT 'it''s',
            price numeric(10,2),
            tags text[],
            doubled integer GENERATED ALWAYS AS (id * 2) STORED,
            parent_id integer REFERENCES {parent}(id) ON DELETE CASCADE ON UPDATE SET NULL
        )"
    ))
    .await;
    db.run(&format!("COMMENT ON COLUMN {table}.name IS 'Display name'")).await;
    db.run(&format!("CREATE UNIQUE INDEX {table}_np ON {table} (price, name)")).await;
    db.run(&format!("CREATE INDEX {table}_lower ON {table} (lower(name))")).await;

    let structure = db.structure(&format!("\"public\".\"{table}\"")).await;

    let name = column(&structure, "name");
    assert_eq!(name.full_type, "character varying(255)");
    assert_eq!(name.data_type, "character varying", "existing field unchanged");
    assert_eq!(name.default_sql.as_deref(), Some("'it''s'::character varying"));
    assert_eq!(name.comment.as_deref(), Some("Display name"));
    assert_eq!(name.locked, None);
    assert_eq!(column(&structure, "price").full_type, "numeric(10,2)");
    assert_eq!(column(&structure, "tags").full_type, "text[]");
    assert_eq!(column(&structure, "id").extra.as_deref(), Some("identity always"));
    let doubled = column(&structure, "doubled");
    assert_eq!(doubled.extra.as_deref(), Some("generated"));
    assert!(doubled.locked.is_some());

    let unique_index = index(&structure, &format!("{table}_np"));
    assert_eq!(unique_index.columns, ["price", "name"]);
    assert!(unique_index.is_unique && !unique_index.is_primary);
    assert_eq!(unique_index.constraint, None);
    assert_eq!(index(&structure, &format!("{table}_lower")).columns, ["lower(name::text)"]);
    let primary = structure.indexes.iter().find(|index| index.is_primary).unwrap();
    assert_eq!(primary.columns, ["id"]);
    assert_eq!(primary.constraint.as_deref(), Some(primary.name.as_str()));

    let key = &structure.foreign_keys[0];
    assert_eq!(key.source_columns, ["parent_id"]);
    assert_eq!(key.on_delete.as_deref(), Some("CASCADE"));
    assert_eq!(key.on_update.as_deref(), Some("SET NULL"));

    db.run(&format!("DROP TABLE {table}; DROP TABLE {parent}")).await;
}

#[tokio::test]
async fn sqlite_reports_exact_types_defaults_indexes_and_actions() {
    let db = Db::sqlite().await;
    db.run("CREATE TABLE parent (id INTEGER PRIMARY KEY)").await;
    db.run(
        "CREATE TABLE child (
            code VARCHAR(40) NOT NULL DEFAULT 'x',
            parent_id INTEGER REFERENCES parent(id) ON DELETE CASCADE,
            PRIMARY KEY (code)
        )",
    )
    .await;
    db.run("CREATE INDEX child_parent ON child (parent_id, code)").await;

    let structure = db.structure("child").await;

    let code = column(&structure, "code");
    assert_eq!(code.full_type, "VARCHAR(40)");
    assert_eq!(code.default_sql.as_deref(), Some("'x'"));
    assert_eq!(code.locked, None);
    assert_eq!(index(&structure, "child_parent").columns, ["parent_id", "code"]);
    assert!(structure.indexes.iter().any(|index| index.is_primary && index.columns == ["code"]));
    let key = &structure.foreign_keys[0];
    assert_eq!(key.on_delete.as_deref(), Some("CASCADE"));
    assert_eq!(key.on_update.as_deref(), Some("NO ACTION"));
}
