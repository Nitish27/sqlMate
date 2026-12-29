import { useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Clipboard, Download } from 'lucide-react';
import { formatMigrationPreview, planPostgresMigration } from '../utils/migrationPreview';
import type { SchemaSnapshot } from '../utils/schemaCompare';

export function MigrationPreviewPanel({ source, target, sourceLabel, targetLabel }: {
  source: SchemaSnapshot;
  target: SchemaSnapshot;
  sourceLabel: string;
  targetLabel: string;
}) {
  const [plan] = useState(() => planPostgresMigration(source, target));
  const [saving, setSaving] = useState(false);
  const [notice, setNotice] = useState('');
  const [error, setError] = useState('');
  const savingRef = useRef(false);
  const sql = formatMigrationPreview(plan, sourceLabel, targetLabel);

  const copy = async () => {
    setNotice('');
    setError('');
    try {
      await navigator.clipboard.writeText(sql);
      setNotice('SQL copied.');
    } catch {
      setError('Could not copy SQL. Select the text or save it as a file.');
    }
  };

  const save = async () => {
    if (savingRef.current) return;
    savingRef.current = true;
    setSaving(true);
    setNotice('');
    setError('');
    try {
      const saved = await invoke<boolean>('export_migration_preview', { content: sql });
      if (saved) setNotice('Migration preview saved.');
    } catch (cause) {
      setError(String(cause));
    } finally {
      savingRef.current = false;
      setSaving(false);
    }
  };

  return (
    <section className="min-h-0 flex-1 space-y-4 overflow-auto px-5 py-4" aria-labelledby="migration-preview-title">
      <header className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <h3 id="migration-preview-title" className="text-sm font-semibold text-text-primary">Migration Preview</h3>
          <p className="mt-1 text-xs text-text-secondary">{plan.statements.length} SQL statements &middot; {plan.manual.length} differences for manual review</p>
        </div>
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" onClick={() => void copy()} disabled={!sql || saving} className="inline-flex items-center gap-1.5 rounded-md border border-border-strong px-3 py-2 text-xs hover:bg-hover disabled:opacity-40">
            <Clipboard size={14} aria-hidden="true" /> Copy SQL
          </button>
          <button type="button" onClick={() => void save()} disabled={!sql || saving} className="inline-flex items-center gap-1.5 rounded-md bg-accent px-3 py-2 text-xs font-semibold text-white hover:brightness-110 disabled:opacity-40">
            <Download size={14} aria-hidden="true" /> {saving ? 'Saving...' : 'Save .sql file...'}
          </button>
        </div>
      </header>
      <p className="rounded-md border border-border-strong bg-surface px-3 py-2 text-xs text-text-secondary">
        This is a partial script for review. SqlMate does not run it. Verify the target and current schema before using it; schema changes can lock tables.
      </p>
      {notice && <p role="status" className="text-xs text-text-secondary">{notice}</p>}
      {error && <p role="alert" className="text-xs text-danger-text">{error}</p>}
      {sql ? (
        <pre tabIndex={0} aria-label="Generated PostgreSQL SQL" className="max-h-[320px] select-text overflow-auto rounded-lg border border-border-strong bg-surface p-3 font-mono text-xs leading-relaxed focus-visible:outline focus-visible:outline-accent">{sql}</pre>
      ) : (
        <p className="text-xs text-text-secondary">No eligible additions. Only plain nullable columns on existing standalone tables can be generated.</p>
      )}
      {plan.manual.length > 0 && (
        <section aria-label="Differences for manual review" className="rounded-lg border border-border-strong">
          <h4 className="border-b border-border px-3 py-2 text-xs font-semibold">Manual review</h4>
          <ul className="divide-y divide-border">
            {plan.manual.map(change => (
              <li key={JSON.stringify([change.schema, change.table, change.column])} className="break-words px-3 py-2 text-xs">
                <span className="font-mono text-text-primary">{[change.schema, change.table, change.column].filter(part => part != null).join('.')}</span>
                <p className="mt-0.5 text-text-secondary">{change.reason}</p>
              </li>
            ))}
          </ul>
        </section>
      )}
    </section>
  );
}
