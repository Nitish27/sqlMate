import { assertNever, type EngineModel } from './connectionTypes.ts';

/** Which sidebar a connection gets. */
export type SidebarScreen = 'sqlTree' | 'redis' | 'documents';
/** What a query tab shows for a connection. */
export type QueryScreen = 'sqlEditor' | 'redisConsole' | 'mongoConsole';

export function sidebarScreen(model: EngineModel): SidebarScreen {
  switch (model) {
    case 'sql': return 'sqlTree';
    case 'keyValue': return 'redis';
    case 'document': return 'documents';
    default: return assertNever(model);
  }
}

export function queryScreen(model: EngineModel): QueryScreen {
  switch (model) {
    case 'sql': return 'sqlEditor';
    case 'keyValue': return 'redisConsole';
    case 'document': return 'mongoConsole';
    default: return assertNever(model);
  }
}

export function queryTabTitle(model: EngineModel): string {
  return model === 'sql' ? 'SQL Query' : 'Console';
}
