import { compareSchemas, type SchemaSnapshot } from './schemaCompare';
import { quoteIdentifier, sidebarTableName } from './sqlIdentifiers';

const builtInTypes = new Set([
  'bool', 'bytea', 'date', 'float4', 'float8', 'int2', 'int4', 'int8', 'json', 'jsonb',
  'numeric', 'text', 'timestamp', 'timestamptz', 'uuid', 'varchar',
]);

interface ManualChange {
  schema: string | null;
  table: string;
  column?: string;
  reason: string;
}

export interface MigrationPreview {
  statements: string[];
  manual: ManualChange[];
}

// Keep generated statements on a single line, including when copied into a SQL client.
const scriptIdentifier = (value: string | null) => Boolean(value && !/[\x00-\x1f\x7f\u2028\u2029]/u.test(value));

export function planPostgresMigration(source: SchemaSnapshot, target: SchemaSnapshot): MigrationPreview {
  if (source.engine !== 'Postgres' || target.engine !== 'Postgres') {
    throw new Error('Migration Preview requires two PostgreSQL connections.');
  }
  const plan: MigrationPreview = { statements: [], manual: [] };
  for (const table of compareSchemas(source, target).tables) {
    const entry = { schema: table.schema, table: table.name };
    if (table.status === 'source-only' || table.status === 'target-only') {
      plan.manual.push({
        ...entry,
        reason: table.status === 'source-only'
          ? 'Table is missing from target. Review its full definition before creating it.'
          : 'Table exists only on target. No drop is generated.',
      });
      continue;
    }

    for (const column of table.columns) {
      if (column.status === 'unchanged') continue;
      let reason: string;
      if (column.status === 'target-only') {
        reason = 'Column exists only on target. No drop is generated.';
      } else if (column.status === 'changed') {
        reason = 'Existing column differs in type, nullability, default, or primary key.';
      } else {
        const definition = column.source;
        const type = definition?.migration_type;
        if (!table.source?.migration_standalone || !table.target?.migration_standalone) {
          reason = 'Both sides must be standalone, persistent tables.';
        } else if (!scriptIdentifier(table.schema) || !scriptIdentifier(table.name) || !scriptIdentifier(column.name)) {
          reason = 'Identifier is not supported in exported scripts.';
        } else if (!definition?.is_nullable || definition.default_value !== null || definition.is_primary_key) {
          reason = 'Only nullable columns without defaults or primary keys are generated.';
        } else if (!type || !builtInTypes.has(type)) {
          reason = 'Type or column properties are outside the supported plain-column subset.';
        } else {
          const tableSql = sidebarTableName(table.name, table.schema, 'Postgres');
          const columnSql = quoteIdentifier(column.name, 'Postgres');
          plan.statements.push(`ALTER TABLE ONLY ${tableSql} ADD COLUMN ${columnSql} pg_catalog.${type};`);
          continue;
        }
      }
      plan.manual.push({ ...entry, column: column.name, reason });
    }
  }
  return plan;
}

const commentValue = (value: string) => JSON.stringify(value).replace(/[\u2028\u2029]/gu,
  character => `\\u${character.charCodeAt(0).toString(16)}`);

const countOf = (count: number, one: string, many: string) => `${count} ${count === 1 ? one : many}`;

/** The preview's one-line summary: "1 SQL statement · 2 differences for manual review". */
export function migrationPreviewSummary(plan: MigrationPreview): string {
  return `${countOf(plan.statements.length, 'SQL statement', 'SQL statements')} · ${countOf(plan.manual.length, 'difference', 'differences')} for manual review`;
}

export function formatMigrationPreview(plan: MigrationPreview, source: string, target: string): string {
  if (!plan.statements.length) return '';
  return [
    '-- SqlMate PostgreSQL migration preview',
    `-- Source: ${commentValue(source)}`,
    `-- Target: ${commentValue(target)}`,
    '-- Partial script. Verify the target and review its current schema before running.',
    '-- Indexes, foreign keys, privileges, and data are not reconciled.',
    `-- ${countOf(plan.manual.length, 'difference', 'differences')} left for manual review.`,
    ...plan.manual.map(change => {
      const name = [change.schema, change.table, change.column]
        .filter(part => part != null).map(commentValue).join('.');
      return `-- ${name}: ${change.reason}`;
    }),
    '',
    ...plan.statements,
    '',
  ].join('\n');
}
