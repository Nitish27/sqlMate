import { useId, type KeyboardEvent } from 'react';
import { Plus, X } from 'lucide-react';
import { FILTER_OPS, TYPE_NAMES, parsePath, pathLabel, sampledType, type FilterCondition, type FilterOp } from '../utils/mongoFilter';
import type { FieldStats } from '../utils/documentTabs';

/** A condition as typed: the field stays the text in the box until the filter is built. */
export interface ConditionDraft {
  id: number;
  field: string;
  op: FilterOp;
  value: string;
}

export const toConditions = (drafts: ConditionDraft[]): FilterCondition[] =>
  drafts.map(draft => ({ path: parsePath(draft.field), op: draft.op, value: draft.value }));

let nextId = 1;
export const newCondition = (): ConditionDraft => ({ id: nextId++, field: '', op: 'eq', value: '' });

interface DocumentFilterRowProps {
  conditions: ConditionDraft[];
  fields: FieldStats[];
  error: string | null;
  /** The Filter box was changed by hand, so the conditions no longer write it. */
  manual: boolean;
  onChange: (conditions: ConditionDraft[]) => void;
  onUseConditions: () => void;
  onFind: () => void;
}

const control = 'h-6 min-w-0 rounded border border-border bg-background px-1.5 text-xs text-text-primary placeholder:text-text-muted focus:border-accent focus:outline-none';
const smallButton = 'inline-flex h-6 shrink-0 items-center gap-1 rounded border border-border px-2 text-[11px] text-text-secondary hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent';

const VALUE_HINTS: Record<string, string> = { one: 'Value', list: 'a, b, c', text: 'Text' };

/**
 * Conditions joined with AND, each a field, an operator and a value. They write the Filter box;
 * values are typed by what the sampler found at the field.
 */
export const DocumentFilterRow = ({ conditions, fields, error, manual, onChange, onUseConditions, onFind }: DocumentFilterRowProps) => {
  const listId = useId();
  const change = (id: number, patch: Partial<ConditionDraft>) =>
    onChange(conditions.map(condition => (condition.id === id ? { ...condition, ...patch } : condition)));
  const keyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    if (event.key === 'Enter') {
      event.preventDefault();
      onFind();
    }
  };

  return (
    <div className="border-b border-border bg-sidebar px-3 pb-2" aria-label="Filter conditions" role="group">
      <datalist id={listId}>
        {fields.map(stats => <option key={pathLabel(stats.path)} value={pathLabel(stats.path)} />)}
      </datalist>
      {manual && (
        <p role="status" className="mb-1.5 flex items-center gap-2 text-[11px] text-text-secondary">
          <span>Edited by hand: the conditions no longer write the Filter box.</span>
          <button type="button" className={smallButton} onClick={onUseConditions}>Use conditions</button>
        </p>
      )}
      <div className={`flex flex-col gap-1 ${manual ? 'opacity-60' : ''}`}>
        {conditions.map((condition, position) => {
          const kind = FILTER_OPS.find(entry => entry.op === condition.op)?.value ?? 'one';
          const type = sampledType(fields, parsePath(condition.field));
          return (
            <div key={condition.id} className="flex items-center gap-1.5">
              <span className="w-8 shrink-0 text-right text-[11px] text-text-muted">{position === 0 ? 'Where' : 'and'}</span>
              <input aria-label={`Field ${position + 1}`} list={listId} value={condition.field} placeholder="field.path" spellCheck={false}
                autoComplete="off" autoCorrect="off" autoCapitalize="none" onKeyDown={keyDown}
                onChange={event => change(condition.id, { field: event.target.value })} className={`${control} w-48 font-mono`} />
              <span className="w-16 shrink-0 truncate text-[10px] text-text-muted" title={type ? `Sampled type: ${type}` : 'Not sampled: numbers and text only'}>
                {type ?? ''}
              </span>
              <select aria-label={`Operator ${position + 1}`} value={condition.op}
                onChange={event => change(condition.id, { op: event.target.value as FilterOp, value: event.target.value === 'type' ? 'string' : condition.op === 'type' ? '' : condition.value })}
                className={`${control} w-32`}>
                {FILTER_OPS.map(entry => <option key={entry.op} value={entry.op}>{entry.label}</option>)}
              </select>
              {kind === 'type' ? (
                <select aria-label={`Type ${position + 1}`} value={condition.value} onChange={event => change(condition.id, { value: event.target.value })}
                  className={`${control} w-32`}>
                  {TYPE_NAMES.map(name => <option key={name} value={name}>{name}</option>)}
                </select>
              ) : kind !== 'none' && (
                <input aria-label={`Value ${position + 1}`} value={condition.value} placeholder={VALUE_HINTS[kind]} spellCheck={false}
                  autoComplete="off" autoCorrect="off" autoCapitalize="none" onKeyDown={keyDown}
                  onChange={event => change(condition.id, { value: event.target.value })} className={`${control} min-w-[8rem] flex-1 font-mono`} />
              )}
              <button type="button" aria-label={`Remove condition ${position + 1}`} title="Remove"
                onClick={() => onChange(conditions.filter(item => item.id !== condition.id))}
                className="shrink-0 rounded p-1 text-text-muted hover:bg-surface hover:text-text-primary"><X size={12} /></button>
            </div>
          );
        })}
      </div>
      <div className="mt-1.5 flex items-center gap-2">
        <button type="button" className={smallButton} onClick={() => onChange([...conditions, newCondition()])}><Plus size={11} />Add condition</button>
        {error && <p role="alert" className="min-w-0 break-words text-[11px] text-danger-text">{error}</p>}
      </div>
    </div>
  );
};
