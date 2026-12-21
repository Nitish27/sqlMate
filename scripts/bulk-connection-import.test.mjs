import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

async function load(contents) {
  const { outputFiles } = await build({
    stdin: { contents, resolveDir: process.cwd() },
    bundle: true, platform: 'node', format: 'esm', write: false, mainFields: ['module', 'main'],
    plugins: [{ name: 'no-tauri', setup(build) {
      build.onResolve({ filter: /^@tauri-apps\/api\/core$/ }, () => ({ path: 'core', namespace: 'no-tauri' }));
      build.onLoad({ filter: /.*/, namespace: 'no-tauri' }, () => ({ contents: 'export const invoke = () => { throw new Error("Import must not invoke Tauri"); };' }));
    } }],
  });
  return import(`data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`);
}

const { previewBulkConnections } = await load('export * from "./src/utils/bulkConnectionImport";');

test('previews PostgreSQL and MariaDB profiles without retaining credentials or URLs', () => {
  const preview = previewBulkConnections([
    'postgresql://report%20reader:p%40ssword@db.example.com/analytics?sslmode=verify-ca',
    'mariadb://analyst@[::1]:3307/?sslmode=disable',
  ].join('\r\n'), []);
  assert.deepEqual(preview.rows.map(row => row.status), ['ready', 'ready']);
  const [pg, mysql] = preview.rows.map(row => row.profile);
  assert.deepEqual(pg, {
    type: 'Postgres', host: 'db.example.com', port: 5432, username: 'report reader',
    database: 'analytics', ssl_mode: 'verify-ca',
  });
  assert.deepEqual(mysql, { type: 'MySql', host: '::1', port: 3307, username: 'analyst', ssl_mode: 'disable' });
  assert.doesNotMatch(JSON.stringify(preview), /p%40ssword|p@ssword|postgresql:\/\//);
});

test('identifies duplicates by direct connection target without replacing existing profiles', () => {
  const existing = [{ id: 'saved', name: 'Saved', type: 'Postgres', host: 'DB.EXAMPLE.COM', username: 'reader', database: 'app' }];
  const preview = previewBulkConnections([
    'postgres://reader@db.example.com:5432/app',
    '',
    'postgres://writer@db.example.com/app',
    'POSTGRESQL://writer@DB.EXAMPLE.COM:5432/app?sslmode=require',
    'postgres://writer@db.example.com/other',
  ].join('\n'), existing);
  assert.deepEqual(preview.rows.map(({ line, status }) => [line, status]), [[1, 'existing'], [3, 'ready'], [4, 'duplicate'], [5, 'ready']]);
  assert.equal(preview.rows[1].profile.ssl_mode, 'verify-full');
  assert.equal(previewBulkConnections('postgres://reader@db.example.com/app', [{ ...existing[0], ssh_enabled: true }]).rows[0].status, 'ready');
});

test('skips invalid and unsupported input without leaking raw data or silently dropping URL options', () => {
  const invalid = [
    'sqlserver://u:supersecret@example.com/app', 'not a URL supersecret',
    'postgres://u@db.example.com', 'mysql://db.example.com/app', 'mysql://u@db.example.com:0/app',
    'mysql://u@db.example.com/app?sslmode=unknown', 'mysql://u@db.example.com/app?sslmode=verify-full&sslmode=disable',
    'postgres://u@db.example.com/app?sslrootcert=supersecret', 'postgres://u@db.example.com/app#supersecret',
    'postgres://u@db.example.com/app?host=other.example.com', 'postgres://u@first.example.com,second.example.com/app',
    'postgres://u@db.example.com/bad%00name', 'postgres://u@db.example.com/extra/path',
    'postgres://u@db.example.com/./app',
  ];
  const { rows } = previewBulkConnections(invalid.join('\n'), []);
  assert.deepEqual(rows.map(row => row.status), ['unsupported', ...invalid.slice(1).map(() => 'invalid')]);
  assert.ok(rows.every(row => !row.profile));
  assert.doesNotMatch(JSON.stringify(rows), /supersecret/);
});

test('imports Redis URLs with an optional user and a numbered database', () => {
  const preview = previewBulkConnections([
    'redis://cache.example.com',
    'rediss://app:redis-secret@cache.example.com:6380/2',
    'redis://cache.example.com/x',
    'redis://cache.example.com/0?timeout=5',
    'rediss://cache.example.com/0#insecure',
  ].join('\n'), []);
  assert.deepEqual(preview.rows.map(row => row.status), ['ready', 'ready', 'invalid', 'invalid', 'invalid']);
  const [plain, tls] = preview.rows.map(row => row.profile);
  assert.deepEqual(plain, { type: 'Redis', host: 'cache.example.com', port: 6379, username: '', database: '0', ssl_mode: 'disable' });
  assert.deepEqual(tls, { type: 'Redis', host: 'cache.example.com', port: 6380, username: 'app', database: '2', ssl_mode: 'verify-full' });
  assert.doesNotMatch(JSON.stringify(preview), /redis-secret/);
  const existing = [{ id: 'saved', name: 'Saved', type: 'Redis', host: 'cache.example.com', database: '0' }];
  assert.equal(previewBulkConnections('redis://cache.example.com', existing).rows[0].status, 'existing');
});

test('bounds the number of lines and input characters', () => {
  assert.match(previewBulkConnections(' '.repeat(129_000), []).error, /large/i);
  assert.match(previewBulkConnections('mysql://u@db.example.com\n'.repeat(101), []).error, /100/);
  assert.match(previewBulkConnections(' \n ', []).error, /at least one/i);
});

test('saves selected profiles in one write without connecting or overwriting duplicates', async () => {
  const writes = [];
  let fail = true;
  Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
    getItem: () => null,
    setItem: (key, value) => {
      if (fail) throw new Error('Disk unavailable');
      writes.push([key, JSON.parse(value)]);
    },
  } });
  try {
    const { useDatabaseStore: store } = await load('export * from "./src/store/databaseStore";');
    const [a, b] = previewBulkConnections('postgres://u:sacrificial@db.example.com/app\nmysql://x@other.example.com', []).rows.map(row => row.profile);
    const skip = { ...a, database: 'not-selected' };
    const hadProfile = { id: 'original', type: 'MySql', name: 'Original', host: 'other.example.com', username: 'x', safetyMode: 'Safe' };
    store.setState({ savedConnections: [hadProfile] });
    assert.throws(() => store.getState().importConnections([a, b]), /Disk unavailable/);
    assert.deepEqual(store.getState().savedConnections, [hadProfile]);
    fail = false;
    assert.equal(store.getState().importConnections([a, b, a]), 1);
    assert.equal(store.getState().importConnections([a]), 0);
    const [original, imported] = store.getState().savedConnections;
    assert.deepEqual(original, hadProfile);
    assert.equal(imported.database, a.database);
    assert.notEqual(imported.database, skip.database);
    assert.equal(imported.ssl_mode, 'verify-full');
    assert.equal(imported.ssl_enabled, true);
    assert.equal(imported.safetyMode, 'Alert');
    assert.equal(imported.aiEnabled, false);
    assert.equal(imported.rememberCredentials, false);
    assert.equal(store.getState().activeConnectionId, null);
    assert.deepEqual(writes, [['sqlmate_saved_connections', [original, imported]]]);
    assert.doesNotMatch(JSON.stringify(writes), /sacrificial|password|private_key/i);
  } finally {
    delete globalThis.localStorage;
  }
});
