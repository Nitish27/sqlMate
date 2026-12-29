import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/cellValueInspector.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { formatCellValue, parseJsonCellValue, searchJsonPaths, jsonChildPath, jsonTreeEntries, jsonSearchSummary } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

test('formats null, scalar, and structured cell values without losing data', () => {
  assert.equal(formatCellValue(null), 'NULL');
  assert.equal(formatCellValue(false), 'false');
  assert.equal(formatCellValue(12n), '12');
  assert.equal(formatCellValue({ enabled: true }), '{\n  "enabled": true\n}');
});

test('only reasonably sized JSON objects and arrays use the tree', () => {
  assert.deepEqual(parseJsonCellValue('{"users":[{"id":1}]}'), { users: [{ id: 1 }] });
  assert.deepEqual(parseJsonCellValue([1, 2]), [1, 2]);
  assert.equal(parseJsonCellValue('hello'), null);
  assert.equal(parseJsonCellValue('null'), null);
  assert.equal(parseJsonCellValue('{broken'), null);
  assert.equal(parseJsonCellValue('{"x":1}' + ' '.repeat(600_000)), null);
  assert.equal(parseJsonCellValue(`${'{"x":'.repeat(70)}0${'}'.repeat(70)}`), null);
});

test('JSON search keeps matching ancestors and handles keys with slashes', () => {
  const value = { users: [{ 'display/name': 'Ada' }, { 'display/name': 'Lin' }] };
  const first = jsonChildPath(jsonChildPath(jsonChildPath('', 'users'), '0'), 'display/name');
  const result = searchJsonPaths(value, 'ada');
  assert.equal(result.count, 1);
  assert.equal(result.paths.has(''), true);
  assert.equal(result.paths.has(jsonChildPath('', 'users')), true);
  assert.equal(result.paths.has(first), true);
  assert.equal(result.paths.has(jsonChildPath(jsonChildPath(jsonChildPath('', 'users'), '1'), 'display/name')), false);
  assert.equal(searchJsonPaths(value, 'missing').count, 0);
});

test('a match lists everything inside it, and the way to a match lists only that way', () => {
  const checklist = {
    brakes: 'ok',
    squeak: { fixed: false, heard_on: 'wet roads only', suspects: ['bottom bracket', 'seatpost'] },
    tyre_psi: { rear: 41, front: 38 },
  };
  const squeakPath = jsonChildPath('', 'squeak');
  const search = searchJsonPaths(checklist, 'squeak');
  assert.deepEqual([...search.hits], [squeakPath]);

  const root = jsonTreeEntries(checklist, '', search, 100);
  assert.deepEqual(root.entries.map(([key]) => key), ['squeak']);
  assert.equal(root.filtered, true);

  const squeak = jsonTreeEntries(checklist.squeak, squeakPath, search, 100);
  assert.deepEqual(squeak.entries.map(([key]) => key), ['fixed', 'heard_on', 'suspects']);
  assert.equal(squeak.filtered, false);

  const browsing = jsonTreeEntries(checklist, '', null, 2);
  assert.deepEqual(browsing.entries.map(([key]) => key), ['brakes', 'squeak']);
  assert.equal(browsing.filtered, false);
});

test('the search line counts matches in words, one or many', () => {
  assert.equal(jsonSearchSummary({ count: 0, capped: false }), 'No matches');
  assert.equal(jsonSearchSummary({ count: 1, capped: false }), '1 matching key or value');
  assert.equal(jsonSearchSummary({ count: 3, capped: false }), '3 matching keys or values');
  assert.equal(jsonSearchSummary({ count: 200, capped: true }), '200+ matching keys or values');
});
