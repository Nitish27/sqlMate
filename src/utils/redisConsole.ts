/** What `redis_classify` says about a line. `redis_run_command` decides again before it runs it. */
export interface ConsoleClass {
  class: 'read' | 'write' | 'refused';
  reason?: string;
  warning?: string;
}

export interface ConsoleReply {
  text: string;
  truncated: boolean;
  elapsed_ms: number;
}

export interface CommandDoc {
  name: string;
  summary: string;
}

/** One command and its reply in the console output. */
export interface ConsoleEntry {
  id: number;
  db: number;
  line: string;
  state: 'running' | 'done' | 'failed' | 'cancelled';
  text: string;
  truncated: boolean;
  elapsedMs: number | null;
}

/** The console keeps this many replies; older ones are dropped. */
export const MAX_CONSOLE_ENTRIES = 500;

/** One line of the console editor to run. `line` counts from 1, like the editor. */
export interface ConsoleLine {
  line: number;
  text: string;
}

export type ConsoleScope = 'current' | 'selection' | 'all';

/** A selection in editor positions: lines and columns count from 1, the end column is exclusive. */
export interface ConsoleSelection {
  startLine: number;
  startColumn: number;
  endLine: number;
  endColumn: number;
}

const isCommand = (text: string) => text !== '' && !text.startsWith('#');

/** The commands to run, one per line, skipping blank lines and `#` comments. */
export function commandLines(text: string, mode: ConsoleScope, cursorLine: number, selection?: ConsoleSelection | null): ConsoleLine[] {
  const lines = text.split(/\r?\n/);
  const pick = (entries: ConsoleLine[]) => entries.map(entry => ({ ...entry, text: entry.text.trim() })).filter(entry => isCommand(entry.text));
  if (mode === 'all') return pick(lines.map((line, index) => ({ line: index + 1, text: line })));
  const empty = !selection || (selection.startLine === selection.endLine && selection.startColumn === selection.endColumn);
  if (mode === 'current' || empty) {
    const line = lines[cursorLine - 1];
    return line === undefined ? [] : pick([{ line: cursorLine, text: line }]);
  }
  const picked: ConsoleLine[] = [];
  for (let number = selection.startLine; number <= selection.endLine; number += 1) {
    const line = lines[number - 1] ?? '';
    const start = number === selection.startLine ? selection.startColumn - 1 : 0;
    const end = number === selection.endLine ? selection.endColumn - 1 : line.length;
    picked.push({ line: number, text: line.slice(start, end) });
  }
  return pick(picked);
}
