import assert from 'node:assert/strict';
import test from 'node:test';
import { describeHostKey, findFingerprint, hostKeyStep } from '../src/utils/sshHostTrust.ts';

const FINGERPRINT = 'SHA256:GvFL3Xk0ZndfJOKvDIuTAPxsB8Ozgu1K+udpmci9xbU';

test('a key shows its type the way ssh-keygen names it', () => {
  assert.deepEqual(describeHostKey(`ssh-ed25519 ${FINGERPRINT}`), { type: 'ED25519', fingerprint: FINGERPRINT });
  assert.deepEqual(describeHostKey(`ecdsa-sha2-nistp384 ${FINGERPRINT}`), { type: 'ECDSA', fingerprint: FINGERPRINT });
  assert.deepEqual(describeHostKey(`ssh-rsa ${FINGERPRINT}`), { type: 'RSA', fingerprint: FINGERPRINT });
  // Saved by versions before 0.23.1: the fingerprint alone.
  assert.deepEqual(describeHostKey(` ${FINGERPRINT} `), { type: null, fingerprint: FINGERPRINT });
});

test('a fingerprint is found in whatever was pasted around it', () => {
  assert.equal(findFingerprint(FINGERPRINT), FINGERPRINT);
  assert.equal(findFingerprint(`ED25519 key fingerprint is ${FINGERPRINT}.`), FINGERPRINT);
  assert.equal(findFingerprint(`256 ${FINGERPRINT} root@server (ED25519)`), FINGERPRINT);
  assert.equal(findFingerprint('SHA256:short'), null);
  assert.equal(findFingerprint('MD5:12:34'), null);
});

test('only a saved or known_hosts key is trusted without asking', () => {
  assert.equal(hostKeyStep('saved'), 'trusted');
  assert.equal(hostKeyStep('known_hosts'), 'trusted');
  assert.equal(hostKeyStep('unknown'), 'confirm');
  assert.equal(hostKeyStep('saved_changed'), 'changed');
  assert.equal(hostKeyStep('known_hosts_changed'), 'changed');
});
