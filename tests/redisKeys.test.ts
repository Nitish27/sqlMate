import assert from 'node:assert/strict';
import test from 'node:test';
import {
  bytesDisplay, bytesKey, contentRows, databaseLabel, formatSize, formatTtl, hexDump, keysFooter, mergeContent, mergeKeyPage,
  moveKeySelection, prettyJson, selectKey, stringViews, valueText,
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
  assert.equal(formatSize('string', 512 * 1024), '512 KB');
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

test('JSON is offered only for objects and arrays, and keeps every number as written', () => {
  assert.equal(prettyJson('{"a":1,"b":[true,null]}'), '{\n  "a": 1,\n  "b": [\n    true,\n    null\n  ]\n}');
  assert.equal(prettyJson('[]'), '[]');
  assert.equal(prettyJson('{ "empty": {} }'), '{\n  "empty": {}\n}');
  assert.equal(prettyJson('{"id":12345678901234567890,"x":1.10}'), '{\n  "id": 12345678901234567890,\n  "x": 1.10\n}');
  assert.equal(prettyJson('{"s":"a, b: [c] \\" {d}"}'), '{\n  "s": "a, b: [c] \\" {d}"\n}');
  assert.equal(prettyJson('not json'), null);
  assert.equal(prettyJson('{"a":1'), null);
  assert.equal(prettyJson('42'), null);
  assert.equal(prettyJson('"text"'), null);
});

test('a string offers Text and Hex, JSON when it parses, and Hex first when it is binary', () => {
  assert.deepEqual(stringViews({ text: 'hello' }, false), ['text', 'hex']);
  assert.deepEqual(stringViews({ text: '{"a":1}' }, false), ['text', 'json', 'hex']);
  // A truncated value is not whole JSON.
  assert.deepEqual(stringViews({ text: '{"a":1}' }, true), ['text', 'hex']);
  assert.deepEqual(stringViews({ base64: 'rO0A' }, false), ['hex', 'text']);
});

test('values keep their line breaks and tabs; other control bytes are escaped', () => {
  assert.equal(valueText({ text: 'a\tb\nc\r\n' }), 'a\tb\nc\r\n');
  assert.equal(valueText({ text: 'bell\u0007' }), 'bell\\x07');
  assert.equal(valueText({ base64: 'rO0A' }), '\\xac\\xed\\x00');
});

test('hex shows offsets, bytes and printable characters, up to a limit', () => {
  assert.deepEqual(hexDump({ text: 'abc' }), { text: '00000000  61 62 63' + ' '.repeat(39) + '  abc', truncated: false });
  const long = hexDump({ text: 'x'.repeat(40) }, 32);
  assert.equal(long.text.split('\n').length, 2);
  assert.equal(long.text.split('\n')[1].startsWith('00000010  78'), true);
  assert.equal(long.truncated, true);
  assert.equal(hexDump({ base64: 'rO0A' }).text.endsWith('  ...'), true);
});

test('another page of a collection appends, without repeating hash fields or set members', () => {
  const hash = mergeContent(
    { kind: 'hash', fields: [[{ text: 'a' }, { text: '1' }], [{ text: 'b' }, { text: '2' }]], length: 3 },
    { kind: 'hash', fields: [[{ text: 'b' }, { text: '2' }], [{ text: 'c' }, { text: '3' }]], length: 3 },
  );
  assert.equal(hash.kind === 'hash' && hash.fields.map(([field]) => bytesDisplay(field)).join(), 'a,b,c');
  const set = mergeContent({ kind: 'set', members: [{ text: 'x' }], length: 2 }, { kind: 'set', members: [{ text: 'x' }, { text: 'y' }], length: 2 });
  assert.equal(contentRows(set), 2);
  const list = mergeContent(
    { kind: 'list', start: 0, items: [{ text: 'a' }], length: 3 },
    { kind: 'list', start: 1, items: [{ text: 'a' }, { text: 'b' }], length: 3 },
  );
  assert.deepEqual(list, { kind: 'list', start: 0, items: [{ text: 'a' }, { text: 'a' }, { text: 'b' }], length: 3 });
  const stream = mergeContent(
    { kind: 'stream', entries: [{ id: '1-0', fields: [] }], length: 2 },
    { kind: 'stream', entries: [{ id: '1-0', fields: [] }, { id: '2-0', fields: [] }], length: 2 },
  );
  assert.equal(contentRows(stream), 2);
  // The key changed type between pages: start over with what is there now.
  assert.deepEqual(mergeContent(set, { kind: 'missing' }), { kind: 'missing' });
});
