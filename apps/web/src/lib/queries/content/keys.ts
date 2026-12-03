import { createQueryKeys } from '@lukemorales/query-key-factory';

/** Keyed by viewer so one account's posts never show for another. */
export const contentKeys = createQueryKeys('content', {
  accounts: (userId: string | undefined, session: number | undefined) => [
    userId,
    session,
  ],
  posts: (userId: string | undefined, session: number | undefined) => [
    userId,
    session,
  ],
});
