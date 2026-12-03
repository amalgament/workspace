import { describe, expect, it } from 'vitest';
import {
  type CalendarLayout,
  calendarDateColumns,
  calendarEntries,
  cellForDay,
  movedCell,
} from './calendar';
import type { DatabaseViewColumn } from './database-view';
import type { DatabaseRow } from './table';

const column = (
  id: string,
  dataType: DatabaseViewColumn['dataType'],
  extra: Partial<DatabaseViewColumn> = {}
): DatabaseViewColumn => ({
  id,
  name: id,
  dataType,
  isMultiSelect: false,
  options: [],
  writable: true,
  ...extra,
});

const title = column('title', 'STRING');
const publishAt = column('publishAt', 'DATE');
const runs = column('runs', 'DATE_RANGE');
const status = column('status', 'SELECT_STRING', {
  options: [
    { id: 'scheduled', label: 'Scheduled', color: 'blue' },
    { id: 'draft', label: 'Draft', color: null },
  ],
});
const columns = [title, publishAt, runs, status];

const layout = (date: string): CalendarLayout => ({
  kind: 'calendar',
  date,
  title: 'title',
  entryFields: ['status'],
  colorBy: 'status',
  period: 'month',
});

describe('calendarEntries', () => {
  it('places a whole day, an instant and a range, and lists empty cells apart', () => {
    const rows: DatabaseRow[] = [
      {
        rowId: 'day',
        cells: {
          title: 'Launch post',
          publishAt: '2026-12-01T00:00:00.000Z',
          status: 'Scheduled',
        },
      },
      {
        rowId: 'timed',
        cells: {
          title: 'Reel',
          publishAt: '2026-12-02T15:30:00.000Z',
          status: 'Draft',
        },
      },
      { rowId: 'none', cells: { title: 'Idea', publishAt: null } },
    ];

    const { entries, undated } = calendarEntries(
      rows,
      layout('publishAt'),
      columns
    );

    expect(entries.map((entry) => entry.rowId)).toEqual(['day', 'timed']);
    const [day, timed] = entries;
    expect(day?.allDay).toBe(true);
    expect(day?.start).toEqual(new Date(2026, 11, 1));
    expect(day?.end).toEqual(new Date(2026, 11, 2));
    expect(day?.tint).toBe('blue');
    expect(day?.fields).toEqual(['Scheduled']);
    expect(timed?.allDay).toBe(false);
    expect(timed?.start.toISOString()).toBe('2026-12-02T15:30:00.000Z');
    expect(timed?.tint).toBeUndefined();
    expect(undated.map((row) => row.rowId)).toEqual(['none']);
  });

  it('spans an all-day range to the day after its last day', () => {
    const { entries } = calendarEntries(
      [
        {
          rowId: 'trip',
          cells: {
            title: 'Trip',
            runs: '2026-12-01T00:00:00.000Z/2026-12-03T00:00:00.000Z',
          },
        },
      ],
      layout('runs'),
      columns
    );

    expect(entries[0]?.start).toEqual(new Date(2026, 11, 1));
    expect(entries[0]?.end).toEqual(new Date(2026, 11, 4));
  });

  it('lists every row as undated when the date column is gone', () => {
    const { entries, undated } = calendarEntries(
      [{ rowId: 'a', cells: { title: 'A' } }],
      layout('removed'),
      columns
    );

    expect(entries).toEqual([]);
    expect(undated).toHaveLength(1);
  });
});

describe('movedCell', () => {
  it('keeps a day a day and an instant an instant', () => {
    expect(
      movedCell(
        publishAt,
        '2026-12-01T00:00:00.000Z',
        new Date(2026, 11, 5),
        null,
        true
      )
    ).toBe('2026-12-05T00:00:00.000Z');
    const moved = new Date('2026-12-05T16:00:00.000Z');
    expect(
      movedCell(publishAt, '2026-12-02T15:30:00.000Z', moved, null, false)
    ).toBe('2026-12-05T16:00:00.000Z');
  });

  it('moves an all-day range by its new days, the exclusive end back to its last day', () => {
    expect(
      movedCell(
        runs,
        '2026-12-01T00:00:00.000Z/2026-12-03T00:00:00.000Z',
        new Date(2026, 11, 8),
        new Date(2026, 11, 11),
        true
      )
    ).toBe('2026-12-08T00:00:00.000Z/2026-12-10T00:00:00.000Z');
  });
});

describe('calendarDateColumns and cellForDay', () => {
  it('offers date and date-range columns and starts a new record on the day', () => {
    expect(calendarDateColumns(columns).map((entry) => entry.id)).toEqual([
      'publishAt',
      'runs',
    ]);
    expect(cellForDay(publishAt, new Date(2026, 11, 9))).toBe(
      '2026-12-09T00:00:00.000Z'
    );
    expect(cellForDay(runs, new Date(2026, 11, 9))).toBe(
      '2026-12-09T00:00:00.000Z/2026-12-09T00:00:00.000Z'
    );
  });
});
