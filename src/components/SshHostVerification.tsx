import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ShieldCheck } from 'lucide-react';
import { describeHostKey, findFingerprint, hostKeyStep, type HostKeyCheck } from '../utils/sshHostTrust';

interface SshHostVerificationProps {
  host: string;
  port: number;
  /** The key the connection trusts: saved with it, or trusted in this form. */
  trustedKey: string;
  check: HostKeyCheck | null;
  checking: boolean;
  error: string;
  disabled: boolean;
  onCheck: () => void;
  onTrust: (key: string) => void;
}

function KeyText({ hostKey }: { hostKey: string }) {
  const { type, fingerprint } = describeHostKey(hostKey);
  return <code className="break-all text-text-primary">{type ? `${type} ${fingerprint}` : fingerprint}</code>;
}

export function SshHostVerification({
  host, port, trustedKey, check, checking, error, disabled, onCheck, onTrust,
}: SshHostVerificationProps) {
  const [expected, setExpected] = useState('');
  const [comparing, setComparing] = useState(false);
  const [compareError, setCompareError] = useState('');
  const canCheck = Boolean(host.trim() && Number.isInteger(port) && port > 0 && port <= 65535);
  const step = check ? hostKeyStep(check.trust) : null;

  const trust = (key: string) => {
    setExpected('');
    setCompareError('');
    onTrust(key);
  };

  const compare = async () => {
    const fingerprint = findFingerprint(expected);
    setCompareError('');
    if (!fingerprint) {
      setCompareError('Paste a fingerprint that starts with SHA256:.');
      return;
    }
    if (check && describeHostKey(check.key).fingerprint === fingerprint) {
      trust(check.key);
      return;
    }
    // The administrator may have sent the fingerprint of another of the server's keys.
    setComparing(true);
    try {
      const key = await invoke<string | null>('find_ssh_host_key', { host, port, fingerprint });
      if (key) trust(key);
      else setCompareError('No key on this server has this fingerprint. Do not connect until your administrator confirms the server.');
    } catch (err) {
      setCompareError(String(err));
    } finally {
      setComparing(false);
    }
  };

  return (
    <section id="ssh-host-verification" aria-label="SSH host verification" className="space-y-2 rounded border border-border bg-sidebar p-3 text-xs">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="flex items-center gap-1.5 font-medium text-text-primary">
          <ShieldCheck size={13} aria-hidden="true" /> SSH host verification
        </span>
        <button
          type="button"
          disabled={disabled || checking || comparing || !canCheck}
          onClick={onCheck}
          className="rounded border border-border-strong px-2.5 py-1 text-text-primary hover:bg-hover disabled:opacity-50"
        >
          {checking ? 'Checking...' : 'Check server key'}
        </button>
      </div>
      <div aria-live="polite" className="space-y-1 text-text-secondary">
        {!check && !trustedKey && (
          <p>SqlMate checks the server's key before it sends SSH credentials. A key already in ~/.ssh/known_hosts is trusted without asking.</p>
        )}
        {!check && trustedKey && <p>Trusted key: <KeyText hostKey={trustedKey} /></p>}
        {check?.trust === 'known_hosts' && (
          <p className="text-success-text">Trusted from ~/.ssh/known_hosts: <KeyText hostKey={check.key} /></p>
        )}
        {check?.trust === 'saved' && (
          <p className="text-success-text">The server's key matches the trusted key: <KeyText hostKey={check.key} /></p>
        )}
        {step === 'confirm' && check && (
          <>
            <p>Server key: <KeyText hostKey={check.key} /></p>
            <p>This server is not in ~/.ssh/known_hosts. Trust its key only if you expected to reach this server. If your administrator gave you a fingerprint, compare it below instead.</p>
          </>
        )}
        {step === 'changed' && check && (
          <>
            <p>Server key: <KeyText hostKey={check.key} /></p>
            <p className="text-danger-text">
              {check.trust === 'saved_changed'
                ? 'The server key changed since this connection was saved.'
                : '~/.ssh/known_hosts has a different key for this server.'}
              {' '}The server may have been reinstalled, or someone may be intercepting the connection. Connections are blocked until your administrator confirms the new key.
            </p>
          </>
        )}
        {error && <p className="text-danger-text">{error}</p>}
      </div>
      {step === 'confirm' && check && (
        <button
          type="button"
          disabled={disabled || comparing}
          onClick={() => trust(check.key)}
          className="rounded border border-blue-500/60 bg-blue-500/10 px-2.5 py-1 text-blue-700 dark:text-blue-300 hover:bg-blue-500/20 disabled:opacity-50"
        >
          Trust this key
        </button>
      )}
      {(step === 'confirm' || step === 'changed') && (
        <div className="space-y-2">
          <label htmlFor="ssh-expected-fingerprint" className="block text-text-primary">
            {step === 'changed' ? 'Fingerprint from your administrator' : 'Fingerprint from your administrator (optional)'}
          </label>
          <div className="flex gap-2">
            <input
              id="ssh-expected-fingerprint"
              className="min-w-0 flex-1 rounded border border-border-strong bg-background px-2 py-1.5 font-mono text-text-primary"
              placeholder="SHA256:..."
              autoComplete="off"
              autoCapitalize="none"
              spellCheck={false}
              value={expected}
              onChange={(event) => { setExpected(event.target.value); setCompareError(''); }}
            />
            <button
              type="button"
              disabled={disabled || comparing || !expected.trim()}
              onClick={() => void compare()}
              className="rounded border border-border-strong px-2.5 py-1 text-text-primary hover:bg-hover disabled:opacity-50"
            >
              {comparing ? 'Comparing...' : 'Compare'}
            </button>
          </div>
          {compareError && <p className="text-danger-text">{compareError}</p>}
        </div>
      )}
      {(step === 'confirm' || step === 'changed') && (
        <p className="text-text-muted">The key is saved with the connection after a successful connection.</p>
      )}
    </section>
  );
}
