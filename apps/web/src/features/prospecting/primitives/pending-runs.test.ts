import { createRoot } from 'solid-js';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { runKey } from '../core/run-ids';
import { createPendingRuns } from './pending-runs';

let values: Map<string, string>;

beforeEach(() => {
  values = new Map();
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => values.set(key, value),
    removeItem: (key: string) => values.delete(key),
  });
});

afterEach(() => vi.unstubAllGlobals());

function open(userId = 'macro|u@example.invalid') {
  return createRoot((dispose) => ({
    runs: createPendingRuns(userId),
    dispose,
  }));
}

describe('pending runs', () => {
  it('names the same run after a reload', () => {
    const key = runKey('refresh', 'l1');
    const first = open();
    first.runs.keep(key, 'run-1');
    first.dispose();
    const reloaded = open();
    expect(reloaded.runs.runId(key)).toBe('run-1');
    reloaded.dispose();
  });

  it('keeps one request pending while another is answered', () => {
    const a = runKey('refresh', 'l1');
    const b = runKey('find', undefined, { kind: 'people', titles: ['Owner'] });
    const tab = open();
    tab.runs.keep(a, 'run-a');
    tab.runs.keep(b, 'run-b');
    tab.runs.forget(b);
    tab.dispose();
    const reloaded = open();
    expect(reloaded.runs.runId(a)).toBe('run-a');
    expect(reloaded.runs.runId(b)).toBeUndefined();
    reloaded.dispose();
  });

  it('keeps ids per person and works without storage', () => {
    const key = runKey('emails', 'l1');
    const mine = open('macro|a@example.invalid');
    mine.runs.keep(key, 'run-a');
    mine.dispose();
    const theirs = open('macro|b@example.invalid');
    expect(theirs.runs.runId(key)).toBeUndefined();
    theirs.dispose();
    vi.stubGlobal('localStorage', {
      getItem: () => {
        throw new Error('blocked');
      },
      setItem: () => {
        throw new Error('blocked');
      },
      removeItem: () => {},
    });
    const blocked = open();
    blocked.runs.keep(key, 'run-m');
    expect(blocked.runs.runId(key)).toBe('run-m');
    blocked.dispose();
  });
});
