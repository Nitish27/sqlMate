import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { applyThemeToWindow, windowThemeFor } from '../src/utils/windowTheme.ts';

// The title bar is drawn by macOS, not by the page. Unless the app sets the window's theme,
// it follows the Mac's appearance, so a Mac in Dark mode showed a dark title bar above the
// app's Light theme.

test('Light and Dark set the title bar; System lets it follow the Mac', () => {
  assert.equal(windowThemeFor('light'), 'light');
  assert.equal(windowThemeFor('dark'), 'dark');
  assert.equal(windowThemeFor('system'), null);
});

test('the window theme is set from the preference', async () => {
  const calls: Array<'light' | 'dark' | null> = [];
  const setTheme = async (theme: 'light' | 'dark' | null) => { calls.push(theme); };
  await applyThemeToWindow('light', setTheme);
  await applyThemeToWindow('dark', setTheme);
  await applyThemeToWindow('system', setTheme);
  assert.deepEqual(calls, ['light', 'dark', null]);
});

test('a refused window call leaves the theme working', async () => {
  await assert.doesNotReject(applyThemeToWindow('dark', async () => { throw new Error('not allowed'); }));
});

test('outside the desktop app there is no window to set', async () => {
  await assert.doesNotReject(applyThemeToWindow('light'));
});

test('the main window is allowed to set its theme', () => {
  const capability = JSON.parse(readFileSync(new URL('../src-tauri/capabilities/default.json', import.meta.url), 'utf8'));
  assert.ok(capability.permissions.includes('core:window:allow-set-theme'));
});
