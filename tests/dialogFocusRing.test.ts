import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

// Radix moves focus onto the dialog box itself when the control that had focus goes away, or
// when the box holds nothing focusable. WebKit then draws its blue focus ring around the whole
// box, so every dialog box turns its own outline off. The controls inside keep their rings.
const componentsIn = (folder: string): string[] => readdirSync(folder).flatMap(name => {
  const path = join(folder, name);
  return statSync(path).isDirectory() ? componentsIn(path) : path.endsWith('.tsx') ? [path] : [];
});

/** The opening tag that starts at `start`, up to the `>` outside any braces or quotes. */
const openingTag = (source: string, start: number): string => {
  let depth = 0;
  let quote: string | null = null;
  for (let i = start; i < source.length; i += 1) {
    const character = source[i];
    if (quote) {
      if (character === quote && source[i - 1] !== '\\') quote = null;
    } else if (character === '"' || character === "'" || character === '`') {
      quote = character;
    } else if (character === '{') {
      depth += 1;
    } else if (character === '}') {
      depth -= 1;
    } else if (character === '>' && depth === 0) {
      return source.slice(start, i + 1);
    }
  }
  return source.slice(start);
};

const dialogBoxes = componentsIn('src').flatMap(path => {
  const source = readFileSync(path, 'utf8');
  return [...source.matchAll(/<(?:Alert)?Dialog\.Content\b/g)].map(match => ({
    where: `${path}:${source.slice(0, match.index).split('\n').length}`,
    tag: openingTag(source, match.index ?? 0),
  }));
});

test('the check finds every dialog box and reads its whole opening tag', () => {
  const files = dialogBoxes.map(box => box.where.split(':')[0]);
  assert.ok(files.includes(join('src', 'components', 'SchemaCompareDialog.tsx')));
  assert.ok(files.includes(join('src', 'components', 'DocumentExportDialog.tsx')));
  // Some boxes list their handlers before className; the whole tag must still be read.
  assert.deepEqual(dialogBoxes.filter(box => !box.tag.includes('className=')).map(box => box.where), []);
});

test('no dialog box draws a focus ring around itself', () => {
  const ringed = dialogBoxes
    .filter(box => !/(?:^|[\s"'`])focus:outline-none(?=[\s"'`]|$)/.test(box.tag))
    .map(box => box.where);
  assert.deepEqual(ringed, []);
});
