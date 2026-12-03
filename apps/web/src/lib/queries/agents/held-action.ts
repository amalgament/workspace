import { throwOnErr } from '@core/util/result';
import { queryClient } from '@queries/client';
import {
  agentHarnessServiceClient,
  type HeldAction,
} from '@service-agent-harness/client';
import { queryOptions, useMutation, useQuery } from '@tanstack/solid-query';
import { agentKeys } from './keys';

function heldActionQueryOptions(id: string) {
  return queryOptions({
    queryKey: agentKeys.heldAction(id).queryKey,
    queryFn: async () =>
      throwOnErr(async () => await agentHarnessServiceClient.getHeldAction(id)),
  });
}

/** An action a connected agent asked to run, waiting for the viewer. */
export function useHeldActionQuery(id: () => string) {
  return useQuery(() => heldActionQueryOptions(id()));
}

/** Approve or decline it; the answer replaces the cached action. */
export function useDecideHeldActionMutation(id: () => string) {
  return useMutation(() => ({
    mutationFn: async (approve: boolean) =>
      throwOnErr(
        async () =>
          await agentHarnessServiceClient.decideHeldAction(id(), approve)
      ),
    onSuccess: (held: HeldAction) => {
      queryClient.setQueryData(agentKeys.heldAction(id()).queryKey, held);
    },
  }));
}
