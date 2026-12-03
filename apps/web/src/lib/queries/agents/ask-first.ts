import { throwOnErr } from '@core/util/result';
import { queryClient } from '@queries/client';
import {
  type AskFirstBody,
  agentHarnessServiceClient,
} from '@service-agent-harness/client';
import { queryOptions, useMutation, useQuery } from '@tanstack/solid-query';
import { agentKeys } from './keys';

const askFirstQueryOptions = queryOptions({
  queryKey: agentKeys.askFirst.queryKey,
  queryFn: async () =>
    throwOnErr(async () => await agentHarnessServiceClient.getAskFirst()),
});

/** Whether the AI asks the user before it changes anything in their own turns. */
export function useAskFirstQuery() {
  return useQuery(() => askFirstQueryOptions);
}

/** Saves the choice optimistically and rolls back if the save fails. */
export function useSetAskFirstMutation() {
  return useMutation(() => ({
    mutationFn: async (askFirst: boolean) =>
      throwOnErr(
        async () => await agentHarnessServiceClient.setAskFirst({ askFirst })
      ),
    onMutate: async (askFirst: boolean) => {
      await queryClient.cancelQueries({
        queryKey: agentKeys.askFirst.queryKey,
      });
      const previous = queryClient.getQueryData<AskFirstBody>(
        agentKeys.askFirst.queryKey
      );
      queryClient.setQueryData<AskFirstBody>(agentKeys.askFirst.queryKey, {
        askFirst,
      });
      return { previous };
    },
    onError: (_error, _askFirst, context) => {
      if (context?.previous === undefined) return;
      queryClient.setQueryData(agentKeys.askFirst.queryKey, context.previous);
    },
    onSettled: () => {
      queryClient.invalidateQueries({ queryKey: agentKeys.askFirst.queryKey });
    },
  }));
}
