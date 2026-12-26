/// <reference types="vite/client" />

// Monaco's editor without its bundled languages. It has the same API but no type file.
declare module 'monaco-editor/esm/vs/editor/edcore.main.js' {
  export * from 'monaco-editor';
}

// JavaScript's highlighting rules, which the MongoDB console's `mongosh` language reuses.
declare module 'monaco-editor/esm/vs/basic-languages/javascript/javascript.js' {
  import type { languages } from 'monaco-editor';
  export const conf: languages.LanguageConfiguration;
  export const language: languages.IMonarchLanguage;
}
