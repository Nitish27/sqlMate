import { BSON } from 'bson';
import { packDocument, READ_OPTIONS, shellText, splitFrames, type BsonDocument, type PageDocuments } from './bsonView.ts';
import { viewCell } from './documentDrafts.ts';
import type { DocQuery, ViewRow } from './documentTabs.ts';
import type { Statement } from './mongoShell.ts';

// The MongoDB console's replies and what its result blocks show of them.

/** A console reply as `mongo_run_statement` and `mongo_more` frame it: a header, then documents. */
export type ConsoleResult =
  | { kind: 'documents'; docs: BsonDocument[]; more: boolean; elapsedMs: number }
  /** Counts, distinct values, `findOneAnd*`'s document, index names. */
  | { kind: 'value'; value: unknown; elapsedMs: number }
  | { kind: 'write'; result: BsonDocument; elapsedMs: number }
  /** A command's reply as the server sent it. */
  | { kind: 'reply'; reply: BsonDocument; elapsedMs: number }
  | { kind: 'use'; db: string; elapsedMs: number };

const INVALID = 'The reply is not valid.';

const has = (doc: object, name: string) => Object.prototype.hasOwnProperty.call(doc, name);

const number = (value: unknown): number => {
  if (typeof value === 'number') return value;
  const typed = value as { _bsontype?: string; value?: number; toNumber?: () => number } | null;
  if (typed?._bsontype === 'Long' && typed.toNumber) return typed.toNumber();
  if (typed?._bsontype === 'Int32' || typed?._bsontype === 'Double') return Number(typed.value);
  return 0;
};

export function decodeConsoleReply(bytes: ArrayBuffer | Uint8Array): ConsoleResult {
  const [head, ...rest] = splitFrames(bytes);
  if (!head) throw new Error(INVALID);
  const header = BSON.deserialize(head, READ_OPTIONS);
  const elapsedMs = number(header.elapsedMs);
  const docs = rest.map(frame => BSON.deserialize(frame, READ_OPTIONS));
  switch (header.kind) {
    case 'documents': return { kind: 'documents', docs, more: header.more === true, elapsedMs };
    case 'value': return { kind: 'value', value: header.value, elapsedMs };
    case 'write': return { kind: 'write', result: header.result as BsonDocument, elapsedMs };
    case 'reply':
      if (docs.length !== 1) throw new Error(INVALID);
      return { kind: 'reply', reply: docs[0], elapsedMs };
    case 'use': return { kind: 'use', db: String(header.db), elapsedMs };
    default: throw new Error(INVALID);
  }
}

/** Documents as the grid, JSON and tree views take them: every document already whole. */
export interface ConsoleView {
  rows: ViewRow[];
  documents: PageDocuments;
  /** Top-level fields in the order they first appear, `_id` first. */
  columns: string[];
}

export function consoleView(docs: readonly BsonDocument[]): ConsoleView {
  const columns: string[] = [];
  const seen = new Set<string>();
  const rows = docs.map(doc => {
    for (const name of Object.keys(doc)) {
      if (!seen.has(name)) {
        seen.add(name);
        columns.push(name);
      }
    }
    return {
      id: has(doc, '_id') ? packDocument({ _id: doc._id }) : null,
      size: 0,
      fields: Object.entries(doc).map(([name, value]) => viewCell(name, value)),
      omitted: 0,
    };
  });
  const id = columns.indexOf('_id');
  if (id > 0) columns.unshift(...columns.splice(id, 1));
  return { rows, documents: { documents: new Map(docs.map((doc, index) => [index, doc])), stubs: new Map(), missing: new Set() }, columns };
}

/** The text a value or a write's answer shows, as mongosh prints it. */
export const resultText = (value: unknown) => shellText(value, 2);

/** What a collection tab opened from a console `find` shows: the same filter, sort and projection. */
export interface DocumentTarget {
  db: string | null;
  collection: string;
  query: Pick<DocQuery, 'filter' | 'sort' | 'projection'>;
}

const isDocument = (value: unknown): value is BsonDocument =>
  value !== null && typeof value === 'object' && !Array.isArray(value) && !(value as { _bsontype?: string })._bsontype;

const text = (value: unknown) => (isDocument(value) && Object.keys(value).length > 0 ? shellText(value) : '');

/** For "Open in document view": a `find` on one collection, or null for anything else. */
export function documentTarget(statement: Statement): DocumentTarget | null {
  if (statement.kind !== 'call' || statement.method !== 'find' || statement.collection === null) return null;
  const [filter, projection, options] = statement.args;
  let sort: unknown = isDocument(options) ? options.sort : undefined;
  let shown: unknown = projection ?? (isDocument(options) ? options.projection : undefined);
  for (const link of statement.chain) {
    if (link.method === 'sort') sort = link.args[0];
    if (link.method === 'project' || link.method === 'projection') shown = link.args[0];
  }
  return { db: statement.db, collection: statement.collection, query: { filter: text(filter), sort: text(sort), projection: text(shown) } };
}

export type RunScope = 'current' | 'selection' | 'all';

/** The statements a Run takes: the one at the cursor, those the selection touches, or all. */
export function statementsToRun<T extends { range: { from: number; to: number } }>(
  statements: readonly T[], scope: RunScope, cursor: number, selection: { from: number; to: number } | null,
): T[] {
  if (scope === 'all') return [...statements];
  if (scope === 'selection' && selection && selection.from !== selection.to) {
    return statements.filter(statement => statement.range.to > selection.from && statement.range.from < selection.to);
  }
  let best: T | null = null;
  for (const statement of statements) {
    if (statement.range.from <= cursor) best = statement;
    if (statement.range.from <= cursor && cursor <= statement.range.to) return [statement];
  }
  return best ? [best] : [];
}

/** What a write's answer says in a line, such as "1 document inserted". */
export function writeSummary(result: BsonDocument): string {
  const count = (name: string) => number(result[name]);
  const plural = (n: number, what: string) => `${n.toLocaleString()} ${what}${n === 1 ? '' : 's'}`;
  if (has(result, 'insertedId')) return '1 document inserted';
  const parts: string[] = [];
  const inserted = has(result, 'insertedCount') ? count('insertedCount')
    : isDocument(result.insertedIds) ? Object.keys(result.insertedIds).length : 0;
  if (inserted > 0) parts.push(`${plural(inserted, 'document')} inserted`);
  if (has(result, 'matchedCount')) parts.push(`${count('matchedCount').toLocaleString()} matched`, `${count('modifiedCount').toLocaleString()} modified`);
  if (count('upsertedCount') > 0) parts.push(`${count('upsertedCount').toLocaleString()} upserted`);
  if (has(result, 'deletedCount')) parts.push(`${plural(count('deletedCount'), 'document')} deleted`);
  return parts.length > 0 ? parts.join(', ') : 'Done';
}
