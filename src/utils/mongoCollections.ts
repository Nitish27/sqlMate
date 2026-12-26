/** MongoDB collections as the sidebar shows them, and the collection actions the backend plans. */

export type CollectionKind = 'collection' | 'view' | 'timeSeries';

/** As `mongo_collections` returns it. */
export interface CollectionInfo {
  name: string;
  kind: CollectionKind;
  capped: boolean;
  /** The bucket name, such as `fs`, for the two collections of a GridFS bucket. */
  bucket: string | null;
  system: boolean;
  encrypted: boolean;
  shardKey: string[] | null;
  /** Why its documents cannot be edited, when they cannot. */
  readOnly: string | null;
}

export type CollectionAction =
  | { action: 'create'; db: string; collection: string }
  | { action: 'drop' | 'truncate'; db: string; collection: string; bucket?: boolean }
  | { action: 'drop_database'; db: string };

/** What the backend will run, as mongosh would write it, and its warnings. */
export interface ActionPlan {
  statements: string[];
  warnings: string[];
}

/** One sidebar row: a collection, a view, a time-series collection, or a whole GridFS bucket. */
export interface CollectionRow {
  id: string;
  db: string;
  /** The collection's name, or the bucket's. */
  name: string;
  bucket: boolean;
  kind: CollectionKind;
  system: boolean;
  badges: string[];
  /** The row's tooltip: why it is read-only, or its shard key. */
  title: string | undefined;
}

/** The collection a row opens: a GridFS bucket opens its `.files`, which list the files. */
export const collectionToOpen = (row: Pick<CollectionRow, 'name' | 'bucket'>): string => (row.bucket ? `${row.name}.files` : row.name);

export const OWN_DATABASES_MESSAGE = 'SQLMate does not change MongoDB\'s own databases.';
const SYSTEM_MESSAGE = 'SQLMate does not change system collections.';
const VIEW_TRUNCATE_MESSAGE = 'A view holds no documents of its own.';
export const READ_ONLY_MODE = 'Read-only mode';

export const isOwnDatabase = (db: string) => ['admin', 'local', 'config'].includes(db.toLowerCase());

export function badges(info: CollectionInfo): string[] {
  return [
    info.kind === 'view' && 'view',
    info.kind === 'timeSeries' && 'time series',
    info.capped && 'capped',
    info.bucket !== null && 'bucket',
    info.system && 'system',
    info.encrypted && 'encrypted',
  ].filter((badge): badge is string => typeof badge === 'string');
}

const rowTitle = (info: CollectionInfo) =>
  info.readOnly ?? (info.shardKey ? `Shard key: ${info.shardKey.join(', ')}` : undefined);

/**
 * Sorted by name, system collections last. A bucket's `.files` and `.chunks` become one row, and
 * the `system.buckets.*` collections behind time-series collections are left out: the time-series
 * collection is their row. `system.views` is left out too: MongoDB lets no built-in role find in
 * it, root included, and each view it defines has its own row.
 */
export function collectionRows(db: string, collections: CollectionInfo[]): CollectionRow[] {
  const rows = new Map<string, CollectionRow>();
  for (const info of collections) {
    if (info.name.startsWith('system.buckets.') || info.name === 'system.views') continue;
    const row: CollectionRow = info.bucket !== null
      ? { id: `${db}\u0000bucket\u0000${info.bucket}`, db, name: info.bucket, bucket: true, kind: 'collection', system: false, badges: ['bucket'], title: rowTitle(info) }
      : { id: `${db}\u0000${info.name}`, db, name: info.name, bucket: false, kind: info.kind, system: info.system, badges: badges(info), title: rowTitle(info) };
    if (!rows.has(row.id)) rows.set(row.id, row);
  }
  const byName = (a: CollectionRow, b: CollectionRow) => a.name.localeCompare(b.name, undefined, { sensitivity: 'base' });
  const all = [...rows.values()];
  return [...all.filter(row => !row.system).sort(byName), ...all.filter(row => row.system).sort(byName)];
}

export interface TreeNode {
  db: string;
  /** Null until the database's collections are loaded. */
  rows: CollectionRow[] | null;
  /** Opened by the filter because a collection inside matches. */
  open: boolean;
}

/** The databases to show for a filter: those whose name matches, with all they have loaded, and those with matching collections. */
export function filterTree(databases: string[], collections: Record<string, CollectionInfo[] | undefined>, filter: string): TreeNode[] {
  const text = filter.trim().toLowerCase();
  return databases.flatMap((db): TreeNode[] => {
    const loaded = collections[db];
    const rows = loaded ? collectionRows(db, loaded) : null;
    if (!text || db.toLowerCase().includes(text)) return [{ db, rows, open: false }];
    const matching = rows?.filter(row => row.name.toLowerCase().includes(text)) ?? [];
    return matching.length > 0 ? [{ db, rows: matching, open: true }] : [];
  });
}

/** Why nothing in `db` can be changed, or null when it can. */
export function writeBlock(readOnlyMode: boolean, db: string): string | null {
  if (readOnlyMode) return READ_ONLY_MODE;
  return isOwnDatabase(db) ? OWN_DATABASES_MESSAGE : null;
}

/** Why a row cannot be dropped or truncated; null when it can. The backend checks all of these again. */
export function rowBlocks(row: CollectionRow, readOnlyMode: boolean): { drop: string | null; truncate: string | null } {
  const block = writeBlock(readOnlyMode, row.db) ?? (row.system ? SYSTEM_MESSAGE : null);
  return { drop: block, truncate: block ?? (row.kind === 'view' ? VIEW_TRUNCATE_MESSAGE : null) };
}

export function collectionAction(row: CollectionRow, verb: 'drop' | 'truncate'): CollectionAction {
  return row.bucket
    ? { action: verb, db: row.db, collection: row.name, bucket: true }
    : { action: verb, db: row.db, collection: row.name };
}

/** What a row is called in a confirmation. */
export const rowNoun = (row: CollectionRow) => row.bucket ? 'bucket' : row.kind === 'view' ? 'view' : 'collection';

/** The Alert review's text: the backend's statements, its warnings first as comments. Never a copy built here. */
export const planReview = (plan: ActionPlan) => [...plan.warnings.map(warning => `// ${warning}`), ...plan.statements].join('\n');

/** The question asked before a drop or truncate, in every safety mode, with the statements that will run. */
export function confirmReview(action: CollectionAction, plan: ActionPlan, noun: string) {
  const [verb, name] = action.action === 'drop_database' ? ['Drop', action.db]
    : action.action === 'truncate' ? ['Truncate', action.collection]
    : action.action === 'drop' ? ['Drop', action.collection]
    : ['Create', action.collection];
  return {
    title: `${verb} ${noun} ${name}?`,
    description: plan.warnings.join(' '),
    details: plan.statements.join('\n'),
    label: `${verb} ${noun}`,
  };
}
