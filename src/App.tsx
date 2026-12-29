import { Sidebar } from "./components/Sidebar";
import { Database } from "lucide-react";
import { useDatabaseStore } from "./store/databaseStore";
import { useRecoveryStore } from "./store/recoveryStore";
import { Toolbar } from "./components/Toolbar";
import { TabManager } from "./components/TabManager";
import { RecoveryBar } from "./components/RecoveryBar";
import { TabContentTable } from "./components/TabContentTable";
import { TabContentKeys } from "./components/TabContentKeys";
import { TabContentDocuments } from "./components/TabContentDocuments";
import { TabContentQuery } from "./components/TabContentQuery";
import { RedisConsole } from "./components/RedisConsole";
import { engineModel } from "./utils/connectionTypes";
import { queryScreen } from "./utils/engineScreens";
import { TabContentNewTable } from "./components/TabContentNewTable";
import { WelcomeScreen } from "./components/WelcomeScreen";
import { ConnectionModal } from "./components/ConnectionModal";
import { DatabaseSelectorModal } from "./components/DatabaseSelectorModal";
import { ObjectDetails } from "./components/ObjectDetails";
import { ImportDialog } from "./components/ImportDialog";
import { ExportDialog } from "./components/ExportDialog";
import { SchemaCompareDialog } from "./components/SchemaCompareDialog";
import { DataCompareDialog } from "./components/DataCompareDialog";
import { ConnectionSelectorModal } from "./components/ConnectionSelectorModal";
import { QuickOpenModal } from "./components/QuickOpenModal";
import { PreferencesDialog } from "./components/preferences/PreferencesDialog";
import { UpdateNotification } from "./components/UpdateNotification";
import { useAppUpdater } from "./hooks/useAppUpdater";
import { useWorkspaceRecovery } from "./hooks/useWorkspaceRecovery";
import { useTransactionEvents } from "./hooks/useTransactionEvents";
import { useTransactionStore } from "./store/transactionStore";
import { lazy, Suspense, useEffect, useState } from "react";

// The MongoDB console brings its operator and stage lists; they load with the first console.
const MongoConsole = lazy(() => import("./components/MongoConsole").then(module => ({ default: module.MongoConsole })));
import { Group, Panel, Separator } from 'react-resizable-panels';
import { ActionReviewDialog } from './components/ActionReviewDialog';
import { getReview } from './utils/actionReview';
import { listen } from '@tauri-apps/api/event';

function App() {
  const [showSchemaCompare, setShowSchemaCompare] = useState(false);
  const [showDataCompare, setShowDataCompare] = useState(false);
  const [showQuickOpen, setShowQuickOpen] = useState(false);
  useTransactionEvents();
  useWorkspaceRecovery();
  useEffect(() => {
    void useDatabaseStore.getState().loadSavedQueries();
    void useDatabaseStore.getState().loadQueryHistory();
  }, []);
  const updater = useAppUpdater();
  const recoveryStatus = useRecoveryStore((state) => state.status);
  const activeConnectionId = useDatabaseStore((state) => state.activeConnectionId);
  const tabs = useDatabaseStore((state) => state.tabs);
  const savedConnections = useDatabaseStore((state) => state.savedConnections);
  const runningTabs = useTransactionStore((state) => state.running);
  const activeTabId = useDatabaseStore((state) => state.activeTabId);
  const triggerRefresh = useDatabaseStore((state) => state.triggerRefresh);
  const showConnectionModal = useDatabaseStore((state) => state.showConnectionModal);
  const setShowConnectionModal = useDatabaseStore((state) => state.setShowConnectionModal);
  const setShowDatabaseSelector = useDatabaseStore((state) => state.setShowDatabaseSelector);
  const activePanels = useDatabaseStore((state) => state.activePanels);

  // Global Keyboard Shortcuts
  useEffect(() => {
    const dialogOpen = () => {
      const ui = useDatabaseStore.getState();
      return Boolean(getReview() || ui.showConnectionModal || ui.showConnectionSelector || ui.showDatabaseSelector
        || ui.showImportDialog || ui.showExportDialog || ui.showPreferences || showSchemaCompare || showDataCompare
        || document.querySelector('[aria-modal="true"], [role="dialog"]'));
    };
    const runTabShortcut = (action: 'close' | 'reopen') => {
      if (showQuickOpen || dialogOpen()) return;
      const state = useDatabaseStore.getState();
      if (!state.activeConnectionId) return;
      if (action === 'reopen') state.reopenClosedTab();
      else if (state.activeTabId) void state.closeTab(state.activeTabId);
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.defaultPrevented || getReview() || (!showQuickOpen && dialogOpen())) return;
      const key = e.key.toLowerCase();
      if (!showQuickOpen && (e.metaKey || e.ctrlKey) && !e.altKey && ((key === 'w' && !e.shiftKey) || (key === 't' && e.shiftKey))) {
        const state = useDatabaseStore.getState();
        if (key === 'w' && !state.activeTabId) return;
        e.preventDefault();
        if (e.repeat) return;
        runTabShortcut(key === 't' ? 'reopen' : 'close');
        return;
      }
      if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === 'p') {
        e.preventDefault();
        if (showQuickOpen) {
          setShowQuickOpen(false);
        } else {
          const ui = useDatabaseStore.getState();
          if (!ui.showConnectionModal && !ui.showConnectionSelector && !ui.showDatabaseSelector
            && !ui.showImportDialog && !ui.showExportDialog && !ui.showPreferences
            && !showSchemaCompare && !showDataCompare) setShowQuickOpen(true);
        }
        return;
      }
      if (showQuickOpen) return;

      // ⌘K or Ctrl+K for Database Selector
      if ((e.metaKey || e.ctrlKey) && e.key === 'k') {
        e.preventDefault();
        if (activeConnectionId) {
          setShowDatabaseSelector(true);
        }
      }

      // ⌘E or Ctrl+E for SQL Query Editor
      if ((e.metaKey || e.ctrlKey) && e.key === 'e') {
        e.preventDefault();
        if (activeConnectionId) {
          useDatabaseStore.getState().openToolbarQueryTab();
        }
      }

      // ⌘O or Ctrl+O for Connection Selector
      if ((e.metaKey || e.ctrlKey) && e.key === 'o') {
        e.preventDefault();
        useDatabaseStore.getState().setShowConnectionSelector(true);
      }

      // ⌘R or Ctrl+R for Refresh
      if ((e.metaKey || e.ctrlKey) && e.key === 'r') {
        e.preventDefault();
        useDatabaseStore.getState().triggerRefresh(true);
      }
    };

    let disposed = false;
    const unlisten = listen<'close' | 'reopen'>('workspace-tab-shortcut', event => {
      if (!disposed) runTabShortcut(event.payload);
    }).catch(() => undefined);
    window.addEventListener('keydown', handleKeyDown);
    return () => {
      disposed = true;
      window.removeEventListener('keydown', handleKeyDown);
      void unlisten.then(stop => stop?.());
    };
  }, [activeConnectionId, setShowDatabaseSelector, showQuickOpen, showSchemaCompare, showDataCompare]);
  
  const sidebarVisible = activePanels.sidebar;
  const rightVisible = activePanels.right;

  if (recoveryStatus === 'loading') {
    return <div className="flex h-screen items-center justify-center bg-background text-xs text-text-muted">Checking encrypted workspace...</div>;
  }

  return (
    <div className="flex h-screen w-full bg-background text-text-primary overflow-hidden font-sans">
      {!activeConnectionId ? (
          <WelcomeScreen
            onCheckForUpdates={() => void updater.checkForUpdates()}
            isCheckingForUpdates={updater.status === 'checking'}
          />
      ) : (
        <Group 
          className="flex-1 h-full w-full bg-background text-text-primary overflow-hidden font-sans"
        >
          {/* Left Sidebar - order=1 */}
          {sidebarVisible && (
            <Panel 
              defaultSize={20} 
              minSize={15} 
              id="sidebar-panel" 
              className="h-full flex flex-col"
            >
              <Sidebar />
            </Panel>
          )}
          
          {sidebarVisible && (
            <Separator
              id="sidebar-resizer"
              aria-label="Resize sidebar"
              className="group relative z-50 flex w-2 shrink-0 cursor-col-resize items-center justify-center bg-background transition-colors hover:bg-accent/10 focus-visible:bg-accent/10 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent active:bg-accent/20"
            >
              <div className="h-full w-px bg-border-strong transition-colors group-hover:w-0.5 group-hover:bg-accent group-focus-visible:bg-accent" />
            </Separator>
          )}
          
          {/* Main Workspace - order=2 */}
          <Panel 
            defaultSize={60} 
            minSize={30} 
            id="workspace-panel" 
            className="flex flex-col min-w-0 overflow-hidden relative"
          >
            <div className="flex flex-col h-full w-full overflow-hidden">
              <Toolbar 
                onQuickOpen={() => setShowQuickOpen(true)}
                onCompareSchema={() => setShowSchemaCompare(true)}
                onCompareData={() => setShowDataCompare(true)}
                onRefresh={() => triggerRefresh(true)}
                onCheckForUpdates={() => void updater.checkForUpdates()}
                isCheckingForUpdates={updater.status === 'checking'}
                onCommit={() => console.log('Commit active tab')}
                onDiscard={() => console.log('Discard active tab')}
                pendingChangesCount={0} 
              />
              
              <TabManager />
              <RecoveryBar />

              <div className="flex-1 overflow-hidden relative">
                <div className="h-full w-full flex flex-col overflow-hidden">
                  {tabs.length > 0 ? (
                    (() => {
                      const activeTab = tabs.find(t => t.id === activeTabId && t.connectionId === activeConnectionId);
                      return (
                        <div className="h-full flex flex-col flex-1 min-h-0 overflow-hidden">
                          {!activeTab && (
                            <div className="flex flex-col items-center justify-center h-full text-text-muted select-none gap-4">
                              <div className="flex flex-col items-center gap-2 opacity-50">
                                <Database size={48} strokeWidth={1} />
                                <p className="text-sm">Select a restored tab to resume. Nothing runs automatically.</p>
                              </div>
                            </div>
                          )}
                          {activeTab?.type === 'table' && (
                            <TabContentTable
                              key={activeTab.id}
                              id={activeTab.id}
                              tableName={activeTab.tableName || ''}
                              connectionId={activeTab.connectionId}
                            />
                          )}
                          {activeTab?.type === 'keys' && (
                            <TabContentKeys key={activeTab.id} tabId={activeTab.id} connectionId={activeTab.connectionId} />
                          )}
                          {activeTab?.type === 'documents' && (
                            <TabContentDocuments key={activeTab.id} tabId={activeTab.id} connectionId={activeTab.connectionId} />
                          )}
                          {activeTab?.type === 'new_table' && (
                            <TabContentNewTable key={activeTab.id} tabId={activeTab.id} connectionId={activeTab.connectionId} />
                          )}
                          {/* A running query keeps its tab mounted, so switching tabs does not cancel it. */}
                          {tabs.filter(tab => tab.type === 'query' && (tab.id === activeTab?.id || runningTabs[tab.id])).map(tab => (
                            <div key={tab.id} className={tab.id === activeTab?.id ? 'flex min-h-0 flex-1 flex-col' : 'hidden'}>
                              {(() => {
                                switch (queryScreen(engineModel(savedConnections.find(saved => saved.id === tab.connectionId)?.type))) {
                                  case 'sqlEditor':
                                    return <TabContentQuery id={tab.id} initialQuery={tab.query} connectionId={tab.connectionId} />;
                                  case 'redisConsole':
                                    return <RedisConsole id={tab.id} connectionId={tab.connectionId} />;
                                  case 'mongoConsole':
                                    return (
                                      <Suspense fallback={<div role="status" className="flex h-full items-center justify-center text-xs text-text-muted">Loading console...</div>}>
                                        <MongoConsole id={tab.id} connectionId={tab.connectionId} />
                                      </Suspense>
                                    );
                                }
                              })()}
                            </div>
                          ))}
                        </div>
                      );
                    })()
                  ) : (
                    <div className="flex flex-col items-center justify-center h-full text-text-muted select-none gap-4">
                      <div className="flex flex-col items-center gap-2 opacity-50">
                        <Database size={48} strokeWidth={1} />
                        <p className="text-sm">No tab open. Select a table from the sidebar.</p>
                      </div>
                      <div className="text-[11px] bg-surface px-3 py-1.5 rounded-md border border-border-strong">
                        Press <kbd className="bg-surface-elevated px-1 rounded mx-0.5">⌘</kbd> + <kbd className="bg-surface-elevated px-1 rounded mx-0.5">P</kbd> to find tables, tabs and queries
                      </div>
                    </div>
                  )}
                </div>
              </div>

              {activePanels.console && (
                <div className="h-48 border-t border-border bg-background flex flex-col animate-in slide-in-from-bottom-2 duration-200 shrink-0">
                  <div className="px-3 py-1 bg-surface text-[10px] font-bold text-text-muted uppercase tracking-wider flex justify-between items-center">
                    <span>Console / SQL Log</span>
                    <button onClick={() => useDatabaseStore.getState().togglePanel('console')} className="hover:text-text-primary transition-colors">Close</button>
                  </div>
                  <div className="flex-1 p-3 font-mono text-[12px] opacity-70 overflow-auto">
                    <p className="text-success-text">-- Ready. Waiting for queries...</p>
                  </div>
                </div>
              )}
            </div>
          </Panel>

          {/* Right Panel - order=3 */}
          {rightVisible && (
            <Separator
              id="right-resizer"
              aria-label="Resize right panel"
              className="group relative z-50 flex w-2 shrink-0 cursor-col-resize items-center justify-center bg-background transition-colors hover:bg-accent/10 focus-visible:bg-accent/10 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent active:bg-accent/20"
            >
              <div className="h-full w-px bg-border-strong transition-colors group-hover:w-0.5 group-hover:bg-accent group-focus-visible:bg-accent" />
            </Separator>
          )}
          
          {rightVisible && (
            <Panel 
              defaultSize={20} 
              minSize={15} 
              id="object-details-panel" 
              className="h-full flex flex-col"
            >
              <ObjectDetails />
            </Panel>
          )}
        </Group>
      )}

      <ConnectionModal open={showConnectionModal} onOpenChange={setShowConnectionModal} />
      <ConnectionSelectorModal />
      <DatabaseSelectorModal />
      {showQuickOpen && <QuickOpenModal open onClose={() => setShowQuickOpen(false)} />}
      <ImportDialog />
      <ExportDialog />
      {showSchemaCompare && <SchemaCompareDialog onClose={() => setShowSchemaCompare(false)} />}
      {showDataCompare && <DataCompareDialog onClose={() => setShowDataCompare(false)} />}
      <PreferencesDialog />
      <ActionReviewDialog />
      <UpdateNotification
        update={updater.update}
        status={updater.status}
        progress={updater.progress}
        error={updater.error}
        showStatus={updater.showStatus}
        onInstall={() => void updater.installUpdate()}
        onDismiss={updater.dismiss}
      />
    </div>
  );
}

export default App;
