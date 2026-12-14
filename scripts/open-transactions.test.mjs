import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { build } from 'esbuild';

const storage = new Map();
Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
  getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: key => storage.delete(key),
} });

async function load() {
  const { outputFiles } = await build({
    stdin: { contents: `export * from './src/store/databaseStore'; export * from './src/store/transactionStore'; export * from './src/store/recoveryStore'; export * from './src/utils/actionReview'; export * from './src/utils/openTransactions';`, resolveDir: process.cwd() },
    bundle: true, platform: 'node', format: 'esm', write: false, mainFields: ['module', 'main'],
    plugins: [{ name: 'tauri-mock', setup(build) {
      build.onResolve({ filter: /^@tauri-apps\/api\/core$/ }, () => ({ path: 'core', namespace: 'tauri-mock' }));
      build.onLoad({ filter: /.*/, namespace: 'tauri-mock' }, () => ({ contents: 'export const invoke = (...args) => globalThis.__transactionInvoke(...args);' }));
    } }],
  });
  return import(`data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}#${Math.random()}`);
}

async function setup(state) {
  const app = await load();
  const calls = [];
  let finishError = null;
  globalThis.__transactionInvoke = async (command, args) => {
    calls.push({ command, args });
    if (command === 'finish_transaction') {
      return { session: { connection_id: 'c', session_id: args.sessionId, state: finishError ? state : 'idle', notice: null }, error: finishError };
    }
    if (command === 'get_sidebar_items') return [];
  };
  app.useDatabaseStore.setState({ activeConnectionId: 'c', activeDatabase: 'one', openConnectionIds: ['c'], savedQueryStatus: 'ready',
    savedConnections: [{ id: 'c', name: 'Demo', type: 'Postgres', database: 'one' }] });
  app.useRecoveryStore.setState({ status: 'ready' });
  app.useDatabaseStore.getState().openTab({ type: 'query', connectionId: 'c', title: 'Work', query: '' });
  const tabId = app.useDatabaseStore.getState().activeTabId;
  app.useTransactionStore.getState().apply({ connection_id: 'c', session_id: tabId, state, notice: null });
  const answer = async choice => {
    for (let tries = 0; tries < 50 && !app.getReview(); tries++) await new Promise(resolve => setImmediate(resolve));
    const review = app.getReview();
    assert.ok(review, 'expected a question about the open transaction');
    app.settleReview(review, choice);
    return review;
  };
  const sent = command => calls.filter(call => call.command === command);
  return { ...app, tabId, answer, sent, db: app.useDatabaseStore, failWith: error => { finishError = error; } };
}

for (const [name, act, command] of [
  ['closing the tab', app => app.db.getState().closeTab(app.tabId), 'close_query_session'],
  ['disconnecting', app => app.db.getState().closeConnectionFromRail('c'), 'disconnect'],
  ['switching the database', app => app.db.getState().setActiveDatabase('two'), 'switch_database'],
  ['turning on read-only protection', app => app.db.getState().setSafeMode('Safe'), 'set_connection_safety_mode'],
]) {
  test(`${name} asks about an open transaction, and Cancel changes nothing`, async () => {
    const app = await setup('open');
    let running = act(app);
    const review = await app.answer(null);
    await running;
    assert.match(review.title, /Work has an open transaction/);
    assert.equal(app.sent(command).length, 0);
    assert.equal(app.sent('finish_transaction').length, 0);
    assert.ok(app.db.getState().tabs.some(tab => tab.id === app.tabId));

    running = act(app);
    await app.answer('commit');
    await running;
    assert.deepEqual(app.sent('finish_transaction')[0].args, { connectionId: 'c', sessionId: app.tabId, commit: true });
    assert.equal(app.sent(command).length, 1);
  });
}

test('a commit that fails keeps the tab and its transaction', async () => {
  const app = await setup('open');
  app.failWith('duplicate key value');
  const closing = app.db.getState().closeTab(app.tabId);
  await app.answer('commit');
  await closing;
  assert.ok(app.db.getState().tabs.some(tab => tab.id === app.tabId));
  assert.equal(app.sent('close_query_session').length, 0);
  assert.match(app.db.getState().tabCloseNotice, /duplicate key value/);
  assert.equal(app.useTransactionStore.getState().sessions[app.tabId].state, 'open');
});

test('a failed transaction can only be rolled back', async () => {
  const app = await setup('failed');
  const closing = app.db.getState().closeTab(app.tabId);
  const review = await app.answer('rollback');
  await closing;
  assert.deepEqual(review.actions.map(action => action.id), ['rollback']);
  assert.equal(app.db.getState().tabs.length, 0);
});

test('nothing is asked when no transaction is open', async () => {
  const app = await setup('idle');
  await app.db.getState().closeTab(app.tabId);
  assert.equal(app.getReview(), null);
  assert.equal(app.db.getState().tabs.length, 0);
  assert.equal(app.sent('close_query_session').length, 1);
});

test('a running query keeps its tab mounted when another tab is shown', () => {
  const app = readFileSync('src/App.tsx', 'utf8');
  assert.match(app, /tab\.id === activeTab\?\.id \|\| runningTabs\[tab\.id\]/);
  assert.match(readFileSync('src/hooks/useStreamingQuery.ts', 'utf8'), /sessionId: tabId/);
});
