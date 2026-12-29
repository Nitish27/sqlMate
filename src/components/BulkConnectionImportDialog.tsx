import { useEffect, useId, useRef, useState } from 'react';
import * as Dialog from '@radix-ui/react-dialog';
import { ListPlus, X } from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';
import { BULK_TLS_LABELS, MAX_BULK_CONNECTIONS, bulkProfileSummary, previewBulkConnections, type BulkConnectionRow } from '../utils/bulkConnectionImport';

const secondaryButton = 'rounded-md border border-border-strong px-3 py-2 text-xs font-medium hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent';
const primaryButton = 'rounded-md bg-accent px-3 py-2 text-xs font-semibold text-white hover:bg-accent/90 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-50';

const statusLabels = {
  ready: 'Ready to import', existing: 'Already saved', duplicate: 'Duplicate in paste',
  invalid: 'Invalid URL', unsupported: 'Unsupported driver',
};

function ImportRow({ row, checked, onToggle }: { row: BulkConnectionRow; checked: boolean; onToggle: () => void }) {
  const { line, status } = row;
  const profile = 'profile' in row ? row.profile : null;
  const summary = profile ? bulkProfileSummary(profile) : null;

  return <li className="flex items-start gap-3 px-3 py-2.5">
    <div className="min-w-16 text-[11px] text-text-secondary">Line {line}</div>
    <div className="min-w-0 flex-1 break-words">
      {profile && summary ? <>
        <p className="text-xs font-medium">{summary.engine} <span className="font-mono">{summary.address}</span></p>
        <p className="mt-1 text-[11px] text-text-secondary">
          User: {summary.user} · {profile.database ? `Database: ${profile.database}` : 'No default database'} · TLS: {BULK_TLS_LABELS[profile.ssl_mode]}
        </p>
      </> : <p className="text-xs text-text-secondary">{'reason' in row && row.reason}</p>}
      <p className={`mt-1 text-[11px] ${status === 'ready' ? 'text-accent' : 'text-text-secondary'}`}>{statusLabels[status]}</p>
    </div>
    {status === 'ready' && <input type="checkbox" checked={checked} onChange={onToggle} aria-label={`Import connection on line ${line}`}
      className="mt-0.5 h-4 w-4 shrink-0 accent-accent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent" />}
  </li>;
}

export function BulkConnectionImportDialog() {
  const [open, setOpen] = useState(false);
  const [input, setInput] = useState('');
  const [rows, setRows] = useState<BulkConnectionRow[] | null>(null);
  const [selected, setSelected] = useState(new Set<number>());
  const [savedCount, setSavedCount] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const inputId = useId();
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const stepRef = useRef<HTMLParagraphElement>(null);
  const step = savedCount !== null ? 'complete' : rows ? 'review' : 'paste';

  useEffect(() => {
    if (!open) return;
    (step === 'paste' ? inputRef.current : stepRef.current)?.focus();
  }, [open, step]);

  const reset = () => {
    setInput('');
    setRows(null);
    setSelected(new Set());
    setSavedCount(null);
    setError(null);
  };
  const changeOpen = (value: boolean) => {
    if (!value) reset();
    setOpen(value);
  };

  const preview = () => {
    const result = previewBulkConnections(input, useDatabaseStore.getState().savedConnections);
    setError(result.error ?? null);
    if (result.error) return;
    setInput('');
    setRows(result.rows);
    setSelected(new Set(result.rows.filter(row => row.status === 'ready').map(row => row.line)));
  };

  const save = () => {
    if (!rows) return;
    const profiles = rows.flatMap(row => row.status === 'ready' && selected.has(row.line) ? [row.profile] : []);
    if (!profiles.length) return;
    try {
      setSavedCount(useDatabaseStore.getState().importConnections(profiles));
      setError(null);
    } catch {
      setError('Could not save connections. No profiles were added. Try again.');
    }
  };

  return <Dialog.Root open={open} onOpenChange={changeOpen}>
    <Dialog.Trigger className="group flex items-center gap-2 text-[12px] text-text-muted transition-colors hover:text-accent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent">
      <span className="flex h-5 w-5 items-center justify-center rounded bg-surface transition-all group-hover:bg-accent/20 group-hover:text-accent"><ListPlus size={12} aria-hidden="true" /></span>
      Bulk Import
    </Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-50 bg-black/55 backdrop-blur-sm" />
      <Dialog.Content className="fixed left-1/2 top-1/2 z-50 flex max-h-[85vh] w-[min(640px,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-xl border border-border-strong bg-surface text-text-primary shadow-2xl focus:outline-none"
        onOpenAutoFocus={event => { event.preventDefault(); inputRef.current?.focus(); }}
        onInteractOutside={event => event.preventDefault()}>
        <header className="flex items-start gap-3 border-b border-border px-5 py-4">
          <div className="rounded-lg border border-border bg-background p-2 text-accent"><ListPlus size={18} aria-hidden="true" /></div>
          <div className="min-w-0 flex-1">
            <Dialog.Title className="text-sm font-semibold">Bulk Import Connections</Dialog.Title>
            <Dialog.Description className="mt-1 text-xs text-text-secondary">Save PostgreSQL, MySQL, MariaDB, Redis and MongoDB profiles without connecting.</Dialog.Description>
          </div>
          <Dialog.Close type="button" aria-label="Close bulk connection import" className="rounded p-1 text-text-secondary hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"><X size={16} aria-hidden="true" /></Dialog.Close>
        </header>
        <div className="min-h-0 overflow-y-auto p-5">
          {step === 'paste' && <>
            <label htmlFor={inputId} className="text-xs font-semibold">Connection URLs</label>
            <p id={`${inputId}-hint`} className="my-2 text-xs leading-relaxed text-text-secondary">
              Paste one URL per line, up to {MAX_BULK_CONNECTIONS}. Passwords are discarded at preview. PostgreSQL and MySQL TLS verifies server identity unless the URL specifies a different <code>sslmode</code>; Redis and MongoDB take TLS from the URL and always verify the server.
            </p>
            <textarea ref={inputRef} id={inputId} aria-describedby={`${inputId}-hint${error ? ` ${inputId}-error` : ''}`} value={input}
              onChange={event => { setInput(event.target.value); if (error) setError(null); }} autoComplete="off" autoCorrect="off" autoCapitalize="off" spellCheck={false}
              placeholder="postgres://reader@db.example.com/analytics" rows={6}
              className="block max-h-[35vh] min-h-20 w-full resize-y rounded-md border border-border-strong bg-background p-3 font-mono text-xs placeholder:text-text-muted focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent" />
          </>}
          {step === 'review' && rows && <>
            <p ref={stepRef} tabIndex={-1} className="text-xs font-semibold" aria-live="polite">
              {selected.size} selected · {rows.filter(row => row.status !== 'ready').length} skipped
            </p>
            <p className="mb-3 mt-1 text-xs text-text-secondary">Choose which new profiles to save. Existing connections won’t change.</p>
            <ul aria-label="Connection import preview" className="divide-y divide-border rounded-md border border-border bg-background">
              {rows.map(row => <ImportRow key={row.line} row={row} checked={selected.has(row.line)} onToggle={() => setSelected(previous => {
                const next = new Set(previous);
                if (next.has(row.line)) next.delete(row.line);
                else next.add(row.line);
                return next;
              })} />)}
            </ul>
          </>}
          {step === 'complete' && <p ref={stepRef} tabIndex={-1} className="text-sm" role="status">
            {savedCount === 0 ? 'No new connections were saved. The selected profiles already exist.' :
              `${savedCount} connection${savedCount === 1 ? '' : 's'} saved. No connections were opened.`}
          </p>}
          {error && <p id={`${inputId}-error`} role="alert" className="mt-3 text-xs text-text-primary">{error}</p>}
        </div>
        <footer className="flex flex-wrap justify-end gap-2 border-t border-border px-5 py-3">
          {step !== 'complete' && <Dialog.Close type="button" className={secondaryButton}>Cancel</Dialog.Close>}
          {step === 'paste' && <button type="button" className={primaryButton} onClick={preview}>Preview Connections</button>}
          {step === 'review' && <>
            <button type="button" className={secondaryButton} onClick={reset}>Paste Again</button>
            <button type="button" className={primaryButton} disabled={!selected.size} onClick={save}>Import Selected ({selected.size})</button>
          </>}
          {step === 'complete' && <Dialog.Close type="button" className={primaryButton}>Done</Dialog.Close>}
        </footer>
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}
