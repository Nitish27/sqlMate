import * as Dialog from '@radix-ui/react-dialog';
import { BSON } from 'bson';
import { AlertTriangle, X } from 'lucide-react';
import { READ_OPTIONS, fromBase64, shellText } from '../utils/bsonView';
import type { DocumentConflict } from '../utils/documentDrafts';


interface DocumentConflictDialogProps {
  conflicts: DocumentConflict[];
  busy: boolean;
  /** Drop your changes to these documents and load them again. */
  onReload: () => void;
  /** Save your field changes to them without checking what they hold now. */
  onOverwrite: () => void;
  onClose: () => void;
}

const idText = (packed: string) => {
  try {
    return shellText(BSON.deserialize(fromBase64(packed), READ_OPTIONS)._id);
  } catch {
    return 'unknown _id';
  }
};

/** After a Save: documents that changed on the server since they were loaded, so nothing was written to them. */
export const DocumentConflictDialog = ({ conflicts, busy, onReload, onOverwrite, onClose }: DocumentConflictDialogProps) => {
  const count = conflicts.length;
  const noun = count === 1 ? 'document' : 'documents';
  return (
    <Dialog.Root open onOpenChange={open => { if (!open && !busy) onClose(); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-[80] bg-black/70 backdrop-blur-[2px]" />
        <Dialog.Content className="fixed left-1/2 top-1/2 z-[81] flex max-h-[min(560px,calc(100vh-32px))] w-[min(560px,calc(100vw-32px))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-xl border border-border-strong bg-background text-text-primary shadow-2xl focus:outline-none">
          <header className="flex shrink-0 items-start gap-3 border-b border-border bg-surface px-5 py-4">
            <span className="rounded-lg border border-amber-500/30 bg-amber-500/10 p-2 text-warning-text"><AlertTriangle size={18} /></span>
            <div className="min-w-0 flex-1">
              <Dialog.Title className="text-base font-semibold">{count.toLocaleString('en-US')} {noun} changed since you loaded {count === 1 ? 'it' : 'them'}</Dialog.Title>
              <Dialog.Description className="mt-1 text-xs text-text-secondary">
                Someone else changed a field you edited, so nothing was saved to {count === 1 ? 'this document' : 'these documents'}. Your changes are kept.
              </Dialog.Description>
            </div>
            <Dialog.Close aria-label="Close" disabled={busy} className="rounded-md p-1.5 text-text-muted hover:bg-hover hover:text-text-primary">
              <X size={17} />
            </Dialog.Close>
          </header>
          <ul className="min-h-0 flex-1 space-y-1 overflow-auto px-5 py-3 font-mono text-[11px]">
            {conflicts.map(conflict => (
              <li key={conflict.id} className="truncate text-text-primary" title={conflict.message ?? undefined}>_id: {idText(conflict.id)}</li>
            ))}
          </ul>
          <div className="space-y-1 border-t border-border px-5 py-3 text-xs text-text-secondary">
            <p><span className="font-medium text-text-primary">Reload</span> drops your changes to {count === 1 ? 'it' : 'them'} and shows what the server holds now.</p>
            <p><span className="font-medium text-text-primary">Overwrite</span> saves your field changes over theirs. Fields you did not edit keep their values, including theirs.</p>
          </div>
          <footer className="flex shrink-0 items-center justify-end gap-2 border-t border-border bg-surface px-5 py-3">
            <Dialog.Close disabled={busy} className="rounded-md border border-border-strong px-3 py-1.5 text-xs hover:bg-hover disabled:opacity-50">Keep editing</Dialog.Close>
            <button type="button" disabled={busy} onClick={onReload} className="rounded-md border border-border-strong px-3 py-1.5 text-xs hover:bg-hover disabled:opacity-50">Reload</button>
            <button type="button" disabled={busy} onClick={onOverwrite} className="rounded-md bg-red-600 px-3 py-1.5 text-xs font-medium text-white hover:bg-red-500 disabled:opacity-50">Overwrite</button>
          </footer>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
};
