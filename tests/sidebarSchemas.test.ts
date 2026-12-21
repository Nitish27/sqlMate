import assert from 'node:assert/strict';
import test from 'node:test';
import {
  ALL_SCHEMAS, chooseSidebarSchema, defaultSidebarSchema, sidebarEntries, sidebarSchemas,
} from '../src/utils/sidebarSchemas.ts';

type Item = Parameters<typeof sidebarEntries>[0][number];

const table = (schema: string | undefined, name: string): Item => ({ name, schema, item_type: 'Table' });

// As on a TimescaleDB server: internal chunks sort before `public`.
const items: Item[] = [
  table('_timescaledb_internal', '_hyper_10_1_chunk'),
  table('public', 'admin_alerts'),
  table('public', 'Weird Name'),
  table('audit', 'admin_alerts'),
  { name: 'refresh', schema: 'public', item_type: 'Function', routine: { oid: 1, arguments: 'integer', database: 'db' } },
];

const labels = (entries: ReturnType<typeof sidebarEntries>) => entries.map(entry => entry.label);

test('the schemas that hold objects are listed once, sorted', () => {
  assert.deepEqual(sidebarSchemas(items, 'Postgres'), ['_timescaledb_internal', 'audit', 'public']);
  // An object without a schema is in the engine's default schema.
  assert.deepEqual(sidebarSchemas([table(undefined, 't')], 'SqlServer'), ['dbo']);
});

test('the sidebar starts on the default schema, never on an internal one', () => {
  assert.equal(defaultSidebarSchema(['_timescaledb_internal', 'audit', 'public'], 'Postgres'), 'public');
  assert.equal(defaultSidebarSchema(['dbo', 'sales'], 'SqlServer'), 'dbo');
  assert.equal(defaultSidebarSchema(['main', 'staging'], 'DuckDb'), 'main');
  assert.equal(defaultSidebarSchema(['_timescaledb_internal', 'app'], 'Postgres'), 'app');
  assert.equal(defaultSidebarSchema(['_only'], 'Postgres'), '_only');
  assert.equal(defaultSidebarSchema([], 'Postgres'), ALL_SCHEMAS);
});

test('a remembered schema is kept while it exists', () => {
  const schemas = ['audit', 'public'];
  assert.equal(chooseSidebarSchema('audit', schemas, 'Postgres'), 'audit');
  assert.equal(chooseSidebarSchema(ALL_SCHEMAS, schemas, 'Postgres'), ALL_SCHEMAS);
  assert.equal(chooseSidebarSchema('dropped', schemas, 'Postgres'), 'public');
  assert.equal(chooseSidebarSchema(undefined, schemas, 'Postgres'), 'public');
});

test('one schema shows bare names, and keys stay schema-qualified', () => {
  const entries = sidebarEntries(items, 'Postgres', 'public', '');
  assert.deepEqual(labels(entries), ['admin_alerts', 'Weird Name', 'refresh(integer)']);
  assert.deepEqual(entries.map(entry => entry.name), ['"public"."admin_alerts"', '"public"."Weird Name"', '"public"."refresh"']);
});

test('all schemas show qualified names, as before', () => {
  assert.deepEqual(labels(sidebarEntries(items, 'Postgres', ALL_SCHEMAS, '')), [
    '_timescaledb_internal._hyper_10_1_chunk', 'public.admin_alerts', 'public."Weird Name"',
    'audit.admin_alerts', 'public.refresh(integer)',
  ]);
});

test('a search looks in every schema, the chosen one first', () => {
  assert.deepEqual(labels(sidebarEntries(items, 'Postgres', 'public', 'ADMIN')), ['admin_alerts', 'audit.admin_alerts']);
  assert.deepEqual(labels(sidebarEntries(items, 'Postgres', 'public', 'hyper')), ['_timescaledb_internal._hyper_10_1_chunk']);
});

test('engines without schemas are left as they are', () => {
  const mysql = [table(undefined, 'users')];
  assert.deepEqual(sidebarSchemas(mysql, 'MySql'), []);
  assert.deepEqual(sidebarEntries(mysql, 'MySql', ALL_SCHEMAS, '').map(entry => [entry.name, entry.label]), [['users', 'users']]);
});
