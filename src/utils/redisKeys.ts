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
export function bytesDisplay(value: Bytes): string {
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
    out += isControl(codePoint) ? Array.from(bytes.subarray(index, index + length), hex).join('') : String.fromCodePoint(codePoint);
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
  return unit === 0 ? `${value} B` : `${value.toFixed(1)} ${UNITS[unit]}`;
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
