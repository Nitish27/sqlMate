import assert from 'node:assert/strict';
import test from 'node:test';
import { BSON, Int32, Long } from 'bson';
import { consoleView, decodeConsoleReply, documentTarget, statementsToRun, writeSummary } from '../src/utils/mongoConsole.ts';
import { parseConsole, parseQueryText } from '../src/utils/mongoShell.ts';

const frames = (...docs: Record<string, unknown>[]) => {
  const parts = docs.map(doc => BSON.serialize(doc));
  const out = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let at = 0;
  for (const part of parts) {
    out.set(part, at);
    at += part.length;
  }
  return out;
};

test('replies decode by kind, keeping Int64 exact', () => {
  const docs = decodeConsoleReply(frames({ kind: 'documents', more: true, elapsedMs: new Long(12) }, { _id: 1 }, { _id: 2, n: Long.fromString('9007199254740993') }));
  assert.equal(docs.kind, 'documents');
  assert.ok(docs.kind === 'documents' && docs.more && docs.docs.length === 2 && docs.elapsedMs === 12);
  assert.equal(String((docs.kind === 'documents' && docs.docs[1].n) as Long), '9007199254740993');
  const value = decodeConsoleReply(frames({ kind: 'value', value: new Int32(60), elapsedMs: new Long(1) }));
  assert.ok(value.kind === 'value' && (value.value as Int32).value === 60);
  const write = decodeConsoleReply(frames({ kind: 'write', result: { acknowledged: true, insertedId: 1 }, elapsedMs: new Long(3) }));
  assert.ok(write.kind === 'write' && write.result.acknowledged === true);
  const reply = decodeConsoleReply(frames({ kind: 'reply', elapsedMs: new Long(0) }, { ok: 1 }));
  assert.ok(reply.kind === 'reply' && reply.reply.ok !== undefined);
  assert.deepEqual(decodeConsoleReply(frames({ kind: 'use', db: 'other', elapsedMs: new Long(0) })), { kind: 'use', db: 'other', elapsedMs: 0 });
  assert.throws(() => decodeConsoleReply(frames({ kind: 'names', elapsedMs: 0 })), /not valid/);
  assert.throws(() => decodeConsoleReply(new Uint8Array([1, 2, 3])), /not valid/);
});

test('documents become grid rows with _id first and every field in order of appearance', () => {
  const view = consoleView([{ n: new Int32(1), _id: new Int32(1) }, { _id: new Int32(2), tags: ['a'], n: new Int32(2) }, { total: 3 }]);
  assert.deepEqual(view.columns, ['_id', 'n', 'tags', 'total']);
  assert.equal(view.rows.length, 3);
  assert.ok(view.rows[0].id !== null && view.rows[2].id === null, 'a document without _id has no id, but is whole');
  assert.deepEqual(view.rows[1].fields.map(cell => [cell.name, cell.kind]), [['_id', 'Int32'], ['tags', 'Array'], ['n', 'Int32']]);
  assert.equal(view.documents.documents.get(2)?.total, 3);
  assert.equal(view.documents.stubs.size + view.documents.missing.size, 0);
});

const only = (source: string) => {
  const { statements, errors } = parseConsole(source);
  assert.deepEqual(errors, []);
  return statements[0];
};

test('Open in document view carries a find\'s filter, sort and projection', () => {
  const target = documentTarget(only('db.items.find({ price: { $gt: NumberDecimal("9.99") } }, { name: 1 }).sort({ price: -1 }).limit(5)'));
  assert.deepEqual(target, { db: null, collection: 'items', query: { filter: '{ price: { $gt: Decimal128("9.99") } }', sort: '{ price: Int32(-1) }', projection: '{ name: Int32(1) }' } });
  for (const text of Object.values(target!.query)) assert.equal(parseQueryText(text, 'x').error, undefined, 'the tab reads back what it is given');
  assert.deepEqual(documentTarget(only('db.getSiblingDB("x").getCollection("odd name").find()')), { db: 'x', collection: 'odd name', query: { filter: '', sort: '', projection: '' } });
  assert.deepEqual(documentTarget(only('db.items.find({}, {}, { sort: { a: 1 } })'))?.query.sort, '{ a: Int32(1) }');
  assert.equal(documentTarget(only('db.items.findOne({})')), null);
  assert.equal(documentTarget(only('db.items.aggregate([])')), null);
  assert.equal(documentTarget(only('show dbs')), null);
});

test('Run takes the statement at the cursor, those the selection touches, or all', () => {
  const { statements } = parseConsole('db.a.find()\ndb.b.find()\n\ndb.c.find()');
  const names = (list: typeof statements) => list.map(statement => (statement.kind === 'call' ? statement.collection : ''));
  assert.deepEqual(names(statementsToRun(statements, 'all', 0, null)), ['a', 'b', 'c']);
  assert.deepEqual(names(statementsToRun(statements, 'current', 14, null)), ['b']);
  assert.deepEqual(names(statementsToRun(statements, 'current', 24, null)), ['b'], 'on the blank line: the statement before');
  assert.deepEqual(names(statementsToRun(statements, 'selection', 0, { from: 5, to: 15 })), ['a', 'b']);
  assert.deepEqual(names(statementsToRun(statements, 'selection', 3, { from: 3, to: 3 })), ['a'], 'an empty selection is the cursor');
  assert.deepEqual(statementsToRun([], 'current', 0, null), []);
});

test('a write says what it did in a line', () => {
  assert.equal(writeSummary({ acknowledged: true, insertedId: 1 }), '1 document inserted');
  assert.equal(writeSummary({ acknowledged: true, insertedIds: { 0: 1, 1: 2 } }), '2 documents inserted');
  assert.equal(writeSummary({ acknowledged: true, matchedCount: new Long(1), modifiedCount: new Long(0), upsertedCount: new Long(0) }), '1 matched, 0 modified');
  assert.equal(writeSummary({ acknowledged: true, matchedCount: new Long(0), modifiedCount: new Long(0), upsertedCount: new Long(1), upsertedId: 9 }), '0 matched, 0 modified, 1 upserted');
  assert.equal(writeSummary({ acknowledged: true, deletedCount: new Long(1) }), '1 document deleted');
  assert.equal(writeSummary({ acknowledged: true, insertedCount: new Long(2), matchedCount: new Long(3), modifiedCount: new Long(3), deletedCount: new Long(1), upsertedCount: new Long(1) }),
    '2 documents inserted, 3 matched, 3 modified, 1 upserted, 1 document deleted');
});
