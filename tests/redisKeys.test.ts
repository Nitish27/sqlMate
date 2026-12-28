import assert from 'node:assert/strict';
import test from 'node:test';
import {
  bytesDisplay, bytesKey, contentRows, databaseLabel, formatSize, formatTtl, hexDump, keysFooter, mergeContent, mergeKeyPage,
  moveKeySelection, prettyJson, selectKey, stringViews, valueText,
  applyDraftEdit, draftChanges, draftProblem, keyDraftChangeCount, newKeyDraft, setKeyDraft,
  deleteReview, newKeyAction, parseTtlInput, editableName, redisOperationDatabase,
  type DraftItem, type KeyDraft, valueColumnWidth,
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

const t = (text: string) => ({ text });
const draftFor = (kind: string) => newKeyDraft(0, t('k'), kind, 3);
const edit = (draft: KeyDraft, ...edits: Parameters<typeof applyDraftEdit>[1][]) => edits.reduce(applyDraftEdit, draft);

test('editing a value and back again leaves no change', () => {
  const changed = edit(draftFor('string'), { type: 'string', expected: t('a'), value: 'b' });
  assert.deepEqual(draftChanges(changed), [{ op: 'set_string', expected: t('a'), value: t('b') }]);
  assert.deepEqual(draftChanges(edit(changed, { type: 'string', expected: t('a'), value: 'a' })), []);

  const field: DraftItem = { kind: 'hash', field: t('f'), value: t('1') };
  assert.deepEqual(draftChanges(edit(draftFor('hash'), { type: 'item', item: field, value: '2' }, { type: 'item', item: field, value: '1' })), []);
  assert.deepEqual(draftChanges(edit(draftFor('hash'), { type: 'delete', item: field }, { type: 'restore', item: field })), []);
  assert.equal(edit(draftFor('hash'), { type: 'item', item: field, name: 'f' }).edits.length, 0);
});

test('editing an added field changes the add, and deleting it removes the add', () => {
  let draft = edit(draftFor('hash'), { type: 'add' });
  const { id } = draft.added[0];
  draft = edit(draft, { type: 'added', id, name: 'plan' }, { type: 'added', id, value: 'pro' });
  assert.deepEqual(draftChanges(draft), [{ op: 'hash_set', field: t('plan'), expected: null, value: t('pro') }]);
  assert.deepEqual(draftChanges(edit(draft, { type: 'remove_added', id })), []);
});

test('renaming a field and then editing it gives one rename and one set on the new name', () => {
  const field: DraftItem = { kind: 'hash', field: t('a'), value: t('va') };
  const draft = edit(draftFor('hash'), { type: 'item', item: field, name: 'b' }, { type: 'item', item: field, value: 'new' });
  assert.deepEqual(draftChanges(draft), [
    { op: 'hash_rename', from: t('a'), to: t('b'), expected: t('va') },
    { op: 'hash_set', field: t('b'), expected: null, value: t('new') },
  ]);
  // Deleting the field drops its other edits.
  assert.deepEqual(draftChanges(edit(draft, { type: 'delete', item: field })), [{ op: 'hash_delete', field: t('a'), expected: t('va') }]);
});

test('list, set and sorted set edits become their changes', () => {
  const list = edit(draftFor('list'),
    { type: 'item', item: { kind: 'list', index: 1, value: t('b') }, value: 'B' },
    { type: 'delete', item: { kind: 'list', index: 2, value: t('c') } },
    { type: 'add', head: true, value: 'first' },
    { type: 'add', value: 'last' });
  assert.deepEqual(draftChanges(list), [
    { op: 'list_set', index: 1, expected: t('b'), value: t('B') },
    { op: 'list_delete', index: 2, expected: t('c') },
    { op: 'list_push', head: true, value: t('first') },
    { op: 'list_push', head: false, value: t('last') },
  ]);

  const set = edit(draftFor('set'),
    { type: 'item', item: { kind: 'set', member: t('m') }, name: 'n' },
    { type: 'delete', item: { kind: 'set', member: t('x') } },
    { type: 'add', name: 'y' });
  assert.deepEqual(draftChanges(set), [
    { op: 'set_replace', from: t('m'), to: t('n') },
    { op: 'set_remove', member: t('x') },
    { op: 'set_add', member: t('y') },
  ]);

  const member = (name: string, score: string): DraftItem => ({ kind: 'zset', member: t(name), score });
  const zset = edit(draftFor('zset'),
    { type: 'item', item: member('m', '1'), score: '2' },
    { type: 'item', item: member('n', '4'), name: 'o' },
    { type: 'item', item: member('p', '5'), name: 'q', score: '6' },
    { type: 'delete', item: member('r', '7') },
    { type: 'add', name: 's', score: '3' });
  assert.deepEqual(draftChanges(zset), [
    { op: 'zset_score', member: t('m'), expected: '1', score: '2' },
    { op: 'zset_replace', from: t('n'), to: t('o'), score: '4' },
    { op: 'zset_replace', from: t('p'), to: t('q'), score: '6' },
    { op: 'zset_remove', member: t('r') },
    { op: 'zset_add', member: t('s'), score: '3' },
  ]);
});

test('new fields and members need a name before saving', () => {
  assert.equal(draftProblem(edit(draftFor('hash'), { type: 'add', value: 'v' })), 'Enter a name for each new field.');
  assert.equal(draftProblem(edit(draftFor('set'), { type: 'add' })), 'Enter each new member.');
  assert.equal(draftProblem(edit(draftFor('zset'), { type: 'add', name: 'a', score: '' })), 'Enter a score for each new member.');
  assert.equal(draftProblem(edit(draftFor('list'), { type: 'add' })), null);
});

test('a saved draft counts its changes so closing the tab can ask', () => {
  setKeyDraft('tab-1', edit(draftFor('string'), { type: 'string', expected: t('a'), value: 'b' }));
  assert.equal(keyDraftChangeCount('tab-1'), 1);
  setKeyDraft('tab-1', null);
  assert.equal(keyDraftChangeCount('tab-1'), 0);
});

test('a time to live is typed as seconds or with s, m, h or d', () => {
  assert.deepEqual(parseTtlInput('90s'), { ms: 90_000 });
  assert.deepEqual(parseTtlInput('15m'), { ms: 900_000 });
  assert.deepEqual(parseTtlInput(' 2H '), { ms: 7_200_000 });
  assert.deepEqual(parseTtlInput('1d'), { ms: 86_400_000 });
  assert.deepEqual(parseTtlInput('3600'), { ms: 3_600_000 });
  for (const input of ['0', '0s', '-5', 'abc', '', '1.5h', '5w']) {
    assert.equal('error' in parseTtlInput(input), true, input);
  }
});

test('the new key form becomes a create action', () => {
  const form = (kind: string, rows: { name: string; value: string; score: string }[], extra: object = {}) =>
    ({ db: 2, name: 'k', kind, ttl: '', text: '', rows, ...extra });
  const row = (name: string, value = '', score = '') => ({ name, value, score });
  assert.deepEqual(newKeyAction(form('string', [], { text: 'v', ttl: '1m' })), {
    action: { action: 'create', db: 2, key: t('k'), value: { kind: 'string', value: t('v') }, ttl_ms: 60_000 },
  });
  // Rows left blank are skipped.
  assert.deepEqual(newKeyAction(form('hash', [row('a', '1'), row('')])), {
    action: { action: 'create', db: 2, key: t('k'), value: { kind: 'hash', fields: [[t('a'), t('1')]] }, ttl_ms: null },
  });
  const value = (kind: string, rows: ReturnType<typeof row>[]) => {
    const result = newKeyAction(form(kind, rows));
    return 'action' in result && result.action.action === 'create' ? result.action.value : result;
  };
  assert.deepEqual(value('list', [row('', 'a'), row('', 'b')]), { kind: 'list', items: [t('a'), t('b')] });
  assert.deepEqual(value('set', [row('a'), row('b')]), { kind: 'set', members: [t('a'), t('b')] });
  assert.deepEqual(value('zset', [row('a', '', '1.5')]), { kind: 'zset', members: [[t('a'), '1.5']] });

  const error = (result: ReturnType<typeof newKeyAction>) => ('error' in result ? result.error : '');
  assert.equal(error(newKeyAction(form('string', [], { name: '' }))), 'Enter a key name.');
  assert.equal(error(newKeyAction(form('hash', [row('')]))), 'Add at least one field.');
  assert.equal(error(newKeyAction(form('hash', [row('', '1')]))), 'Enter a name for each field.');
  assert.equal(error(newKeyAction(form('zset', [row('a')]))), 'Enter a score for each member.');
  assert.match(error(newKeyAction(form('string', [], { ttl: 'soon' }))), /time to live/);
});

test('deleting asks with the names, ten at most', () => {
  assert.deepEqual(deleteReview(['user:1']), { title: 'Delete user:1?', description: 'The key and its value are deleted from the server.' });
  const names = Array.from({ length: 12 }, (_, index) => `k${index}`);
  assert.deepEqual(deleteReview(names), {
    title: 'Delete 12 keys?',
    description: 'k0, k1, k2, k3, k4, k5, k6, k7, k8, k9 and 2 more. The keys and their values are deleted from the server.',
  });
});

test('a rename starts from the exact name, and names that cannot be typed are not offered', () => {
  assert.equal(editableName({ text: 'user:1' }), 'user:1');
  assert.equal(editableName({ text: 'café' }), 'café');
  assert.equal(editableName({ text: 'a\tb' }), null);
  assert.equal(editableName({ text: 'line\nbreak' }), null);
  assert.equal(editableName({ text: 'bell\u0007' }), null);
  assert.equal(editableName({ base64: '/w==' }), null);
});

test('a Redis review names the database the operation targets', () => {
  assert.equal(redisOperationDatabase({ kind: 'key_changes', payload: { db: 5, key: { text: 'k' } } }), '5');
  assert.equal(redisOperationDatabase({ kind: 'key_action', payload: { action: 'delete', db: 7, keys: [] } }), '7');
  assert.equal(redisOperationDatabase({ kind: 'redis_command', payload: { db: 0, line: 'SET a 1' } }), '0');
  assert.equal(redisOperationDatabase({ kind: 'sql', payload: 'SELECT 1' }), null);
  assert.equal(redisOperationDatabase({ kind: 'key_action', payload: { db: -1 } }), null);
  assert.equal(redisOperationDatabase({ kind: 'key_action', payload: { db: '3' } }), null);
});

test('a stream entry ID fits its column on one line', () => {
  // text-xs monospace: 12px with a 0.6em advance, plus 12px of padding on each side.
  const idWidth = (id: string) => id.length * 12 * 0.6 + 24;
  assert.ok(valueColumnWidth('ID')! >= idWidth('1798488282646-12'), 'the ID column is too narrow');
  assert.equal(valueColumnWidth('Index'), 120);
  assert.equal(valueColumnWidth('Value'), undefined);
});
