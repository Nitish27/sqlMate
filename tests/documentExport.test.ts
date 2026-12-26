import assert from 'node:assert/strict';
import test from 'node:test';
import { BSON } from 'bson';
import { EXPORT_FORMATS, defaultFields, defaultFileName, exportRequest, exportedText, packQuery } from '../src/utils/documentExport.ts';

const unpacked = (packed: string) => BSON.deserialize(Buffer.from(packed, 'base64'));

test('the three formats each name their file extension', () => {
  assert.deepEqual(EXPORT_FORMATS.map(format => [format.value, format.extension]), [['json', 'json'], ['jsonLines', 'jsonl'], ['csv', 'csv']]);
});

test('the file is named after the collection, with characters no file system takes replaced', () => {
  assert.equal(defaultFileName('orders', 'jsonLines'), 'orders.jsonl');
  assert.equal(defaultFileName('a/b:c*', 'csv'), 'a_b_c_.csv');
  assert.equal(defaultFileName('', 'json'), 'export.json');
});

test('CSV starts with the columns the grid shows', () => {
  assert.deepEqual(defaultFields(['_id', 'name', 'tags', 'address'], ['tags']), ['_id', 'name', 'address']);
});

test('a console find packs its texts as the documents tab does', () => {
  const { value } = packQuery({ filter: '{ n: { $gt: 1 } }', sort: '{ n: -1 }', projection: '' });
  assert.ok(value);
  assert.deepEqual(unpacked(value.filter), { n: { $gt: 1 } });
  assert.deepEqual(unpacked(value.sort!), { n: -1 });
  assert.equal(value.projection, null, 'an empty projection is sent as none');
  assert.equal(packQuery({ filter: '', sort: '', projection: '' }).value?.sort, null);
  assert.match(packQuery({ filter: '{ n: ', sort: '', projection: '' }).error ?? '', /Filter/);
});

test('the request names CSV columns as field paths, and JSON formats send none', () => {
  const query = { filter: 'AA==', sort: null, projection: 'BB==' };
  const base = { db: 'shop', collection: 'orders', query, path: '/tmp/orders.csv', queryId: 'q1' };
  assert.deepEqual(exportRequest({ ...base, format: 'csv', fields: ['_id', 'a.b'] }), {
    db: 'shop', collection: 'orders', filter: 'AA==', sort: null, projection: 'BB==',
    format: 'csv', fields: [['_id'], ['a.b']], path: '/tmp/orders.csv', queryId: 'q1',
  });
  assert.deepEqual(exportRequest({ ...base, format: 'jsonLines', fields: ['_id'] }).fields, []);
});

test('the result says how many documents went where', () => {
  assert.equal(exportedText(1, '/tmp/o.json'), 'Exported 1 document to /tmp/o.json.');
  assert.equal(exportedText(10_000, '/tmp/o.csv'), 'Exported 10,000 documents to /tmp/o.csv.');
});
