/**
 * A calendar view's entries: one per row, placed by a date or date-range
 * column, and the cell a moved entry writes back.
 */

import type { ViewLayout } from '@service-storage/generated/schemas/viewLayout';
import { fromCellDate, toCellDate } from './cell-date';
import { cellTimeRange, toCellTimeRange } from './cell-date-range';
import type { DatabaseCellValue, DatabaseViewColumn } from './database-view';
import { cellTitle, type DatabaseRow, rowValue } from './table';
import { fieldText, timelineBarColor } from './timeline-bar';

/** A view laid out as a calendar. */
export type CalendarLayout = Extract<ViewLayout, { kind: 'calendar' }>;

/** One row on the calendar. An all-day entry's `end` is the day after its last day, as FullCalendar takes it. */
export type CalendarEntry = {
  rowId: string;
  title: string;
  start: Date;
  end: Date;
  allDay: boolean;
  tint: string | undefined;
  fields: string[];
};

/** The columns a calendar can place its entries by: date and date-range columns. */
export function calendarDateColumns(
  columns: readonly DatabaseViewColumn[]
): DatabaseViewColumn[] {
  return columns.filter(
    (column) =>
      (column.dataType === 'DATE' || column.dataType === 'DATE_RANGE') &&
      !column.relation
  );
}

/** Whether a stored instant is a whole day: UTC midnight, the form date cells store a calendar day in. */
function isStoredDay(value: string): boolean {
  return /T00:00(:00(\.0+)?)?(Z|\+00:00)$/.test(value);
}

function nextDay(date: Date): Date {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() + 1);
}

function previousDay(date: Date): Date {
  return new Date(date.getFullYear(), date.getMonth(), date.getDate() - 1);
}

/** Where a cell places its row: a whole day, or an instant; `undefined` when empty or unreadable. */
function placement(
  column: DatabaseViewColumn,
  value: DatabaseCellValue
): Pick<CalendarEntry, 'start' | 'end' | 'allDay'> | undefined {
  if (value === null || value === '') return undefined;
  if (column.dataType === 'DATE_RANGE') {
    const range = cellTimeRange(value);
    if (!range) return undefined;
    return range.allDay
      ? { start: range.start, end: nextDay(range.end), allDay: true }
      : { start: range.start, end: range.end, allDay: false };
  }
  if (typeof value !== 'string') return undefined;
  if (isStoredDay(value)) {
    const day = fromCellDate(value);
    return day ? { start: day, end: nextDay(day), allDay: true } : undefined;
  }
  const instant = new Date(value);
  if (!Number.isFinite(instant.getTime())) return undefined;
  return { start: instant, end: instant, allDay: false };
}

/**
 * The calendar's entries, in row order, and the rows it cannot place: those
 * whose date cell is empty or unreadable.
 */
export function calendarEntries(
  rows: readonly DatabaseRow[],
  layout: CalendarLayout,
  columns: readonly DatabaseViewColumn[]
): { entries: CalendarEntry[]; undated: DatabaseRow[] } {
  const dateColumn = calendarDateColumns(columns).find(
    (column) => column.id === layout.date
  );
  const titleColumn = columns.find((column) => column.id === layout.title);
  const colorColumn = columns.find((column) => column.id === layout.colorBy);
  const fieldColumns = (layout.entryFields ?? []).flatMap((id) => {
    const column = columns.find(
      (entry) =>
        entry.id === id && entry.id !== layout.date && entry.id !== layout.title
    );
    return column ? [column] : [];
  });
  const entries: CalendarEntry[] = [];
  const undated: DatabaseRow[] = [];
  for (const row of rows) {
    const placed =
      dateColumn && placement(dateColumn, rowValue(row, dateColumn.id));
    if (!placed) {
      undated.push(row);
      continue;
    }
    entries.push({
      rowId: row.rowId,
      title: cellTitle(row, titleColumn),
      ...placed,
      tint: timelineBarColor(row, colorColumn).tint,
      fields: fieldColumns
        .map((column) => fieldText(column, row))
        .filter((text) => text !== ''),
    });
  }
  return { entries, undated };
}

/**
 * The cell an entry writes once moved to start at `start` (and, for a
 * range, to end at `end`, FullCalendar's exclusive end for an all-day
 * entry). A day stays a day and an instant stays an instant: a whole-day
 * date moves to another day, a timed one keeps its time of day as dragged.
 */
export function movedCell(
  column: DatabaseViewColumn,
  previous: DatabaseCellValue,
  start: Date,
  end: Date | null,
  allDay: boolean
): DatabaseCellValue {
  if (column.dataType === 'DATE_RANGE') {
    const was = cellTimeRange(previous);
    const keptLength = was ? was.end.getTime() - was.start.getTime() : 0;
    if (allDay)
      return toCellTimeRange({
        allDay: true,
        start,
        end: end ? previousDay(end) : new Date(start.getTime() + keptLength),
      });
    return toCellTimeRange({
      allDay: false,
      start,
      end: end ?? new Date(start.getTime() + keptLength),
    });
  }
  return allDay ? toCellDate(start) : start.toISOString();
}

/** The cell a record created on `day` starts with: that day, or for a range, that one day. */
export function cellForDay(
  column: DatabaseViewColumn,
  day: Date
): DatabaseCellValue {
  return column.dataType === 'DATE_RANGE'
    ? toCellTimeRange({ allDay: true, start: day, end: day })
    : toCellDate(day);
}
