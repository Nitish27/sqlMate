/** `label` is what the list shows, when that differs from the name (Redis shows `db3` for `3`). */
export function filterDatabases(databases: string[], search: string, label: (database: string) => string = database => database): string[] {
  const term = search.trim().toLocaleLowerCase();
  return databases.filter(database => label(database).toLocaleLowerCase().includes(term));
}

export function moveDatabaseSelection(index: number, count: number, direction: -1 | 1): number {
  return count ? (index + direction + count) % count : 0;
}
