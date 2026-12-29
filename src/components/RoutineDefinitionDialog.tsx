import { useEffect, useState } from 'react';
import * as Dialog from '@radix-ui/react-dialog';
import Editor from './MonacoEditor';
import { invoke } from '@tauri-apps/api/core';
import { Clipboard, Code, Loader2, X } from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';

export interface RoutineDefinitionTarget {
  connectionId: string;
  expectedDatabase: string;
  schema: string;
  oid: number;
  label: string;
  kind: 'Function' | 'Procedure';
  trigger: HTMLButtonElement;
}

export function RoutineDefinitionDialog({ target, onClose }: {
  target: RoutineDefinitionTarget;
  onClose: () => void;
}) {
  const { connectionId, expectedDatabase, schema, oid, label, kind, trigger } = target;
  const isCurrent = useDatabaseStore(state => state.activeConnectionId === connectionId
    && state.activeDatabase === expectedDatabase);
  const theme = useDatabaseStore(state => state.resolvedTheme);
  const appearance = useDatabaseStore(state => state.appearanceSettings.sqlEditor);
  const [result, setResult] = useState<{ sql: string | null } | { error: string } | null>(null);
  const [attempt, setAttempt] = useState(0);
  const [notice, setNotice] = useState('');

  useEffect(() => {
    if (!isCurrent) return;
    let cancelled = false;
    invoke<string | null>('get_postgres_routine_definition', { connectionId, expectedDatabase, schema, oid })
      .then(sql => { if (!cancelled) setResult({ sql }); })
      .catch(error => { if (!cancelled) setResult({ error: String(error) }); });
    return () => { cancelled = true; };
  }, [connectionId, expectedDatabase, schema, oid, isCurrent, attempt]);

  const sql = isCurrent && result && 'sql' in result ? result.sql : null;
  const error = !isCurrent
    ? 'The active connection or database changed. Refresh the sidebar and select the routine again.'
    : result && 'error' in result ? result.error : null;

  return (
    <Dialog.Root open onOpenChange={open => { if (!open) onClose(); }}>
      <Dialog.Portal>
        <Dialog.Overlay className="fixed inset-0 z-[80] bg-black/70 backdrop-blur-[2px]" />
        <Dialog.Content
          className="fixed left-1/2 top-1/2 z-[81] flex h-[min(740px,calc(100vh-32px))] w-[min(980px,calc(100vw-32px))] -translate-x-1/2 -translate-y-1/2 flex-col overflow-hidden rounded-xl border border-border-strong bg-background text-text-primary shadow-2xl focus:outline-none"
          onCloseAutoFocus={event => {
            if (trigger.isConnected) {
              event.preventDefault();
              trigger.focus();
            }
          }}
        >
          <header className="flex shrink-0 items-start gap-3 border-b border-border bg-surface px-5 py-4">
            <span className="rounded-lg border border-accent/25 bg-accent/10 p-2 text-accent"><Code size={18} /></span>
            <div className="min-w-0 flex-1">
              <Dialog.Title className="text-base font-semibold">{kind} Definition</Dialog.Title>
              <Dialog.Description className="mt-1 text-xs text-text-secondary">
                <span className="break-words font-mono text-text-primary">{label}</span>
                <span className="mt-1 block">Read-only SQL from {expectedDatabase}. Nothing is executed or changed.</span>
              </Dialog.Description>
            </div>
            <Dialog.Close aria-label="Close routine definition" className="rounded-md p-1.5 text-text-muted hover:bg-hover hover:text-text-primary">
              <X size={17} />
            </Dialog.Close>
          </header>

          <div className="min-h-0 flex-1 overflow-auto">
            {error ? (
              <div className="space-y-3 p-5 text-sm">
                <p role="alert" className="break-words text-text-secondary">{error}</p>
                {isCurrent && <button type="button" className="rounded-md border border-border-strong px-3 py-1.5 text-xs text-accent hover:bg-hover" onClick={() => {
                  setResult(null);
                  setAttempt(value => value + 1);
                }}>Retry</button>}
              </div>
            ) : !result ? (
              <p role="status" className="flex items-center gap-2 p-5 text-sm text-text-secondary"><Loader2 size={15} className="animate-spin" /> Loading definition...</p>
            ) : sql === null ? (
              <p className="p-5 text-sm text-text-secondary">Aggregate SQL definitions are not supported in this viewer.</p>
            ) : (
              <Editor
                height="100%"
                defaultLanguage="sql"
                theme={theme === 'dark' ? 'vs-dark' : 'vs'}
                value={sql}
                loading={<pre className="h-full w-full overflow-auto p-4 text-xs">{sql}</pre>}
                options={{
                  ariaLabel: 'Read-only routine SQL definition',
                  automaticLayout: true,
                  domReadOnly: true,
                  readOnly: true,
                  minimap: { enabled: false },
                  scrollBeyondLastLine: false,
                  fontFamily: appearance.fontFamily,
                  fontSize: appearance.fontSize,
                  padding: { top: appearance.padding, bottom: appearance.padding },
                }}
              />
            )}
          </div>

          {sql !== null && <footer className="flex shrink-0 items-center justify-end gap-3 border-t border-border bg-surface px-5 py-3">
            <span role="status" className="text-xs text-text-secondary">{notice}</span>
            <button type="button" onClick={async () => {
              try {
                await navigator.clipboard.writeText(sql);
                setNotice('Definition copied.');
              } catch {
                setNotice('Could not copy the definition.');
              }
            }} className="flex items-center gap-2 rounded-md border border-border-strong px-3 py-1.5 text-xs hover:bg-hover">
              <Clipboard size={14} /> Copy SQL
            </button>
          </footer>}
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  );
}
