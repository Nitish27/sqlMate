import type { SavedConnection } from '../store/databaseStore';

export const MAX_BULK_CONNECTIONS = 100;
const MAX_INPUT_LENGTH = 128_000;
const tlsModes = ['disable', 'prefer', 'require', 'verify-ca', 'verify-full'] as const;

export interface BulkConnectionProfile {
  type: 'Postgres' | 'MySql';
  host: string;
  port: number;
  username: string;
  database?: string;
  ssl_mode: typeof tlsModes[number];
}

type RowResult =
  | { status: 'ready' | 'existing' | 'duplicate'; profile: BulkConnectionProfile }
  | { status: 'invalid' | 'unsupported'; reason: string };

export type BulkConnectionRow = RowResult & { line: number };

export const BULK_TLS_LABELS: Record<BulkConnectionProfile['ssl_mode'], string> = {
  disable: 'Off',
  prefer: 'Preferred (can fall back)',
  require: 'Required',
  'verify-ca': 'Verify CA',
  'verify-full': 'Verify server identity',
};

const defaultPort = (type: SavedConnection['type']) => type === 'Postgres' ? 5432 : 3306;
const normalizeHost = (host: string) => host.replace(/^\[(.*)\]$/, '$1').toLowerCase();
const targetKey = (connection: Pick<SavedConnection, 'type' | 'host' | 'port' | 'username' | 'database'>) => JSON.stringify([
  connection.type, normalizeHost(connection.host || 'localhost'), connection.port || defaultPort(connection.type),
  connection.username || (connection.type === 'Postgres' ? 'postgres' : 'root'),
  connection.database || (connection.type === 'Postgres' ? 'postgres' : ''),
]);

const savedBulkConnectionTargets = (connections: SavedConnection[]) => new Set(
  connections.filter(connection => !connection.ssh_enabled && (connection.type === 'Postgres' || connection.type === 'MySql')).map(targetKey),
);

export function newBulkConnectionProfiles(profiles: BulkConnectionProfile[], saved: SavedConnection[]) {
  const targets = savedBulkConnectionTargets(saved);
  return profiles.filter(profile => {
    const key = targetKey(profile);
    if (targets.has(key)) return false;
    targets.add(key);
    return true;
  });
}

const invalid = (reason: string): RowResult => ({ status: 'invalid', reason });
const visibleIdentifier = (value: string) => value === value.trim() && !/[\p{Cc}\p{Cf}]/u.test(value);

function parseProfile(input: string): RowResult {
  const scheme = /^([a-z][a-z\d+.-]*):/i.exec(input)?.[1].toLowerCase();
  if (!scheme) return invalid('Use a connection URL, one per line.');
  const type = ['postgres', 'postgresql'].includes(scheme) ? 'Postgres'
    : ['mysql', 'mariadb'].includes(scheme) ? 'MySql' : null;
  if (!type) return { status: 'unsupported', reason: 'Only PostgreSQL, MySQL and MariaDB URLs are supported.' };

  try {
    // Read the original path so URL normalization cannot silently change the database name.
    const path = /^[^:]+:\/\/[^/?#]+(\/[^?#]*)?/.exec(input);
    if (!path || /[\u0000-\u001f\u007f#]/.test(input)) return invalid('This URL has an invalid character or fragment.');
    const url = new URL(input);
    const host = normalizeHost(url.hostname);
    if (!host || (!url.hostname.startsWith('[') && !/^[a-z\d._-]+$/.test(host))) return invalid('Use a single database host.');
    const port = url.port ? Number(url.port) : defaultPort(type);
    if (port === 0) return invalid('Port must be between 1 and 65535.');

    const username = decodeURIComponent(url.username);
    const databasePath = path[1]?.slice(1) ?? '';
    const database = decodeURIComponent(databasePath);
    if (!username || !visibleIdentifier(username)) return invalid('A valid database username is required.');
    if (databasePath.includes('/') || !visibleIdentifier(database) || database === '.' || database === '..') {
      return invalid('Use a single database name.');
    }
    if (type === 'Postgres' && !database) return invalid('A PostgreSQL database name is required.');

    const options = [...url.searchParams.keys()];
    if (options.length > 1 || options.some(option => option !== 'sslmode')) {
      return invalid('Only one sslmode option is supported. Configure other options in the connection editor.');
    }
    const sslMode = url.searchParams.get('sslmode') ?? 'verify-full';
    const mode = tlsModes.find(candidate => candidate === sslMode);
    if (!mode) return invalid('This sslmode is not supported by SqlMate.');

    return { status: 'ready', profile: { type, host, port, username, ...(database ? { database } : {}), ssl_mode: mode } };
  } catch {
    return invalid('Invalid connection URL. Check the address, port and percent encoding.');
  }
}

export function previewBulkConnections(input: string, saved: SavedConnection[]): { rows: BulkConnectionRow[]; error?: string } {
  if (input.length > MAX_INPUT_LENGTH) return { rows: [], error: 'This paste is too large. Split it into smaller batches.' };
  const lines = input.split(/\r\n|\n|\r/).map((value, index) => ({ value: value.trim(), line: index + 1 })).filter(row => row.value);
  if (!lines.length) return { rows: [], error: 'Paste at least one connection URL.' };
  if (lines.length > MAX_BULK_CONNECTIONS) return { rows: [], error: `Paste at most ${MAX_BULK_CONNECTIONS} URLs at a time.` };

  const existing = savedBulkConnectionTargets(saved);
  const seen = new Set<string>();
  return { rows: lines.map(({ line, value }): BulkConnectionRow => {
    const parsed = parseProfile(value);
    if (!('profile' in parsed)) return { line, ...parsed };
    const key = targetKey(parsed.profile);
    const status = existing.has(key) ? 'existing' : seen.has(key) ? 'duplicate' : 'ready';
    seen.add(key);
    return { line, ...parsed, status };
  }) };
}
