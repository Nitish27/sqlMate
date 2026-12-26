import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { BSON, EJSON } from 'bson';
import { shellText } from '../src/utils/bsonView.ts';
import {
  COLLECTION_METHODS, DATABASE_METHODS, FIND_CHAIN, parseConsole, parseDocumentText, parseIsoDate, parseQueryText, parseValue,
  ShellParseError, statementAt, toWire, type Statement,
} from '../src/utils/mongoShell.ts';

const fixture: { ejson: unknown; shell: string }[] =
  JSON.parse(readFileSync(new URL('../src-tauri/tests/fixtures/mongo-shell.json', import.meta.url), 'utf8'));

/** A value as canonical Extended JSON, to compare types and digits exactly. */
const canonical = (value: unknown) => EJSON.serialize({ v: value }, { relaxed: false }).v;
const bytes = (value: unknown) => Buffer.from(BSON.serialize({ v: value })).toString('hex');

const value = (source: string) => canonical(parseValue(source));

/** The error parseValue throws, with its 1-based column in one-line text. */
function refusal(source: string): { message: string; column: number } {
  try {
    parseValue(source);
  } catch (error) {
    assert.ok(error instanceof ShellParseError, `${source}: ${String(error)}`);
    return { message: error.message, column: error.from + 1 };
  }
  assert.fail(`${source} was accepted`);
}

const calls = (source: string) => {
  const { statements, errors } = parseConsole(source);
  assert.deepEqual(errors, [], source);
  return statements.map(statement => ({ ...statement, args: 'args' in statement ? statement.args.map(canonical) : undefined, chain: 'chain' in statement ? statement.chain.map(link => ({ method: link.method, args: link.args.map(canonical) })) : undefined }));
};

const call = (source: string) => {
  const [statement] = calls(source);
  return statement as Extract<Statement, { kind: 'call' }> & { args: unknown[] };
};

test('every fixture value reads back from the text the printer writes', () => {
  // DBPointer is deprecated and prints as the DBRef it points to, so it reads back as that DBRef.
  const pointer = (ejson: unknown) => typeof ejson === 'object' && ejson !== null && '$dbPointer' in ejson;
  let checked = 0;
  for (const { ejson, shell } of fixture) {
    if (pointer(ejson)) {
      assert.deepEqual(value(shell), { $ref: 'users', $id: { $oid: '65a1b2c3d4e5f60718293a4b' }, $db: 'app' });
      continue;
    }
    const expected = EJSON.deserialize({ v: ejson } as never, { relaxed: false }).v;
    assert.equal(bytes(parseValue(shell)), bytes(expected), shell);
    checked += 1;
  }
  assert.ok(checked >= 35);
});

test('whole documents read back from the printer, on one line and indented', () => {
  for (const { ejson } of fixture) {
    if (typeof ejson === 'object' && ejson !== null && '$dbPointer' in ejson) continue;
    const doc = EJSON.deserialize({ a: ejson, b: [ejson, { c: ejson }] } as never, { relaxed: false });
    for (const indent of [0, 2]) assert.equal(bytes(parseValue(shellText(doc, indent))), bytes(doc), shellText(doc, indent));
  }
});

test('numbers are typed as mongosh types them', () => {
  assert.deepEqual(value('3'), { $numberInt: '3' });
  assert.deepEqual(value('-2147483648'), { $numberInt: '-2147483648' });
  assert.deepEqual(value('2147483648'), { $numberDouble: '2147483648.0' });
  assert.deepEqual(value('1.0'), { $numberInt: '1' });
  assert.deepEqual(value('1.5'), { $numberDouble: '1.5' });
  assert.deepEqual(value('-0'), { $numberDouble: '-0.0' });
  assert.deepEqual(value('0x10'), { $numberInt: '16' });
  assert.deepEqual(value('1_000'), { $numberInt: '1000' });
  assert.deepEqual(value('9007199254740992'), { $numberDouble: '9007199254740992.0' });
  assert.deepEqual(value('1e21'), { $numberDouble: '1e+21' });
  assert.deepEqual(value('+5'), { $numberInt: '5' });
  assert.deepEqual(value('-Infinity'), { $numberDouble: '-Infinity' });
  assert.deepEqual(value('NumberLong("9223372036854775807")'), { $numberLong: '9223372036854775807' });
  assert.deepEqual(value('Long(-5)'), { $numberLong: '-5' });
  assert.deepEqual(value('NumberInt("7")'), { $numberInt: '7' });
  assert.deepEqual(value('NumberDecimal(1.50)'), { $numberDecimal: '1.50' });
  assert.deepEqual(value('Decimal128("-0.000")'), { $numberDecimal: '-0.000' });
  assert.deepEqual(value('Double(5)'), { $numberDouble: '5.0' });
});

test('constructors with or without new, and the shell forms mongosh accepts', () => {
  assert.deepEqual(value('new ObjectId("65a1b2c3d4e5f60718293a4b")'), { $oid: '65a1b2c3d4e5f60718293a4b' });
  assert.deepEqual(value('ObjectID("65A1B2C3D4E5F60718293A4B")'), { $oid: '65a1b2c3d4e5f60718293a4b' });
  assert.match((value('ObjectId()') as { $oid: string }).$oid, /^[\da-f]{24}$/);
  assert.deepEqual(value('ISODate("2024-01-31")'), { $date: { $numberLong: String(Date.UTC(2024, 0, 31)) } });
  assert.deepEqual(value('ISODate("2024-01-31T09:30")'), { $date: { $numberLong: String(Date.UTC(2024, 0, 31, 9, 30)) } });
  assert.deepEqual(value('ISODate("2024-01-31T09:30:00.5+01:00")'), { $date: { $numberLong: String(Date.UTC(2024, 0, 31, 8, 30, 0, 500)) } });
  assert.deepEqual(value('new Date("20240131T093000Z")'), { $date: { $numberLong: String(Date.UTC(2024, 0, 31, 9, 30)) } });
  assert.deepEqual(value('new Date(0)'), { $date: { $numberLong: '0' } });
  assert.deepEqual(value('ISODate("0042-03-04T00:00:00Z")'), { $date: { $numberLong: String(new Date('0042-03-04T00:00:00Z').getTime()) } });
  assert.ok(Math.abs(Number((value('new Date()') as { $date: { $numberLong: string } }).$date.$numberLong) - Date.now()) < 5_000);
  assert.deepEqual(value('UUID("0e4b8c2a3f614c2e9d7b5a6f1e2d3c4b")'), { $binary: { base64: 'DkuMKj9hTC6de1pvHi08Sw==', subType: '04' } });
  assert.equal((value('UUID()') as { $binary: { subType: string } }).$binary.subType, '04');
  assert.deepEqual(value('Timestamp(1700000000, 7)'), { $timestamp: { t: 1700000000, i: 7 } });
  assert.deepEqual(value('new Timestamp({ i: 1, t: 2 })'), { $timestamp: { t: 2, i: 1 } });
  assert.deepEqual(value('MinKey()'), { $minKey: 1 });
  assert.deepEqual(value('new MaxKey()'), { $maxKey: 1 });
  assert.deepEqual(value('BSONRegExp("a", "xi")'), { $regularExpression: { pattern: 'a', options: 'ix' } });
  assert.deepEqual(value('/a\\/b\\d/ms'), { $regularExpression: { pattern: 'a/b\\d', options: 'ms' } });
  assert.deepEqual(value('DBRef("app.users", 5)'), { $ref: 'app.users', $id: { $numberInt: '5' } });
  assert.deepEqual(value('`line\nbreak`'), 'line\nbreak');
});

test('documents keep field order, quoted and numeric keys, comments and trailing commas', () => {
  assert.deepEqual(value("{ 3: true, b: 1, 'a.b': 'x', \"$gt\": null, }"), { 3: true, b: { $numberInt: '1' }, 'a.b': 'x', $gt: null });
  assert.deepEqual(Object.keys(parseValue("{ 3: true, 10: 1, b: 1, 'a.b': 'x' }") as object), ['3', '10', 'b', 'a.b']);
  assert.deepEqual(Object.keys(parseValue('{ b: 1, a: 2, b: 3 }') as object), ['b', 'a']);
  assert.deepEqual(value('{ b: 1, a: 2, b: 3 }'), { b: { $numberInt: '3' }, a: { $numberInt: '2' } });
  assert.deepEqual(value('{ // a comment\n  a: [1, /* two */ 2,], }'), { a: [{ $numberInt: '1' }, { $numberInt: '2' }] });
  assert.deepEqual(Object.keys(parseValue('{ __proto__: 1 }') as object), ['__proto__']);
  // A field named like an Extended JSON wrapper stays a field: nothing is read as Extended JSON.
  assert.deepEqual(bytes(parseValue('{ $date: 1 }')), bytes({ $date: parseValue('1') }));
  assert.throws(() => parseValue('{ a: 1 } // note', { allowComments: false }), /Remove the comment/);
});

test('values outside the grammar are refused with the reason and where', () => {
  const cases: [string, RegExp, number][] = [
    ['{ a: x }', /x is not defined\. SQLMate's console runs MongoDB shell statements/, 6],
    // JavaScript puts names that are whole numbers first, so the typed order could not be kept.
    ['{ name: 1, "2024": -1 }', /SQLMate cannot keep "2024" after "name": field names that are whole numbers always move to the front\./, 12],
    ['{ 10: 1, 2: 1 }', /cannot keep "2" after "10"/, 10],
    ['{ a: { total: 5, 2023: 2 } }', /cannot keep "2023" after "total"/, 18],
    ['{ a: undefined }', /undefined is not a value MongoDB stores/, 6],
    ['{ a: function () { return 1 } }', /Pass server-side JavaScript as a string/, 6],
    ['{ $where: () => true }', /Pass server-side JavaScript as a string/, 11],
    ['{ [key]: 1 }', /not a computed name/, 4],
    ['{ a }', /Write a: and its value/, 3],
    ['{ ...other }', /Write the fields or items themselves/, 3],
    ['[1, , 2]', /empty slot/, 1],
    ['{ n: 9007199254740993 }', /Write NumberLong\("9007199254740993"\) to keep the exact value/, 6],
    ['{ n: -9007199254740993 }', /Write NumberLong\("-9007199254740993"\)/, 6],
    ['{ n: 5n }', /Write NumberLong\("5"\)/, 6],
    ['NumberInt(2147483648)', /NumberInt takes a whole number from -2147483648 to 2147483647/, 11],
    ['NumberLong("9223372036854775808")', /It must fit in 64 bits/, 12],
    ['NumberLong(9007199254740993)', /Write NumberLong\("9007199254740993"\)/, 12],
    ['Decimal128("abc")', /decimal number as a string/, 12],
    ['ObjectId("xyz")', /24 hexadecimal characters/, 10],
    ['ISODate("2024-02-30")', /Write a date such as/, 9],
    ['ISODate("31/01/2024")', /Write a date such as/, 9],
    ['Date()', /Date\(\) without new is text in mongosh/, 1],
    ['new Date(2024, 0, 1)', /uses the local time zone/, 1],
    ['Timestamp(-1, 0)', /Timestamp takes t and i/, 1],
    ['BinData(0, "not base64!")', /base64/, 12],
    ['BSONRegExp("a", "q")', /options are i, m, x, l, s and u/, 17],
    ['/a/g', /does not use the g flag/, 1],
    ['Foo(1)', /Foo is not a MongoDB shell value\. Supported: ObjectId/, 1],
    ['Date.now()', /Date\.now is not a MongoDB shell value/, 1],
    ['`a${b}`', /\$\{…\} is JavaScript/, 5],
    ['1 + 2', /SQLMate's console runs MongoDB shell statements/, 1],
    ['{ a: 1 } { b: 2 }', /something follows it/, 10],
    ['{ a: 1', /Unexpected token/, 7],
    ['', /Enter a value/, 1],
  ];
  for (const [source, message, column] of cases) {
    const { message: got, column: at } = refusal(source);
    assert.match(got, message, source);
    assert.equal(at, column, `${source}: ${got}`);
  }
});

test('the Filter box takes one document in mongosh syntax', () => {
  assert.deepEqual(parseQueryText('  ', 'Filter'), { value: {} });
  assert.deepEqual(canonical(parseQueryText('{ _id: ObjectId("65a1b2c3d4e5f60718293a4b") }', 'Filter').value), { _id: { $oid: '65a1b2c3d4e5f60718293a4b' } });
  assert.deepEqual(parseQueryText('[1]', 'Sort'), { error: 'Sort: enter a document, such as { status: "active" }.' });
  assert.deepEqual(parseQueryText('{ a: b }', 'Filter'), { error: "Filter: b is not defined. SQLMate's console runs MongoDB shell statements, not JavaScript programs. Write values directly. (column 6)" });
  assert.match(parseQueryText('{\n  a: b\n}', 'Filter').error!, /\(line 2, column 6\)$/);
  assert.deepEqual(parseDocumentText('5'), { error: 'Enter one document, such as { name: "Lamp" }.' });
});

test('ISO dates: zones, fractions, expanded years and impossible dates', () => {
  assert.equal(parseIsoDate('2024-01-31T09:30:00.123456Z')?.getTime(), Date.UTC(2024, 0, 31, 9, 30, 0, 123));
  assert.equal(parseIsoDate('2024-01-31T09:30:00-0230')?.getTime(), Date.UTC(2024, 0, 31, 12, 0));
  assert.equal(parseIsoDate('+010000-01-01T00:00:00.000Z')?.getTime(), 253402300800000);
  assert.equal(parseIsoDate('-000001-01-01T00:00:00Z')?.getUTCFullYear(), -1);
  for (const bad of ['2023-02-29', '2024-13-01', '2024-01-01T24:00', '2024-01-01T10:60', '+275761-01-01', '2024-01-01T10:00+24:00']) {
    assert.equal(parseIsoDate(bad), null, bad);
  }
});

test('console statements: every root form, method and chain', () => {
  assert.deepEqual(call('db.users.find({ a: 1 }, { b: 1 }).sort({ c: -1 }).limit(5).skip(2).pretty()'), {
    kind: 'call', db: null, collection: 'users', method: 'find',
    args: [{ a: { $numberInt: '1' } }, { b: { $numberInt: '1' } }],
    chain: [{ method: 'sort', args: [{ c: { $numberInt: '-1' } }] }, { method: 'limit', args: [{ $numberInt: '5' }] }, { method: 'skip', args: [{ $numberInt: '2' }] }],
    text: 'db.users.find({ a: 1 }, { b: 1 }).sort({ c: -1 }).limit(5).skip(2).pretty()',
    range: { from: 0, to: 75 },
  });
  assert.equal(call('db["a.b"].findOne()').collection, 'a.b');
  assert.equal(call("db['orders'].countDocuments()").collection, 'orders');
  assert.equal(call('db.system.users.find()').collection, 'system.users');
  assert.equal(call('db.getCollection("x y").drop()').collection, 'x y');
  assert.deepEqual([call('db.getSiblingDB("shop").orders.find()').db, call('db.getSiblingDB("shop").orders.find()').collection], ['shop', 'orders']);
  assert.deepEqual([call('db.getSiblingDB("admin").getCollection("u").find()').db, call('db.getSiblingDB("admin").getCollection("u").find()').collection], ['admin', 'u']);
  const command = call('db.runCommand({ ping: 1 })');
  assert.deepEqual([command.collection, command.method, command.args], [null, 'runCommand', [{ ping: { $numberInt: '1' } }]]);
  assert.equal(call('db.getSiblingDB("x").adminCommand("ping")').method, 'adminCommand');
  assert.equal(call('db.createCollection("logs", { capped: true, size: 4096 })').method, 'createCollection');
  assert.equal(call('db.dropDatabase()').method, 'dropDatabase');
  for (const method of [
    'find()', 'findOne()', 'aggregate([])', 'countDocuments()', 'estimatedDocumentCount()', 'distinct("a")', 'getIndexes()', 'stats()',
    'insertOne({})', 'insertMany([{}])', 'updateOne({}, { $set: { a: 1 } })', 'updateMany({}, [{ $set: { a: 1 } }])', 'replaceOne({}, {})',
    'deleteOne({})', 'deleteMany({})', 'bulkWrite([{ insertOne: { document: {} } }])', 'findOneAndUpdate({}, { $inc: { n: 1 } })',
    'findOneAndReplace({}, {})', 'findOneAndDelete({})', 'createIndex({ a: 1 })', 'createIndexes([{ a: 1 }, { b: -1 }])',
    'dropIndex("a_1")', 'dropIndexes()', 'renameCollection("next", true)', 'drop()',
  ]) {
    assert.equal(call(`db.c.${method}`).method, method.slice(0, method.indexOf('(')), method);
  }
  const chained = call('db.c.find().project({ a: 1 }).hint("a_1").collation({ locale: "en" }).maxTimeMS(500).batchSize(10).comment("x").allowDiskUse()');
  assert.deepEqual(chained.chain.map(link => link.method), ['project', 'hint', 'collation', 'maxTimeMS', 'batchSize', 'comment', 'allowDiskUse']);
});

test('shell commands, separators, comments and positions', () => {
  const source = [
    'show dbs',
    'use 2024-reports;',
    '// the orders',
    'db.orders',
    '  .find({',
    '    status: "open"',
    '  })',
    '  .limit(2); db.a.find()',
    'show collections // all',
    'it',
    'db.b.find()',
    'db.c.find()',
  ].join('\n');
  const statements = calls(source);
  assert.deepEqual(statements.map(item => item.kind === 'call' ? `${item.collection}.${item.method}` : item.kind), [
    'showDbs', 'use', 'orders.find', 'a.find', 'showCollections', 'it', 'b.find', 'c.find',
  ]);
  assert.equal((statements[1] as { db: string }).db, '2024-reports');
  assert.equal(statements[2].text, 'db.orders\n  .find({\n    status: "open"\n  })\n  .limit(2);');
  assert.equal(source.slice(statements[4].range.from, statements[4].range.to), 'show collections');
  assert.equal(source.slice(statements[7].range.from, statements[7].range.to), 'db.c.find()');
  assert.deepEqual(calls('show databases\nshow tables').map(item => item.kind), ['showDbs', 'showCollections']);
  assert.deepEqual(calls('db.a.find()\r\nuse x\r\nit\r\n').map(item => item.kind), ['call', 'use', 'it']);
  assert.deepEqual(calls('   \n// nothing\n\n'), []);
});

test('console refusals name the line and column, and other statements still parse', () => {
  const source = [
    'var x = 1',
    'db.users.mapReduce()',
    'db.users.find().toArray()',
    'db.users.aggregate([]).sort({})',
    'print("hi")',
    'db.users.count()',
    'db.users.find({ a: 1 }',
    'db.users.find({}, {}, {}, {})',
    'db.users.insertOne([])',
    'show users',
    'db.users.constructor()',
    'db.users',
    'db.getUsers()',
    'db.ok.find()',
  ].join('\n');
  const { statements, errors } = parseConsole(source);
  assert.deepEqual(statements.map(item => (item as { collection: string }).collection), ['ok']);
  const at = errors.map(error => [error.line, error.column, error.message] as const);
  const expect: [number, number, RegExp][] = [
    [1, 1, /^SQLMate's console runs MongoDB shell statements, not JavaScript programs\.$/],
    [2, 10, /^db\.users\.mapReduce is not supported\. Supported: find, findOne, aggregate, countDocuments/],
    [3, 17, /^toArray is not supported after find\. Supported: sort, limit, skip/],
    [4, 24, /^sort cannot follow aggregate: only find takes sort, limit/],
    [5, 1, /Start each statement with db, show, use or it\.$/],
    [6, 10, /^db\.users\.count is not supported\. Use countDocuments or estimatedDocumentCount\.$/],
    [7, 23, /Unexpected token/],
    [8, 1, /^db\.users\.find takes at most 3 arguments: find\(filter\?, projection\?, options\?\)\.$/],
    [9, 20, /^Argument 1 of insertOne must be a document: insertOne\(document, options\?\)\.$/],
    [10, 1, /^show users is not supported\. Supported: show dbs, show collections\.$/],
    [11, 10, /^db\.users\.constructor is not supported\./],
    [12, 1, /^Call a method on db\.users, such as db\.users\.find\(\)\.$/],
    [13, 4, /^db\.getUsers is not supported\. Supported: getCollection, getSiblingDB, runCommand/],
  ];
  assert.equal(at.length, expect.length, JSON.stringify(at, null, 1));
  expect.forEach(([line, column, message], index) => {
    assert.equal(at[index][0], line, `${index}: ${at[index][2]}`);
    assert.equal(at[index][1], column, `${index}: ${at[index][2]}`);
    assert.match(at[index][2], message, `${index}`);
  });
  assert.ok(errors.every(error => error.from <= error.to && error.to <= source.length));
});

test('an unreadable token stops only its own line', () => {
  const { statements, errors } = parseConsole('db.a.find({ s: "open })\ndb.b.find()');
  assert.equal(errors.length, 1);
  assert.equal(errors[0].line, 1);
  assert.deepEqual(statements.map(item => (item as { collection: string }).collection), ['b']);
});

test('the statement for the cursor is the one it is in, or the last before it', () => {
  const source = 'db.a.find()\n\ndb.b.find()';
  const { statements } = parseConsole(source);
  assert.equal((statementAt(statements, 3) as { collection: string }).collection, 'a');
  assert.equal((statementAt(statements, 12) as { collection: string }).collection, 'a');
  assert.equal((statementAt(statements, source.length) as { collection: string }).collection, 'b');
  assert.equal(statementAt(parseConsole('\n\ndb.a.find()').statements, 0), null);
});

test('parsing a large console stays linear', () => {
  const source = Array.from({ length: 5_000 }, (_, index) => `db.c${index}.find({ n: ${index} }).limit(1)`).join('\n');
  const started = performance.now();
  const { statements, errors } = parseConsole(source);
  assert.equal(errors.length, 0);
  assert.equal(statements.length, 5_000);
  assert.ok(performance.now() - started < 3_000, `${performance.now() - started} ms`);
});

test('statements go to the backend as the shared fixture it classes says', () => {
  const shared = JSON.parse(readFileSync(new URL('../src-tauri/tests/fixtures/mongo-console.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.keys(COLLECTION_METHODS), shared.methods.collection);
  assert.deepEqual(Object.keys(DATABASE_METHODS), shared.methods.database);
  assert.deepEqual(Object.keys(FIND_CHAIN).filter(name => name !== 'pretty'), shared.methods.chain, 'pretty() is dropped, not sent');
  for (const { source, statement } of shared.statements) {
    const parsed = parseConsole(source);
    assert.deepEqual(parsed.errors, [], source);
    assert.deepEqual(toWire(parsed.statements[0]), statement, source);
  }
  const packed = toWire(parseConsole('db.items.insertOne({ n: NumberLong("9007199254740993") })').statements[0]);
  assert.ok(packed.kind === 'call');
  const value = BSON.deserialize(Buffer.from(packed.args[0], 'base64'), { useBigInt64: true }).v;
  assert.equal(value.n, 9007199254740993n, 'an Int64 is packed with every digit');
});
