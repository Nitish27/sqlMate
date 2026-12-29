import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { v4 as uuidv4 } from 'uuid';
import * as ContextMenu from '@radix-ui/react-context-menu';
import {
  AlertTriangle, ChevronLeft, ChevronRight, Columns, Copy, Download, Eraser, Eye, FileJson, LoaderCircle, Lock, Pencil, Plus, RefreshCw, RotateCcw, Square, Trash2,
  type LucideIcon,
} from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';
import { DocumentQueryBar, type QueryDraft } from './DocumentQueryBar';
import { DocumentGrid, type GridEdit, type GridRowState, type SelectMode } from './DocumentGrid';
import { DocumentJsonView, smallButton } from './DocumentJsonView';
import { DocumentTreeView, type TreeEditing, type TreeFocus } from './DocumentTreeView';
import { DocumentFilterRow, newCondition, toConditions, type ConditionDraft } from './DocumentFilterRow';
import { CellValueInspector, type InspectedCell } from './CellValueInspector';
import { ColumnVisibilityPopover } from './ColumnVisibilityPopover';
import { DocumentExportDialog } from './DocumentExportDialog';
import { defaultFields } from '../utils/documentExport';
import { PendingChanges } from './PendingChanges';
import { DocumentEditor, type DocumentEditorTarget } from './DocumentEditor';
import { DocumentConflictDialog } from './DocumentConflictDialog';
import { useDocumentEdits } from '../hooks/useDocumentEdits';
import {
  decodeDocuments, isIdSort, packDocument, pageDocuments, pathKey, shellText, typeTag, withDocument,
  type BsonDocument, type PageDocuments, type TypeTag,
} from '../utils/bsonView';
import {
  EDITABLE_TYPES, NEW_FIELD_TYPES, addField, changedFields, changedPaths, cloneDocument, convertValue, currentDocument, defaultValue,
  deleteDocuments, documentDraftTabs, documentTemplate, draftPath, insertDocument, isEditable, jsonEditToChanges, keepDocument, pathReason,
  removeField, renameField, replaceChanges, setDocumentDrafts, setValue, shardKeyOf, textEditProblem, updateInsert, viewCell,
  type DocumentDrafts, type DraftTarget, type InsertDraft,
} from '../utils/documentDrafts';
import { parseQueryText } from '../utils/mongoShell';
import { filterDocument, filterText, sampledType } from '../utils/mongoFilter';
import {
  DEFAULT_DOC_QUERY, DOCUMENT_VIEWS, badgeText, countText, countToRun, currentPage, firstPage, goToPage, gridColumns, needsWhole, nextPage, pageCursor, previousPage,
  unreadableText, wasStopped, wasUnauthorized, type DocQuery, type DocumentView, type ExactCount, type FindPage, type PageSize, type Paging,
  type SampleResult,
} from '../utils/documentTabs';

/** The query as the backend gets it, parsed from the tab's texts. */
interface Applied {
  filter: string;
  sort: string | null;
  projection: string | null;
  /** Sorted by `_id` alone: pages continue from the last row's `_id`. */
  keyed: boolean;
  pageSize: PageSize;
  /** Tells whether a loaded page answers this query. */
  key: string;
}

function applied(query: DocQuery): { value?: Applied; error?: string } {
  const filter = parseQueryText(query.filter, 'Filter');
  const sort = parseQueryText(query.sort, 'Sort');
  const projection = parseQueryText(query.projection, 'Projection');
  const error = filter.error ?? sort.error ?? projection.error;
  if (error) return { error };
  const packed = {
    filter: packDocument(filter.value!),
    sort: Object.keys(sort.value!).length > 0 ? packDocument(sort.value!) : null,
    projection: Object.keys(projection.value!).length > 0 ? packDocument(projection.value!) : null,
  };
  return { value: { ...packed, keyed: isIdSort(sort.value!), pageSize: query.pageSize, key: [query.pageSize, packed.filter, packed.sort, packed.projection].join('\u0000') } };
}

interface Count {
  /** The packed filter counted. */
  filter: string | null;
  estimated: number | null;
  exact: ExactCount;
  uncapped: boolean;
}

interface Loaded {
  key: string | null;
  paging: Paging;
  page: FindPage | null;
  /** Counts the pages loaded, so the tree starts closed on each new one. */
  version: number;
  error: string | null;
  /** Rows selected in the grid, and where a shift-click range starts. */
  selected: number[];
  anchor: number | null;
  count: Count;
  /** The page's whole documents, which the JSON and tree views show. */
  whole: { page: FindPage; documents: PageDocuments | null; error: string | null } | null;
}

const empty = (): Loaded => ({
  key: null, paging: firstPage(), page: null, version: 0, error: null, selected: [], anchor: null,
  count: { filter: null, estimated: null, exact: 'running', uncapped: false }, whole: null,
});

interface Sampled {
  status: 'idle' | 'running' | 'done' | 'error';
  result?: SampleResult;
  error?: string;
}

interface Conditions {
  open: boolean;
  list: ConditionDraft[];
  /** The Filter text the conditions wrote last; null before they first write it. */
  written: string | null;
}

const noConditions = (): Conditions => ({ open: false, list: [newCondition()], written: null });

/** What a tab has loaded outlives its component, so going back to the tab does not find or sample again. */
const loadedByTab = new Map<string, Loaded>();
const samplesByTab = new Map<string, Sampled>();
const conditionsByTab = new Map<string, Conditions>();
/** Attempt edit, on a time-series collection's tab. */
const attemptByTab = new Map<string, boolean>();

const forgetClosedTabs = () => {
  const open = new Set(useDatabaseStore.getState().tabs.map(tab => tab.id));
  for (const cache of [loadedByTab, samplesByTab, conditionsByTab, attemptByTab]) {
    for (const id of cache.keys()) if (!open.has(id)) cache.delete(id);
  }
  for (const id of documentDraftTabs()) if (!open.has(id)) setDocumentDrafts(id, null);
};

const NO_ID = 'This document has no _id, so it cannot be edited.';
const TIME_SERIES_FIELDS = 'Time-series values are read-only: MongoDB refuses changes to a document found by _id. Insert or delete documents instead.';
const menuItemClass = 'flex items-center gap-2 px-3 py-1.5 text-xs text-text-secondary outline-none focus:bg-accent focus:text-white cursor-default rounded-sm data-[disabled]:opacity-40';
const menuClass = 'min-w-[180px] bg-sidebar border border-border-strong rounded-md overflow-hidden p-1 shadow-xl z-[110]';

const MenuItem = ({ icon: Icon, label, blocked, destructive, onSelect }: {
  icon: LucideIcon; label: string; blocked?: string | null; destructive?: boolean; onSelect: () => void;
}) => (
  <ContextMenu.Item className={`${menuItemClass} ${destructive ? 'text-danger-text' : ''}`} disabled={!!blocked} onSelect={onSelect} title={blocked ?? undefined}>
    <Icon size={13} /><span>{label}</span>
  </ContextMenu.Item>
);

/** A whole-document editor open over the tab, and what applying it does. */
type EditorState = DocumentEditorTarget & { apply: (doc: BsonDocument) => string | null };

const VIEW_LABELS: Record<DocumentView, string> = { grid: 'Grid', json: 'JSON', tree: 'Tree' };

/** A filter written by the conditions: empty for no conditions, null while one is wrong. */
const conditionsText = (built: { value?: BsonDocument }): string | null =>
  built.value ? (Object.keys(built.value).length > 0 ? filterText(built.value) : '') : null;

const message = (error: unknown) => String(error).replace(/^Error: /, '') || 'Unknown error';

const toolButton = 'inline-flex h-6 items-center gap-1 rounded border border-border px-2 text-xs text-text-secondary hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:pointer-events-none disabled:opacity-40';

/** The documents of one MongoDB collection, a page at a time; edits are saved together through the review. */
export const TabContentDocuments = ({ tabId, connectionId }: { tabId: string; connectionId: string }) => {
  const tab = useDatabaseStore(state => state.tabs.find(item => item.id === tabId));
  const updateTab = useDatabaseStore(state => state.updateTab);
  const db = tab?.database ?? '';
  const collection = tab?.collection ?? '';
  const docQuery = tab?.docQuery ?? DEFAULT_DOC_QUERY;
  const hiddenColumns = tab?.hiddenColumns ?? [];

  const query = useMemo(() => applied(docQuery), [docQuery]);
  const [loaded, setLoaded] = useState<Loaded>(() => loadedByTab.get(tabId) ?? empty());
  const [loading, setLoading] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [draft, setDraft] = useState<QueryDraft>({ filter: docQuery.filter, sort: docQuery.sort, projection: docQuery.projection });
  const [draftError, setDraftError] = useState<string | null>(null);
  const [columnsOpen, setColumnsOpen] = useState(false);
  const [exportOpen, setExportOpen] = useState(false);
  const [pageInput, setPageInput] = useState('');
  const [sample, setSample] = useState<Sampled>(() => samplesByTab.get(tabId) ?? { status: 'idle' });
  const [conditions, setConditions] = useState<Conditions>(() => conditionsByTab.get(tabId) ?? noConditions());
  const [opening, setOpening] = useState<ReadonlySet<number>>(new Set());
  const [focus, setFocus] = useState<TreeFocus | null>(null);
  const [inspected, setInspected] = useState<InspectedCell | null>(null);
  const [cellEdit, setCellEdit] = useState<(GridEdit & { target: DraftTarget }) | null>(null);
  const [menuCell, setMenuCell] = useState<{ index: number; field: string } | null>(null);
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [attempt, setAttemptState] = useState(() => attemptByTab.get(tabId) ?? false);
  const collections = useDatabaseStore(state => state.mongoCollections[connectionId]?.[db]);
  const collectionsError = useDatabaseStore(state => state.mongoCollectionErrors[connectionId]?.[db]);
  const fetchMongoCollections = useDatabaseStore(state => state.fetchMongoCollections);
  const safe = useDatabaseStore(state => state.savedConnections.find(connection => connection.id === connectionId)?.safetyMode === 'Safe');
  const info = collections?.find(item => item.name === collection);
  const requests = useRef(0);
  const countRequests = useRef(0);
  const wholeRequests = useRef(0);
  /** Whether this mounted tab has a whole-document load in flight; one left by an earlier mount is stale. */
  const wholeLoading = useRef(false);
  const sampleRequests = useRef(0);
  const finding = useRef<string | null>(null);
  const counting = useRef<string | null>(null);

  useEffect(() => { loadedByTab.set(tabId, loaded); }, [tabId, loaded]);
  useEffect(() => { samplesByTab.set(tabId, sample); }, [tabId, sample]);
  useEffect(() => { conditionsByTab.set(tabId, conditions); }, [tabId, conditions]);
  useEffect(() => {
    forgetClosedTabs();
    return () => {
      // A find or count still running when the tab closes or loses focus is stopped on the server.
      for (const queryId of [finding.current, counting.current]) if (queryId) void invoke('cancel_query', { queryId }).catch(() => {});
      forgetClosedTabs();
    };
  }, []);

  /** The page at `paging` for `target`. A response that is no longer the latest request is dropped. */
  const load = useCallback(async (target: Applied, paging: Paging) => {
    const request = ++requests.current;
    const queryId = uuidv4();
    finding.current = queryId;
    setLoading(true);
    setNotice(null);
    try {
      const cursor = pageCursor(paging);
      const page = await invoke<FindPage>('mongo_find', {
        connectionId,
        request: {
          db, collection, filter: target.filter, sort: target.sort, projection: target.projection, pageSize: target.pageSize,
          after: cursor.after, skip: cursor.skip > 0 ? cursor.skip : null, allowDiskUse: false, queryId,
        },
      });
      if (request !== requests.current) return;
      setLoaded(current => ({
        ...current, key: target.key, paging, page, version: current.version + 1, error: null, selected: [], anchor: null,
        count: page.estimated !== null && current.count.filter === target.filter ? { ...current.count, estimated: page.estimated } : current.count,
      }));
    } catch (error) {
      if (request !== requests.current) return;
      if (wasStopped(error)) setNotice('Stopped.');
      else setLoaded(current => ({ ...current, key: target.key, error: message(error) }));
    } finally {
      if (request === requests.current) {
        finding.current = null;
        setLoading(false);
      }
    }
  }, [connectionId, db, collection]);

  const count = useCallback(async (filter: string, capped: boolean) => {
    const request = ++countRequests.current;
    const queryId = uuidv4();
    counting.current = queryId;
    setLoaded(current => ({
      ...current,
      count: { filter, estimated: current.count.filter === filter ? current.count.estimated : null, exact: 'running', uncapped: !capped },
    }));
    let exact: ExactCount;
    try {
      const counted = await invoke<number | null>('mongo_count', { connectionId, request: { db, collection, filter, capped, queryId } });
      exact = counted === null ? 'timeout' : counted;
    } catch (error) {
      exact = wasStopped(error) ? 'stopped' : 'error';
    }
    if (request !== countRequests.current) return;
    counting.current = null;
    setLoaded(current => ({ ...current, count: { ...current.count, exact } }));
  }, [connectionId, db, collection]);

  // Whether the collection can be edited comes from its listing; a tab restored before the sidebar loaded asks for it.
  useEffect(() => {
    if (!collections && db && collectionsError === undefined) void fetchMongoCollections(connectionId, db);
  }, [collections, collectionsError, connectionId, db, fetchMongoCollections]);

  const timeSeries = info?.kind === 'timeSeries';
  const setAttempt = (next: boolean) => {
    attemptByTab.set(tabId, next);
    setAttemptState(next);
  };

  /** After a Save or a Reload: the same page again, and a new count. */
  const latest = useRef<{ target: Applied | undefined; paging: Paging }>({ target: undefined, paging: firstPage() });
  useEffect(() => { latest.current = { target: query.value, paging: loaded.paging }; }, [query, loaded.paging]);
  const reloadPage = useCallback(() => {
    const { target, paging } = latest.current;
    if (!target) return;
    void load(target, paging);
    void count(target.filter, true);
  }, [load, count]);

  const edits = useDocumentEdits({ tabId, connectionId, db, collection, attempt: timeSeries && attempt, onSaved: reloadPage });
  const drafts = edits.drafts;

  /** The page's whole documents for the JSON and tree views, as the projection shows them. */
  const loadWhole = useCallback(async (page: FindPage, target: Applied) => {
    const request = ++wholeRequests.current;
    wholeLoading.current = true;
    const sent = page.rows.flatMap((row, index) => (row.id ? [index] : []));
    setLoaded(current => (current.page === page ? { ...current, whole: { page, documents: null, error: null } } : current));
    let whole: NonNullable<Loaded['whole']>;
    try {
      const reply = sent.length === 0 ? null : decodeDocuments(await invoke<ArrayBuffer>('mongo_documents', {
        connectionId, database: db, collection, ids: sent.map(index => page.rows[index].id), projection: target.projection,
      }));
      whole = { page, documents: reply ? pageDocuments(reply, sent) : { documents: new Map(), stubs: new Map(), missing: new Set() }, error: null };
    } catch (error) {
      whole = { page, documents: null, error: message(error) };
    }
    if (request !== wholeRequests.current) return;
    wholeLoading.current = false;
    setLoaded(current => (current.page === page ? { ...current, whole } : current));
  }, [connectionId, db, collection]);

  const sampleAgain = useCallback(async () => {
    const request = ++sampleRequests.current;
    setSample(current => ({ ...current, status: 'running' }));
    try {
      const result = await invoke<SampleResult>('mongo_sample', { connectionId, database: db, collection });
      if (request === sampleRequests.current) setSample({ status: 'done', result });
    } catch (error) {
      if (request === sampleRequests.current) setSample(current => ({ ...current, status: 'error', error: message(error) }));
    }
  }, [connectionId, db, collection]);

  // Sampled once per tab in the background; a sample cut short when the tab lost focus runs again.
  useEffect(() => {
    const status = samplesByTab.get(tabId)?.status ?? 'idle';
    if (status === 'idle' || status === 'running') void sampleAgain();
  }, [tabId, sampleAgain]);

  // The first page when the tab opens without one, and again whenever the query or page size changes.
  useEffect(() => {
    const target = query.value;
    if (!target || loadedByTab.get(tabId)?.key === target.key) return;
    setLoaded(current => ({ ...current, paging: firstPage(), page: null, error: null, selected: [], anchor: null }));
    void load(target, firstPage());
  }, [tabId, query, load]);

  // One count per filter, capped at 5 s; paging does not count again. A count stopped when the tab lost focus runs again.
  useEffect(() => {
    const filter = query.value?.filter;
    const run = filter === undefined ? null : countToRun(loadedByTab.get(tabId)?.count, filter, counting.current !== null);
    if (filter !== undefined && run) void count(filter, run.capped);
  }, [tabId, query, count]);

  // The boxes follow the tab when it changes from elsewhere, such as Reset or a restored workspace.
  useEffect(() => {
    setDraft({ filter: docQuery.filter, sort: docQuery.sort, projection: docQuery.projection });
  }, [docQuery.filter, docQuery.sort, docQuery.projection]);

  const view = docQuery.view;
  const page = loaded.page;
  // An edit in place belongs to a row of the page it started on.
  useEffect(() => { setCellEdit(null); }, [page]);
  const whole = loaded.whole?.page === page ? loaded.whole : null;

  useEffect(() => {
    const target = query.value;
    if (view === 'grid' || !page || page.rows.length === 0 || !target || loaded.key !== target.key || !needsWhole(loaded.whole, page, wholeLoading.current)) return;
    void loadWhole(page, target);
  }, [view, page, loaded.whole, loaded.key, query, loadWhole]);

  const typeOf = useCallback((path: string[]) => sampledType(sample.result?.fields ?? [], path), [sample.result]);
  const built = useMemo(() => filterDocument(toConditions(conditions.list), typeOf), [conditions.list, typeOf]);
  const manual = draft.filter !== (conditions.written ?? '');

  /** New conditions write the Filter box, unless it was changed by hand since they last did. */
  const changeConditions = (list: ConditionDraft[], force = false) => {
    const text = conditionsText(filterDocument(toConditions(list), typeOf));
    if (text !== null && (force || !manual)) {
      setDraft(current => ({ ...current, filter: text }));
      setConditions(current => ({ ...current, list, written: text }));
    } else {
      setConditions(current => ({ ...current, list }));
    }
  };

  const toggleConditions = () => setConditions(current => ({
    ...current, open: !current.open, list: current.list.length === 0 ? [newCondition()] : current.list,
  }));

  const setView = (next: DocumentView) => {
    setFocus(null);
    updateTab(tabId, { docQuery: { ...docQuery, view: next } });
  };

  const openStub = async (index: number) => {
    const target = query.value;
    const id = page?.rows[index]?.id;
    if (!page || !id || !target) return;
    setOpening(current => new Set(current).add(index));
    try {
      const reply = decodeDocuments(await invoke<ArrayBuffer>('mongo_documents', {
        connectionId, database: db, collection, ids: [id], projection: target.projection,
      }));
      setLoaded(current => (current.page === page && current.whole?.page === page && current.whole.documents
        ? { ...current, whole: { ...current.whole, documents: withDocument(current.whole.documents, index, reply) } }
        : current));
    } catch (error) {
      setNotice(`Could not open the document: ${message(error)}`);
    } finally {
      setOpening(current => {
        const next = new Set(current);
        next.delete(index);
        return next;
      });
    }
  };

  /** A double-clicked value, whole: the grid's text is cut at 200 characters. */
  const inspect = async (index: number, field: string) => {
    const row = page?.rows[index];
    const cell = row?.fields.find(item => item.name === field);
    const target = query.value;
    if (!row || !cell) return;
    const edit = row.id ? drafts.edits.get(row.id) : undefined;
    let doc = edit ? currentDocument(edit, edit.original) : whole?.documents?.documents.get(index);
    if (!doc && row.id && target) {
      try {
        doc = decodeDocuments(await invoke<ArrayBuffer>('mongo_documents', {
          connectionId, database: db, collection, ids: [row.id], projection: target.projection,
        })).documents.get(0);
      } catch (error) {
        setNotice(`Could not load the value: ${message(error)}`);
        return;
      }
    }
    if (doc && field in doc) {
      const value = doc[field];
      setInspected(typeof value === 'string' ? { column: field, value, masked: false } : { column: field, value, masked: false, text: shellText(value, 2) });
    } else {
      setInspected({ column: field, value: cell.text, masked: false, text: cell.text });
    }
  };

  const openNested = (index: number, field: string) => {
    updateTab(tabId, { docQuery: { ...docQuery, view: 'tree' } });
    setFocus({ index, field, nonce: Date.now() });
  };

  // Unsaved changes stay across pages; a new query asks first, since the changed documents may leave the page.
  const find = async () => {
    const next = { ...docQuery, ...draft };
    const parsed = applied(next);
    setDraftError(parsed.error ?? null);
    if (!parsed.value) return;
    if (parsed.value.key === query.value?.key) {
      void load(parsed.value, firstPage());
      void count(parsed.value.filter, true);
    } else if (await edits.mayLeave()) {
      updateTab(tabId, { docQuery: next });
    }
  };

  const reset = async () => {
    const next = { ...docQuery, filter: '', sort: '', projection: '' };
    if (applied(next).value?.key !== query.value?.key && !await edits.mayLeave()) return;
    setDraftError(null);
    setConditions(current => ({ ...noConditions(), open: current.open }));
    updateTab(tabId, { docQuery: next });
  };

  const changePageSize = async (size: PageSize) => {
    if (size !== docQuery.pageSize && await edits.mayLeave()) updateTab(tabId, { docQuery: { ...docQuery, pageSize: size } });
  };

  const stop = () => {
    if (finding.current) void invoke('cancel_query', { queryId: finding.current });
  };

  const rows = useMemo(() => page?.rows ?? [], [page]);

  /** The page as it will be once saved: edited fields show their new values. */
  const displayRows = useMemo(() => rows.map(row => {
    const edit = row.id ? drafts.edits.get(row.id) : undefined;
    if (!edit) return row;
    const doc = currentDocument(edit, edit.original);
    const changed = changedFields(edit);
    const has = (name: string) => Object.prototype.hasOwnProperty.call(doc, name);
    const gone = new Set(Object.keys(edit.original).filter(name => !has(name)));
    const fields = row.fields.filter(cell => !gone.has(cell.name)).map(cell => (changed.has(cell.name) && has(cell.name) ? viewCell(cell.name, doc[cell.name]) : cell));
    for (const name of changed) if (has(name) && !fields.some(cell => cell.name === name)) fields.push(viewCell(name, doc[name]));
    return { ...row, fields };
  }), [rows, drafts]);
  const columns = useMemo(() => gridColumns(displayRows), [displayRows]);

  /** The whole documents with their unsaved changes, for the JSON and tree views. */
  const viewDocuments = useMemo<PageDocuments | null>(() => {
    const documents = whole?.documents ?? null;
    if (!documents || drafts.edits.size === 0) return documents;
    const shown = new Map(documents.documents);
    rows.forEach((row, index) => {
      const edit = row.id ? drafts.edits.get(row.id) : undefined;
      if (edit) shown.set(index, currentDocument(edit, edit.original));
    });
    return { ...documents, documents: shown };
  }, [whole, rows, drafts]);

  const projected = !!query.value?.projection;
  /** Why this tab cannot edit documents, or null when it can. */
  const readOnly = safe ? 'Read-only mode blocks data changes on this connection.'
    : !collections ? (collectionsError ? `Could not check whether ${collection} can be edited: ${collectionsError}` : `Checking whether ${collection} can be edited…`)
    : !info ? `${collection} is no longer in ${db}. Refresh the sidebar.`
    : info.readOnly && !(timeSeries && attempt) ? info.readOnly
    : projected ? 'Clear the projection to edit.'
    : null;

  /** Why fields cannot be changed when documents can still be inserted and deleted. */
  const fieldsLocked = readOnly ?? (timeSeries ? TIME_SERIES_FIELDS : null);

  const isDeleted = (index: number) => { const id = rows[index]?.id; return !!id && drafts.deletes.has(id); };
  const documentReason = (index: number) => readOnly ?? (rows[index]?.id ? null : NO_ID);
  const fieldReason = (index: number) => fieldsLocked ?? documentReason(index);

  /** A loaded document to change, from the page when it has it. */
  const targetNow = (index: number): DraftTarget | null => {
    const row = rows[index];
    if (!row?.id) return null;
    const existing = drafts.edits.get(row.id);
    if (existing) return existing;
    const doc = whole?.documents?.documents.get(index);
    return doc ? { id: row.id, shardKey: shardKeyOf(doc, info?.shardKey ?? null), original: doc } : null;
  };

  /** As `targetNow`, loading the whole document when the page does not have it, as in the grid. */
  const targetFor = async (index: number): Promise<DraftTarget | null> => {
    const row = rows[index];
    if (!row?.id) {
      edits.setNotice(NO_ID);
      return null;
    }
    const ready = targetNow(index);
    if (ready) return ready;
    try {
      const doc = decodeDocuments(await invoke<ArrayBuffer>('mongo_documents', {
        connectionId, database: db, collection, ids: [row.id], projection: null,
      })).documents.get(0);
      if (doc) return { id: row.id, shardKey: shardKeyOf(doc, info?.shardKey ?? null), original: doc };
      edits.setNotice('This document is no longer in the collection. Find again to refresh the page.');
    } catch (error) {
      edits.setNotice(`Could not load the document: ${message(error)}`);
    }
    return null;
  };

  /** A change to one document, given the document as it is with the unsaved changes. */
  const changeDocument = (target: DraftTarget, update: (drafts: DocumentDrafts, doc: BsonDocument) => DocumentDrafts, quiet = false) =>
    edits.change(current => update(current, currentDocument(current.edits.get(target.id), target.original)), { quiet });

  const editCell = async (index: number, field: string) => {
    if (fieldsLocked || isDeleted(index)) return;
    const blocked = pathReason([field]);
    if (blocked) {
      void inspect(index, field);
      return;
    }
    const target = await targetFor(index);
    if (!target) return;
    const current = currentDocument(drafts.edits.get(target.id), target.original);
    const has = Object.prototype.hasOwnProperty.call(current, field);
    const value = has ? current[field] : undefined;
    if (has && !isEditable(value)) {
      const kind = typeTag(value);
      if (kind === 'Object' || kind === 'Array') openNested(index, field);
      else void inspect(index, field);
      return;
    }
    const sampled = sampledType(sample.result?.fields ?? [], [field]) as TypeTag | undefined;
    const type = has ? typeTag(value) : sampled && EDITABLE_TYPES.includes(sampled) ? sampled : 'String';
    setCellEdit({ index, field, value: has ? value : defaultValue(type), type, target });
  };

  const commitCell = (value: unknown) => {
    if (!cellEdit) return;
    const { target, field } = cellEdit;
    setCellEdit(null);
    changeDocument(target, current => setValue(current, target, [field], value));
  };

  const changeCellType = async (index: number, field: string, type: TypeTag) => {
    const target = await targetFor(index);
    if (target) changeDocument(target, (current, doc) => setValue(current, target, [field], convertValue(doc[field], type)));
  };

  const removeCell = async (index: number, field: string) => {
    const target = await targetFor(index);
    if (target) changeDocument(target, current => removeField(current, target, [field]));
  };

  const insertEditor = (title: string, doc: BsonDocument): EditorState => ({
    mode: 'insert', title, doc, apply: next => edits.change(current => insertDocument(current, next), { quiet: true }),
  });

  const openInsert = () => setEditor(insertEditor(`New document in ${collection}`, documentTemplate(sample.result)));

  const editInsert = (insert: InsertDraft) => setEditor({
    mode: 'insert', title: 'Edit new document', doc: insert.doc,
    apply: next => edits.change(current => updateInsert(current, insert.key, next), { quiet: true }),
  });

  const openEditor = async (index: number) => {
    const target = await targetFor(index);
    if (!target) return;
    const doc = currentDocument(drafts.edits.get(target.id), target.original);
    const problem = textEditProblem(doc);
    if (problem) {
      edits.setNotice(problem);
      return;
    }
    setEditor({
      mode: 'edit', title: `Edit document #${(first + index).toLocaleString('en-US')}`, doc,
      apply: edited => {
        try {
          const { changes, notes } = jsonEditToChanges(target.original, edited);
          const refused = edits.change(current => replaceChanges(current, target, changes), { quiet: true });
          if (!refused && notes.length > 0) edits.setNotice(notes.join(' '));
          return refused;
        } catch (error) {
          return message(error);
        }
      },
    });
  };

  const cloneRow = async (index: number) => {
    const target = await targetFor(index);
    if (target) setEditor(insertEditor(`Clone of document #${(first + index).toLocaleString('en-US')}`, cloneDocument(currentDocument(drafts.edits.get(target.id), target.original))));
  };

  const deleteRows = async (indices: number[]) => {
    const marked: { id: string; shardKey: string | null }[] = [];
    for (const index of indices) {
      const id = rows[index]?.id;
      if (!id || drafts.deletes.has(id)) continue;
      // A sharded collection finds each document by its shard key too, which the whole document has.
      const target = info?.shardKey ? await targetFor(index) : null;
      if (info?.shardKey && !target) return;
      marked.push({ id, shardKey: target?.shardKey ?? null });
    }
    if (marked.length > 0) edits.change(current => deleteDocuments(current, marked));
  };

  const keepRow = (index: number) => {
    const id = rows[index]?.id;
    if (id) edits.change(current => keepDocument(current, id));
  };

  const select = (index: number, mode: SelectMode) => setLoaded(current => {
    if (mode === 'toggle') {
      const selected = current.selected.includes(index) ? current.selected.filter(item => item !== index) : [...current.selected, index];
      return { ...current, selected, anchor: index };
    }
    if (mode === 'range' && current.anchor !== null) {
      const [from, to] = [Math.min(current.anchor, index), Math.max(current.anchor, index)];
      return { ...current, selected: Array.from({ length: to - from + 1 }, (_, at) => from + at) };
    }
    return { ...current, selected: [index], anchor: index };
  });
  const selected = useMemo(() => new Set(loaded.selected), [loaded.selected]);
  const deletable = loaded.selected.filter(index => rows[index]?.id && !isDeleted(index));

  const rowState = (index: number): GridRowState | undefined => {
    const id = rows[index]?.id;
    if (!id) return undefined;
    const edit = drafts.edits.get(id);
    return drafts.deletes.has(id) || edit ? { deleted: drafts.deletes.has(id), changed: changedFields(edit) } : undefined;
  };

  /** A change in the tree, to a document the page has whole. */
  const treeChange = (index: number, update: (drafts: DocumentDrafts, target: DraftTarget, doc: BsonDocument) => DocumentDrafts): boolean => {
    const target = targetNow(index);
    if (!target) return false;
    return changeDocument(target, (current, doc) => update(current, target, doc)) === null;
  };

  const treeEditing: TreeEditing = {
    reason: documentReason,
    fieldReason,
    pathReason: path => pathReason(path),
    deleted: isDeleted,
    changed: index => {
      const id = rows[index]?.id;
      return new Set(changedPaths(id ? drafts.edits.get(id) : undefined).map(path => pathKey(path.map(String))));
    },
    onSetValue: (index, path, value) => { treeChange(index, (current, target, doc) => setValue(current, target, draftPath(doc, path), value)); },
    onRemove: (index, path) => { treeChange(index, (current, target, doc) => removeField(current, target, draftPath(doc, path))); },
    onRename: (index, path, to) => treeChange(index, (current, target, doc) => renameField(current, target, draftPath(doc, path), to)),
    onAdd: (index, parent, name, value) => treeChange(index, (current, target, doc) => addField(current, target, draftPath(doc, parent), name, value)),
    onEditDocument: index => void openEditor(index),
    onCloneDocument: index => void cloneRow(index),
    onDeleteDocument: index => void deleteRows([index]),
    onRestoreDocument: keepRow,
  };

  const cardActions = (index: number) => {
    if (readOnly) return null;
    const reason = documentReason(index);
    const locked = fieldReason(index);
    if (isDeleted(index)) return <button type="button" className={smallButton} onClick={() => keepRow(index)}><RotateCcw size={11} />Keep</button>;
    return (
      <>
        <button type="button" className={smallButton} disabled={!!locked} title={locked ?? undefined} onClick={() => void openEditor(index)}><Pencil size={11} />Edit</button>
        <button type="button" className={smallButton} disabled={!!reason} title={reason ?? undefined} onClick={() => void cloneRow(index)}><Copy size={11} />Clone</button>
        <button type="button" className={smallButton} disabled={!!reason} title={reason ?? undefined} onClick={() => void deleteRows([index])}><Trash2 size={11} />Delete</button>
      </>
    );
  };

  const cardState = (index: number) => {
    const id = rows[index]?.id;
    return !id ? null : drafts.deletes.has(id) ? 'deleted' as const : drafts.edits.has(id) ? 'edited' as const : null;
  };

  const cellMenu = () => {
    if (!menuCell || readOnly) return null;
    const { index, field } = menuCell;
    const cell = displayRows[index]?.fields.find(item => item.name === field);
    const deleted = isDeleted(index);
    const blocked = documentReason(index) ?? (deleted ? 'Deleted when you save.' : null);
    const fieldBlocked = fieldReason(index) ?? blocked ?? pathReason([field]);
    const structure = cell?.kind === 'Object' || cell?.kind === 'Array';
    const many = selected.has(index) ? deletable.length : 1;
    return (
      <>
        <MenuItem icon={Pencil} label={cell ? 'Edit value' : 'Add this field'} onSelect={() => void editCell(index, field)}
          blocked={fieldBlocked ?? (structure ? 'Edit objects and arrays in the tree or JSON view.' : cell && !EDITABLE_TYPES.includes(cell.kind as TypeTag) ? `${cell.kind} values cannot be edited here.` : null)} />
        <MenuItem icon={Eye} label="View value" blocked={cell ? null : 'This document has no such field.'} onSelect={() => void inspect(index, field)} />
        <ContextMenu.Sub>
          <ContextMenu.SubTrigger className={menuItemClass} disabled={!!fieldBlocked || !cell}>
            <FileJson size={13} /><span>Change type</span><ChevronRight size={12} className="ml-auto" />
          </ContextMenu.SubTrigger>
          <ContextMenu.Portal>
            <ContextMenu.SubContent className={menuClass}>
              {NEW_FIELD_TYPES.map(type => (
                <ContextMenu.Item key={type} className={menuItemClass} disabled={cell?.kind === type} onSelect={() => void changeCellType(index, field, type)}>{type}</ContextMenu.Item>
              ))}
            </ContextMenu.SubContent>
          </ContextMenu.Portal>
        </ContextMenu.Sub>
        <MenuItem icon={Eraser} label="Remove field" blocked={fieldBlocked ?? (cell ? null : 'This document has no such field.')} onSelect={() => void removeCell(index, field)} />
        <ContextMenu.Separator className="my-1 h-px bg-border-strong" />
        <MenuItem icon={FileJson} label="Edit document as JSON" blocked={fieldReason(index) ?? blocked} onSelect={() => void openEditor(index)} />
        <MenuItem icon={Copy} label="Clone document" blocked={blocked} onSelect={() => void cloneRow(index)} />
        {deleted
          ? <MenuItem icon={RotateCcw} label="Keep document" onSelect={() => keepRow(index)} />
          : <MenuItem icon={Trash2} destructive label={many > 1 ? `Delete ${many.toLocaleString('en-US')} documents` : 'Delete document'} blocked={blocked}
            onSelect={() => void deleteRows(selected.has(index) ? deletable : [index])} />}
      </>
    );
  };
  const target = query.value;
  const pageNumber = currentPage(loaded.paging);
  const pageSize = docQuery.pageSize;
  const filtered = docQuery.filter.trim() !== '' && docQuery.filter.trim() !== '{}';
  const first = (pageNumber - 1) * pageSize + 1;

  const goTo = () => {
    const page = Number.parseInt(pageInput, 10);
    if (!target || !Number.isFinite(page) || page < 1) return;
    setPageInput('');
    void load(target, goToPage(page, pageSize));
  };

  const next = () => {
    if (!target || !loaded.page?.more) return;
    const lastId = rows[rows.length - 1]?.id ?? null;
    void load(target, nextPage(loaded.paging, { lastId, keyed: target.keyed, pageSize }));
  };

  const previous = () => {
    if (!target || pageNumber <= 1) return;
    void load(target, previousPage(loaded.paging, pageSize));
  };

  const busy = loading;
  // The server refused the read itself: the count and the sample ask for the same privilege, so their failures add nothing.
  const unreadable = loaded.error !== null && wasUnauthorized(loaded.error);
  const label = `Documents in ${db}.${collection}`;
  const badge = (field: string) => {
    const text = badgeText(sample.result, field);
    return text && (
      <span className="shrink-0 rounded bg-surface px-1 text-[9px] font-normal leading-[14px] text-text-muted"
        title={`Sampled from ${sample.result!.sampled.toLocaleString('en-US')} documents`}>{text}</span>
    );
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col overflow-hidden bg-background">
      <DocumentQueryBar draft={draft} pageSize={pageSize} busy={busy} error={draftError ?? query.error ?? null}
        onChange={setDraft} onPageSize={size => void changePageSize(size)}
        conditionsOpen={conditions.open} onToggleConditions={toggleConditions}
        onFind={() => void find()} onStop={stop} onReset={() => void reset()} />
      {conditions.open && (
        <DocumentFilterRow conditions={conditions.list} fields={sample.result?.fields ?? []} error={built.error ?? null} manual={manual}
          onChange={list => changeConditions(list)} onUseConditions={() => changeConditions(conditions.list, true)} onFind={() => void find()} />
      )}
      {[notice, edits.notice, edits.count === 0 ? edits.saveError : null].filter(Boolean).map(text => (
        <p key={text} role="status" className="whitespace-pre-wrap border-b border-border px-3 py-1 text-[11px] text-text-secondary">{text}</p>
      ))}
      {drafts.inserts.length > 0 && (
        <ul aria-label="New documents" className="max-h-32 shrink-0 overflow-auto border-b border-border bg-emerald-500/5 px-3 py-1 text-[11px]">
          {drafts.inserts.map(insert => (
            <li key={insert.key} className="flex h-6 items-center gap-2">
              <span className="shrink-0 rounded border border-emerald-500/40 px-1 text-[10px] text-success-text">New</span>
              <span className="min-w-0 flex-1 truncate font-mono text-text-secondary">{shellText(insert.doc).slice(0, 300)}</span>
              <button type="button" className={toolButton} onClick={() => editInsert(insert)}><Pencil size={11} /><span>Edit</span></button>
              <button type="button" className={toolButton} onClick={() => edits.change(current => updateInsert(current, insert.key, null))}><Trash2 size={11} /><span>Remove</span></button>
            </li>
          ))}
        </ul>
      )}

      {loaded.error ? (
        <div className="p-4 text-xs">
          <div role="alert">
            <div className="font-medium text-text-primary">Could not load documents</div>
            <p className="mt-1 break-words text-text-secondary" title={unreadable ? loaded.error : undefined}>
              {unreadable ? unreadableText(db, collection) : loaded.error}
            </p>
          </div>
          {target && (
            <button type="button" onClick={() => void load(target, loaded.paging)}
              className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface">Retry</button>
          )}
        </div>
      ) : !loaded.page ? (
        <p role="status" className="p-4 text-xs text-text-secondary">
          {!target ? 'Fix the query to load documents.' : busy || !notice ? 'Loading documents…' : 'Find to load documents.'}
        </p>
      ) : rows.length === 0 ? (
        <p role="status" className="p-4 text-xs text-text-secondary">
          {pageNumber > 1 ? 'No documents on this page.' : filtered ? 'No documents match this filter.' : `${collection} has no documents.`}
        </p>
      ) : view !== 'grid' && whole?.error ? (
        <div className="p-4 text-xs">
          <div role="alert">
            <div className="font-medium text-text-primary">Could not load the whole documents</div>
            <p className="mt-1 break-words text-text-secondary">{whole.error}</p>
          </div>
          {target && page && (
            <button type="button" onClick={() => void loadWhole(page, target)}
              className="mt-2 rounded border border-border-strong px-2 py-1 text-accent hover:bg-surface">Retry</button>
          )}
        </div>
      ) : view === 'json' ? (
        <DocumentJsonView label={label} rows={rows} documents={viewDocuments} first={first} opening={opening}
          onOpenStub={index => void openStub(index)} cardActions={cardActions} cardState={cardState} />
      ) : view === 'tree' ? (
        <DocumentTreeView key={loaded.version} label={label} rows={rows} documents={viewDocuments} first={first} opening={opening}
          onOpenStub={index => void openStub(index)} focus={focus} editing={readOnly ? undefined : treeEditing} />
      ) : (
        <DocumentGrid label={label} rows={displayRows} columns={columns} hiddenColumns={hiddenColumns} selected={selected}
          onSelect={select} headerBadge={badge} rowState={rowState}
          onOpenNested={openNested} onInspect={(index, field) => void inspect(index, field)}
          onEdit={fieldsLocked ? undefined : (index, field) => void editCell(index, field)}
          editing={cellEdit} onCommitEdit={commitCell} onCancelEdit={() => setCellEdit(null)}
          onCellMenu={(index, field) => setMenuCell({ index, field })} menu={readOnly ? undefined : cellMenu()}
          onDeleteKey={readOnly || deletable.length === 0 ? undefined : () => void deleteRows(deletable)} />
      )}
      {inspected && <CellValueInspector cell={inspected} onClose={() => setInspected(null)} />}
      {editor && <DocumentEditor target={editor} onApply={editor.apply} onClose={() => setEditor(null)} />}
      {edits.conflicts.length > 0 && (
        <DocumentConflictDialog conflicts={edits.conflicts} busy={edits.saving} onReload={edits.reloadConflicts}
          onOverwrite={() => void edits.overwriteConflicts()} onClose={() => edits.setConflicts([])} />
      )}

      {edits.count > 0 && (
        <div className="flex h-56 shrink-0 flex-col">
          {!!edits.plan?.warnings.length && (
            <ul className="space-y-0.5 border-t border-amber-500/40 bg-amber-500/10 px-3 py-1.5 text-[11px] text-warning-text">
              {edits.plan.warnings.map(warning => <li key={warning} className="flex items-start gap-1.5"><AlertTriangle size={11} className="mt-0.5 shrink-0" />{warning}</li>)}
            </ul>
          )}
          <div className="min-h-0 flex-1">
            <PendingChanges
              statements={[]}
              segments={edits.plan?.statements ?? []}
              changeCount={edits.count}
              noun="change"
              note="What Save runs, as mongosh would write it. Dimmed parts save a change only if the document still holds what you loaded; a document someone changed meanwhile is left as it is."
              commitLabel="Save"
              onCommit={() => void edits.save()}
              onDiscard={edits.discard}
              isCommitting={edits.saving}
              error={edits.saveError}
              disabledReason={edits.planError ?? (edits.plan ? null : 'Checking the changes...')}
            />
          </div>
        </div>
      )}

      <div className="flex items-center gap-3 border-t border-border bg-sidebar px-3 py-1.5 text-xs text-text-secondary">
        <div className="flex shrink-0 items-center gap-0.5 rounded border border-border p-0.5" role="group" aria-label="View">
          {DOCUMENT_VIEWS.map(option => (
            <button key={option} type="button" aria-pressed={view === option} onClick={() => setView(option)}
              className={`rounded px-2 py-0.5 text-[11px] focus:outline-none focus-visible:ring-1 focus-visible:ring-accent ${view === option ? 'bg-accent/15 text-accent' : 'text-text-muted hover:text-text-primary'}`}>
              {VIEW_LABELS[option]}
            </button>
          ))}
        </div>
        {readOnly ? (
          <span className="flex min-w-0 shrink items-center gap-1 text-[11px] text-text-muted" title={readOnly}>
            <Lock size={11} className="shrink-0" /><span className="truncate">{readOnly}</span>
          </span>
        ) : (
          <>
            <button type="button" className={toolButton} onClick={openInsert} title="Add a new document; it is inserted when you save"><Plus size={11} /><span>Insert</span></button>
            <button type="button" className={toolButton} disabled={deletable.length === 0} onClick={() => void deleteRows(deletable)}
              title={deletable.length === 0 ? 'Select documents in the grid to delete them' : 'Delete the selected documents when you save'}>
              <Trash2 size={11} /><span>{deletable.length > 1 ? `Delete ${deletable.length.toLocaleString('en-US')}` : 'Delete'}</span>
            </button>
          </>
        )}
        {timeSeries && !safe && (
          <button type="button" className={toolButton} aria-pressed={attempt} onClick={() => setAttempt(!attempt)}
            title="Insert and delete time-series documents. MongoDB refuses changes to a document found by _id, so values stay read-only. The server's answer is shown after saving.">
            {attempt ? 'Stop attempting edits' : 'Attempt edit'}
          </button>
        )}
        <span role="status" className="min-w-0 truncate">{target && !unreadable ? countText(loaded.count) : ''}</span>
        {!unreadable && loaded.count.exact === 'running' && loaded.count.uncapped && (
          <button type="button" className={toolButton} onClick={() => counting.current && void invoke('cancel_query', { queryId: counting.current })}>
            <Square size={10} /><span>Stop count</span>
          </button>
        )}
        {target && !unreadable && ['timeout', 'stopped', 'error'].includes(String(loaded.count.exact)) && (
          <button type="button" className={toolButton} onClick={() => void count(target.filter, false)} title="Count without the 5 s limit">Count again</button>
        )}
        {(busy || (view !== 'grid' && whole !== null && whole.documents === null && whole.error === null)) && (
          <LoaderCircle size={12} className="shrink-0 animate-spin text-text-muted" aria-label="Loading" />
        )}
        <span className="shrink-0 text-[11px] text-text-muted" role="status"
          title={sample.status === 'error' ? sample.error : 'Column badges and field names come from up to 1,000 sampled documents.'}>
          {unreadable ? '' : sample.status === 'running' ? 'Sampling…' : sample.status === 'error' ? 'Sampling failed.' : ''}
        </span>
        {!unreadable && (
          <button type="button" className={toolButton} onClick={() => void sampleAgain()} disabled={sample.status === 'running'}
            title="Sample up to 1,000 documents again for the column badges and field names">
            <RefreshCw size={11} /><span>Resample</span>
          </button>
        )}
        {!unreadable && (
          <button type="button" className={toolButton} onClick={() => setExportOpen(true)} disabled={!target}
            title="Write every document this filter finds to a JSON, JSON Lines or CSV file">
            <Download size={11} /><span>Export...</span>
          </button>
        )}
        {exportOpen && target && (
          <DocumentExportDialog connectionId={connectionId} db={db} collection={collection}
            query={{ value: { filter: target.filter, sort: target.sort, projection: target.projection } }}
            columns={columns} initialFields={defaultFields(columns, hiddenColumns)} onClose={() => setExportOpen(false)} />
        )}
        <div className="ml-auto flex items-center gap-2">
          {rows.length > 0 && <span className="tabular-nums">{`${first.toLocaleString('en-US')}–${(first + rows.length - 1).toLocaleString('en-US')}`}</span>}
          <button type="button" aria-label="Previous page" className={toolButton} disabled={busy || pageNumber <= 1} onClick={previous}><ChevronLeft size={12} /></button>
          <span className="tabular-nums">Page {pageNumber.toLocaleString('en-US')}</span>
          <button type="button" aria-label="Next page" className={toolButton} disabled={busy || !loaded.page?.more} onClick={next}><ChevronRight size={12} /></button>
          <form className="flex items-center gap-1" onSubmit={event => { event.preventDefault(); goTo(); }}>
            <input aria-label="Go to page" inputMode="numeric" placeholder="Page" value={pageInput} onChange={event => setPageInput(event.target.value.replace(/\D/g, ''))}
              className="h-6 w-14 rounded border border-border bg-background px-1.5 text-xs text-text-primary focus:border-accent focus:outline-none" />
            <button type="submit" className={toolButton} disabled={busy || pageInput === ''}>Go</button>
          </form>
          <div className="relative">
            <button type="button" className={toolButton} onClick={() => setColumnsOpen(open => !open)} disabled={columns.length === 0 || view !== 'grid'}>
              <Columns size={12} /><span>Columns</span>
            </button>
            {columnsOpen && <ColumnVisibilityPopover tabId={tabId} columns={columns} hiddenColumns={hiddenColumns} onClose={() => setColumnsOpen(false)} />}
          </div>
        </div>
      </div>
    </div>
  );
};
