import { useState, useEffect, useRef } from 'react';
import { RefreshCw, Layout, Sidebar as SidebarIcon, Terminal, Save, RotateCcw, ChevronRight, Database, Server, Check, Search, X, Key, Loader2, Upload, Download, GitCompareArrows, GitCompare } from 'lucide-react';
import { useDatabaseStore, SavedConnection } from '../store/databaseStore';
import { invoke } from '@tauri-apps/api/core';
import { useOutsideClick } from '../hooks/useOutsideClick';
import { ThemeSettings } from './ThemeSettings';
import { connectionErrorText, needsCredentialPrompt, needsKeyPassphrase, sshSecretLabel, type CredentialStatus } from '../utils/connectionCredentials';
import { databaseLabel } from '../utils/redisKeys';
import { connectionIdentity, requiresProtectionDowngradeConfirmation, safetyModeDescription, safetyModeLabel, type SafetyMode } from '../utils/connectionClarity';
import { requestReview } from '../utils/actionReview';
import { tableDisplayName } from '../utils/sqlIdentifiers';
import { isReadOnlyPreview, engineCan, isFileConnection, databaseDisplayName } from '../utils/connectionTypes';

interface ToolbarProps {
  onQuickOpen?: () => void;
  onRefresh?: () => void;
  onCheckForUpdates?: () => void;
  isCheckingForUpdates?: boolean;
  onCommit?: () => void;
  onDiscard?: () => void;
  pendingChangesCount?: number;
  onCompareSchema?: () => void;
  onCompareData?: () => void;
}

export const Toolbar = ({ 
  onQuickOpen,
  onRefresh, 
  onCheckForUpdates,
  isCheckingForUpdates = false,
  onCommit, 
  onDiscard, 
  pendingChangesCount = 0,
  onCompareSchema,
  onCompareData,
}: ToolbarProps) => {
  const { 
    activeConnectionId, 
    activeDatabase, 
    activeTable, 
    savedConnections, 
    setActiveDatabase,
    setDatabases,
    safeMode,
    setSafeMode,
    activePanels,
    togglePanel,
    setShowConnectionModal,
    setShowDatabaseSelector,
    setShowImportDialog,
    setShowExportDialog,
    openToolbarQueryTab,
    openConnectionIds,
    selectConnection,
    connect
  } = useDatabaseStore();

  const [connDropdownOpen, setConnDropdownOpen] = useState(false);
  const [switchError, setSwitchError] = useState<string | null>(null);
  const [switchingId, setSwitchingId] = useState<string | null>(null);
  const [passwordPrompt, setPasswordPrompt] = useState<{
    visible: boolean;
    connection: SavedConnection | null;
    password: string;
    sshPassword: string;
    remember: boolean;
  }>({ visible: false, connection: null, password: '', sshPassword: '', remember: false });
  
  const connDropdownRef = useRef<HTMLDivElement>(null);

  useOutsideClick(connDropdownRef, () => setConnDropdownOpen(false), connDropdownOpen);
  
  const connection = savedConnections.find(c => c.id === activeConnectionId);
  const readOnlyPreview = isReadOnlyPreview(connection?.type);
  const can = engineCan(connection?.type);
  const connectionDetails = connection ? connectionIdentity(connection) : null;
  // A Redis database is a number, and a file database is a path: show each by its short name.
  const activeDatabaseName = !activeDatabase ? ''
    : connection?.type === 'Redis' ? databaseLabel(Number(activeDatabase))
    : databaseDisplayName(activeDatabase, connection?.type);

  // Handle switching to a different saved connection
  const handleSwitchConnection = async (conn: SavedConnection) => {
    if (conn.id === activeConnectionId) {
      setConnDropdownOpen(false);
      return;
    }
    if (openConnectionIds.includes(conn.id)) {
      selectConnection(conn.id);
      setConnDropdownOpen(false);
      return;
    }
    setSwitchError(null);
    try {
      const status = conn.rememberCredentials && !isFileConnection(conn.type)
        ? await invoke<CredentialStatus>('credential_status', { connectionId: conn.id }) : null;
      if (!needsCredentialPrompt(conn, status)) await performConnect(conn);
      else setPasswordPrompt({ visible: true, connection: conn, password: '', sshPassword: '', remember: Boolean(conn.rememberCredentials) });
    } catch (err) {
      setSwitchError(`Could not check saved credentials: ${String(err)}`);
      setPasswordPrompt({ visible: true, connection: conn, password: '', sshPassword: '', remember: Boolean(conn.rememberCredentials) });
    }
  };

  const performConnect = async (conn: SavedConnection, credentials?: { password?: string; sshPassword?: string; remember?: boolean }) => {
    setSwitchingId(conn.id);
    setSwitchError(null);
    try {
      await connect(conn, credentials);
      // store.connect handles setShowConnectionSelector(false) and selection state
      setPasswordPrompt({ visible: false, connection: null, password: '', sshPassword: '', remember: false });
      setConnDropdownOpen(false);
    } catch (err: any) {
      console.error('Switch connection failed:', err);
      setSwitchError(`Failed: ${connectionErrorText(err)}`);
      if (needsKeyPassphrase(err)) {
        setPasswordPrompt(prev => prev.visible ? prev
          : { visible: true, connection: conn, password: '', sshPassword: '', remember: Boolean(conn.rememberCredentials) });
      }
    } finally {
      setSwitchingId(null);
    }
  };

  // Fetch databases when connection is active
  useEffect(() => {
    if (activeConnectionId) {
      invoke<string[]>('get_databases', { connectionId: activeConnectionId })
        .then(dbs => {
          setDatabases(dbs);
          if (!activeDatabase && dbs.length > 0) {
            // Auto-select first database if none selected
            setActiveDatabase(dbs[0]).catch(err => console.error('Failed to select database:', err));
          }
        })
        .catch(err => console.error('Failed to fetch databases:', err));
    }
  }, [activeConnectionId, activeDatabase, setDatabases, setActiveDatabase]);

  return (
    <div className="workspace-toolbar h-12 shrink-0 bg-surface border-b border-border-strong flex items-center gap-2 px-2 text-text-primary select-none z-50">
      {/* Left side: Action Controls */}
      <div className="flex shrink-0 items-center gap-1">
        <button
          onClick={onQuickOpen}
          className="flex h-8 items-center gap-1.5 rounded-md border border-accent/40 bg-accent/10 px-2 text-xs font-semibold text-accent transition-colors hover:bg-accent/20 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
          title="Quick Open (Cmd/Ctrl+P)"
          aria-label="Quick Open"
        >
          <Search size={16} />
          <span className="toolbar-action-label">Open</span>
        </button>
        <button
          onClick={openToolbarQueryTab}
          disabled={!activeConnectionId}
          className="flex h-8 items-center gap-1.5 rounded-md bg-accent px-2 text-xs font-semibold text-white transition-colors hover:bg-accent/90 disabled:opacity-40 focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
          title="Open SQL Query (⌘E)"
          aria-label="Open SQL Query"
        >
          <Terminal size={16} />
          <span className="toolbar-action-label">Query</span>
        </button>
        <div className="mx-0.5 h-5 w-px bg-border-strong" />
        <button
          onClick={onRefresh}
          className="flex h-8 w-8 items-center justify-center rounded-md text-text-secondary transition-colors hover:bg-hover hover:text-text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
          title="Refresh (⌘+R)"
          aria-label="Refresh workspace"
        >
          <RefreshCw size={16} />
        </button>
        <button 
          onClick={() => setShowDatabaseSelector(true)}
          disabled={readOnlyPreview}
          className="flex h-8 w-8 items-center justify-center rounded-md text-text-secondary transition-colors hover:bg-hover hover:text-text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent disabled:opacity-30 disabled:hover:bg-transparent"
          title={readOnlyPreview ? 'This preview uses one database per profile' : 'Open Database (⌘K)'}
          aria-label="Open database"
        >
          <Database size={16} />
        </button>

        <div className="mx-0.5 h-5 w-px bg-border-strong" />

        <button 
          onClick={() => setShowImportDialog(true)}
          disabled={!activeConnectionId || !can.transfer}
          className="flex h-8 w-8 items-center justify-center rounded-md text-text-secondary transition-colors hover:bg-hover hover:text-text-primary disabled:opacity-30 disabled:hover:bg-transparent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
          title="Import Data"
          aria-label="Import data"
        >
          <Upload size={16} />
        </button>
        <button 
          onClick={() => setShowExportDialog(true)}
          disabled={!activeConnectionId || !can.transfer}
          className="flex h-8 w-8 items-center justify-center rounded-md text-text-secondary transition-colors hover:bg-hover hover:text-text-primary disabled:opacity-30 disabled:hover:bg-transparent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
          title="Export Data"
          aria-label="Export data"
        >
          <Download size={16} />
        </button>
        <button
          onClick={onCompareSchema}
          disabled={!activeConnectionId || !can.compare}
          className="flex h-8 w-8 items-center justify-center rounded-md text-text-secondary transition-colors hover:bg-hover hover:text-text-primary disabled:opacity-30 disabled:hover:bg-transparent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
          title="Compare schemas across open connections"
          aria-label="Compare schemas"
        >
          <GitCompareArrows size={16} />
        </button>
        <button onClick={onCompareData} disabled={!activeConnectionId || !can.compare} className="flex h-8 w-8 items-center justify-center rounded-md text-text-secondary transition-colors hover:bg-hover hover:text-text-primary disabled:opacity-30 disabled:hover:bg-transparent focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent" title="Compare table data across open connections" aria-label="Compare table data"><GitCompare size={16} /></button>

        {pendingChangesCount > 0 && <div className="mx-0.5 h-5 w-px bg-border-strong" />}

        {pendingChangesCount > 0 && <button
          onClick={onDiscard}
          disabled={pendingChangesCount === 0}
          className="flex h-8 w-8 items-center justify-center rounded-md text-text-secondary transition-colors hover:bg-hover hover:text-text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
          title="Discard changes"
          aria-label="Discard changes"
        >
          <RotateCcw size={16} />
        </button>}
        {pendingChangesCount > 0 && <button
          onClick={onCommit}
          disabled={pendingChangesCount === 0}
          className="flex h-8 w-8 items-center justify-center rounded-md text-accent transition-colors hover:bg-accent/10 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
          title="Commit changes"
          aria-label="Commit changes"
        >
          <Save size={16} />
        </button>}

        {/* Connection-scoped write protection */}
        <select
          value={readOnlyPreview ? 'Safe' : safeMode}
          onChange={async (event) => {
            const next = event.target.value as SafetyMode;
            if (requiresProtectionDowngradeConfirmation(safeMode, next) && await requestReview({
              title: 'Lower write protection?', description: `${connectionDetails?.description || 'Current connection'}\n${safetyModeDescription(next, connection?.type)}`,
              actions: [{ id: 'lower', label: 'Lower protection', destructive: true }],
            }) !== 'lower') return;
            if (useDatabaseStore.getState().activeConnectionId !== activeConnectionId || useDatabaseStore.getState().safeMode !== safeMode) return;
            try {
              await setSafeMode(next);
            } catch (error) {
              event.target.value = safeMode;
              window.alert(`Could not change write protection: ${error}`);
            }
          }}
          disabled={!activeConnectionId || readOnlyPreview}
          aria-label={`Write protection for ${connection?.name || 'current connection'}`}
          className={`ml-1 h-8 max-w-44 rounded-full border px-2 text-[11px] font-semibold transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent ${
            safeMode === 'Silent' ? 'border-border-strong bg-background text-text-secondary hover:border-accent' :
            safeMode === 'Alert' ? 'border-yellow-600/50 text-warning-text bg-yellow-500/5' :
            'border-red-600/50 text-danger-text bg-red-500/5'
          }`}
          title={safetyModeDescription(safeMode, connection?.type)}
        >
          <option value="Safe">{safetyModeLabel.Safe}</option>
          <option value="Alert">{safetyModeLabel.Alert}</option>
          <option value="Silent">{safetyModeLabel.Silent}</option>
        </select>
      </div>

      {/* Center: Status Bar / Breadcrumbs */}
      <div className="flex min-w-0 flex-1 justify-center">
        <div className="flex h-8 min-w-0 max-w-full items-center rounded-md border border-border-strong bg-background px-1 text-[11px] font-medium shadow-sm">
          
          {/* Connection Switcher */}
          <div ref={connDropdownRef} className="relative flex h-full max-w-max flex-1 items-center">
            <button 
              onClick={() => {
                setConnDropdownOpen(!connDropdownOpen);
              }}
              title={connectionDetails?.description || 'No connection selected'}
              className={`flex min-w-0 max-w-full items-center gap-1.5 px-2 py-1 h-full rounded hover:bg-surface transition-colors ${connDropdownOpen ? 'bg-surface' : ''}`}
            >
              <div className={`w-2 h-2 shrink-0 rounded-full bg-${connection?.color || 'blue'}-500 shadow-[0_0_5px_rgba(0,122,204,0.5)]`} />
              <span className={`max-w-[6rem] shrink-0 truncate uppercase tracking-tight font-bold ${connectionDetails?.environment === 'PRODUCTION' ? 'text-warning-text' : 'text-text-secondary'}`}>{connectionDetails?.environment || 'NO CONNECTION'}</span>
              <div className="toolbar-breadcrumb-connection-name flex min-w-0 items-center gap-1.5">
                <span className="shrink-0 text-text-muted">|</span>
                <div className="flex min-w-0 items-center gap-1 text-text-secondary">
                  <Server size={12} className="shrink-0 opacity-70" />
                  <span className="toolbar-breadcrumb-name max-w-[120px]">{connection?.name || 'No Connection'}</span>
                </div>
              </div>
            </button>

            {connDropdownOpen && (
              <div className="absolute top-full left-0 mt-1 w-56 bg-surface border border-border-strong rounded-md shadow-xl overflow-hidden animate-in fade-in slide-in-from-top-1 duration-100">
                <div className="py-1">
                  <div className="px-3 py-1.5 text-[10px] font-bold text-text-muted uppercase tracking-wider">Switch Connection</div>
                  {savedConnections.map(conn => (
                    <button
                      key={conn.id}
                      disabled={switchingId === conn.id}
                      onClick={() => handleSwitchConnection(conn)}
                      className="group w-full flex items-center gap-2 px-3 py-1.5 hover:bg-accent hover:text-white text-left text-text-secondary transition-colors disabled:opacity-50"
                    >
                      <div className={`w-2 h-2 rounded-full bg-${conn.color}-500`} />
                      <span className="flex-1 min-w-0">
                        <span className="block truncate">{conn.name}</span>
                        <span className="block truncate text-[10px] opacity-70">{connectionIdentity(conn).environment} | {connectionIdentity(conn).target}</span>
                      </span>
                      {switchingId === conn.id ? (
                        <Loader2 size={12} className="animate-spin" />
                      ) : conn.id === activeConnectionId ? (
                        <Check size={12} className="text-accent group-hover:text-accent-contrast" />
                      ) : null}
                    </button>
                  ))}
                  {switchError && <div role="alert" className="mx-2 my-1 rounded border border-red-500/30 bg-red-500/10 p-2 text-[11px] text-danger-text">{switchError}</div>}
                  <div className="border-t border-border-strong my-1" />
                  <button 
                    onClick={() => {
                      setShowConnectionModal(true);
                      setConnDropdownOpen(false);
                    }}
                    className="w-full flex items-center gap-2 px-3 py-1.5 hover:bg-accent hover:text-white text-left text-text-secondary transition-colors italic"
                  >
                    <Server size={12} />
                    New Connection...
                  </button>
                </div>
              </div>
            )}
          </div>
          
          {activeConnectionId && (
            <>
              <ChevronRight size={12} className="shrink-0 text-text-muted mx-0.5 opacity-50" />
              <button
                onClick={() => {
                  setConnDropdownOpen(false);
                  setShowDatabaseSelector(true);
                }}
                disabled={readOnlyPreview}
                aria-label={readOnlyPreview ? `Connected database: ${activeDatabaseName}` : 'Open database'}
                title={readOnlyPreview ? 'This preview uses one database per profile' : 'Open Database (Cmd/Ctrl+K)'}
                className="flex h-full items-center gap-1 rounded px-2 py-1 text-text-secondary transition-colors enabled:hover:bg-surface enabled:hover:text-text-primary focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
              >
                <Database size={12} className="shrink-0 opacity-70" />
                <span className="toolbar-breadcrumb-name max-w-[120px]" title={activeDatabase && isFileConnection(connection?.type) ? activeDatabase : undefined}>{activeDatabaseName || 'Select database'}</span>
              </button>
            </>
          )}

          {activeTable && (
            <>
              <ChevronRight size={12} className="toolbar-breadcrumb-table shrink-0 text-text-muted mx-0.5 opacity-50" />
              <div className="toolbar-breadcrumb-table flex h-full max-w-max flex-1 items-center gap-1 px-2 py-1 rounded text-accent">
                <Layout size={12} className="shrink-0" />
                <span className="toolbar-breadcrumb-name max-w-[160px] font-semibold tracking-wider" title={tableDisplayName(activeTable, connection?.type)}>{tableDisplayName(activeTable, connection?.type)}</span>
              </div>
            </>
          )}
        </div>
      </div>

      {/* Right side: Panel Toggles */}
      <div className="flex shrink-0 items-center gap-0.5">
        <ThemeSettings displayMode="toolbar" defaultScope="sqlEditor" />
        <button
          onClick={onCheckForUpdates}
          disabled={isCheckingForUpdates}
          className="flex h-8 w-8 items-center justify-center rounded-md text-text-secondary transition-colors hover:bg-hover hover:text-text-primary disabled:cursor-wait disabled:opacity-60 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent"
          title="Check for updates"
          aria-label="Check for updates"
        >
          <RefreshCw size={16} className={isCheckingForUpdates ? 'animate-spin' : ''} />
        </button>
        <div className="w-[1px] h-4 bg-border-strong mx-1" />
        <button 
          onClick={() => togglePanel('sidebar')}
          className={`flex h-8 w-8 items-center justify-center rounded-md hover:bg-hover transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent ${activePanels.sidebar ? 'text-accent' : 'text-text-secondary'}`}
          title="Toggle Sidebar"
          aria-label="Toggle sidebar"
          aria-pressed={activePanels.sidebar}
        >
          <SidebarIcon size={16} />
        </button>
        <button 
          onClick={() => togglePanel('right')}
          className={`flex h-8 w-8 items-center justify-center rounded-md hover:bg-hover transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent ${activePanels.right ? 'text-accent' : 'text-text-secondary'}`}
          title="Toggle Right Panel"
          aria-label="Toggle right panel"
          aria-pressed={activePanels.right}
        >
          <Layout size={16} className="rotate-180" />
        </button>
        <button 
          onClick={() => togglePanel('console')}
          className={`flex h-8 w-8 items-center justify-center rounded-md hover:bg-hover transition-colors focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent ${activePanels.console ? 'text-accent' : 'text-text-secondary'}`}
          title="Toggle Console"
          aria-label="Toggle console"
          aria-pressed={activePanels.console}
        >
          <Terminal size={16} />
        </button>
      </div>

      {/* Password Prompt Modal for Switch Connection */}
      {passwordPrompt.visible && passwordPrompt.connection && (
        <div className="fixed inset-0 bg-black/50 backdrop-blur-sm z-[100] flex items-center justify-center animate-in fade-in duration-200">
          <div className="bg-background border border-border rounded-lg shadow-2xl w-[380px] animate-in zoom-in-95 duration-200">
            <div className="flex items-center justify-between p-4 border-b border-border">
              <div className="flex items-center gap-2">
                <Key size={14} className="text-accent" />
                <span className="text-sm font-semibold text-text-primary">Enter Password</span>
              </div>
              <button 
                onClick={() => setPasswordPrompt({ visible: false, connection: null, password: '', sshPassword: '', remember: false })}
                className="text-text-muted hover:text-text-primary transition-colors"
              >
                <X size={16} />
              </button>
            </div>
            <div className="p-4 space-y-4">
              <p className="text-[12px] text-text-muted">
                Enter password for <span className="text-text-primary font-medium">{passwordPrompt.connection.name}</span>
              </p>
              {switchError && (
                <div className="p-2 bg-red-500/10 border border-red-500/30 rounded text-danger-text text-[11px]">
                  {switchError}
                </div>
              )}
              <input 
                type="password"
                autoFocus
                placeholder="Password"
                value={passwordPrompt.password}
                onChange={(e) => setPasswordPrompt(prev => ({ ...prev, password: e.target.value }))}
                onKeyDown={(e) => {
                  if (e.key === 'Enter' && passwordPrompt.connection) {
                    performConnect(passwordPrompt.connection, { password: passwordPrompt.password, sshPassword: passwordPrompt.sshPassword, remember: passwordPrompt.remember });
                  }
                }}
                className="w-full bg-surface border border-border rounded px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none"
              />
              {sshSecretLabel(passwordPrompt.connection) && (
                <input type="password" aria-label={sshSecretLabel(passwordPrompt.connection)!} placeholder={sshSecretLabel(passwordPrompt.connection)!} value={passwordPrompt.sshPassword} onChange={(e) => setPasswordPrompt(prev => ({ ...prev, sshPassword: e.target.value }))} className="w-full bg-surface border border-border rounded px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none" />
              )}
              <label className="flex items-center gap-2 text-xs text-text-secondary"><input type="checkbox" checked={passwordPrompt.remember} onChange={(e) => setPasswordPrompt(prev => ({ ...prev, remember: e.target.checked }))} /> Remember passwords in OS keychain</label>
            </div>
            <div className="p-4 bg-surface border-t border-border flex justify-end gap-3">
              <button 
                onClick={() => setPasswordPrompt({ visible: false, connection: null, password: '', sshPassword: '', remember: false })}
                className="px-4 py-1.5 text-xs text-text-secondary hover:bg-hover rounded transition-colors"
              >
                Cancel
              </button>
              <button 
                onClick={() => {
                  if (passwordPrompt.connection) {
                    performConnect(passwordPrompt.connection, { password: passwordPrompt.password, sshPassword: passwordPrompt.sshPassword, remember: passwordPrompt.remember });
                  }
                }}
                className="px-6 py-1.5 text-xs bg-accent text-white font-bold rounded hover:bg-accent/90 transition-all"
              >
                Connect
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
};
