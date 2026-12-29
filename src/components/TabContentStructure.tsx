import { useState, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { useDatabaseStore, TableStructure } from '../store/databaseStore';
import { Package, Key, Hash, ShieldAlert } from 'lucide-react';
import { tableStructureCache } from '../utils/tableStructureCache';
import { isReadOnlyPreview } from '../utils/connectionTypes';
import { structureEditSupport } from '../utils/structureEdits';
import { StructureEditor } from './StructureEditor';

interface TabContentStructureProps {
  tableName: string;
  connectionId: string;
  tabId: string;
}

export const TabContentStructure = ({ tableName, connectionId, tabId }: TabContentStructureProps) => {
  const { setTableStructure, tabs } = useDatabaseStore();
  const limitedStructure = useDatabaseStore(state => isReadOnlyPreview(state.savedConnections.find(connection => connection.id === connectionId)?.type));
  const connection = useDatabaseStore(state => state.savedConnections.find(saved => saved.id === connectionId));
  const activeDatabase = useDatabaseStore(state => state.activeDatabase);
  const activeTab = tabs.find(t => t.id === tabId);
  const engine = connection?.type;
  const engineEdits = !!engine && !isReadOnlyPreview(engine) && structureEditSupport(engine, 'add_column');
  // Browse-only tabs opened from a foreign key stay read-only, like their data.
  const editable = engineEdits && connection?.safetyMode !== 'Safe' && !activeTab?.originTabId;
  const [loading, setLoading] = useState(false);
  const structure = activeTab?.tableStructure;

  useEffect(() => {
    const fetchStructure = async () => {
      if (structure) return; // Only fetch if not already loaded

      setLoading(true);
      try {
        const result = await tableStructureCache.get(
          connectionId, activeTab?.database || '', tableName,
          () => invoke<TableStructure>('get_table_structure', { connectionId, tableName }),
        );
        setTableStructure(tabId, result);
      } catch (err) {
        console.error("[ERROR] Failed to fetch table structure:", err);
      } finally {
        setLoading(false);
      }
    };

    fetchStructure();
  }, [connectionId, tableName, tabId, structure, setTableStructure, activeTab?.database]);

  if (loading) {
    return (
      <div className="flex-1 flex items-center justify-center text-text-muted text-sm">
        <div className="flex flex-col items-center gap-2">
           <div className="animate-spin rounded-full h-6 w-6 border-b-2 border-accent"></div>
           Loading structure...
        </div>
      </div>
    );
  }

  if (!structure) {
    return (
      <div className="flex-1 flex items-center justify-center text-text-muted text-sm">
        No structure information available.
      </div>
    );
  }

  if (editable && engine) {
    return (
      <StructureEditor tabId={tabId} connectionId={connectionId} tableName={tableName} engine={engine}
        database={activeTab?.database || activeDatabase || connection?.database || ''} structure={structure} />
    );
  }

  return (
    <div className="flex-1 overflow-auto bg-background p-6">
      <div className="max-w-5xl mx-auto space-y-8">
        {engineEdits && connection?.safetyMode === 'Safe' && (
          <p role="status" className="rounded border border-border bg-sidebar px-3 py-2 text-xs text-text-secondary">
            Structure editing is off because this connection is read-only. Change its safety setting to edit tables.
          </p>
        )}
        
        {/* Columns Section */}
        <section>
          <div className="flex items-center gap-2 mb-4 text-text-primary">
            <Package size={18} className="text-accent" />
            <h2 className="text-sm font-semibold uppercase tracking-wider">Columns</h2>
            <span className="text-xs text-text-muted ml-2">({structure.columns.length})</span>
          </div>
          <div className="bg-sidebar border border-border rounded-lg overflow-hidden">
            <table className="w-full text-left text-xs border-collapse">
              <thead>
                <tr className="bg-surface text-text-secondary border-b border-border">
                  <th className="px-4 py-2 font-medium">Name</th>
                  <th className="px-4 py-2 font-medium">Type</th>
                  <th className="px-4 py-2 font-medium">Null</th>
                  <th className="px-4 py-2 font-medium">Default</th>
                  <th className="px-4 py-2 font-medium">Key</th>
                  <th className="px-4 py-2 font-medium">Comment</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-border">
                {structure.columns.map((col) => (
                  <tr key={col.name} className="hover:bg-hover transition-colors group">
                    <td className="px-4 py-2.5 font-mono text-accent flex items-center gap-2">
                       {col.is_primary_key && <Key size={12} className="text-warning-text" />}
                       {col.name}
                    </td>
                    <td className="px-4 py-2.5 text-text-primary">{col.data_type}</td>
                    <td className="px-4 py-2.5 text-text-secondary">{col.is_nullable ? 'YES' : 'NO'}</td>
                    <td className="px-4 py-2.5 text-text-secondary italic font-mono">{col.default_value || 'NULL'}</td>
                    <td className="px-4 py-2.5">
                      {col.is_primary_key && (
                        <span className="px-1.5 py-0.5 bg-warning-text/10 text-warning-text rounded text-[10px] font-bold uppercase tracking-tight border border-warning-text/20">
                          PRI
                        </span>
                      )}
                    </td>
                    <td className="px-4 py-2.5 text-text-secondary">{col.comment || '-'}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>

        <div className="grid grid-cols-1 md:grid-cols-2 gap-8">
          {/* Indexes Section */}
          <section>
            <div className="flex items-center gap-2 mb-4 text-text-primary">
              <Hash size={18} className="text-accent" />
              <h2 className="text-sm font-semibold uppercase tracking-wider">Indexes</h2>
              <span className="text-xs text-text-muted ml-2">({structure.indexes.length})</span>
            </div>
            <div className="bg-sidebar border border-border rounded-lg overflow-hidden">
              <table className="w-full text-left text-xs border-collapse">
                <thead>
                  <tr className="bg-surface text-text-secondary border-b border-border">
                    <th className="px-4 py-2 font-medium">Name</th>
                    <th className="px-4 py-2 font-medium">Columns</th>
                    <th className="px-4 py-2 font-medium">Type</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border">
                  {structure.indexes.map((idx) => (
                    <tr key={idx.name} className="hover:bg-hover transition-colors">
                      <td className="px-4 py-2.5 font-mono text-text-primary">{idx.name}</td>
                      <td className="px-4 py-2.5 text-text-primary">{idx.columns.join(', ') || '-'}</td>
                      <td className="px-4 py-2.5 text-text-secondary">
                        {idx.is_unique && <span className="text-accent mr-1">UNIQUE</span>}
                        {idx.index_type}
                      </td>
                    </tr>
                  ))}
                  {structure.indexes.length === 0 && (
                    <tr>
                      <td colSpan={3} className="px-4 py-8 text-center text-text-muted italic">{limitedStructure ? 'Index details are not available in this preview' : 'No indexes found'}</td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </section>

          {/* Constraints Section */}
          <section>
            <div className="flex items-center gap-2 mb-4 text-text-primary">
              <ShieldAlert size={18} className="text-accent" />
              <h2 className="text-sm font-semibold uppercase tracking-wider">Constraints</h2>
              <span className="text-xs text-text-muted ml-2">({structure.constraints.length})</span>
            </div>
            <div className="bg-sidebar border border-border rounded-lg overflow-hidden">
              <table className="w-full text-left text-xs border-collapse">
                <thead>
                  <tr className="bg-surface text-text-secondary border-b border-border">
                    <th className="px-4 py-2 font-medium">Name</th>
                    <th className="px-4 py-2 font-medium">Type</th>
                    <th className="px-4 py-2 font-medium">Definition</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-border">
                  {structure.constraints.map((cons) => (
                    <tr key={cons.name} className="hover:bg-hover transition-colors">
                      <td className="px-4 py-2.5 font-mono text-text-primary">{cons.name}</td>
                      <td className="px-4 py-2.5 text-text-primary font-medium">{cons.constraint_type}</td>
                      <td className="px-4 py-2.5 text-text-secondary font-mono text-[10px] break-all max-w-[200px]">{cons.definition || '-'}</td>
                    </tr>
                  ))}
                  {structure.constraints.length === 0 && (
                    <tr>
                      <td colSpan={3} className="px-4 py-8 text-center text-text-muted italic">{limitedStructure ? 'Constraint details are not available in this preview' : 'No constraints found'}</td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>
          </section>
        </div>
      </div>
    </div>
  );
};
