import type { SavedConnection } from '../store/databaseStore';
import { MONGO_DEFAULT_PORT, mongoFormBlocker, parseMongoUrl, type MongoSettings } from './mongoConnection';

export const MAX_BULK_CONNECTIONS = 100;
const MAX_INPUT_LENGTH = 128_000;
const tlsModes = ['disable', 'prefer', 'require', 'verify-ca', 'verify-full'] as const;

export interface BulkConnectionProfile {
  type: 'Postgres' | 'MySql' | 'Redis' | 'MongoDb';
  /** For MongoDB, one host or a list `h1:27017,h2`. */
  host: string;
  port: number;
  /** Empty for a Redis server that signs in as `default`, and for MongoDB without a password. */
  username: string;
  database?: string;
  ssl_mode: typeof tlsModes[number];
  mongo?: MongoSettings;
  ssl_ca_path?: string;
  ssl_cert_path?: string;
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

const ENGINE_LABELS: Record<BulkConnectionProfile['type'], string> = {
  Postgres: 'PostgreSQL', MySql: 'MySQL / MariaDB', Redis: 'Redis', MongoDb: 'MongoDB',
};

/** What the review shows for a profile: MongoDB host lists and SRV names as written, IPv6 hosts in brackets. */
export function bulkProfileSummary(profile: BulkConnectionProfile): { engine: string; address: string; user: string } {
  const { type, host, port, username, mongo } = profile;
  if (type === 'MongoDb') {
    const listed = mongo?.srv || host.includes(',');
    return {
      engine: mongo?.srv ? 'MongoDB (SRV)' : 'MongoDB',
      address: listed ? host : `${host.includes(':') ? `[${host}]` : host}:${port}`,
      user: mongo?.auth === 'none' ? 'No sign-in' : mongo?.auth === 'x509' ? 'X.509 certificate' : username,
    };
  }
  return {
    engine: ENGINE_LABELS[type],
    address: `${host.includes(':') ? `[${host}]` : host}:${port}`,
    user: username || 'default',
  };
}

const defaultPort = (type: SavedConnection['type']) => type === 'Postgres' ? 5432 : type === 'Redis' ? 6379 : type === 'MongoDb' ? MONGO_DEFAULT_PORT : 3306;
const defaultUser = (type: SavedConnection['type']) => type === 'Postgres' ? 'postgres' : type === 'Redis' ? 'default' : type === 'MongoDb' ? '' : 'root';
const defaultDatabase = (type: SavedConnection['type']) => type === 'Postgres' ? 'postgres' : type === 'Redis' ? '0' : '';
const bulkTypes: ReadonlyArray<SavedConnection['type']> = ['Postgres', 'MySql', 'Redis', 'MongoDb'];
const normalizeHost = (host: string) => host.replace(/^\[(.*)\]$/, '$1').toLowerCase();
const targetKey = (connection: Pick<SavedConnection, 'type' | 'host' | 'port' | 'username' | 'database'>) => JSON.stringify([
  connection.type, normalizeHost(connection.host || 'localhost'), connection.port || defaultPort(connection.type),
  connection.username || defaultUser(connection.type),
  connection.database || defaultDatabase(connection.type),
]);

const savedBulkConnectionTargets = (connections: SavedConnection[]) => new Set(
  connections.filter(connection => !connection.ssh_enabled && bulkTypes.includes(connection.type)).map(targetKey),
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
  if (scheme === 'mongodb' || scheme === 'mongodb+srv') return parseMongoProfile(input);
  const type = ['postgres', 'postgresql'].includes(scheme) ? 'Postgres'
    : ['mysql', 'mariadb'].includes(scheme) ? 'MySql'
    : ['redis', 'rediss'].includes(scheme) ? 'Redis' : null;
  if (!type) return { status: 'unsupported', reason: 'Only PostgreSQL, MySQL, MariaDB, Redis and MongoDB URLs are supported.' };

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
    if (type === 'Redis') return parseRedisProfile(url, scheme === 'rediss', host, port, username, database);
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

/** The user is optional (Redis signs in as `default`), the database is a number, and TLS comes from the scheme. */
function parseRedisProfile(url: URL, tls: boolean, host: string, port: number, username: string, database: string): RowResult {
  if (username && !visibleIdentifier(username)) return invalid('Use a valid Redis username, or none.');
  if (database && !/^\d+$/.test(database)) return invalid('A Redis database is a number, such as 0.');
  if ([...url.searchParams.keys()].length) return invalid('Redis URLs take no options. Configure them in the connection editor.');
  return { status: 'ready', profile: { type: 'Redis', host, port, username, database: database || '0', ssl_mode: tls ? 'verify-full' : 'disable' } };
}

/** Host lists and SRV names are kept as written; the password is dropped like every other engine's. */
function parseMongoProfile(input: string): RowResult {
  const parsed = parseMongoUrl(input);
  if (!parsed.ok) return invalid(parsed.error);
  const { host, port, username, database, tls, caFile, clientPem, mongo } = parsed.value;
  const signsIn = mongo.auth === 'password' || mongo.auth === 'ldap';
  const blocker = mongoFormBlocker({
    host, srv: mongo.srv, auth: mongo.auth, tls, clientPem: clientPem ?? '', user: username ?? '',
    mechanism: mongo.mechanism ?? '', options: mongo.options ?? '', database: database ?? '',
    // Imported profiles have no SSH; it is set in the connection editor.
    ssh: false, route: mongo.route ?? 'replicaSet',
  });
  if (blocker) return invalid(blocker);
  if (username && !visibleIdentifier(username)) return invalid('Use a valid MongoDB user.');
  return { status: 'ready', profile: {
    type: 'MongoDb', host, port: port ?? MONGO_DEFAULT_PORT, username: signsIn ? username ?? '' : '',
    ...(database ? { database } : {}), ssl_mode: tls ? 'verify-full' : 'disable', mongo,
    ...(caFile ? { ssl_ca_path: caFile } : {}), ...(clientPem ? { ssl_cert_path: clientPem } : {}),
  } };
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
