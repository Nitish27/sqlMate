import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/urlParser.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { parseConnectionUrl } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

test('SQLite URL import preserves an absolute path', () => {
  assert.equal(parseConnectionUrl('sqlite:///tmp/test.db')?.database, '/tmp/test.db');
});

test('URL import retains the requested TLS verification mode', () => {
  assert.deepEqual(parseConnectionUrl('postgres://user:pass@db.example.com/app?sslmode=verify-full'), {
    db_type: 'Postgres',
    host: 'db.example.com',
    port: undefined,
    username: 'user',
    password: 'pass',
    database: 'app',
    ssl_enabled: true,
    ssl_mode: 'verify-full',
  });
});

test('a Redis URL fills in the default port and database', () => {
  const parsed = parseConnectionUrl('redis://localhost');
  assert.equal(parsed?.db_type, 'Redis');
  assert.equal(parsed.host, 'localhost');
  assert.equal(parsed.port, 6379);
  assert.equal(parsed.database, '0');
  assert.equal(parsed.ssl_enabled, false);
  assert.equal(parsed.username, undefined);
  assert.equal(parsed.password, undefined);
});

test('rediss turns TLS on and decodes the user and password', () => {
  const parsed = parseConnectionUrl('rediss://u:p%40ss@h:6380/2');
  assert.equal(parsed?.db_type, 'Redis');
  assert.equal(parsed.username, 'u');
  assert.equal(parsed.password, 'p@ss');
  assert.equal(parsed.port, 6380);
  assert.equal(parsed.database, '2');
  assert.equal(parsed.ssl_enabled, true);
  assert.equal(parsed.ssl_mode, 'verify-full');
  assert.equal(parseConnectionUrl('redis://:only-secret@h').password, 'only-secret');
  assert.equal(parseConnectionUrl('redis://:only-secret@h').username, undefined);
});

test('a Redis database must be a number', () => {
  assert.equal(parseConnectionUrl('redis://h/x'), null);
  assert.equal(parseConnectionUrl('redis://h/1/2'), null);
});
