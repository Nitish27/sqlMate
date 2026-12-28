import { getCurrentWindow } from '@tauri-apps/api/window';
import type { ThemePreference } from './theme';

/** The theme macOS draws the title bar in; null follows the Mac's own appearance. */
export type WindowTheme = 'light' | 'dark' | null;

type SetWindowTheme = (theme: WindowTheme) => Promise<void>;

const isTauriRuntime = () => typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

/**
 * Light and Dark pin the title bar to that theme. System leaves it to the Mac, so it keeps
 * following macOS, and the page's prefers-color-scheme keeps reporting the Mac's appearance.
 */
export const windowThemeFor = (preference: ThemePreference): WindowTheme => {
  return preference === 'system' ? null : preference;
};

const setCurrentWindowTheme: SetWindowTheme = async (theme) => {
  if (!isTauriRuntime()) return;
  await getCurrentWindow().setTheme(theme);
};

/** Matches the title bar to the app's theme. A refusal only leaves the title bar as it was. */
export const applyThemeToWindow = async (preference: ThemePreference, setTheme: SetWindowTheme = setCurrentWindowTheme) => {
  try {
    await setTheme(windowThemeFor(preference));
  } catch (error) {
    console.warn('Could not match the title bar to the theme:', error);
  }
};
