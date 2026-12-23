import { invoke } from '@tauri-apps/api/core';
import { invokeWithExecutionPolicy } from './executionPolicy';
import { planReview, type ActionPlan, type CollectionAction } from './mongoCollections';
import type { DocChangeSet } from './documentDrafts';

/** MongoDB connections have no current database to bind an approval to; each action names its own. */
const NO_DATABASE = '';

/** The backend reads the collections the action touches and says what it will run. */
export const planCollectionAction = (connectionId: string, action: CollectionAction) =>
  invoke<ActionPlan>('mongo_plan_action', { connectionId, action });

/** Creates, drops or truncates collections, or drops a database, through the connection's safety mode. */
export async function runCollectionAction(connectionId: string, action: CollectionAction, plan?: ActionPlan): Promise<void> {
  const ready = plan ?? await planCollectionAction(connectionId, action);
  await invokeWithExecutionPolicy<void>('mongo_apply_action', connectionId, NO_DATABASE,
    { kind: 'collection_action', payload: action }, { action }, planReview(ready));
}

/** Part of a statement in a review: guards, which check values are as loaded, show dimmed. */
export interface StatementSegment {
  text: string;
  guard: boolean;
}

/** What the backend will run for a Save, as mongosh would write it, with the guards marked. */
export interface DocPlan {
  statements: StatementSegment[][];
  warnings: string[];
}

export type EditStatus = 'applied' | 'conflict' | 'deleted' | 'failed';

export interface ApplyReport {
  edits: { index: number; id: string; status: EditStatus; message: string | null }[];
  /** `{_id: value}` packed, in the order the new documents were sent, for those inserted. */
  inserted: string[];
  deleted: number;
  /** Why inserts or deletes stopped, when they did. */
  failures: string[];
}

export const planDocumentChanges = (connectionId: string, set: DocChangeSet) => invoke<DocPlan>('mongo_plan_changes', { connectionId, set });

/** The review's text: the backend's own statements, its warnings first. Never a copy built here. */
export const docPlanReview = (plan: DocPlan) =>
  [...plan.warnings.map(warning => `// ${warning}`), ...plan.statements.map(parts => parts.map(part => part.text).join(''))].join('\n\n');

/** Saves a documents tab's changes through the connection's safety mode. A given `plan` must be the plan of this same set. */
export async function saveDocumentChanges(connectionId: string, set: DocChangeSet, plan?: DocPlan): Promise<ApplyReport> {
  const ready = plan ?? await planDocumentChanges(connectionId, set);
  return invokeWithExecutionPolicy<ApplyReport>('mongo_apply_changes', connectionId, NO_DATABASE,
    { kind: 'document_changes', payload: set }, { set }, docPlanReview(ready));
}

/** The review was declined: nothing to report. */
export { wasCancelled } from './redisWrites';
