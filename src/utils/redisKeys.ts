/** Bytes from Redis, as the backend sends them: text when valid UTF-8, otherwise base64. */
export type Bytes = { text: string } | { base64: string };

export interface KeyspaceDb {
  index: number;
  keys: number;
  expires: number;
}

export interface Keyspace {
  databases: KeyspaceDb[];
  server_version: string;
  /** Older than 6.0. */
  old_server: boolean;
}

const bytesOf = (value: Bytes): Uint8Array =>
  'text' in value ? new TextEncoder().encode(value.text) : Uint8Array.from(atob(value.base64), character => character.charCodeAt(0));

const hex = (byte: number) => `\\x${byte.toString(16).padStart(2, '0')}`;

/** C0 and C1 control characters, as Rust's `char::is_control`. */
const isControl = (codePoint: number) => codePoint <= 0x1f || (codePoint >= 0x7f && codePoint <= 0x9f);

/** The code point that starts at `start` and its length in bytes, or null where the bytes are not UTF-8. */
function decodeAt(bytes: Uint8Array, start: number): [number, number] | null {
  const first = bytes[start];
  if (first < 0x80) return [first, 1];
  const [length, min, initial] = first >= 0xf0 && first <= 0xf4 ? [4, 0x10000, first & 0x07]
    : first >= 0xe0 && first <= 0xef ? [3, 0x800, first & 0x0f]
    : first >= 0xc2 && first <= 0xdf ? [2, 0x80, first & 0x1f]
    : [0, 0, 0];
  if (!length || start + length > bytes.length) return null;
  let codePoint = initial;
  for (let offset = 1; offset < length; offset++) {
    const next = bytes[start + offset];
    if ((next & 0xc0) !== 0x80) return null;
    codePoint = (codePoint << 6) | (next & 0x3f);
  }
  if (codePoint < min || codePoint > 0x10ffff || (codePoint >= 0xd800 && codePoint <= 0xdfff)) return null;
  return [codePoint, length];
}

/** The way `redis-cli` prints it, and the backend's `Bytes::display`: printable characters as they are, other bytes as `\xHH`. */
export const bytesDisplay = (value: Bytes): string => escapeBytes(value, () => false);

const LINE_BREAKS_AND_TABS = new Set([0x09, 0x0a, 0x0d]);

/** A value to read rather than a name to tell apart: like `bytesDisplay`, but line breaks and tabs stay as they are. */
export const valueText = (value: Bytes): string => escapeBytes(value, codePoint => LINE_BREAKS_AND_TABS.has(codePoint));

function escapeBytes(value: Bytes, keep: (codePoint: number) => boolean): string {
  const bytes = bytesOf(value);
  let out = '';
  for (let index = 0; index < bytes.length;) {
    const decoded = decodeAt(bytes, index);
    if (!decoded) {
      out += hex(bytes[index]);
      index += 1;
      continue;
    }
    const [codePoint, length] = decoded;
    out += isControl(codePoint) && !keep(codePoint) ? Array.from(bytes.subarray(index, index + length), hex).join('') : String.fromCodePoint(codePoint);
    index += length;
  }
  return out;
}

/** A string that is equal for equal bytes, to use in maps and sets. */
export function bytesKey(value: Bytes): string {
  if ('text' in value) return `t:${value.text}`;
  const bytes = bytesOf(value);
  try {
    return `t:${new TextDecoder('utf-8', { fatal: true }).decode(bytes)}`;
  } catch {
    let binary = '';
    for (const byte of bytes) binary += String.fromCharCode(byte);
    return `b:${btoa(binary)}`;
  }
}

export const databaseLabel = (index: number) => `db${index}`;

/** One key in a scan page. `kind` is Redis's `TYPE` reply; `size` is bytes for strings, items otherwise. */
export interface KeySummary {
  key: Bytes;
  kind: string;
  ttl_ms: number | null;
  size: number | null;
}

export interface KeyPage {
  keys: KeySummary[];
  /** `"0"` once the scan is complete. */
  cursor: string;
  /** Every key in the database (`DBSIZE`), not only the matching ones. */
  total: number;
}

/** A key as the table keeps it: `id` compares bytes, `name` is what is shown and sorted. */
export interface KeyRow extends KeySummary {
  id: string;
  name: string;
}

/** A tab never holds more keys than this. */
export const KEY_LIMIT = 50_000;

export const KEY_TYPES = [
  { value: '', label: 'All types' },
  { value: 'string', label: 'String' },
  { value: 'hash', label: 'Hash' },
  { value: 'list', label: 'List' },
  { value: 'set', label: 'Set' },
  { value: 'zset', label: 'Sorted set' },
  { value: 'stream', label: 'Stream' },
] as const;

/** Fixed widths in the value panel; other columns share what is left. A stream ID such as
 * 1798488282646-12 stays on one line. */
export const valueColumnWidth = (header: string): number | undefined =>
  ({ ID: 176, Index: 120, Score: 140 } as Record<string, number>)[header];

export const keyTypeLabel = (kind: string) => KEY_TYPES.find(type => type.value === kind)?.label ?? kind;

export function formatTtl(ms: number | null): string {
  if (ms === null) return '—';
  if (ms < 1000) return '<1s';
  const seconds = Math.floor(ms / 1000);
  if (seconds < 60) return `${seconds}s`;
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ${minutes % 60}m`;
  return `${Math.floor(hours / 24)}d ${hours % 24}h`;
}

const UNITS = ['B', 'KB', 'MB', 'GB', 'TB'];

export function formatSize(kind: string, size: number | null): string {
  if (size === null) return '—';
  if (kind !== 'string') return `${size.toLocaleString()} ${size === 1 ? 'item' : 'items'}`;
  let value = size;
  let unit = 0;
  while (value >= 1024 && unit < UNITS.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return unit === 0 ? `${value} B` : `${value.toFixed(1).replace(/\.0$/, '')} ${UNITS[unit]}`;
}

const names = new Intl.Collator(undefined, { numeric: true });

/** Adds a page to the keys already loaded. A key seen again takes its newer summary. */
export function mergeKeyPage(existing: KeyRow[], page: KeyPage): KeyRow[] {
  const rows = new Map(existing.map(row => [row.id, row]));
  for (const summary of page.keys) {
    const id = bytesKey(summary.key);
    rows.set(id, { ...summary, id, name: rows.get(id)?.name ?? bytesDisplay(summary.key) });
  }
  return Array.from(rows.values()).sort((a, b) => names.compare(a.name, b.name) || (a.id < b.id ? -1 : a.id > b.id ? 1 : 0));
}

/** Selected keys by `KeyRow.id`. `anchor` is where a shift range starts; `focus` is the key the arrows move from. */
export interface KeySelection {
  selected: string[];
  anchor: string | null;
  focus: string | null;
}

const only = (id: string): KeySelection => ({ selected: [id], anchor: id, focus: id });

/** A click, as in the data grid: plain selects one, cmd or ctrl toggles, shift selects from the anchor. */
export function selectKey(selection: KeySelection, ids: string[], id: string, mode: 'only' | 'toggle' | 'range'): KeySelection {
  if (mode === 'toggle') {
    const selected = selection.selected.includes(id) ? selection.selected.filter(item => item !== id) : [...selection.selected, id];
    return { selected, anchor: id, focus: id };
  }
  const from = selection.anchor === null ? -1 : ids.indexOf(selection.anchor);
  const to = ids.indexOf(id);
  if (mode === 'only' || from < 0 || to < 0) return only(id);
  return { selected: ids.slice(Math.min(from, to), Math.max(from, to) + 1), anchor: selection.anchor, focus: id };
}

/** Up or down from the focused key; with shift the range from the anchor grows or shrinks. */
export function moveKeySelection(selection: KeySelection, ids: string[], step: 1 | -1, extend: boolean): KeySelection {
  if (ids.length === 0) return selection;
  const current = selection.focus === null ? -1 : ids.indexOf(selection.focus);
  const next = current < 0 ? (step > 0 ? 0 : ids.length - 1) : Math.min(ids.length - 1, Math.max(0, current + step));
  return extend && current >= 0 ? selectKey(selection, ids, ids[next], 'range') : only(ids[next]);
}

const count = (value: number, noun: string) => `${value.toLocaleString()} ${noun}${value === 1 ? '' : 's'}`;

/** `total` is every key in the database (`DBSIZE`), so with a filter it is not the number that match. */
export function keysFooter({ loaded, total, complete, filtered, database }: {
  loaded: number; total: number; complete: boolean; filtered: boolean; database: number;
}): string {
  if (!filtered) return complete ? count(loaded, 'key') : `Loaded ${loaded.toLocaleString()} of ${count(total, 'key')}`;
  const holds = `${databaseLabel(database)} holds ${count(total, 'key')}.`;
  return complete ? `${count(loaded, 'matching key')}. ${holds}` : `Loaded ${count(loaded, 'matching key')} so far. ${holds}`;
}

export interface StreamEntry {
  id: string;
  fields: [Bytes, Bytes][];
}

/** One page of a key's value. Collections hold at most one page; `KeyRead.next` fetches the next. */
export type KeyContent =
  | { kind: 'string'; value: Bytes; length: number; truncated: boolean }
  | { kind: 'hash'; fields: [Bytes, Bytes][]; length: number }
  | { kind: 'list'; start: number; items: Bytes[]; length: number }
  | { kind: 'set'; members: Bytes[]; length: number }
  /** Scores are Redis's own text, so `inf` and every digit survive. */
  | { kind: 'zset'; start: number; members: [Bytes, string][]; length: number }
  | { kind: 'stream'; entries: StreamEntry[]; length: number }
  | { kind: 'other'; type_name: string }
  | { kind: 'missing' };

export interface KeyRead {
  ttl_ms: number | null;
  content: KeyContent;
  /** The cursor, start index or stream id of the next page; `null` when there is none. */
  next: string | null;
}

/** The value panel never holds more collection rows than this. */
export const MAX_VALUE_ROWS = 10_000;

export type StringView = 'text' | 'json' | 'hex';

const isJsonSpace = (character: string) => character === ' ' || character === '\n' || character === '\r' || character === '\t';

/**
 * Indented JSON for an object or array, or null when the text is not one. The original tokens are kept rather than
 * passed through `JSON.stringify`, which would round integers past 2^53 and rewrite numbers such as `1.10`.
 */
export function prettyJson(text: string): string | null {
  const source = text.trim();
  if (!source.startsWith('{') && !source.startsWith('[')) return null;
  try {
    JSON.parse(source);
  } catch {
    return null;
  }
  let out = '';
  let depth = 0;
  const newline = () => `\n${'  '.repeat(depth)}`;
  for (let index = 0; index < source.length; index++) {
    const character = source[index];
    if (character === '"') {
      let end = index + 1;
      while (source[end] !== '"') end += source[end] === '\\' ? 2 : 1;
      out += source.slice(index, end + 1);
      index = end;
    } else if (character === '{' || character === '[') {
      let next = index + 1;
      while (isJsonSpace(source[next])) next++;
      if (source[next] === (character === '{' ? '}' : ']')) {
        out += character + source[next];
        index = next;
      } else {
        depth++;
        out += character + newline();
      }
    } else if (character === '}' || character === ']') {
      depth--;
      out += newline() + character;
    } else if (character === ',') {
      out += `,${newline()}`;
    } else if (character === ':') {
      out += ': ';
    } else if (!isJsonSpace(character)) {
      out += character;
    }
  }
  return out;
}

/** The views a string value offers, the first being the default. A truncated value is not offered as JSON. */
export function stringViews(value: Bytes, truncated: boolean): StringView[] {
  if (!('text' in value)) return ['hex', 'text'];
  return !truncated && prettyJson(value.text) !== null ? ['text', 'json', 'hex'] : ['text', 'hex'];
}

const HEX_LIMIT = 64 * 1024;

/** Offset, 16 bytes in hex, and the printable ASCII of each line, for at most `limit` bytes. */
export function hexDump(value: Bytes, limit = HEX_LIMIT): { text: string; truncated: boolean } {
  const bytes = bytesOf(value);
  const shown = bytes.subarray(0, limit);
  const lines: string[] = [];
  for (let offset = 0; offset < shown.length; offset += 16) {
    const line = shown.subarray(offset, offset + 16);
    const hexes = Array.from(line, byte => byte.toString(16).padStart(2, '0')).join(' ').padEnd(47);
    const ascii = Array.from(line, byte => (byte >= 0x20 && byte <= 0x7e ? String.fromCharCode(byte) : '.')).join('');
    lines.push(`${offset.toString(16).padStart(8, '0')}  ${hexes}  ${ascii}`);
  }
  return { text: lines.join('\n'), truncated: bytes.length > limit };
}

/** Appends a page to what is shown. `HSCAN` and `SSCAN` can repeat items across pages, so those are dropped. */
export function mergeContent(current: KeyContent, page: KeyContent): KeyContent {
  if (current.kind !== page.kind) return page;
  switch (page.kind) {
    case 'hash': {
      const fields = new Map((current as typeof page).fields.map(pair => [bytesKey(pair[0]), pair]));
      for (const pair of page.fields) fields.set(bytesKey(pair[0]), pair);
      return { ...page, fields: Array.from(fields.values()) };
    }
    case 'set': {
      const members = new Map((current as typeof page).members.map(member => [bytesKey(member), member]));
      for (const member of page.members) members.set(bytesKey(member), member);
      return { ...page, members: Array.from(members.values()) };
    }
    case 'list': {
      const previous = current as typeof page;
      return { ...page, start: previous.start, items: [...previous.items, ...page.items] };
    }
    case 'zset': {
      const previous = current as typeof page;
      return { ...page, start: previous.start, members: [...previous.members, ...page.members] };
    }
    case 'stream': {
      const entries = new Map((current as typeof page).entries.map(entry => [entry.id, entry]));
      for (const entry of page.entries) entries.set(entry.id, entry);
      return { ...page, entries: Array.from(entries.values()) };
    }
    default:
      return page;
  }
}

/** How many rows a collection shows; 0 for strings and keys that cannot be shown. */
export function contentRows(content: KeyContent): number {
  switch (content.kind) {
    case 'hash': return content.fields.length;
    case 'list': return content.items.length;
    case 'set': return content.members.length;
    case 'zset': return content.members.length;
    case 'stream': return content.entries.length;
    default: return 0;
  }
}

/** One edit to a key, as the backend plans and applies it. `expected` is what the panel showed. */
export type KeyChange =
  | { op: 'set_string'; expected: Bytes; value: Bytes }
  | { op: 'hash_set'; field: Bytes; expected: Bytes | null; value: Bytes }
  | { op: 'hash_rename'; from: Bytes; to: Bytes; expected: Bytes }
  | { op: 'hash_delete'; field: Bytes; expected: Bytes }
  | { op: 'list_set'; index: number; expected: Bytes; value: Bytes }
  | { op: 'list_push'; head: boolean; value: Bytes }
  | { op: 'list_delete'; index: number; expected: Bytes }
  | { op: 'set_add'; member: Bytes }
  | { op: 'set_remove'; member: Bytes }
  | { op: 'set_replace'; from: Bytes; to: Bytes }
  | { op: 'zset_add'; member: Bytes; score: string }
  | { op: 'zset_score'; member: Bytes; expected: string; score: string }
  | { op: 'zset_replace'; from: Bytes; to: Bytes; score: string }
  | { op: 'zset_remove'; member: Bytes }
  | { op: 'expire'; ttl_ms: number | null };

export interface KeyChangeSet {
  db: number;
  key: Bytes;
  kind: string;
  changes: KeyChange[];
  /** Items the panel last saw, so the plan can warn when the changes empty the key. */
  length: number | null;
}

export type NewValue =
  | { kind: 'string'; value: Bytes }
  | { kind: 'hash'; fields: [Bytes, Bytes][] }
  | { kind: 'list'; items: Bytes[] }
  | { kind: 'set'; members: Bytes[] }
  | { kind: 'zset'; members: [Bytes, string][] };

export type KeyAction =
  | { action: 'create'; db: number; key: Bytes; value: NewValue; ttl_ms: number | null }
  | { action: 'rename'; db: number; from: Bytes; to: Bytes }
  | { action: 'delete'; db: number; keys: Bytes[] };

/** The backend's plan: the commands that will run, as `redis-cli` would show them, and warnings. */
export interface KeyPlan {
  commands: string[];
  warnings: string[];
}

/** An item as the panel loaded it. */
export type DraftItem =
  | { kind: 'hash'; field: Bytes; value: Bytes }
  | { kind: 'list'; index: number; value: Bytes }
  | { kind: 'set'; member: Bytes }
  | { kind: 'zset'; member: Bytes; score: string };

/** Edits to a loaded item. `name` is the new field or member; unset fields are unchanged. */
export interface ItemEdit {
  item: DraftItem;
  name?: string;
  value?: string;
  score?: string;
  deleted?: boolean;
}

/** A new field, item or member. `head` puts a new list item first. */
export interface AddedItem {
  id: number;
  name: string;
  value: string;
  score: string;
  head: boolean;
}

/** Unsaved edits to one key. */
export interface KeyDraft {
  db: number;
  key: Bytes;
  kind: string;
  length: number | null;
  string: { expected: Bytes; value: string } | null;
  edits: ItemEdit[];
  added: AddedItem[];
  nextId: number;
}

export type DraftEdit =
  | { type: 'string'; expected: Bytes; value: string }
  | { type: 'item'; item: DraftItem; name?: string; value?: string; score?: string }
  | { type: 'delete'; item: DraftItem }
  | { type: 'restore'; item: DraftItem }
  | { type: 'add'; head?: boolean; name?: string; value?: string; score?: string }
  | { type: 'added'; id: number; name?: string; value?: string; score?: string }
  | { type: 'remove_added'; id: number };

export const newKeyDraft = (db: number, key: Bytes, kind: string, length: number | null): KeyDraft =>
  ({ db, key, kind, length, string: null, edits: [], added: [], nextId: 1 });

const textOf = (value: Bytes): string | null => ('text' in value ? value.text : null);

/** The name of an item: hash field, set or sorted set member. */
const itemName = (item: DraftItem): Bytes | null => (item.kind === 'hash' ? item.field : item.kind === 'list' ? null : item.member);
const itemValue = (item: DraftItem): Bytes | null => (item.kind === 'hash' || item.kind === 'list' ? item.value : null);

/** Equal for the same loaded item: field and member by their bytes, list items by index. */
export const draftItemId = (item: DraftItem): string =>
  item.kind === 'list' ? `list:${item.index}` : `${item.kind}:${bytesKey(itemName(item)!)}`;

/** An edit that changes nothing is dropped, so editing back to the loaded value leaves no change. */
function changesSomething(edit: ItemEdit): boolean {
  const { item } = edit;
  const name = itemName(item);
  const value = itemValue(item);
  return !!edit.deleted
    || (edit.name !== undefined && (name === null || edit.name !== textOf(name)))
    || (edit.value !== undefined && (value === null || edit.value !== textOf(value)))
    || (edit.score !== undefined && item.kind === 'zset' && edit.score !== item.score);
}

function withItemEdit(draft: KeyDraft, item: DraftItem, update: (edit: ItemEdit) => ItemEdit): KeyDraft {
  const id = draftItemId(item);
  const index = draft.edits.findIndex(edit => draftItemId(edit.item) === id);
  const next = update(index >= 0 ? draft.edits[index] : { item });
  const edits = draft.edits.filter((_, position) => position !== index);
  if (changesSomething(next)) edits.splice(index >= 0 ? index : edits.length, 0, next);
  return { ...draft, edits };
}

const defined = <T extends object>(values: T): Partial<T> =>
  Object.fromEntries(Object.entries(values).filter(([, value]) => value !== undefined)) as Partial<T>;

export function applyDraftEdit(draft: KeyDraft, edit: DraftEdit): KeyDraft {
  switch (edit.type) {
    case 'string':
      return { ...draft, string: edit.value === textOf(edit.expected) ? null : { expected: edit.expected, value: edit.value } };
    case 'item':
      return withItemEdit(draft, edit.item, current => ({ ...current, ...defined({ name: edit.name, value: edit.value, score: edit.score }) }));
    case 'delete':
      return withItemEdit(draft, edit.item, current => ({ ...current, deleted: true }));
    case 'restore':
      return withItemEdit(draft, edit.item, current => ({ ...current, deleted: false }));
    case 'add': {
      const added = { id: draft.nextId, name: edit.name ?? '', value: edit.value ?? '', score: edit.score ?? '0', head: !!edit.head };
      return { ...draft, added: [...draft.added, added], nextId: draft.nextId + 1 };
    }
    case 'added':
      return { ...draft, added: draft.added.map(item => item.id === edit.id ? { ...item, ...defined({ name: edit.name, value: edit.value, score: edit.score }) } : item) };
    case 'remove_added':
      return { ...draft, added: draft.added.filter(item => item.id !== edit.id) };
  }
}

const bytes = (text: string): Bytes => ({ text });

function itemChanges(edit: ItemEdit): KeyChange[] {
  const { item } = edit;
  switch (item.kind) {
    case 'hash': {
      if (edit.deleted) return [{ op: 'hash_delete', field: item.field, expected: item.value }];
      const renamed = edit.name !== undefined && edit.name !== textOf(item.field);
      const revalued = edit.value !== undefined && edit.value !== textOf(item.value);
      const changes: KeyChange[] = [];
      if (renamed) changes.push({ op: 'hash_rename', from: item.field, to: bytes(edit.name!), expected: item.value });
      if (revalued) {
        changes.push(renamed
          ? { op: 'hash_set', field: bytes(edit.name!), expected: null, value: bytes(edit.value!) }
          : { op: 'hash_set', field: item.field, expected: item.value, value: bytes(edit.value!) });
      }
      return changes;
    }
    case 'list':
      if (edit.deleted) return [{ op: 'list_delete', index: item.index, expected: item.value }];
      return edit.value !== undefined ? [{ op: 'list_set', index: item.index, expected: item.value, value: bytes(edit.value) }] : [];
    case 'set':
      if (edit.deleted) return [{ op: 'set_remove', member: item.member }];
      return edit.name !== undefined ? [{ op: 'set_replace', from: item.member, to: bytes(edit.name) }] : [];
    case 'zset': {
      if (edit.deleted) return [{ op: 'zset_remove', member: item.member }];
      const score = edit.score ?? item.score;
      if (edit.name !== undefined && edit.name !== textOf(item.member)) return [{ op: 'zset_replace', from: item.member, to: bytes(edit.name), score }];
      return score !== item.score ? [{ op: 'zset_score', member: item.member, expected: item.score, score }] : [];
    }
  }
}

function addedChange(kind: string, item: AddedItem): KeyChange | null {
  switch (kind) {
    case 'hash': return { op: 'hash_set', field: bytes(item.name), expected: null, value: bytes(item.value) };
    case 'list': return { op: 'list_push', head: item.head, value: bytes(item.value) };
    case 'set': return { op: 'set_add', member: bytes(item.name) };
    case 'zset': return { op: 'zset_add', member: bytes(item.name), score: item.score };
    default: return null;
  }
}

/** The changes to send, in the order they were first made; new items last. */
export function draftChanges(draft: KeyDraft): KeyChange[] {
  const changes: KeyChange[] = [];
  if (draft.string) changes.push({ op: 'set_string', expected: draft.string.expected, value: bytes(draft.string.value) });
  for (const edit of draft.edits) changes.push(...itemChanges(edit));
  for (const item of draft.added) {
    const change = addedChange(draft.kind, item);
    if (change) changes.push(change);
  }
  return changes;
}

export const draftChangeSet = (draft: KeyDraft): KeyChangeSet =>
  ({ db: draft.db, key: draft.key, kind: draft.kind, changes: draftChanges(draft), length: draft.length });

/** Why the draft cannot be saved yet, or null. Scores are checked by the backend's plan. */
export function draftProblem(draft: KeyDraft): string | null {
  if (draft.kind === 'hash' && draft.added.some(item => item.name === '')) return 'Enter a name for each new field.';
  if ((draft.kind === 'set' || draft.kind === 'zset') && draft.added.some(item => item.name === '')) return 'Enter each new member.';
  if (draft.kind === 'zset' && draft.added.some(item => item.score.trim() === '')) return 'Enter a score for each new member.';
  return null;
}

// Drafts live outside components, like structure drafts, so switching tabs keeps them and
// closing a tab can ask first.
const keyDrafts = new Map<string, KeyDraft>();

export const getKeyDraft = (tabId: string) => keyDrafts.get(tabId);

export function setKeyDraft(tabId: string, draft: KeyDraft | null) {
  if (draft) keyDrafts.set(tabId, draft);
  else keyDrafts.delete(tabId);
}

export function keyDraftChangeCount(tabId: string): number {
  const draft = keyDrafts.get(tabId);
  return draft ? draftChanges(draft).length : 0;
}

const TTL_UNITS: Record<string, number> = { s: 1000, m: 60_000, h: 3_600_000, d: 86_400_000 };

/** `90s`, `15m`, `2h`, `1d`, or a number of seconds, as milliseconds. Never 0 or less. */
export function parseTtlInput(input: string): { ms: number } | { error: string } {
  const match = /^(\d+)\s*([smhd]?)$/i.exec(input.trim());
  if (!match) return { error: 'Enter a time to live such as 90s, 15m, 2h or 1d.' };
  const ms = Number(match[1]) * TTL_UNITS[match[2].toLowerCase() || 's'];
  if (ms <= 0) return { error: 'A time to live must be more than 0.' };
  if (!Number.isSafeInteger(ms)) return { error: 'That time to live is too long.' };
  return { ms };
}

export type NewKeyKind = 'string' | 'hash' | 'list' | 'set' | 'zset';

/** What the new key dialog holds. `text` is a string's value; `rows` the first items of a collection. */
export interface NewKeyForm {
  db: number;
  name: string;
  kind: NewKeyKind | string;
  ttl: string;
  text: string;
  rows: { name: string; value: string; score: string }[];
}

export function newKeyAction(form: NewKeyForm): { action: KeyAction } | { error: string } {
  if (form.name === '') return { error: 'Enter a key name.' };
  let ttl_ms: number | null = null;
  if (form.ttl.trim() !== '') {
    const ttl = parseTtlInput(form.ttl);
    if ('error' in ttl) return ttl;
    ttl_ms = ttl.ms;
  }
  const rows = form.rows.filter(row => row.name !== '' || row.value !== '' || row.score !== '');
  let value: NewValue;
  switch (form.kind) {
    case 'string':
      value = { kind: 'string', value: bytes(form.text) };
      break;
    case 'hash':
      if (rows.length === 0) return { error: 'Add at least one field.' };
      if (rows.some(row => row.name === '')) return { error: 'Enter a name for each field.' };
      value = { kind: 'hash', fields: rows.map(row => [bytes(row.name), bytes(row.value)]) };
      break;
    case 'list':
      if (rows.length === 0) return { error: 'Add at least one item.' };
      value = { kind: 'list', items: rows.map(row => bytes(row.value)) };
      break;
    case 'set':
    case 'zset':
      if (rows.length === 0) return { error: 'Add at least one member.' };
      if (rows.some(row => row.name === '')) return { error: 'Enter each member.' };
      if (form.kind === 'set') {
        value = { kind: 'set', members: rows.map(row => bytes(row.name)) };
        break;
      }
      if (rows.some(row => row.score.trim() === '')) return { error: 'Enter a score for each member.' };
      value = { kind: 'zset', members: rows.map(row => [bytes(row.name), row.score.trim()]) };
      break;
    default:
      return { error: `New ${form.kind} keys are not supported.` };
  }
  return { action: { action: 'create', db: form.db, key: bytes(form.name), value, ttl_ms } };
}

/** The question asked before every delete, whatever the safety mode. */
export function deleteReview(names: string[]): { title: string; description: string } {
  if (names.length === 1) return { title: `Delete ${names[0]}?`, description: 'The key and its value are deleted from the server.' };
  const more = names.length > 10 ? ` and ${names.length - 10} more` : '';
  return {
    title: `Delete ${names.length.toLocaleString()} keys?`,
    description: `${names.slice(0, 10).join(', ')}${more}. The keys and their values are deleted from the server.`,
  };
}

/** The name to put in a rename box, or null when typing it could not give back the same bytes (binary, control characters). */
export const editableName = (key: Bytes): string | null =>
  'text' in key && !/[\u0000-\u001f\u007f-\u009f]/.test(key.text) ? key.text : null;

/** The Redis database an operation names, for its review; null for other operations. */
export const redisOperationDatabase = (operation: { kind: string; payload?: unknown }): string | null => {
  if (!['key_changes', 'key_action', 'redis_command'].includes(operation.kind)) return null;
  const db = (operation.payload as { db?: unknown } | undefined)?.db;
  return typeof db === 'number' && Number.isInteger(db) && db >= 0 ? String(db) : null;
};
