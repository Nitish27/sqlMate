import { useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import type { Monaco } from '@monaco-editor/react';
import type { editor as MonacoEditor, Position } from 'monaco-editor';
import { Check, Copy, Download, ExternalLink, ListChecks, LoaderCircle, Lock, Play, Square, Trash2 } from 'lucide-react';
import { Group, Panel, Separator } from 'react-resizable-panels';
import { v4 as uuidv4 } from 'uuid';
import Editor from './MonacoEditor';
import { DocumentGrid } from './DocumentGrid';
import { DocumentJsonView, documentText, smallButton } from './DocumentJsonView';
import { DocumentTreeView, type TreeFocus } from './DocumentTreeView';
import { DocumentExportDialog } from './DocumentExportDialog';
import { useDatabaseStore } from '../store/databaseStore';
import { useTransactionStore } from '../store/transactionStore';
import { requestReview } from '../utils/actionReview';
import type { BsonDocument } from '../utils/bsonView';
import { requestExecutionApproval } from '../utils/executionPolicy';
import { documentDraftCount } from '../utils/documentDrafts';
import { DOCUMENT_VIEWS, findDocumentsTab, gridColumns, type DocumentView, type SampleResult } from '../utils/documentTabs';
import { packQuery } from '../utils/documentExport';
import { completionContext, completionItems, type CompletionItem } from '../utils/mongoCompletion';
import {
  consoleView, decodeConsoleReply, documentTarget, resultText, statementsToRun, writeSummary,
  type ConsoleResult, type DocumentTarget, type RunScope,
} from '../utils/mongoConsole';
import { parseConsole, toWire, type ShellError, type Statement } from '../utils/mongoShell';

const SCHEME = 'sqlmate-mongo';
const modelPath = (tabId: string) => `${SCHEME}:///${encodeURIComponent(tabId)}.mongosh`;
const MAX_ENTRIES = 50;
/** More stops adding to a result past this many documents; the documents tab pages through the rest. */
const MAX_SHOWN = 1_000;
/** How long completion keeps a database's collections and a collection's sampled fields. */
const CACHE_MS = 5 * 60_000;

interface Entry {
  id: number;
  db: string;
  text: string;
  state: 'running' | 'done' | 'failed' | 'cancelled';
  result: ConsoleResult | null;
  error: string | null;
  target: DocumentTarget | null;
  view: DocumentView;
  /** An error from More, shown under the documents. */
  moreError: string | null;
}

/** Output outlives the component, so switching tabs keeps it. */
const entriesByTab = new Map<string, Entry[]>();
/** The entry whose result the backend still holds a cursor for, per tab: only it offers More. */
const cursorEntry = new Map<string, number | null>();
/** The connection and tab of each console's editor model, for completion. */
const models = new Map<string, { connectionId: string; tabId: string }>();
const cached = new Map<string, { at: number; value: Promise<unknown> }>();
let monacoInstance: Monaco | null = null;

/** A cached request; a failed one is forgotten so it can be tried again. */
function remember<T>(key: string, load: () => Promise<T>, fallback: T): Promise<T> {
  const hit = cached.get(key);
  if (hit && Date.now() - hit.at < CACHE_MS) return hit.value as Promise<T>;
  const value = load().catch(() => {
    cached.delete(key);
    return fallback;
  });
  cached.set(key, { at: Date.now(), value });
  return value;
}

useDatabaseStore.subscribe((state, previous) => {
  if (state.tabs === previous.tabs) return;
  const open = new Set(state.tabs.map(tab => tab.id));
  for (const id of [...entriesByTab.keys()]) if (!open.has(id)) entriesByTab.delete(id);
  for (const id of [...cursorEntry.keys()]) if (!open.has(id)) cursorEntry.delete(id);
  for (const [uri, { tabId }] of [...models]) {
    if (open.has(tabId)) continue;
    models.delete(uri);
    const model = monacoInstance?.editor.getModel(monacoInstance.Uri.parse(uri));
    if (model && !model.isDisposed()) model.dispose();
  }
});

const KINDS: Record<CompletionItem['kind'], string> = {
  collection: 'Folder', method: 'Method', field: 'Field', operator: 'Operator', stage: 'Module', keyword: 'Keyword',
};

/** Registered once, for every console: completion from the text before the cursor. */
const registerCompletion = (monaco: Monaco) => {
  if (monacoInstance) return;
  monacoInstance = monaco;
  monaco.languages.registerCompletionItemProvider('mongosh', {
    triggerCharacters: ['.', '$'],
    provideCompletionItems: async (model: MonacoEditor.ITextModel, position: Position) => {
      const owner = models.get(model.uri.toString());
      const spot = owner ? completionContext(model.getValue(), model.getOffsetAt(position)) : null;
      if (!owner || !spot) return { suggestions: [] };
      const { connectionId, tabId } = owner;
      const state = useDatabaseStore.getState();
      const current = state.tabs.find(tab => tab.id === tabId)?.database ?? 'test';
      const context = spot.context;
      const db = ('db' in context ? context.db : null) ?? current;
      const collections = context.kind === 'db'
        ? remember(`c:${connectionId}:${db}`, () => invoke<{ name: string }[]>('mongo_collections', { connectionId, database: db })
          .then(found => found.map(info => info.name)), [] as string[])
        : Promise.resolve([] as string[]);
      const fields = context.kind === 'key' && context.collection
        ? remember(`f:${connectionId}:${db}:${context.collection}`, () => invoke<SampleResult>('mongo_sample', { connectionId, database: db, collection: context.collection })
          .then(result => result.fields.map(field => field.path)), [] as string[][])
        : Promise.resolve([] as string[][]);
      const server = remember(`s:${connectionId}`, () => invoke<{ version: string }>('mongo_server_info', { connectionId }).then(info => info.version), null as string | null);
      const host = state.savedConnections.find(item => item.id === connectionId)?.host ?? '';
      const items = completionItems(spot, {
        collections: await collections, fields: await fields, serverVersion: await server, atlas: /\.mongodb\.net\b/i.test(host),
      });
      const start = model.getPositionAt(spot.from);
      const range = { startLineNumber: start.lineNumber, startColumn: start.column, endLineNumber: position.lineNumber, endColumn: position.column };
      return {
        suggestions: items.map((item, index) => ({
          label: item.label, insertText: item.insertText, detail: item.detail, range, filterText: item.label,
          sortText: String(index).padStart(5, '0'),
          kind: monaco.languages.CompletionItemKind[KINDS[item.kind] as keyof typeof monaco.languages.CompletionItemKind],
        })),
      };
    },
  });
};

const errorText = (error: unknown) => String(error).replace(/^Error: /, '');

/** Methods whose result the backend keeps a cursor for, so More continues it. */
const CURSOR_METHODS = new Set(['find', 'aggregate', 'getIndexes', 'stats']);
const opensCursor = (statement: Statement) => statement.kind === 'it' || (statement.kind === 'call' && statement.collection !== null && CURSOR_METHODS.has(statement.method));

const resultCopy = (result: ConsoleResult | null): string => {
  switch (result?.kind) {
    case 'documents': return result.docs.map(documentText).join('\n');
    case 'value': return resultText(result.value);
    case 'write': return resultText(result.result);
    case 'reply': return resultText(result.reply);
    case 'use': return `switched to db ${result.db}`;
    default: return '';
  }
};

const ViewSwitch = ({ view, onChange }: { view: DocumentView; onChange: (view: DocumentView) => void }) => (
  <div role="radiogroup" aria-label="Result view" className="flex overflow-hidden rounded border border-border">
    {DOCUMENT_VIEWS.map(option => (
      <button key={option} type="button" role="radio" aria-checked={view === option} onClick={() => onChange(option)}
        className={`px-1.5 text-[11px] leading-5 focus:outline-none focus-visible:ring-1 focus-visible:ring-accent ${view === option ? 'bg-accent/20 text-text-primary' : 'text-text-muted hover:bg-surface hover:text-text-primary'}`}>
        {option === 'grid' ? 'Grid' : option === 'json' ? 'JSON' : 'Tree'}
      </button>
    ))}
  </div>
);

/** Documents, read-only, in the view the entry has chosen. */
const Documents = ({ entry, docs, onView }: { entry: Entry; docs: BsonDocument[]; onView: (view: DocumentView) => void }) => {
  const view = useMemo(() => consoleView(docs), [docs]);
  const [selected, setSelected] = useState<ReadonlySet<number>>(new Set());
  const [focus, setFocus] = useState<TreeFocus | null>(null);
  const none = useMemo(() => new Set<number>(), []);
  const label = `Result of ${entry.text}`;
  // The grid's header and rows are 26 and 24 px; room is left for a horizontal scrollbar.
  const height = entry.view === 'grid' ? Math.min(320, 40 + 24 * Math.max(docs.length, 1)) : 320;
  return (
    <div className="mt-1 flex flex-col rounded border border-border" style={{ height }}>
      {entry.view === 'grid' && (
        <DocumentGrid label={label} rows={view.rows} columns={view.columns} hiddenColumns={[]} selected={selected}
          onSelect={index => setSelected(new Set([index]))}
          onOpenNested={(index, field) => { setFocus({ index, field, nonce: Date.now() }); onView('tree'); }} />
      )}
      {entry.view === 'json' && (
        <DocumentJsonView label={label} rows={view.rows} documents={view.documents} first={1} opening={none} onOpenStub={() => undefined} />
      )}
      {entry.view === 'tree' && (
        <DocumentTreeView label={label} rows={view.rows} documents={view.documents} first={1} opening={none} onOpenStub={() => undefined} focus={focus} />
      )}
    </div>
  );
};

const EntryBlock = ({ entry, canMore, busy, onMore, onOpen, onExport, onView }: {
  entry: Entry; canMore: boolean; busy: boolean; onMore: () => void; onOpen: (target: DocumentTarget) => void; onExport: () => void; onView: (view: DocumentView) => void;
}) => {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = window.setTimeout(() => setCopied(false), 1500);
    return () => window.clearTimeout(timer);
  }, [copied]);
  const result = entry.result;
  const copy = () => void navigator.clipboard.writeText(entry.error ?? resultCopy(result)).then(() => setCopied(true), () => undefined);
  const docs = useMemo(() => (result?.kind === 'documents' ? result.docs : result?.kind === 'reply' ? [result.reply] : null), [result]);
  return (
    <div className="border-b border-border px-3 py-2">
      <div className="flex items-center gap-2 font-mono text-xs">
        <span className="shrink-0 text-text-muted">{entry.db}&gt;</span>
        <span className="min-w-0 flex-1 truncate text-text-primary" title={entry.text}>{entry.text.replace(/\s+/g, ' ')}</span>
        {entry.state === 'running' && <LoaderCircle size={12} className="animate-spin text-text-muted" aria-label="Running" />}
        {result && <span className="shrink-0 text-[11px] text-text-muted">{result.elapsedMs.toLocaleString()} ms</span>}
        {docs && <ViewSwitch view={entry.view} onChange={onView} />}
        {entry.state !== 'running' && (
          <button type="button" onClick={copy} aria-label="Copy the result" title="Copy the result"
            className="rounded p-0.5 text-text-muted hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent">
            {copied ? <Check size={12} /> : <Copy size={12} />}
          </button>
        )}
      </div>
      {entry.state === 'failed' && <pre className="mt-1 whitespace-pre-wrap break-words font-mono text-xs text-danger-text">{entry.error}</pre>}
      {entry.state === 'cancelled' && <p className="mt-1 text-xs text-text-muted">Cancelled</p>}
      {result?.kind === 'use' && <p className="mt-1 font-mono text-xs text-text-secondary">switched to db {result.db}</p>}
      {result?.kind === 'value' && <pre className="mt-1 max-h-80 overflow-auto whitespace-pre-wrap break-words font-mono text-xs text-text-primary">{resultText(result.value)}</pre>}
      {result?.kind === 'write' && (
        <>
          <p className="mt-1 text-xs text-text-secondary">{writeSummary(result.result)}</p>
          <pre className="mt-1 max-h-60 overflow-auto whitespace-pre-wrap break-words font-mono text-xs text-text-primary">{resultText(result.result)}</pre>
        </>
      )}
      {docs && (docs.length === 0
        ? <p className="mt-1 text-xs text-text-muted">No documents.</p>
        : <Documents entry={entry} docs={docs} onView={onView} />)}
      {result?.kind === 'documents' && (
        <div className="mt-1 flex items-center gap-2 text-[11px] text-text-muted">
          <span>{result.docs.length.toLocaleString()} document{result.docs.length === 1 ? '' : 's'}{result.more ? ', more to show' : ''}</span>
          {result.more && canMore && result.docs.length < MAX_SHOWN && (
            <button type="button" className={smallButton} disabled={busy} onClick={onMore} title="Show the next documents (it)">More</button>
          )}
          {result.more && result.docs.length >= MAX_SHOWN && <span>The console shows the first {MAX_SHOWN.toLocaleString()}.</span>}
          {result.more && !canMore && result.docs.length < MAX_SHOWN && <span>Run it again to see more: a later statement replaced this result.</span>}
          {entry.target && (
            <button type="button" className={smallButton} onClick={() => onOpen(entry.target!)} title="Open this collection with the same filter, sort and projection">
              <ExternalLink size={11} />Open in document view
            </button>
          )}
          {entry.target && (
            <button type="button" className={smallButton} onClick={onExport} title="Write every document this find's filter returns, with its sort and projection, to a file">
              <Download size={11} />Export...
            </button>
          )}
          {entry.moreError && <span className="text-danger-text">{entry.moreError}</span>}
        </div>
      )}
    </div>
  );
};

/** Parse errors as editor markers. */
const markers = (monaco: Monaco, model: MonacoEditor.ITextModel, errors: ShellError[]): MonacoEditor.IMarkerData[] => errors.map(error => {
  const start = model.getPositionAt(error.from);
  const end = model.getPositionAt(Math.max(error.to, error.from + 1));
  return { severity: monaco.MarkerSeverity.Error, message: error.message, startLineNumber: start.lineNumber, startColumn: start.column, endLineNumber: end.lineNumber, endColumn: end.column };
});

/** A query tab on a MongoDB connection: mongosh statements, each result below the last. */
export const MongoConsole = ({ id, connectionId }: { id: string; connectionId: string }) => {
  const tab = useDatabaseStore(state => state.tabs.find(item => item.id === id));
  const updateTab = useDatabaseStore(state => state.updateTab);
  const addToHistory = useDatabaseStore(state => state.addToHistory);
  const openCollection = useDatabaseStore(state => state.openCollection);
  const resolvedTheme = useDatabaseStore(state => state.resolvedTheme);
  const appearance = useDatabaseStore(state => state.appearanceSettings.sqlEditor);
  const focusRequest = useDatabaseStore(state => state.queryEditorFocusRequest);
  const safe = useDatabaseStore(state => state.savedConnections.find(item => item.id === connectionId)?.safetyMode === 'Safe');
  const db = tab?.database || 'test';

  const [entries, setEntriesState] = useState<Entry[]>(() => entriesByTab.get(id) ?? []);
  const [owner, setOwner] = useState<number | null>(() => cursorEntry.get(id) ?? null);
  const [running, setRunning] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [exporting, setExporting] = useState<Entry | null>(null);
  const [hasSelection, setHasSelection] = useState(false);
  const editorRef = useRef<MonacoEditor.IStandaloneCodeEditor | null>(null);
  const monacoRef = useRef<Monaco | null>(null);
  const queryRef = useRef<string | null>(null);
  const runningRef = useRef(false);
  const dbRef = useRef(db);
  dbRef.current = db;
  const nextId = useRef(entries.reduce((max, entry) => Math.max(max, entry.id), 0) + 1);
  const outputRef = useRef<HTMLDivElement | null>(null);
  const markTimer = useRef<number | null>(null);

  const setEntries = (update: (current: Entry[]) => Entry[]) => {
    setEntriesState(current => {
      const next = update(current).slice(-MAX_ENTRIES);
      entriesByTab.set(id, next);
      return next;
    });
  };
  const patch = (entryId: number, changes: Partial<Entry> | ((entry: Entry) => Partial<Entry>)) =>
    setEntries(current => current.map(entry => entry.id === entryId ? { ...entry, ...(typeof changes === 'function' ? changes(entry) : changes) } : entry));
  const own = (entryId: number | null) => {
    cursorEntry.set(id, entryId);
    setOwner(entryId);
  };

  // A running statement keeps the tab mounted when another tab is shown, as a running query does.
  useEffect(() => {
    useTransactionStore.getState().setRunning(id, running);
  }, [id, running]);
  useEffect(() => () => {
    useTransactionStore.getState().setRunning(id, false);
    if (markTimer.current !== null) window.clearTimeout(markTimer.current);
  }, [id]);

  useEffect(() => {
    if (focusRequest?.tabId !== id || !editorRef.current) return;
    editorRef.current.focus();
    useDatabaseStore.setState({ queryEditorFocusRequest: null });
  }, [focusRequest, id]);

  const scrollToEnd = () => window.requestAnimationFrame(() => {
    const output = outputRef.current;
    if (output) output.scrollTop = output.scrollHeight;
  });

  const mark = () => {
    const model = editorRef.current?.getModel();
    const monaco = monacoRef.current;
    if (!model || !monaco) return;
    monaco.editor.setModelMarkers(model, 'mongosh', markers(monaco, model, parseConsole(model.getValue()).errors));
  };

  /** Runs each statement in turn and stops at the first one refused, cancelled or failed. */
  const run = async (scope: RunScope) => {
    const editor = editorRef.current;
    const model = editor?.getModel();
    if (runningRef.current || !editor || !model) return;
    const { statements, errors } = parseConsole(model.getValue());
    const cursor = model.getOffsetAt(editor.getPosition() ?? { lineNumber: 1, column: 1 });
    const range = editor.getSelection();
    const selection = range && !range.isEmpty()
      ? { from: model.getOffsetAt(range.getStartPosition()), to: model.getOffsetAt(range.getEndPosition()) } : null;
    const effective: RunScope = scope === 'selection' && !selection ? 'current' : scope;
    const cursorLine = model.getPositionAt(cursor).lineNumber;
    const blocking = errors.find(error => effective === 'all'
      || (effective === 'selection' && selection && error.to >= selection.from && error.from <= selection.to)
      || (effective === 'current' && (error.line === cursorLine || (error.from <= cursor && cursor <= error.to))));
    if (blocking) {
      setNotice(`Line ${blocking.line}: ${blocking.message}`);
      return;
    }
    const chosen = statementsToRun(statements, effective, cursor, selection);
    if (chosen.length === 0) {
      setNotice(effective === 'all' ? 'There are no statements to run.' : 'Place the cursor on a statement.');
      return;
    }
    setNotice(null);
    runningRef.current = true;
    setRunning(true);
    try {
      for (const statement of chosen) {
        const current = dbRef.current;
        const wire = toWire(statement);
        const entryId = nextId.current++;
        const base: Entry = { id: entryId, db: current, text: statement.text, state: 'running', result: null, error: null, target: documentTarget(statement), view: 'grid', moreError: null };
        const add = (changes: Partial<Entry>) => {
          setEntries(list => [...list, { ...base, ...changes }]);
          scrollToEnd();
        };
        let classified: { class: 'read' | 'write' | 'always'; warning?: string };
        try {
          classified = await invoke('mongo_classify', { statement: wire, db: current });
        } catch (error) {
          add({ state: 'failed', error: errorText(error) });
          return;
        }
        if (classified.class === 'always') {
          const choice = await requestReview({ title: 'Run this statement?', description: classified.warning ?? 'This statement removes data.', details: statement.text,
            actions: [{ id: 'run', label: 'Run' }] });
          if (choice !== 'run') return;
        }
        let approvalToken: string | undefined;
        if (classified.class !== 'read') {
          try {
            approvalToken = await requestExecutionApproval(connectionId, '', { kind: 'mongo_statement', payload: { db: current, statement: wire } },
              'Run', `${current}> ${statement.text}`);
          } catch (error) {
            if (errorText(error) !== 'Execution cancelled') add({ state: 'failed', error: errorText(error) });
            return;
          }
        }
        const queryId = uuidv4();
        queryRef.current = queryId;
        add({});
        try {
          const bytes = await invoke<ArrayBuffer>('mongo_run_statement', {
            connectionId, request: { tabId: id, queryId, db: current, statement: wire }, approvalToken,
          });
          const result = decodeConsoleReply(bytes);
          if (result.kind === 'use') {
            dbRef.current = result.db;
            updateTab(id, { database: result.db });
          }
          if (result.kind === 'documents' && opensCursor(statement)) own(result.more ? entryId : null);
          const view: DocumentView = result.kind === 'reply' ? 'tree' : 'grid';
          patch(entryId, { state: 'done', result, view });
          addToHistory({ sql: statement.text, connectionId, database: current, executionTimeMs: result.elapsedMs });
          scrollToEnd();
        } catch (error) {
          const message = errorText(error);
          if (statement.kind === 'it') own(null);
          patch(entryId, message === 'Cancelled' ? { state: 'cancelled' } : { state: 'failed', error: message });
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

  const more = async (entryId: number) => {
    if (runningRef.current || cursorEntry.get(id) !== entryId) return;
    const queryId = uuidv4();
    queryRef.current = queryId;
    runningRef.current = true;
    setRunning(true);
    patch(entryId, { moreError: null });
    try {
      const result = decodeConsoleReply(await invoke<ArrayBuffer>('mongo_more', { connectionId, tabId: id, queryId }));
      if (result.kind !== 'documents') throw new Error('The reply is not valid.');
      own(result.more ? entryId : null);
      patch(entryId, entry => entry.result?.kind === 'documents'
        ? { result: { ...entry.result, docs: [...entry.result.docs, ...result.docs], more: result.more, elapsedMs: entry.result.elapsedMs + result.elapsedMs } }
        : {});
    } catch (error) {
      own(null);
      const message = errorText(error);
      patch(entryId, { moreError: message === 'Cancelled' ? 'Stopped. Run the statement again to see more.' : message });
    } finally {
      queryRef.current = null;
      runningRef.current = false;
      setRunning(false);
    }
  };

  const cancel = () => {
    const queryId = queryRef.current;
    if (queryId) void invoke('cancel_query', { queryId }).catch(() => undefined);
  };

  const open = (target: DocumentTarget, entryDb: string) => {
    const database = target.db ?? entryDb;
    const existing = findDocumentsTab(useDatabaseStore.getState().tabs, connectionId, database, target.collection);
    if (existing && documentDraftCount(existing.id) > 0) {
      void openCollection(connectionId, database, target.collection);
      setNotice(`${target.collection} has unsaved changes in its tab, so its filter was left as it was.`);
      return;
    }
    void openCollection(connectionId, database, target.collection, target.query);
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
    suggest: { showWords: false },
    wordBasedSuggestions: 'off' as const,
  }), [appearance.fontFamily, appearance.fontSize, appearance.lineHeight, appearance.padding]);

  const toolButton = 'inline-flex h-7 items-center gap-1.5 rounded border border-border px-2 text-xs text-text-secondary hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:pointer-events-none disabled:opacity-40';
  const modifier = /Mac|iPhone|iPad/.test(navigator.platform) ? 'Cmd' : 'Ctrl';

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex shrink-0 items-center gap-1.5 border-b border-border bg-background px-2 py-1.5">
        <button type="button" className={toolButton} disabled={running} onClick={() => void run(hasSelection ? 'selection' : 'current')}
          title={`${hasSelection ? 'Run the statements in the selection' : 'Run the statement at the cursor'} (${modifier}+Enter)`}>
          <Play size={12} /><span>{hasSelection ? 'Run selection' : 'Run statement'}</span>
        </button>
        <button type="button" className={toolButton} disabled={running} onClick={() => void run('all')} title={`Run every statement (${modifier}+Shift+Enter)`}>
          <ListChecks size={12} /><span>Run all</span>
        </button>
        {running && (
          <button type="button" className={toolButton} onClick={cancel} title={`Stop the running statement (${modifier}+.)`}>
            <Square size={12} /><span>Stop</span>
          </button>
        )}
        <span className="ml-1 max-w-[16rem] truncate rounded border border-border px-1.5 py-0.5 font-mono text-[11px] text-text-muted"
          title="The console's current database. use <name> changes it.">{db}</span>
        {safe && (
          <span className="inline-flex items-center gap-1 text-[11px] text-text-muted" title="Read-only mode: reads run, statements that change data are refused">
            <Lock size={11} />Read-only
          </span>
        )}
        {notice && <span role="status" className="ml-2 min-w-0 truncate text-xs text-text-muted" title={notice}>{notice}</span>}
        <div className="flex-1" />
        <button type="button" className={toolButton} disabled={entries.length === 0 || running} onClick={() => { setEntries(() => []); own(null); }}>
          <Trash2 size={12} /><span>Clear</span>
        </button>
      </div>
      <Group orientation="vertical" className="min-h-0 flex-1">
        <Panel id="statements" defaultSize={40} minSize={15} className="min-h-0">
          <Editor
            height="100%"
            path={modelPath(id)}
            keepCurrentModel
            defaultLanguage="mongosh"
            defaultValue={tab?.query ?? ''}
            theme={resolvedTheme === 'dark' ? 'vs-dark' : 'vs'}
            options={editorOptions}
            beforeMount={registerCompletion}
            onChange={value => {
              updateTab(id, { query: value ?? '' });
              if (markTimer.current !== null) window.clearTimeout(markTimer.current);
              markTimer.current = window.setTimeout(mark, 200);
            }}
            onMount={(editor, monaco) => {
              editorRef.current = editor;
              monacoRef.current = monaco;
              const model = editor.getModel();
              if (model) models.set(model.uri.toString(), { connectionId, tabId: id });
              mark();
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
                <p>Type a mongosh statement, such as db.orders.find({'{'} status: "open" {'}'}), and press {modifier}+Enter.</p>
                <p className="mt-1">Supported: find and its chain, findOne, aggregate, counts, distinct, the insert, update, replace and delete methods, bulkWrite, indexes, runCommand, show dbs, show collections, use and it. Variables and loops are not.</p>
                <p className="mt-1">Reads run right away. Statements that change data follow the connection's safety mode; drops and deleteMany always ask first.</p>
              </div>
            ) : entries.map(entry => (
              <EntryBlock key={entry.id} entry={entry} canMore={owner === entry.id} busy={running}
                onMore={() => void more(entry.id)} onOpen={target => open(target, entry.db)} onExport={() => setExporting(entry)}
                onView={view => patch(entry.id, { view })} />
            ))}
          </div>
        </Panel>
      </Group>
      {exporting?.target && (() => {
        const columns = exporting.result?.kind === 'documents' ? gridColumns(consoleView(exporting.result.docs).rows) : [];
        return (
          <DocumentExportDialog connectionId={connectionId} db={exporting.target.db ?? exporting.db} collection={exporting.target.collection}
            query={packQuery(exporting.target.query)} columns={columns} initialFields={columns} onClose={() => setExporting(null)} />
        );
      })()}
    </div>
  );
};
