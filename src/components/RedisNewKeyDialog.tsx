import { useEffect, useId, useRef, useState } from 'react';
import * as Dialog from '@radix-ui/react-dialog';
import { KeyRound, Plus, X } from 'lucide-react';
import { databaseLabel, newKeyAction, type KeySummary, type NewKeyKind } from '../utils/redisKeys';
import { runKeyAction, wasCancelled } from '../utils/redisWrites';

const secondaryButton = 'rounded-md border border-border-strong px-3 py-2 text-xs font-medium hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent';
const primaryButton = 'rounded-md bg-accent px-3 py-2 text-xs font-semibold text-white hover:bg-accent/90 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-50';
const inputClass = 'w-full rounded-md border border-border-strong bg-background px-2 py-1.5 font-mono text-xs text-text-primary placeholder:text-text-muted focus:border-accent focus:outline-none';

const KINDS: { value: NewKeyKind; label: string }[] = [
  { value: 'string', label: 'String' },
  { value: 'hash', label: 'Hash' },
  { value: 'list', label: 'List' },
  { value: 'set', label: 'Set' },
  { value: 'zset', label: 'Sorted set' },
];

const emptyRow = () => ({ name: '', value: '', score: '' });

/** Creates one key with its first value. Redis keeps no empty collections, so they start with an item. */
export const RedisNewKeyDialog = ({ open, connectionId, db, onOpenChange, onCreated }: {
  open: boolean;
  connectionId: string;
  db: number;
  onOpenChange: (open: boolean) => void;
  onCreated: (summary: KeySummary) => void;
}) => {
  const [name, setName] = useState('');
  const [kind, setKind] = useState<NewKeyKind>('string');
  const [ttl, setTtl] = useState('');
  const [text, setText] = useState('');
  const [rows, setRows] = useState([emptyRow()]);
  const [error, setError] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const nameRef = useRef<HTMLInputElement>(null);
  const id = useId();

  useEffect(() => {
    if (!open) return;
    setName('');
    setKind('string');
    setTtl('');
    setText('');
    setRows([emptyRow()]);
    setError(null);
  }, [open]);

  const setRow = (index: number, values: Partial<ReturnType<typeof emptyRow>>) =>
    setRows(current => current.map((row, position) => position === index ? { ...row, ...values } : row));

  const create = async () => {
    const result = newKeyAction({ db, name, kind, ttl, text, rows });
    if ('error' in result) {
      setError(result.error);
      return;
    }
    setCreating(true);
    setError(null);
    try {
      await runKeyAction(connectionId, result.action);
      const action = result.action;
      if (action.action === 'create') onCreated({ key: action.key, kind, ttl_ms: action.ttl_ms, size: null });
      onOpenChange(false);
    } catch (failure) {
      if (!wasCancelled(failure)) setError(String(failure).replace(/^Error: /, ''));
    } finally {
      setCreating(false);
    }
  };

  const nameColumn = kind === 'hash' ? 'Field' : kind === 'set' || kind === 'zset' ? 'Member' : null;
  const valueColumn = kind === 'hash' || kind === 'list' ? 'Value' : null;

  return (
    <Dialog.Root open={open} onOpenChange={changed => { if (!creating) onOpenChange(changed); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-50 bg-black/55 backdrop-blur-sm" />
        <Dialog.Content className="fixed left-1/2 top-1/2 z-50 flex max-h-[85vh] w-[min(560px,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-xl border border-border-strong bg-surface text-text-primary shadow-2xl focus:outline-none"
          onOpenAutoFocus={event => { event.preventDefault(); nameRef.current?.focus(); }}
          onInteractOutside={event => event.preventDefault()}>
          <header className="flex items-start gap-3 border-b border-border px-5 py-4">
            <div className="rounded-lg border border-border bg-background p-2 text-accent"><KeyRound size={18} aria-hidden="true" /></div>
            <div className="min-w-0 flex-1">
              <Dialog.Title className="text-sm font-semibold">New key in {databaseLabel(db)}</Dialog.Title>
              <Dialog.Description className="mt-1 text-xs text-text-secondary">The key is created only if no key has this name yet.</Dialog.Description>
            </div>
            <Dialog.Close type="button" aria-label="Close" className="rounded p-1 text-text-secondary hover:bg-hover focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"><X size={16} aria-hidden="true" /></Dialog.Close>
          </header>
          <form className="min-h-0 space-y-4 overflow-y-auto p-5" onSubmit={event => { event.preventDefault(); void create(); }}>
            <div className="grid grid-cols-[1fr_9rem] gap-3">
              <label className="text-xs font-semibold">
                Name
                <input ref={nameRef} value={name} onChange={event => setName(event.target.value)} spellCheck={false} autoComplete="off"
                  placeholder="user:42" className={`${inputClass} mt-1`} />
              </label>
              <label className="text-xs font-semibold">
                Type
                <select value={kind} onChange={event => setKind(event.target.value as NewKeyKind)} className={`${inputClass} mt-1 font-sans`}>
                  {KINDS.map(option => <option key={option.value} value={option.value}>{option.label}</option>)}
                </select>
              </label>
            </div>

            {kind === 'string' ? (
              <label className="block text-xs font-semibold">
                Value
                <textarea value={text} onChange={event => setText(event.target.value)} rows={5} spellCheck={false}
                  className={`${inputClass} mt-1 resize-y`} />
              </label>
            ) : (
              <fieldset>
                <legend className="text-xs font-semibold">{kind === 'list' ? 'Items' : kind === 'hash' ? 'Fields' : 'Members'}</legend>
                <div className="mt-1 space-y-1.5">
                  {rows.map((row, index) => (
                    <div key={index} className="flex items-start gap-1.5">
                      {nameColumn && <input aria-label={`${nameColumn} ${index + 1}`} placeholder={nameColumn} value={row.name}
                        onChange={event => setRow(index, { name: event.target.value })} className={inputClass} />}
                      {valueColumn && <input aria-label={`${valueColumn} ${index + 1}`} placeholder={valueColumn} value={row.value}
                        onChange={event => setRow(index, { value: event.target.value })} className={inputClass} />}
                      {kind === 'zset' && <input aria-label={`Score ${index + 1}`} placeholder="Score" value={row.score}
                        onChange={event => setRow(index, { score: event.target.value })} className={`${inputClass} w-28 shrink-0`} />}
                      <button type="button" aria-label={`Remove row ${index + 1}`} disabled={rows.length === 1}
                        onClick={() => setRows(current => current.filter((_, position) => position !== index))}
                        className="mt-1 rounded p-1 text-text-muted hover:bg-hover hover:text-text-primary disabled:opacity-30"><X size={12} /></button>
                    </div>
                  ))}
                </div>
                <button type="button" onClick={() => setRows(current => [...current, emptyRow()])}
                  className="mt-2 inline-flex items-center gap-1 text-xs text-accent hover:underline"><Plus size={12} />Add {kind === 'list' ? 'item' : kind === 'hash' ? 'field' : 'member'}</button>
              </fieldset>
            )}

            <label className="block text-xs font-semibold">
              Time to live <span className="font-normal text-text-muted">(optional)</span>
              <input value={ttl} onChange={event => setTtl(event.target.value)} placeholder="90s, 15m, 2h, 1d" aria-describedby={`${id}-ttl`}
                className={`${inputClass} mt-1`} />
              <span id={`${id}-ttl`} className="mt-1 block font-normal text-text-muted">Empty: the key does not expire.</span>
            </label>
            {error && <p role="alert" className="text-xs text-danger-text">{error}</p>}
            <button type="submit" hidden aria-hidden="true" tabIndex={-1} />
          </form>
          <footer className="flex justify-end gap-2 border-t border-border px-5 py-3">
            <Dialog.Close type="button" className={secondaryButton} disabled={creating}>Cancel</Dialog.Close>
            <button type="button" className={primaryButton} disabled={creating} onClick={() => void create()}>
              {creating ? 'Creating...' : 'Create key'}
            </button>
          </footer>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
};
