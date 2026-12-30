import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { ShieldCheck } from 'lucide-react';
import {
  USAGE_DATA_INTERVAL_SECONDS,
  USAGE_DATA_NEVER_SENT,
  USAGE_DATA_SENT,
  type TelemetryPreference,
  usageDataInterval,
  usageDataStatus,
} from '../../utils/telemetryPreference';

export const PrivacyPreferencesPanel = () => {
  const [preference, setPreference] = useState<TelemetryPreference | null>(null);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    invoke<TelemetryPreference>('telemetry_preference')
      .then(setPreference)
      .catch((problem) => setError(String(problem)));
  }, []);

  const status = preference ? usageDataStatus(preference) : null;

  const toggle = async () => {
    if (!preference || !status || status.switchDisabled) return;
    setSaving(true);
    setError(null);
    try {
      setPreference(await invoke<TelemetryPreference>('set_telemetry_enabled', { enabled: !preference.enabled }));
    } catch (problem) {
      setError(String(problem));
    } finally {
      setSaving(false);
    }
  };

  return (
    <div className="min-h-0 flex-1 overflow-y-auto p-5 md:p-7">
      <div className="mx-auto max-w-[650px] space-y-5 text-xs">
        <section aria-label="Usage data" className="space-y-4 rounded-xl border border-border bg-background/40 p-4">
          <div className="flex items-start justify-between gap-4">
            <div>
              <div className="flex items-center gap-2 text-sm font-semibold text-text-primary"><ShieldCheck size={15} className="text-accent" /> Send usage data</div>
              <p className="mt-1 text-text-muted">It counts how many people use sqlMate, and on which versions.</p>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={status?.switchOn ?? false}
              aria-label="Send usage data"
              onClick={toggle}
              disabled={!status || status.switchDisabled || saving}
              className={`relative h-6 w-11 shrink-0 rounded-full border transition-colors disabled:opacity-50 ${status?.switchOn ? 'border-accent bg-accent' : 'border-border-strong bg-surface'}`}
            >
              <span className={`absolute top-0.5 h-[18px] w-[18px] rounded-full bg-white shadow transition-[left] ${status?.switchOn ? 'left-[22px]' : 'left-0.5'}`} />
            </button>
          </div>
          {status && <p role="status" className="text-text-secondary">{status.note}</p>}
          {error && <p role="alert" className="text-danger-text">{error}</p>}

          <div>
            <div className="font-semibold text-text-primary">What is sent</div>
            <p className="mt-1 text-text-muted">When sqlMate starts, and {usageDataInterval(USAGE_DATA_INTERVAL_SECONDS)} while it's open, to sqlMate's own server:</p>
            <ul className="mt-2 list-disc space-y-1 pl-5 text-text-secondary">
              {USAGE_DATA_SENT.map((item) => <li key={item.field}>{item.text}</li>)}
            </ul>
          </div>

          <div>
            <div className="font-semibold text-text-primary">What is never sent</div>
            <ul className="mt-2 list-disc space-y-1 pl-5 text-text-secondary">
              {USAGE_DATA_NEVER_SENT.map((item) => <li key={item}>{item.charAt(0).toUpperCase() + item.slice(1)}</li>)}
            </ul>
          </div>

          <p className="text-text-muted">Setting <code className="font-mono">DO_NOT_TRACK=1</code> on this computer also turns usage data off.</p>
        </section>
      </div>
    </div>
  );
};
