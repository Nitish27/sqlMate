import { useEffect } from 'react';
import { listen } from '@tauri-apps/api/event';
import { type SessionStatus, useTransactionStore } from '../store/transactionStore';

/** Listens for the whole app, because a query can finish while its tab is not shown. */
export function useTransactionEvents() {
  useEffect(() => {
    const listening = listen<SessionStatus>('query-session', event => {
      useTransactionStore.getState().apply(event.payload);
    });
    return () => { void listening.then(stop => stop()); };
  }, []);
}
