import { BSON, EJSON } from 'bson';
import type { Binary, BSONRegExp, BSONSymbol, Code, DBRef, Decimal128, Double, Int32, Long, ObjectId, Timestamp } from 'bson';

/** A document as js-bson reads it with `promoteValues: false`: numbers stay typed wrappers. */
export type BsonDocument = Record<string, unknown>;

/** The type names the grid shows. The backend's `mongo_query::kind` uses the same names. */
export type TypeTag =
  | 'String' | 'Int32' | 'Int64' | 'Double' | 'Decimal128' | 'Boolean' | 'Date' | 'ObjectId' | 'UUID' | 'Binary' | 'Encrypted'
  | 'Null' | 'Object' | 'Array' | 'Timestamp' | 'Regex' | 'MinKey' | 'MaxKey' | 'Code' | 'Deprecated';

/** How the app reads BSON: Int64 never becomes a JavaScript number, which would lose digits past 2^53. */
export const READ_OPTIONS = { promoteValues: false, promoteLongs: false, bsonRegExp: true } as const;

const INVALID = 'The reply is not valid BSON.';

/** Consecutive BSON documents, as `mongo_documents` sends them: each starts with its length. */
export function splitFrames(bytes: ArrayBuffer | Uint8Array): Uint8Array[] {
  const all = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const view = new DataView(all.buffer, all.byteOffset, all.byteLength);
  const frames: Uint8Array[] = [];
  let at = 0;
  while (at < all.length) {
    if (all.length - at < 5) throw new Error(INVALID);
    const length = view.getInt32(at, true);
    if (length < 5 || at + length > all.length) throw new Error(INVALID);
    frames.push(all.subarray(at, at + length));
    at += length;
  }
  return frames;
}

export interface DocumentsReply {
  /** By the index of the id in the request. */
  documents: Map<number, BsonDocument>;
  /** Documents past the reply's budget, which load alone. */
  stubs: { index: number; size: number }[];
  /** Ids no document has any more. */
  missing: number[];
}

const asNumber = (value: unknown): number => {
  if (typeof value === 'number') return value;
  const typed = value as { _bsontype?: string; value?: number; toNumber?: () => number } | null;
  if (typed?._bsontype === 'Long' && typed.toNumber) return typed.toNumber();
  if (typed?._bsontype === 'Int32' || typed?._bsontype === 'Double') return Number(typed.value);
  throw new Error(INVALID);
};

/** A `mongo_documents` reply: the header `{docs, stubs, missing}`, then the documents in the order of `docs`. */
export function decodeDocuments(bytes: ArrayBuffer | Uint8Array): DocumentsReply {
  const [head, ...docs] = splitFrames(bytes);
  if (!head) throw new Error(INVALID);
  const header = BSON.deserialize(head, READ_OPTIONS);
  const order = (header.docs as unknown[]).map(asNumber);
  if (order.length !== docs.length) throw new Error(INVALID);
  const documents = new Map<number, BsonDocument>();
  order.forEach((index, at) => documents.set(index, BSON.deserialize(docs[at], READ_OPTIONS)));
  const stubs = (header.stubs as { index: unknown; size: unknown }[]).map(stub => ({ index: asNumber(stub.index), size: asNumber(stub.size) }));
  return { documents, stubs, missing: (header.missing as unknown[]).map(asNumber) };
}

/** A page's whole documents by grid row. */
export interface PageDocuments {
  documents: ReadonlyMap<number, BsonDocument>;
  /** Rows whose document is past the reply's budget, with its size in bytes. */
  stubs: ReadonlyMap<number, number>;
  /** Rows whose document is no longer in the collection. */
  missing: ReadonlySet<number>;
}

/** A reply by grid row: `rows[i]` is the row whose id was sent i-th. */
export function pageDocuments(reply: DocumentsReply, rows: number[]): PageDocuments {
  const row = (index: number) => rows[index] ?? -1;
  return {
    documents: new Map([...reply.documents].map(([index, doc]) => [row(index), doc])),
    stubs: new Map(reply.stubs.map(stub => [row(stub.index), stub.size])),
    missing: new Set(reply.missing.map(row)),
  };
}

/** The page with one row's document loaded alone, as asked for from its stub. */
export function withDocument(page: PageDocuments, row: number, reply: DocumentsReply): PageDocuments {
  const doc = reply.documents.get(0);
  const documents = new Map(page.documents);
  const stubs = new Map(page.stubs);
  const missing = new Set(page.missing);
  stubs.delete(row);
  if (doc) documents.set(row, doc);
  else missing.add(row);
  return { documents, stubs, missing };
}

const bsonType = (value: unknown): string | undefined =>
  value !== null && typeof value === 'object' ? (value as { _bsontype?: string })._bsontype : undefined;

const isUuid = (binary: Binary) => binary.sub_type === 4 && binary.position === 16;

export function typeTag(value: unknown): TypeTag {
  if (value === null) return 'Null';
  if (value === undefined) return 'Deprecated';
  if (typeof value === 'string') return 'String';
  if (typeof value === 'boolean') return 'Boolean';
  if (typeof value === 'number') return 'Double';
  if (value instanceof Date) return 'Date';
  if (Array.isArray(value)) return 'Array';
  switch (bsonType(value)) {
    case 'Int32': return 'Int32';
    case 'Long': return 'Int64';
    case 'Double': return 'Double';
    case 'Decimal128': return 'Decimal128';
    case 'ObjectId': return 'ObjectId';
    case 'Binary': {
      const binary = value as Binary;
      return isUuid(binary) ? 'UUID' : binary.sub_type === 6 ? 'Encrypted' : 'Binary';
    }
    case 'Timestamp': return 'Timestamp';
    case 'BSONRegExp': return 'Regex';
    case 'MinKey': return 'MinKey';
    case 'MaxKey': return 'MaxKey';
    case 'Code': return 'Code';
    case 'BSONSymbol': return 'Deprecated';
    // A DBRef is an ordinary document with `$ref` and `$id`.
    default: return 'Object';
  }
}

const quote = (text: string) => JSON.stringify(text);

const IDENTIFIER = /^[A-Za-z_$][\w$]*$/;
const fieldName = (name: string) => (IDENTIFIER.test(name) ? name : quote(name));

/** Integer-valued Doubles say so, since a bare `2` would read back as another type. */
function doubleText(value: number): string {
  if (Number.isNaN(value)) return 'NaN';
  if (!Number.isFinite(value)) return value > 0 ? 'Infinity' : '-Infinity';
  if (Object.is(value, -0)) return 'Double(-0)';
  return Number.isInteger(value) ? `Double(${value})` : String(value);
}

function dateText(date: Date): string {
  return Number.isNaN(date.getTime()) ? 'ISODate("Invalid Date")' : `ISODate(${quote(date.toISOString())})`;
}

function uuidText(binary: Binary): string {
  const hex = binary.toString('hex');
  return `UUID("${hex.slice(0, 8)}-${hex.slice(8, 12)}-${hex.slice(12, 16)}-${hex.slice(16, 20)}-${hex.slice(20)}")`;
}

/** A regular expression literal where JavaScript can write one; `BSONRegExp(...)` for other flags or line breaks. */
function regexText(regex: BSONRegExp): string {
  if (/^[imsu]*$/.test(regex.options) && !/[\n\r]/.test(regex.pattern)) {
    const pattern = regex.pattern.replace(/(\\.)|\//g, (_match: string, pair?: string) => pair ?? '\\/');
    return `/${pattern || '(?:)'}/${regex.options}`;
  }
  return `BSONRegExp(${quote(regex.pattern)}, ${quote(regex.options)})`;
}

function scalarText(value: unknown): string | null {
  if (value === null) return 'null';
  if (value === undefined) return 'undefined';
  if (typeof value === 'string') return quote(value);
  if (typeof value === 'boolean') return String(value);
  if (typeof value === 'number') return doubleText(value);
  if (value instanceof Date) return dateText(value);
  switch (bsonType(value)) {
    case 'Int32': return `Int32(${(value as Int32).value})`;
    case 'Long': return `Long(${quote((value as Long).toString())})`;
    case 'Double': return doubleText((value as Double).value);
    case 'Decimal128': return `Decimal128(${quote((value as Decimal128).toString())})`;
    case 'ObjectId': return `ObjectId(${quote((value as ObjectId).toHexString())})`;
    case 'Binary': {
      const binary = value as Binary;
      return isUuid(binary) ? uuidText(binary) : `BinData(${binary.sub_type}, ${quote(binary.toString('base64'))})`;
    }
    case 'Timestamp': return `Timestamp({ t: ${(value as Timestamp).t}, i: ${(value as Timestamp).i} })`;
    case 'BSONRegExp': return regexText(value as BSONRegExp);
    case 'MinKey': return 'MinKey()';
    case 'MaxKey': return 'MaxKey()';
    case 'BSONSymbol': return `BSONSymbol(${quote((value as BSONSymbol).value)})`;
    default: return null;
  }
}

/** Items of a document or array, each already printed, joined on one line or one per line. */
function block(open: string, close: string, items: string[], indent: number, depth: number): string {
  if (items.length === 0) return `${open}${close}`;
  if (indent === 0) return `${open} ${items.join(', ')} ${close}`.replace(/^\[ /, '[').replace(/ \]$/, ']');
  const inner = ' '.repeat(indent * (depth + 1));
  return `${open}\n${items.map(item => inner + item).join(',\n')}\n${' '.repeat(indent * depth)}${close}`;
}

function text(value: unknown, indent: number, depth: number): string {
  const scalar = scalarText(value);
  if (scalar !== null) return scalar;
  if (Array.isArray(value)) return block('[', ']', value.map(item => text(item, indent, depth + 1)), indent, depth);
  switch (bsonType(value)) {
    case 'Code': {
      const code = value as Code;
      return code.scope ? `Code(${quote(code.code)}, ${text(code.scope, indent, depth)})` : `Code(${quote(code.code)})`;
    }
    case 'DBRef': {
      const ref = value as DBRef;
      // Other fields would be lost in `DBRef(...)`: the reference prints as the document it is.
      if (Object.keys(ref.fields).length > 0) return text(ref.toJSON(), indent, depth);
      const args = [quote(ref.collection), text(ref.oid, indent, depth)];
      if (ref.db) args.push(quote(ref.db));
      return `DBRef(${args.join(', ')})`;
    }
  }
  const entries = Object.entries(value as BsonDocument);
  return block('{', '}', entries.map(([name, item]) => `${fieldName(name)}: ${text(item, indent, depth + 1)}`), indent, depth);
}

/** A value as mongosh would write it, so it can be read back: `ObjectId("…")`, `Long("…")`, `Int32(3)`. `indent` 0 keeps it on one line. */
export function shellText(value: unknown, indent = 0): string {
  return text(value, indent, 0);
}

/**
 * The text of a Filter, Sort or Projection box. Until the console's shell parser exists this is
 * canonical or relaxed Extended JSON; empty means `{}`.
 */
export function parseQueryText(source: string, label: string): { value?: BsonDocument; error?: string } {
  if (source.trim() === '') return { value: {} };
  let value: unknown;
  try {
    value = EJSON.parse(source, { relaxed: false });
  } catch (error) {
    return { error: `${label}: ${error instanceof Error ? error.message : String(error)}` };
  }
  if (value === null || typeof value !== 'object' || Array.isArray(value) || bsonType(value) !== undefined) {
    return { error: `${label}: enter a document, such as { "status": "active" }.` };
  }
  return { value: value as BsonDocument };
}

/** A sort's direction as a number, whatever its numeric type. */
function direction(value: unknown): number | null {
  if (typeof value === 'number') return value;
  switch (bsonType(value)) {
    case 'Int32': case 'Double': return (value as Int32 | Double).value;
    case 'Long': return (value as Long).toNumber();
    default: return null;
  }
}

/** No sort, or `_id` alone ascending or descending: the backend then pages from the last `_id`. */
export function isIdSort(sort: BsonDocument): boolean {
  const keys = Object.keys(sort);
  if (keys.length === 0) return true;
  if (keys.length !== 1 || keys[0] !== '_id') return false;
  const value = direction(sort._id);
  return value === 1 || value === -1;
}

const CHUNK = 0x8000;

export function toBase64(bytes: Uint8Array): string {
  let binary = '';
  for (let at = 0; at < bytes.length; at += CHUNK) binary += String.fromCharCode(...bytes.subarray(at, at + CHUNK));
  return btoa(binary);
}

export function fromBase64(text: string): Uint8Array {
  const binary = atob(text);
  const bytes = new Uint8Array(binary.length);
  for (let at = 0; at < binary.length; at += 1) bytes[at] = binary.charCodeAt(at);
  return bytes;
}

/** A document for the backend: BSON as base64, which keeps field order and every type. */
export function packDocument(doc: BsonDocument): string {
  return toBase64(BSON.serialize(doc));
}

export const TREE_FIRST = 25;
export const TREE_STEP = 500;
export const TREE_STRING = 2_000;
export const TREE_BINARY = 100;

/** What the user opened in a tree: expanded paths, fields shown per level, and values shown whole. */
export interface TreeState {
  expanded: ReadonlySet<string>;
  shown: ReadonlyMap<string, number>;
  full: ReadonlySet<string>;
}

export type TreeRow =
  | {
    type: 'field'; key: string; path: string[]; depth: number; name: string; kind: TypeTag; text: string;
    expandable: boolean; expanded: boolean;
    /** The text is cut; Show all adds the path to `full`. */
    cut: boolean;
  }
  /** "Show N more" under a level, whose path is `key`. */
  | { type: 'more'; key: string; depth: number; remaining: number; next: number };

export const pathKey = (path: string[]) => JSON.stringify(path);

const count = (amount: number, one: string, many: string) => `${amount.toLocaleString('en-US')} ${amount === 1 ? one : many}`;

/** The first `length` code units, without leaving half of a character at the end. */
function head(text: string, length: number): string {
  const cut = text.slice(0, length);
  const last = cut.charCodeAt(cut.length - 1);
  return last >= 0xd800 && last <= 0xdbff ? cut.slice(0, -1) : cut;
}

/** Documents and arrays open in the tree; DBRef and Code print on one line. */
const isContainer = (value: unknown) => Array.isArray(value) || (typeTag(value) === 'Object' && bsonType(value) !== 'DBRef');

function treeText(value: unknown, whole: boolean): { text: string; cut: boolean } {
  if (typeof value === 'string' && value.length > TREE_STRING && !whole) return { text: `${quote(head(value, TREE_STRING))}…`, cut: true };
  if (bsonType(value) === 'Binary' && !isUuid(value as Binary)) {
    const binary = value as Binary;
    const base64 = binary.toString('base64');
    if (base64.length > TREE_BINARY && !whole) return { text: `BinData(${binary.sub_type}, "${base64.slice(0, TREE_BINARY)}…")`, cut: true };
  }
  if (Array.isArray(value)) return { text: `[] ${count(value.length, 'item', 'items')}`, cut: false };
  if (isContainer(value)) return { text: `{} ${count(Object.keys(value as BsonDocument).length, 'field', 'fields')}`, cut: false };
  return { text: shellText(value), cut: false };
}

/**
 * The rows a tree shows of a document or array: each level's first fields (25, then 500 more at a
 * time), and under each expanded object or array, its own rows.
 */
export function treeRows(value: BsonDocument | unknown[], state: TreeState, base: string[] = [], depth = 0): TreeRow[] {
  const entries: [string, unknown][] = Array.isArray(value) ? value.map((item, index) => [String(index), item]) : Object.entries(value);
  const levelKey = pathKey(base);
  const limit = state.shown.get(levelKey) ?? TREE_FIRST;
  const rows: TreeRow[] = [];
  for (const [name, item] of entries.slice(0, limit)) {
    const path = [...base, name];
    const key = pathKey(path);
    const container = isContainer(item);
    const size = container ? (Array.isArray(item) ? item.length : Object.keys(item as BsonDocument).length) : 0;
    const expandable = container && size > 0;
    const expanded = expandable && state.expanded.has(key);
    const { text, cut } = treeText(item, state.full.has(key));
    rows.push({ type: 'field', key, path, depth, name, kind: typeTag(item), text, expandable, expanded, cut });
    if (expanded) rows.push(...treeRows(item as BsonDocument | unknown[], state, path, depth + 1));
  }
  if (entries.length > limit) {
    const remaining = entries.length - limit;
    rows.push({ type: 'more', key: levelKey, depth, remaining, next: Math.min(TREE_STEP, remaining) });
  }
  return rows;
}
