import { useState } from 'react';
import { ChevronDown, ChevronRight, Check, RotateCcw } from 'lucide-react';
import { cn } from '../utils/cn';
import type { StatementSegment } from '../utils/mongoWrites';

interface PendingChangesProps {
  statements: string[];
  /** In place of `statements`: each statement in parts, its guards dimmed. */
  segments?: StatementSegment[][];
  changeCount: number;
  onCommit: () => void;
  onDiscard: () => void;
  isCommitting?: boolean;
  error?: string | null;
  disabledReason?: string | null;
  disableDiscard?: boolean;
  /** Shown above the SQL. Defaults to the row-editing note. */
  note?: string;
  commitLabel?: string;
  /** What `changeCount` counts, such as "structure change". */
  noun?: string;
}

const statementTone = (text: string) => {
  const upper = text.toUpperCase();
  return upper.startsWith('INSERT') || /\.INSERT(ONE|MANY)\(/.test(upper) ? 'text-success-text'
    : upper.startsWith('UPDATE') || /\.UPDATE(ONE|MANY)\(/.test(upper) ? 'text-warning-text'
    : upper.startsWith('DELETE') || /\.DELETE(ONE|MANY)\(/.test(upper) ? 'text-danger-text' : 'text-text-primary';
};

export const PendingChanges = ({ 
  statements,
  segments,
  changeCount,
  onCommit, 
  onDiscard,
  isCommitting = false,
  error = null,
  disabledReason = null,
  disableDiscard = false,
  note = 'Preview only. Secret values are redacted here; actual values are bound and all changes save together.',
  commitLabel = 'Commit',
  noun = 'pending change',
}: PendingChangesProps) => {
  const [expanded, setExpanded] = useState(true);
  const shown = segments ?? statements.map(text => [{ text, guard: false }]);

  return (
    <div className="border-t border-border-strong bg-sidebar flex flex-col h-full">
      {/* Header */}
      <div 
        className="flex items-center justify-between px-3 py-2 bg-surface-elevated cursor-pointer hover:bg-hover transition-colors shrink-0"
        onClick={() => setExpanded(!expanded)}
      >
        <div className="flex items-center gap-2">
          {expanded ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
          <span className="text-xs font-medium text-warning-text">
            {changeCount} {noun}{changeCount === 1 ? '' : 's'}
          </span>
        </div>
        <div className="flex items-center gap-2" onClick={(e) => e.stopPropagation()}>
          <button
            onClick={onDiscard}
            disabled={isCommitting || disableDiscard}
            className="flex items-center gap-1 px-2 py-1 text-xs text-text-secondary hover:text-text-primary border border-border-strong rounded hover:bg-hover transition-colors disabled:opacity-50"
          >
            <RotateCcw size={10} />
            Discard
          </button>
          <button
            onClick={onCommit}
            disabled={isCommitting || !!disabledReason || shown.length === 0}
            title={disabledReason || undefined}
            className="flex items-center gap-1 px-3 py-1 text-xs bg-green-600 text-white rounded hover:bg-green-500 transition-colors font-semibold disabled:opacity-50 shadow-sm"
          >
            <Check size={10} />
            {isCommitting ? `${commitLabel}...` : commitLabel}
          </button>
        </div>
      </div>

      {/* SQL Preview / Editor */}
      {expanded && (
        <div className="flex-1 overflow-auto p-3 font-mono text-[11px] space-y-3 bg-background">
          <div className="text-text-muted">{note}</div>
          {(error || disabledReason) && (
            <div className="p-2 mb-2 bg-red-500/10 border border-red-500/30 rounded text-danger-text text-[10px]">
              {error || disabledReason}
            </div>
          )}
          {shown.map((parts, index) => (
            <div key={index} className="flex items-start gap-2 group border-b border-border pb-2 last:border-0">
              <span className="text-text-muted select-none pt-1.5 w-4">{index + 1}.</span>
              <pre className={cn("flex-1 whitespace-pre-wrap break-words p-1.5 tracking-tight leading-relaxed", statementTone(parts.map(part => part.text).join('')))}>
                {parts.map((part, at) => part.guard
                  ? <span key={at} className="opacity-50" title="Saves only if this still holds what you loaded">{part.text}</span>
                  : <span key={at}>{part.text}</span>)}
              </pre>
            </div>
          ))}
        </div>
      )}
    </div>
  );
};
