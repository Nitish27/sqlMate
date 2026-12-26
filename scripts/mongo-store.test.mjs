import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const storage = new Map();
Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: {
  getItem: key => storage.get(key) ?? null, setItem: (key, value) => storage.set(key, value), removeItem: key => storage.delete(key),
} });

async function load() {
  const { outputFiles } = await build({
    stdin: { contents: `export * from './src/store/databaseStore';`, resolveDir: process.cwd() },
    bundle: true, platform: 'node', format: 'esm', write: false, mainFields: ['module', 'main'],
    plugins: [{ name: 'tauri-mock', setup(build) {
      build.onResolve({ filter: /^@tauri-apps\/api\/core$/ }, () => ({ path: 'core', namespace: 'tauri-mock' }));
      build.onLoad({ filter: /.*/, namespace: 'tauri-mock' }, () => ({ contents: 'export const invoke = async () => [];' }));
    } }],
  });
  return import(`data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}#${Math.random()}`);
}

test('disconnecting forgets the MongoDB load errors, so a reconnect loads databases and collections again', async () => {
  const { useDatabaseStore } = await load();
  useDatabaseStore.setState({
    openConnectionIds: ['m', 'other'], selectedConnectionId: 'm', activeConnectionId: 'm',
    savedConnections: [{ id: 'm', name: 'Mongo', type: 'MongoDb' }, { id: 'other', name: 'Other', type: 'MongoDb' }],
    mongoDatabases: { m: ['shop'] },
    mongoDatabaseErrors: { m: 'The MongoDB connection is not open.', other: 'kept' },
    mongoCollectionErrors: { m: { shop: 'The MongoDB connection is not open.' }, other: { app: 'kept' } },
  });
  await useDatabaseStore.getState().closeConnectionFromRail('m', true);
  const state = useDatabaseStore.getState();
  assert.equal(state.mongoDatabaseErrors.m, undefined);
  assert.equal(state.mongoCollectionErrors.m, undefined);
  assert.equal(state.mongoDatabases.m, undefined);
  assert.equal(state.mongoDatabaseErrors.other, 'kept', "another connection's errors stay");
  assert.deepEqual(state.mongoCollectionErrors.other, { app: 'kept' });
});
