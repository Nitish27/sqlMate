import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import { test } from 'node:test';

const { app } = JSON.parse(await readFile('src-tauri/tauri.conf.json', 'utf8'));

test('the window can only run code that ships with the app', () => {
  const csp = app.security.csp;
  assert.ok(csp, 'a content security policy is set');
  assert.equal(csp['default-src'], "'self'");
  assert.equal(csp['script-src'], "'self'");
  assert.equal(csp['object-src'], "'none'");
  for (const [directive, sources] of Object.entries(csp)) {
    assert.doesNotMatch(sources, /https:|\*|unsafe-eval/, directive);
    // Only Tauri's own command channel uses http, and it never leaves the computer.
    assert.doesNotMatch(sources.replace('http://ipc.localhost', ''), /http:/, directive);
  }
  assert.equal(app.withGlobalTauri, false);
});

test('every editor uses the bundled Monaco instead of the default CDN', async () => {
  const files = (await readdir('src', { recursive: true })).filter(file => /\.tsx?$/.test(file));
  const direct = [];
  for (const file of files) {
    if (/^import (?!type).*from '@monaco-editor\/react'/m.test(await readFile(`src/${file}`, 'utf8'))) direct.push(file);
  }
  assert.deepEqual(direct, ['components/bundledMonaco.ts']);
});
