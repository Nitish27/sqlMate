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
