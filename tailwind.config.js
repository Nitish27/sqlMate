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
        background: "var(--color-background)",
        sidebar: "var(--color-sidebar)",
        surface: "var(--color-surface)",
        "surface-elevated": "var(--color-surface-elevated)",
        hover: "var(--color-hover-surface)",
        border: "var(--color-border)",
        "border-strong": "var(--color-border-strong)",
        accent: "var(--color-accent)",
        "accent-contrast": "var(--color-accent-contrast)",
        "success-text": "var(--color-success-text)",
        "warning-text": "var(--color-warning-text)",
        "danger-text": "var(--color-danger-text)",
        text: {
          primary: "var(--color-text-primary)",
          secondary: "var(--color-text-secondary)",
          muted: "var(--color-text-muted)",
          inverse: "var(--color-text-inverse)",
        },
      },
    },
  },
  plugins: [],
}
