import { MacroError } from '../../utils';

/**
 * Weekday names in the scheduler's order: its `1` is `SUN`. The scheduler's
 * cron engine numbers weekdays 1 = Sunday to 7 = Saturday, while standard
 * cron has 0 or 7 = Sunday, so `5` is Thursday here and Friday there. A name
 * is the same day in both, so routines are written with names only.
 */
const NAMES = ['SUN', 'MON', 'TUE', 'WED', 'THU', 'FRI', 'SAT'] as const;

/** The day-of-week field of a six- or seven-field expression. */
function weekdayField(schedule: string): string | undefined {
  const fields = schedule.trim().split(/\s+/);
  return fields.length === 6 || fields.length === 7 ? fields[5] : undefined;
}

/**
 * Refuse a cron `schedule` whose day-of-week field names a day by number,
 * naming the fix. A step after `/` is a count, not a day, and stays a number.
 */
export function requireWeekdayNames(schedule: string): void {
  const field = weekdayField(schedule);
  if (field === undefined) return;
  const numbered = field
    .split(',')
    .some((item) => /\d/.test(item.split('/')[0] ?? ''));
  if (!numbered) return;
  throw new MacroError(
    `The weekday field \`${field}\` of \`${schedule}\` uses numbers. Write weekdays by name: ` +
      'SUN, MON, TUE, WED, THU, FRI, SAT, a range such as MON-FRI or a list such as MON,WED,FRI. ' +
      'Numbers are refused because cron dialects count them differently (here 1 is Sunday and 5 ' +
      'is Thursday; in standard cron 5 is Friday). For example `0 0 8 * * FRI` runs every Friday at 8:00.',
  );
}

/**
 * A saved schedule with its weekday numbers written as the names the
 * scheduler reads them as (`2-6` is `MON-FRI`): the same days. Anything that
 * does not convert cleanly comes back as saved.
 */
export function withWeekdayNames(schedule: string): string {
  const fields = schedule.trim().split(/\s+/);
  if (fields.length !== 6 && fields.length !== 7) return schedule;
  const name = (day: string) =>
    /^[1-7]$/.test(day) ? NAMES[Number(day) - 1] : undefined;
  const named: string[] = [];
  for (const item of (fields[5] ?? '').split(',')) {
    const [days = '', step] = item.split('/');
    let written = days;
    if (/\d/.test(days)) {
      const ends = days.split('-').map(name);
      if (ends.length > 2 || ends.some((end) => end === undefined)) {
        return schedule;
      }
      written = ends.join('-');
    }
    named.push(step === undefined ? written : `${written}/${step}`);
  }
  fields[5] = named.join(',');
  return fields.join(' ');
}
