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

function serverSharesQueryOptions(url: string) {
  return {
    queryKey: connectionShareKeys.serverShares(url).queryKey,
    queryFn: () =>
      throwOnErr(() => cognitionApiServiceClient.listMcpServerShares({ url })),
  };
}

function serverShareUsesQueryOptions(url: string) {
  return {
    queryKey: connectionShareKeys.serverUses(url).queryKey,
    queryFn: () =>
      throwOnErr(() =>
        cognitionApiServiceClient.listMcpServerShareUses({ url })
      ),
  };
}

function serversSharedWithMeQueryOptions() {
  return {
    queryKey: connectionShareKeys.serversSharedWithMe.queryKey,
    queryFn: () =>
      throwOnErr(() => cognitionApiServiceClient.listMcpServersSharedWithMe()),
  };
}

/** Who the caller's custom MCP server at `url` is shared with now. */
export function useServerSharesQuery(url: Accessor<string>) {
  return useQuery(() => serverSharesQueryOptions(url()));
}

/** Who used the caller's custom MCP server at `url` through a share. */
export function useServerShareUsesQuery(url: Accessor<string>) {
  return useQuery(() => serverShareUsesQueryOptions(url()));
}

/** Custom MCP servers teammates shared with the caller. */
export function useServersSharedWithMeQuery() {
  return useQuery(serversSharedWithMeQueryOptions);
}

function invalidateShares(url: string) {
  return queryClient.invalidateQueries({
    queryKey: connectionShareKeys.serverShares(url).queryKey,
  });
}

type ShareArgs = { url: string; grantee: ShareGrantee; mode: ShareMode };
type RevokeArgs = { id: string; url: string };
type HideArgs = { key: string; hidden: boolean };

function shareServer(args: ShareArgs) {
  return throwOnErr(() => cognitionApiServiceClient.shareMcpServer(args));
}

function revokeServerShare(args: RevokeArgs) {
  return throwOnErr(() =>
    cognitionApiServiceClient.revokeMcpServerShare({ id: args.id })
  );
}

function hideSharedServer(args: HideArgs) {
  return throwOnErr(() => cognitionApiServiceClient.hideSharedMcpServer(args));
}

function shareMutationOptions() {
  return {
    mutationFn: shareServer,
    onSettled: (_data: unknown, _error: unknown, args: ShareArgs) =>
      invalidateShares(args.url),
  };
}

function revokeMutationOptions() {
  return {
    mutationFn: revokeServerShare,
    onSettled: (_data: unknown, _error: unknown, args: RevokeArgs) =>
      invalidateShares(args.url),
  };
}

function hideMutationOptions() {
  return {
    mutationFn: hideSharedServer,
    onSettled: () =>
      queryClient.invalidateQueries({
        queryKey: connectionShareKeys.serversSharedWithMe.queryKey,
      }),
  };
}

/** Share a custom MCP server with the team or one member, at `mode`. */
export function useShareServerMutation() {
  return useMutation(shareMutationOptions);
}

/** Revoke one grant; the next call through it is refused. */
export function useRevokeServerShareMutation() {
  return useMutation(revokeMutationOptions);
}

/** Hide a shared server from the caller's own tools, or show it again. */
export function useHideSharedServerMutation() {
  return useMutation(hideMutationOptions);
}
