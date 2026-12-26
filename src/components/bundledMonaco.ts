import Editor, { loader } from '@monaco-editor/react';
import * as monaco from 'monaco-editor/esm/vs/editor/edcore.main.js';
import 'monaco-editor/esm/vs/basic-languages/sql/sql.contribution.js';
// Highlighting only, with no worker: MongoDB documents and shell statements are JavaScript syntax.
import 'monaco-editor/esm/vs/basic-languages/javascript/javascript.contribution.js';
import { conf as javascriptConf, language as javascriptLanguage } from 'monaco-editor/esm/vs/basic-languages/javascript/javascript.js';
import EditorWorker from 'monaco-editor/esm/vs/editor/editor.worker.js?worker';

// @monaco-editor/react downloads Monaco from a public CDN unless it is given a copy.
// This window can open saved connections, so it must only run code that ships with the app.
self.MonacoEnvironment = { getWorker: () => new EditorWorker() };
loader.config({ monaco });

// The MongoDB console: JavaScript's highlighting under its own name, so completion and markers
// meant for console statements never reach other JavaScript editors.
monaco.languages.register({ id: 'mongosh' });
monaco.languages.setLanguageConfiguration('mongosh', javascriptConf);
monaco.languages.setMonarchTokensProvider('mongosh', javascriptLanguage);

export default Editor;
