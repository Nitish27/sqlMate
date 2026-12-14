import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/queryPlan.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { getQueryPlanNodes } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

test('PostgreSQL plan keeps nested operations and estimated metrics', () => {
  const nodes = getQueryPlanNodes({
    databaseType: 'Postgres', planningTimeMs: 3,
    plan: [{ Plan: {
      'Node Type': 'Nested Loop', 'Plan Rows': 2, 'Total Cost': 18.7,
      Plans: [{ 'Node Type': 'Index Scan', 'Relation Name': 'users', 'Index Name': 'users_pkey', 'Plan Rows': 1 }],
    } }],
  });
  assert.equal(nodes[0].title, 'Nested Loop');
  assert.equal(nodes[0].children[0].title, 'Index Scan on users');
  assert.deepEqual(nodes[0].children[0].meta, ['Index: users_pkey', 'Est. rows: 1']);
});

test('MySQL plan shows table access, index, and estimate', () => {
  const nodes = getQueryPlanNodes({
    databaseType: 'MySql', planningTimeMs: 2,
    plan: [{ table: 'orders', type: 'ALL', key: null, rows: 1200, Extra: 'Using where' }],
  });
  assert.equal(nodes[0].title, 'orders');
  assert.equal(nodes[0].badge, 'scan');
  assert.deepEqual(nodes[0].meta, ['Access: ALL', 'Est. rows: 1200', 'Using where']);
});

test('SQLite plan keeps parent-child relationships even when parent appears later', () => {
  const nodes = getQueryPlanNodes({
    databaseType: 'Sqlite', planningTimeMs: 1,
    plan: [
      { id: 5, parent: 2, detail: 'SEARCH items USING INDEX items_id (id=?)' },
      { id: 2, parent: 0, detail: 'SCAN users' },
    ],
  });
  assert.equal(nodes[0].title, 'SCAN users');
  assert.equal(nodes[0].children[0].title, 'SEARCH items USING INDEX items_id (id=?)');
});

test('malformed plan is represented as unavailable instead of crashing', () => {
  const nodes = getQueryPlanNodes({ databaseType: 'Postgres', planningTimeMs: 0, plan: null });
  assert.equal(nodes[0].title, 'Plan unavailable');
  assert.equal(getQueryPlanNodes({ databaseType: 'MySql', planningTimeMs: 0, plan: [] })[0].title, 'Plan unavailable');
});

test('DuckDB plan shows tables, conditions, and estimates without internal steps', () => {
  const scan = { children: [], name: 'SEQ_SCAN', extra_info: {
    'Estimated Cardinality': '1', Filters: '(id = 1)', Projections: ['id', 'name'], Table: 'shop.main.items', Type: 'Sequential Scan',
  } };
  const [node] = getQueryPlanNodes({
    databaseType: 'DuckDb', planningTimeMs: 1,
    plan: [{ name: 'PROJECTION', extra_info: { 'Estimated Cardinality': '0', Projections: ['__internal_decompress_string(#0)', '#1'] },
      children: [{ name: 'HASH_JOIN', extra_info: { Conditions: 'id = id', 'Join Type': 'INNER' }, children: [scan] }] }],
  });
  assert.equal(node.title, 'Projection');
  assert.deepEqual(node.meta, ['Est. rows: 0']);
  assert.deepEqual(node.children[0].meta, ['Conditions: id = id', 'Join Type: INNER']);
  const table = node.children[0].children[0];
  assert.deepEqual([table.title, table.badge], ['Seq scan on shop.main.items', 'scan']);
  assert.deepEqual(table.meta, ['Filters: (id = 1)', 'Projections: id, name', 'Est. rows: 1']);
  assert.equal(getQueryPlanNodes({ databaseType: 'DuckDb', planningTimeMs: 1, plan: null })[0].title, 'Plan unavailable');
});
