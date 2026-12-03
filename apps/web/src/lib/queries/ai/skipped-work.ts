import { accountOrigin } from '@core/constant/brand';
import { throwOnErr } from '@core/util/result';
import { createQueryKeys } from '@lukemorales/query-key-factory';
import { skippedWorkClient } from '@service-cognition/skipped-work';
import { queryOptions, useQuery } from '@tanstack/solid-query';

export type { SkippedWork } from '@service-cognition/skipped-work';

const skippedWorkKeys = createQueryKeys('skippedAiWork', { week: null });

/**
 * AI work skipped this week for lack of credits. Only asked where AI is paid
 * from organization credits on the account site; elsewhere it stays idle.
 */
export function useSkippedAiWorkQuery() {
  return useQuery(() =>
    skippedAiWorkQueryOptions(accountOrigin() !== undefined)
  );
}

function skippedAiWorkQueryOptions(enabled: boolean) {
  return queryOptions({
    queryKey: skippedWorkKeys.week.queryKey,
    queryFn: () => throwOnErr(() => skippedWorkClient.get()),
    staleTime: 5 * 60 * 1000,
    throwOnError: false,
    retry: 1,
    enabled,
  });
}
