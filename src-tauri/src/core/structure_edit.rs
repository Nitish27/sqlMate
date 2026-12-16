//! Turns structure edits into SQL for one engine. Nothing in this module runs SQL.
//!
//! The SQL is made here, from a typed list of changes, so that the preview a person approves and
//! the statements that run are the same text, and so read-only checks live in one place.
use crate::core::dialect::{duckdb_table, Dialect};
use crate::core::{postgres_table, TableColumnStructure, TableIndexStructure, TableStructure};
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DefaultValue {
    /// No default.
    None,
    Null,
    /// Text that is quoted for the engine.
    Literal { value: String },
    /// SQL, such as `now()`, written as typed.
    Expression { sql: String },
}

fn no_default() -> DefaultValue {
    DefaultValue::None
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnDefinition {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    #[serde(default = "no_default")]
    pub default: DefaultValue,
    #[serde(default)]
    pub comment: Option<String>,
    /// Numbered by the database: identity on PostgreSQL, `AUTO_INCREMENT` on MySQL, the rowid
    /// alias on SQLite. Only when creating a table.
    #[serde(default)]
    pub identity: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexDefinition {
    pub name: String,
    pub columns: Vec<String>,
    #[serde(default)]
    pub unique: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForeignKeyDefinition {
    pub name: String,
    pub columns: Vec<String>,
    /// Named as the sidebar names tables, with the schema where engines have one.
    pub target_table: String,
    pub target_columns: Vec<String>,
    #[serde(default)]
    pub on_update: Option<String>,
    #[serde(default)]
    pub on_delete: Option<String>,
}

/// Fields left out stay as they are. `comment: Some("")` removes the comment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColumnChange {
    pub name: String,
    #[serde(default)]
    pub data_type: Option<String>,
    #[serde(default)]
    pub nullable: Option<bool>,
    #[serde(default)]
    pub default: Option<DefaultValue>,
    #[serde(default)]
    pub comment: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StructureChange {
    AddColumn { column: ColumnDefinition },
    RenameColumn { from: String, to: String },
    AlterColumn(ColumnChange),
    DropColumn { name: String },
    /// Replaces the primary key, if there is one.
    SetPrimaryKey { columns: Vec<String> },
    DropPrimaryKey,
    AddIndex { index: IndexDefinition },
    DropIndex { name: String },
    AddForeignKey { key: ForeignKeyDefinition },
    DropForeignKey { name: String },
}

impl StructureChange {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::AddColumn { .. } => "add_column",
            Self::RenameColumn { .. } => "rename_column",
            Self::AlterColumn(_) => "alter_column",
            Self::DropColumn { .. } => "drop_column",
            Self::SetPrimaryKey { .. } => "set_primary_key",
            Self::DropPrimaryKey => "drop_primary_key",
            Self::AddIndex { .. } => "add_index",
            Self::DropIndex { .. } => "drop_index",
            Self::AddForeignKey { .. } => "add_foreign_key",
            Self::DropForeignKey { .. } => "drop_foreign_key",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructureChangeSet {
    /// Named as the sidebar names tables.
    pub table: String,
    /// `fingerprint` of the structure the edits started from.
    pub base: String,
    pub changes: Vec<StructureChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTable {
    /// PostgreSQL and DuckDB only; their default schema when left out.
    #[serde(default)]
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<ColumnDefinition>,
    #[serde(default)]
    pub primary_key: Vec<String>,
    #[serde(default)]
    pub indexes: Vec<IndexDefinition>,
    #[serde(default)]
    pub foreign_keys: Vec<ForeignKeyDefinition>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Plan {
    /// The table, named as the sidebar names tables.
    pub table: String,
    pub statements: Vec<String>,
    pub warnings: Vec<String>,
    /// What will be deleted, for the confirmation that always precedes a drop.
    pub drops: Vec<String>,
}

/// The changes each engine allows, keyed by engine name. The interface reads the same file.
static SUPPORT: LazyLock<HashMap<String, Vec<String>>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../src/shared/structure-edits.json")).expect("checked by a test")
});

pub fn plan(dialect: Dialect, live: &TableStructure, set: &StructureChangeSet) -> Result<Plan> {
    if set.changes.is_empty() {
        bail!("There are no changes to apply.");
    }
    for change in &set.changes {
        allowed(dialect, change.kind())?;
    }
    // Drops first, then columns, then the primary key, indexes and foreign keys, so that each
    // step sees the table the earlier steps leave. Column changes keep the order they were made.
    let mut ordered: Vec<&StructureChange> = set.changes.iter().collect();
    ordered.sort_by_key(|change| phase(change));

    let mut working = Working::new(live);
    let mut plan = Plan { table: set.table.clone(), ..Plan::default() };
    if dialect == Dialect::MySql {
        plan.warnings.push("MySQL applies schema changes immediately; they cannot be rolled back.".into());
    }
    let mut steps = Vec::new();
    for change in ordered {
        steps.push(working.step(dialect, change, &mut plan)?);
    }
    let table = dialect.table(&set.table);
    plan.statements = match dialect {
        Dialect::MySql => mysql_statements(&table, live, steps),
        _ => separate_statements(dialect, &set.table, &table, steps),
    };
    Ok(plan)
}

pub fn plan_create(dialect: Dialect, spec: &CreateTable) -> Result<Plan> {
    allowed(dialect, "create_table")?;
    valid_name(&spec.name, "table")?;
    let schema = spec.schema.as_deref().map(str::trim).filter(|schema| !schema.is_empty());
    let reference = match dialect {
        Dialect::Postgres => postgres_table::encode(schema.unwrap_or("public"), &spec.name),
        Dialect::DuckDb => postgres_table::encode(schema.unwrap_or("main"), &spec.name),
        _ if schema.is_some() => bail!("{} has no schemas. Leave the schema empty.", label(dialect)),
        _ => spec.name.clone(),
    };
    let table = dialect.table(&reference);
    if spec.columns.is_empty() {
        bail!("Add at least one column.");
    }
    let mut names = Vec::new();
    for column in &spec.columns {
        check_column(dialect, column)?;
        if names.contains(&column.name) {
            bail!("There are two columns named \"{}\".", column.name);
        }
        names.push(column.name.clone());
    }
    let existing = |columns: &[String], what: &str| -> Result<()> {
        if columns.is_empty() {
            bail!("Choose at least one column for the {what}.");
        }
        for column in columns {
            if !names.contains(column) {
                bail!("Column \"{column}\" does not exist.");
            }
        }
        Ok(())
    };
    if !spec.primary_key.is_empty() {
        existing(&spec.primary_key, "primary key")?;
    }
    let numbered: Vec<&ColumnDefinition> = spec.columns.iter().filter(|column| column.identity).collect();
    if numbered.len() > 1 {
        bail!("Only one column can be numbered by the database.");
    }
    if let Some(column) = numbered.first() {
        if column.default != DefaultValue::None {
            bail!("A numbered column cannot also have a default.");
        }
        match dialect {
            Dialect::DuckDb => bail!("DuckDB numbers rows with a sequence, which SqlMate cannot create yet. Turn off numbering for \"{}\".", column.name),
            Dialect::Sqlite if spec.primary_key != [column.name.clone()] || !column.data_type.trim().eq_ignore_ascii_case("INTEGER") =>
                bail!("On SQLite, a numbered column must have the type INTEGER and be the only primary key column."),
            Dialect::MySql if !spec.primary_key.contains(&column.name) =>
                bail!("On MySQL, a numbered column must be part of the primary key."),
            _ => {}
        }
    }
    for index in &spec.indexes {
        valid_name(&index.name, "index")?;
        existing(&index.columns, "index")?;
    }
    for key in &spec.foreign_keys {
        check_foreign_key(key, &names)?;
    }

    let mut lines: Vec<String> = spec.columns.iter().map(|column| column_sql(dialect, column)).collect();
    if !spec.primary_key.is_empty() {
        lines.push(format!("PRIMARY KEY ({})", list(dialect, &spec.primary_key)));
    }
    if dialect == Dialect::MySql {
        for index in &spec.indexes {
            lines.push(format!("{}INDEX {} ({})", if index.unique { "UNIQUE " } else { "" }, dialect.identifier(&index.name), list(dialect, &index.columns)));
        }
    }
    for key in &spec.foreign_keys {
        lines.push(foreign_key_sql(dialect, key));
    }
    let mut plan = Plan { table: reference, ..Plan::default() };
    plan.statements.push(format!("CREATE TABLE {table} (\n  {}\n)", lines.join(",\n  ")));
    if dialect != Dialect::MySql {
        for index in &spec.indexes {
            plan.statements.push(create_index_sql(dialect, &table, index));
        }
        for column in &spec.columns {
            if let Some(comment) = column.comment.as_deref().filter(|comment| !comment.is_empty()) {
                plan.statements.push(comment_sql(dialect, &table, &column.name, comment));
            }
        }
    }
    Ok(plan)
}

/// Identifies a structure, so edits made from an older copy are refused. Not a security check.
pub fn fingerprint(structure: &TableStructure) -> String {
    let mut indexes = structure.indexes.clone();
    indexes.sort_by(|a, b| a.name.cmp(&b.name));
    let mut keys = structure.foreign_keys.clone();
    keys.sort_by(|a, b| a.name.cmp(&b.name));
    let text = serde_json::to_string(&(&structure.columns, &indexes, &keys)).unwrap_or_default();
    // FNV-1a, 64 bits.
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

const ACTIONS: [&str; 5] = ["CASCADE", "SET NULL", "SET DEFAULT", "RESTRICT", "NO ACTION"];

fn engine(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres => "Postgres",
        Dialect::MySql => "MySql",
        Dialect::Sqlite => "Sqlite",
        Dialect::DuckDb => "DuckDb",
    }
}

fn label(dialect: Dialect) -> &'static str {
    match dialect {
        Dialect::Postgres => "PostgreSQL",
        Dialect::MySql => "MySQL",
        Dialect::Sqlite => "SQLite",
        Dialect::DuckDb => "DuckDB",
    }
}

fn allowed(dialect: Dialect, kind: &str) -> Result<()> {
    if SUPPORT.get(engine(dialect)).is_some_and(|kinds| kinds.iter().any(|known| known == kind)) {
        return Ok(());
    }
    bail!(match (dialect, kind) {
        (Dialect::Sqlite, _) => "SQLite can only make this change by rebuilding the table, which SqlMate does not do yet.",
        (Dialect::DuckDb, "add_foreign_key" | "drop_foreign_key") => "DuckDB cannot add or drop foreign keys on an existing table.",
        (Dialect::DuckDb, "drop_primary_key") => "DuckDB cannot drop a primary key.",
        _ => "This database does not support this change.",
    })
}

fn phase(change: &StructureChange) -> u8 {
    match change {
        // A foreign key can depend on an index, so it goes first.
        StructureChange::DropForeignKey { .. } => 0,
        StructureChange::DropIndex { .. } | StructureChange::DropPrimaryKey => 1,
        StructureChange::AddColumn { .. } | StructureChange::RenameColumn { .. } | StructureChange::AlterColumn(_) | StructureChange::DropColumn { .. } => 2,
        StructureChange::SetPrimaryKey { .. } => 3,
        StructureChange::AddIndex { .. } => 4,
        StructureChange::AddForeignKey { .. } => 5,
    }
}

/// A change after checking, with what was known about the table at that point.
enum Step<'a> {
    AddColumn(ColumnDefinition),
    Rename { from: String, to: String, live: Option<&'a TableColumnStructure> },
    Alter { change: ColumnChange, live: &'a TableColumnStructure },
    DropColumn { name: String, live: Option<&'a TableColumnStructure> },
    /// `replaces` is the constraint of the primary key being replaced, if there is one.
    SetPrimaryKey { columns: Vec<String>, replaces: Option<Option<String>> },
    DropPrimaryKey { constraint: Option<String> },
    AddIndex(IndexDefinition),
    DropIndex(TableIndexStructure),
    AddForeignKey(ForeignKeyDefinition),
    DropForeignKey(String),
}

struct WorkingColumn<'a> {
    name: String,
    live: Option<&'a TableColumnStructure>,
}

/// The table as it will be after the changes checked so far.
struct Working<'a> {
    columns: Vec<WorkingColumn<'a>>,
    indexes: Vec<TableIndexStructure>,
    foreign_keys: Vec<String>,
    primary_key: Vec<String>,
    primary_constraint: Option<String>,
}

impl<'a> Working<'a> {
    fn new(live: &'a TableStructure) -> Self {
        Self {
            columns: live.columns.iter().map(|column| WorkingColumn { name: column.name.clone(), live: Some(column) }).collect(),
            indexes: live.indexes.clone(),
            foreign_keys: live.foreign_keys.iter().map(|key| key.name.clone()).collect(),
            primary_key: live.columns.iter().filter(|column| column.is_primary_key).map(|column| column.name.clone()).collect(),
            primary_constraint: live.indexes.iter().find(|index| index.is_primary).and_then(|index| index.constraint.clone()),
        }
    }

    fn position(&self, name: &str) -> Result<usize> {
        self.columns
            .iter()
            .position(|column| column.name == name)
            .ok_or_else(|| anyhow!("Column \"{name}\" does not exist."))
    }

    fn absent(&self, name: &str) -> Result<()> {
        if self.columns.iter().any(|column| column.name == name) {
            bail!("A column named \"{name}\" already exists.");
        }
        Ok(())
    }

    fn existing(&self, columns: &[String], what: &str) -> Result<()> {
        if columns.is_empty() {
            bail!("Choose at least one column for the {what}.");
        }
        for column in columns {
            self.position(column)?;
        }
        Ok(())
    }

    /// DuckDB refuses these changes while any index depends on the table.
    fn duckdb_unindexed(&self, dialect: Dialect) -> Result<()> {
        if dialect == Dialect::DuckDb && !self.indexes.is_empty() {
            bail!("DuckDB cannot rename, drop or change the type of a column while the table has an index. Drop the table's indexes in the same change, then add them again afterwards.");
        }
        Ok(())
    }

    fn step(&mut self, dialect: Dialect, change: &StructureChange, plan: &mut Plan) -> Result<Step<'a>> {
        Ok(match change {
            StructureChange::AddColumn { column } => {
                check_column(dialect, column)?;
                self.absent(&column.name)?;
                if column.identity {
                    bail!("A column numbered by the database can only be added when creating a table.");
                }
                if dialect == Dialect::Sqlite {
                    if !column.nullable && matches!(column.default, DefaultValue::None | DefaultValue::Null) {
                        bail!("SQLite needs a default value to add a NOT NULL column.");
                    }
                    if matches!(&column.default, DefaultValue::Expression { sql } if !constant_word(sql)) {
                        bail!("SQLite cannot add a column whose default is an expression.");
                    }
                }
                self.columns.push(WorkingColumn { name: column.name.clone(), live: None });
                Step::AddColumn(column.clone())
            }
            StructureChange::RenameColumn { from, to } => {
                valid_name(to, "column")?;
                let position = self.position(from)?;
                self.absent(to)?;
                self.duckdb_unindexed(dialect)?;
                let live = self.columns[position].live;
                self.columns[position].name = to.clone();
                for name in self.primary_key.iter_mut().chain(self.indexes.iter_mut().flat_map(|index| index.columns.iter_mut())) {
                    if name == from {
                        *name = to.clone();
                    }
                }
                Step::Rename { from: from.clone(), to: to.clone(), live }
            }
            StructureChange::AlterColumn(column) => {
                let position = self.position(&column.name)?;
                let live = self.columns[position]
                    .live
                    .ok_or_else(|| anyhow!("Column \"{}\" is new; change its definition before applying.", column.name))?;
                let definition = column.data_type.is_some() || column.nullable.is_some() || column.default.is_some();
                if !definition && column.comment.is_none() {
                    bail!("Nothing to change for column \"{}\".", column.name);
                }
                if let Some(reason) = &live.locked {
                    if definition || dialect == Dialect::MySql {
                        bail!("{reason}");
                    }
                }
                if let Some(data_type) = &column.data_type {
                    valid_type(data_type)?;
                    self.duckdb_unindexed(dialect)?;
                    plan.warnings.push(format!(
                        "Changing the type of \"{}\" may fail or change values, and rewrites the table: a large table can be locked for a long time.",
                        column.name
                    ));
                }
                if let Some(default) = &column.default {
                    valid_default(default)?;
                }
                if column.nullable == Some(false) && live.is_nullable {
                    plan.warnings.push(format!("Making \"{}\" NOT NULL fails if it has NULL values.", column.name));
                }
                if column.comment.as_deref().is_some_and(|comment| !comment.is_empty()) && dialect == Dialect::Sqlite {
                    bail!("SQLite has no column comments.");
                }
                Step::Alter { change: column.clone(), live }
            }
            StructureChange::DropColumn { name } => {
                let position = self.position(name)?;
                self.duckdb_unindexed(dialect)?;
                let live = self.columns.remove(position).live;
                self.primary_key.retain(|column| column != name);
                self.indexes.retain(|index| !index.columns.contains(name));
                plan.warnings.push(format!("Dropping column \"{name}\" deletes the data in it."));
                plan.drops.push(format!("column \"{name}\""));
                Step::DropColumn { name: name.clone(), live }
            }
            StructureChange::SetPrimaryKey { columns } => {
                self.existing(columns, "primary key")?;
                let replaces = (!self.primary_key.is_empty()).then(|| self.primary_constraint.clone());
                match (&replaces, dialect) {
                    (Some(_), Dialect::DuckDb) => bail!("DuckDB cannot replace an existing primary key."),
                    (Some(None), Dialect::Postgres) => bail!("The current primary key could not be identified. Reload the table and try again."),
                    _ => {}
                }
                self.primary_key = columns.clone();
                Step::SetPrimaryKey { columns: columns.clone(), replaces }
            }
            StructureChange::DropPrimaryKey => {
                if self.primary_key.is_empty() {
                    bail!("The table has no primary key.");
                }
                if dialect == Dialect::Postgres && self.primary_constraint.is_none() {
                    bail!("The current primary key could not be identified. Reload the table and try again.");
                }
                self.primary_key.clear();
                self.indexes.retain(|index| !index.is_primary);
                plan.drops.push("primary key".into());
                Step::DropPrimaryKey { constraint: self.primary_constraint.clone() }
            }
            StructureChange::AddIndex { index } => {
                valid_name(&index.name, "index")?;
                if self.indexes.iter().any(|existing| existing.name == index.name) {
                    bail!("An index named \"{}\" already exists.", index.name);
                }
                self.existing(&index.columns, "index")?;
                self.indexes.push(TableIndexStructure {
                    name: index.name.clone(),
                    columns: index.columns.clone(),
                    is_unique: index.unique,
                    ..Default::default()
                });
                Step::AddIndex(index.clone())
            }
            StructureChange::DropIndex { name } => {
                let position = self
                    .indexes
                    .iter()
                    .position(|index| &index.name == name)
                    .ok_or_else(|| anyhow!("Index \"{name}\" does not exist."))?;
                let index = self.indexes[position].clone();
                if index.is_primary {
                    bail!("Index \"{name}\" belongs to the primary key. Drop the primary key instead.");
                }
                if dialect == Dialect::Sqlite && name.starts_with("sqlite_autoindex_") {
                    bail!("SQLite made this index for a UNIQUE or PRIMARY KEY constraint and only removes it by rebuilding the table.");
                }
                self.indexes.remove(position);
                plan.drops.push(format!("index \"{name}\""));
                Step::DropIndex(index)
            }
            StructureChange::AddForeignKey { key } => {
                let names: Vec<String> = self.columns.iter().map(|column| column.name.clone()).collect();
                check_foreign_key(key, &names)?;
                if self.foreign_keys.contains(&key.name) {
                    bail!("A foreign key named \"{}\" already exists.", key.name);
                }
                self.foreign_keys.push(key.name.clone());
                Step::AddForeignKey(key.clone())
            }
            StructureChange::DropForeignKey { name } => {
                let position = self
                    .foreign_keys
                    .iter()
                    .position(|key| key == name)
                    .ok_or_else(|| anyhow!("Foreign key \"{name}\" does not exist."))?;
                self.foreign_keys.remove(position);
                plan.drops.push(format!("foreign key \"{name}\""));
                Step::DropForeignKey(name.clone())
            }
        })
    }
}

/// PostgreSQL, SQLite and DuckDB: one statement per action, all run in one transaction.
fn separate_statements(dialect: Dialect, reference: &str, table: &str, steps: Vec<Step>) -> Vec<String> {
    let alter = |clause: String| format!("ALTER TABLE {table} {clause}");
    let id = |name: &str| dialect.identifier(name);
    let mut statements = Vec::new();
    for step in steps {
        match step {
            Step::AddColumn(column) => {
                statements.push(alter(format!("ADD COLUMN {}", column_sql(dialect, &column))));
                if let Some(comment) = column.comment.as_deref().filter(|comment| !comment.is_empty()) {
                    statements.push(comment_sql(dialect, table, &column.name, comment));
                }
            }
            Step::Rename { from, to, .. } => statements.push(alter(format!("RENAME COLUMN {} TO {}", id(&from), id(&to)))),
            Step::Alter { change, .. } => {
                let column = format!("ALTER COLUMN {}", id(&change.name));
                if let Some(data_type) = &change.data_type {
                    statements.push(alter(format!("{column} TYPE {}", data_type.trim())));
                }
                if let Some(nullable) = change.nullable {
                    statements.push(alter(format!("{column} {} NOT NULL", if nullable { "DROP" } else { "SET" })));
                }
                if let Some(default) = &change.default {
                    statements.push(alter(match default_sql(dialect, default) {
                        Some(sql) => format!("{column} SET DEFAULT {sql}"),
                        None => format!("{column} DROP DEFAULT"),
                    }));
                }
                if let Some(comment) = &change.comment {
                    statements.push(comment_sql(dialect, table, &change.name, comment));
                }
            }
            Step::DropColumn { name, .. } => statements.push(alter(format!("DROP COLUMN {}", id(&name)))),
            Step::SetPrimaryKey { columns, replaces } => {
                if let Some(Some(constraint)) = replaces {
                    statements.push(alter(format!("DROP CONSTRAINT {}", id(&constraint))));
                }
                statements.push(alter(format!("ADD PRIMARY KEY ({})", list(dialect, &columns))));
            }
            Step::DropPrimaryKey { constraint } => {
                statements.push(alter(format!("DROP CONSTRAINT {}", id(&constraint.unwrap_or_default()))));
            }
            Step::AddIndex(index) => statements.push(create_index_sql(dialect, table, &index)),
            Step::DropIndex(index) => statements.push(match (&index.constraint, dialect) {
                (Some(constraint), Dialect::Postgres) => alter(format!("DROP CONSTRAINT {}", id(constraint))),
                (_, Dialect::Postgres) => format!("DROP INDEX {}", postgres_table::encode(&postgres_table::parts(reference).0, &index.name)),
                (_, Dialect::DuckDb) => format!("DROP INDEX {}", postgres_table::encode(&duckdb_table(reference).0, &index.name)),
                _ => format!("DROP INDEX {}", id(&index.name)),
            }),
            Step::AddForeignKey(key) => statements.push(alter(format!("ADD {}", foreign_key_sql(dialect, &key)))),
            Step::DropForeignKey(name) => statements.push(alter(format!("DROP CONSTRAINT {}", id(&name)))),
        }
    }
    statements
}

/// What a `CHANGE COLUMN` must say about one existing MySQL column.
struct MySqlColumn<'a> {
    live: &'a TableColumnStructure,
    name: String,
    change: ColumnChange,
    /// Needs `CHANGE COLUMN`, which restates the whole definition.
    restate: bool,
    dropped: bool,
}

/// MySQL and MariaDB: one `ALTER TABLE`, which the server applies completely or not at all.
fn mysql_statements(table: &str, live: &TableStructure, steps: Vec<Step>) -> Vec<String> {
    let dialect = Dialect::MySql;
    let id = |name: &str| dialect.identifier(name);
    let mut columns: Vec<MySqlColumn> = live
        .columns
        .iter()
        .map(|column| MySqlColumn { live: column, name: column.name.clone(), change: ColumnChange::default(), restate: false, dropped: false })
        .collect();
    let find = |columns: &mut Vec<MySqlColumn<'_>>, live: &TableColumnStructure| columns.iter().position(|column| column.live.name == live.name);
    let mut added: Vec<ColumnDefinition> = Vec::new();
    let (mut drops, mut primary, mut indexes, mut keys) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for step in steps {
        match step {
            Step::AddColumn(column) => added.push(column),
            Step::Rename { from, to, live } => match live.and_then(|live| find(&mut columns, live)) {
                Some(position) => {
                    let column = &mut columns[position];
                    column.name = to;
                    column.restate |= column.live.locked.is_none();
                }
                None => {
                    if let Some(column) = added.iter_mut().find(|column| column.name == from) {
                        column.name = to;
                    }
                }
            },
            Step::Alter { change, live } => {
                if let Some(position) = find(&mut columns, live) {
                    let column = &mut columns[position];
                    let merged = &mut column.change;
                    merged.data_type = change.data_type.or(merged.data_type.take());
                    merged.nullable = change.nullable.or(merged.nullable);
                    merged.default = change.default.or(merged.default.take());
                    merged.comment = change.comment.or(merged.comment.take());
                    column.restate = true;
                }
            }
            Step::DropColumn { name, live } => match live.and_then(|live| find(&mut columns, live)) {
                Some(position) => columns[position].dropped = true,
                None => added.retain(|column| column.name != name),
            },
            Step::SetPrimaryKey { columns: key, replaces } => {
                if replaces.is_some() {
                    drops.push("DROP PRIMARY KEY".to_string());
                }
                primary.push(format!("ADD PRIMARY KEY ({})", list(dialect, &key)));
            }
            Step::DropPrimaryKey { .. } => drops.push("DROP PRIMARY KEY".to_string()),
            Step::AddIndex(index) => indexes.push(format!(
                "ADD {}INDEX {} ({})",
                if index.unique { "UNIQUE " } else { "" },
                id(&index.name),
                list(dialect, &index.columns)
            )),
            Step::DropIndex(index) => drops.push(format!("DROP INDEX {}", id(&index.name))),
            Step::AddForeignKey(key) => keys.push(format!("ADD {}", foreign_key_sql(dialect, &key))),
            Step::DropForeignKey(name) => drops.push(format!("DROP FOREIGN KEY {}", id(&name))),
        }
    }
    let mut clauses = drops;
    clauses.extend(columns.iter().filter(|column| column.dropped).map(|column| format!("DROP COLUMN {}", id(&column.live.name))));
    for column in columns.iter().filter(|column| !column.dropped) {
        if column.restate {
            clauses.push(format!("CHANGE COLUMN {} {}", id(&column.live.name), mysql_definition(column)));
        } else if column.name != column.live.name {
            clauses.push(format!("RENAME COLUMN {} TO {}", id(&column.live.name), id(&column.name)));
        }
    }
    clauses.extend(added.iter().map(|column| format!("ADD COLUMN {}", column_sql(dialect, column))));
    clauses.extend(primary);
    clauses.extend(indexes);
    clauses.extend(keys);
    vec![format!("ALTER TABLE {table}\n  {}", clauses.join(",\n  "))]
}

/// The whole definition of an existing MySQL column, keeping everything not being changed.
fn mysql_definition(column: &MySqlColumn) -> String {
    let (live, change, dialect) = (column.live, &column.change, Dialect::MySql);
    let live_type = if live.full_type.is_empty() { &live.data_type } else { &live.full_type };
    let data_type = change.data_type.as_deref().map(str::trim).unwrap_or(live_type);
    let mut sql = format!("{} {data_type}", dialect.identifier(&column.name));
    if data_type.eq_ignore_ascii_case(live_type) {
        if let Some(charset) = &live.charset {
            sql += &format!(" CHARACTER SET {charset}");
        }
        if let Some(collation) = &live.collation {
            sql += &format!(" COLLATE {collation}");
        }
    }
    sql += if change.nullable.unwrap_or(live.is_nullable) { " NULL" } else { " NOT NULL" };
    let default = match &change.default {
        Some(default) => default_sql(dialect, default),
        None => live.default_sql.clone(),
    };
    if let Some(default) = default {
        sql += &format!(" DEFAULT {default}");
    }
    let extra = live.extra.as_deref().unwrap_or("");
    let lower = extra.to_ascii_lowercase();
    if lower.contains("auto_increment") {
        sql += " AUTO_INCREMENT";
    }
    if let Some(start) = lower.find("on update ") {
        let after = &extra[start + "on update ".len()..];
        let end = after.find(char::is_whitespace).unwrap_or(after.len());
        sql += &format!(" ON UPDATE {}", &after[..end]);
    }
    let comment = match &change.comment {
        Some(comment) => Some(comment.as_str()),
        None => live.comment.as_deref(),
    };
    if let Some(comment) = comment.filter(|comment| !comment.is_empty()) {
        sql += &format!(" COMMENT {}", dialect.string(comment));
    }
    sql
}

fn column_sql(dialect: Dialect, column: &ColumnDefinition) -> String {
    let mut sql = format!(
        "{} {} {}",
        dialect.identifier(&column.name),
        column.data_type.trim(),
        if column.nullable { "NULL" } else { "NOT NULL" }
    );
    if let Some(default) = default_sql(dialect, &column.default) {
        sql += &format!(" DEFAULT {default}");
    }
    if column.identity {
        match dialect {
            Dialect::Postgres => sql += " GENERATED BY DEFAULT AS IDENTITY",
            Dialect::MySql => sql += " AUTO_INCREMENT",
            // An INTEGER primary key is SQLite's rowid, which numbers rows already.
            _ => {}
        }
    }
    if dialect == Dialect::MySql {
        if let Some(comment) = column.comment.as_deref().filter(|comment| !comment.is_empty()) {
            sql += &format!(" COMMENT {}", dialect.string(comment));
        }
    }
    sql
}

fn default_sql(dialect: Dialect, default: &DefaultValue) -> Option<String> {
    match default {
        DefaultValue::None => None,
        DefaultValue::Null => Some("NULL".into()),
        DefaultValue::Literal { value } => Some(dialect.string(value)),
        DefaultValue::Expression { sql } => {
            let sql = sql.trim();
            let wrapped = sql.starts_with('(') && sql.ends_with(')');
            // MySQL and SQLite accept an expression default only in parentheses.
            Some(if matches!(dialect, Dialect::MySql | Dialect::Sqlite) && !wrapped && !constant_word(sql) {
                format!("({sql})")
            } else {
                sql.to_string()
            })
        }
    }
}

/// A default every engine accepts without parentheses: a number, quoted text or a keyword.
fn constant_word(sql: &str) -> bool {
    let sql = sql.trim();
    let upper = sql.to_ascii_uppercase();
    sql.parse::<f64>().is_ok()
        || (sql.len() >= 2 && sql.starts_with('\'') && sql.ends_with('\''))
        || ["NULL", "TRUE", "FALSE", "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP"].contains(&upper.as_str())
        || upper
            .strip_prefix("CURRENT_TIMESTAMP(")
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|digits| digits.chars().all(|ch| ch.is_ascii_digit()))
}

fn comment_sql(dialect: Dialect, table: &str, column: &str, comment: &str) -> String {
    let value = if comment.is_empty() { "NULL".to_string() } else { dialect.string(comment) };
    format!("COMMENT ON COLUMN {table}.{} IS {value}", dialect.identifier(column))
}

fn create_index_sql(dialect: Dialect, table: &str, index: &IndexDefinition) -> String {
    format!(
        "CREATE {}INDEX {} ON {table} ({})",
        if index.unique { "UNIQUE " } else { "" },
        dialect.identifier(&index.name),
        list(dialect, &index.columns)
    )
}

fn foreign_key_sql(dialect: Dialect, key: &ForeignKeyDefinition) -> String {
    let mut sql = format!(
        "CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({})",
        dialect.identifier(&key.name),
        list(dialect, &key.columns),
        dialect.table(key.target_table.trim()),
        list(dialect, &key.target_columns)
    );
    for (event, action) in [("UPDATE", &key.on_update), ("DELETE", &key.on_delete)] {
        if let Some(action) = action.as_deref().map(|action| action.trim().to_ascii_uppercase()) {
            sql += &format!(" ON {event} {action}");
        }
    }
    sql
}

fn list(dialect: Dialect, names: &[String]) -> String {
    names.iter().map(|name| dialect.identifier(name)).collect::<Vec<_>>().join(", ")
}

fn check_column(dialect: Dialect, column: &ColumnDefinition) -> Result<()> {
    valid_name(&column.name, "column")?;
    valid_type(&column.data_type)?;
    valid_default(&column.default)?;
    if dialect == Dialect::Sqlite && column.comment.as_deref().is_some_and(|comment| !comment.is_empty()) {
        bail!("SQLite has no column comments. Remove the comment from \"{}\".", column.name);
    }
    Ok(())
}

fn check_foreign_key(key: &ForeignKeyDefinition, columns: &[String]) -> Result<()> {
    valid_name(&key.name, "foreign key")?;
    if key.columns.is_empty() {
        bail!("Choose at least one column for foreign key \"{}\".", key.name);
    }
    for column in &key.columns {
        if !columns.contains(column) {
            bail!("Column \"{column}\" does not exist.");
        }
    }
    if key.target_table.trim().is_empty() {
        bail!("Choose the table foreign key \"{}\" refers to.", key.name);
    }
    if key.target_columns.len() != key.columns.len() {
        bail!("Foreign key \"{}\" needs one referenced column for each of its columns.", key.name);
    }
    for column in &key.target_columns {
        valid_name(column, "referenced column")?;
    }
    for action in [&key.on_update, &key.on_delete].into_iter().flatten() {
        if !ACTIONS.contains(&action.trim().to_ascii_uppercase().as_str()) {
            bail!("\"{action}\" is not a foreign-key action. Use CASCADE, SET NULL, SET DEFAULT, RESTRICT or NO ACTION.");
        }
    }
    Ok(())
}

fn valid_name(name: &str, what: &str) -> Result<()> {
    if name.trim().is_empty() {
        bail!("Enter a {what} name.");
    }
    if name.contains('\0') {
        bail!("The {what} name contains a NUL character.");
    }
    if name != name.trim() {
        bail!("The {what} name \"{name}\" starts or ends with a space.");
    }
    Ok(())
}

/// Types are written into the SQL as typed, so only plain type syntax is accepted.
fn valid_type(data_type: &str) -> Result<()> {
    if data_type.trim().is_empty() {
        bail!("Enter a type for the column.");
    }
    let refuse = || anyhow!("\"{data_type}\" is not a type SqlMate can write. Use letters, digits, spaces and parentheses, such as varchar(255).");
    let (mut depth, mut quoted) = (0i32, false);
    let mut chars = data_type.chars().peekable();
    while let Some(ch) = chars.next() {
        if quoted {
            if ch == '\'' {
                if chars.peek() == Some(&'\'') {
                    chars.next();
                } else {
                    quoted = false;
                }
            }
            continue;
        }
        match ch {
            // Quoted text belongs inside parentheses, as in enum('a','b').
            '\'' if depth > 0 => quoted = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth < 0 {
                    return Err(refuse());
                }
            }
            ch if ch.is_alphanumeric() || " _.,[]".contains(ch) => {}
            _ => return Err(refuse()),
        }
    }
    if depth != 0 || quoted {
        return Err(refuse());
    }
    Ok(())
}

fn valid_default(default: &DefaultValue) -> Result<()> {
    let DefaultValue::Expression { sql } = default else {
        return Ok(());
    };
    if sql.trim().is_empty() {
        bail!("Enter the default expression, or choose no default.");
    }
    let chars: Vec<char> = sql.chars().collect();
    let mut quote: Option<char> = None;
    let mut index = 0;
    while index < chars.len() {
        let (ch, next) = (chars[index], chars.get(index + 1).copied());
        if let Some(open) = quote {
            if ch == open {
                if next == Some(open) {
                    index += 1;
                } else {
                    quote = None;
                }
            }
        } else {
            match (ch, next) {
                ('\'' | '"' | '`', _) => quote = Some(ch),
                (';', _) => bail!("The default expression cannot contain \";\"."),
                ('-', Some('-')) | ('/', Some('*')) => bail!("The default expression cannot contain a comment."),
                _ => {}
            }
        }
        index += 1;
    }
    if quote.is_some() {
        bail!("The default expression has an unclosed quote.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ForeignKeyStructure;

    fn column(name: &str, full_type: &str) -> TableColumnStructure {
        TableColumnStructure {
            name: name.into(),
            data_type: full_type.into(),
            full_type: full_type.into(),
            is_nullable: true,
            ..Default::default()
        }
    }

    /// `users (id integer primary key, email varchar(80), name text)` with an index on name.
    fn users() -> TableStructure {
        let mut id = column("id", "integer");
        id.is_primary_key = true;
        id.is_nullable = false;
        TableStructure {
            columns: vec![id, column("email", "character varying(80)"), column("name", "text")],
            indexes: vec![
                TableIndexStructure {
                    name: "users_pkey".into(),
                    columns: vec!["id".into()],
                    is_unique: true,
                    is_primary: true,
                    constraint: Some("users_pkey".into()),
                    index_type: "btree".into(),
                },
                TableIndexStructure {
                    name: "users_name".into(),
                    columns: vec!["name".into()],
                    index_type: "btree".into(),
                    ..Default::default()
                },
            ],
            constraints: vec![],
            foreign_keys: vec![ForeignKeyStructure {
                name: "users_team".into(),
                source_columns: vec!["id".into()],
                target_table: "\"public\".\"teams\"".into(),
                target_columns: vec!["id".into()],
                ..Default::default()
            }],
        }
    }

    /// A MySQL table whose columns carry attributes a `MODIFY` must keep.
    fn mysql_items() -> TableStructure {
        let mut id = column("id", "bigint unsigned");
        id.is_primary_key = true;
        id.is_nullable = false;
        id.extra = Some("auto_increment".into());
        let mut name = column("name", "varchar(40)");
        name.charset = Some("utf8mb4".into());
        name.collation = Some("utf8mb4_bin".into());
        name.default_sql = Some("'it''s'".into());
        name.comment = Some("Display name".into());
        name.is_nullable = false;
        let mut updated = column("updated", "timestamp(3)");
        updated.default_sql = Some("CURRENT_TIMESTAMP(3)".into());
        updated.extra = Some("DEFAULT_GENERATED on update CURRENT_TIMESTAMP(3)".into());
        let mut total = column("total", "bigint");
        total.extra = Some("VIRTUAL GENERATED".into());
        total.locked = Some("Generated columns cannot be changed here.".into());
        TableStructure {
            columns: vec![id, name, updated, total],
            indexes: vec![TableIndexStructure {
                name: "PRIMARY".into(),
                columns: vec!["id".into()],
                is_unique: true,
                is_primary: true,
                index_type: "BTREE".into(),
                constraint: None,
            }],
            constraints: vec![],
            foreign_keys: vec![],
        }
    }

    fn set(table: &str, live: &TableStructure, changes: Vec<StructureChange>) -> StructureChangeSet {
        StructureChangeSet { table: table.into(), base: fingerprint(live), changes }
    }

    fn statements(dialect: Dialect, table: &str, live: &TableStructure, changes: Vec<StructureChange>) -> Vec<String> {
        plan(dialect, live, &set(table, live, changes)).unwrap().statements
    }

    fn refusal(dialect: Dialect, table: &str, live: &TableStructure, changes: Vec<StructureChange>) -> String {
        plan(dialect, live, &set(table, live, changes)).unwrap_err().to_string()
    }

    fn new_column(name: &str, data_type: &str) -> ColumnDefinition {
        ColumnDefinition {
            name: name.into(),
            data_type: data_type.into(),
            nullable: true,
            default: DefaultValue::None,
            comment: None,
            identity: false,
        }
    }

    fn alter(name: &str) -> ColumnChange {
        ColumnChange { name: name.into(), ..Default::default() }
    }

    const PG_USERS: &str = "\"public\".\"users\"";

    #[test]
    fn postgres_plans_one_statement_per_action() {
        let live = users();
        let mut age = new_column("age", "integer");
        age.nullable = false;
        age.default = DefaultValue::Literal { value: "0".into() };
        age.comment = Some("Years".into());
        let changes = vec![
            StructureChange::AddColumn { column: age },
            StructureChange::RenameColumn { from: "email".into(), to: "mail".into() },
            StructureChange::AlterColumn(ColumnChange {
                name: "mail".into(),
                data_type: Some("character varying(120)".into()),
                nullable: Some(false),
                default: Some(DefaultValue::Expression { sql: "lower('X')".into() }),
                comment: Some("".into()),
            }),
            StructureChange::DropColumn { name: "name".into() },
        ];
        assert_eq!(statements(Dialect::Postgres, PG_USERS, &live, changes), [
            // PostgreSQL drops the index on "name" together with the column.
            "ALTER TABLE \"public\".\"users\" ADD COLUMN \"age\" integer NOT NULL DEFAULT '0'",
            "COMMENT ON COLUMN \"public\".\"users\".\"age\" IS 'Years'",
            "ALTER TABLE \"public\".\"users\" RENAME COLUMN \"email\" TO \"mail\"",
            "ALTER TABLE \"public\".\"users\" ALTER COLUMN \"mail\" TYPE character varying(120)",
            "ALTER TABLE \"public\".\"users\" ALTER COLUMN \"mail\" SET NOT NULL",
            "ALTER TABLE \"public\".\"users\" ALTER COLUMN \"mail\" SET DEFAULT lower('X')",
            "COMMENT ON COLUMN \"public\".\"users\".\"mail\" IS NULL",
            "ALTER TABLE \"public\".\"users\" DROP COLUMN \"name\"",
        ]);
    }

    #[test]
    fn postgres_keys_and_indexes_use_their_constraints() {
        let live = users();
        let changes = vec![
            StructureChange::AddForeignKey {
                key: ForeignKeyDefinition {
                    name: "users_org".into(),
                    columns: vec!["id".into()],
                    target_table: "\"crm\".\"orgs\"".into(),
                    target_columns: vec!["id".into()],
                    on_update: None,
                    on_delete: Some("cascade".into()),
                },
            },
            StructureChange::AddIndex { index: IndexDefinition { name: "users_email".into(), columns: vec!["email".into(), "name".into()], unique: true } },
            StructureChange::SetPrimaryKey { columns: vec!["id".into(), "email".into()] },
            StructureChange::DropIndex { name: "users_name".into() },
            StructureChange::DropForeignKey { name: "users_team".into() },
        ];
        // Drops come first, then columns, then the primary key, indexes and keys.
        assert_eq!(statements(Dialect::Postgres, PG_USERS, &live, changes), [
            "ALTER TABLE \"public\".\"users\" DROP CONSTRAINT \"users_team\"",
            "DROP INDEX \"public\".\"users_name\"",
            "ALTER TABLE \"public\".\"users\" DROP CONSTRAINT \"users_pkey\"",
            "ALTER TABLE \"public\".\"users\" ADD PRIMARY KEY (\"id\", \"email\")",
            "CREATE UNIQUE INDEX \"users_email\" ON \"public\".\"users\" (\"email\", \"name\")",
            "ALTER TABLE \"public\".\"users\" ADD CONSTRAINT \"users_org\" FOREIGN KEY (\"id\") REFERENCES \"crm\".\"orgs\" (\"id\") ON DELETE CASCADE",
        ]);
    }

    #[test]
    fn dropping_a_constraint_index_drops_the_constraint() {
        let mut live = users();
        live.indexes[1].constraint = Some("users_name_key".into());
        live.indexes[1].is_unique = true;
        assert_eq!(
            statements(Dialect::Postgres, PG_USERS, &live, vec![StructureChange::DropIndex { name: "users_name".into() }]),
            ["ALTER TABLE \"public\".\"users\" DROP CONSTRAINT \"users_name_key\""]
        );
        let error = refusal(Dialect::Postgres, PG_USERS, &live, vec![StructureChange::DropIndex { name: "users_pkey".into() }]);
        assert!(error.contains("primary key"), "{error}");
    }

    #[test]
    fn awkward_names_are_quoted() {
        let live = TableStructure { columns: vec![column("a\"b", "text")], indexes: vec![], constraints: vec![], foreign_keys: vec![] };
        let changes = vec![StructureChange::RenameColumn { from: "a\"b".into(), to: "c d".into() }];
        assert_eq!(
            statements(Dialect::Sqlite, "we\"ird", &live, changes),
            ["ALTER TABLE \"we\"\"ird\" RENAME COLUMN \"a\"\"b\" TO \"c d\""]
        );
        let live = TableStructure { columns: vec![column("a`b", "text")], indexes: vec![], constraints: vec![], foreign_keys: vec![] };
        let changes = vec![StructureChange::DropColumn { name: "a`b".into() }];
        assert_eq!(statements(Dialect::MySql, "t`1", &live, changes), ["ALTER TABLE `t``1`\n  DROP COLUMN `a``b`"]);
    }

    #[test]
    fn mysql_restates_every_attribute_in_one_statement() {
        let live = mysql_items();
        let changes = vec![
            StructureChange::AlterColumn(ColumnChange { nullable: Some(true), ..alter("id") }),
            StructureChange::RenameColumn { from: "name".into(), to: "title".into() },
            StructureChange::AlterColumn(ColumnChange { comment: Some("Shown".into()), ..alter("title") }),
            StructureChange::AlterColumn(ColumnChange { default: Some(DefaultValue::Expression { sql: "uuid()".into() }), ..alter("updated") }),
            StructureChange::AddColumn { column: new_column("note", "text") },
        ];
        assert_eq!(statements(Dialect::MySql, "items", &live, changes), [concat!(
            "ALTER TABLE `items`\n",
            "  CHANGE COLUMN `id` `id` bigint unsigned NULL AUTO_INCREMENT,\n",
            "  CHANGE COLUMN `name` `title` varchar(40) CHARACTER SET utf8mb4 COLLATE utf8mb4_bin NOT NULL DEFAULT 'it''s' COMMENT 'Shown',\n",
            "  CHANGE COLUMN `updated` `updated` timestamp(3) NULL DEFAULT (uuid()) ON UPDATE CURRENT_TIMESTAMP(3),\n",
            "  ADD COLUMN `note` text NULL",
        )]);
    }

    #[test]
    fn mysql_type_change_drops_the_old_character_set() {
        let live = mysql_items();
        let changes = vec![StructureChange::AlterColumn(ColumnChange { data_type: Some("text".into()), ..alter("name") })];
        let sql = &statements(Dialect::MySql, "items", &live, changes)[0];
        assert!(sql.contains("`name` `name` text NOT NULL DEFAULT 'it''s' COMMENT 'Display name'"), "{sql}");
        assert!(!sql.contains("CHARACTER SET"), "{sql}");
    }

    #[test]
    fn mysql_keys_and_indexes_share_the_statement() {
        let live = mysql_items();
        let changes = vec![
            StructureChange::AddIndex { index: IndexDefinition { name: "by_name".into(), columns: vec!["name".into()], unique: false } },
            StructureChange::SetPrimaryKey { columns: vec!["id".into(), "name".into()] },
            StructureChange::AddForeignKey {
                key: ForeignKeyDefinition {
                    name: "fk_owner".into(),
                    columns: vec!["id".into()],
                    target_table: "owners".into(),
                    target_columns: vec!["id".into()],
                    on_update: Some("RESTRICT".into()),
                    on_delete: Some("SET NULL".into()),
                },
            },
        ];
        assert_eq!(statements(Dialect::MySql, "items", &live, changes), [concat!(
            "ALTER TABLE `items`\n",
            "  DROP PRIMARY KEY,\n",
            "  ADD PRIMARY KEY (`id`, `name`),\n",
            "  ADD INDEX `by_name` (`name`),\n",
            "  ADD CONSTRAINT `fk_owner` FOREIGN KEY (`id`) REFERENCES `owners` (`id`) ON UPDATE RESTRICT ON DELETE SET NULL",
        )]);
    }

    #[test]
    fn a_locked_column_can_only_be_renamed_or_dropped() {
        let live = mysql_items();
        let error = refusal(Dialect::MySql, "items", &live, vec![StructureChange::AlterColumn(ColumnChange { nullable: Some(false), ..alter("total") })]);
        assert!(error.contains("Generated columns"), "{error}");
        assert_eq!(
            statements(Dialect::MySql, "items", &live, vec![StructureChange::RenameColumn { from: "total".into(), to: "sum".into() }]),
            ["ALTER TABLE `items`\n  RENAME COLUMN `total` TO `sum`"]
        );
    }

    #[test]
    fn sqlite_offers_only_what_it_can_change_in_place() {
        let live = TableStructure { columns: vec![column("id", "INTEGER"), column("name", "TEXT")], indexes: vec![], constraints: vec![], foreign_keys: vec![] };
        let error = refusal(Dialect::Sqlite, "t", &live, vec![StructureChange::AlterColumn(ColumnChange { nullable: Some(false), ..alter("name") })]);
        assert!(error.contains("rebuild"), "{error}");
        let mut code = new_column("code", "TEXT");
        code.nullable = false;
        let error = refusal(Dialect::Sqlite, "t", &live, vec![StructureChange::AddColumn { column: code.clone() }]);
        assert!(error.contains("default"), "{error}");
        code.default = DefaultValue::Literal { value: "x".into() };
        assert_eq!(
            statements(Dialect::Sqlite, "t", &live, vec![
                StructureChange::AddColumn { column: code },
                StructureChange::AddIndex { index: IndexDefinition { name: "t_code".into(), columns: vec!["code".into()], unique: true } },
            ]),
            [
                "ALTER TABLE \"t\" ADD COLUMN \"code\" TEXT NOT NULL DEFAULT 'x'",
                "CREATE UNIQUE INDEX \"t_code\" ON \"t\" (\"code\")",
            ]
        );
        let mut automatic = live.clone();
        automatic.indexes.push(TableIndexStructure { name: "sqlite_autoindex_t_1".into(), columns: vec!["name".into()], is_unique: true, ..Default::default() });
        let error = refusal(Dialect::Sqlite, "t", &automatic, vec![StructureChange::DropIndex { name: "sqlite_autoindex_t_1".into() }]);
        assert!(error.contains("SQLite"), "{error}");
    }

    #[test]
    fn duckdb_refuses_column_changes_while_an_index_remains() {
        let live = TableStructure {
            columns: vec![column("id", "INTEGER"), column("price", "DECIMAL(10,2)")],
            indexes: vec![TableIndexStructure { name: "items_price".into(), columns: vec!["price".into()], ..Default::default() }],
            constraints: vec![],
            foreign_keys: vec![],
        };
        let table = "\"main\".\"items\"";
        let change = StructureChange::AlterColumn(ColumnChange { data_type: Some("DOUBLE".into()), ..alter("price") });
        let error = refusal(Dialect::DuckDb, table, &live, vec![change.clone()]);
        assert!(error.contains("index"), "{error}");
        // Dropping the index in the same change set makes it possible.
        assert_eq!(
            statements(Dialect::DuckDb, table, &live, vec![change, StructureChange::DropIndex { name: "items_price".into() }]),
            [
                "DROP INDEX \"main\".\"items_price\"",
                "ALTER TABLE \"main\".\"items\" ALTER COLUMN \"price\" TYPE DOUBLE",
            ]
        );
        let error = refusal(Dialect::DuckDb, table, &live, vec![StructureChange::AddForeignKey {
            key: ForeignKeyDefinition { name: "f".into(), columns: vec!["id".into()], target_table: "\"main\".\"x\"".into(), target_columns: vec!["id".into()], on_update: None, on_delete: None },
        }]);
        assert!(error.contains("DuckDB"), "{error}");
    }

    #[test]
    fn unsafe_types_defaults_and_names_are_refused() {
        let live = users();
        for data_type in ["int; DROP TABLE users", "text -- x", "varchar(10", "", "int /* x */"] {
            let error = refusal(Dialect::Postgres, PG_USERS, &live, vec![StructureChange::AddColumn { column: new_column("x", data_type) }]);
            assert!(error.contains("type"), "{data_type}: {error}");
        }
        for sql in ["1; DROP TABLE users", "now() -- x", "'a' /* b */", "'open"] {
            let mut x = new_column("x", "text");
            x.default = DefaultValue::Expression { sql: sql.into() };
            let error = refusal(Dialect::Postgres, PG_USERS, &live, vec![StructureChange::AddColumn { column: x }]);
            assert!(error.contains("default"), "{sql}: {error}");
        }
        // Quoted text may hold anything, including a semicolon.
        let mut x = new_column("x", "enum('a;b','c')");
        x.default = DefaultValue::Expression { sql: "'a;b'".into() };
        assert!(plan(Dialect::MySql, &mysql_items(), &set("items", &mysql_items(), vec![StructureChange::AddColumn { column: x }])).is_ok());
        let error = refusal(Dialect::Postgres, PG_USERS, &live, vec![StructureChange::AddColumn { column: new_column("email", "text") }]);
        assert!(error.contains("already"), "{error}");
        let error = refusal(Dialect::Postgres, PG_USERS, &live, vec![StructureChange::DropColumn { name: "missing".into() }]);
        assert!(error.contains("missing"), "{error}");
        let error = refusal(Dialect::Postgres, PG_USERS, &live, vec![]);
        assert!(error.contains("no changes"), "{error}");
    }

    #[test]
    fn plans_warn_and_list_what_is_dropped() {
        let live = users();
        let result = plan(Dialect::Postgres, &live, &set(PG_USERS, &live, vec![
            StructureChange::DropColumn { name: "name".into() },
            StructureChange::AlterColumn(ColumnChange { data_type: Some("text".into()), nullable: Some(false), ..alter("email") }),
        ]))
        .unwrap();
        assert_eq!(result.drops, ["column \"name\""]);
        assert!(result.warnings.iter().any(|warning| warning.contains("deletes the data")));
        assert!(result.warnings.iter().any(|warning| warning.contains("rewrites the table")));
        assert!(result.warnings.iter().any(|warning| warning.contains("NULL")));
        let mysql = plan(Dialect::MySql, &mysql_items(), &set("items", &mysql_items(), vec![StructureChange::AddColumn { column: new_column("n", "int") }])).unwrap();
        assert!(mysql.warnings.iter().any(|warning| warning.contains("cannot be rolled back")));
    }

    #[test]
    fn creates_tables_for_each_engine() {
        let mut id = new_column("id", "integer");
        id.identity = true;
        id.nullable = false;
        let mut name = new_column("name", "varchar(40)");
        name.comment = Some("Display name".into());
        let spec = CreateTable {
            schema: Some("crm".into()),
            name: "people".into(),
            columns: vec![id.clone(), name.clone()],
            primary_key: vec!["id".into()],
            indexes: vec![IndexDefinition { name: "people_name".into(), columns: vec!["name".into()], unique: false }],
            foreign_keys: vec![],
        };
        let postgres = plan_create(Dialect::Postgres, &spec).unwrap();
        assert_eq!(postgres.table, "\"crm\".\"people\"");
        assert_eq!(postgres.statements, [
            "CREATE TABLE \"crm\".\"people\" (\n  \"id\" integer NOT NULL GENERATED BY DEFAULT AS IDENTITY,\n  \"name\" varchar(40) NULL,\n  PRIMARY KEY (\"id\")\n)",
            "CREATE INDEX \"people_name\" ON \"crm\".\"people\" (\"name\")",
            "COMMENT ON COLUMN \"crm\".\"people\".\"name\" IS 'Display name'",
        ]);
        let mysql = plan_create(Dialect::MySql, &CreateTable { schema: None, ..spec.clone() }).unwrap();
        assert_eq!(mysql.table, "people");
        assert_eq!(mysql.statements, [
            "CREATE TABLE `people` (\n  `id` integer NOT NULL AUTO_INCREMENT,\n  `name` varchar(40) NULL COMMENT 'Display name',\n  PRIMARY KEY (`id`),\n  INDEX `people_name` (`name`)\n)",
        ]);
        let sqlite_spec = CreateTable { schema: None, columns: vec![CreateTable::sqlite_id(), new_column("name", "TEXT")], ..spec.clone() };
        assert_eq!(plan_create(Dialect::Sqlite, &sqlite_spec).unwrap().statements, [
            "CREATE TABLE \"people\" (\n  \"id\" INTEGER NOT NULL,\n  \"name\" TEXT NULL,\n  PRIMARY KEY (\"id\")\n)",
            "CREATE INDEX \"people_name\" ON \"people\" (\"name\")",
        ]);
        let error = plan_create(Dialect::Sqlite, &CreateTable { schema: None, ..spec.clone() }).unwrap_err().to_string();
        assert!(error.contains("INTEGER") || error.contains("comment"), "{error}");
        let error = plan_create(Dialect::DuckDb, &spec).unwrap_err().to_string();
        assert!(error.contains("DuckDB"), "{error}");
        let error = plan_create(Dialect::Postgres, &CreateTable { columns: vec![], ..spec }).unwrap_err().to_string();
        assert!(error.contains("column"), "{error}");
    }

    impl CreateTable {
        fn sqlite_id() -> ColumnDefinition {
            ColumnDefinition { name: "id".into(), data_type: "INTEGER".into(), nullable: false, default: DefaultValue::None, comment: None, identity: true }
        }
    }

    #[test]
    fn fingerprint_changes_only_when_the_structure_does() {
        let live = users();
        assert_eq!(fingerprint(&live), fingerprint(&users()));
        let mut reordered = users();
        reordered.indexes.reverse();
        assert_eq!(fingerprint(&live), fingerprint(&reordered));
        let mut changed = users();
        changed.columns[1].full_type = "text".into();
        assert_ne!(fingerprint(&live), fingerprint(&changed));
        assert_eq!(fingerprint(&live).len(), 16);
    }

    #[test]
    fn the_interface_copy_of_a_structure_has_the_same_fingerprint() {
        // The interface keeps the structure as JSON and sends it back as the edits' base.
        let mut live = mysql_items();
        live.foreign_keys.push(users().foreign_keys[0].clone());
        let copy: TableStructure = serde_json::from_value(serde_json::to_value(&live).unwrap()).unwrap();
        assert_eq!(fingerprint(&copy), fingerprint(&live));
    }

    #[test]
    fn every_engine_lists_only_known_changes() {
        let known = ["create_table", "add_column", "rename_column", "alter_column", "drop_column", "set_primary_key", "drop_primary_key", "add_index", "drop_index", "add_foreign_key", "drop_foreign_key"];
        for (engine, kinds) in SUPPORT.iter() {
            assert!(["Postgres", "MySql", "Sqlite", "DuckDb"].contains(&engine.as_str()), "{engine}");
            assert!(kinds.iter().all(|kind| known.contains(&kind.as_str())), "{engine}: {kinds:?}");
        }
        assert_eq!(SUPPORT.len(), 4);
    }
}
