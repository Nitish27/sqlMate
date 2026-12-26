import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/connectionTypes.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { CONNECTION_TYPES, OTHER_DATABASES, defaultConnectionPort, engineCan, filterConnectionTypes, filterOtherDatabases, isReadOnlyPreview, moveConnectionTypeSelection } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

test('the chooser offers only supported drivers', () => {
  assert.deepEqual(CONNECTION_TYPES.map(type => type.id), ['Postgres', 'MySql', 'Sqlite', 'DuckDb', 'SqlServer', 'ClickHouse', 'Redis', 'MongoDb']);
});

test('ClickHouse is an HTTPS driver with locked read-only mode', () => {
  const [driver] = filterConnectionTypes('clickhouse');
  assert.equal(driver?.kind, 'server');
  assert.equal(driver?.id, 'ClickHouse');
  assert.equal(defaultConnectionPort(driver.id), 8443);
  assert.equal(isReadOnlyPreview(driver.id), true);
  assert.deepEqual(filterOtherDatabases('clickhouse'), []);
});

test('SQL Server is a TCP driver with locked read-only mode', () => {
  const [driver] = filterConnectionTypes('mssql');
  assert.equal(driver.kind, 'server');
  assert.equal(driver.id, 'SqlServer');
  assert.equal(defaultConnectionPort(driver.id), 1433);
  assert.equal(isReadOnlyPreview(driver.id), true);
  assert.deepEqual(filterOtherDatabases('sql server'), []);
});

test('DuckDB can be changed, and only offers what it has', () => {
  assert.equal(isReadOnlyPreview('DuckDb'), false);
  const can = engineCan('DuckDb');
  assert.ok(can.writes && can.filters && can.explain && can.parameters && can.transfer && can.parquet);
  assert.ok(!can.compare && !can.ssh && !can.createDatabase);
  for (const { id, kind } of CONNECTION_TYPES) assert.equal(engineCan(id).file, kind === 'file');
});

test('search finds database names and compatible aliases', () => {
  assert.deepEqual(filterConnectionTypes(' mariaDB ').map(type => type.id), ['MySql']);
  assert.deepEqual(filterConnectionTypes('file').map(type => type.id), ['Sqlite', 'DuckDb']);
  assert.deepEqual(filterConnectionTypes('unsupported'), []);
});

test('keyboard selection wraps and handles an empty search', () => {
  assert.equal(moveConnectionTypeSelection(0, 4, -1), 3);
  assert.equal(moveConnectionTypeSelection(3, 4, 1), 0);
  assert.equal(moveConnectionTypeSelection(0, 0, 1), 0);
});

test('Redis is a server driver that Valkey users can find', () => {
  assert.deepEqual(filterConnectionTypes('valkey').map(type => type.id), ['Redis']);
  assert.equal(defaultConnectionPort('Redis'), 6379);
  assert.equal(isReadOnlyPreview('Redis'), false);
  assert.deepEqual(filterOtherDatabases('redis'), []);
});

test('unsupported databases are discoverable but never offered as working drivers', () => {
  assert.deepEqual(filterOtherDatabases('snow'), ['Snowflake']);
  assert.ok(OTHER_DATABASES.includes('Snowflake'));
  assert.ok(CONNECTION_TYPES.every(type => !OTHER_DATABASES.includes(type.name)));
});

test('MongoDB is a server driver that Atlas users can find', () => {
  assert.deepEqual(filterConnectionTypes('atlas').map(type => type.id), ['MongoDb']);
  assert.deepEqual(filterConnectionTypes('mongo').map(type => type.id), ['MongoDb']);
  assert.equal(defaultConnectionPort('MongoDb'), 27017);
  assert.equal(isReadOnlyPreview('MongoDb'), false);
  assert.deepEqual(filterOtherDatabases('mongo'), []);
});
