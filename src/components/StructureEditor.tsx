import { useEffect, useMemo, useReducer, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { AlertTriangle, Hash, Key, Link2, Package, Plus, RotateCcw, ShieldAlert, Trash2 } from 'lucide-react';
import { useDatabaseStore, type TableStructure } from '../store/databaseStore';
import { PendingChanges } from './PendingChanges';
import { cn } from '../utils/cn';
import { requestReview } from '../utils/actionReview';
import { invokeWithExecutionPolicy } from '../utils/executionPolicy';
import { getSessionChanges, rowDraftContext } from '../utils/rowDrafts';
import { tableStructureCache } from '../utils/tableStructureCache';
import { sidebarTableName, tableDisplayName } from '../utils/sqlIdentifiers';
import type { ConnectionType } from '../utils/connectionTypes';
import {
  addColumn, addForeignKey, addIndex, changesFromDraft, createTableFromDraft, defaultColumnType, draftFromStructure,
  emptyTable, getStructureDraft, liveDefault, liveType, newTableDraft, setStructureDraft, structureEditSupport,
  typeSuggestions, unavailableReason,
  type CreateTable, type DraftColumn, type DraftDefault, type StructureChangeSet, type StructureDraftEntry, type StructurePlan,
} from '../utils/structureEdits';

interface StructureEditorProps {
  tabId: string;
  connectionId: string;
  tableName: string;
  database: string;
  engine: ConnectionType;
  /** The structure as last read. Left out when creating a table. */
  structure?: TableStructure;
  /** Create a new table instead of changing `tableName`. */
  create?: boolean;
}

const ACTIONS = ['NO ACTION', 'RESTRICT', 'CASCADE', 'SET NULL', 'SET DEFAULT'];

const field = 'w-full min-w-0 rounded border border-border bg-background px-2 py-1 text-xs text-text-primary focus:border-accent focus:outline-none disabled:cursor-not-allowed disabled:opacity-50';
const changed = 'border-amber-500/70';
const iconButton = 'rounded p-1 text-text-muted hover:bg-hover hover:text-text-primary disabled:cursor-not-allowed disabled:opacity-40';
const addButton = 'flex items-center gap-1 rounded border border-border px-2 py-1 text-[11px] text-text-secondary hover:bg-hover hover:text-text-primary';

const reviewText = (statements: string[]) => statements.map(statement => `${statement};`).join('\n\n');
const splitNames = (text: string) => text.split(',').map(name => name.trim()).filter(Boolean);

export function StructureEditor({ tabId, connectionId, tableName, database, engine, structure, create = false }: StructureEditorProps) {
  const { triggerRefresh, updateTab } = useDatabaseStore();
  const sidebarItems = useDatabaseStore(state => state.sidebarItems[connectionId]);
  const [, rerender] = useReducer((count: number) => count + 1, 0);
  // Bumped by Discard, so a fresh draft is made even when the structure did not change.
  const [generation, setGeneration] = useState(0);
  const entry: StructureDraftEntry = useMemo(() => {
    // Keep edits made earlier in this session, even if the table was read again since.
    const existing = getStructureDraft(tabId);
    if (existing) return existing;
    const fresh: StructureDraftEntry = create
      ? { base: emptyTable(), draft: newTableDraft(engine), create: { schema: engine === 'Postgres' ? 'public' : engine === 'DuckDb' ? 'main' : '', name: '' } }
      : { base: structure ?? emptyTable(), draft: draftFromStructure(structure ?? emptyTable()) };
    setStructureDraft(tabId, fresh);
    return fresh;
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tabId, structure, create, engine, generation]);
  const { base, draft } = entry;
  const changes = changesFromDraft(base, draft);
  const spec: CreateTable | null = entry.create ? createTableFromDraft(entry.create.schema, entry.create.name, draft) : null;
  const changesKey = JSON.stringify(spec ?? changes);
  const pending = spec ? 1 : changes.length;
  // The preview, with the changes it was made from: a preview for older edits is never used.
  const [planned, setPlanned] = useState<{ key: string; plan: StructurePlan | null; error: string | null } | null>(null);
  const current = planned?.key === changesKey ? planned : null;
  const plan = current?.plan ?? null;
  const planError = current?.error ?? null;
  const [applyError, setApplyError] = useState<string | null>(null);
  const [applying, setApplying] = useState(false);
  // A new table can have anything the engine allows in CREATE TABLE.
  const can = (kind: Parameters<typeof structureEditSupport>[1]) => structureEditSupport(engine, spec ? 'create_table' : kind);
  const update = (edit: () => void) => {
    edit();
    setApplyError(null);
    rerender();
  };
  const outdated = !spec && !!structure && JSON.stringify(base) !== JSON.stringify(structure);
  const rowContext = rowDraftContext(connectionId, database, tableName);
  const rowEditsPending = (getSessionChanges(rowContext)?.size ?? 0) > 0;

  useEffect(() => {
    if (!pending) {
      setPlanned(null);
      return;
    }
    let cancelled = false;
    const timer = setTimeout(() => {
      const changeSet: StructureChangeSet = { table: tableName, base: '', changes };
      (spec ? invoke<StructurePlan>('plan_create_table', { connectionId, spec })
        : invoke<StructurePlan>('plan_structure_changes', { connectionId, changeSet }))
        .then(result => { if (!cancelled) setPlanned({ key: changesKey, plan: result, error: null }); })
        .catch(error => { if (!cancelled) setPlanned({ key: changesKey, plan: null, error: String(error) }); });
    }, 300);
    return () => { cancelled = true; clearTimeout(timer); };
    // `changesKey` stands for `changes`, which is rebuilt on every render.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [changesKey, connectionId, tableName]);

  const reload = () => {
    setStructureDraft(tabId, null);
    setApplyError(null);
    setGeneration(count => count + 1);
    if (spec) return;
    tableStructureCache.invalidate(connectionId);
    updateTab(tabId, { tableStructure: undefined });
  };

  const apply = async () => {
    if (!plan) return;
    if (spec) {
      setApplying(true);
      setApplyError(null);
      try {
        const created = await invokeWithExecutionPolicy<string>('create_table', connectionId, database,
          { kind: 'create_table', payload: spec }, { spec }, reviewText(plan.statements));
        setStructureDraft(tabId, null);
        updateTab(tabId, { type: 'table', tableName: created, title: tableDisplayName(created, engine), viewMode: 'structure', tableStructure: undefined });
        triggerRefresh(true);
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        if (message !== 'Execution cancelled') setApplyError(message);
        setApplying(false);
      }
      return;
    }
    if ((getSessionChanges(rowContext)?.size ?? 0) > 0) {
      setApplyError('Save or discard the row changes in this table first.');
      return;
    }
    if (plan.drops.length && await requestReview({
      title: `Drop from ${tableDisplayName(tableName, engine)}?`,
      description: `This permanently removes the ${plan.drops.join(', ')}. Data in dropped columns cannot be recovered.`,
      details: reviewText(plan.statements),
      actions: [{ id: 'drop', label: 'Drop and apply', destructive: true }],
    }) !== 'drop') return;
    setApplying(true);
    setApplyError(null);
    try {
      const fingerprint = await invoke<string>('structure_fingerprint', { structure: base });
      const changeSet: StructureChangeSet = { table: tableName, base: fingerprint, changes };
      await invokeWithExecutionPolicy('apply_structure_changes', connectionId, database,
        { kind: 'structure_changes', payload: changeSet }, { changeSet }, reviewText(plan.statements));
      setStructureDraft(tabId, null);
      tableStructureCache.invalidate(connectionId);
      updateTab(tabId, { tableStructure: undefined });
      triggerRefresh(true);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      if (message !== 'Execution cancelled') setApplyError(message);
    } finally {
      setApplying(false);
    }
  };

  const columns = draft.columns;
  const columnNames = columns.filter(column => !column.dropped && column.name).map(column => column.name);
  const tables = (sidebarItems ?? []).filter(item => item.item_type === 'Table')
    .map(item => sidebarTableName(item.name, item.schema, engine));
  const typeList = `structure-types-${tabId}`;
  const tableList = `structure-tables-${tabId}`;

  const columnRow = (column: DraftColumn) => {
    const original = column.original;
    const renameReason = original ? unavailableReason(engine, 'rename_column') : null;
    const alterReason = original ? original.locked || unavailableReason(engine, 'alter_column') : null;
    const commentReason = engine === 'Sqlite' ? 'SQLite has no column comments.'
      : engine === 'MySql' && original?.locked ? original.locked : alterReason;
    const dropReason = original ? unavailableReason(engine, 'drop_column') : null;
    const keyReason = spec ? null : unavailableReason(engine, 'set_primary_key');
    const identityReason = engine === 'DuckDb' ? 'DuckDB numbers rows with a sequence, which SqlMate cannot create yet.' : null;
    const disabled = column.dropped || applying;
    const label = column.name || 'new column';
    const setDefault = (value: DraftDefault) => update(() => { column.default = value; });
    return (
      <tr key={column.key} className={cn('align-top', column.dropped && 'opacity-50 line-through', !original && 'bg-green-500/5')}>
        <td className="px-2 py-1.5 text-center">
          <input type="checkbox" aria-label={`Primary key: ${label}`} checked={column.primaryKey}
            disabled={disabled || !!keyReason} title={keyReason ?? 'Part of the primary key'}
            onChange={event => update(() => { column.primaryKey = event.target.checked; })} />
        </td>
        <td className="px-2 py-1.5">
          <input className={cn(field, 'font-mono', original && column.name !== original.name && changed)} value={column.name}
            aria-label={`Name of ${label}`} placeholder="column_name" disabled={disabled || !!renameReason} title={renameReason ?? undefined}
            onChange={event => update(() => { column.name = event.target.value; })} />
        </td>
        <td className="px-2 py-1.5">
          <input className={cn(field, 'font-mono', original && column.data_type !== liveType(original) && changed)} value={column.data_type}
            list={typeList} aria-label={`Type of ${label}`} disabled={disabled || !!alterReason} title={alterReason ?? undefined}
            onChange={event => update(() => { column.data_type = event.target.value; })} />
        </td>
        <td className="px-2 py-1.5 text-center">
          <input type="checkbox" aria-label={`${label} allows NULL`} checked={column.nullable}
            disabled={disabled || !!alterReason} title={alterReason ?? 'Allows NULL'}
            onChange={event => update(() => { column.nullable = event.target.checked; })} />
        </td>
        <td className="px-2 py-1.5">
          <div className="flex gap-1">
            <select className={cn(field, 'w-20 shrink-0', original && column.default.kind !== liveDefault(original).kind && changed)}
              value={column.default.kind} aria-label={`Default of ${label}`} disabled={disabled || !!alterReason} title={alterReason ?? undefined}
              onChange={event => setDefault({ kind: event.target.value as DraftDefault['kind'], text: column.default.text })}>
              <option value="none">None</option>
              <option value="null">NULL</option>
              <option value="literal">Text</option>
              <option value="expression">SQL</option>
            </select>
            {(column.default.kind === 'literal' || column.default.kind === 'expression') && (
              <input className={cn(field, column.default.kind === 'expression' && 'font-mono',
                original && column.default.text !== liveDefault(original).text && changed)}
                value={column.default.text} disabled={disabled || !!alterReason}
                aria-label={column.default.kind === 'literal' ? `Default text of ${label}` : `Default SQL of ${label}`}
                placeholder={column.default.kind === 'literal' ? 'text, quoted for you' : 'now()'}
                onChange={event => setDefault({ kind: column.default.kind, text: event.target.value })} />
            )}
          </div>
        </td>
        {spec && (
          <td className="px-2 py-1.5 text-center">
            <input type="checkbox" aria-label={`${label} is numbered by the database`} checked={column.identity}
              disabled={disabled || !!identityReason} title={identityReason ?? 'Numbered by the database (identity or auto-increment)'}
              onChange={event => update(() => { column.identity = event.target.checked; })} />
          </td>
        )}
        <td className="px-2 py-1.5">
          <input className={cn(field, original && column.comment !== (original.comment ?? '') && changed)} value={column.comment}
            aria-label={`Comment on ${label}`} disabled={disabled || !!commentReason} title={commentReason ?? undefined}
            onChange={event => update(() => { column.comment = event.target.value; })} />
        </td>
        <td className="px-2 py-1.5 text-right">
          {original ? (
            <button type="button" className={iconButton} disabled={applying || !!dropReason}
              title={dropReason ?? (column.dropped ? 'Keep column' : 'Drop column')}
              aria-label={column.dropped ? `Keep ${label}` : `Drop ${label}`}
              onClick={() => update(() => { column.dropped = !column.dropped; })}>
              {column.dropped ? <RotateCcw size={13} /> : <Trash2 size={13} />}
            </button>
          ) : (
            <button type="button" className={iconButton} disabled={applying} title="Remove new column" aria-label={`Remove ${label}`}
              onClick={() => update(() => { draft.columns = draft.columns.filter(item => item !== column); })}>
              <Trash2 size={13} />
            </button>
          )}
        </td>
      </tr>
    );
  };

  const chips = (selected: string[], onChange: (names: string[]) => void, label: string) => (
    <div className="flex flex-wrap gap-1" role="group" aria-label={label}>
      {columnNames.map(name => {
        const position = selected.indexOf(name);
        return (
          <button key={name} type="button" aria-pressed={position >= 0}
            className={cn('rounded border px-1.5 py-0.5 font-mono text-[10px]',
              position >= 0 ? 'border-accent bg-accent/15 text-accent' : 'border-border text-text-muted hover:bg-hover')}
            onClick={() => onChange(position >= 0 ? selected.filter(item => item !== name) : [...selected, name])}>
            {position >= 0 && <span className="mr-1">{position + 1}</span>}{name}
          </button>
        );
      })}
    </div>
  );

  const dropIndexReason = unavailableReason(engine, 'drop_index');
  const dropKeyReason = unavailableReason(engine, 'drop_foreign_key');

  return (
    <div className="flex min-h-0 flex-1 flex-col bg-background">
      <datalist id={typeList}>{typeSuggestions(engine).map(type => <option key={type} value={type} />)}</datalist>
      <datalist id={tableList}>{tables.map(table => <option key={table} value={table}>{tableDisplayName(table, engine)}</option>)}</datalist>
      <div className="min-h-0 flex-1 overflow-auto p-6">
        <div className="mx-auto max-w-6xl space-y-8">
          {entry.create && (
            <section className="flex flex-wrap items-end gap-3">
              {(engine === 'Postgres' || engine === 'DuckDb') && (
                <label className="flex w-48 flex-col gap-1 text-[11px] text-text-secondary">
                  Schema
                  <input className={cn(field, 'font-mono')} value={entry.create.schema}
                    onChange={event => update(() => { entry.create!.schema = event.target.value; })} />
                </label>
              )}
              <label className="flex w-80 flex-col gap-1 text-[11px] text-text-secondary">
                Table name
                <input className={cn(field, 'font-mono')} value={entry.create.name} placeholder="new_table" autoFocus
                  onChange={event => update(() => { entry.create!.name = event.target.value; })} />
              </label>
            </section>
          )}
          {outdated && (
            <div role="status" className="flex items-center justify-between gap-3 rounded border border-amber-500/40 bg-amber-500/10 px-3 py-2 text-xs text-warning-text">
              <span>The table changed since you started editing. Discard your edits to load the current structure.</span>
              <button type="button" className={addButton} onClick={reload}>Discard and reload</button>
            </div>
          )}

          <section>
            <div className="mb-3 flex items-center gap-2 text-text-primary">
              <Package size={18} className="text-accent" />
              <h2 className="text-sm font-semibold uppercase tracking-wider">Columns</h2>
              <span className="ml-1 text-xs text-text-muted">({columnNames.length})</span>
              {can('add_column') && (
                <button type="button" className={cn(addButton, 'ml-auto')} disabled={applying}
                  onClick={() => update(() => { addColumn(draft, defaultColumnType(engine)); })}>
                  <Plus size={12} /> Column
                </button>
              )}
            </div>
            <div className="overflow-hidden rounded-lg border border-border bg-sidebar">
              <table className="w-full border-collapse text-left text-xs">
                <thead>
                  <tr className="border-b border-border bg-surface text-text-secondary">
                    <th className="w-10 px-2 py-2 text-center font-medium"><Key size={12} className="inline text-warning-text" aria-label="Primary key" /></th>
                    <th className="px-2 py-2 font-medium">Name</th>
                    <th className="px-2 py-2 font-medium">Type</th>
                    <th className="w-12 px-2 py-2 text-center font-medium">Null</th>
                    <th className="px-2 py-2 font-medium">Default</th>
                    {spec && <th className="w-14 px-2 py-2 text-center font-medium" title="Numbered by the database">Auto</th>}
                    <th className="px-2 py-2 font-medium">Comment</th>
                    <th className="w-10 px-2 py-2" aria-label="Actions" />
                  </tr>
                </thead>
                <tbody className="divide-y divide-border">{columns.map(columnRow)}</tbody>
              </table>
            </div>
          </section>

          <section>
            <div className="mb-3 flex items-center gap-2 text-text-primary">
              <Hash size={18} className="text-accent" />
              <h2 className="text-sm font-semibold uppercase tracking-wider">Indexes</h2>
              {can('add_index') && (
                <button type="button" className={cn(addButton, 'ml-auto')} disabled={applying}
                  onClick={() => update(() => { addIndex(draft); })}>
                  <Plus size={12} /> Index
                </button>
              )}
            </div>
            <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-sidebar text-xs">
              {draft.indexes.length === 0 && <div className="px-4 py-6 text-center italic text-text-muted">No indexes</div>}
              {draft.indexes.map(index => index.original ? (
                <div key={index.key} className={cn('flex items-center gap-3 px-4 py-2', index.dropped && 'opacity-50 line-through')}>
                  <span className="min-w-0 flex-1 truncate font-mono text-text-primary">{index.name}</span>
                  <span className="min-w-0 flex-1 truncate text-text-secondary">{index.columns.join(', ') || '-'}</span>
                  <span className="w-28 text-text-muted">{index.original.is_primary ? 'PRIMARY' : index.unique ? 'UNIQUE' : ''} {index.original.index_type}</span>
                  <button type="button" className={iconButton}
                    disabled={applying || !!dropIndexReason || !!index.original.is_primary}
                    title={index.original.is_primary ? 'Clear the key boxes above to drop the primary key.' : dropIndexReason ?? (index.dropped ? 'Keep index' : 'Drop index')}
                    aria-label={index.dropped ? `Keep index ${index.name}` : `Drop index ${index.name}`}
                    onClick={() => update(() => { index.dropped = !index.dropped; })}>
                    {index.dropped ? <RotateCcw size={13} /> : <Trash2 size={13} />}
                  </button>
                </div>
              ) : (
                <div key={index.key} className="flex items-start gap-3 bg-green-500/5 px-4 py-2">
                  <input className={cn(field, 'w-48 shrink-0 font-mono')} value={index.name} placeholder="index_name" aria-label="New index name"
                    onChange={event => update(() => { index.name = event.target.value; })} />
                  <div className="min-w-0 flex-1">{chips(index.columns, names => update(() => { index.columns = names; }), 'Columns of the new index, in order')}</div>
                  <label className="flex shrink-0 items-center gap-1 text-text-secondary">
                    <input type="checkbox" checked={index.unique} onChange={event => update(() => { index.unique = event.target.checked; })} /> Unique
                  </label>
                  <button type="button" className={iconButton} title="Remove new index" aria-label="Remove new index"
                    onClick={() => update(() => { draft.indexes = draft.indexes.filter(item => item !== index); })}>
                    <Trash2 size={13} />
                  </button>
                </div>
              ))}
            </div>
          </section>

          <section>
            <div className="mb-3 flex items-center gap-2 text-text-primary">
              <Link2 size={18} className="text-accent" />
              <h2 className="text-sm font-semibold uppercase tracking-wider">Foreign keys</h2>
              {can('add_foreign_key') && (
                <button type="button" className={cn(addButton, 'ml-auto')} disabled={applying}
                  onClick={() => update(() => { addForeignKey(draft); })}>
                  <Plus size={12} /> Foreign key
                </button>
              )}
            </div>
            <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-sidebar text-xs">
              {draft.foreignKeys.length === 0 && <div className="px-4 py-6 text-center italic text-text-muted">No foreign keys</div>}
              {draft.foreignKeys.map(key => key.original ? (
                <div key={key.key} className={cn('flex items-center gap-3 px-4 py-2', key.dropped && 'opacity-50 line-through')}>
                  <span className="min-w-0 flex-1 truncate font-mono text-text-primary">{key.name}</span>
                  <span className="min-w-0 flex-[2] truncate text-text-secondary">
                    ({key.columns.join(', ')}) → {tableDisplayName(key.target_table, engine)} ({key.target_columns.join(', ')})
                  </span>
                  <span className="w-44 truncate text-text-muted">
                    {key.on_delete && `ON DELETE ${key.on_delete}`}{key.on_update && key.on_update !== 'NO ACTION' ? ` · ON UPDATE ${key.on_update}` : ''}
                  </span>
                  <button type="button" className={iconButton} disabled={applying || !!dropKeyReason}
                    title={dropKeyReason ?? (key.dropped ? 'Keep foreign key' : 'Drop foreign key')}
                    aria-label={key.dropped ? `Keep foreign key ${key.name}` : `Drop foreign key ${key.name}`}
                    onClick={() => update(() => { key.dropped = !key.dropped; })}>
                    {key.dropped ? <RotateCcw size={13} /> : <Trash2 size={13} />}
                  </button>
                </div>
              ) : (
                <div key={key.key} className="space-y-2 bg-green-500/5 px-4 py-2">
                  <div className="flex items-center gap-2">
                    <input className={cn(field, 'w-48 shrink-0 font-mono')} value={key.name} placeholder="fk_name" aria-label="New foreign key name"
                      onChange={event => update(() => { key.name = event.target.value; })} />
                    <input className={cn(field, 'font-mono')} value={key.target_table} list={tableList} placeholder="Referenced table"
                      aria-label="Table the new foreign key refers to" onChange={event => update(() => { key.target_table = event.target.value; })} />
                    <input className={cn(field, 'font-mono')} value={key.target_columns.join(', ')} placeholder="Referenced columns, such as id"
                      aria-label="Referenced columns, separated by commas" onChange={event => update(() => { key.target_columns = splitNames(event.target.value); })} />
                    <button type="button" className={iconButton} title="Remove new foreign key" aria-label="Remove new foreign key"
                      onClick={() => update(() => { draft.foreignKeys = draft.foreignKeys.filter(item => item !== key); })}>
                      <Trash2 size={13} />
                    </button>
                  </div>
                  <div className="flex items-center gap-3">
                    <div className="min-w-0 flex-1">{chips(key.columns, names => update(() => { key.columns = names; }), 'Columns of the new foreign key, in order')}</div>
                    {(['on_delete', 'on_update'] as const).map(event => (
                      <label key={event} className="flex shrink-0 items-center gap-1 text-text-secondary">
                        {event === 'on_delete' ? 'On delete' : 'On update'}
                        <select className={cn(field, 'w-28')} value={key[event] ?? ''}
                          onChange={change => update(() => { key[event] = change.target.value || null; })}>
                          <option value="">Default</option>
                          {ACTIONS.map(action => <option key={action} value={action}>{action}</option>)}
                        </select>
                      </label>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          </section>

          {!spec && base.constraints.length > 0 && (
            <section>
              <div className="mb-3 flex items-center gap-2 text-text-primary">
                <ShieldAlert size={18} className="text-accent" />
                <h2 className="text-sm font-semibold uppercase tracking-wider">Constraints</h2>
              </div>
              <div className="divide-y divide-border overflow-hidden rounded-lg border border-border bg-sidebar text-xs">
                {base.constraints.map(constraint => (
                  <div key={constraint.name} className="flex gap-3 px-4 py-2">
                    <span className="flex-1 truncate font-mono text-text-primary">{constraint.name}</span>
                    <span className="w-32 text-text-secondary">{constraint.constraint_type}</span>
                    <span className="flex-1 truncate font-mono text-[10px] text-text-muted">{constraint.definition || '-'}</span>
                  </div>
                ))}
              </div>
            </section>
          )}
        </div>
      </div>

      {pending > 0 && (
        <div className="flex h-64 shrink-0 flex-col">
          {!!plan?.warnings.length && (
            <ul className="space-y-0.5 border-t border-amber-500/40 bg-amber-500/10 px-3 py-1.5 text-[11px] text-warning-text">
              {plan.warnings.map(warning => <li key={warning} className="flex items-start gap-1.5"><AlertTriangle size={11} className="mt-0.5 shrink-0" />{warning}</li>)}
            </ul>
          )}
          <div className="min-h-0 flex-1">
            <PendingChanges
              statements={plan?.statements ?? []}
              changeCount={pending}
              noun={spec ? 'new table' : 'structure change'}
              note={spec ? 'The SQL below is exactly what will run when you create the table.' : 'The SQL below is exactly what will run when you apply.'}
              commitLabel={spec ? 'Create table' : 'Apply'}
              onCommit={apply}
              onDiscard={reload}
              isCommitting={applying}
              error={applyError}
              disabledReason={rowEditsPending ? 'Save or discard the row changes in this table first.' : planError}
            />
          </div>
        </div>
      )}
    </div>
  );
}
