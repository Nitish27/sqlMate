import { invoke } from '@tauri-apps/api/core';
import type { HistoryItem } from '../store/databaseStore';

/** Earlier versions kept the history here in plain text. */
const PLAINTEXT_KEYS = ['sqlmate_query_history', 'oxide_query_history'];
const PAUSED_KEY = 'sqlmate_query_history_paused';
const MAX_ITEMS = 100;
const MAX_SQL_CHARS = 1_500_000;

export const isHistoryPaused = (): boolean => localStorage.getItem(PAUSED_KEY) === 'true';
export const storeHistoryPaused = (paused: boolean) => localStorage.setItem(PAUSED_KEY, String(paused));

function parseHistory(value: unknown): HistoryItem[] {
  return Array.isArray(value) ? value.filter((item): item is HistoryItem => Boolean(item)
    && typeof item.id === 'string' && typeof item.sql === 'string'
    && typeof item.timestamp === 'number' && typeof item.connectionId === 'string') : [];
}

/**
 * The newest entries that fit. An entry is kept whole or left out: replaying half a statement could
 * run a DELETE without its WHERE.
 */
export function limitHistory(items: HistoryItem[]): HistoryItem[] {
  let room = MAX_SQL_CHARS;
  return items.filter(item => item.sql.length <= MAX_SQL_CHARS / 4)
    .slice(0, MAX_ITEMS)
    .filter(item => (room -= item.sql.length) >= 0);
}

function readPlaintext(): HistoryItem[] {
  for (const key of PLAINTEXT_KEYS) {
    try {
      const items = parseHistory(JSON.parse(localStorage.getItem(key) ?? 'null'));
      if (items.length > 0) return items;
    } catch {
      // Unreadable, so there is nothing to move.
    }
  }
  return [];
}

const removePlaintext = () => PLAINTEXT_KEYS.forEach(key => localStorage.removeItem(key));

/** Loads the encrypted history and moves a plain text one into it. */
export async function loadHistory(): Promise<HistoryItem[]> {
  const saved = parseHistory(await invoke('load_query_history'));
  const plaintext = readPlaintext();
  if (plaintext.length === 0) {
    removePlaintext();
    return saved;
  }
  const known = new Set(saved.map(item => item.id));
  const merged = limitHistory([...saved, ...plaintext.filter(item => !known.has(item.id))]
    .sort((a, b) => b.timestamp - a.timestamp));
  await invoke('save_query_history', { history: merged });
  // Only now is the plain text copy no longer the only one.
  removePlaintext();
  return merged;
}

let waiting: HistoryItem[] | null = null;
let writing: Promise<void> = Promise.resolve();
let active = 0;

export const hasPendingHistoryWrites = () => active > 0;
export const waitForHistoryWrites = () => writing;

/** Writes one after another. When several wait, only the newest is written. */
export function saveHistory(items: HistoryItem[], onError: (error: unknown) => void) {
  const isQueued = waiting !== null;
  waiting = items;
  if (isQueued) return;
  active += 1;
  writing = writing.then(async () => {
    const history = waiting;
    waiting = null;
    if (history) await invoke('save_query_history', { history });
  }).catch(onError).finally(() => { active -= 1; });
}

export async function clearHistory(): Promise<void> {
  waiting = waiting && [];
  await writing;
  await invoke('clear_query_history');
  removePlaintext();
}
