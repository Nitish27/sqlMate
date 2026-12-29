import assert from 'node:assert/strict';
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import test from 'node:test';
import postcss from 'postcss';
import tailwindcss from 'tailwindcss';
import config, { themeColour } from '../tailwind.config.js';

// The theme's colours are CSS variables. Tailwind can't fade a variable by itself, and it
// dropped classes such as bg-accent/20 without a word: selected rows lost their tint, and
// focus outlines fell back to the text colour.

test('a solid theme colour stays the plain variable', () => {
  const accent = themeColour('--color-accent');
  assert.equal(accent({}), 'var(--color-accent)');
  assert.equal(accent({ opacityValue: 'var(--tw-bg-opacity)' }), 'var(--color-accent)');
});

test('a faded theme colour mixes the variable with transparent', () => {
  assert.equal(
    themeColour('--color-accent')({ opacityValue: '0.2' }),
    'color-mix(in srgb, var(--color-accent) calc(0.2 * 100%), transparent)',
  );
});

test("the app's faded classes reach the stylesheet, and solid ones stay plain", async () => {
  const content = [{ raw: 'bg-accent bg-accent/20 outline-accent/60 border-accent/30 hover:bg-accent/90 text-text-muted/50 bg-surface/50' }];
  const { css } = await postcss([tailwindcss({ ...config, content, corePlugins: { preflight: false } })])
    .process('@tailwind utilities;', { from: undefined });
  for (const selector of ['.bg-accent\\/20', '.outline-accent\\/60', '.border-accent\\/30', '.hover\\:bg-accent\\/90:hover', '.text-text-muted\\/50', '.bg-surface\\/50']) {
    assert.ok(css.includes(selector), `${selector} is missing`);
  }
  const solid = css.match(/\.bg-accent \{[^}]*\}/)?.[0] ?? '';
  assert.match(solid, /background-color: var\(--color-accent\)/);
  assert.doesNotMatch(solid, /color-mix/, 'a solid colour must not need color-mix');
});

// Tailwind also drops a colour the theme doesn't define, such as bg-accent-hover, without a word.
test('every theme colour class in the app reaches the stylesheet', async () => {
  const families = [...new Set(Object.keys(config.theme.extend.colors).map(name => name.split('-')[0]))].join('|');
  const themeClass = new RegExp(`(?<![\\w-])(?:[a-z-]+:)*(?:bg|text|border|ring|ring-offset|divide|outline|fill|stroke|shadow)-(?:${families})(?:-[a-z]+)*(?:/\\d+)?(?![\\w-])`, 'g');
  const used = new Set((readdirSync('src', { recursive: true }) as string[])
    .filter(name => /\.tsx?$/.test(name))
    .flatMap(name => readFileSync(join('src', name), 'utf8').match(themeClass) ?? []));
  assert.ok(used.has('bg-accent') && used.has('hover:bg-accent/90'), 'the scan must find the app\'s classes');

  const content = [{ raw: [...used].join(' ') }];
  const { root } = await postcss([tailwindcss({ ...config, content, corePlugins: { preflight: false } })])
    .process('@tailwind utilities;', { from: undefined });
  const compiled = new Set<string>();
  root.walkRules(rule => {
    for (const [, name] of rule.selector.matchAll(/\.((?:\\.|[\w-])+)/g)) compiled.add(name.replace(/\\/g, ''));
  });
  assert.deepEqual([...used].filter(name => !compiled.has(name)), []);
});
