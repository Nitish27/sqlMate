import { useState, useCallback, useRef, useEffect, useMemo } from 'react';
import { Play, Square, Clock, Database as DatabaseIcon, Wand2, List, MessageSquare, ChevronDown, ScanSearch, Sparkles, Save, Download, ChartNoAxesColumnIncreasing } from 'lucide-react';
import * as DropdownMenu from '@radix-ui/react-dropdown-menu';
import { invoke } from '@tauri-apps/api/core';
import { SQLEditor, type SQLEditorHandle } from './SQLEditor';
import { QueryResultsTable } from './QueryResultsTable';
import { QueryPlanInspector } from './QueryPlanInspector';
import { QueryParametersDialog } from './QueryParametersDialog';
import { QueryResultExportDialog } from './QueryResultExportDialog';
import { QueryResultChart } from './QueryResultChart';
import { useDatabaseStore } from '../store/databaseStore';
import { format } from 'sql-formatter';
import { useStreamingQuery } from '../hooks/useStreamingQuery';
import { AiAssistantPanel } from './AiAssistantPanel';
import { effectiveAiAccess } from '../utils/aiConnectionPolicy';
import type { SqlExecutionMode } from '../utils/sqlExecution';
import { requestExecutionApproval } from '../utils/executionPolicy';
import type { QueryPlanResult } from '../utils/queryPlan';
import { findQueryParameters, type QueryParameter } from '../utils/queryParameters';
import { connectionTargetFingerprint } from '../utils/connectionTarget';
import { isReadOnlyPreview, engineCan } from '../utils/connectionTypes';
import { useTransactionStore } from '../store/transactionStore';
import { finishTransaction } from '../utils/openTransactions';
import { captureQueryResultExport, type QueryResultExportSnapshot } from '../utils/queryResultExport';

interface TabContentQueryProps {
  id: string;
  initialQuery?: string;
  connectionId: string;
}

type ViewMode = 'data' | 'message' | 'plan' | 'chart';

export const TabContentQuery = ({ id, initialQuery = '', connectionId }: TabContentQueryProps) => {
  const { tabs, savedConnections, savedQueries, savedQueryStatus, saveSavedQuery, setSidebarViewMode, updateTab, addToHistory, activeDatabase, setSelectedRow, toggleSelectedRow, triggerRefresh, refreshTrigger, openTab } = useDatabaseStore();
  const tab = useMemo(() => tabs.find(t => t.id === id), [tabs, id]);
  const connection = savedConnections.find(saved => saved.id === connectionId);
  const databaseType = connection?.type;
  const readOnlyPreview = isReadOnlyPreview(databaseType);
  const can = engineCan(databaseType);
  const previewName = databaseType === 'ClickHouse' ? 'ClickHouse' : 'SQL Server';
  const editorRef = useRef<SQLEditorHandle | null>(null);
  const preparingRef = useRef(false);
  const planRequestRef = useRef(0);
  const shortcutModifier = /Mac|iPhone|iPad/.test(navigator.platform) ? 'Cmd' : 'Ctrl';

  const [query, setQuery] = useState(tab?.query || initialQuery);
  const [viewMode, setViewMode] = useState<ViewMode>(tab?.viewMode === 'message' || tab?.viewMode === 'chart' ? tab.viewMode : 'data');
  const [messages, setMessages] = useState<string[]>(tab?.messages || []);
  const [elapsed, setElapsed] = useState(tab?.elapsedTime || 0);
  const [executionScope, setExecutionScope] = useState<'current' | 'selection'>('current');
  const [executionNotice, setExecutionNotice] = useState<string | null>(null);
  const [pendingParameters, setPendingParameters] = useState<{ sql: string; names: string[] } | null>(null);
  const [executedQuery, setExecutedQuery] = useState<string | null>(null);
  const [planResult, setPlanResult] = useState<QueryPlanResult | null>(null);
  const [planError, setPlanError] = useState<string | null>(null);
  const [planLoading, setPlanLoading] = useState(false);
  const [assistantOpen, setAssistantOpen] = useState(false);
  const [saveDialogOpen, setSaveDialogOpen] = useState(false);
  const [exportSnapshot, setExportSnapshot] = useState<QueryResultExportSnapshot | null>(null);
  const [exportNotice, setExportNotice] = useState<string | null>(null);
  const [saveName, setSaveName] = useState('');
  const [activeEditorSql, setActiveEditorSql] = useState<string | null>(null);
  const assistantButtonRef = useRef<HTMLButtonElement | null>(null);
  const exportButtonRef = useRef<HTMLButtonElement | null>(null);
  const [assistantWidth, setAssistantWidth] = useState(410);
  const resizeStart = useRef<{ x: number; width: number } | null>(null);
  const queryDatabase = tab?.database || activeDatabase || '';
  const linkedQuery = savedQueries.find(saved => saved.id === tab?.savedQueryId && saved.connectionId === connectionId
    && connection && saved.targetFingerprint === connectionTargetFingerprint(connection));

  const saveToLibrary = (asNew: boolean) => {
    const saved = saveSavedQuery({
      ...(asNew || !linkedQuery ? {} : { id: linkedQuery.id }),
      name: saveName,
      sql: query,
      connectionId,
      ...(queryDatabase ? { database: queryDatabase } : {}),
    });
    if (!saved) return;
    updateTab(id, { savedQueryId: saved.id, title: saved.name });
    setSaveDialogOpen(false);
    setSidebarViewMode('queries');
  };
  
  const {
    rows,
    columns,
    isLoading,
    error,
    stats: streamingStats,
    runQuery,
    cancelQuery
  } = useStreamingQuery(id, connectionId, tab?.database || activeDatabase || '', {
    rows: tab?.rows,
    columns: tab?.columns,
    stats: tab?.stats
  });
  const transaction = useTransactionStore(state => state.sessions[id]);
  const [finishing, setFinishing] = useState(false);
  const endTransaction = async (commit: boolean) => {
    setFinishing(true);
    setExecutionNotice(null);
    try {
      await finishTransaction(connectionId, id, commit);
      setMessages(prev => [...prev, `[${new Date().toLocaleTimeString()}] Transaction ${commit ? 'committed' : 'rolled back'}.`]);
      triggerRefresh(true);
    } catch (error) {
      setExecutionNotice(error instanceof Error ? error.message : String(error));
    } finally {
      setFinishing(false);
    }
  };
  // A tab stays mounted while its query runs, even when another tab is shown.
  useEffect(() => {
    const { setRunning } = useTransactionStore.getState();
    if (isLoading) {
      setRunning(id, true);
      return;
    }
    // Leaves time to store the last rows and messages before the tab is unmounted.
    const timer = setTimeout(() => setRunning(id, false), 250);
    return () => clearTimeout(timer);
  }, [id, isLoading]);
  useEffect(() => () => useTransactionStore.getState().setRunning(id, false), [id]);
  const handledStatsRef = useRef<typeof streamingStats>(null);
  const maskOverrides = useMemo(() => new Set(tab?.resultMaskOverrides), [tab?.resultMaskOverrides]);
  const toggleColumnMask = (name: string) => {
    const next = new Set(maskOverrides);
    if (next.has(name)) next.delete(name);
    else next.add(name);
    updateTab(id, { resultMaskOverrides: [...next] });
  };
  const canExportResults = !isLoading && !error && streamingStats !== null && columns.length > 0;
  const openResultExport = () => {
    if (!canExportResults) return;
    const selection = tab?.selectedRowIndices ?? (tab?.selectedRowIndex == null ? [] : [tab.selectedRowIndex]);
    setExportNotice(null);
    setExportSnapshot(captureQueryResultExport(columns, rows, selection, maskOverrides, Boolean(streamingStats.truncated)));
  };

  // Targeted sync back to store
  useEffect(() => {
    updateTab(id, { 
      viewMode, 
      messages, 
      rows,
      columns,
      stats: streamingStats
    });
  }, [id, viewMode, messages, rows, columns, streamingStats, updateTab]);

  const elapsedTimerRef = useRef<ReturnType<typeof setInterval> | null>(null);

  const startTimer = () => {
    setElapsed(0);
    elapsedTimerRef.current = setInterval(() => {
      setElapsed(prev => prev + 100);
    }, 100);
  };

  const stopTimer = () => {
    if (elapsedTimerRef.current) {
      clearInterval(elapsedTimerRef.current);
      elapsedTimerRef.current = null;
    }
  };

  useEffect(() => {
    if (!isLoading) {
      stopTimer();
      updateTab(id, { elapsedTime: elapsed });
    }
  }, [isLoading, id, updateTab]);

  // Cleanup on unmount
  useEffect(() => {
    return () => {
      if (elapsedTimerRef.current) clearInterval(elapsedTimerRef.current);
    };
  }, []);

  const handleQueryChange = (value: string | undefined) => {
    const newVal = value || '';
    setQuery(newVal);
    updateTab(id, { query: newVal });
    planRequestRef.current += 1;
    setPlanResult(null);
    setPlanError(null);
  };

  const beautifySql = () => {
    try {
      const formatted = format(query, {
        language: databaseType === 'SqlServer' ? 'transactsql' : 'sql',
        keywordCase: 'upper',
      });
      handleQueryChange(formatted);
    } catch (err) {
      console.error('Failed to format SQL:', err);
    }
  };

  const loadMore = useCallback(() => {}, []);

  useEffect(() => {
    if (error) {
      setMessages(prev => [...prev, `[${new Date().toLocaleTimeString()}] Error: ${error}`]);
      setViewMode('message');
    }
    if (streamingStats && !isLoading && !error && executedQuery && handledStatsRef.current !== streamingStats) {
      handledStatsRef.current = streamingStats;
      const queryForResult = executedQuery || query;
      const cleanQuery = queryForResult.replace(/\/\*[\s\S]*?\*\/|--.*$/gm, '').trim();
      const isDdl = /^\s*(CREATE|DROP|ALTER|RENAME|TRUNCATE)\b/i.test(cleanQuery);
      const isDml = /^\s*(INSERT|UPDATE|DELETE)\b/i.test(cleanQuery);
      
      if (isDdl || isDml) {
        triggerRefresh(isDdl);
      }

      let completionMsg = `[${new Date().toLocaleTimeString()}] Query complete: ${streamingStats.rows} rows fetched in ${streamingStats.time}ms`;
      if (streamingStats.truncated) {
        completionMsg += '. Showing the first 10,000 rows only; use LIMIT/OFFSET to inspect another slice';
      }
      if (streamingStats.affectedRows && streamingStats.affectedRows > 0) {
        completionMsg += `. ${streamingStats.affectedRows} rows affected.`;
      } else if (isDdl || (isDml && streamingStats.affectedRows === 0)) {
        completionMsg = `[${new Date().toLocaleTimeString()}] Query executed successfully in ${streamingStats.time}ms.`;
      }
      
      setMessages(prev => [...prev, completionMsg]);
      
      addToHistory({
        sql: queryForResult,
        connectionId,
        database: queryDatabase || undefined,
        executionTimeMs: streamingStats.time,
        rowsAffected: streamingStats.affectedRows || streamingStats.rows
      });
    }
  }, [error, streamingStats, isLoading, connectionId, queryDatabase, addToHistory, query, executedQuery, triggerRefresh]);

  const executeSql = async (sqlToRun: string, parameters?: QueryParameter[]) => {
    preparingRef.current = true;
    let approvalToken: string | undefined;
    try {
      approvalToken = await requestExecutionApproval(connectionId, tab?.database || activeDatabase || '',
        { kind: 'sql', payload: sqlToRun });
    } catch (error) {
      if (String(error) !== 'Error: Execution cancelled') setExecutionNotice(String(error));
      return;
    } finally {
      preparingRef.current = false;
    }

    setExecutionNotice(null);
    setExportNotice(null);
    updateTab(id, { selectedRowIndex: null, selectedRowIndices: [], resultMaskOverrides: undefined, resultChart: undefined });
    planRequestRef.current += 1;
    setPlanResult(null);
    setPlanError(null);
    setExecutedQuery(sqlToRun);
    setMessages([`[${new Date().toLocaleTimeString()}] Executing...`]);
    setViewMode('data');
    startTimer();
    runQuery(sqlToRun, approvalToken, parameters);
  };

  const runEditorQuery = async (mode: SqlExecutionMode) => {
    if (isLoading || planLoading || preparingRef.current || pendingParameters || exportSnapshot) return;
    if (readOnlyPreview && mode === 'all') {
      setExecutionNotice(`${previewName} runs one read-only SELECT at a time. Place the cursor in a query and use Run Current.`);
      return;
    }
    if (!databaseType) {
      setExecutionNotice('Connection type is unavailable. Reconnect before running SQL.');
      return;
    }
    const resolution = editorRef.current?.resolveExecution(mode);
    if (!resolution?.target) {
      setExecutionNotice(resolution?.reason || 'The SQL editor is not ready. Focus it and try again.');
      return;
    }
    const sqlToRun = resolution.target.sql;
    const names = findQueryParameters(sqlToRun);
    if (!can.parameters && names.length > 0) {
      setExecutionNotice(`Named query parameters are not yet supported for ${previewName}.`);
      return;
    }
    if (names.length > 0) {
      if (mode === 'all') {
        setExecutionNotice('Parameterized queries run one SELECT at a time. Place the cursor in one statement and use Run Current.');
        return;
      }
      if (!/^\s*SELECT\b/i.test(sqlToRun)) {
        setExecutionNotice('Parameters currently support SELECT statements only.');
        return;
      }
      setExecutionNotice(null);
      setPendingParameters({ sql: sqlToRun, names });
      return;
    }
    executeSql(sqlToRun);
  };

  const explainEditorQuery = async () => {
    if (!can.explain) {
      setExecutionNotice(`Query plans are not yet supported for ${previewName}.`);
      return;
    }
    if (isLoading || planLoading || preparingRef.current) return;
    const resolution = editorRef.current?.resolveExecution('current');
    if (!resolution?.target) {
      setExecutionNotice(resolution?.reason || 'Focus a SELECT statement before explaining it.');
      return;
    }
    const sql = resolution.target.sql;
    if (findQueryParameters(sql).length > 0) {
      setExecutionNotice('EXPLAIN with parameters is not available yet. Run the SELECT with parameters instead.');
      return;
    }
    if (!/^\s*SELECT\b/i.test(sql)) {
      setExecutionNotice('Explain currently supports one SELECT statement at a time.');
      return;
    }
    const expectedDatabase = tab?.database || activeDatabase || '';
    const requestId = ++planRequestRef.current;
    preparingRef.current = true;
    try {
      const approvalToken = await requestExecutionApproval(connectionId, expectedDatabase,
        { kind: 'sql', payload: sql }, 'Prepare estimated plan (query not run)');
      if (requestId !== planRequestRef.current) return;
      setExecutionNotice(null);
      setPlanResult(null);
      setPlanError(null);
      setPlanLoading(true);
      setViewMode('plan');
      const result = await invoke<QueryPlanResult>('explain_query', {
        connectionId, expectedDatabase, approvalToken, sql,
      });
      if (requestId === planRequestRef.current) setPlanResult(result);
    } catch (error) {
      if (requestId === planRequestRef.current && String(error) !== 'Error: Execution cancelled') {
        setPlanError(String(error));
        setViewMode('plan');
      }
    } finally {
      preparingRef.current = false;
      setPlanLoading(false);
    }
  };

  const formatElapsed = (ms: number) => {
    if (ms < 1000) return `${ms}ms`;
    return `${((ms / 1000)).toFixed(1)}s`;
  };

  return (
    <div className="relative flex-1 flex flex-col min-h-0 bg-background">
      {exportSnapshot && <QueryResultExportDialog
        snapshot={exportSnapshot}
        onClose={() => setExportSnapshot(null)}
        onRestoreFocus={() => exportButtonRef.current?.focus()}
        onSaved={(count, format) => {
          setExportSnapshot(null);
          setExportNotice(`Saved ${count.toLocaleString()} ${count === 1 ? 'row' : 'rows'} as ${format.toUpperCase()}.`);
        }}
      />}
      {saveDialogOpen && <div className="absolute inset-0 z-50 flex items-start justify-center bg-black/50 pt-24" onMouseDown={event => { if (event.target === event.currentTarget) setSaveDialogOpen(false); }}>
        <form role="dialog" aria-modal="true" aria-label="Save query" onSubmit={event => { event.preventDefault(); saveToLibrary(false); }} onKeyDown={event => { if (event.key === 'Escape') setSaveDialogOpen(false); }} className="w-[min(420px,calc(100%-2rem))] rounded-lg border border-border-strong bg-surface p-5 shadow-2xl">
          <h2 className="text-sm font-semibold text-text-primary">{linkedQuery ? 'Update saved query' : 'Save query to library'}</h2>
          <p className="mt-1 text-xs text-text-muted">{connection?.name || 'Connection'}{queryDatabase ? ` / ${queryDatabase}` : ''} · SQL is stored locally in the encrypted workspace.</p>
          <label className="mt-4 block text-xs text-text-secondary">Name
            <input autoFocus required maxLength={120} value={saveName} onChange={event => setSaveName(event.target.value)} className="mt-1 w-full rounded border border-border-strong bg-background px-3 py-2 text-xs text-text-primary outline-none focus:border-accent" />
          </label>
          {savedQueryStatus === 'unavailable' && <p className="mt-3 text-xs text-warning-text">Encrypted storage is unavailable. This query will last only until you quit SqlMate.</p>}
          <div className="mt-5 flex justify-end gap-2">
            <button type="button" onClick={() => setSaveDialogOpen(false)} className="rounded border border-border px-3 py-1.5 text-xs text-text-secondary hover:text-text-primary">Cancel</button>
            {linkedQuery && <button type="button" disabled={!saveName.trim()} onClick={() => saveToLibrary(true)} className="rounded border border-border px-3 py-1.5 text-xs text-text-primary disabled:opacity-40">Save as new</button>}
            <button type="submit" disabled={!saveName.trim() || !query.trim()} className="rounded bg-accent px-3 py-1.5 text-xs font-medium text-white disabled:opacity-40">{linkedQuery ? 'Update query' : 'Save query'}</button>
          </div>
        </form>
      </div>}
      {pendingParameters && <QueryParametersDialog
        sql={pendingParameters.sql}
        names={pendingParameters.names}
        connectionLabel={`${connection?.name || 'Connection'} / ${queryDatabase || 'default database'}`}
        onCancel={() => setPendingParameters(null)}
        onRun={parameters => {
          const sql = pendingParameters.sql;
          setPendingParameters(null);
          executeSql(sql, parameters);
        }}
      />}
      {/* Query Toolbar */}
      <div className="h-9 px-4 flex items-center gap-4 bg-surface border-b border-border shrink-0">
        <div className="flex items-center">
          <button 
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => runEditorQuery('current')}
            disabled={isLoading || planLoading}
            title={`Run ${executionScope === 'selection' ? 'Selection' : 'Current'} (${shortcutModifier}+Enter)`}
            className={`flex items-center gap-1.5 px-3 py-1 rounded text-[11px] font-bold transition-colors ${
              isLoading || planLoading
                ? 'bg-surface-elevated text-text-muted cursor-not-allowed'
                : 'bg-surface-elevated text-text-primary hover:bg-hover'
            }`}
          >
            <Play size={14} className={isLoading || planLoading ? 'text-text-muted' : 'text-success-text'} />
            {executionScope === 'selection' ? 'Run Selection' : 'Run Current'}
          </button>
          <DropdownMenu.Root>
            <DropdownMenu.Trigger asChild>
              <button
                aria-label="Query execution options"
                disabled={isLoading || planLoading}
                className="px-1 py-1 rounded text-text-secondary hover:text-text-primary disabled:opacity-50"
              >
                <ChevronDown size={14} />
              </button>
            </DropdownMenu.Trigger>
            <DropdownMenu.Portal>
              <DropdownMenu.Content
                align="start"
                sideOffset={6}
                className="z-[60] min-w-[260px] rounded border border-border bg-surface p-1 shadow-xl text-xs text-text-primary"
              >
                <DropdownMenu.Item
                  onSelect={() => runEditorQuery('current')}
                  className="flex items-center justify-between gap-4 px-3 py-2 rounded outline-none data-[highlighted]:bg-accent/20 cursor-pointer"
                >
                  Run {executionScope === 'selection' ? 'Selection' : 'Current'}
                  <span className="text-text-muted">{shortcutModifier}+Enter</span>
                </DropdownMenu.Item>
                {!readOnlyPreview && <DropdownMenu.Item
                  onSelect={() => runEditorQuery('all')}
                  className="flex items-center justify-between gap-4 px-3 py-2 rounded outline-none data-[highlighted]:bg-accent/20 cursor-pointer"
                >
                  Run All
                  <span className="text-text-muted">{shortcutModifier}+Shift+Enter</span>
                </DropdownMenu.Item>}
              </DropdownMenu.Content>
            </DropdownMenu.Portal>
          </DropdownMenu.Root>
        </div>

        <button
          onMouseDown={(event) => event.preventDefault()}
          onClick={explainEditorQuery}
          disabled={isLoading || planLoading || !can.explain}
          title={`Explain current SELECT (${shortcutModifier}+Alt+E)`}
          className="flex items-center gap-1.5 rounded px-2 py-1 text-[11px] font-bold text-text-secondary hover:bg-hover hover:text-text-primary disabled:opacity-50 disabled:cursor-not-allowed"
        >
          <ScanSearch size={14} className="text-accent" />
          EXPLAIN
        </button>

        {isLoading && (
          <button 
            onClick={() => cancelQuery()}
            className="flex items-center gap-1.5 px-3 py-1 bg-red-500/10 text-danger-text hover:bg-red-500/20 rounded text-[11px] font-bold transition-colors"
          >
            <Square size={12} fill="currentColor" />
            STOP
          </button>
        )}

        <button 
          onClick={beautifySql}
          className="flex items-center gap-1.5 px-2 py-1 text-text-muted hover:text-text-primary transition-colors text-[11px]"
          title="Format SQL (Cmd+Shift+F)"
        >
          <Wand2 size={14} />
          BEAUTIFY
        </button>

        <div className="w-[1px] h-4 bg-border-strong mx-1" />

        {can.ai && <button ref={assistantButtonRef} onClick={() => setAssistantOpen(!assistantOpen)} aria-expanded={assistantOpen} aria-controls="query-ai-assistant" className={`flex items-center gap-1.5 rounded px-2 py-1 text-[11px] transition-colors ${assistantOpen ? 'bg-accent/15 text-accent' : 'text-text-muted hover:text-accent hover:bg-hover'}`}>
          <Sparkles size={14} /> AI Assistant
        </button>}

        <div className="flex-1" />
        <button
          type="button"
          disabled={savedQueryStatus === 'loading' || !query.trim()}
          onClick={() => { setSaveName(linkedQuery?.name || (tab?.title !== 'SQL Query' ? tab?.title : '') || ''); setSaveDialogOpen(true); }}
          title="Save SQL to the query library"
          className="flex shrink-0 items-center gap-1.5 rounded px-2 py-1 text-[11px] text-text-secondary hover:bg-hover hover:text-text-primary disabled:opacity-40"
        ><Save size={14} /> Save query</button>
      </div>

      {transaction && transaction.state !== 'idle' && (
        <div role="status" className={`flex items-center gap-3 border-b px-4 py-1.5 text-xs ${transaction.state === 'failed'
          ? 'border-red-600/40 bg-red-500/10 text-danger-text' : 'border-amber-600/40 bg-amber-500/10 text-warning-text'}`}>
          <span className="font-semibold">{transaction.state === 'failed' ? 'Transaction failed' : 'Transaction open'}</span>
          <span className="min-w-0 flex-1 truncate text-text-secondary">
            {transaction.state === 'failed'
              ? 'A statement failed, so this transaction can only be rolled back.'
              : 'Changes made in this tab are not saved until you commit.'}
          </span>
          {transaction.state === 'open' && <button type="button" disabled={finishing || isLoading} onClick={() => void endTransaction(true)}
            className="rounded bg-accent px-2.5 py-1 text-[11px] font-semibold text-white hover:bg-accent-hover disabled:opacity-40">Commit</button>}
          <button type="button" disabled={finishing || isLoading} onClick={() => void endTransaction(false)}
            className="rounded border border-border-strong px-2.5 py-1 text-[11px] font-semibold text-text-primary hover:bg-hover disabled:opacity-40">Roll back</button>
        </div>
      )}

      {transaction?.notice && !executionNotice && (
        <div role="alert" className="border-b border-border bg-surface px-4 py-2 text-xs text-text-secondary">{transaction.notice}</div>
      )}

      {executionNotice && (
        <div role="status" className="px-4 py-2 text-xs text-text-secondary bg-surface border-b border-border">
          {executionNotice}
        </div>
      )}

      {(connection?.safetyMode === 'Safe' || readOnlyPreview) && !executionNotice && (
        <div role="status" className="px-4 py-2 text-xs text-text-secondary bg-surface border-b border-border">
          {databaseType === 'ClickHouse' ? 'ClickHouse preview runs one bounded SELECT at a time over HTTPS.' : databaseType === 'SqlServer' ? 'SQL Server preview runs one SELECT at a time. Use a SQL login with read-only permissions.' : databaseType === 'DuckDb' ? 'The DuckDB file is open read-only. Run one SELECT at a time; writes and access to other files are blocked.' : 'Read-only mode runs one SELECT at a time in a read-only database context. Writes remain blocked; use a read-only database account for stronger protection.'}
        </div>
      )}

      {/* Stable Flex Layout instead of nested Group to prevent library crashes */}
      <div className="flex-1 flex min-h-0 relative overflow-hidden">
      <div className="flex-1 min-w-0 flex flex-col min-h-0">
        {/* Editor Area */}
        <div className="flex-1 min-h-[100px] flex flex-col">
          <SQLEditor 
            ref={editorRef}
            tabId={id}
            databaseType={databaseType || 'Postgres'}
            connectionId={connectionId}
            database={tab?.database || activeDatabase || ''}
            refreshTrigger={refreshTrigger}
            value={query} 
            onChange={handleQueryChange}
            onRun={runEditorQuery}
            onExplain={explainEditorQuery}
            onCancel={cancelQuery}
            onExecutionScopeChange={setExecutionScope}
            onActiveStatementChange={setActiveEditorSql}
          />
        </div>

        {/* Static Separator Line */}
        <div className="h-[2px] w-full bg-background border-y border-border-strong shrink-0" />

        {/* Results Area */}
        <div className="flex-1 min-h-[100px] flex flex-col">
          <div className="h-8 px-4 flex items-center justify-between bg-surface border-b border-border shrink-0">
            <div role="group" aria-label="Query result views" className="flex shrink-0 gap-2 sm:gap-3">
              {([
                { mode: 'data', title: 'Data', Icon: DatabaseIcon },
                { mode: 'message', title: 'Message', Icon: MessageSquare },
                { mode: 'plan', title: 'Plan', Icon: ScanSearch },
                { mode: 'chart', title: 'Chart', Icon: ChartNoAxesColumnIncreasing },
              ] as const).map(({ mode, title, Icon }) => (
                <button key={mode} type="button" onClick={() => setViewMode(mode)} aria-pressed={viewMode === mode}
                  className={`flex h-8 items-center gap-1.5 border-b-2 px-1 text-[11px] font-medium uppercase transition-colors ${
                    viewMode === mode ? 'border-accent text-accent' : 'border-transparent text-text-muted hover:text-text-primary'
                  }`}>
                  <Icon size={14} aria-hidden="true" />
                  {title}
                </button>
              ))}
            </div>

            <div className="flex min-w-0 items-center gap-2 pl-2 text-[10px] text-text-muted sm:gap-3">
              {viewMode === 'plan' ? (
                <span>{planLoading ? 'Preparing plan...' : planResult ? `${planResult.planningTimeMs}ms planning` : 'Estimated plan'}</span>
              ) : isLoading ? (
                <div className="flex items-center gap-1.5 text-accent animate-pulse font-medium">
                  <Clock size={12} />
                  {formatElapsed(elapsed)}
                  <span className="ml-2 pl-2 border-l border-accent/20">⏳ Loading... {rows.length} rows</span>
                </div>
              ) : streamingStats ? (
                <>
                  <div className="flex items-center gap-1.5">
                    <Clock size={12} />
                    {streamingStats.time}ms
                  </div>
                  {rows.length > 0 ? (
                    <div className="flex min-w-0 items-center gap-1.5">
                      <List size={12} className="shrink-0" />
                      <span className="truncate">{streamingStats.truncated
                        ? `Showing first ${rows.length.toLocaleString()} rows (limit reached)`
                        : `✓ ${rows.length} ${streamingStats.totalRows ? `/ ${streamingStats.totalRows}` : ''} rows`}</span>
                    </div>
                  ) : streamingStats.affectedRows ? (
                    <div className="flex items-center gap-1.5 text-success-text">
                      ✓ {streamingStats.affectedRows} rows affected
                    </div>
                  ) : (
                    <div className="flex items-center gap-1.5 text-success-text">
                      ✓ Success
                    </div>
                  )}
                </>
              ) : null}
              {viewMode === 'data' && canExportResults && (
                <>
                  <span role="status" className="sr-only">{exportNotice}</span>
                  {exportNotice && <span aria-hidden="true" className="hidden truncate text-success-text lg:inline">{exportNotice}</span>}
                  <button ref={exportButtonRef} type="button" onClick={openResultExport} title="Export Query Results" aria-label="Export Query Results" className="flex h-6 shrink-0 items-center gap-1.5 rounded border border-border-strong px-2 text-text-secondary hover:bg-hover hover:text-text-primary">
                    <Download size={13} aria-hidden="true" />
                    <span className="hidden sm:inline">Export Results</span>
                  </button>
                </>
              )}
            </div>
          </div>

          <div className="flex-1 min-h-0 bg-background">
            {viewMode === 'data' ? (
              (rows.length > 0 || columns.length > 0) ? (
                <QueryResultsTable 
                  columns={columns} 
                  data={rows} 
                  onReachBottom={loadMore}
                  isLoadingMore={isLoading}
                  selectedRowIndex={tab?.selectedRowIndex}
                  selectedRowIndices={tab?.selectedRowIndices}
                  maskOverrides={maskOverrides}
                  onToggleColumnMask={toggleColumnMask}
                  onSelectRow={(index, event) => {
                    if (event.metaKey || event.ctrlKey) {
                      toggleSelectedRow(id, index);
                      return;
                    }
                    setSelectedRow(id, index);
                  }}
                  onContextSelectRow={(index) => setSelectedRow(id, index)}
                />
              ) : (
                <div className="h-full flex flex-col items-center justify-center text-text-muted text-xs italic h-full p-4">
                  <div>{isLoading ? 'Running query...' : 'Execute a query to see results'}</div>
                  {error && <div className="text-danger-text mt-2 whitespace-pre-wrap">{error}</div>}
                </div>
              )
            ) : viewMode === 'plan' ? (
              <QueryPlanInspector result={planResult} isLoading={planLoading} error={planError} />
            ) : viewMode === 'chart' ? (
              canExportResults ? (
                <QueryResultChart columns={columns} rows={rows} maskOverrides={maskOverrides}
                  settings={tab?.resultChart} truncated={Boolean(streamingStats.truncated)}
                  onChange={resultChart => updateTab(id, { resultChart })}
                />
              ) : (
                <p className="flex h-full items-center justify-center px-4 text-center text-xs text-text-muted">
                  {isLoading ? 'Chart available when the query finishes.' : 'Run a query successfully to chart its results.'}
                </p>
              )
            ) : (
              <div className="h-full overflow-auto p-4 font-mono text-xs text-text-secondary whitespace-pre-wrap select-text">
                {messages.length > 0 ? messages.join('\n') : 'No messages'}
              </div>
            )}
          </div>
        </div>
      </div>
      {assistantOpen && <div id="query-ai-assistant" style={{ width: assistantWidth }} className="relative h-full shrink-0 max-w-[65vw] max-[900px]:absolute max-[900px]:inset-0 max-[900px]:z-40 max-[900px]:!w-full max-[900px]:max-w-none">
        <div role="separator" aria-label="Resize AI assistant" aria-orientation="vertical" aria-valuemin={300} aria-valuemax={640} aria-valuenow={assistantWidth} tabIndex={0}
          className="group absolute -left-1 top-0 z-10 flex h-full w-2 cursor-col-resize items-center justify-center bg-background transition-colors hover:bg-accent/10 focus-visible:bg-accent/10 focus-visible:outline focus-visible:outline-2 focus-visible:outline-accent max-[900px]:hidden"
          onPointerDown={event => { resizeStart.current = { x: event.clientX, width: assistantWidth }; event.currentTarget.setPointerCapture(event.pointerId); }}
          onPointerMove={event => { if (resizeStart.current) setAssistantWidth(Math.max(300, Math.min(640, resizeStart.current.width + resizeStart.current.x - event.clientX))); }}
          onPointerUp={event => { resizeStart.current = null; event.currentTarget.releasePointerCapture(event.pointerId); }}
          onPointerCancel={() => { resizeStart.current = null; }}
          onKeyDown={event => { if (event.key === 'ArrowLeft' || event.key === 'ArrowRight') { event.preventDefault(); setAssistantWidth(width => Math.max(300, Math.min(640, width + (event.key === 'ArrowLeft' ? 24 : -24)))); } }}
        ><span className="h-full w-px bg-border-strong transition-colors group-hover:w-0.5 group-hover:bg-accent group-focus-visible:bg-accent" /></div>
        <AiAssistantPanel
          connectionId={connectionId}
          connectionLabel={`${connection?.name || 'Unknown connection'} (${connection?.environment || 'unclassified'})`}
          database={queryDatabase}
          aiAllowed={effectiveAiAccess(connection?.environment, connection?.aiEnabled)}
          editor={editorRef}
          currentStatementSql={activeEditorSql}
          onNewQuery={sql => openTab({ type: 'query', title: 'SQL Query', connectionId, database: queryDatabase, query: sql })}
          onClose={() => { setAssistantOpen(false); assistantButtonRef.current?.focus(); }}
        />
      </div>}
      </div>
    </div>
  );
};
