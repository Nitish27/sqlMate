import { useDatabaseStore } from '../store/databaseStore';
import { StructureEditor } from './StructureEditor';

/** A "New table" tab: the structure editor in create mode. It becomes a table tab once the table exists. */
export function TabContentNewTable({ tabId, connectionId }: { tabId: string; connectionId: string }) {
  const connection = useDatabaseStore(state => state.savedConnections.find(saved => saved.id === connectionId));
  const tabDatabase = useDatabaseStore(state => state.tabs.find(tab => tab.id === tabId)?.database);
  const activeDatabase = useDatabaseStore(state => state.activeDatabase);
  if (!connection) return null;
  return (
    <div className="flex h-full min-h-0 flex-1 flex-col overflow-hidden bg-background">
      <StructureEditor create tabId={tabId} connectionId={connectionId} tableName=""
        database={tabDatabase || activeDatabase || connection.database || ''} engine={connection.type} />
    </div>
  );
}
