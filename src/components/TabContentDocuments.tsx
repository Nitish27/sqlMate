import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { v4 as uuidv4 } from 'uuid';
import { ChevronLeft, ChevronRight, Columns, LoaderCircle, RefreshCw, Square } from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';
import { DocumentQueryBar, type QueryDraft } from './DocumentQueryBar';
import { DocumentGrid } from './DocumentGrid';
import { DocumentJsonView } from './DocumentJsonView';
import { DocumentTreeView, type TreeFocus } from './DocumentTreeView';
import { DocumentFilterRow, newCondition, toConditions, type ConditionDraft } from './DocumentFilterRow';
import { CellValueInspector, type InspectedCell } from './CellValueInspector';
import { ColumnVisibilityPopover } from './ColumnVisibilityPopover';
import {
  decodeDocuments, isIdSort, packDocument, pageDocuments, parseQueryText, shellText, withDocument, type BsonDocument, type PageDocuments,
} from '../utils/bsonView';
import { filterDocument, filterText, sampledType } from '../utils/mongoFilter';
import {
  DEFAULT_DOC_QUERY, DOCUMENT_VIEWS, badgeText, countText, currentPage, firstPage, goToPage, gridColumns, nextPage, pageCursor, previousPage,
  wasStopped, type DocQuery, type DocumentView, type ExactCount, type FindPage, type PageSize, type Paging, type SampleResult,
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
  selected: number | null;
  count: Count;
  /** The page's whole documents, which the JSON and tree views show. */
  whole: { page: FindPage; documents: PageDocuments | null; error: string | null } | null;
}

const empty = (): Loaded => ({
  key: null, paging: firstPage(), page: null, version: 0, error: null, selected: null,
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

const forgetClosedTabs = () => {
  const open = new Set(useDatabaseStore.getState().tabs.map(tab => tab.id));
  for (const cache of [loadedByTab, samplesByTab, conditionsByTab]) {
    for (const id of cache.keys()) if (!open.has(id)) cache.delete(id);
  }
};

const VIEW_LABELS: Record<DocumentView, string> = { grid: 'Grid', json: 'JSON', tree: 'Tree' };

/** A filter written by the conditions: empty for no conditions, null while one is wrong. */
const conditionsText = (built: { value?: BsonDocument }): string | null =>
  built.value ? (Object.keys(built.value).length > 0 ? filterText(built.value) : '') : null;

const message = (error: unknown) => String(error).replace(/^Error: /, '') || 'Unknown error';

const toolButton = 'inline-flex h-6 items-center gap-1 rounded border border-border px-2 text-xs text-text-secondary hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:pointer-events-none disabled:opacity-40';

/** The documents of one MongoDB collection, a page at a time. Read-only. */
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
  const [pageInput, setPageInput] = useState('');
  const [sample, setSample] = useState<Sampled>(() => samplesByTab.get(tabId) ?? { status: 'idle' });
  const [conditions, setConditions] = useState<Conditions>(() => conditionsByTab.get(tabId) ?? noConditions());
  const [opening, setOpening] = useState<ReadonlySet<number>>(new Set());
  const [focus, setFocus] = useState<TreeFocus | null>(null);
  const [inspected, setInspected] = useState<InspectedCell | null>(null);
  const requests = useRef(0);
  const countRequests = useRef(0);
  const wholeRequests = useRef(0);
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
        ...current, key: target.key, paging, page, version: current.version + 1, error: null, selected: null,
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

  /** The page's whole documents for the JSON and tree views, as the projection shows them. */
  const loadWhole = useCallback(async (page: FindPage, target: Applied) => {
    const request = ++wholeRequests.current;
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
    setLoaded(current => ({ ...current, paging: firstPage(), page: null, error: null, selected: null }));
    void load(target, firstPage());
  }, [tabId, query, load]);

  // One count per filter, capped at 5 s; paging does not count again.
  useEffect(() => {
    const filter = query.value?.filter;
    if (filter === undefined || loadedByTab.get(tabId)?.count.filter === filter) return;
    void count(filter, true);
  }, [tabId, query, count]);

  // The boxes follow the tab when it changes from elsewhere, such as Reset or a restored workspace.
  useEffect(() => {
    setDraft({ filter: docQuery.filter, sort: docQuery.sort, projection: docQuery.projection });
  }, [docQuery.filter, docQuery.sort, docQuery.projection]);

  const view = docQuery.view;
  const page = loaded.page;
  const whole = loaded.whole?.page === page ? loaded.whole : null;

  useEffect(() => {
    const target = query.value;
    if (view === 'grid' || !page || page.rows.length === 0 || !target || loaded.key !== target.key || loaded.whole?.page === page) return;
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
    let doc = whole?.documents?.documents.get(index);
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

  const find = () => {
    const next = { ...docQuery, ...draft };
    const parsed = applied(next);
    setDraftError(parsed.error ?? null);
    if (!parsed.value) return;
    if (parsed.value.key === query.value?.key) {
      void load(parsed.value, firstPage());
      void count(parsed.value.filter, true);
    } else {
      updateTab(tabId, { docQuery: next });
    }
  };

  const reset = () => {
    setDraftError(null);
    setConditions(current => ({ ...noConditions(), open: current.open }));
    updateTab(tabId, { docQuery: { ...docQuery, filter: '', sort: '', projection: '' } });
  };

  const stop = () => {
    if (finding.current) void invoke('cancel_query', { queryId: finding.current });
  };

  const rows = useMemo(() => page?.rows ?? [], [page]);
  const columns = useMemo(() => gridColumns(rows), [rows]);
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
        onChange={setDraft} onPageSize={size => updateTab(tabId, { docQuery: { ...docQuery, pageSize: size } })}
        conditionsOpen={conditions.open} onToggleConditions={toggleConditions}
        onFind={find} onStop={stop} onReset={reset} />
      {conditions.open && (
        <DocumentFilterRow conditions={conditions.list} fields={sample.result?.fields ?? []} error={built.error ?? null} manual={manual}
          onChange={list => changeConditions(list)} onUseConditions={() => changeConditions(conditions.list, true)} onFind={find} />
      )}
      {notice && <p role="status" className="border-b border-border px-3 py-1 text-[11px] text-text-secondary">{notice}</p>}

      {loaded.error ? (
        <div className="p-4 text-xs">
          <div role="alert">
            <div className="font-medium text-text-primary">Could not load documents</div>
            <p className="mt-1 break-words text-text-secondary">{loaded.error}</p>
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
        <DocumentJsonView label={label} rows={rows} documents={whole?.documents ?? null} first={first} opening={opening}
          onOpenStub={index => void openStub(index)} />
      ) : view === 'tree' ? (
        <DocumentTreeView key={loaded.version} label={label} rows={rows} documents={whole?.documents ?? null} first={first} opening={opening}
          onOpenStub={index => void openStub(index)} focus={focus} />
      ) : (
        <DocumentGrid label={label} rows={rows} columns={columns} hiddenColumns={hiddenColumns} selected={loaded.selected}
          onSelect={index => setLoaded(current => ({ ...current, selected: index }))} headerBadge={badge}
          onOpenNested={openNested} onInspect={(index, field) => void inspect(index, field)} />
      )}
      {inspected && <CellValueInspector cell={inspected} onClose={() => setInspected(null)} />}

      <div className="flex items-center gap-3 border-t border-border bg-sidebar px-3 py-1.5 text-xs text-text-secondary">
        <div className="flex shrink-0 items-center gap-0.5 rounded border border-border p-0.5" role="group" aria-label="View">
          {DOCUMENT_VIEWS.map(option => (
            <button key={option} type="button" aria-pressed={view === option} onClick={() => setView(option)}
              className={`rounded px-2 py-0.5 text-[11px] focus:outline-none focus-visible:ring-1 focus-visible:ring-accent ${view === option ? 'bg-accent/15 text-accent' : 'text-text-muted hover:text-text-primary'}`}>
              {VIEW_LABELS[option]}
            </button>
          ))}
        </div>
        <span role="status" className="min-w-0 truncate">{target ? countText(loaded.count) : ''}</span>
        {loaded.count.exact === 'running' && loaded.count.uncapped && (
          <button type="button" className={toolButton} onClick={() => counting.current && void invoke('cancel_query', { queryId: counting.current })}>
            <Square size={10} /><span>Stop count</span>
          </button>
        )}
        {target && ['timeout', 'stopped', 'error'].includes(String(loaded.count.exact)) && (
          <button type="button" className={toolButton} onClick={() => void count(target.filter, false)} title="Count without the 5 s limit">Count again</button>
        )}
        {(busy || (view !== 'grid' && whole !== null && whole.documents === null && whole.error === null)) && (
          <LoaderCircle size={12} className="shrink-0 animate-spin text-text-muted" aria-label="Loading" />
        )}
        <span className="shrink-0 text-[11px] text-text-muted" role="status"
          title={sample.status === 'error' ? sample.error : 'Column badges and field names come from up to 1,000 sampled documents.'}>
          {sample.status === 'running' ? 'Sampling…' : sample.status === 'error' ? 'Sampling failed.' : ''}
        </span>
        <button type="button" className={toolButton} onClick={() => void sampleAgain()} disabled={sample.status === 'running'}
          title="Sample up to 1,000 documents again for the column badges and field names">
          <RefreshCw size={11} /><span>Resample</span>
        </button>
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
