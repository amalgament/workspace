import { describe, expect, it } from 'vitest';
import { sitesOf, stringOffsets, wordOffsets } from './call-sites';

// The same script as `each_gap_names_the_handler_or_function_it_is_in` in
// crates/app_publishing/src/domain/visitor_reach/test.rs: both scans must
// name the same places.
const JS = [
  "const form = document.getElementById('contact');",
  'async function loadEntries() {',
  "  const { rows } = await workspace.readRows({ databaseId: DB, sql: 'SELECT 1' });",
  '}',
  "form.addEventListener('submit', async (event) => {",
  '  event.preventDefault();',
  "  await workspace.runAction('sendMessage', { name: form.name.value });",
  '  loadEntries();',
  '});',
  'const total = (a + b);',
  "document.querySelector('#print').addEventListener('click', () => { workspace.print({}); });",
  "workspace.copyText('top level');",
].join('\n');

describe('call sites', () => {
  it('names the handler or function each call is in', () => {
    expect(sitesOf(JS, wordOffsets(JS, 'readRows'))).toEqual([
      'function loadEntries',
    ]);
    expect(sitesOf(JS, stringOffsets(JS, 'sendMessage'))).toEqual([
      'the submit handler on form',
    ]);
    expect(sitesOf(JS, wordOffsets(JS, 'print'))).toEqual([
      "the click handler on document.querySelector('#print')",
    ]);
    expect(sitesOf(JS, wordOffsets(JS, 'copyText'))).toEqual([]);
  });

  it('names an arrow function assigned to a name', () => {
    const js =
      'const save = async (row) => { await workspace.updateRow(row); };';
    expect(sitesOf(js, wordOffsets(js, 'updateRow'))).toEqual([
      'function save',
    ]);
  });
});
