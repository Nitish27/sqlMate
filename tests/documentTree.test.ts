import assert from 'node:assert/strict';
import test from 'node:test';
import { Binary, Int32, Long, UUID } from 'bson';
import { TREE_BINARY, TREE_FIRST, TREE_STEP, TREE_STRING, pathKey, treeRows, type TreeRow, type TreeState } from '../src/utils/bsonView.ts';

const state = (extra: Partial<TreeState> = {}): TreeState => ({ expanded: new Set(), shown: new Map(), full: new Set(), ...extra });

const wide = (count: number) => Object.fromEntries(Array.from({ length: count }, (_, i) => [`f${i}`, new Int32(i)]));

const fields = (rows: TreeRow[]) => rows.filter(row => row.type === 'field');

test('each level shows 25 fields, then more in steps of 500', () => {
  assert.equal(TREE_FIRST, 25);
  assert.equal(TREE_STEP, 500);
  const rows = treeRows(wide(30), state());
  assert.equal(fields(rows).length, 25);
  const more = rows[rows.length - 1];
  assert.deepEqual(more.type === 'more' && { remaining: more.remaining, next: more.next, key: more.key }, { remaining: 5, next: 5, key: pathKey([]) });
  assert.equal(treeRows(wide(30), state({ shown: new Map([[pathKey([]), 30]]) })).length, 30);

  const many = treeRows(wide(1_100), state({ shown: new Map([[pathKey([]), 525]]) }));
  assert.equal(fields(many).length, 525);
  const last = many[many.length - 1];
  assert.deepEqual(last.type === 'more' && [last.remaining, last.next], [575, 500]);
});

test('objects and arrays open one level at a time', () => {
  const doc = { a: { b: new Int32(1), c: [new Int32(1), 'x'] }, empty: {}, list: [] };
  const closed = treeRows(doc, state());
  assert.deepEqual(closed.map(row => row.type === 'field' && [row.name, row.text, row.expandable, row.depth]), [
    ['a', '{} 2 fields', true, 0], ['empty', '{} 0 fields', false, 0], ['list', '[] 0 items', false, 0],
  ]);
  const open = treeRows(doc, state({ expanded: new Set([pathKey(['a']), pathKey(['a', 'c'])]) }));
  assert.deepEqual(open.map(row => row.type === 'field' && [row.path.join('/'), row.depth, row.kind, row.text]), [
    ['a', 0, 'Object', '{} 2 fields'], ['a/b', 1, 'Int32', 'Int32(1)'], ['a/c', 1, 'Array', '[] 2 items'],
    ['a/c/0', 2, 'Int32', 'Int32(1)'], ['a/c/1', 2, 'String', '"x"'], ['empty', 0, 'Object', '{} 0 fields'], ['list', 0, 'Array', '[] 0 items'],
  ]);
  const nested = open.find(row => row.type === 'field' && row.name === 'c');
  assert.equal(nested?.type === 'field' && nested.expanded, true);
});

test('long strings and binary are cut until Show all', () => {
  const doc = { s: 'é'.repeat(TREE_STRING + 10), b: new Binary(new Uint8Array(300), 0), u: new UUID('0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b'), l: Long.fromString('9223372036854775807') };
  const [s, b, u, l] = fields(treeRows(doc, state()));
  assert.ok(s.type === 'field' && s.cut && s.text.endsWith('…') && s.text.length === TREE_STRING + 3);
  assert.ok(b.type === 'field' && b.cut && b.text === `BinData(0, "${'A'.repeat(TREE_BINARY)}…")`);
  assert.ok(u.type === 'field' && !u.cut && u.text === 'UUID("0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b")');
  assert.ok(l.type === 'field' && l.text === 'Long("9223372036854775807")');
  const shown = fields(treeRows(doc, state({ full: new Set([pathKey(['s']), pathKey(['b'])]) })));
  assert.ok(shown[0].type === 'field' && !shown[0].cut && shown[0].text.length === TREE_STRING + 12);
  assert.ok(shown[1].type === 'field' && !shown[1].cut && shown[1].text.length === 'BinData(0, "")'.length + 400);
});

test('a cut never splits a character in two', () => {
  const doc = { s: `${'a'.repeat(TREE_STRING - 1)}😀tail` };
  const [s] = fields(treeRows(doc, state()));
  assert.ok(s.type === 'field' && s.text === `"${'a'.repeat(TREE_STRING - 1)}"…`);
});

test('rows under a base path carry it, for trees of several documents', () => {
  const rows = treeRows({ x: new Int32(1) }, state(), ['#0'], 1);
  assert.deepEqual(rows.map(row => row.type === 'field' && [row.key, row.depth]), [[pathKey(['#0', 'x']), 1]]);
});
