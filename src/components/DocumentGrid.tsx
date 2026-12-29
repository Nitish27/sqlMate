import { useMemo, useRef, type KeyboardEvent, type MouseEvent, type ReactNode } from 'react';
import * as ContextMenu from '@radix-ui/react-context-menu';
import { createColumnHelper, getCoreRowModel, useReactTable, type VisibilityState } from '@tanstack/react-table';
import { useVirtualizer } from '@tanstack/react-virtual';
import { useDatabaseStore } from '../store/databaseStore';
import { cellDisplay, type CellTone, type ViewCell, type ViewRow } from '../utils/documentTabs';
import type { TypeTag } from '../utils/bsonView';
import { DocumentValueInput } from './DocumentValueInput';

const HEADER_HEIGHT = 26;
const ROW_HEIGHT = 24;
const ID_WIDTH = 220;
const COLUMN_WIDTH = 180;

const TONES: Record<CellTone, string> = {
  missing: 'italic text-text-muted opacity-70',
  null: 'text-text-muted',
  string: 'text-text-primary',
  number: 'tabular-nums text-warning-text',
  boolean: 'text-accent',
  date: 'tabular-nums text-success-text',
  id: 'text-text-secondary',
  structure: 'text-text-secondary',
  other: 'text-text-secondary',
};

interface GridRow {
  index: number;
  cells: Map<string, ViewCell>;
}

/** A row's unsaved state. */
export interface GridRowState {
  deleted: boolean;
  /** Top-level fields with unsaved values. */
  changed: ReadonlySet<string>;
}

/** The cell being edited in place. */
export interface GridEdit {
  index: number;
  field: string;
  value: unknown;
  type: TypeTag;
}

export type SelectMode = 'only' | 'toggle' | 'range';

interface DocumentGridProps {
  label: string;
  rows: ViewRow[];
  columns: string[];
  hiddenColumns: string[];
  selected: ReadonlySet<number>;
  onSelect: (index: number, mode: SelectMode) => void;
  rowState?: (index: number) => GridRowState | undefined;
  /** Double-click on a value when the documents can be edited: edit it in place. */
  onEdit?: (index: number, field: string) => void;
  editing?: GridEdit | null;
  onCommitEdit?: (value: unknown) => void;
  onCancelEdit?: () => void;
  /** A right-click: the cell the menu acts on. */
  onCellMenu?: (index: number, field: string) => void;
  /** The context menu's items. */
  menu?: ReactNode;
  /** Delete or Backspace on the grid. */
  onDeleteKey?: () => void;
  /** Double-click on an object or array: the tree view opens on that document. */
  onOpenNested?: (index: number, field: string) => void;
  /** Double-click on any other value: the inspector shows it whole. */
  onInspect?: (index: number, field: string) => void;
  /** Shown after a column's name: the sampler's badge. */
  headerBadge?: (field: string) => ReactNode;
}

const columnHelper = createColumnHelper<GridRow>();

const Cell = ({ cell }: { cell: ViewCell | undefined }) => {
  const display = cellDisplay(cell);
  return (
    <>
      <span className={`min-w-0 truncate ${TONES[display.tone]}`}>{display.text}</span>
      {display.tag && <span className="shrink-0 rounded border border-border-strong px-1 text-[9px] leading-[13px] text-text-muted">{display.tag}</span>}
    </>
  );
};

/** One page of documents: a column per top-level field, `_id` pinned left, virtualized both ways. */
const menuClass = 'min-w-[200px] bg-sidebar border border-border-strong rounded-md overflow-hidden p-1 shadow-xl z-[100] animate-in fade-in zoom-in duration-100';

export const DocumentGrid = ({
  label, rows, columns, hiddenColumns, selected, onSelect, onOpenNested, onInspect, headerBadge,
  rowState, onEdit, editing = null, onCommitEdit, onCancelEdit, onCellMenu, menu, onDeleteKey,
}: DocumentGridProps) => {
  const appearance = useDatabaseStore(state => state.appearanceSettings.dataTable);
  const scrollRef = useRef<HTMLDivElement>(null);

  const data = useMemo<GridRow[]>(() => rows.map((row, index) => ({ index, cells: new Map(row.fields.map(cell => [cell.name, cell])) })), [rows]);
  const definitions = useMemo(() => columns.map(name => columnHelper.accessor(row => row.cells.get(name), { id: name, header: name })), [columns]);
  const columnVisibility = useMemo<VisibilityState>(() => Object.fromEntries(hiddenColumns.map(name => [name, false])), [hiddenColumns]);
  const table = useReactTable({
    data,
    columns: definitions,
    state: { columnVisibility, columnPinning: { left: columns.includes('_id') ? ['_id'] : [] } },
    getCoreRowModel: getCoreRowModel(),
  });
  const pinned = table.getLeftVisibleLeafColumns().map(column => column.id);
  const center = table.getCenterVisibleLeafColumns().map(column => column.id);
  const pinnedWidth = pinned.length * ID_WIDTH;

  const rowVirtualizer = useVirtualizer({
    count: data.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => ROW_HEIGHT,
    overscan: 12,
  });
  const columnVirtualizer = useVirtualizer({
    horizontal: true,
    count: center.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: () => COLUMN_WIDTH,
    overscan: 4,
    paddingStart: pinnedWidth,
  });
  const width = columnVirtualizer.getTotalSize();
  const visibleColumns = columnVirtualizer.getVirtualItems();

  const header = (name: string) => (
    <>
      <span className="min-w-0 truncate">{name}</span>
      {headerBadge?.(name)}
    </>
  );

  const keyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if ((event.key === 'Delete' || event.key === 'Backspace') && event.target === event.currentTarget && onDeleteKey) {
      event.preventDefault();
      onDeleteKey();
    }
  };

  const grid = (
    <div ref={scrollRef} role="grid" aria-label={label} aria-rowcount={data.length + 1} aria-colcount={pinned.length + center.length}
      aria-multiselectable tabIndex={0} onKeyDown={keyDown}
      className="min-h-0 flex-1 overflow-auto focus:outline-none"
      style={{ fontFamily: appearance.fontFamily, fontSize: `${appearance.fontSize}px` }}>
      <div className="relative" style={{ width, height: HEADER_HEIGHT + rowVirtualizer.getTotalSize() }}>
        <div role="row" aria-rowindex={1} className="workspace-grid-header sticky top-0 z-20 border-b border-border font-semibold text-text-primary"
          style={{ height: HEADER_HEIGHT, width }}>
          {pinned.map(name => (
            <div key={name} role="columnheader" className="workspace-grid-header sticky left-0 z-30 flex items-center gap-1.5 border-r border-border px-3"
              style={{ width: ID_WIDTH, height: HEADER_HEIGHT }}>{header(name)}</div>
          ))}
          {visibleColumns.map(item => (
            <div key={center[item.index]} role="columnheader" className="absolute top-0 flex items-center gap-1.5 border-r border-border px-3"
              style={{ left: item.start, width: item.size, height: HEADER_HEIGHT }}>{header(center[item.index])}</div>
          ))}
        </div>
        {rowVirtualizer.getVirtualItems().map(item => {
          const row = data[item.index];
          const isSelected = selected.has(row.index);
          const state = rowState?.(row.index);
          const open = (name: string) => {
            const kind = row.cells.get(name)?.kind;
            if (kind === 'Object' || kind === 'Array') onOpenNested?.(row.index, name);
            else if (onEdit && !state?.deleted) onEdit(row.index, name);
            else if (kind !== undefined) onInspect?.(row.index, name);
          };
          const click = (event: MouseEvent) => onSelect(row.index, event.shiftKey ? 'range' : event.metaKey || event.ctrlKey ? 'toggle' : 'only');
          const contextMenu = (name: string) => {
            if (!isSelected) onSelect(row.index, 'only');
            onCellMenu?.(row.index, name);
          };
          const content = (name: string) => (editing && editing.index === row.index && editing.field === name && onCommitEdit && onCancelEdit
            ? <DocumentValueInput value={editing.value} type={editing.type} label={`${name} of document ${row.index + 1}`} onCommit={onCommitEdit} onCancel={onCancelEdit} />
            : <Cell cell={row.cells.get(name)} />);
          const changed = (name: string) => (state?.changed.has(name) ? 'bg-amber-500/15' : '');
          return (
            <div key={item.key} role="row" aria-rowindex={item.index + 2} aria-selected={isSelected} onClick={click}
              className={`absolute left-0 cursor-default border-b border-border ${isSelected ? 'bg-accent/20' : 'hover:bg-accent/5'} ${state?.deleted ? 'bg-red-500/10 line-through opacity-60' : ''}`}
              title={state?.deleted ? 'Deleted when you save' : undefined}
              style={{ top: HEADER_HEIGHT + item.start, height: ROW_HEIGHT, width }}>
              {pinned.map(name => (
                <div key={name} role="gridcell" onDoubleClick={() => open(name)} onContextMenu={() => contextMenu(name)}
                  className={`sticky left-0 z-10 flex h-full items-center gap-1.5 border-r border-border px-3 ${isSelected ? 'bg-surface-elevated' : 'bg-background'}`}
                  style={{ width: ID_WIDTH }}>
                  {content(name)}
                </div>
              ))}
              {visibleColumns.map(column => {
                const name = center[column.index];
                return (
                  <div key={name} role="gridcell" onDoubleClick={() => open(name)} onContextMenu={() => contextMenu(name)}
                    className={`absolute top-0 flex h-full items-center gap-1.5 border-r border-border px-3 ${changed(name)}`}
                    style={{ left: column.start, width: column.size }}>
                    {content(name)}
                  </div>
                );
              })}
            </div>
          );
        })}
      </div>
    </div>
  );

  if (!menu) return grid;
  return (
    <ContextMenu.Root>
      <ContextMenu.Trigger asChild>{grid}</ContextMenu.Trigger>
      <ContextMenu.Portal>
        <ContextMenu.Content className={menuClass}>{menu}</ContextMenu.Content>
      </ContextMenu.Portal>
    </ContextMenu.Root>
  );
};
