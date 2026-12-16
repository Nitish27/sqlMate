// Structure edits sent to Rust, which turns them into SQL (`core/structure_edit.rs`).
// The shapes here must match the serde types there.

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
