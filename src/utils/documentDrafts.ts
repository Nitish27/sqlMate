import { BSON, Decimal128, Double, EJSON, Int32, Long, ObjectId, UUID } from 'bson';
import type { Binary } from 'bson';
import { packDocument, shellText, typeTag, type BsonDocument, type TypeTag } from './bsonView.ts';
import type { SampleResult, ViewCell } from './documentTabs.ts';
import type { ApplyReport } from './mongoWrites.ts';

/** Field names, and positions in arrays. */
export type DraftPath = (string | number)[];

export type DraftChange =
  /** `original` null: the field is new. */
  | { op: 'set'; path: DraftPath; value: unknown; original: { value: unknown } | null }
  | { op: 'unset'; path: DraftPath; original: unknown }
  /** `path` names the field as loaded. */
  | { op: 'rename'; path: DraftPath; to: string; original: unknown };

/** Unsaved changes to one loaded document. `id` is the row's packed `{_id}`. */
export interface DocumentEdit {
  id: string;
  shardKey: string | null;
  original: BsonDocument;
  changes: DraftChange[];
}

export interface InsertDraft {
  key: number;
  doc: BsonDocument;
}

export interface DeleteDraft {
  id: string;
  shardKey: string | null;
}

export interface DocumentDrafts {
  /** By the document's packed `{_id}`, in the order first edited. */
  edits: ReadonlyMap<string, DocumentEdit>;
  inserts: readonly InsertDraft[];
  deletes: ReadonlyMap<string, DeleteDraft>;
}

/** A loaded document the user changes. */
export interface DraftTarget {
  id: string;
  shardKey: string | null;
  original: BsonDocument;
}

export const NO_DRAFTS: DocumentDrafts = Object.freeze({ edits: new Map(), inserts: [], deletes: new Map() });

export class DraftError extends Error {}

const bsonType = (value: unknown) => (value !== null && typeof value === 'object' ? (value as { _bsontype?: string })._bsontype : undefined);

/** The same BSON: type, value and field order. */
export function bsonEqual(a: unknown, b: unknown): boolean {
  const left = BSON.serialize({ v: a });
  const right = BSON.serialize({ v: b });
  return left.length === right.length && left.every((byte, index) => byte === right[index]);
}

/** A document or array the tree opens: not a DBRef, Code or other typed value. */
const isPlainObject = (value: unknown): value is BsonDocument =>
  value !== null && typeof value === 'object' && !Array.isArray(value) && !(value instanceof Date) && bsonType(value) === undefined;

export const pathLabel = (path: DraftPath) => path.map(String).join('.');

const startsWith = (path: DraftPath, prefix: DraftPath) => prefix.length <= path.length && prefix.every((part, index) => part === path[index]);
const samePath = (a: DraftPath, b: DraftPath) => a.length === b.length && startsWith(a, b);

export function getAt(doc: unknown, path: DraftPath): { found: boolean; value: unknown } {
  let value: unknown = doc;
  for (const part of path) {
    if (Array.isArray(value) && typeof part === 'number' && part < value.length) value = value[part];
    else if (isPlainObject(value) && typeof part === 'string' && Object.prototype.hasOwnProperty.call(value, part)) value = value[part];
    else return { found: false, value: undefined };
  }
  return { found: true, value };
}

/** A copy with the value at `path`; parents are copied, never changed. */
export function setAt<T>(doc: T, path: DraftPath, value: unknown): T {
  if (path.length === 0) return value as T;
  const [part, ...rest] = path;
  if (Array.isArray(doc)) {
    const copy = doc.slice();
    copy[part as number] = setAt(copy[part as number], rest, value);
    return copy as T;
  }
  const source = (isPlainObject(doc) ? doc : {}) as BsonDocument;
  return { ...source, [part]: setAt(source[part as string], rest, value) } as T;
}

export function unsetAt<T>(doc: T, path: DraftPath): T {
  const [part, ...rest] = path;
  if (rest.length > 0) {
    const inner = getAt(doc, [part]);
    return inner.found ? setAt(doc, [part], unsetAt(inner.value, rest)) : doc;
  }
  if (Array.isArray(doc)) return doc.filter((_, index) => index !== part) as T;
  if (!isPlainObject(doc)) return doc;
  const { [part as string]: _removed, ...kept } = doc;
  return kept as T;
}

/** A copy with the field renamed where it stands. */
function renameAt<T>(doc: T, path: DraftPath, to: string): T {
  const parentPath = path.slice(0, -1);
  const name = path[path.length - 1] as string;
  const parent = getAt(doc, parentPath).value;
  if (!isPlainObject(parent)) return doc;
  const renamed = Object.fromEntries(Object.entries(parent).map(([key, value]) => [key === name ? to : key, value]));
  return parentPath.length === 0 ? (renamed as T) : setAt(doc, parentPath, renamed);
}

/** The document as it will be once the changes are saved. */
export function applyChanges(original: BsonDocument, changes: readonly DraftChange[]): BsonDocument {
  let doc = original;
  for (const change of changes) {
    if (change.op === 'set') doc = setAt(doc, change.path, change.value);
    else if (change.op === 'unset') doc = unsetAt(doc, change.path);
    else doc = renameAt(doc, change.path, change.to);
  }
  return doc;
}

export const currentDocument = (edit: DocumentEdit | undefined, original: BsonDocument) => (edit ? applyChanges(edit.original, edit.changes) : original);

/** Top-level fields the changes touch, by their name now. */
export function changedFields(edit: DocumentEdit | undefined): Set<string> {
  const names = new Set<string>();
  for (const change of edit?.changes ?? []) names.add(change.op === 'rename' && change.path.length === 1 ? change.to : String(change.path[0]));
  return names;
}

/** Every path with a change of its own, by its path now. */
export function changedPaths(edit: DocumentEdit | undefined): DraftPath[] {
  return (edit?.changes ?? []).map(change => (change.op === 'rename' ? [...change.path.slice(0, -1), change.to] : change.path));
}

/**
 * js-bson writes some values back differently from how the server sent them: a DBRef whose
 * collection holds a dot is split into db and collection, and an undefined value becomes null.
 * A change holding one would save, or guard on, other bytes than the user sees.
 */
export function writesExactly(value: unknown): boolean {
  if (value === undefined || bsonType(value) === 'DBRef') return false;
  if (Array.isArray(value)) return value.every(writesExactly);
  return !isPlainObject(value) || Object.values(value).every(writesExactly);
}

export const INEXACT = 'Values holding a DBRef or an undefined value cannot be edited here.';

function checkExact(changes: readonly DraftChange[]) {
  for (const change of changes) {
    const values = change.op !== 'set' ? [change.original] : change.original ? [change.value, change.original.value] : [change.value];
    if (!values.every(writesExactly)) throw new DraftError(INEXACT);
  }
}

function withEdit(drafts: DocumentDrafts, target: DraftTarget, change: (changes: DraftChange[], edit: DocumentEdit) => DraftChange[]): DocumentDrafts {
  const edit = drafts.edits.get(target.id) ?? { ...target, changes: [] };
  const changes = change(edit.changes.slice(), edit);
  checkExact(changes);
  const edits = new Map(drafts.edits);
  if (changes.length === 0) edits.delete(target.id);
  else edits.set(target.id, { ...edit, changes });
  return { ...drafts, edits };
}

/** A rename waiting to be saved holds its old and new name: nothing else may change under either. */
function checkRenames(changes: readonly DraftChange[], path: DraftPath) {
  for (const change of changes) {
    if (change.op !== 'rename') continue;
    const renamed = [...change.path.slice(0, -1), change.to];
    if (startsWith(path, change.path) || startsWith(path, renamed)) {
      throw new DraftError(`Save the rename of ${pathLabel(change.path)} first.`);
    }
  }
}

/** A change to `path` that replaces a whole object or array above it is kept inside that value. */
function underSet(changes: DraftChange[], path: DraftPath) {
  return changes.findIndex(change => change.op === 'set' && change.path.length < path.length && startsWith(path, change.path));
}

function setIn(changes: DraftChange[], edit: DocumentEdit, path: DraftPath, value: unknown): DraftChange[] {
  checkRenames(changes, path);
  const above = underSet(changes, path);
  if (above >= 0) {
    const outer = changes[above] as Extract<DraftChange, { op: 'set' }>;
    const next = setAt(outer.value, path.slice(outer.path.length), value);
    if (outer.original && bsonEqual(outer.original.value, next)) changes.splice(above, 1);
    else changes[above] = { ...outer, value: next };
    return changes;
  }
  const kept = changes.filter(change => !(change.path.length > path.length && startsWith(change.path, path)));
  const at = kept.findIndex(change => samePath(change.path, path));
  const existing = kept[at];
  const loaded = getAt(edit.original, path);
  const original = existing?.op === 'set' ? existing.original : existing?.op === 'unset' ? { value: existing.original } : loaded.found ? { value: loaded.value } : null;
  if (at >= 0) kept.splice(at, 1);
  if (original && bsonEqual(original.value, value)) return kept;
  const change: DraftChange = { op: 'set', path, value, original };
  if (at >= 0) kept.splice(at, 0, change);
  else kept.push(change);
  return kept;
}

/** A field's new value. Setting it back to what was loaded drops the change. */
export function setValue(drafts: DocumentDrafts, target: DraftTarget, path: DraftPath, value: unknown): DocumentDrafts {
  if (path.length === 0 || typeof path[0] !== 'string') throw new DraftError('Choose a field.');
  if (path[0] === '_id') throw new DraftError('_id cannot be changed.');
  return withEdit(drafts, target, (changes, edit) => setIn(changes, edit, path, value));
}

/** A new type is a new value: the cell's menu converts it, and the review shows the new type. */
export const changeType = setValue;

export function removeField(drafts: DocumentDrafts, target: DraftTarget, path: DraftPath): DocumentDrafts {
  if (path[0] === '_id') throw new DraftError('_id cannot be changed.');
  const last = path[path.length - 1];
  if (typeof last === 'number') {
    // An item leaves its array: the whole array is set, since positions after it move.
    const arrayPath = path.slice(0, -1);
    const edit = drafts.edits.get(target.id);
    const array = getAt(currentDocument(edit, target.original), arrayPath).value;
    if (!Array.isArray(array)) throw new DraftError(`${pathLabel(arrayPath)} is not an array.`);
    return setValue(drafts, target, arrayPath, array.filter((_, index) => index !== last));
  }
  return withEdit(drafts, target, (changes, edit) => {
    checkRenames(changes, path);
    const above = underSet(changes, path);
    if (above >= 0) {
      const outer = changes[above] as Extract<DraftChange, { op: 'set' }>;
      changes[above] = { ...outer, value: unsetAt(outer.value, path.slice(outer.path.length)) };
      return changes;
    }
    const kept = changes.filter(change => !(change.path.length > path.length && startsWith(change.path, path)));
    const at = kept.findIndex(change => samePath(change.path, path));
    const existing = kept[at];
    if (existing?.op === 'unset') return kept;
    if (existing?.op === 'set') {
      kept.splice(at, 1);
      if (existing.original) kept.splice(at, 0, { op: 'unset', path, original: existing.original.value });
      return kept;
    }
    const loaded = getAt(edit.original, path);
    if (!loaded.found) throw new DraftError(`There is no field ${pathLabel(path)}.`);
    kept.push({ op: 'unset', path, original: loaded.value });
    return kept;
  });
}

/** A new field in an object, or a new item at the end of an array (which sets the whole array). */
export function addField(drafts: DocumentDrafts, target: DraftTarget, parentPath: DraftPath, name: string, value: unknown): DocumentDrafts {
  const edit = drafts.edits.get(target.id);
  const parent = getAt(currentDocument(edit, target.original), parentPath).value;
  if (Array.isArray(parent)) return setValue(drafts, target, parentPath, [...parent, value]);
  if (!isPlainObject(parent)) throw new DraftError(`${pathLabel(parentPath)} holds no fields.`);
  if (name === '') throw new DraftError('Enter a field name.');
  if (Object.prototype.hasOwnProperty.call(parent, name)) throw new DraftError(`There is already a field named ${JSON.stringify(name)}.`);
  return setValue(drafts, target, [...parentPath, name], value);
}

export function renameField(drafts: DocumentDrafts, target: DraftTarget, path: DraftPath, to: string): DocumentDrafts {
  const name = path[path.length - 1];
  if (typeof name !== 'string' || path.some(part => typeof part === 'number')) throw new DraftError('Fields inside arrays cannot be renamed. Edit the array instead.');
  if (path[0] === '_id' || (path.length === 1 && to === '_id')) throw new DraftError('_id cannot be changed.');
  if (to === '') throw new DraftError('Enter the new field name.');
  if (to.includes('.') || to.startsWith('$')) throw new DraftError('A new field name cannot hold . or start with $.');
  return withEdit(drafts, target, (changes, edit) => {
    const parentPath = path.slice(0, -1);
    const renaming = changes.findIndex(change => change.op === 'rename' && samePath([...change.path.slice(0, -1), change.to], path));
    if (renaming >= 0) {
      // Renamed again: the change names the field as loaded.
      const change = changes[renaming] as Extract<DraftChange, { op: 'rename' }>;
      if (change.path[change.path.length - 1] === to) changes.splice(renaming, 1);
      else changes[renaming] = { ...change, to };
      return changes;
    }
    if (to === name) return changes;
    const parent = getAt(applyChanges(edit.original, changes), parentPath).value;
    if (isPlainObject(parent) && Object.prototype.hasOwnProperty.call(parent, to)) throw new DraftError(`There is already a field named ${JSON.stringify(to)}.`);
    checkRenames(changes, path);
    const at = changes.findIndex(change => samePath(change.path, path));
    const existing = changes[at];
    if (existing?.op === 'set' && !existing.original) {
      changes[at] = { ...existing, path: [...parentPath, to] };
      return changes;
    }
    if (existing || changes.some(change => startsWith(change.path, path)) || underSet(changes, path) >= 0) {
      throw new DraftError(`Save the changes to ${pathLabel(path)} before renaming it.`);
    }
    const loaded = getAt(edit.original, path);
    if (!loaded.found) throw new DraftError(`There is no field ${pathLabel(path)}.`);
    changes.push({ op: 'rename', path, to, original: loaded.value });
    return changes;
  });
}

let insertKeys = 0;

export function insertDocument(drafts: DocumentDrafts, doc: BsonDocument): DocumentDrafts {
  if (!writesExactly(doc)) throw new DraftError(INEXACT);
  return { ...drafts, inserts: [...drafts.inserts, { key: ++insertKeys, doc }] };
}

export function updateInsert(drafts: DocumentDrafts, key: number, doc: BsonDocument | null): DocumentDrafts {
  if (doc !== null && !writesExactly(doc)) throw new DraftError(INEXACT);
  const inserts = doc === null
    ? drafts.inserts.filter(insert => insert.key !== key)
    : drafts.inserts.map(insert => (insert.key === key ? { key, doc } : insert));
  return { ...drafts, inserts };
}

/** A copy to insert: the document without `_id`. */
export function cloneDocument(doc: BsonDocument): BsonDocument {
  const { _id: _dropped, ...rest } = doc;
  return rest;
}

/** Marked to be deleted on Save; unsaved edits to them are dropped. */
export function deleteDocuments(drafts: DocumentDrafts, targets: readonly DeleteDraft[]): DocumentDrafts {
  const edits = new Map(drafts.edits);
  const deletes = new Map(drafts.deletes);
  for (const target of targets) {
    edits.delete(target.id);
    deletes.set(target.id, target);
  }
  return { ...drafts, edits, deletes };
}

export function keepDocument(drafts: DocumentDrafts, id: string): DocumentDrafts {
  const deletes = new Map(drafts.deletes);
  deletes.delete(id);
  return { ...drafts, deletes };
}

/** A document's changes replaced, as a whole-document edit produces them. */
export function replaceChanges(drafts: DocumentDrafts, target: DraftTarget, changes: DraftChange[]): DocumentDrafts {
  return withEdit(drafts, target, () => changes);
}

/** Drops the edits of these documents, as after a save or a reload. */
export function forgetEdits(drafts: DocumentDrafts, ids: Iterable<string>): DocumentDrafts {
  const edits = new Map(drafts.edits);
  for (const id of ids) edits.delete(id);
  return { ...drafts, edits };
}

export function draftCount(drafts: DocumentDrafts): number {
  let count = drafts.inserts.length + drafts.deletes.size;
  for (const edit of drafts.edits.values()) count += edit.changes.length;
  return count;
}

/**
 * The field changes that turn `original` into `edited`. An array whose length changed is set
 * whole; one of the same length is compared item by item. Field order is kept as on the server.
 */
export function jsonEditToChanges(original: BsonDocument, edited: BsonDocument): { changes: DraftChange[]; notes: string[] } {
  if (!bsonEqual(original._id, edited._id)) throw new DraftError('_id cannot be changed.');
  const changes: DraftChange[] = [];
  const compare = (path: DraftPath, before: unknown, after: unknown) => {
    if (bsonEqual(before, after)) return;
    if (isPlainObject(before) && isPlainObject(after)) {
      for (const key of Object.keys(before)) {
        if (!Object.prototype.hasOwnProperty.call(after, key)) changes.push({ op: 'unset', path: [...path, key], original: before[key] });
        else compare([...path, key], before[key], after[key]);
      }
      for (const key of Object.keys(after)) {
        if (!Object.prototype.hasOwnProperty.call(before, key)) changes.push({ op: 'set', path: [...path, key], value: after[key], original: null });
      }
      return;
    }
    if (Array.isArray(before) && Array.isArray(after) && before.length === after.length && path.length > 0) {
      before.forEach((item, index) => compare([...path, index], item, after[index]));
      return;
    }
    changes.push({ op: 'set', path, value: after, original: { value: before } });
  };
  compare([], original, edited);
  const notes = changes.length === 0 && !bsonEqual(original, edited) ? ['Field order is kept as on the server.'] : [];
  return { changes, notes };
}

const packValue = (value: unknown) => packDocument({ v: value });

/** What `mongo_plan_changes` and `mongo_apply_changes` take. */
export interface DocChangeSet {
  db: string;
  collection: string;
  edits: { id: string; shardKey?: string; changes: Record<string, unknown>[] }[];
  inserts: string[];
  deletes: { id: string; shardKey?: string }[];
  overwrite: boolean;
  attempt: boolean;
}

export function toChangeSet(
  drafts: DocumentDrafts,
  db: string,
  collection: string,
  { overwrite = false, attempt = false, only }: { overwrite?: boolean; attempt?: boolean; only?: ReadonlySet<string> } = {},
): DocChangeSet {
  const edits = [...drafts.edits.values()].filter(edit => !only || only.has(edit.id)).map(edit => ({
    id: edit.id,
    ...(edit.shardKey ? { shardKey: edit.shardKey } : {}),
    changes: edit.changes.map(change => {
      if (change.op === 'set') {
        return { op: 'set', path: change.path, value: packValue(change.value), ...(change.original ? { original: packValue(change.original.value) } : {}) };
      }
      if (change.op === 'unset') return { op: 'unset', path: change.path, original: packValue(change.original) };
      return { op: 'rename', path: change.path, to: change.to, original: packValue(change.original) };
    }),
  }));
  const inserts = only ? [] : drafts.inserts.map(insert => packDocument(insert.doc));
  const deletes = only ? [] : [...drafts.deletes.values()].map(remove => ({ id: remove.id, ...(remove.shardKey ? { shardKey: remove.shardKey } : {}) }));
  return { db, collection, edits, inserts, deletes, overwrite, attempt };
}

/** A sharded collection finds each document by its shard key too: `{field: value}` packed. */
export function shardKeyOf(doc: BsonDocument, fields: readonly string[] | null): string | null {
  if (!fields) return null;
  return packDocument(Object.fromEntries(fields.map(field => [field, getAt(doc, field.split('.')).value ?? null])));
}

// Typed values, as the cell and field editors take them.

export const EDITABLE_TYPES: readonly TypeTag[] = ['String', 'Int32', 'Int64', 'Double', 'Decimal128', 'Boolean', 'Date', 'ObjectId', 'UUID', 'Null'];
/** Types a new field may start as; objects and arrays are filled in the tree. */
export const NEW_FIELD_TYPES: readonly TypeTag[] = [...EDITABLE_TYPES, 'Object', 'Array'];

export const isEditable = (value: unknown) => EDITABLE_TYPES.includes(typeTag(value));

/** Why a value cannot be typed into a cell, or null. */
export function notEditableReason(value: unknown): string | null {
  const type = typeTag(value);
  if (EDITABLE_TYPES.includes(type)) return null;
  if (type === 'Object' || type === 'Array') return 'Edit objects and arrays in the tree or JSON view.';
  return `${type} values cannot be edited here.`;
}

const INT32 = /^[-+]?\d+$/;
const NUMBER = /^[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?$/;
const HEX_ID = /^[0-9a-fA-F]{24}$/;
const UUID_TEXT = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;
const ISO = /^(?:\d{4}|[+-]\d{6})-\d{2}-\d{2}(?:T\d{2}:\d{2}(?::\d{2}(?:\.\d{1,3})?)?(?:Z|[+-]\d{2}:\d{2}))?$/;
const INT64_MIN = -(2n ** 63n);
const INT64_MAX = 2n ** 63n - 1n;

/** The text a cell editor starts with. */
export function editText(value: unknown): string {
  switch (typeTag(value)) {
    case 'String': return value as string;
    case 'Int32': case 'Double': {
      const number = (value as Int32 | Double).value ?? (value as number);
      return Object.is(number, -0) ? '-0' : String(number);
    }
    case 'Int64': return (value as Long).toString();
    case 'Decimal128': return (value as Decimal128).toString();
    case 'Boolean': return String(value);
    case 'Date': return Number.isNaN((value as Date).getTime()) ? '' : (value as Date).toISOString();
    case 'ObjectId': return (value as ObjectId).toHexString();
    case 'UUID': return (value as Binary).toUUID().toHexString(true);
    default: return '';
  }
}

/** The value a cell editor's text stands for, in the given type. */
export function parseEdit(text: string, type: TypeTag): { value: unknown } | { error: string } {
  const trimmed = text.trim();
  switch (type) {
    case 'String': return { value: text };
    case 'Null': return { value: null };
    case 'Boolean':
      return trimmed === 'true' ? { value: true } : trimmed === 'false' ? { value: false } : { error: 'Enter true or false.' };
    case 'Int32': {
      const number = INT32.test(trimmed) ? Number(trimmed) : NaN;
      return Number.isInteger(number) && number >= -2_147_483_648 && number <= 2_147_483_647
        ? { value: new Int32(number) } : { error: 'Enter a whole number from -2147483648 to 2147483647.' };
    }
    case 'Int64': {
      const big = INT32.test(trimmed) ? BigInt(trimmed) : null;
      return big !== null && big >= INT64_MIN && big <= INT64_MAX
        ? { value: Long.fromBigInt(big) } : { error: 'Enter a whole number from -9223372036854775808 to 9223372036854775807.' };
    }
    case 'Double': {
      if (['NaN', 'Infinity', '-Infinity'].includes(trimmed)) return { value: new Double(Number(trimmed)) };
      return NUMBER.test(trimmed) ? { value: new Double(Number(trimmed)) } : { error: 'Enter a number.' };
    }
    case 'Decimal128':
      try {
        return { value: Decimal128.fromString(trimmed) };
      } catch {
        return { error: 'Enter a decimal number such as 12.50.' };
      }
    case 'Date': {
      const date = ISO.test(trimmed) ? new Date(trimmed.length === 10 ? `${trimmed}T00:00:00.000Z` : trimmed) : null;
      return date && !Number.isNaN(date.getTime()) ? { value: date } : { error: 'Enter a date in UTC, such as 2024-05-01T12:00:00.000Z.' };
    }
    case 'ObjectId':
      return HEX_ID.test(trimmed) ? { value: ObjectId.createFromHexString(trimmed) } : { error: 'Enter 24 hexadecimal characters.' };
    case 'UUID':
      return UUID_TEXT.test(trimmed) ? { value: new UUID(trimmed) } : { error: 'Enter a UUID such as 0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b.' };
    default:
      return { error: `${type} values cannot be edited here.` };
  }
}

export function defaultValue(type: TypeTag | string): unknown {
  switch (type) {
    case 'String': return '';
    case 'Int32': return new Int32(0);
    case 'Int64': return Long.fromInt(0);
    case 'Double': return new Double(0);
    case 'Decimal128': return Decimal128.fromString('0');
    case 'Boolean': return false;
    case 'Date': return new Date();
    case 'ObjectId': return new ObjectId();
    case 'UUID': return new UUID();
    case 'Object': return {};
    case 'Array': return [];
    default: return null;
  }
}

/** The value in another type: its text when that reads as the new type, else the type's default. */
export function convertValue(value: unknown, type: TypeTag): unknown {
  if (type === 'Object' || type === 'Array') return defaultValue(type);
  const parsed = parseEdit(editText(value), type);
  return 'value' in parsed ? parsed.value : defaultValue(type);
}

/** A new document's fields: the sampled top-level fields, each with a default of its sampled type. */
export function documentTemplate(sample: SampleResult | undefined): BsonDocument {
  const doc: BsonDocument = {};
  for (const field of sample?.fields ?? []) {
    if (field.path.length !== 1 || field.path[0] === '_id' || Object.keys(doc).length >= 50) continue;
    const type = field.types.length === 1 ? field.types[0][0] : 'Null';
    doc[field.path[0]] = defaultValue(type);
  }
  return doc;
}

// Whole documents as text, until the console's shell parser exists (Task 7.1).

const YEAR_MS = { min: Date.UTC(1970, 0, 1), max: Date.UTC(10000, 0, 1) };

/** Canonical Extended JSON, with plain numbers and dates where reading them back gives the same type. */
function readable(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(readable);
  if (value === null || typeof value !== 'object') return value;
  const entries = Object.entries(value as Record<string, unknown>);
  if (entries.length === 1) {
    const [[key, inner]] = entries;
    if (key === '$numberInt') return Number(inner);
    // A Double that holds a whole number stays marked: a bare `2` reads back as Int32.
    if (key === '$numberDouble' && Number.isFinite(Number(inner)) && !Number.isInteger(Number(inner))) return Number(inner);
    const millis = Number((inner as { $numberLong?: string } | null)?.$numberLong);
    if (key === '$date' && millis >= YEAR_MS.min && millis < YEAR_MS.max) return { $date: new Date(millis).toISOString() };
  }
  return Object.fromEntries(entries.map(([key, item]) => [key, readable(item)]));
}

/** A document as the JSON editor shows it; `parseEditable` reads it back to the same BSON. */
export function editableText(doc: BsonDocument): string {
  return JSON.stringify(readable(EJSON.serialize(doc, { relaxed: false })), null, 2);
}

export function parseEditable(text: string): { value?: BsonDocument; error?: string } {
  let value: unknown;
  try {
    value = EJSON.parse(text, { relaxed: false });
  } catch (error) {
    return { error: error instanceof Error ? error.message : String(error) };
  }
  if (!isPlainObject(value)) return { error: 'Enter one document, such as { "name": "Lamp" }.' };
  return { value };
}

// Unsaved changes per tab, so closing the tab can ask about them.

const draftsByTab = new Map<string, DocumentDrafts>();

export const getDocumentDrafts = (tabId: string) => draftsByTab.get(tabId) ?? NO_DRAFTS;

export function setDocumentDrafts(tabId: string, drafts: DocumentDrafts | null) {
  if (drafts && draftCount(drafts) > 0) draftsByTab.set(tabId, drafts);
  else draftsByTab.delete(tabId);
}

export const documentDraftCount = (tabId: string) => draftCount(getDocumentDrafts(tabId));

/** Tabs with unsaved document changes. */
export const documentDraftTabs = () => [...draftsByTab.keys()];

// What the views show of unsaved values.

const CELL_TEXT = 200;
const cut = (text: string) => (Array.from(text).length > CELL_TEXT ? `${Array.from(text).slice(0, CELL_TEXT).join('')}…` : text);

/** A grid cell for a value changed here, as the backend's `view_row` would show it. */
export function viewCell(name: string, value: unknown): ViewCell {
  const kind = typeTag(value);
  const children = Array.isArray(value) ? value.length : kind === 'Object' && isPlainObject(value) ? Object.keys(value).length : null;
  const text = kind === 'String' ? cut(value as string)
    : kind === 'Object' || kind === 'Array' ? ''
    : kind === 'Binary' || kind === 'Encrypted' ? `${(value as Binary).position} bytes`
    : kind === 'Null' ? 'null'
    : EDITABLE_TYPES.includes(kind) ? editText(value) || 'Invalid Date'
    : cut(shellText(value));
  return { name, kind, text, children };
}

/** A tree path, whose array positions are text, as the drafts take it. */
export function draftPath(doc: unknown, path: readonly string[]): DraftPath {
  const parts: DraftPath = [];
  let value = doc;
  for (const part of path) {
    const index = Array.isArray(value) ? Number(part) : NaN;
    parts.push(Number.isInteger(index) ? index : part);
    value = getAt(value, [parts[parts.length - 1]]).value;
  }
  return parts;
}

const special = (name: string | number) => typeof name === 'string' && (name.includes('.') || name.startsWith('$'));

/** Why the field at `path` cannot be changed here, or null. */
export function pathReason(path: DraftPath): string | null {
  if (path[0] === '_id') return '_id cannot be changed.';
  if (path.length > 1 && path.some(special)) return 'Field names with . or $ can only be edited at the top level of a document.';
  return null;
}

// After a Save.

/** A document a Save did not change, because it changed on the server since it was loaded. */
export interface DocumentConflict {
  /** The document's packed `{_id}`. */
  id: string;
  message: string | null;
}

const countOf = (count: number, one: string) => `${count.toLocaleString('en-US')} ${count === 1 ? one : `${one}s`}`;

/** What one Save left: the drafts still unsaved, and what to tell the user. */
export function afterSave(drafts: DocumentDrafts, sent: DocChangeSet, report: ApplyReport) {
  const done: string[] = [];
  const conflicts: DocumentConflict[] = [];
  const problems: string[] = [];
  let applied = 0;
  for (const result of report.edits) {
    const id = sent.edits[result.index]?.id ?? result.id;
    if (result.status === 'applied') {
      done.push(id);
      applied += 1;
    } else if (result.status === 'deleted') {
      done.push(id);
      problems.push(result.message ?? 'A document was deleted after you loaded it.');
    } else if (result.status === 'conflict') {
      conflicts.push({ id, message: result.message });
    } else {
      problems.push(result.message ?? 'A change could not be saved.');
    }
  }
  let next = forgetEdits(drafts, done);
  const insertsShort = report.inserted.length < sent.inserts.length;
  // Inserts are ordered: those before the one that failed were inserted.
  next = { ...next, inserts: next.inserts.slice(report.inserted.length) };
  const deletesFailed = report.failures.length > (insertsShort ? 1 : 0);
  if (sent.deletes.length > 0 && !deletesFailed) next = { ...next, deletes: new Map() };
  problems.push(...report.failures);
  const parts = [
    applied > 0 && `updated ${countOf(applied, 'document')}`,
    report.inserted.length > 0 && `inserted ${countOf(report.inserted.length, 'document')}`,
    report.deleted > 0 && `deleted ${countOf(report.deleted, 'document')}`,
  ].filter(Boolean) as string[];
  const summary = parts.length > 0 ? `${parts.join(', ').replace(/^./, letter => letter.toUpperCase())}.` : null;
  return { next, conflicts, problems, summary };
}

