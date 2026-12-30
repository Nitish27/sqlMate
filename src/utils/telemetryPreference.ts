/** What Preferences > Privacy shows about usage data. Tests keep this in step with src-tauri/src/core/telemetry.rs. */

export interface TelemetryPreference {
  /** The user's choice. */
  enabled: boolean;
  /** DO_NOT_TRACK is set, so nothing is sent whatever the choice. */
  doNotTrack: boolean;
}

/** One entry per field of the ping (TelemetryPayload in telemetry.rs). */
export const USAGE_DATA_SENT: ReadonlyArray<{ field: string; text: string }> = [
  { field: 'installation_id', text: 'A random installation ID, made on this computer the first time usage data is sent' },
  { field: 'app_version', text: 'The sqlMate version' },
  { field: 'platform', text: 'Your operating system' },
  { field: 'channel', text: 'How sqlMate was installed, such as from the Mac disk image' },
];

export const USAGE_DATA_NEVER_SENT: ReadonlyArray<string> = [
  'database contents or query results',
  'your queries',
  'hostnames, usernames or passwords',
];

const numberWords = ['', 'one', 'two', 'three', 'four', 'five', 'six', 'seven', 'eight', 'nine', 'ten'];

export const usageDataInterval = (seconds: number): string => {
  const minutes = seconds / 60;
  if (minutes === 1) return 'every minute';
  if (Number.isInteger(minutes)) return `every ${numberWords[minutes] ?? minutes} minutes`;
  return `every ${seconds} seconds`;
};

/** Matches HEARTBEAT_INTERVAL in telemetry.rs. */
export const USAGE_DATA_INTERVAL_SECONDS = 180;

export const usageDataStatus = (preference: TelemetryPreference) => {
  if (preference.doNotTrack) {
    return { switchOn: false, switchDisabled: true, note: 'Off, because DO_NOT_TRACK is set on this computer. Nothing is sent.' };
  }
  if (!preference.enabled) {
    return { switchOn: false, switchDisabled: false, note: 'Off. Nothing is sent.' };
  }
  return { switchOn: true, switchDisabled: false, note: 'On. Turning it off stops it at once.' };
};
