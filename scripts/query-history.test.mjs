import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const storage = new Map();
Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
  getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: key => storage.delete(key),
} });

const { outputFiles } = await build({
  stdin: { contents: `export * from './src/store/databaseStore'; export * from './src/utils/actionReview'; export * from './src/utils/queryHistory';`, resolveDir: process.cwd() },
  bundle: true, platform: 'node', format: 'esm', write: false, mainFields: ['module', 'main'],
  plugins: [{ name: 'tauri-mock', setup(build) {
    build.onResolve({ filter: /^@tauri-apps\/api\/core$/ }, () => ({ path: 'core', namespace: 'tauri-mock' }));
    build.onLoad({ filter: /.*/, namespace: 'tauri-mock' }, () => ({ contents: 'export const invoke = (...args) => globalThis.__historyInvoke(...args);' }));
  } }],
});
const code = Buffer.from(outputFiles[0].contents).toString('base64');

const entry = (id, timestamp, sql = `select '${id}'`) => ({ id, sql, timestamp, connectionId: 'c' });

async function start({ plaintext, saved = null, fail = () => false } = {}) {
  storage.clear();
  if (plaintext) storage.set('sqlmate_query_history', JSON.stringify(plaintext));
  const disk = { history: saved, writes: 0 };
  globalThis.__historyInvoke = async (command, args) => {
    if (fail(command)) throw new Error('keychain locked');
    if (command === 'load_query_history') return disk.history;
    if (command === 'save_query_history') { disk.history = args.history; disk.writes += 1; }
    if (command === 'clear_query_history') disk.history = null;
  };
  const app = await import(`data:text/javascript;base64,${code}#${Math.random()}`);
  return { ...app, disk, db: app.useDatabaseStore };
}

test('plain text history moves into encrypted storage, then the plain text is deleted', async () => {
  const { db, disk } = await start({ plaintext: [entry('old', 1)], saved: [entry('new', 2)] });
  await db.getState().loadQueryHistory();
  assert.deepEqual(db.getState().queryHistory.map(item => item.id), ['new', 'old']);
  assert.equal(disk.history.length, 2);
  assert.equal(storage.has('sqlmate_query_history'), false);
});

test('when encrypted storage fails, nothing is lost and nothing new is written in plain text', async () => {
  const { db } = await start({ plaintext: [entry('old', 1)], fail: command => command === 'save_query_history' });
  const before = storage.get('sqlmate_query_history');
  await db.getState().loadQueryHistory();
  assert.equal(db.getState().historyStatus, 'unavailable');
  assert.match(db.getState().historyError, /keychain locked/);
  db.getState().addToHistory({ sql: "select 'secret'", connectionId: 'c' });
  assert.equal(db.getState().queryHistory.length, 1);
  assert.equal(storage.get('sqlmate_query_history'), before);
});

test('queries run while the history loads are kept', async () => {
  const { db, disk, waitForHistoryWrites } = await start({ saved: [entry('saved', 1)] });
  const loading = db.getState().loadQueryHistory();
  db.getState().addToHistory({ sql: 'select 1', connectionId: 'c' });
  await loading;
  await waitForHistoryWrites();
  assert.deepEqual(disk.history.map(item => item.sql), ['select 1', "select 'saved'"]);
});

test('pausing stops recording, and is remembered', async () => {
  const { db, disk, waitForHistoryWrites, isHistoryPaused } = await start();
  await db.getState().loadQueryHistory();
  db.getState().setHistoryPaused(true);
  db.getState().addToHistory({ sql: 'select 1', connectionId: 'c' });
  await waitForHistoryWrites();
  assert.equal(db.getState().queryHistory.length, 0);
  assert.equal(disk.writes, 0);
  assert.equal(isHistoryPaused(), true);
});

test('clearing asks first, deletes everything, and wins over a waiting write', async () => {
  const { db, disk, getReview, settleReview } = await start({ saved: [entry('saved', 1)] });
  await db.getState().loadQueryHistory();
  const cancelled = db.getState().clearQueryHistory();
  settleReview(getReview(), null);
  await cancelled;
  assert.equal(db.getState().queryHistory.length, 1);
  db.getState().addToHistory({ sql: 'select 1', connectionId: 'c' });
  db.getState().addToHistory({ sql: 'select 2', connectionId: 'c' });
  const cleared = db.getState().clearQueryHistory();
  settleReview(getReview(), 'clear');
  await cleared;
  assert.equal(disk.history, null);
  assert.equal(db.getState().queryHistory.length, 0);
});

test('a burst of queries is written once or twice, with the newest state', async () => {
  const { db, disk, waitForHistoryWrites } = await start();
  await db.getState().loadQueryHistory();
  for (let n = 0; n < 150; n++) db.getState().addToHistory({ sql: `select ${n}`, connectionId: 'c' });
  await waitForHistoryWrites();
  assert.equal(disk.history.length, 100);
  assert.equal(disk.history[0].sql, 'select 149');
  assert.ok(disk.writes <= 2, `${disk.writes} writes`);
});

test('very large statements are left out whole, never cut', async () => {
  const { limitHistory } = await start();
  const huge = entry('huge', 3, 'x'.repeat(2_000_000));
  const large = Array.from({ length: 10 }, (_, n) => entry(`l${n}`, 2, 'y'.repeat(300_000)));
  const kept = limitHistory([huge, ...large]);
  assert.equal(kept.length, 5);
  assert.ok(kept.every(item => item.sql.length === 300_000));
});
