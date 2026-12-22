import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/connectionClarity.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { connectionIdentity, safetyModeDescription, requiresProtectionDowngradeConfirmation } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

test('connection identity shows the actual environment and database target without secrets', () => {
  const identity = connectionIdentity({
    name: 'Billing', type: 'MySql', environment: 'production', host: 'db.example.com', port: 3306,
    username: 'admin', database: 'billing', password: 'secret', color: 'red',
  });
  assert.equal(identity.environment, 'PRODUCTION');
  assert.equal(identity.target, 'billing @ db.example.com:3306');
  assert.equal(identity.description, 'Billing | PRODUCTION tag | billing @ db.example.com:3306');
  assert.equal(identity.description.includes('secret'), false);
});

test('untagged and SQLite connections do not pretend to be local servers', () => {
  assert.equal(connectionIdentity({ name: 'Archive', type: 'Sqlite', database: '/tmp/archive.db' }).environment, 'UNTAGGED');
  assert.equal(connectionIdentity({ name: 'Archive', type: 'Sqlite', database: '/tmp/archive.db' }).target, '/tmp/archive.db');
});

test('DuckDB connections identify the selected local file', () => {
  assert.equal(connectionIdentity({ name: 'Warehouse', type: 'DuckDb', database: '/tmp/warehouse.duckdb' }).target, '/tmp/warehouse.duckdb');
});

test('mode descriptions reflect actual SQL approval behavior', () => {
  assert.match(safetyModeDescription('Alert'), /every SQL query and data change/i);
  assert.match(safetyModeDescription('Safe'), /read-only SELECT/i);
  assert.match(safetyModeDescription('Silent'), /without confirmation/i);
});

test('reducing protection requires confirmation, increasing it does not', () => {
  assert.equal(requiresProtectionDowngradeConfirmation('Safe', 'Alert'), true);
  assert.equal(requiresProtectionDowngradeConfirmation('Alert', 'Silent'), true);
  assert.equal(requiresProtectionDowngradeConfirmation('Silent', 'Safe'), false);
});

test('a Redis target names its numbered database', () => {
  assert.equal(connectionIdentity({ type: 'Redis', host: 'cache.example.com', port: 6379, database: '3' }).target, 'db3 @ cache.example.com:6379');
  assert.equal(connectionIdentity({ type: 'Redis', host: 'cache.example.com', port: 6379 }).target, 'db0 @ cache.example.com:6379');
});

test('a MongoDB target names its default database, or MongoDB, and its hosts', () => {
  assert.equal(connectionIdentity({ type: 'MongoDb', host: 'db.example.com', port: 27017, database: 'shop' }).target, 'shop @ db.example.com:27017');
  assert.equal(connectionIdentity({ type: 'MongoDb', host: 'db.example.com', port: 27017 }).target, 'MongoDB @ db.example.com:27017');
  assert.equal(connectionIdentity({ type: 'MongoDb', host: 'h1:27017,h2:27018', port: 27017 }).target, 'MongoDB @ h1:27017,h2:27018');
  assert.equal(connectionIdentity({ type: 'MongoDb', host: 'cluster0.x.mongodb.net', port: 27017, mongo: { srv: true } }).target, 'MongoDB @ cluster0.x.mongodb.net');
});

test('Redis safety modes describe commands, and Alert asks only before changes', () => {
  assert.match(safetyModeDescription('Alert', 'Redis'), /reads run at once/i);
  assert.match(safetyModeDescription('Safe', 'Redis'), /changes are blocked/i);
  assert.doesNotMatch(safetyModeDescription('Safe', 'Redis'), /SELECT|SQL/);
  assert.match(safetyModeDescription('Alert', 'Postgres'), /every SQL query/i);
});
