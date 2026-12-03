/**
 * The time a timeline event shows. The model writes a view once and everyone
 * who can open the conversation reads it, so an event with a clock time
 * carries the moment itself (`at`) and each viewer sees it in their own time
 * zone. `time` is the model's own label, shown when there is no moment.
 */

type TimedEvent = { time: string; at?: string };

type Viewer = {
  /** The viewer's present moment. Defaults to now. */
  now?: Date;
  /** The viewer's IANA time zone. Defaults to the device's. */
  timeZone?: string;
};

/**
 * A date, a clock time, and "Z" or a UTC offset. A bare date or a time with
 * no offset names no moment, and would shift by the viewer's offset.
 */
const INSTANT =
  /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(:\d{2}(\.\d+)?)?(Z|[+-]\d{2}:?\d{2})$/i;

function parseInstant(at: string | undefined): Date | undefined {
  const text = at?.trim();
  if (!text || !INSTANT.test(text)) return undefined;
  const instant = new Date(text);
  return Number.isNaN(instant.getTime()) ? undefined : instant;
}

/** The calendar and clock fields of `date` as `timeZone` reads them. */
function fields(date: Date, timeZone?: string): Record<string, string> {
  const parts = new Intl.DateTimeFormat('en-US', {
    year: 'numeric',
    month: 'short',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    hour12: true,
    timeZone,
  }).formatToParts(date);
  return Object.fromEntries(parts.map((part) => [part.type, part.value]));
}

/**
 * `instant` in the viewer's time zone: "10:45 PM" on the viewer's today,
 * "Nov 18, 10:45 PM" on another day of this year, and with the year
 * otherwise.
 */
export function formatTimelineInstant(
  instant: Date,
  viewer: Viewer = {}
): string {
  const at = fields(instant, viewer.timeZone);
  const now = fields(viewer.now ?? new Date(), viewer.timeZone);
  const clock = `${at.hour}:${at.minute} ${at.dayPeriod}`;
  if (at.year !== now.year) {
    return `${at.month} ${at.day}, ${at.year}, ${clock}`;
  }
  if (at.month !== now.month || at.day !== now.day) {
    return `${at.month} ${at.day}, ${clock}`;
  }
  return clock;
}

/**
 * What an event's time line reads: its moment in the viewer's time zone, or
 * its own label when it names no moment.
 */
export function timelineEventTime(
  event: TimedEvent,
  viewer: Viewer = {}
): string {
  const instant = parseInstant(event.at);
  return instant ? formatTimelineInstant(instant, viewer) : event.time;
}
