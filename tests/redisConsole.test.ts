import assert from 'node:assert/strict';
import test from 'node:test';
import { commandLines } from '../src/utils/redisConsole.ts';

const text = '# warm the cache\nSET a 1\n\n  GET a  \n# done\nINCR n';

test('the current line runs on its own', () => {
  assert.deepEqual(commandLines(text, 'current', 2), [{ line: 2, text: 'SET a 1' }]);
  assert.deepEqual(commandLines(text, 'current', 4), [{ line: 4, text: 'GET a' }]);
  assert.deepEqual(commandLines(text, 'current', 6), [{ line: 6, text: 'INCR n' }]);
});

test('a cursor on a comment or a blank line runs nothing', () => {
  assert.deepEqual(commandLines(text, 'current', 1), []);
  assert.deepEqual(commandLines(text, 'current', 3), []);
  assert.deepEqual(commandLines(text, 'current', 5), []);
  assert.deepEqual(commandLines('', 'current', 1), []);
  assert.deepEqual(commandLines(text, 'current', 99), []);
});

test('all runs every command in order and skips blanks and comments', () => {
  assert.deepEqual(commandLines(text, 'all', 1), [
    { line: 2, text: 'SET a 1' },
    { line: 4, text: 'GET a' },
    { line: 6, text: 'INCR n' },
  ]);
  assert.deepEqual(commandLines('PING\r\nECHO hi\r\n', 'all', 1), [{ line: 1, text: 'PING' }, { line: 2, text: 'ECHO hi' }]);
});

test('a selection runs the selected text, line by line', () => {
  // From the start of line 2 to the end of line 4.
  assert.deepEqual(commandLines(text, 'selection', 4, { startLine: 2, startColumn: 1, endLine: 4, endColumn: 10 }), [
    { line: 2, text: 'SET a 1' },
    { line: 4, text: 'GET a' },
  ]);
  // Whole lines selected down to the start of the next line leave that line out.
  assert.deepEqual(commandLines(text, 'selection', 6, { startLine: 1, startColumn: 1, endLine: 6, endColumn: 1 }), [
    { line: 2, text: 'SET a 1' },
    { line: 4, text: 'GET a' },
  ]);
  // Part of one line.
  assert.deepEqual(commandLines('SET a 1 GET b', 'selection', 1, { startLine: 1, startColumn: 9, endLine: 1, endColumn: 14 }), [
    { line: 1, text: 'GET b' },
  ]);
  // An empty selection is the current line.
  assert.deepEqual(commandLines(text, 'selection', 2, { startLine: 2, startColumn: 3, endLine: 2, endColumn: 3 }), [
    { line: 2, text: 'SET a 1' },
  ]);
});
