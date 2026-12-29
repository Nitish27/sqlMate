import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Monaco } from '@monaco-editor/react';
import type { editor as MonacoEditor, Position } from 'monaco-editor';
import { Check, Copy, LoaderCircle, Play, ListChecks, Square, Trash2 } from 'lucide-react';
import { Group, Panel, Separator } from 'react-resizable-panels';
import { v4 as uuidv4 } from 'uuid';
import Editor from './MonacoEditor';
import { useDatabaseStore } from '../store/databaseStore';
import { useTransactionStore } from '../store/transactionStore';
import { requestReview } from '../utils/actionReview';
import { requestExecutionApproval } from '../utils/executionPolicy';
import { databaseLabel } from '../utils/redisKeys';
import {
  commandLines, MAX_CONSOLE_ENTRIES, type CommandDoc, type ConsoleClass, type ConsoleEntry, type ConsoleReply, type ConsoleScope,
} from '../utils/redisConsole';

const modelPath = (tabId: string) => `sqlmate-redis:///${encodeURIComponent(tabId)}.redis`;

/** Output outlives the component, so switching tabs keeps it. */
const entriesByTab = new Map<string, ConsoleEntry[]>();
/** Which connection each console's editor model belongs to, for completion. */
const modelConnections = new Map<string, string>();
const docsByConnection = new Map<string, Promise<CommandDoc[]>>();
let monacoInstance: Monaco | null = null;

const commandDocs = (connectionId: string) => {
  let docs = docsByConnection.get(connectionId);
  if (!docs) {
    docs = invoke<CommandDoc[]>('redis_command_docs', { connectionId }).catch(() => {
      docsByConnection.delete(connectionId);
      return [];
    });
    docsByConnection.set(connectionId, docs);
  }
  return docs;
};

useDatabaseStore.subscribe((state, previous) => {
  if (state.tabs === previous.tabs) return;
  const open = new Set(state.tabs.map(tab => tab.id));
  for (const id of [...entriesByTab.keys()]) if (!open.has(id)) entriesByTab.delete(id);
  for (const uri of [...modelConnections.keys()]) {
    const id = decodeURIComponent(uri.replace(/^sqlmate-redis:\/\/\//, '').replace(/\.redis$/, ''));
    if (open.has(id)) continue;
    modelConnections.delete(uri);
    const model = monacoInstance?.editor.getModel(monacoInstance.Uri.parse(uri));
    if (model && !model.isDisposed()) model.dispose();
  }
});

/** Registered once: the first word of a line is the command, strings are quoted, `#` starts a comment. */
const registerRedisLanguage = (monaco: Monaco) => {
  if (monacoInstance) return;
  monacoInstance = monaco;
  monaco.languages.register({ id: 'redis' });
  monaco.languages.setLanguageConfiguration('redis', {
    comments: { lineComment: '#' },
    autoClosingPairs: [{ open: '"', close: '"' }, { open: "'", close: "'" }],
    wordPattern: /[\w.|-]+/,
  });
  monaco.languages.setMonarchTokensProvider('redis', {
    ignoreCase: true,
    tokenizer: {
      root: [
        [/^\s*#.*$/, 'comment'],
        [/^\s*[A-Za-z][\w.|-]*/, 'keyword'],
        [/"/, 'string', '@double'],
        [/'/, 'string', '@single'],
        [/-?\d+(\.\d+)?(?=\s|$)/, 'number'],
        [/[^\s"']+/, ''],
      ],
      // redis-cli has no strings across lines, so an unclosed quote ends with its line.
      double: [[/[^"\\]*$/, 'string', '@pop'], [/\\.$/, 'string.escape', '@pop'], [/\\./, 'string.escape'], [/"/, 'string', '@pop'], [/[^"\\]+/, 'string']],
      single: [[/[^'\\]*$/, 'string', '@pop'], [/\\'/, 'string.escape'], [/'/, 'string', '@pop'], [/[^'\\]+/, 'string'], [/\\/, 'string']],
    },
  });
  monaco.languages.registerCompletionItemProvider('redis', {
    provideCompletionItems: async (model: MonacoEditor.ITextModel, position: Position) => {
      const connectionId = modelConnections.get(model.uri.toString());
      const before = model.getLineContent(position.lineNumber).slice(0, position.column - 1);
      // Only the command itself, at the start of a line.
      if (!connectionId || !/^\s*[\w.|-]*$/.test(before)) return { suggestions: [] };
      const word = model.getWordUntilPosition(position);
      const range = { startLineNumber: position.lineNumber, endLineNumber: position.lineNumber, startColumn: word.startColumn, endColumn: word.endColumn };
      const docs = await commandDocs(connectionId);
      return {
        suggestions: docs.map(doc => ({
          label: doc.name.toUpperCase(), insertText: doc.name.toUpperCase(), detail: doc.summary || undefined, range,
          kind: monaco.languages.CompletionItemKind.Keyword,
        })),
      };
    },
  });
};

const errorText = (error: unknown) => String(error).replace(/^Error: /, '');

const EntryBlock = ({ entry }: { entry: ConsoleEntry }) => {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copied]);
  const copy = () => void navigator.clipboard.writeText(entry.text).then(() => setCopied(true), () => undefined);
  return (
    <div className="border-b border-border px-3 py-2">
      <div className="flex items-center gap-2 font-mono text-xs">
        <span className="text-text-muted">{databaseLabel(entry.db)}&gt;</span>
        <span className="min-w-0 flex-1 truncate text-text-primary" title={entry.line}>{entry.line}</span>
        {entry.state === 'running' && <LoaderCircle size={12} className="animate-spin text-text-muted" aria-label="Running" />}
        {entry.elapsedMs !== null && <span className="shrink-0 text-[11px] text-text-muted">{entry.elapsedMs.toLocaleString()} ms</span>}
        {entry.state === 'done' && (
          <button type="button" onClick={copy} aria-label="Copy the reply" title="Copy the reply"
            className="rounded p-0.5 text-text-muted hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent">
            {copied ? <Check size={12} /> : <Copy size={12} />}
          </button>
        )}
      </div>
      {entry.state !== 'running' && (
        <pre className={`mt-1 whitespace-pre-wrap break-words font-mono text-xs ${
          entry.state === 'failed' ? 'text-danger-text' : entry.state === 'cancelled' ? 'text-text-muted' : entry.text.startsWith('(error)') ? 'text-danger-text' : 'text-text-primary'
        }`}>{entry.text}</pre>
      )}
      {entry.truncated && (
        <p className="mt-1 text-[11px] text-text-muted">The reply is longer than this: only the first 10,000 lines (at most 1 MB) are shown. Narrow the command down, such as with COUNT.</p>
      )}
    </div>
  );
};

/** A query tab on a Redis connection: commands one per line, each reply below the last. */
export const RedisConsole = ({ id, connectionId }: { id: string; connectionId: string }) => {
  const tab = useDatabaseStore(state => state.tabs.find(item => item.id === id));
  const updateTab = useDatabaseStore(state => state.updateTab);
  const addToHistory = useDatabaseStore(state => state.addToHistory);
  const resolvedTheme = useDatabaseStore(state => state.resolvedTheme);
  const appearance = useDatabaseStore(state => state.appearanceSettings.sqlEditor);
  const focusRequest = useDatabaseStore(state => state.queryEditorFocusRequest);
  const parsed = Number.parseInt(tab?.database ?? '0', 10);
  const db = Number.isInteger(parsed) && parsed >= 0 ? parsed : 0;

  const [entries, setEntriesState] = useState<ConsoleEntry[]>(() => entriesByTab.get(id) ?? []);
  const [running, setRunning] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [hasSelection, setHasSelection] = useState(false);
  const editorRef = useRef<MonacoEditor.IStandaloneCodeEditor | null>(null);
  const queryRef = useRef<string | null>(null);
  const runningRef = useRef(false);
  const nextId = useRef(entries.reduce((max, entry) => Math.max(max, entry.id), 0) + 1);
  const outputRef = useRef<HTMLDivElement | null>(null);

  const setEntries = (update: (current: ConsoleEntry[]) => ConsoleEntry[]) => {
    setEntriesState(current => {
      const next = update(current).slice(-MAX_CONSOLE_ENTRIES);
      entriesByTab.set(id, next);
      return next;
    });
  };
  const patch = (entryId: number, changes: Partial<ConsoleEntry>) =>
    setEntries(current => current.map(entry => entry.id === entryId ? { ...entry, ...changes } : entry));

  // A running command keeps the tab mounted when another tab is shown, as a running query does.
  useEffect(() => {
    useTransactionStore.getState().setRunning(id, running);
  }, [id, running]);
  useEffect(() => () => useTransactionStore.getState().setRunning(id, false), [id]);

  useEffect(() => {
    const output = outputRef.current;
    if (output) output.scrollTop = output.scrollHeight;
  }, [entries]);

  useEffect(() => {
    if (focusRequest?.tabId !== id || !editorRef.current) return;
    editorRef.current.focus();
    useDatabaseStore.setState({ queryEditorFocusRequest: null });
  }, [focusRequest, id]);

  /** Runs each line in turn and stops at the first one refused, cancelled or failed. */
  const run = async (mode: ConsoleScope) => {
    const editor = editorRef.current;
    const model = editor?.getModel();
    if (runningRef.current || !editor || !model) return;
    const selection = editor.getSelection();
    const lines = commandLines(model.getValue(), mode, editor.getPosition()?.lineNumber ?? 1, selection && {
      startLine: selection.startLineNumber, startColumn: selection.startColumn, endLine: selection.endLineNumber, endColumn: selection.endColumn,
    });
    if (lines.length === 0) {
      setNotice(mode === 'all' ? 'There are no commands to run.' : 'Place the cursor on a command.');
      return;
    }
    setNotice(null);
    runningRef.current = true;
    setRunning(true);
    try {
      for (const { text } of lines) {
        const entryId = nextId.current++;
        const add = (changes: Partial<ConsoleEntry>) =>
          setEntries(current => [...current, { id: entryId, db, line: text, state: 'running', text: '', truncated: false, elapsedMs: null, ...changes }]);
        let classified: ConsoleClass;
        try {
          classified = await invoke<ConsoleClass>('redis_classify', { connectionId, line: text });
        } catch (error) {
          add({ state: 'failed', text: errorText(error) });
          return;
        }
        if (classified.class === 'refused') {
          add({ state: 'failed', text: classified.reason ?? 'This command is not available in the console.' });
          return;
        }
        if (classified.warning) {
          const choice = await requestReview({ title: 'Run this command?', description: classified.warning, details: text,
            actions: [{ id: 'run', label: 'Run' }] });
          if (choice !== 'run') return;
        }
        let approvalToken: string | undefined;
        if (classified.class === 'write') {
          try {
            approvalToken = await requestExecutionApproval(connectionId, '', { kind: 'redis_command', payload: { db, line: text } },
              'Run', `${databaseLabel(db)}> ${text}`);
          } catch (error) {
            if (errorText(error) !== 'Execution cancelled') add({ state: 'failed', text: errorText(error) });
            return;
          }
        }
        const queryId = uuidv4();
        queryRef.current = queryId;
        add({});
        try {
          const reply = await invoke<ConsoleReply>('redis_run_command', {
            connectionId, request: { session_id: id, query_id: queryId, db, line: text }, expectedDatabase: '', approvalToken,
          });
          patch(entryId, { state: 'done', text: reply.text, truncated: reply.truncated, elapsedMs: reply.elapsed_ms });
          addToHistory({ sql: text, connectionId, database: String(db), executionTimeMs: reply.elapsed_ms });
        } catch (error) {
          const message = errorText(error);
          patch(entryId, message === 'Cancelled' ? { state: 'cancelled', text: 'Cancelled' } : { state: 'failed', text: message });
          return;
        } finally {
          queryRef.current = null;
        }
      }
    } finally {
      runningRef.current = false;
      setRunning(false);
    }
  };

  const cancel = () => {
    const queryId = queryRef.current;
    if (queryId) void invoke('cancel_query', { queryId }).catch(() => undefined);
  };

  const callbacks = useRef({ run, cancel });
  callbacks.current = { run, cancel };

  const editorOptions = useMemo(() => ({
    minimap: { enabled: false },
    fontSize: appearance.fontSize,
    fontFamily: appearance.fontFamily,
    lineNumbers: 'on' as const,
    scrollBeyondLastLine: false,
    automaticLayout: true,
    lineHeight: Math.round(appearance.fontSize * appearance.lineHeight),
    padding: { top: appearance.padding, bottom: appearance.padding },
    wordWrap: 'off' as const,
    quickSuggestions: { other: true, comments: false, strings: false },
  }), [appearance.fontFamily, appearance.fontSize, appearance.lineHeight, appearance.padding]);

  const toolButton = 'inline-flex h-7 items-center gap-1.5 rounded border border-border px-2 text-xs text-text-secondary hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:pointer-events-none disabled:opacity-40';
  const modifier = /Mac|iPhone|iPad/.test(navigator.platform) ? 'Cmd' : 'Ctrl';

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-1.5 border-b border-border bg-background px-2 py-1.5">
        <button type="button" className={toolButton} disabled={running} onClick={() => void run(hasSelection ? 'selection' : 'current')}
          title={`${hasSelection ? 'Run the selected commands' : 'Run the command on the cursor line'} (${modifier}+Enter)`}>
          <Play size={12} /><span>{hasSelection ? 'Run selection' : 'Run line'}</span>
        </button>
        <button type="button" className={toolButton} disabled={running} onClick={() => void run('all')} title={`Run every command (${modifier}+Shift+Enter)`}>
          <ListChecks size={12} /><span>Run all</span>
        </button>
        {running && (
          <button type="button" className={toolButton} onClick={cancel} title={`Stop the running command (${modifier}+.)`}>
            <Square size={12} /><span>Stop</span>
          </button>
        )}
        <span className="ml-1 rounded border border-border px-1.5 py-0.5 font-mono text-[11px] text-text-muted" title="Each console keeps the database it was opened on">
          {databaseLabel(db)}
        </span>
        {notice && <span role="status" className="ml-2 truncate text-xs text-text-muted">{notice}</span>}
        <div className="flex-1" />
        <button type="button" className={toolButton} disabled={entries.length === 0 || running} onClick={() => setEntries(() => [])}>
          <Trash2 size={12} /><span>Clear</span>
        </button>
      </div>
      <Group orientation="vertical" className="min-h-0 flex-1">
        <Panel id="commands" defaultSize={40} minSize={15} className="min-h-0">
          <Editor
            height="100%"
            path={modelPath(id)}
            keepCurrentModel
            defaultLanguage="redis"
            defaultValue={tab?.query ?? ''}
            theme={resolvedTheme === 'dark' ? 'vs-dark' : 'vs'}
            options={editorOptions}
            beforeMount={registerRedisLanguage}
            onChange={value => updateTab(id, { query: value ?? '' })}
            onMount={(editor, monaco) => {
              editorRef.current = editor;
              const model = editor.getModel();
              if (model) modelConnections.set(model.uri.toString(), connectionId);
              editor.onDidChangeCursorSelection(event => setHasSelection(!event.selection.isEmpty()));
              editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.Enter, () => {
                const selection = editor.getSelection();
                void callbacks.current.run(selection && !selection.isEmpty() ? 'selection' : 'current');
              });
              editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyMod.Shift | monaco.KeyCode.Enter, () => void callbacks.current.run('all'));
              editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.Period, () => callbacks.current.cancel());
              if (useDatabaseStore.getState().queryEditorFocusRequest?.tabId === id) {
                editor.focus();
                useDatabaseStore.setState({ queryEditorFocusRequest: null });
              }
            }}
          />
        </Panel>
        <Separator aria-label="Resize the console output"
          className="group relative z-10 flex h-2 shrink-0 cursor-row-resize items-center justify-center bg-background transition-colors hover:bg-accent/10 focus-visible:bg-accent/10 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent active:bg-accent/20">
          <div className="h-px w-full bg-border-strong transition-colors group-hover:h-0.5 group-hover:bg-accent group-focus-visible:bg-accent" />
        </Separator>
        <Panel id="output" defaultSize={60} minSize={15} className="flex min-h-0 flex-col">
          <div ref={outputRef} role="log" aria-label="Console output" className="min-h-0 flex-1 overflow-auto">
            {entries.length === 0 ? (
              <div className="p-4 text-xs text-text-muted">
                <p>Type a Redis command and press {modifier}+Enter. One command per line; lines starting with # are comments.</p>
                <p className="mt-1">Reads run right away. Commands that change data follow the connection's safety mode.</p>
              </div>
            ) : entries.map(entry => <EntryBlock key={entry.id} entry={entry} />)}
          </div>
        </Panel>
      </Group>
    </div>
  );
};
