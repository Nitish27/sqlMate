import assert from 'node:assert/strict';
import test from 'node:test';
import type { TableStructure } from '../src/store/databaseStore.ts';
import {
  addColumn, addForeignKey, addIndex, changesFromDraft, defaultColumnType, draftFromStructure, getStructureDraft,
  setStructureDraft, structureDraftChangeCount, structureEditSupport, typeSuggestions, unavailableReason,
  createTableFromDraft, newTableDraft,
} from '../src/utils/structureEdits.ts';

const users = (): TableStructure => ({
  columns: [
    { name: 'id', data_type: 'integer', full_type: 'integer', is_nullable: false, default_value: null, default_sql: null, is_primary_key: true, comment: null },
    { name: 'email', data_type: 'character varying', full_type: 'character varying(80)', is_nullable: true, default_value: "'x'::character varying", default_sql: "'x'::character varying", is_primary_key: false, comment: 'Mail' },
    { name: 'name', data_type: 'text', full_type: 'text', is_nullable: true, default_value: null, default_sql: null, is_primary_key: false, comment: null },
  ],
  indexes: [
    { name: 'users_pkey', columns: ['id'], is_unique: true, index_type: 'btree', is_primary: true, constraint: 'users_pkey' },
    { name: 'users_name', columns: ['name'], is_unique: false, index_type: 'btree', is_primary: false, constraint: null },
  ],
  constraints: [],
  foreign_keys: [{ name: 'users_team', source_columns: ['id'], target_table: '"public"."teams"', target_columns: ['id'], on_update: 'NO ACTION', on_delete: 'CASCADE' }],
});

test('an untouched draft has no changes', () => {
  assert.deepEqual(changesFromDraft(users(), draftFromStructure(users())), []);
});

test('an edit that is undone gives no change', () => {
  const draft = draftFromStructure(users());
  draft.columns[1].data_type = 'text';
  draft.columns[1].data_type = 'character varying(80)';
  draft.columns[2].comment = 'x';
  draft.columns[2].comment = '';
  assert.deepEqual(changesFromDraft(users(), draft), []);
});

test('a rename and an edit of the same column use the new name for the edit', () => {
  const draft = draftFromStructure(users());
  draft.columns[1].name = 'mail';
  draft.columns[1].nullable = false;
  draft.columns[1].default = { kind: 'literal', text: 'y' };
  draft.columns[1].comment = '';
  assert.deepEqual(changesFromDraft(users(), draft), [
    { kind: 'rename_column', from: 'email', to: 'mail' },
    { kind: 'alter_column', name: 'mail', nullable: false, default: { kind: 'literal', value: 'y' }, comment: '' },
  ]);
});

test('an existing default is kept as SQL unless it is changed', () => {
  const draft = draftFromStructure(users());
  assert.deepEqual(draft.columns[1].default, { kind: 'expression', text: "'x'::character varying" });
  draft.columns[1].default = { kind: 'none', text: '' };
  assert.deepEqual(changesFromDraft(users(), draft), [{ kind: 'alter_column', name: 'email', default: { kind: 'none' } }]);
});

test('a column added and then deleted leaves nothing to do', () => {
  const draft = draftFromStructure(users());
  const added = addColumn(draft, 'integer');
  added.name = 'age';
  added.dropped = true;
  assert.deepEqual(changesFromDraft(users(), draft), []);
});

test('new columns, indexes and keys follow the column edits, with current column names', () => {
  const draft = draftFromStructure(users());
  draft.columns[2].name = 'full_name';
  const age = addColumn(draft, 'integer');
  age.name = 'age';
  age.nullable = false;
  age.default = { kind: 'literal', text: '0' };
  const index = addIndex(draft);
  index.name = 'users_full_name';
  index.columns = ['full_name'];
  index.unique = true;
  const key = addForeignKey(draft);
  key.name = 'users_org';
  key.columns = ['age'];
  key.target_table = 'orgs';
  key.target_columns = ['id'];
  key.on_delete = 'SET NULL';
  assert.deepEqual(changesFromDraft(users(), draft), [
    { kind: 'rename_column', from: 'name', to: 'full_name' },
    { kind: 'add_column', column: { name: 'age', data_type: 'integer', nullable: false, default: { kind: 'literal', value: '0' }, comment: null } },
    { kind: 'add_index', index: { name: 'users_full_name', columns: ['full_name'], unique: true } },
    { kind: 'add_foreign_key', key: { name: 'users_org', columns: ['age'], target_table: 'orgs', target_columns: ['id'], on_update: null, on_delete: 'SET NULL' } },
  ]);
});

test('dropping columns, indexes and keys names the originals', () => {
  const draft = draftFromStructure(users());
  draft.columns[2].name = 'renamed';
  draft.columns[2].dropped = true;
  draft.indexes[1].dropped = true;
  draft.foreignKeys[0].dropped = true;
  assert.deepEqual(changesFromDraft(users(), draft), [
    { kind: 'drop_foreign_key', name: 'users_team' },
    { kind: 'drop_index', name: 'users_name' },
    { kind: 'drop_column', name: 'name' },
  ]);
});

test('the primary key follows renames and is set or dropped as a whole', () => {
  const draft = draftFromStructure(users());
  draft.columns[0].name = 'user_id';
  assert.deepEqual(changesFromDraft(users(), draft), [{ kind: 'rename_column', from: 'id', to: 'user_id' }]);
  draft.columns[1].primaryKey = true;
  assert.deepEqual(changesFromDraft(users(), draft).at(-1), { kind: 'set_primary_key', columns: ['user_id', 'email'] });
  draft.columns[0].primaryKey = false;
  draft.columns[1].primaryKey = false;
  assert.deepEqual(changesFromDraft(users(), draft).at(-1), { kind: 'drop_primary_key' });
});

test('each engine offers only the changes it can make', () => {
  assert.equal(structureEditSupport('Postgres', 'alter_column'), true);
  assert.equal(structureEditSupport('Sqlite', 'alter_column'), false);
  assert.equal(structureEditSupport('DuckDb', 'add_foreign_key'), false);
  assert.equal(structureEditSupport('SqlServer', 'add_column'), false);
  assert.equal(structureEditSupport(undefined, 'add_column'), false);
});

test('a tab keeps its draft until it is cleared, and reports how many changes it holds', () => {
  const draft = draftFromStructure(users());
  setStructureDraft('tab-1', { base: users(), draft });
  assert.equal(structureDraftChangeCount('tab-1'), 0);
  draft.columns[2].dropped = true;
  assert.equal(structureDraftChangeCount('tab-1'), 1);
  assert.equal(getStructureDraft('tab-1')?.draft, draft);
  setStructureDraft('tab-1', null);
  assert.equal(getStructureDraft('tab-1'), undefined);
  assert.equal(structureDraftChangeCount('tab-1'), 0);
});

test('unavailable changes explain why, and new columns start with a type the engine knows', () => {
  assert.match(unavailableReason('Sqlite', 'alter_column') ?? '', /rebuild/);
  assert.match(unavailableReason('DuckDb', 'add_foreign_key') ?? '', /DuckDB/);
  assert.equal(unavailableReason('Postgres', 'alter_column'), null);
  assert.equal(defaultColumnType('MySql'), 'varchar(255)');
  assert.ok(typeSuggestions('Postgres').includes('jsonb'));
});

test('a new table starts with a numbered id key and becomes a create request', () => {
  const draft = newTableDraft('Postgres');
  assert.deepEqual(draft.columns.map(column => [column.name, column.data_type, column.primaryKey, column.identity]), [['id', 'integer', true, true]]);
  const title = addColumn(draft, 'text');
  title.name = 'title';
  title.nullable = false;
  const removed = addColumn(draft, 'text');
  removed.name = 'gone';
  removed.dropped = true;
  const index = addIndex(draft);
  index.name = 'by_title';
  index.columns = ['title'];
  assert.deepEqual(createTableFromDraft(' crm ', 'tasks', draft), {
    schema: 'crm',
    name: 'tasks',
    columns: [
      { name: 'id', data_type: 'integer', nullable: false, default: { kind: 'none' }, comment: null, identity: true },
      { name: 'title', data_type: 'text', nullable: false, default: { kind: 'none' }, comment: null, identity: false },
    ],
    primary_key: ['id'],
    indexes: [{ name: 'by_title', columns: ['title'], unique: false }],
    foreign_keys: [],
  });
  assert.equal(createTableFromDraft('', 'tasks', draft).schema, null);
  assert.equal(newTableDraft('Sqlite').columns[0].data_type, 'INTEGER');
  // DuckDB needs a sequence to number rows, which SqlMate does not create.
  assert.equal(newTableDraft('DuckDb').columns[0].identity, false);
});
