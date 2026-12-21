/** How the backend judged the key an SSH server showed (`HostTrust` in ssh_tunnel.rs). */
export type HostTrust = 'saved' | 'saved_changed' | 'known_hosts' | 'known_hosts_changed' | 'unknown';

export interface HostKeyCheck {
  /** `<key type> SHA256:<hash>`, as it is saved with the connection. */
  key: string;
  trust: HostTrust;
}

const KEY_TYPE_NAMES: Record<string, string> = {
  'ssh-ed25519': 'ED25519',
  'ecdsa-sha2-nistp256': 'ECDSA',
  'ecdsa-sha2-nistp384': 'ECDSA',
  'ecdsa-sha2-nistp521': 'ECDSA',
  'ssh-rsa': 'RSA',
};

/** A key as `ssh-keygen -l` shows it. Keys saved before 0.23.0 are a fingerprint alone, with no type. */
export function describeHostKey(key: string): { type: string | null; fingerprint: string } {
  const [first = '', ...rest] = key.trim().split(/\s+/);
  if (rest.length === 0) return { type: null, fingerprint: first };
  return { type: KEY_TYPE_NAMES[first] ?? first, fingerprint: rest.join(' ') };
}

/** The SHA256 fingerprint in pasted text, such as `ED25519 key fingerprint is SHA256:....` */
export function findFingerprint(text: string): string | null {
  // 32 bytes in unpadded base64.
  return /SHA256:[A-Za-z0-9+/]{43}/.exec(text)?.[0] ?? null;
}

/** Trusted without asking, one click for a server never seen, or blocked until confirmed. */
export function hostKeyStep(trust: HostTrust): 'trusted' | 'confirm' | 'changed' {
  if (trust === 'saved' || trust === 'known_hosts') return 'trusted';
  return trust === 'unknown' ? 'confirm' : 'changed';
}
