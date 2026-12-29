import { useEffect, useMemo, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ChevronDown, ChevronRight, Copy, FileJson, Pencil, Plus, RotateCcw, Trash2 } from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';
import { TREE_FIRST, pathKey, shellText, treeRows, type PageDocuments, type TreeRow, type TreeState, type TypeTag } from '../utils/bsonView';
import { cellDisplay, type ViewRow } from '../utils/documentTabs';
import { Placeholder } from './DocumentJsonView';
import { DocumentValueInput } from './DocumentValueInput';
import { NEW_FIELD_TYPES, defaultValue, isEditable } from '../utils/documentDrafts';

const ROW_HEIGHT = 22;
const INDENT = 16;

const EMPTY: TreeState = { expanded: new Set(), shown: new Map(), full: new Set() };

type Flat =
  | { type: 'root'; key: string; index: number }
  | { type: 'placeholder'; key: string; index: number }
  | { type: 'tree'; key: string; index: number; row: TreeRow }
  | { type: 'add'; key: string; index: number; parent: string[]; array: boolean; depth: number };

/** Editing in the tree. Paths are as the tree has them: array positions as text. */
export interface TreeEditing {
  /** Why a document cannot be cloned or deleted, or null when it can. */
  reason: (index: number) => string | null;
  /** Why a document's fields cannot be changed, or null when they can. */
  fieldReason: (index: number) => string | null;
  /** Why a field cannot be changed, or null. */
  pathReason: (path: string[]) => string | null;
  deleted: (index: number) => boolean;
  /** Paths with unsaved values, as `pathKey` writes them. */
  changed: (index: number) => ReadonlySet<string>;
  onSetValue: (index: number, path: string[], value: unknown) => void;
  onRemove: (index: number, path: string[]) => void;
  /** Returns false when the rename was refused. */
  onRename: (index: number, path: string[], to: string) => boolean;
  onAdd: (index: number, parent: string[], name: string, value: unknown) => boolean;
  onEditDocument: (index: number) => void;
  onCloneDocument: (index: number) => void;
  onDeleteDocument: (index: number) => void;
  onRestoreDocument: (index: number) => void;
}

/** Asked for by a double-click in the grid: open this document at this top-level field. */
export interface TreeFocus {
  index: number;
  field: string;
  /** Changes on every request, so the same field can be asked for twice. */
  nonce: number;
}

interface DocumentTreeViewProps {
  label: string;
  rows: ViewRow[];
  documents: PageDocuments | null;
  first: number;
  opening: ReadonlySet<number>;
  onOpenStub: (index: number) => void;
  focus: TreeFocus | null;
  editing?: TreeEditing;
}

function tone(kind: TypeTag): string {
  switch (kind) {
    case 'String': return 'text-text-primary';
    case 'Int32': case 'Int64': case 'Double': case 'Decimal128': return 'tabular-nums text-warning-text';
    case 'Boolean': return 'text-accent';
    case 'Date': return 'tabular-nums text-success-text';
    case 'Null': return 'text-text-muted';
    default: return 'text-text-secondary';
  }
}

const linkButton = 'shrink-0 rounded px-1 text-[11px] text-accent hover:bg-accent/10 focus:outline-none focus-visible:ring-1 focus-visible:ring-accent';
const iconButton = 'shrink-0 rounded p-0.5 text-text-muted hover:bg-accent/10 hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:pointer-events-none disabled:opacity-30';

/** A new field's name and type, under an object or at the end of an array. */
const AddField = ({ array, onAdd, onCancel }: { array: boolean; onAdd: (name: string, type: string) => boolean; onCancel: () => void }) => {
  const [name, setName] = useState('');
  const [type, setType] = useState('String');
  const submit = () => { if (onAdd(name, type)) onCancel(); };
  return (
    <form className="flex items-center gap-1" onSubmit={event => { event.preventDefault(); submit(); }}
      onKeyDown={event => { if (event.key === 'Escape') onCancel(); }}>
      {!array && (
        <input autoFocus aria-label="New field name" placeholder="field name" value={name} onChange={event => setName(event.target.value)} spellCheck={false}
          className="h-5 w-40 rounded border border-accent bg-background px-1 text-[11px] text-text-primary focus:outline-none" />
      )}
      <select aria-label="New field type" autoFocus={array} value={type} onChange={event => setType(event.target.value)}
        className="h-5 rounded border border-border bg-background px-0.5 text-[10px] text-text-secondary focus:border-accent focus:outline-none">
        {NEW_FIELD_TYPES.map(option => <option key={option} value={option}>{option}</option>)}
      </select>
      <button type="submit" className={linkButton}>{array ? 'Add item' : 'Add field'}</button>
      <button type="button" className={linkButton} onClick={onCancel}>Cancel</button>
    </form>
  );
};

/** A field's new name, in place. */
const RenameField = ({ name, onRename, onCancel }: { name: string; onRename: (to: string) => boolean; onCancel: () => void }) => {
  const [to, setTo] = useState(name);
  return (
    <input autoFocus aria-label={`New name for ${name}`} value={to} spellCheck={false} onChange={event => setTo(event.target.value)}
      onFocus={event => event.currentTarget.select()}
      onKeyDown={event => {
        if (event.key === 'Enter') { event.preventDefault(); if (to === name || onRename(to)) onCancel(); }
        if (event.key === 'Escape') { event.preventDefault(); onCancel(); }
      }}
      onBlur={() => { if (to === name || onRename(to)) onCancel(); }}
      className="h-5 w-40 shrink-0 rounded border border-accent bg-background px-1 text-[11px] text-accent focus:outline-none" />
  );
};

/** The page's documents as a tree: one root per document, open; fields 25 at a time per level. */
export const DocumentTreeView = ({ label, rows, documents, first, opening, onOpenStub, focus, editing }: DocumentTreeViewProps) => {
  const appearance = useDatabaseStore(state => state.appearanceSettings.dataTable);
  const scrollRef = useRef<HTMLDivElement>(null);
  const [collapsed, setCollapsed] = useState<ReadonlySet<number>>(new Set());
  const [trees, setTrees] = useState<ReadonlyMap<number, TreeState>>(new Map());
  const [pending, setPending] = useState<{ index: number; field: string } | null>(null);
  /** The value or name being edited, or the level a field is being added to: `index:pathKey`. */
  const [active, setActive] = useState<{ kind: 'value' | 'name' | 'add'; index: number; key: string; path: string[]; array?: boolean } | null>(null);

  const update = (index: number, change: (state: TreeState) => TreeState) =>
    setTrees(current => new Map(current).set(index, change(current.get(index) ?? EMPTY)));

  const toggle = <T,>(set: ReadonlySet<T>, value: T) => {
    const next = new Set(set);
    if (!next.delete(value)) next.add(value);
    return next;
  };

  const flat = useMemo<Flat[]>(() => {
    const items: Flat[] = [];
    rows.forEach((_, index) => {
      items.push({ type: 'root', key: `${index}:root`, index });
      if (collapsed.has(index)) return;
      const doc = documents?.documents.get(index);
      if (!doc) {
        items.push({ type: 'placeholder', key: `${index}:placeholder`, index });
        return;
      }
      const adding = active?.kind === 'add' && active.index === index ? active : null;
      if (adding && adding.path.length === 0) items.push({ type: 'add', key: `${index}:add:root`, index, parent: [], array: false, depth: 0 });
      for (const row of treeRows(doc, trees.get(index) ?? EMPTY)) {
        items.push({ type: 'tree', key: `${index}:${row.type}:${row.key}`, index, row });
        if (adding && row.type === 'field' && row.key === adding.key && adding.path.length > 0) {
          items.push({ type: 'add', key: `${index}:add:${row.key}`, index, parent: adding.path, array: !!adding.array, depth: row.depth + 1 });
        }
      }
    });
    return items;
  }, [rows, documents, collapsed, trees, active]);

  const virtualizer = useVirtualizer({
    count: flat.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 20,
  });

  useEffect(() => {
    if (!focus) return;
    setCollapsed(current => {
      const next = new Set(current);
      next.delete(focus.index);
      return next;
    });
    const key = pathKey([focus.field]);
    setTrees(current => {
      const state = current.get(focus.index) ?? EMPTY;
      return new Map(current).set(focus.index, { ...state, expanded: new Set(state.expanded).add(key) });
    });
    setPending({ index: focus.index, field: focus.field });
  }, [focus]);

  // Scroll to the asked-for field once its document has loaded, showing more fields if it is past the first ones.
  useEffect(() => {
    if (!pending) return;
    const key = `${pending.index}:field:${pathKey([pending.field])}`;
    const at = flat.findIndex(item => item.key === key);
    if (at >= 0) {
      virtualizer.scrollToIndex(at, { align: 'start' });
      setPending(null);
      return;
    }
    if (!documents) return;
    const doc = documents.documents.get(pending.index);
    const position = doc ? Object.keys(doc).indexOf(pending.field) : -1;
    const shown = (trees.get(pending.index) ?? EMPTY).shown.get(pathKey([])) ?? TREE_FIRST;
    if (position < 0 || position < shown) {
      setPending(null);
      return;
    }
    update(pending.index, state => ({ ...state, shown: new Map(state.shown).set(pathKey([]), position + 1) }));
  }, [pending, flat, documents, trees, virtualizer]);

  /** The value at a tree path of a document, whose array positions are text. */
  const valueAt = (index: number, path: string[]) => {
    let value: unknown = documents?.documents.get(index);
    for (const part of path) value = Array.isArray(value) ? value[Number(part)] : (value as Record<string, unknown> | undefined)?.[part];
    return value;
  };

  const startAdd = (index: number, path: string[], key: string, array: boolean) => {
    if (path.length > 0) update(index, state => ({ ...state, expanded: new Set(state.expanded).add(key) }));
    setCollapsed(current => {
      const next = new Set(current);
      next.delete(index);
      return next;
    });
    setActive({ kind: 'add', index, key, path, array });
  };

  const render = (item: Flat) => {
    const row = rows[item.index];
    const reason = editing ? editing.reason(item.index) : 'This view cannot edit documents.';
    const fieldReason = editing ? editing.fieldReason(item.index) : reason;
    const deleted = editing?.deleted(item.index) ?? false;
    if (item.type === 'root') {
      const doc = documents?.documents.get(item.index);
      const open = !collapsed.has(item.index);
      const id = doc && '_id' in doc ? shellText(doc._id) : cellDisplay(row.fields.find(cell => cell.name === '_id')).text;
      const fields = doc ? Object.keys(doc).length : row.fields.length + row.omitted;
      const number = first + item.index;
      return (
        <div role="treeitem" aria-level={1} aria-expanded={open} aria-selected={false}
          className={`group flex h-[22px] items-center gap-1.5 px-2 ${item.index > 0 ? 'border-t border-border' : ''} ${deleted ? 'bg-red-500/10' : ''}`}>
          <button type="button" aria-label={`${open ? 'Collapse' : 'Expand'} document ${number}`}
            onClick={() => setCollapsed(current => toggle(current, item.index))} className="shrink-0 text-text-muted hover:text-text-primary">
            {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </button>
          <span className="shrink-0 tabular-nums text-text-muted">#{number.toLocaleString('en-US')}</span>
          <span className={`min-w-0 truncate text-text-secondary ${deleted ? 'line-through' : ''}`}>_id: {id}</span>
          <span className="shrink-0 text-text-muted">{`{} ${fields.toLocaleString('en-US')} ${fields === 1 ? 'field' : 'fields'}`}</span>
          {deleted && <span className="shrink-0 rounded border border-red-500/40 px-1 text-[10px] text-danger-text">Deleted when you save</span>}
          {editing && doc && (
            <span className="ml-auto flex shrink-0 items-center gap-0.5 opacity-60 group-hover:opacity-100 group-focus-within:opacity-100">
              {deleted ? (
                <button type="button" className={linkButton} onClick={() => editing.onRestoreDocument(item.index)}><RotateCcw size={11} className="mr-1 inline" />Keep</button>
              ) : (
                <>
                  <button type="button" className={iconButton} disabled={!!fieldReason} title={fieldReason ?? 'Add a field'} aria-label={`Add a field to document ${number}`}
                    onClick={() => startAdd(item.index, [], pathKey([]), false)}><Plus size={12} /></button>
                  <button type="button" className={iconButton} disabled={!!fieldReason} title={fieldReason ?? 'Edit as JSON'} aria-label={`Edit document ${number} as JSON`}
                    onClick={() => editing.onEditDocument(item.index)}><FileJson size={12} /></button>
                  <button type="button" className={iconButton} disabled={!!reason} title={reason ?? 'Clone'} aria-label={`Clone document ${number}`}
                    onClick={() => editing.onCloneDocument(item.index)}><Copy size={12} /></button>
                  <button type="button" className={iconButton} disabled={!!reason} title={reason ?? 'Delete'} aria-label={`Delete document ${number}`}
                    onClick={() => editing.onDeleteDocument(item.index)}><Trash2 size={12} /></button>
                </>
              )}
            </span>
          )}
        </div>
      );
    }
    if (item.type === 'add') {
      return (
        <div className="flex h-[22px] items-center" style={{ paddingLeft: INDENT * (item.depth + 1) + 27 }}>
          <AddField array={item.array} onCancel={() => setActive(null)}
            onAdd={(name, type) => !!editing && editing.onAdd(item.index, item.parent, name, defaultValue(type))} />
        </div>
      );
    }
    if (item.type === 'placeholder') {
      return (
        <div className="py-0.5 pr-2 text-[11px]" style={{ paddingLeft: INDENT + 22 }}>
          <Placeholder row={row} documents={documents} opening={opening} onOpenStub={onOpenStub} index={item.index} />
        </div>
      );
    }
    const tree = item.row;
    const indent = { paddingLeft: INDENT * (tree.depth + 1) + 8 };
    if (tree.type === 'more') {
      return (
        <div className="flex h-[22px] items-center" style={{ paddingLeft: INDENT * (tree.depth + 1) + 27 }}>
          <button type="button" className={linkButton}
            onClick={() => update(item.index, state => ({ ...state, shown: new Map(state.shown).set(tree.key, (state.shown.get(tree.key) ?? TREE_FIRST) + tree.next) }))}>
            Show {tree.next.toLocaleString('en-US')} more of {tree.remaining.toLocaleString('en-US')}
          </button>
        </div>
      );
    }
    const whole = (trees.get(item.index) ?? EMPTY).full.has(tree.key);
    const long = !tree.expandable && tree.text.length > 80;
    const blocked = fieldReason ?? (deleted ? 'Deleted when you save.' : null) ?? editing?.pathReason(tree.path) ?? null;
    const parentValue = valueAt(item.index, tree.path.slice(0, -1));
    const inArray = Array.isArray(parentValue);
    const value = valueAt(item.index, tree.path);
    const canEditValue = !blocked && !tree.expandable && isEditable(value);
    const editingValue = active?.kind === 'value' && active.index === item.index && active.key === tree.key;
    const renaming = active?.kind === 'name' && active.index === item.index && active.key === tree.key;
    const changed = editing?.changed(item.index).has(tree.key) ?? false;
    const label = `${tree.path.join('.')} of document ${first + item.index}`;
    return (
      <div role="treeitem" aria-level={tree.depth + 2} aria-expanded={tree.expandable ? tree.expanded : undefined} aria-selected={false}
        className={`group flex min-w-0 gap-1.5 pr-2 hover:bg-accent/5 ${whole ? 'items-start py-0.5' : 'h-[22px] items-center'} ${changed ? 'bg-amber-500/15' : ''}`} style={indent}>
        {tree.expandable ? (
          <button type="button" aria-label={`${tree.expanded ? 'Collapse' : 'Expand'} ${tree.name}`}
            onClick={() => update(item.index, state => ({ ...state, expanded: toggle(state.expanded, tree.key) }))}
            className="shrink-0 text-text-muted hover:text-text-primary">
            {tree.expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </button>
        ) : <span className="w-[13px] shrink-0" />}
        {renaming && editing ? (
          <RenameField name={tree.name} onCancel={() => setActive(null)} onRename={to => editing.onRename(item.index, tree.path, to)} />
        ) : (
          <span className="shrink-0 text-accent"
            onDoubleClick={() => { if (!blocked && !inArray) setActive({ kind: 'name', index: item.index, key: tree.key, path: tree.path }); }}>{tree.name}</span>
        )}
        <span className="shrink-0 text-text-muted">:</span>
        {editingValue && editing ? (
          <DocumentValueInput value={value} type={tree.kind} label={label} onCancel={() => setActive(null)}
            onCommit={next => { setActive(null); editing.onSetValue(item.index, tree.path, next); }} />
        ) : (
          <span title={whole ? undefined : tree.text.slice(0, 2_000)}
            onDoubleClick={() => { if (canEditValue) setActive({ kind: 'value', index: item.index, key: tree.key, path: tree.path }); }}
            className={`min-w-0 flex-1 select-text ${whole ? 'whitespace-pre-wrap break-all' : 'truncate'} ${tone(tree.kind)}`}>{tree.text}</span>
        )}
        {!editingValue && (tree.cut || whole || long) && (
          <button type="button" className={linkButton}
            onClick={() => update(item.index, state => ({ ...state, full: toggle(state.full, tree.key) }))}>{whole ? 'Show less' : 'Show all'}</button>
        )}
        {editing && !editingValue && !renaming && !blocked && (
          <span className="flex shrink-0 items-center gap-0.5 opacity-0 group-hover:opacity-100 group-focus-within:opacity-100">
            {canEditValue && (
              <button type="button" className={iconButton} title="Edit value" aria-label={`Edit ${label}`}
                onClick={() => setActive({ kind: 'value', index: item.index, key: tree.key, path: tree.path })}><Pencil size={11} /></button>
            )}
            {!inArray && (
              <button type="button" className={iconButton} title="Rename field" aria-label={`Rename ${label}`}
                onClick={() => setActive({ kind: 'name', index: item.index, key: tree.key, path: tree.path })}><span className="px-0.5 text-[10px]">Aa</span></button>
            )}
            {tree.expandable && (
              <button type="button" className={iconButton} title={tree.kind === 'Array' ? 'Add an item' : 'Add a field'} aria-label={`Add to ${label}`}
                onClick={() => startAdd(item.index, tree.path, tree.key, tree.kind === 'Array')}><Plus size={11} /></button>
            )}
            <button type="button" className={iconButton} title={inArray ? 'Remove item' : 'Remove field'} aria-label={`Remove ${label}`}
              onClick={() => editing.onRemove(item.index, tree.path)}><Trash2 size={11} /></button>
          </span>
        )}
        <span className="shrink-0 text-[10px] text-text-muted" title={blocked ?? undefined}>{tree.kind}</span>
      </div>
    );
  };

  return (
    <div ref={scrollRef} role="tree" aria-label={label} aria-busy={documents === null}
      className="min-h-0 flex-1 overflow-auto py-1 font-mono" style={{ fontSize: `${appearance.fontSize}px` }}>
      <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
        {virtualizer.getVirtualItems().map(virtual => (
          <div key={flat[virtual.index].key} data-index={virtual.index} ref={virtualizer.measureElement} className="absolute left-0 top-0 w-full"
            style={{ transform: `translateY(${virtual.start}px)` }}>
            {render(flat[virtual.index])}
          </div>
        ))}
      </div>
    </div>
  );
};
