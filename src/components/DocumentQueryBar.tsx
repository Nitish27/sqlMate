import { type KeyboardEvent } from 'react';
import { ListFilter, Play, RotateCcw, Square } from 'lucide-react';
import { PAGE_SIZES, type PageSize } from '../utils/documentTabs';

export interface QueryDraft {
  filter: string;
  sort: string;
  projection: string;
}

interface DocumentQueryBarProps {
  draft: QueryDraft;
  pageSize: PageSize;
  busy: boolean;
  error: string | null;
  conditionsOpen: boolean;
  onToggleConditions: () => void;
  onChange: (draft: QueryDraft) => void;
  onPageSize: (size: PageSize) => void;
  onFind: () => void;
  onStop: () => void;
  onReset: () => void;
}

const box = 'h-7 min-w-0 rounded border border-border bg-background px-2 font-mono text-xs text-text-primary placeholder:text-text-muted focus:border-accent focus:outline-none';
const button = 'inline-flex h-7 shrink-0 items-center gap-1.5 rounded border border-border px-2 text-xs text-text-secondary hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:pointer-events-none disabled:opacity-40';

const FIELDS: { key: keyof QueryDraft; label: string; placeholder: string; className: string }[] = [
  { key: 'filter', label: 'Filter', placeholder: '{ "status": "active" }', className: 'flex-[3]' },
  { key: 'sort', label: 'Sort', placeholder: '{ "_id": 1 }', className: 'flex-1' },
  { key: 'projection', label: 'Projection', placeholder: '{ "name": 1 }', className: 'flex-1' },
];

/** Filter, Sort and Projection as Extended JSON, the page size, and Find. Enter in a box finds. */
export const DocumentQueryBar = ({ draft, pageSize, busy, error, conditionsOpen, onToggleConditions, onChange, onPageSize, onFind, onStop, onReset }: DocumentQueryBarProps) => {
  const keyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter') {
      event.preventDefault();
      onFind();
    }
  };
  const empty = draft.filter === '' && draft.sort === '' && draft.projection === '';
  return (
    <div className="border-b border-border bg-sidebar px-3 py-2">
      <div className="flex items-center gap-2">
        <button type="button" className={`${button} ${conditionsOpen ? 'border-accent/60 text-accent' : ''}`} aria-pressed={conditionsOpen}
          onClick={onToggleConditions} title="Build the filter from conditions">
          <ListFilter size={11} /><span>Conditions</span>
        </button>
        {FIELDS.map(field => (
          <label key={field.key} className={`flex min-w-0 items-center gap-1.5 ${field.className}`}>
            <span className="shrink-0 text-[11px] text-text-secondary">{field.label}</span>
            <input aria-label={field.label} value={draft[field.key]} placeholder={field.placeholder} spellCheck={false}
              autoComplete="off" autoCorrect="off" autoCapitalize="none"
              aria-invalid={error?.startsWith(`${field.label}:`) || undefined}
              onChange={event => onChange({ ...draft, [field.key]: event.target.value })} onKeyDown={keyDown}
              className={`${box} w-full`} />
          </label>
        ))}
        <select aria-label="Documents per page" value={pageSize} onChange={event => onPageSize(Number(event.target.value) as PageSize)}
          className="h-7 shrink-0 rounded border border-border bg-background px-1.5 text-xs text-text-primary focus:border-accent focus:outline-none">
          {PAGE_SIZES.map(size => <option key={size} value={size}>{size} / page</option>)}
        </select>
        {busy ? (
          <button type="button" className={button} onClick={onStop} title="Stop the find on the server">
            <Square size={11} /><span>Stop</span>
          </button>
        ) : (
          <button type="button" className={button} onClick={onFind} title="Find (Enter)">
            <Play size={11} /><span>Find</span>
          </button>
        )}
        <button type="button" className={button} onClick={onReset} disabled={empty && !error} title="Clear the filter, sort and projection">
          <RotateCcw size={11} /><span>Reset</span>
        </button>
      </div>
      {error && <p role="alert" className="mt-1.5 break-words text-[11px] text-red-300">{error}</p>}
    </div>
  );
};
