import assert from 'node:assert/strict';
import test from 'node:test';
import {
  CONNECTION_TYPES, assertNever, connectionBadge, connectionUsesSql, databaseDisplayName, engineModel, isDocumentConnection, isKeyValueConnection, isSqlConnection,
} from '../src/utils/connectionTypes.ts';

test('every engine but Redis and MongoDB holds tables and runs SQL', () => {
  const models: Record<string, string> = { Redis: 'keyValue', MongoDb: 'document' };
  for (const type of CONNECTION_TYPES) {
    assert.equal(engineModel(type.id), models[type.id] ?? 'sql', type.id);
  }
});

test('a Redis connection holds keys and values', () => {
  assert.equal(isSqlConnection('Redis'), false);
});

test('a PostgreSQL connection is a SQL connection', () => {
  assert.equal(isSqlConnection('Postgres'), true);
});

test('a connection without a type is treated as SQL', () => {
  assert.equal(engineModel(undefined), 'sql');
});

test('SQL-only loaders skip connections without SQL', () => {
  const connections = [{ id: 'pg', type: 'Postgres' as const }, { id: 'cache', type: 'Redis' as const }];
  assert.equal(connectionUsesSql(connections, 'pg'), true);
  assert.equal(connectionUsesSql(connections, 'cache'), false);
  // Unknown connections keep today's behaviour.
  assert.equal(connectionUsesSql(connections, 'missing'), true);
});

test('only Redis holds keys and values, and only MongoDB holds documents', () => {
  for (const type of CONNECTION_TYPES) {
    assert.equal(isKeyValueConnection(type.id), type.id === 'Redis', type.id);
    assert.equal(isDocumentConnection(type.id), type.id === 'MongoDb', type.id);
  }
});

test('an engine model nobody handles is an error', () => {
  assert.throws(() => assertNever('graph' as never), /Unhandled engine model: graph/);
});

test('each engine has its own two-letter badge', () => {
  const badges = CONNECTION_TYPES.map(type => connectionBadge(type.id));
  assert.deepEqual(badges, ['Po', 'My', 'Sq', 'Du', 'MS', 'Ch', 'Re', 'Mo']);
  assert.equal(new Set(badges.map(badge => badge.toUpperCase())).size, badges.length, 'two engines share a badge');
});

test('a file database shows its file name, not the folders that hold it', () => {
  assert.equal(databaseDisplayName('/Users/sam/data/sales_2026.duckdb', 'DuckDb'), 'sales_2026.duckdb');
  assert.equal(databaseDisplayName('C:\\Users\\sam\\shop.sqlite', 'Sqlite'), 'shop.sqlite');
  assert.equal(databaseDisplayName('shop.sqlite', 'Sqlite'), 'shop.sqlite');
});

test('a server database keeps its name, even with a slash in it', () => {
  assert.equal(databaseDisplayName('larkspur_staging', 'Postgres'), 'larkspur_staging');
  assert.equal(databaseDisplayName('reports/2026', 'MySql'), 'reports/2026');
});
