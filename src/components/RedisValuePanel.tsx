import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Check, Copy, Pencil, RefreshCw, Timer, Trash2 } from 'lucide-react';
import {
  MAX_VALUE_ROWS, contentRows, formatSize, formatTtl, hexDump, keyTypeLabel, mergeContent, prettyJson, stringViews, valueText,
  type KeyContent, type KeyRead, type KeyRow, type StringView,
} from '../utils/redisKeys';

const EDITING_LATER = 'Editing arrives in a later step';
/** The backend reads at most this much of a string. */
const STRING_LIMIT = 512 * 1024;
const VIEW_LABELS: Record<StringView, string> = { text: 'Text', json: 'JSON', hex: 'Hex' };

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

const Table = ({ headers, rows }: { headers: string[]; rows: ReactNode[][] }) => (
  <table className="w-full border-collapse text-xs" style={{ tableLayout: 'fixed' }}>
    <thead className="workspace-grid-header sticky top-0 z-10">
      <tr>
        {headers.map((header, index) => (
          <th key={header} className="truncate border-b border-border px-3 py-1.5 text-left font-semibold text-text-primary"
            style={index === 0 && headers.length > 1 && (header === 'Index' || header === 'ID') ? { width: 120 } : undefined}>
            {header}
          </th>
        ))}
      </tr>
    </thead>
    <tbody>
      {rows.map((cells, row) => (
        <tr key={row} className="border-b border-border align-top text-text-secondary hover:bg-accent/5">
          {cells.map((cell, column) => <td key={column} className="px-3 py-1">{cell}</td>)}
        </tr>
      ))}
    </tbody>
  </table>
);

const collectionRows = (content: KeyContent): { headers: string[]; rows: ReactNode[][] } => {
  switch (content.kind) {
    case 'hash':
      return { headers: ['Field', 'Value'], rows: content.fields.slice(0, MAX_VALUE_ROWS).map(([field, value]) => [<ValueCell value={valueText(field)} />, <ValueCell value={valueText(value)} />]) };
    case 'list':
      return { headers: ['Index', 'Value'], rows: content.items.slice(0, MAX_VALUE_ROWS).map((item, index) => [<span className="tabular-nums">{content.start + index}</span>, <ValueCell value={valueText(item)} />]) };
    case 'set':
      return { headers: ['Member'], rows: content.members.slice(0, MAX_VALUE_ROWS).map(member => [<ValueCell value={valueText(member)} />]) };
    case 'zset':
      return { headers: ['Member', 'Score'], rows: content.members.slice(0, MAX_VALUE_ROWS).map(([member, score]) => [<ValueCell value={valueText(member)} />, <span className="font-mono tabular-nums">{score}</span>]) };
    case 'stream':
      return {
        headers: ['ID', 'Fields'],
        rows: content.entries.slice(0, MAX_VALUE_ROWS).map(entry => [
          <span className="font-mono">{entry.id}</span>,
          <ValueCell value={entry.fields.map(([field, value]) => `${valueText(field)}=${valueText(value)}`).join('\n')} />,
        ]),
      };
    default:
      return { headers: [], rows: [] };
  }
};

const StringValue = ({ content }: { content: Extract<KeyContent, { kind: 'string' }> }) => {
  const views = useMemo(() => stringViews(content.value, content.truncated), [content.value, content.truncated]);
  const [view, setView] = useState<StringView>(views[0]);
  const shown = views.includes(view) ? view : views[0];
  const body = useMemo(() => {
    if (shown === 'hex') return hexDump(content.value);
    if (shown === 'json' && 'text' in content.value) return { text: prettyJson(content.value.text) ?? '', truncated: false };
    return { text: valueText(content.value), truncated: false };
  }, [shown, content.value]);
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div role="tablist" aria-label="Show the value as" className="flex items-center gap-1 border-b border-border px-3 py-1.5">
        {views.map(item => (
          <button key={item} type="button" role="tab" aria-selected={item === shown} onClick={() => setView(item)}
            className={`rounded px-2 py-0.5 text-xs ${item === shown ? 'bg-accent/20 text-accent' : 'text-text-secondary hover:bg-surface hover:text-text-primary'}`}>
            {VIEW_LABELS[item]}
          </button>
        ))}
      </div>
      {(content.truncated || body.truncated) && (
        <p role="status" className="border-b border-border px-3 py-1.5 text-[11px] text-amber-200">
          {body.truncated ? 'Hex shows the first 64 KB. ' : ''}
          {content.truncated ? `Showing the first ${formatSize('string', STRING_LIMIT)} of ${formatSize('string', content.length)}.` : ''}
        </p>
      )}
      <pre className="min-h-0 flex-1 overflow-auto whitespace-pre-wrap break-all px-3 py-2 font-mono text-xs text-text-primary">{body.text}</pre>
    </div>
  );
};

/** The value of one key, read a page at a time. Read-only until editing arrives. */
export const RedisValuePanel = ({ connectionId, db, row, refresh, onClose }: {
  connectionId: string;
  db: number;
  row: KeyRow;
  /** Changes when the keys tab is refreshed, to read the value again. */
  refresh: number;
  onClose: () => void;
}) => {
  const [read, setRead] = useState<KeyRead | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(false);
  const [copied, setCopied] = useState(false);
  const requests = useRef(0);
  // The same id is the same bytes, so a rebuilt row (another scan page listed the key again) does not read again.
  const key = useRef(row.key);
  key.current = row.key;

  const load = useCallback(async (cursor: string | null) => {
    const request = ++requests.current;
    setLoading(true);
    if (cursor === null) setError(null);
    try {
      const page = await invoke<KeyRead>('redis_read_key', { connectionId, request: { db, key: key.current, cursor } });
      if (request !== requests.current) return;
      setRead(current => cursor === null || !current ? page : { ...page, content: mergeContent(current.content, page.content) });
      setError(null);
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

  const copy = () => void navigator.clipboard.writeText(row.name).then(() => setCopied(true), () => undefined);
  const content = read?.content;
  const kind = content?.kind === 'other' ? content.type_name : content && content.kind !== 'missing' ? content.kind : row.kind;
  const length = content && 'length' in content ? content.length : row.size;
  const rows = content ? contentRows(content) : 0;
  const capped = rows >= MAX_VALUE_ROWS;
  const iconButton = 'shrink-0 rounded p-1 text-text-muted hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:opacity-40';
  const editButton = 'inline-flex items-center gap-1 rounded border border-border px-2 py-0.5 text-[11px] text-text-secondary disabled:opacity-40';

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
        <button type="button" onClick={onClose} className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface">Close</button>
      </div>
    );
  } else if (content.kind === 'other') {
    body = <p role="status" className="p-3 text-xs text-text-secondary">Viewing <code className="font-mono text-text-primary">{content.type_name}</code> keys is not supported yet.</p>;
  } else if (content.kind === 'string') {
    body = <StringValue key={row.id} content={content} />;
  } else {
    const table = collectionRows(content);
    body = (
      <div className="flex min-h-0 flex-1 flex-col">
        <div className="min-h-0 flex-1 overflow-auto">
          {rows === 0 ? <p role="status" className="p-3 text-xs text-text-secondary">Nothing on this page.</p> : <Table headers={table.headers} rows={table.rows} />}
        </div>
        <div className="flex items-center gap-3 border-t border-border bg-sidebar px-3 py-1.5 text-xs text-text-secondary">
          <span role="status" className="min-w-0 truncate">
            {capped
              ? `Showing the first ${MAX_VALUE_ROWS.toLocaleString()} of ${content.length.toLocaleString()} items. Narrow down in the console.`
              : `Showing ${rows.toLocaleString()} of ${content.length.toLocaleString()} ${content.length === 1 ? 'item' : 'items'}`}
          </span>
          {read?.next && !capped && (
            <button type="button" disabled={loading} onClick={() => void load(read.next)}
              className="ml-auto shrink-0 rounded border border-border px-2 py-0.5 text-accent hover:bg-surface disabled:opacity-40">
              Load more
            </button>
          )}
        </div>
      </div>
    );
  }

  return (
    <section aria-label="Key value" className="flex h-full min-h-0 flex-col bg-background">
      <div className="border-b border-border bg-sidebar px-3 py-2">
        <div className="flex items-center gap-1">
          <h2 className="min-w-0 flex-1 truncate font-mono text-xs font-medium text-text-primary" title={row.name}>{row.name}</h2>
          <button type="button" onClick={copy} aria-label="Copy key name" title={copied ? 'Copied' : 'Copy key name'} className={iconButton}>
            {copied ? <Check size={12} /> : <Copy size={12} />}
          </button>
          <button type="button" onClick={() => void load(null)} disabled={loading} aria-label="Read the value again" title="Read again" className={iconButton}>
            <RefreshCw size={12} className={loading ? 'animate-spin' : ''} />
          </button>
        </div>
        <div className="mt-1.5 flex flex-wrap items-center gap-2 text-[11px] text-text-secondary">
          <span className="rounded bg-accent/15 px-1.5 py-0.5 text-accent">{keyTypeLabel(kind)}</span>
          <span title="Time to live when read">TTL {formatTtl(read ? read.ttl_ms : row.ttl_ms)}</span>
          <span>{formatSize(kind, length ?? null)}</span>
        </div>
        <div className="mt-2 flex flex-wrap gap-1.5" title={EDITING_LATER}>
          <button type="button" disabled className={editButton}><Timer size={11} />Set TTL</button>
          <button type="button" disabled className={editButton}><Pencil size={11} />Rename</button>
          <button type="button" disabled className={editButton}><Trash2 size={11} />Delete</button>
        </div>
      </div>
      {body}
    </section>
  );
};
