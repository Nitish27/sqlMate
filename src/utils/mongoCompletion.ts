import * as acorn from 'acorn';
import { getFilteredCompletions, ATLAS, ON_PREM, wrapField } from '@mongodb-js/mongodb-constants';
import { COLLECTION_METHODS, DATABASE_METHODS, FIND_CHAIN, NAVIGATION_METHODS, type MethodSpec } from './mongoShell.ts';

// Completion for the MongoDB console, worked out from the text before the cursor alone, without
// running anything. Methods come from the parser's own lists, so nothing offered is refused.

/** What a `{` at key position holds, which decides the keys offered there. */
export type KeyRole =
  /** A filter's top level: field paths and the operators that stand alone. */
  | 'query'
  /** The value of a field in a filter: comparison and element operators. */
  | 'fieldQuery'
  /** An update's top level: `$set`, `$inc` … */
  | 'update'
  /** Field paths only: projections, sorts, index keys, new documents, `$set`'s body. */
  | 'fields'
  /** A pipeline's stage: `$match`, `$group` … */
  | 'stage'
  /** A field of `$group`: accumulators. */
  | 'accumulator';

export type CompletionContext =
  /** After `db.`, or `db.getSiblingDB("x").` (`db` is then "x"). */
  | { kind: 'db'; db: string | null }
  /** After `db.<collection>.` */
  | { kind: 'method'; db: string | null; collection: string }
  /** After `find(...).` or a step of its chain. */
  | { kind: 'chain' }
  /** At a key inside an object. `collection` is the statement's, for field paths. */
  | { kind: 'key'; role: KeyRole; db: string | null; collection: string | null }
  /** After `show `. */
  | { kind: 'show' };

export interface CompletionSpot {
  context: CompletionContext;
  /** What is typed of the word being completed. */
  prefix: string;
  /** Where that word starts, as an offset into the source. */
  from: number;
}

export interface CompletionItem {
  label: string;
  insertText: string;
  detail?: string;
  kind: 'collection' | 'method' | 'field' | 'operator' | 'stage' | 'keyword';
}

export interface CompletionData {
  /** The collections of the database the context names; empty while unknown. */
  collections: readonly string[];
  /** Field paths of the statement's collection, from the sampler. */
  fields: readonly string[][];
  /** Such as `8.0.4`; null offers everything the constants know. */
  serverVersion: string | null;
  atlas: boolean;
}

interface Segment {
  name: string;
  called: boolean;
  /** The first argument, when it is a string: `getSiblingDB("x")`. */
  text?: string;
}

interface Frame {
  open: '(' | '[' | '{';
  /** For `(`: the member expression called. */
  callee: Segment[];
  /** For `(` and `[`: which argument or item the cursor is in. */
  index: number;
  /** For `{`: the key read last, and whether a key comes next. */
  key: string | null;
  atKey: boolean;
  /** The key of the enclosing object this frame is the value of. */
  parentKey: string | null;
  /** The member expression being written inside this frame. */
  segments: Segment[];
  /** A `(` frame's first argument, when it is a lone string. */
  firstText?: string;
  firstOnly: boolean;
}

const frame = (open: Frame['open'], parentKey: string | null, callee: Segment[] = []): Frame =>
  ({ open, callee, index: 0, key: null, atKey: open === '{', parentKey, segments: [], firstOnly: true });

const IDENTIFIER = /^[A-Za-z_$][\w$]*$/;

/** A line the parser starts again at after a statement that does not close, as its `RESTART`. */
const RESTART = /^(?:db[ \t]*[.[]|use[ \t]|show[ \t]|it\b)/;

/** Where a statement starts: after a `;`, at a line that does not start with spaces or `.`, or at
 * a line starting with `db.`, `show`, `use` or `it` even when an earlier bracket is still open. */
function statementStart(source: string, offset: number): number {
  let start = 0;
  let depth = 0;
  let quote: string | null = null;
  for (let at = 0; at < offset; at += 1) {
    const char = source[at];
    if (quote) {
      if (char === '\\') {
        at += 1;
        continue;
      }
      if (char === quote) {
        quote = null;
        continue;
      }
      if (char !== '\n' || quote === '`') continue;
      // A string left open ends with its line; the line break is read below.
      quote = null;
    }
    if (char === '/' && source[at + 1] === '/') {
      while (at < offset && source[at] !== '\n') at += 1;
      at -= 1;
      continue;
    }
    if (char === '"' || char === "'" || char === '`') quote = char;
    else if ('([{'.includes(char)) depth += 1;
    else if (')]}'.includes(char)) depth = Math.max(0, depth - 1);
    else if (depth === 0 && char === ';') start = at + 1;
    else if (char === '\n' && at + 1 < offset && RESTART.test(source.slice(at + 1, offset))) {
      start = at + 1;
      depth = 0;
    } else if (depth === 0 && char === '\n' && at + 1 < offset && !/[\s.]/.test(source[at + 1])) start = at + 1;
  }
  return start;
}

/** The statement's tokens up to the cursor, or null when they cannot be read (inside a string). */
function tokensBefore(text: string): acorn.Token[] | null {
  const tokens: acorn.Token[] = [];
  try {
    for (const token of acorn.tokenizer(text, { ecmaVersion: 'latest', allowHashBang: false })) tokens.push(token);
  } catch {
    return null;
  }
  return tokens;
}

const label = (token: acorn.Token) => token.type.label;
/** A name's or string's text; acorn's types leave `value` out. */
const valueOf = (token: acorn.Token) => String((token as acorn.Token & { value?: unknown }).value ?? '');

interface Target {
  db: string | null;
  collection: string | null;
  /** The method called on the collection or on `db`: `find` in `db.items.find().sort()`. */
  method: string | null;
  /** The last call: `sort` there. */
  last: string | null;
}

/** What a member expression names: `db.getSiblingDB("x").items.find` → x, items, find. */
function target(segments: Segment[]): Target {
  const none: Target = { db: null, collection: null, method: null, last: null };
  if (segments[0]?.name !== 'db') return none;
  let { db, collection, method, last } = none;
  for (const segment of segments.slice(1)) {
    if (!segment.called) {
      if (method !== null) return none;
      collection = collection === null ? segment.name : `${collection}.${segment.name}`;
    } else if (method === null && collection === null && segment.name === 'getSiblingDB') {
      db = segment.text ?? null;
    } else if (method === null && collection === null && segment.name === 'getCollection') {
      collection = segment.text ?? null;
    } else {
      method ??= segment.name;
      last = segment.name;
    }
  }
  return { db, collection, method, last };
}

/** A `(` frame's callee, with the call it opens. */
const calling = (callee: Segment[]): Segment[] =>
  callee.length === 0 ? callee : [...callee.slice(0, -1), { ...callee[callee.length - 1], called: true }];

const FILTER_FIRST = new Set(['find', 'findOne', 'countDocuments', 'deleteOne', 'deleteMany', 'updateOne', 'updateMany', 'replaceOne',
  'findOneAndUpdate', 'findOneAndReplace', 'findOneAndDelete']);
const UPDATES = new Set(['updateOne', 'updateMany', 'findOneAndUpdate']);
const FIELD_CHAIN = new Set(['sort', 'project', 'projection', 'hint']);
const FIELD_STAGES = new Set(['$project', '$sort', '$addFields', '$set', '$unset', '$fill', '$densify']);
const QUERY_LISTS = new Set(['$and', '$or', '$nor']);

/** The role of the object at `stack[at]`, from what holds it. */
function roleOf(stack: Frame[], at: number): KeyRole | null {
  const self = stack[at];
  const parent = stack[at - 1];
  if (!parent || self.open !== '{') return null;
  if (parent.open === '(') {
    const { collection, method, last } = target(calling(parent.callee));
    if (collection === null || method === null) return null;
    // A step of find's chain.
    if (last !== method) return method === 'find' && FIELD_CHAIN.has(last ?? '') ? 'fields' : null;
    const index = parent.index;
    if (FILTER_FIRST.has(method) && index === 0) return 'query';
    if (method === 'distinct' && index === 1) return 'query';
    if ((method === 'find' || method === 'findOne') && index === 1) return 'fields';
    if (UPDATES.has(method) && index === 1) return 'update';
    if ((method === 'insertOne' && index === 0) || (method === 'replaceOne' && index === 1) || (method === 'findOneAndReplace' && index === 1)) return 'fields';
    if (method === 'createIndex' && index === 0) return 'fields';
    return null;
  }
  if (parent.open === '[') {
    const holder = stack[at - 2];
    if (holder?.open === '(') {
      const { collection, method, last } = target(calling(holder.callee));
      if (collection === null || last !== method) return null;
      if (method === 'aggregate' && holder.index === 0) return 'stage';
      if (UPDATES.has(method ?? '') && holder.index === 1) return 'stage';
      if ((method === 'insertMany' || method === 'createIndexes') && holder.index === 0) return 'fields';
      return null;
    }
    if (holder?.open === '{') {
      const holderRole = roleOf(stack, at - 2);
      if (holderRole === 'query' && QUERY_LISTS.has(parent.parentKey ?? '')) return 'query';
      if (parent.parentKey === 'pipeline' || stack.slice(0, at - 1).some(item => item.parentKey === '$facet')) {
        if (holderRole === null || holderRole === 'stage' || roleOf(stack, at - 3) === 'stage') return 'stage';
      }
    }
    return null;
  }
  const parentRole = roleOf(stack, at - 1);
  const key = self.parentKey ?? '';
  if (parentRole === 'stage') {
    if (key === '$match') return 'query';
    if (FIELD_STAGES.has(key)) return 'fields';
    return null;
  }
  if (parentRole === 'query' && !key.startsWith('$')) return 'fieldQuery';
  if (parentRole === 'update' && key.startsWith('$')) return 'fields';
  if (parentRole === null && parent.parentKey === '$group' && roleOf(stack, at - 2) === 'stage' && key !== '_id') return 'accumulator';
  return null;
}

/** What may be completed at `offset` in the console's text, or null where nothing is offered. */
export function completionContext(source: string, offset: number): CompletionSpot | null {
  const lineStart = source.lastIndexOf('\n', offset - 1) + 1;
  const line = source.slice(lineStart, offset);
  const show = /^show[ \t]+(\w*)$/.exec(line);
  if (show) return { context: { kind: 'show' }, prefix: show[1], from: offset - show[1].length };

  const start = statementStart(source, offset);
  const text = source.slice(start, offset);
  const tokens = tokensBefore(text);
  if (!tokens) return null;
  // The word under the cursor, if the text ends inside one.
  let prefix = '';
  let body = tokens;
  const last = tokens[tokens.length - 1];
  if (last && (label(last) === 'name' || label(last) === 'string') && last.end === text.length) {
    prefix = label(last) === 'name' ? valueOf(last) : '';
    if (label(last) === 'string') return null;
    body = tokens.slice(0, -1);
  }
  const from = offset - prefix.length;

  const stack: Frame[] = [frame('(', null)];
  const top = () => stack[stack.length - 1];
  let afterDot = false;
  for (let at = 0; at < body.length; at += 1) {
    const token = body[at];
    const kind = label(token);
    const current = top();
    afterDot = false;
    // `getSiblingDB("x")`: a call whose first argument is one string.
    if (current.open === '(' && current.index === 0 && kind !== ',' && kind !== ')') {
      if (kind === 'string' && current.firstOnly && current.firstText === undefined) current.firstText = valueOf(token);
      else current.firstOnly = false;
    }
    if (current.open === '{' && current.atKey && (kind === 'name' || kind === 'string')) {
      current.key = valueOf(token);
      continue;
    }
    switch (kind) {
      case 'name': {
        const previous = body[at - 1];
        const segment = { name: valueOf(token), called: false };
        current.segments = previous && label(previous) === '.' ? [...current.segments, segment] : [segment];
        break;
      }
      case '.':
        afterDot = true;
        break;
      case '(':
        stack.push(frame('(', null, current.segments));
        break;
      case '[':
        stack.push(frame('[', current.open === '{' ? current.key : null));
        break;
      case '{':
        stack.push(frame('{', current.open === '{' ? current.key : null));
        break;
      case ')': {
        if (current.open !== '(' || stack.length === 1) return null;
        stack.pop();
        const callee = calling(current.callee);
        const end = callee[callee.length - 1];
        if (end && current.firstOnly) callee[callee.length - 1] = { ...end, text: current.firstText };
        top().segments = callee;
        break;
      }
      case ']':
      case '}':
        if (stack.length === 1) return null;
        stack.pop();
        top().segments = [];
        break;
      case ',':
        if (current.open === '{') {
          current.atKey = true;
          current.key = null;
        } else {
          current.index += 1;
        }
        current.segments = [];
        break;
      case ':':
        if (current.open === '{') current.atKey = false;
        current.segments = [];
        break;
      default:
        current.segments = [];
    }
  }

  const current = top();
  if (afterDot) {
    const segments = current.segments;
    if (segments[0]?.name !== 'db') return null;
    const end = segments[segments.length - 1];
    if (segments.length === 1) return { context: { kind: 'db', db: null }, prefix, from };
    const { db, collection, method } = target(segments);
    if (end.called && end.name === 'getSiblingDB' && collection === null && method === null) return { context: { kind: 'db', db }, prefix, from };
    if (collection === null) return null;
    if (method === null) return { context: { kind: 'method', db, collection }, prefix, from };
    if (method === 'find' && end.called) return { context: { kind: 'chain' }, prefix, from };
    return null;
  }
  if (current.open === '{' && current.atKey && current.key === null) {
    const role = roleOf(stack, stack.length - 1);
    if (!role) return null;
    const call = [...stack].reverse().find(item => item.open === '(' && item.callee[0]?.name === 'db');
    const { db, collection } = call ? target(calling(call.callee)) : { db: null, collection: null };
    return { context: { kind: 'key', role, db, collection }, prefix, from };
  }
  return null;
}

const methodItems = (methods: Readonly<Record<string, MethodSpec>>): CompletionItem[] =>
  Object.entries(methods).map(([name, spec]) => ({ label: name, insertText: name, detail: `${spec.signature}: ${spec.summary}`, kind: 'method' }));

/** Operators that stand alone at a filter's top level; the rest belong to a field. */
const TOP_LEVEL = new Set(['$and', '$or', '$nor', '$expr', '$text', '$where', '$jsonSchema', '$comment']);

const UPDATE_OPERATORS = ['$set', '$unset', '$inc', '$mul', '$rename', '$min', '$max', '$currentDate', '$setOnInsert',
  '$push', '$addToSet', '$pull', '$pullAll', '$pop', '$bit'];

function constants(meta: string[], data: CompletionData) {
  const options = { serverVersion: data.serverVersion ?? '999.0.0', meta: meta as never, stage: { env: data.atlas ? [ATLAS] : [ON_PREM] } };
  const seen = new Set<string>();
  return getFilteredCompletions(options).filter(item => !seen.has(item.value) && seen.add(item.value));
}

const fieldItems = (data: CompletionData): CompletionItem[] =>
  data.fields.map(path => path.join('.')).filter((path, index, all) => path !== '' && all.indexOf(path) === index)
    .map(path => ({ label: path, insertText: wrapField(path), kind: 'field' }));

/** What to offer at a spot, matching what is typed of the word. */
export function completionItems(spot: CompletionSpot, data: CompletionData): CompletionItem[] {
  const { context } = spot;
  let items: CompletionItem[];
  switch (context.kind) {
    case 'show':
      items = ['dbs', 'collections'].map(name => ({ label: name, insertText: name, kind: 'keyword' }));
      break;
    case 'db':
      items = [
        ...data.collections.map(name => ({
          label: name,
          insertText: name.split('.').every(part => IDENTIFIER.test(part)) ? name : `getCollection(${JSON.stringify(name)})`,
          kind: 'collection' as const,
        })),
        ...methodItems(NAVIGATION_METHODS),
        ...methodItems(DATABASE_METHODS),
      ];
      break;
    case 'method':
      items = methodItems(COLLECTION_METHODS);
      break;
    case 'chain':
      items = methodItems(FIND_CHAIN);
      break;
    case 'key':
      switch (context.role) {
        case 'query':
          items = [...fieldItems(data), ...constants(['query'], data).filter(item => TOP_LEVEL.has(item.value))
            .map(item => ({ label: item.value, insertText: item.value, detail: item.description, kind: 'operator' as const }))];
          break;
        case 'fieldQuery':
          items = constants(['query'], data).filter(item => !TOP_LEVEL.has(item.value))
            .map(item => ({ label: item.value, insertText: item.value, detail: item.description, kind: 'operator' }));
          break;
        case 'update':
          items = UPDATE_OPERATORS.map(name => ({ label: name, insertText: name, kind: 'operator' }));
          break;
        case 'fields':
          items = fieldItems(data);
          break;
        case 'stage':
          items = constants(['stage'], data).map(item => ({ label: item.value, insertText: item.value, detail: item.description, kind: 'stage' }));
          break;
        case 'accumulator':
          items = constants(['accumulator', 'accumulator:*'], data)
            .map(item => ({ label: item.value, insertText: item.value, detail: item.description, kind: 'operator' }));
          break;
      }
      break;
  }
  const typed = spot.prefix.toLowerCase();
  return items.filter(item => item.label.toLowerCase().startsWith(typed));
}
