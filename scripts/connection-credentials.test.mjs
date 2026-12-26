import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/connectionCredentials.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { sanitizeConnections, needsCredentialPrompt, sshSecretLabel, sshSecretToSend, needsKeyPassphrase, connectionErrorText, passwordPlaceholder } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

test('saved connection metadata never contains legacy SSH passwords', () => {
  const [connection] = sanitizeConnections([{ id: 'one', name: 'db', type: 'MySql', ssh_password: 'secret' }]);
  assert.equal(connection.ssh_password, undefined);
});

test('saving connection metadata preserves the trusted SSH host fingerprint', () => {
  const fingerprint = 'SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
  const [connection] = sanitizeConnections([{ id: 'one', type: 'MySql', ssh_host_fingerprint: fingerprint, ssh_password: 'secret' }]);
  assert.equal(connection.ssh_host_fingerprint, fingerprint);
  assert.equal(connection.ssh_password, undefined);
});

test('remembered connections skip the prompt only when every required secret exists', () => {
  const connection = { id: 'one', type: 'MySql', rememberCredentials: true, ssh_enabled: true, ssh_auth_method: 'password' };
  assert.equal(needsCredentialPrompt(connection, { database: true, ssh: true }), false);
  assert.equal(needsCredentialPrompt(connection, { database: true, ssh: false }), true);
  assert.equal(needsCredentialPrompt(connection, { database: false, ssh: true }), true);
});

test('unremembered connections still request credentials', () => {
  assert.equal(needsCredentialPrompt({ type: 'Postgres' }, { database: true, ssh: true }), true);
  assert.equal(needsCredentialPrompt({ type: 'Sqlite' }, null), false);
  assert.equal(needsCredentialPrompt({ type: 'DuckDb' }, null), false);
});

test('MongoDB asks for a password only when it signs in with one', () => {
  for (const auth of ['none', 'x509']) {
    assert.equal(needsCredentialPrompt({ type: 'MongoDb', mongo: { auth } }, null), false, auth);
  }
  for (const auth of ['password', 'ldap']) {
    assert.equal(needsCredentialPrompt({ type: 'MongoDb', mongo: { auth } }, null), true, auth);
  }
  assert.equal(needsCredentialPrompt({ type: 'MongoDb' }, null), false);
});

test('editing says what an empty Password box means, since the saved password is never filled in', () => {
  assert.equal(passwordPlaceholder({ editing: false, remembered: false, optional: false }), undefined, 'a new connection has no hint');
  assert.equal(passwordPlaceholder({ editing: true, remembered: true, optional: false }), 'Saved in keychain. Leave empty to keep it.');
  assert.equal(passwordPlaceholder({ editing: true, remembered: false, optional: false }), 'Not saved. Enter it to test or reconnect.');
  assert.equal(passwordPlaceholder({ editing: true, remembered: false, optional: true }), 'Not saved. Enter it if the server needs one.');
});

test('only SSH sign-ins that need a secret ask for one', () => {
  assert.equal(sshSecretLabel({ ssh_enabled: false, ssh_auth_method: 'password' }), null);
  assert.equal(sshSecretLabel({ ssh_enabled: true, ssh_auth_method: 'agent' }), null);
  assert.equal(sshSecretLabel({ ssh_enabled: true }), 'SSH password');
  assert.match(sshSecretLabel({ ssh_enabled: true, ssh_auth_method: 'key' }), /passphrase/);
  const remembered = { type: 'MySql', rememberCredentials: true, ssh_enabled: true };
  for (const ssh_auth_method of ['key', 'agent']) {
    assert.equal(needsCredentialPrompt({ ...remembered, ssh_auth_method }, { database: true, ssh: false }), false);
  }
});

test('an empty SSH field keeps the saved secret and never becomes a wrong passphrase', () => {
  assert.equal(sshSecretToSend('password', '', true), null);
  assert.equal(sshSecretToSend('password', '', false), '');
  assert.equal(sshSecretToSend('key', '', false), null);
  assert.equal(sshSecretToSend('key', 'secret', true), 'secret');
  assert.equal(sshSecretToSend('agent', 'secret', false), null);
  assert.equal(sshSecretToSend('password', undefined, true), null);
});

test('a missing key passphrase is recognised and shown without its code', () => {
  const error = 'SSH_KEY_PASSPHRASE_REQUIRED: This SSH key is protected. Enter its passphrase.';
  assert.equal(needsKeyPassphrase(error), true);
  assert.equal(needsKeyPassphrase('timeout'), false);
  assert.equal(connectionErrorText(error), 'This SSH key is protected. Enter its passphrase.');
});
