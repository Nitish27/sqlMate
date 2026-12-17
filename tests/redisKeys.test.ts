import assert from 'node:assert/strict';
import test from 'node:test';
import { bytesDisplay, bytesKey, databaseLabel } from '../src/utils/redisKeys.ts';

test('text bytes show as they are', () => {
  assert.equal(bytesDisplay({ text: 'user:1' }), 'user:1');
  assert.equal(bytesDisplay({ text: 'tab\there é' }), 'tab\\x09here é');
});

test('binary bytes show like redis-cli, the same way the backend does', () => {
  assert.equal(bytesDisplay({ base64: 'rO0A' }), '\\xac\\xed\\x00');
  // "café" followed by a byte that is not UTF-8.
  assert.equal(bytesDisplay({ base64: 'Y2Fmw6n/' }), 'café\\xff');
});

test('equal bytes give equal keys, whatever their encoding', () => {
  assert.equal(bytesKey({ text: 'a' }), bytesKey({ base64: 'YQ==' }));
  assert.notEqual(bytesKey({ text: 'a' }), bytesKey({ text: 'b' }));
  assert.notEqual(bytesKey({ base64: 'rO0A' }), bytesKey({ base64: 'rO0B' }));
});

test('databases are labelled by their number', () => {
  assert.equal(databaseLabel(3), 'db3');
});
