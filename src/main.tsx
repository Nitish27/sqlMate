import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./index.css";
import { useEffect } from "react";
import { useDatabaseStore } from "./store/databaseStore";
import { applyThemeToDocument, resolveThemePreference, subscribeToSystemTheme } from "./utils/theme";
import { applyThemeToWindow } from "./utils/windowTheme";

const ThemeRuntime = () => {
  const themePreference = useDatabaseStore((state) => state.themePreference);
  const resolvedTheme = useDatabaseStore((state) => state.resolvedTheme);
  const setResolvedTheme = useDatabaseStore((state) => state.setResolvedTheme);

  useEffect(() => {
    const nextTheme = resolveThemePreference(themePreference);
    if (resolvedTheme !== nextTheme) {
      setResolvedTheme(nextTheme);
      return;
    }

    applyThemeToDocument(nextTheme);
  }, [themePreference, resolvedTheme, setResolvedTheme]);

  useEffect(() => {
    applyThemeToDocument(resolvedTheme);
  }, [resolvedTheme]);

  // Follows the preference, not the resolved theme: pinning the title bar under System would
  // stop it, and prefers-color-scheme, from following the Mac. Going back to System, the
  // Mac's appearance returns through the system-theme subscription below.
  useEffect(() => {
    void applyThemeToWindow(themePreference);
  }, [themePreference]);

  useEffect(() => {
    return subscribeToSystemTheme((systemTheme) => {
      const { themePreference: currentPreference, resolvedTheme: currentTheme, setResolvedTheme: updateResolvedTheme } = useDatabaseStore.getState();

      if (currentPreference === "system" && currentTheme !== systemTheme) {
        updateResolvedTheme(systemTheme);
      }
    });
  }, []);

  return null;
};

ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <React.StrictMode>
    <ThemeRuntime />
    <App />
  </React.StrictMode>,
);
