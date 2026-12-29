import { useMemo, useState } from 'react';
import * as Dialog from '@radix-ui/react-dialog';
import { FileJson, X } from 'lucide-react';
import Editor from './MonacoEditor';
import { useDatabaseStore } from '../store/databaseStore';
import type { BsonDocument } from '../utils/bsonView';
import { documentText } from '../utils/documentDrafts';
import { parseDocumentText } from '../utils/mongoShell';

export interface DocumentEditorTarget {
  mode: 'edit' | 'insert';
  title: string;
  /** What the editor starts with. */
  doc: BsonDocument;
}

interface DocumentEditorProps {
  target: DocumentEditorTarget;
  /** Takes the edited document into the pending changes; returns why it cannot, or null. */
  onApply: (doc: BsonDocument) => string | null;
  onClose: () => void;
}

/** One whole document in mongosh syntax. Applying puts the changes in the review; nothing is saved here. */
export const DocumentEditor = ({ target, onApply, onClose }: DocumentEditorProps) => {
  const theme = useDatabaseStore(state => state.resolvedTheme);
  const appearance = useDatabaseStore(state => state.appearanceSettings.sqlEditor);
  const initial = useMemo(() => documentText(target.doc), [target.doc]);
  const [text, setText] = useState(initial);
  const [error, setError] = useState<string | null>(null);

  const apply = () => {
    const parsed = parseDocumentText(text);
    if (!parsed.value) {
      setError(parsed.error ?? 'Enter one document.');
      return;
    }
    const problem = onApply(parsed.value);
    if (problem) setError(problem);
    else onClose();
  };

  return (
    <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-[80] bg-black/70 backdrop-blur-[2px]" />
        <Dialog.Content
          className="fixed left-1/2 top-1/2 z-[81] flex h-[min(720px,calc(100vh-32px))] w-[min(860px,calc(100vw-32px))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-xl border border-border-strong bg-background text-text-primary shadow-2xl focus:outline-none"
          onKeyDown={event => {
            if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
              event.preventDefault();
              apply();
            }
          }}>
          <header className="flex shrink-0 items-start gap-3 border-b border-border bg-surface px-5 py-4">
            <span className="rounded-lg border border-accent/25 bg-accent/10 p-2 text-accent"><FileJson size={18} /></span>
            <div className="min-w-0 flex-1">
              <Dialog.Title className="text-base font-semibold">{target.title}</Dialog.Title>
              <Dialog.Description className="mt-1 text-xs text-text-secondary">
                mongosh syntax: Int32(5), Double(2), Long("…"), ISODate("…") and the other constructors keep every type as it is; a plain 5 is an Int32 and 2.5 a Double.
                {target.mode === 'edit' ? ' Only the fields you change are saved; field order stays as on the server.' : ' Leave out _id and the server adds an ObjectId.'}
              </Dialog.Description>
            </div>
            <Dialog.Close aria-label="Close the document editor" className="rounded-md p-1.5 text-text-muted hover:bg-hover hover:text-text-primary">
              <X size={17} />
            </Dialog.Close>
          </header>
          <div className="min-h-0 flex-1">
            <Editor
              height="100%"
              defaultLanguage="javascript"
              theme={theme === 'dark' ? 'vs-dark' : 'vs'}
              value={text}
              onChange={value => { setText(value ?? ''); setError(null); }}
              loading={<pre className="h-full w-full overflow-auto p-4 text-xs">{initial}</pre>}
              options={{
                ariaLabel: target.title,
                automaticLayout: true,
                minimap: { enabled: false },
                scrollBeyondLastLine: false,
                tabSize: 2,
                fontFamily: appearance.fontFamily,
                fontSize: appearance.fontSize,
                padding: { top: appearance.padding, bottom: appearance.padding },
              }}
            />
          </div>
          <footer className="flex shrink-0 items-center gap-3 border-t border-border bg-surface px-5 py-3">
            <p role={error ? 'alert' : 'status'} className={`min-w-0 flex-1 break-words text-xs ${error ? 'text-danger-text' : 'text-text-muted'}`}>
              {error ?? 'Nothing is saved until you Save in the review below the documents.'}
            </p>
            <Dialog.Close className="rounded-md border border-border-strong px-3 py-1.5 text-xs hover:bg-hover">Cancel</Dialog.Close>
            <button type="button" onClick={apply} className="rounded-md bg-accent px-3 py-1.5 text-xs font-medium text-white hover:opacity-90">
              {target.mode === 'edit' ? 'Apply changes' : 'Add document'}
            </button>
          </footer>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
};
