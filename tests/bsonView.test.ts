import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { BSON, Double, EJSON, Int32, Long } from 'bson';
import {
  decodeDocuments, fromBase64, isIdSort, packDocument, pageDocuments, withDocument, parseQueryText, shellText, splitFrames, toBase64, typeTag,
} from '../src/utils/bsonView.ts';

const fixture: { ejson: unknown; shell: string }[] =
  JSON.parse(readFileSync(new URL('../src-tauri/tests/fixtures/mongo-shell.json', import.meta.url), 'utf8'));

const canonical = (ejson: unknown) => EJSON.deserialize({ v: ejson } as never, { relaxed: false }).v;

/** As the app gets values: BSON bytes read without promoting numbers to JavaScript numbers. */
const throughBson = (value: unknown) =>
  BSON.deserialize(BSON.serialize({ v: value }), { promoteValues: false, promoteLongs: false, bsonRegExp: true }).v;

const frame = (doc: Record<string, unknown>) => BSON.serialize(doc);

const concat = (...parts: Uint8Array[]) => {
  const bytes = new Uint8Array(parts.reduce((total, part) => total + part.length, 0));
  let at = 0;
  for (const part of parts) { bytes.set(part, at); at += part.length; }
  return bytes;
};

test('every type prints in mongosh syntax, as the shared fixture says', () => {
  assert.ok(fixture.length >= 30);
  for (const { ejson, shell } of fixture) {
    assert.equal(shellText(canonical(ejson)), shell, JSON.stringify(ejson));
  }
});

test('values read from BSON bytes print and tag the same as canonical Extended JSON', () => {
  for (const { ejson } of fixture) {
    const value = canonical(ejson);
    assert.equal(shellText(throughBson(value)), shellText(value), JSON.stringify(ejson));
    assert.equal(typeTag(throughBson(value)), typeTag(value), JSON.stringify(ejson));
  }
});

test('type tags use the backend grid names', () => {
  const tags = fixture.map(({ ejson }) => typeTag(canonical(ejson)));
  assert.deepEqual(tags, [
    'Int32', 'Int32', 'Int64', 'Int64', 'Double', 'Double', 'Double', 'Double', 'Double', 'Double', 'Double', 'Double',
    'Decimal128', 'String', 'Boolean', 'Null', 'Date', 'ObjectId', 'UUID', 'Binary', 'Encrypted', 'Timestamp', 'Regex', 'Regex',
    'MinKey', 'MaxKey', 'Code', 'Code', 'Deprecated', 'Object', 'Object', 'Object', 'Array', 'Date', 'Date', 'Object',
  ]);
  assert.equal(typeTag(undefined), 'Deprecated');
});

test('an Int64 above 2^53 stays exact', () => {
  const value = throughBson(Long.fromString('9007199254740993'));
  assert.equal(shellText(value), 'Long("9007199254740993")');
  const reply = decodeDocuments(concat(frame({ docs: [0], stubs: [], missing: [] }), frame({ _id: Long.fromString('9223372036854775807') })));
  assert.equal(shellText(reply.documents.get(0)!._id), 'Long("9223372036854775807")');
});

test('documents print over several lines when indented', () => {
  const doc = { _id: new Int32(1), tags: ['a', 'b'], empty: {}, nested: { deep: [] } };
  assert.equal(shellText(doc, 2), [
    '{',
    '  _id: Int32(1),',
    '  tags: [',
    '    "a",',
    '    "b"',
    '  ],',
    '  empty: {},',
    '  nested: {',
    '    deep: []',
    '  }',
    '}',
  ].join('\n'));
});

test('framed replies split into documents and decode with their header', () => {
  const bytes = concat(
    frame({ docs: [2, 0], stubs: [{ index: 1, size: Long.fromNumber(12_000_000) }], missing: [3] }),
    frame({ _id: 'c' }),
    frame({ _id: 'a' }),
  );
  assert.equal(splitFrames(bytes).length, 3);
  assert.equal(splitFrames(bytes.buffer).length, 3);
  const reply = decodeDocuments(bytes);
  assert.deepEqual([...reply.documents.keys()], [2, 0]);
  assert.equal(reply.documents.get(2)!._id, 'c');
  assert.deepEqual(reply.stubs, [{ index: 1, size: 12_000_000 }]);
  assert.deepEqual(reply.missing, [3]);
  assert.throws(() => splitFrames(bytes.subarray(0, bytes.length - 1)), /not valid BSON/);
  assert.throws(() => decodeDocuments(new Uint8Array()), /not valid BSON/);
});

test('query text is Extended JSON for now, and must be a document', () => {
  assert.deepEqual(parseQueryText('', 'Filter'), { value: {} });
  assert.deepEqual(parseQueryText('   ', 'Filter'), { value: {} });
  const parsed = parseQueryText('{"b": -1, "a": {"$numberLong": "9007199254740993"}}', 'Sort');
  assert.deepEqual(Object.keys(parsed.value!), ['b', 'a']);
  assert.equal(shellText(parsed.value!.a), 'Long("9007199254740993")');
  assert.match(parseQueryText('[1]', 'Filter').error!, /^Filter: enter a document/);
  assert.match(parseQueryText('{a: 1', 'Filter').error!, /^Filter: /);
});

test('packed documents keep their field order and types', () => {
  const packed = packDocument({ z: new Int32(1), a: Long.fromString('5') });
  const back = BSON.deserialize(fromBase64(packed), { promoteValues: false, promoteLongs: false });
  assert.deepEqual(Object.keys(back), ['z', 'a']);
  assert.equal(shellText(back.a), 'Long("5")');
  const bytes = new Uint8Array(70_000).map((_, i) => i % 256);
  assert.deepEqual(fromBase64(toBase64(bytes)), bytes);
});

test('only a sort on _id alone pages from the last row, as the backend decides', () => {
  assert.equal(isIdSort({}), true);
  assert.equal(isIdSort({ _id: new Int32(1) }), true);
  assert.equal(isIdSort({ _id: new Int32(-1) }), true);
  assert.equal(isIdSort({ _id: Long.fromNumber(-1) }), true);
  assert.equal(isIdSort({ _id: new Double(1) }), true);
  assert.equal(isIdSort({ _id: -1 }), true);
  assert.equal(isIdSort({ _id: new Int32(2) }), false);
  assert.equal(isIdSort({ _id: 'asc' }), false);
  assert.equal(isIdSort({ name: new Int32(1) }), false);
  assert.equal(isIdSort({ _id: new Int32(1), name: new Int32(1) }), false);
});

test('a reply maps back to the rows whose ids were sent, and a stub loaded alone replaces it', () => {
  // Rows 0, 2, 3 and 5 had ids; rows 1 and 4 come from a view without _id.
  const reply = decodeDocuments(concat(
    frame({ docs: [0, 3], stubs: [{ index: 1, size: Long.fromNumber(12_000_000) }], missing: [2] }),
    frame({ _id: 'a' }),
    frame({ _id: 'f' }),
  ));
  const page = pageDocuments(reply, [0, 2, 3, 5]);
  assert.deepEqual([...page.documents.keys()], [0, 5]);
  assert.equal(page.documents.get(5)?._id, 'f');
  assert.deepEqual([...page.stubs], [[2, 12_000_000]]);
  assert.deepEqual([...page.missing], [3]);

  const alone = decodeDocuments(concat(frame({ docs: [0], stubs: [], missing: [] }), frame({ _id: 'c', big: true })));
  const opened = withDocument(page, 2, alone);
  assert.equal(opened.documents.get(2)?.big, true);
  assert.equal(opened.stubs.size, 0);
  assert.equal(page.stubs.size, 1, 'the earlier state is not changed');

  const gone = withDocument(page, 2, decodeDocuments(concat(frame({ docs: [], stubs: [], missing: [0] }))));
  assert.deepEqual([...gone.missing].sort(), [2, 3]);
  assert.equal(gone.stubs.size, 0);
});

test('a DBRef with other fields prints as a document, so none are hidden', () => {
  const ref = throughBson({ $ref: 'users', $id: new Int32(1), note: 'x' });
  assert.equal(shellText(ref), '{ $ref: "users", $id: Int32(1), note: "x" }');
  assert.equal(shellText(throughBson({ $ref: 'users', $id: new Int32(1), $db: 'app' })), 'DBRef("users", Int32(1), "app")');
});
