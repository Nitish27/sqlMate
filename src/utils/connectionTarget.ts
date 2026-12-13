import type { SavedConnection } from '../store/databaseStore';
import { defaultConnectionPort, isFileConnection } from './connectionTypes';

const networkFields = ['host', 'username', 'ssh_enabled'] as const;

const sshFields = ['ssh_host', 'ssh_port', 'ssh_username', 'ssh_auth_method', 'ssh_private_key_path'] as const;

const effectivePort = (connection: SavedConnection) => connection.port || defaultConnectionPort(connection.type);

export const connectionTargetChanged = (previous: SavedConnection, next: SavedConnection): boolean =>
  previous.type !== next.type
  || (previous.database ?? null) !== (next.database ?? null)
  || (!isFileConnection(previous.type) && networkFields.some(field => (previous[field] ?? null) !== (next[field] ?? null)))
  || (!isFileConnection(previous.type) && effectivePort(previous) !== effectivePort(next))
  || (Boolean(next.ssh_enabled) && sshFields.some(field => (previous[field] ?? null) !== (next[field] ?? null)));

export const connectionTargetFingerprint = (connection: SavedConnection): string => JSON.stringify(
  isFileConnection(connection.type)
    ? { type: connection.type, database: connection.database ?? null }
    : {
      type: connection.type,
      host: connection.host ?? null,
      port: effectivePort(connection),
      username: connection.username ?? null,
      database: connection.database ?? null,
      ssh: connection.ssh_enabled ? sshFields.map(field => connection[field] ?? null) : null,
    }
);
