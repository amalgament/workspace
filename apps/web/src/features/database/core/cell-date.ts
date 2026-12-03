import type { DatabaseCellValue } from './database-view';

/** A date cell stores its calendar day as UTC midnight (RFC 3339). */
export function toCellDate(date: Date): string {
  const month = String(date.getMonth() + 1).padStart(2, '0');
  const day = String(date.getDate()).padStart(2, '0');
  return `${date.getFullYear()}-${month}-${day}T00:00:00.000Z`;
}

/** The stored calendar day as a local date, for pickers that work locally. */
export function fromCellDate(value: DatabaseCellValue): Date | null {
  const match =
    typeof value === 'string' ? /^(\d{4})-(\d{2})-(\d{2})/.exec(value) : null;
  if (!match) return null;
  return new Date(Number(match[1]), Number(match[2]) - 1, Number(match[3]));
}

/** Whether a stored instant is a whole day: UTC midnight, the form a date cell stores a day in. */
function isStoredDay(value: string): boolean {
  return /T00:00(:00(\.0+)?)?(Z|\+00:00)$/.test(value);
}

/**
 * A date cell as a local day and, when it holds a moment rather than a whole
 * day, its local `HH:mm` time.
 */
export function cellDateTime(value: DatabaseCellValue): {
  day: Date | null;
  time: string | null;
} {
  if (typeof value !== 'string' || value === '')
    return { day: null, time: null };
  if (isStoredDay(value)) return { day: fromCellDate(value), time: null };
  const instant = new Date(value);
  if (!Number.isFinite(instant.getTime())) return { day: null, time: null };
  const hours = String(instant.getHours()).padStart(2, '0');
  const minutes = String(instant.getMinutes()).padStart(2, '0');
  return {
    day: new Date(instant.getFullYear(), instant.getMonth(), instant.getDate()),
    time: `${hours}:${minutes}`,
  };
}

/**
 * The cell for `day` at the local `time` (`HH:mm`): the moment, or the whole
 * day when there is no time.
 */
export function toCellDateTime(day: Date, time: string | null): string {
  if (!time) return toCellDate(day);
  const [hours, minutes] = time.split(':').map(Number);
  return new Date(
    day.getFullYear(),
    day.getMonth(),
    day.getDate(),
    hours ?? 0,
    minutes ?? 0
  ).toISOString();
}
