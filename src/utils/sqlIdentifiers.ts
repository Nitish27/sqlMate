import type { ConnectionType } from './connectionTypes';

export type DatabaseType = ConnectionType;

const postgresReference = /^("(?:[^"]|"")+")\.("(?:[^"]|"")+")$/;

export const sidebarTableName = (name: string, schema: string | null | undefined, databaseType: DatabaseType) => {
  if (databaseType === 'Postgres' || databaseType === 'SqlServer') {
    // Use a lossless two-part key; SQL Server uses brackets only when generating SQL.
    const defaultSchema = databaseType === 'SqlServer' ? 'dbo' : 'public';
    return `${quoteIdentifier(schema ?? defaultSchema, 'Postgres')}.${quoteIdentifier(name, 'Postgres')}`;
  }
  return databaseType === 'DuckDb' && schema ? `${schema}.${name}` : name;
};

export function tableDisplayName(name: string, databaseType?: DatabaseType): string {
  if (databaseType !== 'Postgres' && databaseType !== 'SqlServer') return name;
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
  return databaseType === 'Postgres'
    ? postgresReference.exec(tableName)?.[0] === tableName ? tableName : sidebarTableName(tableName, 'public', databaseType)
    : databaseType === 'DuckDb'
    ? tableName.split('.').map(part => quoteIdentifier(part, databaseType)).join('.')
    : quoteIdentifier(tableName, databaseType);
};
