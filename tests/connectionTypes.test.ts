import assert from 'node:assert/strict';
import test from 'node:test';
import { CONNECTION_TYPES, engineModel, isSqlConnection } from '../src/utils/connectionTypes.ts';

test('every engine available today holds tables and runs SQL', () => {
  for (const type of CONNECTION_TYPES) {
    assert.equal(engineModel(type.id), 'sql', type.id);
  }
});

test('a PostgreSQL connection is a SQL connection', () => {
  assert.equal(isSqlConnection('Postgres'), true);
});

test('a connection without a type is treated as SQL', () => {
  assert.equal(engineModel(undefined), 'sql');
});
