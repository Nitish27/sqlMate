import { lazy, Suspense } from 'react';
import type { EditorProps } from '@monaco-editor/react';

// Monaco is several megabytes, so it loads with the first editor instead of at startup.
const Editor = lazy(() => import('./bundledMonaco'));

const Loading = () => (
  <div role="status" className="flex h-full items-center justify-center text-xs text-text-muted">Loading editor...</div>
);

export default function MonacoEditor(props: EditorProps) {
  return <Suspense fallback={<Loading />}><Editor {...props} /></Suspense>;
}
