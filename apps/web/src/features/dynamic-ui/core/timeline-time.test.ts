import { describe, expect, it } from 'vitest';
import { timelineEventTime } from './timeline-time';

// 05:45 UTC on November 19 is 22:45 on November 18 in Denver.
const event = { time: '05:45 UTC', at: '2026-11-19T05:45:00Z' };
const lateEveningInDenver = new Date('2026-11-19T06:16:00Z');

describe('timelineEventTime', () => {
  it("shows a moment in the viewer's time zone, not the zone it was written in", () => {
    expect(
      timelineEventTime(event, {
        now: lateEveningInDenver,
        timeZone: 'America/Denver',
      })
    ).toBe('10:45 PM');
  });

  it('shows the same moment differently to a viewer elsewhere', () => {
    expect(
      timelineEventTime(event, {
        now: lateEveningInDenver,
        timeZone: 'Asia/Tokyo',
      })
    ).toBe('2:45 PM');
    expect(
      timelineEventTime(event, { now: lateEveningInDenver, timeZone: 'UTC' })
    ).toBe('5:45 AM');
  });

  it("names the day when the moment is not on the viewer's today", () => {
    // The next afternoon in Denver, the event was yesterday evening.
    expect(
      timelineEventTime(event, {
        now: new Date('2026-11-19T21:00:00Z'),
        timeZone: 'America/Denver',
      })
    ).toBe('Nov 18, 10:45 PM');
    expect(
      timelineEventTime(event, {
        now: new Date('2027-01-02T21:00:00Z'),
        timeZone: 'America/Denver',
      })
    ).toBe('Nov 18, 2026, 10:45 PM');
  });

  it('reads an offset as the moment it names', () => {
    expect(
      timelineEventTime(
        { time: 'evening', at: '2026-11-18T22:45:00-07:00' },
        { now: lateEveningInDenver, timeZone: 'America/Denver' }
      )
    ).toBe('10:45 PM');
  });

  it("keeps the event's own label when it names no moment", () => {
    const viewer = { now: lateEveningInDenver, timeZone: 'America/Denver' };
    expect(timelineEventTime({ time: 'Yesterday' }, viewer)).toBe('Yesterday');
    // A bare date or a time with no offset would shift by the viewer's offset.
    expect(
      timelineEventTime({ time: 'Nov 19', at: '2026-11-19' }, viewer)
    ).toBe('Nov 19');
    expect(
      timelineEventTime({ time: '5:45am', at: '2026-11-19T05:45:00' }, viewer)
    ).toBe('5:45am');
    expect(timelineEventTime({ time: 'Soon', at: 'tomorrow' }, viewer)).toBe(
      'Soon'
    );
  });
});
