import { expect, it } from 'vitest';
import {
  cellDateTime,
  fromCellDate,
  toCellDate,
  toCellDateTime,
} from './cell-date';

it('stores the picked local day as UTC midnight', () => {
  expect(toCellDate(new Date(2025, 11, 31, 23, 30))).toBe(
    '2025-12-31T00:00:00.000Z'
  );
});

it('reads the stored day back as that local calendar day', () => {
  const date = fromCellDate('2025-07-19T00:00:00.000Z');
  expect([date?.getFullYear(), date?.getMonth(), date?.getDate()]).toEqual([
    2025, 6, 19,
  ]);
  expect(fromCellDate(null)).toBeNull();
  expect(fromCellDate('not a date')).toBeNull();
});

it('reads a whole day as a day with no time, and a moment with its local time', () => {
  expect(cellDateTime('2026-12-01T00:00:00.000Z')).toEqual({
    day: new Date(2026, 11, 1),
    time: null,
  });
  const moment = new Date(2026, 11, 1, 9, 30);
  expect(cellDateTime(moment.toISOString())).toEqual({
    day: new Date(2026, 11, 1),
    time: '09:30',
  });
  expect(cellDateTime(null)).toEqual({ day: null, time: null });
});

it('writes a day at a time as that moment, and without one as the whole day', () => {
  expect(toCellDateTime(new Date(2026, 11, 1), null)).toBe(
    '2026-12-01T00:00:00.000Z'
  );
  expect(toCellDateTime(new Date(2026, 11, 1), '14:05')).toBe(
    new Date(2026, 11, 1, 14, 5).toISOString()
  );
});
