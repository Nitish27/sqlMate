import type { Tab } from '../store/databaseStore';

export type RecoveryTab = Pick<Tab, 'id' | 'type' | 'title' | 'connectionId' | 'database' | 'tableName' | 'query' | 'savedQueryId' | 'originTabId' | 'filters' | 'isFilterVisible' | 'keyPattern' | 'keyType'>;

export interface RecoverySnapshot {
  version: 1;
  tabs: RecoveryTab[];
  activeDatabases: Record<string, string | null>;
}

const emptySnapshot = (): RecoverySnapshot => ({
  version: 1, tabs: [], activeDatabases: {},
});

const record = (value: unknown): Record<string, unknown> | null =>
  value !== null && typeof value === 'object' && !Array.isArray(value)
    ? value as Record<string, unknown> : null;

const optionalString = (value: unknown, max: number): string | undefined =>
  typeof value === 'string' && value.length <= max ? value : undefined;

/** A keys tab carries its own Redis database index and filter; a malformed one is dropped. */
function keysTabDescriptor(tab: Record<string, unknown>, id: string, connectionId: string): RecoveryTab | null {
  const database = optionalString(tab.database, 16);
  if (!database || !/^\d+$/.test(database)) return null;
  const keyPattern = optionalString(tab.keyPattern, 4096);
  const keyType = optionalString(tab.keyType, 64);
  if ((tab.keyPattern !== undefined && keyPattern === undefined) || (tab.keyType !== undefined && keyType === undefined)) return null;
  return {
    id,
    connectionId,
    type: 'keys',
    title: optionalString(tab.title, 2048) || `db${database}`,
    database,
    ...(keyPattern !== undefined ? { keyPattern } : {}),
    ...(keyType !== undefined ? { keyType } : {}),
  };
}

function tabDescriptor(value: unknown): RecoveryTab | null {
  const tab = record(value);
  if (!tab || (tab.type !== 'table' && tab.type !== 'query' && tab.type !== 'keys')) return null;
  const id = optionalString(tab.id, 128);
  const connectionId = optionalString(tab.connectionId, 128);
  if (!id || !connectionId) return null;
  if (tab.type === 'keys') return keysTabDescriptor(tab, id, connectionId);
  const tableName = optionalString(tab.tableName, 2048);
  if (tab.type === 'table' && !tableName) return null;
  const originTabId = tab.type === 'table' ? optionalString(tab.originTabId, 128) : undefined;
  const filters = originTabId && Array.isArray(tab.filters) && tab.filters.length <= 16
    ? tab.filters.map(value => {
      const filter = record(value);
      const id = optionalString(filter?.id, 128);
      const column = optionalString(filter?.column, 2048);
      const text = optionalString(filter?.value, 4096);
      if (!id || !column || text === undefined || filter?.operator !== '=' || filter?.enabled !== true) return null;
      return { id, column, value: text, operator: '=', enabled: true };
    }) : [];
  return {
    id,
    connectionId,
    type: tab.type,
    title: optionalString(tab.title, 2048) || tableName || 'SQL Query',
    ...(tableName ? { tableName } : {}),
    ...(optionalString(tab.database, 2048) !== undefined ? { database: tab.database as string } : {}),
    ...(tab.type === 'query' ? { query: typeof tab.query === 'string' ? tab.query : '' } : {}),
    ...(tab.type === 'query' && optionalString(tab.savedQueryId, 128) ? { savedQueryId: tab.savedQueryId as string } : {}),
    ...(originTabId && filters.length > 0 && filters.every(Boolean)
      ? { originTabId, filters: filters as NonNullable<RecoveryTab['filters']>, isFilterVisible: true }
      : {}),
  };
}

export function captureWorkspace(state: Pick<RecoverySnapshot, 'tabs' | 'activeDatabases'>): RecoverySnapshot {
  const tabs = state.tabs.map(tabDescriptor).filter((tab): tab is RecoveryTab => tab !== null);
  return { version: 1, tabs, activeDatabases: { ...state.activeDatabases } };
}

export function restoreWorkspace(value: unknown, connectionIds: string[]): RecoverySnapshot {
  const snapshot = record(value);
  if (snapshot?.version !== 1 || !Array.isArray(snapshot.tabs)) return emptySnapshot();
  const known = new Set(connectionIds);
  const seen = new Set<string>();
  const tabs = snapshot.tabs.map(tabDescriptor).filter((tab): tab is RecoveryTab => {
    if (!tab || !known.has(tab.connectionId) || seen.has(tab.id)) return false;
    seen.add(tab.id);
    return true;
  });
  const storedDatabases = record(snapshot.activeDatabases) || {};
  const activeDatabases: RecoverySnapshot['activeDatabases'] = {};
  for (const connectionId of connectionIds) {
    const database = optionalString(storedDatabases[connectionId], 2048);
    if (database !== undefined) activeDatabases[connectionId] = database;
  }
  return { version: 1, tabs, activeDatabases };
}
