import assert from 'node:assert/strict';
import test from 'node:test';
import {
  bytesDisplay, bytesKey, databaseLabel, formatSize, formatTtl, keysFooter, mergeKeyPage, moveKeySelection, selectKey,
} from '../src/utils/redisKeys.ts';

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

test('time to live reads in the largest two units', () => {
  assert.equal(formatTtl(null), '—');
  assert.equal(formatTtl(400), '<1s');
  assert.equal(formatTtl(42_000), '42s');
  assert.equal(formatTtl(29 * 60_000 + 59_000), '29m');
  assert.equal(formatTtl((5 * 60 + 3) * 60_000), '5h 3m');
  assert.equal(formatTtl(((3 * 24 + 4) * 60 + 10) * 60_000), '3d 4h');
});

test('strings are sized in bytes, collections in items', () => {
  assert.equal(formatSize('string', 512), '512 B');
  assert.equal(formatSize('string', 1234), '1.2 KB');
  assert.equal(formatSize('string', 1.5 * 1024 * 1024), '1.5 MB');
  assert.equal(formatSize('hash', 44), '44 items');
  assert.equal(formatSize('set', 1), '1 item');
  assert.equal(formatSize('ReJSON-RL', null), '—');
});

const summary = (text: string, ttl_ms: number | null = null) => ({ key: { text }, kind: 'string', ttl_ms, size: 1 });

test('a new page merges in without duplicates, sorted by name', () => {
  const first = mergeKeyPage([], { keys: [summary('user:10'), summary('user:2')], cursor: '7', total: 3 });
  assert.deepEqual(first.map(row => row.name), ['user:2', 'user:10']);
  const second = mergeKeyPage(first, { keys: [summary('user:2', 5000), summary('user:1')], cursor: '0', total: 3 });
  assert.deepEqual(second.map(row => row.name), ['user:1', 'user:2', 'user:10']);
  // The later page has the fresher time to live.
  assert.equal(second[1].ttl_ms, 5000);
});

test('the same bytes merge even when one page sent them as base64', () => {
  const rows = mergeKeyPage([], { keys: [summary('a'), { key: { base64: 'YQ==' }, kind: 'string', ttl_ms: null, size: 1 }], cursor: '0', total: 1 });
  assert.equal(rows.length, 1);
});

const ids = ['a', 'b', 'c', 'd'];
const none = { selected: [], anchor: null, focus: null };

test('a click selects one key, cmd toggles, shift selects the range from the anchor', () => {
  let selection = selectKey(none, ids, 'b', 'only');
  assert.deepEqual(selection, { selected: ['b'], anchor: 'b', focus: 'b' });
  selection = selectKey(selection, ids, 'd', 'toggle');
  assert.deepEqual(selection.selected, ['b', 'd']);
  selection = selectKey(selection, ids, 'b', 'toggle');
  assert.deepEqual(selection.selected, ['d']);
  selection = selectKey({ selected: ['b'], anchor: 'b', focus: 'b' }, ids, 'd', 'range');
  assert.deepEqual(selection, { selected: ['b', 'c', 'd'], anchor: 'b', focus: 'd' });
  // A range from a key that is no longer listed selects only the clicked key.
  assert.deepEqual(selectKey({ selected: ['z'], anchor: 'z', focus: 'z' }, ids, 'c', 'range').selected, ['c']);
});

test('arrow keys move the selection and stop at either end', () => {
  assert.deepEqual(moveKeySelection(none, ids, 1, false).selected, ['a']);
  const atC = { selected: ['c'], anchor: 'c', focus: 'c' };
  assert.deepEqual(moveKeySelection(atC, ids, -1, false), { selected: ['b'], anchor: 'b', focus: 'b' });
  assert.deepEqual(moveKeySelection({ selected: ['d'], anchor: 'd', focus: 'd' }, ids, 1, false).selected, ['d']);
  // Shift keeps the anchor and extends.
  assert.deepEqual(moveKeySelection(moveKeySelection(atC, ids, -1, true), ids, -1, true).selected, ['a', 'b', 'c']);
  assert.deepEqual(moveKeySelection(none, [], 1, false), none);
});

test('the footer says what is loaded and what the total counts', () => {
  assert.equal(keysFooter({ loaded: 200, total: 12408, complete: false, filtered: false, database: 3 }), 'Loaded 200 of 12,408 keys');
  assert.equal(keysFooter({ loaded: 12408, total: 12408, complete: true, filtered: false, database: 3 }), '12,408 keys');
  assert.equal(keysFooter({ loaded: 1, total: 1, complete: true, filtered: false, database: 3 }), '1 key');
  assert.equal(keysFooter({ loaded: 37, total: 12408, complete: false, filtered: true, database: 3 }), 'Loaded 37 matching keys so far. db3 holds 12,408 keys.');
  assert.equal(keysFooter({ loaded: 37, total: 12408, complete: true, filtered: true, database: 3 }), '37 matching keys. db3 holds 12,408 keys.');
});
