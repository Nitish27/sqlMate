import { engineCan } from './connectionTypes.ts';
import { defaultSchema, sidebarTableName, tableDisplayName, type DatabaseType } from './sqlIdentifiers.ts';

/** The picker's "All schemas". No engine allows an empty schema name. */
export const ALL_SCHEMAS = '';

/** A sidebar object, as `get_sidebar_items` returns it. */
interface SchemaObject {
  name: string;
  item_type: 'Table' | 'View' | 'Function' | 'Procedure';
  schema?: string;
  routine?: { oid: number; arguments: string; database: string };
}

const schemaOf = (item: SchemaObject, databaseType: DatabaseType) => item.schema ?? defaultSchema(databaseType) ?? '';

/** The schemas that hold objects, sorted. Empty for engines without schemas. */
export function sidebarSchemas(items: SchemaObject[], databaseType: DatabaseType): string[] {
  if (!engineCan(databaseType).schemas) return [];
  return [...new Set(items.map(item => schemaOf(item, databaseType)))].sort((a, b) => a.localeCompare(b));
}

/** The engine's default schema if it holds objects, else the first that is not an extension's internals. */
export function defaultSidebarSchema(schemas: string[], databaseType: DatabaseType): string {
  const preferred = defaultSchema(databaseType);
  if (preferred && schemas.includes(preferred)) return preferred;
  return schemas.find(schema => !schema.startsWith('_')) ?? schemas[0] ?? ALL_SCHEMAS;
}

/** The remembered choice while that schema still holds objects, else the default. */
export function chooseSidebarSchema(saved: string | undefined, schemas: string[], databaseType: DatabaseType): string {
  if (saved === ALL_SCHEMAS || (saved !== undefined && schemas.includes(saved))) return saved;
  return defaultSidebarSchema(schemas, databaseType);
}

/**
 * What the sidebar shows. Keys stay `"schema"."name"`, so tabs and pins do not change; labels are bare
 * inside the chosen schema. A search looks in every schema, the chosen one first.
 */
export function sidebarEntries<T extends SchemaObject>(
  items: T[],
  databaseType: DatabaseType,
  schema: string,
  term: string,
): (T & { label: string })[] {
  const search = term.trim().toLowerCase();
  if (!engineCan(databaseType).schemas) {
    const entries = items.map(item => ({ ...item, label: item.name }));
    return search ? entries.filter(entry => entry.label.toLowerCase().includes(search)) : entries;
  }
  const withArguments = (item: T, label: string) => item.routine ? `${label}(${item.routine.arguments})` : label;
  const entries = items.map(item => {
    const name = sidebarTableName(item.name, item.schema, databaseType);
    const qualified = withArguments(item, tableDisplayName(name, databaseType));
    const chosen = schema !== ALL_SCHEMAS && schemaOf(item, databaseType) === schema;
    return { entry: { ...item, name, label: chosen ? withArguments(item, item.name) : qualified }, qualified, chosen };
  });
  const shown = search
    ? entries.filter(({ qualified }) => qualified.toLowerCase().includes(search))
    : entries.filter(({ chosen }) => schema === ALL_SCHEMAS || chosen);
  return [...shown.filter(({ chosen }) => chosen), ...shown.filter(({ chosen }) => !chosen)].map(({ entry }) => entry);
}
