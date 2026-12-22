import { useState, useEffect, useRef } from 'react';
import { Search, Plus, ExternalLink, MoreHorizontal, Pencil, Trash2, Loader2, X, Key } from 'lucide-react';
import { useDatabaseStore, SavedConnection } from '../store/databaseStore';
import { useRecoveryStore } from '../store/recoveryStore';
import { parseRowDraftContext } from '../utils/rowDrafts';
import { invoke } from '@tauri-apps/api/core';
import { connectionErrorText, needsCredentialPrompt, needsKeyPassphrase, sshSecretLabel, type CredentialStatus } from '../utils/connectionCredentials';
import { BulkConnectionImportDialog } from './BulkConnectionImportDialog';
import { defaultConnectionPort, isFileConnection } from '../utils/connectionTypes';

export const WelcomeConnectionManager = () => {
  const { 
    savedConnections, 
    connect, 
    setShowConnectionModal,
    setPrefilledConfig,
    removeConnection
  } = useDatabaseStore();
  const tabs = useDatabaseStore(state => state.tabs);
  const { status: recoveryStatus, error: recoveryError, draftError, drafts } = useRecoveryStore();
  const [search, setSearch] = useState('');
  const inputRef = useRef<HTMLInputElement>(null);
  const [connectingId, setConnectingId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  
  // Password prompt state
  const [passwordPrompt, setPasswordPrompt] = useState<{
    visible: boolean;
    connection: SavedConnection | null;
    password: string;
    sshPassword: string;
    remember: boolean;
  }>({ visible: false, connection: null, password: '', sshPassword: '', remember: false });
  
  // Context menu state
  const [contextMenu, setContextMenu] = useState<{
    visible: boolean;
    x: number;
    y: number;
    connection: SavedConnection | null;
  }>({ visible: false, x: 0, y: 0, connection: null });

  useEffect(() => {
    const handleKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 'f' && !document.querySelector('[role="dialog"]')) {
        e.preventDefault();
        inputRef.current?.focus();
      }
    };

    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, []);

  // Close context menu on click outside
  useEffect(() => {
    const handleClick = () => setContextMenu(prev => ({ ...prev, visible: false }));
    if (contextMenu.visible) {
      document.addEventListener('click', handleClick);
      return () => document.removeEventListener('click', handleClick);
    }
  }, [contextMenu.visible]);

  const filteredConnections = savedConnections.filter(c => 
    c.name.toLowerCase().includes(search.toLowerCase()) || 
    c.type.toLowerCase().includes(search.toLowerCase())
  );

  // Initiate connection - show password prompt for non-SQLite
  const handleConnect = async (conn: SavedConnection) => {
    if (recoveryStatus === 'loading') return;
    setError(null);
    try {
      const status = conn.rememberCredentials && !isFileConnection(conn.type)
        ? await invoke<CredentialStatus>('credential_status', { connectionId: conn.id }) : null;
      if (!needsCredentialPrompt(conn, status)) {
        await performConnect(conn);
      } else {
        setPasswordPrompt({ visible: true, connection: conn, password: '', sshPassword: '', remember: Boolean(conn.rememberCredentials) });
      }
    } catch (err) {
      setError(`Could not check saved credentials: ${String(err)}`);
      setPasswordPrompt({ visible: true, connection: conn, password: '', sshPassword: '', remember: Boolean(conn.rememberCredentials) });
    }
  };

  // Actually perform the connection
  const performConnect = async (conn: SavedConnection, credentials?: { password?: string; sshPassword?: string; remember?: boolean }) => {
    setConnectingId(conn.id);
    setError(null);
    try {
      await connect(conn, credentials);
      // Both store state and backend connection are now handled by store.connect
      setPasswordPrompt({ visible: false, connection: null, password: '', sshPassword: '', remember: false });
    } catch (err: any) {
      console.error('Connection failed:', err);
      setError(`Failed to connect: ${connectionErrorText(err)}`);
      if (needsKeyPassphrase(err)) {
        setPasswordPrompt(prev => prev.visible ? prev
          : { visible: true, connection: conn, password: '', sshPassword: '', remember: Boolean(conn.rememberCredentials) });
      }
    } finally {
      setConnectingId(null);
    }
  };


  const handleContextMenu = (e: React.MouseEvent, conn: SavedConnection) => {
    e.preventDefault();
    setContextMenu({
      visible: true,
      x: e.clientX,
      y: e.clientY,
      connection: conn
    });
  };

  const handleEdit = () => {
    if (contextMenu.connection) {
      setPrefilledConfig({
        id: contextMenu.connection.id,
        name: contextMenu.connection.name,
        db_type: contextMenu.connection.type,
        host: contextMenu.connection.host,
        port: contextMenu.connection.port,
        username: contextMenu.connection.username,
        database: contextMenu.connection.database,
        ssl_enabled: contextMenu.connection.ssl_enabled,
        ssl_mode: contextMenu.connection.ssl_mode,
        ssl_ca_path: contextMenu.connection.ssl_ca_path,
        ssl_cert_path: contextMenu.connection.ssl_cert_path,
        ssl_key_path: contextMenu.connection.ssl_key_path,
        ssh_enabled: contextMenu.connection.ssh_enabled,
        ssh_host: contextMenu.connection.ssh_host,
        ssh_port: contextMenu.connection.ssh_port,
        ssh_username: contextMenu.connection.ssh_username,
        ssh_auth_method: contextMenu.connection.ssh_auth_method,
        ssh_private_key_path: contextMenu.connection.ssh_private_key_path,
        ssh_host_fingerprint: contextMenu.connection.ssh_host_fingerprint,
        environment: contextMenu.connection.environment,
        color_tag: contextMenu.connection.color,
        safety_mode: contextMenu.connection.safetyMode,
        ai_enabled: contextMenu.connection.aiEnabled,
        rememberCredentials: contextMenu.connection.rememberCredentials,
        mongo: contextMenu.connection.mongo,
      });
      setShowConnectionModal(true);
    }
    setContextMenu(prev => ({ ...prev, visible: false }));
  };

  const handleDelete = async () => {
    const connection = contextMenu.connection;
    setContextMenu(prev => ({ ...prev, visible: false }));
    if (!connection) return;
    setError(null);
    try { await removeConnection(connection.id); }
    catch (err) { setError(`Could not delete connection: ${String(err)}`); }
  };

  const getConnectionInfo = (conn: SavedConnection) => {
    if (isFileConnection(conn.type)) {
      return conn.database || 'No file selected';
    }
    const host = conn.host || 'localhost';
    const port = conn.port || defaultConnectionPort(conn.type);
    return `${host}:${port}`;
  };


  return (
    <div className="flex-1 bg-background flex flex-col min-w-0">
      {/* Header with Search */}
      <div className="h-14 flex items-center px-6 border-b border-border gap-4 bg-sidebar">
        <div className="flex-1 relative group">
          <Search size={14} className="absolute left-3 top-1/2 -translate-y-1/2 text-text-muted group-focus-within:text-accent transition-colors" />
          <input 
            ref={inputRef}
            type="text"
            placeholder="Search for connection... (⌘F)"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            className="w-full h-8 bg-surface border border-border rounded-md pl-9 pr-3 text-[12px] text-text-primary placeholder:text-text-muted focus:outline-none focus:border-accent/40 focus:bg-sidebar transition-all"
          />
        </div>
        <button 
          onClick={() => setShowConnectionModal(true)}
          className="p-1.5 hover:bg-hover rounded-md text-text-muted hover:text-text-primary transition-colors"
        >
          <Plus size={16} />
        </button>
      </div>

      {/* Connection List */}
      <div className="flex-1 overflow-y-auto p-4 space-y-1 custom-scrollbar">
        {recoveryStatus === 'loading' && (
          <div className="px-4 py-2 text-[11px] text-text-muted">Checking encrypted workspace...</div>
        )}
        {(recoveryError || draftError) && (
          <div role="alert" className="mx-2 mb-3 rounded border border-amber-500/30 bg-amber-500/10 p-3 text-[11px] text-amber-300">
            {recoveryError || draftError}
          </div>
        )}
        {filteredConnections.length > 0 ? (
          filteredConnections.map((conn) => (
            <div 
              key={conn.id}
              onDoubleClick={() => handleConnect(conn)}
              onContextMenu={(e) => handleContextMenu(e, conn)}
              className="flex items-center gap-4 px-4 py-3 rounded-lg hover:bg-hover cursor-default border border-transparent hover:border-border transition-all group"
            >
              {/* Type Badge with color */}
              <div 
                className="w-10 h-10 rounded-full flex items-center justify-center text-[12px] font-bold"
                style={{
                  backgroundColor: `var(--color-${conn.color || 'blue'}-500, #3b82f6)20`,
                  color: `var(--color-${conn.color || 'blue'}-500, #3b82f6)`
                }}
              >
                {conn.type === 'SqlServer' ? 'MS' : conn.type === 'ClickHouse' ? 'Ch' : conn.type.substring(0, 2)}
              </div>
              
              <div className="flex-1 min-w-0">
                <div className="flex items-center gap-2">
                  <span className="text-[13px] font-medium text-text-primary truncate">
                    {conn.name}
                  </span>
                  {conn.environment && (
                    <span className="px-1.5 py-0.5 bg-[#00d1b2]/10 text-[#00d1b2] text-[9px] font-bold rounded uppercase tracking-wider">
                      {conn.environment}
                    </span>
                  )}
                </div>
                <div className="text-[11px] text-text-muted flex items-center gap-2 mt-0.5">
                  <span className="truncate">{getConnectionInfo(conn)}</span>
                  {conn.database && !isFileConnection(conn.type) && (
                    <span className="text-text-muted/50">• {conn.database}</span>
                  )}
                </div>
                {(() => {
                  const tabCount = tabs.filter(tab => tab.connectionId === conn.id).length;
                  const draftCount = drafts.filter(draft => parseRowDraftContext(draft.context)?.[0] === conn.id).length;
                  if (!tabCount && !draftCount) return null;
                  return (
                    <div className="mt-1 text-[10px] text-amber-300">
                      {tabCount ? `${tabCount} saved tab${tabCount === 1 ? '' : 's'}` : ''}
                      {tabCount && draftCount ? ' · ' : ''}
                      {draftCount ? `${draftCount} pending table draft${draftCount === 1 ? '' : 's'}` : ''}
                      <span className="text-text-muted"> · Reconnect to review; nothing runs automatically</span>
                    </div>
                  );
                })()}
              </div>

              <div className="opacity-0 group-hover:opacity-100 transition-opacity flex items-center gap-2">
                <button 
                  onClick={(e) => { e.stopPropagation(); handleContextMenu(e, conn); }}
                  className="p-1 text-text-muted hover:text-text-primary rounded hover:bg-surface-elevated"
                >
                  <MoreHorizontal size={14} />
                </button>
                <button 
                  onClick={() => handleConnect(conn)}
                  disabled={connectingId === conn.id || recoveryStatus === 'loading'}
                  className="p-1 px-2 text-[10px] bg-surface text-text-secondary hover:text-text-primary rounded border border-border hover:bg-surface-elevated flex items-center gap-1.5 disabled:opacity-50 transition-colors"
                >
                  {connectingId === conn.id ? (
                    <><Loader2 size={10} className="animate-spin" /> Connecting...</>
                  ) : (
                    <>Connect <ExternalLink size={10} /></>
                  )}
                </button>
              </div>
            </div>
          ))
        ) : (
          <div className="flex flex-col items-center justify-center h-full opacity-30 select-none">
            <Search size={48} strokeWidth={1} />
            <p className="text-sm mt-4 text-text-muted">
              {savedConnections.length === 0 
                ? 'No saved connections yet. Create one to get started!'
                : 'No connections found matching your search'
              }
            </p>
          </div>
        )}
      </div>

      {/* Error Message */}
      {error && (
        <div className="mx-4 mb-2 text-[11px] text-red-400 bg-red-500/10 border border-red-500/20 p-2 rounded animate-in slide-in-from-top-1">
          {error}
        </div>
      )}

      {/* Password Prompt Modal */}
      {passwordPrompt.visible && passwordPrompt.connection && (
        <div className="fixed inset-0 bg-black/50 backdrop-blur-sm z-50 flex items-center justify-center animate-in fade-in duration-200">
          <div className="bg-sidebar border border-border rounded-lg shadow-2xl w-[min(380px,calc(100vw-2rem))] animate-in zoom-in-95 duration-200">
            {/* Header */}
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
            
            {/* Content */}
            <div className="p-4 space-y-4">
              <p className="text-[12px] text-text-muted">
                Enter password for <span className="text-text-primary font-medium">{passwordPrompt.connection.name}</span>
              </p>
              {error && (
                <div role="alert" className="p-2 bg-red-500/10 border border-red-500/30 rounded text-red-400 text-[11px]">{error}</div>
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
                className="w-full bg-surface border border-border rounded px-3 py-2 text-sm text-text-primary placeholder:text-text-muted focus:border-accent focus:outline-none"
              />
              {sshSecretLabel(passwordPrompt.connection) && (
                <input type="password" aria-label={sshSecretLabel(passwordPrompt.connection)!} placeholder={sshSecretLabel(passwordPrompt.connection)!} value={passwordPrompt.sshPassword} onChange={(e) => setPasswordPrompt(prev => ({ ...prev, sshPassword: e.target.value }))} className="w-full bg-surface border border-border rounded px-3 py-2 text-sm text-text-primary focus:border-accent focus:outline-none" />
              )}
              <label className="flex items-center gap-2 text-xs text-text-secondary"><input type="checkbox" checked={passwordPrompt.remember} onChange={(e) => setPasswordPrompt(prev => ({ ...prev, remember: e.target.checked }))} /> Remember passwords in OS keychain</label>
            </div>
            
            {/* Footer */}
            <div className="p-4 bg-surface border-t border-border flex justify-end gap-3">
              <button 
                onClick={() => setPasswordPrompt({ visible: false, connection: null, password: '', sshPassword: '', remember: false })}
                className="px-4 py-1.5 text-xs text-text-secondary hover:bg-hover hover:text-text-primary rounded transition-colors"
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
      {contextMenu.visible && (
        <div 
          className="fixed z-50 bg-sidebar border border-border rounded-md shadow-xl py-1 min-w-[150px] animate-in fade-in zoom-in-95 duration-100"
          style={{ left: contextMenu.x, top: contextMenu.y }}
        >
          <button 
            onClick={handleEdit}
            className="w-full px-3 py-1.5 text-left text-[12px] text-text-primary hover:bg-hover flex items-center gap-2"
          >
            <Pencil size={12} /> Edit
          </button>
          <div className="h-px bg-border my-1" />
          <button 
            onClick={handleDelete}
            className="w-full px-3 py-1.5 text-left text-[12px] text-red-400 hover:bg-hover flex items-center gap-2"
          >
            <Trash2 size={12} /> Delete
          </button>
        </div>
      )}

      {/* Footer Actions */}
      <div className="p-6 border-t border-border flex flex-wrap items-center gap-x-6 gap-y-3 bg-sidebar">
        <button 
          onClick={() => setShowConnectionModal(true)}
          className="flex items-center gap-2 text-[12px] text-text-muted hover:text-accent transition-colors group"
        >
          <div className="w-5 h-5 rounded bg-surface flex items-center justify-center group-hover:bg-accent/20 group-hover:text-accent transition-all">
            <Plus size={12} />
          </div>
          Create a New Connection
        </button>

        <button 
          onClick={() => {
            const { setConnectionModalMode, setShowConnectionModal } = useDatabaseStore.getState();
            setConnectionModalMode('url');
            setShowConnectionModal(true);
          }}
          className="flex items-center gap-2 text-[12px] text-text-muted hover:text-accent transition-colors group"
        >
          <div className="w-5 h-5 rounded bg-surface flex items-center justify-center group-hover:bg-accent/20 group-hover:text-accent transition-all">
            <ExternalLink size={12} />
          </div>
          Import from URL
        </button>
        <BulkConnectionImportDialog />
      </div>
    </div>
  );
};
