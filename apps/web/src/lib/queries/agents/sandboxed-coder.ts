import { MACRO_CODER_BOT_ID } from '@core/constant/macroCoder';
import { throwOnErr } from '@core/util/result';
import { queryClient } from '@queries/client';
import { agentHarnessServiceClient } from '@service-agent-harness/client';
import { queryOptions, useQuery } from '@tanstack/solid-query';
import { agentKeys } from './keys';

const codingAgentsQueryOptions = queryOptions({
  queryKey: agentKeys.codingAgents.queryKey,
  queryFn: async () =>
    throwOnErr(async () => await agentHarnessServiceClient.codingAgents()),
  // Whether a sandbox runs for the coder changes only with a deployment.
  staleTime: 5 * 60 * 1000,
  retry: false,
});

/**
 * Whether this deployment offers the sandboxed coding agent. The backend
 * lists it only where a sandbox provider runs for it, so the app shows it
 * exactly then; while loading or on an error it stays hidden.
 */
export function useSandboxedCoderOffered(): () => boolean {
  // The app's client named outright: mention menus read this outside any
  // query provider too.
  const query = useQuery(
    () => codingAgentsQueryOptions,
    () => queryClient
  );
  return () =>
    query.isSuccess &&
    query.data.agents.some((agent) => agent.id === MACRO_CODER_BOT_ID);
}
