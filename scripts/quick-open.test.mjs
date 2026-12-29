import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/quickOpen.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { buildQuickOpenItems, searchQuickOpenItems, resolveQuickOpenTarget } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

const state = {
  activeConnectionId: 'local',
  activeDatabase: 'app',
  openConnectionIds: ['local', 'remote'],
  savedConnections: [
    { id: 'local', name: 'Local', type: 'MySql', database: 'app', host: 'localhost', environment: 'local' },
    { id: 'remote', name: 'Production', type: 'Postgres', database: 'live', host: 'prod.example', environment: 'production' },
    { id: 'closed', name: 'Archive', type: 'Sqlite', database: '/tmp/archive.db' },
  ],
  databases: ['app', 'audit'],
  sidebarItems: {
    local: [{ name: 'admins', item_type: 'Table' }, { name: 'audit_view', item_type: 'View' }, { name: 'helper', item_type: 'Function' }],
    remote: [{ name: 'remote_only', item_type: 'Table' }],
  },
  tabs: [
    { id: 'tab-local', type: 'table', title: 'admins', connectionId: 'local', database: 'app', tableName: 'admins' },
    { id: 'tab-remote', type: 'query', title: 'Reports', connectionId: 'remote', database: 'live', query: 'select 1' },
  ],
  savedQueries: [
    { id: 'saved-local', name: 'Active admins', sql: 'select * from admins', connectionId: 'local', database: 'app', updatedAt: 10 },
    { id: 'saved-closed', name: 'Archive report', sql: 'select * from archive', connectionId: 'closed', updatedAt: 11 },
  ],
  queryHistory: [
    { id: 'history-local', sql: 'select * from admins limit 5', connectionId: 'local', database: 'app', timestamp: 100 },
    { id: 'history-closed', sql: 'select * from archive', connectionId: 'closed', timestamp: 200 },
  ],
};

test('quick open only offers safe targets in open connection contexts', () => {
  const items = buildQuickOpenItems(state);
  assert.deepEqual(items.filter(item => item.kind === 'connection').map(item => item.connectionId), ['local', 'remote']);
  assert.deepEqual(items.filter(item => item.kind === 'database').map(item => item.title), ['app', 'audit']);
  assert.deepEqual(items.filter(item => item.kind === 'table').map(item => item.title), ['admins', 'audit_view']);
  assert.equal(items.some(item => item.title === 'remote_only' || item.title === 'helper'), false);
  assert.equal(items.some(item => item.connectionId === 'closed'), false);
  assert.equal(items.find(item => item.id === 'saved:saved-local').kind, 'saved');
  assert.equal(items.find(item => item.id === 'history:history-local').kind, 'history');
});

test('quick open ranks name matches before SQL-body matches and respects a result cap', () => {
  const items = buildQuickOpenItems(state);
  const results = searchQuickOpenItems(items, 'admins', 10);
  assert.equal(results[0].title, 'admins');
  assert.ok(results.some(item => item.kind === 'saved'));
  assert.ok(results.some(item => item.kind === 'history'));
  assert.deepEqual(searchQuickOpenItems(items, 'admins', 1).map(item => item.title), ['admins']);
  assert.deepEqual(searchQuickOpenItems(items, 'no-match'), []);
});

test('quick open keeps duplicate tab and table names distinguishable by kind and connection', () => {
  const items = buildQuickOpenItems(state);
  const matches = searchQuickOpenItems(items, 'admins');
  assert.ok(matches.some(item => item.kind === 'table' && item.connectionId === 'local'));
  assert.ok(matches.some(item => item.kind === 'tab' && item.connectionId === 'local'));
  assert.ok(items.find(item => item.id === 'tab:tab-remote').detail.includes('Production'));
});

test('quick open keeps DuckDB tables with the same name in different schemas distinct', () => {
  const duckdbState = {
    ...state,
    activeConnectionId: 'duckdb',
    activeDatabase: '/tmp/shop.duckdb',
    openConnectionIds: ['duckdb'],
    savedConnections: [{ id: 'duckdb', name: 'Shop', type: 'DuckDb', database: '/tmp/shop.duckdb' }],
    databases: ['/tmp/shop.duckdb'],
    sidebarItems: { duckdb: [
      { name: 'orders', schema: 'main', item_type: 'Table' },
      { name: 'orders', schema: 'archive', item_type: 'Table' },
    ] },
    tabs: [],
    savedQueries: [],
    queryHistory: [],
  };
  const tables = buildQuickOpenItems(duckdbState).filter(item => item.kind === 'table');
  assert.deepEqual(tables.map(item => item.targetId), ['"main"."orders"', '"archive"."orders"']);
  assert.equal(new Set(tables.map(item => item.id)).size, 2);
  assert.equal(resolveQuickOpenTarget(tables[1], duckdbState)?.targetId, '"archive"."orders"');
});

test('quick open rejects stale targets rather than using an old connection or database', () => {
  const items = buildQuickOpenItems(state);
  const table = items.find(item => item.id === 'table:local:Table:admins');
  const saved = items.find(item => item.id === 'saved:saved-local');
  assert.equal(resolveQuickOpenTarget(table, state)?.kind, 'table');
  assert.equal(resolveQuickOpenTarget(table, { ...state, activeDatabase: 'audit' }), null);
  assert.equal(resolveQuickOpenTarget(table, { ...state, activeConnectionId: 'remote' }), null);
  assert.equal(resolveQuickOpenTarget(saved, { ...state, openConnectionIds: ['remote'] }), null);
  assert.equal(resolveQuickOpenTarget(saved, state)?.kind, 'saved');
});

test('quick open names a Redis keys tab by its database label', () => {
  const items = buildQuickOpenItems({
    ...state,
    activeConnectionId: 'cache',
    activeDatabase: '0',
    openConnectionIds: ['cache'],
    savedConnections: [{ id: 'cache', name: 'Cache', type: 'Redis', database: '0', host: 'localhost' }],
    sidebarItems: {},
    tabs: [{ id: 'keys-3', type: 'keys', title: 'db3', connectionId: 'cache', database: '3', keyPattern: '*' }],
    savedQueries: [],
    queryHistory: [],
  });
  const tab = items.find(item => item.id === 'tab:keys-3');
  assert.equal(tab.detail, 'Open tab | Cache / db3');
  assert.equal(tab.database, '3');
});

test('quick open lists the loaded collections of a MongoDB connection, buckets once and internals hidden', () => {
  const mongoState = {
    ...state,
    activeConnectionId: 'docs',
    activeDatabase: 'shop',
    openConnectionIds: ['docs'],
    savedConnections: [{ id: 'docs', name: 'Docs', type: 'MongoDb', database: 'shop', host: 'localhost' }],
    databases: ['shop', 'logs'],
    sidebarItems: {},
    tabs: [],
    savedQueries: [],
    queryHistory: [],
    mongoCollections: {
      docs: {
        shop: [
          { name: 'orders', kind: 'collection', capped: false, bucket: null, system: false, encrypted: false, shardKey: null, readOnly: null },
          { name: 'fs.files', kind: 'collection', capped: false, bucket: 'fs', system: false, encrypted: false, shardKey: null, readOnly: 'x' },
          { name: 'fs.chunks', kind: 'collection', capped: false, bucket: 'fs', system: false, encrypted: false, shardKey: null, readOnly: 'x' },
          { name: 'system.buckets.metrics', kind: 'collection', capped: false, bucket: null, system: true, encrypted: false, shardKey: null, readOnly: 'x' },
        ],
        logs: [{ name: 'recent', kind: 'view', capped: false, bucket: null, system: false, encrypted: false, shardKey: null, readOnly: 'x' }],
      },
      other: { app: [{ name: 'hidden', kind: 'collection', capped: false, bucket: null, system: false, encrypted: false, shardKey: null, readOnly: null }] },
    },
  };
  const collections = buildQuickOpenItems(mongoState).filter(item => item.kind === 'collection');
  assert.deepEqual(collections.map(item => [item.title, item.database, item.detail]), [
    ['fs', 'shop', 'Bucket | Docs / shop'],
    ['orders', 'shop', 'Collection | Docs / shop'],
    ['recent', 'logs', 'View | Docs / logs'],
  ]);
  const orders = collections[1];
  assert.equal(resolveQuickOpenTarget(orders, mongoState)?.targetId, 'orders');
  assert.equal(resolveQuickOpenTarget(orders, { ...mongoState, mongoCollections: { docs: { shop: [] } } }), null);
  assert.equal(searchQuickOpenItems(buildQuickOpenItems(mongoState), 'orders')[0].kind, 'collection');
});

test('quick open shows a file database by its file name, and still finds it by folder', () => {
  const path = '/Users/sam/data/shop.duckdb';
  const fileState = {
    ...state,
    activeConnectionId: 'duckdb',
    activeDatabase: path,
    openConnectionIds: ['duckdb'],
    savedConnections: [{ id: 'duckdb', name: 'Shop', type: 'DuckDb', database: path, environment: 'local' }],
    databases: [path],
    sidebarItems: { duckdb: [{ name: 'orders', schema: 'main', item_type: 'Table' }] },
    tabs: [{ id: 'tab-file', type: 'query', title: 'Totals', connectionId: 'duckdb', database: path, query: 'select 1' }],
    savedQueries: [{ id: 'saved-file', name: 'Totals', sql: 'select 1', connectionId: 'duckdb', database: path, updatedAt: 1 }],
    queryHistory: [{ id: 'history-file', sql: 'select count(*) from orders', connectionId: 'duckdb', database: path, timestamp: 1 }],
  };
  const items = buildQuickOpenItems(fileState);
  assert.deepEqual(items.filter(item => `${item.title} ${item.detail}`.includes('/Users/sam')).map(item => item.id), []);
  assert.equal(items.find(item => item.kind === 'database').title, 'shop.duckdb');
  assert.equal(items.find(item => item.kind === 'connection').detail, 'LOCAL | shop.duckdb');
  assert.equal(items.find(item => item.id === 'history:history-file').detail, 'History | Shop / shop.duckdb');
  // The full path still opens the database and still matches a search by folder.
  assert.equal(items.find(item => item.kind === 'database').targetId, path);
  assert.ok(searchQuickOpenItems(items, 'data').some(item => item.kind === 'connection'));
});

test('quick open lists each history query once, at its latest run', () => {
  const sql = 'select * from admins limit 5';
  const items = buildQuickOpenItems({
    ...state,
    queryHistory: [
      { id: 'run-1', sql, connectionId: 'local', database: 'app', timestamp: 100 },
      { id: 'run-3', sql: `${sql}\n`, connectionId: 'local', database: 'app', timestamp: 300 },
      { id: 'run-2', sql, connectionId: 'local', database: 'app', timestamp: 200 },
      { id: 'other-db', sql, connectionId: 'local', database: 'audit', timestamp: 150 },
      { id: 'other-sql', sql: 'select 2', connectionId: 'local', database: 'app', timestamp: 50 },
    ],
  });
  assert.deepEqual(items.filter(item => item.kind === 'history').map(item => item.id), ['history:run-3', 'history:other-db', 'history:other-sql']);
});
