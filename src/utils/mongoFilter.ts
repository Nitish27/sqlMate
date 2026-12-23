import { Decimal128, Double, EJSON, Int32, Long, ObjectId, UUID } from 'bson';
import type { BsonDocument } from './bsonView.ts';
import type { FieldStats } from './documentTabs.ts';

export type FilterOp =
  | 'eq' | 'ne' | 'lt' | 'lte' | 'gt' | 'gte' | 'in' | 'nin' | 'contains' | 'startsWith' | 'exists' | 'missing' | 'noValue' | 'type';

/** One row of the filter row. Rows are joined with AND. */
export interface FilterCondition {
  /** Kept as parts: a field name may itself hold a dot. */
  path: string[];
  op: FilterOp;
  value: string;
}

/** What a row's value box holds: one value, a comma-separated list, text matched literally, a type name, or nothing. */
export type ValueKind = 'one' | 'list' | 'text' | 'type' | 'none';

export const FILTER_OPS: { op: FilterOp; label: string; value: ValueKind }[] = [
  { op: 'eq', label: '=', value: 'one' },
  { op: 'ne', label: '≠', value: 'one' },
  { op: 'lt', label: '<', value: 'one' },
  { op: 'lte', label: '≤', value: 'one' },
  { op: 'gt', label: '>', value: 'one' },
  { op: 'gte', label: '≥', value: 'one' },
  { op: 'in', label: 'in', value: 'list' },
  { op: 'nin', label: 'not in', value: 'list' },
  { op: 'contains', label: 'contains', value: 'text' },
  { op: 'startsWith', label: 'starts with', value: 'text' },
  { op: 'exists', label: 'exists', value: 'none' },
  { op: 'missing', label: 'is missing', value: 'none' },
  { op: 'noValue', label: 'null or missing', value: 'none' },
  { op: 'type', label: 'has type', value: 'type' },
];

/** `$type` names. `number` matches every numeric type. */
export const TYPE_NAMES = [
  'string', 'number', 'int', 'long', 'double', 'decimal', 'bool', 'date', 'objectId', 'object', 'array', 'binData', 'null', 'regex',
  'timestamp', 'javascript', 'minKey', 'maxKey',
] as const;

const valueKind = (op: FilterOp): ValueKind => FILTER_OPS.find(entry => entry.op === op)?.value ?? 'one';

const samePath = (a: string[], b: string[]) => a.length === b.length && a.every((part, index) => part === b[index]);

/** The type most sampled documents hold at the path; for arrays, the type of most elements. */
export function sampledType(stats: FieldStats[], path: string[]): string | undefined {
  const field = stats.find(entry => samePath(entry.path, path));
  const top = field?.types[0]?.[0];
  return top === 'Array' ? field?.items[0]?.[0] : top;
}

const HEX_ID = /^[0-9a-fA-F]{24}$/;
const UUID_TEXT = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;
const ISO_DATE = /^\d{4}-\d{2}-\d{2}(?:[T ]\d{2}:\d{2}(?::\d{2}(?:\.\d{1,3})?)?(Z|[+-]\d{2}:?\d{2})?)?$/;
const NUMBER = /^[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?$/;
const INTEGER = /^[-+]?\d+$/;
const INT64_MAX = 2n ** 63n - 1n;

function dateValue(text: string): Date | null {
  const match = ISO_DATE.exec(text);
  if (!match) return null;
  // A date, or a time without a zone, is read as UTC: the server stores UTC.
  const iso = text.length === 10 ? `${text}T00:00:00Z` : match[1] ? text : `${text}Z`;
  const date = new Date(iso.replace(' ', 'T'));
  return Number.isNaN(date.getTime()) ? null : date;
}

function numberValue(text: string, type: string | undefined): unknown {
  if (type === 'Decimal128') return Decimal128.fromString(text);
  if (type === 'Double' || !INTEGER.test(text)) return new Double(Number(text));
  const value = BigInt(text);
  if (value >= -(2n ** 31n) && value < 2n ** 31n) return new Int32(Number(value));
  if (value >= -INT64_MAX - 1n && value <= INT64_MAX) return Long.fromBigInt(value);
  return new Double(Number(text));
}

/**
 * The value a row's text stands for, given the type the sampler found at the field. Text that
 * does not fit that type stays text. A field the sampler has not seen gets a number when the
 * text is one, and text otherwise.
 */
export function typedValue(text: string, type: string | undefined): unknown {
  switch (type) {
    case 'ObjectId': return HEX_ID.test(text) ? ObjectId.createFromHexString(text) : text;
    case 'Date': return dateValue(text) ?? text;
    case 'UUID': return UUID_TEXT.test(text) ? new UUID(text) : text;
    case 'Boolean': return text === 'true' ? true : text === 'false' ? false : text;
    case 'String': return text;
    case undefined: case 'Int32': case 'Int64': case 'Double': case 'Decimal128':
      return NUMBER.test(text) ? numberValue(text, type) : text;
    default: return text;
  }
}

/** The text as a regular expression that matches only itself. */
export const escapeRegex = (text: string) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** A path the dotted form can name: no part is empty, holds a dot or starts with `$`. */
const plainPath = (path: string[]) => path.every(part => part !== '' && !part.includes('.') && !part.startsWith('$'));

/** The field's value in `$expr`, for names a dotted path cannot hold. `$getField` needs MongoDB 5.0. */
const fieldExpression = (path: string[]): unknown =>
  path.reduce<unknown>((input, name) => ({ $getField: { field: { $literal: name }, input } }), '$$CURRENT');

const COMPARE: Partial<Record<FilterOp, string>> = { ne: '$ne', lt: '$lt', lte: '$lte', gt: '$gt', gte: '$gte' };

function plainCondition(key: string, op: FilterOp, value: unknown, text: string): BsonDocument {
  switch (op) {
    case 'eq': return { [key]: value };
    case 'in': return { [key]: { $in: value } };
    case 'nin': return { [key]: { $nin: value } };
    case 'contains': return { [key]: { $regex: escapeRegex(text), $options: 'i' } };
    case 'startsWith': return { [key]: { $regex: `^${escapeRegex(text)}` } };
    case 'exists': return { [key]: { $exists: true } };
    case 'missing': return { [key]: { $exists: false } };
    case 'noValue': return { [key]: { $in: [null] } };
    case 'type': return { [key]: { $type: text } };
    default: return { [key]: { [COMPARE[op]!]: value } };
  }
}

function exprCondition(path: string[], op: FilterOp, value: unknown, text: string): BsonDocument {
  const field = fieldExpression(path);
  const type = { $type: field };
  const match = (regex: string, options?: string) => ({
    $and: [{ $eq: [type, 'string'] }, { $regexMatch: { input: field, regex, ...(options ? { options } : {}) } }],
  });
  switch (op) {
    case 'eq': return { $expr: { $eq: [field, value] } };
    case 'in': return { $expr: { $in: [field, value] } };
    case 'nin': return { $expr: { $not: [{ $in: [field, value] }] } };
    case 'contains': return { $expr: match(escapeRegex(text), 'i') };
    case 'startsWith': return { $expr: match(`^${escapeRegex(text)}`) };
    case 'exists': return { $expr: { $ne: [type, 'missing'] } };
    case 'missing': return { $expr: { $eq: [type, 'missing'] } };
    case 'noValue': return { $expr: { $in: [type, ['missing', 'null']] } };
    case 'type': return { $expr: text === 'number' ? { $isNumber: field } : { $eq: [type, text] } };
    default: return { $expr: { [COMPARE[op]!]: [field, value] } };
  }
}

/** One row's condition; null for a row still being written. */
function condition(row: FilterCondition, typeOf: (path: string[]) => string | undefined): { value?: BsonDocument | null; error?: string } {
  if (row.path.length === 0 || row.path.every(part => part === '')) return { value: null };
  const kind = valueKind(row.op);
  const text = row.value.trim();
  if (kind !== 'none' && text === '') return { value: null };
  if (kind === 'type' && !(TYPE_NAMES as readonly string[]).includes(text)) {
    return { error: `Unknown type "${text}". Use one of: ${TYPE_NAMES.join(', ')}.` };
  }
  const type = typeOf(row.path);
  let value: unknown = null;
  if (kind === 'one') value = typedValue(text, type);
  if (kind === 'list') {
    const items = text.split(',').map(item => item.trim()).filter(item => item !== '');
    if (items.length === 0) return { value: null };
    value = items.map(item => typedValue(item, type));
  }
  return { value: plainPath(row.path) ? plainCondition(row.path.join('.'), row.op, value, text) : exprCondition(row.path, row.op, value, text) };
}

/** The filter the rows stand for, all joined with AND; `$and` when two rows would share a key. */
export function filterDocument(rows: FilterCondition[], typeOf: (path: string[]) => string | undefined): { value?: BsonDocument; error?: string } {
  const parts: BsonDocument[] = [];
  for (const row of rows) {
    const result = condition(row, typeOf);
    if (result.error) return { error: result.error };
    if (result.value) parts.push(result.value);
  }
  if (parts.length <= 1) return { value: parts[0] ?? {} };
  const keys = parts.flatMap(part => Object.keys(part));
  if (new Set(keys).size < keys.length) return { value: { $and: parts } };
  return { value: Object.assign({}, ...parts) };
}

const YEAR_MS = { min: Date.UTC(1970, 0, 1), max: Date.UTC(10000, 0, 1) };

/** Canonical Extended JSON with plain numbers and dates where reading them back gives the same value. */
function readable(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(readable);
  if (value === null || typeof value !== 'object') return value;
  const entries = Object.entries(value as Record<string, unknown>);
  if (entries.length === 1) {
    const [[key, inner]] = entries;
    if (key === '$numberInt') return Number(inner);
    if (key === '$numberDouble' && Number.isFinite(Number(inner))) return Number(inner);
    const millis = Number((inner as { $numberLong?: string } | null)?.$numberLong);
    if (key === '$date' && millis >= YEAR_MS.min && millis < YEAR_MS.max) return { $date: new Date(millis).toISOString() };
  }
  return Object.fromEntries(entries.map(([key, item]) => [key, readable(item)]));
}

/**
 * The text the Filter box gets. Int64 stays `{"$numberLong": "…"}`: as a bare number it would
 * lose digits past 2^53 when read back.
 */
export function filterText(doc: BsonDocument): string {
  return JSON.stringify(readable(EJSON.serialize(doc, { relaxed: false })));
}

export function pathLabel(path: string[]): string {
  return path.map(part => (part !== '' && !/["."]/.test(part) ? part : JSON.stringify(part))).join('.');
}

/** A path as typed in the field box: parts split on dots, a quoted part kept whole. */
export function parsePath(text: string): string[] {
  const source = text.trim();
  const parts: string[] = [];
  let at = 0;
  while (at < source.length) {
    let part: string | null = null;
    if (source[at] === '"') {
      const quoted = /^"(?:[^"\\]|\\.)*"/.exec(source.slice(at));
      if (quoted) {
        try {
          part = JSON.parse(quoted[0]) as string;
          at += quoted[0].length;
        } catch {
          part = null;
        }
      }
    }
    if (part === null) {
      const end = source.indexOf('.', at);
      part = source.slice(at, end === -1 ? source.length : end);
      at = end === -1 ? source.length : end;
    }
    parts.push(part);
    if (source[at] === '.') at += 1;
  }
  return parts;
}
