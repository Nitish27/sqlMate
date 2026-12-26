import assert from 'node:assert/strict';
import test from 'node:test';
import { queryScreen, queryTabTitle, sidebarScreen } from '../src/utils/engineScreens.ts';
import type { EngineModel } from '../src/utils/connectionTypes.ts';

const MODELS: EngineModel[] = ['sql', 'keyValue', 'document'];

test('each engine model gets its own sidebar', () => {
  assert.deepEqual(MODELS.map(sidebarScreen), ['sqlTree', 'redis', 'documents']);
});

test('each engine model gets its own query tab', () => {
  assert.deepEqual(MODELS.map(queryScreen), ['sqlEditor', 'redisConsole', 'mongoConsole']);
});

test('only SQL engines call their query tab a SQL query', () => {
  assert.deepEqual(MODELS.map(queryTabTitle), ['SQL Query', 'Console', 'Console']);
});

test('an unknown model is an error, not a silent fallback', () => {
  assert.throws(() => sidebarScreen('graph' as EngineModel), /Unhandled engine model: graph/);
  assert.throws(() => queryScreen('graph' as EngineModel), /Unhandled engine model: graph/);
});
