import { invoke } from '@tauri-apps/api/core';
import { invokeWithExecutionPolicy } from './executionPolicy';
import { draftChangeSet, type KeyAction, type KeyChangeSet, type KeyDraft, type KeyPlan } from './redisKeys';

/** Redis connections have no current database to bind an approval to; each change carries its own. */
const NO_DATABASE = '';

/** What a review shows: the backend's own commands, its warnings first. Never a copy built here. */
export const planReview = (plan: KeyPlan) => [...plan.warnings.map(warning => `-- ${warning}`), ...plan.commands].join('\n');

export const planKeyChanges = (draft: KeyDraft) => invoke<KeyPlan>('redis_plan_changes', { set: draftChangeSet(draft) });

export const planKeyAction = (connectionId: string, action: KeyAction) => invoke<KeyPlan>('redis_plan_action', { connectionId, action });

/** Saves changes to one key through the connection's safety mode. A given `plan` must be the plan of this same set. */
export async function applyKeyChanges(connectionId: string, set: KeyChangeSet, plan?: KeyPlan): Promise<void> {
  const ready = plan ?? await invoke<KeyPlan>('redis_plan_changes', { set });
  await invokeWithExecutionPolicy<void>('redis_apply_changes', connectionId, NO_DATABASE,
    { kind: 'key_changes', payload: set }, { set }, planReview(ready));
}

export const saveKeyDraft = (connectionId: string, draft: KeyDraft, plan: KeyPlan) =>
  applyKeyChanges(connectionId, draftChangeSet(draft), plan);

/** Creates, renames or deletes keys through the connection's safety mode. */
export async function runKeyAction(connectionId: string, action: KeyAction, plan?: KeyPlan): Promise<void> {
  const ready = plan ?? await planKeyAction(connectionId, action);
  await invokeWithExecutionPolicy<void>('redis_apply_action', connectionId, NO_DATABASE,
    { kind: 'key_action', payload: action }, { action }, planReview(ready));
}

/** The review was declined: nothing to report. */
export const wasCancelled = (error: unknown) => String(error).includes('Execution cancelled');

/** The key changed on the server since it was loaded. */
export const isConflict = (error: unknown) => String(error).includes('changed since you loaded it');
