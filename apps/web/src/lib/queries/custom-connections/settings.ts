import { throwOnErr } from '@core/util/result';
import { queryClient } from '@queries/client';
import {
  customConnectionsClient,
  type TeamConnectionSettings,
} from '@service-agent-harness/custom-connections';
import { useMutation, useQuery } from '@tanstack/solid-query';
import { customConnectionKeys } from './keys';

function settingsQueryOptions() {
  return {
    queryKey: customConnectionKeys.settings.queryKey,
    queryFn: () => throwOnErr(() => customConnectionsClient.settings()),
  };
}

/** The caller's team's settings for custom connections. */
export function useCustomConnectionSettingsQuery() {
  return useQuery(settingsQueryOptions);
}

function setMembersMayCreate(membersMayCreate: boolean) {
  return throwOnErr(() =>
    customConnectionsClient.setMembersMayCreate({ membersMayCreate })
  );
}

function applySettings(settings: TeamConnectionSettings) {
  queryClient.setQueryData(customConnectionKeys.settings.queryKey, settings);
}

/** Let the team's members make custom connections, or stop them. */
export function useSetMembersMayCreateMutation() {
  return useMutation(() => ({
    mutationFn: setMembersMayCreate,
    onSuccess: applySettings,
  }));
}
