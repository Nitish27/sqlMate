// Structure edits sent to Rust, which turns them into SQL (`core/structure_edit.rs`).
// The shapes here must match the serde types there.
import support from '../shared/structure-edits.json' with { type: 'json' };
import type { ForeignKeyStructure, TableColumnStructure, TableIndexStructure, TableStructure } from '../store/databaseStore';

export type DefaultValue =
  | { kind: 'none' }
  | { kind: 'null' }
  | { kind: 'literal'; value: string }
  | { kind: 'expression'; sql: string };

export interface ColumnDefinition {
  name: string;
  data_type: string;
  nullable: boolean;
  default: DefaultValue;
  comment?: string | null;
  identity?: boolean;
}

export interface IndexDefinition {
  name: string;
  columns: string[];
  unique: boolean;
}

export interface ForeignKeyDefinition {
  name: string;
  columns: string[];
  target_table: string;
  target_columns: string[];
  on_update?: string | null;
  on_delete?: string | null;
}

/** Fields left out stay as they are. `comment: ''` removes the comment. */
export interface ColumnChange {
  name: string;
  data_type?: string;
  nullable?: boolean;
  default?: DefaultValue;
  comment?: string;
}

export type StructureChange =
  | { kind: 'add_column'; column: ColumnDefinition }
  | { kind: 'rename_column'; from: string; to: string }
  | ({ kind: 'alter_column' } & ColumnChange)
  | { kind: 'drop_column'; name: string }
  | { kind: 'set_primary_key'; columns: string[] }
  | { kind: 'drop_primary_key' }
  | { kind: 'add_index'; index: IndexDefinition }
  | { kind: 'drop_index'; name: string }
  | { kind: 'add_foreign_key'; key: ForeignKeyDefinition }
  | { kind: 'drop_foreign_key'; name: string };

export interface StructureChangeSet {
  table: string;
  /** Fingerprint of the structure the edits started from. */
  base: string;
  changes: StructureChange[];
}

export interface CreateTable {
  schema?: string | null;
  name: string;
  columns: ColumnDefinition[];
  primary_key: string[];
  indexes: IndexDefinition[];
  foreign_keys: ForeignKeyDefinition[];
}

export interface StructurePlan {
  table: string;
  statements: string[];
  warnings: string[];
  /** What will be deleted, named for the confirmation that always precedes a drop. */
  drops: string[];
}

export type StructureEditKind = 'create_table' | StructureChange['kind'];

/** Whether the engine can make this change in place. Read from the same file Rust reads. */
export function structureEditSupport(engine: string | undefined, kind: StructureEditKind): boolean {
  const kinds = (support as Record<string, string[]>)[engine ?? ''];
  return !!kinds?.includes(kind);
}

// The editor works on a draft of the whole table; the change list is worked out from the
// difference, so an edit that is undone simply disappears.

export interface DraftDefault {
  kind: DefaultValue['kind'];
  /** The literal text or the SQL expression; unused for `none` and `null`. */
  text: string;
}

export interface DraftColumn {
  key: string;
  original: TableColumnStructure | null;
  name: string;
  data_type: string;
  nullable: boolean;
  default: DraftDefault;
  comment: string;
  primaryKey: boolean;
  /** Numbered by the database. Only when creating a table. */
  identity: boolean;
  dropped: boolean;
}

export interface DraftIndex {
  key: string;
  original: TableIndexStructure | null;
  name: string;
  /** Current column names. */
  columns: string[];
  unique: boolean;
  dropped: boolean;
}

export interface DraftForeignKey {
  key: string;
  original: ForeignKeyStructure | null;
  name: string;
  columns: string[];
  target_table: string;
  target_columns: string[];
  on_update: string | null;
  on_delete: string | null;
  dropped: boolean;
}

export interface StructureDraft {
  columns: DraftColumn[];
  indexes: DraftIndex[];
  foreignKeys: DraftForeignKey[];
  nextKey: number;
}

export function liveType(column: TableColumnStructure): string {
  return column.full_type || column.data_type;
}

/** An existing default is shown and kept as the SQL the database reports. */
export function liveDefault(column: TableColumnStructure): DraftDefault {
  const sql = column.default_sql !== undefined ? column.default_sql : column.default_value;
  if (sql == null) return { kind: 'none', text: '' };
  if (sql.trim().toUpperCase() === 'NULL') return { kind: 'null', text: '' };
  return { kind: 'expression', text: sql };
}

function livePrimaryKey(structure: TableStructure): string[] {
  const index = structure.indexes.find(item => item.is_primary);
  return index?.columns.length ? index.columns : structure.columns.filter(column => column.is_primary_key).map(column => column.name);
}

export function draftFromStructure(structure: TableStructure): StructureDraft {
  return {
    columns: structure.columns.map(column => ({
      key: `column:${column.name}`,
      original: column,
      name: column.name,
      data_type: liveType(column),
      nullable: column.is_nullable,
      default: liveDefault(column),
      comment: column.comment ?? '',
      primaryKey: column.is_primary_key,
      identity: false,
      dropped: false,
    })),
    indexes: structure.indexes.map(index => ({
      key: `index:${index.name}`,
      original: index,
      name: index.name,
      columns: [...index.columns],
      unique: index.is_unique,
      dropped: false,
    })),
    foreignKeys: structure.foreign_keys.map(key => ({
      key: `key:${key.name}`,
      original: key,
      name: key.name,
      columns: [...key.source_columns],
      target_table: key.target_table,
      target_columns: [...key.target_columns],
      on_update: key.on_update ?? null,
      on_delete: key.on_delete ?? null,
      dropped: false,
    })),
    nextKey: 1,
  };
}

export function addColumn(draft: StructureDraft, dataType: string): DraftColumn {
  const column: DraftColumn = {
    key: `new:${draft.nextKey++}`, original: null, name: '', data_type: dataType, nullable: true,
    default: { kind: 'none', text: '' }, comment: '', primaryKey: false, identity: false, dropped: false,
  };
  draft.columns.push(column);
  return column;
}

export function addIndex(draft: StructureDraft): DraftIndex {
  const index: DraftIndex = { key: `new:${draft.nextKey++}`, original: null, name: '', columns: [], unique: false, dropped: false };
  draft.indexes.push(index);
  return index;
}

export function addForeignKey(draft: StructureDraft): DraftForeignKey {
  const key: DraftForeignKey = {
    key: `new:${draft.nextKey++}`, original: null, name: '', columns: [], target_table: '', target_columns: [],
    on_update: null, on_delete: null, dropped: false,
  };
  draft.foreignKeys.push(key);
  return key;
}

export function defaultValue(value: DraftDefault): DefaultValue {
  switch (value.kind) {
    case 'literal': return { kind: 'literal', value: value.text };
    case 'expression': return { kind: 'expression', sql: value.text };
    default: return { kind: value.kind };
  }
}

const sameDefault = (a: DraftDefault, b: DraftDefault) => a.kind === b.kind && (a.text === b.text || a.kind === 'none' || a.kind === 'null');

/** The changes that turn `structure` into `draft`, in the order Rust plans them. */
export function changesFromDraft(structure: TableStructure, draft: StructureDraft): StructureChange[] {
  const changes: StructureChange[] = [];
  for (const key of draft.foreignKeys) {
    if (key.original && key.dropped) changes.push({ kind: 'drop_foreign_key', name: key.original.name });
  }
  for (const index of draft.indexes) {
    if (index.original && index.dropped) changes.push({ kind: 'drop_index', name: index.original.name });
  }

  const currentName = new Map<string, string>();
  for (const column of draft.columns) {
    const original = column.original;
    if (!original) continue;
    if (column.dropped) {
      changes.push({ kind: 'drop_column', name: original.name });
      continue;
    }
    currentName.set(original.name, column.name);
    if (column.name !== original.name) changes.push({ kind: 'rename_column', from: original.name, to: column.name });
    const alter: ColumnChange = { name: column.name };
    if (column.data_type.trim() !== liveType(original)) alter.data_type = column.data_type.trim();
    if (column.nullable !== original.is_nullable) alter.nullable = column.nullable;
    if (!sameDefault(column.default, liveDefault(original))) alter.default = defaultValue(column.default);
    if (column.comment !== (original.comment ?? '')) alter.comment = column.comment;
    if (Object.keys(alter).length > 1) changes.push({ kind: 'alter_column', ...alter });
  }
  for (const column of draft.columns) {
    if (column.original || column.dropped) continue;
    changes.push({ kind: 'add_column', column: {
      name: column.name, data_type: column.data_type.trim(), nullable: column.nullable,
      default: defaultValue(column.default), comment: column.comment || null,
    } });
  }

  // Compare primary keys by current column names, ignoring columns that are dropped anyway.
  const live = livePrimaryKey(structure).flatMap(name => currentName.has(name) ? [currentName.get(name)!] : []);
  const wanted = draft.columns.filter(column => column.primaryKey && !column.dropped).map(column => column.name);
  const ordered = [...live.filter(name => wanted.includes(name)), ...wanted.filter(name => !live.includes(name))];
  if (ordered.join('\0') !== live.join('\0')) {
    changes.push(ordered.length ? { kind: 'set_primary_key', columns: ordered } : { kind: 'drop_primary_key' });
  }

  for (const index of draft.indexes) {
    if (index.original || index.dropped) continue;
    changes.push({ kind: 'add_index', index: { name: index.name, columns: index.columns, unique: index.unique } });
  }
  for (const key of draft.foreignKeys) {
    if (key.original || key.dropped) continue;
    changes.push({ kind: 'add_foreign_key', key: {
      name: key.name, columns: key.columns, target_table: key.target_table, target_columns: key.target_columns,
      on_update: key.on_update, on_delete: key.on_delete,
    } });
  }
  return changes;
}

/** Why an engine cannot make a change in place, or `null` when it can. */
export function unavailableReason(engine: string | undefined, kind: StructureEditKind): string | null {
  if (structureEditSupport(engine, kind)) return null;
  if (engine === 'Sqlite') return 'SQLite can only make this change by rebuilding the table, which SqlMate does not do yet.';
  if (engine === 'DuckDb' && (kind === 'add_foreign_key' || kind === 'drop_foreign_key')) return 'DuckDB cannot add or drop foreign keys on an existing table.';
  if (engine === 'DuckDb' && kind === 'drop_primary_key') return 'DuckDB cannot drop a primary key.';
  return 'This database does not support this change.';
}

const TYPES: Record<string, string[]> = {
  Postgres: ['integer', 'bigint', 'smallint', 'numeric(10,2)', 'real', 'double precision', 'boolean', 'text', 'varchar(255)', 'char(1)', 'date', 'timestamp', 'timestamptz', 'time', 'interval', 'uuid', 'json', 'jsonb', 'bytea', 'inet'],
  MySql: ['int', 'bigint', 'tinyint(1)', 'smallint', 'decimal(10,2)', 'double', 'float', 'varchar(255)', 'char(1)', 'text', 'mediumtext', 'longtext', 'date', 'datetime', 'timestamp', 'time', 'json', 'blob', "enum('a','b')"],
  Sqlite: ['INTEGER', 'REAL', 'TEXT', 'BLOB', 'NUMERIC'],
  DuckDb: ['INTEGER', 'BIGINT', 'DOUBLE', 'DECIMAL(10,2)', 'BOOLEAN', 'VARCHAR', 'DATE', 'TIMESTAMP', 'TIMESTAMPTZ', 'UUID', 'JSON', 'BLOB', 'VARCHAR[]'],
};

export const typeSuggestions = (engine: string | undefined) => TYPES[engine ?? ''] ?? [];

export const defaultColumnType = (engine: string | undefined) =>
  ({ Postgres: 'text', MySql: 'varchar(255)', Sqlite: 'TEXT', DuckDb: 'VARCHAR' } as Record<string, string>)[engine ?? ''] ?? 'text';

// Drafts live outside components so switching between Data and Structure, or between tabs,
// keeps unapplied edits for the rest of the session.

export interface StructureDraftEntry {
  /** The structure the edits started from; empty for a new table. */
  base: TableStructure;
  draft: StructureDraft;
  /** Set for a table being created. */
  create?: { schema: string; name: string };
}

const drafts = new Map<string, StructureDraftEntry>();

export const getStructureDraft = (tabId: string) => drafts.get(tabId);

export function setStructureDraft(tabId: string, entry: StructureDraftEntry | null) {
  if (entry) drafts.set(tabId, entry);
  else drafts.delete(tabId);
}

export function structureDraftChangeCount(tabId: string): number {
  const entry = drafts.get(tabId);
  if (!entry) return 0;
  // A table being created counts as one change once anything has been entered.
  if (entry.create) return entry.create.name.trim() || entry.draft.columns.length > 1 ? 1 : 0;
  return changesFromDraft(entry.base, entry.draft).length;
}

const EMPTY_TABLE: TableStructure = { columns: [], indexes: [], constraints: [], foreign_keys: [] };

/** A new table starts with an `id` primary key, numbered by the database where SqlMate can ask for that. */
export function newTableDraft(engine: string | undefined): StructureDraft {
  const draft = draftFromStructure(EMPTY_TABLE);
  const id = addColumn(draft, engine === 'Sqlite' || engine === 'DuckDb' ? 'INTEGER' : 'integer');
  id.name = 'id';
  id.nullable = false;
  id.primaryKey = true;
  id.identity = engine !== 'DuckDb';
  return draft;
}

export const emptyTable = () => EMPTY_TABLE;

export function createTableFromDraft(schema: string, name: string, draft: StructureDraft): CreateTable {
  const columns = draft.columns.filter(column => !column.dropped);
  return {
    schema: schema.trim() || null,
    name,
    columns: columns.map(column => ({
      name: column.name, data_type: column.data_type.trim(), nullable: column.nullable,
      default: defaultValue(column.default), comment: column.comment || null, identity: column.identity,
    })),
    primary_key: columns.filter(column => column.primaryKey).map(column => column.name),
    indexes: draft.indexes.filter(index => !index.dropped).map(index => ({ name: index.name, columns: index.columns, unique: index.unique })),
    foreign_keys: draft.foreignKeys.filter(key => !key.dropped).map(key => ({
      name: key.name, columns: key.columns, target_table: key.target_table, target_columns: key.target_columns,
      on_update: key.on_update, on_delete: key.on_delete,
    })),
  };
}
