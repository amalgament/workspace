import { makePersistedState } from '@app/lib/persistence';
import { createUserScopedStorage } from '@core/util/userScopedStorage';
import { createSignal } from 'solid-js';
import { z } from 'zod';
import {
  type PendingRuns,
  pendingRunId,
  withoutPendingRun,
  withPendingRun,
} from '../core/run-ids';

const PENDING_RUNS_SCHEMA = z.record(
  z.string(),
  z.object({ runId: z.string(), at: z.number() })
);

/**
 * The run ids of paid requests without a definitive answer, kept per person
 * in local storage (in memory when storage is unavailable) so a retry after
 * a reload names the same run and is never charged twice.
 */
export function createPendingRuns(
  userId: string | undefined,
  now: () => number = Date.now
) {
  const storage = createUserScopedStorage('prospecting-pending-runs-v1');
  const [runs, setRuns] = makePersistedState(createSignal<PendingRuns>({}), {
    storages: {
      restore: () => {
        if (!userId) return;
        const stored = storage.read(userId);
        if (!stored) return;
        try {
          const parsed = PENDING_RUNS_SCHEMA.safeParse(JSON.parse(stored));
          return parsed.success ? parsed.data : undefined;
        } catch {
          return undefined;
        }
      },
      write: (value) => {
        if (!userId) return;
        storage.write(userId, JSON.stringify(value));
      },
    },
  });

  return {
    /** The id a pending request with `key` was sent with, if any. */
    runId: (key: string) => pendingRunId(runs(), key, now()),
    /** Remember `runId` for `key` until a definitive answer. */
    keep: (key: string, runId: string) =>
      setRuns((current) => withPendingRun(current, key, runId, now())),
    /** Forget `key`'s run id: it was answered definitively. */
    forget: (key: string) =>
      setRuns((current) => withoutPendingRun(current, key)),
  };
}
