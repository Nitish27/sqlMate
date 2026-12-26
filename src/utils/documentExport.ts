import { packDocument } from './bsonView.ts';
import type { DocQuery } from './documentTabs.ts';
import { parseQueryText } from './mongoShell.ts';

/** As the backend's `ExportFormat`: canonical Extended JSON as one array or one document per line, or CSV. */
export type DocumentExportFormat = 'json' | 'jsonLines' | 'csv';

export const EXPORT_FORMATS: readonly { value: DocumentExportFormat; label: string; extension: string }[] = [
  { value: 'json', label: 'JSON (one array)', extension: 'json' },
  { value: 'jsonLines', label: 'JSON Lines (mongoexport)', extension: 'jsonl' },
  { value: 'csv', label: 'CSV (chosen fields)', extension: 'csv' },
];

/** The query as the backend reads it: base64 BSON, with an empty sort or projection sent as none. */
export interface PackedQuery {
  filter: string;
  sort: string | null;
  projection: string | null;
}

const extension = (format: DocumentExportFormat) => EXPORT_FORMATS.find(item => item.value === format)!.extension;

/** The collection's name, without the characters Windows or macOS refuse in a file name. */
export const defaultFileName = (collection: string, format: DocumentExportFormat) =>
  `${collection.replace(/[\\/:*?"<>|]/g, '_') || 'export'}.${extension(format)}`;

/** The grid's visible columns, the CSV's first choice. */
export const defaultFields = (columns: readonly string[], hidden: readonly string[]): string[] =>
  columns.filter(column => !hidden.includes(column));

/** A console `find`'s filter, sort and projection texts, packed as a documents tab packs its own. */
export function packQuery(query: Pick<DocQuery, 'filter' | 'sort' | 'projection'>): { value?: PackedQuery; error?: string } {
  const filter = parseQueryText(query.filter, 'Filter');
  const sort = parseQueryText(query.sort, 'Sort');
  const projection = parseQueryText(query.projection, 'Projection');
  const error = filter.error ?? sort.error ?? projection.error;
  if (error) return { error };
  return {
    value: {
      filter: packDocument(filter.value!),
      sort: Object.keys(sort.value!).length > 0 ? packDocument(sort.value!) : null,
      projection: Object.keys(projection.value!).length > 0 ? packDocument(projection.value!) : null,
    },
  };
}

/** What `mongo_export` reads. CSV columns are top-level field names, each a path of one name. */
export function exportRequest(args: {
  db: string; collection: string; query: PackedQuery; format: DocumentExportFormat; fields: string[]; path: string; queryId: string;
}) {
  const { db, collection, query, format, fields, path, queryId } = args;
  return {
    db, collection, filter: query.filter, sort: query.sort, projection: query.projection,
    format, fields: format === 'csv' ? fields.map(name => [name]) : [], path, queryId,
  };
}

export const exportedText = (count: number, path: string) =>
  `Exported ${count.toLocaleString('en-US')} ${count === 1 ? 'document' : 'documents'} to ${path}.`;
