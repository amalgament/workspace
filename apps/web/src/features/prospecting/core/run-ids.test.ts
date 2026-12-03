import { describe, expect, it } from 'vitest';
import {
  isDefinitiveFailure,
  MAX_PENDING_RUNS,
  PENDING_RUN_TTL_MS,
  pendingRunId,
  runKey,
  withoutPendingRun,
  withPendingRun,
} from './run-ids';

describe('pending run ids', () => {
  it('keys a request by kind, list and normalized inputs', () => {
    expect(
      runKey('find', undefined, {
        kind: 'people',
        name: ' Owners ',
        titles: ['Owner'],
        rows: undefined,
      })
    ).toBe(
      runKey('find', undefined, {
        titles: ['Owner'],
        name: 'Owners',
        kind: 'people',
      })
    );
    expect(runKey('refresh', 'l1')).not.toBe(runKey('emails', 'l1'));
    expect(runKey('refresh', 'l1')).not.toBe(runKey('refresh', 'l2'));
  });

  it('keeps several pending requests apart and expires them after a day', () => {
    const a = runKey('refresh', 'l1');
    const b = runKey('emails', 'l2');
    let runs = withPendingRun({}, a, 'run-a', 0);
    runs = withPendingRun(runs, b, 'run-b', 10);
    // The second request is answered; the first stays pending.
    runs = withoutPendingRun(runs, b);
    expect(pendingRunId(runs, a, 20)).toBe('run-a');
    expect(pendingRunId(runs, b, 20)).toBeUndefined();
    expect(pendingRunId(runs, a, PENDING_RUN_TTL_MS + 1)).toBeUndefined();
  });

  it('holds at most a bounded number, dropping the oldest', () => {
    let runs = {};
    for (let i = 0; i <= MAX_PENDING_RUNS; i++) {
      runs = withPendingRun(runs, runKey('refresh', `l${i}`), `r${i}`, i);
    }
    expect(Object.keys(runs)).toHaveLength(MAX_PENDING_RUNS);
    expect(pendingRunId(runs, runKey('refresh', 'l0'), 100)).toBeUndefined();
    expect(
      pendingRunId(runs, runKey('refresh', `l${MAX_PENDING_RUNS}`), 100)
    ).toBe(`r${MAX_PENDING_RUNS}`);
  });

  it('forgets an id only on a definitive answer', () => {
    expect(isDefinitiveFailure({ kind: 'running' })).toBe(false);
    expect(isDefinitiveFailure({ kind: 'other' })).toBe(false);
    expect(isDefinitiveFailure({ kind: 'invalid', message: 'paid' })).toBe(
      true
    );
    expect(isDefinitiveFailure({ kind: 'not_billable' })).toBe(true);
  });
});
