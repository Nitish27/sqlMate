import { isFileConnection } from './connectionTypes';
import type { SavedConnection } from '../store/databaseStore';

export interface CredentialStatus {
  database: boolean;
  ssh: boolean;
}

export const sanitizeConnections = (connections: SavedConnection[]): SavedConnection[] =>
  connections.map((connection) => {
    const safe = { ...connection };
    delete (safe as SavedConnection & { ssh_password?: string }).ssh_password;
    delete (safe as SavedConnection & { password?: string }).password;
    return safe;
  });

export const needsCredentialPrompt = (
  connection: Pick<SavedConnection, 'type' | 'rememberCredentials' | 'ssh_enabled' | 'ssh_auth_method' | 'mongo'>,
  status: CredentialStatus | null,
): boolean => {
  if (isFileConnection(connection.type)) return false;
  // MongoDB without a password (None or X.509) has nothing to ask for, until it can use SSH.
  const mongoAuth = connection.mongo?.auth ?? 'none';
  if (connection.type === 'MongoDb' && mongoAuth !== 'password' && mongoAuth !== 'ldap' && !connection.ssh_enabled) return false;
  if (!connection.rememberCredentials || !status?.database) return true;
  return Boolean(connection.ssh_enabled && (connection.ssh_auth_method ?? 'password') === 'password' && !status.ssh);
};

/** What to ask for when signing in to the SSH server, or null when it needs nothing from the user. */
export const sshSecretLabel = (
  connection: Pick<SavedConnection, 'ssh_enabled' | 'ssh_auth_method'>,
): string | null => {
  if (!connection.ssh_enabled || connection.ssh_auth_method === 'agent') return null;
  return connection.ssh_auth_method === 'key' ? 'SSH key passphrase (only if the key has one)' : 'SSH password';
};

/** The SSH secret to send, or null to use the saved one. */
export const sshSecretToSend = (
  method: SavedConnection['ssh_auth_method'],
  typed: string | null | undefined,
  hasSaved: boolean,
): string | null => {
  if (method === 'agent') return null;
  // A key without a passphrase is normal, so an empty field is not a wrong secret.
  return typed === '' && (hasSaved || method === 'key') ? null : typed ?? null;
};

const PASSPHRASE_REQUIRED = 'SSH_KEY_PASSPHRASE_REQUIRED';

export const needsKeyPassphrase = (error: unknown): boolean => String(error).includes(PASSPHRASE_REQUIRED);

export const connectionErrorText = (error: unknown): string => String(error).replace(`${PASSPHRASE_REQUIRED}: `, '');
