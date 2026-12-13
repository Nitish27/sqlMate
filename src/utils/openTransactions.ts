import { invoke } from '@tauri-apps/api/core';
import { type SessionStatus, useTransactionStore } from '../store/transactionStore';
import { requestReview } from './actionReview';

/** Ends a tab's transaction. Rejects with the database's reason when it could not be ended. */
export async function finishTransaction(connectionId: string, tabId: string, commit: boolean): Promise<void> {
  const { session, error } = await invoke<{ session: SessionStatus; error: string | null }>('finish_transaction', {
    connectionId, sessionId: tabId, commit,
  });
  useTransactionStore.getState().apply(session);
  if (error) throw new Error(error);
}

/**
 * Asks what to do with open transactions before an action that would end them.
 * Returns false when the action must not continue.
 */
export async function resolveOpenTransactions(
  tabs: { id: string; title: string; connectionId: string }[],
  action: string,
): Promise<boolean> {
  const { sessions } = useTransactionStore.getState();
  const open = tabs.filter(tab => sessions[tab.id] && sessions[tab.id].state !== 'idle');
  if (!open.length) return true;
  const canCommit = open.every(tab => sessions[tab.id].state === 'open');
  const choice = await requestReview({
    title: open.length === 1 ? `${open[0].title} has an open transaction` : `${open.length} tabs have an open transaction`,
    description: `${action} ends ${open.length === 1 ? 'it' : 'them'}. Changes that are not committed are lost.`,
    details: open.map(tab => `${tab.title}${sessions[tab.id].state === 'failed' ? ' (failed, can only be rolled back)' : ''}`).join('\n'),
    actions: [
      { id: 'rollback', label: 'Roll back and continue', destructive: true },
      ...(canCommit ? [{ id: 'commit', label: 'Commit and continue' }] : []),
    ],
  });
  if (!choice) return false;
  for (const tab of open) await finishTransaction(tab.connectionId, tab.id, choice === 'commit');
  return true;
}
