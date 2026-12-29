import { useEffect, useId, useRef, useState } from 'react';
import * as Dialog from '@radix-ui/react-dialog';
import { Braces, X } from 'lucide-react';
import { planCollectionAction, runCollectionAction, wasCancelled } from '../utils/mongoWrites';

const secondaryButton = 'rounded-md border border-border-strong px-3 py-2 text-xs font-medium hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent';
const primaryButton = 'rounded-md bg-accent px-3 py-2 text-xs font-semibold text-white hover:bg-accent/90 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-50';
const inputClass = 'w-full rounded-md border border-border-strong bg-background px-2 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-muted focus:border-accent focus:outline-none';

/**
 * Creates an empty collection. MongoDB creates a database with its first collection, so a new
 * database name here creates the database too. Capped, time-series and validated collections are
 * made in the console.
 */
export const NewCollectionDialog = ({ open, connectionId, databases, database, onOpenChange, onCreated }: {
  open: boolean;
  connectionId: string;
  /** Offered as suggestions; any other name creates a database. */
  databases: string[];
  /** The database to start with, such as the one right-clicked. */
  database: string | null;
  onOpenChange: (open: boolean) => void;
  onCreated: (db: string, collection: string) => void;
}) => {
  const [db, setDb] = useState('');
  const [name, setName] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const dbRef = useRef<HTMLInputElement>(null);
  const nameRef = useRef<HTMLInputElement>(null);
  const id = useId();

  useEffect(() => {
    if (!open) return;
    setDb(database ?? '');
    setName('');
    setError(null);
  }, [open, database]);

  const create = async () => {
    const action = { action: 'create' as const, db: db.trim(), collection: name.trim() };
    if (!action.db) {
      setError('Enter a database name.');
      return;
    }
    setCreating(true);
    setError(null);
    try {
      // The backend checks the names and that the collection is new before any review.
      const plan = await planCollectionAction(connectionId, action);
      await runCollectionAction(connectionId, action, plan);
      onCreated(action.db, action.collection);
      onOpenChange(false);
    } catch (failure) {
      if (!wasCancelled(failure)) setError(String(failure).replace(/^Error: /, ''));
    } finally {
      setCreating(false);
    }
  };

  const isNewDatabase = db.trim() !== '' && !databases.includes(db.trim());

  return (
    <Dialog.Root open={open} onOpenChange={changed => { if (!creating) onOpenChange(changed); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-50 bg-black/55 backdrop-blur-sm" />
        <Dialog.Content className="fixed left-1/2 top-1/2 z-50 flex max-h-[85vh] w-[min(460px,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-xl border border-border-strong bg-surface text-text-primary shadow-2xl focus:outline-none"
          onOpenAutoFocus={event => { event.preventDefault(); (database ? nameRef : dbRef).current?.focus(); }}
          onInteractOutside={event => event.preventDefault()}>
          <header className="flex items-start gap-3 border-b border-border px-5 py-4">
            <div className="rounded-lg border border-border bg-background p-2 text-accent"><Braces size={18} aria-hidden="true" /></div>
            <div className="min-w-0 flex-1">
              <Dialog.Title className="text-sm font-semibold">New collection</Dialog.Title>
              <Dialog.Description className="mt-1 text-xs text-text-secondary">
                Creates an empty collection. Make capped, time-series or validated collections in the console.
              </Dialog.Description>
            </div>
            <Dialog.Close type="button" aria-label="Close" className="rounded p-1 text-text-secondary hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"><X size={16} aria-hidden="true" /></Dialog.Close>
          </header>
          <form className="min-h-0 space-y-4 overflow-y-auto p-5" onSubmit={event => { event.preventDefault(); void create(); }}>
            <label className="block text-xs font-semibold">
              Database
              <input ref={dbRef} value={db} onChange={event => setDb(event.target.value)} spellCheck={false} autoComplete="off"
                list={`${id}-databases`} aria-describedby={`${id}-database-note`} className={`${inputClass} mt-1`} />
              <datalist id={`${id}-databases`}>
                {databases.map(name => <option key={name} value={name} />)}
              </datalist>
              <span id={`${id}-database-note`} className="mt-1 block font-normal text-text-muted">
                {isNewDatabase ? 'A new database: MongoDB creates it with this collection.' : 'An existing database, or a new name to create one.'}
              </span>
            </label>
            <label className="block text-xs font-semibold">
              Name
              <input ref={nameRef} value={name} onChange={event => setName(event.target.value)} spellCheck={false} autoComplete="off"
                placeholder="orders" className={`${inputClass} mt-1`} />
            </label>
            {error && <p role="alert" className="text-xs text-danger-text">{error}</p>}
            <button type="submit" hidden aria-hidden="true" tabIndex={-1} />
          </form>
          <footer className="flex justify-end gap-2 border-t border-border px-5 py-3">
            <Dialog.Close type="button" className={secondaryButton} disabled={creating}>Cancel</Dialog.Close>
            <button type="button" className={primaryButton} disabled={creating} onClick={() => void create()}>
              {creating ? 'Creating...' : 'Create collection'}
            </button>
          </footer>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
};
