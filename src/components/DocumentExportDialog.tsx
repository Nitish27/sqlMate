import { useRef, useState } from 'react';
import * as Dialog from '@radix-ui/react-dialog';
import { invoke } from '@tauri-apps/api/core';
import { save } from '@tauri-apps/plugin-dialog';
import { Download, Loader2, Square, X } from 'lucide-react';
import { v4 as uuidv4 } from 'uuid';
import { EXPORT_FORMATS, defaultFileName, exportRequest, exportedText, type DocumentExportFormat, type PackedQuery } from '../utils/documentExport';
import { wasStopped } from '../utils/documentTabs';

interface Props {
  connectionId: string;
  db: string;
  collection: string;
  /** The filter, sort and projection to export, or why they cannot be read. */
  query: { value?: PackedQuery; error?: string };
  /** The top-level fields CSV can choose from, in the grid's order, and those chosen at first. */
  columns: string[];
  initialFields: string[];
  onClose: () => void;
}

/** Every document the query finds, every page, written by the backend straight to a file. */
export function DocumentExportDialog({ connectionId, db, collection, query, columns, initialFields, onClose }: Props) {
  const [format, setFormat] = useState<DocumentExportFormat>('json');
  const [fields, setFields] = useState<string[]>(initialFields);
  const [running, setRunning] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(query.error ?? null);
  const [done, setDone] = useState<string | null>(null);
  const runningRef = useRef(false);
  const chosen = EXPORT_FORMATS.find(item => item.value === format)!;
  const csv = format === 'csv';
  const blocked = !query.value || (csv && fields.length === 0);

  const close = () => { if (!runningRef.current) onClose(); };
  // Columns stay in the grid's order whatever order they are ticked in.
  const toggle = (field: string) =>
    setFields(current => (current.includes(field) ? current.filter(item => item !== field) : columns.filter(item => current.includes(item) || item === field)));

  const start = async () => {
    if (runningRef.current || !query.value || blocked) return;
    const path = await save({ defaultPath: defaultFileName(collection, format), filters: [{ name: chosen.label, extensions: [chosen.extension] }] });
    if (!path) return;
    const queryId = uuidv4();
    runningRef.current = true;
    setRunning(queryId);
    setError(null);
    setDone(null);
    try {
      const count = await invoke<number>('mongo_export', { connectionId, request: exportRequest({ db, collection, query: query.value, format, fields, path, queryId }) });
      setDone(exportedText(count, path));
    } catch (cause) {
      setError(wasStopped(cause) ? 'Export stopped. No file was written.' : String(cause).replace(/^Error: /, ''));
    } finally {
      runningRef.current = false;
      setRunning(null);
    }
  };

  return (
    <Dialog.Root open onOpenChange={open => { if (!open) close(); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-[80] bg-black/60 backdrop-blur-[2px]" />
        <Dialog.Content
          onEscapeKeyDown={event => { if (runningRef.current) event.preventDefault(); }}
          onPointerDownOutside={event => { if (runningRef.current) event.preventDefault(); }}
          className="fixed left-1/2 top-1/2 z-[81] flex max-h-[calc(100vh-32px)] w-[min(460px,calc(100vw-32px))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-y-auto rounded-xl border border-border-strong bg-background text-text-primary shadow-2xl focus:outline-none"
        >
          <header className="flex items-start gap-3 border-b border-border bg-surface px-5 py-4">
            <span className="rounded-lg border border-accent/25 bg-accent/10 p-2 text-accent"><Download size={17} aria-hidden="true" /></span>
            <div className="min-w-0 flex-1">
              <Dialog.Title className="text-sm font-semibold">Export documents</Dialog.Title>
              <Dialog.Description className="mt-1 break-words text-xs text-text-secondary">
                Every document in {db}.{collection} that the filter finds, with its sort and projection, not only the page shown.
              </Dialog.Description>
            </div>
            <Dialog.Close disabled={running !== null} aria-label="Close export" className="rounded p-1.5 text-text-muted hover:bg-hover hover:text-text-primary disabled:opacity-40"><X size={16} /></Dialog.Close>
          </header>
          <div className="space-y-3 px-5 py-4">
            <label className="block space-y-1.5 text-xs font-medium text-text-secondary">
              <span className="block">File format</span>
              <select value={format} disabled={running !== null} onChange={event => { setFormat(event.target.value as DocumentExportFormat); setDone(null); }}
                className="h-9 w-full rounded-md border border-border-strong bg-surface px-2.5 text-text-primary">
                {EXPORT_FORMATS.map(item => <option key={item.value} value={item.value}>{item.label}</option>)}
              </select>
            </label>
            {csv ? (
              <fieldset className="space-y-1.5">
                <legend className="text-xs font-medium text-text-secondary">Columns ({fields.length} of {columns.length})</legend>
                {columns.length === 0 ? (
                  <p className="text-xs text-text-muted">The columns come from the documents shown. Load some documents first.</p>
                ) : (
                  <div className="max-h-48 space-y-1 overflow-y-auto rounded-md border border-border bg-surface p-2">
                    {columns.map(column => (
                      <label key={column} className="flex items-center gap-2 text-xs text-text-primary">
                        <input type="checkbox" checked={fields.includes(column)} disabled={running !== null} onChange={() => toggle(column)} />
                        <span className="truncate font-mono">{column}</span>
                      </label>
                    ))}
                  </div>
                )}
                <p className="text-xs text-text-muted">Objects and arrays are written as Extended JSON text in their cell.</p>
              </fieldset>
            ) : (
              <p className="text-xs text-text-muted">
                Canonical Extended JSON keeps every type exactly{format === 'jsonLines' ? ', one document per line, as mongoexport writes it' : ''}. mongoimport reads it back.
              </p>
            )}
            {error && <p role="alert" className="rounded-md border border-red-500/30 bg-red-500/10 px-3 py-2 text-xs text-text-primary">{error}</p>}
            {done && <p role="status" className="break-words rounded-md border border-emerald-500/30 bg-emerald-500/10 px-3 py-2 text-xs text-text-primary">{done}</p>}
          </div>
          <footer className="flex items-center justify-end gap-2 border-t border-border bg-surface px-5 py-3">
            {running !== null ? (
              <>
                <span className="mr-auto flex items-center gap-1.5 text-xs text-text-secondary"><Loader2 size={13} className="animate-spin" aria-hidden="true" />Exporting…</span>
                <button type="button" onClick={() => void invoke('cancel_query', { queryId: running }).catch(() => {})}
                  className="flex items-center gap-1.5 rounded-md px-3 py-2 text-xs text-text-secondary hover:bg-hover"><Square size={11} />Stop</button>
              </>
            ) : (
              <>
                <Dialog.Close className="rounded-md px-3 py-2 text-xs text-text-secondary hover:bg-hover">{done ? 'Close' : 'Cancel'}</Dialog.Close>
                <button type="button" onClick={() => void start()} disabled={blocked}
                  className="rounded-md bg-accent px-3 py-2 text-xs font-semibold text-white hover:brightness-110 disabled:opacity-50">Export to file...</button>
              </>
            )}
          </footer>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
