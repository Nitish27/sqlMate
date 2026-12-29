import { useRef, useState, type ReactNode } from 'react';
import { useVirtualizer } from '@tanstack/react-virtual';
import { Check, Clipboard, LoaderCircle } from 'lucide-react';
import { useDatabaseStore } from '../store/databaseStore';
import { shellText, type BsonDocument, type PageDocuments } from '../utils/bsonView';
import { sizeText, type ViewRow } from '../utils/documentTabs';

/** Past this many characters a card shows the start, and Show all shows the rest. */
const CARD_TEXT = 200_000;

const texts = new WeakMap<BsonDocument, string>();

/** The document in mongosh syntax, two spaces per level; worked out once per document. */
export function documentText(doc: BsonDocument): string {
  let text = texts.get(doc);
  if (text === undefined) {
    text = shellText(doc, 2);
    texts.set(doc, text);
  }
  return text;
}

interface DocumentJsonViewProps {
  label: string;
  rows: ViewRow[];
  /** Null while the page's documents load. */
  documents: PageDocuments | null;
  /** The number of the page's first document, counted from 1. */
  first: number;
  opening: ReadonlySet<number>;
  onOpenStub: (index: number) => void;
  /** Edit, Clone and Delete for one card, when documents can be edited. */
  cardActions?: (index: number) => ReactNode;
  cardState?: (index: number) => 'edited' | 'deleted' | null;
}

export const smallButton = 'inline-flex h-6 items-center gap-1 rounded border border-border px-2 text-[11px] text-text-secondary hover:bg-surface hover:text-text-primary focus:outline-none focus-visible:ring-1 focus-visible:ring-accent disabled:pointer-events-none disabled:opacity-40';

/** What a card shows in place of a document it does not have. */
export function Placeholder({ row, documents, opening, onOpenStub, index }: {
  row: ViewRow; documents: PageDocuments | null; opening: ReadonlySet<number>; onOpenStub: (index: number) => void; index: number;
}) {
  if (!row.id) return <p className="text-text-muted">This document has no _id, so it cannot be loaded whole. The grid shows its fields.</p>;
  if (!documents) return <p className="text-text-muted">Loading…</p>;
  if (documents.missing.has(index)) return <p className="text-text-muted">This document is no longer in the collection. Find again to refresh the page.</p>;
  const size = documents.stubs.get(index);
  if (size !== undefined) {
    return (
      <p className="flex items-center gap-2 text-text-secondary">
        <span>Large document ({sizeText(size)}).</span>
        <button type="button" className={smallButton} disabled={opening.has(index)} onClick={() => onOpenStub(index)}>
          {opening.has(index) && <LoaderCircle size={11} className="animate-spin" />}Open
        </button>
      </p>
    );
  }
  return <p className="text-text-muted">Loading…</p>;
}

const Card = ({ row, index, number, documents, opening, onOpenStub, actions, state }: {
  row: ViewRow; index: number; number: number; documents: PageDocuments | null; opening: ReadonlySet<number>; onOpenStub: (index: number) => void;
  actions?: ReactNode; state: 'edited' | 'deleted' | null;
}) => {
  const [whole, setWhole] = useState(false);
  const [copied, setCopied] = useState<'yes' | 'failed' | null>(null);
  const doc = documents?.documents.get(index);
  const text = doc ? documentText(doc) : null;
  const shown = text && !whole && text.length > CARD_TEXT ? text.slice(0, CARD_TEXT) : text;

  const copy = async () => {
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      setCopied('yes');
    } catch {
      setCopied('failed');
    }
    window.setTimeout(() => setCopied(null), 1500);
  };

  return (
    <article aria-label={`Document ${number.toLocaleString('en-US')}`}
      className={`rounded border bg-surface ${state === 'deleted' ? 'border-red-500/40 opacity-60' : state === 'edited' ? 'border-amber-500/50' : 'border-border'}`}>
      <header className="flex items-center gap-2 border-b border-border px-3 py-1 text-[11px] text-text-muted">
        <span className="tabular-nums">#{number.toLocaleString('en-US')}</span>
        <span>{sizeText(row.size)}</span>
        {state === 'edited' && <span className="rounded border border-amber-500/50 px-1 text-[10px] text-warning-text">Unsaved changes</span>}
        {state === 'deleted' && <span className="rounded border border-red-500/40 px-1 text-[10px] text-danger-text">Deleted when you save</span>}
        <span className="ml-auto" role="status">{copied === 'yes' ? 'Copied.' : copied === 'failed' ? 'Could not copy.' : ''}</span>
        {actions}
        <button type="button" className={smallButton} disabled={!text} onClick={() => void copy()} aria-label={`Copy document ${number}`}>
          {copied === 'yes' ? <Check size={11} /> : <Clipboard size={11} />}Copy
        </button>
      </header>
      <div className="px-3 py-2 font-mono leading-relaxed">
        {shown !== null ? (
          <>
            <pre className="select-text whitespace-pre-wrap break-words text-text-primary">{shown}</pre>
            {shown !== text && (
              <button type="button" className={`${smallButton} mt-2`} onClick={() => setWhole(true)}>
                Show all ({text!.length.toLocaleString('en-US')} characters)
              </button>
            )}
          </>
        ) : (
          <Placeholder row={row} documents={documents} opening={opening} onOpenStub={onOpenStub} index={index} />
        )}
      </div>
    </article>
  );
};

/** The page's documents as mongosh would print them, one card each, virtualized. */
export const DocumentJsonView = ({ label, rows, documents, first, opening, onOpenStub, cardActions, cardState }: DocumentJsonViewProps) => {
  const appearance = useDatabaseStore(state => state.appearanceSettings.dataTable);
  const scrollRef = useRef<HTMLDivElement>(null);
  const virtualizer = useVirtualizer({
    count: rows.length,
    getScrollElement: () => scrollRef.current,
    estimateSize: index => Math.min(600, 60 + 18 * (rows[index]?.fields.length ?? 4)),
    overscan: 4,
    gap: 8,
  });

  return (
    <div ref={scrollRef} role="feed" aria-label={label} aria-busy={documents === null}
      className="min-h-0 flex-1 overflow-auto px-3 py-2" style={{ fontSize: `${appearance.fontSize}px` }}>
      <div className="relative w-full" style={{ height: virtualizer.getTotalSize() }}>
        {virtualizer.getVirtualItems().map(item => (
          <div key={`${item.index}:${rows[item.index].id ?? ''}`} data-index={item.index} ref={virtualizer.measureElement} className="absolute left-0 top-0 w-full"
            style={{ transform: `translateY(${item.start}px)` }}>
            <Card row={rows[item.index]} index={item.index} number={first + item.index} documents={documents} opening={opening} onOpenStub={onOpenStub}
              actions={cardActions?.(item.index)} state={cardState?.(item.index) ?? null} />
          </div>
        ))}
      </div>
    </div>
  );
};
