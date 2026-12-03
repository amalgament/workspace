import type { ProspectingFailure } from './errors';

/** Pending runs kept at most, and for how long. */
export const MAX_PENDING_RUNS = 20;
export const PENDING_RUN_TTL_MS = 24 * 60 * 60 * 1000;

/** Run ids of requests without a definitive answer yet, by request key. */
export type PendingRuns = Record<string, { runId: string; at: number }>;

/** A value with object keys sorted and strings trimmed, for a stable key. */
function normalized(value: unknown): unknown {
  if (typeof value === 'string') return value.trim();
  if (Array.isArray(value)) return value.map(normalized);
  if (value && typeof value === 'object') {
    return Object.fromEntries(
      Object.entries(value)
        .filter(([, field]) => field !== undefined)
        .sort(([a], [b]) => a.localeCompare(b))
        .map(([key, field]) => [key, normalized(field)])
    );
  }
  return value;
}

/**
 * A stable key for one request: its kind, its list, and its normalized
 * inputs. The same request after a reload gets the same key.
 */
export function runKey(
  action: 'find' | 'refresh' | 'emails',
  listId: string | undefined,
  inputs: unknown = null
): string {
  return JSON.stringify([action, listId ?? null, normalized(inputs)]);
}

/** The run id a still-pending request with `key` was sent with, if any. */
export function pendingRunId(
  runs: PendingRuns,
  key: string,
  now: number
): string | undefined {
  const pending = runs[key];
  if (!pending || now - pending.at > PENDING_RUN_TTL_MS) return undefined;
  return pending.runId;
}

/** `runs` with `key` pending under `runId`, expired and oldest dropped. */
export function withPendingRun(
  runs: PendingRuns,
  key: string,
  runId: string,
  now: number
): PendingRuns {
  const kept = Object.entries({ ...runs, [key]: { runId, at: now } })
    .filter(([, pending]) => now - pending.at <= PENDING_RUN_TTL_MS)
    .sort(([, a], [, b]) => b.at - a.at)
    .slice(0, MAX_PENDING_RUNS);
  return Object.fromEntries(kept);
}

/** `runs` without `key`. */
export function withoutPendingRun(runs: PendingRuns, key: string): PendingRuns {
  const { [key]: _answered, ...rest } = runs;
  return rest;
}

/**
 * Whether a failed request's answer is final, so its run id can be
 * forgotten. A run still going and a failure with no answer (network,
 * server error) are not: the retry must send the same id.
 */
export function isDefinitiveFailure(failure: ProspectingFailure): boolean {
  return failure.kind !== 'running' && failure.kind !== 'other';
}
