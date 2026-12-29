import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

// A table card in the Relationship Map is a fixed-height button. Browsers centre a button's
// contents vertically, so a table with few columns had its title pushed down from the top.
// The card lays its contents out from the top, and the lines under the columns are blocks,
// so the gap between rows applies to them too.
const source = readFileSync('src/components/RelationshipMapDialog.tsx', 'utf8');
const card = source.slice(source.indexOf('data-node="true"'), source.indexOf('</button>', source.indexOf('data-node="true"')));

test('the check reads the table card', () => {
  assert.ok(card.includes('more columns'));
  assert.ok(card.includes('Not in the selected database'));
});

test('a table card lays its contents out from the top', () => {
  const classes = card.match(/className=\{`([^`]*)/)?.[1] ?? '';
  assert.match(classes, /(?:^|\s)flex(?:\s|$)/);
  assert.match(classes, /(?:^|\s)flex-col(?:\s|$)/);
});

test('the lines under a card\'s columns take the same gap as the rows', () => {
  const lines = card.split('\n').filter(line => line.includes('more columns') || line.includes('Not in the selected database'));
  assert.equal(lines.length, 2);
  for (const line of lines) assert.match(line, /className="(?:[^"]*\s)?block(?:\s|")/, line.trim());
});

const constant = (name: string) => Number(source.match(new RegExp(`const ${name} = (\\d+);`))?.[1]);

test('a table card takes its size from the layout, and fits a header, four columns and one more line', () => {
  // The header is 34.5 px: a 17.5 px badge beside the 16 px title, 16 px of padding and a 1 px rule.
  // The list is 115 px: 16 px of padding, five 15 px lines (four columns and "+N more columns") and
  // four 6 px gaps. The card's border adds 2 px, so the card needs 151.5 px.
  assert.ok(constant('CARD_HEIGHT') >= 152, `CARD_HEIGHT is ${constant('CARD_HEIGHT')}`);
  assert.doesNotMatch(card.match(/className=\{`([^`]*)/)?.[1] ?? '', /(?:^|\s)[hw]-\[/);
  assert.match(card, /style=\{\{\s*width: CARD_WIDTH, height: CARD_HEIGHT\s*\}\}/);
});

test('stacked cards keep their gap when the card height changes', () => {
  assert.doesNotMatch(source, /\b166\b/);
  assert.match(source, /const ROW_PITCH = CARD_HEIGHT \+ \d+;/);
});
