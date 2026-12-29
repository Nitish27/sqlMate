import { useEffect, useMemo, useRef, useState } from 'react';
import * as ContextMenu from '@radix-ui/react-context-menu';
import { Braces, ChevronRight, Clock, Database, Eraser, Eye, FolderOpen, Layers, Paperclip, Plus, RefreshCw, Search, TerminalSquare, Trash2 } from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';
import { requestReview } from '../utils/actionReview';
import {
  collectionAction, collectionToOpen, confirmReview, filterTree, rowBlocks, rowNoun, writeBlock,
  type CollectionAction, type CollectionRow,
} from '../utils/mongoCollections';
import { planCollectionAction, runCollectionAction, wasCancelled } from '../utils/mongoWrites';
import { NewCollectionDialog } from './NewCollectionDialog';

const menuItemClass = 'flex items-center gap-2 px-3 py-1.5 text-xs text-text-secondary outline-none focus:bg-accent focus:text-white cursor-default rounded-sm data-[disabled]:opacity-40';
const menuClass = 'min-w-[190px] bg-sidebar border border-border-strong rounded-md overflow-hidden p-1 shadow-xl z-[100] animate-in fade-in zoom-in duration-100';
const rowClass = 'flex w-full items-center gap-1.5 rounded-md py-1 pr-2 text-left text-xs transition-colors focus:outline-none focus-visible:ring-1 focus-visible:ring-accent';

const rowIcon = (row: CollectionRow) =>
  row.bucket ? Paperclip : row.kind === 'view' ? Eye : row.kind === 'timeSeries' ? Clock : Braces;

/** A menu item that cannot run says why, in its tooltip. */
const MenuItem = ({ icon: Icon, label, blocked, destructive, onSelect }: {
  icon: typeof Braces; label: string; blocked?: string | null; destructive?: boolean; onSelect: () => void;
}) => (
  <ContextMenu.Item className={`${menuItemClass} ${destructive ? 'text-danger-text' : ''}`} disabled={Boolean(blocked)} onSelect={onSelect} title={blocked ?? undefined}>
    <Icon size={14} /><span>{label}</span>
  </ContextMenu.Item>
);

/** The databases of a MongoDB connection, each opening to its collections. */
export const DocumentSidebar = () => {
  const {
    selectedConnectionId, savedConnections, activeConnectionId, activeDatabase,
    mongoDatabases, mongoDatabaseErrors, mongoCollections, mongoCollectionErrors, mongoSelection,
    fetchMongoDatabases, fetchMongoCollections, openCollection,
  } = useDatabaseStore();
  const [expanded, setExpanded] = useState<Set<string>>(new Set());
  const [filter, setFilter] = useState('');
  const [newCollection, setNewCollection] = useState<{ database: string | null } | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const opened = useRef<string | null>(null);

  const connectionId = selectedConnectionId;
  const connection = savedConnections.find(saved => saved.id === connectionId);
  const databases = connectionId ? mongoDatabases[connectionId] : undefined;
  const collections = useMemo(() => (connectionId && mongoCollections[connectionId]) || {}, [connectionId, mongoCollections]);
  const errors = (connectionId && mongoCollectionErrors[connectionId]) || {};
  const selection = connectionId ? mongoSelection[connectionId] : undefined;
  const readOnly = connection?.safetyMode === 'Safe';
  const currentDatabase = activeConnectionId === connectionId ? activeDatabase : null;

  useEffect(() => {
    setExpanded(new Set());
    setFilter('');
    setActionError(null);
    opened.current = null;
    if (connectionId) void fetchMongoDatabases(connectionId);
  }, [connectionId, fetchMongoDatabases]);

  // The current database starts open, once per connection.
  useEffect(() => {
    if (!connectionId || !databases || opened.current === connectionId) return;
    opened.current = connectionId;
    const start = currentDatabase ?? connection?.database;
    if (start && databases.includes(start)) {
      setExpanded(new Set([start]));
      void fetchMongoCollections(connectionId, start);
    }
  }, [connectionId, databases, currentDatabase, connection?.database, fetchMongoCollections]);

  const tree = useMemo(() => filterTree(databases ?? [], collections, filter), [databases, collections, filter]);

  if (!connectionId) return null;

  const toggle = (db: string) => {
    const open = !expanded.has(db);
    setExpanded(current => {
      const next = new Set(current);
      if (open) next.add(db); else next.delete(db);
      return next;
    });
    if (open && !collections[db]) void fetchMongoCollections(connectionId, db);
  };

  const refresh = () => {
    void fetchMongoDatabases(connectionId);
    expanded.forEach(db => void fetchMongoCollections(connectionId, db));
  };

  const openConsole = (db: string) => {
    const { openTab, activeTabId } = useDatabaseStore.getState();
    openTab({ type: 'query', title: `Console ${db}`, connectionId, database: db, query: '' });
    const tabId = useDatabaseStore.getState().activeTabId;
    if (tabId && tabId !== activeTabId) useDatabaseStore.setState({ queryEditorFocusRequest: { tabId } });
  };

  /** Always asks, whatever the safety mode, showing what will run; Alert then asks again. */
  const destroy = async (action: CollectionAction, noun: string) => {
    setActionError(null);
    try {
      const plan = await planCollectionAction(connectionId, action);
      const review = confirmReview(action, plan, noun);
      const choice = await requestReview({ title: review.title, description: review.description, details: review.details,
        actions: [{ id: 'run', label: review.label, destructive: true }] });
      if (choice !== 'run') return;
      await runCollectionAction(connectionId, action, plan);
    } catch (failure) {
      if (!wasCancelled(failure)) setActionError(String(failure).replace(/^Error: /, ''));
      return;
    }
    if (action.action === 'drop_database') {
      void fetchMongoDatabases(connectionId);
      setExpanded(current => { const next = new Set(current); next.delete(action.db); return next; });
    } else {
      void fetchMongoCollections(connectionId, action.db);
    }
  };

  const created = (db: string) => {
    void fetchMongoDatabases(connectionId);
    setExpanded(current => new Set(current).add(db));
    void fetchMongoCollections(connectionId, db);
  };

  const databaseError = mongoDatabaseErrors[connectionId];

  return (
    <div className="flex-1 flex flex-col min-h-0 bg-background">
      <ContextMenu.Root>
        <ContextMenu.Trigger asChild>
          <div className="flex items-center gap-2 px-3 py-2">
            <Layers size={13} className="shrink-0 text-text-muted" />
            <span className="min-w-0 flex-1 truncate text-xs font-medium text-text-primary" title={connection?.name}>{connection?.name || 'MongoDB'}</span>
            <button type="button" onClick={() => setNewCollection({ database: currentDatabase })} disabled={readOnly}
              aria-label="New collection" title={readOnly ? 'Read-only mode' : 'New collection'}
              className="shrink-0 rounded p-1 text-text-muted hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:opacity-40">
              <Plus size={12} />
            </button>
            <button type="button" onClick={refresh} aria-label="Refresh databases" title="Refresh"
              className="shrink-0 rounded p-1 text-text-muted hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent">
              <RefreshCw size={12} />
            </button>
          </div>
        </ContextMenu.Trigger>
        <ContextMenu.Portal>
          <ContextMenu.Content className={menuClass}>
            <MenuItem icon={Plus} label="New collection…" blocked={readOnly ? 'Read-only mode' : null} onSelect={() => setNewCollection({ database: currentDatabase })} />
            <MenuItem icon={RefreshCw} label="Refresh" onSelect={refresh} />
          </ContextMenu.Content>
        </ContextMenu.Portal>
      </ContextMenu.Root>

      <div className="px-2 pb-2">
        <label className="flex items-center gap-1.5 rounded-md border border-border bg-surface px-2 py-1 focus-within:border-accent">
          <Search size={12} className="shrink-0 text-text-muted" aria-hidden="true" />
          <input value={filter} onChange={event => setFilter(event.target.value)} placeholder="Filter databases and loaded collections"
            aria-label="Filter databases and collections" spellCheck={false}
            className="min-w-0 flex-1 bg-transparent text-xs text-text-primary placeholder:text-text-muted focus:outline-none" />
        </label>
      </div>

      {actionError && (
        <p role="alert" className="mx-3 mb-2 break-words rounded border border-red-500/30 bg-red-500/10 px-2 py-1.5 text-[11px] text-danger-text">
          {actionError}
        </p>
      )}

      <div className="flex-1 overflow-y-auto overflow-x-hidden py-1 custom-scrollbar" role="tree" aria-label="MongoDB databases">
        {databaseError ? (
          <div className="px-3 py-2 text-xs">
            <div role="alert">
              <div className="font-medium text-text-primary">Could not load databases</div>
              <p className="mt-1 break-words text-text-secondary">{databaseError}</p>
            </div>
            <button type="button" onClick={refresh} className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface">Retry</button>
          </div>
        ) : !databases ? (
          <p role="status" className="px-3 py-2 text-xs text-text-secondary">Loading databases...</p>
        ) : tree.length === 0 ? (
          <p role="status" className="px-3 py-2 text-xs text-text-secondary">{filter ? 'Nothing matches the filter.' : 'No databases.'}</p>
        ) : tree.map(node => {
          const open = node.open || expanded.has(node.db);
          const blocked = writeBlock(readOnly, node.db);
          const error = errors[node.db];
          return (
            <div key={node.db} role="treeitem" aria-expanded={open} aria-selected={false}>
              <ContextMenu.Root>
                <ContextMenu.Trigger asChild>
                  <button type="button" onClick={() => toggle(node.db)} aria-current={currentDatabase === node.db ? 'true' : undefined}
                    className={`${rowClass} mx-2 w-[calc(100%-1rem)] pl-1 ${currentDatabase === node.db ? 'font-medium text-text-primary' : 'text-text-secondary hover:bg-border'}`}>
                    <ChevronRight size={12} className={`shrink-0 text-text-muted transition-transform ${open ? 'rotate-90' : ''}`} aria-hidden="true" />
                    <Database size={13} className="shrink-0 text-text-muted" aria-hidden="true" />
                    <span className="min-w-0 flex-1 truncate">{node.db}</span>
                    {collections[node.db] && <span className="shrink-0 tabular-nums text-text-muted">{node.rows?.length ?? 0}</span>}
                  </button>
                </ContextMenu.Trigger>
                <ContextMenu.Portal>
                  <ContextMenu.Content className={menuClass}>
                    <MenuItem icon={TerminalSquare} label="Open console" onSelect={() => openConsole(node.db)} />
                    <MenuItem icon={Plus} label="New collection…" blocked={blocked} onSelect={() => setNewCollection({ database: node.db })} />
                    <ContextMenu.Separator className="my-1 h-px bg-border-strong" />
                    <MenuItem icon={Trash2} label="Drop database…" blocked={blocked} destructive
                      onSelect={() => void destroy({ action: 'drop_database', db: node.db }, 'database')} />
                  </ContextMenu.Content>
                </ContextMenu.Portal>
              </ContextMenu.Root>

              {open && (
                <div role="group">
                  {error ? (
                    <div role="alert" className="ml-9 mr-3 py-1 text-[11px] text-danger-text">
                      Could not load collections: {error}
                      <button type="button" onClick={() => void fetchMongoCollections(connectionId, node.db)} className="ml-2 text-accent hover:underline">Retry</button>
                    </div>
                  ) : !node.rows ? (
                    <p role="status" className="ml-9 py-1 text-[11px] text-text-muted">Loading collections...</p>
                  ) : node.rows.length === 0 ? (
                    <p className="ml-9 py-1 text-[11px] text-text-muted">No collections.</p>
                  ) : node.rows.map(row => {
                    const Icon = rowIcon(row);
                    const blocks = rowBlocks(row, readOnly);
                    const noun = rowNoun(row);
                    const selected = selection?.db === row.db && selection.collection === collectionToOpen(row);
                    return (
                      <ContextMenu.Root key={row.id}>
                        <ContextMenu.Trigger asChild>
                          <button type="button" role="treeitem" aria-selected={selected} title={row.title}
                            onClick={() => void openCollection(connectionId, row.db, collectionToOpen(row))}
                            className={`${rowClass} mx-2 w-[calc(100%-1rem)] pl-7 ${selected ? 'bg-accent/20 font-medium text-accent' : 'text-text-secondary hover:bg-border'}`}>
                            <Icon size={13} className="shrink-0 text-text-muted" aria-hidden="true" />
                            <span className="min-w-0 flex-1 truncate">{row.name}</span>
                            {row.badges.map(badge => (
                              <span key={badge} className="shrink-0 rounded border border-border-strong px-1 text-[9px] uppercase leading-[14px] tracking-wide text-text-muted">{badge}</span>
                            ))}
                          </button>
                        </ContextMenu.Trigger>
                        <ContextMenu.Portal>
                          <ContextMenu.Content className={menuClass}>
                            <MenuItem icon={FolderOpen} label="Open" onSelect={() => void openCollection(connectionId, row.db, collectionToOpen(row))} />
                            <MenuItem icon={TerminalSquare} label="Open console" onSelect={() => openConsole(row.db)} />
                            <ContextMenu.Separator className="my-1 h-px bg-border-strong" />
                            <MenuItem icon={Eraser} label={`Truncate ${noun}…`} blocked={blocks.truncate} destructive
                              onSelect={() => void destroy(collectionAction(row, 'truncate'), noun)} />
                            <MenuItem icon={Trash2} label={`Drop ${noun}…`} blocked={blocks.drop} destructive
                              onSelect={() => void destroy(collectionAction(row, 'drop'), noun)} />
                          </ContextMenu.Content>
                        </ContextMenu.Portal>
                      </ContextMenu.Root>
                    );
                  })}
                </div>
              )}
            </div>
          );
        })}
      </div>

      <NewCollectionDialog open={newCollection !== null} connectionId={connectionId} databases={databases ?? []}
        database={newCollection?.database ?? null} onOpenChange={open => { if (!open) setNewCollection(null); }}
        onCreated={created} />
    </div>
  );
};
