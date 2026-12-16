//! The structure editor changes tables from what the structure readers report, so they must report
//! each table exactly. Server tests need the disposable smoke Compose stack and SQLMATE_SMOKE=1.
use serde_json::{json, Value};
use sqlmate_db_lib::core::connection_manager::ConnectionManager;
use sqlmate_db_lib::core::query_engine::QueryEngine;
use sqlmate_db_lib::core::structure_edit::{
    fingerprint, ColumnChange, ColumnDefinition, CreateTable, DefaultValue, IndexDefinition,
    StructureChange, StructureChangeSet,
};
use sqlmate_db_lib::core::{
    ConnectionConfig, DatabaseType, TableColumnStructure, TableIndexStructure, TableStructure,
};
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

    async fn duckdb() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.duckdb");
        duckdb::Connection::open(&path).unwrap();
        Self::open(json!({ "db_type": "DuckDb", "database": path }), dir).await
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

async fn mysql_reports_exact_definitions(server: (DatabaseType, u16)) {
    let db = Db::server(server).await;
    let (parent, table) = (unique("parent"), unique("child"));
    db.run(&format!("CREATE TABLE {parent} (id BIGINT UNSIGNED PRIMARY KEY)")).await;
    db.run(&format!(
        "CREATE TABLE {table} (
            id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
            name VARCHAR(40) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL DEFAULT 'it''s' COMMENT 'c',
            qty INT DEFAULT 0,
            note TEXT,
            token VARCHAR(36) DEFAULT (uuid()),
            updated TIMESTAMP(3) NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3),
            total BIGINT AS (qty * 2) VIRTUAL,
            pid BIGINT UNSIGNED,
            KEY name_id (name, id),
            CONSTRAINT {table}_fk FOREIGN KEY (pid) REFERENCES {parent}(id) ON DELETE CASCADE
        )"
    ))
    .await;

    // Read twice: indexes must come back in the same order every time.
    let structure = db.structure(&table).await;
    let again = db.structure(&table).await;
    let names = |structure: &TableStructure| {
        structure.indexes.iter().map(|index| index.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(names(&structure), names(&again));

    let id = column(&structure, "id");
    assert!(id.full_type.starts_with("bigint") && id.full_type.ends_with("unsigned"));
    assert_eq!(id.extra.as_deref(), Some("auto_increment"));
    assert_eq!((id.default_sql.as_deref(), id.locked.as_deref()), (None, None));

    let name = column(&structure, "name");
    assert_eq!(name.full_type, "varchar(40)");
    assert_eq!(name.default_sql.as_deref(), Some("'it''s'"));
    assert_eq!(name.charset.as_deref(), Some("utf8mb4"));
    assert_eq!(name.collation.as_deref(), Some("utf8mb4_bin"));
    assert_eq!(name.comment.as_deref(), Some("c"));
    assert_eq!(column(&structure, "qty").default_sql.as_deref(), Some("0"));
    let note = column(&structure, "note");
    assert_eq!((note.default_sql.as_deref(), note.comment.as_deref()), (None, None));
    let token = column(&structure, "token").default_sql.clone().unwrap();
    assert!(token == "(uuid())" || token == "uuid()", "{token}");
    let updated = column(&structure, "updated");
    assert_eq!(updated.default_sql.as_deref().map(str::to_lowercase).as_deref(), Some("current_timestamp(3)"));
    assert!(updated.extra.as_deref().unwrap().to_lowercase().contains("on update current_timestamp(3)"));
    assert_eq!(updated.locked, None);
    assert!(column(&structure, "total").locked.is_some());

    assert_eq!(index(&structure, "name_id").columns, ["name", "id"]);
    let primary = index(&structure, "PRIMARY");
    assert!(primary.is_primary && primary.is_unique);
    let key = &structure.foreign_keys[0];
    assert_eq!(key.on_delete.as_deref(), Some("CASCADE"));
    assert!(matches!(key.on_update.as_deref(), Some("NO ACTION" | "RESTRICT")));

    db.run(&format!("DROP TABLE {table}")).await;
    db.run(&format!("DROP TABLE {parent}")).await;
}

#[tokio::test]
#[ignore = "requires SQLMATE_SMOKE=1 and the smoke Compose stack"]
async fn mysql_reports_exact_types_defaults_attributes_and_actions() {
    mysql_reports_exact_definitions(MYSQL).await;
}

#[tokio::test]
#[ignore = "requires SQLMATE_SMOKE=1 and the smoke Compose stack"]
async fn mariadb_reports_exact_types_defaults_attributes_and_actions() {
    mysql_reports_exact_definitions(MARIADB).await;
}

#[tokio::test]
async fn duckdb_reports_exact_types_defaults_and_indexes() {
    let db = Db::duckdb().await;
    db.run("CREATE TABLE items (id INTEGER PRIMARY KEY, price DECIMAL(10,2) DEFAULT 1.5, name VARCHAR)").await;
    db.run("COMMENT ON COLUMN items.price IS 'Unit price'").await;
    db.run("CREATE INDEX items_name_price ON items (name, price)").await;

    let structure = db.structure("\"main\".\"items\"").await;

    let price = column(&structure, "price");
    assert_eq!(price.full_type, "DECIMAL(10,2)");
    assert_eq!(price.default_sql.as_deref(), Some("1.5"));
    assert_eq!(price.comment.as_deref(), Some("Unit price"));
    assert_eq!(index(&structure, "items_name_price").columns, ["name", "price"]);
}

// Applying changes.

impl Db {
    async fn change(&self, table: &str, changes: Vec<StructureChange>) -> anyhow::Result<()> {
        let base = fingerprint(&self.structure(table).await);
        let set = StructureChangeSet { table: table.into(), base, changes };
        QueryEngine::apply_structure_changes(&self.manager, &self.id, &set).await
    }
}

fn text_column(name: &str) -> ColumnDefinition {
    ColumnDefinition {
        name: name.into(),
        data_type: "varchar(20)".into(),
        nullable: true,
        default: DefaultValue::Literal { value: "none".into() },
        comment: None,
        identity: false,
    }
}

/// Create a table, then add, rename, change and drop columns and add and drop an index, reading
/// the structure back after each step.
async fn round_trip(db: &Db, table: &str, reference: &str) {
    let created = QueryEngine::create_table(&db.manager, &db.id, &CreateTable {
        schema: None,
        name: table.into(),
        columns: vec![
            ColumnDefinition { name: "id".into(), data_type: "integer".into(), nullable: false, default: DefaultValue::None, comment: None, identity: false },
            text_column("label"),
        ],
        primary_key: vec!["id".into()],
        indexes: vec![IndexDefinition { name: format!("{table}_label"), columns: vec!["label".into()], unique: false }],
        foreign_keys: vec![],
    })
    .await
    .unwrap();
    assert_eq!(created, reference);
    let structure = db.structure(reference).await;
    assert_eq!(column(&structure, "label").default_sql.as_deref().map(|sql| sql.contains("'none'")), Some(true));

    db.change(reference, vec![
        StructureChange::DropIndex { name: format!("{table}_label") },
        StructureChange::AddColumn { column: text_column("extra") },
        StructureChange::RenameColumn { from: "label".into(), to: "title".into() },
        StructureChange::DropColumn { name: "extra".into() },
    ])
    .await
    .unwrap();
    let structure = db.structure(reference).await;
    let names: Vec<&str> = structure.columns.iter().map(|column| column.name.as_str()).collect();
    assert_eq!(names, ["id", "title"]);
    assert!(structure.indexes.iter().all(|index| index.name != format!("{table}_label")));

    db.change(reference, vec![StructureChange::AddIndex {
        index: IndexDefinition { name: format!("{table}_title"), columns: vec!["title".into()], unique: true },
    }])
    .await
    .unwrap();
    assert!(index(&db.structure(reference).await, &format!("{table}_title")).is_unique);
}

/// Change a column's type, nullability and default, and read it back.
async fn alter_round_trip(db: &Db, reference: &str) {
    alter_to(db, reference, "varchar(50)", "50").await;
}

async fn alter_to(db: &Db, reference: &str, data_type: &str, expected: &str) {
    db.change(reference, vec![StructureChange::AlterColumn(ColumnChange {
        name: "title".into(),
        data_type: Some(data_type.into()),
        nullable: Some(false),
        default: Some(DefaultValue::Literal { value: "x".into() }),
        comment: None,
    })])
    .await
    .unwrap();
    let structure = db.structure(reference).await;
    let title = column(&structure, "title");
    assert!(title.full_type.contains(expected), "{}", title.full_type);
    assert!(!title.is_nullable);
    assert!(title.default_sql.as_deref().unwrap().contains('x'));
}

#[tokio::test]
#[ignore = "requires SQLMATE_SMOKE=1 and the smoke Compose stack"]
async fn postgres_applies_structure_changes() {
    let db = Db::server(POSTGRES).await;
    let table = unique("edit");
    let reference = format!("\"public\".\"{table}\"");
    round_trip(&db, &table, &reference).await;
    alter_round_trip(&db, &reference).await;
    db.run(&format!("DROP TABLE {table}")).await;
}

#[tokio::test]
#[ignore = "requires SQLMATE_SMOKE=1 and the smoke Compose stack"]
async fn mysql_and_mariadb_apply_structure_changes() {
    for server in [MYSQL, MARIADB] {
        let db = Db::server(server).await;
        let table = unique("edit");
        round_trip(&db, &table, &table).await;
        alter_round_trip(&db, &table).await;
        db.run(&format!("DROP TABLE {table}")).await;
    }
}

#[tokio::test]
async fn sqlite_applies_structure_changes() {
    let db = Db::sqlite().await;
    round_trip(&db, "edit", "edit").await;
    let error = db.change("edit", vec![StructureChange::AlterColumn(ColumnChange { name: "title".into(), nullable: Some(false), ..Default::default() })]).await.unwrap_err();
    assert!(error.to_string().contains("rebuild"), "{error}");
}

#[tokio::test]
async fn duckdb_applies_structure_changes() {
    let db = Db::duckdb().await;
    let reference = "\"main\".\"edit\"";
    round_trip(&db, "edit", reference).await;
    db.change(reference, vec![StructureChange::DropIndex { name: "edit_title".into() }]).await.unwrap();
    // DuckDB ignores lengths, so change to a different type.
    alter_to(&db, reference, "VARCHAR[]", "VARCHAR[]").await;
}

/// Changing nullability makes MySQL restate the column; nothing else about it may change.
#[tokio::test]
#[ignore = "requires SQLMATE_SMOKE=1 and the smoke Compose stack"]
async fn mysql_keeps_column_attributes_when_restating_a_column() {
    for server in [MYSQL, MARIADB] {
        let db = Db::server(server).await;
        let table = unique("keep");
        db.run(&format!(
            "CREATE TABLE {table} (
                id BIGINT UNSIGNED AUTO_INCREMENT PRIMARY KEY,
                name VARCHAR(40) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL DEFAULT 'it''s' COMMENT 'c',
                updated TIMESTAMP(3) NULL DEFAULT CURRENT_TIMESTAMP(3) ON UPDATE CURRENT_TIMESTAMP(3)
            )"
        ))
        .await;
        let before = db.structure(&table).await;
        db.change(&table, vec![
            StructureChange::AlterColumn(ColumnChange { name: "name".into(), nullable: Some(true), ..Default::default() }),
            StructureChange::AlterColumn(ColumnChange { name: "updated".into(), comment: Some("Last change".into()), ..Default::default() }),
        ])
        .await
        .unwrap();
        let after = db.structure(&table).await;
        let (old, new) = (column(&before, "name"), column(&after, "name"));
        assert!(new.is_nullable);
        assert_eq!((&new.full_type, &new.charset, &new.collation, &new.default_sql, &new.comment),
                   (&old.full_type, &old.charset, &old.collation, &old.default_sql, &old.comment));
        let (old, new) = (column(&before, "updated"), column(&after, "updated"));
        assert_eq!((&new.full_type, &new.default_sql, &new.extra), (&old.full_type, &old.default_sql, &old.extra));
        assert_eq!(new.comment.as_deref(), Some("Last change"));
        db.change(&table, vec![StructureChange::AlterColumn(ColumnChange { name: "id".into(), comment: Some("Key".into()), ..Default::default() })])
            .await
            .unwrap();
        assert_eq!(column(&db.structure(&table).await, "id").extra.as_deref(), Some("auto_increment"));
        db.run(&format!("DROP TABLE {table}")).await;
    }
}

/// The second statement fails, so the first must not stay applied.
async fn failed_change_leaves_nothing(db: &Db, reference: &str) {
    let error = db
        .change(reference, vec![
            StructureChange::AddColumn { column: text_column("kept") },
            StructureChange::AddIndex { index: IndexDefinition { name: "bad".into(), columns: vec!["title".into()], unique: true } },
        ])
        .await
        .unwrap_err();
    assert!(!error.to_string().is_empty());
    let structure = db.structure(reference).await;
    assert!(structure.columns.iter().all(|column| column.name != "kept"), "first statement stayed applied");
}

#[tokio::test]
#[ignore = "requires SQLMATE_SMOKE=1 and the smoke Compose stack"]
async fn postgres_rolls_back_a_failed_change() {
    let db = Db::server(POSTGRES).await;
    let table = unique("fail");
    db.run(&format!("CREATE TABLE {table} (id integer, title text); INSERT INTO {table} VALUES (1, 'a'), (2, 'a')")).await;
    failed_change_leaves_nothing(&db, &format!("\"public\".\"{table}\"")).await;
    db.run(&format!("DROP TABLE {table}")).await;
}

#[tokio::test]
async fn sqlite_and_duckdb_roll_back_a_failed_change() {
    let sqlite = Db::sqlite().await;
    sqlite.run("CREATE TABLE fail (id INTEGER, title TEXT); INSERT INTO fail VALUES (1, 'a'), (2, 'a')").await;
    failed_change_leaves_nothing(&sqlite, "fail").await;
    let duckdb = Db::duckdb().await;
    duckdb.run("CREATE TABLE fail (id INTEGER, title VARCHAR); INSERT INTO fail VALUES (1, 'a'), (2, 'a')").await;
    failed_change_leaves_nothing(&duckdb, "\"main\".\"fail\"").await;
}

#[tokio::test]
async fn a_change_made_from_an_older_structure_is_refused() {
    let db = Db::sqlite().await;
    db.run("CREATE TABLE t (id INTEGER, name TEXT)").await;
    let base = fingerprint(&db.structure("t").await);
    db.run("ALTER TABLE t ADD COLUMN other TEXT").await;
    let set = StructureChangeSet { table: "t".into(), base, changes: vec![StructureChange::DropColumn { name: "name".into() }] };
    let error = QueryEngine::apply_structure_changes(&db.manager, &db.id, &set).await.unwrap_err();
    assert!(error.to_string().contains("changed since"), "{error}");
    assert!(db.structure("t").await.columns.iter().any(|column| column.name == "name"));
}
