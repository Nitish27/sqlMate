import assert from 'node:assert/strict';
import test from 'node:test';
import {
  DEFAULT_DOC_QUERY, badgeText, cellDisplay, countText, countToRun, currentPage, documentsTab, findDocumentsTab, firstPage, gridColumns, goToPage, nextPage,
  needsWhole, pageCursor, previousPage, sizeText, unreadableText, wasStopped, wasUnauthorized, type Paging, type SampleResult, type ViewCell,
} from '../src/utils/documentTabs.ts';
import { captureWorkspace, restoreWorkspace } from '../src/utils/workspaceRecovery.ts';
import type { Tab } from '../src/store/databaseStore.ts';

const tab = (id: string, extra: Partial<Tab>): Tab => ({ id, type: 'documents', title: 'orders', connectionId: 'c1', ...extra });

test('each collection has one documents tab per connection and database', () => {
  const opened = documentsTab('c1', 'shop', 'orders');
  assert.deepEqual(opened, { type: 'documents', title: 'orders', connectionId: 'c1', database: 'shop', collection: 'orders', docQuery: DEFAULT_DOC_QUERY });
  assert.notEqual(opened.docQuery, DEFAULT_DOC_QUERY);
  const tabs = [
    tab('a', { database: 'shop', collection: 'orders' }),
    tab('b', { database: 'audit', collection: 'orders' }),
    tab('c', { type: 'table', tableName: 'orders', database: 'shop' }),
  ];
  assert.equal(findDocumentsTab(tabs, 'c1', 'shop', 'orders')?.id, 'a');
  assert.equal(findDocumentsTab(tabs, 'c1', 'audit', 'orders')?.id, 'b');
  assert.equal(findDocumentsTab(tabs, 'c2', 'shop', 'orders'), undefined);
  assert.equal(findDocumentsTab(tabs, 'c1', 'shop', 'Orders'), undefined);
});

test('recovery restores the collection, its query, page size and view', () => {
  const docQuery = { filter: '{"status": "open"}', sort: '{"total": -1}', projection: '{"items": 0}', pageSize: 100 as const, view: 'json' as const };
  const saved = captureWorkspace({ tabs: [tab('a', { database: 'shop', collection: 'orders', docQuery })], activeDatabases: { c1: 'shop' } });
  const restored = restoreWorkspace(JSON.parse(JSON.stringify(saved)), ['c1']);
  assert.deepEqual(restored.tabs, [{ id: 'a', type: 'documents', title: 'orders', connectionId: 'c1', database: 'shop', collection: 'orders', docQuery }]);
});

test('recovery repairs a bad query and drops a tab without its collection', () => {
  const broken = {
    version: 1,
    tabs: [
      { id: 'a', type: 'documents', title: 'orders', connectionId: 'c1', database: 'shop', collection: 'orders', docQuery: { filter: 5, pageSize: 30, view: 'chart' } },
      { id: 'b', type: 'documents', title: 'x', connectionId: 'c1', database: 'shop' },
      { id: 'c', type: 'documents', title: 'x', connectionId: 'c1', collection: 'orders' },
      { id: 'd', type: 'documents', title: 'x', connectionId: 'c1', database: 'shop', collection: 'a\u0000b' },
    ],
    activeDatabases: {},
  };
  const restored = restoreWorkspace(broken, ['c1']);
  assert.deepEqual(restored.tabs.map(item => item.id), ['a']);
  assert.deepEqual(restored.tabs[0].docQuery, DEFAULT_DOC_QUERY);
});

test('key paging keeps the ids it came from, so Previous goes back exactly', () => {
  let paging: Paging = firstPage();
  assert.deepEqual(pageCursor(paging), { after: null, skip: 0 });
  paging = nextPage(paging, { lastId: 'id50', keyed: true, pageSize: 50 });
  paging = nextPage(paging, { lastId: 'id100', keyed: true, pageSize: 50 });
  assert.equal(currentPage(paging), 3);
  assert.deepEqual(pageCursor(paging), { after: 'id100', skip: 0 });
  paging = previousPage(paging, 50);
  assert.deepEqual(pageCursor(paging), { after: 'id50', skip: 0 });
  paging = previousPage(paging, 50);
  assert.deepEqual(pageCursor(paging), { after: null, skip: 0 });
  assert.equal(previousPage(paging, 50), paging);
});

test('other sorts and rows without _id page with skip', () => {
  let paging = nextPage(firstPage(), { lastId: 'id25', keyed: false, pageSize: 25 });
  assert.deepEqual(pageCursor(paging), { after: null, skip: 25 });
  paging = nextPage(paging, { lastId: null, keyed: true, pageSize: 25 });
  assert.deepEqual(pageCursor(paging), { after: null, skip: 50 });
  assert.equal(currentPage(paging), 3);
});

test('going to a page skips there, then pages on from its last id', () => {
  let paging = goToPage(5, 50);
  assert.deepEqual(pageCursor(paging), { after: null, skip: 200 });
  assert.equal(currentPage(paging), 5);
  paging = nextPage(paging, { lastId: 'id250', keyed: true, pageSize: 50 });
  assert.deepEqual(pageCursor(paging), { after: 'id250', skip: 0 });
  assert.equal(currentPage(paging), 6);
  paging = previousPage(previousPage(paging, 50), 50);
  assert.deepEqual(pageCursor(paging), { after: null, skip: 150 });
  assert.equal(currentPage(paging), 4);
  assert.equal(currentPage(goToPage(0, 50)), 1);
});

test('the footer shows the estimate first, then the exact count', () => {
  assert.equal(countText({ estimated: 1_234_567, exact: 'running' }), '≈ 1.2M documents');
  assert.equal(countText({ estimated: null, exact: 'running' }), 'Counting…');
  assert.equal(countText({ estimated: 1_234_567, exact: 1_234_890 }), '1,234,890 documents');
  assert.equal(countText({ estimated: null, exact: 1 }), '1 document');
  assert.equal(countText({ estimated: 900, exact: 'timeout' }), 'Count not available (over 5 s).');
  assert.equal(countText({ estimated: null, exact: 'error' }), 'Count failed.');
  assert.equal(countText({ estimated: 5, exact: 'stopped' }), 'Count stopped.');
});

test('grid columns are the page fields in first-seen order with _id first', () => {
  const rows = [
    { fields: [{ name: 'name' }, { name: '_id' }, { name: 'age' }] },
    { fields: [{ name: '_id' }, { name: 'email' }, { name: 'name' }] },
  ];
  assert.deepEqual(gridColumns(rows), ['_id', 'name', 'age', 'email']);
  assert.deepEqual(gridColumns([{ fields: [{ name: 'v' }] }]), ['v']);
});

const cell = (kind: string, text: string, children: number | null = null): ViewCell => ({ name: 'f', kind, text, children });

test('cells show their text, with a tag where the number type would not show', () => {
  assert.deepEqual(cellDisplay(undefined), { text: 'No field', tag: null, tone: 'missing' });
  assert.deepEqual(cellDisplay(cell('Null', 'null')), { text: 'null', tag: null, tone: 'null' });
  assert.deepEqual(cellDisplay(cell('String', 'hello')), { text: 'hello', tag: null, tone: 'string' });
  assert.deepEqual(cellDisplay(cell('Int32', '3')), { text: '3', tag: null, tone: 'number' });
  assert.deepEqual(cellDisplay(cell('Int64', '3')), { text: '3', tag: 'Long', tone: 'number' });
  assert.deepEqual(cellDisplay(cell('Decimal128', '1.50')), { text: '1.50', tag: 'Dec', tone: 'number' });
  assert.deepEqual(cellDisplay(cell('Double', '2')), { text: '2', tag: 'Dbl', tone: 'number' });
  assert.deepEqual(cellDisplay(cell('Double', '-1e+21')), { text: '-1e+21', tag: 'Dbl', tone: 'number' });
  assert.deepEqual(cellDisplay(cell('Double', '2.5')), { text: '2.5', tag: null, tone: 'number' });
  assert.deepEqual(cellDisplay(cell('Object', '', 1)), { text: '{} 1 field', tag: null, tone: 'structure' });
  assert.deepEqual(cellDisplay(cell('Array', '', 3)), { text: '[] 3 items', tag: null, tone: 'structure' });
  assert.deepEqual(cellDisplay(cell('Array', '', 0)), { text: '[] empty', tag: null, tone: 'structure' });
  assert.deepEqual(cellDisplay(cell('ObjectId', '65a1')), { text: '65a1', tag: null, tone: 'id' });
  assert.equal(cellDisplay(cell('Date', '2023-11-14T22:13:20.123Z')).tone, 'date');
  assert.equal(cellDisplay(cell('Boolean', 'true')).tone, 'boolean');
  assert.equal(cellDisplay(cell('Binary', '12 bytes')).tone, 'other');
});

test('Stop is told apart from other errors', () => {
  assert.equal(wasStopped('Cancelled'), true);
  assert.equal(wasStopped(new Error('Cancelled')), true);
  assert.equal(wasStopped('Execution cancelled by the user'), false);
  assert.equal(wasStopped('The connection was closed'), false);
});

test('a read the server refuses (Unauthorized, code 13) is told apart from other errors', () => {
  const refused = 'Command failed: Error code 13 (Unauthorized): not authorized on sqlmate_counts to execute command { find: "system.views" }';
  assert.equal(wasUnauthorized(refused), true);
  assert.equal(wasUnauthorized(new Error(refused)), true);
  assert.equal(wasUnauthorized('Command failed: Error code 18 (AuthenticationFailed): Authentication failed.'), false);
  assert.equal(wasUnauthorized('Command failed: Error code 133 (FailedToSatisfyReadPreference): No primary'), false);
  assert.equal(wasUnauthorized('Cancelled'), false);
  assert.equal(unreadableText('sqlmate_counts', 'system.views'), 'Your MongoDB user may not read sqlmate_counts.system.views.');
});

test('a column badge names the sampled type and how many documents have the field', () => {
  const sample: SampleResult = {
    sampled: 200,
    fields: [
      { path: ['name'], present: 184, types: [['String', 184]], items: [] },
      { path: ['price'], present: 200, types: [['Double', 150], ['Int32', 50]], items: [] },
      { path: ['tags'], present: 1, types: [['Array', 1]], items: [['String', 3]] },
      { path: ['address', 'city'], present: 200, types: [['String', 200]], items: [] },
    ],
  };
  assert.equal(badgeText(sample, 'name'), 'String · 92%');
  assert.equal(badgeText(sample, 'price'), 'mixed · 100%');
  assert.equal(badgeText(sample, 'tags'), 'Array · <1%');
  assert.equal(badgeText({ sampled: 1000, fields: [{ path: ['a'], present: 999, types: [['Int32', 999]], items: [] }] }, 'a'), 'Int32 · >99%');
  assert.equal(badgeText(sample, 'city'), null);
  assert.equal(badgeText(sample, 'missing'), null);
  assert.equal(badgeText({ sampled: 0, fields: [] }, 'name'), null);
  assert.equal(badgeText(undefined, 'name'), null);
});

test('document sizes read in bytes, KB or MB', () => {
  assert.equal(sizeText(512), '512 B');
  assert.equal(sizeText(2_048), '2 KB');
  assert.equal(sizeText(13_002_342), '12.4 MB');
  assert.equal(sizeText(16 * 1024 * 1024), '16 MB');
});

test('a count or whole-document load cut short when the tab lost focus runs again when it comes back', () => {
  const counted = { filter: 'f', exact: 5, uncapped: false };
  assert.deepEqual(countToRun(undefined, 'f', false), { capped: true }, 'a new tab counts');
  assert.deepEqual(countToRun({ ...counted, filter: 'old' }, 'f', false), { capped: true }, 'a new filter counts');
  assert.equal(countToRun(counted, 'f', false), null, 'paging does not count again');
  assert.equal(countToRun({ ...counted, exact: 'running' }, 'f', true), null, 'a count of this tab still running');
  assert.deepEqual(countToRun({ ...counted, exact: 'running' }, 'f', false), { capped: true }, 'stopped when the tab lost focus');
  assert.deepEqual(countToRun({ ...counted, exact: 'running', uncapped: true }, 'f', false), { capped: false }, 'Count again stays uncapped');
  assert.equal(countToRun({ ...counted, exact: 'timeout' }, 'f', false), null, 'a timeout waits for Count again');

  const page = {}, other = {};
  assert.equal(needsWhole(null, page, false), true);
  assert.equal(needsWhole({ page: other, documents: null, error: null }, page, false), true, 'another page');
  assert.equal(needsWhole({ page, documents: {}, error: null }, page, false), false, 'loaded');
  assert.equal(needsWhole({ page, documents: null, error: 'refused' }, page, false), false, 'failed: Retry decides');
  assert.equal(needsWhole({ page, documents: null, error: null }, page, true), false, 'still loading in this tab');
  assert.equal(needsWhole({ page, documents: null, error: null }, page, false), true, 'left loading when the tab lost focus');
});
