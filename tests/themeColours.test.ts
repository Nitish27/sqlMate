import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

// Components that must read correctly in both the light and the dark theme. Their colours
// come from the theme (bg-background, text-text-secondary, ...). Fixed hex colours, fixed
// greys and white text suit one theme only, and pale tints read only on a dark background
// unless a dark: variant keeps them for that theme.
const themedComponents = [
  'src/components/ConnectionModal.tsx',
  'src/components/SshHostVerification.tsx',
];

const oneThemeOnly = [
  { rule: 'fixed hex colour', pattern: /\b(?:[a-z-]+:)*(?:bg|text|border|ring|ring-offset|divide|outline)-\[#[0-9a-f]{3,8}\]/gi },
  { rule: 'fixed grey', pattern: /\b(?:[a-z-]+:)*(?:text|border|ring|ring-offset)-(?:gray|slate|zinc|neutral)-\d{2,3}\b/g },
  { rule: 'pale tint without a light-theme colour', pattern: /(?<![\w:-])(?:(?!dark:)[a-z-]+:)*text-(?:red|green|emerald|amber|yellow|orange|rose|purple|blue|sky)-[1-4]00\b/g },
  { rule: 'white ring', pattern: /\b(?:[a-z-]+:)*ring-white\b/g },
];

for (const file of themedComponents) {
  test(`${file} takes its colours from the theme`, () => {
    const found: string[] = [];
    readFileSync(file, 'utf8').split('\n').forEach((line, index) => {
      for (const { rule, pattern } of oneThemeOnly) {
        for (const match of line.matchAll(pattern)) found.push(`line ${index + 1}: ${rule} ${match[0]}`);
      }
      // White text reads only on the accent fill of a primary button.
      if (/\btext-white\b/.test(line) && !/\bbg-accent\b/.test(line)) found.push(`line ${index + 1}: white text off the accent fill`);
    });
    assert.deepEqual(found, []);
  });
}
