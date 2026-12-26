import * as acorn from 'acorn';
import type { CallExpression, Expression, Literal, NewExpression, Node, ObjectExpression, SpreadElement, Token } from 'acorn';
import { Binary, BSONRegExp, BSONSymbol, Code, Decimal128, Double, Int32, Long, MaxKey, MinKey, ObjectId, Timestamp, UUID } from 'bson';
import { packDocument, type BsonDocument } from './bsonView.ts';
import { movedName } from './keyOrder.ts';

// The MongoDB console's statements and the values in them, parsed without running any JavaScript.
// Values become js-bson values, never JavaScript numbers for Int64 or Decimal128, so the console,
// the Filter box and the document editor send exactly what was written.

export interface Range {
  from: number;
  to: number;
}

/** `line` and `column` count from 1, for messages; `from` and `to` are offsets, for markers. */
export interface ShellError extends Range {
  message: string;
  line: number;
  column: number;
}

export interface ChainCall {
  method: string;
  args: unknown[];
}

export type Statement =
  | { kind: 'showDbs'; text: string; range: Range }
  | { kind: 'showCollections'; text: string; range: Range }
  | { kind: 'use'; db: string; text: string; range: Range }
  | { kind: 'it'; text: string; range: Range }
  | {
    kind: 'call';
    /** From `getSiblingDB`; null is the console's current database. */
    db: string | null;
    /** Null for a database method such as `runCommand`. */
    collection: string | null;
    method: string;
    args: unknown[];
    chain: ChainCall[];
    text: string;
    range: Range;
  };

type ArgKind = 'document' | 'array' | 'string' | 'number' | 'boolean' | 'any';

export interface MethodSpec {
  /** The kinds each argument may be, in order. */
  args: ArgKind[][];
  required: number;
  signature: string;
  summary: string;
}

const doc: ArgKind[] = ['document'];
const list: ArgKind[] = ['array'];
const text: ArgKind[] = ['string'];
const update: ArgKind[] = ['document', 'array'];

const spec = (args: ArgKind[][], required: number, signature: string, summary: string): MethodSpec => ({ args, required, signature, summary });

/** Collection methods, in the order messages and completion list them. */
export const COLLECTION_METHODS: Readonly<Record<string, MethodSpec>> = {
  find: spec([doc, doc, doc], 0, 'find(filter?, projection?, options?)', 'Documents that match the filter'),
  findOne: spec([doc, doc, doc], 0, 'findOne(filter?, projection?, options?)', 'The first document that matches'),
  aggregate: spec([list, doc], 1, 'aggregate(pipeline, options?)', 'Run an aggregation pipeline'),
  countDocuments: spec([doc, doc], 0, 'countDocuments(filter?, options?)', 'Count the documents that match'),
  estimatedDocumentCount: spec([doc], 0, 'estimatedDocumentCount(options?)', 'Count from the collection metadata'),
  distinct: spec([text, doc, doc], 1, 'distinct(field, filter?, options?)', 'The distinct values of a field'),
  getIndexes: spec([], 0, 'getIndexes()', 'The indexes of the collection'),
  stats: spec([['document', 'number']], 0, 'stats(options?)', 'Storage statistics'),
  insertOne: spec([doc, doc], 1, 'insertOne(document, options?)', 'Insert one document'),
  insertMany: spec([list, doc], 1, 'insertMany(documents, options?)', 'Insert several documents'),
  updateOne: spec([doc, update, doc], 2, 'updateOne(filter, update, options?)', 'Update the first document that matches'),
  updateMany: spec([doc, update, doc], 2, 'updateMany(filter, update, options?)', 'Update every document that matches'),
  replaceOne: spec([doc, doc, doc], 2, 'replaceOne(filter, replacement, options?)', 'Replace the first document that matches'),
  deleteOne: spec([doc, doc], 1, 'deleteOne(filter, options?)', 'Delete the first document that matches'),
  deleteMany: spec([doc, doc], 1, 'deleteMany(filter, options?)', 'Delete every document that matches'),
  bulkWrite: spec([list, doc], 1, 'bulkWrite(operations, options?)', 'Run several writes in order'),
  findOneAndUpdate: spec([doc, update, doc], 2, 'findOneAndUpdate(filter, update, options?)', 'Update one document and return it'),
  findOneAndReplace: spec([doc, doc, doc], 2, 'findOneAndReplace(filter, replacement, options?)', 'Replace one document and return it'),
  findOneAndDelete: spec([doc, doc], 1, 'findOneAndDelete(filter, options?)', 'Delete one document and return it'),
  createIndex: spec([doc, doc], 1, 'createIndex(keys, options?)', 'Create an index'),
  createIndexes: spec([list, doc], 1, 'createIndexes(keyPatterns, options?)', 'Create several indexes, one per key pattern'),
  dropIndex: spec([['string', 'document']], 1, 'dropIndex(index)', 'Drop an index by name or keys'),
  dropIndexes: spec([['string', 'array', 'document']], 0, 'dropIndexes(indexes?)', 'Drop indexes; all but _id without an argument'),
  renameCollection: spec([text, ['boolean']], 1, 'renameCollection(newName, dropTarget?)', 'Rename the collection'),
  drop: spec([doc], 0, 'drop(options?)', 'Drop the collection'),
};

/** Methods on `db` itself. */
export const DATABASE_METHODS: Readonly<Record<string, MethodSpec>> = {
  runCommand: spec([['document', 'string']], 1, 'runCommand(command)', 'Run a database command'),
  adminCommand: spec([['document', 'string']], 1, 'adminCommand(command)', 'Run a command on the admin database'),
  createCollection: spec([text, doc], 1, 'createCollection(name, options?)', 'Create a collection'),
  dropDatabase: spec([], 0, 'dropDatabase()', 'Drop the current database'),
};

/** Ways to reach a collection or another database from `db`. */
export const NAVIGATION_METHODS: Readonly<Record<string, MethodSpec>> = {
  getCollection: spec([text], 1, 'getCollection(name)', 'A collection by name'),
  getSiblingDB: spec([text], 1, 'getSiblingDB(name)', 'Another database on this server'),
};

/** What may follow `find(...)`. `pretty()` changes nothing: results always show formatted. */
export const FIND_CHAIN: Readonly<Record<string, MethodSpec>> = {
  sort: spec([doc], 1, 'sort(spec)', 'Order of the results'),
  limit: spec([['number']], 1, 'limit(count)', 'At most this many documents'),
  skip: spec([['number']], 1, 'skip(count)', 'Skip this many documents'),
  project: spec([doc], 1, 'project(spec)', 'The fields to return'),
  projection: spec([doc], 1, 'projection(spec)', 'The fields to return'),
  hint: spec([['string', 'document']], 1, 'hint(index)', 'The index to use'),
  collation: spec([doc], 1, 'collation(spec)', 'String comparison rules'),
  maxTimeMS: spec([['number']], 1, 'maxTimeMS(ms)', 'Stop the query on the server after this long'),
  batchSize: spec([['number']], 1, 'batchSize(count)', 'Documents per batch from the server'),
  comment: spec([['any']], 1, 'comment(value)', 'A comment the server logs with the query'),
  allowDiskUse: spec([['boolean']], 0, 'allowDiskUse(allow?)', 'Let large sorts use temporary files'),
  pretty: spec([], 0, 'pretty()', 'Results are always formatted'),
};

/** Value constructors the converter knows. */
export const SHELL_TYPES = [
  'ObjectId', 'ISODate', 'Date', 'NumberInt', 'Int32', 'NumberLong', 'Long', 'NumberDecimal', 'Decimal128', 'Double',
  'UUID', 'BinData', 'Timestamp', 'MinKey', 'MaxKey', 'BSONRegExp', 'Code', 'BSONSymbol', 'DBRef',
] as const;

const PROGRAM = "SQLMate's console runs MongoDB shell statements, not JavaScript programs.";
const START = `${PROGRAM} Start each statement with db, show, use or it.`;
const FUNCTION = 'Pass server-side JavaScript as a string.';
const UNDEFINED = 'undefined is not a value MongoDB stores. Use null.';
const COMPUTED = 'Write the field name itself, not a computed name.';
const SPREAD = `Write the fields or items themselves. ${PROGRAM}`;
const HOLE = 'An array cannot have an empty slot.';
const DATE_CALL = 'Date() without new is text in mongosh. Write new Date() or ISODate().';
const LOCAL_DATE = 'new Date(year, month, …) uses the local time zone. Write ISODate("2024-01-31T09:30:00Z").';
const ISO = 'Write a date such as "2024-01-31" or "2024-01-31T09:30:00Z".';
const INT32 = 'takes a whole number from -2147483648 to 2147483647.';
const INT64 = 'takes a whole number as a string, such as "9007199254740993".';
const UINT32 = 'Timestamp takes t and i as whole numbers from 0 to 4294967295.';

const listOf = (methods: Readonly<Record<string, MethodSpec>>) => Object.keys(methods).join(', ');

/** `record[key]` for the record's own keys only: never `constructor` or `__proto__` from Object. */
function lookup<T>(record: Readonly<Record<string, T>>, key: string): T | undefined {
  return Object.prototype.hasOwnProperty.call(record, key) ? record[key] : undefined;
}

const MISTAKES: Readonly<Record<string, string>> = {
  count: 'Use countDocuments or estimatedDocumentCount.',
  insert: 'Use insertOne or insertMany.',
  update: 'Use updateOne or updateMany.',
  remove: 'Use deleteOne or deleteMany.',
  save: 'Use insertOne or replaceOne.',
  findAndModify: 'Use findOneAndUpdate, findOneAndReplace or findOneAndDelete.',
};

/** Thrown with offsets relative to the text being parsed; callers shift them for a statement. */
export class ShellParseError extends Error {
  from: number;
  to: number;

  constructor(message: string, from: number, to: number) {
    super(message);
    this.from = from;
    this.to = to;
  }
}

const fail = (message: string, node: Node): never => {
  throw new ShellParseError(message, node.start, node.end);
};

// Values.

const bsonType = (value: unknown): string | undefined =>
  value !== null && typeof value === 'object' ? (value as { _bsontype?: string })._bsontype : undefined;

const isDocument = (value: unknown): value is BsonDocument =>
  value !== null && typeof value === 'object' && !Array.isArray(value) && !(value instanceof Date) && bsonType(value) === undefined;

const INT32_MIN = -2147483648;
const INT32_MAX = 2147483647;
const INT64_MIN = -(2n ** 63n);
const INT64_MAX = 2n ** 63n - 1n;
const MAX_DATE = 8.64e15;

/** A JavaScript number literal the way mongosh stores it: Int32 when it is whole and fits, else Double. */
function numberValue(value: number, raw: string, node: Node): Int32 | Double {
  const digits = raw.replace(/^[+-]/, '').replace(/_/g, '');
  const integerLiteral = /^(?:\d+|0[xX][\da-fA-F]+|0[oO][0-7]+|0[bB][01]+)$/.test(digits);
  // The digits, not the number: 9007199254740993 is already 2^53 once JavaScript reads it.
  if (integerLiteral && BigInt(digits) > 2n ** 53n) fail(`Write NumberLong("${raw.replace(/_/g, '')}") to keep the exact value.`, node);
  if (Object.is(value, -0)) return new Double(-0);
  return Number.isInteger(value) && value >= INT32_MIN && value <= INT32_MAX ? new Int32(value) : new Double(value);
}

/** A number written in the source, with its sign: a literal, `-5`, `NaN` or `Infinity`. */
function plainNumber(node: Expression | SpreadElement): { value: number; raw: string } | null {
  if (node.type === 'Literal' && typeof node.value === 'number') return { value: node.value, raw: node.raw ?? String(node.value) };
  if (node.type === 'Identifier' && (node.name === 'NaN' || node.name === 'Infinity')) return { value: Number(node.name), raw: node.name };
  if (node.type === 'UnaryExpression' && (node.operator === '-' || node.operator === '+')) {
    const inner = plainNumber(node.argument);
    if (!inner || inner.raw.startsWith('-') || inner.raw.startsWith('+')) return null;
    return node.operator === '-' ? { value: -inner.value, raw: `-${inner.raw}` } : inner;
  }
  return null;
}

function stringOf(node: Expression | SpreadElement): string | null {
  if (node.type === 'Literal' && typeof node.value === 'string') return node.value;
  if (node.type === 'TemplateLiteral' && node.expressions.length === 0) return node.quasis[0].value.cooked ?? null;
  return null;
}

const FIELD_KEY = (node: Expression): string | null => {
  if (node.type === 'Identifier') return node.name;
  if (node.type === 'Literal' && (typeof node.value === 'string' || typeof node.value === 'number')) return String(node.value);
  return null;
};

function objectValue(node: ObjectExpression): BsonDocument {
  // A Map keeps a repeated key where it first appeared, with its last value, as JavaScript does.
  const fields = new Map<string, unknown>();
  const keyNodes = new Map<string, Node>();
  for (const property of node.properties) {
    if (property.type === 'SpreadElement') fail(SPREAD, property);
    else {
      if (property.computed) fail(COMPUTED, property.key);
      if (property.kind !== 'init' || property.method) fail(FUNCTION, property);
      if (property.shorthand) fail(`Write ${(property.key as { name?: string }).name ?? 'the field'}: and its value.`, property);
      const key = FIELD_KEY(property.key as Expression);
      if (key === null) fail(COMPUTED, property.key);
      if (!keyNodes.has(key as string)) keyNodes.set(key as string, property.key);
      fields.set(key as string, convert(property.value as Expression));
    }
  }
  // The document is a plain object from here on: a name JavaScript would move would change a sort, an index or a saved document.
  const moved = movedName([...fields.keys()]);
  if (moved) fail(`SQLMate cannot keep "${moved.name}" after "${moved.after}": field names that are whole numbers always move to the front. Write it first.`, keyNodes.get(moved.name)!);
  return Object.fromEntries(fields);
}

const REGEX_FLAGS = /^[imsu]*$/;

function regexValue(node: Literal): BSONRegExp {
  const { pattern, flags } = node.regex!;
  const unused = [...flags].find(flag => !REGEX_FLAGS.test(flag));
  if (unused) fail(`MongoDB does not use the ${unused} flag of a regular expression. Remove it.`, node);
  // The literal escapes "/" as "\/"; the pattern MongoDB gets does not need to.
  return new BSONRegExp(pattern.replace(/\\(.)/gs, (pair, char: string) => (char === '/' ? '/' : pair)), flags);
}

/** One expression as a value. */
export function convert(node: Expression | SpreadElement): unknown {
  switch (node.type) {
    case 'ObjectExpression': return objectValue(node);
    case 'ArrayExpression': return node.elements.map(element => (element === null ? fail(HOLE, node) : element.type === 'SpreadElement' ? fail(SPREAD, element) : convert(element)));
    case 'Literal': {
      if (node.regex) return regexValue(node);
      if (node.bigint !== undefined) return fail(`Write NumberLong("${node.bigint}") for a 64-bit integer.`, node);
      if (typeof node.value === 'number') return numberValue(node.value, node.raw ?? String(node.value), node);
      return node.value;
    }
    case 'TemplateLiteral': {
      if (node.expressions.length > 0) fail(`Write the text itself; \${…} is JavaScript. ${PROGRAM}`, node.expressions[0]);
      const cooked = node.quasis[0].value.cooked;
      return cooked ?? fail('This text has an escape sequence JavaScript does not allow.', node);
    }
    case 'UnaryExpression': {
      const number = plainNumber(node);
      if (number) return numberValue(number.value, number.raw, node);
      return fail(`Only numbers take a sign here. ${PROGRAM}`, node);
    }
    case 'Identifier': {
      if (node.name === 'NaN' || node.name === 'Infinity') return new Double(Number(node.name));
      if (node.name === 'undefined') return fail(UNDEFINED, node);
      return fail(`${node.name} is not defined. ${PROGRAM} Write values directly.`, node);
    }
    case 'CallExpression':
    case 'NewExpression': return construct(node);
    case 'FunctionExpression':
    case 'ArrowFunctionExpression': return fail(FUNCTION, node);
    case 'SpreadElement': return fail(SPREAD, node);
    default: return fail(PROGRAM, node);
  }
}

const ISO_DATE = /^([+-]\d{6}|\d{4})-?(\d{2})-?(\d{2})(?:[T ](\d{2})(?::?(\d{2})(?::?(\d{2})(?:\.(\d+))?)?)?)?(Z|[+-]\d{2}(?::?\d{2})?)?$/;

/** An ISO 8601 date as mongosh's ISODate reads it: no time zone means UTC. */
export function parseIsoDate(source: string): Date | null {
  const match = ISO_DATE.exec(source.trim());
  if (!match) return null;
  const [, year, month, day, hour = '0', minute = '0', second = '0', fraction = '', zone = 'Z'] = match;
  const parts = [Number(month), Number(day), Number(hour), Number(minute), Number(second)];
  const [m, d, h, min, s] = parts;
  const date = new Date(0);
  date.setUTCFullYear(Number(year), m - 1, d);
  if (m < 1 || m > 12 || d < 1 || date.getUTCMonth() !== m - 1 || h > 23 || min > 59 || s > 59) return null;
  date.setUTCHours(h, min, s, Number(fraction.slice(0, 3).padEnd(3, '0')));
  let millis = date.getTime();
  if (zone !== 'Z') {
    const offset = /^([+-])(\d{2}):?(\d{2})?$/.exec(zone)!;
    const minutes = Number(offset[2]) * 60 + Number(offset[3] ?? 0);
    if (Number(offset[2]) > 23 || Number(offset[3] ?? 0) > 59) return null;
    millis -= (offset[1] === '-' ? -1 : 1) * minutes * 60_000;
  }
  return Math.abs(millis) <= MAX_DATE ? new Date(millis) : null;
}

const NAMES: Readonly<Record<string, string>> = { ObjectID: 'ObjectId' };

function construct(node: CallExpression | NewExpression): unknown {
  if (node.callee.type !== 'Identifier') {
    const name = node.callee.type === 'MemberExpression' && node.callee.object.type === 'Identifier' && node.callee.property.type === 'Identifier'
      ? `${node.callee.object.name}.${node.callee.property.name}` : 'This call';
    return fail(`${name} is not a MongoDB shell value. ${PROGRAM}`, node.callee);
  }
  const written = node.callee.name;
  const name = lookup(NAMES, written) ?? written;
  const args = node.arguments;
  const isNew = node.type === 'NewExpression';
  const argument = (index: number) => args[index];
  const count = (min: number, max: number) => {
    if (args.length < min || args.length > max) {
      fail(min === max ? `${written} takes ${min === 0 ? 'no arguments' : `${min} argument${min === 1 ? '' : 's'}`}.` : `${written} takes ${min} to ${max} arguments.`, node);
    }
    const spread = args.find(item => item.type === 'SpreadElement');
    if (spread) fail(SPREAD, spread);
  };
  const stringArgument = (index: number, message: string) => stringOf(argument(index)) ?? fail(message, argument(index) ?? node);

  switch (name) {
    case 'ObjectId': {
      count(0, 1);
      if (args.length === 0) return new ObjectId();
      const hex = stringArgument(0, 'ObjectId takes 24 hexadecimal characters as a string.');
      return /^[\da-fA-F]{24}$/.test(hex) ? new ObjectId(hex) : fail('ObjectId takes 24 hexadecimal characters as a string.', argument(0));
    }
    case 'ISODate':
    case 'Date': {
      if (name === 'Date' && !isNew) return fail(DATE_CALL, node);
      if (name === 'Date' && args.length > 1) return fail(LOCAL_DATE, node);
      count(0, 1);
      if (args.length === 0) return new Date();
      const number = plainNumber(argument(0));
      if (number && name === 'Date') {
        return Number.isFinite(number.value) && Math.abs(number.value) <= MAX_DATE ? new Date(number.value) : fail('The date is out of range.', argument(0));
      }
      const source = stringArgument(0, ISO);
      return parseIsoDate(source) ?? fail(ISO, argument(0));
    }
    case 'NumberInt':
    case 'Int32': {
      count(1, 1);
      const number = plainNumber(argument(0));
      const value = number ? number.value : Number(stringArgument(0, `${written} ${INT32}`).trim() || NaN);
      return Number.isInteger(value) && value >= INT32_MIN && value <= INT32_MAX ? new Int32(value) : fail(`${written} ${INT32}`, argument(0));
    }
    case 'NumberLong':
    case 'Long': {
      count(1, 1);
      const number = plainNumber(argument(0));
      if (number) {
        const digits = number.raw.replace(/_/g, '');
        if (/^[+-]?\d+$/.test(digits) && !Number.isSafeInteger(number.value)) return fail(`Write ${written}("${digits}") to keep the exact value.`, argument(0));
        if (!Number.isSafeInteger(number.value)) return fail(`${written} ${INT64}`, argument(0));
        return Long.fromNumber(number.value);
      }
      const source = stringArgument(0, `${written} ${INT64}`).trim();
      if (!/^[+-]?\d+$/.test(source)) return fail(`${written} ${INT64}`, argument(0));
      const big = BigInt(source);
      return big >= INT64_MIN && big <= INT64_MAX ? Long.fromBigInt(big) : fail(`${written} ${INT64} It must fit in 64 bits.`, argument(0));
    }
    case 'NumberDecimal':
    case 'Decimal128': {
      count(1, 1);
      const number = plainNumber(argument(0));
      const source = number ? number.raw : stringArgument(0, `${written} takes a decimal number as a string, such as "1.50".`);
      try {
        return Decimal128.fromString(source.trim());
      } catch {
        return fail(`${written} takes a decimal number as a string, such as "1.50", with at most 34 digits.`, argument(0));
      }
    }
    case 'Double': {
      count(1, 1);
      const number = plainNumber(argument(0));
      return number ? new Double(number.value) : fail('Double takes a number.', argument(0));
    }
    case 'UUID': {
      count(0, 1);
      const uuid = args.length === 0 ? new UUID() : (() => {
        const source = stringArgument(0, 'UUID takes 32 hexadecimal characters as a string, with or without dashes.');
        if (!/^(?:[\da-fA-F]{32}|[\da-fA-F]{8}-[\da-fA-F]{4}-[\da-fA-F]{4}-[\da-fA-F]{4}-[\da-fA-F]{12})$/.test(source)) {
          return fail('UUID takes 32 hexadecimal characters as a string, with or without dashes.', argument(0));
        }
        return new UUID(source);
      })();
      return new Binary(uuid.buffer, Binary.SUBTYPE_UUID);
    }
    case 'BinData': {
      count(2, 2);
      const subtype = plainNumber(argument(0));
      if (!subtype || !Number.isInteger(subtype.value) || subtype.value < 0 || subtype.value > 255) return fail('BinData takes a subtype from 0 to 255 first.', argument(0));
      const base64 = stringArgument(1, 'BinData takes its bytes as base64 text.');
      if (base64.length % 4 !== 0 || !/^[A-Za-z\d+/]*={0,2}$/.test(base64)) return fail('BinData takes its bytes as base64 text.', argument(1));
      return Binary.createFromBase64(base64, subtype.value);
    }
    case 'Timestamp': {
      count(1, 2);
      let t: number | undefined;
      let i: number | undefined;
      if (args.length === 2) {
        t = plainNumber(argument(0))?.value;
        i = plainNumber(argument(1))?.value;
      } else if (argument(0).type === 'ObjectExpression') {
        for (const property of (argument(0) as ObjectExpression).properties) {
          if (property.type !== 'Property' || property.computed) return fail(UINT32, property);
          const key = FIELD_KEY(property.key as Expression);
          const value = plainNumber(property.value as Expression)?.value;
          if (key === 't') t = value;
          else if (key === 'i') i = value;
          else return fail(UINT32, property);
        }
      }
      const valid = (value: number | undefined): value is number => value !== undefined && Number.isInteger(value) && value >= 0 && value <= 0xffffffff;
      return valid(t) && valid(i) ? new Timestamp({ t, i }) : fail(UINT32, node);
    }
    case 'MinKey':
      count(0, 0);
      return new MinKey();
    case 'MaxKey':
      count(0, 0);
      return new MaxKey();
    case 'BSONRegExp': {
      count(1, 2);
      const pattern = stringArgument(0, 'BSONRegExp takes the pattern as a string.');
      const options = args.length > 1 ? stringArgument(1, 'BSONRegExp takes the options as a string.') : '';
      if (!/^[imxlsu]*$/.test(options) || new Set(options).size !== options.length) return fail('BSONRegExp options are i, m, x, l, s and u, each once.', argument(1));
      return new BSONRegExp(pattern, options);
    }
    case 'Code': {
      count(1, 2);
      if (argument(0).type === 'FunctionExpression' || argument(0).type === 'ArrowFunctionExpression') return fail(FUNCTION, argument(0));
      const code = stringArgument(0, 'Code takes the JavaScript as a string.');
      if (args.length === 1) return new Code(code);
      const scope = convert(argument(1));
      return isDocument(scope) ? new Code(code, scope) : fail('Code takes its scope as a document.', argument(1));
    }
    case 'BSONSymbol':
      count(1, 1);
      return new BSONSymbol(stringArgument(0, 'BSONSymbol takes a string.'));
    case 'DBRef': {
      count(2, 3);
      // A plain document: js-bson's DBRef splits a collection name holding a dot into database and collection.
      const ref: BsonDocument = { $ref: stringArgument(0, 'DBRef takes the collection name first.'), $id: convert(argument(1)) };
      if (args.length === 3) ref.$db = stringArgument(2, 'DBRef takes the database name third.');
      return ref;
    }
    default:
      return fail(`${written} is not a MongoDB shell value. Supported: ${SHELL_TYPES.join(', ')}.`, node.callee);
  }
}

// Positions.

function lineStarts(source: string): number[] {
  const starts = [0];
  for (let at = source.indexOf('\n'); at !== -1; at = source.indexOf('\n', at + 1)) starts.push(at + 1);
  return starts;
}

function position(starts: number[], offset: number): { line: number; column: number } {
  let low = 0;
  let high = starts.length - 1;
  while (low < high) {
    const middle = (low + high + 1) >> 1;
    if (starts[middle] <= offset) low = middle;
    else high = middle - 1;
  }
  return { line: low + 1, column: offset - starts[low] + 1 };
}

const OPTIONS: acorn.Options = { ecmaVersion: 'latest', sourceType: 'script', allowReturnOutsideFunction: false, allowHashBang: false };

/** acorn's message without its own "(line:column)". */
const acornMessage = (error: unknown) => (error instanceof Error ? error.message : String(error)).replace(/ \(\d+:\d+\)$/, '');

function toShellError(error: unknown, base: number, starts: number[], fallbackEnd: number): ShellError {
  let from: number;
  let to: number;
  let message: string;
  if (error instanceof ShellParseError) {
    ({ from, to, message } = error);
    from += base;
    to += base;
  } else if (error instanceof SyntaxError && typeof (error as { pos?: unknown }).pos === 'number') {
    from = base + (error as unknown as { pos: number }).pos;
    to = Math.min(from + 1, Math.max(from, fallbackEnd));
    message = acornMessage(error);
  } else {
    throw error;
  }
  return { message, from, to, ...position(starts, from) };
}

// One value, for the Filter, Sort and Projection boxes and the document editor.

class Resumable extends acorn.Parser {
  constructor(input: string, start: number, options: acorn.Options = OPTIONS) {
    super(options, input, start);
  }

  token(): Token {
    return (this as unknown as { getToken(): Token }).getToken();
  }
}

/**
 * One value written as mongosh would write it: `{ _id: ObjectId("…"), n: Long("5") }`. Throws a
 * `ShellParseError` with offsets into `source`.
 */
export function parseValue(source: string, { allowComments = true }: { allowComments?: boolean } = {}): unknown {
  const comments: acorn.Comment[] = [];
  const options = { ...OPTIONS, onComment: comments };
  if (source.trim() === '') throw new ShellParseError('Enter a value.', 0, 0);
  let node: Expression;
  try {
    node = acorn.parseExpressionAt(source, 0, options);
    const next = new Resumable(source, node.end, options).token();
    if (next.type.label !== 'eof') throw new ShellParseError('Enter one value; something follows it.', next.start, next.end);
  } catch (error) {
    if (error instanceof ShellParseError) throw error;
    if (error instanceof SyntaxError && typeof (error as { pos?: unknown }).pos === 'number') {
      const at = (error as unknown as { pos: number }).pos;
      throw new ShellParseError(acornMessage(error), at, Math.min(at + 1, source.length));
    }
    throw error;
  }
  if (!allowComments && comments.length > 0) throw new ShellParseError('Remove the comment.', comments[0].start, comments[0].end);
  return convert(node);
}

/** "line 2, column 5", or "column 5" in one-line text. */
export function where(source: string, offset: number): string {
  const { line, column } = position(lineStarts(source), offset);
  return source.includes('\n') ? `line ${line}, column ${column}` : `column ${column}`;
}

/** The text of a Filter, Sort or Projection box: one document in mongosh syntax; empty means `{}`. */
export function parseQueryText(source: string, label: string): { value?: BsonDocument; error?: string } {
  if (source.trim() === '') return { value: {} };
  try {
    const value = parseValue(source);
    if (!isDocument(value)) return { error: `${label}: enter a document, such as { status: "active" }.` };
    return { value };
  } catch (error) {
    if (error instanceof ShellParseError) return { error: `${label}: ${error.message} (${where(source, error.from)})` };
    throw error;
  }
}

/** One document for the document editor. */
export function parseDocumentText(source: string): { value?: BsonDocument; error?: string } {
  try {
    const value = parseValue(source);
    return isDocument(value) ? { value } : { error: 'Enter one document, such as { name: "Lamp" }.' };
  } catch (error) {
    if (error instanceof ShellParseError) return { error: `${error.message} (${where(source, error.from)})` };
    throw error;
  }
}

// Statements.

type Piece =
  | { kind: 'code'; from: number; to: number }
  | { kind: 'command'; statement: Statement }
  | { kind: 'error'; error: { message: string; from: number; to: number } };

/** A line that is a shell command, with an optional `;` and comment. Group 1 is the command. */
const COMMAND = /[ \t]*(use[ \t]+[^\s;]+|show[ \t]+[^\s;]+|it)[ \t]*;?[ \t]*(?:\/\/[^\n]*)?\r?(?=\n|$)/y;
const BLANK_LINE = /[ \t\r]*(?:\/\/[^\n]*)?(?:\n|$)/y;
const BLANK_REST = /[ \t\r]*(?:\/\/[^\n]*)?(?=\n|$)/y;

function matchAt(pattern: RegExp, source: string, at: number): RegExpExecArray | null {
  pattern.lastIndex = at;
  return pattern.exec(source);
}

function commandPiece(source: string, at: number): Piece {
  const match = matchAt(COMMAND, source, at)!;
  const written = match[1];
  const from = at + match[0].indexOf(written);
  const range = { from, to: from + written.length };
  const [word, ...rest] = written.split(/[ \t]+/);
  const argument = rest.join(' ');
  if (word === 'it') return { kind: 'command', statement: { kind: 'it', text: written, range } };
  if (word === 'use') return { kind: 'command', statement: { kind: 'use', db: argument, text: written, range } };
  if (argument === 'dbs' || argument === 'databases') return { kind: 'command', statement: { kind: 'showDbs', text: written, range } };
  if (argument === 'collections' || argument === 'tables') return { kind: 'command', statement: { kind: 'showCollections', text: written, range } };
  return { kind: 'error', error: { message: `show ${argument} is not supported. Supported: show dbs, show collections.`, ...range } };
}

/** Shell commands and blank lines from `at`, a line start; returns where code begins. */
function commands(source: string, at: number, pieces: Piece[]): number {
  while (at < source.length) {
    if (matchAt(COMMAND, source, at)) {
      pieces.push(commandPiece(source, at));
      const end = source.indexOf('\n', at);
      at = end === -1 ? source.length : end + 1;
    } else if (matchAt(BLANK_LINE, source, at)) {
      // Never empty here: an empty match happens only at the end of the text.
      at = BLANK_LINE.lastIndex;
    } else {
      break;
    }
  }
  return at;
}

type Kind = { label: string; binop?: number | null; isAssign?: boolean; keyword?: string };

const ENDS = new Set(['name', 'string', 'num', 'regexp', 'bigint', 'template', '`', ')', ']', '}', 'true', 'false', 'null', 'this', '++/--', 'privateId']);
const CONTINUES = new Set(['.', '?.', '(', '[', '`', ',', '?', ':', '=>', ')', ']', '}', 'template', '${']);

/** JavaScript's rule: a line break ends a statement unless the next token cannot start one. */
function breaksBetween(previous: Token, next: Token, source: string): boolean {
  if (!source.slice(previous.end, next.start).includes('\n')) return false;
  const after = next.type as Kind;
  return ENDS.has(previous.type.label) && !CONTINUES.has(after.label) && !after.binop && !after.isAssign;
}

/** Splits the console text into statements' source ranges and shell commands, in order. */
function split(source: string): Piece[] {
  const pieces: Piece[] = [];
  let at = commands(source, 0, pieces);
  while (at < source.length) {
    const tokens = new Resumable(source, at);
    const stack: string[] = [];
    const current: { first: Token | null; previous: Token | null } = { first: null, previous: null };
    const close = () => {
      if (current.first && current.previous) pieces.push({ kind: 'code', from: current.first.start, to: current.previous.end });
      current.first = null;
      current.previous = null;
    };
    let resume = source.length;
    try {
      for (;;) {
        const token = tokens.token();
        if (token.type.label === 'eof') {
          close();
          break;
        }
        if (stack.length === 0 && current.previous && breaksBetween(current.previous, token, source)) close();
        current.first ??= token;
        const label = token.type.label;
        if (label === '(' || label === '[' || label === '{' || label === '${') stack.push(label);
        else if (label === '`') {
          if (stack[stack.length - 1] === '`') stack.pop();
          else stack.push('`');
        } else if ((label === ')' || label === ']' || label === '}') && stack.length > 0) stack.pop();
        current.previous = token;
        if (stack.length > 0) continue;
        if (label === ';') {
          close();
          continue;
        }
        // At the end of a line outside any brackets, the next lines may be shell commands, which
        // are not JavaScript tokens (`use 2024-reports`): stop here and read them as commands.
        if (matchAt(BLANK_REST, source, token.end) && BLANK_REST.lastIndex < source.length) {
          let probe = BLANK_REST.lastIndex + 1;
          while (probe < source.length && !matchAt(COMMAND, source, probe) && matchAt(BLANK_LINE, source, probe)) probe = BLANK_LINE.lastIndex;
          if (probe < source.length && matchAt(COMMAND, source, probe)) {
            close();
            resume = probe;
            break;
          }
        }
      }
    } catch (error) {
      // A token acorn cannot read: this statement runs to the end of that line, and parsing it
      // reports the error. The next line starts afresh.
      const failedAt = typeof (error as { pos?: unknown }).pos === 'number' ? (error as { pos: number }).pos : at;
      const start = current.first?.start ?? failedAt;
      const lineEnd = source.indexOf('\n', failedAt);
      pieces.push({ kind: 'code', from: start, to: lineEnd === -1 ? source.length : lineEnd });
      resume = lineEnd === -1 ? source.length : lineEnd + 1;
    }
    at = commands(source, resume, pieces);
  }
  return pieces;
}

type Step =
  | { kind: 'member'; name: string; node: Node }
  | { kind: 'call'; args: (Expression | SpreadElement)[]; node: CallExpression };

/** `db.a.find(x).sort(y)` as its steps after the root, or a refusal. */
function steps(expression: Expression): { root: Node & { name: string }; steps: Step[] } {
  const out: Step[] = [];
  let node: Expression = expression;
  for (;;) {
    if (node.type === 'CallExpression') {
      if (node.optional) fail(PROGRAM, node);
      out.unshift({ kind: 'call', args: node.arguments, node });
      node = node.callee as Expression;
    } else if (node.type === 'MemberExpression') {
      if (node.optional) fail(PROGRAM, node);
      let name: string | null = null;
      if (!node.computed && node.property.type === 'Identifier') name = node.property.name;
      else if (node.computed) name = stringOf(node.property as Expression);
      if (name === null) fail('Write the collection or method name as a string, such as db["orders"].', node.property);
      out.unshift({ kind: 'member', name: name as string, node: node.property });
      node = node.object as Expression;
    } else if (node.type === 'Identifier') {
      return { root: node, steps: out };
    } else if (node.type === 'ChainExpression') {
      return fail(PROGRAM, node);
    } else {
      return fail(START, node);
    }
  }
}

function checkArguments(owner: string, method: string, methodSpec: MethodSpec, call: CallExpression): unknown[] {
  const args = call.arguments;
  const max = methodSpec.args.length;
  const min = methodSpec.required;
  if (args.length < min || args.length > max) {
    const plural = (n: number) => `${n} argument${n === 1 ? '' : 's'}`;
    const amount = max === 0 ? 'no arguments' : min === max ? plural(max) : min === 0 ? `at most ${plural(max)}` : `${min} to ${max} arguments`;
    fail(`${owner}${method} takes ${amount}: ${methodSpec.signature}.`, call);
  }
  return args.map((arg, index) => {
    if (arg.type === 'SpreadElement') return fail(SPREAD, arg);
    const value = convert(arg);
    const kinds = methodSpec.args[index];
    const kind: ArgKind = Array.isArray(value) ? 'array' : isDocument(value) ? 'document' : typeof value === 'string' ? 'string'
      : typeof value === 'boolean' ? 'boolean' : ['Int32', 'Double', 'Long'].includes(bsonType(value) ?? '') ? 'number' : 'any';
    if (!kinds.includes('any') && !kinds.includes(kind)) {
      const names = kinds.map(item => (item === 'document' ? 'a document' : item === 'array' ? 'an array' : `a ${item}`));
      fail(`Argument ${index + 1} of ${method} must be ${names.join(' or ')}: ${methodSpec.signature}.`, arg);
    }
    return value;
  });
}

const supported = (prefix: string, name: string, methods: Readonly<Record<string, MethodSpec>>, extra = '') =>
  `${prefix}${name} is not supported. ${lookup(MISTAKES, name) ?? `Supported: ${extra}${listOf(methods)}.`}`;

/** One expression statement as a console call. */
function callStatement(expression: Expression): Omit<Extract<Statement, { kind: 'call' }>, 'text' | 'range'> {
  const { root, steps: list } = steps(expression);
  if (root.name !== 'db') {
    const next = list[0];
    return fail(next?.kind === 'call' && (SHELL_TYPES as readonly string[]).includes(root.name) ? `A value alone does nothing. ${START}` : START, root);
  }
  let db: string | null = null;
  let collection: string | null = null;
  let index = 0;
  while (index < list.length) {
    const step = list[index];
    if (step.kind === 'call') return fail(START, step.node);
    const next = list[index + 1];
    if (next?.kind !== 'call') {
      collection = collection === null ? step.name : `${collection}.${step.name}`;
      index += 1;
      continue;
    }
    const owner = collection === null ? 'db.' : `db.${collection}.`;
    const navigation = collection === null ? lookup(NAVIGATION_METHODS, step.name) : undefined;
    if (navigation) {
      const [name] = checkArguments(owner, step.name, navigation, next.node) as string[];
      if (step.name === 'getSiblingDB') db = name;
      else collection = name;
      index += 2;
      continue;
    }
    const methods = collection === null ? DATABASE_METHODS : COLLECTION_METHODS;
    const methodSpec = lookup(methods, step.name);
    if (!methodSpec) {
      return fail(collection === null
        ? supported('db.', step.name, methods, `${listOf(NAVIGATION_METHODS)}, `)
        : supported(owner, step.name, methods), step.node);
    }
    const args = checkArguments(owner, step.name, methodSpec, next.node);
    const chain: ChainCall[] = [];
    index += 2;
    while (index < list.length) {
      const link = list[index];
      const linkCall = list[index + 1];
      if (link.kind !== 'member' || linkCall?.kind !== 'call') return fail(`Call a method here, such as .${step.name === 'find' ? 'sort' : 'find'}(…).`, link.node);
      if (step.name !== 'find') {
        return fail(`${link.name} cannot follow ${step.name}: only find takes ${listOf(FIND_CHAIN)}.`, link.node);
      }
      const chainSpec = lookup(FIND_CHAIN, link.name);
      if (!chainSpec) return fail(`${link.name} is not supported after find. ${lookup(MISTAKES, link.name) ?? `Supported: ${listOf(FIND_CHAIN)}.`}`, link.node);
      const chainArgs = checkArguments('', link.name, chainSpec, linkCall.node);
      if (link.name !== 'pretty') chain.push({ method: link.name, args: chainArgs });
      index += 2;
    }
    return { kind: 'call', db, collection, method: step.name, args, chain };
  }
  return fail(collection === null ? 'Call a method on db, such as db.orders.find().' : `Call a method on db.${collection}, such as db.${collection}.find().`, expression);
}

/** Lines a statement starts on at column 0: where to start again after a statement that does not parse. */
const RESTART = /^(?:db[ \t]*[.[]|use[ \t]|show[ \t]|it\b)/gm;

/** The console's statements, in order, and what could not be read. Statements with errors are left out. */
export function parseConsole(source: string): { statements: Statement[]; errors: ShellError[] } {
  const starts = lineStarts(source);
  const statements: Statement[] = [];
  const errors: ShellError[] = [];

  const code = (from: number, to: number, recover: boolean) => {
    let program: acorn.Program;
    try {
      program = acorn.parse(source.slice(from, to), OPTIONS);
    } catch (error) {
      // An unclosed bracket swallows every later line: start again at the lines that begin a
      // statement at column 0, so the statements after this one still parse.
      const restarts = recover ? [...source.slice(from, to).matchAll(RESTART)].map(match => from + match.index).filter(at => at > from) : [];
      if (restarts.length === 0) {
        errors.push(toShellError(error, from, starts, to));
        return;
      }
      [from, ...restarts].forEach((start, index) => {
        let end = index < restarts.length ? restarts[index] : to;
        // An unclosed statement's error then points at its own last line, not the next one.
        while (end > start && /\s/.test(source[end - 1])) end -= 1;
        const command = matchAt(COMMAND, source, start);
        if (command && start > from) {
          take(commandPiece(source, start));
          const lineEnd = start + command[0].length;
          if (end > lineEnd + 1) code(lineEnd + 1, end, false);
        } else {
          code(start, end, false);
        }
      });
      return;
    }
    for (const node of program.body) {
      if (node.type === 'EmptyStatement') continue;
      try {
        if (node.type !== 'ExpressionStatement') fail(PROGRAM, node);
        const call = callStatement((node as acorn.ExpressionStatement).expression);
        const range = { from: from + node.start, to: from + node.end };
        statements.push({ ...call, text: source.slice(range.from, range.to), range });
      } catch (error) {
        errors.push(toShellError(error, from, starts, to));
      }
    }
  };

  const take = (piece: Piece) => {
    if (piece.kind === 'command') statements.push(piece.statement);
    else if (piece.kind === 'error') errors.push({ ...piece.error, ...position(starts, piece.error.from) });
    else code(piece.from, piece.to, true);
  };

  split(source).forEach(take);
  return { statements, errors };
}

/** The statement the cursor is in or just after, for Run current statement. */
export function statementAt(statements: Statement[], offset: number): Statement | null {
  let best: Statement | null = null;
  for (const statement of statements) {
    if (statement.range.from <= offset) best = statement;
    if (statement.range.from <= offset && offset <= statement.range.to) return statement;
  }
  return best;
}

/** A statement as `mongo_run_statement` takes it: each argument packed as BSON `{ v: value }`. */
export type WireStatement =
  | { kind: 'showDbs' }
  | { kind: 'showCollections' }
  | { kind: 'it' }
  | { kind: 'use'; db: string }
  | { kind: 'call'; db: string | null; collection: string | null; method: string; args: string[]; chain: { method: string; args: string[] }[] };

const packArg = (value: unknown) => packDocument({ v: value } as BsonDocument);

export function toWire(statement: Statement): WireStatement {
  switch (statement.kind) {
    case 'showDbs':
    case 'showCollections':
    case 'it':
      return { kind: statement.kind };
    case 'use':
      return { kind: 'use', db: statement.db };
    case 'call':
      return {
        kind: 'call',
        db: statement.db,
        collection: statement.collection,
        method: statement.method,
        args: statement.args.map(packArg),
        chain: statement.chain.map(link => ({ method: link.method, args: link.args.map(packArg) })),
      };
  }
}
