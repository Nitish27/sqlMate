import { invoke } from '@tauri-apps/api/core';
import type { RowMutationBatch } from './rowMutations';
import type { CreateTable, StructureChangeSet } from './structureEdits';
import { bytesDisplay, redisOperationDatabase, type KeyAction, type KeyChangeSet } from './redisKeys';
import type { CollectionAction } from './mongoCollections';
import type { DocChangeSet } from './documentDrafts';
import type { WireStatement } from './mongoShell';
import { useDatabaseStore } from '../store/databaseStore';
import { connectionIdentity } from './connectionClarity';
import { requestReview } from './actionReview';
import { connectionTargetFingerprint } from './connectionTarget';

export type ExecutionOperation =
  | { kind: 'sql'; payload: string }
  | { kind: 'row_changes'; payload: RowMutationBatch }
  | { kind: 'create_database'; payload: string }
  | { kind: 'csv_import' | 'sql_import'; payload: Record<string, unknown> }
  | { kind: 'structure_changes'; payload: StructureChangeSet }
  | { kind: 'create_table'; payload: CreateTable }
  | { kind: 'key_changes'; payload: KeyChangeSet }
  | { kind: 'key_action'; payload: KeyAction }
  | { kind: 'redis_command'; payload: { db: number; line: string } }
  | { kind: 'collection_action'; payload: CollectionAction }
  | { kind: 'document_changes'; payload: DocChangeSet }
  /** A console statement as `toWire` packs it, on the database it runs on. */
  | { kind: 'mongo_statement'; payload: { db: string; statement: WireStatement } };

function keyActionSummary(action: KeyAction): string {
  if (action.action === 'create') return `Create key: ${bytesDisplay(action.key)}`;
  if (action.action === 'rename') return `Rename key: ${bytesDisplay(action.from)} to ${bytesDisplay(action.to)}`;
  return `Delete ${action.keys.length === 1 ? 'key' : `${action.keys.length} keys`}: ${action.keys.slice(0, 10).map(bytesDisplay).join(', ')}`;
}

export async function requestExecutionApproval(
  connectionId: string,
  expectedDatabase: string,
  operation: ExecutionOperation,
  action = 'Run',
  /** What the review shows instead of a summary, such as the SQL a structure change will run. */
  reviewDetails?: string,
): Promise<string | undefined> {
  const [database, mode] = await invoke<[string, 'Silent' | 'Alert' | 'Safe']>('get_execution_context', { connectionId });
  if (database !== expectedDatabase) {
    throw new Error('The database changed. Review the target and try again.');
  }
  if (mode === 'Safe') {
    if (operation.kind === 'sql') return undefined;
    throw new Error('Read-only mode blocks data changes on this connection.');
  }

  if (mode === 'Alert') {
    operation = structuredClone(operation);
    const connection = useDatabaseStore.getState().savedConnections.find(item => item.id === connectionId);
    // Redis and MongoDB requests name their own database; the connection's is only the sidebar's default.
    const ownDatabase = redisOperationDatabase(operation)
      ?? (operation.kind === 'collection_action' || operation.kind === 'document_changes' || operation.kind === 'mongo_statement' ? operation.payload.db : null);
    const target = connection ? connectionIdentity({ ...connection, database: ownDatabase ?? database }).description : database;
    const details = reviewDetails !== undefined ? reviewDetails
      : operation.kind === 'sql' ? operation.payload
      : operation.kind === 'structure_changes' ? `Change table: ${operation.payload.table}`
      : operation.kind === 'create_table' ? `Create table: ${operation.payload.name}`
      : operation.kind === 'row_changes' ? `Table: ${operation.payload.table_name}\n${operation.payload.changes.map(change => change.kind).join(', ')}`
      : operation.kind === 'create_database' ? `Create database: ${operation.payload}`
      : operation.kind === 'key_changes' ? `Change key: ${bytesDisplay(operation.payload.key)}`
      : operation.kind === 'key_action' ? keyActionSummary(operation.payload)
      : operation.kind === 'redis_command' ? operation.payload.line
      : operation.kind === 'collection_action' ? `${operation.payload.action.replace('_', ' ')}: ${operation.payload.db}${'collection' in operation.payload ? `.${operation.payload.collection}` : ''}`
      : operation.kind === 'document_changes' ? `Change documents: ${operation.payload.db}.${operation.payload.collection}`
      : operation.kind === 'mongo_statement' ? 'Console statement'
      : `${operation.kind === 'csv_import' ? 'Import CSV' : 'Import SQL'}: ${String(operation.payload.file_path || '')}`;
    if (await requestReview({ title: 'Review database operation', description: target, details,
      actions: [{ id: 'run', label: operation.kind === 'sql' || operation.kind === 'redis_command' || operation.kind === 'mongo_statement' ? action : 'Approve operation' }],
    }) !== 'run') {
      throw new Error('Execution cancelled');
    }
    const current = useDatabaseStore.getState().savedConnections.find(item => item.id === connectionId);
    if (connection && (!current || connectionTargetFingerprint(connection) !== connectionTargetFingerprint(current))) {
      throw new Error('The connection target changed. Review the operation again.');
    }
    return invoke<string>('prepare_execution', {
      connectionId, expectedDatabase, operation,
    });
  }

  return undefined;
}

export async function invokeWithExecutionPolicy<T>(
  command: string,
  connectionId: string,
  expectedDatabase: string,
  operation: ExecutionOperation,
  args: Record<string, unknown>,
  reviewDetails?: string,
): Promise<T> {
  args = structuredClone(args);
  const approvalToken = await requestExecutionApproval(connectionId, expectedDatabase, operation, 'Run', reviewDetails);
  return invoke<T>(command, {
    ...args,
    connectionId,
    expectedDatabase,
    approvalToken,
  });
}
