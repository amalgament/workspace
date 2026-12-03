import { throwOnErr } from '@core/util/result';
import { queryClient } from '@queries/client';
import {
  cognitionApiServiceClient,
  type ShareGrantee,
  type ShareMode,
} from '@service-cognition/client';
import { useMutation, useQuery } from '@tanstack/solid-query';
import type { Accessor } from 'solid-js';
import { connectionShareKeys } from './keys';

function connectionSharesQueryOptions(appSlug: string) {
  return {
    queryKey: connectionShareKeys.shares(appSlug).queryKey,
    queryFn: () =>
      throwOnErr(() =>
        cognitionApiServiceClient.listConnectionShares({ app_slug: appSlug })
      ),
  };
}

function connectionShareUsesQueryOptions(appSlug: string) {
  return {
    queryKey: connectionShareKeys.uses(appSlug).queryKey,
    queryFn: () =>
      throwOnErr(() =>
        cognitionApiServiceClient.listConnectionShareUses({ app_slug: appSlug })
      ),
  };
}

function sharedWithMeQueryOptions() {
  return {
    queryKey: connectionShareKeys.sharedWithMe.queryKey,
    queryFn: () =>
      throwOnErr(() => cognitionApiServiceClient.listSharedWithMe()),
  };
}

/** Who the caller's connection to `appSlug` is shared with now. */
export function useConnectionSharesQuery(appSlug: Accessor<string>) {
  return useQuery(() => connectionSharesQueryOptions(appSlug()));
}

/** Who used the caller's connection to `appSlug` through a share. */
export function useConnectionShareUsesQuery(appSlug: Accessor<string>) {
  return useQuery(() => connectionShareUsesQueryOptions(appSlug()));
}

/** Connections teammates shared with the caller. */
export function useSharedWithMeQuery() {
  return useQuery(sharedWithMeQueryOptions);
}

function invalidateShares(appSlug: string) {
  return queryClient.invalidateQueries({
    queryKey: connectionShareKeys.shares(appSlug).queryKey,
  });
}

type ShareArgs = { app_slug: string; grantee: ShareGrantee; mode: ShareMode };
type RevokeArgs = { id: string; app_slug: string };

function shareConnection(args: ShareArgs) {
  return throwOnErr(() => cognitionApiServiceClient.shareConnection(args));
}

function revokeConnectionShare(args: RevokeArgs) {
  return throwOnErr(() =>
    cognitionApiServiceClient.revokeConnectionShare({ id: args.id })
  );
}

function shareMutationOptions() {
  return {
    mutationFn: shareConnection,
    onSettled: (_data: unknown, _error: unknown, args: ShareArgs) =>
      invalidateShares(args.app_slug),
  };
}

function revokeMutationOptions() {
  return {
    mutationFn: revokeConnectionShare,
    onSettled: (_data: unknown, _error: unknown, args: RevokeArgs) =>
      invalidateShares(args.app_slug),
  };
}

/** Share a connection with the team or one member, at `mode`. */
export function useShareConnectionMutation() {
  return useMutation(shareMutationOptions);
}

/** Revoke one grant; the next call through it is refused. */
export function useRevokeConnectionShareMutation() {
  return useMutation(revokeMutationOptions);
}
