import { describe, expect, it } from 'vitest';
import {
  asOfTime,
  barShare,
  binsOf,
  defaultDisplay,
  formatNumber,
  groupLabel,
  recordTarget,
} from './widget';

const DONE = '00000001-0000-0000-0002-000000000004';
const record = { entityType: 'document', id: 'd1', title: 'Ship it' };

describe('widget results', () => {
  it('labels groups by resolved name, then by person, and keeps the empty group apart', () => {
    const names = new Map([[DONE, 'Completed']]);
    expect(groupLabel(DONE, names)).toBe('Completed');
    expect(groupLabel('macro|bob@test.com', names)).toBe('bob@test.com');
    expect(groupLabel(null, names)).toBeNull();
  });

  it('turns groups into bins in the server order with their records', () => {
    const bins = binsOf(
      {
        kind: 'groups',
        groups: [
          { key: DONE, count: 3, records: [record] },
          { key: null, count: 1, records: [] },
        ],
      },
      new Map([[DONE, 'Completed']])
    );
    expect(bins).toEqual([
      { label: 'Completed', count: 3, records: [record] },
      { label: null, count: 1, records: [] },
    ]);
    expect(barShare(1, bins)).toBeCloseTo(1 / 3);
    expect(binsOf({ kind: 'number', value: 4 }, new Map())).toEqual([]);
  });

  it('gives an all-zero chart empty bars', () => {
    expect(barShare(0, [{ label: 'a', count: 0, records: [] }])).toBe(0);
  });

  it('formats sums to two places and counts plainly', () => {
    expect(formatNumber(1234, 'en-US')).toBe('1,234');
    expect(formatNumber(350.5, 'en-US')).toBe('350.50');
  });

  it('shows only the time for a result read today', () => {
    const now = new Date(2026, 10, 5, 15, 30);
    const today = new Date(2026, 10, 5, 15, 4).toISOString();
    const earlier = new Date(2026, 10, 3, 9, 0).toISOString();
    expect(asOfTime(today, now, 'en-US')).toBe('3:04 PM');
    expect(asOfTime(earlier, now, 'en-US')).toBe('Nov 3, 9:00 AM');
  });

  it('opens documents and projects directly and rows through their database', () => {
    expect(recordTarget(record)).toEqual({ type: 'md', id: 'd1' });
    expect(
      recordTarget({
        entityType: 'database_row',
        id: 'r1',
        title: 'Deal',
        databaseId: 'db1',
      })
    ).toEqual({ type: 'database', id: 'db1' });
    expect(
      recordTarget({ entityType: 'database_row', id: 'r1', title: 'Deal' })
    ).toBeUndefined();
  });

  it('starts each query kind on its natural display', () => {
    expect(defaultDisplay('group_count')).toBe('bar');
    expect(defaultDisplay('list')).toBe('list');
    expect(defaultDisplay('sum')).toBe('number');
  });
});
