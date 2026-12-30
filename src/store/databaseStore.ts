import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { v4 as uuidv4 } from 'uuid';
import {
  DEFAULT_APPEARANCE_SETTINGS,
  DEFAULT_THEME_PRESET,
  getAppearanceScopeDefaults,
  mergeAppearanceSettings,
  type AppearanceScope,
  type AppearanceSettings,
  type DataTableAppearancePatch,
  type SidebarAppearance,
  type SqlEditorAppearancePatch,
} from '../utils/appearance';
import { isThemePreference, resolveThemePreference, type ResolvedTheme, type ThemePreference } from '../utils/theme';
import { reorderTabs, type TabDropPosition } from '../utils/tabReordering';
import type { RecoverySnapshot } from '../utils/workspaceRecovery';
import { sanitizeConnections, sshSecretToSend } from '../utils/connectionCredentials';
import { connectionUsesSql, engineModel, isReadOnlyPreview, type ConnectionType } from '../utils/connectionTypes';
import { queryTabTitle } from '../utils/engineScreens';
import { databaseLabel, keyDraftChangeCount, setKeyDraft, type Keyspace } from '../utils/redisKeys';
import { documentDraftCount, setDocumentDrafts } from '../utils/documentDrafts';
import { newBulkConnectionProfiles, type BulkConnectionProfile } from '../utils/bulkConnectionImport';
import type { MongoSettings } from '../utils/mongoConnection';
import type { CollectionInfo } from '../utils/mongoCollections';
import { DEFAULT_DOC_QUERY, documentsTab, findDocumentsTab, type DocQuery } from '../utils/documentTabs';
import { connectionTargetChanged, connectionTargetFingerprint } from '../utils/connectionTarget';
import { parseSavedQueries, upsertSavedQuery, renameSavedQuery, removeSavedQuery, type SavedQuery } from '../utils/savedQueries';
import { tablePageCache } from '../utils/tablePageCache';
import { tableStructureCache } from '../utils/tableStructureCache';
import { findToolbarQueryTab } from '../utils/toolbarQueryTab';
import { requestReview } from '../utils/actionReview';
import { clearHistory, isHistoryPaused, limitHistory, loadHistory, saveHistory, storeHistoryPaused } from '../utils/queryHistory';
import { resolveOpenTransactions } from '../utils/openTransactions';
import { useTransactionStore } from './transactionStore';
import { isUnsavedQuery } from '../utils/tabClose';
import { setStructureDraft, structureDraftChangeCount } from '../utils/structureEdits';
import { useRecoveryStore } from './recoveryStore';
import { parseRowDraftContext, waitForRowDraftWrites } from '../utils/rowDrafts';

const sidebarRequests = new Map<string, Promise<void>>();
const queuedSidebarRefreshes = new Set<string>();

export type TabType = 'table' | 'query' | 'structure' | 'new_table' | 'keys' | 'documents';

export interface FilterConfig {
  id: string;
  column: string;
  operator: string;
  value: string;
  enabled: boolean;
}

export interface SortConfig {
  column: string | null;
  direction: 'ASC' | 'DESC';
}

export interface TableColumnStructure {
  name: string;
  data_type: string;
  is_nullable: boolean;
  default_value: string | null;
  is_primary_key: boolean;
  comment: string | null;
  /** Exact declared type, such as `character varying(255)`. Empty when the engine does not report it. */
  full_type?: string;
  /** The default as SQL text that can be written back. */
  default_sql?: string | null;
  extra?: string | null;
  charset?: string | null;
  collation?: string | null;
  /** Why the structure editor may not change this column's type, nullability or default. */
  locked?: string | null;
}

export type SidebarItemType = 'Table' | 'View' | 'Function' | 'Procedure';

export interface SidebarItem {
  name: string;
  item_type: SidebarItemType;
  schema?: string;
  routine?: { oid: number; arguments: string; database: string };
}

export interface SidebarSettings {
  showFunctions: boolean;
  showRecent: boolean;
  showSystem: boolean;
}

export interface TableIndexStructure {
  name: string;
  columns: string[];
  is_unique: boolean;
  index_type: string;
  is_primary?: boolean;
  /** The constraint that owns this index. */
  constraint?: string | null;
}

export interface TableConstraintStructure {
  name: string;
  constraint_type: string;
  definition: string;
}

export interface ForeignKeyStructure {
  name: string;
  source_columns: string[];
  target_table: string;
  target_columns: string[];
  on_update?: string | null;
  on_delete?: string | null;
}

export interface TableStructure {
  columns: TableColumnStructure[];
  indexes: TableIndexStructure[];
  constraints: TableConstraintStructure[];
  foreign_keys: ForeignKeyStructure[];
}

export interface Tab {
  id: string;
  type: TabType;
  title: string;
  tableName?: string;
  connectionId: string;
  database?: string;
  query?: string;
  savedQueryId?: string;
  selectedRowIndex?: number | null;
  selectedRowIndices?: number[];
  resultMaskOverrides?: string[];
  resultChart?: import('../utils/queryResultChart').QueryChartSettings;
  columns?: string[];
  rows?: any[][];
  rowsIdentity?: string;
  pageSize?: number;
  offset?: number;
  totalRows?: number;
  filters?: FilterConfig[];
  isFilterVisible?: boolean;
  sortConfig?: SortConfig;
  hiddenColumns?: string[];
  isColumnsPopoverVisible?: boolean;
  viewMode?: 'data' | 'structure' | 'message' | 'plan' | 'chart';
  tableStructure?: TableStructure;
  originTabId?: string;
  /** Keys tabs: the `SCAN` pattern and `TYPE` filter. The tab's `database` is the Redis database index. */
  keyPattern?: string;
  keyType?: string;
  /** Documents tabs: the collection. The tab's `database` is the MongoDB database. */
  collection?: string;
  docQuery?: import('../utils/documentTabs').DocQuery;
  messages?: string[];
  elapsedTime?: number;
  stats?: {
    time: number;
    rows: number;
    totalRows?: number;
  } | null;
}

export interface HistoryItem {
  id: string;
  sql: string;
  timestamp: number;
  connectionId: string;
  database?: string;
  executionTimeMs?: number;
  rowsAffected?: number;
}

// Saved connection type for persistence
export interface SavedConnection {
  id: string;
  name: string;
  type: ConnectionType;
  host?: string;
  port?: number;
  username?: string;
  database?: string;
  ssl_enabled?: boolean;
  ssl_mode?: string;
  ssl_ca_path?: string;
  ssl_cert_path?: string;
  ssl_key_path?: string;
  ssh_enabled?: boolean;
  ssh_host?: string;
  ssh_port?: number;
  ssh_username?: string;
  ssh_auth_method?: 'password' | 'key' | 'agent';
  ssh_private_key_path?: string;
  ssh_host_fingerprint?: string;
  environment?: 'local' | 'test' | 'dev' | 'staging' | 'production';
  color: string;
  safetyMode?: 'Silent' | 'Alert' | 'Safe';
  aiEnabled?: boolean;
  rememberCredentials?: boolean;
  /** MongoDB only. */
  mongo?: MongoSettings;
}

export interface ConnectionCredentials {
  password?: string | null;
  sshPassword?: string | null;
  remember?: boolean;
}

// Helper to persist connections to localStorage
const saveConnectionsToStorage = (connections: SavedConnection[]) => {
  localStorage.setItem('sqlmate_saved_connections', JSON.stringify(sanitizeConnections(connections)));
};

// Helper to load connections from localStorage
const loadConnectionsFromStorage = (): SavedConnection[] => {
  try {
    const saved = localStorage.getItem('sqlmate_saved_connections') || localStorage.getItem('oxide_saved_connections');
    if (!saved) return [];
    const parsed = JSON.parse(saved);
    if (!Array.isArray(parsed)) return [];
    const connections = sanitizeConnections(parsed);
    saveConnectionsToStorage(connections);
    localStorage.removeItem('oxide_saved_connections');
    return connections;
  } catch (e) {
    console.error('Failed to load connections:', e);
    return [];
  }
};

const THEME_PREFERENCE_STORAGE_KEY = 'sqlmate_theme_preference';
const THEME_PREFERENCE_STORAGE_VERSION_KEY = 'sqlmate_theme_preference_version';
const THEME_PREFERENCE_STORAGE_VERSION = '2';
const APPEARANCE_SETTINGS_STORAGE_KEY = 'sqlmate_appearance_settings';

const saveThemePreferenceToStorage = (themePreference: ThemePreference) => {
  localStorage.setItem(THEME_PREFERENCE_STORAGE_KEY, themePreference);
  localStorage.setItem(THEME_PREFERENCE_STORAGE_VERSION_KEY, THEME_PREFERENCE_STORAGE_VERSION);
};

const saveAppearanceSettingsToStorage = (appearanceSettings: AppearanceSettings) => {
  localStorage.setItem(APPEARANCE_SETTINGS_STORAGE_KEY, JSON.stringify(appearanceSettings));
};

const loadThemePreferenceFromStorage = (): ThemePreference => {
  try {
    const saved = localStorage.getItem(THEME_PREFERENCE_STORAGE_KEY);
    const version = localStorage.getItem(THEME_PREFERENCE_STORAGE_VERSION_KEY);

    if (version === THEME_PREFERENCE_STORAGE_VERSION && isThemePreference(saved)) {
      return saved;
    }
  } catch (e) {
    console.error('Failed to load theme preference:', e);
  }

  return DEFAULT_THEME_PRESET;
};

const SIDEBAR_SCHEMAS_STORAGE_KEY = 'sqlmate_sidebar_schemas';

/** The schema each connection's sidebar shows ('' for all schemas). */
const loadSidebarSchemasFromStorage = (): Record<string, string> => {
  try {
    const saved = JSON.parse(localStorage.getItem(SIDEBAR_SCHEMAS_STORAGE_KEY) || '{}');
    return saved && typeof saved === 'object' && !Array.isArray(saved)
      ? Object.fromEntries(Object.entries(saved).filter((entry): entry is [string, string] => typeof entry[1] === 'string'))
      : {};
  } catch {
    return {};
  }
};

const saveSidebarSchemasToStorage = (schemas: Record<string, string>) => {
  localStorage.setItem(SIDEBAR_SCHEMAS_STORAGE_KEY, JSON.stringify(schemas));
};

const loadAppearanceSettingsFromStorage = (): AppearanceSettings => {
  try {
    const saved = localStorage.getItem(APPEARANCE_SETTINGS_STORAGE_KEY);
    return mergeAppearanceSettings(saved ? JSON.parse(saved) : DEFAULT_APPEARANCE_SETTINGS);
  } catch (e) {
    console.error('Failed to load appearance settings:', e);
    return mergeAppearanceSettings(DEFAULT_APPEARANCE_SETTINGS);
  }
};

interface DatabaseState {
  activeConnectionId: string | null;
  openConnectionIds: string[];
  selectedConnectionId: string | null;
  activeDatabase: string | null;
  activeTable: string | null;
  activeSchema: string | null;
  activeDatabases: Record<string, string | null>; // Connection ID -> Database Name
  activeTables: Record<string, string | null>;    // Connection ID -> Table Name
  savedConnections: SavedConnection[];
  sidebarItems: Record<string, SidebarItem[]>;
  sidebarErrors: Record<string, string | undefined>;
  /** Databases and key counts of each connection with keys and values. */
  redisKeyspaces: Record<string, Keyspace>;
  redisKeyspaceErrors: Record<string, string | undefined>;
  /** The databases of each MongoDB connection, as the sidebar lists them. */
  mongoDatabases: Record<string, string[]>;
  mongoDatabaseErrors: Record<string, string | undefined>;
  /** Collections by connection and database, loaded when a database is opened in the sidebar. */
  mongoCollections: Record<string, Record<string, CollectionInfo[]>>;
  mongoCollectionErrors: Record<string, Record<string, string | undefined>>;
  /** The collection last opened on each MongoDB connection. */
  mongoSelection: Record<string, { db: string; collection: string } | undefined>;
  sidebarSettings: Record<string, SidebarSettings>;
  sidebarSchemas: Record<string, string>;
  pinnedItems: Record<string, string[]>;
  databases: string[];
  showDbName: boolean;
  showConnectionName: boolean;
  
  // Tab state
  tabs: Tab[];
  activeTabId: string | null;
  activeTabIds: Record<string, string | null>; // Connection ID -> Active Tab ID
  queryEditorFocusRequest: { tabId: string } | null;

  // Query History
  queryHistory: HistoryItem[];
  /** "unavailable": new entries last until the app closes, because encrypted storage failed. */
  historyStatus: 'loading' | 'ready' | 'unavailable';
  historyError: string | null;
  historyPaused: boolean;
  savedQueries: SavedQuery[];
  savedQueryStatus: 'loading' | 'ready' | 'unavailable';
  savedQueryError: string | null;

  // UI state
  showConnectionModal: boolean;
  showDatabaseSelector: boolean;
  showImportDialog: boolean;
  showExportDialog: boolean;
  safeMode: 'Silent' | 'Alert' | 'Safe';
  activePanels: {
    sidebar: boolean;
    right: boolean;
    console: boolean;
  };
  prefilledConfig: any | null;
  connectionModalMode: 'manual' | 'url';
  showConnectionSelector: boolean;
  sidebarSearchTerm: string;
  sidebarViewMode: 'items' | 'queries' | 'history';
  themePreference: ThemePreference;
  resolvedTheme: ResolvedTheme;
  appearanceSettings: AppearanceSettings;
  showPreferences: boolean;
  preferencesSection: 'appearance' | 'ai' | 'privacy';
  appearancePreferencesScope: AppearanceScope;

  setActiveConnection: (id: string | null) => void;
  connect: (connection: SavedConnection, credentials?: ConnectionCredentials) => Promise<void>;
  selectConnection: (id: string) => void;
  closeConnectionFromRail: (id: string, alreadyDisconnected?: boolean) => Promise<void>;
  fetchSidebarItems: (id: string) => Promise<void>;
  /** Reloads the key counts: on open, on Refresh, and after every change to keys. */
  fetchRedisKeyspace: (id: string) => Promise<void>;
  openKeysTab: (connectionId: string, db: number, options?: { newKey?: boolean }) => Promise<void>;
  /** A keys tab that should open its New key dialog, asked for from the sidebar. */
  newKeyRequest: string | null;
  fetchMongoDatabases: (id: string) => Promise<void>;
  fetchMongoCollections: (id: string, db: string) => Promise<void>;
  /** Opens the collection's documents tab, or focuses it, and makes its database the current one. */
  /** `query` sets the tab's filter, sort and projection, as Open in document view does. */
  openCollection: (connectionId: string, db: string, collection: string, query?: Partial<DocQuery>) => Promise<void>;
  toggleSidebarSetting: (connId: string, setting: keyof SidebarSettings) => void;
  setSidebarSchema: (connId: string, schema: string) => void;
  togglePinnedItem: (connId: string, itemName: string) => void;
  setShowDbName: (show: boolean) => void;
  setShowConnectionName: (show: boolean) => void;
  setActiveDatabase: (db: string | null) => Promise<void>;
  setDatabases: (dbs: string[]) => void;
  setSafeMode: (mode: 'Silent' | 'Alert' | 'Safe') => Promise<void>;
  togglePanel: (panel: 'sidebar' | 'right' | 'console') => void;
  setActiveSchema: (schema: string | null) => void;
  setActiveTable: (table: string | null) => void;
  addConnection: (connection: SavedConnection) => void;
  importConnections: (profiles: BulkConnectionProfile[]) => number;
  updateConnection: (id: string, updates: Partial<SavedConnection>) => void;
  removeConnection: (id: string) => Promise<void>;
  setSidebarViewMode: (mode: 'items' | 'queries' | 'history') => void;
  setThemePreference: (theme: ThemePreference) => void;
  setResolvedTheme: (theme: ResolvedTheme) => void;
  updateSqlEditorAppearance: (updates: SqlEditorAppearancePatch) => void;
  updateDataTableAppearance: (updates: DataTableAppearancePatch) => void;
  updateSidebarAppearance: (updates: Partial<SidebarAppearance>) => void;
  resetAppearanceScope: (scope: AppearanceScope) => void;
  resetAllAppearanceSettings: () => void;
  setAppearancePreferencesScope: (scope: AppearanceScope) => void;
  openAppearancePreferences: (scope?: AppearanceScope) => void;
  openAiPreferences: () => void;
  setPreferencesSection: (section: 'appearance' | 'ai' | 'privacy') => void;
  closePreferences: () => void;
  
  // Tab actions
  openTab: (tab: Omit<Tab, 'id'>, options?: { forceNew?: boolean }) => void;
  openToolbarQueryTab: () => void;
  closeTab: (id: string) => Promise<void>;
  closeTabs: (ids: string[]) => Promise<void>;
  reopenClosedTab: () => void;
  closedTabs: Tab[];
  tabCloseNotice: string | null;
  dismissTabCloseNotice: () => void;
  reorderTab: (sourceId: string, targetId: string, position: TabDropPosition) => void;
  setActiveTabId: (id: string) => void;
  updateTab: (id: string, updates: Partial<Tab>) => void;
  restoreWorkspace: (snapshot: RecoverySnapshot) => void;
  setSelectedRow: (tabId: string, rowIndex: number | null) => void;
  toggleSelectedRow: (tabId: string, rowIndex: number) => void;
  
  // Filter actions
  addFilter: (tabId: string, filter: FilterConfig) => void;
  removeFilter: (tabId: string, filterId: string) => void;
  updateFilter: (tabId: string, filterId: string, updates: Partial<FilterConfig>) => void;
  toggleFilterBar: (tabId: string) => void;
  setFilters: (tabId: string, filters: FilterConfig[]) => void;

  // Sort actions
  setSortConfig: (tabId: string, config: SortConfig) => void;
  clearSort: (tabId: string) => void;

  // Column visibility actions
  toggleColumnVisibility: (tabId: string, column: string) => void;
  showAllColumns: (tabId: string) => void;
  hideAllColumns: (tabId: string, columns: string[]) => void;
  toggleColumnsPopover: (tabId: string) => void;
  setViewMode: (tabId: string, mode: 'data' | 'structure') => void;
  setTableStructure: (tabId: string, structure: TableStructure) => void;

  // History actions
  addToHistory: (item: Omit<HistoryItem, 'id' | 'timestamp'>) => void;
  loadQueryHistory: () => Promise<void>;
  clearQueryHistory: () => Promise<void>;
  setHistoryPaused: (paused: boolean) => void;
  loadSavedQueries: () => Promise<void>;
  saveSavedQuery: (query: Omit<SavedQuery, 'id' | 'updatedAt' | 'targetFingerprint'> & { id?: string }) => SavedQuery | null;
  renameSavedQuery: (id: string, name: string) => void;
  deleteSavedQuery: (id: string) => void;

  // Refresh mechanism
  refreshTrigger: number;
  triggerRefresh: (metadataChanged?: boolean) => void;
  refreshSidebar: () => void;

  // UI state
  setShowConnectionModal: (show: boolean) => void;
  setShowConnectionSelector: (show: boolean) => void;
  setShowDatabaseSelector: (show: boolean) => void;
  setShowImportDialog: (show: boolean) => void;
  setShowExportDialog: (show: boolean) => void;
  setPrefilledConfig: (config: any | null) => void;
  setConnectionModalMode: (mode: 'manual' | 'url') => void;
  setSidebarSearchTerm: (term: string) => void;
}

const initialThemePreference = loadThemePreferenceFromStorage();

let historyLoadStarted = false;
const historyFailed = (error: unknown) => useDatabaseStore.setState({
  historyStatus: 'unavailable',
  historyError: `New entries are kept only until you quit, because encrypted storage is unavailable: ${String(error)}`,
});

let savedQueryLoadStarted = false;
let savedQueryWriteQueue: Promise<void> = Promise.resolve();
let pendingSavedQueryWrites = 0;

export const hasPendingSavedQueryWrites = () => pendingSavedQueryWrites > 0;
export const waitForSavedQueryWrites = () => savedQueryWriteQueue;

let closingTabs = false;

const closesOnDatabaseSwitch = (tab: Tab) => tab.type === 'table' || tab.type === 'new_table';

async function reviewTabClose(ids: string[]) {
  await waitForSavedQueryWrites();
  for (const id of ids) {
    const state = useDatabaseStore.getState();
    const tab = state.tabs.find(item => item.id === id);
    const structureChanges = structureDraftChangeCount(id);
    if (tab && structureChanges > 0) {
      const action = await requestReview({ title: `Close ${tab.title}?`,
        description: `This tab has ${structureChanges} structure change${structureChanges === 1 ? '' : 's'} that ${structureChanges === 1 ? 'is' : 'are'} not applied.`,
        actions: [{ id: 'discard', label: 'Close and discard changes', destructive: true }],
      });
      if (action !== 'discard') return false;
      setStructureDraft(id, null);
    }
    const keyChanges = keyDraftChangeCount(id);
    if (tab && keyChanges > 0) {
      const action = await requestReview({ title: `Close ${tab.title}?`,
        description: `This tab has ${keyChanges} key change${keyChanges === 1 ? '' : 's'} that ${keyChanges === 1 ? 'is' : 'are'} not saved.`,
        actions: [{ id: 'discard', label: 'Close and discard changes', destructive: true }],
      });
      if (action !== 'discard') return false;
      setKeyDraft(id, null);
    }
    const documentChanges = documentDraftCount(id);
    if (tab && documentChanges > 0) {
      const action = await requestReview({ title: `Close ${tab.title}?`,
        description: `This tab has ${documentChanges} document change${documentChanges === 1 ? '' : 's'} that ${documentChanges === 1 ? 'is' : 'are'} not saved.`,
        actions: [{ id: 'discard', label: 'Close and discard changes', destructive: true }],
      });
      if (action !== 'discard') return false;
      setDocumentDrafts(id, null);
    }
    if (!tab || !isUnsavedQuery(tab, state.savedQueryStatus === 'ready' ? state.savedQueries : [])) continue;
    const action = await requestReview({ title: `Close ${tab.title}?`,
      description: 'This tab contains SQL that is not saved in the query library.',
      actions: [
        { id: 'discard', label: 'Close without saving', destructive: true },
        ...(state.savedQueryStatus === 'ready' ? [{ id: 'save', label: 'Save a copy and close' }] : []),
      ],
    });
    if (!action || useDatabaseStore.getState().tabs.find(item => item.id === id)?.query !== tab.query) return false;
    if (action === 'save') {
      const saved = state.saveSavedQuery({ name: tab.title.slice(0, 120), sql: tab.query || '',
        connectionId: tab.connectionId, database: tab.database });
      await waitForSavedQueryWrites();
      if (!saved || useDatabaseStore.getState().savedQueryStatus !== 'ready') throw new Error('SQL could not be saved. The tab was kept open.');
      state.updateTab(id, { savedQueryId: saved.id, title: saved.name });
    }
  }
  return true;
}

function queueSavedQueryWrite(queries: SavedQuery[]) {
  pendingSavedQueryWrites += 1;
  savedQueryWriteQueue = savedQueryWriteQueue.then(async () => {
    if (useDatabaseStore.getState().savedQueryStatus !== 'ready') return;
    await invoke('save_saved_queries', { queries: { version: 1, queries } });
  }).catch(error => {
    useDatabaseStore.setState({
      savedQueryStatus: 'unavailable',
      savedQueryError: `Saved queries are session-only because encrypted storage could not be written: ${String(error)}`,
    });
  }).finally(() => { pendingSavedQueryWrites -= 1; });
}

export const useDatabaseStore = create<DatabaseState>((set, get) => ({
  activeConnectionId: null,
  openConnectionIds: [],
  selectedConnectionId: null,
  activeDatabase: null,
  activeTable: null,
  activeDatabases: {},
  activeTables: {},
  savedConnections: loadConnectionsFromStorage(),
  sidebarItems: {},
  sidebarErrors: {},
  redisKeyspaces: {},
  redisKeyspaceErrors: {},
  mongoDatabases: {},
  mongoDatabaseErrors: {},
  mongoCollections: {},
  mongoCollectionErrors: {},
  mongoSelection: {},
  newKeyRequest: null,
  sidebarSettings: {},
  sidebarSchemas: loadSidebarSchemasFromStorage(),
  pinnedItems: {},
  databases: [],
  showDbName: true,
  showConnectionName: true,
  tabs: [],
  closedTabs: [],
  tabCloseNotice: null,
  dismissTabCloseNotice: () => set({ tabCloseNotice: null }),
  activeTabId: null,
  activeTabIds: {},
  queryEditorFocusRequest: null,
  queryHistory: [],
  historyStatus: 'loading',
  historyError: null,
  historyPaused: isHistoryPaused(),
  savedQueries: [],
  savedQueryStatus: 'loading',
  savedQueryError: null,
  refreshTrigger: 0,
  showConnectionModal: false,
  showDatabaseSelector: false,
  showImportDialog: false,
  showExportDialog: false,
  safeMode: 'Silent',
  activePanels: {
    sidebar: true,
    right: false,
    console: false,
  },
  prefilledConfig: null,
  connectionModalMode: 'manual',
  showConnectionSelector: false,
  sidebarSearchTerm: '',
  sidebarViewMode: 'items',
  themePreference: initialThemePreference,
  resolvedTheme: resolveThemePreference(initialThemePreference),
  appearanceSettings: loadAppearanceSettingsFromStorage(),
  showPreferences: false,
  preferencesSection: 'appearance',
  appearancePreferencesScope: 'sqlEditor',

  setThemePreference: (themePreference) => {
    saveThemePreferenceToStorage(themePreference);
    set({ themePreference });
  },
  setResolvedTheme: (resolvedTheme) => set({ resolvedTheme }),
  updateSqlEditorAppearance: (updates) => set((state) => {
    const appearanceSettings = {
      ...state.appearanceSettings,
      sqlEditor: {
        ...state.appearanceSettings.sqlEditor,
        ...updates,
        syntaxColors: {
          ...state.appearanceSettings.sqlEditor.syntaxColors,
          ...(updates.syntaxColors || {}),
        },
      },
    };

    saveAppearanceSettingsToStorage(appearanceSettings);
    return { appearanceSettings };
  }),
  updateDataTableAppearance: (updates) => set((state) => {
    const appearanceSettings = {
      ...state.appearanceSettings,
      dataTable: {
        ...state.appearanceSettings.dataTable,
        ...updates,
        statusColors: {
          ...state.appearanceSettings.dataTable.statusColors,
          ...(updates.statusColors || {}),
        },
      },
    };

    saveAppearanceSettingsToStorage(appearanceSettings);
    return { appearanceSettings };
  }),
  updateSidebarAppearance: (updates) => set((state) => {
    const appearanceSettings = {
      ...state.appearanceSettings,
      sidebars: {
        ...state.appearanceSettings.sidebars,
        ...updates,
      },
    };

    saveAppearanceSettingsToStorage(appearanceSettings);
    return { appearanceSettings };
  }),
  resetAppearanceScope: (scope) => set((state) => {
    const appearanceSettings = {
      ...state.appearanceSettings,
      [scope]: getAppearanceScopeDefaults(scope),
    } as AppearanceSettings;

    saveAppearanceSettingsToStorage(appearanceSettings);
    return { appearanceSettings };
  }),
  resetAllAppearanceSettings: () => {
    saveThemePreferenceToStorage(DEFAULT_THEME_PRESET);
    saveAppearanceSettingsToStorage(DEFAULT_APPEARANCE_SETTINGS);
    set({
      themePreference: DEFAULT_THEME_PRESET,
      resolvedTheme: resolveThemePreference(DEFAULT_THEME_PRESET),
      appearanceSettings: mergeAppearanceSettings(DEFAULT_APPEARANCE_SETTINGS),
    });
  },
  setAppearancePreferencesScope: (scope) => set({ appearancePreferencesScope: scope }),
  openAppearancePreferences: (scope) => set((state) => ({
    showPreferences: true,
    preferencesSection: 'appearance',
    appearancePreferencesScope: scope || state.appearancePreferencesScope,
  })),
  openAiPreferences: () => set({ showPreferences: true, preferencesSection: 'ai' }),
  setPreferencesSection: (section) => set({ preferencesSection: section }),
  closePreferences: () => set({ showPreferences: false }),
  
  triggerRefresh: (metadataChanged = false) => {
    const connectionId = get().activeConnectionId;
    if (metadataChanged && connectionId) tableStructureCache.invalidate(connectionId);
    set((state) => ({
      refreshTrigger: state.refreshTrigger + 1,
      tabs: metadataChanged ? state.tabs.map(tab => tab.connectionId === connectionId
        ? { ...tab, tableStructure: undefined } : tab) : state.tabs,
    }));
    if (metadataChanged) get().refreshSidebar();
  },
  refreshSidebar: () => {
    const { activeConnectionId, fetchSidebarItems } = get();
    if (activeConnectionId) {
      const request = sidebarRequests.get(activeConnectionId);
      if (!request) {
        void fetchSidebarItems(activeConnectionId);
      } else if (!queuedSidebarRefreshes.has(activeConnectionId)) {
        const id = activeConnectionId;
        queuedSidebarRefreshes.add(id);
        void request.then(() => {
          queuedSidebarRefreshes.delete(id);
          if (get().activeConnectionId === id) void get().fetchSidebarItems(id);
        });
      }
    }
  },
  setShowConnectionModal: (show) => set({ showConnectionModal: show }),
  setShowConnectionSelector: (show) => set({ showConnectionSelector: show }),
  setShowDatabaseSelector: (show) => set((state) => ({ showDatabaseSelector: show
    && !state.savedConnections.some(conn => conn.id === state.activeConnectionId && isReadOnlyPreview(conn.type)) })),
  setShowImportDialog: (show) => set({ showImportDialog: show }),
  setShowExportDialog: (show) => set({ showExportDialog: show }),
  setSidebarViewMode: (mode) => set({ sidebarViewMode: mode }),

  addToHistory: (item) => {
    if (get().historyPaused) return;
    const queryHistory = limitHistory([{ ...item, id: uuidv4(), timestamp: Date.now() }, ...get().queryHistory]);
    set({ queryHistory });
    if (get().historyStatus === 'ready') saveHistory(queryHistory, historyFailed);
  },

  loadQueryHistory: async () => {
    if (historyLoadStarted) return;
    historyLoadStarted = true;
    try {
      const saved = await loadHistory();
      const isNew = get().queryHistory.length > 0;
      const queryHistory = limitHistory([...get().queryHistory, ...saved]);
      set({ queryHistory, historyStatus: 'ready', historyError: null });
      if (isNew) saveHistory(queryHistory, historyFailed);
    } catch (error) {
      historyFailed(error);
    }
  },

  clearQueryHistory: async () => {
    const choice = await requestReview({ title: 'Clear query history?',
      description: 'This deletes every entry on this computer. Saved queries and open tabs stay.',
      actions: [{ id: 'clear', label: 'Clear History', destructive: true }] });
    if (choice !== 'clear') return;
    set({ queryHistory: [] });
    try {
      await clearHistory();
      set({ historyStatus: 'ready', historyError: null });
    } catch (error) {
      set({ historyStatus: 'unavailable', historyError: `The history could not be deleted: ${String(error)}` });
    }
  },

  setHistoryPaused: (historyPaused) => {
    storeHistoryPaused(historyPaused);
    set({ historyPaused });
  },

  loadSavedQueries: async () => {
    if (savedQueryLoadStarted) return;
    savedQueryLoadStarted = true;
    try {
      const stored = await invoke<unknown>('load_saved_queries');
      set({ savedQueries: parseSavedQueries(stored), savedQueryStatus: 'ready', savedQueryError: null });
    } catch (error) {
      set({
        savedQueryStatus: 'unavailable',
        savedQueryError: `Saved queries are session-only because encrypted storage could not be read: ${String(error)}`,
      });
    }
  },

  saveSavedQuery: (query) => {
    const name = query.name.trim();
    const connection = get().savedConnections.find(saved => saved.id === query.connectionId);
    if (get().savedQueryStatus === 'loading' || !name || name.length > 120
      || !query.sql.trim() || query.sql.length > 1_000_000 || !connection) return null;
    const item: SavedQuery = { ...query, id: query.id || uuidv4(), name,
      targetFingerprint: connectionTargetFingerprint(connection), updatedAt: Date.now() };
    const next = upsertSavedQuery(get().savedQueries, item);
    set({ savedQueries: next });
    if (get().savedQueryStatus === 'ready') queueSavedQueryWrite(next);
    return next.find(saved => saved.id === item.id) || null;
  },

  renameSavedQuery: (id, name) => {
    if (get().savedQueryStatus === 'loading' || !name.trim() || name.trim().length > 120) return;
    const next = renameSavedQuery(get().savedQueries, id, name);
    set({ savedQueries: next, tabs: get().tabs.map(tab => tab.savedQueryId === id ? { ...tab, title: name.trim() } : tab) });
    if (get().savedQueryStatus === 'ready') queueSavedQueryWrite(next);
  },

  deleteSavedQuery: (id) => {
    if (get().savedQueryStatus === 'loading') return;
    const next = removeSavedQuery(get().savedQueries, id);
    set({ savedQueries: next, tabs: get().tabs.map(tab => tab.savedQueryId === id ? { ...tab, savedQueryId: undefined } : tab) });
    if (get().savedQueryStatus === 'ready') queueSavedQueryWrite(next);
  },

  setActiveConnection: (id) => set((state) => {
    const conn = state.savedConnections.find(c => c.id === id);
    const openIds = id ? (state.openConnectionIds.includes(id) ? state.openConnectionIds : [...state.openConnectionIds, id]) : state.openConnectionIds;
    
    // Restore connection-specific database and table context
    const restoredDb = id ? state.activeDatabases[id] || conn?.database || null : null;
    const restoredTable = id ? state.activeTables[id] || null : null;
    const restoredTabId = id ? state.activeTabIds[id] || null : null;

    if (id) useDatabaseStore.getState().fetchSidebarItems(id);

    return { 
      activeConnectionId: id,
      selectedConnectionId: id,
      openConnectionIds: openIds,
      activeDatabase: restoredDb,
      activeTable: restoredTable,
      activeTabId: restoredTabId,
      queryEditorFocusRequest: null,
      safeMode: conn?.safetyMode || 'Silent',
      databases: [],
      tabs: state.tabs,
    };
  }),

  connect: async (conn, credentials) => {
    try {
      const remember = credentials?.remember ?? conn.rememberCredentials ?? false;
      const initialDatabase = (isReadOnlyPreview(conn.type) ? conn.database : get().activeDatabases[conn.id] || conn.database)
        || (conn.type === 'Postgres' ? 'postgres' : null);
      const config = {
        id: conn.id,
        name: conn.name,
        db_type: conn.type,
        host: conn.host || null,
        port: conn.port || null,
        username: conn.username || null,
        database: initialDatabase,
        ssl_enabled: conn.ssl_enabled || false,
        ssl_mode: conn.ssl_mode || 'prefer',
        ssl_ca_path: conn.ssl_ca_path || null,
        ssl_cert_path: conn.ssl_cert_path || null,
        ssl_key_path: conn.ssl_key_path || null,
        ssh_enabled: conn.ssh_enabled || false,
        ssh_host: conn.ssh_host || null,
        ssh_port: conn.ssh_port || null,
        ssh_username: conn.ssh_username || null,
        ssh_auth_method: conn.ssh_auth_method || 'password',
        ssh_password: sshSecretToSend(conn.ssh_auth_method, credentials?.sshPassword, Boolean(remember && conn.rememberCredentials)),
        ssh_private_key_path: conn.ssh_private_key_path || null,
        ssh_host_fingerprint: conn.ssh_host_fingerprint || null,
        environment: conn.environment || 'local',
        color_tag: conn.color || 'blue',
        safety_mode: isReadOnlyPreview(conn.type) ? 'Safe' : conn.safetyMode || 'Silent',
        ai_enabled: isReadOnlyPreview(conn.type) ? false : conn.aiEnabled ?? null,
        mongo: conn.type === 'MongoDb' ? conn.mongo ?? null : null,
      };
      await invoke('connect', {
        config,
        password: credentials?.password === '' && remember && conn.rememberCredentials
          ? null : credentials?.password ?? null,
        rememberCredentials: remember,
        clearCredentials: Boolean(conn.rememberCredentials) && !remember,
      });
      if (remember !== Boolean(conn.rememberCredentials)) {
        get().updateConnection(conn.id, { rememberCredentials: remember });
      }
      set((state) => ({
        activeDatabases: { ...state.activeDatabases, [conn.id]: initialDatabase },
      }));
      
      // Close any connection selection modals
      set({ showConnectionSelector: false });
      
      // Select the connection and fetch metadata
      useDatabaseStore.getState().selectConnection(conn.id);
    } catch (err) {
      if (String(err).includes('CREDENTIAL_STORAGE_FAILED')) {
        await get().closeConnectionFromRail(conn.id, true);
      }
      console.error('Connection failed:', err);
      throw err;
    }
  },

  selectConnection: (id) => {
    set((state) => {
      const conn = state.savedConnections.find(c => c.id === id);
      const restoredDb = state.activeDatabases[id] || conn?.database || null;
      const restoredTable = state.activeTables[id] || null;
      const restoredTabId = state.activeTabIds[id] || null;

      const newOpenIds = state.openConnectionIds.includes(id) 
        ? state.openConnectionIds 
        : [...state.openConnectionIds, id];

      return { 
        selectedConnectionId: id, 
        activeConnectionId: id,
        activeDatabase: restoredDb,
        activeTable: restoredTable,
        activeTabId: restoredTabId,
        queryEditorFocusRequest: null,
        safeMode: conn?.safetyMode || 'Silent',
        openConnectionIds: newOpenIds,
        showConnectionSelector: false // Ensure it's closed
      };
    });
    // Ensure sidebar items are loaded for this connection
    useDatabaseStore.getState().fetchSidebarItems(id);
  },

  closeConnectionFromRail: async (id, alreadyDisconnected = false) => {
    const tabs = get().tabs.filter(tab => tab.connectionId === id);
    if (!alreadyDisconnected) {
      if (!await resolveOpenTransactions(tabs, 'Disconnecting')) return;
      await invoke('disconnect', { connectionId: id });
    }
    useTransactionStore.getState().forget(tabs.map(tab => tab.id));
    tableStructureCache.invalidate(id);
    set((state) => {
      const without = <T,>(record: Record<string, T>) => Object.fromEntries(Object.entries(record).filter(([key]) => key !== id));
      // The load errors go too: a tab fetches collections only while there is no error, so a kept one would outlive a reconnect.
      return {
        mongoDatabases: without(state.mongoDatabases), mongoCollections: without(state.mongoCollections), mongoSelection: without(state.mongoSelection),
        mongoDatabaseErrors: without(state.mongoDatabaseErrors), mongoCollectionErrors: without(state.mongoCollectionErrors),
      };
    });
    get().tabs.filter(tab => tab.connectionId === id).forEach(tab => tablePageCache.dropTab(tab.id));
    set((state) => {
    const newOpenIds = state.openConnectionIds.filter(oid => oid !== id);
    let newSelectedId = state.selectedConnectionId;
    
    if (newSelectedId === id) {
      newSelectedId = newOpenIds.length > 0 ? newOpenIds[newOpenIds.length - 1] : null;
    }

    // Restore context for the new active connection
    const conn = state.savedConnections.find(c => c.id === newSelectedId);
    const restoredDb = newSelectedId ? state.activeDatabases[newSelectedId] || conn?.database || null : null;
    const restoredTable = newSelectedId ? state.activeTables[newSelectedId] || null : null;
    const restoredTabId = newSelectedId ? state.activeTabIds[newSelectedId] || null : null;

    if (newSelectedId) useDatabaseStore.getState().fetchSidebarItems(newSelectedId);

    return { 
      openConnectionIds: newOpenIds,
      tabs: state.tabs.map(tab => tab.connectionId === id && tab.type === 'table'
        ? { ...tab, rows: undefined, rowsIdentity: undefined, totalRows: undefined }
        : tab),
      selectedConnectionId: newSelectedId,
      activeConnectionId: newSelectedId,
      activeDatabase: restoredDb,
      activeTable: restoredTable,
      activeTabId: restoredTabId,
      safeMode: conn?.safetyMode || 'Silent',
      databases: []
    };
    });
  },

  fetchSidebarItems: async (id) => {
    // Tables, views and routines exist only on connections with SQL.
    if (!connectionUsesSql(get().savedConnections, id)) return;
    const existing = sidebarRequests.get(id);
    if (existing) return existing;
    const request = invoke<SidebarItem[]>('get_sidebar_items', { connectionId: id })
      .then(items => set((state) => ({
        sidebarItems: { ...state.sidebarItems, [id]: items },
        sidebarSettings: {
          ...state.sidebarSettings,
          [id]: state.sidebarSettings[id] || { showFunctions: true, showRecent: true, showSystem: false }
        }
      })))
      .catch(err => set((state) => ({
        sidebarErrors: { ...state.sidebarErrors, [id]: String(err) || 'Unknown error' },
      })))
      .finally(() => {
        if (sidebarRequests.get(id) === request) sidebarRequests.delete(id);
      });
    sidebarRequests.set(id, request);
    if (get().sidebarErrors[id]) {
      set((state) => ({ sidebarErrors: { ...state.sidebarErrors, [id]: undefined } }));
    }
    return request;
  },

  fetchRedisKeyspace: async (id) => {
    set((state) => ({ redisKeyspaceErrors: { ...state.redisKeyspaceErrors, [id]: undefined } }));
    try {
      const keyspace = await invoke<Keyspace>('get_redis_keyspace', { connectionId: id });
      set((state) => ({ redisKeyspaces: { ...state.redisKeyspaces, [id]: keyspace } }));
    } catch (error) {
      set((state) => ({ redisKeyspaceErrors: { ...state.redisKeyspaceErrors, [id]: String(error) || 'Unknown error' } }));
    }
  },

  fetchMongoDatabases: async (id) => {
    set((state) => ({ mongoDatabaseErrors: { ...state.mongoDatabaseErrors, [id]: undefined } }));
    try {
      const databases = await invoke<string[]>('get_databases', { connectionId: id });
      set((state) => ({ mongoDatabases: { ...state.mongoDatabases, [id]: databases } }));
    } catch (error) {
      set((state) => ({ mongoDatabaseErrors: { ...state.mongoDatabaseErrors, [id]: String(error) || 'Unknown error' } }));
    }
  },

  fetchMongoCollections: async (id, db) => {
    const setError = (error: string | undefined) => set((state) => ({
      mongoCollectionErrors: { ...state.mongoCollectionErrors, [id]: { ...state.mongoCollectionErrors[id], [db]: error } },
    }));
    setError(undefined);
    try {
      const collections = await invoke<CollectionInfo[]>('mongo_collections', { connectionId: id, database: db });
      set((state) => ({ mongoCollections: { ...state.mongoCollections, [id]: { ...state.mongoCollections[id], [db]: collections } } }));
    } catch (error) {
      setError(String(error) || 'Unknown error');
    }
  },

  // One documents tab per collection. It carries its own database, so the switch that follows only moves the toolbar.
  openCollection: async (connectionId, db, collection, query) => {
    if (get().activeConnectionId !== connectionId) get().selectConnection(connectionId);
    set((state) => ({ mongoSelection: { ...state.mongoSelection, [connectionId]: { db, collection } } }));
    const existing = findDocumentsTab(get().tabs, connectionId, db, collection);
    // The query is set before the tab shows, since a documents tab reads it when it opens.
    if (existing && query) get().updateTab(existing.id, { docQuery: { ...DEFAULT_DOC_QUERY, ...existing.docQuery, ...query } });
    if (existing) get().setActiveTabId(existing.id);
    else get().openTab({ ...documentsTab(connectionId, db, collection), ...(query ? { docQuery: { ...DEFAULT_DOC_QUERY, ...query } } : {}) });
    await get().setActiveDatabase(db);
  },

  // One keys tab per connection and database. It carries its own database, so the switch that follows only moves the toolbar.
  openKeysTab: async (connectionId, db, options) => {
    const database = String(db);
    if (get().activeConnectionId !== connectionId) get().setActiveConnection(connectionId);
    const existing = get().tabs.find(tab => tab.type === 'keys' && tab.connectionId === connectionId && tab.database === database);
    if (existing) get().setActiveTabId(existing.id);
    else get().openTab({ type: 'keys', title: databaseLabel(db), connectionId, database, keyPattern: '*' });
    if (options?.newKey) set({ newKeyRequest: get().activeTabId });
    await get().setActiveDatabase(database);
  },

  setSidebarSchema: (connId, schema) => set((state) => {
    const sidebarSchemas = { ...state.sidebarSchemas, [connId]: schema };
    saveSidebarSchemasToStorage(sidebarSchemas);
    return { sidebarSchemas };
  }),

  toggleSidebarSetting: (connId, setting) => set((state) => ({
    sidebarSettings: {
      ...state.sidebarSettings,
      [connId]: {
        ...state.sidebarSettings[connId],
        [setting]: !state.sidebarSettings[connId][setting]
      }
    }
  })),

  togglePinnedItem: (connId, itemName) => set((state) => {
    const currentPinned = state.pinnedItems[connId] || [];
    const newPinned = currentPinned.includes(itemName)
      ? currentPinned.filter(i => i !== itemName)
      : [...currentPinned, itemName];
    return {
      pinnedItems: { ...state.pinnedItems, [connId]: newPinned }
    };
  }),

  setShowDbName: (show) => set({ showDbName: show }),
  setShowConnectionName: (show) => set({ showConnectionName: show }),
  setActiveDatabase: async (db) => {
    const { activeConnectionId, activeDatabase } = useDatabaseStore.getState();
    if (db === activeDatabase) return;
    if (activeConnectionId && db) {
      const tabs = get().tabs.filter(tab => tab.connectionId === activeConnectionId);
      if (!await resolveOpenTransactions(tabs, 'Switching the database')) return;
      // Table and New table tabs belong to the old database and close on switch: unapplied structure edits would go with them.
      const closing = tabs.filter(closesOnDatabaseSwitch);
      const structureChanges = closing.reduce((count, tab) => count + structureDraftChangeCount(tab.id), 0);
      if (structureChanges > 0) {
        const action = await requestReview({ title: `Switch to ${db}?`,
          description: `Open tabs have ${structureChanges} structure change${structureChanges === 1 ? '' : 's'} that ${structureChanges === 1 ? 'is' : 'are'} not applied. Switching closes those tabs.`,
          actions: [{ id: 'discard', label: 'Switch and discard changes', destructive: true }],
        });
        if (action !== 'discard') return;
      }
      await invoke('switch_database', { connectionId: activeConnectionId, dbName: db });
      useDatabaseStore.getState().fetchSidebarItems(activeConnectionId);
    }

    set((state) => {
      if (activeConnectionId && state.activeConnectionId !== activeConnectionId) {
        return { activeDatabases: { ...state.activeDatabases, [activeConnectionId]: db } };
      }
      // Close tabs related to tables of the previous database for this connection
      const newTabs = state.tabs.filter(t => !closesOnDatabaseSwitch(t) || t.connectionId !== state.activeConnectionId);
      state.tabs.filter(t => !newTabs.includes(t)).forEach(t => setStructureDraft(t.id, null));
      
      let newActiveTabId = state.activeTabId;
      if (newActiveTabId && !newTabs.find(t => t.id === newActiveTabId)) {
        newActiveTabId = newTabs.length > 0 ? newTabs[newTabs.length - 1].id : null;
      }

      const activeConnId = state.activeConnectionId;
      const newActiveDatabases = activeConnId ? { ...state.activeDatabases, [activeConnId]: db } : state.activeDatabases;
      const newActiveTables = activeConnId ? { ...state.activeTables, [activeConnId]: null } : state.activeTables;

      return { 
        activeDatabase: db, 
        activeTable: null,
        activeDatabases: newActiveDatabases,
        activeTables: newActiveTables,
        tabs: newTabs,
        activeTabId: newActiveTabId
      };
    });
  },
  setDatabases: (dbs) => set({ databases: dbs }),
  setSafeMode: async (mode) => {
    const connectionId = get().activeConnectionId;
    if (!connectionId) return;
    if (mode === 'Safe' && !await resolveOpenTransactions(
      get().tabs.filter(tab => tab.connectionId === connectionId), 'Turning on read-only protection')) return;
    await invoke('set_connection_safety_mode', { connectionId, mode });
    set((state) => {
      const savedConnections = state.savedConnections.map(connection =>
        connection.id === connectionId ? { ...connection, safetyMode: mode } : connection
      );
      saveConnectionsToStorage(savedConnections);
      return {
        savedConnections,
        safeMode: state.activeConnectionId === connectionId ? mode : state.safeMode,
      };
    });
  },
  togglePanel: (panel) => set((state) => ({
    activePanels: {
      ...state.activePanels,
      [panel]: !state.activePanels[panel]
    }
  })),
  activeSchema: null, // Placeholder if still needed for UI
  setActiveSchema: (schema) => set({ activeSchema: schema }),
  setActiveTable: (table) => set((state) => {
    const activeConnId = state.activeConnectionId;
    const newActiveTables = activeConnId ? { ...state.activeTables, [activeConnId]: table } : state.activeTables;
    return {
      activeTable: table,
      activeTables: newActiveTables
    };
  }),
  addConnection: (conn) => set((state) => {
    const newConnections = [...state.savedConnections, conn];
    saveConnectionsToStorage(newConnections);
    return { savedConnections: newConnections };
  }),

  importConnections: (profiles) => {
    const saved = get().savedConnections;
    const additions = newBulkConnectionProfiles(profiles, saved).map(({ type, host, port, username, database, ssl_mode, mongo, ssl_ca_path, ssl_cert_path }): SavedConnection => ({
      id: uuidv4(),
      name: type === 'Redis' ? `Redis @ ${host}` : type === 'MongoDb' ? `MongoDB @ ${host}` : database ? `${database} @ ${host}` : `${username} @ ${host}`,
      type, host, port, username, database, ssl_mode,
      ...(mongo ? { mongo } : {}),
      ...(ssl_ca_path ? { ssl_ca_path } : {}),
      ...(ssl_cert_path ? { ssl_cert_path } : {}),
      ssl_enabled: ssl_mode !== 'disable',
      color: 'blue',
      safetyMode: 'Alert',
      aiEnabled: false,
      rememberCredentials: false,
    }));
    if (!additions.length) return 0;
    const savedConnections = [...saved, ...additions];
    saveConnectionsToStorage(savedConnections);
    set({ savedConnections });
    return additions.length;
  },

  updateConnection: (id, updates) => set((state) => {
    const previous = state.savedConnections.find(connection => connection.id === id);
    const targetChanged = previous && connectionTargetChanged(previous, { ...previous, ...updates });
    const newConnections = state.savedConnections.map(c =>
      c.id === id ? { ...c, ...updates } : c
    );
    saveConnectionsToStorage(newConnections);
    if (!targetChanged) return {
      savedConnections: newConnections,
      safeMode: state.activeConnectionId === id && updates.safetyMode
        ? updates.safetyMode : state.safeMode,
    };
    const database = updates.database || null;
    return {
      savedConnections: newConnections,
      activeDatabases: { ...state.activeDatabases, [id]: database },
      activeTables: { ...state.activeTables, [id]: null },
      activeTabIds: { ...state.activeTabIds, [id]: null },
      activeDatabase: state.activeConnectionId === id ? database : state.activeDatabase,
      activeTable: state.activeConnectionId === id ? null : state.activeTable,
      activeTabId: state.activeConnectionId === id ? null : state.activeTabId,
    };
  }),

  removeConnection: async (id) => {
    if (closingTabs) return;
    const connection = get().savedConnections.find(item => item.id === id);
    if (!connection) return;
    const assertNoDrafts = () => {
      const recovery = useRecoveryStore.getState();
      if (recovery.status === 'loading' || recovery.draftError) throw new Error('Pending row drafts could not be checked. Nothing was deleted.');
      if (recovery.drafts.some(draft => draft.change_count > 0 && parseRowDraftContext(draft.context)?.[0] === id)) {
        throw new Error('Review and commit or discard pending row edits before deleting this connection.');
      }
    };
    closingTabs = true;
    try {
      await waitForRowDraftWrites();
      assertNoDrafts();
      const tabs = get().tabs.filter(tab => tab.connectionId === id);
      if (await requestReview({ title: `Delete ${connection.name}?`,
        description: `This disconnects the connection, closes ${tabs.length} tab(s), and removes its saved profile and keychain passwords. You will review unsaved SQL before deletion. Saved queries remain available to copy from another connection's Saved sidebar. The server database or local database file is not deleted.`,
        actions: [{ id: 'delete', label: 'Continue to delete', destructive: true }],
      }) !== 'delete') return;
      if (!await reviewTabClose(tabs.map(tab => tab.id))) return;
      if (!await resolveOpenTransactions(tabs, 'Deleting the connection')) return;
      assertNoDrafts();
      if (get().tabs.some(tab => tab.connectionId === id && !tabs.some(original => original.id === tab.id && original.query === tab.query))) {
        throw new Error('The connection tabs changed during review. Nothing was deleted.');
      }
      await invoke('forget_connection', { connectionId: id });
      await get().closeConnectionFromRail(id, true);
      set(state => {
        const savedConnections = state.savedConnections.filter(c => c.id !== id);
        saveConnectionsToStorage(savedConnections);
        const activeTabIds = { ...state.activeTabIds };
        delete activeTabIds[id];
        const sidebarSchemas = { ...state.sidebarSchemas };
        delete sidebarSchemas[id];
        saveSidebarSchemasToStorage(sidebarSchemas);
        return { savedConnections, activeTabIds, sidebarSchemas, tabs: state.tabs.filter(tab => tab.connectionId !== id),
          closedTabs: state.closedTabs.filter(tab => tab.connectionId !== id) };
      });
    } finally { closingTabs = false; }
  },

  openTab: (tabData, options) => set((state) => {
    const database = tabData.database || state.activeDatabases[tabData.connectionId] || state.savedConnections.find(c => c.id === tabData.connectionId)?.database;
    // If it's a table tab and already open, just switch to it
    if (tabData.type === 'table' && !options?.forceNew) {
      const existing = state.tabs.find(t => t.type === 'table' && t.tableName === tabData.tableName && t.connectionId === tabData.connectionId && t.database === database);
      if (existing) {
        const newActiveTabIds = { ...state.activeTabIds, [tabData.connectionId]: existing.id };
        return { 
          activeTabId: existing.id, 
          activeTable: tabData.tableName,
          activeTabIds: newActiveTabIds
        };
      }
    }

    const id = uuidv4();
    const newTab: Tab = { 
      ...tabData, 
      id,
      database,
      pageSize: 100,
      offset: 0,
      totalRows: 0,
      filters: tabData.filters || [],
      isFilterVisible: tabData.isFilterVisible || false
    };

    const newTabs = [...state.tabs, newTab];
    const newActiveTabIds = { ...state.activeTabIds, [tabData.connectionId]: id };

    return { 
      tabs: newTabs, 
      activeTabId: id,
      activeTabIds: newActiveTabIds,
      activeTable: tabData.type === 'table' ? (tabData.tableName || state.activeTable) : null
    };
  }),

  openToolbarQueryTab: () => {
    const state = get();
    const connectionId = state.activeConnectionId;
    if (!connectionId) return;
    const database = state.activeDatabase || state.activeDatabases[connectionId]
      || state.savedConnections.find(connection => connection.id === connectionId)?.database || null;
    const existing = findToolbarQueryTab(state.tabs, connectionId, database, state.activeTabId);
    if (existing) {
      state.setActiveTabId(existing.id);
    } else {
      const type = state.savedConnections.find(connection => connection.id === connectionId)?.type;
      state.openTab({ type: 'query', title: queryTabTitle(engineModel(type)), connectionId, database: database || undefined, query: '' });
    }
    const tabId = get().activeTabId;
    if (tabId) set({ queryEditorFocusRequest: { tabId } });
  },

  closeTab: (id) => get().closeTabs([id]),
  closeTabs: async (ids) => {
    if (closingTabs) return;
    closingTabs = true;
    try {
      const closing = new Set(ids);
      const reviewed = get().tabs.filter(tab => closing.has(tab.id));
      if (!reviewed.length || !await reviewTabClose(ids)
        || !await resolveOpenTransactions(reviewed, reviewed.length === 1 ? 'Closing the tab' : 'Closing the tabs')) return;
      if (get().tabs.some(tab => closing.has(tab.id) && !reviewed.some(original => original.id === tab.id && original.query === tab.query))) {
        throw new Error('A tab changed during review. Nothing was closed.');
      }
      set(state => {
        const tabs = state.tabs.filter(tab => !closing.has(tab.id));
        const activeTabIds = { ...state.activeTabIds };
        for (const [connectionId, activeId] of Object.entries(activeTabIds)) {
          if (activeId && closing.has(activeId)) activeTabIds[connectionId] = tabs.filter(tab => tab.connectionId === connectionId).pop()?.id ?? null;
        }
        const activeTabId = state.activeTabId && closing.has(state.activeTabId)
          ? tabs.filter(tab => tab.connectionId === state.activeConnectionId).pop()?.id ?? null : state.activeTabId;
        for (const id of closing) tablePageCache.dropTab(id);
        const closed = state.tabs.filter(tab => closing.has(tab.id)).map(tab => ({ ...tab,
          rows: undefined, columns: undefined, rowsIdentity: undefined, stats: undefined, messages: undefined, totalRows: undefined, offset: 0,
        }));
        return { tabs, activeTabIds, activeTabId, activeTable: tabs.find(tab => tab.id === activeTabId)?.tableName ?? null,
          closedTabs: [...state.closedTabs, ...closed].slice(-10),
          queryEditorFocusRequest: null, tabCloseNotice: closed.length === 1 ? 'Tab closed' : `${closed.length} tabs closed` };
      });
      useTransactionStore.getState().forget([...closing]);
      for (const tab of reviewed) {
        if (tab.type === 'query') void invoke('close_query_session', { connectionId: tab.connectionId, sessionId: tab.id })
          .catch(error => console.error('Could not close the tab session:', error));
      }
    } catch (error) { set({ tabCloseNotice: String(error) }); }
    finally { closingTabs = false; }
  },

  reopenClosedTab: () => {
    if (closingTabs) return;
    const state = get();
    const tab = [...state.closedTabs].reverse().find(tab => tab.connectionId === state.activeConnectionId
      && (tab.database || '') === (state.activeDatabase || ''));
    if (!tab) return;
    set({ tabs: [...state.tabs, tab], closedTabs: state.closedTabs.filter(item => item.id !== tab.id), tabCloseNotice: null });
    state.setActiveTabId(tab.id);
    if (tab.type === 'query') set({ queryEditorFocusRequest: { tabId: tab.id } });
  },

  reorderTab: (sourceId, targetId, position) => set((state) => ({
    tabs: reorderTabs(state.tabs, sourceId, targetId, position)
  })),

  setActiveTabId: (id) => set((state) => {
    const tab = state.tabs.find(t => t.id === id);
    if (!tab) return state;

    const newActiveTabIds = { ...state.activeTabIds, [tab.connectionId]: id };

    return { 
      activeTabId: id,
      activeTabIds: newActiveTabIds,
      queryEditorFocusRequest: state.queryEditorFocusRequest?.tabId === id ? state.queryEditorFocusRequest : null,
      activeTable: tab.type === 'table' ? tab.tableName || null : state.activeTable
    };
  }),

  updateTab: (id, updates) => set((state) => ({
    tabs: state.tabs.map(t => t.id === id ? { ...t, ...updates } : t)
  })),
  restoreWorkspace: (snapshot) => set((state) => {
    if (state.activeConnectionId || state.tabs.length > 0) return state;
    return {
      tabs: snapshot.tabs,
      activeTabIds: {},
      activeDatabases: snapshot.activeDatabases,
    };
  }),
  setSelectedRow: (tabId, rowIndex) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? {
      ...t,
      selectedRowIndex: rowIndex,
      selectedRowIndices: rowIndex === null ? [] : [rowIndex],
    } : t)
  })),
  toggleSelectedRow: (tabId, rowIndex) => set((state) => ({
    tabs: state.tabs.map(t => {
      if (t.id !== tabId) return t;

      const currentSelection = t.selectedRowIndices?.length
        ? t.selectedRowIndices
        : t.selectedRowIndex === null || t.selectedRowIndex === undefined
          ? []
          : [t.selectedRowIndex];
      const isSelected = currentSelection.includes(rowIndex);
      const selectedRowIndices = isSelected
        ? currentSelection.filter(index => index !== rowIndex)
        : [...currentSelection, rowIndex].sort((a, b) => a - b);

      let selectedRowIndex = t.selectedRowIndex ?? null;
      if (!isSelected) {
        selectedRowIndex = rowIndex;
      } else if (selectedRowIndex === rowIndex) {
        selectedRowIndex = selectedRowIndices.length > 0 ? selectedRowIndices[selectedRowIndices.length - 1] : null;
      }

      return {
        ...t,
        selectedRowIndex,
        selectedRowIndices,
      };
    })
  })),

  // Filter actions implementation
  addFilter: (tabId, filter) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { 
      ...t, 
      filters: [...(t.filters || []), filter] 
    } : t)
  })),
  
  removeFilter: (tabId, filterId) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { 
      ...t, 
      filters: (t.filters || []).filter(f => f.id !== filterId) 
    } : t)
  })),
  
  updateFilter: (tabId, filterId, updates) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { 
      ...t, 
      filters: (t.filters || []).map(f => f.id === filterId ? { ...f, ...updates } : f) 
    } : t)
  })),
  
  toggleFilterBar: (tabId) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { 
      ...t, 
      isFilterVisible: !t.isFilterVisible 
    } : t)
  })),
  
  setFilters: (tabId, filters) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { ...t, filters } : t)
  })),

  // Sort actions
  setSortConfig: (tabId, config) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { ...t, sortConfig: config } : t)
  })),

  clearSort: (tabId) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { ...t, sortConfig: undefined } : t)
  })),

  // Column visibility actions
  toggleColumnVisibility: (tabId, column) => set((state) => ({
    tabs: state.tabs.map(t => {
      if (t.id !== tabId) return t;
      const hidden = t.hiddenColumns || [];
      const isHidden = hidden.includes(column);
      return {
        ...t,
        hiddenColumns: isHidden 
          ? hidden.filter(c => c !== column)
          : [...hidden, column]
      };
    })
  })),

  showAllColumns: (tabId) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { ...t, hiddenColumns: [] } : t)
  })),

  hideAllColumns: (tabId, columns) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { ...t, hiddenColumns: columns } : t)
  })),

  toggleColumnsPopover: (tabId) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { ...t, isColumnsPopoverVisible: !t.isColumnsPopoverVisible } : t)
  })),

  setViewMode: (tabId, mode) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { ...t, viewMode: mode } : t)
  })),

  setTableStructure: (tabId, structure) => set((state) => ({
    tabs: state.tabs.map(t => t.id === tabId ? { ...t, tableStructure: structure } : t)
  })),

  setPrefilledConfig: (config) => set({ prefilledConfig: config }),
  setConnectionModalMode: (mode) => set({ connectionModalMode: mode }),
  setSidebarSearchTerm: (term) => set({ sidebarSearchTerm: term }),
}));
