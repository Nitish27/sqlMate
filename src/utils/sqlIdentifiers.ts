import { engineCan, type ConnectionType } from './connectionTypes.ts';

export type DatabaseType = ConnectionType;

const defaultSchemas: Partial<Record<DatabaseType, string>> = { Postgres: 'public', DuckDb: 'main', SqlServer: 'dbo' };

/** The schema an engine puts objects in when none is named. */
export const defaultSchema = (databaseType: DatabaseType): string | undefined => defaultSchemas[databaseType];
const postgresReference = /^("(?:[^"]|"")+")\.("(?:[^"]|"")+")$/;

export const sidebarTableName = (name: string, schema: string | null | undefined, databaseType: DatabaseType) => {
  if (!engineCan(databaseType).schemas) return name;
  // Use a lossless two-part key; SQL Server uses brackets only when generating SQL.
  return `${quoteIdentifier(schema ?? defaultSchemas[databaseType] ?? '', 'Postgres')}.${quoteIdentifier(name, 'Postgres')}`;
};

export function tableDisplayName(name: string, databaseType?: DatabaseType): string {
  if (!databaseType || !engineCan(databaseType).schemas) return name;
  const parts = postgresReference.exec(name);
  if (!parts || parts[0] !== name) return name;
  const simple = databaseType === 'SqlServer' ? /^[a-z_][a-z0-9_]*$/i : /^[a-z_][a-z0-9_]*$/;
  return parts.slice(1).map(part => simple.test(part.slice(1, -1)) ? part.slice(1, -1) : part).join('.');
}

export const quoteIdentifier = (identifier: string, databaseType: DatabaseType) => {
  if (databaseType === 'SqlServer') return `[${identifier.replace(/]/g, ']]')}]`;
  if (databaseType === 'ClickHouse') return '"' + identifier.replace(/\\/g, '\\\\').replace(/"/g, '\\"') + '"';
  if (databaseType === 'MySql') {
    return `\`${identifier.replace(/`/g, '``')}\``;
  }

  return `"${identifier.replace(/"/g, '""')}"`;
};

export const quoteTableReference = (tableName: string, databaseType: DatabaseType) => {
  if (databaseType === 'SqlServer') {
    const parts = postgresReference.exec(tableName)?.slice(1).map(part => part.slice(1, -1).replace(/""/g, '"')) ?? ['dbo', tableName];
    return parts.map(part => quoteIdentifier(part, databaseType)).join('.');
  }
  if (!engineCan(databaseType).schemas) return quoteIdentifier(tableName, databaseType);
  if (postgresReference.test(tableName)) return tableName;
  // DuckDB tabs saved by older versions hold `schema.table`.
  const [, schema, name] = (databaseType === 'DuckDb' && /^([^.]+)\.(.+)$/s.exec(tableName)) || [];
  return sidebarTableName(name ?? tableName, schema, databaseType);
};
