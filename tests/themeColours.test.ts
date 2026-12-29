import assert from 'node:assert/strict';
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';

// Every component must read correctly in both the light and the dark theme. Colours come
// from the theme (bg-background, text-text-secondary, ...). Fixed hex colours, fixed greys
// and white text suit one theme only, and pale tints read only on a dark background unless
// a dark: variant keeps them for that theme.
const componentsIn = (folder: string): string[] => readdirSync(folder).flatMap(name => {
  const path = join(folder, name);
  return statSync(path).isDirectory() ? componentsIn(path) : path.endsWith('.tsx') ? [path] : [];
});
const themedComponents = componentsIn('src');

test('the theme check finds every component', () => {
  assert.ok(themedComponents.includes(join('src', 'components', 'ImportDialog.tsx')));
  assert.ok(themedComponents.includes(join('src', 'App.tsx')));
});

const oneThemeOnly = [
  { rule: 'fixed hex colour', pattern: /\b(?:[a-z-]+:)*(?:bg|text|border|ring|ring-offset|divide|outline)-\[#[0-9a-f]{3,8}\]/gi },
  { rule: 'fixed grey', pattern: /\b(?:[a-z-]+:)*(?:text|border|ring|ring-offset)-(?:gray|slate|zinc|neutral)-\d{2,3}\b/g },
  { rule: 'pale tint without a light-theme colour', pattern: /(?<![\w:-])(?:(?!dark:)[a-z-]+:)*text-(?:red|green|emerald|amber|yellow|orange|rose|purple|blue|sky)-[1-4]00\b/g },
  { rule: 'bright tint without a light-theme colour', pattern: /(?<![\w:-])(?:(?!dark:)[a-z-]+:)*text-(?:red|green|emerald|amber|yellow|orange|sky|lime|teal|cyan)-500\b/g },
  { rule: 'white ring', pattern: /\b(?:[a-z-]+:)*ring-white\b/g },
  // A faint white wash shows only on a dark surface; a stronger one on the accent fill is fine.
  { rule: 'faint white wash', pattern: /\b(?:[a-z-]+:)*(?:bg|border)-white\/(?:[1-9]|1[0-5])\b/g },
  // A faded near-black hue turns muddy on a light surface; a faded mid hue tints both themes.
  { rule: 'dark wash', pattern: /\b(?:[a-z-]+:)*(?:bg|border)-[a-z]+-(?:800|900|950)\/\d+\b/g },
];

for (const file of themedComponents) {
  test(`${file} takes its colours from the theme`, () => {
    const found: string[] = [];
    readFileSync(file, 'utf8').split('\n').forEach((line, index) => {
      for (const { rule, pattern } of oneThemeOnly) {
        for (const match of line.matchAll(pattern)) found.push(`line ${index + 1}: ${rule} ${match[0]}`);
      }
      // White text reads only on a solid fill: the accent, or a strong red or green button.
      if (/\btext-white\b/.test(line) && !/\bbg-(?:accent|(?:red|green)-[67]00)\b/.test(line)) found.push(`line ${index + 1}: white text off a solid fill`);
    });
    assert.deepEqual(found, []);
  });
}
