import { create } from 'zustand';

export type TransactionState = 'idle' | 'open' | 'failed';

/** Sent by the backend after each run. The database itself reports the state. */
export interface SessionStatus {
  connection_id: string;
  session_id: string;
  state: TransactionState;
  notice: string | null;
}

interface TabTransaction {
  connectionId: string;
  state: TransactionState;
  notice: string | null;
}

interface TransactionStore {
  /** By query tab id. */
  sessions: Record<string, TabTransaction>;
  /** Query tabs that are waiting for a result. */
  running: Record<string, boolean>;
  apply: (status: SessionStatus) => void;
  forget: (tabIds: string[]) => void;
  setRunning: (tabId: string, running: boolean) => void;
}

const without = <T,>(record: Record<string, T>, ids: string[]) =>
  Object.fromEntries(Object.entries(record).filter(([id]) => !ids.includes(id)));

export const useTransactionStore = create<TransactionStore>((set) => ({
  sessions: {},
  running: {},
  apply: status => set(state => ({
    sessions: { ...state.sessions, [status.session_id]: {
      connectionId: status.connection_id, state: status.state, notice: status.notice,
    } },
  })),
  forget: tabIds => set(state => ({ sessions: without(state.sessions, tabIds) })),
  setRunning: (tabId, running) => set(state => {
    if (Boolean(state.running[tabId]) === running) return state;
    return { running: running ? { ...state.running, [tabId]: true } : without(state.running, [tabId]) };
  }),
}));
