import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

// Labels are written in sentence case ("Lower bound", "Rows per side"). Tailwind's
// `capitalize` turns every word's first letter upper case, so a label styled with it
// reads "Lower Bound" next to its sentence-case neighbours. Write the label as it should read.
const componentsIn = (folder: string): string[] => readdirSync(folder).flatMap(name => {
  const path = join(folder, name);
  return statSync(path).isDirectory() ? componentsIn(path) : path.endsWith('.tsx') ? [path] : [];
});

test('no component title-cases its text with capitalize', () => {
  const titleCased = componentsIn('src').flatMap(path => readFileSync(path, 'utf8').split('\n')
    .flatMap((line, index) => /(?<![\w:-])(?:[a-z-]+:)*capitalize(?![\w-])/.test(line) ? [`${path}:${index + 1}`] : []));
  assert.deepEqual(titleCased, []);
});
