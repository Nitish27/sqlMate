import assert from 'node:assert/strict';
import test from 'node:test';
import { Decimal128, Long, ObjectId } from 'bson';
import { shellText } from '../src/utils/bsonView.ts';
import { parseQueryText } from '../src/utils/mongoShell.ts';
import {
  FILTER_OPS, escapeRegex, filterDocument, filterText, parsePath, pathLabel, sampledType, typedValue, type FilterCondition,
} from '../src/utils/mongoFilter.ts';
import type { FieldStats } from '../src/utils/documentTabs.ts';

const row = (path: string[], op: FilterCondition['op'], value = ''): FilterCondition => ({ path, op, value });
const noTypes = () => undefined;
const shell = (rows: FilterCondition[], types: (path: string[]) => string | undefined = noTypes) => {
  const result = filterDocument(rows, types);
  assert.equal(result.error, undefined);
  return shellText(result.value);
};

test('every operator builds its condition', () => {
  const cases: [FilterCondition['op'], string, string][] = [
    ['eq', 'a', '{ name: "a" }'],
    ['ne', 'a', '{ name: { $ne: "a" } }'],
    ['lt', '5', '{ name: { $lt: Int32(5) } }'],
    ['lte', '5', '{ name: { $lte: Int32(5) } }'],
    ['gt', '5', '{ name: { $gt: Int32(5) } }'],
    ['gte', '2.5', '{ name: { $gte: 2.5 } }'],
    ['in', 'a, 2 ,b', '{ name: { $in: ["a", Int32(2), "b"] } }'],
    ['nin', 'a', '{ name: { $nin: ["a"] } }'],
    ['contains', 'Ann', '{ name: { $regex: "Ann", $options: "i" } }'],
    ['startsWith', 'An', '{ name: { $regex: "^An" } }'],
    ['exists', '', '{ name: { $exists: true } }'],
    ['missing', '', '{ name: { $exists: false } }'],
    ['noValue', '', '{ name: { $in: [null] } }'],
    ['type', 'string', '{ name: { $type: "string" } }'],
  ];
  assert.deepEqual(cases.map(([op]) => op).sort(), FILTER_OPS.map(entry => entry.op).sort());
  for (const [op, value, expected] of cases) assert.equal(shell([row(['name'], op, value)]), expected, op);
});

test('values take the type the sampler found for the field', () => {
  const types: Record<string, string> = { _id: 'ObjectId', at: 'Date', code: 'String', big: 'Int64', price: 'Decimal128', on: 'Boolean', u: 'UUID' };
  const typeOf = (path: string[]) => types[path.join('.')];
  assert.ok(typedValue('65a1b2c3d4e5f60718293a4b', 'ObjectId') instanceof ObjectId);
  assert.equal(shell([row(['_id'], 'eq', '65a1b2c3d4e5f60718293a4b')], typeOf), '{ _id: ObjectId("65a1b2c3d4e5f60718293a4b") }');
  assert.equal(shell([row(['at'], 'gte', '2024-01-02')], typeOf), '{ at: { $gte: ISODate("2024-01-02T00:00:00.000Z") } }');
  assert.equal(shell([row(['at'], 'lt', '2024-01-02T03:04:05Z')], typeOf), '{ at: { $lt: ISODate("2024-01-02T03:04:05.000Z") } }');
  assert.equal(shell([row(['code'], 'eq', '123')], typeOf), '{ code: "123" }');
  assert.equal(shell([row(['big'], 'eq', '9007199254740993')], typeOf), '{ big: Long("9007199254740993") }');
  assert.ok(typedValue('1.50', 'Decimal128') instanceof Decimal128);
  assert.equal(shell([row(['on'], 'eq', 'true')], typeOf), '{ on: true }');
  assert.equal(shell([row(['u'], 'eq', '0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b')], typeOf), '{ u: UUID("0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b") }');
  // Text that does not fit the sampled type stays text.
  assert.equal(shell([row(['_id'], 'eq', 'not-an-id')], typeOf), '{ _id: "not-an-id" }');
  assert.equal(shell([row(['at'], 'eq', 'yesterday')], typeOf), '{ at: "yesterday" }');
});

test('fields the sampler has not seen get only strings and numbers', () => {
  assert.equal(shell([row(['x'], 'eq', '65a1b2c3d4e5f60718293a4b')]), '{ x: "65a1b2c3d4e5f60718293a4b" }');
  assert.equal(shell([row(['x'], 'eq', '2024-01-02')]), '{ x: "2024-01-02" }');
  assert.equal(shell([row(['x'], 'eq', 'true')]), '{ x: "true" }');
  assert.equal(shell([row(['x'], 'eq', '42')]), '{ x: Int32(42) }');
  assert.equal(shell([row(['x'], 'eq', '3000000000')]), '{ x: Long("3000000000") }');
  assert.equal(shell([row(['x'], 'eq', '1e3')]), '{ x: Double(1000) }');
  assert.ok(typedValue('9007199254740993', undefined) instanceof Long);
});

test('arrays are typed by their elements', () => {
  const stats: FieldStats[] = [{ path: ['tags'], present: 9, types: [['Array', 9]], items: [['ObjectId', 9]] }];
  assert.equal(sampledType(stats, ['tags']), 'ObjectId');
  assert.equal(sampledType(stats, ['other']), undefined);
  assert.equal(sampledType([{ path: ['n'], present: 9, types: [['Int32', 5], ['Double', 4]], items: [] }], ['n']), 'Int32');
});

test('contains and starts with match the text literally', () => {
  assert.equal(escapeRegex('a.b*(c)[d]{1}+?^$|\\'), 'a\\.b\\*\\(c\\)\\[d\\]\\{1\\}\\+\\?\\^\\$\\|\\\\');
  assert.equal(shell([row(['name'], 'contains', 'a.b')]), '{ name: { $regex: "a\\\\.b", $options: "i" } }');
  assert.equal(shell([row(['name'], 'startsWith', '(x')]), '{ name: { $regex: "^\\\\(x" } }');
});

test('rows are joined with AND, and a field used twice moves into $and', () => {
  assert.equal(shell([row(['a'], 'gt', '1'), row(['b'], 'eq', 'x')]), '{ a: { $gt: Int32(1) }, b: "x" }');
  assert.equal(shell([row(['a'], 'gt', '1'), row(['a'], 'lt', '9')]), '{ $and: [{ a: { $gt: Int32(1) } }, { a: { $lt: Int32(9) } }] }');
  assert.equal(shell([]), '{}');
});

test('dotted paths stay parts: a dot inside a field name is not a path', () => {
  assert.equal(shell([row(['address', 'city'], 'eq', 'Pune')]), '{ "address.city": "Pune" }');
  assert.equal(
    shell([row(['a.b'], 'eq', 'x')]),
    '{ $expr: { $eq: [{ $getField: { field: { $literal: "a.b" }, input: "$$CURRENT" } }, "x"] } }',
  );
  assert.equal(
    shell([row(['$price'], 'exists')]),
    '{ $expr: { $ne: [{ $type: { $getField: { field: { $literal: "$price" }, input: "$$CURRENT" } } }, "missing"] } }',
  );
  const nested = filterDocument([row(['meta', 'x.y'], 'gt', '1')], noTypes).value!;
  assert.equal(shellText(nested), '{ $expr: { $gt: [{ $getField: { field: { $literal: "x.y" }, input: { $getField: { field: { $literal: "meta" }, input: "$$CURRENT" } } } }, Int32(1)] } }');
  assert.match(shell([row(['a.b'], 'contains', 'x')]), /\$regexMatch/);
});

test('rows still being written are left out; a bad type is an error', () => {
  assert.equal(shell([row([], 'eq', 'x'), row(['a'], 'eq', ''), row(['b'], 'in', ' , ')]), '{}');
  assert.equal(shell([row(['a'], 'exists')]), '{ a: { $exists: true } }');
  assert.match(filterDocument([row(['a'], 'type', 'strng')], noTypes).error!, /type/);
});

test('the Filter box gets text that reads back as the same filter', () => {
  const doc = filterDocument([
    row(['_id'], 'eq', '65a1b2c3d4e5f60718293a4b'), row(['at'], 'gte', '2024-01-02'), row(['big'], 'eq', '9007199254740993'), row(['n'], 'lt', '2.5'),
  ], path => ({ _id: 'ObjectId', at: 'Date', big: 'Int64' } as Record<string, string>)[path[0]]).value!;
  const text = filterText(doc);
  assert.equal(text, shellText(doc));
  assert.match(text, /_id: ObjectId\("65a1b2c3d4e5f60718293a4b"\)/);
  assert.match(text, /big: Long\("9007199254740993"\)/);
  const back = parseQueryText(text, 'Filter');
  assert.equal(back.error, undefined);
  assert.equal(shellText(back.value), shellText(doc));
  assert.equal(filterText({}), '{}');
});

test('paths are written with dots, quoting a part that holds a dot', () => {
  const cases: [string[], string][] = [
    [['address', 'city'], 'address.city'], [['a.b'], '"a.b"'], [['meta', 'x.y'], 'meta."x.y"'], [['say "hi"'], '"say \\"hi\\""'], [['$price'], '$price'],
  ];
  for (const [path, label] of cases) {
    assert.equal(pathLabel(path), label);
    assert.deepEqual(parsePath(label), path);
  }
  assert.deepEqual(parsePath(''), []);
  assert.deepEqual(parsePath('  tags '), ['tags']);
  assert.deepEqual(parsePath('a."b'), ['a', '"b']);
});
