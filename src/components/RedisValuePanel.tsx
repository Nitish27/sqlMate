import { useCallback, useEffect, useMemo, useRef, useState, type KeyboardEvent, type MutableRefObject, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { AlertTriangle, Check, Copy, Lock, Pencil, Plus, RefreshCw, RotateCcw, Timer, Trash2, X } from 'lucide-react';
import { PendingChanges } from './PendingChanges';
import {
  MAX_VALUE_ROWS, applyDraftEdit, bytesKey, contentRows, draftChanges, draftItemId, draftProblem, formatSize, formatTtl,
  editableName, getKeyDraft, hexDump, keyTypeLabel, mergeContent, newKeyDraft, parseTtlInput, prettyJson, setKeyDraft, stringViews, valueText,
  type AddedItem, type Bytes, type DraftEdit, type DraftItem, type ItemEdit, type KeyContent, type KeyDraft, type KeyPlan,
  type KeyRead, type KeyRow, type StringView, valueColumnWidth,
} from '../utils/redisKeys';
import { applyKeyChanges, isConflict, planKeyChanges, saveKeyDraft, wasCancelled } from '../utils/redisWrites';

/** The backend reads at most this much of a string. */
const STRING_LIMIT = 512 * 1024;
const PLAN_DELAY_MS = 300;
const VIEW_LABELS: Record<StringView, string> = { text: 'Text', json: 'JSON', hex: 'Hex' };
const EDITABLE_KINDS = new Set(['string', 'hash', 'list', 'set', 'zset']);
const inputClass = 'w-full rounded border border-border bg-background px-1.5 py-0.5 font-mono text-xs text-text-primary focus:border-accent focus:outline-none';
const smallButton = 'inline-flex items-center gap-1 rounded border border-border px-2 py-0.5 text-[11px] text-text-secondary hover:bg-surface hover:text-text-primary disabled:opacity-40';
const rowButton = 'rounded p-0.5 text-text-muted hover:bg-surface hover:text-text-primary disabled:opacity-30';

type Collection = Extract<KeyContent, { kind: 'hash' | 'list' | 'set' | 'zset' | 'stream' }>;

/** Long values are clipped to three lines until expanded. */
const ValueCell = ({ value }: { value: string }) => {
  const [expanded, setExpanded] = useState(false);
  const long = value.length > 160 || value.split('\n', 4).length > 3;
  return (
    <div>
      <div className={`whitespace-pre-wrap break-all font-mono ${expanded ? '' : 'line-clamp-3'}`}>{value}</div>
      {long && (
        <button type="button" onClick={() => setExpanded(!expanded)} className="mt-0.5 text-[11px] text-accent hover:underline">
          {expanded ? 'Show less' : 'Show all'}
        </button>
      )}
    </div>
  );
};

const textOf = (value: Bytes) => ('text' in value ? value.text : null);

/** A cell that turns into an input while its row is edited. Binary bytes stay read-only. */
const EditableCell = ({ bytes, edited, editing, multiline, label, onChange }: {
  bytes: Bytes; edited: string | undefined; editing: boolean; multiline?: boolean; label: string; onChange: (value: string) => void;
}) => {
  const original = textOf(bytes);
  if (!editing || original === null) return <ValueCell value={edited ?? valueText(bytes)} />;
  const value = edited ?? original;
  return multiline
    ? <textarea aria-label={label} value={value} rows={Math.min(6, Math.max(2, value.split('\n').length))} onChange={event => onChange(event.target.value)} className={`${inputClass} resize-y`} />
    : <input aria-label={label} value={value} onChange={event => onChange(event.target.value)} className={inputClass} />;
};

const columnsFor = (kind: Collection['kind']) => ({
  hash: ['Field', 'Value'], list: ['Index', 'Value'], set: ['Member'], zset: ['Member', 'Score'], stream: ['ID', 'Fields'],
}[kind]);

const itemsOf = (content: Collection): DraftItem[] => {
  switch (content.kind) {
    case 'hash': return content.fields.slice(0, MAX_VALUE_ROWS).map(([field, value]) => ({ kind: 'hash', field, value }));
    case 'list': return content.items.slice(0, MAX_VALUE_ROWS).map((value, index) => ({ kind: 'list', index: content.start + index, value }));
    case 'set': return content.members.slice(0, MAX_VALUE_ROWS).map(member => ({ kind: 'set', member }));
    case 'zset': return content.members.slice(0, MAX_VALUE_ROWS).map(([member, score]) => ({ kind: 'zset', member, score }));
    case 'stream': return [];
  }
};

/** Whether a row has anything that can be typed into. */
const hasText = (item: DraftItem) =>
  item.kind === 'hash' ? textOf(item.field) !== null || textOf(item.value) !== null
  : item.kind === 'list' ? textOf(item.value) !== null
  : item.kind === 'zset' ? true
  : textOf(item.member) !== null;

const CollectionBody = ({ content, draft, editable, onEdit, footer }: {
  content: Collection; draft: KeyDraft | null; editable: boolean; onEdit: (edit: DraftEdit) => void; footer: ReactNode;
}) => {
  const [editing, setEditing] = useState<Set<string>>(new Set());
  const items = useMemo(() => itemsOf(content), [content]);
  const edits = useMemo(() => new Map((draft?.edits ?? []).map(edit => [draftItemId(edit.item), edit])), [draft]);
  const headers = columnsFor(content.kind);
  const toggleEditing = (id: string) => setEditing(current => {
    const next = new Set(current);
    if (!next.delete(id)) next.add(id);
    return next;
  });

  const cells = (item: DraftItem, edit: ItemEdit | undefined, open: boolean): ReactNode[] => {
    const set = (values: { name?: string; value?: string; score?: string }) => onEdit({ type: 'item', item, ...values });
    switch (item.kind) {
      case 'hash': return [
        <EditableCell bytes={item.field} edited={edit?.name} editing={open} label="Field" onChange={name => set({ name })} />,
        <EditableCell bytes={item.value} edited={edit?.value} editing={open} multiline label="Value" onChange={value => set({ value })} />,
      ];
      case 'list': return [
        <span className="tabular-nums">{item.index}</span>,
        <EditableCell bytes={item.value} edited={edit?.value} editing={open} multiline label={`Item ${item.index}`} onChange={value => set({ value })} />,
      ];
      case 'set': return [<EditableCell bytes={item.member} edited={edit?.name} editing={open} label="Member" onChange={name => set({ name })} />];
      case 'zset': return [
        <EditableCell bytes={item.member} edited={edit?.name} editing={open} label="Member" onChange={name => set({ name })} />,
        open
          ? <input aria-label="Score" value={edit?.score ?? item.score} onChange={event => set({ score: event.target.value })} className={`${inputClass} tabular-nums`} />
          : <span className="font-mono tabular-nums">{edit?.score ?? item.score}</span>,
      ];
    }
  };

  const addedCells = (added: AddedItem): ReactNode[] => {
    const set = (values: { name?: string; value?: string; score?: string }) => onEdit({ type: 'added', id: added.id, ...values });
    const name = (label: string) => <input aria-label={label} value={added.name} autoFocus onChange={event => set({ name: event.target.value })} className={inputClass} />;
    const value = <textarea aria-label="Value" value={added.value} rows={2} onChange={event => set({ value: event.target.value })} className={`${inputClass} resize-y`} />;
    switch (content.kind) {
      case 'hash': return [name('New field'), value];
      case 'list': return [<span className="text-[11px] text-success-text">{added.head ? 'New, first' : 'New, last'}</span>, value];
      case 'set': return [name('New member')];
      case 'zset': return [name('New member'), <input aria-label="Score" value={added.score} onChange={event => set({ score: event.target.value })} className={`${inputClass} tabular-nums`} />];
      default: return [];
    }
  };

  const streamRows = content.kind === 'stream' ? content.entries.slice(0, MAX_VALUE_ROWS) : [];
  const empty = items.length === 0 && streamRows.length === 0 && !draft?.added.length;

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="min-h-0 flex-1 overflow-auto">
        {empty ? <p role="status" className="p-3 text-xs text-text-secondary">Nothing on this page.</p> : (
          <table className="w-full border-collapse text-xs" style={{ tableLayout: 'fixed' }}>
            <thead className="workspace-grid-header sticky top-0 z-10">
              <tr>
                {headers.map(header => (
                  <th key={header} className="truncate border-b border-border px-3 py-1.5 text-left font-semibold text-text-primary"
                    style={valueColumnWidth(header) ? { width: valueColumnWidth(header) } : undefined}>{header}</th>
                ))}
                {editable && <th className="border-b border-border" style={{ width: 56 }}><span className="sr-only">Actions</span></th>}
              </tr>
            </thead>
            <tbody>
              {content.kind === 'stream' ? streamRows.map(entry => (
                <tr key={entry.id} className="border-b border-border align-top text-text-secondary hover:bg-accent/5">
                  <td className="truncate px-3 py-1 font-mono" title={entry.id}>{entry.id}</td>
                  <td className="px-3 py-1"><ValueCell value={entry.fields.map(([field, value]) => `${valueText(field)}=${valueText(value)}`).join('\n')} /></td>
                </tr>
              )) : items.map(item => {
                const id = draftItemId(item);
                const edit = edits.get(id);
                const open = editable && editing.has(id) && !edit?.deleted;
                const state = edit?.deleted ? 'opacity-50 line-through' : edit ? 'bg-amber-500/10' : '';
                return (
                  <tr key={id} className={`border-b border-border align-top text-text-secondary hover:bg-accent/5 ${state}`}>
                    {cells(item, edit, open).map((cell, column) => <td key={column} className="px-3 py-1">{cell}</td>)}
                    {editable && (
                      <td className="px-1 py-1 text-right no-underline">
                        {edit?.deleted ? (
                          <button type="button" className={rowButton} onClick={() => onEdit({ type: 'restore', item })} aria-label="Undo delete" title="Undo delete"><RotateCcw size={12} /></button>
                        ) : (
                          <>
                            <button type="button" className={rowButton} disabled={!hasText(item)} onClick={() => toggleEditing(id)}
                              aria-label={open ? 'Stop editing' : 'Edit'} aria-pressed={open} title={hasText(item) ? (open ? 'Stop editing' : 'Edit') : 'Binary value'}><Pencil size={12} /></button>
                            <button type="button" className={rowButton} onClick={() => onEdit({ type: 'delete', item })} aria-label="Delete" title="Delete"><Trash2 size={12} /></button>
                          </>
                        )}
                      </td>
                    )}
                  </tr>
                );
              })}
              {(draft?.added ?? []).map(added => (
                <tr key={`added-${added.id}`} className="border-b border-border bg-green-500/10 align-top">
                  {addedCells(added).map((cell, column) => <td key={column} className="px-3 py-1">{cell}</td>)}
                  <td className="px-1 py-1 text-right">
                    <button type="button" className={rowButton} onClick={() => onEdit({ type: 'remove_added', id: added.id })} aria-label="Remove new item" title="Remove"><X size={12} /></button>
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
      {footer}
    </div>
  );
};

const StringValue = ({ content, editable, edited, onEdit }: {
  content: Extract<KeyContent, { kind: 'string' }>; editable: boolean; edited: string | null; onEdit: (value: string) => void;
}) => {
  const views = useMemo(() => stringViews(content.value, content.truncated), [content.value, content.truncated]);
  const [view, setView] = useState<StringView>(views[0]);
  const shown = views.includes(view) ? view : views[0];
  const body = useMemo(() => {
    if (shown === 'hex') return hexDump(edited === null ? content.value : { text: edited });
    const text = edited ?? textOf(content.value);
    if (shown === 'json' && text !== null) return { text: prettyJson(text) ?? text, truncated: false };
    return { text: edited ?? valueText(content.value), truncated: false };
  }, [shown, content.value, edited]);
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div role="tablist" aria-label="Show the value as" className="flex items-center gap-1 border-b border-border px-3 py-1.5">
        {views.map(item => (
          <button key={item} type="button" role="tab" aria-selected={item === shown} onClick={() => setView(item)}
            className={`rounded px-2 py-0.5 text-xs ${item === shown ? 'bg-accent/20 text-accent' : 'text-text-secondary hover:bg-surface hover:text-text-primary'}`}>
            {VIEW_LABELS[item]}
          </button>
        ))}
        {edited !== null && <span className="ml-auto text-[11px] text-warning-text">Edited</span>}
      </div>
      {(content.truncated || body.truncated) && (
        <p role="status" className="border-b border-border px-3 py-1.5 text-[11px] text-warning-text">
          {body.truncated ? 'Hex shows the first 64 KB. ' : ''}
          {content.truncated ? `Showing the first ${formatSize('string', STRING_LIMIT)} of ${formatSize('string', content.length)}.` : ''}
        </p>
      )}
      {editable && shown !== 'hex' ? (
        <textarea aria-label="Value" value={body.text} spellCheck={false} onChange={event => onEdit(event.target.value)}
          className="min-h-0 flex-1 resize-none bg-background px-3 py-2 font-mono text-xs text-text-primary focus:outline-none" />
      ) : (
        <pre className="min-h-0 flex-1 overflow-auto whitespace-pre-wrap break-all px-3 py-2 font-mono text-xs text-text-primary">{body.text}</pre>
      )}
    </div>
  );
};

/** The value of one key, read a page at a time, and edited through a draft that saves all at once. */
export const RedisValuePanel = ({ tabId, connectionId, db, row, refresh, readOnlyReason, onClose, onLoaded, onSaved, saveRef, onRename, onDelete }: {
  tabId: string;
  connectionId: string;
  db: number;
  row: KeyRow;
  /** Changes when the keys tab is refreshed, to read the value again. */
  refresh: number;
  /** Why this connection cannot change values, such as read-only mode; null when it can. */
  readOnlyReason: string | null;
  onClose: () => void;
  /** Every read, so the key table can show the fresh size and time to live. */
  onLoaded: (read: KeyRead) => void;
  /** After a save, when counts elsewhere may have changed. */
  onSaved: () => void;
  /** This panel's save, for the key table to call before showing another key. Resolves false when nothing was saved. */
  saveRef: MutableRefObject<(() => Promise<boolean>) | null>;
  /** Renames the key; the key table then shows it under its new name. */
  onRename: (to: string) => Promise<{ done: boolean; error?: string }>;
  /** Asks, then deletes the key. */
  onDelete: () => void;
}) => {
  const [read, setRead] = useState<KeyRead | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [copied, setCopied] = useState(false);
  const [draft, setDraft] = useState<KeyDraft | null>(() => {
    const stored = getKeyDraft(tabId);
    return stored && stored.db === db && bytesKey(stored.key) === row.id ? stored : null;
  });
  const [plan, setPlan] = useState<{ draft: KeyDraft; plan: KeyPlan } | null>(null);
  const [planError, setPlanError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<{ message: string; conflict: boolean } | null>(null);
  const [headerMode, setHeaderMode] = useState<'view' | 'rename' | 'ttl'>('view');
  const [headerInput, setHeaderInput] = useState('');
  const [headerError, setHeaderError] = useState<string | null>(null);
  const [headerBusy, setHeaderBusy] = useState(false);
  const requests = useRef(0);
  // The same id is the same bytes, so a rebuilt row (another scan page listed the key again) does not read again.
  const key = useRef(row.key);
  key.current = row.key;
  const loaded = useRef(onLoaded);
  loaded.current = onLoaded;

  const load = useCallback(async (cursor: string | null) => {
    const request = ++requests.current;
    setLoading(true);
    if (cursor === null) setError(null);
    try {
      const page = await invoke<KeyRead>('redis_read_key', { connectionId, request: { db, key: key.current, cursor } });
      if (request !== requests.current) return;
      setRead(current => cursor === null || !current ? page : { ...page, content: mergeContent(current.content, page.content) });
      setError(null);
      loaded.current(page);
    } catch (failure) {
      if (request === requests.current) setError(String(failure) || 'Unknown error');
    } finally {
      if (request === requests.current) setLoading(false);
    }
  }, [connectionId, db]);

  // Another key starts empty; reading the same key again keeps the old value on screen until the new one arrives.
  useEffect(() => {
    setRead(null);
    setError(null);
  }, [row.id]);
  useEffect(() => { void load(null); }, [load, row.id, refresh]);

  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copied]);

  // The draft outlives the panel (switching tabs), and closing the tab asks about it.
  useEffect(() => {
    const stored = getKeyDraft(tabId);
    if (draft || (stored && stored.db === db && bytesKey(stored.key) === row.id)) setKeyDraft(tabId, draft);
  }, [tabId, draft, db, row.id]);

  // The footer shows the backend's plan for exactly this draft, a moment after typing stops.
  useEffect(() => {
    setPlanError(null);
    if (!draft) {
      setPlan(null);
      return;
    }
    const problem = draftProblem(draft);
    if (problem) {
      setPlanError(problem);
      return;
    }
    let current = true;
    const timer = window.setTimeout(() => {
      planKeyChanges(draft).then(
        result => { if (current) setPlan({ draft, plan: result }); },
        failure => { if (current) setPlanError(String(failure)); },
      );
    }, PLAN_DELAY_MS);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [draft]);

  const content = read?.content;
  const kind = content?.kind === 'other' ? content.type_name : content && content.kind !== 'missing' ? content.kind : row.kind;
  const length = content && 'length' in content ? content.length : row.size;
  const stringReason = content?.kind === 'string'
    ? content.truncated ? 'Too large to edit here; use the console' : !('text' in content.value) ? 'Binary value' : null
    : null;
  const editableKind = !!content && EDITABLE_KINDS.has(content.kind);
  const reason = editableKind ? readOnlyReason ?? stringReason : null;
  const editable = editableKind && reason === null;

  const edit = (change: DraftEdit) => {
    if (!content || !editable) return;
    setSaveError(null);
    setDraft(current => {
      const base = current ?? newKeyDraft(db, key.current, content.kind, 'length' in content ? content.length : null);
      const next = applyDraftEdit(base, change);
      return draftChanges(next).length > 0 || next.added.length > 0 ? next : null;
    });
  };

  const discard = () => {
    setDraft(null);
    setKeyDraft(tabId, null);
    setSaveError(null);
  };

  const draftNow = useRef(draft);
  draftNow.current = draft;
  const planNow = useRef(plan);
  planNow.current = plan;
  const save = useCallback(async (): Promise<boolean> => {
    const target = draftNow.current;
    if (!target) return true;
    setSaving(true);
    setSaveError(null);
    try {
      const ready = planNow.current?.draft === target ? planNow.current.plan : await planKeyChanges(target);
      await saveKeyDraft(connectionId, target, ready);
      setDraft(null);
      setKeyDraft(tabId, null);
      onSaved();
      void load(null);
      return true;
    } catch (failure) {
      if (!wasCancelled(failure)) setSaveError({ message: String(failure), conflict: isConflict(failure) });
      return false;
    } finally {
      setSaving(false);
    }
  }, [connectionId, tabId, onSaved, load]);
  useEffect(() => {
    saveRef.current = save;
    return () => { if (saveRef.current === save) saveRef.current = null; };
  }, [save, saveRef]);

  const copy = () => void navigator.clipboard.writeText(row.name).then(() => setCopied(true), () => undefined);
  const exists = !!content && content.kind !== 'missing';
  const actionReason = readOnlyReason ?? (exists ? null : content ? 'This key no longer exists' : 'Loading');
  const typedName = editableName(row.key);
  const renameReason = actionReason ?? (draft ? 'Save or discard your changes first'
    : typedName === null ? 'This name cannot be typed here; use RENAME in the console' : null);
  const ttlMs = read ? read.ttl_ms : row.ttl_ms;
  const openHeader = (mode: 'rename' | 'ttl') => {
    setHeaderMode(mode);
    setHeaderInput(mode === 'rename' ? typedName ?? '' : '');
    setHeaderError(null);
  };
  const failed = (failure: unknown) => { if (!wasCancelled(failure)) setHeaderError(String(failure).replace(/^Error: /, '')); };

  const rename = async () => {
    if (headerInput === '') return setHeaderError('Enter a key name.');
    if (headerInput === typedName) return setHeaderMode('view');
    setHeaderBusy(true);
    const result = await onRename(headerInput);
    setHeaderBusy(false);
    if (result.error) setHeaderError(result.error);
    else if (result.done) setHeaderMode('view');
  };

  /** Sent as a change like any edit, so it is checked and reviewed the same way. */
  const expire = async (ttl_ms: number | null) => {
    if (!content || content.kind === 'missing') return;
    setHeaderBusy(true);
    setHeaderError(null);
    try {
      const type = content.kind === 'other' ? content.type_name : content.kind;
      await applyKeyChanges(connectionId, { db, key: key.current, kind: type, changes: [{ op: 'expire', ttl_ms }], length: null });
      setHeaderMode('view');
      onSaved();
      void load(null);
    } catch (failure) {
      failed(failure);
    } finally {
      setHeaderBusy(false);
    }
  };
  const submitTtl = () => {
    const parsed = parseTtlInput(headerInput);
    if ('error' in parsed) setHeaderError(parsed.error);
    else void expire(parsed.ms);
  };
  const headerKeys = (submit: () => void) => (event: KeyboardEvent) => {
    if (event.key === 'Enter') submit();
    if (event.key === 'Escape') setHeaderMode('view');
  };
  const rows = content ? contentRows(content) : 0;
  const capped = rows >= MAX_VALUE_ROWS;
  const changes = draft ? draftChanges(draft).length : 0;
  const currentPlan = plan?.draft === draft ? plan.plan : null;
  const iconButton = 'shrink-0 rounded p-1 text-text-muted hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:opacity-40';

  let body: ReactNode;
  if (error) {
    body = (
      <div className="p-3 text-xs">
        <div role="alert">
          <div className="font-medium text-text-primary">Could not read this key</div>
          <p className="mt-1 break-words text-text-secondary">{error}</p>
        </div>
        <button type="button" onClick={() => void load(null)} className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface">Retry</button>
      </div>
    );
  } else if (!content) {
    body = <p role="status" className="p-3 text-xs text-text-secondary">Loading value...</p>;
  } else if (content.kind === 'missing') {
    body = (
      <div className="p-3 text-xs">
        <p role="status" className="text-text-primary">This key no longer exists.</p>
        <button type="button" onClick={() => { discard(); onClose(); }} className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface">Close</button>
      </div>
    );
  } else if (content.kind === 'other') {
    body = <p role="status" className="p-3 text-xs text-text-secondary">Viewing <code className="font-mono text-text-primary">{content.type_name}</code> keys is not supported yet.</p>;
  } else if (content.kind === 'string') {
    body = <StringValue key={row.id} content={content} editable={editable} edited={draft?.string?.value ?? null}
      onEdit={value => edit({ type: 'string', expected: content.value, value })} />;
  } else {
    const add = (label: string, change: DraftEdit) => (
      <button type="button" className={smallButton} onClick={() => edit(change)}><Plus size={11} />{label}</button>
    );
    body = (
      <CollectionBody content={content} draft={draft} editable={editable} onEdit={edit} footer={
        <div className="flex flex-wrap items-center gap-2 border-t border-border bg-sidebar px-3 py-1.5 text-xs text-text-secondary">
          <span role="status" className="min-w-0 truncate">
            {capped
              ? `Showing the first ${MAX_VALUE_ROWS.toLocaleString()} of ${content.length.toLocaleString()} items. Narrow down in the console.`
              : `Showing ${rows.toLocaleString()} of ${content.length.toLocaleString()} ${content.length === 1 ? 'item' : 'items'}`}
          </span>
          <span className="ml-auto flex items-center gap-1.5">
            {editable && content.kind === 'hash' && add('Field', { type: 'add' })}
            {editable && content.kind === 'list' && <>{add('Head', { type: 'add', head: true })}{add('Tail', { type: 'add' })}</>}
            {editable && (content.kind === 'set' || content.kind === 'zset') && add('Member', { type: 'add' })}
            {read?.next && !capped && (
              <button type="button" disabled={loading} onClick={() => void load(read.next)}
                className="shrink-0 rounded border border-border px-2 py-0.5 text-accent hover:bg-surface disabled:opacity-40">
                Load more
              </button>
            )}
          </span>
        </div>
      } />
    );
  }

  return (
    <section aria-label="Key value" className="flex h-full min-h-0 flex-col bg-background">
      <div className="border-b border-border bg-sidebar px-3 py-2">
        <div className="flex items-center gap-1">
          {headerMode === 'rename' ? (
            <>
              <input aria-label="New key name" autoFocus value={headerInput} disabled={headerBusy} spellCheck={false}
                onChange={event => setHeaderInput(event.target.value)} onKeyDown={headerKeys(() => void rename())} className={`${inputClass} min-w-0 flex-1`} />
              <button type="button" className={smallButton} disabled={headerBusy} onClick={() => void rename()}>Rename</button>
              <button type="button" className={smallButton} disabled={headerBusy} onClick={() => setHeaderMode('view')}>Cancel</button>
            </>
          ) : (
            <h2 className="min-w-0 flex-1 truncate font-mono text-xs font-medium text-text-primary" title={row.name}>{row.name}</h2>
          )}
          <button type="button" onClick={copy} aria-label="Copy key name" title={copied ? 'Copied' : 'Copy key name'} className={iconButton}>
            {copied ? <Check size={12} /> : <Copy size={12} />}
          </button>
          <button type="button" onClick={() => void load(null)} disabled={loading} aria-label="Read the value again" title="Read again" className={iconButton}>
            <RefreshCw size={12} className={loading ? 'animate-spin' : ''} />
          </button>
        </div>
        <div className="mt-1.5 flex flex-wrap items-center gap-2 text-[11px] text-text-secondary">
          <span className="rounded bg-accent/15 px-1.5 py-0.5 text-accent">{keyTypeLabel(kind)}</span>
          <span title="Time to live when read">TTL {formatTtl(ttlMs)}</span>
          <span>{formatSize(kind, length ?? null)}</span>
          {reason && (
            <span tabIndex={0} title={reason} className="ml-auto inline-flex items-center gap-1 text-text-muted focus:outline-none focus-visible:ring-1 focus-visible:ring-accent">
              <Lock size={10} />{reason}
            </span>
          )}
        </div>
        {headerMode === 'ttl' && (
          <div className="mt-2 flex items-center gap-1.5">
            <input aria-label="Time to live" autoFocus value={headerInput} disabled={headerBusy} placeholder="90s, 15m, 2h, 1d"
              onChange={event => setHeaderInput(event.target.value)} onKeyDown={headerKeys(submitTtl)} className={`${inputClass} w-40`} />
            <button type="button" className={smallButton} disabled={headerBusy} onClick={submitTtl}>Set</button>
            {ttlMs !== null && <button type="button" className={smallButton} disabled={headerBusy} onClick={() => void expire(null)}>Remove TTL</button>}
            <button type="button" className={smallButton} disabled={headerBusy} onClick={() => setHeaderMode('view')}>Cancel</button>
          </div>
        )}
        {headerError && <p role="alert" className="mt-1.5 text-[11px] text-danger-text">{headerError}</p>}
        {headerMode === 'view' && (
          <div className="mt-2 flex flex-wrap gap-1.5">
            <span title={actionReason ?? undefined}><button type="button" disabled={!!actionReason} className={smallButton} onClick={() => openHeader('ttl')}><Timer size={11} />Set TTL</button></span>
            <span title={renameReason ?? undefined}><button type="button" disabled={!!renameReason} className={smallButton} onClick={() => openHeader('rename')}><Pencil size={11} />Rename</button></span>
            <span title={actionReason ?? undefined}><button type="button" disabled={!!actionReason} className={smallButton} onClick={onDelete}><Trash2 size={11} />Delete</button></span>
          </div>
        )}
      </div>
      {body}
      {draft && (
        <div className="flex h-56 shrink-0 flex-col">
          {saveError?.conflict && (
            <div role="alert" className="flex items-center gap-2 border-t border-red-500/40 bg-red-500/10 px-3 py-1.5 text-[11px] text-danger-text">
              <span className="min-w-0 flex-1">{saveError.message.replace(/^Error: /, '')} Your changes are kept.</span>
              <button type="button" className={smallButton} onClick={() => { discard(); void load(null); }}>Reload and discard changes</button>
            </div>
          )}
          {!!currentPlan?.warnings.length && (
            <ul className="space-y-0.5 border-t border-amber-500/40 bg-amber-500/10 px-3 py-1.5 text-[11px] text-warning-text">
              {currentPlan.warnings.map(warning => <li key={warning} className="flex items-start gap-1.5"><AlertTriangle size={11} className="mt-0.5 shrink-0" />{warning}</li>)}
            </ul>
          )}
          <div className="min-h-0 flex-1">
            <PendingChanges
              statements={currentPlan?.commands ?? []}
              changeCount={changes}
              noun="change"
              note="The commands below are exactly what will run when you save, all at once and only if the key still holds what you loaded."
              commitLabel="Save"
              onCommit={() => void save()}
              onDiscard={discard}
              isCommitting={saving}
              error={saveError && !saveError.conflict ? saveError.message : null}
              disabledReason={planError ?? (currentPlan ? null : 'Checking the changes...')}
            />
          </div>
        </div>
      )}
    </section>
  );
};
