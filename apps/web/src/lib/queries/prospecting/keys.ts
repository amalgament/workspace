import { createQueryKeys } from '@lukemorales/query-key-factory';

/** Keyed by viewer so one account's lists never show for another. */
export const prospectingKeys = createQueryKeys('prospecting', {
  status: (userId: string | undefined, session: number | undefined) => [
    userId,
    session,
  ],
  lists: (userId: string | undefined, session: number | undefined) => [
    userId,
    session,
  ],
  rows: (
    userId: string | undefined,
    session: number | undefined,
    listId: string
  ) => [userId, session, listId],
  runs: (
    userId: string | undefined,
    session: number | undefined,
    listId: string | undefined
  ) => [userId, session, listId],
  limits: (userId: string | undefined, session: number | undefined) => [
    userId,
    session,
  ],
  estimate: (search: string) => [search],
});
