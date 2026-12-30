import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { USAGE_DATA_INTERVAL_SECONDS, USAGE_DATA_NEVER_SENT, USAGE_DATA_SENT, usageDataInterval, usageDataStatus } from '../src/utils/telemetryPreference.ts';

const read = (path: string) => readFileSync(new URL(`../${path}`, import.meta.url), 'utf8');
const telemetrySource = read('src-tauri/src/core/telemetry.rs');

// Preferences > Privacy tells people exactly what the app sends. These checks keep that text in step with the code.

test('the panel lists every field the app sends, and nothing else', () => {
  const payload = telemetrySource.match(/struct TelemetryPayload<'a> \{([^}]*)\}/);
  assert.ok(payload, 'TelemetryPayload not found');
  const fields = [...payload[1].matchAll(/^\s*(\w+):/gm)].map((match) => match[1]);
  assert.deepEqual(USAGE_DATA_SENT.map((item) => item.field).sort(), [...fields].sort());
});

test('the panel says how often, as the code does', () => {
  const seconds = Number(telemetrySource.match(/HEARTBEAT_INTERVAL: Duration = Duration::from_secs\((\d+)\)/)?.[1]);
  assert.equal(USAGE_DATA_INTERVAL_SECONDS, seconds);
  assert.equal(usageDataInterval(seconds), 'every three minutes');
});

test('it says what is never sent', () => {
  const text = USAGE_DATA_NEVER_SENT.join(' ');
  for (const word of ['database contents', 'queries', 'hostnames', 'passwords']) assert.match(text, new RegExp(word));
});

test('the switch shows the choice, and DO_NOT_TRACK turns it off and locks it', () => {
  assert.deepEqual(usageDataStatus({ enabled: true, doNotTrack: false }).switchOn, true);
  assert.deepEqual(usageDataStatus({ enabled: false, doNotTrack: false }).switchOn, false);
  const blocked = usageDataStatus({ enabled: true, doNotTrack: true });
  assert.equal(blocked.switchOn, false);
  assert.equal(blocked.switchDisabled, true);
  assert.match(blocked.note, /DO_NOT_TRACK/);
  assert.equal(usageDataStatus({ enabled: false, doNotTrack: false }).switchDisabled, false);
  assert.match(usageDataStatus({ enabled: false, doNotTrack: false }).note, /Nothing is sent/);
});

test('Preferences has a Privacy section that reads and saves the choice', () => {
  const dialog = read('src/components/preferences/PreferencesDialog.tsx');
  assert.match(dialog, /setSection\('privacy'\)/);
  assert.match(dialog, /<PrivacyPreferencesPanel \/>/);
  const panel = read('src/components/preferences/PrivacyPreferencesPanel.tsx');
  assert.match(panel, /invoke<TelemetryPreference>\('telemetry_preference'\)/);
  assert.match(panel, /invoke<TelemetryPreference>\('set_telemetry_enabled', \{ enabled/);
  const store = read('src/store/databaseStore.ts');
  assert.match(store, /preferencesSection: 'appearance' \| 'ai' \| 'privacy'/);
});

test('the app registers both commands', () => {
  const lib = read('src-tauri/src/lib.rs');
  const handlers = lib.slice(lib.indexOf('generate_handler!['));
  assert.match(handlers, /\btelemetry_preference,/);
  assert.match(handlers, /\bset_telemetry_enabled,/);
});
