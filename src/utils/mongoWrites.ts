import { invoke } from '@tauri-apps/api/core';
import { invokeWithExecutionPolicy } from './executionPolicy';
import { planReview, type ActionPlan, type CollectionAction } from './mongoCollections';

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

/** The review was declined: nothing to report. */
export { wasCancelled } from './redisWrites';
