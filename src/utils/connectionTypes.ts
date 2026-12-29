import engines from '../shared/engines.json' with { type: 'json' };

export type ConnectionType = 'Postgres' | 'MySql' | 'Sqlite' | 'DuckDb' | 'SqlServer' | 'ClickHouse' | 'Redis' | 'MongoDb';

/** What each engine can do. The backend reads the same file. */
export const engineCan = (type: ConnectionType = 'Postgres') => engines[type] ?? engines.Postgres;

/** A preview always runs in Safe mode, with one database for each saved connection. */
export const isReadOnlyPreview = (type?: ConnectionType) => !engineCan(type).writes;
export const isFileConnection = (type?: ConnectionType) => engineCan(type).file;
/** A file database is known by its file name; the folders around it stay out of view. */
export const databaseDisplayName = (database: string, type?: ConnectionType) =>
  isFileConnection(type) ? database.split(/[\\/]/).pop() || database : database;

export type EngineModel = 'sql' | 'keyValue' | 'document';
/** Tables and SQL, keys and values, or documents. Decides which sidebar, tabs and editor a connection gets. */
export const engineModel = (type?: ConnectionType): EngineModel => engineCan(type).model as EngineModel;
export const isSqlConnection = (type?: ConnectionType) => engineModel(type) === 'sql';
export const isKeyValueConnection = (type?: ConnectionType) => engineModel(type) === 'keyValue';
export const isDocumentConnection = (type?: ConnectionType) => engineModel(type) === 'document';
/** Fails to compile when a model is added and a caller forgets it. */
export function assertNever(value: never): never {
  throw new Error(`Unhandled engine model: ${String(value)}`);
}
/** False for a saved connection without SQL, so SQL-only loaders skip it. Unknown ids count as SQL. */
export const connectionUsesSql = (connections: ReadonlyArray<{ id: string; type?: ConnectionType }>, id: string) =>
  isSqlConnection(connections.find(connection => connection.id === id)?.type);

/** The two letters on a connection's avatar. SQL Server takes MS, so MySQL keeps My. */
export const connectionBadge = (type: ConnectionType = 'Postgres') =>
  type === 'SqlServer' ? 'MS' : type === 'ClickHouse' ? 'Ch' : type.substring(0, 2);

export const defaultConnectionPort = (type?: ConnectionType) => type === 'MongoDb' ? 27017 : type === 'Redis' ? 6379 : type === 'ClickHouse' ? 8443 : type === 'SqlServer' ? 1433 : type === 'MySql' ? 3306 : 5432;

export const CONNECTION_TYPES: ReadonlyArray<{
  id: ConnectionType;
  name: string;
  description: string;
  kind: 'server' | 'file';
  keywords: string;
}> = [
  { id: 'Postgres', name: 'PostgreSQL', description: 'Connect to a PostgreSQL server', kind: 'server', keywords: 'postgres pg' },
  { id: 'MySql', name: 'MySQL / MariaDB', description: 'Connect using the MySQL protocol', kind: 'server', keywords: 'mysql mariadb' },
  { id: 'Sqlite', name: 'SQLite', description: 'Open a local SQLite database file', kind: 'file', keywords: 'sqlite file local' },
  { id: 'DuckDb', name: 'DuckDB', description: 'Open a local DuckDB database file', kind: 'file', keywords: 'duckdb file local analytics parquet' },
  { id: 'SqlServer', name: 'Microsoft SQL Server', description: 'Connect with SQL authentication and verified TLS, read-only preview', kind: 'server', keywords: 'mssql sql server tsql t-sql' },
  { id: 'ClickHouse', name: 'ClickHouse', description: 'Connect over HTTPS with a read-only account, preview', kind: 'server', keywords: 'clickhouse cloud analytics' },
  { id: 'Redis', name: 'Redis', description: 'Connect to a Redis or Valkey server', kind: 'server', keywords: 'redis valkey cache key value' },
  { id: 'MongoDb', name: 'MongoDB', description: 'Connect to a MongoDB server, replica set or Atlas cluster', kind: 'server', keywords: 'mongodb mongo atlas document nosql' },
];

export const filterConnectionTypes = (query: string) => {
  const search = query.trim().toLowerCase();
  return search
    ? CONNECTION_TYPES.filter(type => `${type.name} ${type.description} ${type.keywords}`.toLowerCase().includes(search))
    : CONNECTION_TYPES;
};

export const OTHER_DATABASES = [
  'Amazon Redshift', 'Cassandra',
  'BigQuery', 'DynamoDB', 'Elasticsearch', 'libSQL', 'Cloudflare D1',
  'Snowflake', 'Oracle', 'CockroachDB',
  'Greenplum', 'Vertica', 'SingleStore',
] as const;

export const filterOtherDatabases = (query: string) => {
  const search = query.trim().toLowerCase();
  return search ? OTHER_DATABASES.filter(name => name.toLowerCase().includes(search)) : OTHER_DATABASES;
};

export const moveConnectionTypeSelection = (current: number, count: number, delta: number) =>
  count === 0 ? 0 : (current + delta + count) % count;
