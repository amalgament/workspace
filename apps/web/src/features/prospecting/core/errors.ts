import { ThrownResultError } from '@core/util/result';

/** What the person is told when a prospecting request fails. */
export type ProspectingFailure =
  | { kind: 'invalid'; message: string }
  | { kind: 'not_available' }
  | { kind: 'not_billable' }
  | { kind: 'running' }
  | { kind: 'other' };

/** Reads the server's `{ code, message }` out of a rejected mutation. */
export function prospectingFailure(error: unknown): ProspectingFailure {
  if (!(error instanceof ThrownResultError)) return { kind: 'other' };
  const first = error.errors[0];
  if (first?.code === 'invalid')
    return { kind: 'invalid', message: first.message };
  if (first?.code === 'not_available') return { kind: 'not_available' };
  if (first?.code === 'not_billable') return { kind: 'not_billable' };
  if (first?.code === 'run_running') return { kind: 'running' };
  return { kind: 'other' };
}
