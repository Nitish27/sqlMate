import type { Tab } from '../store/databaseStore';
import { DEFAULT_DOC_QUERY, DOCUMENT_VIEWS, PAGE_SIZES, type DocQuery } from './documentTabs.ts';

export type RecoveryTab = Pick<Tab, 'id' | 'type' | 'title' | 'connectionId' | 'database' | 'tableName' | 'query' | 'savedQueryId' | 'originTabId' | 'filters' | 'isFilterVisible' | 'keyPattern' | 'keyType' | 'collection' | 'docQuery'>;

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

const QUERY_TEXT = 65_536;

/** A box's text, or empty when it was not text or too long to be one typed by hand. */
const queryText = (value: unknown) => optionalString(value, QUERY_TEXT) ?? '';

function docQuery(value: unknown): DocQuery {
  const query = record(value);
  if (!query) return { ...DEFAULT_DOC_QUERY };
  const pageSize = PAGE_SIZES.find(size => size === query.pageSize) ?? DEFAULT_DOC_QUERY.pageSize;
  const view = DOCUMENT_VIEWS.find(view => view === query.view) ?? DEFAULT_DOC_QUERY.view;
  return { filter: queryText(query.filter), sort: queryText(query.sort), projection: queryText(query.projection), pageSize, view };
}

/** A documents tab carries its own MongoDB database and collection; without either it is dropped. */
function documentsTabDescriptor(tab: Record<string, unknown>, id: string, connectionId: string): RecoveryTab | null {
  const database = optionalString(tab.database, 256);
  const collection = optionalString(tab.collection, 1024);
  if (!database || !collection || collection.includes('\u0000')) return null;
  return {
    id,
    connectionId,
    type: 'documents',
    title: optionalString(tab.title, 2048) || collection,
    database,
    collection,
    docQuery: docQuery(tab.docQuery),
  };
}

function tabDescriptor(value: unknown): RecoveryTab | null {
  const tab = record(value);
  if (!tab || (tab.type !== 'table' && tab.type !== 'query' && tab.type !== 'keys' && tab.type !== 'documents')) return null;
  const id = optionalString(tab.id, 128);
  const connectionId = optionalString(tab.connectionId, 128);
  if (!id || !connectionId) return null;
  if (tab.type === 'keys') return keysTabDescriptor(tab, id, connectionId);
  if (tab.type === 'documents') return documentsTabDescriptor(tab, id, connectionId);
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
