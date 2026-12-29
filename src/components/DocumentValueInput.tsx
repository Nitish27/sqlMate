import { useEffect, useRef, useState } from 'react';
import type { TypeTag } from '../utils/bsonView';
import { EDITABLE_TYPES, convertValue, editText, parseEdit } from '../utils/documentDrafts';

const HINTS: Partial<Record<TypeTag, string>> = {
  Date: 'UTC, such as 2024-05-01T12:00:00.000Z',
  ObjectId: '24 hexadecimal characters',
  UUID: 'such as 0e4b8c2a-3f61-4c2e-9d7b-5a6f1e2d3c4b',
  Int64: 'whole number, kept exactly',
  Decimal128: 'decimal, kept exactly',
};

interface DocumentValueInputProps {
  /** The value being edited, or undefined for a field the document lacks. */
  value: unknown;
  /** The type it starts as. */
  type: TypeTag;
  label: string;
  onCommit: (value: unknown) => void;
  onCancel: () => void;
}

/**
 * Edits one value in its BSON type: Enter or leaving the box keeps a valid value, Escape cancels.
 * The type can be changed; the text is kept when it reads as the new type.
 */
export const DocumentValueInput = ({ value, type: startType, label, onCommit, onCancel }: DocumentValueInputProps) => {
  const [type, setType] = useState<TypeTag>(startType);
  const [text, setText] = useState(() => editText(value));
  const [error, setError] = useState<string | null>(null);
  const input = useRef<HTMLInputElement>(null);
  const done = useRef(false);
  /** Leaving a box nothing was typed in changes nothing, so clicking into an empty cell adds no field. */
  const touched = useRef(false);

  useEffect(() => {
    input.current?.focus();
    input.current?.select();
  }, []);

  const commit = (nextType = type, nextText = text) => {
    if (done.current) return;
    const parsed = parseEdit(nextText, nextType);
    if ('error' in parsed) {
      setError(parsed.error);
      return;
    }
    done.current = true;
    onCommit(parsed.value);
  };

  const cancel = () => {
    done.current = true;
    onCancel();
  };

  const changeType = (next: TypeTag) => {
    const parsed = parseEdit(text, next);
    const nextText = 'value' in parsed ? text : editText(convertValue(text, next));
    touched.current = true;
    setType(next);
    setText(nextText);
    setError(null);
    // Null and Boolean have nothing to type: the choice is the value.
    if (next === 'Null') commit(next, nextText);
    else input.current?.focus();
  };

  return (
    <div className="relative flex min-w-0 flex-1 items-center gap-1" onClick={event => event.stopPropagation()} onDoubleClick={event => event.stopPropagation()}>
      {type === 'Boolean' ? (
        <select aria-label={label} autoFocus value={text === 'true' ? 'true' : 'false'}
          onChange={event => commit('Boolean', event.target.value)}
          onKeyDown={event => { if (event.key === 'Escape') cancel(); if (event.key === 'Enter') commit('Boolean', text === 'true' ? 'true' : 'false'); }}
          className="h-5 min-w-0 flex-1 rounded border border-accent bg-background px-1 text-[11px] text-text-primary focus:outline-none">
          <option value="true">true</option>
          <option value="false">false</option>
        </select>
      ) : type === 'Null' ? (
        <span className="min-w-0 flex-1 text-text-muted">null</span>
      ) : (
        <input ref={input} aria-label={label} aria-invalid={error !== null} value={text} placeholder={HINTS[type]} spellCheck={false}
          onChange={event => { touched.current = true; setText(event.target.value); setError(null); }}
          onKeyDown={event => {
            if (event.key === 'Enter') { event.preventDefault(); commit(); }
            if (event.key === 'Escape') { event.preventDefault(); cancel(); }
          }}
          onBlur={event => {
            // Moving to the type list is not leaving the editor.
            if (event.relatedTarget instanceof HTMLElement && event.currentTarget.parentElement?.contains(event.relatedTarget)) return;
            if (!touched.current) {
              cancel();
              return;
            }
            const parsed = parseEdit(text, type);
            if ('error' in parsed) setError(parsed.error);
            else commit();
          }}
          className={`h-5 min-w-0 flex-1 rounded border bg-background px-1 text-[11px] text-text-primary focus:outline-none ${error ? 'border-red-500' : 'border-accent'}`} />
      )}
      <select aria-label={`Type of ${label}`} value={type} onChange={event => changeType(event.target.value as TypeTag)}
        onKeyDown={event => { if (event.key === 'Escape') cancel(); }}
        className="h-5 shrink-0 rounded border border-border bg-background px-0.5 text-[10px] text-text-secondary focus:border-accent focus:outline-none">
        {EDITABLE_TYPES.map(option => <option key={option} value={option}>{option}</option>)}
      </select>
      {error && (
        <span role="alert" className="absolute left-0 top-full z-40 mt-0.5 max-w-[320px] rounded border border-red-500/40 bg-surface-elevated px-1.5 py-0.5 text-[10px] text-danger-text shadow">
          {error} Esc cancels.
        </span>
      )}
    </div>
  );
};
