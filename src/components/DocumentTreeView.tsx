import { useEffect, useMemo, useRef, useState } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { ChevronDown, ChevronRight } from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';
import { TREE_FIRST, pathKey, shellText, treeRows, type PageDocuments, type TreeRow, type TreeState, type TypeTag } from '../utils/bsonView';
import { cellDisplay, type ViewRow } from '../utils/documentTabs';
import { Placeholder } from './DocumentJsonView';

const ROW_HEIGHT = 22;
const INDENT = 16;

const EMPTY: TreeState = { expanded: new Set(), shown: new Map(), full: new Set() };

type Flat =
  | { type: 'root'; key: string; index: number }
  | { type: 'placeholder'; key: string; index: number }
  | { type: 'tree'; key: string; index: number; row: TreeRow };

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

/** The page's documents as a tree: one root per document, open; fields 25 at a time per level. */
export const DocumentTreeView = ({ label, rows, documents, first, opening, onOpenStub, focus }: DocumentTreeViewProps) => {
  const appearance = useDatabaseStore(state => state.appearanceSettings.dataTable);
  const scrollRef = useRef<HTMLDivElement>(null);
  const [collapsed, setCollapsed] = useState<ReadonlySet<number>>(new Set());
  const [trees, setTrees] = useState<ReadonlyMap<number, TreeState>>(new Map());
  const [pending, setPending] = useState<{ index: number; field: string } | null>(null);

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
      for (const row of treeRows(doc, trees.get(index) ?? EMPTY)) items.push({ type: 'tree', key: `${index}:${row.type}:${row.key}`, index, row });
    });
    return items;
  }, [rows, documents, collapsed, trees]);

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

  const render = (item: Flat) => {
    const row = rows[item.index];
    if (item.type === 'root') {
      const doc = documents?.documents.get(item.index);
      const open = !collapsed.has(item.index);
      const id = doc && '_id' in doc ? shellText(doc._id) : cellDisplay(row.fields.find(cell => cell.name === '_id')).text;
      const fields = doc ? Object.keys(doc).length : row.fields.length + row.omitted;
      return (
        <div role="treeitem" aria-level={1} aria-expanded={open} aria-selected={false}
          className={`flex h-[22px] items-center gap-1.5 px-2 ${item.index > 0 ? 'border-t border-border' : ''}`}>
          <button type="button" aria-label={`${open ? 'Collapse' : 'Expand'} document ${first + item.index}`}
            onClick={() => setCollapsed(current => toggle(current, item.index))} className="shrink-0 text-text-muted hover:text-text-primary">
            {open ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </button>
          <span className="shrink-0 tabular-nums text-text-muted">#{(first + item.index).toLocaleString('en-US')}</span>
          <span className="min-w-0 truncate text-text-secondary">_id: {id}</span>
          <span className="shrink-0 text-text-muted">{`{} ${fields.toLocaleString('en-US')} ${fields === 1 ? 'field' : 'fields'}`}</span>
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
    return (
      <div role="treeitem" aria-level={tree.depth + 2} aria-expanded={tree.expandable ? tree.expanded : undefined} aria-selected={false}
        className={`flex min-w-0 gap-1.5 pr-2 hover:bg-accent/5 ${whole ? 'items-start py-0.5' : 'h-[22px] items-center'}`} style={indent}>
        {tree.expandable ? (
          <button type="button" aria-label={`${tree.expanded ? 'Collapse' : 'Expand'} ${tree.name}`}
            onClick={() => update(item.index, state => ({ ...state, expanded: toggle(state.expanded, tree.key) }))}
            className="shrink-0 text-text-muted hover:text-text-primary">
            {tree.expanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
          </button>
        ) : <span className="w-[13px] shrink-0" />}
        <span className="shrink-0 text-accent">{tree.name}</span>
        <span className="shrink-0 text-text-muted">:</span>
        <span title={whole ? undefined : tree.text.slice(0, 2_000)}
          className={`min-w-0 flex-1 select-text ${whole ? 'whitespace-pre-wrap break-all' : 'truncate'} ${tone(tree.kind)}`}>{tree.text}</span>
        {(tree.cut || whole || long) && (
          <button type="button" className={linkButton}
            onClick={() => update(item.index, state => ({ ...state, full: toggle(state.full, tree.key) }))}>{whole ? 'Show less' : 'Show all'}</button>
        )}
        <span className="shrink-0 text-[10px] text-text-muted">{tree.kind}</span>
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
