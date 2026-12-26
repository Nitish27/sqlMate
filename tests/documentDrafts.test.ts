import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { BSON, BSONRegExp, Binary, Code, DBRef, Decimal128, Double, EJSON, Int32, Long, MaxKey, MinKey, ObjectId, Timestamp, UUID } from 'bson';
import { fromBase64, packDocument, READ_OPTIONS, type BsonDocument } from '../src/utils/bsonView.ts';
import {
  addField, afterSave, applyChanges, bsonEqual, changedFields, cloneDocument, convertValue, currentDocument, deleteDocuments, documentTemplate, draftCount,
  DraftError, documentText, editText, forgetEdits, insertDocument, jsonEditToChanges, keepDocument, NO_DRAFTS, notEditableReason, parseEdit,
  removeField, renameField, replaceChanges, setValue, shardKeyOf, textEditProblem, toChangeSet, updateInsert, writesExactly,
  documentDraftCount, documentDraftTabs, draftPath, pathReason, setDocumentDrafts, viewCell,
  type DraftTarget,
} from '../src/utils/documentDrafts.ts';
import { parseDocumentText } from '../src/utils/mongoShell.ts';

/** As the app reads documents: through BSON, numbers kept as typed wrappers. */
const loaded = (doc: BsonDocument): BsonDocument => BSON.deserialize(BSON.serialize(doc), READ_OPTIONS);
const unpack = (packed: string) => BSON.deserialize(fromBase64(packed), READ_OPTIONS);

const ID = new ObjectId('65a1b2c3d4e5f60718293a4b');
const original = loaded({
  _id: ID,
  name: 'Lamp',
  qty: new Int32(3),
  price: new Double(2),
  tags: ['a', 'b'],
  dims: { w: new Int32(10), h: new Int32(20) },
});
const target: DraftTarget = { id: packDocument({ _id: ID }), shardKey: null, original };
const edit = (drafts: typeof NO_DRAFTS) => drafts.edits.get(target.id);

test('a value set back to what was loaded leaves no change', () => {
  let drafts = setValue(NO_DRAFTS, target, ['name'], 'Desk lamp');
  assert.equal(draftCount(drafts), 1);
  drafts = setValue(drafts, target, ['name'], 'Lamp');
  assert.equal(draftCount(drafts), 0);
  assert.equal(drafts.edits.size, 0);
  // Same number, another type: still a change.
  drafts = setValue(NO_DRAFTS, target, ['qty'], Long.fromInt(3));
  assert.equal(draftCount(drafts), 1);
  assert.throws(() => setValue(NO_DRAFTS, target, ['_id'], new ObjectId()), DraftError);
});

test('a change inside a replaced object is kept inside it, and replacing an object drops the changes under it', () => {
  let drafts = setValue(NO_DRAFTS, target, ['dims', 'w'], new Int32(11));
  drafts = setValue(drafts, target, ['dims'], { w: new Int32(1) });
  assert.deepEqual(edit(drafts)!.changes.map(change => change.path), [['dims']]);
  drafts = setValue(drafts, target, ['dims', 'h'], new Int32(2));
  assert.deepEqual(edit(drafts)!.changes.map(change => change.path), [['dims']]);
  assert.ok(bsonEqual(currentDocument(edit(drafts), original).dims, { w: new Int32(1), h: new Int32(2) }));
  // Back to exactly what was loaded: the outer change goes.
  drafts = setValue(NO_DRAFTS, target, ['dims'], { w: new Int32(10) });
  drafts = setValue(drafts, target, ['dims', 'h'], new Int32(20));
  assert.equal(draftCount(drafts), 0);
});

test('removing fields: a loaded field is unset, a new one is dropped, an array item sets the whole array', () => {
  let drafts = removeField(NO_DRAFTS, target, ['name']);
  assert.deepEqual(edit(drafts)!.changes, [{ op: 'unset', path: ['name'], original: 'Lamp' }]);
  drafts = addField(NO_DRAFTS, target, [], 'color', 'red');
  drafts = removeField(drafts, target, ['color']);
  assert.equal(draftCount(drafts), 0);
  drafts = removeField(NO_DRAFTS, target, ['tags', 0]);
  const change = edit(drafts)!.changes[0];
  assert.equal(change.op, 'set');
  assert.deepEqual(change.op === 'set' && change.value, ['b']);
  // Set, then removed: the change unsets with the value first loaded.
  drafts = removeField(setValue(NO_DRAFTS, target, ['name'], 'Desk'), target, ['name']);
  assert.deepEqual(edit(drafts)!.changes, [{ op: 'unset', path: ['name'], original: 'Lamp' }]);
});

test('adding fields: new names, array items at the end, existing names refused', () => {
  let drafts = addField(NO_DRAFTS, target, ['dims'], 'd', new Int32(5));
  assert.deepEqual(edit(drafts)!.changes, [{ op: 'set', path: ['dims', 'd'], value: new Int32(5), original: null }]);
  drafts = addField(NO_DRAFTS, target, ['tags'], '', 'c');
  assert.deepEqual(currentDocument(edit(drafts), original).tags, ['a', 'b', 'c']);
  assert.throws(() => addField(NO_DRAFTS, target, [], 'name', 'x'), /already a field named "name"/);
  assert.throws(() => addField(NO_DRAFTS, target, [], '', 'x'), /Enter a field name/);
});

test('renaming: back to the old name undoes it, a new field just moves, clashes and arrays are refused', () => {
  let drafts = renameField(NO_DRAFTS, target, ['name'], 'title');
  assert.deepEqual(edit(drafts)!.changes, [{ op: 'rename', path: ['name'], to: 'title', original: 'Lamp' }]);
  assert.deepEqual(Object.keys(currentDocument(edit(drafts), original)), ['_id', 'title', 'qty', 'price', 'tags', 'dims']);
  assert.deepEqual([...changedFields(edit(drafts))], ['title']);
  drafts = renameField(drafts, target, ['title'], 'label');
  assert.deepEqual(edit(drafts)!.changes, [{ op: 'rename', path: ['name'], to: 'label', original: 'Lamp' }]);
  drafts = renameField(drafts, target, ['label'], 'name');
  assert.equal(draftCount(drafts), 0);

  drafts = addField(NO_DRAFTS, target, [], 'color', 'red');
  drafts = renameField(drafts, target, ['color'], 'colour');
  assert.deepEqual(edit(drafts)!.changes, [{ op: 'set', path: ['colour'], value: 'red', original: null }]);

  assert.throws(() => renameField(NO_DRAFTS, target, ['name'], 'qty'), /already a field named "qty"/);
  assert.throws(() => renameField(NO_DRAFTS, target, ['tags', 0], 'x'), /inside arrays/);
  assert.throws(() => renameField(NO_DRAFTS, target, ['name'], 'a.b'), /cannot hold \./);
  assert.throws(() => renameField(NO_DRAFTS, target, ['name'], '_id'), /_id/);
  assert.throws(() => renameField(setValue(NO_DRAFTS, target, ['name'], 'Desk'), target, ['name'], 'title'), /before renaming/);
  drafts = renameField(NO_DRAFTS, target, ['dims'], 'size');
  assert.throws(() => setValue(drafts, target, ['size', 'w'], new Int32(1)), /Save the rename of dims first/);
});

test('a whole-document edit becomes field changes', () => {
  const edited = loaded({ _id: ID, name: 'Lamp', qty: new Int32(4), tags: ['a', 'b', 'c'], dims: { w: new Int32(10), h: new Int32(21) }, color: 'red' });
  const { changes, notes } = jsonEditToChanges(original, edited);
  assert.deepEqual(notes, []);
  assert.deepEqual(changes.map(change => [change.op, change.path]), [
    ['set', ['qty']], ['unset', ['price']], ['set', ['tags']], ['set', ['dims', 'h']], ['set', ['color']],
  ]);
  // Applying them gives the edited fields; new fields go last, as the server adds them.
  const saved = applyChanges(original, changes);
  assert.deepEqual(Object.keys(saved), ['_id', 'name', 'qty', 'tags', 'dims', 'color']);
  // Same items, same length: compared item by item.
  const oneTag = jsonEditToChanges(original, loaded({ ...original, tags: ['a', 'z'] })).changes;
  assert.deepEqual(oneTag.map(change => change.path), [['tags', 1]]);
});

test('reordering fields alone changes nothing, and _id cannot change', () => {
  const reordered = loaded({ dims: original.dims, _id: ID, qty: original.qty, name: 'Lamp', price: original.price, tags: original.tags });
  assert.deepEqual(jsonEditToChanges(original, reordered), { changes: [], notes: ['Field order is kept as on the server.'] });
  assert.throws(() => jsonEditToChanges(original, loaded({ ...original, _id: new ObjectId() })), /_id cannot be changed/);
});

test('the change set packs every value as BSON, so Int64 and types survive exactly', () => {
  const big = Long.fromString('9007199254740993');
  let drafts = setValue(NO_DRAFTS, target, ['qty'], big);
  drafts = addField(drafts, target, [], 'color', 'red');
  drafts = removeField(drafts, target, ['price']);
  drafts = insertDocument(drafts, { name: 'New' });
  drafts = deleteDocuments(drafts, [{ id: packDocument({ _id: 7 }), shardKey: null }]);
  const set = toChangeSet(drafts, 'shop', 'items');
  assert.equal(set.db, 'shop');
  assert.equal(set.collection, 'items');
  assert.equal(set.overwrite, false);
  assert.equal(set.attempt, false);
  assert.equal(set.edits.length, 1);
  assert.equal(set.edits[0].id, target.id);
  assert.equal('shardKey' in set.edits[0], false);
  const [qty, color, price] = set.edits[0].changes;
  assert.equal((unpack(qty.value as string).v as Long).toString(), '9007199254740993');
  assert.equal((unpack(qty.original as string).v as Int32)._bsontype, 'Int32');
  assert.equal('original' in color, false);
  assert.deepEqual(price, { op: 'unset', path: ['price'], original: packDocument({ v: new Double(2) }) });
  assert.deepEqual(unpack(set.inserts[0]), { name: 'New' });
  assert.deepEqual(set.deletes, [{ id: packDocument({ _id: 7 }) }]);
  // Overwrite after a conflict sends only the chosen documents' edits.
  const again = toChangeSet(drafts, 'shop', 'items', { overwrite: true, only: new Set([target.id]) });
  assert.equal(again.overwrite, true);
  assert.equal(again.edits.length, 1);
  assert.deepEqual([again.inserts, again.deletes], [[], []]);
});

test('deletes drop the unsaved edits of those documents, and can be taken back', () => {
  let drafts = setValue(NO_DRAFTS, target, ['name'], 'Desk');
  drafts = deleteDocuments(drafts, [{ id: target.id, shardKey: null }]);
  assert.equal(drafts.edits.size, 0);
  assert.equal(draftCount(drafts), 1);
  drafts = keepDocument(drafts, target.id);
  assert.equal(draftCount(drafts), 0);
  drafts = forgetEdits(setValue(NO_DRAFTS, target, ['name'], 'Desk'), [target.id]);
  assert.equal(draftCount(drafts), 0);
  drafts = insertDocument(NO_DRAFTS, { a: 1 });
  const key = drafts.inserts[0].key;
  assert.deepEqual(updateInsert(drafts, key, { a: 2 }).inserts[0].doc, { a: 2 });
  assert.equal(updateInsert(drafts, key, null).inserts.length, 0);
  assert.deepEqual(replaceChanges(drafts, target, []).edits.size, 0);
});

test('a clone has no _id; a sharded document carries its shard key', () => {
  assert.deepEqual(Object.keys(cloneDocument(original)), ['name', 'qty', 'price', 'tags', 'dims']);
  const doc = loaded({ _id: 1, region: 'eu', user: { id: new Int32(4) } });
  assert.deepEqual(unpack(shardKeyOf(doc, ['region', 'user.id'])!), { region: 'eu', 'user.id': new Int32(4) });
  assert.deepEqual(unpack(shardKeyOf(doc, ['missing'])!), { missing: null });
  assert.equal(shardKeyOf(doc, null), null);
});

test('typed cell editors read text in their type and say what they expect', () => {
  assert.deepEqual(parseEdit('2147483647', 'Int32'), { value: new Int32(2147483647) });
  assert.match((parseEdit('2147483648', 'Int32') as { error: string }).error, /-2147483648 to 2147483647/);
  assert.match((parseEdit('1.5', 'Int32') as { error: string }).error, /whole number/);
  assert.equal(((parseEdit('-9223372036854775808', 'Int64') as { value: Long }).value).toString(), '-9223372036854775808');
  assert.ok('error' in parseEdit('9223372036854775808', 'Int64'));
  // A Double stays a Double even when it holds a whole number.
  assert.equal(((parseEdit('1', 'Double') as { value: Double }).value)._bsontype, 'Double');
  assert.ok('error' in parseEdit('1,5', 'Double'));
  assert.equal(((parseEdit('12.50', 'Decimal128') as { value: Decimal128 }).value).toString(), '12.50');
  assert.ok('error' in parseEdit('twelve', 'Decimal128'));
  assert.deepEqual(parseEdit('2024-05-01T12:00:00.000Z', 'Date'), { value: new Date('2024-05-01T12:00:00.000Z') });
  assert.deepEqual(parseEdit('2024-05-01', 'Date'), { value: new Date('2024-05-01T00:00:00.000Z') });
  assert.ok('error' in parseEdit('2024-05-01T12:00', 'Date'), 'a time needs a zone');
  assert.ok('error' in parseEdit('yesterday', 'Date'));
  assert.equal(((parseEdit('65a1b2c3d4e5f60718293a4b', 'ObjectId') as { value: ObjectId }).value).toHexString(), '65a1b2c3d4e5f60718293a4b');
  assert.ok('error' in parseEdit('65a1', 'ObjectId'));
  assert.ok('value' in parseEdit('0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b', 'UUID'));
  assert.deepEqual(parseEdit('true', 'Boolean'), { value: true });
  assert.ok('error' in parseEdit('yes', 'Boolean'));
  assert.deepEqual(parseEdit(' keep spaces ', 'String'), { value: ' keep spaces ' });
  assert.ok('error' in parseEdit('x', 'Binary'));
});

test('editor text round-trips each editable type, and other types are named as not editable', () => {
  const values = [
    'text', new Int32(-5), Long.fromString('9007199254740993'), new Double(2), new Double(-0), new Double(0.1), Decimal128.fromString('1.10'),
    true, new Date('2024-05-01T12:00:00.123Z'), ID, new UUID('0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b'),
  ];
  for (const value of values) {
    const [type] = [loaded({ v: value }).v];
    const tag = ((): Parameters<typeof parseEdit>[1] => {
      const name = (type as { _bsontype?: string })?._bsontype;
      if (typeof type === 'string') return 'String';
      if (typeof type === 'boolean') return 'Boolean';
      if (type instanceof Date) return 'Date';
      return name === 'Long' ? 'Int64' : name === 'Binary' ? 'UUID' : name as never;
    })();
    const parsed = parseEdit(editText(type), tag) as { value: unknown };
    assert.ok(bsonEqual(parsed.value, type), `${tag} ${editText(type)}`);
  }
  assert.equal(notEditableReason('x'), null);
  assert.match(notEditableReason({ a: 1 })!, /tree or JSON view/);
  assert.match(notEditableReason(new Binary(new Uint8Array([1]), 0))!, /Binary values cannot be edited/);
  assert.match(notEditableReason(new Timestamp({ t: 1, i: 1 }))!, /Timestamp/);
});

test('changing a type keeps the text when it reads as the new type, else starts from that type\'s default', () => {
  assert.ok(bsonEqual(convertValue(new Int32(3), 'Int64'), Long.fromInt(3)));
  assert.ok(bsonEqual(convertValue('42', 'Int32'), new Int32(42)));
  assert.ok(bsonEqual(convertValue('Lamp', 'Int32'), new Int32(0)));
  assert.ok(bsonEqual(convertValue(new Int32(3), 'String'), '3'));
  assert.deepEqual(convertValue('x', 'Array'), []);
});

test('the JSON editor text reads back as exactly the same BSON', () => {
  const doc = loaded({
    _id: ID,
    int: new Int32(5), whole: new Double(2), negZero: new Double(-0), frac: new Double(0.25), nan: new Double(NaN), big: Long.fromString('-9007199254740993'),
    dec: Decimal128.fromString('12.50'), date: new Date('2024-05-01T12:00:00.000Z'), old: new Date(-62198755200000), far: new Date(253402300800000),
    uuid: new UUID('0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b'), bin: new Binary(new Uint8Array([1, 2, 3]), 0), re: new BSONRegExp('^a', 'i'),
    ts: new Timestamp({ t: 1, i: 2 }), code: new Code('x => x'), min: new MinKey(), max: new MaxKey(), nothing: null,
    nested: { list: [new Int32(1), new Double(1.5), { deep: 'yes' }] },
  });
  const text = documentText(doc);
  assert.match(text, /\n  int: Int32\(5\),/);
  assert.match(text, /\n  frac: 0\.25,/);
  assert.match(text, /\n  whole: Double\(2\),/);
  assert.match(text, /\n  big: Long\("-9007199254740993"\),/);
  assert.match(text, /\n  date: ISODate\("2024-05-01T12:00:00\.000Z"\),/);
  const back = parseDocumentText(text).value!;
  assert.ok(bsonEqual(back, doc));
  assert.deepEqual(Object.keys(back), Object.keys(doc));
  assert.equal(textEditProblem(doc), null);
  // A BSON date past what a JavaScript Date holds reads as Invalid Date.
  const far = EJSON.deserialize({ when: { $date: { $numberLong: '9000000000000000' } } }, { relaxed: false });
  assert.match(textEditProblem({ _id: ID, ...far })!, /cannot show exactly/);
  // js-bson leaves undefined out when it writes, so this one is checked as read, without a round trip.
  assert.match(textEditProblem({ _id: ID, gone: undefined })!, /cannot show exactly/);
  assert.match(parseDocumentText('[1, 2]').error!, /Enter one document/);
  assert.ok(parseDocumentText('{ a: ').error);
});

test('objects whose field order JavaScript may have changed are not written or checked as a whole', () => {
  // Loaded { stats: { total: 5, "2023": 2 } } arrives as { "2023": 2, total: 5 }: saving or guarding on it would use another order.
  const doc = loaded({ _id: 1, stats: { total: 5, 2023: 2 }, years: { 2023: 1 }, list: [{ total: 5, 2023: 2 }], name: 'x' });
  assert.equal(writesExactly(doc.stats), false);
  assert.equal(writesExactly(doc.list), false, 'inside an array too');
  assert.equal(writesExactly(doc.years), true, 'one field cannot move');
  const target: DraftTarget = { id: packDocument({ _id: 1 }), shardKey: null, original: doc };
  const moved = /field names that are whole numbers, such as "2023"/;
  assert.throws(() => setValue(NO_DRAFTS, target, ['stats'], 'flat'), moved);
  assert.throws(() => setValue(NO_DRAFTS, target, ['name'], { total: 1, 7: 2 }), /such as "7"/);
  assert.throws(() => removeField(NO_DRAFTS, target, ['list']), moved);
  assert.throws(() => insertDocument(NO_DRAFTS, cloneDocument(doc)), moved);
  // The fields inside stay editable one by one, and so do the others.
  assert.equal(draftCount(setValue(NO_DRAFTS, target, ['stats', 'total'], 6)), 1);
  assert.equal(draftCount(setValue(NO_DRAFTS, target, ['name'], 'y')), 1);
});

test('values js-bson cannot write back exactly are not editable', () => {
  const withRef = loaded({ _id: 1, owner: new DBRef('app.users', ID), name: 'x' });
  assert.equal(writesExactly(withRef.owner), false);
  assert.equal(writesExactly(withRef.name), true);
  const refTarget: DraftTarget = { id: packDocument({ _id: 1 }), shardKey: null, original: withRef };
  assert.throws(() => removeField(NO_DRAFTS, refTarget, ['owner']), /DBRef/);
  assert.throws(() => renameField(NO_DRAFTS, refTarget, ['owner'], 'by'), /DBRef/);
  assert.throws(() => insertDocument(NO_DRAFTS, cloneDocument(withRef)), /DBRef/);
  // Other fields of the same document stay editable.
  assert.equal(draftCount(setValue(NO_DRAFTS, refTarget, ['name'], 'y')), 1);
});

test('a new document starts with the sampled fields, each a default of its one sampled type', () => {
  const template = documentTemplate({
    sampled: 10,
    fields: [
      { path: ['_id'], present: 10, types: [['ObjectId', 10]], items: [] },
      { path: ['name'], present: 10, types: [['String', 10]], items: [] },
      { path: ['qty'], present: 9, types: [['Int32', 9]], items: [] },
      { path: ['mixed'], present: 5, types: [['String', 3], ['Int32', 2]], items: [] },
      { path: ['dims', 'w'], present: 5, types: [['Int32', 5]], items: [] },
      { path: ['dims'], present: 5, types: [['Object', 5]], items: [] },
    ],
  });
  assert.deepEqual(Object.keys(template), ['name', 'qty', 'mixed', 'dims']);
  assert.ok(bsonEqual(template, { name: '', qty: new Int32(0), mixed: null, dims: {} }));
  assert.deepEqual(documentTemplate(undefined), {});
});

test('after a Save: applied and deleted edits go, conflicts and failures stay, inserted and deleted documents leave the drafts', () => {
  const other: DraftTarget = { id: packDocument({ _id: 2 }), shardKey: null, original: loaded({ _id: 2, a: 1 }) };
  const third: DraftTarget = { id: packDocument({ _id: 3 }), shardKey: null, original: loaded({ _id: 3, a: 1 }) };
  const gone: DraftTarget = { id: packDocument({ _id: 4 }), shardKey: null, original: loaded({ _id: 4, a: 1 }) };
  let drafts = setValue(NO_DRAFTS, target, ['name'], 'Desk');
  drafts = setValue(drafts, other, ['a'], 2);
  drafts = setValue(drafts, third, ['a'], 2);
  drafts = setValue(drafts, gone, ['a'], 2);
  drafts = insertDocument(insertDocument(drafts, { n: 1 }), { n: 2 });
  drafts = deleteDocuments(drafts, [{ id: packDocument({ _id: 9 }), shardKey: null }]);
  const sent = toChangeSet(drafts, 'shop', 'items');
  const result = afterSave(drafts, sent, {
    edits: [
      { index: 0, id: target.id, status: 'applied', message: null },
      { index: 1, id: other.id, status: 'conflict', message: 'Someone changed this document after you loaded it.' },
      { index: 2, id: third.id, status: 'failed', message: 'Document failed validation' },
      { index: 3, id: gone.id, status: 'deleted', message: 'This document was deleted after you loaded it.' },
    ],
    inserted: [packDocument({ _id: 10 })],
    deleted: 1,
    failures: ['E11000 duplicate key error'],
  });
  assert.deepEqual([...result.next.edits.keys()], [other.id, third.id]);
  assert.deepEqual(result.next.inserts.map(insert => insert.doc), [{ n: 2 }]);
  // The one failure is the insert's, so the deletes went through.
  assert.equal(result.next.deletes.size, 0);
  assert.deepEqual(result.conflicts, [{ id: other.id, message: 'Someone changed this document after you loaded it.' }]);
  assert.deepEqual(result.problems, ['Document failed validation', 'This document was deleted after you loaded it.', 'E11000 duplicate key error']);
  assert.equal(result.summary, 'Updated 1 document, inserted 1 document, deleted 1 document.');
  // A delete that failed is kept, to try again.
  const deletesOnly = deleteDocuments(NO_DRAFTS, [{ id: packDocument({ _id: 9 }), shardKey: null }]);
  const failed = afterSave(deletesOnly, toChangeSet(deletesOnly, 'shop', 'items'), { edits: [], inserted: [], deleted: 0, failures: ['not authorized'] });
  assert.equal(failed.next.deletes.size, 1);
  assert.equal(failed.summary, null);
});

test('a tab\'s unsaved document changes are counted so closing the tab can ask', () => {
  setDocumentDrafts('docs-1', setValue(NO_DRAFTS, target, ['name'], 'Desk'));
  assert.equal(documentDraftCount('docs-1'), 1);
  assert.deepEqual(documentDraftTabs(), ['docs-1']);
  // No changes left: nothing to ask about.
  setDocumentDrafts('docs-1', NO_DRAFTS);
  assert.equal(documentDraftCount('docs-1'), 0);
  assert.deepEqual(documentDraftTabs(), []);
});

test('an unsaved value shows in the grid as the backend would show it', () => {
  assert.deepEqual(viewCell('n', new Int32(5)), { name: 'n', kind: 'Int32', text: '5', children: null });
  assert.deepEqual(viewCell('n', Long.fromString('9007199254740993')), { name: 'n', kind: 'Int64', text: '9007199254740993', children: null });
  assert.deepEqual(viewCell('d', new Date('2024-05-01T12:00:00.000Z')), { name: 'd', kind: 'Date', text: '2024-05-01T12:00:00.000Z', children: null });
  assert.deepEqual(viewCell('o', { a: 1, b: 2 }), { name: 'o', kind: 'Object', text: '', children: 2 });
  assert.deepEqual(viewCell('l', [1]), { name: 'l', kind: 'Array', text: '', children: 1 });
  assert.equal(viewCell('s', 'x'.repeat(300)).text, `${'x'.repeat(200)}…`);
  assert.deepEqual(viewCell('z', null), { name: 'z', kind: 'Null', text: 'null', children: null });
});

test('tree paths become draft paths, and names with . or $ are edited only at the top level', () => {
  assert.deepEqual(draftPath(original, ['tags', '1']), ['tags', 1]);
  assert.deepEqual(draftPath(original, ['dims', 'w']), ['dims', 'w']);
  assert.deepEqual(draftPath({ m: { '0': 'zero' } }, ['m', '0']), ['m', '0'], 'an object key that looks like a number stays a name');
  assert.equal(pathReason(['a.b']), null);
  assert.equal(pathReason(['$price']), null);
  assert.match(pathReason(['meta', 'a.b'])!, /top level/);
  assert.match(pathReason(['_id'])!, /_id cannot be changed/);
});

test('the change set matches the shared fixture the backend reads', () => {
  const fixture = JSON.parse(readFileSync(new URL('../src-tauri/tests/fixtures/doc-change-set.json', import.meta.url), 'utf8'));
  const doc = loaded({ _id: ID, region: 'eu', name: 'Lamp', qty: new Int32(3), tags: ['a', 'b'], old: true });
  const sharded: DraftTarget = { id: packDocument({ _id: ID }), shardKey: shardKeyOf(doc, ['region']), original: doc };
  let drafts = setValue(NO_DRAFTS, sharded, ['name'], 'Desk');
  drafts = addField(drafts, sharded, [], 'color', 'red');
  drafts = removeField(drafts, sharded, ['qty']);
  drafts = renameField(drafts, sharded, ['old'], 'legacy');
  drafts = setValue(drafts, sharded, ['tags', 1], 'z');
  drafts = insertDocument(drafts, { name: 'New' });
  drafts = deleteDocuments(drafts, [{ id: packDocument({ _id: 7 }), shardKey: packDocument({ region: 'us' }) }]);
  assert.deepEqual(toChangeSet(drafts, 'shop', 'items'), fixture);
});
