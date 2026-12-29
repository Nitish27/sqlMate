import assert from 'node:assert/strict';
import { test } from 'node:test';
import { build } from 'esbuild';

const { outputFiles } = await build({
  entryPoints: ['src/utils/migrationPreview.ts'],
  bundle: true,
  platform: 'node',
  format: 'esm',
  write: false,
});
const { planPostgresMigration, formatMigrationPreview, migrationPreviewSummary } = await import(
  `data:text/javascript;base64,${Buffer.from(outputFiles[0].contents).toString('base64')}`
);

const col = (name, extra = {}) => ({
  name, data_type: 'text', is_nullable: true, default_value: null, is_primary_key: false,
  migration_type: 'text', ...extra,
});
const table = (name, columns, extra = {}) => ({
  name, schema: 'public', columns, migration_standalone: true, ...extra,
});
const snapshot = (tables, database = 'app', engine = 'Postgres') => ({ engine, database, tables });

test('plans directional additions with schema-qualified and escaped identifiers', () => {
  const base = table('a.b', [col('id')], { schema: 'a"udit' });
  const source = snapshot([{ ...base, columns: [...base.columns, col('note" value')] }]);
  const target = snapshot([base, { ...base, schema: 'public' }]);
  const plan = planPostgresMigration(source, target);
  assert.deepEqual(plan.statements, [
    'ALTER TABLE ONLY "a""udit"."a.b" ADD COLUMN "note"" value" pg_catalog.text;',
  ]);
  assert.equal(plan.manual.length, 1);
  assert.equal(plan.manual[0].schema, 'public');
  assert.equal(planPostgresMigration(target, source).statements.length, 0);
});

test('leaves new tables, removals, table families and existing column changes for manual review', () => {
  const source = snapshot([
    table('existing', [col('changed'), col('new')]),
    table('parent', [col('new')], { migration_standalone: false }),
    table('create_me', [col('x')]),
  ]);
  const target = snapshot([
    table('existing', [col('changed', { data_type: 'integer' }), col('old')]),
    table('parent', []),
    table('keep_me', [col('x')]),
  ]);
  const plan = planPostgresMigration(source, target);
  assert.equal(plan.statements.length, 1);
  for (const [name, column] of [
    ['create_me', undefined], ['keep_me', undefined], ['existing', 'changed'],
    ['existing', 'old'], ['parent', 'new'],
  ]) {
    assert.ok(plan.manual.some(item => item.table === name && item.column === column));
  }
});

test('fails closed on unverified metadata, non-plain columns and unsafe script text', () => {
  const columns = [
    col('no_catalog_marker', { migration_type: undefined }),
    col('with_default', { default_value: "'x'" }),
    col('required', { is_nullable: false }),
    col('key', { is_primary_key: true }),
    col('unknown', { migration_type: 'custom' }),
    col('line\nbreak'),
  ];
  const plan = planPostgresMigration(snapshot([table('t', columns)]), snapshot([table('t', [])]));
  assert.deepEqual(plan.statements, []);
  assert.equal(plan.manual.length, columns.length);
  assert.equal(planPostgresMigration(
    snapshot([table('t', [col('x')])]),
    snapshot([table('t', [], { migration_standalone: undefined })]),
  ).statements.length, 0);
  assert.throws(() => planPostgresMigration(snapshot([], '', 'MySql'), snapshot([])), /PostgreSQL/);
});

test('export is a review-only script with source, target and a partial-diff warning', () => {
  const plan = {
    statements: ['ALTER TABLE ONLY "public"."t" ADD COLUMN "x" pg_catalog.text;'],
    manual: [{ schema: 'public', table: 't', reason: 'Manual' }],
  };
  const script = formatMigrationPreview(plan, 'Dev / app\nline', 'Staging / app');
  assert.match(script, /^-- SqlMate PostgreSQL migration preview/);
  assert.match(script, /-- Source: "Dev \/ app\\nline"/);
  assert.match(script, /-- Target: "Staging \/ app"/);
  assert.match(script, /^-- 1 difference left for manual review\.$/m);
  assert.ok(script.endsWith(`${plan.statements[0]}\n`));
  assert.equal(formatMigrationPreview({ ...plan, statements: [] }, 'Dev', 'Staging'), '');
});

test('the preview counts its statements and manual differences in words, one or many', () => {
  const plan = (statements, manual) => ({ statements: Array(statements).fill('SELECT 1;'), manual: Array(manual).fill({ table: 't', reason: 'Manual' }) });
  assert.equal(migrationPreviewSummary(plan(1, 1)), '1 SQL statement · 1 difference for manual review');
  assert.equal(migrationPreviewSummary(plan(3, 0)), '3 SQL statements · 0 differences for manual review');
  assert.match(formatMigrationPreview(plan(1, 2), 'Dev', 'Staging'), /^-- 2 differences left for manual review\.$/m);
});
