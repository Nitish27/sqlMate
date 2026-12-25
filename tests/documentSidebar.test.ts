import assert from 'node:assert/strict';
import test from 'node:test';
import {
  badges,
  collectionAction,
  collectionRows,
  collectionToOpen,
  confirmReview,
  filterTree,
  planReview,
  rowBlocks,
  writeBlock,
  type CollectionInfo,
} from '../src/utils/mongoCollections.ts';

const collection = (name: string, extra: Partial<CollectionInfo> = {}): CollectionInfo => ({
  name, kind: 'collection', capped: false, bucket: null, system: name.startsWith('system.'),
  encrypted: false, shardKey: null, readOnly: null, ...extra,
});

const listing: CollectionInfo[] = [
  collection('system.views', { readOnly: 'System collections are read-only.' }),
  collection('system.js', { readOnly: 'System collections are read-only.' }),
  collection('orders', { shardKey: ['region', '_id'] }),
  collection('fs.chunks', { bucket: 'fs', readOnly: 'GridFS buckets are read-only in this version.' }),
  collection('metrics', { kind: 'timeSeries', readOnly: 'Time-series collections are read-only. Use Attempt edit to insert or delete documents.' }),
  collection('system.buckets.metrics', { readOnly: 'System collections are read-only.' }),
  collection('fs.files', { bucket: 'fs', readOnly: 'GridFS buckets are read-only in this version.' }),
  collection('log', { capped: true }),
  collection('Recent', { kind: 'view', readOnly: 'Views are read-only.' }),
];

test('collections become rows: one row per bucket, time-series internals and system.views hidden, system collections last', () => {
  const rows = collectionRows('app', listing);
  // system.views is left out: MongoDB lets no built-in role find in it, root included, and each view has its own row.
  assert.deepEqual(rows.map(row => row.name), ['fs', 'log', 'metrics', 'orders', 'Recent', 'system.js']);
  const bucket = rows[0];
  assert.equal(bucket.bucket, true);
  assert.equal(bucket.id, 'app\u0000bucket\u0000fs');
  assert.deepEqual(bucket.badges, ['bucket']);
  assert.equal(rows.find(row => row.name === 'orders')!.id, 'app\u0000orders');
  assert.equal(rows.find(row => row.name === 'orders')!.title, 'Shard key: region, _id');
  assert.equal(rows.find(row => row.name === 'Recent')!.title, 'Views are read-only.');
});

test('badges follow one order: view, time series, capped, bucket, system, encrypted', () => {
  assert.deepEqual(badges(collection('a', { kind: 'view', capped: true, bucket: 'a', system: true, encrypted: true })),
    ['view', 'capped', 'bucket', 'system', 'encrypted']);
  assert.deepEqual(badges(collection('b', { kind: 'timeSeries', encrypted: true })), ['time series', 'encrypted']);
  assert.deepEqual(badges(collection('c')), []);
});

test('the filter keeps databases whose name or loaded collections match, and opens them', () => {
  const tree = { app: listing, logs: undefined, shop: [collection('carts'), collection('orders_2024')] };
  assert.deepEqual(filterTree(['app', 'logs', 'shop'], tree, '').map(node => [node.db, node.rows?.length ?? null, node.open]),
    [['app', 6, false], ['logs', null, false], ['shop', 2, false]]);
  assert.deepEqual(filterTree(['app', 'logs', 'shop'], tree, ' ORDER ').map(node => [node.db, node.rows?.map(row => row.name), node.open]),
    [['app', ['orders'], true], ['shop', ['orders_2024'], true]]);
  assert.deepEqual(filterTree(['app', 'logs', 'shop'], tree, 'log').map(node => [node.db, node.rows?.map(row => row.name) ?? null]),
    [['app', ['log']], ['logs', null]], 'a database whose name matches shows all it has loaded');
});

test('writes are blocked in read-only mode and on MongoDB\'s own databases; rows add their own reasons', () => {
  assert.equal(writeBlock(true, 'app'), 'Read-only mode');
  assert.equal(writeBlock(false, 'Admin'), 'SQLMate does not change MongoDB\'s own databases.');
  assert.equal(writeBlock(false, 'app'), null);
  const rows = collectionRows('app', listing);
  const row = (name: string) => rows.find(candidate => candidate.name === name)!;
  assert.deepEqual(rowBlocks(row('orders'), false), { drop: null, truncate: null });
  assert.deepEqual(rowBlocks(row('Recent'), false), { drop: null, truncate: 'A view holds no documents of its own.' });
  assert.deepEqual(rowBlocks(row('system.js'), false),
    { drop: 'SQLMate does not change system collections.', truncate: 'SQLMate does not change system collections.' });
  assert.deepEqual(rowBlocks(row('orders'), true), { drop: 'Read-only mode', truncate: 'Read-only mode' });
  assert.deepEqual(rowBlocks(collectionRows('local', [collection('oplog.rs')])[0], false),
    { drop: 'SQLMate does not change MongoDB\'s own databases.', truncate: 'SQLMate does not change MongoDB\'s own databases.' });
});

test('row actions name the bucket, and every review shows the backend\'s own statements', () => {
  const rows = collectionRows('app', listing);
  assert.deepEqual(collectionAction(rows[0], 'drop'), { action: 'drop', db: 'app', collection: 'fs', bucket: true });
  assert.deepEqual(collectionAction(rows[1], 'truncate'), { action: 'truncate', db: 'app', collection: 'log' });

  const plan = { statements: ['use app', 'db.getCollection("log").deleteMany({})'], warnings: ['Deletes every document; the collection and its indexes stay.'] };
  assert.equal(planReview(plan), '// Deletes every document; the collection and its indexes stay.\nuse app\ndb.getCollection("log").deleteMany({})');
  assert.deepEqual(confirmReview(collectionAction(rows[1], 'truncate'), plan, 'collection'), {
    title: 'Truncate collection log?',
    description: 'Deletes every document; the collection and its indexes stay.',
    details: 'use app\ndb.getCollection("log").deleteMany({})',
    label: 'Truncate collection',
  });
  assert.equal(confirmReview(collectionAction(rows[0], 'drop'), plan, 'bucket').title, 'Drop bucket fs?');
  const dropDatabase = confirmReview({ action: 'drop_database', db: 'app' }, plan, 'database');
  assert.equal(dropDatabase.title, 'Drop database app?');
  assert.equal(dropDatabase.label, 'Drop database');
});

test('a GridFS bucket opens its files collection; other rows open themselves', () => {
  const rows = collectionRows('app', listing);
  assert.equal(collectionToOpen(rows.find(row => row.name === 'fs')!), 'fs.files');
  assert.equal(collectionToOpen(rows.find(row => row.name === 'orders')!), 'orders');
});
