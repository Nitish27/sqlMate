import { isFileConnection, isSqlConnection, type ConnectionType } from './connectionTypes';

export type SafetyMode = 'Silent' | 'Alert' | 'Safe';

export const safetyModeLabel: Record<SafetyMode, string> = {
  Safe: 'Read-only',
  Alert: 'Confirm queries & writes',
  Silent: 'No confirmation',
};

type ConnectionIdentityInput = {
  name?: string;
  type: ConnectionType;
  environment?: string;
  host?: string;
  port?: number;
  database?: string;
  mongo?: { srv?: boolean } | null;
};

export function connectionIdentity(connection: ConnectionIdentityInput) {
  const environment = connection.environment?.trim().toUpperCase() || 'UNTAGGED';
  const database = connection.type === 'Redis'
    ? `db${connection.database?.trim() || '0'}`
    : connection.database?.trim() || 'No database selected';
  const host = connection.host?.trim() || 'No host';
  const target = isFileConnection(connection.type)
    ? database
    : connection.type === 'MongoDb'
      ? mongoTarget(connection, host)
      : `${database} @ ${host}${connection.port ? `:${connection.port}` : ''}`;
  const description = `${connection.name?.trim() || 'New connection'} | ${environment} tag | ${target}`;
  return { environment, target, description };
}

/** SRV names and host lists carry their own ports; a default database is optional. */
function mongoTarget(connection: ConnectionIdentityInput, host: string) {
  const ownPorts = connection.mongo?.srv || host.includes(',') || /:\d+$/.test(host);
  const where = ownPorts || !connection.port ? host : `${host}:${connection.port}`;
  return `${connection.database?.trim() || 'MongoDB'} @ ${where}`;
}

export function safetyModeDescription(mode: SafetyMode, type?: ConnectionType): string {
  if (!isSqlConnection(type)) {
    switch (mode) {
      case 'Safe': return 'Only commands that read run. Changes are blocked.';
      case 'Alert': return 'Reads run at once. Confirm every change before it runs.';
      case 'Silent': return 'Commands and changes run without confirmation.';
    }
  }
  switch (mode) {
    case 'Safe': return 'Only read-only SELECT queries run. Data changes are blocked.';
    case 'Alert': return 'Confirm every SQL query and data change before it runs.';
    case 'Silent': return 'SQL queries and data changes run without confirmation.';
  }
}

export function requiresProtectionDowngradeConfirmation(current: SafetyMode, next: SafetyMode): boolean {
  const rank: Record<SafetyMode, number> = { Silent: 0, Alert: 1, Safe: 2 };
  return rank[next] < rank[current];
}
