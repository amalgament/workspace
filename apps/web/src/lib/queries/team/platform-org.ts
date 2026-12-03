import { useUserId } from '@core/context/user';
import { throwOnErr } from '@core/util/result';
import { authServiceClient } from '@service-auth/client';
import { useQuery } from '@tanstack/solid-query';
import type { Accessor } from 'solid-js';
import { teamKeys } from './keys';

/**
 * The account-site organization linked to the signed-in member's team, or
 * null when the team has none. Read fresh each time: it decides where an
 * invitation goes.
 */
export function fetchTeamPlatformOrg(): Promise<string | null> {
  return throwOnErr(() => authServiceClient.getTeamPlatformOrg());
}

/**
 * The same organization as a query, keyed by the signed-in user so one
 * account's answer never shows in another's session.
 */
export function useTeamPlatformOrgQuery(enabled: Accessor<boolean>) {
  const userId = useUserId();
  return useQuery(() => ({
    queryKey: teamKeys.platformOrg(userId() ?? '').queryKey,
    queryFn: fetchTeamPlatformOrg,
    throwOnError: false,
    enabled: enabled() && !!userId(),
  }));
}
