import { describe, expect, it } from 'vitest';
import { parseCall } from './protocol';

const DATABASE = '0b000000-0000-0000-0000-000000000001';
const TABLE = '0b000000-0000-0000-0000-000000000002';
const COLUMN = '0b000000-0000-0000-0000-000000000003';
const LEAD = '0b000000-0000-0000-0000-0000000000AA';

function optionsWrite(value: unknown) {
  return parseCall('addRow', {
    databaseId: DATABASE,
    tableId: TABLE,
    cells: { [COLUMN]: { type: 'options', value } },
  });
}

function written(value: unknown) {
  const call = optionsWrite(value)._unsafeUnwrap();
  if (call.method !== 'addRow') throw new Error('not an addRow');
  return call.cells[0]?.value;
}

describe('an options cell an app writes', () => {
  it('takes option ids', () => {
    expect(written([{ id: LEAD }])).toEqual({
      type: 'options',
      value: [{ id: LEAD.toLowerCase() }],
    });
    expect(written([LEAD])).toEqual({
      type: 'options',
      value: [{ id: LEAD.toLowerCase() }],
    });
  });

  it('takes exact labels, which the server matches to options', () => {
    expect(written(['Won', { label: 'Lead' }])).toEqual({
      type: 'options',
      value: [{ label: 'Won' }, { label: 'Lead' }],
    });
  });

  it('takes a select cell as readRows returns it, by its id', () => {
    const cell = { id: LEAD, label: 'Lead', ids: [LEAD], labels: ['Lead'] };
    expect(written(cell)).toEqual({
      type: 'options',
      value: [{ id: LEAD.toLowerCase() }],
    });
  });

  it('takes one option alone as a list of one', () => {
    expect(written('Won')).toEqual({
      type: 'options',
      value: [{ label: 'Won' }],
    });
  });

  it('refuses what names no option', () => {
    for (const value of [[''], [3], [{ id: 'not-an-id' }], [{}], [null]])
      expect(optionsWrite(value).isErr()).toBe(true);
    const tooMany = Array.from({ length: 51 }, () => 'Won');
    expect(optionsWrite(tooMany).isErr()).toBe(true);
  });
});
