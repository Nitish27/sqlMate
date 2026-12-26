import assert from 'node:assert/strict';
import test from 'node:test';
import { completionContext, completionItems, type CompletionData } from '../src/utils/mongoCompletion.ts';
import { COLLECTION_METHODS, DATABASE_METHODS, FIND_CHAIN, NAVIGATION_METHODS, parseConsole } from '../src/utils/mongoShell.ts';

/** The spot at `|` in the text. */
const at = (text: string) => {
  const offset = text.indexOf('|');
  assert.notEqual(offset, -1, 'mark the cursor with |');
  return completionContext(text.slice(0, offset) + text.slice(offset + 1), offset);
};

const DATA: CompletionData = {
  collections: ['items', 'fs.files', 'odd name', '2024'],
  fields: [['_id'], ['name'], ['price'], ['dims'], ['dims', 'w'], ['a.b']],
  serverVersion: '8.0.4',
  atlas: false,
};

const labels = (text: string, data: Partial<CompletionData> = {}) => {
  const spot = at(text);
  assert.ok(spot, `no completion at ${text}`);
  return completionItems(spot, { ...DATA, ...data }).map(item => item.label);
};

test('after db.: collections, then the ways to reach one, then database methods', () => {
  assert.deepEqual(at('db.|'), { context: { kind: 'db', db: null }, prefix: '', from: 3 });
  assert.deepEqual(at('db.it|'), { context: { kind: 'db', db: null }, prefix: 'it', from: 3 });
  assert.deepEqual(at('db.getSiblingDB("admin").|')?.context, { kind: 'db', db: 'admin' });
  assert.deepEqual(labels('db.|'), [...DATA.collections, ...Object.keys(NAVIGATION_METHODS), ...Object.keys(DATABASE_METHODS)]);
  assert.deepEqual(labels('db.it|'), ['items']);
  const spot = at('db.|')!;
  const insert = Object.fromEntries(completionItems(spot, DATA).map(item => [item.label, item.insertText]));
  assert.equal(insert['fs.files'], 'fs.files', 'a dotted name is written as it is');
  assert.equal(insert['odd name'], 'getCollection("odd name")');
  assert.equal(insert['2024'], 'getCollection("2024")');
});

test('after a collection: its methods with their signatures; after find: the chain', () => {
  assert.deepEqual(at('db.items.|')?.context, { kind: 'method', db: null, collection: 'items' });
  assert.deepEqual(at('db.fs.files.f|')?.context, { kind: 'method', db: null, collection: 'fs.files' });
  assert.deepEqual(at('db.getCollection("odd name").|')?.context, { kind: 'method', db: null, collection: 'odd name' });
  assert.deepEqual(at('db.getSiblingDB("x").items.|')?.context, { kind: 'method', db: 'x', collection: 'items' });
  assert.deepEqual(labels('db.items.|'), Object.keys(COLLECTION_METHODS));
  assert.deepEqual(labels('db.items.find|'), ['find', 'findOne', 'findOneAndUpdate', 'findOneAndReplace', 'findOneAndDelete']);
  const find = completionItems(at('db.items.|')!, DATA).find(item => item.label === 'find');
  assert.match(find!.detail!, /^find\(filter\?, projection\?, options\?\): /);

  assert.deepEqual(at('db.items.find({ a: 1 }).|')?.context, { kind: 'chain' });
  assert.deepEqual(at('db.items.find().sort({ a: -1 })\n  .|')?.context, { kind: 'chain' });
  assert.deepEqual(labels('db.items.find().|'), Object.keys(FIND_CHAIN));
  assert.equal(at('db.items.findOne().|'), null, 'only find takes a chain');
  assert.equal(at('db.items.countDocuments().|'), null);
  assert.equal(at('db.runCommand({ ping: 1 }).|'), null);
});

test('every method offered parses', () => {
  for (const name of labels('db.items.|')) {
    const { errors } = parseConsole(`db.items.${name}(${COLLECTION_METHODS[name].required > 0 ? '{}' : ''}${COLLECTION_METHODS[name].required > 1 ? ', { $set: { a: 1 } }' : ''})`);
    assert.ok(errors.every(error => !/is not supported/.test(error.message)), `${name}: ${errors[0]?.message}`);
  }
  for (const name of labels('db.items.find().|')) {
    const { errors } = parseConsole(`db.items.find().${name}()`);
    assert.ok(errors.every(error => !/is not supported/.test(error.message)), `${name}: ${errors[0]?.message}`);
  }
});

test('keys in a filter: field paths and the operators that stand alone; inside a field: its operators', () => {
  assert.deepEqual(at('db.items.find({ |')?.context, { kind: 'key', role: 'query', db: null, collection: 'items' });
  assert.deepEqual(at('db.items.find({ a: 1, |')?.context.kind, 'key');
  assert.equal(at('db.items.find({ a: |'), null, 'no keys at a value');
  const top = labels('db.items.find({ |');
  assert.ok(top.includes('name') && top.includes('dims.w') && top.includes('a.b'), top.join(' '));
  assert.ok(top.includes('$and') && top.includes('$expr') && !top.includes('$gt'), top.join(' '));
  const insert = Object.fromEntries(completionItems(at('db.items.find({ |')!, DATA).map(item => [item.label, item.insertText]));
  assert.equal(insert['dims.w'], '"dims.w"', 'a path with a dot is quoted');
  assert.equal(insert.name, 'name');

  assert.deepEqual(at('db.items.find({ price: { |')?.context, { kind: 'key', role: 'fieldQuery', db: null, collection: 'items' });
  const ops = labels('db.items.find({ price: { $g|');
  assert.deepEqual(ops, ['$geoIntersects', '$geoWithin', '$gt', '$gte']);
  assert.deepEqual(at('db.items.find({ $or: [{ |')?.context, { kind: 'key', role: 'query', db: null, collection: 'items' });
  assert.equal(at('db.items.distinct("a", { |')?.context.kind, 'key');
  assert.deepEqual(at('db.items.deleteMany({ |')?.context, { kind: 'key', role: 'query', db: null, collection: 'items' });
});

test('keys elsewhere: projections, sorts, updates and new documents', () => {
  const role = (text: string) => { const spot = at(text); return spot?.context.kind === 'key' ? spot.context.role : null; };
  assert.equal(role('db.items.find({}, { |'), 'fields');
  assert.equal(role('db.items.find({}).sort({ |'), 'fields');
  assert.equal(role('db.items.find({}).collation({ |'), null);
  assert.equal(role('db.items.updateOne({ _id: 1 }, { |'), 'update');
  assert.deepEqual(labels('db.items.updateOne({}, { $s|'), ['$set', '$setOnInsert']);
  assert.equal(role('db.items.updateOne({ _id: 1 }, { $set: { |'), 'fields');
  assert.equal(role('db.items.insertOne({ |'), 'fields');
  assert.equal(role('db.items.insertMany([{ a: 1 }, { |'), 'fields');
  assert.equal(role('db.items.createIndex({ |'), 'fields');
  assert.equal(role('db.runCommand({ |'), null);
  assert.equal(role('db.items.find({ name: "a, {" , |'), 'query', 'brackets in strings do not count');
  assert.equal(role('db.items.find({ name: "unfinished|'), null, 'nothing inside a string');
  assert.equal(at('// db.|'), null, 'nothing inside a comment');
});

test('pipelines: stages for the server version, $match as a filter, accumulators in $group', () => {
  assert.deepEqual(at('db.items.aggregate([{ |')?.context, { kind: 'key', role: 'stage', db: null, collection: 'items' });
  assert.deepEqual(at('db.items.aggregate([{ $match: {} }, { $|')?.context.kind, 'key');
  const stages = labels('db.items.aggregate([{ $|');
  assert.ok(stages.includes('$match') && stages.includes('$setWindowFields') && stages.includes('$out'), stages.join(' '));
  assert.equal(new Set(stages).size, stages.length, 'each stage once');
  const old = labels('db.items.aggregate([{ $|', { serverVersion: '4.4.29' });
  assert.ok(old.includes('$unionWith') && !old.includes('$setWindowFields') && !old.includes('$densify'), 'stages newer than the server are left out');
  assert.ok(labels('db.items.aggregate([{ $r|', { atlas: true }).includes('$rerank') && !labels('db.items.aggregate([{ $r|').includes('$rerank'), 'Atlas-only stages only on Atlas');

  const role = (text: string) => { const spot = at(text); return spot?.context.kind === 'key' ? spot.context.role : null; };
  assert.equal(role('db.items.aggregate([{ $match: { |'), 'query');
  assert.equal(role('db.items.aggregate([{ $match: { price: { |'), 'fieldQuery');
  assert.equal(role('db.items.aggregate([{ $sort: { |'), 'fields');
  assert.equal(role('db.items.aggregate([{ $group: { _id: "$a", total: { |'), 'accumulator');
  assert.ok(labels('db.items.aggregate([{ $group: { _id: "$a", total: { $s|').includes('$sum'));
  assert.equal(role('db.items.aggregate([{ $lookup: { from: "x", as: "y", pipeline: [{ |'), 'stage');
  assert.equal(role('db.items.aggregate([{ $facet: { a: [{ |'), 'stage');
  assert.equal(role('db.items.updateMany({}, [{ |'), 'stage');
});

test('show takes dbs and collections; other lines offer nothing', () => {
  assert.deepEqual(labels('show |'), ['dbs', 'collections']);
  assert.deepEqual(labels('show c|'), ['collections']);
  assert.equal(at('x.|'), null);
  assert.equal(at('use |'), null);
});

test('only the statement under the cursor counts', () => {
  assert.deepEqual(at('db.a.find({ x: 1 })\ndb.items.find({ |')?.context, { kind: 'key', role: 'query', db: null, collection: 'items' });
  assert.deepEqual(at('db.a.find({ x: 1 }); db.items.|')?.context, { kind: 'method', db: null, collection: 'items' });
  assert.deepEqual(at('db.items.find({\n  price: { |')?.context.kind, 'key', 'a statement over several lines');
  assert.deepEqual(at('db.a.find({ x: 1\ndb.items.find({ |')?.context, { kind: 'key', role: 'query', db: null, collection: 'items' },
    'a statement left open above does not swallow the next one');
  assert.deepEqual(at('db.a.find({ x: 1\nshow |')?.context, { kind: 'show' });
  assert.deepEqual(at('db.a.find({ s: "unclosed\ndb.items.|')?.context, { kind: 'method', db: null, collection: 'items' },
    'nor does a string left open above');
});
