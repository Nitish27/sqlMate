import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useVirtualizer } from '@tanstack/react-virtual';
import { LoaderCircle, Plus, RefreshCw, Search, Trash2, X } from 'lucide-react';
import { Group, Panel, Separator } from 'react-resizable-panels';
import { useDatabaseStore } from '../store/databaseStore';
import { RedisValuePanel } from './RedisValuePanel';
import { RedisNewKeyDialog } from './RedisNewKeyDialog';
import { runKeyAction, wasCancelled } from '../utils/redisWrites';
import {
  KEY_LIMIT, KEY_TYPES, databaseLabel, formatSize, formatTtl, keyDraftChangeCount, keyTypeLabel, keysFooter, mergeKeyPage,
  moveKeySelection, selectKey, setKeyDraft, bytesDisplay, bytesKey, deleteReview,
  type Bytes, type KeyPage, type KeyRead, type KeyRow, type KeySelection, type KeySummary,
} from '../utils/redisKeys';
import { requestReview } from '../utils/actionReview';

const HEADER_HEIGHT = 26;
const ROW_HEIGHT = 24;
const PATTERN_DELAY_MS = 400;
const COLUMNS = 'minmax(0,1fr) 96px 80px 96px';

interface Loaded {
  /** The filter these keys were loaded for. */
  pattern: string;
  kind: string;
  keys: KeyRow[];
  /** `null` until the first page arrives; `"0"` once the scan is complete. */
  cursor: string | null;
  total: number;
  error: string | null;
  selection: KeySelection;
  /** The key in the value panel. Kept when a refresh no longer lists it, so the panel can say it is gone. */
  shown: KeyRow | null;
}

const noSelection: KeySelection = { selected: [], anchor: null, focus: null };

const empty = (pattern: string, kind: string): Loaded =>
  ({ pattern, kind, keys: [], cursor: null, total: 0, error: null, selection: noSelection, shown: null });

const withSelection = (loaded: Loaded, selection: KeySelection): Loaded => {
  const id = selection.selected.length === 1 ? selection.selected[0] : null;
  const shown = id === null ? null : id === loaded.shown?.id ? loaded.shown : loaded.keys.find(row => row.id === id) ?? null;
  return { ...loaded, selection, shown };
};

/** Keys a tab has loaded outlive its component, so going back to the tab does not scan again. */
const loadedByTab = new Map<string, Loaded>();

const forgetClosedTabs = () => {
  const open = new Set(useDatabaseStore.getState().tabs.map(tab => tab.id));
  for (const id of loadedByTab.keys()) if (!open.has(id)) loadedByTab.delete(id);
};

/** The keys of one Redis database, found with `SCAN` a page at a time. */
export const TabContentKeys = ({ tabId, connectionId }: { tabId: string; connectionId: string }) => {
  const tab = useDatabaseStore(state => state.tabs.find(item => item.id === tabId));
  const updateTab = useDatabaseStore(state => state.updateTab);
  const fetchRedisKeyspace = useDatabaseStore(state => state.fetchRedisKeyspace);
  const readOnly = useDatabaseStore(state => state.savedConnections.find(connection => connection.id === connectionId)?.safetyMode === 'Safe');
  const db = Number(tab?.database ?? 0);
  const pattern = tab?.keyPattern || '*';
  const kind = tab?.keyType || '';

  const [loaded, setLoaded] = useState<Loaded>(() => {
    const cached = loadedByTab.get(tabId);
    return cached && cached.pattern === pattern && cached.kind === kind ? cached : empty(pattern, kind);
  });
  const [loading, setLoading] = useState(false);
  const [refreshes, setRefreshes] = useState(0);
  const [draft, setDraft] = useState(pattern);
  const requests = useRef(0);
  const scrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => { loadedByTab.set(tabId, loaded); }, [tabId, loaded]);
  useEffect(() => {
    forgetClosedTabs();
    return forgetClosedTabs;
  }, []);

  /** A page from `cursor`. `fresh` starts the list over; a response that is no longer the latest request is dropped. */
  const load = useCallback(async (filter: { pattern: string; kind: string }, cursor: string, fresh: boolean) => {
    const request = ++requests.current;
    setLoading(true);
    try {
      const page = await invoke<KeyPage>('redis_scan_keys', {
        connectionId, request: { db, cursor, pattern: filter.pattern, kind: filter.kind || null },
      });
      if (request !== requests.current) return;
      setLoaded(current => ({
        ...current, ...filter,
        keys: mergeKeyPage(fresh ? [] : current.keys, page).slice(0, KEY_LIMIT),
        cursor: page.cursor, total: page.total, error: null,
      }));
    } catch (error) {
      if (request === requests.current) setLoaded(current => ({ ...current, ...filter, error: String(error) || 'Unknown error' }));
    } finally {
      if (request === requests.current) setLoading(false);
    }
  }, [connectionId, db]);

  // The first page when the tab opens without loaded keys, and again whenever the filter changes.
  useEffect(() => {
    const cached = loadedByTab.get(tabId);
    if (cached && cached.pattern === pattern && cached.kind === kind && cached.cursor !== null) return;
    // A key with unsaved changes stays in the value panel when the list starts over.
    setLoaded(current => ({ ...empty(pattern, kind), shown: keyDraftChangeCount(tabId) > 0 ? current.shown : null }));
    void load({ pattern, kind }, '0', true);
  }, [tabId, pattern, kind, load]);

  // The pattern box follows the tab, except while it is empty (which means `*`).
  useEffect(() => { setDraft(current => (current || '*') === pattern ? current : pattern); }, [pattern]);

  const applyPattern = useCallback((value: string) => {
    const next = value || '*';
    if (next === pattern) void load({ pattern, kind }, '0', true);
    else updateTab(tabId, { keyPattern: next });
  }, [pattern, kind, load, tabId, updateTab]);

  useEffect(() => {
    if ((draft || '*') === pattern) return;
    const timer = window.setTimeout(() => updateTab(tabId, { keyPattern: draft || '*' }), PATTERN_DELAY_MS);
    return () => window.clearTimeout(timer);
  }, [draft, pattern, tabId, updateTab]);

  const rows = loaded.keys;
  const ids = useMemo(() => rows.map(row => row.id), [rows]);
  const selected = useMemo(() => new Set(loaded.selection.selected), [loaded.selection.selected]);
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 20,
    scrollMargin: HEADER_HEIGHT,
    scrollPaddingStart: HEADER_HEIGHT,
  });

  const panelSave = useRef<(() => Promise<boolean>) | null>(null);
  const asking = useRef(false);

  /** Before the value panel shows another key (or none): save or discard unsaved changes, or stay. */
  const mayLeaveKey = async (nextShown: string | null): Promise<boolean> => {
    const shown = loaded.shown;
    const changes = keyDraftChangeCount(tabId);
    if (!shown || nextShown === shown.id || changes === 0) return true;
    if (asking.current) return false;
    asking.current = true;
    try {
      const choice = await requestReview({
        title: `Save changes to ${shown.name}?`,
        description: `${changes} change${changes === 1 ? ' is' : 's are'} not saved yet.`,
        actions: [{ id: 'save', label: 'Save' }, { id: 'discard', label: 'Discard changes', destructive: true }],
      });
      if (choice === 'discard') {
        setKeyDraft(tabId, null);
        return true;
      }
      return choice === 'save' && !!panelSave.current && await panelSave.current();
    } finally {
      asking.current = false;
    }
  };

  const select = async (selection: KeySelection, scroll = false) => {
    if (!await mayLeaveKey(selection.selected.length === 1 ? selection.selected[0] : null)) return;
    setLoaded(current => withSelection(current, selection));
    if (scroll && selection.focus !== null) virtualizer.scrollToIndex(ids.indexOf(selection.focus));
  };

  const click = (event: MouseEvent, id: string) => {
    const mode = event.shiftKey ? 'range' : event.metaKey || event.ctrlKey ? 'toggle' : 'only';
    void select(selectKey(loaded.selection, ids, id, mode));
  };

  const keyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    event.preventDefault();
    void select(moveKeySelection(loaded.selection, ids, event.key === 'ArrowDown' ? 1 : -1, event.shiftKey), true);
  };

  /** The panel read the key: show its fresh size and time to live in the table. */
  const keyLoaded = useCallback((id: string, read: KeyRead) => {
    const { content } = read;
    if (content.kind === 'missing' || content.kind === 'other') return;
    setLoaded(current => {
      const index = current.keys.findIndex(row => row.id === id);
      const row = current.keys[index];
      if (!row || (row.ttl_ms === read.ttl_ms && row.size === content.length && row.kind === content.kind)) return current;
      const keys = current.keys.slice();
      keys[index] = { ...row, kind: content.kind, ttl_ms: read.ttl_ms, size: content.length };
      return { ...current, keys };
    });
  }, []);
  const shownId = loaded.shown?.id;
  const onLoaded = useCallback((read: KeyRead) => { if (shownId) keyLoaded(shownId, read); }, [keyLoaded, shownId]);
  const onSaved = useCallback(() => void fetchRedisKeyspace(connectionId), [fetchRedisKeyspace, connectionId]);

  const refresh = () => {
    setRefreshes(count => count + 1);
    void load({ pattern, kind }, '0', true);
  };

  const [newKeyOpen, setNewKeyOpen] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);
  const newKeyRequest = useDatabaseStore(state => state.newKeyRequest);
  useEffect(() => {
    if (newKeyRequest !== tabId) return;
    useDatabaseStore.setState({ newKeyRequest: null });
    if (!readOnly) setNewKeyOpen(true);
  }, [newKeyRequest, tabId, readOnly]);

  /** A key placed by hand into the loaded list, sorted with the others. */
  const rowFor = (summary: KeySummary): KeyRow => ({ ...summary, id: bytesKey(summary.key), name: bytesDisplay(summary.key) });

  /** A new key joins the list when the filter would show it (only plain names are matched here), and opens in the panel. */
  const created = (summary: KeySummary) => {
    void fetchRedisKeyspace(connectionId);
    const row = rowFor(summary);
    const listed = (pattern === '*' || pattern === row.name) && (!kind || kind === row.kind);
    const keepPanel = keyDraftChangeCount(tabId) > 0;
    setLoaded(current => ({
      ...current,
      keys: listed ? mergeKeyPage(current.keys, { keys: [summary], cursor: '0', total: 0 }) : current.keys,
      total: current.total + 1,
      ...(keepPanel ? {} : { selection: { selected: [row.id], anchor: row.id, focus: row.id }, shown: row }),
    }));
  };

  /** Always asks, whatever the safety mode; Alert then asks again with the commands. */
  const deleteKeys = async (targets: KeyRow[]) => {
    if (targets.length === 0 || readOnly) return;
    const review = deleteReview(targets.map(row => row.name));
    const label = targets.length === 1 ? 'Delete key' : `Delete ${targets.length.toLocaleString()} keys`;
    if (await requestReview({ ...review, actions: [{ id: 'delete', label, destructive: true }] }) !== 'delete') return;
    setActionError(null);
    try {
      await runKeyAction(connectionId, { action: 'delete', db, keys: targets.map(row => row.key) });
    } catch (failure) {
      if (!wasCancelled(failure)) setActionError(String(failure).replace(/^Error: /, ''));
      return;
    }
    const gone = new Set(targets.map(row => row.id));
    if (loaded.shown && gone.has(loaded.shown.id)) setKeyDraft(tabId, null);
    setLoaded(current => {
      const keys = current.keys.filter(row => !gone.has(row.id));
      const selected = current.selection.selected.filter(id => !gone.has(id));
      const selection = selected.length === current.selection.selected.length ? current.selection
        : { selected, anchor: selected[0] ?? null, focus: selected[0] ?? null };
      return { ...withSelection({ ...current, keys }, selection), total: Math.max(0, current.total - (current.keys.length - keys.length)) };
    });
    void fetchRedisKeyspace(connectionId);
  };

  const renameKey = async (row: KeyRow, to: string): Promise<{ done: boolean; error?: string }> => {
    const key: Bytes = { text: to };
    try {
      await runKeyAction(connectionId, { action: 'rename', db, from: row.key, to: key });
    } catch (failure) {
      return wasCancelled(failure) ? { done: false } : { done: false, error: String(failure).replace(/^Error: /, '') };
    }
    const renamed = rowFor({ key, kind: row.kind, ttl_ms: row.ttl_ms, size: row.size });
    setLoaded(current => {
      const keys = mergeKeyPage(current.keys.filter(item => item.id !== row.id), { keys: [renamed], cursor: '0', total: 0 });
      return { ...current, keys, selection: { selected: [renamed.id], anchor: renamed.id, focus: renamed.id }, shown: renamed };
    });
    return { done: true };
  };

  const selectedRows = useMemo(() => rows.filter(row => selected.has(row.id)), [rows, selected]);

  const complete = loaded.cursor === '0';
  const capped = rows.length >= KEY_LIMIT && !complete;
  const filtered = pattern !== '*' || kind !== '';
  const focusIndex = loaded.selection.focus === null ? -1 : ids.indexOf(loaded.selection.focus);
  const rowId = (index: number) => `${tabId}-key-${index}`;
  const toolButton = 'inline-flex h-7 items-center gap-1.5 rounded border border-border px-2 text-xs text-text-secondary hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:pointer-events-none disabled:opacity-40';

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      <div className="flex items-center gap-2 border-b border-border bg-sidebar px-3 py-2">
        <div className="relative min-w-0 max-w-md flex-1">
          <Search size={13} className="pointer-events-none absolute left-2 top-1/2 -translate-y-1/2 text-text-muted" />
          <input aria-label="Key pattern" value={draft} placeholder="*" spellCheck={false} autoComplete="off" autoCorrect="off" autoCapitalize="none"
            title="A glob such as user:* or an exact key name. Applied as you type."
            onChange={event => setDraft(event.target.value)}
            onKeyDown={event => { if (event.key === 'Enter') applyPattern(draft); }}
            className="h-7 w-full rounded border border-border bg-background pl-7 pr-2 font-mono text-xs text-text-primary focus:border-accent focus:outline-none" />
        </div>
        <select aria-label="Key type" value={kind} onChange={event => updateTab(tabId, { keyType: event.target.value || undefined })}
          className="h-7 rounded border border-border bg-background px-2 text-xs text-text-primary focus:border-accent focus:outline-none">
          {KEY_TYPES.map(type => <option key={type.value} value={type.value}>{type.label}</option>)}
        </select>
        <button type="button" className={toolButton} onClick={refresh} disabled={loading} title="Scan again from the start">
          <RefreshCw size={12} className={loading ? 'animate-spin' : ''} /><span>Refresh</span>
        </button>
        <div className="ml-auto flex items-center gap-2">
          <span title={readOnly ? 'Read-only mode' : undefined}>
            <button type="button" className={toolButton} disabled={readOnly} onClick={() => setNewKeyOpen(true)}><Plus size={12} /><span>New key</span></button>
          </span>
          <span title={readOnly ? 'Read-only mode' : selectedRows.length === 0 ? 'Select keys to delete' : undefined}>
            <button type="button" className={toolButton} disabled={readOnly || selectedRows.length === 0} onClick={() => void deleteKeys(selectedRows)}>
              <Trash2 size={12} /><span>{selectedRows.length > 1 ? `Delete ${selectedRows.length.toLocaleString()}` : 'Delete'}</span>
            </button>
          </span>
        </div>
      </div>
      {actionError && (
        <div role="alert" className="flex items-center gap-2 border-b border-red-500/40 bg-red-500/10 px-3 py-1.5 text-xs text-danger-text">
          <span className="min-w-0 flex-1 break-words">{actionError}</span>
          <button type="button" aria-label="Dismiss" onClick={() => setActionError(null)} className="rounded p-0.5 hover:bg-surface"><X size={12} /></button>
        </div>
      )}
      <RedisNewKeyDialog open={newKeyOpen} connectionId={connectionId} db={db} onOpenChange={setNewKeyOpen} onCreated={created} />

      <Group orientation="horizontal" className="min-h-0 flex-1">
        <Panel id="keys" defaultSize={58} minSize={25} className="flex min-h-0 flex-col">
          {loaded.error ? (
            <div className="p-4 text-xs">
              <div role="alert">
                <div className="font-medium text-text-primary">Could not load keys</div>
                <p className="mt-1 break-words text-text-secondary">{loaded.error}</p>
              </div>
              <button type="button" onClick={() => void load({ pattern, kind }, '0', true)}
                className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface">Retry</button>
            </div>
          ) : loaded.cursor === null ? (
            <p role="status" className="p-4 text-xs text-text-secondary">Loading keys...</p>
          ) : (
            <div ref={scrollRef} role="grid" tabIndex={0} onKeyDown={keyDown}
              aria-label={`Keys in ${databaseLabel(db)}`} aria-multiselectable="true" aria-rowcount={rows.length + 1}
              aria-activedescendant={focusIndex >= 0 ? rowId(focusIndex) : undefined}
              className="min-h-0 flex-1 overflow-auto text-xs focus:outline-none">
              <div role="row" aria-rowindex={1} className="workspace-grid-header sticky top-0 z-10 grid items-center border-b border-border font-semibold text-text-primary"
                style={{ gridTemplateColumns: COLUMNS, height: HEADER_HEIGHT }}>
                {['Key', 'Type', 'TTL', 'Size'].map(name => <div key={name} role="columnheader" className="truncate px-3">{name}</div>)}
              </div>
              {rows.length === 0 ? (
                <p role="status" className="px-3 py-4 text-text-secondary">
                  {!complete ? 'No matching keys in the part scanned so far.' : filtered ? 'No keys match this filter.' : `${databaseLabel(db)} is empty.`}
                </p>
              ) : (
                <div role="rowgroup" className="relative" style={{ height: virtualizer.getTotalSize() }}>
                  {virtualizer.getVirtualItems().map(item => {
                    const row = rows[item.index];
                    const isSelected = selected.has(row.id);
                    return (
                      <div key={row.id} id={rowId(item.index)} role="row" aria-rowindex={item.index + 2} aria-selected={isSelected}
                        onClick={event => click(event, row.id)}
                        className={`absolute left-0 right-0 grid cursor-default select-none items-center border-b border-border ${isSelected ? 'bg-accent/20 text-text-primary' : 'text-text-secondary hover:bg-accent/5'} ${item.index === focusIndex ? 'outline outline-1 -outline-offset-1 outline-accent/60' : ''}`}
                        style={{ gridTemplateColumns: COLUMNS, height: ROW_HEIGHT, transform: `translateY(${item.start - HEADER_HEIGHT}px)` }}>
                        <div role="gridcell" className="truncate px-3 font-mono text-text-primary" title={row.name}>{row.name}</div>
                        <div role="gridcell" className="truncate px-3">{keyTypeLabel(row.kind)}</div>
                        <div role="gridcell" className="truncate px-3 tabular-nums">{formatTtl(row.ttl_ms)}</div>
                        <div role="gridcell" className="truncate px-3 tabular-nums">{formatSize(row.kind, row.size)}</div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          )}

          <div className="flex items-center gap-3 border-t border-border bg-sidebar px-3 py-1.5 text-xs text-text-secondary">
            <span role="status" className="min-w-0 truncate">
              {loaded.cursor === null || loaded.error ? '' : keysFooter({ loaded: rows.length, total: loaded.total, complete, filtered, database: db })}
              {capped && ` Showing the first ${KEY_LIMIT.toLocaleString()} keys. Narrow the pattern.`}
            </span>
            {loading && <LoaderCircle size={12} className="shrink-0 animate-spin text-text-muted" aria-label="Loading" />}
            {loaded.cursor !== null && !complete && !capped && !loaded.error && (
              <button type="button" disabled={loading} onClick={() => void load({ pattern, kind }, loaded.cursor || '0', false)}
                className="ml-auto shrink-0 rounded border border-border px-2 py-0.5 text-accent hover:bg-surface disabled:opacity-40">
                Load more
              </button>
            )}
          </div>
        </Panel>
        <Separator aria-label="Resize the value panel"
          className="group relative z-10 flex w-2 shrink-0 cursor-col-resize items-center justify-center bg-background transition-colors hover:bg-accent/10 focus-visible:bg-accent/10 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent active:bg-accent/20">
          <div className="h-full w-px bg-border-strong transition-colors group-hover:w-0.5 group-hover:bg-accent group-focus-visible:bg-accent" />
        </Separator>
        <Panel id="value" defaultSize={42} minSize={20} className="flex min-h-0 flex-col">
          {loaded.shown ? (
            <RedisValuePanel key={loaded.shown.id} tabId={tabId} connectionId={connectionId} db={db} row={loaded.shown} refresh={refreshes}
              readOnlyReason={readOnly ? 'Read-only mode' : null} onLoaded={onLoaded} onSaved={onSaved} saveRef={panelSave}
              onRename={to => renameKey(loaded.shown!, to)} onDelete={() => void deleteKeys([loaded.shown!])}
              onClose={() => setLoaded(current => withSelection(current, noSelection))} />
          ) : (
            <p role="status" className="p-4 text-xs text-text-secondary">
              {loaded.selection.selected.length > 1 ? `${loaded.selection.selected.length.toLocaleString()} keys selected.` : 'Select a key to see its value.'}
            </p>
          )}
        </Panel>
      </Group>
    </div>
  );
};
