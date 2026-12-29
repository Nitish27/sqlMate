import { useEffect } from 'react';
import * as ContextMenu from '@radix-ui/react-context-menu';
import { Database, FolderOpen, KeyRound, Plus, RefreshCw, TerminalSquare } from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';
import { databaseLabel } from '../utils/redisKeys';

const menuItemClass = 'flex items-center gap-2 px-3 py-1.5 text-xs text-text-secondary outline-none focus:bg-accent focus:text-white cursor-default rounded-sm data-[disabled]:opacity-40';

/** The databases of a Redis connection and how many keys each holds. Keys themselves open in a tab. */
export const RedisSidebar = () => {
  const {
    selectedConnectionId, savedConnections, activeConnectionId, activeDatabase,
    redisKeyspaces, redisKeyspaceErrors, fetchRedisKeyspace, openKeysTab,
  } = useDatabaseStore();

  useEffect(() => {
    if (selectedConnectionId) void fetchRedisKeyspace(selectedConnectionId);
  }, [selectedConnectionId, fetchRedisKeyspace]);

  if (!selectedConnectionId) return null;
  const connection = savedConnections.find(saved => saved.id === selectedConnectionId);
  const keyspace = redisKeyspaces[selectedConnectionId];
  const error = redisKeyspaceErrors[selectedConnectionId];
  const refresh = () => void fetchRedisKeyspace(selectedConnectionId);
  const open = (index: number, newKey = false) => void openKeysTab(selectedConnectionId, index, { newKey }).catch(() => undefined);
  const readOnly = connection?.safetyMode === 'Safe';
  // A console keeps the database it was opened on, whatever the toolbar switches to later.
  const openConsole = (index: number) => {
    const { openTab, activeTabId } = useDatabaseStore.getState();
    openTab({ type: 'query', title: `Console ${databaseLabel(index)}`, connectionId: selectedConnectionId, database: String(index), query: '' });
    const tabId = useDatabaseStore.getState().activeTabId;
    if (tabId && tabId !== activeTabId) useDatabaseStore.setState({ queryEditorFocusRequest: { tabId } });
  };

  return (
    <div className="flex-1 flex flex-col min-h-0 bg-background">
      <div className="flex items-center gap-2 px-3 py-2">
        <KeyRound size={13} className="shrink-0 text-text-muted" />
        <span className="min-w-0 flex-1 truncate text-xs font-medium text-text-primary" title={connection?.name}>{connection?.name || 'Redis'}</span>
        <button type="button" onClick={refresh} aria-label="Refresh databases" title="Refresh"
          className="shrink-0 rounded p-1 text-text-muted hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent">
          <RefreshCw size={12} />
        </button>
      </div>

      {keyspace?.old_server && (
        <p role="status" className="mx-3 mb-2 rounded border border-amber-500/30 bg-amber-500/10 px-2 py-1.5 text-[11px] text-warning-text">
          Redis {keyspace.server_version} is older than 6.0. Some edits may fail.
        </p>
      )}

      <div className="flex-1 overflow-y-auto overflow-x-hidden py-1 custom-scrollbar" aria-label="Redis databases">
        {error ? (
          <div className="px-3 py-2 text-xs">
            <div role="alert">
              <div className="font-medium text-text-primary">Could not load databases</div>
              <p className="mt-1 break-words text-text-secondary">{error}</p>
            </div>
            <button type="button" onClick={refresh} className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface">
              Retry
            </button>
          </div>
        ) : !keyspace ? (
          <p role="status" className="px-3 py-2 text-xs text-text-secondary">Loading databases...</p>
        ) : keyspace.databases.map(database => {
          const active = activeConnectionId === selectedConnectionId && activeDatabase === String(database.index);
          return (
            <ContextMenu.Root key={database.index}>
              <ContextMenu.Trigger asChild>
                <button type="button" onClick={() => open(database.index)} aria-current={active ? 'true' : undefined}
                  title={`${databaseLabel(database.index)}: ${database.keys.toLocaleString()} keys, ${database.expires.toLocaleString()} with a time to live`}
                  className={`mx-2 flex w-[calc(100%-1rem)] items-center gap-2 rounded-md px-2 py-1 text-left text-xs transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-accent ${active ? 'bg-accent/20 font-medium text-accent' : 'text-text-secondary hover:bg-border'}`}>
                  <Database size={13} className="shrink-0 text-text-muted" />
                  <span className="min-w-0 flex-1 truncate">{databaseLabel(database.index)}</span>
                  <span className={`shrink-0 tabular-nums ${database.keys === 0 ? 'text-text-muted/50' : 'text-text-muted'}`}>{database.keys.toLocaleString()}</span>
                </button>
              </ContextMenu.Trigger>
              <ContextMenu.Portal>
                <ContextMenu.Content className="min-w-[180px] bg-sidebar border border-border-strong rounded-md overflow-hidden p-1 shadow-xl z-[100] animate-in fade-in zoom-in duration-100">
                  <ContextMenu.Item className={menuItemClass} onSelect={() => open(database.index)}>
                    <FolderOpen size={14} /><span>Open keys</span>
                  </ContextMenu.Item>
                  <ContextMenu.Item className={menuItemClass} disabled={readOnly} onSelect={() => open(database.index, true)}>
                    <Plus size={14} /><span>New key…</span>
                  </ContextMenu.Item>
                  <ContextMenu.Item className={menuItemClass} onSelect={() => openConsole(database.index)}>
                    <TerminalSquare size={14} /><span>Open console</span>
                  </ContextMenu.Item>
                </ContextMenu.Content>
              </ContextMenu.Portal>
            </ContextMenu.Root>
          );
        })}
      </div>
    </div>
  );
};
