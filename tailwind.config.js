/**
 * A theme colour is a CSS variable, which Tailwind can't fade by itself: it silently drops
 * classes such as bg-accent/20. Faded, the variable is mixed with transparent. Solid, it stays
 * the plain variable, so it needs no color-mix and reads on every WebKit.
 * @param {string} variable
 */
export const themeColour = (variable) => ({ opacityValue } = {}) =>
  opacityValue === undefined || opacityValue.startsWith('var(')
    ? `var(${variable})`
    : `color-mix(in srgb, var(${variable}) calc(${opacityValue} * 100%), transparent)`;

/** @type {import('tailwindcss').Config} */
export default {
  // dark: follows the app's own theme setting (src/utils/theme.ts), not the system's.
  darkMode: ['selector', '[data-theme="dark"]'],
  content: [
    "./index.html",
    "./src/**/*.{js,ts,jsx,tsx}",
  ],
  theme: {
    extend: {
      colors: {
        background: themeColour("--color-background"),
        sidebar: themeColour("--color-sidebar"),
        surface: themeColour("--color-surface"),
        "surface-elevated": themeColour("--color-surface-elevated"),
        hover: themeColour("--color-hover-surface"),
        border: themeColour("--color-border"),
        "border-strong": themeColour("--color-border-strong"),
        accent: themeColour("--color-accent"),
        "accent-contrast": themeColour("--color-accent-contrast"),
        "success-text": themeColour("--color-success-text"),
        "warning-text": themeColour("--color-warning-text"),
        "danger-text": themeColour("--color-danger-text"),
        text: {
          primary: themeColour("--color-text-primary"),
          secondary: themeColour("--color-text-secondary"),
          muted: themeColour("--color-text-muted"),
          inverse: themeColour("--color-text-inverse"),
        },
      },
    },
  },
  plugins: [],
}
