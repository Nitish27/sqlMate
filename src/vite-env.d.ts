/// <reference types="vite/client" />

// Monaco's editor without its bundled languages. It has the same API but no type file.
declare module 'monaco-editor/esm/vs/editor/edcore.main.js' {
  export * from 'monaco-editor';
}
