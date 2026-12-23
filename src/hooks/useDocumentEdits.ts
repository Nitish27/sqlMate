import { useCallback, useEffect, useRef, useState } from 'react';
import { requestReview } from '../utils/actionReview';
import {
  DraftError, NO_DRAFTS, afterSave, draftCount, forgetEdits, getDocumentDrafts, setDocumentDrafts, toChangeSet, type DocumentConflict, type DocumentDrafts,
} from '../utils/documentDrafts';
import { planDocumentChanges, saveDocumentChanges, wasCancelled, type DocPlan } from '../utils/mongoWrites';

const message = (error: unknown) => String(error).replace(/^Error: /, '') || 'Unknown error';

const plural = (count: number, one: string) => `${count.toLocaleString('en-US')} ${count === 1 ? one : `${one}s`}`;

interface Options {
  tabId: string;
  connectionId: string;
  db: string;
  collection: string;
  /** Time series: send edits as an attempt and report what the server answers. */
  attempt: boolean;
  /** After a Save or a Reload: load the page and count again. */
  onSaved: () => void;
}

/** A documents tab's unsaved changes: kept per tab, planned by the backend as they change, saved through the safety mode. */
export function useDocumentEdits({ tabId, connectionId, db, collection, attempt, onSaved }: Options) {
  const [drafts, setDraftsState] = useState<DocumentDrafts>(() => getDocumentDrafts(tabId));
  const current = useRef(drafts);
  const [plan, setPlan] = useState<{ drafts: DocumentDrafts; attempt: boolean; plan: DocPlan } | null>(null);
  const [planError, setPlanError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [conflicts, setConflicts] = useState<DocumentConflict[]>([]);
  const [notice, setNotice] = useState<string | null>(null);

  const setDrafts = useCallback((next: DocumentDrafts) => {
    current.current = next;
    setDocumentDrafts(tabId, next);
    setDraftsState(next);
  }, [tabId]);

  /**
   * Applies a draft change and returns null, or returns why the drafts refused it. A refusal shows
   * as the tab's notice unless `quiet`, for a dialog that shows it itself.
   */
  const change = useCallback((update: (drafts: DocumentDrafts) => DocumentDrafts, { quiet = false } = {}): string | null => {
    const refuse = (reason: string) => {
      if (!quiet) setNotice(reason);
      return reason;
    };
    if (saving) return refuse('Wait for the save to finish.');
    try {
      setDrafts(update(current.current));
      setNotice(null);
      setSaveError(null);
      return null;
    } catch (error) {
      if (!(error instanceof DraftError)) throw error;
      return refuse(error.message);
    }
  }, [saving, setDrafts]);

  const count = draftCount(drafts);

  useEffect(() => {
    setPlanError(null);
    if (count === 0) {
      setPlan(null);
      return;
    }
    let live = true;
    const timer = window.setTimeout(() => {
      planDocumentChanges(connectionId, toChangeSet(drafts, db, collection, { attempt })).then(
        result => { if (live) setPlan({ drafts, attempt, plan: result }); },
        failure => { if (live) setPlanError(message(failure)); },
      );
    }, 250);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [drafts, count, connectionId, db, collection, attempt]);

  const currentPlan = plan?.drafts === drafts && plan.attempt === attempt ? plan.plan : null;

  const save = useCallback(async ({ overwrite = false, only }: { overwrite?: boolean; only?: ReadonlySet<string> } = {}): Promise<boolean> => {
    const target = current.current;
    if (draftCount(target) === 0 || saving) return draftCount(target) === 0;
    const sent = toChangeSet(target, db, collection, { attempt, overwrite, only });
    setSaving(true);
    setSaveError(null);
    setNotice(null);
    try {
      const ready = !overwrite && !only && plan?.drafts === target && plan.attempt === attempt ? plan.plan : await planDocumentChanges(connectionId, sent);
      if (sent.deletes.length > 0) {
        const choice = await requestReview({
          title: `Delete ${plural(sent.deletes.length, 'document')}?`,
          description: `Saving deletes ${plural(sent.deletes.length, 'document')} from ${db}.${collection}. This cannot be undone.`,
          details: ready.statements.map(parts => parts.map(part => part.text).join('')).filter(text => /\.delete(One|Many)\(/.test(text)).join('\n\n'),
          actions: [{ id: 'delete', label: `Save and delete ${plural(sent.deletes.length, 'document')}`, destructive: true }],
        });
        if (choice !== 'delete') return false;
      }
      const report = await saveDocumentChanges(connectionId, sent, ready);
      const result = afterSave(current.current, sent, report);
      setDrafts(result.next);
      setConflicts(result.conflicts);
      setSaveError(result.problems.length > 0 ? result.problems.join('\n') : null);
      setNotice(result.summary);
      onSaved();
      return draftCount(result.next) === 0;
    } catch (error) {
      if (!wasCancelled(error)) setSaveError(message(error));
      return false;
    } finally {
      setSaving(false);
    }
  }, [saving, db, collection, attempt, plan, connectionId, setDrafts, onSaved]);

  const discard = useCallback(() => {
    setDrafts(NO_DRAFTS);
    setSaveError(null);
    setConflicts([]);
  }, [setDrafts]);

  /** Conflicts: drop the user's changes to those documents and load them again. */
  const reloadConflicts = useCallback(() => {
    setDrafts(forgetEdits(current.current, conflicts.map(conflict => conflict.id)));
    setConflicts([]);
    onSaved();
  }, [conflicts, setDrafts, onSaved]);

  const overwriteConflicts = useCallback(async () => {
    const only = new Set(conflicts.map(conflict => conflict.id));
    setConflicts([]);
    await save({ overwrite: true, only });
  }, [conflicts, save]);

  const asking = useRef(false);

  /** Before the page's query changes: Save, Discard or stay. */
  const mayLeave = useCallback(async (): Promise<boolean> => {
    const changes = draftCount(current.current);
    if (changes === 0) return true;
    if (asking.current) return false;
    asking.current = true;
    try {
      const choice = await requestReview({
        title: `Save changes to ${collection}?`,
        description: `${plural(changes, 'change')} ${changes === 1 ? 'is' : 'are'} not saved yet.`,
        actions: [{ id: 'save', label: 'Save' }, { id: 'discard', label: 'Discard changes', destructive: true }],
      });
      if (choice === 'discard') {
        discard();
        return true;
      }
      return choice === 'save' && await save();
    } finally {
      asking.current = false;
    }
  }, [collection, discard, save]);

  return {
    drafts, count, change, plan: currentPlan, planError, saving, saveError, notice, setNotice, conflicts, setConflicts,
    save, discard, reloadConflicts, overwriteConflicts, mayLeave,
  };
}
