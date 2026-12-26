import type { Tab } from '../store/databaseStore';

export type DocumentView = 'grid' | 'json' | 'tree';
export const DOCUMENT_VIEWS: readonly DocumentView[] = ['grid', 'json', 'tree'];
export const PAGE_SIZES = [25, 50, 100, 200] as const;
export type PageSize = typeof PAGE_SIZES[number];

/** What a documents tab asks for. The texts are what the boxes hold, so the tab restores them as typed. */
export interface DocQuery {
  filter: string;
  sort: string;
  projection: string;
  pageSize: PageSize;
  view: DocumentView;
}

export const DEFAULT_DOC_QUERY: DocQuery = Object.freeze({ filter: '', sort: '', projection: '', pageSize: 50, view: 'grid' });

/** What the backend's `ViewCell` sends: the grid's text for one field, cut at 200 characters. */
export interface ViewCell {
  name: string;
  kind: string;
  text: string;
  children: number | null;
}

export interface ViewRow {
  /** `{_id: value}` as base64 BSON. Null when a view's documents have no `_id`. */
  id: string | null;
  size: number;
  fields: ViewCell[];
  omitted: number;
}

export interface FindPage {
  rows: ViewRow[];
  more: boolean;
  estimated: number | null;
}

export interface FieldStats {
  path: string[];
  present: number;
  types: [string, number][];
  items: [string, number][];
}

export interface SampleResult {
  sampled: number;
  fields: FieldStats[];
}

export function documentsTab(connectionId: string, db: string, collection: string): Omit<Tab, 'id'> {
  return { type: 'documents', title: collection, connectionId, database: db, collection, docQuery: { ...DEFAULT_DOC_QUERY } };
}

export function findDocumentsTab(tabs: Tab[], connectionId: string, db: string, collection: string): Tab | undefined {
  return tabs.find(tab => tab.type === 'documents' && tab.connectionId === connectionId && tab.database === db && tab.collection === collection);
}

/** Where a page starts: after the last `_id` of the page before it, or after skipping documents. */
export interface PageCursor {
  after: string | null;
  skip: number;
}

interface PageEntry extends PageCursor {
  page: number;
}

/** The pages Next has opened since the first page or the last "Go to page"; the last is shown. */
export interface Paging {
  stack: PageEntry[];
}

export const firstPage = (): Paging => ({ stack: [{ after: null, skip: 0, page: 1 }] });

const top = (paging: Paging): PageEntry => paging.stack[paging.stack.length - 1];

export const currentPage = (paging: Paging): number => top(paging).page;

export const pageCursor = (paging: Paging): PageCursor => ({ after: top(paging).after, skip: top(paging).skip });

export function goToPage(page: number, pageSize: number): Paging {
  const target = Math.max(1, Math.floor(page));
  return { stack: [{ after: null, skip: (target - 1) * pageSize, page: target }] };
}

/** Sorted by `_id` alone, the next page starts after the last row's `_id`; otherwise it skips the pages before it. */
export function nextPage(paging: Paging, { lastId, keyed, pageSize }: { lastId: string | null; keyed: boolean; pageSize: number }): Paging {
  const { page } = top(paging);
  const next: PageEntry = keyed && lastId !== null
    ? { after: lastId, skip: 0, page: page + 1 }
    : { after: null, skip: page * pageSize, page: page + 1 };
  return { stack: [...paging.stack, next] };
}

/** Back to the page Next came from; from a page reached by "Go to page", skips to the one before it. */
export function previousPage(paging: Paging, pageSize: number): Paging {
  if (paging.stack.length > 1) return { stack: paging.stack.slice(0, -1) };
  const { page } = top(paging);
  return page > 1 ? goToPage(page - 1, pageSize) : paging;
}

export type ExactCount = number | 'running' | 'timeout' | 'stopped' | 'error';

const compact = new Intl.NumberFormat('en-US', { notation: 'compact', maximumFractionDigits: 1 });

export function countText({ estimated, exact }: { estimated: number | null; exact: ExactCount }): string {
  if (typeof exact === 'number') return `${exact.toLocaleString('en-US')} ${exact === 1 ? 'document' : 'documents'}`;
  if (exact === 'timeout') return 'Count not available (over 5 s).';
  if (exact === 'error') return 'Count failed.';
  if (exact === 'stopped') return 'Count stopped.';
  return estimated === null ? 'Counting…' : `≈ ${compact.format(estimated)} documents`;
}

/** The page's top-level fields in the order they first appear, `_id` first. */
/**
 * Whether a tab counts `filter` now, and with the 5 s cap. A tab's find and count stop on the server when it loses focus,
 * and their answer never reaches the tab, so a count it left running (with none of its own in flight) runs again.
 */
export function countToRun(stored: { filter: string | null; exact: ExactCount; uncapped: boolean } | undefined, filter: string, inFlight: boolean): { capped: boolean } | null {
  if (stored?.filter !== filter) return { capped: true };
  return stored.exact === 'running' && !inFlight ? { capped: !stored.uncapped } : null;
}

/** Whether the JSON and tree views load the page's whole documents: none for this page, or a load the tab left pending when it lost focus. */
export function needsWhole<P>(whole: { page: P; documents: unknown; error: string | null } | null, page: P, inFlight: boolean): boolean {
  if (whole?.page !== page) return true;
  return whole.documents === null && whole.error === null && !inFlight;
}

export function gridColumns(rows: { fields: { name: string }[] }[]): string[] {
  const seen = new Set<string>();
  for (const row of rows) for (const field of row.fields) seen.add(field.name);
  const columns = [...seen];
  return seen.has('_id') ? ['_id', ...columns.filter(name => name !== '_id')] : columns;
}

/**
 * The badge after a top-level column's name: the type most sampled documents hold there, or
 * "mixed", and the share of sampled documents that have the field. Null when nothing was sampled.
 */
export function badgeText(sample: SampleResult | undefined, field: string): string | null {
  const stats = sample?.fields.find(entry => entry.path.length === 1 && entry.path[0] === field);
  if (!sample || sample.sampled === 0 || !stats) return null;
  const type = stats.types.length > 1 ? 'mixed' : stats.types[0]?.[0] ?? 'mixed';
  const share = (stats.present / sample.sampled) * 100;
  const percent = share > 0 && share < 1 ? '<1' : share < 100 && share > 99 ? '>99' : String(Math.round(share));
  return `${type} · ${percent}%`;
}

const one = new Intl.NumberFormat('en-US', { maximumFractionDigits: 1 });

export function sizeText(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${Math.round(bytes / 1024)} KB`;
  return `${one.format(bytes / (1024 * 1024))} MB`;
}

/** Stop in the tab: the backend ends the read and answers "Cancelled". */
export const wasStopped = (error: unknown) => String(error).replace(/^Error: /, '') === 'Cancelled';

/** MongoDB's Unauthorized (code 13) as the driver words it: the signed-in user may not run the command here. */
export const wasUnauthorized = (error: unknown) => /\bError code 13\b/.test(String(error));

/** What a documents tab says in place of the server's command dump when the user may not read the collection. */
export const unreadableText = (db: string, collection: string) => `Your MongoDB user may not read ${db}.${collection}.`;

export type CellTone = 'missing' | 'null' | 'string' | 'number' | 'boolean' | 'date' | 'id' | 'structure' | 'other';

export interface CellDisplay {
  text: string;
  /** For number types the text does not show: Int64, Decimal128, and Doubles that hold a whole number. */
  tag: string | null;
  tone: CellTone;
}

const plural = (count: number, one: string, many: string) => `${count.toLocaleString('en-US')} ${count === 1 ? one : many}`;

/** What one grid cell shows. A field the document lacks shows "No field", which is not `null`. */
export function cellDisplay(cell: ViewCell | undefined): CellDisplay {
  if (!cell) return { text: 'No field', tag: null, tone: 'missing' };
  const children = cell.children ?? 0;
  switch (cell.kind) {
    case 'Null': return { text: 'null', tag: null, tone: 'null' };
    case 'String': return { text: cell.text, tag: null, tone: 'string' };
    case 'Int32': return { text: cell.text, tag: null, tone: 'number' };
    case 'Int64': return { text: cell.text, tag: 'Long', tone: 'number' };
    case 'Decimal128': return { text: cell.text, tag: 'Dec', tone: 'number' };
    case 'Double': return { text: cell.text, tag: /^-?\d+(e\+\d+)?$/.test(cell.text) ? 'Dbl' : null, tone: 'number' };
    case 'Boolean': return { text: cell.text, tag: null, tone: 'boolean' };
    case 'Date': return { text: cell.text, tag: null, tone: 'date' };
    case 'ObjectId': case 'UUID': return { text: cell.text, tag: null, tone: 'id' };
    case 'Object': return { text: `{} ${plural(children, 'field', 'fields')}`, tag: null, tone: 'structure' };
    case 'Array': return { text: children === 0 ? '[] empty' : `[] ${plural(children, 'item', 'items')}`, tag: null, tone: 'structure' };
    default: return { text: cell.text, tag: null, tone: 'other' };
  }
}
