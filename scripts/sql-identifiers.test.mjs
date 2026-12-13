import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/sqlIdentifiers.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { quoteTableReference, sidebarTableName, tableDisplayName } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

test('SQL Server table references distinguish schemas and quote bracketed identifiers', () => {
  const ref = sidebarTableName('orders]2026', 'sales.eu', 'SqlServer');
  assert.notEqual(ref, sidebarTableName('orders]2026', 'dbo', 'SqlServer'));
  assert.equal(quoteTableReference(ref, 'SqlServer'), '[sales.eu].[orders]]2026]');
  assert.equal(tableDisplayName(sidebarTableName('Orders', 'dbo', 'SqlServer'), 'SqlServer'), 'dbo.Orders');
  assert.equal(quoteTableReference('orders', 'SqlServer'), '[dbo].[orders]');
});

test('DuckDB table references quote schema and table separately', () => {
  assert.equal(quoteTableReference('archive.orders', 'DuckDb'), '"archive"."orders"');
  assert.equal(quoteTableReference('orders', 'DuckDb'), '"main"."orders"');
  const odd = sidebarTableName('odd.name', 'archive', 'DuckDb');
  assert.equal(odd, '"archive"."odd.name"');
  assert.equal(quoteTableReference(odd, 'DuckDb'), odd);
  assert.equal(tableDisplayName(odd, 'DuckDb'), 'archive."odd.name"');
});

test('ClickHouse quotes a bare table as one identifier even with dots and escape characters', () => {
  const label = String.raw`event.log\"draft`;
  assert.equal(sidebarTableName(label, null, 'ClickHouse'), label);
  assert.equal(quoteTableReference(label, 'ClickHouse'), String.raw`"event.log\\\"draft"`);
});

test('legacy PostgreSQL references go to public; MySQL and SQLite remain unqualified', () => {
  assert.equal(quoteTableReference('orders', 'Postgres'), '"public"."orders"');
  assert.equal(quoteTableReference('orders', 'MySql'), '`orders`');
  assert.equal(quoteTableReference('orders', 'Sqlite'), '"orders"');
});
